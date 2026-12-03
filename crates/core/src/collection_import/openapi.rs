mod operation;
mod privacy;
mod refs;
mod servers;

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    sync::Arc,
};

use serde::Serialize;
use serde_json::{Value, json};

use super::{
    CollectionImportPlan, CollectionImportPreview, Diagnostic, IMPORTED_SECRETS, ImportError,
    ImportResult, ItemPreview, PlanFile, check_cancel, check_count, display_name, secret_variable,
    slug,
};
use crate::{CancellationToken, DocumentKind, collection::nonempty};
use refs::{Documents, Issue, Node};
use servers::Server;

const METHODS: [&str; 8] = [
    "get", "put", "post", "delete", "options", "head", "patch", "trace",
];

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenApiCatalog {
    name: String,
    file_name: String,
    servers: Vec<Server>,
}

pub struct OpenApiSource {
    catalog: OpenApiCatalog,
    documents: Documents,
    root_file: PathBuf,
    root: Arc<Value>,
    operations: Vec<Operation>,
    omits_metadata: bool,
}

struct Operation {
    route: String,
    method: String,
    name: String,
    servers: Arc<[Server]>,
    node: Option<Node>,
    inherited_parameters: Arc<Value>,
    issue: Option<&'static str>,
}

impl OpenApiSource {
    pub fn open(path: &Path, cancel: &CancellationToken) -> ImportResult<Self> {
        let (mut documents, root_file, root) =
            Documents::open(path, cancel).map_err(Issue::source_error)?;
        let version = root["openapi"].as_str().unwrap_or_default();
        if !(version
            .strip_prefix("3.0.")
            .or_else(|| version.strip_prefix("3.1."))
            .is_some_and(|minor| !minor.is_empty() && minor.bytes().all(|b| b.is_ascii_digit())))
        {
            return Err(ImportError::new(
                "unsupported-version",
                "OpenAPI",
                "Choose an OpenAPI 3.0.x or 3.1.x document.",
            ));
        }
        let name = display_name(&root["info"]["title"]).ok_or_else(|| {
            ImportError::new(
                "invalid-source",
                "OpenAPI",
                "The API needs a title of 1–128 characters.",
            )
        })?;
        let paths = root["paths"].as_object().ok_or_else(|| {
            ImportError::new(
                "invalid-source",
                "OpenAPI",
                "The document must have an object of HTTP paths.",
            )
        })?;
        let (root_servers, root_issue) = match servers::servers(root.get("servers")) {
            Ok(servers) => (
                Arc::<[Server]>::from(servers.unwrap_or_else(servers::fallback)),
                None,
            ),
            Err(Issue::Blocked(message)) => (Arc::from([]), Some(message)),
            Err(Issue::Fatal(error)) => return Err(error),
        };
        let mut operations = Vec::new();
        let mut all_servers = BTreeSet::new();
        let mut root_servers_listed = false;
        let mut omits_metadata = nonempty(&root["webhooks"])
            || nonempty(&root["externalDocs"])
            || nonempty(&root["info"]["description"]);
        for (route, path_item) in paths.iter().filter(|(key, _)| !key.starts_with("x-")) {
            check_cancel(cancel)?;
            let path_item = match documents.resolve(&root_file, path_item, cancel) {
                Ok(node) if node.value.is_object() => node,
                Ok(_) => {
                    operations.push(blocked_path(
                        operations.len(),
                        "The path item is not an object.",
                    ));
                    check_count(operations.len())?;
                    continue;
                }
                Err(Issue::Blocked(message)) => {
                    operations.push(blocked_path(operations.len(), message));
                    check_count(operations.len())?;
                    continue;
                }
                Err(Issue::Fatal(error)) => return Err(error),
            };
            let (path_servers, path_issue) =
                scope_servers(&path_item.value, &root_servers, root_issue)?;
            let parameters = Arc::new(path_item.value["parameters"].clone());
            let mut path_servers_listed = false;
            for method in METHODS
                .iter()
                .filter(|method| path_item.value.get(**method).is_some())
            {
                let raw = &path_item.value[*method];
                let method = method.to_ascii_uppercase();
                let (effective, issue) = scope_servers(raw, &path_servers, path_issue)?;
                if Arc::ptr_eq(&effective, &root_servers) {
                    if !root_servers_listed {
                        all_servers.extend(effective.iter().cloned());
                        root_servers_listed = true;
                    }
                } else if Arc::ptr_eq(&effective, &path_servers) {
                    if !path_servers_listed {
                        all_servers.extend(effective.iter().cloned());
                        path_servers_listed = true;
                    }
                } else {
                    all_servers.extend(effective.iter().cloned());
                }
                if all_servers.len() > 128 {
                    return Err(ImportError::new(
                        "limit",
                        "OpenAPI",
                        "Use at most 128 effective server URLs.",
                    ));
                }
                let fallback = format!("{method} {route}");
                let name = display_name(&raw["summary"])
                    .or_else(|| display_name(&raw["operationId"]))
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        display_name(&Value::String(fallback.clone()))
                            .map(str::to_owned)
                            .unwrap_or_else(|| {
                                format!("{method} operation {}", operations.len() + 1)
                            })
                    });
                omits_metadata |= ["description", "callbacks", "externalDocs", "responses"]
                    .iter()
                    .any(|key| nonempty(&raw[*key]));
                let invalid = (!raw.is_object() || raw.get("$ref").is_some())
                    .then_some("An operation must be an inline HTTP operation object.");
                operations.push(Operation {
                    name,
                    route: route.clone(),
                    method,
                    servers: effective,
                    node: Some(Node {
                        file: path_item.file.clone(),
                        value: raw.clone(),
                    }),
                    inherited_parameters: Arc::clone(&parameters),
                    issue: invalid.or(issue),
                });
                check_count(operations.len())?;
            }
        }
        let catalog = OpenApiCatalog {
            name: name.into(),
            file_name: root_file.to_string_lossy().into(),
            servers: all_servers.into_iter().collect(),
        };
        if operations.is_empty() || catalog.servers.is_empty() {
            return Err(ImportError::new(
                "invalid-source",
                "OpenAPI",
                operations.iter().find_map(|op| op.issue).unwrap_or(
                    "The document needs HTTP operations and at least one usable server.",
                ),
            ));
        }
        Ok(Self {
            catalog,
            documents,
            root_file,
            root,
            operations,
            omits_metadata,
        })
    }

    pub fn catalog(&self) -> &OpenApiCatalog {
        &self.catalog
    }

    pub fn preview(
        &self,
        server: usize,
        origin: Option<&str>,
        cancel: &CancellationToken,
    ) -> ImportResult<CollectionImportPlan> {
        check_cancel(cancel)?;
        let server = self.catalog.servers.get(server).ok_or_else(|| {
            ImportError::new(
                "invalid-server",
                "Server",
                "Choose a server before reviewing the import.",
            )
        })?;
        let base = servers::base(server, origin).map_err(|error| match error {
            Issue::Blocked(message) => ImportError::new("invalid-server", "Server", message),
            Issue::Fatal(error) => error,
        })?;
        let mut preview = CollectionImportPreview::new(&self.catalog.name, "openapi-collection");
        let mut files = vec![PlanFile::prepare(
            "opencollection.yml".into(),
            DocumentKind::Collection,
            &json!({
                "opencollection": "1.0.0",
                "bundled": false,
                "info": { "name": &self.catalog.name },
            }),
            None,
        )?];
        let mut bytes = files[0].source.len();
        if self.omits_metadata {
            preview.notice(
                "Collection",
                "Documentation, responses, callbacks and webhooks are omitted.",
            );
        }
        let mut documents = self.documents.clone();
        for (id, operation) in self.operations.iter().enumerate() {
            check_cancel(cancel)?;
            let location = format!("Operations/{}", id + 1);
            let path = format!("{:05}-{}.yml", id + 1, slug(&operation.name, "request"));
            let mut item = ItemPreview {
                id,
                name: operation.name.clone(),
                path: path.clone(),
                kind: "request",
                method: (!operation.method.is_empty()).then(|| operation.method.clone()),
                blocked: None,
                secret_names: vec![],
            };
            let converted = if let Some(issue) = operation.issue {
                Err(issue.into())
            } else if !operation.servers.contains(server) {
                Err("This operation uses a different server.".into())
            } else {
                operation::convert(self, &mut documents, operation, &base, id + 1, cancel)
            };
            let prepared = converted.and_then(|request| {
                let file =
                    PlanFile::prepare(path, DocumentKind::HttpRequest, &request.document, Some(id))
                        .map_err(|error| Issue::Blocked(error.message))?;
                Ok((file, request))
            });
            match prepared {
                Ok((file, request)) => {
                    for warning in request.warnings {
                        preview.notice(&location, warning);
                    }
                    item.secret_names = request.secrets;
                    super::account_output(&mut bytes, file.source.len())?;
                    files.push(file);
                }
                Err(Issue::Blocked(message)) => {
                    item.blocked = Some(message);
                    preview.diagnostics.push(Diagnostic {
                        location,
                        severity: "blocked",
                        message,
                    });
                }
                Err(Issue::Fatal(error)) => return Err(error),
            }
            preview.items.push(item);
            preview.request_count += 1;
        }
        // Budget the full environment at preview time. Publish writes only the selected subset.
        if prepare_environment(&preview.items, bytes)?.is_some() {
            preview.environment = Some(IMPORTED_SECRETS.into());
        }
        Ok(CollectionImportPlan { preview, files })
    }
}

pub(super) fn prepare_environment<'a>(
    items: impl IntoIterator<Item = &'a ItemPreview>,
    mut bytes: usize,
) -> ImportResult<Option<PlanFile>> {
    let variables: Vec<_> = items
        .into_iter()
        .flat_map(|item| &item.secret_names)
        .map(|name| secret_variable(name))
        .collect();
    if variables.is_empty() {
        return Ok(None);
    }
    let file = PlanFile::prepare(
        "environments/openapi.yml".into(),
        DocumentKind::Environment,
        &json!({ "name": IMPORTED_SECRETS, "variables": variables }),
        None,
    )?;
    super::account_output(&mut bytes, file.source.len())?;
    Ok(Some(file))
}

fn scope_servers(
    value: &Value,
    inherited: &Arc<[Server]>,
    issue: Option<&'static str>,
) -> ImportResult<(Arc<[Server]>, Option<&'static str>)> {
    match servers::servers(value.get("servers")) {
        Ok(Some(servers)) => Ok((Arc::from(servers), None)),
        Ok(None) => Ok((Arc::clone(inherited), issue)),
        Err(Issue::Blocked(message)) => Ok((Arc::from([]), Some(message))),
        Err(Issue::Fatal(error)) => Err(error),
    }
}

fn blocked_path(index: usize, issue: &'static str) -> Operation {
    Operation {
        route: String::new(),
        method: String::new(),
        name: format!("Path {}", index + 1),
        servers: Arc::from([]),
        node: None,
        inherited_parameters: Arc::new(Value::Null),
        issue: Some(issue),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherited_server_scopes_share_the_same_list() {
        let root = Arc::from(servers::fallback());
        let (inherited_path, _) = scope_servers(&json!({}), &root, None).unwrap();
        let (inherited_operation, _) = scope_servers(&json!({}), &inherited_path, None).unwrap();
        assert!(Arc::ptr_eq(&root, &inherited_operation));

        let (overridden_path, _) = scope_servers(
            &json!({"servers":[{"url":"https://example.test/v1"}]}),
            &root,
            None,
        )
        .unwrap();
        let (inherited_override, _) = scope_servers(&json!({}), &overridden_path, None).unwrap();
        assert!(Arc::ptr_eq(&overridden_path, &inherited_override));
        assert!(!Arc::ptr_eq(&root, &inherited_override));
    }
}
