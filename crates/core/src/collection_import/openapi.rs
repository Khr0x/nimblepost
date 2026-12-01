mod operation;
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
    Candidate, CollectionImportPlan, Converter, Diagnostic, ImportError, ImportResult, ItemPreview,
    check_cancel, check_count, display_name, slug,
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
    servers: Vec<Server>,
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
            Ok(servers) => (servers.unwrap_or_else(servers::fallback), None),
            Err(Issue::Blocked(message)) => (vec![], Some(message)),
            Err(Issue::Fatal(error)) => return Err(error),
        };
        let mut operations = Vec::new();
        let mut all_servers: BTreeSet<Server> = root_servers.iter().cloned().collect();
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
            for method in METHODS
                .iter()
                .filter(|method| path_item.value.get(**method).is_some())
            {
                let raw = &path_item.value[*method];
                let method = method.to_ascii_uppercase();
                let (effective, issue) = scope_servers(raw, &path_servers, path_issue)?;
                all_servers.extend(effective.iter().cloned());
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
                "The document needs HTTP operations and at least one usable server.",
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
        let mut plan = Converter::new(
            &self.catalog.name,
            "openapi-collection",
            "environments/openapi.yml",
            cancel,
        );
        plan.candidates.push(Candidate {
            path:"opencollection.yml".into(),location:"Collection".into(),kind:DocumentKind::Collection,
            value:json!({"opencollection":"1.0.0","bundled":false,"info":{"name":&self.catalog.name}}),request_id:None,
        });
        if self.omits_metadata {
            plan.notice(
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
            };
            let converted = if let Some(issue) = operation.issue {
                Err(issue.into())
            } else if !operation.servers.contains(server) {
                Err("This operation uses a different server.".into())
            } else {
                operation::convert(self, &mut documents, operation, &base, id + 1, cancel)
            };
            match converted {
                Ok(request) => {
                    for warning in request.warnings {
                        plan.notice(&location, warning);
                    }
                    plan.referenced_secrets.extend(request.secrets);
                    plan.candidates.push(Candidate {
                        path,
                        location,
                        kind: DocumentKind::HttpRequest,
                        value: request.document,
                        request_id: Some(id),
                    });
                }
                Err(Issue::Blocked(message)) => {
                    item.blocked = Some(message);
                    plan.preview.diagnostics.push(Diagnostic {
                        location,
                        severity: "blocked",
                        message,
                    });
                }
                Err(Issue::Fatal(error)) => return Err(error),
            }
            plan.preview.items.push(item);
            plan.preview.request_count += 1;
        }
        plan.finish()
    }
}

fn scope_servers(
    value: &Value,
    inherited: &[Server],
    issue: Option<&'static str>,
) -> ImportResult<(Vec<Server>, Option<&'static str>)> {
    match servers::servers(value.get("servers")) {
        Ok(Some(servers)) => Ok((servers, None)),
        Ok(None) => Ok((inherited.to_vec(), issue)),
        Err(Issue::Blocked(message)) => Ok((vec![], Some(message))),
        Err(Issue::Fatal(error)) => Err(error),
    }
}

fn blocked_path(index: usize, issue: &'static str) -> Operation {
    Operation {
        route: String::new(),
        method: String::new(),
        name: format!("Path {}", index + 1),
        servers: vec![],
        node: None,
        inherited_parameters: Arc::new(Value::Null),
        issue: Some(issue),
    }
}
