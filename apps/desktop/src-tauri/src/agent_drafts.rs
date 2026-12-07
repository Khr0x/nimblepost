use crate::session::{RequestView, Session};
use nimblepost_core::{
    AgentEdit, Document, DocumentKind, FieldEdit, apply_agent_edits, load_request,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
};
use tauri::State;

pub struct Inbox(pub PathBuf);
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    name: String,
    workspace: u32,
    root: PathBuf,
    folder: String,
    request: Option<String>,
    revision: String,
    base: Option<serde_json::Value>,
    edits: Vec<AgentEdit>,
}
#[derive(Serialize)]
pub struct Item {
    id: String,
    name: String,
    workspace: u32,
    root: PathBuf,
    request: Option<String>,
    folder: String,
}
#[derive(Serialize)]
pub struct Opened {
    original: RequestView,
    edits: Vec<FieldEdit>,
}

fn path(dir: &Path, id: &str) -> Result<PathBuf, String> {
    let stem = id.strip_suffix(".json").ok_or("Invalid proposal ID")?;
    if stem.is_empty()
        || stem.len() > 64
        || !stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err("Invalid proposal ID".into());
    }
    Ok(dir.join(id))
}
fn read(dir: &Path, id: &str) -> Result<Proposal, String> {
    let path = path(dir, id)?;
    if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= 1024 * 1024) {
        return Err("Invalid or missing proposal".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|f| f.take(1024 * 1024 + 1).read_to_end(&mut bytes))
        .map_err(|e| e.kind().to_string())?;
    if bytes.len() > 1024 * 1024 {
        return Err("Proposal exceeds size limit".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "Invalid proposal".into())
}
#[tauri::command]
pub fn list_agent_drafts(inbox: State<'_, Inbox>) -> Result<Vec<Item>, String> {
    let entries = match fs::read_dir(&inbox.0) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e.kind().to_string()),
    };
    let mut out = vec![];
    for entry in entries.flatten().take(128) {
        let id = entry.file_name().to_string_lossy().into_owned();
        if let Ok(p) = read(&inbox.0, &id) {
            out.push(Item {
                id,
                name: p.name,
                workspace: p.workspace,
                root: p.root,
                request: p.request,
                folder: p.folder,
            })
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}
#[tauri::command]
pub async fn open_agent_draft(
    id: String,
    inbox: State<'_, Inbox>,
    session: State<'_, Session>,
) -> Result<Opened, String> {
    let p = read(&inbox.0, &id)?;
    session.check_agent_location(p.workspace, &p.root)?;
    if p.root.canonicalize().ok().as_ref() != Some(&p.root) {
        return Err("Collection location changed".into());
    }
    let original = if let Some(path) = p.request {
        let d = load_request(&p.root, &path, None)
            .await
            .map_err(|e| e.to_string())?
            .request;
        if format!("{:x}", Sha256::digest(d.revision_source().as_bytes())) != p.revision {
            return Err("The request changed after this proposal was created.".into());
        }
        d
    } else {
        Document::from_request_draft("draft.yml", p.base.ok_or("Missing proposal document")?, &[])
            .map_err(|e| e.to_string())?
    };
    let (edited, edits) = apply_agent_edits(&original, &p.edits).map_err(|e| e.to_string())?;
    edited
        .validate(DocumentKind::HttpRequest)
        .map_err(|e| e.to_string())?;
    session.check_agent_location(p.workspace, &p.root)?;
    Ok(Opened {
        original: session.agent_snapshot(original),
        edits,
    })
}
#[tauri::command]
pub fn dismiss_agent_draft(id: String, inbox: State<'_, Inbox>) -> Result<(), String> {
    fs::remove_file(path(&inbox.0, &id)?).map_err(|e| e.kind().to_string())
}
