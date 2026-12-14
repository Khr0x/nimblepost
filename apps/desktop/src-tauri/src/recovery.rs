use nimblepost_core::FieldEdit;
use serde::{Deserialize, Serialize};
use serde_json::{Value, value::RawValue};
use std::{
    collections::BTreeMap,
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
};

const MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoveryTab<Source = String> {
    pub id: u64,
    pub root: Option<PathBuf>,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggested_folder: Option<String>,
    pub environment: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dotenv_id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dotenv_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub value: Value,
    pub edits: Vec<FieldEdit>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_document: Option<Source>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RecoverySnapshot<Source = String> {
    pub version: u8,
    pub workspace_id: u32,
    pub active_tab: Option<u64>,
    pub home: bool,
    pub tabs: Vec<RecoveryTab<Source>>,
}

impl<Source> RecoverySnapshot<Source> {
    fn map_source<T>(
        self,
        convert: impl Fn(Source) -> Result<T, String>,
    ) -> Result<RecoverySnapshot<T>, String> {
        let tabs = self
            .tabs
            .into_iter()
            .map(|tab| {
                Ok(RecoveryTab {
                    id: tab.id,
                    root: tab.root,
                    path: tab.path,
                    suggested_folder: tab.suggested_folder,
                    environment: tab.environment,
                    dotenv_id: tab.dotenv_id,
                    dotenv_path: tab.dotenv_path,
                    value: tab.value,
                    edits: tab.edits,
                    source: tab.source,
                    source_document: tab.source_document.map(&convert).transpose()?,
                })
            })
            .collect::<Result<_, String>>()?;
        Ok(RecoverySnapshot {
            version: self.version,
            workspace_id: self.workspace_id,
            active_tab: self.active_tab,
            home: self.home,
            tabs,
        })
    }
}

impl RecoverySnapshot {
    fn from_disk(bytes: &[u8]) -> Result<Self, String> {
        let snapshot: RecoverySnapshot<Box<RawValue>> = serde_json::from_slice(bytes)
            .map_err(|_| "Recovery file is corrupt or incompatible")?;
        let snapshot = snapshot.map_source(|source| {
            if source.get().starts_with('"') {
                serde_json::from_str(source.get())
                    .map_err(|_| "Invalid recovered request source".into())
            } else {
                Ok(Box::<str>::from(source).into())
            }
        })?;
        snapshot.validate()?;
        Ok(snapshot)
    }

    fn to_disk(&self) -> Result<Vec<u8>, String> {
        self.validate()?;
        // Keep exact JSON as text over IPC, where WebView would round its numbers.
        let snapshot = self.clone().map_source(|source| {
            RawValue::from_string(source).map_err(|_| "Invalid recovered request source".into())
        })?;
        serde_json::to_vec(&snapshot).map_err(|error| error.to_string())
    }

    fn validate(&self) -> Result<(), String> {
        if self.version != 1 || self.workspace_id == 0 || self.tabs.len() > 128 {
            return Err("Unsupported recovery file or more than 128 tabs".into());
        }
        let mut ids = std::collections::BTreeSet::new();
        let mut requests = std::collections::BTreeSet::new();
        for tab in &self.tabs {
            let exact = tab
                .source_document
                .as_deref()
                .map(serde_json::from_str::<Value>)
                .transpose()
                .map_err(|_| "Invalid recovered request source")?;
            let document = exact.as_ref().unwrap_or(&tab.value);
            if tab.id == 0
                || tab.id > 9_007_199_254_740_991
                || !ids.insert(tab.id)
                || tab.suggested_folder.as_ref().is_some_and(|folder| {
                    !tab.path.is_empty()
                        || folder.is_empty()
                        || Path::new(folder)
                            .components()
                            .any(|part| !matches!(part, Component::Normal(_)))
                })
                || tab.environment.len() > 512
                || tab.dotenv_id.is_some()
                || tab.dotenv_path.as_ref().is_some_and(|path| {
                    !tab.environment.is_empty()
                        || tab.root.is_none()
                        || !path.is_absolute()
                        || crate::dotenv::file_name(path).is_err()
                })
                || tab.edits.len() > nimblepost_core::MAX_DRAFT_EDITS
                || document["info"]["type"] != "http"
                || !document["http"].is_object()
                || tab.root.as_ref().is_some_and(|root| !root.is_absolute())
            {
                return Err("Invalid recovered request tab".into());
            }
            if !tab.path.is_empty() {
                let path = Path::new(&tab.path);
                if tab.root.is_none()
                    || tab.path.len() > 4096
                    || path.is_absolute()
                    || path
                        .components()
                        .any(|part| !matches!(part, Component::Normal(_)))
                    || !matches!(
                        path.extension().and_then(|s| s.to_str()),
                        Some("yml" | "yaml")
                    )
                    || !requests.insert((&tab.root, &tab.path))
                    || (exact.is_none()
                        && !tab.edits.is_empty()
                        && tab
                            .source
                            .as_ref()
                            .is_none_or(|source| source["info"]["type"] != "http"))
                {
                    return Err("Invalid recovered request path or source".into());
                }
            }
        }
        if self.active_tab.is_some_and(|id| !ids.contains(&id))
            || (!ids.is_empty() && self.active_tab.is_none())
        {
            return Err("Recovered active tab is missing".into());
        }
        Ok(())
    }
}

#[derive(Clone, Default, Serialize)]
pub struct RecoveryView {
    pub snapshot: Option<RecoverySnapshot>,
    pub warning: Option<String>,
    #[serde(rename = "dotenvFiles", skip_serializing_if = "BTreeMap::is_empty")]
    pub dotenv_files: BTreeMap<PathBuf, Vec<crate::dotenv::DotenvFile>>,
}

#[derive(Default)]
pub struct RecoveryStore {
    path: Option<PathBuf>,
    original: Option<Vec<u8>>,
    pub view: RecoveryView,
}

impl RecoveryStore {
    pub fn open(path: PathBuf) -> Self {
        let mut store = Self {
            path: Some(path),
            ..Self::default()
        };
        match store.read() {
            Ok(bytes) => {
                let result = bytes
                    .as_deref()
                    .map(RecoverySnapshot::from_disk)
                    .transpose();
                match result {
                    Ok(snapshot) => {
                        store.original = bytes;
                        store.view.snapshot = snapshot;
                    }
                    Err(error) => store.view.warning = Some(error),
                }
            }
            Err(error) => store.view.warning = Some(error),
        }
        store
    }

    fn read(&self) -> Result<Option<Vec<u8>>, String> {
        let Some(path) = &self.path else {
            return Ok(None);
        };
        match fs::symlink_metadata(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Ok(metadata) if metadata.is_file() && !metadata.permissions().readonly() => {}
            _ => {
                return Err(
                    "Recovery file is not writable or is a symlink; it will not be overwritten"
                        .into(),
                );
            }
        }
        let mut bytes = Vec::new();
        fs::File::open(path)
            .and_then(|file| file.take((MAX_BYTES + 1) as u64).read_to_end(&mut bytes))
            .map_err(|error| error.kind().to_string())?;
        if bytes.len() > MAX_BYTES {
            return Err("Recovery data exceeds 16 MiB".into());
        }
        Ok(Some(bytes))
    }

    fn check_revision(&self) -> Result<(), String> {
        if self.read()? != self.original {
            return Err(
                "Recovery file changed externally. Restart the app before saving recovery data"
                    .into(),
            );
        }
        Ok(())
    }

    pub fn save(&mut self, snapshot: RecoverySnapshot) -> Result<(), String> {
        if let Some(warning) = &self.view.warning {
            return Err(warning.clone());
        }
        let bytes = snapshot.to_disk()?;
        if bytes.len() > MAX_BYTES {
            return Err("Recovery data exceeds 16 MiB".into());
        }
        if let Some(path) = &self.path {
            self.check_revision()?;
            if self.original.as_ref() != Some(&bytes) {
                let parent = path.parent().ok_or("Invalid recovery storage location")?;
                fs::create_dir_all(parent).map_err(|error| error.kind().to_string())?;
                let mut temporary = tempfile::NamedTempFile::new_in(parent)
                    .map_err(|error| error.kind().to_string())?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    temporary
                        .as_file()
                        .set_permissions(fs::Permissions::from_mode(0o600))
                        .map_err(|error| error.kind().to_string())?;
                }
                temporary
                    .write_all(&bytes)
                    .and_then(|_| temporary.as_file().sync_all())
                    .map_err(|error| error.kind().to_string())?;
                self.check_revision()?;
                // ponytail: serialized app writes and byte checks, like workspaces; OS locking if multiple app instances must cooperate.
                temporary
                    .persist(path)
                    .map_err(|error| error.error.kind().to_string())?;
                self.original = Some(bytes);
            }
        }
        self.view.snapshot = Some(snapshot);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
