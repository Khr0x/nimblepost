use nimblepost_core::CollectionBase;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

struct Client {
    child: Child,
    reader: BufReader<ChildStdout>,
    id: u64,
    output_schemas: BTreeMap<String, jsonschema::Validator>,
}
impl Client {
    fn start(profile: &Path, flags: &[&str]) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_nimblepost"))
            .arg("mcp")
            .arg("--profile")
            .arg(profile)
            .args(flags)
            .env("NIMBLEPOST_TEST_MCP_TOKEN", "fixture-runtime-value")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let reader = BufReader::new(child.stdout.take().unwrap());
        let mut client = Self {
            child,
            reader,
            id: 0,
            output_schemas: BTreeMap::new(),
        };
        let init=client.rpc("initialize",json!({"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"integration","version":"1"}}));
        assert_eq!(init["result"]["serverInfo"]["name"], "nimblepost");
        assert_eq!(init["result"]["protocolVersion"], "2025-11-25");
        writeln!(
            client.child.stdin.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","method":"notifications/initialized"})
        )
        .unwrap();
        let catalog = client.rpc("tools/list", json!({}));
        for tool in catalog["result"]["tools"].as_array().unwrap() {
            if let Some(schema) = tool.get("outputSchema") {
                assert_eq!(schema["type"], "object");
                client.output_schemas.insert(
                    tool["name"].as_str().unwrap().to_owned(),
                    jsonschema::validator_for(schema).unwrap(),
                );
            }
        }
        client
    }
    fn rpc(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        writeln!(
            self.child.stdin.as_mut().unwrap(),
            "{}",
            json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params})
        )
        .unwrap();
        let mut line = String::new();
        self.reader.read_line(&mut line).unwrap();
        let message: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(message["id"], self.id);
        message
    }
    fn call(&mut self, name: &str, args: Value) -> Value {
        let reply = self.rpc("tools/call", json!({"name":name,"arguments":args}));
        assert!(reply.get("error").is_none(), "{name}: {reply}");
        let result = &reply["result"];
        assert_ne!(result["isError"], true, "{name}: {reply}");
        let structured = &result["structuredContent"];
        if let Some(schema) = self.output_schemas.get(name) {
            schema
                .validate(structured)
                .unwrap_or_else(|error| panic!("{name} output violates its schema: {error}"));
            let text = &result["content"][0];
            assert_eq!(text["type"], "text");
            assert_eq!(
                serde_json::from_str::<Value>(text["text"].as_str().unwrap()).unwrap(),
                *structured
            );
        }
        structured.clone()
    }
    fn denied(&mut self, name: &str, args: Value) {
        let reply = self.rpc("tools/call", json!({"name":name,"arguments":args}));
        assert!(
            reply["result"]["isError"] == true || reply.get("error").is_some(),
            "{name}: {reply}"
        );
    }
    fn wait_run(&mut self, id: &Value) -> Value {
        let start = Instant::now();
        loop {
            let run = self.call("get_run", json!({"run_id":id}));
            if run["state"] != "running" {
                return run;
            }
            assert!(start.elapsed() < Duration::from_secs(8));
            thread::sleep(Duration::from_millis(10))
        }
    }
}
impl Drop for Client {
    fn drop(&mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.wait();
    }
}
fn make_collection(agent: &mut Client, dir: &Path) -> Value {
    let result = agent.call(
        "create_collection",
        json!({"parent":dir,"name":"Commerce","folder":"commerce"}),
    );
    agent.call("select_collection", result.clone());
    result
}
fn write_flags(tmp: &TempDir) -> [&str; 3] {
    ["--write", "--root", tmp.path().to_str().unwrap()]
}

#[test]
fn collection_creation_uses_the_shared_base_without_adding_mcp_permissions() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path().join("profile");
    let base = CollectionBase::new(&profile);
    let first = tmp.path().join("First collection base");
    let nested = first.join("nested");
    let second = tmp.path().join("Second collection base");
    fs::create_dir_all(&nested).unwrap();
    fs::create_dir(&second).unwrap();

    let mut writable = Client::start(&profile, &["--write"]);
    let create = |folder| json!({"name":"My API","folder":folder});
    writable.denied("create_collection", create("unconfigured"));
    base.set(Some(&first)).unwrap();
    let mut browse = Client::start(&profile, &[]);
    browse.denied("create_collection", create("readonly"));
    let created = writable.call("create_collection", create("first"));
    assert!(first.join("first/opencollection.yml").is_file());
    assert_eq!(
        created["collection_id"],
        json!(first.join("first").canonicalize().unwrap())
    );
    assert_eq!(
        writable.call("list_collections", json!({}))["collections"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    writable.denied(
        "attach_collection",
        json!({"path":created["collection_id"]}),
    );
    writable.denied(
        "create_collection",
        json!({"parent":second,"name":"Outside","folder":"outside"}),
    );
    writable.call(
        "create_collection",
        json!({"parent":nested,"name":"Nested","folder":"nested-api"}),
    );
    assert!(nested.join("nested-api/opencollection.yml").is_file());

    let mut scoped = Client::start(&profile, &["--write", "--root", nested.to_str().unwrap()]);
    scoped.denied("create_collection", create("outside-explicit-root"));
    scoped.call(
        "create_collection",
        json!({"parent":nested,"name":"Explicit","folder":"explicit"}),
    );
    assert!(nested.join("explicit/opencollection.yml").is_file());

    base.set(Some(&second)).unwrap();
    writable.call("create_collection", create("after-change"));
    assert!(second.join("after-change/opencollection.yml").is_file());
    fs::rename(&second, tmp.path().join("moved")).unwrap();
    writable.denied("create_collection", create("unavailable"));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&first, &second).unwrap();
        writable.denied("create_collection", create("redirected"));
        assert!(!first.join("redirected").exists());
    }
    base.set(None).unwrap();
    writable.denied("create_collection", create("after-clear"));
}

#[test]
fn workspace_selection_can_also_request_desktop_navigation() {
    use nimblepost_core::workspaces::{DesktopWorkspaceSelection, Store};

    let tmp = TempDir::new().unwrap();
    let profile = tmp.path();
    let mut writable = Client::start(profile, &["--write"]);
    let mut reader = Client::start(profile, &[]);
    let workspace = writable.call("create_workspace", json!({"name":"Engineering"}));
    let id = workspace["workspace_id"].as_u64().unwrap();
    let selection = DesktopWorkspaceSelection::new(profile);
    writable.call("select_workspace", workspace);
    assert!(!selection.path().exists());
    let open = json!({"workspace_id":id,"open_in_desktop":true});
    reader.denied("select_workspace", open.clone());
    assert!(!selection.path().exists());
    writable.denied(
        "select_workspace",
        json!({"workspace_id":999,"open_in_desktop":true}),
    );
    writable.call("select_workspace", open);
    let mut store = Store::open(profile.join("workspaces.json")).unwrap();
    assert_eq!(store.registry.active_workspace, 1);
    assert_eq!(
        selection
            .apply(&mut store)
            .unwrap()
            .unwrap()
            .registry
            .active_workspace as u64,
        id
    );
    assert_eq!(reader.call("get_context", json!({}))["workspace_id"], 1);
}

#[test]
fn navigation_editing_revisions_and_permissions_across_two_sessions() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path().join("profile");
    let mut a = Client::start(&profile, &write_flags(&tmp));
    let mut b = Client::start(&profile, &[]);
    let tools = a.rpc("tools/list", json!({}));
    assert!(tools["result"]["tools"].as_array().unwrap().len() >= 40);
    let ws = a.call("create_workspace", json!({"name":"Engineering"}));
    a.call("select_workspace", ws.clone());
    assert_eq!(b.call("get_context", json!({}))["workspace_id"], 1);
    b.denied("create_workspace", json!({"name":"Other"}));
    let collection = make_collection(&mut a, tmp.path());
    b.call("select_workspace", ws.clone());
    b.call("select_collection", collection.clone());
    a.call("create_folder", json!({"name":"orders"}));
    let d = a.call(
        "create_request",
        json!({"name":"List orders","folder":"orders","url":"{{baseUrl}}/orders"}),
    )["draft_id"]
        .clone();
    let edits = json!([{"path":["http","headers","0"],"value":{"name":"X-Locale","value":"en"}},
        {"path":["http","params"],"value":[{"name":"tag","value":"one","type":"query"},{"name":"tag","value":"two","type":"query"}]},
        {"path":["http","params","1","value"],"value":"three"}]);
    a.call("update_request", json!({"draft_id":d,"edits":edits}));
    a.denied("update_request",json!({"draft_id":d,"edits":[{"path":["http","method"],"value":"POST"},{"path":["outside"],"value":"x"}]}));
    let diff = a.call("get_request_diff", json!({"draft_id":d}));
    assert!(!diff.to_string().contains("POST"));
    a.call("open_in_desktop", json!({"draft_id":d}));
    assert_eq!(
        fs::read_dir(profile.join("agent-drafts")).unwrap().count(),
        1
    );
    let saved = a.call("save_request", json!({"draft_id":d}));
    let path = &saved["request_id"];
    assert_eq!(
        a.call("search_requests", json!({"query":"List orders"}))["items"][0]["request_id"],
        *path
    );
    assert_eq!(a.call("list_items", json!({"folder":"orders"}))["total"], 1);
    let req = a.call("get_request", json!({"request_id":path}));
    assert_eq!(req["document"]["http"]["params"][0]["value"], "one");
    assert_eq!(req["document"]["http"]["params"][1]["value"], "three");
    let order = a.call("edit_request", json!({"request_id":path}))["draft_id"].clone();
    let moved = a.call(
        "update_request",
        json!({"draft_id":order,"edits":[{"path":["http","params"],"order":[1,0]}]}),
    );
    assert_eq!(moved["document"]["http"]["params"][0]["value"], "three");
    a.denied(
        "update_request",
        json!({"draft_id":order,"edits":[{"path":["http","params"],"order":[0,0]}]}),
    );
    let protected=a.call("update_request",json!({"draft_id":order,"edits":[{"path":["http","headers","1"],"value":{"name":"X-Key","value":"hidden-fixture","sensitive":true}}]}));
    assert!(!protected.to_string().contains("hidden-fixture"));
    a.denied("update_request",json!({"draft_id":order,"edits":[{"path":["http","headers","1","sensitive"],"value":false}]}));
    a.call("discard_draft", json!({"draft_id":order}));
    let stale = a.call("edit_request", json!({"request_id":path}))["draft_id"].clone();
    let file = tmp.path().join("commerce").join(path.as_str().unwrap());
    let mut contents = fs::read_to_string(&file).unwrap();
    contents.push_str("\n# external edit\n");
    fs::write(&file, &contents).unwrap();
    a.denied("save_request", json!({"draft_id":stale}));
    assert_eq!(fs::read_to_string(file).unwrap(), contents);
    a.call("discard_draft", json!({"draft_id":stale}));
    let d = b.call("edit_request", json!({"request_id":path}))["draft_id"].clone();
    b.denied("save_request", json!({"draft_id":d}));
    b.denied("run_request", json!({"draft_id":d,"environment":""}));
    a.denied("get_request", json!({"request_id":"../workspaces.json"}));
    fs::create_dir(tmp.path().join("commerce/.hidden")).unwrap();
    a.denied("get_defaults", json!({"folder":".hidden"}));
    let s = a.call("get_defaults", json!({"folder":"orders"}));
    a.call("update_defaults",json!({"folder":"orders","revision":s["revision"],"edits":[{"path":["request","headers","0"],"value":{"name":"X-Team","value":"sales"}}]}));
    let env = a.call("create_environment", json!({"name":"dev"}));
    a.call("update_environment",json!({"environment":"dev","revision":env["revision"],"edits":[{"path":["variables","0"],"value":{"name":"baseUrl","value":"http://localhost"}}]}));
    a.call(
        "duplicate_environment",
        json!({"environment":"dev","name":"stage"}),
    );
    a.call("select_environment", json!({"environment":"dev"}));
    assert_eq!(
        a.call(
            "compare_environments",
            json!({"request_id":path,"environment":"dev","compare_with":"stage"})
        )["active"]["resolution"]["origin"],
        "http://localhost"
    );
    let stage = a.call("get_environment", json!({"environment":"stage"}));
    a.call(
        "delete_environment",
        json!({"environment":"stage","revision":stage["revision"]}),
    );
    let rev = a.call("get_request", json!({"request_id":path}))["revision"].clone();
    let duplicate = a.call(
        "duplicate_request",
        json!({"request_id":path,"revision":rev,"name":"Copy"}),
    );
    let renamed=a.call("rename_request",json!({"request_id":duplicate["request_id"],"revision":duplicate["revision"],"name":"Copy two"}));
    a.call("delete_request", renamed);
    a.call("rename_folder", json!({"folder":"orders","name":"sales"}));
    let copy = a.call(
        "duplicate_workspace",
        json!({"workspace_id":ws["workspace_id"],"name":"QA"}),
    );
    a.call(
        "rename_workspace",
        json!({"workspace_id":copy["workspace_id"],"name":"QA 2"}),
    );
    a.call("select_workspace", copy.clone());
    a.call("detach_collection", collection.clone());
    a.call(
        "attach_collection",
        json!({"path":collection["collection_id"]}),
    );
    a.call("remove_workspace", copy);
    assert!(tmp.path().join("commerce/opencollection.yml").exists());
}
#[test]
fn execution_is_scoped_redacted_and_cancellable() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path().join("profile");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let mut a = Client::start(
        &profile,
        &[
            "--write",
            "--root",
            tmp.path().to_str().unwrap(),
            "--allow-origin",
            &origin,
            "--share-responses",
            "--secret-env",
            "token=NIMBLEPOST_TEST_MCP_TOKEN",
        ],
    );
    for name in [
        "preview_request",
        "compare_environments",
        "run_request",
        "get_run",
        "cancel_run",
        "get_response_headers",
        "get_response_body",
        "get_test_results",
        "list_history",
    ] {
        assert!(
            a.output_schemas.contains_key(name),
            "missing schema for {name}"
        );
    }
    make_collection(&mut a, tmp.path());
    let e = a.call("create_environment", json!({"name":"dev"}));
    a.call("update_environment",json!({"environment":"dev","revision":e["revision"],"edits":[{"path":["variables","0"],"value":{"name":"token","secret":true,"type":"string"}}]}));
    let d = a.call(
        "create_request",
        json!({"name":"Orders","url":format!("{origin}/orders")}),
    )["draft_id"]
        .clone();
    let draft=a.call("update_request",json!({"draft_id":d,"edits":[{"path":["http","auth"],"value":{"type":"bearer","token":"{{token}}"}},{"path":["runtime","assertions","0"],"value":{"expression":"response.status","operator":"eq","value":"200"}}]}));
    assert!(!draft.to_string().contains("{{token}}"));
    let preview = a.call("preview_request", json!({"draft_id":d,"environment":"dev"}));
    assert!(!preview.to_string().contains("fixture-runtime-value"));
    let (accepted_tx, accepted_rx) = std::sync::mpsc::channel();
    let (cancelled_tx, cancelled_rx) = std::sync::mpsc::channel();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut req = vec![];
        let mut buff = [0; 512];
        while !req.windows(4).any(|b| b == b"\r\n\r\n") {
            let n = socket.read(&mut buff).unwrap();
            assert!(n > 0);
            req.extend_from_slice(&buff[..n]);
        }
        assert!(
            String::from_utf8_lossy(&req)
                .to_lowercase()
                .contains("authorization: bearer fixture-runtime-value")
        );
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\nSet-Cookie: test-secret\r\nConnection: close\r\n\r\n{\"id\":42}").unwrap();
        drop(socket);
        let (_socket, _) = listener.accept().unwrap();
        accepted_tx.send(()).unwrap();
        cancelled_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    });
    let args = json!({"draft_id":d,"environment":"dev"});
    let id = a.call("run_request", args.clone())["run_id"].clone();
    assert_eq!(a.wait_run(&id)["http_status"], 200);
    let run = json!({"run_id":id});
    assert!(
        !a.call("get_response_headers", run.clone())
            .to_string()
            .contains("test-secret")
    );
    assert_eq!(
        a.call("get_response_body", json!({"run_id":id,"pointer":"/id"}))["value"],
        42
    );
    assert_eq!(
        a.call("get_response_body", json!({"run_id":id,"pointer":""}))["value"],
        json!({"id":42})
    );
    let page = a.call("get_response_body", run.clone());
    assert_eq!(page["body"], r#"{"id":42}"#);
    assert_eq!(page["encoding"], "utf8");
    assert_eq!(page["next_offset"], page["total_bytes"]);
    a.denied(
        "get_response_body",
        json!({"run_id":id,"pointer":"/missing"}),
    );
    assert_eq!(
        a.call("get_test_results", run)["tests"][0]["status"],
        "passed"
    );
    let id = a.call("run_request", args.clone())["run_id"].clone();
    accepted_rx.recv_timeout(Duration::from_secs(3)).unwrap();
    assert_eq!(a.call("get_run", json!({"run_id":id}))["state"], "running");
    a.call("cancel_run", json!({"run_id":id}));
    assert_eq!(a.wait_run(&id)["state"], "cancelled");
    cancelled_tx.send(()).unwrap();
    server.join().unwrap();
    let id = a.call("run_request", args.clone())["run_id"].clone();
    let failed = a.wait_run(&id);
    assert_eq!(failed["state"], "failed");
    assert!(failed["error"].is_string());
    a.call(
        "update_request",
        json!({"draft_id":d,"edits":[{"path":["http","url"],"value":"https://outside.invalid/"}]}),
    );
    a.denied("run_request", args);
    let hist = a.call("list_history", json!({}));
    assert_eq!(hist["total"], 3);
    assert!(
        hist["items"].as_array().unwrap().iter().all(|entry| {
            entry["requestPath"] == "draft" && entry.get("collectionKey").is_none()
        })
    );
    assert!(!hist.to_string().contains("fixture-runtime-value"));
    assert!(!hist.to_string().contains(&origin));
}

#[test]
fn execution_uses_the_selected_environment_unless_overridden() {
    let tmp = TempDir::new().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let mut flags = write_flags(&tmp).to_vec();
    flags.extend(["--allow-origin", &origin]);
    let mut agent = Client::start(&tmp.path().join("profile"), &flags);
    make_collection(&mut agent, tmp.path());
    let defaults = agent.call("get_defaults", json!({}));
    agent.call("update_defaults", json!({
        "revision":defaults["revision"],
        "edits":[{"path":["request","variables","0"],"value":{"name":"route","value":"default"}}]
    }));
    for name in ["dev", "stage"] {
        let env = agent.call("create_environment", json!({"name":name}));
        agent.call(
            "update_environment",
            json!({
                "environment":name,"revision":env["revision"],
                "edits":[{"path":["variables","0"],"value":{"name":"route","value":name}}]
            }),
        );
    }
    let draft = agent.call(
        "create_request",
        json!({
            "name":"Orders","url":format!("{origin}/{{{{route}}}}")
        }),
    );
    let id = &draft["draft_id"];
    let comparison = agent.call(
        "compare_environments",
        json!({
            "draft_id":id,"environment":"dev","compare_with":"stage"
        }),
    );
    assert_eq!(comparison["differences"][0]["active"]["value"], "dev");
    assert_eq!(comparison["differences"][0]["compared"]["value"], "stage");

    let server = thread::spawn(move || {
        for route in ["default", "dev", "stage", "default"] {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut line = String::new();
            let mut reader = BufReader::new(&mut socket);
            reader.read_line(&mut line).unwrap();
            assert_eq!(line, format!("GET /{route} HTTP/1.1\r\n"));
            while !line.is_empty() && line != "\r\n" {
                line.clear();
                reader.read_line(&mut line).unwrap();
            }
            socket
                .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                .unwrap();
        }
    });
    let run = agent.call("run_request", json!({"draft_id":id}));
    assert_eq!(agent.wait_run(&run["run_id"])["http_status"], 204);
    agent.call("select_environment", json!({"environment":"dev"}));
    for args in [
        json!({"draft_id":id}),
        json!({"draft_id":id,"environment":"stage"}),
        json!({"draft_id":id,"environment":""}),
    ] {
        let run = agent.call("run_request", args);
        assert_eq!(agent.wait_run(&run["run_id"])["http_status"], 204);
    }
    assert_eq!(agent.call("get_context", json!({}))["environment"], "dev");
    let history = nimblepost_core::History::open(tmp.path().join("profile/history.json")).unwrap();
    let urls: Vec<_> = history
        .entries()
        .iter()
        .filter_map(|entry| entry.request_url.as_deref())
        .collect();
    let expected = ["default", "stage", "dev", "default"].map(|route| format!("{origin}/{route}"));
    assert_eq!(urls, expected);
    let public_history = agent.call("list_history", json!({}));
    assert_eq!(public_history["total"], 4);
    assert!(
        public_history["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item.get("requestUrl").is_none())
    );
    server.join().unwrap();
}

#[test]
fn connection_can_opt_into_current_and_future_api_origins() {
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path().join("profile");
    let mut owner = Client::start(&profile, &write_flags(&tmp));
    let collection = make_collection(&mut owner, tmp.path());
    let mut agent = Client::start(&profile, &["--allow-any-origin", "--share-responses"]);
    let mut browse = Client::start(&profile, &[]);
    for client in [&mut agent, &mut browse] {
        client.call("select_collection", collection.clone());
    }
    let permissions = agent.call("get_context", json!({}))["permissions"].clone();
    assert_eq!(permissions["any_origin"], true);
    assert_eq!(permissions["scripts"], false);
    assert_eq!(permissions["write"], false);

    let first = TcpListener::bind("127.0.0.1:0").unwrap();
    let second = TcpListener::bind("127.0.0.1:0").unwrap();
    for (i, listener) in [first, second].into_iter().enumerate() {
        let draft = owner.call("create_request", json!({"name":format!("API {i}"), "url":format!("http://{}/", listener.local_addr().unwrap())}));
        let saved = owner.call("save_request", json!({"draft_id":draft["draft_id"]}));
        let args = json!({"request_id":saved["request_id"], "environment":""});
        browse.denied("run_request", args.clone());
        agent.denied(
            "run_request",
            json!({"request_id":saved["request_id"],"environment":"","allow_scripts":true}),
        );
        let server = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&socket).read_line(&mut line).unwrap();
            assert!(line.starts_with("GET / "));
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\ntrue")
                .unwrap();
        });
        let run = agent.call("run_request", args)["run_id"].clone();
        assert_eq!(agent.wait_run(&run)["http_status"], 200);
        assert_eq!(
            agent.call("get_response_body", json!({"run_id":run,"pointer":""}))["value"],
            true
        );
        let history = agent.call("list_history", json!({}));
        assert_eq!(history["total"], 1);
        assert_eq!(history["items"][0]["requestPath"], saved["request_id"]);
        assert_eq!(
            history["items"][0]["collectionKey"],
            nimblepost_core::HistoryEntry::collection_key(Path::new(
                collection["collection_id"].as_str().unwrap()
            ))
        );
        if i == 0 {
            nimblepost_core::History::open(profile.join("history.json"))
                .unwrap()
                .set_limit(1)
                .unwrap();
        }
        server.join().unwrap();
    }
}

#[test]
fn deleted_workspaces_are_not_reused_by_pending_selections_or_other_sessions() {
    use nimblepost_core::workspaces::{DesktopWorkspaceSelection, Store};
    let tmp = TempDir::new().unwrap();
    let profile = tmp.path().join("profile");
    let mut a = Client::start(&profile, &write_flags(&tmp));
    let mut b = Client::start(&profile, &write_flags(&tmp));
    let first = a.call("create_workspace", json!({"name":"First"}));
    a.call(
        "select_workspace",
        json!({"workspace_id":first["workspace_id"],"open_in_desktop":true}),
    );
    b.call("remove_workspace", first.clone());
    let second = b.call("create_workspace", json!({"name":"Second"}));
    assert_ne!(first, second);
    a.denied(
        "create_collection",
        json!({"parent":tmp.path(),"name":"Stale","folder":"stale"}),
    );
    assert!(!tmp.path().join("stale").exists());
    assert_eq!(b.call("get_workspace", second)["collections"], json!([]));
    let mut store = Store::open(profile.join("workspaces.json")).unwrap();
    let selection = DesktopWorkspaceSelection::new(&profile);
    assert!(selection.apply(&mut store).unwrap().is_none());
    assert!(!selection.pending().unwrap());
    assert_eq!(store.registry.active_workspace, 1);
}

#[test]
fn environment_selection_follows_only_successful_renames_of_the_selected_environment() {
    let tmp = TempDir::new().unwrap();
    let mut client = Client::start(&tmp.path().join("profile"), &write_flags(&tmp));
    let collection = make_collection(&mut client, tmp.path());
    let qa = client.call("create_environment", json!({"name":"qa"}));
    let test = client.call("create_environment", json!({"name":"test"}));
    client.call("select_environment", json!({"environment":"qa"}));
    let rename = |old: &str, env: &Value, new: &str| json!({"environment":old,"revision":env["revision"],"edits":[{"path":["name"],"value":new}]});
    client.call("update_environment", rename("test", &test, "prod"));
    client.denied("update_environment", rename("qa", &qa, "prod"));
    assert_eq!(
        client.call("list_environments", json!({}))["selected"],
        "qa"
    );
    client.call("update_environment", rename("qa", &qa, "dev"));
    assert_eq!(
        client.call("list_environments", json!({}))["selected"],
        "dev"
    );
    assert_eq!(
        client.call("get_collection", collection)["environments"],
        json!(["dev", "prod"])
    );
    let draft = client.call(
        "create_request",
        json!({"name":"Check","url":"https://example.invalid/path"}),
    );
    client.call("preview_request", json!({"draft_id":draft["draft_id"]}));
}
