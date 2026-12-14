use super::*;
use nimblepost_core::{
    self as core, AgentEdit, Document, DocumentKind as Kind, FieldEdit, LoadedRequest,
    workspaces::{RequestMove, RequestMoveLog, document_fingerprint},
};
use sha2::{Digest, Sha256};
use std::io::Write;

pub(super) struct Draft {
    pub root: PathBuf,
    pub workspace: u32,
    pub path: Option<String>,
    pub folder: String,
    pub original: Document,
    pub edited: Document,
    edits: Vec<AgentEdit>,
}
fn changes(a: &Value) -> Result<Vec<FieldEdit>> {
    Ok(serde_json::from_value(a["edits"].clone())?)
}
fn revision(doc: &Document) -> String {
    format!("{:x}", Sha256::digest(doc.revision_source().as_bytes()))
}
fn check(doc: &Document, a: &Value) -> Result<()> {
    if revision(doc) != string(a, "revision")? {
        return Err("Revision conflict. Read the document again.".into());
    }
    Ok(())
}
const MASK: &str = "[redacted]";
fn public_url(url: &str) -> String {
    let url = url.split('#').next().unwrap_or("");
    let (path, query) = url.split_once('?').unwrap_or((url, ""));
    if path.contains('@') {
        return MASK.into();
    }
    if query.is_empty() {
        return path.into();
    }
    let fields = query
        .split('&')
        .map(|field| {
            let (key, _) = field.split_once('=').unwrap_or((field, ""));
            let decoded = url::form_urlencoded::parse(field.as_bytes()).next();
            if decoded.is_some_and(|(name, _)| core::credential_key(&name)) {
                format!("{key}={MASK}")
            } else {
                field.to_owned()
            }
        })
        .collect::<Vec<_>>();
    format!("{path}?{}", fields.join("&"))
}
fn sanitized(v: &Value) -> Value {
    match v {
        Value::Object(map) => {
            let private = v["sensitive"] == true
                || v["secret"] == true
                || v["name"].as_str().is_some_and(core::credential_key);
            Value::Object(
                map.iter()
                    .map(|(k, x)| {
                        let masked = (private && k == "value")
                            || (k == "auth" && x.is_object())
                            || (core::credential_key(k)
                                && !(k == "secret" && x.is_boolean())
                                && k != "auth");
                        let val = if k == "auth" && x.is_object() {
                            json!({"type":x["type"],"credentials":MASK})
                        } else if k == "data"
                            && v["type"] == "json"
                            && let Some(text) = x.as_str()
                            && let Ok(body) = serde_json::from_str::<Value>(text)
                        {
                            let public = sanitized(&body);
                            if public == body {
                                x.clone()
                            } else {
                                json!(public.to_string())
                            }
                        } else if masked {
                            json!(MASK)
                        } else if k == "url" && x.is_string() {
                            let url = x.as_str().unwrap();
                            json!(public_url(url))
                        } else {
                            sanitized(x)
                        };
                        (k.clone(), val)
                    })
                    .collect(),
            )
        }
        Value::Array(rows) => Value::Array(rows.iter().map(sanitized).collect()),
        _ => v.clone(),
    }
}
fn public_doc(doc: &Document, kind: Kind) -> Value {
    let keys: &[&str] = match kind {
        Kind::HttpRequest => &["info", "http", "runtime", "settings"],
        Kind::Environment => &["name", "color", "variables"],
        _ => &["info", "request", "extensions"],
    };
    let mut v = json!({});
    for &k in keys {
        if let Some(value) = doc.value().get(k) {
            v[k] = if k == "extensions" {
                json!({"nimblepost":sanitized(&value["nimblepost"])})
            } else {
                sanitized(value)
            }
        }
    }
    v
}
/// Refuse edits that would reclassify an existing private literal as public.
/// Renaming an Authorization header in a read-only draft must not reveal its old value.
fn checked_edit(doc: &Document, kind: Kind, edits: &[FieldEdit]) -> Result<Document> {
    let edited = doc.edited(kind, edits)?;
    protect_private_values(doc, &edited, kind)?;
    Ok(edited)
}
fn protect_private_values(doc: &Document, edited: &Document, kind: Kind) -> Result<()> {
    fn hidden(original: &Value, visible: &Value, out: &mut std::collections::BTreeSet<String>) {
        if visible.as_str() == Some(MASK) {
            match original {
                Value::String(text) if !text.is_empty() => {
                    out.insert(text.clone());
                }
                Value::Object(map) => {
                    for value in map.values() {
                        hidden(value, visible, out)
                    }
                }
                _ => {}
            }
        } else if let Some(map) = original.as_object() {
            for (k, v) in map {
                if k == "auth" && v.is_object() {
                    for (key, value) in v.as_object().unwrap() {
                        if key != "type" && key != "placement" {
                            hidden(value, &json!(MASK), out)
                        }
                    }
                } else if let Some(shown) = visible.get(k) {
                    hidden(v, shown, out)
                }
            }
        } else if let Some(rows) = original.as_array() {
            for (i, v) in rows.iter().enumerate() {
                hidden(v, &visible[i], out)
            }
        }
    }
    fn count(
        v: &Value,
        private: &std::collections::BTreeSet<String>,
        counts: &mut BTreeMap<String, i64>,
        delta: i64,
    ) {
        match v {
            Value::String(s) if private.contains(s) => {
                *counts.entry(s.clone()).or_default() += delta
            }
            Value::Object(map) => map.values().for_each(|v| count(v, private, counts, delta)),
            Value::Array(rows) => rows.iter().for_each(|v| count(v, private, counts, delta)),
            _ => {}
        }
    }
    let before = public_doc(doc, kind);
    let mut private = std::collections::BTreeSet::new();
    hidden(doc.value(), &before, &mut private);
    if private.is_empty() {
        return Ok(());
    }
    let mut counts = BTreeMap::new();
    count(&before, &private, &mut counts, -1);
    count(&public_doc(edited, kind), &private, &mut counts, 1);
    if counts.values().any(|n| *n > 0) {
        return Err("Replace the private value before making this field public".into());
    }
    Ok(())
}
fn view(doc: &Document, kind: Kind) -> Value {
    json!({"document":public_doc(doc,kind),"revision":revision(doc)})
}
fn diff(before: &Value, after: &Value, path: &mut Vec<String>, rows: &mut Vec<Value>) {
    if before == after {
        return;
    }
    if let (Some(b), Some(a)) = (before.as_object(), after.as_object()) {
        let keys = b
            .keys()
            .chain(a.keys())
            .collect::<std::collections::BTreeSet<_>>();
        for key in keys {
            path.push(key.clone());
            diff(&before[key], &after[key], path, rows);
            path.pop();
        }
    } else {
        rows.push(json!({"path":path,"before":before,"after":after}))
    }
}
impl Session {
    fn draft(&self, id: u64, root: &Path) -> Result<&Draft> {
        self.drafts
            .get(&id)
            .filter(|d| d.root == root && d.workspace == self.workspace)
            .ok_or_else(|| "Unknown draft in this workspace and collection".into())
    }
    pub(super) async fn loaded(&self, a: &Value, env: Option<&str>) -> Result<LoadedRequest> {
        let root = self.selected(false)?;
        match (a["request_id"].as_str(), a["draft_id"].as_u64()) {
            (Some(id), None) => Ok(request(&root, id, env).await?),
            (None, Some(id)) => {
                let d = self.draft(id, &root)?;
                if let Some(path) = &d.path {
                    let mut loaded = request(&root, path, env).await?;
                    if !loaded.request.same_revision(&d.original) {
                        return Err("Draft source changed. Reopen the request.".into());
                    }
                    loaded.request = d.edited.clone();
                    Ok(loaded)
                } else {
                    Ok(
                        LoadedRequest::in_folder(
                            &root,
                            Path::new(&d.folder),
                            d.edited.clone(),
                            env,
                        )
                        .await?,
                    )
                }
            }
            _ => Err("Supply exactly one request_id or draft_id".into()),
        }
    }
    pub(super) async fn document_tool(&mut self, name: &str, a: &Value) -> Result<Value> {
        if name == "discard_draft" {
            return self
                .drafts
                .remove(&number(a, "draft_id")?)
                .map(|_| json!({"discarded":true}))
                .ok_or_else(|| "Unknown draft".into());
        }
        let write = matches!(
            name,
            "save_request"
                | "duplicate_request"
                | "rename_request"
                | "delete_request"
                | "update_defaults"
                | "create_environment"
                | "duplicate_environment"
                | "update_environment"
                | "delete_environment"
        );
        let root = self.selected(write)?;
        let folder = optional(a, "folder");
        if name.ends_with("_defaults") {
            let relative = Path::new(folder);
            if !relative.components().all(visible_component)
                || relative
                    .components()
                    .any(|p| p.as_os_str() == "environments")
            {
                return Err("Invalid defaults folder".into());
            }
            let directory = root.join(relative);
            if directory.canonicalize()? != directory {
                return Err("Defaults folder location changed".into());
            }
            let scope = core::load_defaults(&root, relative).await?;
            let expected = directory.join(if folder.is_empty() {
                "opencollection.yml"
            } else {
                "folder.yml"
            });
            if scope.document.file_path() != expected {
                return Err("Defaults file location changed".into());
            }
            let kind = if folder.is_empty() {
                Kind::Collection
            } else {
                Kind::Folder
            };
            if name == "get_defaults" {
                return Ok(
                    json!({"scope":view(&scope.document,kind),"revision":revision(&scope.document),"missing":scope.missing,"ancestors":scope.ancestors.iter().map(|d|json!({"source":d.path().strip_prefix(&root).ok(),"document":public_doc(d,Kind::Folder)})).collect::<Vec<_>>()}),
                );
            }
            check(&scope.document, a)?;
            let edits = changes(a)?;
            let saved = if scope.missing {
                core::create_folder_defaults(root, folder.into(), edits).await?
            } else {
                let edited = checked_edit(&scope.document, kind, &edits)?;
                core::save_document(scope.document, edited).await?
            };
            return Ok(view(&saved, kind));
        }
        if name.ends_with("_environment") {
            if name == "create_environment" {
                return Ok(view(
                    &core::create_environment(root, string(a, "name")?.into()).await?,
                    Kind::Environment,
                ));
            }
            let environment = string(a, "environment")?;
            let doc = core::load_environment(&root, environment).await?;
            match name {
                "get_environment" => {
                    let mut output = view(&doc, Kind::Environment);
                    if let Some(rows) = output["document"]["variables"].as_array_mut() {
                        for row in rows.iter_mut().filter(|r| r["secret"] == true) {
                            row["available"] = json!(
                                row["name"]
                                    .as_str()
                                    .is_some_and(|n| self.context.secrets.contains_key(n))
                            );
                        }
                    }
                    return Ok(output);
                }
                "duplicate_environment" => {
                    return Ok(view(
                        &core::duplicate_environment(root, string(a, "name")?.into(), doc).await?,
                        Kind::Environment,
                    ));
                }
                _ => check(&doc, a)?,
            }
            if name == "delete_environment" {
                core::delete_environment(root, doc).await?;
                if self.environment.as_deref() == Some(environment) {
                    self.environment = None
                }
                return Ok(json!({"deleted":true}));
            }
            let edited = checked_edit(&doc, Kind::Environment, &changes(a)?)?;
            let saved = core::save_document(doc, edited).await?;
            if self.environment.as_deref() == Some(environment) {
                self.environment = saved.value()["name"].as_str().map(str::to_owned);
            }
            return Ok(view(&saved, Kind::Environment));
        }
        match name {
            "get_request" | "create_request" | "edit_request" => {
                if name != "get_request" && self.drafts.len() >= 16 {
                    return Err("Save or discard a draft before opening another (limit 16)".into());
                }
                let path = a["request_id"].as_str().map(str::to_owned);
                let original = if let Some(p) = &path {
                    let loaded = request(&root, p, None).await?;
                    if name == "get_request" {
                        return Ok(
                            json!({"request_id":p,"document":public_doc(&loaded.request,Kind::HttpRequest),"revision":revision(&loaded.request),"sources":loaded.defaults().iter().map(|d|json!({"path":d.path().strip_prefix(&root).ok(),"defaults":public_doc(d,Kind::Folder)})).collect::<Vec<_>>()}),
                        );
                    }
                    loaded.request
                } else {
                    let index = core::collection_index(&root).await?;
                    if index.bundled {
                        return Err("Creating a new embedded request is unsupported by the collection writer".into());
                    }
                    if !folder.is_empty() && !index.folders.iter().any(|f| f == folder) {
                        return Err("Unknown destination folder".into());
                    }
                    Document::from_request_draft(
                        "draft.yml",
                        json!({"info":{"type":"http","name":string(a,"name")?},"http":{"method":a["method"].as_str().unwrap_or("GET"),"url":optional(a,"url")}}),
                        &[],
                    )?
                };
                let id = self.next();
                let result = json!({"draft_id":id,"revision":revision(&original),"document":public_doc(&original,Kind::HttpRequest)});
                self.drafts.insert(
                    id,
                    Draft {
                        workspace: self.workspace,
                        root,
                        path,
                        folder: folder.into(),
                        edited: original.clone(),
                        original,
                        edits: vec![],
                    },
                );
                Ok(result)
            }
            "duplicate_request" | "rename_request" | "delete_request" => {
                let doc = request(&root, string(a, "request_id")?, None)
                    .await?
                    .request;
                check(&doc, a)?;
                if name == "delete_request" {
                    core::delete_request(root, doc).await?;
                    return Ok(json!({"deleted":true}));
                }
                let label = string(a, "name")?.to_owned();
                let file = a["file_name"]
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| core::suggested_request_filename(&root, &label));
                if name == "rename_request" {
                    let from = doc.path().strip_prefix(&root)?.to_owned();
                    let before = document_fingerprint(&doc.value().to_string());
                    let saved = core::rename_request(root.clone(), doc, label, file).await?;
                    let to = saved.path().strip_prefix(&root)?;
                    let mut result = json!({"request_id":to,"revision":revision(&saved)});
                    if RequestMoveLog::new(&self.profile)
                        .add(RequestMove {
                            root,
                            from,
                            to: to.into(),
                            fingerprints: Some((
                                before,
                                document_fingerprint(&saved.value().to_string()),
                            )),
                        })
                        .is_err()
                    {
                        result["desktop_sync_warning"] = json!(
                            "The request was renamed, but Desktop could not be notified of the new path."
                        );
                    }
                    return Ok(result);
                }
                let saved = core::duplicate_request(root.clone(), doc, label, file).await?;
                Ok(
                    json!({"request_id":saved.path().strip_prefix(root)?,"revision":revision(&saved)}),
                )
            }
            _ => {
                let id = number(a, "draft_id")?;
                let d = self.draft(id, &root)?;
                match name {
                    "update_request" => {
                        let edits: Vec<AgentEdit> = serde_json::from_value(a["edits"].clone())?;
                        if d.edits.len() + edits.len() > core::MAX_DRAFT_EDITS {
                            return Err("Draft edit limit reached".into());
                        }
                        let (edited, _) = core::apply_agent_edits(&d.edited, &edits)?;
                        protect_private_values(&d.edited, &edited, Kind::HttpRequest)?;
                        let d = self.drafts.get_mut(&id).unwrap();
                        d.edited = edited;
                        d.edits.extend(edits);
                        Ok(
                            json!({"draft_id":id,"document":public_doc(&d.edited,Kind::HttpRequest)}),
                        )
                    }
                    "get_request_diff" => {
                        let mut rows = vec![];
                        diff(
                            &public_doc(&d.original, Kind::HttpRequest),
                            &public_doc(&d.edited, Kind::HttpRequest),
                            &mut vec![],
                            &mut rows,
                        );
                        Ok(
                            json!({"draft_id":id,"changes":rows,"edited_paths":d.edits.iter().map(AgentEdit::path).collect::<std::collections::BTreeSet<_>>(),"modified":d.original.value()!=d.edited.value()}),
                        )
                    }
                    "save_request" => {
                        let saved = if let Some(path) = &d.path {
                            let current = request(&root, path, None).await?;
                            if !d.original.same_revision(&current.request) {
                                return Err("Revision conflict. Draft retained.".into());
                            }
                            core::save_document(d.original.clone(), d.edited.clone()).await?
                        } else {
                            core::create_request_from_draft(
                                root.clone(),
                                d.folder.clone(),
                                d.edited.value()["info"]["name"]
                                    .as_str()
                                    .ok_or("Invalid draft name")?
                                    .into(),
                                d.edited.value().clone(),
                            )
                            .await?
                        };
                        let path = d.path.clone().unwrap_or_else(|| {
                            saved
                                .path()
                                .strip_prefix(&root)
                                .unwrap_or(saved.path())
                                .to_string_lossy()
                                .replace('\\', "/")
                        });
                        self.drafts.remove(&id);
                        Ok(json!({"request_id":path,"revision":revision(&saved)}))
                    }
                    "open_in_desktop" => {
                        let inbox = self.profile.join("agent-drafts");
                        std::fs::create_dir_all(&inbox)?;
                        if std::fs::read_dir(&inbox)?.take(32).count() >= 32 {
                            return Err("Desktop inbox is full".into());
                        }
                        let mut file = tempfile::NamedTempFile::new_in(&inbox)?;
                        let data = json!({"workspace":self.workspace,"root":root,"name":d.edited.value()["info"]["name"],"request":d.path,"revision":revision(&d.original),"folder":d.folder,"base":if d.path.is_none(){Some(d.original.value())}else{None},"edits":d.edits});
                        let bytes = serde_json::to_vec(&data)?;
                        if bytes.len() > 1024 * 1024 {
                            return Err("Desktop proposal exceeds 1 MiB".into());
                        }
                        file.write_all(&bytes)?;
                        let path = inbox.join(format!(
                            "{}.json",
                            file.path()
                                .file_name()
                                .unwrap()
                                .to_string_lossy()
                                .trim_start_matches('.')
                        ));
                        file.persist_noclobber(path)?;
                        Ok(
                            json!({"queued":true,"location":"Desktop > workspace menu > Review agent drafts"}),
                        )
                    }
                    _ => Err("Unknown document operation".into()),
                }
            }
        }
    }
}
fn visible_component(part: std::path::Component<'_>) -> bool {
    matches!(part,std::path::Component::Normal(name) if !core::is_hidden_collection_entry(&name.to_string_lossy()))
}

async fn request(root: &Path, id: &str, env: Option<&str>) -> Result<LoadedRequest> {
    if !Path::new(id).components().all(visible_component) {
        return Err("Invalid request ID".into());
    }
    if !matches!(
        Path::new(id).extension().and_then(|s| s.to_str()),
        Some("yml" | "yaml")
    ) {
        return Err("Expected a collection request ID".into());
    }
    let loaded = core::load_request(root, id, env).await?;
    if !loaded.request.is_bundled() && loaded.request.path() != root.join(id) {
        return Err("Request location changed".into());
    }
    Ok(loaded)
}
