use super::{Error, Result};
use nimblepost_core::CancellationToken;
use std::{
    collections::BTreeSet,
    env,
    ffi::OsStr,
    io,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::Instant,
};

#[cfg(windows)]
mod windows_job;

pub(super) const MAX_BYTES: usize = 2 * 1024 * 1024;

pub(super) fn executable() -> Result<PathBuf> {
    let name = if cfg!(windows) { "git.exe" } else { "git" };
    env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|file| file.is_file())
        .ok_or_else(Error::unavailable)
}

pub(super) struct Git<'a> {
    pub executable: &'a Path,
    pub directory: &'a Path,
    pub hooks: &'a Path,
    pub token: CancellationToken,
    stop: Instant,
    bytes: AtomicUsize,
    filters: Mutex<BTreeSet<String>>,
}

pub(super) struct Output {
    pub code: Option<i32>,
    pub bytes: Vec<u8>,
    stderr: Vec<u8>,
}

pub(super) struct Transport {
    pub protocol: &'static str,
    pub helpers: Vec<&'static str>,
    pub ca_file: Option<PathBuf>,
}

impl Output {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    pub fn checked(self) -> Result<Vec<u8>> {
        if self.success() {
            return Ok(self.bytes);
        }
        let stderr = String::from_utf8_lossy(&self.stderr);
        if stderr.contains("cannot lock ref") && stderr.contains("but expected") {
            Err(Error::stale())
        } else if stderr.contains("unknown option") || stderr.contains("is not a git command") {
            Err(Error::new(
                "unsupported",
                "The system Git lacks a required command or option. Update Git.",
            ))
        } else if stderr.contains(".lock") && stderr.contains("File exists") {
            Err(Error::new("busy", "Git is holding a repository lock."))
        } else {
            Err(Error::new(
                "process-failed",
                "Git could not complete the operation.",
            ))
        }
    }

    pub fn checked_remote(self, push: bool) -> Result<Vec<u8>> {
        if self.success() {
            return Ok(self.bytes);
        }
        let stderr = String::from_utf8_lossy(&self.stderr);
        let stdout = String::from_utf8_lossy(&self.bytes);
        if stderr.contains("Authentication failed")
            || stderr.contains("could not read Username")
            || stderr.contains("Permission denied")
            || stderr.contains("Host key verification failed")
        {
            return Err(Error::new(
                "git-auth",
                "Git could not authenticate or verify the host. Check your Git credentials and SSH host keys.",
            ));
        }
        if push && (stdout.contains("(non-fast-forward)") || stdout.contains("(fetch first)")) {
            return Err(Error::new(
                "push-rejected",
                "The remote branch has commits that are missing locally. Fetch and review before pushing.",
            ));
        }
        if stderr.contains("couldn't find remote ref") {
            return Err(Error::new(
                "missing-upstream",
                "The upstream branch no longer exists on the remote.",
            ));
        }
        match self.checked() {
            Err(error) if error.code == "process-failed" => Err(Error::new(
                "git-remote",
                "Git could not complete the remote operation. Check the remote and your connection.",
            )),
            result => result,
        }
    }

    pub fn checked_checkout(self) -> Result<Vec<u8>> {
        let stderr = String::from_utf8_lossy(&self.stderr);
        if !self.success() && stderr.contains("Not possible to fast-forward") {
            return Err(Error::new(
                "diverged",
                "The branches have diverged. Resolve the divergence in Git before pulling.",
            ));
        }
        if !self.success() && stderr.contains("would be overwritten") {
            return Err(Error::new(
                "checkout-overwrite",
                "Git stopped to protect local files that would be overwritten.",
            ));
        }
        if !self.success()
            && (stderr.contains("is already used by worktree")
                || stderr.contains("is already checked out at"))
        {
            return Err(Error::new(
                "branch-in-use",
                "This branch is already checked out in another worktree.",
            ));
        }
        self.checked()
    }
}

impl<'a> Git<'a> {
    pub fn new(
        executable: &'a Path,
        directory: &'a Path,
        hooks: &'a Path,
        token: CancellationToken,
        duration: Duration,
    ) -> Self {
        Self {
            executable,
            directory,
            hooks,
            token,
            stop: Instant::now() + duration,
            bytes: AtomicUsize::new(0),
            filters: Mutex::new(BTreeSet::new()),
        }
    }

    pub fn reconcile(&self) -> Self {
        Self::new(
            self.executable,
            self.directory,
            self.hooks,
            CancellationToken::new(),
            Duration::from_secs(2),
        )
    }

    pub fn set_filters(&self, filters: BTreeSet<String>) {
        *self.filters.lock().unwrap() = filters;
    }

    pub async fn bound<T>(&self, future: impl Future<Output = Result<T>>) -> Result<T> {
        tokio::select! {
            biased;
            _ = self.token.cancelled() => Err(Error::new("cancelled", "Git operation cancelled.")),
            _ = tokio::time::sleep_until(self.stop) => Err(Error::new("timeout", "Git operation timed out.")),
            result = future => result,
        }
    }

    pub async fn read(&self, args: &[&str]) -> Result<Vec<u8>> {
        self.run(args, None, None).await?.checked()
    }

    pub async fn run(
        &self,
        args: &[&str],
        input: Option<&[u8]>,
        index: Option<&Path>,
    ) -> Result<Output> {
        self.run_command(args, input, index, None).await
    }

    pub async fn remote(&self, args: &[&str], transport: Transport) -> Result<Output> {
        self.run_command(args, None, None, Some(transport)).await
    }

    async fn run_command(
        &self,
        args: &[&str],
        input: Option<&[u8]>,
        index: Option<&Path>,
        transport: Option<Transport>,
    ) -> Result<Output> {
        self.bound(std::future::ready(Ok(()))).await?;
        let mut command = Command::new(self.executable);
        command
            .current_dir(self.directory)
            .env_clear()
            .env("LC_ALL", "C")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_ALLOW_PROTOCOL", "")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .args([
                "--no-pager",
                "--literal-pathspecs",
                "--git-dir=.git",
                "--work-tree=.",
            ])
            .args([
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.untrackedCache=false",
                "-c",
                "core.quotePath=false",
                "-c",
                "user.useConfigOnly=true",
                "-c",
                "diff.autoRefreshIndex=false",
                "-c",
                "index.skipHash=false",
                "-c",
                "submodule.recurse=false",
            ]);
        // Only the config query needs to see the configured hook path and signing policy.
        if args.first() != Some(&"config") {
            let mut hooks = OsStr::new("core.hooksPath=").to_os_string();
            hooks.push(self.hooks);
            command
                .args(["-c", "commit.gpgSign=false"])
                .arg("-c")
                .arg(hooks);
            for driver in &*self.filters.lock().unwrap() {
                for setting in ["clean=", "process=", "smudge=", "required=false"] {
                    command.arg("-c").arg(format!("{driver}.{setting}"));
                }
            }
        }
        for key in [
            "PATH",
            "HOME",
            "USERPROFILE",
            "APPDATA",
            "LOCALAPPDATA",
            "HOMEDRIVE",
            "HOMEPATH",
            "XDG_CONFIG_HOME",
            "SYSTEMROOT",
            "WINDIR",
            "TEMP",
            "TMP",
            "TMPDIR",
            "PROGRAMDATA",
        ] {
            if let Some(value) = env::var_os(key) {
                command.env(key, value);
            }
        }
        if let Some(index) = index {
            command.env("GIT_INDEX_FILE", index);
        }
        let remote = transport.is_some();
        if let Some(transport) = transport {
            command
                .env("GIT_ALLOW_PROTOCOL", transport.protocol)
                .env("GIT_CONFIG_NOSYSTEM", "1")
                .env("GIT_CONFIG_GLOBAL", self.hooks.join("empty-config"))
                .env("GIT_ASKPASS", "")
                .env("SSH_ASKPASS", "")
                .env("GCM_INTERACTIVE", "never")
                .args([
                    "-c",
                    "credential.helper=",
                    "-c",
                    "credential.interactive=false",
                    "-c",
                    "http.sslVerify=true",
                    "-c",
                    "http.followRedirects=false",
                    "-c",
                    "transfer.fsckObjects=true",
                ]);
            for helper in transport.helpers {
                command.args(["-c", &format!("credential.helper={helper}")]);
                if helper == "libsecret" {
                    for key in ["DBUS_SESSION_BUS_ADDRESS", "XDG_RUNTIME_DIR"] {
                        if let Some(value) = env::var_os(key) {
                            command.env(key, value);
                        }
                    }
                }
            }
            if let Some(ca_file) = transport.ca_file {
                command.env("GIT_SSL_CAINFO", ca_file);
            }
            if transport.protocol == "ssh" {
                command
                    .env(
                        "GIT_SSH_COMMAND",
                        "ssh -oBatchMode=yes -oStrictHostKeyChecking=yes",
                    )
                    .env("GIT_SSH_VARIANT", "ssh");
                if let Some(agent) = env::var_os("SSH_AUTH_SOCK") {
                    command.env("SSH_AUTH_SOCK", agent);
                }
            }
            if transport.protocol == "file" {
                // These config values also reach upload-pack and receive-pack in the local fixture.
                command
                    .env("GIT_CONFIG_COUNT", "3")
                    .env("GIT_CONFIG_KEY_0", "core.hooksPath")
                    .env("GIT_CONFIG_VALUE_0", self.hooks)
                    .env("GIT_CONFIG_KEY_1", "core.fsmonitor")
                    .env("GIT_CONFIG_VALUE_1", "false")
                    .env("GIT_CONFIG_KEY_2", "uploadpack.packObjectsHook")
                    .env("GIT_CONFIG_VALUE_2", "");
            }
        }
        #[cfg(unix)]
        if remote {
            command.process_group(0);
        }
        #[cfg(windows)]
        let job = if remote {
            Some(windows_job::Job::new(&mut command)?)
        } else {
            command.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
            None
        };
        let mut child = command
            .args(args)
            .kill_on_drop(true)
            .stdin(if input.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| match error.kind() {
                io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied => Error::unavailable(),
                _ => Error::io(),
            })?;
        #[cfg(windows)]
        if let Some(job) = &job
            && let Err(error) = job.start(&child)
        {
            let _ = child.start_kill();
            let _ = child.wait().await;
            return Err(error);
        }
        #[cfg(unix)]
        let process_group = child.id();
        let stdout = child.stdout.take().expect("Git stdout is piped");
        let stderr = child.stderr.take().expect("Git stderr is piped");
        let stdin = child.stdin.take();
        let result = self
            .bound(async {
                let send = async {
                    if let (Some(mut stdin), Some(input)) = (stdin, input)
                        && let Err(error) = stdin.write_all(input).await
                        && error.kind() != io::ErrorKind::BrokenPipe
                    {
                        return Err(Error::io());
                    }
                    Ok(())
                };
                let (bytes, stderr, status, ()) = tokio::try_join!(
                    self.drain(stdout),
                    self.drain(stderr),
                    async { child.wait().await.map_err(|_| Error::io()) },
                    send,
                )?;
                Ok(Output {
                    code: status.code(),
                    bytes,
                    stderr,
                })
            })
            .await;
        if result.is_err() {
            #[cfg(windows)]
            drop(job);
            #[cfg(unix)]
            if remote && let Some(group) = process_group {
                // Git owns a fresh process group so cancellation also stops its transport.
                unsafe { libc::kill(-(group as i32), libc::SIGKILL) };
            }
            let _ = child.start_kill();
            let _ = child.wait().await;
        }
        result
    }

    async fn drain(&self, mut pipe: impl AsyncRead + Unpin) -> Result<Vec<u8>> {
        let mut output = Vec::new();
        let mut chunk = vec![0; 8192];
        loop {
            let size = pipe.read(&mut chunk).await.map_err(|_| Error::io())?;
            if size == 0 {
                return Ok(output);
            }
            if self.bytes.fetch_add(size, Ordering::Relaxed) + size > MAX_BYTES {
                return Err(Error::limit());
            }
            output.extend_from_slice(&chunk[..size]);
        }
    }
}
