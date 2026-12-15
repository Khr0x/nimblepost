use super::*;
use std::{
    collections::BTreeMap,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::Notify,
    task::JoinHandle,
};

#[derive(Clone)]
struct RunRequest {
    #[allow(dead_code)]
    method: String,
    target: String,
    headers: BTreeMap<String, String>,
}

impl RunRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

type Responder = dyn Fn(&RunRequest) -> (u16, Duration) + Send + Sync;

struct RunServerState {
    requests: Mutex<Vec<RunRequest>>,
    active: AtomicUsize,
    max_active: AtomicUsize,
    responder: Box<Responder>,
}

struct RunServer {
    url: String,
    state: Arc<RunServerState>,
    task: JoinHandle<()>,
}

impl Drop for RunServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl RunServer {
    async fn start(delay: Duration) -> Self {
        Self::start_with(move |_| (200, delay)).await
    }

    async fn start_with(
        responder: impl Fn(&RunRequest) -> (u16, Duration) + Send + Sync + 'static,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(RunServerState {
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
                    let request = RunRequest {
                        method,
                        target,
                        headers,
                    };
                    state.requests.lock().unwrap().push(request.clone());
                    let active = state.active.fetch_add(1, Ordering::SeqCst) + 1;
                    state.max_active.fetch_max(active, Ordering::SeqCst);
                    let (status, delay) = (state.responder)(&request);
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    state.active.fetch_sub(1, Ordering::SeqCst);
                    let _ = socket
                        .write_all(
                            format!(
                                "HTTP/1.1 {status} Test\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
                            )
                            .as_bytes(),
                        )
                        .await;
                });
            }
        });
        Self { url, state, task }
    }

    fn requests(&self) -> Vec<RunRequest> {
        self.state.requests.lock().unwrap().clone()
    }

    fn targets(&self) -> Vec<String> {
        self.requests().into_iter().map(|r| r.target).collect()
    }

    fn clear(&self) {
        self.state.requests.lock().unwrap().clear();
        self.state.max_active.store(0, Ordering::SeqCst);
    }

    fn max_active(&self) -> usize {
        self.state.max_active.load(Ordering::SeqCst)
    }
}

impl Session {
    async fn run_reviewed(
        &self,
        run_id: String,
        input: RunCollectionInput,
        on_progress: impl FnMut(RunProgress) + Send,
    ) -> Result<RunSummary, String> {
        let review = self.prepare_collection_run(input.clone()).await?;
        self.run_collection(run_id, review.plan_id, input, on_progress)
            .await
    }
}

fn run_input(root: &Path) -> RunCollectionInput {
    RunCollectionInput {
        root: root.to_path_buf(),
        folder: None,
        iterations: 1,
        dataset_id: None,
        environments: Vec::new(),
        secrets: BTreeMap::new(),
        delay_ms: 0,
        fail_fast: false,
        concurrency: 1,
        retries: 0,
        retry_delay_ms: 0,
        retry_mutations: false,
        allow_scripts: false,
        protected_environments: Vec::new(),
        approved_origins: BTreeMap::new(),
    }
}

fn write_request(root: &Path, relative: &str, value: serde_json::Value) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, value.to_string()).unwrap();
}

fn write_environment(root: &Path, name: &str, base: &str, extra: &str) {
    std::fs::create_dir_all(root.join("environments")).unwrap();
    std::fs::write(
        root.join(format!("environments/{name}.yml")),
        format!(
            "name: {name}\nvariables:\n  - name: baseUrl\n    value: {base}\n  - name: stage\n    value: {name}\n{extra}"
        ),
    )
    .unwrap();
}

async fn collection_session(directory: &tempfile::TempDir) -> (Session, PathBuf) {
    let session = Session::default();
    let root = PathBuf::from(
        session
            .create_collection(directory.path().into(), "API".into(), "api".into(), true)
            .await
            .unwrap()
            .root,
    );
    std::fs::write(
        root.join("opencollection.yml"),
        "opencollection: '1.0.0'\ninfo: {name: API}\n",
    )
    .unwrap();
    (session, root)
}

#[tokio::test]
async fn collection_run_matrix_and_folder_order_preserve_snapshots_and_store_result() {
    let server = RunServer::start(Duration::ZERO).await;
    let directory = tempfile::tempdir().unwrap();
    let (session, root) = collection_session(&directory).await;
    write_environment(&root, "dev", &server.url, "");
    write_environment(&root, "qa", &server.url, "");
    std::fs::write(root.join("rows.csv"), "row\nr1\nr2\n").unwrap();
    for (relative, name) in [
        ("01.yml", "One"),
        ("folder/02.yml", "Two"),
        ("folder/03.yml", "Three"),
    ] {
        write_request(
            &root,
            relative,
            serde_json::json!({
                "info": {"name": name, "type": "http"},
                "http": {"method": "GET", "url": format!("{{{{baseUrl}}}}/{{{{row}}}}/{{{{stage}}}}/{relative}")}
            }),
        );
    }
    let dataset = session
        .authorize_run_dataset(root.join("rows.csv"))
        .await
        .unwrap();
    let draft = session.read_request("01.yml").await.unwrap();
    assert!(draft.revision > 0);

    let mut input = run_input(&root);
    input.dataset_id = Some(dataset.id);
    input.environments = vec!["dev".into(), "qa".into()];
    let preview = session.prepare_collection_run(input.clone()).await.unwrap();
    assert_eq!(preview.plan.planned, 12);
    assert_eq!(preview.plan.iterations, 2);
    assert_eq!(preview.plan.environments, ["dev", "qa"]);
    assert_eq!(
        preview.plan.requests,
        ["01.yml", "folder/02.yml", "folder/03.yml"]
    );
    assert!(server.requests().is_empty());
    let summary = session
        .run_collection("run-matrix".into(), preview.plan_id, input, |_| {})
        .await
        .unwrap();
    assert_eq!(summary.status, RunStatus::Passed);
    assert_eq!(summary.planned, 12);
    assert_eq!(summary.executed, 12);
    assert_eq!(summary.passed, 12);
    assert_eq!(summary.failed, 0);
    assert_eq!(summary.errors, 0);
    assert_eq!(summary.environments, ["dev", "qa"]);
    assert_eq!(
        server.targets(),
        [
            "/r1/dev/01.yml",
            "/r1/dev/folder/02.yml",
            "/r1/dev/folder/03.yml",
            "/r1/qa/01.yml",
            "/r1/qa/folder/02.yml",
            "/r1/qa/folder/03.yml",
            "/r2/dev/01.yml",
            "/r2/dev/folder/02.yml",
            "/r2/dev/folder/03.yml",
            "/r2/qa/01.yml",
            "/r2/qa/folder/02.yml",
            "/r2/qa/folder/03.yml",
        ]
    );
    {
        let state = session.run_state.lock().unwrap();
        let retained = state.retained.get("run-matrix").unwrap();
        assert_eq!(retained.result.results.len(), 12);
        assert_eq!(retained.workspace_id, 1);
        assert_eq!(retained.root, root);
        assert_eq!(
            retained
                .result
                .results
                .iter()
                .map(|row| (
                    row.iteration,
                    row.environment.as_deref().unwrap(),
                    row.path.as_str()
                ))
                .collect::<Vec<_>>(),
            [
                (1, "dev", "01.yml"),
                (1, "dev", "folder/02.yml"),
                (1, "dev", "folder/03.yml"),
                (1, "qa", "01.yml"),
                (1, "qa", "folder/02.yml"),
                (1, "qa", "folder/03.yml"),
                (2, "dev", "01.yml"),
                (2, "dev", "folder/02.yml"),
                (2, "dev", "folder/03.yml"),
                (2, "qa", "01.yml"),
                (2, "qa", "folder/02.yml"),
                (2, "qa", "folder/03.yml"),
            ]
        );
    }
    assert!(
        session
            .inner
            .lock()
            .unwrap()
            .snapshots
            .contains_key(&draft.revision)
    );

    server.clear();
    let mut folder = run_input(&root);
    folder.folder = Some("folder".into());
    folder.dataset_id = Some(dataset.id);
    folder.environments = vec!["dev".into(), "qa".into()];
    let preview = session
        .prepare_collection_run(folder.clone())
        .await
        .unwrap();
    assert_eq!(preview.plan.planned, 8);
    assert_eq!(preview.plan.requests, ["folder/02.yml", "folder/03.yml"]);
    let summary = session
        .run_collection("run-folder".into(), preview.plan_id, folder, |_| {})
        .await
        .unwrap();
    assert_eq!(summary.planned, 8);
    assert_eq!(summary.executed, 8);
    assert_eq!(summary.passed, 8);
    assert_eq!(server.requests().len(), 8);
    assert_eq!(
        server.targets(),
        [
            "/r1/dev/folder/02.yml",
            "/r1/dev/folder/03.yml",
            "/r1/qa/folder/02.yml",
            "/r1/qa/folder/03.yml",
            "/r2/dev/folder/02.yml",
            "/r2/dev/folder/03.yml",
            "/r2/qa/folder/02.yml",
            "/r2/qa/folder/03.yml",
        ]
    );
}

#[tokio::test]
async fn bundled_collection_keeps_logical_order_and_validates_before_start() {
    let server = RunServer::start(Duration::ZERO).await;
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path().canonicalize().unwrap();
    let bundle = serde_json::json!({
        "opencollection": "1.0.0",
        "bundled": true,
        "info": {"name": "Bundled runner"},
        "config": {"environments": [
            {"name": "dev", "variables": [
                {"name": "baseUrl", "value": server.url},
                {"name": "stage", "value": "dev"}
            ]},
            {"name": "qa", "variables": [
                {"name": "baseUrl", "value": server.url},
                {"name": "stage", "value": "qa"}
            ]}
        ]},
        "items": [
            {
                "info": {"name": "First", "type": "http"},
                "http": {"method": "GET", "url": "{{baseUrl}}/first/{{row}}/{{stage}}"}
            },
            {
                "info": {"name": "Second", "type": "http"},
                "http": {"method": "GET", "url": "{{baseUrl}}/second/{{row}}/{{stage}}"}
            }
        ]
    });
    std::fs::write(root.join("opencollection.yml"), bundle.to_string()).unwrap();
    std::fs::write(root.join("rows.json"), r#"[{"row":"a"},{"row":"b"}]"#).unwrap();
    let session = Session::default();
    session.open(root.clone()).await.unwrap();
    let dataset = session
        .authorize_run_dataset(root.join("rows.json"))
        .await
        .unwrap();
    let mut input = run_input(&root);
    input.dataset_id = Some(dataset.id);
    input.environments = vec!["qa".into(), "dev".into()];
    let preview = session.prepare_collection_run(input.clone()).await.unwrap();
    assert_eq!(preview.plan.planned, 8);
    assert_eq!(preview.plan.requests, ["00001.yml", "00002.yml"]);
    let summary = session
        .run_collection("run-bundled".into(), preview.plan_id, input, |_| {})
        .await
        .unwrap();
    assert_eq!(summary.status, RunStatus::Passed);
    assert_eq!(summary.planned, 8);
    assert_eq!(summary.executed, 8);
    assert_eq!(server.requests().len(), 8);
    assert_eq!(
        server.targets(),
        [
            "/first/a/qa",
            "/second/a/qa",
            "/first/a/dev",
            "/second/a/dev",
            "/first/b/qa",
            "/second/b/qa",
            "/first/b/dev",
            "/second/b/dev",
        ]
    );
    let state = session.run_state.lock().unwrap();
    let retained = state.retained.get("run-bundled").unwrap();
    assert_eq!(
        retained
            .result
            .results
            .iter()
            .map(|row| (
                row.iteration,
                row.environment.as_deref().unwrap(),
                row.path.as_str()
            ))
            .collect::<Vec<_>>(),
        [
            (1, "qa", "00001.yml"),
            (1, "qa", "00002.yml"),
            (1, "dev", "00001.yml"),
            (1, "dev", "00002.yml"),
            (2, "qa", "00001.yml"),
            (2, "qa", "00002.yml"),
            (2, "dev", "00001.yml"),
            (2, "dev", "00002.yml"),
        ]
    );
    assert!(
        server
            .requests()
            .iter()
            .all(|request| !request.target.contains("{{"))
    );
}

#[tokio::test]
async fn invalid_inputs_dataset_authorization_and_desktop_task_limit_stop_before_traffic() {
    let server = RunServer::start(Duration::ZERO).await;
    let directory = tempfile::tempdir().unwrap();
    let (session, root) = collection_session(&directory).await;
    write_environment(&root, "dev", &server.url, "");
    write_request(
        &root,
        "01.yml",
        serde_json::json!({
            "info": {"name": "One", "type": "http"},
            "http": {"method": "GET", "url": "{{baseUrl}}/one"}
        }),
    );
    for bad in [root.join("missing.csv"), root.join("01.yml")] {
        assert!(session.authorize_run_dataset(bad).await.is_err());
    }
    let text = root.join("rows.txt");
    std::fs::write(&text, "row\na\n").unwrap();
    assert!(session.authorize_run_dataset(text).await.is_err());
    let invalid_csv = root.join("invalid.csv");
    std::fs::write(&invalid_csv, "a,b\n1\n").unwrap();
    let invalid = session.authorize_run_dataset(invalid_csv).await.unwrap();
    let valid_csv = root.join("rows.csv");
    std::fs::write(&valid_csv, "row\na\n").unwrap();
    let valid = session.authorize_run_dataset(valid_csv).await.unwrap();
    assert_ne!(invalid.id, valid.id);
    // A rejected selection does not remove the previously authorized dataset.
    assert!(
        session
            .authorize_run_dataset(root.join("rows.txt"))
            .await
            .is_err()
    );

    let mut bad_dataset = run_input(&root);
    bad_dataset.dataset_id = Some(invalid.id);
    let error = session
        .prepare_collection_run(bad_dataset.clone())
        .await
        .unwrap_err();
    assert!(error.contains("Dataset"));
    assert!(
        session
            .run_reviewed("bad-dataset".into(), bad_dataset, |_| {})
            .await
            .is_err()
    );
    let mut unknown_dataset = run_input(&root);
    unknown_dataset.dataset_id = Some(999_999);
    assert!(
        session
            .prepare_collection_run(unknown_dataset.clone())
            .await
            .unwrap_err()
            .contains("Choose the dataset")
    );
    assert!(
        session
            .run_reviewed("bad-id".into(), unknown_dataset, |_| {})
            .await
            .is_err()
    );
    let mut missing_environment = run_input(&root);
    missing_environment.environments = vec!["missing".into()];
    assert!(
        session
            .prepare_collection_run(missing_environment.clone())
            .await
            .is_err()
    );
    assert!(
        session
            .run_reviewed("bad-env".into(), missing_environment, |_| {})
            .await
            .is_err()
    );
    let mut missing_folder = run_input(&root);
    missing_folder.folder = Some("missing".into());
    assert!(
        session
            .prepare_collection_run(missing_folder.clone())
            .await
            .is_err()
    );
    assert!(
        session
            .run_reviewed("bad-folder".into(), missing_folder, |_| {})
            .await
            .is_err()
    );
    let cases: Vec<RunCollectionInput> = vec![
        RunCollectionInput {
            iterations: 0,
            ..run_input(&root)
        },
        RunCollectionInput {
            iterations: 10_001,
            ..run_input(&root)
        },
        RunCollectionInput {
            delay_ms: 3_600_001,
            ..run_input(&root)
        },
        RunCollectionInput {
            concurrency: 0,
            ..run_input(&root)
        },
        RunCollectionInput {
            concurrency: 33,
            ..run_input(&root)
        },
        RunCollectionInput {
            retries: 11,
            ..run_input(&root)
        },
        RunCollectionInput {
            environments: vec!["dev".into(), "dev".into()],
            ..run_input(&root)
        },
        RunCollectionInput {
            iterations: 2,
            dataset_id: Some(valid.id),
            ..run_input(&root)
        },
        RunCollectionInput {
            environments: vec!["missing".into()],
            ..run_input(&root)
        },
    ];
    for (index, case) in cases.into_iter().enumerate() {
        assert!(
            session
                .run_reviewed(format!("invalid-{index}"), case, |_| {})
                .await
                .is_err(),
            "case {index} should fail"
        );
    }
    assert!(server.requests().is_empty());

    // 32 environments * 10,000 rows * 1 request exceeds the Desktop limit.
    for index in 0..32 {
        write_environment(&root, &format!("env{index}"), &server.url, "");
    }
    let large = root.join("large.csv");
    let mut csv = String::from("row\n");
    for index in 0..10_000 {
        csv.push_str(&format!("value-{index}\n"));
    }
    std::fs::write(&large, csv).unwrap();
    let large = session.authorize_run_dataset(large).await.unwrap();
    let mut oversized = run_input(&root);
    oversized.dataset_id = Some(large.id);
    oversized.environments = (0..32).map(|index| format!("env{index}")).collect();
    let error = session
        .prepare_collection_run(oversized.clone())
        .await
        .unwrap_err();
    assert!(error.contains("too many tasks"));
    assert!(
        session
            .run_reviewed("too-large".into(), oversized.clone(), |_| {})
            .await
            .is_err()
    );
    // An unresolved protected origin must not be inspected for an oversized grid.
    oversized.protected_environments = oversized.environments.clone();
    write_post(&root, "01.yml", "http://{{missing_host}}/probe");
    let error = session.prepare_collection_run(oversized).await.unwrap_err();
    assert!(error.contains("too many tasks"));
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn progress_cancellation_retries_fail_fast_and_script_consent() {
    let server = RunServer::start(Duration::from_millis(60)).await;
    let directory = tempfile::tempdir().unwrap();
    let (session, root) = collection_session(&directory).await;
    let session = Arc::new(session);
    write_environment(&root, "dev", &server.url, "");
    for index in 1..=3 {
        write_request(
            &root,
            &format!("0{index}.yml"),
            serde_json::json!({
                "info": {"name": format!("Request {index}"), "type": "http"},
                "http": {"method": "GET", "url": format!("{{{{baseUrl}}}}/r{index}")}
            }),
        );
    }
    let progress = Arc::new(Mutex::new(Vec::new()));
    let notify = Arc::new(Notify::new());
    let seen = progress.clone();
    let signal = notify.clone();
    let mut input = run_input(&root);
    input.environments = vec!["dev".into()];
    let runner = {
        let session = session.clone();
        tokio::spawn(async move {
            session
                .run_reviewed("run-progress".into(), input, move |update| {
                    let reached = update.executed >= 1;
                    seen.lock().unwrap().push(update);
                    if reached {
                        signal.notify_waiters();
                    }
                })
                .await
        })
    };
    tokio::time::timeout(Duration::from_secs(2), notify.notified())
        .await
        .unwrap();
    assert!(!runner.is_finished());
    let summary = runner.await.unwrap().unwrap();
    assert_eq!(summary.status, RunStatus::Passed);
    let events = progress.lock().unwrap().clone();
    assert!(events.len() >= 2);
    assert!(
        events
            .iter()
            .any(|event| event.executed > 0 && event.executed < 3)
    );
    assert_eq!(events.last().unwrap().executed, 3);
    assert_eq!(events.last().unwrap().passed, 3);
    assert_eq!(server.max_active(), 1);

    // Cancellation during the pause after the first completed request.
    let directory = tempfile::tempdir().unwrap();
    let (session, root) = collection_session(&directory).await;
    let session = Arc::new(session);
    let pause_server = RunServer::start(Duration::ZERO).await;
    write_environment(&root, "dev", &pause_server.url, "");
    for index in 1..=3 {
        write_request(
            &root,
            &format!("0{index}.yml"),
            serde_json::json!({
                "info": {"name": format!("Request {index}"), "type": "http"},
                "http": {"method": "GET", "url": format!("{{{{baseUrl}}}}/r{index}")}
            }),
        );
    }
    let mut pause = run_input(&root);
    pause.environments = vec!["dev".into()];
    pause.delay_ms = 5_000;
    let runner = {
        let session = session.clone();
        tokio::spawn(async move {
            session
                .run_reviewed("run-pause-cancel".into(), pause, |_| {})
                .await
        })
    };
    let wait = Instant::now();
    while pause_server.requests().is_empty() {
        assert!(wait.elapsed() < Duration::from_secs(2));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(session.cancel_collection_run("run-pause-cancel", None));
    let summary = tokio::time::timeout(Duration::from_millis(500), runner)
        .await
        .expect("pause cancellation must be prompt")
        .unwrap()
        .unwrap();
    assert_eq!(summary.status, RunStatus::Cancelled);
    assert_eq!(summary.planned, 3);
    assert_eq!(summary.executed, 1);
    assert_eq!(summary.passed, 1);
    assert_eq!(pause_server.requests().len(), 1);
    let retained = session
        .run_state
        .lock()
        .unwrap()
        .retained
        .get("run-pause-cancel")
        .unwrap()
        .result
        .clone();
    assert_eq!(retained.results.len(), 1);
    assert_eq!(
        retained.results[0].status,
        nimblepost_core::RunRequestStatus::Passed
    );

    // Cancellation during a retry wait preserves the completed request metadata.
    let directory = tempfile::tempdir().unwrap();
    let (session, root) = collection_session(&directory).await;
    let session = Arc::new(session);
    let retry_server = RunServer::start(Duration::ZERO).await;
    write_environment(&root, "dev", &retry_server.url, "");
    write_request(
        &root,
        "01.yml",
        serde_json::json!({
            "info": {"name": "Retry", "type": "http"},
            "http": {"method": "GET", "url": "{{baseUrl}}/retry"},
            "runtime": {"assertions": [
                {"expression": "response.status", "operator": "eq", "value": "500"}
            ]}
        }),
    );
    let mut retry = run_input(&root);
    retry.environments = vec!["dev".into()];
    retry.retries = 3;
    retry.retry_delay_ms = 5_000;
    let runner = {
        let session = session.clone();
        tokio::spawn(async move {
            session
                .run_reviewed("run-retry-cancel".into(), retry, |_| {})
                .await
        })
    };
    let wait = Instant::now();
    while retry_server.requests().is_empty() {
        assert!(wait.elapsed() < Duration::from_secs(2));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    tokio::time::sleep(Duration::from_millis(40)).await;
    assert!(session.cancel_collection_run("run-retry-cancel", None));
    let summary = tokio::time::timeout(Duration::from_millis(500), runner)
        .await
        .expect("retry cancellation must be prompt")
        .unwrap()
        .unwrap();
    assert_eq!(summary.status, RunStatus::Cancelled);
    assert_eq!(summary.executed, 1);
    assert_eq!(retry_server.requests().len(), 1);
    let retained = session
        .run_state
        .lock()
        .unwrap()
        .retained
        .get("run-retry-cancel")
        .unwrap()
        .result
        .clone();
    assert_eq!(
        retained.results[0].status,
        nimblepost_core::RunRequestStatus::Cancelled
    );
    assert_eq!(retained.results[0].http_status, Some(200));
    assert_eq!(retained.results[0].assertions[0].status, "failed");

    // Parallel fail-fast keeps in-flight results and does not dispatch the rest.
    let directory = tempfile::tempdir().unwrap();
    let (session, root) = collection_session(&directory).await;
    let fast_server = RunServer::start_with(|request| {
        if request.target == "/fail" {
            (200, Duration::ZERO)
        } else {
            (200, Duration::from_millis(120))
        }
    })
    .await;
    write_environment(&root, "dev", &fast_server.url, "");
    write_request(
        &root,
        "01.yml",
        serde_json::json!({
            "info": {"name": "Fail", "type": "http"},
            "http": {"method": "GET", "url": "{{baseUrl}}/fail"},
            "runtime": {"assertions": [
                {"expression": "response.status", "operator": "eq", "value": "500"}
            ]}
        }),
    );
    write_request(
        &root,
        "02.yml",
        serde_json::json!({
            "info": {"name": "Slow", "type": "http"},
            "http": {"method": "GET", "url": "{{baseUrl}}/slow"}
        }),
    );
    write_request(
        &root,
        "03.yml",
        serde_json::json!({
            "info": {"name": "Queued", "type": "http"},
            "http": {"method": "GET", "url": "{{baseUrl}}/queued"}
        }),
    );
    let mut parallel = run_input(&root);
    parallel.environments = vec!["dev".into()];
    parallel.concurrency = 2;
    parallel.fail_fast = true;
    let summary = session
        .run_reviewed("run-fail-fast".into(), parallel, |_| {})
        .await
        .unwrap();
    assert_eq!(summary.status, RunStatus::Failed);
    assert_eq!(summary.planned, 3);
    assert_eq!(summary.failed, 1);
    assert_eq!(summary.errors, 0);
    assert_eq!(summary.executed, 2);
    assert_eq!(fast_server.requests().len(), 2);
    let retained = session
        .run_state
        .lock()
        .unwrap()
        .retained
        .get("run-fail-fast")
        .unwrap()
        .result
        .clone();
    assert_eq!(
        retained
            .results
            .iter()
            .map(|row| (row.path.as_str(), row.status))
            .collect::<Vec<_>>(),
        [
            ("01.yml", nimblepost_core::RunRequestStatus::Failed),
            ("02.yml", nimblepost_core::RunRequestStatus::Passed),
        ]
    );

    // Scripts require the explicit batch consent; Send behavior is unchanged.
    let directory = tempfile::tempdir().unwrap();
    let (session, root) = collection_session(&directory).await;
    let script_server = RunServer::start(Duration::ZERO).await;
    write_environment(&root, "dev", &script_server.url, "");
    write_request(
        &root,
        "01.yml",
        serde_json::json!({
            "info": {"name": "Script", "type": "http"},
            "http": {"method": "GET", "url": "{{baseUrl}}/{{marker}}"},
            "runtime": {
                "variables": [{"name": "marker", "value": "initial"}],
                "scripts": [{"type": "before-request", "code": "api.variables.set('marker', 'scripted');"}]
            }
        }),
    );
    let mut scripted = run_input(&root);
    scripted.environments = vec!["dev".into()];
    let summary = session
        .run_reviewed("run-no-scripts".into(), scripted.clone(), |_| {})
        .await
        .unwrap();
    assert_eq!(summary.status, RunStatus::Failed);
    assert_eq!(summary.errors, 1);
    assert!(script_server.requests().is_empty());
    scripted.allow_scripts = true;
    let summary = session
        .run_reviewed("run-scripts".into(), scripted, |_| {})
        .await
        .unwrap();
    assert_eq!(summary.status, RunStatus::Passed);
    assert_eq!(script_server.targets(), ["/scripted"]);

    // Non-safe methods are never retried without explicit permission.
    let directory = tempfile::tempdir().unwrap();
    let (session, root) = collection_session(&directory).await;
    let mutation_server = RunServer::start(Duration::ZERO).await;
    write_environment(&root, "dev", &mutation_server.url, "");
    write_request(
        &root,
        "01.yml",
        serde_json::json!({
            "info": {"name": "Mutation", "type": "http"},
            "http": {"method": "POST", "url": "{{baseUrl}}/create"},
            "runtime": {"assertions": [
                {"expression": "response.status", "operator": "eq", "value": "201"}
            ]}
        }),
    );
    let mut mutation = run_input(&root);
    mutation.environments = vec!["dev".into()];
    mutation.retries = 2;
    let summary = session
        .run_reviewed("run-mutation".into(), mutation.clone(), |_| {})
        .await
        .unwrap();
    assert_eq!(summary.failed, 1);
    assert_eq!(mutation_server.requests().len(), 1);
    let retained = session
        .run_state
        .lock()
        .unwrap()
        .retained
        .get("run-mutation")
        .unwrap()
        .result
        .clone();
    assert_eq!(retained.results[0].attempts, 1);
    mutation_server.clear();
    mutation.retry_mutations = true;
    let summary = session
        .run_reviewed("run-mutation-permitted".into(), mutation, |_| {})
        .await
        .unwrap();
    assert_eq!(summary.failed, 1);
    assert_eq!(mutation_server.requests().len(), 3);
    let retained = session
        .run_state
        .lock()
        .unwrap()
        .retained
        .get("run-mutation-permitted")
        .unwrap()
        .result
        .clone();
    assert_eq!(retained.results[0].attempts, 3);
}

#[tokio::test]
async fn protected_origins_environment_secrets_and_private_values_stay_out_of_artifacts() {
    let approved = RunServer::start(Duration::ZERO).await;
    let blocked = RunServer::start(Duration::ZERO).await;
    let directory = tempfile::tempdir().unwrap();
    let (session, root) = collection_session(&directory).await;
    let history_path = directory.path().join("history.json");
    session.init_history(history_path);
    write_environment(
        &root,
        "dev",
        &approved.url,
        "  - name: token\n    secret: true\n    type: string\n",
    );
    write_environment(
        &root,
        "qa",
        &approved.url,
        "  - name: token\n    secret: true\n    type: string\n",
    );
    std::fs::write(
        root.join("rows.json"),
        r#"[{"row":"private-row-alpha"},{"row":"private-row-beta"}]"#,
    )
    .unwrap();
    write_request(
        &root,
        "01.yml",
        serde_json::json!({
            "info": {"name": "Private", "type": "http"},
            "http": {
                "method": "GET",
                "url": "{{baseUrl}}/{{row}}/{{stage}}",
                "headers": [
                    {"name": "Authorization", "value": "Bearer {{token}}"},
                    {"name": "X-Row", "value": "{{row}}"}
                ]
            }
        }),
    );
    write_request(
        &root,
        "02.yml",
        serde_json::json!({
            "info": {"name": "Hook origin", "type": "http"},
            "http": {"method": "GET", "url": "{{baseUrl}}/hook"},
            "runtime": {
                "scripts": [{
                    "type": "before-request",
                    "code": format!("api.variables.set('baseUrl', '{}');", blocked.url)
                }]
            }
        }),
    );
    let dataset = session
        .authorize_run_dataset(root.join("rows.json"))
        .await
        .unwrap();
    let mut input = run_input(&root);
    input.dataset_id = Some(dataset.id);
    input.environments = vec!["dev".into(), "qa".into()];
    input.secrets = BTreeMap::from([
        (
            "dev".into(),
            BTreeMap::from([("token".into(), "synthetic-dev-secret".into())]),
        ),
        (
            "qa".into(),
            BTreeMap::from([("token".into(), "synthetic-qa-secret".into())]),
        ),
    ]);
    input.protected_environments = vec!["dev".into(), "qa".into()];

    let preview = session.prepare_collection_run(input.clone()).await.unwrap();
    assert_eq!(preview.plan.planned, 8);
    assert_eq!(
        preview.plan.origins.get("dev").unwrap(),
        &vec![approved.url.clone()]
    );
    assert_eq!(
        preview.plan.origins.get("qa").unwrap(),
        &vec![approved.url.clone()]
    );
    assert!(approved.requests().is_empty());

    let mut unapproved = input.clone();
    let error = session
        .run_reviewed("protected-missing".into(), unapproved.clone(), |_| {})
        .await
        .unwrap_err();
    assert!(error.contains("Approve every protected destination"));
    assert!(approved.requests().is_empty() && blocked.requests().is_empty());
    unapproved.approved_origins = BTreeMap::from([
        ("dev".into(), vec![blocked.url.clone()]),
        ("qa".into(), vec![approved.url.clone()]),
    ]);
    assert!(
        session
            .run_reviewed("protected-wrong".into(), unapproved, |_| {})
            .await
            .is_err()
    );
    assert!(approved.requests().is_empty() && blocked.requests().is_empty());

    let mut permitted = input;
    permitted.allow_scripts = true;
    permitted.approved_origins = BTreeMap::from([
        ("dev".into(), vec![approved.url.clone()]),
        ("qa".into(), vec![approved.url.clone()]),
    ]);
    let progress = Arc::new(Mutex::new(Vec::new()));
    let seen = progress.clone();
    let summary = session
        .run_reviewed("protected-run".into(), permitted, move |update| {
            seen.lock().unwrap().push(update);
        })
        .await
        .unwrap();
    // The hook changes the second request to blocked before every send; the
    // plain request runs normally with each environment's own secret.
    assert_eq!(summary.status, RunStatus::Failed);
    assert_eq!(summary.planned, 8);
    assert_eq!(summary.executed, 8);
    assert_eq!(summary.errors, 4);
    assert_eq!(summary.passed, 4);
    assert!(
        blocked.requests().is_empty(),
        "unapproved origin received traffic"
    );
    assert_eq!(approved.requests().len(), 4);
    for request in approved.requests() {
        let token = if request.target.ends_with("/dev") {
            "synthetic-dev-secret"
        } else {
            assert!(request.target.ends_with("/qa"), "{}", request.target);
            "synthetic-qa-secret"
        };
        assert_eq!(
            request.header("authorization"),
            Some(format!("Bearer {token}").as_str())
        );
        assert!(matches!(
            request.header("x-row"),
            Some("private-row-alpha" | "private-row-beta")
        ));
    }
    let retained = session
        .run_state
        .lock()
        .unwrap()
        .retained
        .get("protected-run")
        .unwrap()
        .result
        .clone();
    assert_eq!(
        retained
            .results
            .iter()
            .filter(|row| {
                row.environment.as_deref() == Some("dev")
                    && row.status == nimblepost_core::RunRequestStatus::Error
                    && row
                        .error
                        .as_deref()
                        .is_some_and(|message| message.contains("protected destination"))
            })
            .count(),
        2
    );
    assert_eq!(
        retained
            .results
            .iter()
            .filter(|row| {
                row.environment.as_deref() == Some("qa")
                    && row.status == nimblepost_core::RunRequestStatus::Error
                    && row
                        .error
                        .as_deref()
                        .is_some_and(|message| message.contains("protected destination"))
            })
            .count(),
        2
    );
    assert_eq!(
        retained
            .results
            .iter()
            .filter(|row| row.status == nimblepost_core::RunRequestStatus::Passed)
            .count(),
        4
    );
    let artifacts = [
        serde_json::to_string(&summary).unwrap(),
        serde_json::to_string(&retained).unwrap(),
        serde_json::to_string(&*progress.lock().unwrap()).unwrap(),
    ];
    for artifact in artifacts {
        for private in [
            "synthetic-dev-secret",
            "synthetic-qa-secret",
            "private-row-alpha",
            "private-row-beta",
        ] {
            assert!(
                !artifact.contains(private),
                "private value leaked: {private}"
            );
        }
    }
    assert!(session.history().entries.is_empty());
}

#[tokio::test]
async fn stale_ids_workspace_changes_and_retention_do_not_mix_runs() {
    let server = RunServer::start(Duration::from_millis(80)).await;
    let directory = tempfile::tempdir().unwrap();
    let (session, root) = collection_session(&directory).await;
    let session = Arc::new(session);
    write_environment(&root, "dev", &server.url, "");
    write_request(
        &root,
        "01.yml",
        serde_json::json!({
            "info": {"name": "One", "type": "http"},
            "http": {"method": "GET", "url": "{{baseUrl}}/one"}
        }),
    );
    let other = session.create_workspace("Other".into()).await.unwrap();
    let other_id = other.active_workspace_id;
    assert_eq!(
        session
            .select_workspace(1)
            .await
            .unwrap()
            .active_workspace_id,
        1
    );
    let mut input = run_input(&root);
    input.environments = vec!["dev".into()];
    let runner = {
        let session = session.clone();
        let input = input.clone();
        tokio::spawn(async move { session.run_reviewed("run-one".into(), input, |_| {}).await })
    };
    let wait = Instant::now();
    while server.requests().is_empty() {
        assert!(wait.elapsed() < Duration::from_secs(2));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    assert!(!session.cancel_collection_run("other-run", None));
    assert!(
        session
            .prepare_collection_run(input.clone())
            .await
            .unwrap_err()
            .contains("already running")
    );
    assert!(session.select_workspace(other_id).await.is_err());
    assert_eq!(
        session.read_workspace().await.err().unwrap(),
        "Another operation is running"
    );
    assert!(session.send(SendInput::default()).await.is_err());
    let summary = runner.await.unwrap().unwrap();
    assert_eq!(summary.status, RunStatus::Passed);
    assert_eq!(summary.executed, 1);
    assert!(
        session
            .run_reviewed("run-one".into(), input.clone(), |_| {})
            .await
            .is_err()
    );
    assert_eq!(server.requests().len(), 1);

    let runner = {
        let session = session.clone();
        let input = input.clone();
        tokio::spawn(async move { session.run_reviewed("run-two".into(), input, |_| {}).await })
    };
    let wait = Instant::now();
    while server.requests().len() < 2 {
        assert!(wait.elapsed() < Duration::from_secs(2));
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    // A late cancel for the previous run must not affect the new run.
    assert!(!session.cancel_collection_run("run-one", None));
    let summary = runner.await.unwrap().unwrap();
    assert_eq!(summary.status, RunStatus::Passed);
    assert_eq!(server.requests().len(), 2);

    let workspace = session.select_workspace(other_id).await.unwrap();
    assert_eq!(workspace.active_workspace_id, other_id);
    assert!(
        session
            .run_state
            .lock()
            .unwrap()
            .retained
            .contains_key("run-two")
    );

    // Bounded retention keeps only the latest eight results.
    let quick_server = RunServer::start(Duration::ZERO).await;
    let directory = tempfile::tempdir().unwrap();
    let (session, root) = collection_session(&directory).await;
    write_environment(&root, "dev", &quick_server.url, "");
    write_request(
        &root,
        "01.yml",
        serde_json::json!({
            "info": {"name": "Quick", "type": "http"},
            "http": {"method": "GET", "url": "{{baseUrl}}/quick"}
        }),
    );
    let mut quick = run_input(&root);
    quick.environments = vec!["dev".into()];
    for index in [9, 8, 7, 6, 5, 4, 3, 2, 1, 0] {
        session
            .run_reviewed(format!("quick-{index}"), quick.clone(), |_| {})
            .await
            .unwrap();
    }
    let state = session.run_state.lock().unwrap();
    assert_eq!(state.retained.len(), 8);
    assert!(!state.retained.contains_key("quick-9"));
    assert!(!state.retained.contains_key("quick-8"));
    assert!(state.retained.contains_key("quick-2"));
    assert!(state.retained.contains_key("quick-0"));
}

fn write_post(root: &Path, file: &str, url: &str) {
    write_request(
        root,
        file,
        serde_json::json!({
            "info":{"name":"Probe", "type":"http"},
            "http":{"method":"POST","url":url}
        }),
    );
}

#[tokio::test]
async fn cancel_during_preparation_keeps_a_zero_send_result_and_releases_session() {
    let server = RunServer::start(Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let (session, root) = collection_session(&dir).await;
    write_post(&root, "01.yml", &server.url);
    let input = run_input(&root);
    let preview = session.prepare_collection_run(input.clone()).await.unwrap();
    let run = session.run_collection("early".into(), preview.plan_id, input.clone(), |_| {});
    tokio::pin!(run);
    // Poll through registration, stopping at the first filesystem await.
    tokio::select! { biased;
        _ = &mut run => panic!("expected pending run"),
        _ = std::future::ready(()) => {}
    }
    assert!(session.operation.try_lock().is_err());
    assert!(!session.cancel_collection_run("other", None));
    assert!(!session.cancel_collection_run("early", Some(preview.plan_id + 1)));
    assert!(session.cancel_collection_run("early", Some(preview.plan_id)));
    let result = run.await.unwrap();
    assert_eq!(result.status, RunStatus::Cancelled);
    assert_eq!((result.planned, result.executed), (1, 0));
    assert!(server.requests().is_empty());
    assert!(
        session.run_state.lock().unwrap().retained["early"]
            .result
            .results
            .is_empty()
    );
    assert!(!session.cancel_collection_run("early", None));
    let plan = session.prepare_collection_run(input.clone()).await.unwrap();
    assert!(session.cancel_collection_run("before-ipc", Some(plan.plan_id)));
    let summary = session
        .run_collection("before-ipc".into(), plan.plan_id, input, |_| {})
        .await
        .unwrap();
    assert_eq!(summary.status, RunStatus::Cancelled);
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn reviewed_plan_is_required_and_changes_before_dispatch_send_nothing() {
    let server = RunServer::start(Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let (session, root) = collection_session(&dir).await;
    write_environment(&root, "local", &server.url, "");
    write_post(&root, "01.yml", "{{baseUrl}}/{{row}}");
    let rows = dir.path().join("data.csv");
    std::fs::write(&rows, "row\nfirst\n").unwrap();
    let mut input = run_input(&root);
    input.environments = vec!["local".into()];
    input.dataset_id = Some(
        session
            .authorize_run_dataset(rows.clone())
            .await
            .unwrap()
            .id,
    );
    assert!(
        session
            .run_collection("unknown".into(), 0, input.clone(), |_| {})
            .await
            .is_err()
    );
    for change in ["added", "edited", "rows", "environment", "settings"] {
        let preview = session.prepare_collection_run(input.clone()).await.unwrap();
        let mut next = input.clone();
        match change {
            "added" => write_post(&root, "02.yml", "{{baseUrl}}/added"),
            "edited" => write_post(&root, "02.yml", "{{baseUrl}}/edited"),
            "rows" => std::fs::write(&rows, "row\nsecond\n").unwrap(),
            "environment" => write_environment(
                &root,
                "local",
                &server.url,
                "  - name: extra\n    value: changed\n",
            ),
            "settings" => next.allow_scripts = true,
            _ => unreachable!(),
        }
        let error = session
            .run_collection(change.into(), preview.plan_id, next, |_| {})
            .await
            .unwrap_err();
        assert_eq!(error, REVIEW_AGAIN, "{change}");
        assert!(server.requests().is_empty());
    }
    let preview = session.prepare_collection_run(input.clone()).await.unwrap();
    let json = serde_json::to_value(&preview).unwrap();
    assert_eq!(json["planId"], preview.plan_id);
    assert_eq!(json["planned"], 2);
    assert!(!json.to_string().contains("second"));
    let summary = session
        .run_collection("confirmed".into(), preview.plan_id, input.clone(), |_| {})
        .await
        .unwrap();
    assert_eq!(summary.passed, 2);
    assert!(
        session
            .run_collection("replay".into(), preview.plan_id, input, |_| {})
            .await
            .is_err()
    );
    assert_eq!(server.targets(), ["/second", "/edited"]);
}

#[tokio::test]
async fn unprotected_missing_secret_or_row_prevents_partial_traffic() {
    let server = RunServer::start(Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let (session, root) = collection_session(&dir).await;
    write_environment(
        &root,
        "dev",
        &server.url,
        "  - name: token\n    secret: true\n    type: string\n",
    );
    write_post(&root, "01.yml", "{{baseUrl}}/initial");
    write_post(&root, "02.yml", "{{baseUrl}}/{{token}}");
    let mut input = run_input(&root);
    input.environments = vec!["dev".into()];
    let error = session
        .prepare_collection_run(input.clone())
        .await
        .unwrap_err();
    assert!(error.contains("token") && error.contains("02.yml"));
    let rows = dir.path().join("rows.json");
    std::fs::write(&rows, r#"[{"token":"private-marker"},{"other":"x"}]"#).unwrap();
    input.dataset_id = Some(session.authorize_run_dataset(rows).await.unwrap().id);
    let error = session
        .prepare_collection_run(input.clone())
        .await
        .unwrap_err();
    assert!(error.contains("token") && !error.contains("private-marker"));
    input.secrets.insert(
        "dev".into(),
        BTreeMap::from([("token".into(), "synthetic".into())]),
    );
    let plan = session.prepare_collection_run(input.clone()).await.unwrap();
    input.secrets.clear();
    let error = session
        .run_collection("missing".into(), plan.plan_id, input, |_| {})
        .await
        .unwrap_err();
    assert!(error.contains("token"));
    assert!(server.requests().is_empty());
}

#[tokio::test]
async fn dispatch_uses_the_checked_grid_and_rejects_replaced_requests() {
    let server = RunServer::start(Duration::ZERO).await;
    let dir = tempfile::tempdir().unwrap();
    let (session, root) = collection_session(&dir).await;
    write_post(&root, "01.yml", &server.url);
    let input = run_input(&root);
    let plan = session.prepare_collection_run(input.clone()).await.unwrap();
    let mut changed = false;
    let summary = session
        .run_collection("edit".into(), plan.plan_id, input, |_| {
            if !changed {
                changed = true;
                write_post(&root, "01.yml", &format!("{}/replaced", server.url));
                write_post(&root, "02.yml", &format!("{}/added", server.url));
            }
        })
        .await
        .unwrap();
    assert_eq!((summary.planned, summary.errors), (1, 1));
    assert!(server.requests().is_empty());
}
