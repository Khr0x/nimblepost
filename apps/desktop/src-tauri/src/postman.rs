use std::sync::{Arc, Mutex};

use nimblepost_core::{
    CancellationToken, PostmanImportError, PostmanPlan, PostmanPreview, preview_postman_import,
};
use serde::Deserialize;
use tauri::State;
use tauri_plugin_dialog::DialogExt;

use crate::session::{CollectionView, Session};

#[derive(Default)]
pub(crate) struct PendingPostman(Mutex<Option<Import>>);

struct Import {
    id: u32,
    token: CancellationToken,
    plan: Option<Arc<PostmanPlan>>,
}

#[tauri::command]
pub(crate) async fn preview_postman(
    pending: State<'_, PendingPostman>,
    id: u32,
    collection: String,
    environment: Option<String>,
) -> Result<PostmanPreview, PostmanImportError> {
    let token = CancellationToken::new();
    let previous = pending.0.lock().unwrap().replace(Import {
        id,
        token: token.clone(),
        plan: None,
    });
    if let Some(previous) = previous {
        previous.token.cancel();
    }
    let plan = tauri::async_runtime::spawn_blocking(move || {
        preview_postman_import(&collection, environment.as_deref(), &token)
    })
    .await
    .map_err(|_| PostmanImportError {
        code: "internal",
        location: "Preview",
        message: "The import preview could not be prepared.",
    })??;
    let preview = plan.preview().clone();
    let mut pending = pending.0.lock().unwrap();
    let Some(current) = pending.as_mut().filter(|item| item.id == id) else {
        return Err(PostmanImportError {
            code: "cancelled",
            location: "Preview",
            message: "The import was cancelled.",
        });
    };
    current.plan = Some(Arc::new(plan));
    Ok(preview)
}

#[tauri::command]
pub(crate) fn cancel_postman(pending: State<'_, PendingPostman>, id: u32) {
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
pub(crate) async fn import_postman(
    app: tauri::AppHandle,
    pending: State<'_, PendingPostman>,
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
        .ok_or("Review the Postman files again before importing.")?;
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
    cancel_postman(pending, id);
    Ok(Some(result))
}
