use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use nimblepost_core::{
    CancellationToken, Error, ExecutionContext, MAX_RUN_DELAY_MS, MAX_RUN_ITERATIONS, RunOptions,
    RunRequestStatus, RunStatus, plan_collection_run, run_collection,
};
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::oneshot,
    task::JoinHandle,
};

struct LocalServer {
    url: String,
    log: Arc<Mutex<Vec<(String, Instant)>>>,
    task: JoinHandle<()>,
}

impl Drop for LocalServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl LocalServer {
    async fn start(response_body: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let log = Arc::new(Mutex::new(Vec::new()));
        let task_log = log.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let log = task_log.clone();
                tokio::spawn(async move {
                    let mut received = Vec::new();
                    let mut buffer = [0u8; 1024];
                    loop {
                        let Ok(count) = socket.read(&mut buffer).await else {
                            return;
                        };
                        if count == 0 {
                            return;
                        }
                        received.extend_from_slice(&buffer[..count]);
                        if received.windows(4).any(|part| part == b"\r\n\r\n") {
                            break;
                        }
                    }
                    let text = String::from_utf8_lossy(&received);
                    let path = text
                        .lines()
                        .next()
                        .and_then(|line| line.split_whitespace().nth(1))
                        .unwrap_or("")
                        .to_owned();
                    log.lock().unwrap().push((path, Instant::now()));
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        response_body.len(),
                        response_body
                    );
                    let _ = socket.write_all(response.as_bytes()).await;
                });
            }
        });
        Self { url, log, task }
    }

    fn paths(&self) -> Vec<String> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .map(|(path, _)| path.clone())
            .collect()
    }

    fn times(&self) -> Vec<Instant> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .map(|(_, time)| *time)
            .collect()
    }
}

struct TempCollection(PathBuf, #[allow(dead_code)] tempfile::TempDir);

impl TempCollection {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().canonicalize().unwrap();
        Self(path, directory)
    }

    fn write(&self, relative: &str, value: impl Into<String>) {
        let path = self.0.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, value.into()).unwrap();
    }

    fn collection(&self, extra: &str) {
        self.write(
            "opencollection.yml",
            format!("opencollection: '1.0.0'\ninfo: {{name: Runner fixture}}\n{extra}"),
        );
    }

    fn request(&self, relative: &str, name: &str, url: &str) {
        self.write(
            relative,
            json!({
                "info": {"name": name, "type": "http"},
                "http": {"method": "GET", "url": url}
            })
            .to_string(),
        );
    }
}

fn failing_request(url: &str) -> String {
    json!({
        "info": {"name": "Runner request", "type": "http"},
        "http": {"method": "GET", "url": url},
        "runtime": {"assertions": [
            {"expression": "response.status", "operator": "eq", "value": "201"}
        ]}
    })
    .to_string()
}

async fn run(
    root: &Path,
    environment: Option<&str>,
    context: &ExecutionContext,
    options: RunOptions,
    cancel: &CancellationToken,
) -> nimblepost_core::RunResult {
    run_collection(root, environment, context, &options, cancel)
        .await
        .unwrap()
}

#[tokio::test]
async fn filesystem_collection_and_folder_run_in_index_order() {
    let server = LocalServer::start("OK").await;
    let collection = TempCollection::new();
    collection.collection("");
    collection.request("a/01-first.yml", "First", &format!("{}/a1", server.url));
    collection.request(
        "a/sub/02-second.yml",
        "Second",
        &format!("{}/a2", server.url),
    );
    collection.request("a2/03-other.yml", "Other", &format!("{}/other", server.url));
    collection.request("04-root.yml", "Root", &format!("{}/root", server.url));

    let plan = plan_collection_run(&collection.0, Some("a")).await.unwrap();
    assert_eq!(plan.requests, vec!["a/01-first.yml", "a/sub/02-second.yml"]);
    let result = run(
        &collection.0,
        None,
        &ExecutionContext::default(),
        RunOptions {
            folder: Some("a".into()),
            ..Default::default()
        },
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(result.status, RunStatus::Passed);
    assert_eq!(result.planned, 2);
    assert_eq!(result.executed, 2);
    assert_eq!(result.passed, 2);
    assert_eq!(result.results[0].path, "a/01-first.yml");
    assert_eq!(result.results[1].path, "a/sub/02-second.yml");
    assert_eq!(server.paths(), vec!["/a1", "/a2"]);

    let whole = run(
        &collection.0,
        None,
        &ExecutionContext::default(),
        RunOptions::default(),
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(whole.executed, 4);
    assert_eq!(
        whole
            .results
            .iter()
            .map(|entry| entry.path.as_str())
            .collect::<Vec<_>>(),
        vec![
            "04-root.yml",
            "a/01-first.yml",
            "a/sub/02-second.yml",
            "a2/03-other.yml"
        ]
    );
}

#[tokio::test]
async fn bundled_collection_keeps_declared_item_order_and_folder_selection() {
    let server = LocalServer::start("OK").await;
    let collection = TempCollection::new();
    collection.write(
        "opencollection.yml",
        json!({
            "opencollection": "1.0.0",
            "bundled": true,
            "info": {"name": "Bundle runner"},
            "items": [
                {"info": {"name": "First", "type": "http"}, "http": {"method": "GET", "url": format!("{}/z", server.url)}},
                {"info": {"name": "Folder", "type": "folder"}, "items": [
                    {"info": {"name": "Second", "type": "http"}, "http": {"method": "GET", "url": format!("{}/a", server.url)}}
                ]}
            ]
        })
        .to_string(),
    );

    let result = run(
        &collection.0,
        None,
        &ExecutionContext::default(),
        RunOptions::default(),
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(result.status, RunStatus::Passed);
    assert_eq!(result.results[0].path, "00001.yml");
    assert_eq!(result.results[1].path, "00002/00001.yml");
    assert_eq!(server.paths(), vec!["/z", "/a"]);

    let folder = run(
        &collection.0,
        None,
        &ExecutionContext::default(),
        RunOptions {
            folder: Some("00002".into()),
            ..Default::default()
        },
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(folder.executed, 1);
    assert_eq!(folder.results[0].path, "00002/00001.yml");
    assert_eq!(server.paths(), vec!["/z", "/a", "/a"]);
}

#[tokio::test]
async fn iterations_and_delay_are_sequential() {
    let server = LocalServer::start("OK").await;
    let collection = TempCollection::new();
    collection.collection("");
    collection.request("01-first.yml", "First", &format!("{}/first", server.url));
    collection.request("02-second.yml", "Second", &format!("{}/second", server.url));

    let started = Instant::now();
    let result = run(
        &collection.0,
        None,
        &ExecutionContext::default(),
        RunOptions {
            iterations: 2,
            delay_ms: 120,
            ..Default::default()
        },
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(result.status, RunStatus::Passed);
    assert_eq!(result.planned, 4);
    assert_eq!(result.executed, 4);
    assert_eq!(result.iterations, 2);
    assert_eq!(result.delay_ms, 120);
    assert_eq!(
        server.paths(),
        vec!["/first", "/second", "/first", "/second"]
    );
    assert_eq!(
        result
            .results
            .iter()
            .map(|entry| entry.iteration)
            .collect::<Vec<_>>(),
        vec![1, 1, 2, 2]
    );
    let times = server.times();
    // Three gaps between four consecutive executions, no leading or trailing pause.
    for pair in times.windows(2) {
        assert!(
            pair[1].duration_since(pair[0]) >= Duration::from_millis(90),
            "delay was shorter than configured: {:?}",
            pair[1].duration_since(pair[0])
        );
    }
    assert!(times[0].duration_since(started) < Duration::from_millis(90));
    assert!(started.elapsed() >= Duration::from_millis(330));
}

#[tokio::test]
async fn fail_fast_stops_on_failed_checks_and_continues_when_disabled() {
    let server = LocalServer::start("OK").await;
    let collection = TempCollection::new();
    collection.collection("");
    collection.write(
        "01-fail.yml",
        failing_request(&format!("{}/fail", server.url)),
    );
    collection.request("02-ok.yml", "Ok", &format!("{}/ok", server.url));

    let stopped = run(
        &collection.0,
        None,
        &ExecutionContext::default(),
        RunOptions {
            fail_fast: true,
            ..Default::default()
        },
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(stopped.status, RunStatus::Failed);
    assert_eq!(stopped.planned, 2);
    assert_eq!(stopped.executed, 1);
    assert_eq!(stopped.failed, 1);
    assert_eq!(stopped.errors, 0);
    assert_eq!(stopped.results[0].status, RunRequestStatus::Failed);
    assert_eq!(stopped.results[0].http_status, Some(200));
    assert_eq!(stopped.results[0].assertions[0].status, "failed");
    assert_eq!(server.paths(), vec!["/fail"]);

    let continued = run(
        &collection.0,
        None,
        &ExecutionContext::default(),
        RunOptions::default(),
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(continued.status, RunStatus::Failed);
    assert_eq!(continued.executed, 2);
    assert_eq!(continued.passed, 1);
    assert_eq!(continued.failed, 1);
    assert_eq!(continued.results[1].status, RunRequestStatus::Passed);
    assert_eq!(server.paths(), vec!["/fail", "/fail", "/ok"]);
}

#[tokio::test]
async fn transport_and_load_errors_are_reported_and_fail_fast_can_stop() {
    let server = LocalServer::start("OK").await;
    let dead = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_url = format!("http://{}/unreachable", dead.local_addr().unwrap());
    drop(dead);

    let collection = TempCollection::new();
    collection.collection("");
    collection.request("01-dead.yml", "Dead", &dead_url);
    collection.request("02-ok.yml", "Ok", &format!("{}/ok", server.url));
    collection.write(
        "03-invalid.yml",
        json!({"info": {"name": "Invalid", "type": "http"}}).to_string(),
    );

    let stopped = run(
        &collection.0,
        None,
        &ExecutionContext::default(),
        RunOptions {
            fail_fast: true,
            iterations: 1,
            ..Default::default()
        },
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(stopped.status, RunStatus::Failed);
    assert_eq!(stopped.executed, 1);
    assert_eq!(stopped.errors, 1);
    assert_eq!(stopped.results[0].status, RunRequestStatus::Error);
    assert!(
        stopped.results[0]
            .error
            .as_deref()
            .unwrap()
            .contains("Could not connect")
    );
    assert!(
        !stopped.results[0]
            .error
            .as_deref()
            .unwrap()
            .contains("unreachable")
    );
    assert!(server.paths().is_empty());

    let continued = run(
        &collection.0,
        None,
        &ExecutionContext::default(),
        RunOptions::default(),
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(continued.status, RunStatus::Failed);
    assert_eq!(continued.executed, 3);
    assert_eq!(continued.passed, 1);
    assert_eq!(continued.errors, 2);
    assert_eq!(continued.results[1].status, RunRequestStatus::Passed);
    assert_eq!(continued.results[2].status, RunRequestStatus::Error);
    assert_eq!(server.paths(), vec!["/ok"]);
}

#[tokio::test]
async fn cancellation_stops_in_flight_requests_and_delays() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (ready_sender, ready_receiver) = oneshot::channel();
    let (closed_sender, closed_receiver) = oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut buffer = [0u8; 1024];
        assert!(socket.read(&mut buffer).await.unwrap() > 0);
        let _ = ready_sender.send(());
        assert_eq!(socket.read(&mut buffer).await.unwrap(), 0);
        let _ = closed_sender.send(());
    });
    let collection = TempCollection::new();
    collection.collection("");
    collection.request("01-hang.yml", "Hang", &format!("{url}/hang"));
    let cancel = CancellationToken::new();
    let runner = {
        let cancel = cancel.clone();
        let root = collection.0.clone();
        tokio::spawn(async move {
            run_collection(
                root,
                None,
                &ExecutionContext::default(),
                &RunOptions::default(),
                &cancel,
            )
            .await
        })
    };
    ready_receiver.await.unwrap();
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(2), runner)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(result.status, RunStatus::Cancelled);
    assert_eq!(result.planned, 1);
    assert_eq!(result.executed, 1);
    assert_eq!(result.results[0].status, RunRequestStatus::Cancelled);
    tokio::time::timeout(Duration::from_secs(2), closed_receiver)
        .await
        .unwrap()
        .unwrap();
    server.await.unwrap();

    let delay_server = LocalServer::start("OK").await;
    let delay_collection = TempCollection::new();
    delay_collection.collection("");
    delay_collection.request(
        "01-first.yml",
        "First",
        &format!("{}/first", delay_server.url),
    );
    delay_collection.request(
        "02-second.yml",
        "Second",
        &format!("{}/second", delay_server.url),
    );
    let cancel = CancellationToken::new();
    let runner = {
        let cancel = cancel.clone();
        let root = delay_collection.0.clone();
        tokio::spawn(async move {
            run_collection(
                root,
                None,
                &ExecutionContext::default(),
                &RunOptions {
                    delay_ms: 5_000,
                    ..Default::default()
                },
                &cancel,
            )
            .await
        })
    };
    let wait = Instant::now();
    while delay_server.paths().is_empty() {
        assert!(wait.elapsed() < Duration::from_secs(2));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(30)).await;
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_millis(500), runner)
        .await
        .expect("delay cancellation must not wait for the delay")
        .unwrap()
        .unwrap();
    assert_eq!(result.status, RunStatus::Cancelled);
    assert_eq!(result.executed, 1);
    assert_eq!(result.results[0].status, RunRequestStatus::Passed);
    assert_eq!(delay_server.paths(), vec!["/first"]);
}

#[tokio::test]
async fn invalid_selection_and_options_are_configuration_errors() {
    let server = LocalServer::start("OK").await;
    let collection = TempCollection::new();
    collection.collection("");
    collection.request("01-only.yml", "Only", &format!("{}/only", server.url));
    std::fs::create_dir_all(collection.0.join("empty")).unwrap();

    for folder in ["missing", "../escape", "/absolute", "a//b", "empty"] {
        let error = plan_collection_run(&collection.0, Some(folder))
            .await
            .err()
            .unwrap();
        assert!(
            matches!(error, Error::Config { ref field, .. } if field == "folder"),
            "{folder}: {error}"
        );
    }
    let empty = TempCollection::new();
    empty.collection("");
    let error = plan_collection_run(&empty.0, None).await.err().unwrap();
    assert!(matches!(error, Error::Config { field, .. } if field == "requests"));

    for (iterations, delay_ms, field) in [
        (0, 0, "iterations"),
        (MAX_RUN_ITERATIONS + 1, 0, "iterations"),
        (1, MAX_RUN_DELAY_MS + 1, "delayMs"),
    ] {
        let error = run_collection(
            &collection.0,
            None,
            &ExecutionContext::default(),
            &RunOptions {
                iterations,
                delay_ms,
                ..Default::default()
            },
            &CancellationToken::new(),
        )
        .await
        .err()
        .unwrap();
        assert!(
            matches!(error, Error::Config { field: ref actual, .. } if actual == field),
            "{error}"
        );
    }
    assert!(server.paths().is_empty());
}

#[tokio::test]
async fn runner_output_excludes_runtime_secrets_and_honors_script_opt_in() {
    let secret = "runtime-secret-value";
    let server = LocalServer::start(secret).await;
    let collection = TempCollection::new();
    collection.collection("");
    collection.write(
        "environments/test.yml",
        "name: test\nvariables:\n  - {name: token, secret: true, type: string}\n",
    );
    collection.request(
        "01-secret.yml",
        "Secret",
        &format!("{}/secret?token={{{{token}}}}", server.url),
    );
    let context = ExecutionContext {
        overrides: BTreeMap::new(),
        secrets: BTreeMap::from([("token".into(), secret.into())]),
    };
    let result = run(
        &collection.0,
        Some("test"),
        &context,
        RunOptions::default(),
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(result.status, RunStatus::Passed);
    assert_eq!(result.results[0].body_bytes, Some(secret.len()));
    let output = serde_json::to_string(&result).unwrap();
    assert!(!output.contains(secret));
    assert!(!output.contains("token="));

    let scripted = TempCollection::new();
    scripted.collection("");
    scripted.write(
        "01-script.yml",
        json!({
            "info": {"name": "Scripted", "type": "http"},
            "http": {"method": "GET", "url": format!("{}/script", server.url)},
            "runtime": {"scripts": [
                {"type": "after-response", "code": "if (response.status !== 200) throw 0;"}
            ]}
        })
        .to_string(),
    );
    let denied = run(
        &scripted.0,
        None,
        &ExecutionContext::default(),
        RunOptions::default(),
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(denied.status, RunStatus::Failed);
    assert_eq!(denied.results[0].status, RunRequestStatus::Error);
    assert_eq!(denied.errors, 1);
    assert!(
        denied.results[0]
            .error
            .as_deref()
            .unwrap()
            .contains("scripts")
    );
    assert_eq!(server.paths(), vec!["/secret?token=runtime-secret-value"]);
    let allowed = run(
        &scripted.0,
        None,
        &ExecutionContext::default(),
        RunOptions {
            allow_scripts: true,
            ..Default::default()
        },
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(allowed.status, RunStatus::Passed);
    assert_eq!(server.paths().len(), 2);
}

#[cfg(unix)]
#[tokio::test]
async fn literal_backslash_cannot_alias_a_nested_request() {
    let server = LocalServer::start("OK").await;
    let collection = TempCollection::new();
    collection.collection("");
    collection.request("sub/a.yml", "Nested", &format!("{}/one", server.url));
    collection.request(r"sub\a.yml", "Literal", &format!("{}/two", server.url));
    for folder in [None, Some("sub".into())] {
        let result = run_collection(
            &collection.0,
            None,
            &ExecutionContext::default(),
            &RunOptions {
                folder,
                ..Default::default()
            },
            &CancellationToken::new(),
        )
        .await;
        assert!(server.paths().is_empty());
        assert!(matches!(result, Err(Error::Config { ref field, .. }) if field == "path"));
    }
}

#[tokio::test]
async fn bundled_positions_use_the_initial_revision_across_iterations() {
    let collection = TempCollection::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let bundle = |names: [&str; 2]| {
        json!({
            "opencollection": "1.0.0", "bundled": true, "info":{"name":"Snapshot"},
            "request": {"variables":[{"name":"baseUrl", "value":url}]},
            "items": names.map(|name| json!({
                "info":{"type":"http","name":name},
                "http":{"method":"GET","url":format!("{{{{baseUrl}}}}/{name}")}
            }))
        })
        .to_string()
    };
    collection.write("opencollection.yml", bundle(["a", "b"]));
    let changed = bundle(["b", "a"]);
    let file = collection.0.join("opencollection.yml");
    let server = tokio::spawn(async move {
        for (index, expected) in ["/a", "/b", "/a", "/b"].into_iter().enumerate() {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut bytes = Vec::new();
            while !bytes.windows(4).any(|v| v == b"\r\n\r\n") {
                assert_ne!(socket.read_buf(&mut bytes).await.unwrap(), 0);
            }
            if index == 0 {
                std::fs::write(&file, &changed).unwrap();
            }
            assert!(String::from_utf8_lossy(&bytes).starts_with(&format!("GET {expected} ")));
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
        }
    });
    let result = run(
        &collection.0,
        None,
        &ExecutionContext::default(),
        RunOptions {
            iterations: 2,
            ..Default::default()
        },
        &CancellationToken::new(),
    )
    .await;
    assert_eq!(result.passed, 4, "{result:?}");
    tokio::time::timeout(Duration::from_secs(2), server)
        .await
        .unwrap()
        .unwrap();
}
