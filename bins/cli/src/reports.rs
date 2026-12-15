use std::{
    collections::{HashMap, HashSet},
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use nimblepost_core::{RunResult, render_report};
use tempfile::NamedTempFile;

use crate::ReportTarget;

struct Destination<'a> {
    target: &'a ReportTarget,
    // A missing or inaccessible parent is a write error, not a usage error.
    resolved: io::Result<PathBuf>,
}

pub struct ReportPlan<'a>(Vec<Destination<'a>>);

impl<'a> ReportPlan<'a> {
    pub fn prepare(
        targets: &'a [ReportTarget],
        collection: Option<&Path>,
        dataset: Option<&Path>,
    ) -> Result<Self, String> {
        if targets.is_empty() {
            return Ok(Self(Vec::new()));
        }
        let root = collection
            .and_then(|p| p.canonicalize().ok())
            .as_deref()
            .map(path_key);
        let data = dataset.and_then(|p| p.canonicalize().ok());
        let data_key = data.as_deref().map(path_key);
        let data_file = data.as_deref().and_then(|path| {
            let meta = path.metadata().ok()?;
            if !meta.is_file() {
                return None;
            }
            file_id(path, &meta).ok()
        });
        let mut paths = HashSet::new();
        let mut files = HashSet::new();
        let mut destinations = Vec::with_capacity(targets.len());
        for target in targets {
            let path = &target.path;
            let absolute = std::path::absolute(path).map_err(|_| "Invalid report path")?;
            let name = absolute.file_name().ok_or("Report path must name a file")?;
            let resolved = absolute
                .parent()
                .unwrap()
                .canonicalize()
                .map(|dir| dir.join(name));
            let key = path_key(resolved.as_ref().unwrap_or(&absolute));
            let yaml = key.extension().is_some_and(|ext| {
                ext.eq_ignore_ascii_case("yml") || ext.eq_ignore_ascii_case("yaml")
            });
            let in_collection = root.as_ref().is_some_and(|root| key.starts_with(root));
            if (yaml && in_collection) || data_key.as_ref() == Some(&key) {
                return Err("A report cannot replace an input file".into());
            }
            if !paths.insert(key) {
                return Err("Each --report destination must be unique".into());
            }
            if let Ok(meta) = fs::symlink_metadata(path) {
                if !meta.is_file() && !meta.is_dir() {
                    return Err("Reports cannot target links or special files".into());
                }
                if meta.is_file() {
                    let handle = file_id(path, &meta).map_err(|_| "Cannot identify report file")?;
                    if data_file.as_ref() == Some(&handle) {
                        return Err("A report cannot replace the dataset".into());
                    }
                    if !files.insert(handle) {
                        return Err("Each --report destination must be unique".into());
                    }
                }
            }
            destinations.push(Destination { target, resolved });
        }
        Ok(Self(destinations))
    }

    pub fn write(self, result: &RunResult) -> bool {
        let mut rendered = HashMap::new();
        for dest in &self.0 {
            let format = dest.target.format;
            rendered
                .entry(format)
                .or_insert_with(|| render_report(result, format));
        }
        let mut success = true;
        for Destination { target, resolved } in self.0 {
            let content = &rendered[&target.format];
            if let Err(error) = resolved.and_then(|path| publish(&path, content)) {
                eprintln!(
                    "Could not write {} report to {} ({:?})",
                    target.format.as_str(),
                    target.path.display(),
                    error.kind()
                );
                success = false;
            }
        }
        success
    }
}

// On Unix, metadata gives us hard-link identity without opening a path that
// could have been swapped for a FIFO, or retaining one descriptor per report.
#[cfg(unix)]
fn file_id(_: &Path, meta: &fs::Metadata) -> io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(not(unix))]
fn file_id(path: &Path, _: &fs::Metadata) -> io::Result<same_file::Handle> {
    same_file::Handle::from_path(path)
}

fn path_key(path: &Path) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        use unicode_normalization::UnicodeNormalization;
        path.to_string_lossy()
            .to_lowercase()
            .nfd()
            .collect::<String>()
            .into()
    }
    #[cfg(windows)]
    {
        path.to_string_lossy().to_lowercase().into()
    }
    #[cfg(not(any(windows, target_os = "macos")))]
    path.to_owned()
}

fn publish(path: &Path, content: &str) -> io::Result<()> {
    let parent = path.parent().ok_or(io::ErrorKind::InvalidInput)?;
    if parent.canonicalize()? != parent {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut temp = NamedTempFile::new_in(parent)?;
    temp.write_all(content.as_bytes())?;
    // Never open the destination for writing. Replacing its directory entry
    // also leaves any other hard links to the old report untouched.
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() && !meta.permissions().readonly() => {
            temp.persist(path).map_err(|e| e.error)?;
        }
        Ok(_) => return Err(io::ErrorKind::PermissionDenied.into()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            temp.persist_noclobber(path).map_err(|e| e.error)?;
        }
        Err(error) => return Err(error),
    }
    Ok(())
}
