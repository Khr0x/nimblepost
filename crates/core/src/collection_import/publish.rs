use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

use crate::{
    CancellationToken,
    storage::{validate_new_name, writer_lock},
};

use super::{CollectionImportPlan, ImportError, ImportResult, check_cancel, openapi};

impl CollectionImportPlan {
    pub fn publish(
        &self,
        parent: &Path,
        folder: &str,
        selected: &[usize],
        reviewed: bool,
        accept_omissions: bool,
        cancel: &CancellationToken,
    ) -> ImportResult<PathBuf> {
        check_cancel(cancel)?;
        if !reviewed || (!self.preview.diagnostics.is_empty() && !accept_omissions) {
            return Err(ImportError::new(
                "review-required",
                "Preview",
                "Review the files and confirm the reported omissions before importing.",
            ));
        }
        if selected.len() > self.preview.request_count
            || (selected.is_empty() && self.preview.request_count != 0)
        {
            return Err(invalid_selection());
        }
        let chosen: BTreeSet<_> = selected.iter().copied().collect();
        if chosen.len() != selected.len()
            || chosen.iter().any(|id| {
                self.preview
                    .items
                    .get(*id)
                    .is_none_or(|item| item.kind != "request" || item.blocked.is_some())
            })
        {
            return Err(invalid_selection());
        }
        let environment =
            openapi::prepare_environment(chosen.iter().map(|id| &self.preview.items[*id]), 0)?;
        validate_new_name(parent, &self.preview.name, folder).map_err(|_| ImportError::new("invalid-path", "Destination", "Use a folder name with 1–64 ASCII letters, digits, hyphens or underscores, excluding reserved names."))?;
        let _writer = writer_lock().map_err(destination_io)?;
        let parent = fs::canonicalize(parent).map_err(destination_io)?;
        for ancestor in parent.ancestors() {
            match ancestor.join("opencollection.yml").symlink_metadata() {
                Ok(_) => {
                    return Err(ImportError::new(
                        "invalid-path",
                        "Destination",
                        "Choose a location outside existing collections.",
                    ));
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(destination_io(error)),
            }
        }
        let target = parent.join(folder);
        match target.symlink_metadata() {
            Ok(_) => return Err(collision()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(destination_io(error)),
        }
        let stage = tempfile::Builder::new()
            .prefix(".nimblepost-import-")
            .tempdir_in(&parent)
            .map_err(destination_io)?;
        let collection = stage.path().join("collection");
        fs::create_dir(&collection).map_err(destination_io)?;
        for file in self.files.iter().chain(environment.iter()) {
            check_cancel(cancel)?;
            if file.request_id.is_some_and(|id| !chosen.contains(&id)) {
                continue;
            }
            let path = collection.join(&file.path);
            fs::create_dir_all(path.parent().unwrap()).map_err(destination_io)?;
            use std::io::Write;
            let mut output = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .map_err(destination_io)?;
            output
                .write_all(file.source.as_bytes())
                .and_then(|()| output.sync_all())
                .map_err(destination_io)?;
        }
        check_cancel(cancel)?;
        publish_directory(&collection, &target).map_err(|error| {
            if error.kind() == io::ErrorKind::AlreadyExists || target.symlink_metadata().is_ok() {
                collision()
            } else {
                destination_io(error)
            }
        })?;
        Ok(target)
    }
}

fn invalid_selection() -> ImportError {
    ImportError::new(
        "invalid-selection",
        "Preview",
        "Select the compatible requests you want to import.",
    )
}

fn collision() -> ImportError {
    ImportError::new(
        "destination-exists",
        "Destination",
        "A file or folder already has that name. Choose a new name or location.",
    )
}

fn destination_io(_: io::Error) -> ImportError {
    ImportError::new(
        "io",
        "Destination",
        "Could not create the collection in the selected folder.",
    )
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn publish_directory(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{CWD, RenameFlags, renameat_with};
    renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE).map_err(Into::into)
}

#[cfg(windows)]
fn publish_directory(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let from = wide(from);
    let to = wide(to);
    // MoveFileW performs a same-volume move without replacing an existing target.
    if unsafe { windows_sys::Win32::Storage::FileSystem::MoveFileW(from.as_ptr(), to.as_ptr()) }
        == 0
    {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn publish_directory(_: &Path, _: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_a_directory_created_after_preflight() {
        let temp = tempfile::tempdir().unwrap();
        let staged = temp.path().join("staged");
        fs::create_dir(&staged).unwrap();
        fs::write(staged.join("prepared"), "import data").unwrap();
        let destination = temp.path().join("destination");
        assert!(!destination.exists());
        fs::create_dir(&destination).unwrap();
        assert!(publish_directory(&staged, &destination).is_err());
        assert!(staged.join("prepared").exists());
        assert_eq!(fs::read_dir(destination).unwrap().count(), 0);
    }
}
