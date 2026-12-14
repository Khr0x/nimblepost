mod desktop_selection;
mod request_moves;

pub use desktop_selection::DesktopWorkspaceSelection;
pub use request_moves::{RequestMove, RequestMoveLog, document_fingerprint};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CollectionRef {
    pub root: PathBuf,
    pub name: String,
    pub read_only: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Workspace {
    pub id: u32,
    pub name: String,
    pub collections: Vec<CollectionRef>,
    pub active_collection: Option<PathBuf>,
}

impl Workspace {
    fn empty(id: u32, name: &str) -> Self {
        Self {
            id,
            name: name.into(),
            collections: vec![],
            active_collection: None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Registry {
    pub version: u8,
    pub active_workspace: u32,
    // Deleted IDs can still be referenced by another process, recovery or a queued selection.
    #[serde(default)]
    last_workspace_id: u32,
    // A recreated default keeps its identity even if the user renames it.
    #[serde(default)]
    default_workspace_id: u32,
    pub workspaces: Vec<Workspace>,
}
impl Default for Registry {
    fn default() -> Self {
        Self {
            version: 3,
            last_workspace_id: 1,
            default_workspace_id: 1,
            active_workspace: 1,
            workspaces: vec![Workspace::empty(1, "My Workspace")],
        }
    }
}
impl Registry {
    pub fn active(&self) -> &Workspace {
        self.workspaces
            .iter()
            .find(|workspace| workspace.id == self.active_workspace)
            .unwrap()
    }
    pub fn active_mut(&mut self) -> &mut Workspace {
        self.workspaces
            .iter_mut()
            .find(|workspace| workspace.id == self.active_workspace)
            .unwrap()
    }
    pub fn attach(&mut self, collection: CollectionRef) {
        self.active_mut().active_collection = Some(collection.root.clone());
        self.register(collection);
    }
    pub fn register(&mut self, collection: CollectionRef) {
        let workspace = self.active_mut();
        if let Some(existing) = workspace
            .collections
            .iter_mut()
            .find(|existing| existing.root == collection.root)
        {
            *existing = collection;
        } else {
            workspace.collections.push(collection);
        }
    }
    fn next_id(&self) -> Result<u32, String> {
        self.last_workspace_id
            .checked_add(1)
            .ok_or_else(|| "Workspace IDs exhausted".into())
    }

    pub fn create(&mut self, name: String) -> Result<(), String> {
        validate_name(&name)?;
        if self
            .workspaces
            .iter()
            .any(|workspace| workspace.name.eq_ignore_ascii_case(name.trim()))
        {
            return Err("A workspace with this name already exists".into());
        }
        let id = self.next_id()?;
        self.last_workspace_id = id;
        self.workspaces.push(Workspace::empty(id, name.trim()));
        self.active_workspace = id;
        Ok(())
    }
    pub fn rename(&mut self, id: u32, name: String) -> Result<(), String> {
        validate_name(&name)?;
        if self
            .workspaces
            .iter()
            .any(|workspace| workspace.id != id && workspace.name.eq_ignore_ascii_case(name.trim()))
        {
            return Err("A workspace with this name already exists".into());
        }
        let workspace = self
            .workspaces
            .iter_mut()
            .find(|workspace| workspace.id == id)
            .ok_or("Workspace not found")?;
        workspace.name = name.trim().into();
        Ok(())
    }
    pub fn remove(&mut self, id: u32) -> Result<(), String> {
        if !self.workspaces.iter().any(|workspace| workspace.id == id) {
            return Err("Workspace not found".into());
        }
        if self.active_workspace == id {
            let mut remaining = self
                .workspaces
                .iter()
                .filter(|workspace| workspace.id != id);
            let fallback = remaining
                .clone()
                .find(|workspace| workspace.name.eq_ignore_ascii_case("My Workspace"))
                .or_else(|| remaining.find(|workspace| workspace.id == self.default_workspace_id));
            if let Some(workspace) = fallback {
                self.active_workspace = workspace.id;
            } else {
                let next = self.next_id()?;
                self.workspaces
                    .insert(0, Workspace::empty(next, "My Workspace"));
                self.default_workspace_id = next;
                self.active_workspace = next;
                self.last_workspace_id = next;
            }
        }
        self.workspaces.retain(|workspace| workspace.id != id);
        Ok(())
    }
    fn validate(&self) -> Result<(), String> {
        if !matches!(self.version, 1..=3) || self.workspaces.is_empty() {
            return Err("Unsupported workspace file".into());
        }
        if self.version == 3 && !(1..=self.last_workspace_id).contains(&self.default_workspace_id) {
            return Err("Invalid default workspace ID".into());
        }
        let mut ids = std::collections::BTreeSet::new();
        for workspace in &self.workspaces {
            if self.version == 3 && (workspace.id == 0 || workspace.id > self.last_workspace_id) {
                return Err("Invalid workspace ID sequence".into());
            }
            validate_name(&workspace.name)?;
            if !ids.insert(workspace.id) {
                return Err("Duplicate workspace ID".into());
            }
            let mut roots = std::collections::BTreeSet::new();
            for collection in &workspace.collections {
                if !collection.root.is_absolute() || !roots.insert(&collection.root) {
                    return Err("Invalid or duplicate collection path".into());
                }
            }
            if workspace
                .active_collection
                .as_ref()
                .is_some_and(|root| !roots.contains(root))
            {
                return Err("Active collection is not in its workspace".into());
            }
        }
        if !ids.contains(&self.active_workspace) {
            return Err("Active workspace is missing".into());
        }
        Ok(())
    }
}

fn validate_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() || name.chars().count() > 128 || name.chars().any(char::is_control) {
        return Err("Use a name with 1–128 characters and no control characters".into());
    }
    Ok(())
}

#[derive(Default)]
pub struct Store {
    path: Option<PathBuf>,
    original: Option<Vec<u8>>,
    pub registry: Registry,
}
impl Store {
    pub fn open(path: PathBuf) -> Result<Self, String> {
        let mut bytes = vec![];
        match fs::File::open(&path) {
            Ok(file) => {
                file.take(1024 * 1024 + 1)
                    .read_to_end(&mut bytes)
                    .map_err(|error| error.kind().to_string())?;
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self {
                    path: Some(path),
                    ..Self::default()
                });
            }
            Err(error) => return Err(error.kind().to_string()),
        }
        if bytes.len() > 1024 * 1024 {
            return Err("Workspace file exceeds 1 MiB; it will not be overwritten".into());
        }
        let mut registry: Registry = serde_json::from_slice(&bytes)
            .map_err(|_| "Invalid workspace file; it will not be overwritten")?;
        registry.validate()?;
        let legacy = registry.version == 1;
        // Keep existing collection references while updating the original default label.
        if let Some(workspace) = registry
            .workspaces
            .iter_mut()
            .find(|workspace| legacy && workspace.id == 1 && workspace.name == "Local workspace")
        {
            workspace.name = "My Workspace".into();
        }
        if registry.version < 3 {
            registry.last_workspace_id = registry.workspaces.iter().map(|w| w.id).max().unwrap();
            registry.default_workspace_id = 1;
            registry.version = 3;
        }
        Ok(Self {
            path: Some(path),
            original: Some(bytes),
            registry,
        })
    }
    /// Reload references after another Desktop or MCP process has edited the registry.
    pub fn refresh(&mut self) -> Result<(), String> {
        if let Some(path) = &self.path {
            *self = Self::open(path.clone())?;
        }
        Ok(())
    }

    pub fn external_change(&self) -> Result<Option<Self>, String> {
        let Some(path) = &self.path else {
            return Ok(None);
        };
        let fresh = Self::open(path.clone())?;
        Ok((fresh.original != self.original).then_some(fresh))
    }

    fn check_revision(&self) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let current =
            match fs::symlink_metadata(path) {
                Ok(metadata) if metadata.is_file() && !metadata.permissions().readonly() => {
                    Some(fs::read(path).map_err(|error| error.kind().to_string())?)
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                _ => return Err(
                    "Workspace file is not writable or is a symlink; it will not be overwritten"
                        .into(),
                ),
            };
        if current != self.original {
            return Err("Workspace file changed externally. Restart the app to reload it".into());
        }
        Ok(())
    }
    pub fn update(
        &mut self,
        edit: impl FnOnce(&mut Registry) -> Result<(), String>,
    ) -> Result<Registry, String> {
        let mut registry = self.registry.clone();
        edit(&mut registry)?;
        registry.validate()?;
        if let Some(path) = &self.path {
            let parent = path.parent().ok_or("Invalid workspace storage location")?;
            fs::create_dir_all(parent).map_err(|error| error.kind().to_string())?;
            let lock = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(path.with_extension("lock"))
                .map_err(|error| error.kind().to_string())?;
            lock.lock().map_err(|error| error.kind().to_string())?;
            self.check_revision()?;
            let bytes = serde_json::to_vec_pretty(&registry).map_err(|error| error.to_string())?;
            if bytes.len() > 1024 * 1024 {
                return Err("Workspace references exceed 1 MiB".into());
            }
            let mut temporary = tempfile::NamedTempFile::new_in(parent)
                .map_err(|error| error.kind().to_string())?;
            temporary
                .write_all(&bytes)
                .and_then(|_| temporary.as_file().sync_all())
                .map_err(|error| error.kind().to_string())?;
            self.check_revision()?;
            temporary
                .persist(path)
                .map_err(|error| error.error.kind().to_string())?;
            self.original = Some(bytes);
        }
        self.registry = registry.clone();
        Ok(registry)
    }
}

#[cfg(test)]
mod tests;
