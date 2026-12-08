use super::{Registry, Store};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Path, PathBuf},
};

#[derive(Clone)]
pub struct DesktopWorkspaceSelection(PathBuf);

#[derive(Serialize, Deserialize)]
struct Target {
    workspace: u32,
    collection: Option<PathBuf>,
    environment: Option<String>,
}

pub struct AppliedDesktopSelection {
    pub registry: Registry,
    pub environment: Option<String>,
}

impl DesktopWorkspaceSelection {
    pub fn new(profile: &Path) -> Self {
        Self(profile.join("desktop-workspace-selection"))
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    fn lock(&self) -> io::Result<File> {
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .read(true)
            .open(self.0.with_extension("lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    pub fn request(&self, id: u32) -> io::Result<()> {
        self.request_context(id, None, None)
    }

    pub fn request_context(
        &self,
        workspace: u32,
        collection: Option<&Path>,
        environment: Option<&str>,
    ) -> io::Result<()> {
        let profile = self.0.parent().unwrap();
        fs::create_dir_all(profile)?;
        let _lock = self.lock()?;
        let mut temporary = tempfile::NamedTempFile::new_in(profile)?;
        let bytes = serde_json::to_vec(&Target {
            workspace,
            collection: collection.map(Path::to_owned),
            environment: environment.map(str::to_owned),
        })?;
        if bytes.len() > 64 * 1024 {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        temporary.write_all(&bytes)?;
        temporary.as_file().sync_all()?;
        temporary.persist(&self.0).map_err(|error| error.error)?;
        Ok(())
    }

    pub fn pending(&self) -> Result<bool, String> {
        self.0
            .try_exists()
            .map_err(|error| error.kind().to_string())
    }

    pub fn apply(&self, store: &mut Store) -> Result<Option<AppliedDesktopSelection>, String> {
        if !self.pending()? {
            return Ok(None);
        }
        let _lock = self.lock().map_err(|error| error.kind().to_string())?;
        let file = match File::open(&self.0) {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.kind().to_string()),
        };
        let mut value = String::new();
        file.take(64 * 1024 + 1)
            .read_to_string(&mut value)
            .map_err(|error| error.kind().to_string())?;
        let Target {
            workspace: id,
            collection,
            environment,
        } = serde_json::from_str(&value)
            .or_else(|_| {
                serde_json::from_str::<u32>(&value).map(|workspace| Target {
                    workspace,
                    collection: None,
                    environment: None,
                })
            })
            .map_err(|_| "Invalid workspace selection from MCP")?;
        let previous = store.registry.active();
        let path = store.path.clone().ok_or("Workspaces are unavailable")?;
        let mut fresh = Store::open(path)?;
        let result = if let Some(target) = fresh.registry.workspaces.iter().find(|workspace| {
            workspace.id == id
                && collection
                    .as_ref()
                    .is_none_or(|root| workspace.collections.iter().any(|item| &item.root == root))
        }) {
            let root = collection.or_else(|| target.active_collection.clone());
            let changed = id != previous.id || root != previous.active_collection;
            let changed_on_disk =
                fresh.registry.active_workspace != id || root != target.active_collection;
            if changed_on_disk {
                fresh.update(|registry| {
                    registry.active_workspace = id;
                    registry.active_mut().active_collection = root;
                    Ok(())
                })?;
            }
            if changed_on_disk || changed || environment.is_some() {
                *store = fresh;
            }
            (changed || environment.is_some()).then(|| AppliedDesktopSelection {
                registry: store.registry.clone(),
                environment,
            })
        } else {
            None
        };
        // A repeated selection is harmless if cleanup fails after the registry was saved.
        let _ = fs::remove_file(&self.0);
        Ok(result)
    }
}
