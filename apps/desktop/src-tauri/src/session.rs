use crate::recovery::{RecoverySnapshot, RecoveryStore, RecoveryView};
use crate::watcher::{CollectionChange, CollectionWatcher};
use crate::workspaces::{
    CollectionRef, DesktopWorkspaceSelection, Registry, RequestMoveLog, Store, document_fingerprint,
};
use crate::{dotenv, git};
use base64::Engine;
use nimblepost_core::{
    BundledEnvironmentRevision, CancellationToken, CheckedRun, CollectionIndex,
    DEFAULT_HISTORY_LIMIT, Document, DocumentKind, ExecutionContext, FieldEdit, History,
    HistoryEntry, LoadedRequest, MAX_HISTORY_LIMIT, RunOptions, RunOriginPolicy, RunPlanPreview,
    RunProgress, RunResult, RunRevision, RunStatus, VariablePreview, collection_index,
    create_collection, create_folder, create_folder_defaults, create_request_from_draft_with_edits,
    create_request_with_edits, delete_environment_with_revision, delete_request, duplicate_request,
    inherited_variables, load_defaults, load_environment, load_request, prepare_checked_run,
    read_collection_request, rename_folder, rename_request, save_document,
    visit_collection_requests, write_environment,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    io::ErrorKind,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Instant,
};

const CHUNK_BYTES: usize = 64 * 1024;
const MAX_SNAPSHOTS: usize = 8;
pub(crate) const MAX_DESKTOP_RUN_TASKS: usize = 100_000;
const MAX_RETAINED_RUNS: usize = 8;
const MAX_REVIEWED_PLANS: usize = 8;
const REVIEW_AGAIN: &str =
    "The saved files or run settings changed. Review the updated plan and start again.";
const MAX_AUTHORIZED_DATASETS: usize = 16;

#[derive(Default)]
pub struct Session {
    inner: Mutex<Inner>,
    operation: tokio::sync::Mutex<()>,
    active_git: Mutex<Option<(u32, CancellationToken)>>,
    history: Arc<Mutex<Option<History>>>,
    history_warning: Mutex<Option<String>>,
    workspaces: Arc<Mutex<Store>>,
    workspace_warning: Mutex<Option<String>>,
    recovery: Arc<Mutex<RecoveryStore>>,
    watcher: Mutex<CollectionWatcher>,
    run_state: Mutex<RunState>,
    run_datasets: Mutex<RunDatasets>,
}

#[derive(Default)]
struct RunState {
    active: Option<ActiveRun>,
    retained: BTreeMap<String, RetainedRun>,
    completion_order: VecDeque<String>,
    next_plan_id: u32,
    reviewed: BTreeMap<u32, ReviewedPlan>,
}

struct ActiveRun {
    plan_id: u32,
    id: String,
    token: CancellationToken,
    #[allow(dead_code)]
    workspace_id: u32,
    #[allow(dead_code)]
    root: PathBuf,
}

#[allow(dead_code)]
struct RetainedRun {
    workspace_id: u32,
    root: PathBuf,
    folder: Option<String>,
    result: RunResult,
}

#[derive(Default)]
struct RunDatasets {
    next_id: u32,
    files: BTreeMap<u32, PathBuf>,
}

#[derive(Default)]
struct Inner {
    root: Option<PathBuf>,
    read_only: bool,
    next_id: u64,
    active: Option<(u64, CancellationToken)>,
    responses: BTreeMap<u64, ResponseBody>,
    snapshots: BTreeMap<u64, (DocumentKind, Document)>,
    pending_delete: Option<(u64, Document)>,
    dotenv_files: Vec<(PathBuf, PathBuf)>,
}

impl Inner {
    fn register_dotenv(&mut self, root: &Path, path: &Path) -> Result<u32, String> {
        let index = self
            .dotenv_files
            .iter()
            .position(|(owner, file)| owner == root && file == path)
            .unwrap_or(self.dotenv_files.len());
        let id = u32::try_from(index).map_err(|_| "Too many .env files are attached")?;
        if index == self.dotenv_files.len() {
            self.dotenv_files.push((root.into(), path.into()));
        }
        Ok(id)
    }

    fn dotenv_path(&self, root: Option<&Path>, id: u32) -> Option<&Path> {
        self.dotenv_files
            .get(id as usize)
            .filter(|(owner, _)| Some(owner.as_path()) == root)
            .map(|(_, file)| file.as_path())
    }
}

struct ResponseBody {
    tab_id: Option<u64>,
    bytes: nimblepost_core::ResponseBody,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionView {
    name: String,
    root: String,
    history_key: String,
    requests: Vec<String>,
    folders: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    folder_names: BTreeMap<String, String>,
    environments: Vec<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    environment_colors: BTreeMap<String, String>,
    bundled: bool,
    read_only: bool,
    warning: Option<String>,
    missing: bool,
}

#[derive(Serialize)]
pub struct WorkspaceSummary {
    id: u32,
    name: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceView {
    workspaces: Vec<WorkspaceSummary>,
    active_workspace_id: u32,
    collections: Vec<CollectionView>,
    active_collection: Option<String>,
    warning: Option<String>,
    watch_warning: Option<String>,
    #[cfg(feature = "native-validation")]
    validation_plan: Option<serde_json::Value>,
}

#[derive(Default, Serialize)]
pub struct WorkspaceRefresh {
    workspace: Option<WorkspaceView>,
    pending: bool,
    environment: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestInspection {
    request: RequestView,
    changed: Option<bool>,
    content_changed: Option<bool>,
}

#[derive(Serialize)]
pub struct RelocatedRequest {
    path: String,
    request: RequestView,
}

#[derive(Serialize)]
pub struct RequestView {
    #[serde(rename = "filePath")]
    file_path: String,
    name: String,
    method: String,
    url: String,
    revision: u64,
    document: serde_json::Value,
    // WebView JSON numbers cannot round-trip every OpenCollection integer.
    #[serde(rename = "sourceDocument", skip_serializing_if = "Option::is_none")]
    source_document: Option<String>,
    diagnostics: Vec<String>,
}

#[derive(Serialize)]
pub struct RequestSummary {
    name: String,
    method: String,
}

#[derive(Serialize)]
pub struct RequestDeletion {
    revision: u64,
    name: String,
    #[serde(rename = "sourceDocument", skip_serializing_if = "Option::is_none")]
    source_document: Option<String>,
}

#[derive(Serialize)]
pub struct DefaultsRow {
    name: String,
    disabled: bool,
}

#[derive(Serialize)]
pub struct DefaultsSource {
    path: String,
    headers: Vec<DefaultsRow>,
    variables: Vec<DefaultsRow>,
    auth: Option<String>,
    options: Vec<&'static str>,
    #[serde(rename = "httpOptions")]
    http_options: serde_json::Value,
    scripts: Vec<String>,
    tests: Vec<DefaultsRow>,
}

impl DefaultsSource {
    fn from_document(root: &Path, doc: &Document) -> Self {
        let defaults = &doc.value()["request"];
        let http = &defaults["settings"]["http"];
        let rows = |key: &str| {
            defaults[key]
                .as_array()
                .into_iter()
                .flatten()
                .map(|row| DefaultsRow {
                    name: row["name"].as_str().unwrap_or_default().into(),
                    disabled: row["disabled"] == true,
                })
                .collect()
        };
        Self {
            path: doc
                .path()
                .strip_prefix(root)
                .unwrap_or(doc.path())
                .to_string_lossy()
                .into_owned(),
            headers: rows("headers"),
            variables: rows("variables"),
            auth: defaults["auth"]
                .as_str()
                .or(defaults["auth"]["type"].as_str())
                .map(str::to_owned),
            options: ["timeout", "followRedirects", "maxRedirects"]
                .into_iter()
                .filter(|name| {
                    let value = &http[*name];
                    !(value.is_null() || value == "inherit" || (*name == "timeout" && value == 0))
                })
                .collect(),
            http_options: serde_json::json!({
                "timeout": http["timeout"].as_u64().filter(|value| *value > 0).map(|value| value.to_string()),
                "followRedirects": http["followRedirects"].as_bool(),
                "maxRedirects": http["maxRedirects"].as_u64().filter(|value| *value <= 20).map(|value| value.to_string()),
            }),
            scripts: defaults["scripts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|row| row["type"].as_str().map(str::to_owned))
                .collect(),
            tests: doc.value()["extensions"]["nimblepost"]["assertions"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|row| DefaultsRow {
                    name: row["expression"]
                        .as_str()
                        .unwrap_or("[invalid expression]")
                        .into(),
                    disabled: row["disabled"] == true,
                })
                .collect(),
        }
    }
}

#[derive(Serialize)]
pub struct DefaultsView {
    path: String,
    document: RequestView,
    ancestors: Vec<DefaultsSource>,
    missing: bool,
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DraftLocation {
    root: Option<PathBuf>,
    folder: PathBuf,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SendInput {
    pub draft_location: Option<DraftLocation>,
    pub tab_id: Option<u64>,
    pub path: String,
    pub environment: Option<String>,
    pub dotenv_id: Option<u32>,
    pub method: String,
    pub url: String,
    pub base_url: String,
    #[serde(default)]
    pub revision: Option<u64>,
    #[serde(default)]
    pub edits: Vec<FieldEdit>,
    #[serde(default)]
    pub secrets: BTreeMap<String, String>,
    /// An untitled document, or a serialized Rust source with pending field edits.
    #[serde(default)]
    pub document: Option<serde_json::Value>,
    #[serde(default)]
    pub approved_origin: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveInput {
    pub revision: u64,
    pub edits: Vec<FieldEdit>,
}

fn default_run_iterations() -> usize {
    1
}

fn default_run_concurrency() -> usize {
    1
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunCollectionInput {
    pub root: PathBuf,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default = "default_run_iterations")]
    pub iterations: usize,
    #[serde(default)]
    pub dataset_id: Option<u32>,
    #[serde(default)]
    pub environments: Vec<String>,
    #[serde(default)]
    pub secrets: BTreeMap<String, BTreeMap<String, String>>,
    #[serde(default)]
    pub delay_ms: u64,
    #[serde(default)]
    pub fail_fast: bool,
    #[serde(default = "default_run_concurrency")]
    pub concurrency: usize,
    #[serde(default)]
    pub retries: usize,
    #[serde(default)]
    pub retry_delay_ms: u64,
    #[serde(default)]
    pub retry_mutations: bool,
    #[serde(default)]
    pub allow_scripts: bool,
    #[serde(default)]
    pub protected_environments: Vec<String>,
    #[serde(default)]
    pub approved_origins: BTreeMap<String, Vec<String>>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunDataset {
    pub id: u32,
    pub name: String,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunSummary {
    pub run_id: String,
    pub root: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    pub status: RunStatus,
    pub iterations: usize,
    pub delay_ms: u64,
    pub fail_fast: bool,
    pub concurrency: usize,
    pub retries: usize,
    pub retry_delay_ms: u64,
    pub environments: Vec<String>,
    pub planned: usize,
    pub executed: usize,
    pub passed: usize,
    pub failed: usize,
    pub errors: usize,
    pub cancelled: usize,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopRunPreview {
    pub plan_id: u32,
    #[serde(flatten)]
    pub plan: RunPlanPreview,
}

struct ReviewedPlan {
    cancelled_run: Option<String>,
    workspace_id: u32,
    root: PathBuf,
    folder: Option<String>,
    revision: RunRevision,
}

struct PreparedDesktopRun {
    workspace_id: u32,
    root: PathBuf,
    policy: RunOriginPolicy,
    checked: CheckedRun,
}

struct ActiveRunGuard<'a> {
    session: &'a Session,
    id: String,
}

impl Drop for ActiveRunGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.session.run_state.lock().unwrap();
        if state.active.as_ref().is_some_and(|run| run.id == self.id) {
            state.active = None;
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CreateRequestInput {
    pub name: String,
    #[serde(default)]
    pub collection_root: Option<PathBuf>,
    #[serde(default)]
    pub file_name: String,
    #[serde(default = "default_request_method")]
    pub method: String,
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub edits: Vec<FieldEdit>,
    /// An untitled document, or a serialized Rust source with pending field edits.
    #[serde(default)]
    pub document: Option<serde_json::Value>,
}

fn default_request_method() -> String {
    "GET".into()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RenameRequestInput {
    pub revision: u64,
    pub name: String,
    pub file_name: String,
}

#[derive(Serialize)]
pub struct RequestUpdate {
    collection: CollectionView,
    path: String,
    request: RequestView,
    #[serde(rename = "activationWarning", skip_serializing_if = "Option::is_none")]
    activation_warning: Option<String>,
}

impl CollectionView {
    fn from_index(index: CollectionIndex, read_only: bool) -> Self {
        Self {
            name: index.name,
            root: index.root.to_string_lossy().into(),
            history_key: HistoryEntry::collection_key(&index.root),
            requests: index.requests,
            folders: index.folders,
            folder_names: index.folder_names,
            environments: index.environments,
            environment_colors: index.environment_colors,
            bundled: index.bundled,
            read_only,
            warning: None,
            missing: false,
        }
    }
}

#[derive(Serialize)]
pub struct HistoryView {
    entries: Vec<HistoryEntry>,
    warning: Option<String>,
    retention: Option<HistoryRetention>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HistoryRetention {
    limit: usize,
    default_limit: usize,
    max_limit: usize,
}

impl HistoryView {
    fn from_history(history: Option<&History>, warning: Option<String>) -> Self {
        Self {
            entries: history
                .map(|history| history.entries().to_vec())
                .unwrap_or_default(),
            warning,
            retention: history.map(|history| HistoryRetention {
                limit: history.limit(),
                default_limit: DEFAULT_HISTORY_LIMIT,
                max_limit: MAX_HISTORY_LIMIT,
            }),
        }
    }
}

#[derive(Serialize)]
pub struct HeaderView {
    name: String,
    value: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResponseMeta {
    id: u64,
    status: u16,
    headers: Vec<HeaderView>,
    body_bytes: usize,
    elapsed_ms: u128,
    text: bool,
    history_warning: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    assertions: Vec<nimblepost_core::AssertionResult>,
}

struct ActiveGuard<'a> {
    session: &'a Session,
    id: u64,
}
impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        let mut inner = self.session.inner.lock().unwrap();
        if inner.active.as_ref().is_some_and(|(id, _)| *id == self.id) {
            inner.active = None;
        }
    }
}

impl Session {
    pub fn init_watcher(
        &self,
        selection: &DesktopWorkspaceSelection,
        callback: impl Fn(CollectionChange) + Send + 'static,
    ) {
        self.watcher
            .lock()
            .unwrap()
            .start(Some(selection.path().into()), callback);
        let registry = self.workspaces.lock().unwrap().registry.clone();
        self.sync_watcher(&registry);
    }
    fn sync_watcher(&self, registry: &Registry) {
        self.watcher.lock().unwrap().update(
            registry
                .active()
                .collections
                .iter()
                .map(|owner| owner.root.clone())
                .collect(),
        );
    }
    pub fn init_recovery(&self, path: PathBuf) {
        *self.recovery.lock().unwrap() = RecoveryStore::open(path);
    }
    pub async fn read_recovery(&self) -> RecoveryView {
        let mut view = self.recovery.lock().unwrap().view.clone();
        if let Some(snapshot) = &mut view.snapshot {
            let workspace = self.workspaces.lock().unwrap().registry.active().clone();
            for tab in &mut snapshot.tabs {
                let (Some(root), Some(path)) = (&tab.root, tab.dotenv_path.take()) else {
                    continue;
                };
                if snapshot.workspace_id != workspace.id
                    || !workspace
                        .collections
                        .iter()
                        .any(|owner| &owner.root == root)
                {
                    continue;
                }
                let Ok(name) = dotenv::file_name(&path) else {
                    continue;
                };
                let Ok(id) = self.inner.lock().unwrap().register_dotenv(root, &path) else {
                    continue;
                };
                tab.dotenv_id = Some(id);
                let files = view.dotenv_files.entry(root.clone()).or_default();
                if files.iter().any(|file| file.id == id) {
                    continue;
                }
                let keys = dotenv::read_attached(&path)
                    .await
                    .unwrap_or_default()
                    .into_keys()
                    .collect();
                files.push(dotenv::DotenvFile {
                    id,
                    path: path.to_string_lossy().into_owned(),
                    name: name.into(),
                    keys,
                });
            }
        }
        view
    }
    pub async fn save_recovery(&self, mut snapshot: RecoverySnapshot) -> Result<(), String> {
        {
            let inner = self.inner.lock().unwrap();
            for tab in &mut snapshot.tabs {
                if tab.dotenv_path.is_some() {
                    return Err("Recovery requires an attached .env file ID".into());
                }
                if let Some(id) = tab.dotenv_id.take() {
                    let path = inner
                        .dotenv_path(tab.root.as_deref(), id)
                        .ok_or("Attach the .env file to this collection before using it")?;
                    tab.dotenv_path = Some(path.to_owned());
                }
            }
        }
        let recovery = self.recovery.clone();
        tokio::task::spawn_blocking(move || recovery.lock().unwrap().save(snapshot))
            .await
            .map_err(|_| "Could not save recovery data")?
    }
    pub fn init_workspaces(&self, path: PathBuf) {
        match Store::open(path) {
            Ok(store) => *self.workspaces.lock().unwrap() = store,
            Err(error) => {
                *self.workspace_warning.lock().unwrap() =
                    Some(format!("Workspaces could not be loaded: {error}"))
            }
        }
    }
    fn ensure_idle(&self) -> Result<(), String> {
        if self.inner.lock().unwrap().active.is_some() {
            return Err(
                "Cancel the active request before switching collections or workspaces".into(),
            );
        }
        if self.run_state.lock().unwrap().active.is_some() {
            return Err(
                "Cancel the active collection run before switching collections or workspaces"
                    .into(),
            );
        }
        Ok(())
    }
    fn clear_collection(&self) {
        let mut inner = self.inner.lock().unwrap();
        inner.root = None;
        inner.read_only = false;
        inner.responses.clear();
        inner.snapshots.clear();
        inner.pending_delete = None;
    }
    async fn edit_workspaces(
        &self,
        edit: impl FnOnce(&mut Registry) -> Result<(), String> + Send + 'static,
    ) -> Result<Registry, String> {
        if let Some(warning) = self.workspace_warning.lock().unwrap().clone() {
            return Err(warning);
        }
        let store = self.workspaces.clone();
        let registry = tokio::task::spawn_blocking(move || store.lock().unwrap().update(edit))
            .await
            .map_err(|_| "Could not save workspace references")??;
        self.sync_watcher(&registry);
        Ok(registry)
    }
    async fn workspace_view(&self, registry: Registry, restore: bool) -> WorkspaceView {
        self.sync_watcher(&registry);
        let workspace = registry.active();
        let mut collections = vec![];
        // ponytail: sequential lazy indexing per collection; bounded parallel indexing if startup profiles require it.
        for reference in &workspace.collections {
            #[cfg(feature = "native-validation")]
            let timing = crate::validation::Stage::start("collection-index", 1);
            let index = collection_index(&reference.root).await.map_err(|error| {
                let missing = matches!(&error, nimblepost_core::Error::Io {
                    path, kind: ErrorKind::NotFound | ErrorKind::NotADirectory
                } if path == &reference.root);
                (missing, error.to_string())
            })
                .and_then(|index| if index.root == reference.root { Ok(index) } else {
                    Err((false, "Collection folder now points to a different location. Remove its reference and open it again".into()))
                });
            #[cfg(feature = "native-validation")]
            drop(timing);
            let view = match index {
                Ok(index) => CollectionView::from_index(index, reference.read_only),
                Err((missing, warning)) => CollectionView {
                    name: reference.name.clone(),
                    root: reference.root.to_string_lossy().into(),
                    history_key: HistoryEntry::collection_key(&reference.root),
                    read_only: reference.read_only,
                    requests: vec![],
                    folders: vec![],
                    folder_names: BTreeMap::new(),
                    environments: vec![],
                    environment_colors: BTreeMap::new(),
                    bundled: false,
                    warning: Some(warning),
                    missing,
                },
            };
            collections.push(view);
        }
        if restore {
            let selected = workspace.active_collection.as_ref().and_then(|root| {
                collections.iter().find(|collection| {
                    Path::new(&collection.root) == root && collection.warning.is_none()
                })
            });
            let mut inner = self.inner.lock().unwrap();
            let root = selected.map(|collection| PathBuf::from(&collection.root));
            if inner.root != root {
                inner.responses.retain(|_, body| body.tab_id.is_some());
                inner.snapshots.clear();
                inner.pending_delete = None;
            }
            inner.root = root;
            inner.read_only = selected.is_some_and(|collection| collection.read_only);
        }
        let active_collection = self
            .inner
            .lock()
            .unwrap()
            .root
            .as_ref()
            .map(|root| root.to_string_lossy().into());
        WorkspaceView {
            active_workspace_id: registry.active_workspace,
            workspaces: registry
                .workspaces
                .iter()
                .map(|workspace| WorkspaceSummary {
                    id: workspace.id,
                    name: workspace.name.clone(),
                })
                .collect(),
            collections,
            active_collection,
            warning: self.workspace_warning.lock().unwrap().clone(),
            watch_warning: self.watcher.lock().unwrap().warning.clone(),
            #[cfg(feature = "native-validation")]
            validation_plan: crate::validation::plan(),
        }
    }
    pub async fn refresh_collections(&self) -> Result<WorkspaceView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        let registry = self.workspaces.lock().unwrap().registry.clone();
        // Reading the tree must never switch the active root or invalidate draft revisions.
        Ok(self.workspace_view(registry, false).await)
    }

    pub async fn git_operation(&self, input: git::Request) -> Result<git::Reply, git::Error> {
        let _operation = self.operation.try_lock().map_err(|_| {
            git::Error::new(
                "busy",
                "Another collection operation is running. Try again.",
            )
        })?;
        let roots = self
            .workspaces
            .lock()
            .unwrap()
            .registry
            .active()
            .collections
            .iter()
            .filter(|owner| !owner.read_only)
            .map(|owner| owner.root.clone())
            .collect::<Vec<_>>();
        if !roots.contains(&input.root) {
            return Err(git::Error::new(
                "invalid-path",
                "Choose a writable collection in this workspace.",
            ));
        }
        let token = CancellationToken::new();
        *self.active_git.lock().unwrap() = Some((input.operation_id, token.clone()));
        struct ClearOnDrop<'a>(&'a Mutex<Option<(u32, CancellationToken)>>);
        impl Drop for ClearOnDrop<'_> {
            fn drop(&mut self) {
                self.0.lock().unwrap().take();
            }
        }
        let _active = ClearOnDrop(&self.active_git);
        let drafts = input
            .checkout_draft_files
            .into_iter()
            .filter(|file| {
                roots.iter().any(|root| file.strip_prefix(root).is_ok_and(|relative| {
                    !relative.as_os_str().is_empty() && relative.components().all(|part| {
                        matches!(part, std::path::Component::Normal(name) if !name.eq_ignore_ascii_case(".git"))
                    })
                }))
            })
            .collect::<Vec<_>>();
        let mut reply = git::execute(&input.root, input.action, token, &drafts).await?;
        reply.set_checkout_drafts(&drafts);
        Ok(reply)
    }

    pub fn cancel_git(&self, operation_id: u32) {
        if let Some((id, token)) = self.active_git.lock().unwrap().as_ref()
            && *id == operation_id
        {
            token.cancel();
        }
    }

    pub async fn inspect_request(
        &self,
        root: PathBuf,
        path: String,
        revision: u64,
        reopen: bool,
    ) -> Result<RequestInspection, String> {
        let _operation = if reopen {
            let operation = self
                .operation
                .try_lock()
                .map_err(|_| "Another operation is running")?;
            if self.root()? != root {
                return Err("Collection is not selected".into());
            }
            Some(operation)
        } else {
            None
        };
        if !self
            .workspaces
            .lock()
            .unwrap()
            .registry
            .active()
            .collections
            .iter()
            .any(|owner| owner.root == root)
        {
            return Err("Collection is not in the active workspace".into());
        }
        if tokio::fs::canonicalize(&root)
            .await
            .map_err(|error| format!("Could not access the collection folder ({})", error.kind()))?
            != root
        {
            return Err("Collection folder now points to a different location".into());
        }
        let relative = Path::new(&path);
        if relative.is_absolute()
            || relative
                .components()
                .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return Err("Select a request inside the collection".into());
        }
        let document = read_collection_request(&root, relative)
            .await
            .map_err(|error| error.to_string())?;
        if document.value()["info"]["type"] != "http" {
            return Err("Select an HTTP request".into());
        }
        let (changed, content_changed) = self
            .inner
            .lock()
            .unwrap()
            .snapshots
            .get(&revision)
            .filter(|(_, original)| original.path() == document.path())
            .map(|(_, original)| {
                (
                    Some(!original.same_revision(&document)),
                    Some(original.value() != document.value()),
                )
            })
            .unwrap_or_default();
        let request = if reopen {
            self.snapshot(DocumentKind::HttpRequest, document)
        } else {
            Self::request_view(DocumentKind::HttpRequest, &document, 0)
        };
        Ok(RequestInspection {
            request,
            changed,
            content_changed,
        })
    }
    pub async fn follow_request_move(
        &self,
        moves: &RequestMoveLog,
        root: PathBuf,
        path: String,
        source: String,
        reopen: bool,
    ) -> Result<Option<RelocatedRequest>, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        if !self
            .workspaces
            .lock()
            .unwrap()
            .registry
            .active()
            .collections
            .iter()
            .any(|item| item.root == root)
        {
            return Ok(None);
        }
        let original = PathBuf::from(path);
        if original.as_os_str().is_empty()
            || original
                .components()
                .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return Ok(None);
        }
        if !tokio::fs::canonicalize(&root)
            .await
            .is_ok_and(|canonical| canonical == root)
        {
            return Ok(None);
        }
        if !matches!(tokio::fs::symlink_metadata(root.join(&original)).await, Err(error) if error.kind() == ErrorKind::NotFound)
        {
            return Ok(None);
        }
        let mut path = original.clone();
        let mut fingerprint = document_fingerprint(&source);
        for change in moves.read().map_err(|error| error.kind().to_string())? {
            if let Some(next) = change.destination(&root, &path, &fingerprint) {
                (path, fingerprint) = next;
            }
        }
        if path == original {
            return Ok(None);
        }
        let Ok(document) = read_collection_request(&root, &path).await else {
            return Ok(None);
        };
        if document.value()["info"]["type"] != "http"
            || document_fingerprint(&document.value().to_string()) != fingerprint
        {
            return Ok(None);
        }
        let request = if reopen && self.root().as_ref().is_ok_and(|current| *current == root) {
            self.snapshot(DocumentKind::HttpRequest, document)
        } else {
            Self::request_view(DocumentKind::HttpRequest, &document, 0)
        };
        let path = path
            .components()
            .map(|part| part.as_os_str().to_string_lossy())
            .collect::<Vec<_>>()
            .join("/");
        Ok(Some(RelocatedRequest { path, request }))
    }

    pub async fn read_workspace(&self) -> Result<WorkspaceView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        self.ensure_idle()?;
        let registry = {
            let mut store = self.workspaces.lock().unwrap();
            store.refresh()?;
            store.registry.clone()
        };
        Ok(self.workspace_view(registry, true).await)
    }
    pub async fn refresh_workspace_registry(
        &self,
        allow_switch: bool,
    ) -> Result<WorkspaceRefresh, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        self.ensure_idle()?;
        let current_root = self.inner.lock().unwrap().root.clone();
        let (registry, switched) = {
            let mut store = self.workspaces.lock().unwrap();
            let Some(fresh) = store.external_change()? else {
                return Ok(WorkspaceRefresh::default());
            };
            let active = fresh.registry.active();
            let switched = active.id != store.registry.active_workspace
                || current_root
                    .as_ref()
                    .is_some_and(|root| !active.collections.iter().any(|item| &item.root == root));
            if switched && !allow_switch {
                return Ok(WorkspaceRefresh {
                    pending: true,
                    ..Default::default()
                });
            }
            let registry = fresh.registry.clone();
            *store = fresh;
            (registry, switched)
        };
        if switched {
            self.clear_collection();
        }
        Ok(WorkspaceRefresh {
            workspace: Some(self.workspace_view(registry, switched).await),
            ..Default::default()
        })
    }

    pub async fn apply_workspace_selection(
        &self,
        selection: DesktopWorkspaceSelection,
        allow_switch: bool,
    ) -> Result<WorkspaceRefresh, String> {
        if !allow_switch {
            return Ok(WorkspaceRefresh {
                pending: selection.pending()?,
                ..Default::default()
            });
        }
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        self.ensure_idle()?;
        if let Some(warning) = self.workspace_warning.lock().unwrap().clone() {
            return Err(warning);
        }
        let store = self.workspaces.clone();
        let previous_workspace = store.lock().unwrap().registry.active_workspace;
        let applied =
            tokio::task::spawn_blocking(move || selection.apply(&mut store.lock().unwrap()))
                .await
                .map_err(|_| "Could not open the workspace requested by MCP")??;
        let Some(applied) = applied else {
            return Ok(WorkspaceRefresh::default());
        };
        let switched = applied.registry.active_workspace != previous_workspace
            || applied.registry.active().active_collection != self.inner.lock().unwrap().root;
        if switched {
            self.clear_collection();
        }
        Ok(WorkspaceRefresh {
            workspace: Some(self.workspace_view(applied.registry, switched).await),
            environment: applied.environment,
            pending: false,
        })
    }
    pub async fn create_workspace(&self, name: String) -> Result<WorkspaceView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        self.ensure_idle()?;
        let registry = self
            .edit_workspaces(move |registry| registry.create(name))
            .await?;
        self.clear_collection();
        Ok(self.workspace_view(registry, true).await)
    }
    pub async fn select_workspace(&self, id: u32) -> Result<WorkspaceView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        self.ensure_idle()?;
        let registry = self
            .edit_workspaces(move |registry| {
                if !registry
                    .workspaces
                    .iter()
                    .any(|workspace| workspace.id == id)
                {
                    return Err("Workspace not found".into());
                }
                registry.active_workspace = id;
                Ok(())
            })
            .await?;
        self.clear_collection();
        Ok(self.workspace_view(registry, true).await)
    }
    pub async fn rename_workspace(&self, id: u32, name: String) -> Result<WorkspaceView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        self.ensure_idle()?;
        let registry = self
            .edit_workspaces(move |registry| registry.rename(id, name))
            .await?;
        Ok(self.workspace_view(registry, true).await)
    }
    pub async fn remove_workspace(&self, id: u32) -> Result<WorkspaceView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        self.ensure_idle()?;
        let was_active = self.workspaces.lock().unwrap().registry.active_workspace == id;
        let registry = self
            .edit_workspaces(move |registry| registry.remove(id))
            .await?;
        if was_active {
            self.clear_collection();
        }
        Ok(self.workspace_view(registry, true).await)
    }
    pub async fn select_collection(&self, root: PathBuf) -> Result<CollectionView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        self.ensure_idle()?;
        let reference = self
            .workspaces
            .lock()
            .unwrap()
            .registry
            .active()
            .collections
            .iter()
            .find(|collection| collection.root == root)
            .cloned()
            .ok_or("Collection is not in the active workspace")?;
        let index = collection_index(root)
            .await
            .map_err(|error| error.to_string())?;
        if index.root != reference.root {
            return Err("Collection folder now points to a different location. Remove its reference and open it again".into());
        }
        self.adopt_collection(index, reference.read_only).await
    }
    pub async fn remove_collection(
        &self,
        root: PathBuf,
        missing_only: bool,
    ) -> Result<WorkspaceView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        self.ensure_idle()?;
        if missing_only
            && !tokio::fs::metadata(&root).await.is_err_and(|error| {
                matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
            })
        {
            return Err("The collection folder is available again or could not be checked. Refresh collections and try again.".into());
        }
        let restore = !missing_only || self.inner.lock().unwrap().root.as_ref() == Some(&root);
        let registry = self
            .edit_workspaces(move |registry| {
                let workspace = registry.active_mut();
                if !workspace
                    .collections
                    .iter()
                    .any(|collection| collection.root == root)
                {
                    return Err("Collection is not in the active workspace".into());
                }
                workspace
                    .collections
                    .retain(|collection| collection.root != root);
                if workspace.active_collection.as_ref() == Some(&root) {
                    workspace.active_collection = if missing_only {
                        None
                    } else {
                        workspace
                            .collections
                            .first()
                            .map(|collection| collection.root.clone())
                    };
                }
                Ok(())
            })
            .await?;
        Ok(self.workspace_view(registry, restore).await)
    }

    pub async fn open(&self, root: PathBuf) -> Result<CollectionView, String> {
        self.open_with_access(root, false).await
    }
    pub async fn open_example(&self, root: PathBuf) -> Result<CollectionView, String> {
        self.open_with_access(root, true).await
    }
    async fn open_with_access(
        &self,
        root: PathBuf,
        read_only: bool,
    ) -> Result<CollectionView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        let index = collection_index(root).await.map_err(|e| e.to_string())?;
        self.adopt_collection(index, read_only).await
    }

    async fn adopt_collection(
        &self,
        index: CollectionIndex,
        read_only: bool,
    ) -> Result<CollectionView, String> {
        self.register_collection(&index, read_only, true).await?;
        Ok(CollectionView::from_index(index, read_only))
    }

    async fn register_collection(
        &self,
        index: &CollectionIndex,
        read_only: bool,
        activate: bool,
    ) -> Result<(), String> {
        self.ensure_idle()?;
        let reference = CollectionRef {
            root: index.root.clone(),
            name: index.name.clone(),
            read_only,
        };
        self.edit_workspaces(move |registry| {
            if activate {
                registry.attach(reference);
            } else {
                registry.register(reference);
            }
            Ok(())
        })
        .await?;
        if activate {
            let mut inner = self.inner.lock().unwrap();
            inner.root = Some(index.root.clone());
            inner.read_only = read_only;
            inner.responses.retain(|_, body| body.tab_id.is_some());
            inner.snapshots.clear();
            inner.pending_delete = None;
        }
        Ok(())
    }

    pub async fn create_collection(
        &self,
        parent: PathBuf,
        name: String,
        folder: String,
        activate: bool,
    ) -> Result<CollectionView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        if self.inner.lock().unwrap().active.is_some() {
            return Err("Cancel the active request before creating a collection".into());
        }
        if let Some(warning) = self.workspace_warning.lock().unwrap().clone() {
            return Err(warning);
        }
        let root = create_collection(parent, name, folder)
            .await
            .map_err(|e| e.to_string())?;
        let index = collection_index(root).await.map_err(|e| e.to_string())?;
        let created_path = index.root.display().to_string();
        self.register_collection(&index, false, activate).await.map_err(|error| format!("Collection created at {created_path}, but could not be added to the workspace: {error}"))?;
        Ok(CollectionView::from_index(index, false))
    }

    pub async fn import_collection(
        &self,
        publish: impl FnOnce() -> Result<PathBuf, String> + Send + 'static,
    ) -> Result<CollectionView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        self.ensure_idle()?;
        if let Some(warning) = self.workspace_warning.lock().unwrap().clone() {
            return Err(warning);
        }
        let root = tokio::task::spawn_blocking(publish)
            .await
            .map_err(|_| "The collection could not be imported")??;
        let attach_error = |error: String| {
            format!(
                "Collection created at {}, but could not be added to the workspace: {error}",
                root.display()
            )
        };
        let index = collection_index(&root)
            .await
            .map_err(|error| attach_error(error.to_string()))?;
        self.adopt_collection(index, false)
            .await
            .map_err(attach_error)
    }

    pub async fn create_request(&self, input: CreateRequestInput) -> Result<RequestUpdate, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        let (root, activate) = if let Some(root) = input.collection_root {
            self.ensure_idle()?;
            if !self
                .workspaces
                .lock()
                .unwrap()
                .registry
                .active()
                .collections
                .iter()
                .any(|owner| owner.root == root && !owner.read_only)
            {
                return Err("Choose a writable collection in this workspace".into());
            }
            let activate = self.inner.lock().unwrap().root.as_ref() != Some(&root);
            (root, activate)
        } else {
            (self.writable_root()?, false)
        };
        let index = collection_index(&root).await.map_err(|e| e.to_string())?;
        if index.root != root {
            return Err("Collection folder now points to a different location".into());
        }
        let document = if let Some(document) = input.document {
            if (!document.is_string() && !input.edits.is_empty()) || !input.file_name.is_empty() {
                return Err("A complete draft cannot also supply field edits or a filename".into());
            }
            create_request_from_draft_with_edits(
                root,
                input.folder,
                input.name,
                document,
                input.edits,
            )
            .await
        } else {
            create_request_with_edits(
                root,
                input.folder,
                input.name,
                input.file_name,
                input.method,
                input.url,
                input.edits,
            )
            .await
        }
        .map_err(|e| e.to_string())?;
        let activation_warning = if activate {
            self.register_collection(&index, false, true).await.err()
        } else {
            None
        };
        Ok(self.request_update(index, document, None, activation_warning))
    }

    fn writable_root(&self) -> Result<PathBuf, String> {
        let inner = self.inner.lock().unwrap();
        if inner.read_only {
            return Err(
                "Included examples are read-only. Create or open a collection to make changes"
                    .into(),
            );
        }
        if inner.active.is_some() {
            return Err("Cancel the active request before changing the collection".into());
        }
        inner.root.clone().ok_or("Open a collection first".into())
    }

    fn request_update(
        &self,
        mut index: CollectionIndex,
        document: Document,
        replaced: Option<&Path>,
        activation_warning: Option<String>,
    ) -> RequestUpdate {
        let path = document
            .path()
            .strip_prefix(&index.root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        if let Some(replaced) = replaced {
            let old = replaced
                .strip_prefix(&index.root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            index.requests.retain(|path| *path != old);
        }
        if !index.requests.contains(&path) {
            index.requests.push(path.clone());
        }
        index.requests.sort();
        let request = if activation_warning.is_some() {
            Self::request_view(DocumentKind::HttpRequest, &document, 0)
        } else {
            self.snapshot(DocumentKind::HttpRequest, document)
        };
        RequestUpdate {
            collection: CollectionView::from_index(index, false),
            path,
            request,
            activation_warning,
        }
    }

    pub async fn create_folder(
        &self,
        parent: String,
        name: String,
        folder: String,
    ) -> Result<CollectionView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        let root = self.writable_root()?;
        let mut index = collection_index(&root).await.map_err(|e| e.to_string())?;
        let path = create_folder(root, parent, name, folder)
            .await
            .map_err(|e| e.to_string())?;
        index.folders.push(
            path.strip_prefix(&index.root)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/"),
        );
        index.folders.sort();
        Ok(CollectionView::from_index(index, false))
    }

    pub async fn rename_folder(
        &self,
        folder: String,
        name: String,
    ) -> Result<CollectionView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        let root = self.writable_root()?;
        let mut index = collection_index(&root).await.map_err(|e| e.to_string())?;
        if !index.folders.contains(&folder) {
            return Err("Select an indexed collection folder".into());
        }
        let renamed = rename_folder(root.clone(), folder.clone(), name)
            .await
            .map_err(|e| e.to_string())?;
        let destination = renamed
            .strip_prefix(&root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        let prefix = format!("{folder}/");
        for path in index.folders.iter_mut().chain(index.requests.iter_mut()) {
            if *path == folder {
                *path = destination.clone();
            } else if let Some(tail) = path.strip_prefix(&prefix) {
                *path = format!("{destination}/{tail}");
            }
        }
        index.folders.sort();
        index.requests.sort();
        self.inner
            .lock()
            .unwrap()
            .snapshots
            .retain(|_, (_, doc)| !doc.path().starts_with(root.join(&folder)));
        Ok(CollectionView::from_index(index, false))
    }

    pub async fn rename_request(&self, input: RenameRequestInput) -> Result<RequestUpdate, String> {
        self.copy_request(input, true).await
    }

    pub async fn prepare_request_delete(
        &self,
        path: &str,
        editor_revision: u64,
        inspect_source: bool,
        allow_expired: bool,
    ) -> Result<RequestDeletion, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        let root = self.writable_root()?;
        let snapshot = if editor_revision == 0 {
            None
        } else {
            let inner = self.inner.lock().unwrap();
            match inner.snapshots.get(&editor_revision) {
                Some((DocumentKind::HttpRequest, original)) => Some(original.clone()),
                Some(_) => return Err("Select an HTTP request".into()),
                None if allow_expired => None,
                None => return Err("This document revision expired. Reload it".into()),
            }
        };
        let document = match snapshot {
            Some(document) => document,
            None => read_collection_request(&root, Path::new(path))
                .await
                .map_err(|e| e.to_string())?,
        };
        if document.path() != root.join(path) || document.value()["info"]["type"] != "http" {
            return Err("Select an HTTP request".into());
        }
        let name = document.value()["info"]["name"]
            .as_str()
            .unwrap_or("Untitled")
            .to_owned();
        let source_document = inspect_source.then(|| document.value().to_string());
        let mut inner = self.inner.lock().unwrap();
        inner.next_id += 1;
        let revision = inner.next_id;
        inner.pending_delete = Some((revision, document));
        Ok(RequestDeletion {
            revision,
            name,
            source_document,
        })
    }

    pub fn cancel_request_delete(&self, revision: u64) {
        let mut inner = self.inner.lock().unwrap();
        if inner
            .pending_delete
            .as_ref()
            .is_some_and(|(id, _)| *id == revision)
        {
            inner.pending_delete = None;
        }
    }

    pub async fn delete_request(&self, revision: u64) -> Result<CollectionView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        let root = self.writable_root()?;
        let mut index = collection_index(&root).await.map_err(|e| e.to_string())?;
        let original = self
            .inner
            .lock()
            .unwrap()
            .pending_delete
            .as_ref()
            .filter(|(id, _)| *id == revision)
            .map(|(_, document)| document.clone())
            .ok_or("This delete confirmation expired. Reopen it")?;
        let path = original.path().to_owned();
        let relative = path
            .strip_prefix(&root)
            .map_err(|_| "The request belongs to another collection")?
            .to_string_lossy()
            .replace('\\', "/");
        if !index.requests.contains(&relative) {
            return Err("Select an indexed HTTP request".into());
        }
        delete_request(root, original)
            .await
            .map_err(|e| e.to_string())?;
        self.cancel_request_delete(revision);
        index.requests.retain(|request| *request != relative);
        self.inner
            .lock()
            .unwrap()
            .snapshots
            .retain(|_, (_, doc)| doc.path() != path);
        Ok(CollectionView::from_index(index, false))
    }

    pub async fn duplicate_request(
        &self,
        input: RenameRequestInput,
    ) -> Result<RequestUpdate, String> {
        self.copy_request(input, false).await
    }

    async fn copy_request(
        &self,
        input: RenameRequestInput,
        rename: bool,
    ) -> Result<RequestUpdate, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        let root = self.writable_root()?;
        let index = collection_index(&root).await.map_err(|e| e.to_string())?;
        let (kind, original, _) = self.draft(input.revision, &[])?;
        if kind != DocumentKind::HttpRequest {
            return Err("Select an HTTP request".into());
        }
        let old = original.path().to_owned();
        let document = if rename {
            rename_request(root, original, input.name, input.file_name).await
        } else {
            duplicate_request(root, original, input.name, input.file_name).await
        }
        .map_err(|e| e.to_string())?;
        if rename {
            self.inner.lock().unwrap().snapshots.remove(&input.revision);
        }
        Ok(self.request_update(index, document, rename.then_some(old.as_path()), None))
    }

    fn root(&self) -> Result<PathBuf, String> {
        self.inner
            .lock()
            .unwrap()
            .root
            .clone()
            .ok_or_else(|| "Open a collection first".into())
    }

    pub async fn request_summaries(
        &self,
        root: PathBuf,
        paths: Vec<String>,
    ) -> Result<BTreeMap<String, RequestSummary>, String> {
        #[cfg(feature = "native-validation")]
        let _timing = crate::validation::Stage::start("summaries-read", paths.len());
        if paths.len() > 128 {
            return Err("Read at most 128 request summaries at a time".into());
        }
        if !self
            .workspaces
            .lock()
            .unwrap()
            .registry
            .active()
            .collections
            .iter()
            .any(|collection| collection.root == root)
        {
            return Err("Collection is not in the active workspace".into());
        }
        if tokio::fs::canonicalize(&root)
            .await
            .map_err(|error| error.to_string())?
            != root
        {
            return Err("Collection folder now points to a different location".into());
        }
        let mut summaries = BTreeMap::new();
        visit_collection_requests(&root, &paths, |path, document| {
            let value = document.value();
            if value["info"]["type"] != "http" {
                return;
            }
            let Some(method) = value["http"]["method"]
                .as_str()
                .filter(|method| !method.is_empty())
            else {
                return;
            };
            summaries.insert(
                path.to_owned(),
                RequestSummary {
                    name: value["info"]["name"]
                        .as_str()
                        .filter(|name| !name.trim().is_empty())
                        .map(str::to_owned)
                        .unwrap_or_else(|| {
                            Path::new(path)
                                .file_stem()
                                .unwrap_or_default()
                                .to_string_lossy()
                                .into()
                        }),
                    method: method.to_ascii_uppercase(),
                },
            );
        })
        .await
        .map_err(|error| error.to_string())?;
        Ok(summaries)
    }

    pub async fn read_request(&self, path: &str) -> Result<RequestView, String> {
        #[cfg(feature = "native-validation")]
        let _timing = crate::validation::Stage::start("request-read", 1);
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        let document = read_collection_request(&self.root()?, Path::new(path))
            .await
            .map_err(|e| e.to_string())?;
        if document.value()["info"]["type"] != "http" {
            return Err("Select an HTTP request".into());
        }
        Ok(self.snapshot(DocumentKind::HttpRequest, document))
    }

    pub(crate) fn check_agent_location(&self, workspace: u32, root: &Path) -> Result<(), String> {
        let store = self.workspaces.lock().unwrap();
        if store.registry.active_workspace != workspace
            || !store
                .registry
                .active()
                .collections
                .iter()
                .any(|c| c.root == root)
            || self.root()? != root
        {
            return Err("Open the proposal's workspace and collection first.".into());
        }
        Ok(())
    }
    pub(crate) fn agent_snapshot(&self, document: Document) -> RequestView {
        self.snapshot(DocumentKind::HttpRequest, document)
    }
    fn snapshot(&self, kind: DocumentKind, document: Document) -> RequestView {
        let mut inner = self.inner.lock().unwrap();
        inner.next_id += 1;
        let revision = inner.next_id;
        inner.snapshots.retain(|_, (old_kind, old)| {
            old.path() != document.path()
                && !(kind == DocumentKind::Environment && *old_kind == DocumentKind::Environment)
        });
        let view = Self::request_view(kind, &document, revision);
        inner.snapshots.insert(revision, (kind, document));
        // Defaults revisions are owned by their tabs. Only requests rotate through
        // the cache, sharing its budget with the single environment editor.
        let cached = inner.snapshots.values().filter(|(kind, _)| {
            matches!(kind, DocumentKind::HttpRequest | DocumentKind::Environment)
        });
        if cached.count() > MAX_SNAPSHOTS {
            let oldest = inner
                .snapshots
                .iter()
                .find_map(|(&id, (kind, _))| (*kind == DocumentKind::HttpRequest).then_some(id));
            if let Some(id) = oldest {
                inner.snapshots.remove(&id);
            }
        }
        view
    }

    fn request_view(kind: DocumentKind, document: &Document, revision: u64) -> RequestView {
        let value = document.value().clone();
        RequestView {
            source_document: (kind == DocumentKind::HttpRequest).then(|| value.to_string()),
            file_path: document.file_path().to_string_lossy().into(),
            revision,
            name: value["info"]["name"]
                .as_str()
                .or(value["name"].as_str())
                .unwrap_or("Untitled")
                .into(),
            method: value["http"]["method"].as_str().unwrap_or("GET").into(),
            url: value["http"]["url"].as_str().unwrap_or("").into(),
            diagnostics: document.diagnostics(kind),
            document: value,
        }
    }

    fn draft(
        &self,
        revision: u64,
        edits: &[FieldEdit],
    ) -> Result<(DocumentKind, Document, Document), String> {
        let (kind, original) = self
            .inner
            .lock()
            .unwrap()
            .snapshots
            .get(&revision)
            .cloned()
            .ok_or("This document revision expired. Reload it")?;
        let root = self.root()?;
        if !original.path().starts_with(&root) {
            return Err("The document belongs to another collection".into());
        }
        let edited = original.edited(kind, edits).map_err(|e| e.to_string())?;
        Ok((kind, original, edited))
    }

    pub async fn read_environment(
        &self,
        name: &str,
        inspect_only: bool,
    ) -> Result<RequestView, String> {
        #[cfg(feature = "native-validation")]
        let _timing = crate::validation::Stage::start("environment-read", 1);
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        let document = load_environment(&self.root()?, name)
            .await
            .map_err(|e| e.to_string())?;
        Ok(self.environment_view(document, inspect_only))
    }

    fn environment_view(&self, document: Document, inspect_only: bool) -> RequestView {
        if inspect_only {
            Self::request_view(DocumentKind::Environment, &document, 0)
        } else {
            self.snapshot(DocumentKind::Environment, document)
        }
    }

    pub fn release_editor_revision(&self, revision: u64) {
        let mut inner = self.inner.lock().unwrap();
        if matches!(
            inner.snapshots.get(&revision),
            Some((
                DocumentKind::Environment | DocumentKind::Collection | DocumentKind::Folder,
                _
            ))
        ) {
            inner.snapshots.remove(&revision);
        }
    }

    pub(crate) async fn attach_dotenv(&self, path: PathBuf) -> Result<dotenv::DotenvFile, String> {
        let root = self.root()?;
        let name = dotenv::file_name(&path)?.to_owned();
        let values = dotenv::read_dotenv(&path).await?;
        let path = tokio::fs::canonicalize(path)
            .await
            .map_err(|_| "The .env file could not be attached")?;
        let mut inner = self.inner.lock().unwrap();
        if inner.root.as_ref() != Some(&root) {
            return Err("The collection changed before the .env file was attached".into());
        }
        Ok(dotenv::DotenvFile {
            id: inner.register_dotenv(&root, &path)?,
            path: path.to_string_lossy().into_owned(),
            name,
            keys: values.into_keys().collect(),
        })
    }

    async fn load_dotenv_environment(
        &self,
        root: Option<&Path>,
        id: u32,
        loaded: &mut LoadedRequest,
    ) -> nimblepost_core::Result<BTreeMap<String, String>> {
        let config_error = |message: &'static str| nimblepost_core::Error::Config {
            path: loaded.request.path().into(),
            field: "environment".into(),
            message,
        };
        let path = self
            .inner
            .lock()
            .unwrap()
            .dotenv_path(root, id)
            .map(Path::to_owned)
            .ok_or_else(|| {
                config_error("Attach the .env file to this collection before using it")
            })?;
        let values = dotenv::read_attached(&path).await.map_err(config_error)?;
        let declarations: Vec<_> = values
            .keys()
            .map(|key| serde_json::json!({"name":key,"secret":true,"type":"string"}))
            .collect();
        let name = dotenv::file_name(&path).map_err(|_| config_error("Invalid .env file name"))?;
        let environment = Document::from_yaml(
            name,
            serde_json::json!({
                "name": name, "variables": declarations
            })
            .to_string(),
        )?;
        loaded.set_dotenv_environment(environment)?;
        Ok(values)
    }

    pub async fn read_variable_context(
        &self,
        path: Option<&str>,
        location: Option<&DraftLocation>,
        environment: Option<&str>,
        dotenv_id: Option<u32>,
    ) -> Result<Vec<VariablePreview>, String> {
        #[cfg(feature = "native-validation")]
        let _timing = crate::validation::Stage::start("variables-read", 1);
        let root = self.inner.lock().unwrap().root.clone();
        let Some(root) = root else {
            return Ok(Vec::new());
        };
        // Read-only metadata does not create snapshots or block Send/Save.
        if environment.is_some() && dotenv_id.is_some() {
            return Err("Select one environment at a time".into());
        }
        let mut loaded = Self::load_request_context(&root, path, location, environment).await?;
        if let Some(id) = dotenv_id {
            self.load_dotenv_environment(Some(&root), id, &mut loaded)
                .await
                .map_err(|e| e.to_string())?;
        }
        inherited_variables(&loaded).map_err(|e| e.to_string())
    }
    async fn load_transient(
        root: Option<&Path>,
        location: Option<&DraftLocation>,
        document: Document,
        environment: Option<&str>,
    ) -> nimblepost_core::Result<LoadedRequest> {
        if let Some(location) = location {
            let Some(root) = root.filter(|root| Some(*root) == location.root.as_deref()) else {
                return Err(nimblepost_core::Error::Config {
                    path: PathBuf::new(),
                    field: "folder".into(),
                    message: "The draft collection is unavailable. Save the draft to choose a new location.",
                });
            };
            return LoadedRequest::in_folder(root, &location.folder, document, environment).await;
        }
        match root {
            Some(root) => LoadedRequest::in_collection(root, document, environment).await,
            None => LoadedRequest::standalone(document),
        }
    }

    async fn load_request_context(
        root: &Path,
        path: Option<&str>,
        location: Option<&DraftLocation>,
        environment: Option<&str>,
    ) -> Result<LoadedRequest, String> {
        if let Some(path) = path {
            load_request(root, path, environment).await
        } else {
            let document = Document::from_yaml(
                root.join("Untitled.yml"),
                r#"{"info":{"name":"Untitled","type":"http"},"http":{"method":"GET","url":""}}"#,
            )
            .map_err(|e| e.to_string())?;
            Self::load_transient(Some(root), location, document, environment).await
        }
        .map_err(|e| e.to_string())
    }

    pub async fn read_request_sources(
        &self,
        path: Option<&str>,
        location: Option<&DraftLocation>,
    ) -> Result<Vec<DefaultsSource>, String> {
        let root = self.inner.lock().unwrap().root.clone();
        let Some(root) = root else {
            return Ok(Vec::new());
        };
        let context = Self::load_request_context(&root, path, location, None).await?;
        Ok(context
            .defaults()
            .iter()
            .map(|doc| DefaultsSource::from_document(&root, doc))
            .collect())
    }

    pub async fn read_defaults(
        &self,
        folder: &Path,
        inspect_only: bool,
    ) -> Result<DefaultsView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        let root = self.root()?;
        let scope = load_defaults(&root, folder)
            .await
            .map_err(|e| e.to_string())?;
        let path = scope
            .document
            .path()
            .strip_prefix(&root)
            .unwrap_or(scope.document.path())
            .to_string_lossy()
            .into_owned();
        let ancestors = scope
            .ancestors
            .iter()
            .map(|doc| DefaultsSource::from_document(&root, doc))
            .collect();
        let kind = if folder.as_os_str().is_empty() {
            DocumentKind::Collection
        } else {
            DocumentKind::Folder
        };
        let document = if scope.missing || inspect_only {
            Self::request_view(kind, &scope.document, 0)
        } else {
            self.snapshot(kind, scope.document)
        };
        Ok(DefaultsView {
            path,
            document,
            ancestors,
            missing: scope.missing,
        })
    }

    pub async fn create_folder_defaults(
        &self,
        folder: PathBuf,
        edits: Vec<FieldEdit>,
    ) -> Result<RequestView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        if self.inner.lock().unwrap().read_only {
            return Err(
                "Included examples are read-only. Open a collection folder to save changes".into(),
            );
        }
        let document = create_folder_defaults(self.root()?, folder, edits)
            .await
            .map_err(|e| e.to_string())?;
        Ok(self.snapshot(DocumentKind::Folder, document))
    }

    pub async fn create_environment(
        &self,
        name: String,
        inspect_only: bool,
        copy_revision: Option<u64>,
    ) -> Result<RequestView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        let root = self.root()?;
        if self.inner.lock().unwrap().read_only {
            return Err(
                "Included examples are read-only. Open a collection folder to save changes".into(),
            );
        }
        if collection_index(&root)
            .await
            .map_err(|e| e.to_string())?
            .environments
            .contains(&name)
        {
            return Err("Environment name already exists".into());
        }
        let original = if let Some(revision) = copy_revision {
            let (kind, original, _) = self.draft(revision, &[])?;
            if kind != DocumentKind::Environment {
                return Err("Select an environment to duplicate".into());
            }
            Some(original)
        } else {
            None
        };
        let (document, bundle_revision) = write_environment(root, name, original)
            .await
            .map_err(|e| e.to_string())?;
        self.advance_environment_write(bundle_revision);
        Ok(self.environment_view(document, inspect_only))
    }

    pub async fn import_environment(&self, source: &Path) -> Result<RequestView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        let root = self.writable_root()?;
        let source = Document::read(source).await.map_err(|e| e.to_string())?;
        let (document, revision) = nimblepost_core::import_environment(root, source)
            .await
            .map_err(|e| e.to_string())?;
        self.advance_environment_write(revision);
        Ok(self.environment_view(document, false))
    }

    pub async fn import_environment_keys(
        &self,
        name: String,
        keys: Vec<String>,
    ) -> Result<RequestView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        let (document, revision) =
            nimblepost_core::create_environment_from_keys(self.writable_root()?, name, keys)
                .await
                .map_err(|e| e.to_string())?;
        self.advance_environment_write(revision);
        Ok(self.environment_view(document, false))
    }

    fn advance_environment_write(&self, revision: Option<BundledEnvironmentRevision>) {
        if let Some(revision) = revision {
            let mut inner = self.inner.lock().unwrap();
            for (kind, snapshot) in inner.snapshots.values_mut() {
                if *kind == DocumentKind::HttpRequest {
                    revision.advance_request(snapshot);
                }
            }
        }
    }

    pub async fn delete_environment(&self, revision: u64) -> Result<(), String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        let root = self.writable_root()?;
        let (kind, original, _) = self.draft(revision, &[])?;
        if kind != DocumentKind::Environment {
            return Err("Select an environment to delete".into());
        }
        let bundle_revision = delete_environment_with_revision(root, original)
            .await
            .map_err(|e| e.to_string())?;
        self.advance_environment_write(bundle_revision);
        self.inner.lock().unwrap().snapshots.remove(&revision);
        Ok(())
    }

    pub async fn save(&self, input: SaveInput) -> Result<RequestView, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        if self.inner.lock().unwrap().read_only {
            return Err(
                "Included examples are read-only. Open a collection folder to save changes".into(),
            );
        }
        let (kind, original, edited) = self.draft(input.revision, &input.edits)?;
        let environment_before = (kind == DocumentKind::Environment).then(|| original.clone());
        let saved = save_document(original, edited)
            .await
            .map_err(|e| e.to_string())?;
        self.advance_environment_write(
            environment_before.as_ref().and_then(|before| {
                BundledEnvironmentRevision::from_environment_save(before, &saved)
            }),
        );
        self.inner.lock().unwrap().snapshots.remove(&input.revision);
        Ok(self.snapshot(kind, saved))
    }

    pub fn init_history(&self, path: PathBuf) {
        match History::open(path) {
            Ok(history) => *self.history.lock().unwrap() = Some(history),
            Err(error) => *self.history_warning.lock().unwrap() = Some(error.to_string()),
        }
    }
    pub fn history(&self) -> HistoryView {
        let mut store = self.history.lock().unwrap();
        let mut warning = self.history_warning.lock().unwrap().clone();
        if let Some(history) = store.as_mut()
            && let Err(error) = history.refresh()
        {
            warning = Some(error.to_string());
        }
        HistoryView::from_history(store.as_ref(), warning)
    }
    pub async fn set_history_limit(&self, limit: usize) -> Result<HistoryView, String> {
        let history = self.history.clone();
        let view = tokio::task::spawn_blocking(move || {
            let mut store = history.lock().unwrap();
            let history = store.as_mut().ok_or("Execution history is unavailable")?;
            history
                .set_limit(limit)
                .map_err(|error| error.to_string())?;
            Ok::<_, String>(HistoryView::from_history(Some(history), None))
        })
        .await
        .map_err(|_| "Could not save history settings")??;
        *self.history_warning.lock().unwrap() = None;
        Ok(view)
    }
    pub async fn clear_history(&self) -> Result<(), String> {
        let history = self.history.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(history) = &mut *history.lock().unwrap() {
                history.clear().map_err(|e| e.to_string())?;
            }
            Ok(())
        })
        .await
        .map_err(|_| "Could not clear history")?
    }
    async fn record_history(&self, entry: HistoryEntry) -> Option<String> {
        let history = self.history.clone();
        let result = tokio::task::spawn_blocking(move || {
            if let Some(history) = &mut *history.lock().unwrap() {
                history.record(entry).map_err(|e| e.to_string())?;
                return Ok::<_, String>(true);
            }
            Ok(false)
        })
        .await;
        let warning = match result {
            Ok(Ok(true)) => None,
            Ok(Ok(false)) => self.history_warning.lock().unwrap().clone(),
            Ok(Err(error)) => Some(error),
            Err(_) => Some("Could not write history".into()),
        };
        *self.history_warning.lock().unwrap() = warning.clone();
        warning
    }

    async fn load_send_input(
        &self,
        root: Option<PathBuf>,
        input: SendInput,
    ) -> nimblepost_core::Result<(LoadedRequest, ExecutionContext)> {
        if input.environment.is_some() && input.dotenv_id.is_some() {
            return Err(nimblepost_core::Error::Config {
                path: PathBuf::new(),
                field: "environment".into(),
                message: "Select one environment at a time",
            });
        }
        let transient = input.document.is_some();
        let mut loaded = if let Some(value) = input.document {
            let path = root
                .as_ref()
                .map(|root| root.join("Untitled.yml"))
                .unwrap_or_else(|| PathBuf::from("Untitled.yml"));
            let edits = if value.is_string() {
                input.edits.as_slice()
            } else {
                &[]
            };
            let document = Document::from_request_draft(path, value, edits)?;
            Self::load_transient(
                root.as_deref(),
                input.draft_location.as_ref(),
                document,
                input.environment.as_deref(),
            )
            .await?
        } else {
            load_request(
                root.as_ref()
                    .ok_or_else(|| nimblepost_core::Error::Config {
                        path: PathBuf::new(),
                        field: "request".into(),
                        message: "Open a collection first",
                    })?,
                &input.path,
                input.environment.as_deref(),
            )
            .await?
        };
        if let Some(revision) = input.revision.filter(|_| !transient) {
            let (_, original, edited) =
                self.draft(revision, &input.edits)
                    .map_err(|_| nimblepost_core::Error::Config {
                        path: loaded.request.path().into(),
                        field: "draft".into(),
                        message: "This draft cannot be sent. Save it or reload from disk.",
                    })?;
            if !loaded.request.same_revision(&original) {
                return Err(nimblepost_core::Error::Conflict {
                    path: original.path().into(),
                    temporary: None,
                });
            }
            loaded.request = edited;
        }
        loaded.set_http_target(input.method, input.url);
        let mut secrets = input.secrets;
        if let Some(id) = input.dotenv_id {
            secrets.extend(
                self.load_dotenv_environment(root.as_deref(), id, &mut loaded)
                    .await?,
            );
        }
        let context = ExecutionContext {
            overrides: if input.base_url.is_empty() {
                BTreeMap::new()
            } else {
                BTreeMap::from([("baseUrl".into(), input.base_url)])
            },
            secrets,
        };
        Ok((loaded, context))
    }

    pub async fn resolve_request(
        &self,
        input: SendInput,
    ) -> Result<nimblepost_core::RequestResolution, String> {
        let root = self.inner.lock().unwrap().root.clone();
        let (loaded, context) = self
            .load_send_input(root, input)
            .await
            .map_err(|e| e.to_string())?;
        nimblepost_core::resolve_request(&loaded, &context).map_err(|e| e.to_string())
    }

    pub async fn environment_export_source(&self, name: &str) -> Result<Document, String> {
        load_environment(&self.root()?, name)
            .await
            .map_err(|e| e.to_string())
    }

    pub async fn send(&self, input: SendInput) -> Result<ResponseMeta, String> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        let token = CancellationToken::new();
        let (root, id) = {
            let mut inner = self.inner.lock().unwrap();
            let root = inner.root.clone();
            if root.is_none() && input.document.is_none() {
                return Err("Open a collection first".into());
            }
            if inner.active.is_some() {
                return Err("A request is already running".into());
            }
            inner.next_id += 1;
            let id = inner.next_id;
            inner.active = Some((id, token.clone()));
            inner
                .responses
                .retain(|_, body| body.tab_id != input.tab_id);
            (root, id)
        };
        let _guard = ActiveGuard { session: self, id };
        let started = Instant::now();
        let tab_id = input.tab_id;
        let history_path = input.path.clone();
        let history_method = input.method.clone();
        let collection_key = root
            .as_deref()
            .filter(|_| input.document.is_none())
            .map(HistoryEntry::collection_key);
        let mut request_url = None;
        let result = tokio::select! {
            biased;
            _ = token.cancelled() => Err(nimblepost_core::Error::Cancelled),
            result = async {
                let approved_origin = input.approved_origin.clone();
                let (loaded, context) = self.load_send_input(root, input).await?;
                nimblepost_core::run_request_with_history(&loaded, &context, true, approved_origin.as_deref(), &token, true, Some(&mut request_url)).await
            } => result,
        };
        let outcome = match &result {
            Ok(_) => "response",
            Err(nimblepost_core::Error::Cancelled) => "cancelled",
            Err(nimblepost_core::Error::Timeout { .. }) => "timeout",
            Err(
                nimblepost_core::Error::Network(_) | nimblepost_core::Error::BodyTooLarge { .. },
            ) => "transport",
            Err(_) => "configuration",
        };
        let elapsed_ms = started.elapsed().as_millis();
        let mut entry = HistoryEntry::new(
            &history_path,
            &history_method,
            result.as_ref().ok().map(|r| r.status),
            outcome,
            elapsed_ms as u64,
            result
                .as_ref()
                .ok()
                .map(|r| r.body.len())
                .unwrap_or_default(),
        );
        entry.collection_key = collection_key;
        entry.request_url = request_url;
        let history_warning = self.record_history(entry).await;
        let response = result.map_err(|e| e.to_string())?;
        let meta = ResponseMeta {
            id,
            status: response.status,
            body_bytes: response.body.len(),
            elapsed_ms,
            text: std::str::from_utf8(&response.body).is_ok(),
            history_warning,
            assertions: response.assertions.clone(),
            headers: response
                .headers
                .iter()
                .map(|header| HeaderView {
                    name: header.name.clone(),
                    value: String::from_utf8_lossy(&header.value).into(),
                })
                .collect(),
        };
        self.inner.lock().unwrap().responses.insert(
            id,
            ResponseBody {
                tab_id,
                bytes: response.body,
            },
        );
        Ok(meta)
    }

    pub async fn authorize_run_dataset(&self, path: PathBuf) -> Result<RunDataset, String> {
        let canonical = tokio::fs::canonicalize(&path)
            .await
            .map_err(|_| "Choose a CSV or JSON dataset file")?;
        let metadata = tokio::fs::symlink_metadata(&canonical)
            .await
            .map_err(|_| "Choose a CSV or JSON dataset file")?;
        if !metadata.is_file() {
            return Err("Choose a CSV or JSON dataset file".into());
        }
        let extension = canonical
            .extension()
            .and_then(|value| value.to_str())
            .map(str::to_ascii_lowercase);
        if !matches!(extension.as_deref(), Some("csv" | "json")) {
            return Err("Choose a .csv or .json dataset file".into());
        }
        let name = canonical
            .file_name()
            .map(|value| value.to_string_lossy().into_owned())
            .filter(|value| !value.is_empty())
            .ok_or("Choose a CSV or JSON dataset file")?;
        let mut datasets = self.run_datasets.lock().unwrap();
        datasets.next_id = datasets.next_id.wrapping_add(1).max(1);
        let id = datasets.next_id;
        while datasets.files.len() >= MAX_AUTHORIZED_DATASETS {
            let Some(oldest) = datasets.files.keys().next().copied() else {
                break;
            };
            datasets.files.remove(&oldest);
        }
        datasets.files.insert(id, canonical);
        Ok(RunDataset { id, name })
    }

    fn run_dataset_path(&self, id: Option<u32>) -> Result<Option<PathBuf>, String> {
        match id {
            Some(id) => self
                .run_datasets
                .lock()
                .unwrap()
                .files
                .get(&id)
                .cloned()
                .map(Some)
                .ok_or_else(|| "Choose the dataset again before starting the run.".to_owned()),
            None => Ok(None),
        }
    }

    async fn verify_run_root(&self, root: &Path) -> Result<(u32, PathBuf), String> {
        let registry = self.workspaces.lock().unwrap().registry.clone();
        let workspace_id = registry.active_workspace;
        if !registry
            .active()
            .collections
            .iter()
            .any(|owner| owner.root == root)
        {
            return Err("Collection is not in the active workspace".into());
        }
        let canonical = tokio::fs::canonicalize(root)
            .await
            .map_err(|_| "Collection is not available in the active workspace")?;
        if canonical != root {
            return Err(
                "Collection folder now points to a different location. Remove its reference and open it again"
                    .into(),
            );
        }
        Ok((workspace_id, root.to_owned()))
    }

    async fn prepare_run_input(
        &self,
        input: RunCollectionInput,
    ) -> Result<PreparedDesktopRun, String> {
        let (workspace_id, root) = self.verify_run_root(&input.root).await?;
        let protected: BTreeSet<String> = input.protected_environments.iter().cloned().collect();
        for name in &protected {
            if name.is_empty() || !input.environments.contains(name) {
                return Err("Protected environments must be selected for the run.".into());
            }
        }
        let dataset = self.run_dataset_path(input.dataset_id)?;
        let mut contexts = BTreeMap::new();
        for environment in &input.environments {
            contexts.insert(
                environment.clone(),
                ExecutionContext {
                    overrides: BTreeMap::new(),
                    secrets: input.secrets.get(environment).cloned().unwrap_or_default(),
                },
            );
        }
        let options = RunOptions {
            folder: input.folder.clone(),
            iterations: input.iterations,
            delay_ms: input.delay_ms,
            fail_fast: input.fail_fast,
            allow_scripts: input.allow_scripts,
            concurrency: input.concurrency,
            retries: input.retries,
            retry_delay_ms: input.retry_delay_ms,
            retry_mutations: input.retry_mutations,
            dataset,
            environments: input.environments.clone(),
        };
        let checked = prepare_checked_run(
            &root,
            None,
            &ExecutionContext::default(),
            &options,
            &contexts,
            &protected,
            MAX_DESKTOP_RUN_TASKS,
        )
        .await
        .map_err(|error| error.to_string())?;
        let mut policy = RunOriginPolicy::default();
        for environment in &protected {
            let approved: BTreeSet<String> = input
                .approved_origins
                .get(environment)
                .into_iter()
                .flatten()
                .filter(|origin| !origin.is_empty())
                .cloned()
                .collect();
            policy
                .approved_origins
                .insert(environment.clone(), approved);
        }
        Ok(PreparedDesktopRun {
            workspace_id,
            root,
            policy,
            checked,
        })
    }

    pub async fn prepare_collection_run(
        &self,
        input: RunCollectionInput,
    ) -> Result<DesktopRunPreview, String> {
        if self.inner.lock().unwrap().active.is_some() {
            return Err(
                "Wait for the active request to finish before preparing a collection run".into(),
            );
        }
        if self.run_state.lock().unwrap().active.is_some() {
            return Err("A collection run is already running".into());
        }
        let prepared = self.prepare_run_input(input).await?;
        let mut state = self.run_state.lock().unwrap();
        // Overlapping preview commands may return out of order. Keep a small
        // set of one-use IDs without retaining datasets or execution secrets.
        state.next_plan_id = state
            .next_plan_id
            .checked_add(1)
            .ok_or("Restart Desktop to prepare another run.")?;
        let plan_id = state.next_plan_id;
        if state.reviewed.len() >= MAX_REVIEWED_PLANS {
            state.reviewed.pop_first();
        }
        let (plan, revision) = prepared.checked.into_review();
        state.reviewed.insert(
            plan_id,
            ReviewedPlan {
                workspace_id: prepared.workspace_id,
                root: prepared.root,
                folder: plan.folder.clone(),
                cancelled_run: None,
                revision,
            },
        );
        Ok(DesktopRunPreview { plan_id, plan })
    }

    pub async fn run_collection<F>(
        &self,
        run_id: String,
        plan_id: u32,
        input: RunCollectionInput,
        on_progress: F,
    ) -> Result<RunSummary, String>
    where
        F: FnMut(RunProgress) + Send,
    {
        if run_id.is_empty()
            || run_id.len() > 128
            || !run_id.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '-' | '_')
            })
        {
            return Err("Invalid run identifier".into());
        }
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "Another operation is running")?;
        if self.inner.lock().unwrap().active.is_some() {
            return Err(
                "Wait for the active request to finish before starting a collection run".into(),
            );
        }
        let token = CancellationToken::new();
        let reviewed = {
            let mut state = self.run_state.lock().unwrap();
            if state.active.is_some() {
                return Err("A collection run is already running".into());
            }
            if state.retained.contains_key(&run_id) {
                return Err("This run identifier is no longer available. Start a new run.".into());
            }
            let reviewed = state.reviewed.remove(&plan_id).ok_or(REVIEW_AGAIN)?;
            if input.root != reviewed.root {
                return Err(REVIEW_AGAIN.into());
            }
            if reviewed.cancelled_run.as_deref() == Some(&run_id) {
                token.cancel();
            }
            state.active = Some(ActiveRun {
                plan_id,
                id: run_id.clone(),
                token: token.clone(),
                workspace_id: reviewed.workspace_id,
                root: reviewed.root.clone(),
            });
            reviewed
        };
        let _guard = ActiveRunGuard {
            session: self,
            id: run_id.clone(),
        };
        let result = tokio::select! {
            biased;
            _ = token.cancelled() => reviewed.revision.cancelled_result(),
            prepared = self.prepare_run_input(input) => {
                let prepared = prepared?;
                if prepared.workspace_id != reviewed.workspace_id || !prepared.checked.matches(&reviewed.revision) {
                    return Err(REVIEW_AGAIN.into());
                }
                prepared.checked.execute(prepared.policy, &token, on_progress).await.map_err(|error| error.to_string())?
            }
        };
        let cancelled = result
            .results
            .iter()
            .filter(|row| row.status == nimblepost_core::RunRequestStatus::Cancelled)
            .count();
        let summary = RunSummary {
            run_id: run_id.clone(),
            root: reviewed.root.to_string_lossy().into_owned(),
            folder: reviewed.folder.clone(),
            status: result.status,
            iterations: result.iterations,
            delay_ms: result.delay_ms,
            fail_fast: result.fail_fast,
            concurrency: result.concurrency,
            retries: result.retries,
            retry_delay_ms: result.retry_delay_ms,
            environments: result.environments.clone(),
            planned: result.planned,
            executed: result.executed,
            passed: result.passed,
            failed: result.failed,
            errors: result.errors,
            cancelled,
        };
        {
            let mut state = self.run_state.lock().unwrap();
            if state.active.as_ref().is_some_and(|run| run.id == run_id) {
                state.active = None;
            }
            state.completion_order.push_back(run_id.clone());
            state.retained.insert(
                run_id,
                RetainedRun {
                    workspace_id: reviewed.workspace_id,
                    root: reviewed.root,
                    folder: reviewed.folder,
                    result,
                },
            );
            if state.retained.len() > MAX_RETAINED_RUNS
                && let Some(oldest) = state.completion_order.pop_front()
            {
                state.retained.remove(&oldest);
            }
        }
        Ok(summary)
    }

    pub fn cancel_collection_run(&self, run_id: &str, plan_id: Option<u32>) -> bool {
        let mut state = self.run_state.lock().unwrap();
        if let Some(run) = &state.active {
            if run.id != run_id || plan_id.is_some_and(|id| id != run.plan_id) {
                return false;
            }
            run.token.cancel();
            return true;
        }
        // The synchronous cancel IPC can arrive before the async start command.
        // Remember it only for this one-use plan and this exact run ID.
        if run_id.is_empty() || run_id.len() > 128 || state.retained.contains_key(run_id) {
            return false;
        }
        if let Some(plan) = plan_id.and_then(|id| state.reviewed.get_mut(&id)) {
            plan.cancelled_run = Some(run_id.to_owned());
            return true;
        }
        false
    }

    pub fn cancel(&self) {
        if let Some((_, token)) = &self.inner.lock().unwrap().active {
            token.cancel();
        }
    }

    #[cfg(feature = "native-validation")]
    pub fn validation_memory(&self) -> serde_json::Value {
        let inner = self.inner.lock().unwrap();
        serde_json::json!({
            "responseCount": inner.responses.len(),
            "maxResponseCapacity": inner.responses.values().map(|body| body.bytes.capacity()).max().unwrap_or(0),
            "responseBytes": inner.responses.values().map(|body| body.bytes.len()).sum::<usize>(),
            "responseCapacity": inner.responses.values().map(|body| body.bytes.capacity()).sum::<usize>(),
            "snapshots": inner.snapshots.len(),
            "activeRequest": inner.active.is_some(),
        })
    }

    pub fn read_response(&self, id: u64, offset: usize) -> Result<String, String> {
        #[cfg(feature = "native-validation")]
        let _timing = crate::validation::Stage::start("response-chunk", 1);
        let inner = self.inner.lock().unwrap();
        let body = &inner
            .responses
            .get(&id)
            .ok_or("This response is no longer available")?
            .bytes;
        if offset > body.len() {
            return Err("Invalid body offset".into());
        }
        let end = offset.saturating_add(CHUNK_BYTES).min(body.len());
        Ok(base64::engine::general_purpose::STANDARD.encode(&body[offset..end]))
    }

    pub fn release_response(&self, id: u64) {
        self.inner.lock().unwrap().responses.remove(&id);
    }
}

#[cfg(test)]
mod runner_tests;
#[cfg(test)]
mod tests;
