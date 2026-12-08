use notify::{Config, Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use serde::Serialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, PathBuf},
    sync::{Arc, Mutex},
};

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollectionChange {
    pub roots: Vec<PathBuf>,
    pub warning: Option<String>,
    pub workspace_selection: bool,
    pub registry: bool,
    pub history: bool,
    pub agent_drafts: bool,
}

#[derive(Default)]
pub struct CollectionWatcher {
    watcher: Option<RecommendedWatcher>,
    roots: Arc<Mutex<BTreeSet<PathBuf>>>,
    selection_path: Option<PathBuf>,
    subscriptions: BTreeMap<PathBuf, (RecursiveMode, String)>,
    pub warning: Option<String>,
}

impl CollectionWatcher {
    pub fn start(
        &mut self,
        selection_path: Option<PathBuf>,
        callback: impl Fn(CollectionChange) + Send + 'static,
    ) {
        self.selection_path = selection_path.clone();
        let profile = selection_path.as_deref().and_then(|path| path.parent());
        let registry = profile.map(|path| path.join("workspaces.json"));
        let history = profile.map(|path| path.join("history.json"));
        let renames = profile.map(|path| path.join("agent-renames.json"));
        let drafts = profile.map(|path| path.join("agent-drafts"));
        let roots = self.roots.clone();
        match RecommendedWatcher::new(
            move |result: notify::Result<Event>| {
                let roots = roots.lock().unwrap();
                let change = match result {
                    Ok(event) if !matches!(event.kind, EventKind::Access(_)) => {
                        let affects = |path: &Option<PathBuf>| {
                            path.as_ref().is_some_and(|path| {
                                event.need_rescan() || event.paths.contains(path)
                            })
                        };
                        CollectionChange {
                            roots: if event.need_rescan() || affects(&renames) {
                                roots.iter().cloned().collect()
                            } else {
                                affected_roots(&event, &roots)
                            },
                            warning: None,
                            workspace_selection: affects(&selection_path),
                            registry: affects(&registry),
                            history: affects(&history),
                            agent_drafts: drafts.as_ref().is_some_and(|drafts| {
                                event.need_rescan()
                                    || event.paths.iter().any(|path| {
                                        path == drafts
                                            || (path.parent() == Some(drafts)
                                                && path
                                                    .extension()
                                                    .is_some_and(|ext| ext == "json"))
                                    })
                            }),
                        }
                    }
                    Ok(_) => return,
                    Err(error) => CollectionChange {
                        roots: roots.iter().cloned().collect(),
                        warning: Some(watch_error_message(error)),
                        workspace_selection: selection_path.is_some(),
                        registry: registry.is_some(),
                        history: history.is_some(),
                        agent_drafts: drafts.is_some(),
                    },
                };
                drop(roots);
                if !change.roots.is_empty()
                    || change.workspace_selection
                    || change.registry
                    || change.history
                    || change.agent_drafts
                {
                    callback(change);
                }
            },
            Config::default().with_follow_symlinks(false),
        ) {
            Ok(watcher) => self.watcher = Some(watcher),
            Err(error) => self.warning = Some(watch_error_message(error)),
        }
    }

    pub fn update(&mut self, roots: BTreeSet<PathBuf>) {
        *self.roots.lock().unwrap() = roots.clone();
        let Some(watcher) = &mut self.watcher else {
            return;
        };
        let mut desired = BTreeMap::new();
        if let Some(profile) = self.selection_path.as_ref().and_then(|path| path.parent()) {
            let drafts = profile.join("agent-drafts");
            let _ = std::fs::create_dir_all(&drafts);
            desired.insert(profile.to_owned(), RecursiveMode::NonRecursive);
            if std::fs::symlink_metadata(&drafts).is_ok_and(|metadata| metadata.is_dir()) {
                desired.insert(drafts, RecursiveMode::NonRecursive);
            }
        }
        for root in roots {
            // Parent notifications also catch removal/recreation of the collection itself.
            if let Some(parent) = root.parent().filter(|parent| parent.is_dir()) {
                desired
                    .entry(parent.to_owned())
                    .or_insert(RecursiveMode::NonRecursive);
            }
            if root.is_dir() && std::fs::canonicalize(&root).ok().as_ref() == Some(&root) {
                desired.insert(root, RecursiveMode::Recursive);
            }
        }
        let desired: BTreeMap<_, _> = desired
            .into_iter()
            .map(|(path, mode)| {
                let identity = std::fs::metadata(&path)
                    .ok()
                    .map(|metadata| {
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::MetadataExt;
                            format!("{}:{}", metadata.dev(), metadata.ino())
                        }
                        #[cfg(not(unix))]
                        {
                            format!("{:?}", metadata.created().ok())
                        }
                    })
                    .unwrap_or_default();
                (path, (mode, identity))
            })
            .collect();
        for path in self
            .subscriptions
            .keys()
            .filter(|path| desired.get(*path) != self.subscriptions.get(*path))
        {
            let _ = watcher.unwatch(path);
        }
        self.subscriptions
            .retain(|path, target| desired.get(path) == Some(target));
        let mut errors = vec![];
        for (path, target) in desired {
            if self.subscriptions.contains_key(&path) {
                continue;
            }
            match watcher.watch(&path, target.0) {
                Ok(()) => {
                    self.subscriptions.insert(path, target);
                }
                Err(error) => errors.push(watch_error_message(error)),
            }
        }
        self.warning = (!errors.is_empty()).then(|| errors.join("; "));
    }
}

fn watch_error_message(mut error: notify::Error) -> String {
    if let notify::ErrorKind::Io(source) = &mut error.kind {
        *source = std::io::Error::from(source.kind());
    }
    error.to_string()
}

fn affected_roots(event: &Event, roots: &BTreeSet<PathBuf>) -> Vec<PathBuf> {
    roots
        .iter()
        .filter(|root| {
            event.paths.iter().any(|path| {
                let Ok(relative) = path.strip_prefix(root) else {
                    return false;
                };
                !relative.components().any(|part| match part {
                    Component::Normal(name) => {
                        let name = name.to_string_lossy();
                        name.starts_with('.')
                            || ["node_modules", "scripts", "fixtures", "auth"]
                                .contains(&name.as_ref())
                    }
                    _ => true,
                })
            })
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests;
