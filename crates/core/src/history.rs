use crate::{Error, Result, storage::writer_lock};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub const DEFAULT_HISTORY_LIMIT: usize = 200;
pub const MAX_HISTORY_LIMIT: usize = 1_000;
// Allow the maximum number of generated rows even when paths need JSON escapes.
const MAX_HISTORY_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HistoryEntry {
    pub timestamp: u64,
    pub request_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub collection_key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub request_url: Option<String>,
    pub method: String,
    pub status: Option<u16>,
    pub outcome: String,
    pub elapsed_ms: u64,
    pub body_bytes: usize,
}

impl HistoryEntry {
    pub fn collection_key(root: &Path) -> String {
        format!("{:x}", Sha256::digest(root.as_os_str().as_encoded_bytes()))
    }

    pub fn new(
        path: &str,
        method: &str,
        status: Option<u16>,
        outcome: &str,
        elapsed_ms: u64,
        body_bytes: usize,
    ) -> Self {
        Self {
            timestamp: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            request_path: if !path.is_empty()
                && path.len() <= 1024
                && !path.contains("://")
                && Path::new(path)
                    .components()
                    .all(|part| matches!(part, Component::Normal(_)))
            {
                path
            } else {
                "[invalid path]"
            }
            .into(),
            collection_key: None,
            request_url: None,
            method: if [
                "GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS", "CONNECT", "TRACE",
            ]
            .contains(&method)
            {
                method
            } else {
                "CUSTOM"
            }
            .into(),
            status,
            outcome: if [
                "response",
                "cancelled",
                "timeout",
                "configuration",
                "transport",
            ]
            .contains(&outcome)
            {
                outcome
            } else {
                "configuration"
            }
            .into(),
            elapsed_ms,
            body_bytes,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredHistory {
    version: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    limit: Option<usize>,
    entries: Vec<HistoryEntry>,
}

/// Execution metadata and the display URL, which excludes query values and known credentials.
pub struct History {
    path: PathBuf,
    limit: usize,
    entries: Vec<HistoryEntry>,
}
impl History {
    pub fn open(path: PathBuf) -> Result<Self> {
        let mut bytes = Vec::new();
        match fs::File::open(&path) {
            Ok(file) => {
                file.take(MAX_HISTORY_BYTES + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|e| Error::io(&path, e))?;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self {
                    path,
                    limit: DEFAULT_HISTORY_LIMIT,
                    entries: vec![],
                });
            }
            Err(e) => return Err(Error::io(&path, e)),
        }
        if bytes.len() as u64 > MAX_HISTORY_BYTES {
            return Err(Error::config(
                &path,
                "history",
                "History exceeds 8 MiB and will be preserved",
            ));
        }
        let stored: StoredHistory = serde_json::from_slice(&bytes).map_err(|_| {
            Error::config(
                &path,
                "history",
                "Invalid history file. The original will be preserved.",
            )
        })?;
        let limit = stored.limit.unwrap_or(DEFAULT_HISTORY_LIMIT);
        if stored.version != 1
            || !(1..=MAX_HISTORY_LIMIT).contains(&limit)
            || stored.entries.len() > limit
        {
            return Err(Error::config(
                &path,
                "history",
                "Unsupported history version or entry limit",
            ));
        }
        Ok(Self {
            path,
            limit,
            entries: stored.entries,
        })
    }
    pub fn refresh(&mut self) -> Result<()> {
        *self = Self::open(self.path.clone())?;
        Ok(())
    }
    pub fn entries(&self) -> &[HistoryEntry] {
        &self.entries
    }
    pub fn limit(&self) -> usize {
        self.limit
    }
    pub fn record(&mut self, entry: HistoryEntry) -> Result<()> {
        // shortcut: bounded JSON, switch storage when searchable history outgrows the cap.
        let _writer = writer_lock().map_err(|e| Error::io(&self.path, e))?;
        let Self {
            mut entries, limit, ..
        } = Self::open(self.path.clone())?;
        entries.insert(0, entry);
        entries.truncate(limit);
        self.write(entries, limit)
    }
    pub fn set_limit(&mut self, limit: usize) -> Result<()> {
        if !(1..=MAX_HISTORY_LIMIT).contains(&limit) {
            return Err(Error::config(
                &self.path,
                "history",
                "History limit is outside the supported range",
            ));
        }
        let _writer = writer_lock().map_err(|e| Error::io(&self.path, e))?;
        let mut entries = Self::open(self.path.clone())?.entries;
        entries.truncate(limit);
        self.write(entries, limit)
    }
    pub fn clear(&mut self) -> Result<()> {
        let _writer = writer_lock().map_err(|e| Error::io(&self.path, e))?;
        let limit = Self::open(self.path.clone())?.limit;
        self.write(vec![], limit)
    }
    fn write(&mut self, entries: Vec<HistoryEntry>, limit: usize) -> Result<()> {
        let parent = self
            .path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(std::path::Path::new("."));
        fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
        let stored = StoredHistory {
            version: 1,
            limit: (limit != DEFAULT_HISTORY_LIMIT).then_some(limit),
            entries,
        };
        let bytes = serde_json::to_vec(&stored).expect("metadata serializes");
        if bytes.len() as u64 > MAX_HISTORY_BYTES {
            return Err(Error::config(
                &self.path,
                "history",
                "History exceeds 8 MiB",
            ));
        }
        let mut temporary =
            tempfile::NamedTempFile::new_in(parent).map_err(|e| Error::io(&self.path, e))?;
        temporary
            .write_all(&bytes)
            .and_then(|_| temporary.as_file().sync_all())
            .map_err(|e| Error::io(&self.path, e))?;
        temporary
            .persist(&self.path)
            .map_err(|e| Error::io(&self.path, e.error))?;
        self.entries = stored.entries;
        self.limit = limit;
        Ok(())
    }
}
