use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use nimblepost_core::{
    CancellationToken, Error, ExecutionContext, MAX_RUN_CONCURRENCY, MAX_RUN_DELAY_MS,
    MAX_RUN_RETRIES, RunOptions, RunRequestStatus, RunStatus, run_collection,
};
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    task::JoinHandle,
};

#[derive(Clone)]
struct Recorded {
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
    time: Instant,
}

impl Recorded {
    fn method(&self) -> &str {
        &self.method
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

enum Action {
    Respond {
        status: u16,
        body: String,
        delay: Duration,
    },
    Close,
    Hang,
}

type Responder = dyn Fn(&Recorded) -> Action + Send + Sync;

struct ServerState {
    requests: Mutex<Vec<Recorded>>,
    active: AtomicUsize,
    max_active: AtomicUsize,
    responder: Box<Responder>,
}

struct ActiveGuard(Arc<ServerState>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
}

struct TestServer {
    url: String,
    state: Arc<ServerState>,
    task: JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl TestServer {
    async fn start(responder: impl Fn(&Recorded) -> Action + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(ServerState {
            requests: Mutex::new(Vec::new()),
            active: AtomicUsize::new(0),
            max_active: AtomicUsize::new(0),
            responder: Box::new(responder),
        });
        let task_state = state.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let state = task_state.clone();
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
                    let mut lines = text.lines();
                    let mut request_line = lines.next().unwrap_or("").split_whitespace();
                    let method = request_line.next().unwrap_or("").to_owned();
                    let target = request_line.next().unwrap_or("").to_owned();
                    let mut headers = BTreeMap::new();
                    for line in lines {
                        if line.is_empty() {
                            break;
                        }
                        if let Some((name, value)) = line.split_once(':') {
                            headers
                                .insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
                        }
                    }
                    let record = Recorded {
                        method,
                        target,
                        headers,
                        time: Instant::now(),
                    };
                    state.active.fetch_add(1, Ordering::SeqCst);
                    let active_now = state.active.load(Ordering::SeqCst);
                    let mut previous = state.max_active.load(Ordering::SeqCst);
                    while active_now > previous {
                        match state.max_active.compare_exchange(
                            previous,
                            active_now,
                            Ordering::SeqCst,
                            Ordering::SeqCst,
                        ) {
                            Ok(_) => break,
                            Err(actual) => previous = actual,
                        }
                    }
                    let _guard = ActiveGuard(state.clone());
                    state.requests.lock().unwrap().push(record.clone());
                    match (state.responder)(&record) {
                        Action::Respond {
                            status,
                            body,
                            delay,
                        } => {
                            if !delay.is_zero() {
                                tokio::time::sleep(delay).await;
                            }
                            let response = format!(
                                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            );
                            let _ = socket.write_all(response.as_bytes()).await;
                        }
                        Action::Close => {}
                        Action::Hang => {
                            let mut ignored = [0u8; 1];
                            let _ = socket.read(&mut ignored).await;
                        }
                    }
                });
            }
        });
        Self { url, state, task }
    }

    fn requests(&self) -> Vec<Recorded> {
        self.state.requests.lock().unwrap().clone()
    }

    fn targets(&self) -> Vec<String> {
        self.requests()
            .into_iter()
            .map(|request| request.target)
            .collect()
    }

    fn max_active(&self) -> usize {
        self.state.max_active.load(Ordering::SeqCst)
    }

    fn active(&self) -> usize {
        self.state.active.load(Ordering::SeqCst)
    }

    fn clear(&self) {
        self.state.requests.lock().unwrap().clear();
        self.state.max_active.store(0, Ordering::SeqCst);
    }
}

fn respond(status: u16, body: &str) -> Action {
    Action::Respond {
        status,
        body: body.into(),
        delay: Duration::ZERO,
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
        self.write_bytes(relative, value.into().as_bytes());
    }

    fn write_bytes(&self, relative: &str, value: &[u8]) {
        let path = self.0.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, value).unwrap();
    }

    fn collection(&self) {
        self.write(
            "opencollection.yml",
            "opencollection: '1.0.0'\ninfo: {name: Runner extended fixture}\n",
        );
    }

    fn request(
        &self,
        relative: &str,
        method: &str,
        name: &str,
        url: &str,
        extra: serde_json::Value,
    ) {
        let mut document = json!({
            "info": {"name": name, "type": "http"},
            "http": {"method": method, "url": url}
        });
        if let (Some(target), Some(extra)) = (document.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                target.insert(key.clone(), value.clone());
            }
        }
        self.write(relative, document.to_string());
    }

    fn dataset(&self, relative: &str, content: impl AsRef<[u8]>) -> PathBuf {
        self.write_bytes(relative, content.as_ref());
        self.0.join(relative)
    }
}

async fn run_result(
    root: &Path,
    environment: Option<&str>,
    context: &ExecutionContext,
    options: RunOptions,
    cancel: &CancellationToken,
) -> nimblepost_core::Result<nimblepost_core::RunResult> {
    run_collection(root, environment, context, &options, cancel).await
}

async fn run(
    root: &Path,
    context: &ExecutionContext,
    options: RunOptions,
) -> nimblepost_core::RunResult {
    run_result(root, None, context, options, &CancellationToken::new())
        .await
        .unwrap()
}

#[tokio::test]
async fn csv_dataset_drives_iterations_with_quotes_bom_crlf_and_override_precedence() {
    let server = TestServer::start(|_| respond(200, "OK")).await;
    let collection = TempCollection::new();
    collection.collection();
    collection.write(
        "01-row.yml",
        json!({
            "info": {"name": "Row", "type": "http"},
            "http": {
                "method": "GET",
                "url": format!("{}/{{{{row}}}}", server.url),
                "headers": [
                    {"name": "X-Value", "value": "{{value}}"},
                    {"name": "X-Base", "value": "{{base}}"}
                ]
            }
        })
        .to_string(),
    );
    let csv = b"\xEF\xBB\xBFrow,value,base\r\na,\"x,y\",rowbase\r\nb,\"quote\"\"d\",rowbase2\r\n";
    let data = collection.dataset("rows.csv", csv);
    let context = ExecutionContext {
        overrides: BTreeMap::from([
            ("base".into(), "cli-base".into()),
            ("value".into(), "cli-value".into()),
        ]),
        secrets: BTreeMap::new(),
    };
    let result = run(
        &collection.0,
        &context,
        RunOptions {
            dataset: Some(data),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(result.status, RunStatus::Passed);
    assert_eq!(result.iterations, 2);
    assert_eq!(result.planned, 2);
    assert_eq!(result.executed, 2);
    assert_eq!(
        result
            .results
            .iter()
            .map(|row| row.iteration)
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    let requests = server.requests();
    assert_eq!(
        requests
            .iter()
            .map(|request| request.target.as_str())
            .collect::<Vec<_>>(),
        vec!["/a", "/b"]
    );
    assert_eq!(requests[0].header("x-value"), Some("x,y"));
    assert_eq!(requests[1].header("x-value"), Some("quote\"d"));
    assert_eq!(requests[0].header("x-base"), Some("rowbase"));
    assert_eq!(requests[1].header("x-base"), Some("rowbase2"));
    let output = serde_json::to_string(&result).unwrap();
    for value in ["x,y", "quote\"d", "rowbase", "rowbase2"] {
        assert!(!output.contains(value), "dataset value leaked: {value}");
    }
}

#[tokio::test]
async fn json_dataset_parses_scalars_and_keeps_null_empty() {
    let server = TestServer::start(|_| respond(200, "OK")).await;
    let collection = TempCollection::new();
    collection.collection();
    collection.write(
        "01-row.yml",
        json!({
            "info": {"name": "Row", "type": "http"},
            "http": {
                "method": "GET",
                "url": format!("{}/{{{{row}}}}", server.url),
                "headers": [
                    {"name": "X-Num", "value": "{{num}}"},
                    {"name": "X-Flag", "value": "{{flag}}"},
                    {"name": "X-Null", "value": "[{{empty}}]"}
                ]
            }
        })
        .to_string(),
    );
    let data = collection.dataset(
        "rows.json",
        json!([
            {"row": "one", "num": 42, "flag": true, "empty": null},
            {"row": "two", "num": 7.5, "flag": false, "empty": null}
        ])
        .to_string(),
    );
    let result = run(
        &collection.0,
        &ExecutionContext::default(),
        RunOptions {
            dataset: Some(data),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(result.status, RunStatus::Passed);
    assert_eq!(result.iterations, 2);
    let requests = server.requests();
    assert_eq!(
        requests
            .iter()
            .map(|request| request.target.as_str())
            .collect::<Vec<_>>(),
        vec!["/one", "/two"]
    );
    assert_eq!(requests[0].header("x-num"), Some("42"));
    assert_eq!(requests[0].header("x-flag"), Some("true"));
    assert_eq!(requests[0].header("x-null"), Some("[]"));
    assert_eq!(requests[1].header("x-num"), Some("7.5"));
    assert_eq!(requests[1].header("x-flag"), Some("false"));
}

#[tokio::test]
async fn numeric_tokens_reach_the_server_verbatim() {
    let server = TestServer::start(|_| respond(200, "OK")).await;
    let collection = TempCollection::new();
    collection.collection();
    collection.request(
        "a.yml",
        "GET",
        "Number",
        &format!("{}/{{{{n}}}}", server.url),
        json!({}),
    );
    let data = collection.dataset(
        "rows.json",
        br#"[{"n":-0},{"n":1E2},{"n":2e3},{"n":1.20E-03}]"#,
    );
    let result = run(
        &collection.0,
        &ExecutionContext::default(),
        RunOptions {
            dataset: Some(data),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(result.passed, 4);
    assert_eq!(server.targets(), ["/-0", "/1E2", "/2e3", "/1.20E-03"]);
}

#[tokio::test]
async fn mixed_case_methods_require_explicit_retries() {
    let server = TestServer::start(|_| respond(200, "OK")).await;
    let collection = TempCollection::new();
    collection.collection();
    collection.request("a.yml","GeT","Custom",&server.url, json!({"runtime":{"assertions":[{"expression":"response.status","operator":"eq","value":"201"}]}}));
    for (retry_mutations, expected) in [(false, 1), (true, 3)] {
        server.clear();
        let result = run(
            &collection.0,
            &ExecutionContext::default(),
            RunOptions {
                retries: 2,
                retry_mutations,
                ..Default::default()
            },
        )
        .await;
        assert_eq!(result.results[0].attempts, expected);
        assert_eq!(server.requests().len(), expected);
        assert!(server.requests().iter().all(|r| r.method() == "GeT"));
    }
}

#[tokio::test]
async fn invalid_datasets_fail_before_any_request() {
    let server = TestServer::start(|_| respond(200, "OK")).await;
    let collection = TempCollection::new();
    collection.collection();
    collection.request(
        "01-request.yml",
        "GET",
        "Request",
        &format!("{}/request", server.url),
        json!({}),
    );
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("unsupported.txt", b"a\n1\n".to_vec()),
        ("empty.csv", Vec::new()),
        ("header-only.csv", b"a,b\n".to_vec()),
        ("duplicate-headers.csv", b"a,a\n1,2\n".to_vec()),
        ("bad-header.csv", b"bad name\nTOP_SECRET\n".to_vec()),
        ("row-mismatch.csv", b"a,b\n1\n".to_vec()),
        ("unclosed-quote.csv", b"a\n\"TOP_SECRET\n".to_vec()),
        ("after-quote.csv", b"a\n\"x\"TOP_SECRET\n".to_vec()),
        ("invalid-utf8.csv", vec![0xFF, 0xFE]),
        (
            "too-many-rows.csv",
            format!("a\n{}", "1\n".repeat(10_001)).into_bytes(),
        ),
        ("oversized.csv", vec![b'a'; 8 * 1024 * 1024 + 1]),
        ("bad-syntax.json", b"[{\"a\": 1".to_vec()),
        ("not-array.json", b"{\"a\": 1}".to_vec()),
        ("empty.json", b"[]".to_vec()),
        ("row-not-object.json", b"[1]".to_vec()),
        ("nested.json", b"[{\"a\": {\"b\": 1}}]".to_vec()),
        ("duplicate-keys.json", b"[{\"a\": 1, \"a\": 2}]".to_vec()),
        ("bad-key.json", b"[{\"bad name\": \"TOP_SECRET\"}]".to_vec()),
        (
            "too-many-rows.json",
            format!("[{}]", "{},".repeat(10_000) + "{}").into_bytes(),
        ),
    ];
    for (name, bytes) in cases {
        let path = collection.dataset(name, bytes);
        let error = run_result(
            &collection.0,
            None,
            &ExecutionContext::default(),
            RunOptions {
                dataset: Some(path),
                ..Default::default()
            },
            &CancellationToken::new(),
        )
        .await
        .err()
        .unwrap_or_else(|| panic!("{name} should fail"));
        assert!(
            !error.to_string().contains("TOP_SECRET"),
            "{name} leaked dataset content: {error}"
        );
    }
    let missing = collection.0.join("missing.csv");
    assert!(
        run_result(
            &collection.0,
            None,
            &ExecutionContext::default(),
            RunOptions {
                dataset: Some(missing),
                ..Default::default()
            },
            &CancellationToken::new(),
        )
        .await
        .is_err()
    );
    let valid = collection.dataset("valid.csv", "a\n1\n");
    let error = run_result(
        &collection.0,
        None,
        &ExecutionContext::default(),
        RunOptions {
            dataset: Some(valid),
            iterations: 2,
            ..Default::default()
        },
        &CancellationToken::new(),
    )
    .await
    .err()
    .unwrap();
    assert!(matches!(error, Error::Config { ref field, .. } if field == "iterations"));
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn environment_matrix_orders_results_and_validates_before_sending() {
    let server = TestServer::start(|_| respond(200, "OK")).await;
    let collection = TempCollection::new();
    collection.collection();
    collection.write(
        "environments/dev.yml",
        "name: dev\nvariables:\n  - name: stage\n    value: dev\n",
    );
    collection.write(
        "environments/qa.yml",
        "name: qa\nvariables:\n  - name: stage\n    value: qa\n",
    );
    collection.request(
        "01-request.yml",
        "GET",
        "Request",
        "{{baseUrl}}/{{stage}}",
        json!({}),
    );
    let context = ExecutionContext {
        overrides: BTreeMap::from([("baseUrl".into(), server.url.clone())]),
        secrets: BTreeMap::new(),
    };
    for environments in [
        vec!["missing".to_owned()],
        vec!["dev".to_owned(), "missing".to_owned()],
        vec!["dev".to_owned(), "dev".to_owned()],
        vec![String::new()],
        (0..33)
            .map(|index| format!("env{index}"))
            .collect::<Vec<_>>(),
    ] {
        let error = run_result(
            &collection.0,
            None,
            &context,
            RunOptions {
                environments,
                ..Default::default()
            },
            &CancellationToken::new(),
        )
        .await
        .err()
        .unwrap();
        assert!(matches!(error, Error::Config { .. }));
    }
    let error = run_result(
        &collection.0,
        None,
        &context,
        RunOptions {
            environments: vec!["dev".into()],
            ..Default::default()
        },
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(error.executed, 1);
    server.clear();
    assert!(
        run_result(
            &collection.0,
            Some("dev"),
            &context,
            RunOptions {
                environments: vec!["qa".into()],
                ..Default::default()
            },
            &CancellationToken::new(),
        )
        .await
        .is_err()
    );
    assert!(server.requests().is_empty());

    let result = run_result(
        &collection.0,
        None,
        &context,
        RunOptions {
            environments: vec!["dev".into(), "qa".into()],
            iterations: 2,
            ..Default::default()
        },
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(result.status, RunStatus::Passed);
    assert_eq!(result.iterations, 2);
    assert_eq!(result.planned, 4);
    assert_eq!(result.environments, vec!["dev", "qa"]);
    assert_eq!(
        result
            .results
            .iter()
            .map(|row| (
                row.iteration,
                row.environment.as_deref().unwrap(),
                row.path.as_str()
            ))
            .collect::<Vec<_>>(),
        vec![
            (1, "dev", "01-request.yml"),
            (1, "qa", "01-request.yml"),
            (2, "dev", "01-request.yml"),
            (2, "qa", "01-request.yml"),
        ]
    );
    assert_eq!(server.targets(), vec!["/dev", "/qa", "/dev", "/qa"]);
}

#[tokio::test]
async fn bundled_environment_matrix_uses_the_indexed_snapshot() {
    let server = TestServer::start(|_| respond(200, "OK")).await;
    let collection = TempCollection::new();
    let bundle = json!({
        "opencollection": "1.0.0",
        "bundled": true,
        "info": {"name": "Matrix bundle"},
        "config": {"environments": [
            {"name": "dev", "variables": [{"name": "stage", "value": "dev"}]},
            {"name": "qa", "variables": [{"name": "stage", "value": "qa"}]}
        ]},
        "items": [{
            "info": {"name": "One", "type": "http"},
            "http": {"method": "GET", "url": "{{baseUrl}}/{{stage}}"}
        }]
    });
    collection.write("opencollection.yml", bundle.to_string());
    let context = ExecutionContext {
        overrides: BTreeMap::from([("baseUrl".into(), server.url.clone())]),
        secrets: BTreeMap::new(),
    };
    let result = run(
        &collection.0,
        &context,
        RunOptions {
            environments: vec!["qa".into(), "dev".into()],
            ..Default::default()
        },
    )
    .await;
    assert_eq!(result.status, RunStatus::Passed);
    assert_eq!(result.environments, vec!["qa", "dev"]);
    assert_eq!(
        result
            .results
            .iter()
            .map(|row| row.environment.as_deref().unwrap())
            .collect::<Vec<_>>(),
        vec!["qa", "dev"]
    );
    assert_eq!(server.targets(), vec!["/qa", "/dev"]);
}

#[tokio::test]
async fn concurrency_is_bounded_and_results_keep_plan_order() {
    let server = TestServer::start(|request| {
        let delay = if request.target == "/slow" {
            Duration::from_millis(80)
        } else {
            Duration::from_millis(10)
        };
        Action::Respond {
            status: 200,
            body: "OK".into(),
            delay,
        }
    })
    .await;
    let collection = TempCollection::new();
    collection.collection();
    collection.request(
        "01-slow.yml",
        "GET",
        "Slow",
        &format!("{}/slow", server.url),
        json!({}),
    );
    collection.request(
        "02-fast.yml",
        "GET",
        "Fast",
        &format!("{}/fast", server.url),
        json!({}),
    );
    let result = run(
        &collection.0,
        &ExecutionContext::default(),
        RunOptions {
            iterations: 3,
            concurrency: 2,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(result.status, RunStatus::Passed);
    assert_eq!(result.concurrency, 2);
    assert_eq!(result.planned, 6);
    assert_eq!(result.executed, 6);
    assert_eq!(server.requests().len(), 6);
    assert_eq!(server.max_active(), 2);
    assert_eq!(
        result
            .results
            .iter()
            .map(|row| (row.iteration, row.path.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (1, "01-slow.yml"),
            (1, "02-fast.yml"),
            (2, "01-slow.yml"),
            (2, "02-fast.yml"),
            (3, "01-slow.yml"),
            (3, "02-fast.yml"),
        ]
    );
}

#[tokio::test]
async fn parallel_delay_spaces_dispatch_starts() {
    let server = TestServer::start(|_| respond(200, "OK")).await;
    let collection = TempCollection::new();
    collection.collection();
    collection.request(
        "01-request.yml",
        "GET",
        "Request",
        &format!("{}/request", server.url),
        json!({}),
    );
    let result = run(
        &collection.0,
        &ExecutionContext::default(),
        RunOptions {
            iterations: 3,
            concurrency: 2,
            delay_ms: 70,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(result.status, RunStatus::Passed);
    assert_eq!(result.executed, 3);
    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    let mut times = requests
        .iter()
        .map(|request| request.time)
        .collect::<Vec<_>>();
    times.sort();
    for pair in times.windows(2) {
        assert!(
            pair[1].duration_since(pair[0]) >= Duration::from_millis(55),
            "parallel dispatch delay was shorter: {:?}",
            pair[1].duration_since(pair[0])
        );
    }
}

#[tokio::test]
async fn parallel_fail_fast_stops_dispatching_remaining_tasks() {
    let server = TestServer::start(|request| {
        if request.target == "/fail" {
            respond(200, "FAIL")
        } else {
            Action::Respond {
                status: 200,
                body: "OK".into(),
                delay: Duration::from_millis(40),
            }
        }
    })
    .await;
    let collection = TempCollection::new();
    collection.collection();
    collection.write(
        "01-fail.yml",
        json!({
            "info": {"name": "Fail", "type": "http"},
            "http": {"method": "GET", "url": format!("{}/fail", server.url)},
            "runtime": {"assertions": [
                {"expression": "response.status", "operator": "eq", "value": "500"}
            ]}
        })
        .to_string(),
    );
    collection.request(
        "02-ok.yml",
        "GET",
        "Ok",
        &format!("{}/ok", server.url),
        json!({}),
    );
    let result = run(
        &collection.0,
        &ExecutionContext::default(),
        RunOptions {
            iterations: 3,
            concurrency: 2,
            fail_fast: true,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(result.status, RunStatus::Failed);
    assert_eq!(result.planned, 6);
    assert!(result.executed <= 2, "executed {}", result.executed);
    assert_eq!(result.failed, 1);
    assert_eq!(result.results[0].path, "01-fail.yml");
    if result.executed == 2 {
        assert_eq!(result.results[1].path, "02-ok.yml");
        assert_eq!(result.results[1].status, RunRequestStatus::Passed);
    }
    assert!(server.requests().len() <= 2);
}

#[tokio::test]
async fn parallel_cancellation_stops_in_flight_and_queued_tasks() {
    let server = TestServer::start(|_| Action::Hang).await;
    let collection = TempCollection::new();
    collection.collection();
    collection.request(
        "01-hang.yml",
        "GET",
        "Hang",
        &format!("{}/hang", server.url),
        json!({}),
    );
    let cancel = CancellationToken::new();
    let runner = {
        let cancel = cancel.clone();
        let root = collection.0.clone();
        tokio::spawn(async move {
            run_result(
                &root,
                None,
                &ExecutionContext::default(),
                RunOptions {
                    iterations: 6,
                    concurrency: 3,
                    ..Default::default()
                },
                &cancel,
            )
            .await
        })
    };
    let wait = Instant::now();
    while server.requests().len() < 3 {
        assert!(wait.elapsed() < Duration::from_secs(2));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_secs(2), runner)
        .await
        .expect("parallel cancellation must finish promptly")
        .unwrap()
        .unwrap();
    assert_eq!(result.status, RunStatus::Cancelled);
    assert_eq!(result.planned, 6);
    assert_eq!(result.executed, 3);
    assert!(
        result
            .results
            .iter()
            .all(|row| row.status == RunRequestStatus::Cancelled)
    );
    assert_eq!(server.requests().len(), 3);
    let wait = Instant::now();
    while server.active() > 0 {
        assert!(wait.elapsed() < Duration::from_secs(2));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn retries_checks_and_transport_but_not_mutations_or_scripts_by_default() {
    let attempts = Arc::new(Mutex::new(BTreeMap::<String, usize>::new()));
    let counter = attempts.clone();
    let server = TestServer::start(move |request| {
        let mut counts = counter.lock().unwrap();
        let count = counts.entry(request.target.clone()).or_insert(0);
        *count += 1;
        match request.target.as_str() {
            "/flaky" if *count <= 2 => respond(500, "NO"),
            "/flaky" => respond(200, "OK"),
            "/still-bad" => respond(500, "NO"),
            "/transport" if *count == 1 => Action::Close,
            "/transport" => respond(200, "OK"),
            "/mutation" => respond(200, "OK"),
            "/script" => respond(200, "OK"),
            _ => respond(404, "NO"),
        }
    })
    .await;
    let collection = TempCollection::new();
    collection.collection();
    collection.write(
        "01-flaky.yml",
        json!({
            "info": {"name": "Flaky", "type": "http"},
            "http": {"method": "GET", "url": format!("{}/flaky", server.url)},
            "runtime": {"assertions": [
                {"expression": "response.status", "operator": "eq", "value": "200"}
            ]}
        })
        .to_string(),
    );
    collection.write(
        "02-still-bad.yml",
        json!({
            "info": {"name": "Still bad", "type": "http"},
            "http": {"method": "GET", "url": format!("{}/still-bad", server.url)},
            "runtime": {"assertions": [
                {"expression": "response.status", "operator": "eq", "value": "200"}
            ]}
        })
        .to_string(),
    );
    collection.write(
        "03-transport.yml",
        json!({
            "info": {"name": "Transport", "type": "http"},
            "http": {"method": "GET", "url": format!("{}/transport", server.url)}
        })
        .to_string(),
    );
    collection.write(
        "04-mutation.yml",
        json!({
            "info": {"name": "Mutation", "type": "http"},
            "http": {"method": "POST", "url": format!("{}/mutation", server.url)},
            "runtime": {"assertions": [
                {"expression": "response.status", "operator": "eq", "value": "201"}
            ]}
        })
        .to_string(),
    );
    collection.write(
        "05-script.yml",
        json!({
            "info": {"name": "Script", "type": "http"},
            "http": {"method": "GET", "url": format!("{}/script", server.url)},
            "runtime": {
                "assertions": [
                    {"expression": "response.status", "operator": "eq", "value": "200"}
                ],
                "scripts": [{"type": "after-response", "code": "throw 0;"}]
            }
        })
        .to_string(),
    );

    let result = run(
        &collection.0,
        &ExecutionContext::default(),
        RunOptions {
            retries: 2,
            retry_delay_ms: 25,
            allow_scripts: true,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(result.status, RunStatus::Failed);
    assert_eq!(result.retries, 2);
    assert_eq!(result.retry_delay_ms, 25);
    assert_eq!(result.results[0].status, RunRequestStatus::Passed);
    assert_eq!(result.results[0].attempts, 3);
    assert_eq!(result.results[0].http_status, Some(200));
    assert_eq!(result.results[1].status, RunRequestStatus::Failed);
    assert_eq!(result.results[1].attempts, 3);
    assert_eq!(result.results[2].status, RunRequestStatus::Passed);
    assert_eq!(result.results[2].attempts, 2);
    assert_eq!(result.results[3].status, RunRequestStatus::Failed);
    assert_eq!(result.results[3].attempts, 1);
    assert_eq!(result.results[4].status, RunRequestStatus::Error);
    assert_eq!(result.results[4].attempts, 1);
    assert_eq!(result.results[4].http_status, Some(200));
    assert_eq!(result.results[4].assertions[0].status, "passed");
    assert!(result.results[4].error.is_some());
    let counts = attempts.lock().unwrap().clone();
    assert_eq!(counts.get("/flaky"), Some(&3));
    assert_eq!(counts.get("/still-bad"), Some(&3));
    assert_eq!(counts.get("/transport"), Some(&2));
    assert_eq!(counts.get("/mutation"), Some(&1));
    assert_eq!(counts.get("/script"), Some(&1));

    attempts.lock().unwrap().clear();
    server.clear();
    let mutation = TempCollection::new();
    mutation.collection();
    mutation.write(
        "01-mutation.yml",
        json!({
            "info": {"name": "Mutation", "type": "http"},
            "http": {"method": "POST", "url": format!("{}/mutation", server.url)},
            "runtime": {"assertions": [
                {"expression": "response.status", "operator": "eq", "value": "201"}
            ]}
        })
        .to_string(),
    );
    let allowed = run(
        &mutation.0,
        &ExecutionContext::default(),
        RunOptions {
            retries: 1,
            retry_mutations: true,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(allowed.results[0].status, RunRequestStatus::Failed);
    assert_eq!(allowed.results[0].attempts, 2);
    assert_eq!(server.requests().len(), 2);
}

#[tokio::test]
async fn cancellation_interrupts_a_retry_delay() {
    let server = TestServer::start(|_| respond(500, "NO")).await;
    let collection = TempCollection::new();
    collection.collection();
    collection.write(
        "01-fail.yml",
        json!({
            "info": {"name": "Fail", "type": "http"},
            "http": {"method": "GET", "url": format!("{}/fail", server.url)},
            "runtime": {"assertions": [
                {"expression": "response.status", "operator": "eq", "value": "200"}
            ]}
        })
        .to_string(),
    );
    let cancel = CancellationToken::new();
    let runner = {
        let cancel = cancel.clone();
        let root = collection.0.clone();
        tokio::spawn(async move {
            run_result(
                &root,
                None,
                &ExecutionContext::default(),
                RunOptions {
                    retries: 5,
                    retry_delay_ms: 5_000,
                    ..Default::default()
                },
                &cancel,
            )
            .await
        })
    };
    let wait = Instant::now();
    while server.requests().is_empty() {
        assert!(wait.elapsed() < Duration::from_secs(2));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(30)).await;
    cancel.cancel();
    let result = tokio::time::timeout(Duration::from_millis(500), runner)
        .await
        .expect("retry delay cancellation must be prompt")
        .unwrap()
        .unwrap();
    assert_eq!(result.status, RunStatus::Cancelled);
    assert_eq!(result.executed, 1);
    assert_eq!(result.results[0].status, RunRequestStatus::Cancelled);
    let row = &result.results[0];
    assert_eq!(row.attempts, 1);
    assert_eq!(row.http_status, Some(500));
    assert_eq!(row.body_bytes, Some(2));
    assert_eq!(row.assertions[0].status, "failed");
    assert_eq!(server.requests().len(), 1);
}

#[tokio::test]
async fn dataset_values_and_script_variables_stay_isolated_concurrently() {
    let secret = "runner-extended-secret";
    let server = TestServer::start(|_| Action::Respond {
        status: 200,
        body: secret_response().to_owned(),
        delay: Duration::from_millis(20),
    })
    .await;
    let collection = TempCollection::new();
    collection.collection();
    collection.write(
        "environments/test.yml",
        "name: test\nvariables:\n  - {name: token, secret: true, type: string}\n",
    );
    let request = json!({
        "info": {"name": "Isolated", "type": "http"},
        "http": {
            "method": "GET",
            "url": format!("{}/echo", server.url),
            "headers": [
                {"name": "Authorization", "value": "Bearer {{token}}"},
                {"name": "X-Row", "value": "{{row}}"}
            ]
        },
        "runtime": {
            "assertions": [
                {"expression": "response.status", "operator": "eq", "value": "200"}
            ],
            "scripts": [{
                "type": "before-request",
                "code": "if (api.variables.get('token') !== undefined) throw 0; if (api.variables.get('leak') !== undefined) throw 0; api.variables.set('row', api.variables.get('row') + '-s'); api.variables.set('leak', 'yes');"
            }]
        }
    });
    collection.write("01-isolated.yml", request.to_string());
    let original = std::fs::read_to_string(collection.0.join("01-isolated.yml")).unwrap();
    let data = collection.dataset(
        "rows.json",
        json!([{"row": "value-one"}, {"row": "value-two"}]).to_string(),
    );
    let context = ExecutionContext {
        overrides: BTreeMap::new(),
        secrets: BTreeMap::from([("token".into(), secret.into())]),
    };
    let result = run_result(
        &collection.0,
        Some("test"),
        &context,
        RunOptions {
            dataset: Some(data),
            concurrency: 2,
            allow_scripts: true,
            ..Default::default()
        },
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(result.status, RunStatus::Passed);
    assert_eq!(result.executed, 2);
    assert_eq!(result.results[0].iteration, 1);
    assert_eq!(result.results[1].iteration, 2);
    assert_eq!(result.results[0].environment.as_deref(), Some("test"));
    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    let mut rows = requests
        .iter()
        .map(|request| {
            (
                request.header("x-row").unwrap().to_owned(),
                request.header("authorization").unwrap().to_owned(),
            )
        })
        .collect::<Vec<_>>();
    rows.sort();
    assert_eq!(
        rows,
        vec![
            ("value-one-s".to_owned(), format!("Bearer {secret}")),
            ("value-two-s".to_owned(), format!("Bearer {secret}"))
        ]
    );
    let output = serde_json::to_string(&result).unwrap();
    for value in [secret, secret_response(), "value-one", "value-two"] {
        assert!(!output.contains(value), "private value leaked: {value}");
    }
    assert_eq!(
        std::fs::read_to_string(collection.0.join("01-isolated.yml")).unwrap(),
        original
    );
}

fn secret_response() -> &'static str {
    "runner-extended-secret"
}

#[tokio::test]
async fn extended_runner_limits_are_configuration_errors() {
    let server = TestServer::start(|_| respond(200, "OK")).await;
    let collection = TempCollection::new();
    collection.collection();
    collection.request(
        "01-request.yml",
        "GET",
        "Request",
        &format!("{}/request", server.url),
        json!({}),
    );
    for (options, field) in [
        (
            RunOptions {
                concurrency: 0,
                ..Default::default()
            },
            "concurrency",
        ),
        (
            RunOptions {
                concurrency: MAX_RUN_CONCURRENCY + 1,
                ..Default::default()
            },
            "concurrency",
        ),
        (
            RunOptions {
                retries: MAX_RUN_RETRIES + 1,
                ..Default::default()
            },
            "retries",
        ),
        (
            RunOptions {
                retry_delay_ms: MAX_RUN_DELAY_MS + 1,
                ..Default::default()
            },
            "retryDelayMs",
        ),
    ] {
        let error = run_result(
            &collection.0,
            None,
            &ExecutionContext::default(),
            options,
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
    assert!(server.requests().is_empty());
}
