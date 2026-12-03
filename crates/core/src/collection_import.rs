mod json;
mod openapi;
pub use openapi::{OpenApiCatalog, OpenApiSource};
mod publish;
mod request;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

use reqwest::{Url, header::HeaderName};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    CancellationToken, Document, DocumentKind,
    collection::{MAX_YAML_BYTES, nonempty},
    credentials::credential_key,
    environment::validate_name,
    storage::{compact_generated_yaml, write_yaml_string},
};

const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;
const MAX_OUTPUT_BYTES: usize = 32 * 1024 * 1024;
const MAX_ITEMS: usize = 10_000;
const GENERATED_SECRET_PREFIX: &str = "__np_import_";
const IMPORTED_SECRETS: &str = "Imported secrets";
const SCHEMA: &str = "schema.getpostman.com/json/collection/v2.1.0/collection.json";
type ImportResult<T> = Result<T, ImportError>;

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportError {
    pub code: &'static str,
    pub location: &'static str,
    pub message: &'static str,
}

impl ImportError {
    fn new(code: &'static str, location: &'static str, message: &'static str) -> Self {
        Self {
            code,
            location,
            message,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct Diagnostic {
    location: String,
    severity: &'static str,
    message: &'static str,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct ItemPreview {
    id: usize,
    name: String,
    path: String,
    kind: &'static str,
    method: Option<String>,
    blocked: Option<&'static str>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    secret_names: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct VariablePreview {
    location: String,
    name: String,
    secret: bool,
    disabled: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionImportPreview {
    name: String,
    folder: String,
    environment: Option<String>,
    request_count: usize,
    folder_count: usize,
    items: Vec<ItemPreview>,
    variables: Vec<VariablePreview>,
    diagnostics: Vec<Diagnostic>,
}

impl CollectionImportPreview {
    fn new(name: &str, fallback: &str) -> Self {
        Self {
            name: name.to_owned(),
            folder: slug(name, fallback),
            environment: None,
            request_count: 0,
            folder_count: 0,
            items: vec![],
            variables: vec![],
            diagnostics: vec![],
        }
    }

    fn notice(&mut self, location: &str, message: &'static str) {
        self.diagnostics.push(Diagnostic {
            location: location.into(),
            severity: "warning",
            message,
        });
    }
}

pub struct CollectionImportPlan {
    preview: CollectionImportPreview,
    files: Vec<PlanFile>,
}

struct PlanFile {
    path: String,
    source: String,
    request_id: Option<usize>,
}

struct Candidate {
    path: String,
    location: String,
    kind: DocumentKind,
    value: Value,
    request_id: Option<usize>,
}

impl CollectionImportPlan {
    pub fn preview(&self) -> &CollectionImportPreview {
        &self.preview
    }
}

pub fn preview_postman_import(
    collection: &str,
    environment: Option<&str>,
    cancel: &CancellationToken,
) -> ImportResult<CollectionImportPlan> {
    check_cancel(cancel)?;
    let collection = json::parse(collection, "Collection", cancel)?;
    let info = &collection["info"];
    let schema = info["schema"].as_str().unwrap_or_default();
    if schema
        .strip_prefix("https://")
        .or_else(|| schema.strip_prefix("http://"))
        != Some(SCHEMA)
    {
        return Err(ImportError::new(
            "unsupported-version",
            "Collection",
            "Choose a Postman Collection v2.1 JSON export.",
        ));
    }
    let name = display_name(&info["name"]).ok_or_else(|| {
        ImportError::new(
            "invalid-source",
            "Collection",
            "The collection needs a name of 1–128 characters.",
        )
    })?;
    let items = collection["item"].as_array().ok_or_else(|| {
        ImportError::new(
            "invalid-source",
            "Collection",
            "The collection must contain an item list.",
        )
    })?;
    let mut scan = Converter {
        preview: CollectionImportPreview::new(name, "postman-collection"),
        candidates: vec![],
        secrets: BTreeSet::new(),
        referenced_secrets: BTreeSet::new(),
        url_scopes: vec![],
        url_environment: BTreeMap::new(),
        cancel,
    };
    if ["description", "version"]
        .iter()
        .any(|k| nonempty(&info[*k]))
    {
        scan.notice(
            "Collection",
            "Collection documentation and version metadata are omitted.",
        );
    }
    scan.classify_scope(&collection)?;
    let (variables, invalid) = scan.variables(&collection["variable"], "Collection");
    scan.url_scopes.push(url_variable_scope(&variables));
    scan.candidates.push(Candidate {
        path: "opencollection.yml".into(), location: "Collection".into(), kind: DocumentKind::Collection,
        value: json!({"opencollection":"1.0.0", "bundled":false, "info":{"name":name}, "request":{"variables":variables}}), request_id: None,
    });
    let mut inherited_issue = scope_issue(&collection).or(invalid);
    if let Some(issue) = scope_issue(&collection) {
        scan.notice("Collection", issue);
    }
    if let Some(source) = environment {
        let environment = json::parse(source, "Environment", cancel)?;
        let name = display_name(&environment["name"]).ok_or_else(bad_environment)?;
        if !environment["values"].is_array()
            || environment
                .get("_postman_variable_scope")
                .is_some_and(|scope| scope != "environment")
            || environment.get("info").is_some()
            || environment.get("item").is_some()
        {
            return Err(bad_environment());
        }
        let (variables, invalid) = scan.variables(&environment["values"], "Environment");
        scan.url_environment = url_variable_scope(&variables);
        inherited_issue = inherited_issue.or(invalid);
        scan.preview.environment = Some(name.into());
        scan.candidates.push(Candidate {
            path: "environments/postman.yml".into(),
            location: "Environment".into(),
            kind: DocumentKind::Environment,
            value: json!({"name":name, "variables":variables}),
            request_id: None,
        });
    }
    scan.walk(items, "", "Items", &collection["auth"], inherited_issue)?;
    scan.finish()
}

fn bad_environment() -> ImportError {
    ImportError::new(
        "invalid-source",
        "Environment",
        "Choose a Postman environment JSON export with a name and values.",
    )
}

struct Converter<'a> {
    preview: CollectionImportPreview,
    candidates: Vec<Candidate>,
    secrets: BTreeSet<String>,
    referenced_secrets: BTreeSet<String>,
    url_scopes: Vec<BTreeMap<String, UrlVariableKind>>,
    url_environment: BTreeMap<String, UrlVariableKind>,
    cancel: &'a CancellationToken,
}

#[derive(Clone, Copy)]
enum UrlVariableKind {
    Host,
    HostWithPath,
    Base,
    Unknown,
    Invalid,
}

fn url_variable_kind(row: &Value) -> UrlVariableKind {
    let Some(value) = row["value"]["data"].as_str() else {
        return UrlVariableKind::Unknown;
    };
    if value
        .chars()
        .any(|ch| ch.is_whitespace() || ch.is_control())
        || value.contains(['?', '#', '\\'])
    {
        return UrlVariableKind::Invalid;
    }
    if value.contains("://") {
        return if Url::parse(value).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && url.username().is_empty()
                && url.password().is_none()
        }) {
            UrlVariableKind::Base
        } else {
            UrlVariableKind::Invalid
        };
    }
    if !value.is_empty() && !value.contains(['/', '@']) {
        return UrlVariableKind::Host;
    }
    if let Some((host, _)) = value.split_once('/')
        && !host.is_empty()
        && !host.contains('@')
        && Url::parse(&format!("http://{value}")).is_ok_and(|url| url.host_str().is_some())
    {
        return UrlVariableKind::HostWithPath;
    }
    UrlVariableKind::Invalid
}

fn url_variable_scope(rows: &[Value]) -> BTreeMap<String, UrlVariableKind> {
    rows.iter()
        .filter(|row| row["disabled"] != true)
        .filter_map(|row| Some((row["name"].as_str()?.to_owned(), url_variable_kind(row))))
        .collect()
}

impl Converter<'_> {
    fn url_variable(&self, local: &[Value], name: &str) -> UrlVariableKind {
        local
            .iter()
            .find(|row| row["disabled"] != true && row["name"] == name)
            .map(url_variable_kind)
            .or_else(|| self.url_environment.get(name).copied())
            .or_else(|| {
                self.url_scopes
                    .iter()
                    .rev()
                    .find_map(|scope| scope.get(name).copied())
            })
            .unwrap_or(UrlVariableKind::Unknown)
    }

    fn notice(&mut self, location: &str, message: &'static str) {
        self.preview.notice(location, message);
    }

    fn classify_scope(&mut self, scope: &Value) -> ImportResult<()> {
        check_cancel(self.cancel)?;
        request::classify_auth(&scope["auth"], &mut self.secrets);
        request::classify_credentials(&scope["request"], &mut self.secrets);
        for row in scope["variable"].as_array().into_iter().flatten() {
            if (row["type"] == "secret" || row["secret"] == true)
                && let Some(name) = row["key"]
                    .as_str()
                    .or_else(|| row["id"].as_str())
                    .filter(|name| supported_variable(name))
            {
                self.secrets.insert(name.to_owned());
            }
        }
        for child in scope["item"].as_array().into_iter().flatten() {
            self.classify_scope(child)?;
        }
        Ok(())
    }

    fn variables(&mut self, input: &Value, location: &str) -> (Vec<Value>, Option<&'static str>) {
        if input.is_null() {
            return (vec![], None);
        }
        let Some(rows) = input.as_array() else {
            let issue = "The variable list is invalid.";
            self.notice(location, issue);
            return (vec![], Some(issue));
        };
        let mut names = BTreeSet::new();
        let mut result = Vec::new();
        let mut issue = None;
        let mut descriptions = false;
        let mut omitted = false;
        for row in rows {
            let enabled = row_enabled(row);
            let name = row["key"].as_str().or_else(|| row["id"].as_str());
            let name = name.filter(|name| supported_variable(name));
            let secret = row["type"] == "secret"
                || row["secret"] == true
                || name.is_some_and(|name| credential_key(name) || self.secrets.contains(name));
            if let Some(name) = name.filter(|_| secret) {
                self.secrets.insert(name.into());
            }
            let data = row["value"].as_str();
            let valid = name.is_some()
                && enabled.is_some()
                && (secret
                    || data.is_some_and(|data| !data.contains("{{") && !data.contains("}}")))
                && row["type"]
                    .as_str()
                    .is_none_or(|kind| matches!(kind, "string" | "default" | "secret" | "any"));
            if !valid {
                if enabled != Some(false) {
                    issue = Some("This scope has variables that cannot be represented.");
                } else {
                    omitted = true;
                }
                continue;
            }
            let name = name.unwrap();
            if enabled == Some(true) && !names.insert(name) {
                issue = Some("This scope has duplicate enabled variables.");
                continue;
            }
            descriptions |= nonempty(&row["description"]);
            let mut value = if secret {
                secret_variable(name)
            } else {
                json!({"name":name, "value":{"type":"string", "data":data.unwrap()}})
            };
            if enabled == Some(false) {
                value["disabled"] = true.into();
            }
            result.push(value);
        }
        if descriptions {
            self.notice(location, "Variable descriptions are omitted.");
        }
        if omitted {
            self.notice(location, "Incompatible disabled variables are omitted.");
        }
        if let Some(issue) = issue {
            self.notice(location, issue);
        }
        (result, issue)
    }

    fn walk(
        &mut self,
        items: &[Value],
        parent: &str,
        source: &str,
        inherited_auth: &Value,
        inherited_issue: Option<&'static str>,
    ) -> ImportResult<()> {
        for (index, item) in items.iter().enumerate() {
            check_cancel(self.cancel)?;
            let location = format!("{source}/{}", index + 1);
            let valid_name = display_name(&item["name"]);
            let name = valid_name.unwrap_or("Untitled");
            let separator = if parent.is_empty() { "" } else { "/" };
            let path = format!("{parent}{separator}{:05}-{}", index + 1, slug(name, "item"));
            let issue = inherited_issue.or(scope_issue(item));
            let auth = item
                .get("auth")
                .filter(|auth| !auth.is_null())
                .unwrap_or(inherited_auth);
            let id = self.preview.items.len();
            if let Some(children) = item["item"]
                .as_array()
                .filter(|_| item.get("request").is_none())
            {
                self.preview.folder_count += 1;
                check_count(self.preview.folder_count)?;
                if valid_name.is_none() {
                    self.notice(
                        &location,
                        "The folder is named Untitled because the original name is invalid.",
                    );
                }
                let (variables, invalid) = self.variables(&item["variable"], &location);
                self.url_scopes.push(url_variable_scope(&variables));
                self.preview.items.push(ItemPreview {
                    id,
                    name: name.into(),
                    path: path.clone(),
                    kind: "folder",
                    method: None,
                    blocked: None,
                    secret_names: vec![],
                });
                self.candidates.push(Candidate {
                    path: format!("{path}/folder.yml"), location: location.clone(), kind: DocumentKind::Folder,
                    value: json!({"info":{"name":name,"type":"folder","seq":index + 1},"request":{"variables":variables}}), request_id: None,
                });
                self.walk(children, &path, &location, auth, issue.or(invalid))?;
                self.url_scopes.pop();
            } else {
                self.preview.request_count += 1;
                check_count(self.preview.request_count)?;
                let path = format!("{path}.yml");
                let value = if let Some(issue) = issue.or_else(|| {
                    valid_name
                        .is_none()
                        .then_some("This request needs a valid name.")
                }) {
                    Err(issue)
                } else if item.get("item").is_some() {
                    Err("An item cannot be both a request and a folder.")
                } else {
                    request::convert(self, item, auth, name, index + 1, &location)
                };
                let mut preview = ItemPreview {
                    id,
                    name: name.into(),
                    path: path.clone(),
                    kind: "request",
                    method: None,
                    blocked: None,
                    secret_names: vec![],
                };
                match value {
                    Ok(value) => {
                        preview.method = value["http"]["method"].as_str().map(str::to_owned);
                        self.candidates.push(Candidate {
                            path,
                            location: location.clone(),
                            kind: DocumentKind::HttpRequest,
                            value,
                            request_id: Some(id),
                        });
                    }
                    Err(message) => {
                        preview.blocked = Some(message);
                        self.preview.diagnostics.push(Diagnostic {
                            location,
                            severity: "blocked",
                            message,
                        });
                    }
                }
                self.preview.items.push(preview);
            }
            if nonempty(&item["description"]) || nonempty(&item["response"]) {
                self.notice(
                    &format!("{source}/{}", index + 1),
                    "Documentation and saved examples are omitted.",
                );
            }
        }
        Ok(())
    }

    fn finish(mut self) -> ImportResult<CollectionImportPlan> {
        let mut secrets: BTreeMap<_, _> = self
            .referenced_secrets
            .iter()
            .map(|name| (name.clone(), true))
            .collect();
        for candidate in &mut self.candidates {
            check_cancel(self.cancel)?;
            let variables_path = match candidate.kind {
                DocumentKind::Collection | DocumentKind::Folder => "/request/variables",
                DocumentKind::HttpRequest => "/runtime/variables",
                DocumentKind::Environment => "/variables",
            };
            if let Some(variables) = candidate
                .value
                .pointer_mut(variables_path)
                .and_then(Value::as_array_mut)
            {
                variables.retain(|row| {
                    let name = row["name"].as_str().unwrap();
                    let disabled = row["disabled"] == true;
                    if self.secrets.contains(name) || row["secret"] == true {
                        *secrets.entry(name.to_owned()).or_default() |= !disabled;
                        false
                    } else {
                        self.preview.variables.push(VariablePreview {
                            location: candidate.location.clone(),
                            name: name.into(),
                            secret: false,
                            disabled,
                        });
                        true
                    }
                });
            }
        }
        if !secrets.is_empty() {
            self.notice(
                "Environment",
                "Secret declarations are stored in the environment without values.",
            );
            if self.preview.environment.is_none() {
                self.preview.environment = Some(IMPORTED_SECRETS.into());
                self.candidates.push(Candidate {
                    path: "environments/postman.yml".into(),
                    location: "Environment".into(),
                    kind: DocumentKind::Environment,
                    value: json!({"name":IMPORTED_SECRETS, "variables":[]}),
                    request_id: None,
                });
            }
            let environment = self
                .candidates
                .iter_mut()
                .find(|item| item.kind == DocumentKind::Environment)
                .unwrap();
            let variables = environment.value["variables"].as_array_mut().unwrap();
            for (name, enabled) in secrets {
                let mut variable = secret_variable(&name);
                if !enabled {
                    variable["disabled"] = true.into();
                }
                variables.push(variable);
                self.preview.variables.push(VariablePreview {
                    location: "Environment".into(),
                    name,
                    secret: true,
                    disabled: !enabled,
                });
            }
        }
        let mut files = Vec::with_capacity(self.candidates.len());
        let mut bytes = 0;
        for candidate in self.candidates {
            check_cancel(self.cancel)?;
            let file = PlanFile::prepare(
                candidate.path,
                candidate.kind,
                &candidate.value,
                candidate.request_id,
            )?;
            account_output(&mut bytes, file.source.len())?;
            files.push(file);
        }
        Ok(CollectionImportPlan {
            preview: self.preview,
            files,
        })
    }
}

impl PlanFile {
    fn prepare(
        path: String,
        kind: DocumentKind,
        value: &Value,
        request_id: Option<usize>,
    ) -> ImportResult<Self> {
        let mut source = String::new();
        render_yaml(value, 0, &mut source);
        compact_generated_yaml(&mut source, value);
        if source.len() > MAX_YAML_BYTES {
            return Err(ImportError::new(
                "limit",
                "Preview",
                "The generated OpenCollection file exceeds 8 MiB.",
            ));
        }
        let invalid = |_| {
            ImportError::new(
                "unsupported-feature",
                "Preview",
                "An item cannot be stored as an OpenCollection document.",
            )
        };
        let document =
            Document::from_generated_yaml(PathBuf::from(&path), source, value).map_err(invalid)?;
        document.validate(kind).map_err(invalid)?;
        Ok(Self {
            path,
            source: document.source,
            request_id,
        })
    }
}

fn account_output(bytes: &mut usize, file_bytes: usize) -> ImportResult<()> {
    *bytes += file_bytes;
    if *bytes > MAX_OUTPUT_BYTES {
        return Err(ImportError::new(
            "limit",
            "Preview",
            "The generated collection exceeds the 32 MiB total output limit.",
        ));
    }
    Ok(())
}

fn render_yaml(node: &Value, depth: usize, text: &mut String) {
    let mut field = |key: &str, value: &Value| {
        text.extend(std::iter::repeat_n(' ', depth));
        text.push_str(key);
        if (value.is_object() || value.is_array()) && nonempty(value) {
            text.push('\n');
            render_yaml(value, depth + 2, text);
        } else if let Some(value) = value.as_str() {
            text.push(' ');
            write_yaml_string(text, value, depth + 1);
        } else {
            text.push(' ');
            text.push_str(&value.to_string());
            text.push('\n');
        }
    };
    match node {
        Value::Object(map) => {
            for (key, value) in map {
                field(&format!("{key}:"), value);
            }
        }
        Value::Array(items) => {
            for value in items {
                field("-", value);
            }
        }
        _ => unreachable!("generated documents are mappings"),
    }
}

fn scope_issue(item: &Value) -> Option<&'static str> {
    let events = &item["event"];
    if nonempty(events)
        && events.as_array().is_none_or(|events| {
            events.iter().any(|event| {
                event["disabled"] != true
                    && event["script"]["disabled"] != true
                    && (nonempty(&event["script"]["src"])
                        || nonempty(&event["script"]["exec"])
                        || event["script"].as_object().is_none_or(|fields| {
                            fields.keys().any(|key| {
                                !["id", "name", "type", "src", "exec", "disabled"]
                                    .contains(&key.as_str())
                            })
                        }))
            })
        })
    {
        return Some("An active Postman script affects this item.");
    }
    [
        "protocolProfileBehavior",
        "proxy",
        "certificate",
        "settings",
    ]
    .iter()
    .any(|key| nonempty(&item[*key]))
    .then_some("Postman request settings on this item cannot be imported.")
}

fn validate_header_name(name: &str, enabled: bool) -> Result<(), &'static str> {
    let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| "A header name is invalid.")?;
    if enabled
        && matches!(
            name.as_str(),
            "host"
                | "content-length"
                | "transfer-encoding"
                | "connection"
                | "upgrade"
                | "expect"
                | "te"
                | "trailer"
                | "proxy-connection"
        )
    {
        return Err("Manually managed transport headers cannot be imported.");
    }
    Ok(())
}

fn row_enabled(row: &Value) -> Option<bool> {
    let disabled = row.get("disabled").map_or(Some(false), Value::as_bool)?;
    let enabled = row.get("enabled").map_or(Some(true), Value::as_bool)?;
    Some(!disabled && enabled)
}

fn display_name(value: &Value) -> Option<&str> {
    value
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.chars().count() <= 128 && !s.chars().any(char::is_control))
}

fn slug(name: &str, fallback: &str) -> String {
    let slug: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .take(48)
        .collect();
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        fallback.into()
    } else {
        slug.into()
    }
}

fn secret_variable(name: &str) -> Value {
    json!({"name":name,"secret":true,"type":"string"})
}

fn supported_variable(name: &str) -> bool {
    !name.starts_with(GENERATED_SECRET_PREFIX) && validate_name(name).is_ok()
}

fn check_cancel(cancel: &CancellationToken) -> ImportResult<()> {
    if cancel.is_cancelled() {
        Err(ImportError::new(
            "cancelled",
            "Import",
            "The import was cancelled.",
        ))
    } else {
        Ok(())
    }
}

fn check_count(count: usize) -> ImportResult<()> {
    if count > MAX_ITEMS {
        Err(ImportError::new(
            "limit",
            "Collection",
            "Use at most 10,000 requests and 10,000 folders.",
        ))
    } else {
        Ok(())
    }
}
