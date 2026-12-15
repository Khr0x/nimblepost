use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
    str::FromStr,
    sync::Arc,
};

use serde_json::Value;
use yaml_edit::{AsYaml, path::YamlPath};

use crate::{
    CollectionIndex, Document, DocumentKind, Error, FieldEdit, LoadedRequest, Result,
    storage::save_atomic,
    workspace::{is_yaml, skip_folder_entry},
};

#[derive(Clone, PartialEq, Eq)]
enum Target {
    Item(Vec<usize>),
    Environment(usize),
}

impl Target {
    fn paths(&self) -> (String, String) {
        match self {
            Self::Item(indices) => (
                indices
                    .iter()
                    .map(|index| format!("items[{index}]"))
                    .collect::<Vec<_>>()
                    .join("."),
                indices
                    .iter()
                    .map(|index| format!("/items/{index}"))
                    .collect(),
            ),
            Self::Environment(index) => (
                format!("config.environments[{index}]"),
                format!("/config/environments/{index}"),
            ),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Backing {
    path: PathBuf,
    source: Arc<str>,
    target: Target,
    edits: Vec<FieldEdit>,
}

impl Backing {
    pub(crate) fn source(&self) -> &str {
        &self.source
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn same_revision(&self, other: &Self) -> bool {
        self.path == other.path && self.target == other.target && self.source == other.source
    }

    pub(crate) fn with_edits(&self, edits: &[FieldEdit]) -> Self {
        let mut backing = self.clone();
        backing.edits.extend_from_slice(edits);
        backing
    }
}

/// The exact bytes replaced by a successful environment-only bundle write.
pub struct BundledEnvironmentRevision {
    path: PathBuf,
    before: Arc<str>,
    after: Arc<str>,
}

impl BundledEnvironmentRevision {
    fn new(original: &Document, saved: &Document) -> Self {
        Self {
            path: original.path().into(),
            before: Arc::from(original.original()),
            after: Arc::from(saved.original()),
        }
    }

    /// A successful save of an existing environment also leaves request nodes intact.
    pub fn from_environment_save(original: &Document, saved: &Document) -> Option<Self> {
        let before = original.backing.as_ref()?;
        let after = saved.backing.as_ref()?;
        if !matches!(before.target, Target::Environment(_))
            || before.target != after.target
            || before.path != after.path
            || before.source == after.source
        {
            return None;
        }
        Some(Self {
            path: before.path.clone(),
            before: before.source.clone(),
            after: after.source.clone(),
        })
    }

    /// Keep the request snapshot and its identity, advancing only the file revision
    /// we actually replaced. A snapshot older than an outside edit must stay stale.
    pub fn advance_request(&self, request: &mut Document) {
        if let Some(backing) = request.backing.as_mut()
            && matches!(backing.target, Target::Item(_))
            && backing.path == self.path
            && backing.source == self.before
        {
            backing.source = self.after.clone();
        }
    }
}

pub(crate) async fn reject_mixed(root: &Path, collection: &Document) -> Result<()> {
    let mut dirs = vec![(root.to_owned(), 0)];
    let mut count = 0;
    while let Some((dir, depth)) = dirs.pop() {
        let mut entries = tokio::fs::read_dir(&dir)
            .await
            .map_err(|e| Error::io(&dir, e))?;
        while let Some(entry) = entries.next_entry().await.map_err(|e| Error::io(&dir, e))? {
            let name = entry.file_name();
            if skip_folder_entry(&name.to_string_lossy()) {
                continue;
            }
            let kind = entry
                .file_type()
                .await
                .map_err(|e| Error::io(entry.path(), e))?;
            let path = entry.path();
            if kind.is_dir() {
                count += 1;
                if count > 10_000 || depth >= 64 {
                    return Err(collection
                        .error("bundled", "Collection layout exceeds the inspection limit"));
                }
                dirs.push((path, depth + 1));
            } else if kind.is_file() && path != root.join("opencollection.yml") && is_yaml(&path) {
                return Err(collection.error(
                    "bundled",
                    "Bundled and filesystem documents cannot be mixed",
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn index(root: PathBuf, collection: &Document) -> Result<CollectionIndex> {
    let mut index = CollectionIndex {
        root,
        name: collection.value()["info"]["name"].as_str().unwrap().into(),
        requests: vec![],
        folders: vec![],
        folder_names: BTreeMap::new(),
        environments: environment_names(collection)?.into_iter().collect(),
        environment_colors: collection.value()["config"]["environments"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|env| Some((env["name"].as_str()?.into(), env["color"].as_str()?.into())))
            .collect(),
        bundled: true,
    };
    walk(collection, &collection.value()["items"], "", &mut index)?;
    Ok(index)
}

fn walk(
    collection: &Document,
    items: &Value,
    parent: &str,
    index: &mut CollectionIndex,
) -> Result<()> {
    for (position, node) in items.as_array().into_iter().flatten().enumerate() {
        if position >= 10_000 {
            return Err(collection.error("items", "Use at most 10,000 items per folder"));
        }
        let position = position + 1;
        let key = if parent.is_empty() {
            format!("{position:05}")
        } else {
            format!("{parent}/{position:05}")
        };
        match node["info"]["type"].as_str() {
            Some("folder") => {
                if index.folders.len() == 10_000 {
                    return Err(collection.error("items", "Use at most 10,000 folders"));
                }
                index.folders.push(key.clone());
                if let Some(name) = node["info"]["name"].as_str() {
                    index.folder_names.insert(key.clone(), name.into());
                }
                walk(collection, &node["items"], &key, index)?;
            }
            Some("http") => {
                if index.requests.len() == 10_000 {
                    return Err(collection.error("items", "Use at most 10,000 requests"));
                }
                index.requests.push(format!("{key}.yml"));
            }
            _ => {}
        }
    }
    Ok(())
}

fn environment_names(collection: &Document) -> Result<BTreeSet<String>> {
    let mut names = BTreeSet::new();
    for environment in collection.value()["config"]["environments"]
        .as_array()
        .into_iter()
        .flatten()
    {
        let name = environment["name"]
            .as_str()
            .filter(|name| !name.is_empty())
            .ok_or_else(|| {
                collection.error("config.environments", "Environment name is required")
            })?;
        if !names.insert(name.into()) {
            return Err(collection.error("config.environments", "Environment name is already used"));
        }
    }
    Ok(names)
}

pub(crate) fn environment(collection: &Document, name: &str) -> Result<Document> {
    environment_with_source(collection, name, Arc::from(collection.original()))
}

fn environment_with_source(
    collection: &Document,
    name: &str,
    source: Arc<str>,
) -> Result<Document> {
    environment_names(collection)?;
    let (index, node) = collection.value()["config"]["environments"]
        .as_array()
        .into_iter()
        .flatten()
        .enumerate()
        .find(|(_, node)| node["name"] == name)
        .ok_or_else(|| {
            collection.error(
                "config.environments",
                "The requested environment does not exist",
            )
        })?;
    let logical = PathBuf::from("environments").join(format!("{:05}.yml", index + 1));
    projection(
        collection,
        &logical,
        node,
        Target::Environment(index),
        source,
    )
}

pub(crate) fn append_environment(
    collection: &Document,
    value: Value,
) -> Result<(Document, BundledEnvironmentRevision)> {
    let name = value["name"].as_str().unwrap().to_owned();
    if environment_names(collection)?.contains(&name) {
        return Err(collection.error("config.environments", "Environment name is already used"));
    }
    let config = &collection.value()["config"];
    let mut expected = collection.value().clone();
    let rendered = if let Some(entries) = config["environments"].as_array() {
        let syntax = yaml_edit::YamlFile::from_str(collection.original())
            .map_err(|_| collection.error("yaml", "Cannot preserve the bundled document"))?;
        if syntax.to_string() != collection.original() {
            return Err(collection.error("yaml", "Cannot preserve the bundled document"));
        }
        let document = syntax
            .document()
            .ok_or_else(|| collection.error("yaml", "Document is missing"))?;
        let node = document
            .try_get_path("config.environments")
            .map_err(|_| collection.error("config.environments", "Environment list is missing"))?;
        let span = node
            .as_node()
            .ok_or_else(|| collection.error("yaml", "Environment list position is missing"))?
            .text_range();
        let mut rendered = collection.original().to_owned();
        let start = usize::from(span.start());
        let end = usize::from(span.end());
        let list = rendered[start..end].trim_start();
        let first = end - rendered[start..end].trim_start().len();
        if list.starts_with('[') {
            let separator = if entries.is_empty() { "" } else { ", " };
            rendered.insert_str(first + 1, &format!("{value}{separator}"));
        } else if list.starts_with('-') {
            let indent = rendered[..first].rsplit('\n').next().unwrap();
            if !indent.bytes().all(|b| b == b' ') {
                return Err(collection.error("yaml", "Environment list indent is invalid"));
            }
            let newline = if rendered.contains("\r\n") {
                "\r\n"
            } else {
                "\n"
            };
            rendered.insert_str(first, &format!("- {value}{newline}{indent}"));
        } else {
            return Err(collection.error("yaml", "Environment list position is invalid"));
        }
        expected["config"]["environments"]
            .as_array_mut()
            .unwrap()
            .insert(0, value);
        rendered
    } else {
        let (path, value) = if config.is_object() {
            (
                vec!["config".into(), "environments".into()],
                Value::Array(vec![value]),
            )
        } else {
            (
                vec!["config".into()],
                serde_json::json!({"environments": [value]}),
            )
        };
        collection.edit_environment_structure(
            &mut expected,
            FieldEdit {
                path,
                value: Some(value),
            },
        )?
    };
    let saved = save_environments(collection, expected, rendered)?;
    Ok((
        environment(&saved, &name)?,
        BundledEnvironmentRevision::new(collection, &saved),
    ))
}

pub(crate) fn delete_environment(
    collection: &Document,
    original: Document,
) -> Result<BundledEnvironmentRevision> {
    let current = environment(
        collection,
        original.value()["name"].as_str().unwrap_or_default(),
    )?;
    if !current.same_revision(&original) {
        return Err(Error::Conflict {
            path: collection.path().into(),
            temporary: None,
        });
    }
    let Some(Backing {
        target: Target::Environment(index),
        ..
    }) = current.backing
    else {
        unreachable!("environment projection always has a backing")
    };
    let mut expected = collection.value().clone();
    let mut path = vec!["config".into(), "environments".into()];
    let value = if expected["config"]["environments"].as_array().unwrap().len() == 1 {
        Some(Value::Array(Vec::new()))
    } else {
        path.push(index.to_string());
        None
    };
    let rendered =
        collection.edit_environment_structure(&mut expected, FieldEdit { path, value })?;
    let saved = save_environments(collection, expected, rendered)?;
    Ok(BundledEnvironmentRevision::new(collection, &saved))
}

fn save_environments(collection: &Document, expected: Value, rendered: String) -> Result<Document> {
    let edited = Document::from_generated_yaml(collection.path().into(), rendered, &expected)?;
    edited.validate(DocumentKind::Collection)?;
    save_atomic(collection.clone(), edited)
}

fn positions(path: &Path) -> Option<Vec<usize>> {
    let mut parts = path.components().peekable();
    let mut indices = vec![];
    while let Some(component) = parts.next() {
        let Component::Normal(part) = component else {
            return None;
        };
        let part = part.to_str()?;
        let number = if parts.peek().is_none() {
            part.strip_suffix(".yml")?
        } else {
            part
        };
        if number.len() != 5 || !number.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        indices.push(number.parse::<usize>().ok()?.checked_sub(1)?);
        if indices.len() > 64 {
            return None;
        }
    }
    (!indices.is_empty()).then_some(indices)
}

fn item<'a>(
    collection: &'a Document,
    path: &Path,
    indices: &[usize],
) -> Result<(&'a Value, Vec<&'a Value>)> {
    let missing = || Error::config(path, "items", "Bundled request does not exist");
    let mut parent = collection.value();
    let mut folders = vec![];
    for (depth, index) in indices.iter().enumerate() {
        parent = parent["items"].get(index).ok_or_else(missing)?;
        if depth + 1 < indices.len() {
            if parent["info"]["type"] != "folder" {
                return Err(missing());
            }
            folders.push(parent);
        }
    }
    if parent["info"]["type"] != "http" {
        return Err(missing());
    }
    Ok((parent, folders))
}

pub(crate) fn variable_usage(
    collection: &Document,
    path: &Path,
    name: &str,
) -> Result<Option<String>> {
    let indices = positions(path)
        .ok_or_else(|| Error::config(path, "items", "Invalid bundled request path"))?;
    let (value, folders) = item(collection, path, &indices)?;
    Ok(
        crate::http::referenced_names(value, std::iter::once(collection.value()).chain(folders))
            .contains(name)
            .then(|| {
                value["info"]["name"]
                    .as_str()
                    .unwrap_or("Request")
                    .to_owned()
            }),
    )
}

fn projection(
    collection: &Document,
    relative: &Path,
    value: &Value,
    target: Target,
    source: Arc<str>,
) -> Result<Document> {
    let path = collection.path().parent().unwrap().join(relative);
    let mut document = Document::from_generated_value(path, value)?;
    document.backing = Some(Backing {
        path: collection.path().into(),
        source,
        target,
        edits: Vec::new(),
    });
    Ok(document)
}

pub(crate) fn request_document(
    collection: &Document,
    path: &Path,
    source: Arc<str>,
) -> Result<Document> {
    let indices = positions(path)
        .ok_or_else(|| Error::config(path, "items", "Invalid bundled request path"))?;
    let (value, _) = item(collection, path, &indices)?;
    projection(collection, path, value, Target::Item(indices), source)
}

pub(crate) fn load(
    collection: Document,
    path: &Path,
    environment_name: Option<&str>,
) -> Result<LoadedRequest> {
    let mut loaded = load_item(
        &collection,
        path,
        environment_name,
        Arc::from(collection.original()),
    )?;
    loaded.defaults.insert(0, collection);
    Ok(loaded)
}

/// Keep positional paths tied to the indexed YAML. Only the inherited defaults
/// are cloned per request, never the entire items tree or the YAML source.
pub(crate) struct RunBundle {
    collection: Document,
    source: Arc<str>,
    defaults: Document,
}

impl RunBundle {
    pub(crate) fn new(collection: Document) -> Result<Self> {
        let defaults = Document::from_generated_value(
            collection.path().to_owned(),
            &serde_json::json!({
                "request": collection.value()["request"],
                "extensions": collection.value()["extensions"],
            }),
        )?;
        let source = Arc::from(collection.original());
        Ok(Self {
            collection,
            source,
            defaults,
        })
    }

    pub(crate) fn load(&self, path: &Path, environment: Option<&str>) -> Result<LoadedRequest> {
        let mut loaded = load_item(&self.collection, path, environment, self.source.clone())?;
        loaded.defaults.insert(0, self.defaults.clone());
        Ok(loaded)
    }

    pub(crate) fn validate_environment(&self, name: &str) -> Result<()> {
        environment_with_source(&self.collection, name, self.source.clone()).map(|_| ())
    }
}

fn load_item(
    collection: &Document,
    path: &Path,
    environment_name: Option<&str>,
    source: Arc<str>,
) -> Result<LoadedRequest> {
    let indices = positions(path)
        .ok_or_else(|| Error::config(path, "items", "Invalid bundled request path"))?;
    let (value, folders) = item(collection, path, &indices)?;
    let request = projection(
        collection,
        path,
        value,
        Target::Item(indices),
        source.clone(),
    )?;
    let environment = environment_name
        .map(|name| environment_with_source(collection, name, source))
        .transpose()?;
    let mut defaults = vec![];
    for folder in folders {
        let values = serde_json::json!({"info":folder["info"],"request":folder["request"]});
        defaults.push(Document::from_yaml(collection.path(), values.to_string())?);
    }
    Ok(LoadedRequest {
        request,
        defaults,
        environment,
        dotenv: false,
    })
}

pub(crate) fn save(original: Document, mut edited: Document) -> Result<Document> {
    let backing = original
        .backing
        .as_ref()
        .expect("bundled document has a backing");
    let collection = Document::from_yaml(&backing.path, backing.source.to_string())?;
    if original.value() == edited.value() {
        save_atomic(collection.clone(), collection)?;
        return Ok(original);
    }
    let (yaml_path, pointer) = backing.target.paths();
    let mut expected = collection.value().clone();
    let target = expected
        .pointer_mut(&pointer)
        .ok_or_else(|| collection.error("items", "Bundled item position is missing"))?;
    let source = if let Some(pending) = edited
        .backing
        .as_ref()
        .filter(|pending| pending.same_revision(backing) && !pending.edits.is_empty())
    {
        let kind = match backing.target {
            Target::Item(_) => DocumentKind::HttpRequest,
            Target::Environment(_) => DocumentKind::Environment,
        };
        let source = collection.edit_yaml(target, kind, &yaml_path, &pending.edits)?;
        if target != edited.value() {
            return Err(collection.error("yaml", "The edit differs from the bundled request"));
        }
        source
    } else {
        *target = edited.value().clone();
        replace_item(&collection, &yaml_path, edited.value())?
    };
    let updated = Document::from_yaml(collection.path(), source)?;
    if updated.value() != &expected {
        return Err(collection.error("yaml", "The change would modify another bundled item"));
    }
    updated.validate(DocumentKind::Collection)?;
    if matches!(backing.target, Target::Environment(_)) {
        environment_names(&updated)?;
    }
    let saved = save_atomic(collection, updated)?;
    edited.backing = Some(Backing {
        path: backing.path.clone(),
        source: Arc::from(saved.original()),
        target: backing.target.clone(),
        edits: Vec::new(),
    });
    Ok(edited)
}

fn replace_item(collection: &Document, yaml_path: &str, value: &Value) -> Result<String> {
    let syntax = yaml_edit::YamlFile::from_str(collection.original())
        .map_err(|_| collection.error("yaml", "Cannot preserve the bundled document"))?;
    if syntax.to_string() != collection.original() {
        return Err(collection.error("yaml", "Cannot preserve the bundled document"));
    }
    let document = syntax
        .document()
        .ok_or_else(|| collection.error("yaml", "Document is missing"))?;
    let node = document
        .try_get_path(yaml_path)
        .map_err(|_| collection.error("items", "Bundled item position is missing"))?;
    let span = node
        .as_node()
        .ok_or_else(|| collection.error("items", "Bundled item position is missing"))?
        .text_range();
    let mut source = collection.original().to_owned();
    let (start, end) = (usize::from(span.start()), usize::from(span.end()));
    let old = source
        .get(start..end)
        .ok_or_else(|| collection.error("items", "Bundled item position is invalid"))?;
    let replacement = format!("{}{}", value, &old[old.trim_end().len()..]);
    source.replace_range(start..end, &replacement);
    Ok(source)
}
