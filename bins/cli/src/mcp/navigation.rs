use super::*;
use nimblepost_core::{
    collection_index, create_collection, create_folder, rename_folder, visit_collection_requests,
    workspaces::{CollectionRef, Workspace},
};

fn references(w: &Workspace) -> Vec<Value> {
    w.collections.iter().map(|c|json!({"collection_id":c.root,"name":c.name,"read_only":c.read_only,"available":c.root.is_dir()})).collect()
}
impl Session {
    fn authorized_directory(&self, path: &str) -> Result<PathBuf> {
        let path = Path::new(path).canonicalize()?;
        if !path.is_dir() || !self.options.roots.iter().any(|r| path.starts_with(r)) {
            return Err("Directory is outside the configured --root directories".into());
        }
        Ok(path)
    }
    pub(super) async fn navigation(&mut self, name: &str, a: &Value) -> Result<Value> {
        let mut store = self.store()?;
        let reg = &store.registry;
        if name == "list_workspaces" {
            return Ok(
                json!({"workspaces":reg.workspaces.iter().map(|w|json!({"workspace_id":w.id,"name":w.name})).collect::<Vec<_>>()}),
            );
        }
        let id = match a.get("workspace_id") {
            Some(_) => u32::try_from(number(a, "workspace_id")?)?,
            None => self.workspace,
        };
        if name == "create_workspace" || name == "duplicate_workspace" {
            let new_name = string(a, "name")?.to_owned();
            let old_active = reg.active_workspace;
            let copy = if name == "duplicate_workspace" {
                Some(
                    reg.workspaces
                        .iter()
                        .find(|w| w.id == id)
                        .ok_or("Unknown workspace")?
                        .clone(),
                )
            } else {
                None
            };
            let mut created = 0;
            store.update(|r| {
                r.create(new_name)?;
                created = r.active_workspace;
                if let Some(w) = copy {
                    r.active_mut().collections = w.collections;
                    r.active_mut().active_collection = w.active_collection;
                }
                r.active_workspace = old_active;
                Ok(())
            })?;
            return Ok(json!({"workspace_id":created}));
        }
        if name == "rename_workspace" {
            let label = string(a, "name")?.to_owned();
            store.update(|r| r.rename(id, label))?;
            return Ok(json!({"workspace_id":id}));
        }
        if name == "remove_workspace" {
            let registry = store.update(|r| r.remove(id))?;
            if self.workspace == id {
                self.workspace = registry.active_workspace;
                self.collection = registry.active().active_collection.clone();
                self.environment = None;
            }
            return Ok(self.context_view());
        }
        let w = reg
            .workspaces
            .iter()
            .find(|w| w.id == id)
            .ok_or("Unknown workspace; select another workspace")?;
        match name {
            "get_workspace" => Ok(
                json!({"workspace_id":id,"name":w.name,"collections":references(w),"active_collection":w.active_collection}),
            ),
            "select_workspace" => {
                self.workspace = id;
                self.collection = w.active_collection.clone();
                self.environment = None;
                Ok(self.context_view())
            }
            "list_collections" => Ok(json!({"collections":references(w)})),
            "get_collection" | "select_collection" => {
                let path = Path::new(string(a, "collection_id")?);
                let c = w
                    .collections
                    .iter()
                    .find(|c| c.root == path)
                    .ok_or("Unknown collection")?;
                if name == "select_collection" {
                    self.collection = Some(c.root.clone());
                    self.environment = None;
                    return Ok(self.context_view());
                }
                if !path.is_dir() {
                    return Ok(json!({"collection_id":path,"name":c.name,"available":false}));
                }
                let i = collection_index(path).await?;
                if i.root != path {
                    return Err("Collection location changed".into());
                }
                Ok(
                    json!({"collection_id":path,"name":i.name,"available":true,"read_only":c.read_only,"bundled":i.bundled,"requests":i.requests.len(),"folders":i.folders.len(),"environments":i.environments}),
                )
            }
            "create_collection" | "attach_collection" => {
                let path = if name == "create_collection" {
                    create_collection(
                        self.authorized_directory(string(a, "parent")?)?,
                        string(a, "name")?.into(),
                        string(a, "folder")?.into(),
                    )
                    .await?
                } else {
                    self.authorized_directory(string(a, "path")?)?
                };
                let index = collection_index(&path).await?;
                let read_only = reg
                    .workspaces
                    .iter()
                    .flat_map(|w| &w.collections)
                    .any(|c| c.root == path && c.read_only);
                store.update(|r| {
                    let w = r
                        .workspaces
                        .iter_mut()
                        .find(|w| w.id == id)
                        .ok_or("Unknown workspace")?;
                    if !w.collections.iter().any(|c| c.root == path) {
                        w.collections.push(CollectionRef {
                            root: path.clone(),
                            name: index.name,
                            read_only,
                        });
                    }
                    if w.active_collection.is_none() {
                        w.active_collection = Some(path.clone());
                    }
                    Ok(())
                }).map_err(|issue| if name=="create_collection" {
                    format!("Collection created at {}. Registration failed: {issue}. Use attach_collection for this path.",path.display())
                } else {issue})?;
                Ok(json!({"collection_id":path}))
            }
            "detach_collection" => {
                let path = PathBuf::from(string(a, "collection_id")?);
                if !w.collections.iter().any(|c| c.root == path) {
                    return Err("Unknown collection".into());
                }
                let reg = store.update(|r| {
                    let w = r
                        .workspaces
                        .iter_mut()
                        .find(|w| w.id == id)
                        .ok_or("Unknown workspace")?;
                    w.collections.retain(|c| c.root != path);
                    if w.active_collection.as_ref() == Some(&path) {
                        w.active_collection = w.collections.first().map(|c| c.root.clone())
                    }
                    Ok(())
                })?;
                if self.collection.as_ref() == Some(&path) {
                    self.collection = reg
                        .workspaces
                        .iter()
                        .find(|w| w.id == id)
                        .and_then(|w| w.active_collection.clone());
                    self.environment = None;
                }
                Ok(self.context_view())
            }
            "create_folder" | "rename_folder" => {
                let root = self.selected(true)?;
                let label = string(a, "name")?.to_owned();
                let folder = optional(a, "folder").to_owned();
                let path = if name == "create_folder" {
                    create_folder(root.clone(), folder, label.clone(), label).await?
                } else {
                    rename_folder(root.clone(), folder, label).await?
                };
                Ok(json!({"folder":path.strip_prefix(&root)?}))
            }
            "list_items" | "search_requests" | "list_environments" | "select_environment" => {
                let root = self.selected(false)?;
                let index = collection_index(&root).await?;
                if name == "list_environments" {
                    return Ok(
                        json!({"environments":index.environments,"selected":self.environment}),
                    );
                }
                if name == "select_environment" {
                    let env = string(a, "environment")?;
                    if !env.is_empty() && !index.environments.iter().any(|e| e == env) {
                        return Err("Unknown environment".into());
                    }
                    self.environment = (!env.is_empty()).then(|| env.into());
                    return Ok(self.context_view());
                }
                let folder = optional(a, "folder");
                let query = optional(a, "query").to_lowercase();
                let child =
                    |path: &str| path.rsplit_once('/').map_or("", |(parent, _)| parent) == folder;
                let mut rows = vec![];
                if name == "list_items" {
                    if !folder.is_empty() && !index.folders.iter().any(|f| f == folder) {
                        return Err("Unknown folder".into());
                    }
                    for path in &index.folders {
                        if child(path) {
                            rows.push(json!({"type":"folder","folder":path,"name":index.folder_names.get(path).map(String::as_str).unwrap_or(path.rsplit('/').next().unwrap_or(path))}))
                        }
                    }
                }
                let paths = index
                    .requests
                    .into_iter()
                    .filter(|p| name == "search_requests" || child(p))
                    .collect::<Vec<_>>();
                let offset = a["offset"].as_u64().unwrap_or(0) as usize;
                let limit = a["limit"].as_u64().unwrap_or(50) as usize;
                let total = rows.len() + paths.len();
                let paths = if name == "list_items" {
                    let skip = offset.saturating_sub(rows.len());
                    rows = rows.into_iter().skip(offset).take(limit).collect();
                    paths
                        .into_iter()
                        .skip(skip)
                        .take(limit - rows.len())
                        .collect()
                } else {
                    paths
                };
                let mut summaries = BTreeMap::new();
                // A bundled collection is parsed once for the whole search.
                visit_collection_requests(&root, &paths, |path, document| {
                    if let Ok(info) = document.request_info() {
                        summaries.insert(path.to_owned(), info);
                    }
                })
                .await?;
                for path in paths {
                    if let Some(info) = summaries.remove(&path) {
                        let target = info.url.split(['?', '#']).next().unwrap_or("");
                        if [&info.name, &info.method, &path, target]
                            .iter()
                            .any(|field| field.to_lowercase().contains(&query))
                        {
                            rows.push(json!({"type":"request","request_id":path,"name":info.name,"method":info.method}));
                        }
                    } else if path.to_lowercase().contains(&query) {
                        rows.push(json!({"type":"request","request_id":path,"invalid":true}));
                    }
                }
                if name == "list_items" {
                    Ok(json!({"total":total,"items":rows}))
                } else {
                    Ok(page(a, rows))
                }
            }
            _ => Err("Unknown navigation tool".into()),
        }
    }
}
