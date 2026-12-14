use super::*;
use crate::workspaces::RequestMove;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

fn example() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../examples/basic-http")
}

#[tokio::test]
async fn external_registry_changes_preserve_current_revisions_and_defer_removing_the_active_workspace()
 {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("workspaces.json");
    let session = Session::default();
    session.init_workspaces(file.clone());
    let collection = session.open(example()).await.unwrap();
    let request = session.read_request("users/list.yml").await.unwrap();
    let mut outside = Store::open(file.clone()).unwrap();
    outside
        .update(|registry| {
            registry.create("Other".into())?;
            registry.active_workspace = 1;
            registry.rename(1, "Renamed".into())
        })
        .unwrap();
    let view = session
        .refresh_workspace_registry(false)
        .await
        .unwrap()
        .workspace
        .unwrap();
    assert_eq!(view.workspaces.len(), 2);
    assert_eq!(view.active_collection.as_ref(), Some(&collection.root));
    assert!(
        session
            .inner
            .lock()
            .unwrap()
            .snapshots
            .contains_key(&request.revision)
    );
    outside.update(|registry| registry.remove(1)).unwrap();
    assert!(
        session
            .refresh_workspace_registry(false)
            .await
            .unwrap()
            .pending
    );
    assert!(
        session
            .inner
            .lock()
            .unwrap()
            .snapshots
            .contains_key(&request.revision)
    );
    let view = session
        .refresh_workspace_registry(true)
        .await
        .unwrap()
        .workspace
        .unwrap();
    assert_eq!(view.workspaces.len(), 2);
    assert_eq!(view.workspaces[0].name, "My Workspace");
    assert!(view.active_collection.is_none());
}

#[tokio::test]
async fn follows_verified_request_moves_and_ignores_changed_targets() {
    let dir = tempfile::tempdir().unwrap();
    let session = Session::default();
    let view = session
        .create_collection(dir.path().into(), "API".into(), "api".into(), true)
        .await
        .unwrap();
    let root = PathBuf::from(view.root);
    let moves = RequestMoveLog::new(dir.path());
    let yaml = |name| {
        format!(
            "info:\n  name: {name}\n  type: http\nhttp:\n  method: GET\n  url: https://example.com/\n"
        )
    };
    std::fs::write(root.join("old.yml"), yaml("Old")).unwrap();
    let old = session
        .read_request("old.yml")
        .await
        .unwrap()
        .source_document
        .unwrap();
    std::fs::write(root.join("new.yml"), yaml("New")).unwrap();
    let new = session
        .read_request("new.yml")
        .await
        .unwrap()
        .source_document
        .unwrap();
    std::fs::remove_file(root.join("old.yml")).unwrap();
    moves
        .add(RequestMove {
            root: root.clone(),
            from: "old.yml".into(),
            to: "new.yml".into(),
            fingerprints: Some((document_fingerprint(&old), document_fingerprint(&new))),
        })
        .unwrap();
    let follow =
        || session.follow_request_move(&moves, root.clone(), "old.yml".into(), old.clone(), true);
    let relinked = follow().await.unwrap().unwrap();
    assert_eq!(relinked.path, "new.yml");
    assert_ne!(relinked.request.revision, 0);
    std::fs::write(root.join("new.yml"), yaml("Replacement")).unwrap();
    assert!(follow().await.unwrap().is_none());
}

#[tokio::test]
async fn external_workspace_selection_is_pending_until_desktop_applies_it() {
    let directory = tempfile::tempdir().unwrap();
    let storage = directory.path().join("workspaces.json");
    let session = Session::default();
    session.init_workspaces(storage.clone());
    let target = session
        .create_workspace("Target".into())
        .await
        .unwrap()
        .active_workspace_id;
    let collection = session.open(example()).await.unwrap();
    session.select_workspace(1).await.unwrap();
    let selection = DesktopWorkspaceSelection::new(directory.path());

    selection.request(1).unwrap();
    selection.request(target).unwrap();
    assert_eq!(Store::open(storage).unwrap().registry.active_workspace, 1);
    let selected = session
        .apply_workspace_selection(selection.clone(), true)
        .await
        .unwrap()
        .workspace
        .unwrap();
    assert_eq!(selected.active_workspace_id, target);
    assert_eq!(selected.active_collection, Some(collection.root));
    assert!(!selection.path().exists());

    selection.request(target).unwrap();
    assert!(
        session
            .apply_workspace_selection(selection.clone(), true)
            .await
            .unwrap()
            .workspace
            .is_none()
    );
    selection.request(1).unwrap();
    session.remove_workspace(1).await.unwrap();
    assert!(
        session
            .apply_workspace_selection(selection.clone(), true)
            .await
            .unwrap()
            .workspace
            .is_none()
    );
    assert!(!selection.path().exists());
}

#[tokio::test]
async fn inspecting_descendant_sources_keeps_the_open_defaults_revision() {
    let dir = tempfile::tempdir().unwrap();
    let session = Session::default();
    session
        .create_collection(dir.path().into(), "API".into(), "api".into(), true)
        .await
        .unwrap();
    session
        .create_folder("".into(), "Users".into(), "users".into())
        .await
        .unwrap();
    let child = session
        .read_defaults(Path::new("users"), false)
        .await
        .unwrap();
    let parent = session.read_defaults(Path::new(""), false).await.unwrap();
    let edit = |name: &str| FieldEdit {
        path: vec!["request".into(), "headers".into()],
        value: Some(serde_json::json!([{"name": name, "value": "sample"}])),
    };
    session
        .save(SaveInput {
            revision: parent.document.revision,
            edits: vec![
                edit("X-Inherited"),
                FieldEdit {
                    path: ["request", "settings", "http", "timeout"]
                        .map(str::to_owned)
                        .to_vec(),
                    value: Some(serde_json::json!(4500)),
                },
                FieldEdit {
                    path: ["request", "settings", "http", "followRedirects"]
                        .map(str::to_owned)
                        .to_vec(),
                    value: Some(serde_json::json!(false)),
                },
            ],
        })
        .await
        .unwrap();

    let sources = session
        .read_defaults(Path::new("users"), true)
        .await
        .unwrap();
    assert_eq!(sources.document.revision, 0);
    assert_eq!(sources.ancestors[0].headers[0].name, "X-Inherited");
    assert_eq!(
        sources.ancestors[0].http_options,
        serde_json::json!({"timeout":"4500","followRedirects":false,"maxRedirects":null})
    );
    let saved = session
        .save(SaveInput {
            revision: child.document.revision,
            edits: vec![edit("X-Local")],
        })
        .await
        .unwrap();
    assert_eq!(saved.document["request"]["headers"][0]["name"], "X-Local");
}

#[tokio::test]
async fn saving_a_copy_selects_the_destination_only_after_publication() {
    let dir = tempfile::tempdir().unwrap();
    let session = Session::default();
    let original = session
        .create_collection(
            dir.path().into(),
            "Original".into(),
            "original".into(),
            true,
        )
        .await
        .unwrap();
    let root = PathBuf::from(&original.root);
    let value = |url| serde_json::json!({"info":{"name":"Request","type":"http"},"http":{"method":"GET","url":url}});
    let original_path = root.join("request.yml");
    let original_yaml = value("http://example.invalid/original").to_string();
    std::fs::write(&original_path, &original_yaml).unwrap();
    let view = session.read_request("request.yml").await.unwrap();

    let destination = session
        .create_collection(
            dir.path().into(),
            "Destination".into(),
            "destination".into(),
            false,
        )
        .await
        .unwrap();
    let target = PathBuf::from(&destination.root);
    let collision = target.join("request.yml");
    let other_yaml = value("http://example.invalid/other").to_string();
    std::fs::write(&collision, &other_yaml).unwrap();
    let copy = |name: &str| CreateRequestInput {
        collection_root: Some(target.clone()),
        document: Some(value("http://example.invalid/draft")),
        name: name.into(),
        file_name: String::new(),
        method: "GET".into(),
        url: String::new(),
        folder: String::new(),
        edits: Vec::new(),
    };
    assert!(session.create_request(copy("Request")).await.is_err());
    assert_eq!(session.root().unwrap(), root);
    assert_eq!(
        session.read_workspace().await.unwrap().active_collection,
        Some(original.root)
    );
    assert!(session.draft(view.revision, &[]).is_ok());
    assert_eq!(std::fs::read_to_string(&collision).unwrap(), other_yaml);

    let created = session.create_request(copy("Request copy")).await.unwrap();
    assert!(created.activation_warning.is_none());
    assert_eq!(session.root().unwrap(), target);
    assert_eq!(created.path, "request-copy.yml");
    assert_eq!(created.request.url, "http://example.invalid/draft");
    assert!(session.draft(created.request.revision, &[]).is_ok());
    assert_eq!(
        std::fs::read_to_string(&original_path).unwrap(),
        original_yaml
    );
}

#[tokio::test]
async fn copying_an_edited_request_preserves_the_exact_original_in_both_layouts() {
    let dir = tempfile::tempdir().unwrap();
    let session = Session::default();
    let destination = session
        .create_collection(dir.path().into(), "Copies".into(), "copies".into(), true)
        .await
        .unwrap();
    let destination = PathBuf::from(destination.root);
    let request = serde_json::json!({
        "info":{"type":"http","name":"Original","seq":9_007_199_254_740_993_u64},
        "http":{"method":"GET","url":"http://example.invalid/original",
            "headers":[{"name":"X-Remove","value":"old"}]}
    });
    for (layout, file_name) in [("filesystem", "request.yml"), ("bundled", "00001.yml")] {
        let mut collection = serde_json::json!({"opencollection":"1.0.0","info":{"name":layout}});
        let root = dir.path().join(layout);
        std::fs::create_dir(&root).unwrap();
        let root = root.canonicalize().unwrap();
        let manifest = root.join("opencollection.yml");
        let original = if layout == "bundled" {
            collection["bundled"] = true.into();
            collection["items"] = serde_json::json!([request]);
            manifest.clone()
        } else {
            root.join(file_name)
        };
        std::fs::write(&manifest, collection.to_string()).unwrap();
        if original != manifest {
            std::fs::write(&original, request.to_string()).unwrap();
        }
        session.open(root.clone()).await.unwrap();
        let view = session.read_request(file_name).await.unwrap();
        let source = view.source_document.unwrap();
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&source).unwrap(),
            request
        );

        let changed = std::fs::read_to_string(&original)
            .unwrap()
            .replace("9007199254740993", "9007199254740992");
        std::fs::write(&original, &changed).unwrap();
        let fresh = session
            .inspect_request(root, file_name.into(), view.revision, false)
            .await
            .unwrap();
        assert_ne!(
            fresh.request.source_document.as_deref(),
            Some(source.as_str())
        );
        let copied = session
            .create_request(serde_json::from_value(serde_json::json!({
                "name":format!("{layout} copy"), "collectionRoot":destination,
                "document":source, "edits":[
                    {"path":["http","url"], "value":"http://example.invalid/edited"},
                    {"path":["http","headers","0"],"value":null},
                    {"path":["http","params"],"value":[{"type":"query","name":"q","value":"tea"}]}
                ]
            })).unwrap())
            .await
            .unwrap();
        assert_eq!(copied.request.url, "http://example.invalid/edited");
        assert_eq!(
            copied.request.document["info"]["seq"],
            request["info"]["seq"]
        );
        assert_eq!(
            copied.request.document["http"]["headers"],
            serde_json::json!([])
        );
        assert_eq!(copied.request.document["http"]["params"][0]["value"], "tea");
        assert!(
            std::fs::read_to_string(destination.join(copied.path))
                .unwrap()
                .contains("9007199254740993")
        );
        assert_eq!(std::fs::read_to_string(original).unwrap(), changed);
    }
}

#[tokio::test]
async fn a_large_recovered_draft_can_be_sent_and_published_after_its_source_disappears() {
    use tokio::io::{AsyncBufReadExt, BufReader};

    let directory = tempfile::tempdir().unwrap();
    let session = Session::default();
    let collection = session
        .create_collection(directory.path().into(), "API".into(), "api".into(), true)
        .await
        .unwrap();
    let root = PathBuf::from(collection.root);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let expected = format!(
        "  {}\u{2028}\u{0085}\n\n\tlast\u{feff}\n\n",
        "\"".repeat(4_250_000)
    );
    let yaml = format!(
        "info: {{name: Large, type: http, seq: 9007199254740993}}\nhttp:\n  method: POST\n  url: http://{address}/original\n  body:\n    type: text\n    data: |2+\n      {}",
        expected.replace('\n', "\n      ").trim_end_matches(' ')
    );
    let original = root.join("request.yml");
    std::fs::write(&original, yaml).unwrap();
    let view = session.read_request("request.yml").await.unwrap();
    assert_eq!(view.document["http"]["body"]["data"], expected);
    let exact = view.source_document.unwrap();
    assert!(exact.len() > 8 * 1024 * 1024);
    std::fs::remove_file(&original).unwrap();
    let url = format!("http://{address}/edited");
    let field_edits = serde_json::json!([{"path":["http","url"],"value":url}]);
    let send: SendInput = serde_json::from_value(serde_json::json!({
        "path":"Untitled","method":"POST","url":url,"baseUrl":"",
        "document":exact,"edits":field_edits
    }))
    .unwrap();
    let read = async {
        let (socket, _) = listener.accept().await.unwrap();
        let mut stream = BufReader::new(socket);
        let mut head = String::new();
        loop {
            let length = stream.read_line(&mut head).await.unwrap();
            assert_ne!(length, 0);
            if head.ends_with("\r\n\r\n") {
                break;
            }
        }
        assert!(head.starts_with("POST /edited HTTP/1.1\r\n"));
        let mut body = vec![0; expected.len()];
        stream.read_exact(&mut body).await.unwrap();
        assert_eq!(body, expected.as_bytes());
        stream
            .get_mut()
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
    };
    let (response, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        tokio::join!(session.send(send), read)
    })
    .await
    .unwrap();
    assert_eq!(response.unwrap().status, 200);

    let saved = session
        .create_request(
            serde_json::from_value(serde_json::json!({
                "name":"Recovered", "document":exact, "edits":field_edits
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let file = root.join(saved.path);
    assert!(std::fs::metadata(&file).unwrap().len() < 8 * 1024 * 1024);
    let published = Document::read(file).await.unwrap();
    assert_eq!(published.value()["http"]["url"], url);
    assert_eq!(published.value()["http"]["body"]["data"], expected);
    assert_eq!(
        published.value()["info"]["seq"],
        serde_json::json!(9_007_199_254_740_993_u64)
    );
    assert!(!original.exists());
}

#[tokio::test]
async fn defaults_editor_revisions_creation_privacy_and_runtime_inheritance() {
    let dir = tempfile::tempdir().unwrap();
    let root = create_collection(dir.path().into(), "API".into(), "api".into())
        .await
        .unwrap();
    std::fs::write(root.join("opencollection.yml"), "opencollection: 1.0.0\ninfo: {name: API}\nrequest:\n  headers: [{name: X-Scope, value: collection-private-value}]\n  auth: {type: bearer, token: '{{token}}'}\n  variables: [{name: token, value: private-config-token}]\n").unwrap();
    std::fs::create_dir(root.join("users")).unwrap();
    let request = create_request_with_edits(
        root.clone(),
        "users".into(),
        "GET users".into(),
        "list".into(),
        "GET".into(),
        "{{baseUrl}}/users".into(),
        vec![],
    )
    .await
    .unwrap();
    let session = Session::default();
    session.open(root.clone()).await.unwrap();
    let scope = session
        .read_defaults(Path::new("users"), false)
        .await
        .unwrap();
    assert!(scope.missing);
    assert_eq!(scope.document.revision, 0);
    let ancestors = serde_json::to_string(&scope.ancestors).unwrap();
    assert!(ancestors.contains("opencollection.yml") && ancestors.contains("X-Scope"));
    assert!(
        !ancestors.contains("collection-private-value")
            && !ancestors.contains("private-config-token")
    );
    assert!(!root.join("users/folder.yml").exists());
    let view = session
        .create_folder_defaults(
            "users".into(),
            vec![FieldEdit {
                path: vec!["request".into(), "headers".into()],
                value: Some(serde_json::json!([{"name":"X-Scope","value":"folder"}])),
            }],
        )
        .await
        .unwrap();
    assert!(view.revision > 0);
    assert!(
        session
            .create_folder_defaults("users".into(), vec![])
            .await
            .is_err()
    );
    let saved = session
        .save(SaveInput {
            revision: view.revision,
            edits: vec![FieldEdit {
                path: vec!["request".into(), "variables".into()],
                value: Some(serde_json::json!([{"name":"token","value":"folder-token"}])),
            }],
        })
        .await
        .unwrap();
    let context = session
        .read_variable_context(Some("users/list.yml"), None, None, None)
        .await
        .unwrap();
    assert!(context.iter().any(|row| row.name == "token"
        && row.value.as_deref() == Some("folder-token")
        && row.scope == "folder"));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut bytes = [0; 4096];
        let size = socket.read(&mut bytes).await.unwrap();
        let request = String::from_utf8_lossy(&bytes[..size]);
        assert!(request.contains("x-scope: folder"));
        assert!(request.contains("authorization: Bearer folder-token"));
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK")
            .await
            .unwrap();
    });
    session
        .send(SendInput {
            path: "users/list.yml".into(),
            method: "GET".into(),
            url: "{{baseUrl}}/users".into(),
            base_url: address,
            ..Default::default()
        })
        .await
        .unwrap();
    server.await.unwrap();
    let scope = session
        .read_defaults(Path::new("users"), false)
        .await
        .unwrap();
    assert!(!scope.missing);
    std::fs::write(root.join("users/folder.yml"), "# external edit\n").unwrap();
    assert!(
        session
            .save(SaveInput {
                revision: scope.document.revision,
                edits: vec![]
            })
            .await
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(root.join("users/folder.yml")).unwrap(),
        "# external edit\n"
    );
    assert!(
        session
            .save(SaveInput {
                revision: saved.revision,
                edits: vec![]
            })
            .await
            .is_err()
    );
    assert_eq!(
        std::fs::read_to_string(request.path()).unwrap(),
        request.original()
    );
    session.open_example(example()).await.unwrap();
    let readonly = session.read_defaults(Path::new(""), false).await.unwrap();
    assert!(
        session
            .save(SaveInput {
                revision: readonly.document.revision,
                edits: vec![]
            })
            .await
            .is_err()
    );
    assert!(
        session
            .create_folder_defaults("users".into(), vec![])
            .await
            .is_err()
    );
    assert!(
        session
            .read_defaults(Path::new("../"), false)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn variable_context_uses_inherited_scopes_without_secrets_or_snapshot_changes() {
    let directory = tempfile::tempdir().unwrap();
    let session = Session::default();
    assert!(
        session
            .read_variable_context(None, None, None, None)
            .await
            .unwrap()
            .is_empty()
    );
    let collection = session
        .create_collection(
            directory.path().into(),
            "Variables".into(),
            "variables".into(),
            true,
        )
        .await
        .unwrap();
    let root = PathBuf::from(&collection.root);
    std::fs::write(root.join("opencollection.yml"), "opencollection: '1.0.0'\ninfo: {name: Variables}\nrequest:\n  variables: [{name: shared, value: collection}, {name: global, value: public}]\n").unwrap();
    std::fs::create_dir(root.join("users")).unwrap();
    std::fs::write(root.join("users/folder.yml"), "info: {name: Users, type: folder}\nrequest:\n  variables: [{name: shared, value: folder}, {name: service, value: {type: string, data: users}}]\n").unwrap();
    std::fs::write(root.join("users/request.yml"), "info: {name: Request, type: http}\nhttp: {method: GET, url: '{{shared}}'}\nruntime:\n  variables: [{name: shared, value: request}]\n").unwrap();
    std::fs::create_dir(root.join("environments")).unwrap();
    std::fs::write(root.join("environments/local.yml"), "name: local\nvariables: [{name: shared, value: environment}, {name: token, secret: true, type: string}, {name: disabled, value: ignored, disabled: true}]\n").unwrap();
    let draft = session.read_request("users/request.yml").await.unwrap();
    let rows = session
        .read_variable_context(Some("users/request.yml"), None, Some("local"), None)
        .await
        .unwrap();
    let shared = rows.iter().find(|row| row.name == "shared").unwrap();
    assert_eq!(shared.scope, "environment");
    assert_eq!(
        shared.value.as_deref(),
        Some("environment"),
        "request draft overrides are resolved by the editor"
    );
    assert_eq!(
        rows.iter().find(|row| row.name == "service").unwrap().scope,
        "folder"
    );
    assert_eq!(
        rows.iter().find(|row| row.name == "global").unwrap().scope,
        "collection"
    );
    let token = rows.iter().find(|row| row.name == "token").unwrap();
    assert!(token.secret && token.value.is_none());
    assert!(!rows.iter().any(|row| row.name == "disabled"));
    assert!(session.draft(draft.revision, &[]).is_ok());
    let folder = session
        .read_variable_context(Some("users/request.yml"), None, None, None)
        .await
        .unwrap();
    assert_eq!(
        folder
            .iter()
            .find(|row| row.name == "shared")
            .unwrap()
            .scope,
        "folder"
    );
    let untitled = session
        .read_variable_context(None, None, Some("local"), None)
        .await
        .unwrap();
    assert!(!untitled.iter().any(|row| row.name == "service"));
    assert!(
        session
            .read_variable_context(Some("../escape.yml"), None, None, None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn external_refresh_updates_all_trees_without_switching_roots_or_replacing_draft_revisions() {
    let directory = tempfile::tempdir().unwrap();
    let session = Session::default();
    let first = session
        .create_collection(
            directory.path().into(),
            "First".into(),
            "first".into(),
            true,
        )
        .await
        .unwrap();
    let second = session
        .create_collection(
            directory.path().into(),
            "Second".into(),
            "second".into(),
            true,
        )
        .await
        .unwrap();
    let root = PathBuf::from(&second.root);
    let value = serde_json::json!({"info":{"name":"Request","type":"http"},"http":{"method":"GET","url":"https://example.com"}});
    let source = serde_json::to_string(&value).unwrap();
    std::fs::write(root.join("request.yml"), &source).unwrap();
    let draft = session.read_request("request.yml").await.unwrap();
    std::fs::create_dir(Path::new(&first.root).join("nested")).unwrap();
    std::fs::write(Path::new(&first.root).join("nested/added.yml"), &source).unwrap();
    let result = session.refresh_collections().await.unwrap();
    assert_eq!(
        result.active_collection.as_deref(),
        Some(second.root.as_str())
    );
    assert_eq!(result.collections[0].requests, ["nested/added.yml"]);
    assert_eq!(result.collections[0].folders, ["nested"]);
    assert!(session.draft(draft.revision, &[]).is_ok());
    assert_eq!(
        session
            .inspect_request(root.clone(), "request.yml".into(), draft.revision, false)
            .await
            .unwrap()
            .changed,
        Some(false)
    );
    std::fs::write(
        root.join("request.yml"),
        format!("{source}\n# external editor\n"),
    )
    .unwrap();
    let inspected = session
        .inspect_request(root.clone(), "request.yml".into(), draft.revision, false)
        .await
        .unwrap();
    assert_eq!(
        inspected.changed,
        Some(true),
        "format-only changes are detected too"
    );
    assert_eq!(inspected.request.document, value);
    assert!(
        session.draft(draft.revision, &[]).is_ok(),
        "inspection must preserve the old CST and revision"
    );
    assert!(
        session
            .save(SaveInput {
                revision: draft.revision,
                edits: vec![FieldEdit {
                    path: vec!["http".into(), "url".into()],
                    value: Some(serde_json::json!("https://example.com/draft"))
                }]
            })
            .await
            .is_err()
    );
    assert!(
        std::fs::read_to_string(root.join("request.yml"))
            .unwrap()
            .contains("external editor")
    );
    std::fs::rename(
        Path::new(&first.root).join("nested/added.yml"),
        Path::new(&first.root).join("renamed.yml"),
    )
    .unwrap();
    assert_eq!(
        session.refresh_collections().await.unwrap().collections[0].requests,
        ["renamed.yml"]
    );
    std::fs::write(root.join("request.yml"), "info: [unterminated").unwrap();
    assert!(
        session
            .inspect_request(root.clone(), "request.yml".into(), draft.revision, false)
            .await
            .is_err()
    );
    assert!(session.draft(draft.revision, &[]).is_ok());
    std::fs::rename(root.join("opencollection.yml"), root.join("config.backup")).unwrap();
    let unavailable = session.refresh_collections().await.unwrap();
    assert!(unavailable.collections[1].warning.is_some());
    assert_eq!(session.root().unwrap(), root);
    assert!(session.draft(draft.revision, &[]).is_ok());
    std::fs::rename(root.join("config.backup"), root.join("opencollection.yml")).unwrap();
    assert!(
        session.refresh_collections().await.unwrap().collections[1]
            .warning
            .is_none()
    );
    assert!(
        session
            .inspect_request(
                directory.path().into(),
                "request.yml".into(),
                draft.revision,
                false,
            )
            .await
            .is_err()
    );
    assert!(
        session
            .inspect_request(root, "../first/renamed.yml".into(), draft.revision, false)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn deletes_only_selected_requests_and_invalidates_their_revisions() {
    let directory = tempfile::tempdir().unwrap();
    let session = Session::default();
    let collection = session
        .create_collection(directory.path().into(), "API".into(), "api".into(), true)
        .await
        .unwrap();
    session
        .create_folder("".into(), "Users".into(), "users".into())
        .await
        .unwrap();
    for folder in ["", "users"] {
        session
            .create_request(CreateRequestInput {
                collection_root: None,
                document: None,
                name: "List".into(),
                file_name: "list".into(),
                method: "GET".into(),
                url: "https://example.com".into(),
                folder: folder.into(),
                edits: vec![],
            })
            .await
            .unwrap();
    }
    let keep = session.read_request("list.yml").await.unwrap();
    let target = session.read_request("users/list.yml").await.unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("list.yml", Path::new(&collection.root).join("alias.yml"))
            .unwrap();
        assert!(
            session
                .prepare_request_delete("alias.yml", 0, false, true)
                .await
                .is_err()
        );
    }
    assert!(
        session
            .delete_request(u64::MAX)
            .await
            .err()
            .unwrap()
            .contains("expired")
    );
    let confirmation = session
        .prepare_request_delete("users/list.yml", target.revision, false, false)
        .await
        .unwrap();
    let updated = session.delete_request(confirmation.revision).await.unwrap();
    assert_eq!(updated.requests, ["list.yml"]);
    assert_eq!(updated.folders, ["users"]);
    assert!(!Path::new(&collection.root).join("users/list.yml").exists());
    assert!(
        session
            .draft(target.revision, &[])
            .err()
            .unwrap()
            .contains("expired")
    );
    assert!(session.draft(keep.revision, &[]).is_ok());
    assert_eq!(
        session.read_workspace().await.unwrap().collections[0].requests,
        ["list.yml"]
    );
    let original = Path::new(&collection.root).join("list.yml");
    let bytes = std::fs::read_to_string(&original).unwrap();
    std::fs::write(&original, format!("{bytes}# external change\n")).unwrap();
    let confirmation = session
        .prepare_request_delete("list.yml", keep.revision, false, false)
        .await
        .unwrap();
    assert!(session.delete_request(confirmation.revision).await.is_err());
    assert!(original.exists());
    assert!(session.draft(keep.revision, &[]).is_ok());
    let environment = session
        .create_environment("local".into(), false, None)
        .await
        .unwrap();
    assert!(
        session
            .prepare_request_delete("environments/local.yml", environment.revision, false, false)
            .await
            .err()
            .unwrap()
            .contains("HTTP request")
    );
    assert!(
        Path::new(&collection.root)
            .join("environments/local.yml")
            .exists()
    );
    let read_only = session.open_example(example()).await.unwrap();
    assert!(
        session
            .prepare_request_delete(&read_only.requests[0], 0, false, false)
            .await
            .err()
            .unwrap()
            .contains("read-only")
    );
}

#[tokio::test]
async fn delete_confirmation_leaves_a_full_editor_cache_intact() {
    let directory = tempfile::tempdir().unwrap();
    let session = Session::default();
    let collection = session
        .create_collection(directory.path().into(), "API".into(), "api".into(), true)
        .await
        .unwrap();
    let root = Path::new(&collection.root);
    for index in 0..=MAX_SNAPSHOTS {
        std::fs::write(
            root.join(format!("request-{index}.yml")),
            "info: { name: Request, type: http }\nhttp: { method: GET, url: 'https://example.com' }\n",
        )
        .unwrap();
    }
    let first = session.read_request("request-0.yml").await.unwrap();
    for index in 1..MAX_SNAPSHOTS {
        session
            .read_request(&format!("request-{index}.yml"))
            .await
            .unwrap();
    }
    let closed_path = format!("request-{MAX_SNAPSHOTS}.yml");
    let confirmation = session
        .prepare_request_delete(&closed_path, 0, false, false)
        .await
        .unwrap();
    session.cancel_request_delete(confirmation.revision);
    assert!(session.delete_request(confirmation.revision).await.is_err());
    assert!(root.join(&closed_path).exists());
    assert!(session.draft(first.revision, &[]).is_ok());

    let confirmation = session
        .prepare_request_delete(&closed_path, 0, false, false)
        .await
        .unwrap();
    session.delete_request(confirmation.revision).await.unwrap();
    assert!(!root.join(&closed_path).exists());
    assert!(session.draft(first.revision, &[]).is_ok());

    let first_path = root.join("request-0.yml");
    std::fs::copy(&first_path, root.join(&closed_path)).unwrap();
    session.read_request(&closed_path).await.unwrap();
    assert!(session.draft(first.revision, &[]).is_err());
    assert!(
        session
            .prepare_request_delete("request-0.yml", first.revision, false, false)
            .await
            .is_err()
    );
    let confirmation = session
        .prepare_request_delete("request-0.yml", first.revision, false, true)
        .await
        .unwrap();
    let before = std::fs::read_to_string(&first_path).unwrap();
    std::fs::write(
        &first_path,
        format!("{before}# changed after confirmation opened\n"),
    )
    .unwrap();
    assert!(session.delete_request(confirmation.revision).await.is_err());
    assert!(first_path.exists());

    let confirmation = session
        .prepare_request_delete("request-0.yml", first.revision, false, true)
        .await
        .unwrap();
    session.delete_request(confirmation.revision).await.unwrap();
    assert!(!first_path.exists());
}

#[tokio::test]
async fn renames_and_removes_workspaces_without_touching_collection_files() {
    let directory = tempfile::tempdir().unwrap();
    let storage = directory.path().join("workspaces.json");
    let session = Session::default();
    session.init_workspaces(storage.clone());
    let one = session
        .create_collection(directory.path().into(), "One".into(), "one".into(), true)
        .await
        .unwrap();
    session
        .create_request(CreateRequestInput {
            collection_root: None,
            document: None,
            edits: Vec::new(),
            folder: String::new(),
            name: "One".into(),
            file_name: "list".into(),
            method: "GET".into(),
            url: "https://example.com/one".into(),
        })
        .await
        .unwrap();
    let team = session
        .create_workspace("Team".into())
        .await
        .unwrap()
        .active_workspace_id;
    let two = session
        .create_collection(directory.path().into(), "Two".into(), "two".into(), true)
        .await
        .unwrap();
    let request = session
        .create_request(CreateRequestInput {
            collection_root: None,
            document: None,
            edits: Vec::new(),
            folder: String::new(),
            name: "Two".into(),
            file_name: "list".into(),
            method: "GET".into(),
            url: "https://example.com/two".into(),
        })
        .await
        .unwrap()
        .request;
    let bytes = std::fs::read(Path::new(&two.root).join("list.yml")).unwrap();
    let renamed = session
        .rename_workspace(team, "Services".into())
        .await
        .unwrap();
    assert_eq!(
        renamed
            .workspaces
            .iter()
            .find(|workspace| workspace.id == team)
            .unwrap()
            .name,
        "Services"
    );
    assert_eq!(
        renamed.active_collection.as_deref(),
        Some(two.root.as_str())
    );
    session
        .save(SaveInput {
            revision: request.revision,
            edits: vec![],
        })
        .await
        .unwrap();
    assert!(
        session
            .rename_workspace(team, "My Workspace".into())
            .await
            .is_err()
    );
    assert_eq!(
        Store::open(storage.clone()).unwrap().registry.active().name,
        "Services"
    );
    let fallback = session.remove_workspace(team).await.unwrap();
    assert_eq!(fallback.active_workspace_id, 1);
    assert_eq!(
        fallback.active_collection.as_deref(),
        Some(one.root.as_str())
    );
    assert_eq!(session.read_request("list.yml").await.unwrap().name, "One");
    assert!(
        session
            .save(SaveInput {
                revision: request.revision,
                edits: vec![]
            })
            .await
            .is_err()
    );
    assert_eq!(
        std::fs::read(Path::new(&two.root).join("list.yml")).unwrap(),
        bytes
    );
    let restored = Session::default();
    restored.init_workspaces(storage.clone());
    assert_eq!(restored.read_workspace().await.unwrap().workspaces.len(), 1);
    let team = restored
        .create_workspace("Team".into())
        .await
        .unwrap()
        .active_workspace_id;
    restored.open(two.root.clone().into()).await.unwrap();
    let request = restored.read_request("list.yml").await.unwrap();
    restored.remove_workspace(1).await.unwrap();
    restored
        .save(SaveInput {
            revision: request.revision,
            edits: vec![],
        })
        .await
        .unwrap();
    let empty = restored.remove_workspace(team).await.unwrap();
    assert!(empty.active_workspace_id > team);
    assert_eq!(empty.workspaces[0].name, "My Workspace");
    assert!(empty.collections.is_empty());
    assert!(empty.active_collection.is_none());
    assert!(Path::new(&one.root).join("list.yml").is_file());
    assert_eq!(
        std::fs::read(Path::new(&two.root).join("list.yml")).unwrap(),
        bytes
    );
    let reopened = Session::default();
    reopened.init_workspaces(storage);
    assert!(
        reopened
            .read_workspace()
            .await
            .unwrap()
            .collections
            .is_empty()
    );
}

#[tokio::test]
async fn workspaces_restore_multiple_collections_and_fence_revisions() {
    let directory = tempfile::tempdir().unwrap();
    let storage = directory.path().join("state/workspaces.json");
    let session = Session::default();
    session.init_workspaces(storage.clone());
    let mut roots = vec![];
    let mut revisions = vec![];
    for name in ["one", "two", "three"] {
        let collection = session
            .create_collection(directory.path().into(), name.into(), name.into(), true)
            .await
            .unwrap();
        roots.push(PathBuf::from(collection.root));
        let created = session
            .create_request(CreateRequestInput {
                collection_root: None,
                document: None,
                edits: Vec::new(),
                name: name.into(),
                file_name: "list".into(),
                folder: String::new(),
                method: "GET".into(),
                url: format!("https://example.com/{name}"),
            })
            .await
            .unwrap();
        revisions.push(created.request.revision);
    }
    session.select_collection(roots[0].clone()).await.unwrap();
    assert_eq!(session.read_request("list.yml").await.unwrap().name, "one");
    assert!(
        session
            .save(SaveInput {
                revision: revisions[2],
                edits: vec![]
            })
            .await
            .is_err()
    );
    session.open(roots[0].clone()).await.unwrap();
    assert_eq!(session.read_workspace().await.unwrap().collections.len(), 3);
    let team = session.create_workspace("Team".into()).await.unwrap();
    assert!(team.collections.is_empty());
    session.open(roots[1].clone()).await.unwrap();
    let restored = Session::default();
    restored.init_workspaces(storage.clone());
    let view = restored.read_workspace().await.unwrap();
    assert_eq!(view.active_workspace_id, team.active_workspace_id);
    assert_eq!(view.collections.len(), 1);
    assert_eq!(restored.read_request("list.yml").await.unwrap().name, "two");
    let view = restored.select_workspace(1).await.unwrap();
    assert_eq!(view.collections.len(), 3);
    assert_eq!(restored.read_request("list.yml").await.unwrap().name, "one");
    assert!(
        restored
            .select_collection(directory.path().into())
            .await
            .is_err()
    );
    restored
        .remove_collection(roots[0].clone(), false)
        .await
        .unwrap();
    assert!(roots[0].join("list.yml").is_file());
    assert_eq!(restored.read_request("list.yml").await.unwrap().name, "two");
    std::fs::rename(&roots[2], directory.path().join("moved")).unwrap();
    let view = restored.read_workspace().await.unwrap();
    assert_eq!(view.collections.len(), 2);
    assert!(
        view.collections
            .iter()
            .find(|collection| Path::new(&collection.root) == roots[2])
            .unwrap()
            .warning
            .is_some()
    );
    restored
        .remove_collection(roots[2].clone(), false)
        .await
        .unwrap();
    assert_eq!(
        restored.read_workspace().await.unwrap().collections.len(),
        1
    );
    // References are kept outside collection folders.
    assert!(!roots[1].join("workspaces.json").exists());
}

#[tokio::test]
async fn forgetting_a_missing_collection_keeps_other_revisions_and_selection() {
    let directory = tempfile::tempdir().unwrap();
    let storage = directory.path().join("workspaces.json");
    let session = Session::default();
    session.init_workspaces(storage.clone());
    let available = session
        .create_collection(
            directory.path().into(),
            "Available".into(),
            "available".into(),
            true,
        )
        .await
        .unwrap();
    let removed = session
        .create_collection(
            directory.path().into(),
            "Missing".into(),
            "missing".into(),
            false,
        )
        .await
        .unwrap();
    let removed_root = PathBuf::from(&removed.root);
    let moved = directory.path().join("moved");
    let created = session
        .create_request(CreateRequestInput {
            collection_root: None,
            document: None,
            edits: vec![],
            name: "Draft source".into(),
            file_name: "source".into(),
            folder: String::new(),
            method: "GET".into(),
            url: "https://example.com".into(),
        })
        .await
        .unwrap();
    std::fs::rename(&removed_root, &moved).unwrap();
    let view = session.refresh_collections().await.unwrap();
    assert_eq!(
        view.active_collection.as_deref(),
        Some(available.root.as_str())
    );
    assert!(
        view.collections
            .iter()
            .any(|owner| owner.root == removed.root && owner.missing)
    );
    std::fs::rename(&moved, &removed_root).unwrap();
    let registry_before = std::fs::read(&storage).unwrap();
    assert!(
        session
            .remove_collection(removed_root.clone(), true)
            .await
            .is_err()
    );
    assert_eq!(std::fs::read(&storage).unwrap(), registry_before);
    std::fs::rename(&removed_root, &moved).unwrap();
    let view = session.remove_collection(removed_root, true).await.unwrap();
    assert_eq!(
        view.active_collection.as_deref(),
        Some(available.root.as_str())
    );
    assert_eq!(view.collections.len(), 1);
    assert!(session.draft(created.request.revision, &[]).is_ok());
    assert!(moved.join("opencollection.yml").is_file());

    let active = session.open(moved.clone()).await.unwrap();
    std::fs::rename(&moved, directory.path().join("moved-again")).unwrap();
    let view = session
        .remove_collection(active.root.into(), true)
        .await
        .unwrap();
    assert!(view.active_collection.is_none());
    assert_eq!(view.collections[0].root, available.root);
    let reopened = Session::default();
    reopened.init_workspaces(storage);
    let view = reopened.read_workspace().await.unwrap();
    assert!(view.active_collection.is_none());
    assert_eq!(view.collections.len(), 1);
}

#[cfg(unix)]
#[tokio::test]
async fn relocated_symlink_cannot_silently_change_registered_root() {
    let directory = tempfile::tempdir().unwrap();
    let session = Session::default();
    let one = session
        .create_collection(directory.path().into(), "One".into(), "one".into(), true)
        .await
        .unwrap();
    let two = session
        .create_collection(directory.path().into(), "Two".into(), "two".into(), true)
        .await
        .unwrap();
    std::fs::rename(&one.root, directory.path().join("moved")).unwrap();
    std::os::unix::fs::symlink(&two.root, &one.root).unwrap();
    let view = session.read_workspace().await.unwrap();
    let unavailable = view
        .collections
        .iter()
        .find(|collection| collection.root == one.root)
        .unwrap();
    assert!(
        unavailable
            .warning
            .as_ref()
            .unwrap()
            .contains("different location")
    );
    assert!(session.select_collection(one.root.into()).await.is_err());
    assert_eq!(
        session
            .read_workspace()
            .await
            .unwrap()
            .active_collection
            .as_deref(),
        Some(two.root.as_str())
    );
}

#[tokio::test]
async fn workspace_failures_do_not_replace_active_collection_or_corrupt_files() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("workspaces.json");
    let session = Session::default();
    session.init_workspaces(path.clone());
    session.open_example(example()).await.unwrap();
    let restored = Session::default();
    restored.init_workspaces(path.clone());
    assert!(restored.read_workspace().await.unwrap().collections[0].read_only);
    assert!(
        restored
            .create_folder("".into(), "No".into(), "no".into())
            .await
            .is_err()
    );
    std::fs::write(&path, b"external").unwrap();
    assert!(session.create_workspace("Team".into()).await.is_err());
    assert!(session.rename_workspace(1, "Changed".into()).await.is_err());
    assert!(session.remove_workspace(1).await.is_err());
    assert!(session.read_request("users/list.yml").await.is_ok());
    let error = session
        .create_collection(directory.path().into(), "New".into(), "new".into(), true)
        .await
        .err()
        .unwrap();
    assert!(error.contains("created at"));
    assert!(directory.path().join("new/opencollection.yml").is_file());
    let broken = Session::default();
    broken.init_workspaces(path.clone());
    assert!(broken.read_workspace().await.unwrap().warning.is_some());
    assert!(broken.create_workspace("Team".into()).await.is_err());
    assert_eq!(std::fs::read(path).unwrap(), b"external");
}

#[tokio::test]
async fn sidebar_summaries_read_names_and_methods_without_opening_documents() {
    let directory = tempfile::tempdir().unwrap();
    let session = Session::default();
    let collection = session
        .create_collection(
            directory.path().into(),
            "My API".into(),
            "my-api".into(),
            true,
        )
        .await
        .unwrap();
    let root = PathBuf::from(&collection.root);
    for (file, name, method) in [
        ("create", "Create User", "POST"),
        ("find", "Find All", "GET"),
        ("update", "Update", "PATCH"),
        ("delete", "Delete", "DELETE"),
    ] {
        session
            .create_request(CreateRequestInput {
                collection_root: None,
                document: None,
                edits: Vec::new(),
                name: name.into(),
                file_name: file.into(),
                method: method.into(),
                url: String::new(),
                folder: String::new(),
            })
            .await
            .unwrap();
    }
    std::fs::write(root.join("broken.yml"), "http: [broken").unwrap();
    std::fs::write(
        directory.path().join("outside.yml"),
        "info: {name: Private, type: http}\nhttp: {method: GET}\n",
    )
    .unwrap();
    let snapshots = session.inner.lock().unwrap().snapshots.len();
    let paths = [
        "create.yml",
        "find.yml",
        "update.yml",
        "delete.yml",
        "broken.yml",
        "../outside.yml",
        "missing.yml",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let summaries = session
        .request_summaries(root.clone(), paths)
        .await
        .unwrap();
    assert_eq!(summaries.len(), 4);
    assert_eq!(summaries["create.yml"].name, "Create User");
    assert_eq!(summaries["create.yml"].method, "POST");
    assert_eq!(summaries["find.yml"].name, "Find All");
    assert_eq!(summaries["update.yml"].method, "PATCH");
    assert_eq!(summaries["delete.yml"].method, "DELETE");
    assert_eq!(session.inner.lock().unwrap().snapshots.len(), snapshots);
    assert!(
        session
            .request_summaries(root.clone(), vec!["find.yml".into(); 129])
            .await
            .is_err()
    );
    assert!(
        session
            .request_summaries(directory.path().into(), vec![])
            .await
            .is_err()
    );
    session.create_workspace("Other".into()).await.unwrap();
    assert!(
        session
            .request_summaries(root, vec!["find.yml".into()])
            .await
            .is_err()
    );
}

#[tokio::test]
async fn creates_and_reopens_request_with_only_a_name() {
    let directory = tempfile::tempdir().unwrap();
    let session = Session::default();
    session
        .create_collection(
            directory.path().into(),
            "My API".into(),
            "my-api".into(),
            true,
        )
        .await
        .unwrap();
    let input: CreateRequestInput =
        serde_json::from_value(serde_json::json!({"name": "List users"})).unwrap();
    let created = session.create_request(input).await.unwrap();
    assert_eq!(created.path, "list-users.yml");
    assert_eq!(created.request.method, "GET");
    assert_eq!(created.request.url, "");
    assert!(created.request.diagnostics.is_empty());
    session.open(directory.path().join("my-api")).await.unwrap();
    let reopened = session.read_request(&created.path).await.unwrap();
    assert_eq!(reopened.name, "List users");
    assert_eq!(reopened.url, "");
    assert!(
        session
            .send(SendInput {
                path: created.path,
                revision: Some(reopened.revision),
                method: "GET".into(),
                ..Default::default()
            })
            .await
            .is_err()
    );
    let saved = session
        .save(SaveInput {
            revision: reopened.revision,
            edits: vec![FieldEdit {
                path: vec!["http".into(), "url".into()],
                value: Some(serde_json::json!("https://example.com")),
            }],
        })
        .await
        .unwrap();
    assert_eq!(saved.url, "https://example.com");
    assert!(serde_json::from_value::<CreateRequestInput>(serde_json::json!({})).is_err());
}

#[tokio::test]
async fn first_save_keeps_the_entire_untitled_draft_and_failed_creation_writes_nothing() {
    let directory = tempfile::tempdir().unwrap();
    let session = Session::default();
    let collection = session
        .create_collection(directory.path().into(), "API".into(), "api".into(), true)
        .await
        .unwrap();
    session
        .create_folder("".into(), "Events".into(), "events".into())
        .await
        .unwrap();
    let input = serde_json::json!({
        "name": "Create Event", "folder": "events", "method": "POST", "url": "https://example.com/events",
        "edits": [
            {"path":["http","params"],"value":[{"name":"source","value":"dashboard","type":"query"}]},
            {"path":["http","headers"],"value":[{"name":"Accept","value":"application/json"}]},
            {"path":["http","auth"],"value":{"type":"bearer","token":"{{token}}"}},
            {"path":["http","body"],"value":{"type":"json","data":"{\"name\":\"Launch\"}"}},
            {"path":["runtime","variables"],"value":[{"name":"token","value":"placeholder"}]}
        ]
    });
    let saved = session
        .create_request(serde_json::from_value(input.clone()).unwrap())
        .await
        .unwrap();
    assert_eq!(saved.path, "events/create-event.yml");
    let reopened = session.read_request(&saved.path).await.unwrap();
    assert_eq!(reopened.name, "Create Event");
    for edit in input["edits"].as_array().unwrap() {
        let path = edit["path"]
            .as_array()
            .unwrap()
            .iter()
            .map(|part| part.as_str().unwrap())
            .collect::<Vec<_>>()
            .join("/");
        assert_eq!(
            reopened.document.pointer(&format!("/{path}")).unwrap(),
            &edit["value"]
        );
    }
    let disk = tokio::fs::read(Path::new(&collection.root).join(&saved.path))
        .await
        .unwrap();
    assert!(
        session
            .create_request(serde_json::from_value(input.clone()).unwrap())
            .await
            .is_err()
    );
    assert_eq!(
        tokio::fs::read(Path::new(&collection.root).join(&saved.path))
            .await
            .unwrap(),
        disk
    );
    for (name, folder, edits) in [
        (
            "Invalid",
            "events",
            serde_json::json!([{"path":["http","headers"],"value":"invalid"}]),
        ),
        ("Escape", "../outside", serde_json::json!([])),
        (
            "Protected",
            "events",
            serde_json::json!([{"path":["info","type"],"value":"graphql"}]),
        ),
    ] {
        let invalid = serde_json::json!({"name":name,"folder":folder,"edits":edits});
        assert!(
            session
                .create_request(serde_json::from_value(invalid).unwrap())
                .await
                .is_err()
        );
    }
    assert_eq!(
        collection_index(&collection.root).await.unwrap().requests,
        vec!["events/create-event.yml"]
    );
}

#[tokio::test]
async fn sends_untitled_in_memory_with_or_without_a_collection() {
    for with_collection in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let session = Session::default();
        session.init_history(directory.path().join("history.json"));
        let root = if with_collection {
            Some(
                session
                    .create_collection(directory.path().into(), "API".into(), "api".into(), true)
                    .await
                    .unwrap()
                    .root,
            )
        } else {
            None
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        if with_collection {
            let environment = session
                .create_environment("local".into(), false, None)
                .await
                .unwrap();
            session.save(SaveInput {revision:environment.revision,edits:vec![FieldEdit {
                path:vec!["variables".into()],value:Some(serde_json::json!([
                    {"name":"baseUrl","value":base_url},{"name":"token","secret":true,"type":"string"}
                ]))
            }]}).await.unwrap();
        }
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            loop {
                let mut chunk = [0; 2048];
                let n = stream.read(&mut chunk).await.unwrap();
                assert!(n > 0);
                request.extend_from_slice(&chunk[..n]);
                if request.windows(4).any(|part| part == b"\r\n\r\n") {
                    break;
                }
            }
            let text = String::from_utf8(request).unwrap().to_lowercase();
            assert!(text.starts_with("get /preview?source=dashboard "));
            assert!(text.contains("accept: application/json"));
            assert!(text.contains("authorization: bearer in-memory-secret"));
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
                .await
                .unwrap();
        });
        let response = session.send(SendInput {
            path:"Untitled".into(),method:"GET".into(),url:"{{baseUrl}}/preview".into(),
            base_url:if with_collection {String::new()}else{base_url},
            environment:with_collection.then(||"local".into()),
            secrets:BTreeMap::from([("token".into(),"in-memory-secret".into())]),
            document:Some(serde_json::json!({"info":{"name":"Untitled","type":"http"},"http":{
                "method":"GET","url":"{{baseUrl}}/preview","params":[{"name":"source","value":"dashboard","type":"query"}],
                "headers":[{"name":"Accept","value":"application/json"}],"auth":{"type":"bearer","token":if with_collection {"{{token}}"}else{"in-memory-secret"}}
            }})),..Default::default()
        }).await.unwrap();
        assert_eq!(response.status, 200);
        server.await.unwrap();
        if let Some(root) = root {
            assert!(collection_index(root).await.unwrap().requests.is_empty());
        }
        assert!(!directory.path().join("Untitled.yml").exists());
        let history = tokio::fs::read_to_string(directory.path().join("history.json"))
            .await
            .unwrap();
        assert!(!history.contains("in-memory-secret"));
        assert!(!history.contains("dashboard"));
        assert!(session.history().entries[0].collection_key.is_none());
    }
}

#[tokio::test]
async fn creates_a_collection_and_request_then_saves_sends_and_reopens_it() {
    let parent =
        std::env::temp_dir().join(format!("nimblepost-create-test-{}", std::process::id()));
    std::fs::create_dir(&parent).unwrap();
    let session = Session::default();
    assert!(
        session
            .create_request(CreateRequestInput {
                collection_root: None,
                document: None,
                edits: Vec::new(),
                folder: String::new(),
                name: "Test".into(),
                file_name: "test".into(),
                method: "GET".into(),
                url: "https://example.com".into()
            })
            .await
            .is_err()
    );
    let collection = session
        .create_collection(parent.clone(), "My API".into(), "my-api".into(), true)
        .await
        .unwrap();
    assert_eq!(collection.name, "My API");
    assert!(!collection.read_only);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/users", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0; 4096];
        let count = socket.read(&mut request).await.unwrap();
        assert!(request[..count].starts_with(b"GET /users HTTP/1.1"));
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n[]")
            .await
            .unwrap();
    });
    let created = session
        .create_request(CreateRequestInput {
            collection_root: None,
            document: None,
            edits: Vec::new(),
            folder: String::new(),
            name: "List users".into(),
            file_name: "list-users".into(),
            method: "GET".into(),
            url: url.clone(),
        })
        .await
        .unwrap();
    assert_eq!(created.collection.requests, ["list-users.yml"]);
    assert_eq!(created.path, "list-users.yml");
    let saved = session
        .save(SaveInput {
            revision: created.request.revision,
            edits: vec![FieldEdit {
                path: vec!["info".into(), "name".into()],
                value: Some(serde_json::json!("Users")),
            }],
        })
        .await
        .unwrap();
    assert_eq!(saved.name, "Users");
    let response = session
        .send(SendInput {
            path: created.path.clone(),
            revision: Some(saved.revision),
            method: "GET".into(),
            url,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(response.status, 200);
    server.await.unwrap();
    assert_eq!(
        session.open(parent.join("my-api")).await.unwrap().requests,
        ["list-users.yml"]
    );
    assert_eq!(
        session.read_request(&created.path).await.unwrap().name,
        "Users"
    );
    session.open_example(example()).await.unwrap();
    assert!(
        session
            .create_request(CreateRequestInput {
                collection_root: None,
                document: None,
                edits: Vec::new(),
                folder: String::new(),
                name: "Test".into(),
                file_name: "test".into(),
                method: "GET".into(),
                url: "https://example.com".into()
            })
            .await
            .err()
            .unwrap()
            .contains("read-only")
    );
    std::fs::remove_dir_all(parent).unwrap();
}

#[tokio::test]
async fn organizes_nested_requests_and_rejects_read_only_or_expired_revisions() {
    let parent =
        std::env::temp_dir().join(format!("nimblepost-organize-test-{}", std::process::id()));
    std::fs::create_dir(&parent).unwrap();
    let session = Session::default();
    session
        .create_collection(parent.clone(), "API".into(), "api".into(), true)
        .await
        .unwrap();
    let folders = session
        .create_folder("".into(), "Users".into(), "users".into())
        .await
        .unwrap();
    assert_eq!(folders.folders, ["users"]);
    let created = session
        .create_request(CreateRequestInput {
            collection_root: None,
            document: None,
            edits: Vec::new(),
            folder: "users".into(),
            name: "List".into(),
            file_name: "list".into(),
            method: "GET".into(),
            url: "https://example.com".into(),
        })
        .await
        .unwrap();
    assert_eq!(created.path, "users/list.yml");
    let duplicated = session
        .duplicate_request(RenameRequestInput {
            revision: created.request.revision,
            name: "List copy".into(),
            file_name: "list-copy".into(),
        })
        .await
        .unwrap();
    assert_eq!(
        duplicated.collection.requests,
        ["users/list-copy.yml", "users/list.yml"]
    );
    let renamed = session
        .rename_request(RenameRequestInput {
            revision: duplicated.request.revision,
            name: "Renamed".into(),
            file_name: "renamed".into(),
        })
        .await
        .unwrap();
    assert_eq!(renamed.path, "users/renamed.yml");
    assert_eq!(renamed.request.name, "Renamed");
    assert_eq!(
        renamed.collection.requests,
        ["users/list.yml", "users/renamed.yml"]
    );
    assert!(
        session
            .duplicate_request(RenameRequestInput {
                revision: duplicated.request.revision,
                name: "Expired".into(),
                file_name: "expired".into()
            })
            .await
            .err()
            .unwrap()
            .contains("expired")
    );
    let reopened = session.open(parent.join("api")).await.unwrap();
    assert_eq!(reopened.folders, ["users"]);
    assert_eq!(reopened.requests, renamed.collection.requests);
    std::fs::create_dir(parent.join("api/users-extra")).unwrap();
    std::fs::copy(
        parent.join("api/users/list.yml"),
        parent.join("api/users-extra/keep.yml"),
    )
    .unwrap();
    let untouched = session.read_request("users-extra/keep.yml").await.unwrap();
    let affected = session.read_request("users/renamed.yml").await.unwrap();
    let moved = session
        .rename_folder("users".into(), "members".into())
        .await
        .unwrap();
    assert_eq!(moved.folders, ["members", "users-extra"]);
    assert_eq!(
        moved.requests,
        [
            "members/list.yml",
            "members/renamed.yml",
            "users-extra/keep.yml"
        ]
    );
    assert!(
        session
            .draft(affected.revision, &[])
            .err()
            .unwrap()
            .contains("expired")
    );
    assert!(session.draft(untouched.revision, &[]).is_ok());
    assert!(session.read_request("users/renamed.yml").await.is_err());
    assert_eq!(
        session
            .read_request("members/renamed.yml")
            .await
            .unwrap()
            .name,
        "Renamed"
    );
    let read_only = session.open_example(example()).await.unwrap();
    let request = session.read_request(&read_only.requests[0]).await.unwrap();
    assert!(
        session
            .rename_folder("users".into(), "members".into())
            .await
            .err()
            .unwrap()
            .contains("read-only")
    );
    assert!(
        session
            .create_folder("".into(), "Forbidden".into(), "forbidden".into())
            .await
            .err()
            .unwrap()
            .contains("read-only")
    );
    for rename in [true, false] {
        let input = RenameRequestInput {
            revision: request.revision,
            name: "Forbidden".into(),
            file_name: "forbidden".into(),
        };
        let result = if rename {
            session.rename_request(input).await
        } else {
            session.duplicate_request(input).await
        };
        assert!(result.err().unwrap().contains("read-only"));
    }
    std::fs::remove_dir_all(parent).unwrap();
}

#[tokio::test]
async fn uses_core_for_selection_transient_edits_execution_and_chunked_response() {
    let session = Session::default();
    let collection = session.open(example()).await.unwrap();
    assert_eq!(collection.requests, ["users/create.yml", "users/list.yml"]);
    assert_eq!(collection.environments, ["local"]);
    let saved = session.read_request("users/list.yml").await.unwrap();
    assert_eq!(saved.method, "GET");
    assert_eq!(saved.url, "{{baseUrl}}/users");
    assert!(session.read_request("../private.yml").await.is_err());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = [0; 4096];
        let size = socket.read(&mut request).await.unwrap();
        assert!(request[..size].starts_with(b"POST /edited?limit=5 HTTP/1.1"));
        socket
            .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 131072\r\n\r\n")
            .await
            .unwrap();
        socket.write_all(&vec![b'x'; 128 * 1024]).await.unwrap();
    });
    let meta = session
        .send(SendInput {
            path: "users/list.yml".into(),
            environment: Some("local".into()),
            method: "POST".into(),
            url: "{{baseUrl}}/edited".into(),
            base_url: url,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(meta.status, 202);
    session.rename_workspace(1, "Renamed".into()).await.unwrap();
    let serialized = serde_json::to_value(&meta).unwrap();
    assert!(serialized.get("body").is_none());
    assert_eq!(serialized["bodyBytes"], 131072);
    let first = base64::engine::general_purpose::STANDARD
        .decode(session.read_response(meta.id, 0).unwrap())
        .unwrap();
    assert_eq!(first.len(), CHUNK_BYTES);
    assert_eq!(session.read_response(meta.id, 131072).unwrap(), "");
    assert!(session.read_response(meta.id, 131073).is_err());
    assert!(session.read_response(meta.id + 1, 0).is_err());
    assert_eq!(
        session.read_request("users/list.yml").await.unwrap().method,
        "GET"
    );
    assert!(session.inner.lock().unwrap().active.is_none());
    session.release_response(meta.id + 1);
    assert!(
        session.read_response(meta.id, 0).is_ok(),
        "Closing an older tab cannot release the current response"
    );
    session.release_response(meta.id);
    session.release_response(meta.id);
    assert!(session.inner.lock().unwrap().responses.is_empty());
    assert!(session.read_response(meta.id, 0).is_err());
    server.await.unwrap();
}

#[tokio::test]
async fn cancel_and_failure_release_the_active_request() {
    let session = Session::default();
    session.open(example()).await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (ready, waiting) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buf = [0; 4096];
        assert!(socket.read(&mut buf).await.unwrap() > 0);
        ready.send(()).unwrap();
        std::future::pending::<()>().await;
    });
    let input = SendInput {
        path: "users/list.yml".into(),
        environment: Some("local".into()),
        method: "GET".into(),
        url: "{{baseUrl}}/users".into(),
        base_url: url,
        ..Default::default()
    };
    let cancel = async {
        waiting.await.unwrap();
        assert!(session.select_workspace(1).await.is_err());
        assert!(session.rename_workspace(1, "Changed".into()).await.is_err());
        assert!(session.remove_workspace(1).await.is_err());
        assert!(session.read_workspace().await.is_err());
        assert!(session.select_collection(example()).await.is_err());
        session.cancel();
    };
    let (result, _) = tokio::join!(session.send(input), cancel);
    assert_eq!(result.err().as_deref(), Some("Request canceled"));
    assert!(session.inner.lock().unwrap().active.is_none());
    let error = session
        .send(SendInput {
            path: "users/create.yml".into(),
            environment: Some("local".into()),
            method: "POST".into(),
            url: "{{baseUrl}}/users".into(),
            base_url: String::new(),
            ..Default::default()
        })
        .await
        .err()
        .unwrap();
    assert!(error.contains("token"));
    assert!(session.inner.lock().unwrap().active.is_none());
    server.abort();
}
#[tokio::test]
async fn saves_drafts_with_conflict_detection_and_never_persists_supplied_secrets() {
    let directory =
        std::env::temp_dir().join(format!("nimblepost-mvp-test-{}", std::process::id()));
    std::fs::create_dir_all(directory.join("users")).unwrap();
    std::fs::create_dir_all(directory.join("environments")).unwrap();
    for relative in [
        "opencollection.yml",
        "users/list.yml",
        "users/create.yml",
        "users/folder.yml",
        "environments/local.yml",
    ] {
        std::fs::copy(example().join(relative), directory.join(relative)).unwrap();
    }
    let session = Session::default();
    session.init_history(directory.join("history.json"));
    let collection = session.open(directory.clone()).await.unwrap();
    let view = session.read_request("users/create.yml").await.unwrap();
    let saved_source = std::fs::read_to_string(directory.join("users/create.yml")).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let expected_history_url = format!("{address}/users");
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut bytes = vec![];
        loop {
            let mut buffer = [0; 1024];
            let count = socket.read(&mut buffer).await.unwrap();
            if count == 0 {
                break;
            }
            bytes.extend_from_slice(&buffer[..count]);
            if bytes.ends_with(b"secret body value") {
                break;
            }
        }
        let request = String::from_utf8(bytes).unwrap();
        assert!(request.starts_with("POST /users?query=secret+query HTTP/1.1"));
        assert!(request.contains("authorization: Bearer supplied-secret-token"));
        assert!(request.contains("x-custom: secret header value"));
        socket
            .write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 17\r\n\r\nsecret response!!")
            .await
            .unwrap();
    });
    let edits = vec![
        FieldEdit {
            path: vec!["http".into(), "headers".into()],
            value: Some(
                serde_json::json!([{ "name": "X-Custom", "value": "secret header value" }]),
            ),
        },
        FieldEdit {
            path: vec!["http".into(), "params".into()],
            value: Some(
                serde_json::json!([{ "name": "query", "value": "secret query", "type": "query" }]),
            ),
        },
        FieldEdit {
            path: vec!["http".into(), "body".into()],
            value: Some(serde_json::json!({ "type": "text", "data": "secret body value" })),
        },
    ];
    let response = session
        .send(SendInput {
            dotenv_id: None,
            tab_id: None,
            path: "users/create.yml".into(),
            environment: Some("local".into()),
            method: "POST".into(),
            url: "{{baseUrl}}/users".into(),
            base_url: address,
            revision: Some(view.revision),
            edits: edits.clone(),
            secrets: BTreeMap::from([("token".into(), "supplied-secret-token".into())]),
            document: None,
            approved_origin: None,
            draft_location: None,
        })
        .await
        .unwrap();
    assert_eq!(response.status, 201);
    assert_eq!(
        std::fs::read_to_string(directory.join("users/create.yml")).unwrap(),
        saved_source
    );
    let history = std::fs::read_to_string(directory.join("history.json")).unwrap();
    let entry = &session.history().entries[0];
    assert_eq!(entry.request_path, "users/create.yml");
    assert_eq!(
        entry.request_url.as_deref(),
        Some(expected_history_url.as_str())
    );
    assert_eq!(
        entry.collection_key.as_deref(),
        Some(collection.history_key.as_str())
    );
    for forbidden in [
        "supplied-secret-token",
        "secret body value",
        "secret response",
        "secret query",
        "secret header value",
        "baseUrl",
        "?query",
    ] {
        assert!(!history.contains(forbidden));
    }
    let saved = session
        .save(SaveInput {
            revision: view.revision,
            edits,
        })
        .await
        .unwrap();
    let after = std::fs::read_to_string(directory.join("users/create.yml")).unwrap();
    assert!(after.contains("{{token}}"));
    assert!(!after.contains("supplied-secret-token"));
    assert_eq!(saved.document["http"]["body"]["data"], "secret body value");
    std::fs::write(directory.join("users/create.yml"), "external edit").unwrap();
    assert!(
        session
            .save(SaveInput {
                revision: saved.revision,
                edits: vec![]
            })
            .await
            .err()
            .unwrap()
            .starts_with("Conflict:")
    );
    assert_eq!(
        std::fs::read_to_string(directory.join("users/create.yml")).unwrap(),
        "external edit"
    );
    session.clear_history().await.unwrap();
    assert!(session.history().entries.is_empty());
    server.await.unwrap();
    std::fs::remove_dir_all(directory).unwrap();
}

#[tokio::test]
async fn saves_history_settings_and_returns_the_trimmed_history() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("history.json");
    let session = Session::default();
    session.init_history(path.clone());
    assert_eq!(session.history().retention.unwrap().limit, 200);
    for request in ["old.yml", "new.yml"] {
        assert!(
            session
                .record_history(HistoryEntry::new(
                    request,
                    "GET",
                    Some(200),
                    "response",
                    1,
                    0
                ))
                .await
                .is_none()
        );
    }
    let view = session.set_history_limit(1).await.unwrap();
    assert_eq!(view.retention.unwrap().limit, 1);
    assert_eq!(view.entries.len(), 1);
    assert_eq!(view.entries[0].request_path, "new.yml");
    assert!(session.set_history_limit(0).await.is_err());
    session.clear_history().await.unwrap();
    let reopened = History::open(path).unwrap();
    assert_eq!(reopened.limit(), 1);
    assert!(reopened.entries().is_empty());
}

#[tokio::test]
async fn included_examples_are_read_only() {
    let session = Session::default();
    assert!(session.open_example(example()).await.unwrap().read_only);
    let request = session.read_request("users/list.yml").await.unwrap();
    assert!(
        session
            .save(SaveInput {
                revision: request.revision,
                edits: vec![]
            })
            .await
            .is_err()
    );
    assert!(
        session
            .create_environment("new".into(), false, None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn desktop_send_runs_inline_hooks_and_tests_with_protected_origin_checks() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/{{{{path}}}}", listener.local_addr().unwrap());
    let document = serde_json::json!({
        "info": {"type":"http","name":"Scripted request"},
        "http": {"method":"GET","url":url},
        "runtime":{"assertions":[{"expression":"response.status","operator":"eq","value":"418"}],"scripts":[
            {"type":"before-request","code":"api.variables.set('path','desktop');"},
            {"type":"after-response","code":"api.variables.set('phase', 'after');"},
            {"type":"tests","code":"return response.status === 200 && api.variables.get('phase') === 'after';"}
        ]}
    });
    let session = Session::default();
    let make_send = || SendInput {
        path: "Untitled".into(),
        method: "GET".into(),
        url: url.clone(),
        document: Some(document.clone()),
        ..Default::default()
    };
    let preview = session.resolve_request(make_send()).await.unwrap();
    assert!(preview.origin.is_none());
    assert!(preview.destination_issue.unwrap().contains("path"));

    let mut protected = make_send();
    protected.approved_origin = Some("http://127.0.0.1:1".into());
    assert!(
        session
            .send(protected)
            .await
            .err()
            .unwrap()
            .contains("protected destination changed before sending")
    );
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut input = Vec::new();
        while !input.ends_with(b"\r\n\r\n") {
            let mut buffer = [0; 512];
            let count = socket.read(&mut buffer).await.unwrap();
            assert!(count > 0);
            input.extend_from_slice(&buffer[..count]);
        }
        assert!(input.starts_with(b"GET /desktop HTTP/1.1"));
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK")
            .await
            .unwrap();
    });
    let response = session.send(make_send()).await.unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.assertions.len(), 2);
    assert_eq!(response.assertions[0].status, "failed");
    assert_eq!(response.assertions[1].status, "passed");
    server.await.unwrap();
}

#[tokio::test]
async fn desktop_opens_edits_and_executes_an_inline_bundled_request() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/inline", listener.local_addr().unwrap());
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("opencollection.yml");
    let source = serde_json::json!({
        "opencollection":"1.0.0","bundled":true,"info":{"name":"Inline fixture"},
        "items":[{"info":{"type":"http","name":"Original"},"http":{"method":"GET","url":url}}]
    })
    .to_string();
    std::fs::write(&file, source).unwrap();
    let session = Session::default();
    let collection = session.open(root.clone()).await.unwrap();
    assert!(collection.bundled);
    assert_eq!(collection.requests, ["00001.yml"]);
    let summaries = session
        .request_summaries(root.clone(), collection.requests)
        .await
        .unwrap();
    assert_eq!(summaries["00001.yml"].name, "Original");
    let view = session.read_request("00001.yml").await.unwrap();
    let edited = session
        .save(SaveInput {
            revision: view.revision,
            edits: vec![
                FieldEdit {
                    path: vec!["info".into(), "name".into()],
                    value: Some(serde_json::json!("Edited")),
                },
                FieldEdit {
                    path: vec!["http".into(), "headers".into()],
                    value: Some(serde_json::json!([{"name":"X-Saved","value":"yes"}])),
                },
            ],
        })
        .await
        .unwrap();
    assert_eq!(edited.name, "Edited");
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut input = vec![];
        while !input.ends_with(b"\r\n\r\n") {
            let mut buffer = [0; 512];
            let size = socket.read(&mut buffer).await.unwrap();
            assert!(size > 0);
            input.extend_from_slice(&buffer[..size]);
        }
        assert!(input.starts_with(b"GET /inline HTTP/1.1"));
        assert!(
            String::from_utf8(input)
                .unwrap()
                .to_ascii_lowercase()
                .contains("x-saved: yes")
        );
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK")
            .await
            .unwrap();
    });
    let response = session
        .send(SendInput {
            path: "00001.yml".into(),
            method: "GET".into(),
            url,
            revision: Some(edited.revision),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(response.status, 200);
    assert!(!root.join("00001.yml").exists());
    server.await.unwrap();
}

#[tokio::test]
async fn inspecting_an_environment_preserves_the_editor_revision_and_disk_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let marker = root.join("opencollection.yml");
    let bundle = serde_json::json!({
        "opencollection": "1.0.0", "info": {"name": "Review"}, "bundled": true,
        "config": {"environments": [{"name": "Local"}]}
    });
    std::fs::write(&marker, bundle.to_string()).unwrap();
    let session = Session::default();
    session.open(root).await.unwrap();
    let editor = session.read_environment("Local", false).await.unwrap();
    let preview = session.read_environment("Local", true).await.unwrap();
    assert_eq!(preview.revision, 0);
    assert_eq!(preview.document, editor.document);
    let rename = |revision, name| SaveInput {
        revision,
        edits: vec![FieldEdit {
            path: vec!["name".into()],
            value: Some(serde_json::json!(name)),
        }],
    };
    assert!(
        session
            .save(rename(preview.revision, "Preview"))
            .await
            .is_err()
    );
    let saved = session.save(rename(editor.revision, "Dev")).await.unwrap();
    assert_eq!(saved.name, "Dev");

    let changed = format!(
        "{}\n# external edit\n",
        std::fs::read_to_string(&marker).unwrap()
    );
    std::fs::write(&marker, &changed).unwrap();
    session.read_environment("Dev", true).await.unwrap();
    assert!(
        session
            .save(rename(saved.revision, "Stale"))
            .await
            .err()
            .unwrap()
            .contains("Conflict")
    );
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), changed);
}

#[tokio::test]
async fn active_environment_survives_request_cache_eviction_until_released() {
    let dir = tempfile::tempdir().unwrap();
    let session = Session::default();
    let collection = session
        .create_collection(dir.path().into(), "Demo".into(), "demo".into(), true)
        .await
        .unwrap();
    let root = Path::new(&collection.root);
    let original = session
        .create_environment("Local".into(), false, None)
        .await
        .unwrap();
    let selected = session
        .create_environment("Other".into(), true, None)
        .await
        .unwrap();
    assert_eq!(selected.revision, 0);
    let mut last_request = 0;
    for index in 0..=MAX_SNAPSHOTS {
        let path = format!("{index}.yml");
        std::fs::write(
            root.join(&path),
            "info: {type: http, name: Demo}\nhttp: {method: GET, url: https://example.test}\n",
        )
        .unwrap();
        last_request = session.read_request(&path).await.unwrap().revision;
    }
    assert_eq!(session.inner.lock().unwrap().snapshots.len(), MAX_SNAPSHOTS);
    let saved = session
        .save(SaveInput {
            revision: original.revision,
            edits: vec![FieldEdit {
                path: vec!["name".into()],
                value: Some(serde_json::json!("Renamed")),
            }],
        })
        .await
        .unwrap();
    assert_eq!(
        load_environment(root, "Renamed").await.unwrap().value()["name"],
        "Renamed"
    );
    session.release_editor_revision(original.revision);
    assert!(session.draft(saved.revision, &[]).is_ok());
    session.release_editor_revision(last_request);
    assert!(session.draft(last_request, &[]).is_ok());
    let other = session.read_environment("Other", false).await.unwrap();
    assert!(session.draft(saved.revision, &[]).is_err());
    session.release_editor_revision(other.revision);
    assert!(session.draft(other.revision, &[]).is_err());
}

#[tokio::test]
async fn defaults_revisions_survive_request_rotation_and_release_per_tab() {
    let dir = tempfile::tempdir().unwrap();
    let root = create_collection(dir.path().into(), "Demo".into(), "demo".into())
        .await
        .unwrap();
    let session = Session::default();
    session.open(root.clone()).await.unwrap();
    let collection = session
        .read_defaults(Path::new(""), false)
        .await
        .unwrap()
        .document
        .revision;
    let mut folders = vec![];
    for n in 0..MAX_SNAPSHOTS {
        let folder = format!("folder-{n}");
        std::fs::create_dir(root.join(&folder)).unwrap();
        let doc = session
            .create_folder_defaults(folder.into(), vec![])
            .await
            .unwrap();
        folders.push(doc.revision);
    }
    let mut requests = vec![];
    for n in 0..=MAX_SNAPSHOTS {
        let path = format!("{n}.yml");
        std::fs::write(
            root.join(&path),
            "info: {type: http, name: Test}\nhttp: {method: GET, url: https://example.test}\n",
        )
        .unwrap();
        requests.push(session.read_request(&path).await.unwrap().revision);
    }
    assert!(session.draft(requests[0], &[]).is_err());
    for &revision in &requests[1..] {
        assert!(session.draft(revision, &[]).is_ok());
    }
    let save = |revision| SaveInput {
        revision,
        edits: vec![FieldEdit {
            path: vec!["request".into(), "headers".into()],
            value: Some(serde_json::json!([{"name":"X-Review","value":"saved"}])),
        }],
    };
    let saved = session.save(save(collection)).await.unwrap();
    assert!(
        std::fs::read_to_string(root.join("opencollection.yml"))
            .unwrap()
            .contains("X-Review")
    );
    session.release_editor_revision(collection);
    assert!(session.draft(saved.revision, &[]).is_ok());
    let marker = root.join("folder-0/folder.yml");
    let external = format!(
        "{}\n# external edit\n",
        std::fs::read_to_string(&marker).unwrap()
    );
    std::fs::write(&marker, &external).unwrap();
    assert!(
        session
            .save(save(folders[0]))
            .await
            .err()
            .unwrap()
            .contains("Conflict")
    );
    assert_eq!(std::fs::read_to_string(marker).unwrap(), external);
    for revision in folders.into_iter().chain([saved.revision]) {
        assert!(session.draft(revision, &[]).is_ok());
        session.release_editor_revision(revision);
        assert!(session.draft(revision, &[]).is_err());
    }
    assert_eq!(session.inner.lock().unwrap().snapshots.len(), MAX_SNAPSHOTS);
}

#[tokio::test]
async fn partial_responses_belong_to_their_tabs_until_replaced_or_released() {
    const BODY_BYTES: usize = 2 * 1024 * 1024 + 7;
    let session = Session::default();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/report", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        for byte in [b'A', b'B', b'C'] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 4096];
            assert!(socket.read(&mut request).await.unwrap() > 0);
            socket
                .write_all(
                    format!("HTTP/1.1 200 OK\r\nContent-Length: {BODY_BYTES}\r\n\r\n").as_bytes(),
                )
                .await
                .unwrap();
            socket.write_all(&vec![byte; BODY_BYTES]).await.unwrap();
        }
    });
    let input = |tab_id| SendInput {
        tab_id: Some(tab_id),
        path: "Untitled".into(),
        method: "GET".into(),
        url: url.clone(),
        document: Some(
            serde_json::json!({"info":{"name":"Report","type":"http"},"http":{"method":"GET","url":url}}),
        ),
        ..Default::default()
    };
    let a = session.send(input(1)).await.unwrap();
    let first = base64::engine::general_purpose::STANDARD
        .decode(session.read_response(a.id, 0).unwrap())
        .unwrap();
    assert_eq!(first, vec![b'A'; CHUNK_BYTES]);
    let b = session.send(input(2)).await.unwrap();
    let last_chunk = |id| {
        base64::engine::general_purpose::STANDARD
            .decode(session.read_response(id, BODY_BYTES - 7).unwrap())
            .unwrap()
    };
    assert_eq!(last_chunk(a.id), [b'A'; 7]);
    let replacement = session.send(input(2)).await.unwrap();
    assert!(session.read_response(b.id, 0).is_err());
    session.release_response(b.id);
    assert_eq!(last_chunk(replacement.id), [b'C'; 7]);
    session.release_response(a.id);
    assert!(session.read_response(a.id, 0).is_err());
    assert_eq!(last_chunk(replacement.id), [b'C'; 7]);
    session.clear_collection();
    assert!(session.read_response(replacement.id, 0).is_err());
    server.await.unwrap();
}

#[tokio::test]
async fn bundled_request_inspection_distinguishes_a_sibling_save_from_a_request_edit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("opencollection.yml");
    let request = |name| {
        serde_json::json!({
            "info":{"name":name,"type":"http"}, "http":{"method":"GET","url":"https://example.test/"}
        })
    };
    std::fs::write(
        &file,
        serde_json::json!({
            "opencollection":"1.0.0","bundled":true,"info":{"name":"Bundle"},
            "items":[request("Alpha"),request("Bravo")],
        })
        .to_string(),
    )
    .unwrap();
    let session = Session::default();
    session.open(root.clone()).await.unwrap();

    let alpha = session.read_request("00001.yml").await.unwrap();
    let bravo = session.read_request("00002.yml").await.unwrap();
    assert_eq!(alpha.file_path, file.to_string_lossy());
    let new_url = || FieldEdit {
        path: vec!["http".into(), "url".into()],
        value: Some(serde_json::json!("https://example.test/edited")),
    };
    session
        .save(SaveInput {
            revision: bravo.revision,
            edits: vec![new_url()],
        })
        .await
        .unwrap();
    let refreshed = session
        .inspect_request(root.clone(), "00001.yml".into(), alpha.revision, false)
        .await
        .unwrap();
    assert_eq!(
        (refreshed.changed, refreshed.content_changed),
        (Some(true), Some(false))
    );
    assert!(
        session
            .save(SaveInput {
                revision: alpha.revision,
                edits: vec![new_url()]
            })
            .await
            .is_err()
    );

    let alpha = session.read_request("00001.yml").await.unwrap();
    let another_editor = Session::default();
    another_editor.open(root.clone()).await.unwrap();
    let other_alpha = another_editor.read_request("00001.yml").await.unwrap();
    another_editor
        .save(SaveInput {
            revision: other_alpha.revision,
            edits: vec![new_url()],
        })
        .await
        .unwrap();
    let refreshed = session
        .inspect_request(root, "00001.yml".into(), alpha.revision, true)
        .await
        .unwrap();
    assert_eq!(
        (refreshed.changed, refreshed.content_changed),
        (Some(true), Some(true))
    );
    assert_eq!(refreshed.request.url, "https://example.test/edited");
    assert_ne!(refreshed.request.revision, alpha.revision);
    assert!(session.draft(refreshed.request.revision, &[]).is_ok());
}

#[tokio::test]
async fn environment_editor_reports_its_source_file_independent_of_the_display_name() {
    let dir = tempfile::tempdir().unwrap();
    let session = Session::default();
    let view = session
        .create_collection(dir.path().into(), "Catalog".into(), "catalog".into(), true)
        .await
        .unwrap();
    let root = PathBuf::from(view.root);
    let environments = root.join("environments");
    std::fs::create_dir_all(&environments).unwrap();
    let file = environments.join("different-file-name.yaml");
    std::fs::write(&file, "name: Development\nvariables: []\n").unwrap();
    let view = session
        .read_environment("Development", false)
        .await
        .unwrap();
    assert_eq!(view.name, "Development");
    assert_eq!(view.file_path, file.to_string_lossy());
}

#[tokio::test]
async fn bundled_environment_writes_keep_open_request_revisions_usable() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let path = "00001.yml";
    std::fs::write(
        root.join("opencollection.yml"),
        serde_json::json!({
            "opencollection":"1.0.0", "bundled":true, "info":{"name":"Bundle"},
            "items":[{"info":{"name":"Health","type":"http"},"http":{"method":"GET","url":format!("{origin}/saved")}}],
        })
        .to_string(),
    )
    .unwrap();
    let session = Session::default();
    session.open(root.clone()).await.unwrap();
    let mut request = session.read_request(path).await.unwrap();
    for action in ["create", "duplicate", "delete", "save"] {
        let url = format!("{origin}/after-{action}");
        let edits = vec![FieldEdit {
            path: vec!["http".into(), "url".into()],
            value: Some(serde_json::json!(url)),
        }];
        match action {
            "create" => {
                session
                    .create_environment("Staging".into(), false, None)
                    .await
                    .unwrap();
            }
            "duplicate" => {
                let staging = session.read_environment("Staging", false).await.unwrap();
                session
                    .create_environment("Staging copy".into(), false, Some(staging.revision))
                    .await
                    .unwrap();
            }
            "delete" => {
                let copy = session
                    .read_environment("Staging copy", false)
                    .await
                    .unwrap();
                session.delete_environment(copy.revision).await.unwrap();
            }
            "save" => {
                let staging = session.read_environment("Staging", false).await.unwrap();
                session
                    .save(SaveInput {
                        revision: staging.revision,
                        edits: vec![FieldEdit {
                            path: vec!["color".into()],
                            value: Some("#5588dc".into()),
                        }],
                    })
                    .await
                    .unwrap();
            }
            _ => unreachable!(),
        }

        let inspection = session
            .inspect_request(root.clone(), path.into(), request.revision, false)
            .await
            .unwrap();
        assert_eq!(
            (inspection.changed, inspection.content_changed),
            (Some(false), Some(false)),
            "{action}"
        );
        assert_eq!(inspection.request.url, request.url);
        let server = async {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                let mut buffer = [0; 512];
                let bytes = socket.read(&mut buffer).await.unwrap();
                assert!(bytes > 0);
                request.extend_from_slice(&buffer[..bytes]);
            }
            assert!(request.starts_with(format!("GET /after-{action} HTTP/1.1\r\n").as_bytes()));
            socket
                .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                .await
                .unwrap();
        };
        let send = session.send(SendInput {
            path: path.into(),
            method: "GET".into(),
            url: url.clone(),
            revision: Some(request.revision),
            edits: edits.clone(),
            ..Default::default()
        });
        let (response, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(send, server)
        })
        .await
        .unwrap_or_else(|_| panic!("Timed out sending after {action}"));
        assert_eq!(response.unwrap().status, 204);
        request = session
            .save(SaveInput {
                revision: request.revision,
                edits,
            })
            .await
            .unwrap();
        assert_eq!(request.url, url);
        assert_eq!(
            read_collection_request(&root, Path::new(path))
                .await
                .unwrap()
                .value()["http"]["url"],
            url
        );
    }
}

#[tokio::test]
async fn bundled_environment_writes_respect_external_edits_before_and_after_publication() {
    for (comment_only, external_first) in
        [(true, true), (false, true), (true, false), (false, false)]
    {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let file = root.join("opencollection.yml");
        let path = "00001.yml";
        let url = "http://127.0.0.1:1/health";
        std::fs::write(&file, serde_json::json!({
            "opencollection":"1.0.0","bundled":true,"info":{"name":"Bundle"},
            "items":[{"info":{"name":"Health","type":"http"},"http":{"method":"GET","url":url}}],
        }).to_string()).unwrap();
        let session = Session::default();
        session.open(root.clone()).await.unwrap();
        let request = session.read_request(path).await.unwrap();
        let write_external_change = || {
            let source = std::fs::read_to_string(&file).unwrap();
            let changed = if comment_only {
                format!("# outside change\n{source}")
            } else {
                source.replace(url, "http://127.0.0.1:1/external")
            };
            std::fs::write(&file, changed).unwrap();
        };
        if external_first {
            write_external_change();
        }
        session
            .create_environment("Staging".into(), true, None)
            .await
            .unwrap();
        if !external_first {
            write_external_change();
        }
        let bytes_on_disk = std::fs::read(&file).unwrap();
        let inspection = session
            .inspect_request(root.clone(), path.into(), request.revision, false)
            .await
            .unwrap();
        assert_eq!(
            (inspection.changed, inspection.content_changed),
            (Some(true), Some(!comment_only))
        );
        let draft_url = "http://127.0.0.1:1/draft";
        let edits = vec![FieldEdit {
            path: vec!["http".into(), "url".into()],
            value: Some(draft_url.into()),
        }];
        let error = session
            .send(SendInput {
                path: path.into(),
                method: "GET".into(),
                url: draft_url.into(),
                revision: Some(request.revision),
                edits: edits.clone(),
                ..Default::default()
            })
            .await
            .err()
            .unwrap();
        assert!(error.contains("changed"), "{error}");
        let error = session
            .save(SaveInput {
                revision: request.revision,
                edits,
            })
            .await
            .err()
            .unwrap();
        assert!(error.contains("changed"), "{error}");
        assert_eq!(std::fs::read(&file).unwrap(), bytes_on_disk);
    }
}

#[tokio::test]
async fn dotenv_environment_reloads_for_send_and_keeps_values_private() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("collection");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(
        root.join("opencollection.yml"),
        r#"{"opencollection":"1.0.0","info":{"name":"Test"},"request":{"variables":[{"name":"TOKEN","value":"collection-default"}]}}"#,
    ).unwrap();
    let request = r#"{"info":{"name":"Send","type":"http"},"http":{"method":"GET","url":"{{baseUrl}}/service","headers":[{"name":"X-Token","value":"{{TOKEN}}"},{"name":"X-Mode","value":"{{MODE}}"}]},"runtime":{"variables":[{"name":"MODE","value":"request-value"}]}}"#;
    let request_path = root.join("request.yml");
    std::fs::write(&request_path, request).unwrap();
    std::fs::create_dir(root.join("environments")).unwrap();
    std::fs::write(
        root.join("environments/local.yml"),
        "name: local\nvariables: [{name: TOKEN, value: yaml-token}]\n",
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let env_file = fixture.path().join("service.env");
    let config = |token: &str| format!("baseUrl={origin}\nTOKEN={token}\nMODE=file-value\n");
    std::fs::write(&env_file, config("session-first")).unwrap();

    let session = Session::default();
    session.open(root.clone()).await.unwrap();
    session.init_history(fixture.path().join("history"));
    let attached = session.attach_dotenv(env_file.clone()).await.unwrap();
    assert_eq!(attached.keys, ["MODE", "TOKEN", "baseUrl"]);
    assert_eq!(
        session.attach_dotenv(env_file.clone()).await.unwrap().id,
        attached.id
    );
    let input = || SendInput {
        dotenv_id: Some(attached.id),
        path: "request.yml".into(),
        method: "GET".into(),
        url: "{{baseUrl}}/service".into(),
        ..Default::default()
    };
    let metadata = session
        .read_variable_context(Some("request.yml"), None, None, Some(attached.id))
        .await
        .unwrap();
    assert!(metadata.iter().any(|row| row.name == "TOKEN"
        && row.scope == "dotenv"
        && row.secret
        && row.value.is_none()));
    let preview = session.resolve_request(input()).await.unwrap();
    assert!(preview.origin.is_none());
    assert!(preview.variables.iter().any(|row| row.name == "TOKEN"
        && row.scope == Some("dotenv")
        && row.secret
        && !row.missing
        && row.value.is_none()));
    assert!(
        preview
            .variables
            .iter()
            .any(|row| row.name == "MODE" && row.value.as_deref() == Some("request-value"))
    );

    let server = tokio::spawn(async move {
        for token in ["session-first", "session-second"] {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                request.push(socket.read_u8().await.unwrap());
                assert!(request.len() < 4096);
            }
            let request = String::from_utf8(request).unwrap();
            assert!(request.contains("GET /service "));
            assert!(request.contains(&format!("x-token: {token}\r\n")));
            assert!(request.contains("x-mode: request-value\r\n"));
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
        }
    });
    assert_eq!(session.send(input()).await.unwrap().status, 200);
    std::fs::write(&env_file, config("session-second")).unwrap();
    assert_eq!(session.send(input()).await.unwrap().status, 200);
    server.await.unwrap();
    let yaml_preview = session
        .resolve_request(SendInput {
            environment: Some("local".into()),
            dotenv_id: None,
            ..input()
        })
        .await
        .unwrap();
    assert!(yaml_preview.variables.iter().any(|row| row.name == "TOKEN"
        && row.scope == Some("environment")
        && row.value.as_deref() == Some("yaml-token")));
    assert!(
        session
            .resolve_request(SendInput {
                environment: Some("local".into()),
                ..input()
            })
            .await
            .is_err()
    );
    assert!(
        session
            .resolve_request(SendInput {
                dotenv_id: Some(attached.id + 1),
                ..input()
            })
            .await
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(&request_path).unwrap(), request);
    let history = serde_json::to_string(&session.history()).unwrap();
    assert!(!history.contains("session-first") && !history.contains("session-second"));
    let other = fixture.path().join("other");
    std::fs::create_dir(&other).unwrap();
    std::fs::copy(
        root.join("opencollection.yml"),
        other.join("opencollection.yml"),
    )
    .unwrap();
    std::fs::copy(&request_path, other.join("request.yml")).unwrap();
    session.open(other).await.unwrap();
    assert!(
        session
            .resolve_request(input())
            .await
            .err()
            .unwrap()
            .contains("Attach the .env file to this collection")
    );
    session.open(root).await.unwrap();
    std::fs::remove_file(&env_file).unwrap();
    assert!(
        session
            .send(input())
            .await
            .err()
            .unwrap()
            .contains("attached .env file is unavailable")
    );
}

#[tokio::test]
async fn dotenv_selection_recovers_only_an_attached_path_after_restart() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let recovery_path = root.join("recovery.json");
    let dotenv_path = root.join(".env");
    std::fs::write(
        root.join("opencollection.yml"),
        r#"{"opencollection":"1.0.0","info":{"name":"Test"}}"#,
    )
    .unwrap();
    std::fs::write(&dotenv_path, "TOKEN=only-in-dotenv").unwrap();

    let session = Session::default();
    session.open(root.clone()).await.unwrap();
    session.init_recovery(recovery_path.clone());
    let attached = session.attach_dotenv(dotenv_path.clone()).await.unwrap();
    let mut snapshot: RecoverySnapshot = serde_json::from_value(serde_json::json!({
        "version": 1, "workspaceId": 1, "activeTab": 1, "home": false,
        "tabs": [{
            "id": 1, "root": root, "path": "", "environment": "", "dotenvId": attached.id,
            "value": {"info":{"type":"http","name":"Test"}, "http":{"method":"GET","url":"http://localhost"}},
            "edits": []
        }]
    }))
    .unwrap();
    snapshot.tabs[0].dotenv_path = Some(dotenv_path.clone());
    assert!(session.save_recovery(snapshot.clone()).await.is_err());
    snapshot.tabs[0].dotenv_path = None;
    snapshot.tabs[0].root = Some(root.join("other"));
    assert!(session.save_recovery(snapshot.clone()).await.is_err());
    snapshot.tabs[0].root = Some(root.clone());
    session.save_recovery(snapshot).await.unwrap();
    drop(session);

    let bytes = std::fs::read_to_string(&recovery_path).unwrap();
    assert!(bytes.contains("dotenvPath"));
    assert!(!bytes.contains("dotenvId") && !bytes.contains("only-in-dotenv"));
    let reopened = Session::default();
    reopened.init_recovery(recovery_path);
    reopened.open(root.clone()).await.unwrap();
    let view = reopened.read_recovery().await;
    let file = &view.dotenv_files[&root][0];
    assert_eq!(file.keys, ["TOKEN"]);
    let restored = view.snapshot.unwrap();
    assert_eq!(restored.tabs[0].dotenv_id, Some(file.id));
    assert!(restored.tabs[0].dotenv_path.is_none());

    std::fs::remove_file(dotenv_path).unwrap();
    let missing = reopened.read_recovery().await;
    assert_eq!(missing.snapshot.unwrap().tabs[0].dotenv_id, Some(file.id));
    assert!(missing.dotenv_files[&root][0].keys.is_empty());
    let result = reopened
        .resolve_request(SendInput {
            dotenv_id: Some(file.id),
            method: "GET".into(),
            url: "http://localhost".into(),
            document: Some(serde_json::json!({
                "info": {"type":"http","name":"Test"},
                "http": {"method":"GET","url":"http://localhost"}
            })),
            ..Default::default()
        })
        .await;
    assert!(
        result
            .err()
            .unwrap()
            .contains("attached .env file is unavailable")
    );
}

#[tokio::test]
async fn agent_proposals_use_folder_defaults_for_sources_preview_and_send() {
    let dir = tempfile::tempdir().unwrap();
    let session = Session::default();
    let root = PathBuf::from(
        session
            .create_collection(dir.path().into(), "API".into(), "api".into(), true)
            .await
            .unwrap()
            .root,
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let folder = root.join("qa");
    std::fs::create_dir(&folder).unwrap();
    std::fs::write(root.join("opencollection.yml"), "opencollection: '1.0.0'\ninfo: {name: API}\nrequest:\n  variables: [{name: baseUrl, value: 'http://127.0.0.1:1'}]\n").unwrap();
    std::fs::write(folder.join("folder.yml"), format!("info: {{name: QA, type: folder}}\nrequest:\n  variables: [{{name: baseUrl, value: '{base}'}}]\n  headers: [{{name: X-Test, value: folder}}]\n")).unwrap();
    let input = || {
        serde_json::from_value::<SendInput>(serde_json::json!({
            "path": "Untitled", "method": "GET", "url": "{{baseUrl}}/orders", "baseUrl": "",
            "draftLocation": {"root": root, "folder": "qa"},
            "document": {
                "info": {"name": "Orders", "type": "http"},
                "http": {"method": "GET", "url": "{{baseUrl}}/orders"}
            }
        }))
        .unwrap()
    };
    let location = input().draft_location.unwrap();
    let sources = session
        .read_request_sources(None, Some(&location))
        .await
        .unwrap();
    assert_eq!(
        Path::new(&sources.last().unwrap().path),
        Path::new("qa/folder.yml")
    );
    let variables = session
        .read_variable_context(None, Some(&location), None, None)
        .await
        .unwrap();
    assert_eq!(
        variables
            .iter()
            .find(|row| row.name == "baseUrl")
            .unwrap()
            .scope,
        "folder"
    );
    let preview = session.resolve_request(input()).await.unwrap();
    assert_eq!(preview.origin.as_deref(), Some(base.as_str()));
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(stream.read_u8().await.unwrap());
        }
        let text = String::from_utf8(request).unwrap().to_ascii_lowercase();
        assert!(text.starts_with("get /orders ") && text.contains("x-test: folder"));
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
            .await
            .unwrap();
    });
    assert_eq!(session.send(input()).await.unwrap().status, 200);
    server.await.unwrap();
    let mut wrong_root = input();
    wrong_root.draft_location.as_mut().unwrap().root = None;
    assert!(session.resolve_request(wrong_root).await.is_err());
    std::fs::rename(&folder, root.join("other")).unwrap();
    assert!(session.resolve_request(input()).await.is_err());
    assert!(session.send(input()).await.is_err());
}
