use crate::git;
use crate::recovery::{RecoverySnapshot, RecoveryView};
use crate::session::{
    CollectionView, CreateRequestInput, DefaultsView, DesktopRunPreview, HistoryView,
    RelocatedRequest, RenameRequestInput, RequestDeletion, RequestInspection, RequestSummary,
    RequestUpdate, RequestView, ResponseMeta, RunCollectionInput, RunDataset, RunSummary,
    SaveInput, SendInput, Session, WorkspaceRefresh, WorkspaceView,
};
use nimblepost_core::{CollectionBase, RunProgress};
use serde::Serialize;
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_dialog::DialogExt;

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RunProgressEvent {
    run_id: String,
    progress: RunProgress,
}

#[tauri::command]
pub(crate) async fn choose_run_dataset(
    app: AppHandle,
    session: State<'_, Session>,
) -> Result<Option<RunDataset>, String> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Choose a CSV or JSON dataset")
        .add_filter("CSV or JSON dataset", &["csv", "json"])
        .pick_file(move |file| {
            let _ = sender.send(file);
        });
    let Some(file) = receiver
        .await
        .map_err(|_| "File picker closed unexpectedly")?
    else {
        return Ok(None);
    };
    let path = file.into_path().map_err(|_| "Invalid dataset path")?;
    session.authorize_run_dataset(path).await.map(Some)
}

#[tauri::command]
pub(crate) async fn prepare_collection_run(
    input: RunCollectionInput,
    session: State<'_, Session>,
) -> Result<DesktopRunPreview, String> {
    session.prepare_collection_run(input).await
}

#[tauri::command]
pub(crate) async fn run_collection(
    app: AppHandle,
    run_id: String,
    plan_id: u32,
    input: RunCollectionInput,
    session: State<'_, Session>,
) -> Result<RunSummary, String> {
    let event_id = run_id.clone();
    session
        .run_collection(run_id, plan_id, input, move |progress| {
            let _ = app.emit(
                "collection-run-progress",
                RunProgressEvent {
                    run_id: event_id.clone(),
                    progress,
                },
            );
        })
        .await
}

#[tauri::command]
pub(crate) fn cancel_collection_run(
    run_id: String,
    plan_id: Option<u32>,
    session: State<'_, Session>,
) -> bool {
    session.cancel_collection_run(&run_id, plan_id)
}

#[tauri::command]
pub(crate) async fn preview_curl_import(
    source: String,
) -> Result<nimblepost_core::CurlImport, nimblepost_core::CurlImportError> {
    tauri::async_runtime::spawn_blocking(move || nimblepost_core::preview_curl_import(&source))
        .await
        .map_err(|_| nimblepost_core::CurlImportError {
            code: "internal",
            argument: None,
            message: "The import preview could not be prepared.",
        })?
}

#[tauri::command]
pub(crate) async fn git_operation(
    input: git::Request,
    session: State<'_, Session>,
) -> Result<git::Reply, git::Error> {
    session.git_operation(input).await
}

#[tauri::command]
pub(crate) fn git_cancel(operation_id: u32, session: State<'_, Session>) {
    session.cancel_git(operation_id);
}

#[tauri::command]
pub(crate) async fn read_recovery(session: State<'_, Session>) -> Result<RecoveryView, String> {
    #[cfg(feature = "native-validation")]
    let _timing = crate::validation::Stage::start("recovery-read", 1);
    Ok(session.read_recovery().await)
}

#[tauri::command]
pub(crate) async fn save_recovery(
    snapshot: RecoverySnapshot,
    session: State<'_, Session>,
) -> Result<(), String> {
    session.save_recovery(snapshot).await
}

#[tauri::command]
pub(crate) async fn read_workspace(session: State<'_, Session>) -> Result<WorkspaceView, String> {
    session.read_workspace().await
}
#[tauri::command]
pub(crate) async fn apply_workspace_selection(
    session: State<'_, Session>,
    selection: State<'_, nimblepost_core::workspaces::DesktopWorkspaceSelection>,
    allow_switch: bool,
) -> Result<WorkspaceRefresh, String> {
    session
        .apply_workspace_selection(selection.inner().clone(), allow_switch)
        .await
}
#[tauri::command]
pub(crate) async fn refresh_workspace_registry(
    session: State<'_, Session>,
    allow_switch: bool,
) -> Result<WorkspaceRefresh, String> {
    session.refresh_workspace_registry(allow_switch).await
}
#[tauri::command]
pub(crate) async fn refresh_collections(
    session: State<'_, Session>,
) -> Result<WorkspaceView, String> {
    session.refresh_collections().await
}
#[tauri::command]
pub(crate) async fn follow_request_move(
    session: State<'_, Session>,
    moves: State<'_, nimblepost_core::workspaces::RequestMoveLog>,
    root: PathBuf,
    path: String,
    source: String,
    reopen: bool,
) -> Result<Option<RelocatedRequest>, String> {
    session
        .follow_request_move(moves.inner(), root, path, source, reopen)
        .await
}
#[tauri::command]
pub(crate) async fn inspect_request(
    root: std::path::PathBuf,
    path: String,
    revision: u64,
    reopen: Option<bool>,
    session: State<'_, Session>,
) -> Result<RequestInspection, String> {
    session
        .inspect_request(root, path, revision, reopen.unwrap_or(false))
        .await
}
#[tauri::command]
pub(crate) async fn create_workspace(
    name: String,
    session: State<'_, Session>,
) -> Result<WorkspaceView, String> {
    session.create_workspace(name).await
}
#[tauri::command]
pub(crate) async fn select_workspace(
    id: u32,
    session: State<'_, Session>,
) -> Result<WorkspaceView, String> {
    session.select_workspace(id).await
}
#[tauri::command]
pub(crate) async fn rename_workspace(
    id: u32,
    name: String,
    session: State<'_, Session>,
) -> Result<WorkspaceView, String> {
    session.rename_workspace(id, name).await
}
#[tauri::command]
pub(crate) async fn remove_workspace(
    id: u32,
    session: State<'_, Session>,
) -> Result<WorkspaceView, String> {
    session.remove_workspace(id).await
}
#[tauri::command]
pub(crate) async fn select_collection(
    root: std::path::PathBuf,
    session: State<'_, Session>,
) -> Result<CollectionView, String> {
    session.select_collection(root).await
}
#[tauri::command]
pub(crate) async fn remove_collection(
    root: std::path::PathBuf,
    missing_only: Option<bool>,
    session: State<'_, Session>,
) -> Result<WorkspaceView, String> {
    session
        .remove_collection(root, missing_only.unwrap_or(false))
        .await
}

#[tauri::command]
pub(crate) async fn choose_collection(
    app: tauri::AppHandle,
    session: State<'_, Session>,
) -> Result<Option<CollectionView>, String> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Open an OpenCollection folder")
        .pick_folder(move |folder| {
            let _ = sender.send(folder);
        });
    let folder = receiver
        .await
        .map_err(|_| "Folder picker closed unexpectedly")?;
    match folder {
        Some(path) => session
            .open(path.into_path().map_err(|_| "Invalid folder path")?)
            .await
            .map(Some),
        None => Ok(None),
    }
}

#[tauri::command]
pub(crate) async fn open_example(
    app: tauri::AppHandle,
    session: State<'_, Session>,
) -> Result<CollectionView, String> {
    let root = app
        .path()
        .resource_dir()
        .map_err(|e| e.to_string())?
        .join("examples/basic-http");
    session.open_example(root).await
}

#[tauri::command]
pub(crate) async fn create_collection(
    app: AppHandle,
    session: State<'_, Session>,
    collection_base: State<'_, CollectionBase>,
    name: String,
    folder: String,
    activate: Option<bool>,
    expected_base: Option<PathBuf>,
) -> Result<Option<CollectionView>, String> {
    let parent = match expected_base {
        Some(expected) => Some(
            collection_base
                .resolve()?
                .filter(|folder| folder == &expected)
                .ok_or(
                    "The collection base changed. Reopen this dialog or choose another folder.",
                )?,
        ),
        None => pick_collection_folder(&app, "Choose where to create the collection").await?,
    };
    let Some(parent) = parent else {
        return Ok(None);
    };
    session
        .create_collection(parent, name, folder, activate.unwrap_or(true))
        .await
        .map(Some)
}

async fn pick_collection_folder(app: &AppHandle, title: &str) -> Result<Option<PathBuf>, String> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title(title)
        .pick_folder(move |folder| {
            let _ = sender.send(folder);
        });
    receiver
        .await
        .map_err(|_| "Folder picker closed unexpectedly")?
        .map(|folder| folder.into_path().map_err(|_| "Invalid folder path".into()))
        .transpose()
}

#[tauri::command]
pub(crate) fn read_collection_base(
    collection_base: State<'_, CollectionBase>,
) -> Result<Option<PathBuf>, String> {
    collection_base.read()
}

#[tauri::command]
pub(crate) async fn choose_collection_base(
    app: AppHandle,
    collection_base: State<'_, CollectionBase>,
) -> Result<Option<PathBuf>, String> {
    let Some(folder) = pick_collection_folder(&app, "Choose the collection base folder").await?
    else {
        return Ok(None);
    };
    collection_base.set(Some(&folder))
}

#[tauri::command]
pub(crate) fn clear_collection_base(
    collection_base: State<'_, CollectionBase>,
) -> Result<(), String> {
    collection_base.set(None).map(|_| ())
}

#[tauri::command]
pub(crate) async fn create_request(
    session: State<'_, Session>,
    input: CreateRequestInput,
) -> Result<RequestUpdate, String> {
    session.create_request(input).await
}

#[tauri::command]
pub(crate) async fn create_folder(
    session: State<'_, Session>,
    parent: String,
    name: String,
    folder: String,
) -> Result<CollectionView, String> {
    session.create_folder(parent, name, folder).await
}

#[tauri::command]
pub(crate) async fn rename_folder(
    session: State<'_, Session>,
    folder: String,
    name: String,
) -> Result<CollectionView, String> {
    session.rename_folder(folder, name).await
}

#[tauri::command]
pub(crate) async fn rename_request(
    session: State<'_, Session>,
    input: RenameRequestInput,
) -> Result<RequestUpdate, String> {
    session.rename_request(input).await
}

#[tauri::command]
pub(crate) async fn prepare_request_delete(
    session: State<'_, Session>,
    path: String,
    editor_revision: u64,
    inspect_source: bool,
    allow_expired: bool,
) -> Result<RequestDeletion, String> {
    session
        .prepare_request_delete(&path, editor_revision, inspect_source, allow_expired)
        .await
}

#[tauri::command]
pub(crate) fn cancel_request_delete(session: State<'_, Session>, revision: u64) {
    session.cancel_request_delete(revision);
}

#[tauri::command]
pub(crate) async fn delete_request(
    session: State<'_, Session>,
    revision: u64,
) -> Result<CollectionView, String> {
    session.delete_request(revision).await
}

#[tauri::command]
pub(crate) async fn duplicate_request(
    session: State<'_, Session>,
    input: RenameRequestInput,
) -> Result<RequestUpdate, String> {
    session.duplicate_request(input).await
}

#[tauri::command]
pub(crate) async fn read_request_summaries(
    root: std::path::PathBuf,
    paths: Vec<String>,
    session: State<'_, Session>,
) -> Result<std::collections::BTreeMap<String, RequestSummary>, String> {
    session.request_summaries(root, paths).await
}

#[tauri::command]
pub(crate) async fn read_request(
    path: String,
    session: State<'_, Session>,
) -> Result<RequestView, String> {
    session.read_request(&path).await
}

#[tauri::command]
pub(crate) async fn send_request(
    input: SendInput,
    session: State<'_, Session>,
) -> Result<ResponseMeta, String> {
    session.send(input).await
}

#[tauri::command]
pub(crate) fn cancel_request(session: State<'_, Session>) {
    session.cancel();
}

#[tauri::command]
pub(crate) fn read_response(
    id: u64,
    offset: usize,
    session: State<'_, Session>,
) -> Result<String, String> {
    session.read_response(id, offset)
}

#[tauri::command]
pub(crate) fn release_response(id: u64, session: State<'_, Session>) {
    session.release_response(id);
}

#[tauri::command]
pub(crate) async fn save_document(
    input: SaveInput,
    session: State<'_, Session>,
) -> Result<RequestView, String> {
    session.save(input).await
}
#[tauri::command]
pub(crate) async fn read_variable_context(
    path: Option<String>,
    draft_location: Option<crate::session::DraftLocation>,
    environment: Option<String>,
    dotenv_id: Option<u32>,
    session: State<'_, Session>,
) -> Result<Vec<nimblepost_core::VariablePreview>, String> {
    session
        .read_variable_context(
            path.as_deref(),
            draft_location.as_ref(),
            environment.as_deref(),
            dotenv_id,
        )
        .await
}
#[tauri::command]
pub(crate) async fn read_request_sources(
    path: Option<String>,
    draft_location: Option<crate::session::DraftLocation>,
    session: State<'_, Session>,
) -> Result<Vec<crate::session::DefaultsSource>, String> {
    session
        .read_request_sources(path.as_deref(), draft_location.as_ref())
        .await
}

#[tauri::command]
pub(crate) async fn read_defaults(
    folder: std::path::PathBuf,
    inspect_only: Option<bool>,
    session: State<'_, Session>,
) -> Result<DefaultsView, String> {
    session
        .read_defaults(&folder, inspect_only.unwrap_or_default())
        .await
}

#[tauri::command]
pub(crate) async fn create_folder_defaults(
    folder: std::path::PathBuf,
    edits: Vec<nimblepost_core::FieldEdit>,
    session: State<'_, Session>,
) -> Result<RequestView, String> {
    session.create_folder_defaults(folder, edits).await
}

#[tauri::command]
pub(crate) async fn read_environment(
    name: String,
    inspect_only: Option<bool>,
    session: State<'_, Session>,
) -> Result<RequestView, String> {
    session
        .read_environment(&name, inspect_only.unwrap_or(false))
        .await
}
#[tauri::command]
pub(crate) fn release_editor_revision(revision: u64, session: State<'_, Session>) {
    session.release_editor_revision(revision);
}
#[tauri::command]
pub(crate) async fn create_environment(
    name: String,
    inspect_only: Option<bool>,
    copy_revision: Option<u64>,
    session: State<'_, Session>,
) -> Result<RequestView, String> {
    session
        .create_environment(name, inspect_only.unwrap_or(false), copy_revision)
        .await
}
#[tauri::command]
pub(crate) async fn import_environment(
    app: tauri::AppHandle,
    session: State<'_, Session>,
) -> Result<Option<RequestView>, String> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Import an OpenCollection environment")
        .add_filter("OpenCollection YAML", &["yml", "yaml"])
        .pick_file(move |file| {
            let _ = sender.send(file);
        });
    let Some(file) = receiver
        .await
        .map_err(|_| "File picker closed unexpectedly")?
    else {
        return Ok(None);
    };
    let path = file.into_path().map_err(|_| "Invalid environment path")?;
    session.import_environment(&path).await.map(Some)
}

#[tauri::command]
pub(crate) async fn import_environment_keys(
    name: String,
    keys: Vec<String>,
    session: State<'_, Session>,
) -> Result<RequestView, String> {
    session.import_environment_keys(name, keys).await
}

#[tauri::command]
pub(crate) async fn resolve_request(
    input: SendInput,
    session: State<'_, Session>,
) -> Result<nimblepost_core::RequestResolution, String> {
    session.resolve_request(input).await
}

#[tauri::command]
pub(crate) async fn export_environment(
    name: String,
    app: tauri::AppHandle,
    session: State<'_, Session>,
) -> Result<bool, String> {
    let document = session.environment_export_source(&name).await?;
    let stem: String = name
        .chars()
        .take(100)
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Export environment without secret values")
        .set_file_name(format!("environment-{stem}.yml"))
        .add_filter("OpenCollection YAML", &["yml", "yaml"])
        .save_file(move |path| {
            let _ = sender.send(path);
        });
    let Some(path) = receiver
        .await
        .map_err(|_| "File picker closed unexpectedly")?
    else {
        return Ok(false);
    };
    let mut path = path.into_path().map_err(|_| "Invalid file path")?;
    if path.extension().is_none() {
        path.set_extension("yml");
    }
    nimblepost_core::export_environment(document, path)
        .await
        .map_err(|e| e.to_string())?;
    Ok(true)
}

#[tauri::command]
pub(crate) async fn delete_environment(
    revision: u64,
    session: State<'_, Session>,
) -> Result<(), String> {
    session.delete_environment(revision).await
}

#[tauri::command]
pub(crate) fn read_history(session: State<'_, Session>) -> HistoryView {
    session.history()
}

#[tauri::command]
pub(crate) async fn set_history_limit(
    limit: usize,
    session: State<'_, Session>,
) -> Result<HistoryView, String> {
    session.set_history_limit(limit).await
}

#[tauri::command]
pub(crate) async fn clear_history(session: State<'_, Session>) -> Result<(), String> {
    session.clear_history().await
}
