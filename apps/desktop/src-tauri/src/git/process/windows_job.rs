use super::{Error, Result};
use std::{
    mem::size_of,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null,
};
use tokio::process::{Child, Command};
use windows_sys::Win32::{
    Foundation::INVALID_HANDLE_VALUE,
    System::{
        Diagnostics::ToolHelp::{
            CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
        },
        JobObjects::{
            AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
            JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
            SetInformationJobObject,
        },
        Threading::{
            CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread, THREAD_SUSPEND_RESUME,
        },
    },
};

pub(super) struct Job(OwnedHandle);

impl Job {
    pub(super) fn new(command: &mut Command) -> Result<Self> {
        let handle = unsafe { CreateJobObjectW(null(), null()) };
        if handle.is_null() {
            return Err(job_error());
        }
        let job = Self(unsafe { OwnedHandle::from_raw_handle(handle) });
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if unsafe {
            SetInformationJobObject(
                job.0.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        } == 0
        {
            return Err(job_error());
        }
        // Assign Git before it can start a transport that would escape the job.
        command.creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED);
        Ok(job)
    }

    pub(super) fn start(&self, child: &Child) -> Result<()> {
        let process = child.raw_handle().ok_or_else(job_error)?;
        let pid = child.id().ok_or_else(job_error)?;
        if unsafe { AssignProcessToJobObject(self.0.as_raw_handle(), process) } == 0 {
            return Err(job_error());
        }
        let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
        if snapshot == INVALID_HANDLE_VALUE {
            return Err(job_error());
        }
        let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
        let mut entry = THREADENTRY32 {
            dwSize: size_of::<THREADENTRY32>() as u32,
            ..Default::default()
        };
        let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &mut entry) };
        while found != 0 {
            if entry.th32OwnerProcessID == pid {
                let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
                if thread.is_null() {
                    return Err(job_error());
                }
                let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
                return if unsafe { ResumeThread(thread.as_raw_handle()) } == 1 {
                    Ok(())
                } else {
                    Err(job_error())
                };
            }
            entry.dwSize = size_of::<THREADENTRY32>() as u32;
            found = unsafe { Thread32Next(snapshot.as_raw_handle(), &mut entry) };
        }
        Err(job_error())
    }
}

fn job_error() -> Error {
    Error::new(
        "process-failed",
        "Git could not start a managed remote process.",
    )
}

#[cfg(test)]
#[tokio::test]
async fn dropping_the_job_stops_a_running_transport_child() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use std::{env, path::PathBuf, time::Duration};

    let fixture = tempfile::tempdir().unwrap();
    let transport =
        "Set-Content started running; Start-Sleep -Seconds 4; Set-Content finished done";
    let transport = STANDARD.encode(
        transport
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>(),
    );
    let script = format!(
        "Start-Process -FilePath (Join-Path $PSHOME powershell.exe) -ArgumentList '-NoProfile','-NonInteractive','-EncodedCommand','{transport}' -WindowStyle Hidden; Start-Sleep -Seconds 45"
    );
    let executable = PathBuf::from(env::var_os("SYSTEMROOT").unwrap())
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let mut command = Command::new(executable);
    command
        .current_dir(fixture.path())
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .kill_on_drop(true);
    let job = Job::new(&mut command).unwrap();
    let mut child = command.spawn().unwrap();
    job.start(&child).unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        while !fixture.path().join("started").exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the transport must actually start before cancellation");
    drop(job);
    tokio::time::timeout(Duration::from_secs(5), child.wait())
        .await
        .expect("closing the job must stop the Git process")
        .unwrap();
    tokio::time::sleep(Duration::from_millis(4100)).await;
    assert!(!fixture.path().join("finished").exists());
}
