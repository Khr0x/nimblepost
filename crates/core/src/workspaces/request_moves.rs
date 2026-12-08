use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

const MAX_BYTES: usize = 256 * 1024;

pub fn document_fingerprint(document: &str) -> String {
    format!("{:x}", Sha256::digest(document.as_bytes()))
}

#[derive(Serialize, Deserialize)]
pub struct RequestMove {
    pub root: PathBuf,
    pub from: PathBuf,
    pub to: PathBuf,
    // A folder rename preserves its requests' contents.
    pub fingerprints: Option<(String, String)>,
}

impl RequestMove {
    pub fn destination(
        &self,
        root: &Path,
        path: &Path,
        fingerprint: &str,
    ) -> Option<(PathBuf, String)> {
        let relative = |path: &Path| {
            path.components()
                .all(|part| matches!(part, Component::Normal(_)))
                && !path.as_os_str().is_empty()
        };
        if root != self.root || !relative(&self.from) || !relative(&self.to) {
            return None;
        }
        if let Some((before, after)) = &self.fingerprints {
            (path == self.from && fingerprint == before).then(|| (self.to.clone(), after.clone()))
        } else {
            let tail = path.strip_prefix(&self.from).ok()?;
            relative(tail).then(|| (self.to.join(tail), fingerprint.to_owned()))
        }
    }
}

pub struct RequestMoveLog(PathBuf);

impl RequestMoveLog {
    pub fn new(profile: &Path) -> Self {
        Self(profile.join("agent-renames.json"))
    }

    pub fn read(&self) -> io::Result<Vec<RequestMove>> {
        let file = match File::open(&self.0) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut data = Vec::new();
        file.take(MAX_BYTES as u64 + 1).read_to_end(&mut data)?;
        if data.len() > MAX_BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(serde_json::from_slice(&data)?)
    }

    pub fn add(&self, change: RequestMove) -> io::Result<()> {
        if change.from == change.to {
            return Ok(());
        }
        let profile = self.0.parent().unwrap();
        fs::create_dir_all(profile)?;
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(self.0.with_extension("lock"))?;
        lock.lock()?;
        let mut changes = self.read()?;
        changes.retain(|item| item.root != change.root || item.from != change.from);
        changes.push(change);
        let mut bytes = serde_json::to_vec(&changes[changes.len().saturating_sub(64)..])?;
        if bytes.len() > MAX_BYTES {
            bytes = serde_json::to_vec(&changes[changes.len() - 1..])?;
        }
        if bytes.len() > MAX_BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut temporary = tempfile::NamedTempFile::new_in(profile)?;
        temporary.write_all(&bytes)?;
        temporary.persist(&self.0).map_err(|error| error.error)?;
        Ok(())
    }
}
