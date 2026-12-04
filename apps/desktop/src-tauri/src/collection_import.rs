use std::sync::{Arc, Mutex};

use nimblepost_core::{
    CancellationToken, CollectionImportError, CollectionImportPlan, CollectionImportPreview,
    OpenApiCatalog, OpenApiSource, preview_postman_import,
};
use serde::Deserialize;
use tauri::State;
use tauri_plugin_dialog::DialogExt;

use crate::session::{CollectionView, Session};

#[derive(Default)]
pub(crate) struct PendingCollectionImport(Mutex<Option<Import>>);

struct Import {
    id: u32,
    token: CancellationToken,
    plan: Option<Arc<CollectionImportPlan>>,
    openapi: Option<Arc<OpenApiSource>>,
}

#[tauri::command]
pub(crate) async fn preview_postman(
    pending: State<'_, PendingCollectionImport>,
    id: u32,
    collection: String,
    environment: Option<String>,
) -> Result<CollectionImportPreview, CollectionImportError> {
    let token = pending.start(id);
    let plan = tauri::async_runtime::spawn_blocking(move || {
        preview_postman_import(&collection, environment.as_deref(), &token)
    })
    .await
    .map_err(|_| CollectionImportError {
        code: "internal",
        location: "Preview",
        message: "The import preview could not be prepared.",
    })??;
    pending.store_plan(id, plan)
}

fn cancelled() -> CollectionImportError {
    CollectionImportError {
        code: "cancelled",
        location: "Preview",
        message: "The import was cancelled.",
    }
}

impl PendingCollectionImport {
    fn start(&self, id: u32) -> CancellationToken {
        let token = CancellationToken::new();
        let previous = self.0.lock().unwrap().replace(Import {
            id,
            token: token.clone(),
            plan: None,
            openapi: None,
        });
        if let Some(previous) = previous {
            previous.token.cancel();
        }
        token
    }

    fn store_plan(
        &self,
        id: u32,
        plan: CollectionImportPlan,
    ) -> Result<CollectionImportPreview, CollectionImportError> {
        let preview = plan.preview().clone();
        let mut slot = self.0.lock().unwrap();
        let current = slot
            .as_mut()
            .filter(|item| item.id == id)
            .ok_or_else(cancelled)?;
        current.plan = Some(Arc::new(plan));
        Ok(preview)
    }
}

#[tauri::command]
pub(crate) async fn choose_openapi(
    app: tauri::AppHandle,
    pending: State<'_, PendingCollectionImport>,
    id: u32,
) -> Result<Option<OpenApiCatalog>, CollectionImportError> {
    let token = pending.start(id);
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Choose an OpenAPI document")
        .add_filter("OpenAPI documents", &["json", "yaml", "yml"])
        .pick_file(move |file| {
            let _ = sender.send(file);
        });
    let invalid = || CollectionImportError {
        code: "invalid-source",
        location: "OpenAPI",
        message: "The selected OpenAPI file could not be read.",
    };
    let Some(file) = receiver.await.map_err(|_| invalid())? else {
        cancel_collection_import(pending, id);
        return Ok(None);
    };
    let file = file.into_path().map_err(|_| invalid())?;
    let source = tauri::async_runtime::spawn_blocking(move || OpenApiSource::open(&file, &token))
        .await
        .map_err(|_| invalid())??;
    let catalog = source.catalog().clone();
    let mut slot = pending.0.lock().unwrap();
    let current = slot
        .as_mut()
        .filter(|item| item.id == id)
        .ok_or_else(cancelled)?;
    current.openapi = Some(Arc::new(source));
    Ok(Some(catalog))
}

#[tauri::command]
pub(crate) async fn preview_openapi(
    pending: State<'_, PendingCollectionImport>,
    id: u32,
    server: usize,
    origin: Option<String>,
) -> Result<CollectionImportPreview, CollectionImportError> {
    let (source, token) = {
        let mut slot = pending.0.lock().unwrap();
        let current = slot
            .as_mut()
            .filter(|item| item.id == id)
            .ok_or_else(cancelled)?;
        current.plan = None;
        (
            Arc::clone(current.openapi.as_ref().ok_or_else(cancelled)?),
            current.token.clone(),
        )
    };
    let plan = tauri::async_runtime::spawn_blocking(move || {
        source.preview(server, origin.as_deref(), &token)
    })
    .await
    .map_err(|_| CollectionImportError {
        code: "internal",
        location: "Preview",
        message: "The OpenAPI preview could not be prepared.",
    })??;
    pending.store_plan(id, plan)
}

#[tauri::command]
pub(crate) fn cancel_collection_import(pending: State<'_, PendingCollectionImport>, id: u32) {
    let mut slot = pending.0.lock().unwrap();
    if slot.as_ref().is_some_and(|item| item.id == id) {
        slot.take().unwrap().token.cancel();
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ImportSelection {
    folder: String,
    request_ids: Vec<usize>,
    reviewed: bool,
    accept_omissions: bool,
}

#[tauri::command]
pub(crate) async fn import_collection(
    app: tauri::AppHandle,
    pending: State<'_, PendingCollectionImport>,
    session: State<'_, Session>,
    id: u32,
    selection: ImportSelection,
) -> Result<Option<CollectionView>, String> {
    let (plan, token) = pending
        .0
        .lock()
        .unwrap()
        .as_ref()
        .filter(|item| item.id == id)
        .and_then(|item| Some((Arc::clone(item.plan.as_ref()?), item.token.clone())))
        .ok_or("Review the source again before importing.")?;
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Choose where to import the collection")
        .pick_folder(move |folder| {
            let _ = sender.send(folder);
        });
    let Some(folder) = receiver
        .await
        .map_err(|_| "Folder picker closed unexpectedly")?
    else {
        return Ok(None);
    };
    let parent = folder.into_path().map_err(|_| "Invalid folder path")?;
    let result = session
        .import_collection(move || {
            plan.publish(
                &parent,
                &selection.folder,
                &selection.request_ids,
                selection.reviewed,
                selection.accept_omissions,
                &token,
            )
            .map_err(|issue| issue.message.into())
        })
        .await?;
    cancel_collection_import(pending, id);
    Ok(Some(result))
}
