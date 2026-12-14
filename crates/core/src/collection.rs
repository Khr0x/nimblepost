use std::{
    collections::BTreeMap,
    path::{Component, Path, PathBuf},
    sync::{Arc, LazyLock},
};

use serde_json::{Map, Value};
use tokio::io::AsyncReadExt;
use yaml_rust2::{
    Yaml, YamlLoader,
    scanner::{Scanner, Token, TokenType},
};

use crate::{Error, Result, bundled};

pub const MAX_YAML_BYTES: usize = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DocumentKind {
    Collection,
    HttpRequest,
    Folder,
    Environment,
}

/// Source document; edits preserve untouched syntax instead of serializing the projection.
#[derive(Clone)]
pub struct Document {
    pub(crate) path: PathBuf,
    pub(crate) source: String,
    pub(crate) value: Value,
    pub(crate) backing: Option<bundled::Backing>,
}

static VALIDATORS: LazyLock<BTreeMap<DocumentKind, jsonschema::Validator>> = LazyLock::new(|| {
    let schema: Value = serde_json::from_str(include_str!(
        "../../../schemas/opencollection/1.0.0/opencollection.schema.json"
    ))
    .expect("checked-in schema must be valid JSON");
    [
        (DocumentKind::Collection, None),
        (DocumentKind::HttpRequest, Some("HttpRequest")),
        (DocumentKind::Folder, Some("Folder")),
        (DocumentKind::Environment, Some("Environment")),
    ]
    .into_iter()
    .map(|(kind, definition)| {
        let mut selected = schema.clone();
        selected["$defs"]["Extensions"]["properties"]["nimblepost"] = serde_json::json!({
            "type": "object",
            "properties": { "assertions": {
                "type": "array", "maxItems": 64, "items": { "$ref": "#/$defs/Assertion" }
            }}
        });
        // Filesystem folders can carry the same NimblePost extension as collections.
        selected["$defs"]["Folder"]["properties"]["extensions"] =
            schema["properties"]["extensions"].clone();
        for (parent, list, row) in [
            ("HttpRequestRuntime", "variables", "Variable"),
            ("HttpRequestDetails", "headers", "HttpRequestHeader"),
            ("HttpRequestDetails", "params", "HttpRequestParam"),
            ("RequestDefaults", "headers", "HttpRequestHeader"),
            ("RequestDefaults", "variables", "Variable"),
        ] {
            let mut definition = schema["$defs"][row].clone();
            definition["properties"]["required"] = serde_json::json!({ "type": "boolean" });
            definition["properties"]["sensitive"] = serde_json::json!({ "type": "boolean" });
            let extended = format!("NimblePost{row}");
            selected["$defs"][extended.as_str()] = definition;
            selected["$defs"][parent]["properties"][list]["items"]["$ref"] =
                Value::String(format!("#/$defs/{extended}"));
        }
        if let Some(name) = definition {
            // Keep $defs for local references; validate the selected file type.
            selected.as_object_mut().unwrap().remove("properties");
            selected["$ref"] = Value::String(format!("#/$defs/{name}"));
        }
        (
            kind,
            jsonschema::validator_for(&selected).expect("checked-in schema must compile"),
        )
    })
    .collect()
});

impl Document {
    pub fn from_yaml(path: impl Into<PathBuf>, source: impl Into<String>) -> Result<Self> {
        let path = path.into();
        let source = source.into();
        let value = parse_yaml(&path, &source)?;
        if !value.is_object() {
            return Err(Error::config(path, "yaml", "The root must be an object"));
        }
        Ok(Self {
            path,
            source,
            value,
            backing: None,
        })
    }

    pub async fn read(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref();
        let resolved = tokio::fs::canonicalize(path)
            .await
            .map_err(|error| Error::io(path, error))?;
        let path = resolved.as_path();
        let file = tokio::fs::File::open(path)
            .await
            .map_err(|error| Error::io(path, error))?;
        let mut bytes = Vec::new();
        file.take((MAX_YAML_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .await
            .map_err(|error| Error::io(path, error))?;
        if bytes.len() > MAX_YAML_BYTES {
            return Err(Error::config(path, "yaml", "File exceeds 8 MiB"));
        }
        let source = String::from_utf8(bytes)
            .map_err(|_| Error::config(path, "yaml", "UTF-8 encoding is required"))?;
        Self::from_yaml(path, source)
    }

    /// Physical file containing this document, including projections of a bundled collection.
    pub fn file_path(&self) -> &Path {
        self.backing
            .as_ref()
            .map_or(&self.path, |backing| backing.path())
    }

    pub fn same_revision(&self, other: &Self) -> bool {
        self.path == other.path
            && match (&self.backing, &other.backing) {
                (Some(left), Some(right)) => left.same_revision(right),
                (None, None) => self.source == other.source,
                _ => false,
            }
    }

    /// Complete physical source at the time this document was opened.
    pub fn revision_source(&self) -> &str {
        self.backing
            .as_ref()
            .map_or(self.source.as_str(), |b| b.source())
    }

    pub fn is_bundled(&self) -> bool {
        self.backing.is_some()
    }

    pub fn original(&self) -> &str {
        &self.source
    }
    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn validate(&self, kind: DocumentKind) -> Result<()> {
        VALIDATORS[&kind].validate(&self.value).map_err(|error| {
            Error::config(
                &self.path,
                error.instance_path().to_string(),
                "Field is incompatible with the OpenCollection 1.0.0 schema",
            )
        })
    }

    pub fn value(&self) -> &Value {
        &self.value
    }

    pub fn diagnostics(&self, kind: DocumentKind) -> Vec<String> {
        VALIDATORS[&kind]
            .iter_errors(&self.value)
            .map(|error| {
                format!(
                    "{}: Field is incompatible with OpenCollection 1.0.0",
                    error.instance_path()
                )
            })
            .collect()
    }

    pub(crate) fn validation_signatures(
        &self,
        kind: DocumentKind,
    ) -> std::collections::BTreeSet<String> {
        VALIDATORS[&kind]
            .iter_errors(&self.value)
            .map(|error| format!("{}|{:?}", error.instance_path(), error.kind()))
            .collect()
    }

    pub(crate) fn error(&self, field: &str, message: &'static str) -> Error {
        Error::config(&self.path, field, message)
    }
}

pub(crate) fn parse_yaml(path: &Path, source: &str) -> Result<Value> {
    if source.len() > MAX_YAML_BYTES {
        return Err(Error::config(path, "yaml", "File exceeds 8 MiB"));
    }
    // Scan before allocating the tree: reject alias expansion and deep nesting.
    let mut scanner = Scanner::new(source.chars());
    let mut depth = 0usize;
    for Token(_, token) in scanner.by_ref() {
        match token {
            TokenType::Anchor(_)
            | TokenType::Alias(_)
            | TokenType::Tag(..)
            | TokenType::TagDirective(..) => {
                return Err(Error::config(
                    path,
                    "yaml",
                    "YAML anchors, aliases, and tags are unsupported",
                ));
            }
            TokenType::VersionDirective(major, minor) if (major, minor) != (1, 2) => {
                return Err(Error::config(path, "yaml", "YAML 1.2 is required"));
            }
            TokenType::BlockMappingStart
            | TokenType::BlockSequenceStart
            | TokenType::FlowMappingStart
            | TokenType::FlowSequenceStart => {
                depth += 1;
                if depth > 64 {
                    return Err(Error::config(path, "yaml", "Maximum depth is 64"));
                }
            }
            TokenType::BlockEnd | TokenType::FlowMappingEnd | TokenType::FlowSequenceEnd => {
                depth = depth.saturating_sub(1)
            }
            _ => {}
        }
    }
    if let Some(error) = scanner.get_error() {
        return Err(yaml_error(path, &error));
    }
    let mut docs = YamlLoader::load_from_str(source).map_err(|error| yaml_error(path, &error))?;
    if docs.len() != 1 {
        return Err(Error::config(
            path,
            "yaml",
            "Exactly one YAML document is required",
        ));
    }
    json_value(docs.remove(0), path)
}

fn yaml_error(path: &Path, error: &yaml_rust2::scanner::ScanError) -> Error {
    Error::Yaml {
        path: path.into(),
        line: error.marker().line(),
        column: error.marker().col(),
    }
}

fn json_value(node: Yaml, path: &Path) -> Result<Value> {
    Ok(match node {
        Yaml::String(value) => Value::String(value),
        Yaml::Integer(value) => Value::from(value),
        Yaml::Boolean(value) => Value::Bool(value),
        Yaml::Null => Value::Null,
        Yaml::Real(value) => {
            Value::Number(crate::json::yaml_number(&value).ok_or_else(|| {
                Error::config(path, "yaml", "Number cannot be represented in JSON")
            })?)
        }
        Yaml::Array(values) => Value::Array(
            values
                .into_iter()
                .map(|v| json_value(v, path))
                .collect::<Result<_>>()?,
        ),
        Yaml::Hash(values) => {
            let mut map = Map::new();
            for (key, value) in values {
                let Yaml::String(key) = key else {
                    return Err(Error::config(path, "yaml", "Keys must be strings"));
                };
                if key == "<<" {
                    return Err(Error::config(
                        path,
                        "yaml",
                        "YAML merge keys are unsupported",
                    ));
                }
                map.insert(key, json_value(value, path)?);
            }
            Value::Object(map)
        }
        _ => return Err(Error::config(path, "yaml", "Unsupported YAML node")),
    })
}

/// Collection and folder defaults are ordered from least to most specific.
pub struct LoadedRequest {
    pub request: Document,
    pub(crate) defaults: Vec<Document>,
    pub(crate) environment: Option<Document>,
    pub(crate) dotenv: bool,
}

impl LoadedRequest {
    /// Defaults in the order applied during execution, from the collection to the nearest folder.
    pub fn defaults(&self) -> &[Document] {
        &self.defaults
    }

    /// Execute an unsaved request with the selected collection's defaults and environment.
    pub async fn in_collection(
        root: impl AsRef<Path>,
        request: Document,
        environment: Option<&str>,
    ) -> Result<Self> {
        request.validate(DocumentKind::HttpRequest)?;
        let root = root.as_ref();
        let collection = read_collection(root).await?;
        let environment = match environment {
            Some(name) if collection.value["bundled"] == true => {
                Some(bundled::environment(&collection, name)?)
            }
            Some(name) => Some(read_filesystem_environment(root, name).await?),
            None => None,
        };
        Ok(Self {
            request,
            defaults: vec![collection],
            environment,
            dotenv: false,
        })
    }

    /// Resolve an unsaved request with the defaults of its intended filesystem folder.
    pub async fn in_folder(
        root: &Path,
        folder: &Path,
        request: Document,
        environment: Option<&str>,
    ) -> Result<Self> {
        let mut loaded = Self::in_collection(root, request, environment).await?;
        if !folder.as_os_str().is_empty() {
            if folder.components().any(|part| !matches!(part, Component::Normal(name)
                if !crate::is_hidden_collection_entry(&name.to_string_lossy()) && name != "environments")) {
                return Err(Error::config(folder, "folder", "Invalid draft folder"));
            }
            let scope = load_defaults(root, folder).await?;
            if scope.document.file_path() != root.join(folder).join("folder.yml") {
                return Err(Error::config(
                    folder,
                    "folder",
                    "Draft folder location changed",
                ));
            }
            loaded.defaults = scope.ancestors;
            if !scope.missing {
                loaded.defaults.push(scope.document);
            }
        }
        Ok(loaded)
    }

    /// A standalone request has no collection defaults or implicit environment.
    pub fn standalone(request: Document) -> Result<Self> {
        request.validate(DocumentKind::HttpRequest)?;
        Ok(Self {
            request,
            defaults: Vec::new(),
            environment: None,
            dotenv: false,
        })
    }

    /// Use a validated environment provided by the caller for this execution only.
    pub fn set_dotenv_environment(&mut self, environment: Document) -> Result<()> {
        environment.validate(DocumentKind::Environment)?;
        self.environment = Some(environment);
        self.dotenv = true;
        Ok(())
    }

    /// Edit only the in-memory execution target. The original YAML is unchanged.
    pub fn set_http_target(&mut self, method: String, url: String) {
        self.request.value["http"]["method"] = Value::String(method);
        self.request.value["http"]["url"] = Value::String(url);
    }
}

/// Load a request relative to an explicitly opened filesystem collection.
pub async fn load_request(
    root: impl AsRef<Path>,
    request: impl AsRef<Path>,
    environment: Option<&str>,
) -> Result<LoadedRequest> {
    let root = tokio::fs::canonicalize(root.as_ref())
        .await
        .map_err(|e| Error::io(root.as_ref(), e))?;
    let relative = request.as_ref();
    if relative.is_absolute()
        || relative
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(Error::config(
            relative,
            "path",
            "Request path must be relative to the collection root",
        ));
    }
    if relative.components().any(|c| {
        matches!(
            c.as_os_str().to_str(),
            Some(".git" | "node_modules" | "environments")
        )
    }) || matches!(
        relative.file_name().and_then(|s| s.to_str()),
        Some("opencollection.yml" | "folder.yml")
    ) {
        return Err(Error::config(
            relative,
            "path",
            "This path does not point to a request file",
        ));
    }
    let collection = read_collection(&root).await?;
    if collection.value["bundled"] == true {
        return bundled::load(collection, relative, environment);
    }
    let mut defaults = vec![collection];
    defaults.extend(filesystem_folder_defaults(&root, relative.parent()).await?);
    let request = read_within(&root, relative).await?;
    request.validate(DocumentKind::HttpRequest)?;
    let environment = match environment {
        Some(name) => Some(read_filesystem_environment(&root, name).await?),
        None => None,
    };
    Ok(LoadedRequest {
        request,
        defaults,
        environment,
        dotenv: false,
    })
}

async fn filesystem_folder_defaults(root: &Path, parent: Option<&Path>) -> Result<Vec<Document>> {
    let mut defaults = vec![];
    let mut folder_path = PathBuf::new();
    if let Some(parent) = parent {
        for component in parent.components() {
            folder_path.push(component);
            let metadata = folder_path.join("folder.yml");
            match read_within(root, &metadata).await {
                Ok(folder) => {
                    folder.validate(DocumentKind::Folder)?;
                    defaults.push(folder);
                }
                Err(Error::Io {
                    kind: std::io::ErrorKind::NotFound,
                    ..
                }) => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(defaults)
}

#[derive(serde::Serialize)]
pub struct VariableUsage {
    pub path: String,
    pub name: String,
}

#[derive(Default, serde::Serialize)]
pub struct VariableUsages {
    pub requests: Vec<VariableUsage>,
    pub skipped: usize,
}

pub async fn environment_variable_usage(root: &Path, name: &str) -> Result<VariableUsages> {
    let index = crate::collection_index(root).await?;
    let collection = read_collection(&index.root).await?;
    let mut result = VariableUsages::default();
    let mut folder_defaults = None;
    for path in index.requests {
        let entry = if index.bundled {
            bundled::variable_usage(&collection, Path::new(&path), name)
        } else {
            let relative = Path::new(&path);
            let parent = relative.parent().unwrap_or_else(|| Path::new(""));
            if folder_defaults
                .as_ref()
                .is_none_or(|(cached, _)| cached != parent)
            {
                folder_defaults = Some((
                    parent.to_path_buf(),
                    filesystem_folder_defaults(&index.root, Some(parent)).await,
                ));
            }
            match &folder_defaults.as_ref().unwrap().1 {
                Ok(defaults) => read_within(&index.root, relative).await.map(|doc| {
                    let referenced = doc.value()["info"]["type"] == "http"
                        && crate::http::referenced_names(
                            doc.value(),
                            std::iter::once(collection.value())
                                .chain(defaults.iter().map(Document::value)),
                        )
                        .contains(name);
                    referenced.then(|| {
                        doc.value()["info"]["name"]
                            .as_str()
                            .unwrap_or("Request")
                            .to_owned()
                    })
                }),
                Err(_) => {
                    result.skipped += 1;
                    continue;
                }
            }
        };
        match entry {
            Ok(Some(name)) => result.requests.push(VariableUsage { path, name }),
            Ok(None) => {}
            Err(_) => result.skipped += 1,
        }
    }
    Ok(result)
}

pub(crate) async fn read_collection(root: &Path) -> Result<Document> {
    let collection = read_within(root, Path::new("opencollection.yml")).await?;
    collection.validate(DocumentKind::Collection)?;
    if collection.value["opencollection"] != "1.0.0" {
        return Err(collection.error("opencollection", "Version must be the string 1.0.0"));
    }
    if collection.value["info"]["name"]
        .as_str()
        .is_none_or(str::is_empty)
    {
        return Err(collection.error("info.name", "Collection name is required"));
    }
    for key in collection.value.as_object().unwrap().keys() {
        if ![
            "opencollection",
            "info",
            "config",
            "items",
            "request",
            "docs",
            "bundled",
            "extensions",
        ]
        .contains(&key.as_str())
        {
            return Err(collection.error(key, "Root field is unsupported for execution"));
        }
    }
    if collection.value["bundled"] == true {
        bundled::reject_mixed(root, &collection).await?;
    } else if nonempty(&collection.value["items"])
        || nonempty(&collection.value["config"]["environments"])
    {
        return Err(collection.error(
            "bundled/items",
            "Inline items and environments require bundled: true",
        ));
    }
    reject_active(
        &collection,
        &collection.value["config"],
        &["proxy", "clientCertificates", "protobuf"],
    )?;
    Ok(collection)
}

/// Read a persisted request by the layout's workspace-relative identifier.
pub async fn read_collection_request(root: &Path, path: &Path) -> Result<Document> {
    let collection = read_collection(root).await?;
    if collection.value["bundled"] == true {
        bundled::request_document(&collection, path, Arc::from(collection.original()))
    } else {
        read_within(root, path).await
    }
}

/// Read visible request documents, parsing a bundled collection only once.
pub async fn visit_collection_requests(
    root: &Path,
    paths: &[String],
    mut visit: impl FnMut(&str, &Document),
) -> Result<()> {
    let collection = read_collection(root).await?;
    let bundled_source: Option<Arc<str>> =
        (collection.value["bundled"] == true).then(|| Arc::from(collection.original()));
    for path in paths {
        let result = if let Some(source) = &bundled_source {
            bundled::request_document(&collection, Path::new(path), source.clone())
        } else {
            read_within(root, Path::new(path)).await
        };
        if let Ok(document) = result {
            visit(path, &document);
        }
    }
    Ok(())
}

pub(crate) async fn require_filesystem(root: &Path) -> Result<()> {
    let collection = read_collection(root).await?;
    if collection.value["bundled"] == true {
        return Err(collection.error("bundled", "This operation requires a filesystem collection"));
    }
    Ok(())
}

pub(crate) async fn optional_collection(root: &Path) -> Result<Option<Document>> {
    let marker = root.join("opencollection.yml");
    match tokio::fs::symlink_metadata(&marker).await {
        Ok(_) => read_collection(root).await.map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Error::io(marker, error)),
    }
}

pub async fn read_within(root: &Path, relative: &Path) -> Result<Document> {
    let path = root.join(relative);
    let resolved = tokio::fs::canonicalize(&path)
        .await
        .map_err(|e| Error::io(&path, e))?;
    if !resolved.starts_with(root) {
        return Err(Error::config(
            path,
            "path",
            "Path is outside the open collection root",
        ));
    }
    Document::read(resolved).await
}

/// Editable scope and its ancestors; opening a folder without metadata never writes it.
pub struct DefaultsDocument {
    pub document: Document,
    pub ancestors: Vec<Document>,
    pub missing: bool,
}

pub async fn load_defaults(root: &Path, folder: &Path) -> Result<DefaultsDocument> {
    let root = tokio::fs::canonicalize(root)
        .await
        .map_err(|e| Error::io(root, e))?;
    if folder.components().count() > 64
        || folder.components().any(|part| {
            !matches!(part, Component::Normal(_))
                || matches!(
                    part.as_os_str().to_str(),
                    Some(".git" | "node_modules" | "environments")
                )
        })
    {
        return Err(Error::config(
            folder,
            "folder",
            "Relative folder path is not allowed",
        ));
    }
    let directory = tokio::fs::canonicalize(root.join(folder))
        .await
        .map_err(|e| Error::io(root.join(folder), e))?;
    if !directory.starts_with(&root) || !directory.is_dir() {
        return Err(Error::config(
            folder,
            "folder",
            "Folder is outside the open collection root",
        ));
    }
    let collection = read_within(&root, Path::new("opencollection.yml")).await?;
    if collection.value["opencollection"] != "1.0.0"
        || collection.value["bundled"] == true
        || nonempty(&collection.value["items"])
        || nonempty(&collection.value["config"]["environments"])
    {
        return Err(collection.error(
            "opencollection",
            "OpenCollection 1.0.0 filesystem defaults are required",
        ));
    }
    let mut documents = vec![collection];
    let mut relative = PathBuf::new();
    let mut missing = false;
    for part in folder.components() {
        relative.push(part);
        let path = relative.join("folder.yml");
        match tokio::fs::symlink_metadata(root.join(&path)).await {
            Ok(_) => {
                let doc = read_within(&root, &path).await?;
                documents.push(doc);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if relative == folder {
                    missing = true;
                    documents.push(Document::from_yaml(
                        directory.join("folder.yml"),
                        serde_json::json!({"info": {"name": part.as_os_str().to_string_lossy(), "type": "folder"}}).to_string(),
                    )?);
                }
            }
            Err(e) => return Err(Error::io(root.join(path), e)),
        }
    }
    Ok(DefaultsDocument {
        document: documents.pop().expect("collection is always present"),
        ancestors: documents,
        missing,
    })
}

pub async fn load_environment(root: &Path, name: &str) -> Result<Document> {
    if let Some(collection) = optional_collection(root).await?
        && collection.value["bundled"] == true
    {
        return bundled::environment(&collection, name);
    }
    read_filesystem_environment(root, name).await
}

async fn read_filesystem_environment(root: &Path, name: &str) -> Result<Document> {
    let dir = root.join("environments");
    let mut entries = tokio::fs::read_dir(&dir)
        .await
        .map_err(|e| Error::io(&dir, e))?;
    let mut selected = None;
    let mut names = std::collections::BTreeSet::new();
    while let Some(entry) = entries.next_entry().await.map_err(|e| Error::io(&dir, e))? {
        let path = entry.path();
        if !matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("yml" | "yaml")
        ) {
            continue;
        }
        let doc = read_within(root, path.strip_prefix(root).unwrap()).await?;
        doc.validate(DocumentKind::Environment)?;
        let doc_name = doc.value["name"].as_str().unwrap();
        if doc_name.is_empty() || !names.insert(doc_name.to_owned()) {
            return Err(doc.error("name", "Environment name is empty or already used"));
        }
        if doc_name == name {
            selected = Some(doc);
        }
    }
    selected.ok_or_else(|| {
        Error::config(
            dir,
            "environment",
            "The requested environment does not exist",
        )
    })
}

pub(crate) fn nonempty(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
        _ => true,
    }
}

pub(crate) fn reject_active(doc: &Document, value: &Value, keys: &[&str]) -> Result<()> {
    for key in keys {
        let field = &value[*key];
        let active = if let Some(items) = field.as_array() {
            items.iter().any(|item| item["disabled"] != true)
        } else {
            nonempty(field)
        };
        if active {
            return Err(doc.error(key, "Enabled setting is unsupported"));
        }
    }
    Ok(())
}
