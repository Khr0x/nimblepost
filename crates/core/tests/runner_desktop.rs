use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use nimblepost_core::{
    CancellationToken, Error, ExecutionContext, RunExecution, RunOptions, RunOriginPolicy,
    RunRequestStatus, RunStatus, preview_collection_run, run_collection_with_progress,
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
}

impl Recorded {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).map(String::as_str)
    }
}

struct TestServer {
    url: String,
    requests: Arc<Mutex<Vec<Recorded>>>,
    task: JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl TestServer {
    async fn start(delay: Duration) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let task_requests = requests.clone();
        let task_active = active.clone();
        let task_max_active = max_active.clone();
        let task = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let requests = task_requests.clone();
                let active = task_active.clone();
                let max_active = task_max_active.clone();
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
                    requests.lock().unwrap().push(Recorded {
                        method,
                        target,
                        headers,
                    });
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    max_active.fetch_max(now, Ordering::SeqCst);
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    active.fetch_sub(1, Ordering::SeqCst);
                    let _ = socket
                        .write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
                        )
                        .await;
                });
            }
        });
        Self {
            url,
            requests,
            task,
        }
    }

    fn requests(&self) -> Vec<Recorded> {
        self.requests.lock().unwrap().clone()
    }
}

struct Fixture(PathBuf, #[allow(dead_code)] tempfile::TempDir);

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        Self(root, directory)
    }

    fn write(&self, relative: &str, value: impl Into<String>) {
        let path = self.0.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, value.into()).unwrap();
    }

    fn collection(&self) {
        self.write(
            "opencollection.yml",
            "opencollection: '1.0.0'\ninfo: {name: Desktop runner fixture}\n",
        );
    }

    fn environment(&self, name: &str) {
        self.write(
            &format!("environments/{name}.yml"),
            format!("name: {name}\nvariables: []\n"),
        );
    }

    fn secret_environment(&self, name: &str) {
        self.write(
            &format!("environments/{name}.yml"),
            format!(
                "name: {name}\nvariables:\n  - name: token\n    secret: true\n    type: string\n"
            ),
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
        if let Some(extra) = extra.as_object() {
            for (key, value) in extra {
                document[key] = value.clone();
            }
        }
        self.write(relative, document.to_string());
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.0.join(relative)
    }
}

#[tokio::test]
async fn preview_validates_matrix_dataset_and_protected_origins_before_start() {
    let first = TestServer::start(Duration::ZERO).await;
    let second = TestServer::start(Duration::ZERO).await;
    let fixture = Fixture::new();
    fixture.collection();
    fixture.environment("dev");
    fixture.environment("qa");
    fixture.write("rows.csv", "baseUrl,row\n");
    std::fs::write(
        fixture.path("rows.csv"),
        format!("baseUrl,row\n{},one\n{},two\n", first.url, second.url),
    )
    .unwrap();
    fixture.request("01.yml", "GET", "One", "{{baseUrl}}/one", json!({}));
    fixture.request("folder/02.yml", "GET", "Two", "{{baseUrl}}/two", json!({}));
    fixture.request(
        "folder/03.yml",
        "GET",
        "Three",
        "{{baseUrl}}/three",
        json!({}),
    );
    let options = RunOptions {
        dataset: Some(fixture.path("rows.csv")),
        environments: vec!["dev".into(), "qa".into()],
        ..Default::default()
    };
    let contexts = BTreeMap::from([
        (
            "dev".into(),
            ExecutionContext {
                overrides: BTreeMap::new(),
                secrets: BTreeMap::from([("token".into(), "dev-secret".into())]),
            },
        ),
        (
            "qa".into(),
            ExecutionContext {
                overrides: BTreeMap::new(),
                secrets: BTreeMap::from([("token".into(), "qa-secret".into())]),
            },
        ),
    ]);
    let protected = BTreeSet::from(["dev".to_string()]);
    let base = ExecutionContext::default();
    let preview = preview_collection_run(&fixture.0, None, &base, &options, &contexts, &protected)
        .await
        .unwrap();
    assert_eq!(
        preview.requests,
        ["01.yml", "folder/02.yml", "folder/03.yml"]
    );
    assert_eq!(preview.iterations, 2);
    assert_eq!(preview.environments, ["dev", "qa"]);
    assert_eq!(preview.planned, 12);
    let origins = preview.origins.get("dev").unwrap();
    assert_eq!(
        origins.iter().cloned().collect::<BTreeSet<_>>(),
        BTreeSet::from([first.url.clone(), second.url.clone()])
    );
    assert!(!preview.origins.contains_key("qa"));

    let folder = preview_collection_run(
        &fixture.0,
        None,
        &base,
        &RunOptions {
            folder: Some("folder".into()),
            ..options.clone()
        },
        &contexts,
        &protected,
    )
    .await
    .unwrap();
    assert_eq!(folder.planned, 8);
    assert_eq!(folder.requests, ["folder/02.yml", "folder/03.yml"]);

    for invalid in [
        RunOptions {
            folder: Some("missing".into()),
            ..options.clone()
        },
        RunOptions {
            iterations: 0,
            dataset: None,
            ..options.clone()
        },
        RunOptions {
            iterations: 2,
            ..options.clone()
        },
        RunOptions {
            concurrency: 33,
            ..options.clone()
        },
        RunOptions {
            environments: vec!["missing".into()],
            dataset: None,
            ..Default::default()
        },
        RunOptions {
            environments: vec!["dev".into(), "dev".into()],
            dataset: None,
            ..Default::default()
        },
    ] {
        let error =
            preview_collection_run(&fixture.0, None, &base, &invalid, &contexts, &protected)
                .await
                .unwrap_err();
        assert!(matches!(error, Error::Config { .. }), "{error}");
    }
    let error = preview_collection_run(
        &fixture.0,
        None,
        &base,
        &options,
        &contexts,
        &BTreeSet::from(["missing".to_string()]),
    )
    .await
    .unwrap_err();
    assert!(matches!(error, Error::Config { field, .. } if field == "environments"));

    let bad_csv = fixture.path("bad.csv");
    std::fs::write(&bad_csv, "a,b\n1\n").unwrap();
    let error = preview_collection_run(
        &fixture.0,
        None,
        &base,
        &RunOptions {
            dataset: Some(bad_csv),
            ..Default::default()
        },
        &contexts,
        &BTreeSet::new(),
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("Dataset"));
    assert!(first.requests().is_empty());
    assert!(second.requests().is_empty());
}

#[tokio::test]
async fn controlled_run_uses_environment_contexts_isolates_rows_and_reports_progress() {
    let server = TestServer::start(Duration::from_millis(20)).await;
    let fixture = Fixture::new();
    fixture.collection();
    fixture.secret_environment("dev");
    fixture.secret_environment("qa");
    fixture.write(
        "rows.json",
        r#"[{"row":"private-row-one"},{"row":"private-row-two"}]"#,
    );
    fixture.request(
        "01.yml",
        "GET",
        "One",
        "{{baseUrl}}/one/{{row}}",
        json!({
            "http": {
                "method": "GET",
                "url": "{{baseUrl}}/one/{{row}}",
                "headers": [
                    {"name": "X-Token", "value": "{{token}}"},
                    {"name": "X-Row", "value": "{{row}}"}
                ]
            }
        }),
    );
    fixture.request(
        "02.yml",
        "POST",
        "Two",
        "{{baseUrl}}/two/{{row}}",
        json!({
            "http": {"method": "POST", "url": "{{baseUrl}}/two/{{row}}"}
        }),
    );
    let contexts = BTreeMap::from([
        (
            "dev".into(),
            ExecutionContext {
                overrides: BTreeMap::from([("baseUrl".into(), server.url.clone())]),
                secrets: BTreeMap::from([("token".into(), "dev-token-marker".into())]),
            },
        ),
        (
            "qa".into(),
            ExecutionContext {
                overrides: BTreeMap::from([("baseUrl".into(), server.url.clone())]),
                secrets: BTreeMap::from([("token".into(), "qa-token-marker".into())]),
            },
        ),
    ]);
    let progress = Arc::new(Mutex::new(Vec::new()));
    let seen = progress.clone();
    let result = run_collection_with_progress(
        &fixture.0,
        None,
        &ExecutionContext::default(),
        &RunOptions {
            dataset: Some(fixture.path("rows.json")),
            environments: vec!["dev".into(), "qa".into()],
            ..Default::default()
        },
        &CancellationToken::new(),
        &RunExecution {
            environment_contexts: contexts,
            origin_policy: RunOriginPolicy::default(),
        },
        move |update| seen.lock().unwrap().push(update),
    )
    .await
    .unwrap();
    assert_eq!(result.status, RunStatus::Passed);
    assert_eq!(result.planned, 8);
    assert_eq!(result.executed, 8);
    assert_eq!(result.passed, 8);
    assert_eq!(result.results.len(), 8);
    let order = result
        .results
        .iter()
        .map(|row| {
            (
                row.iteration,
                row.environment.as_deref().unwrap(),
                row.path.as_str(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(
        order,
        [
            (1, "dev", "01.yml"),
            (1, "dev", "02.yml"),
            (1, "qa", "01.yml"),
            (1, "qa", "02.yml"),
            (2, "dev", "01.yml"),
            (2, "dev", "02.yml"),
            (2, "qa", "01.yml"),
            (2, "qa", "02.yml"),
        ]
    );
    let requests = server.requests();
    assert_eq!(requests.len(), 8);
    assert_eq!(
        requests
            .iter()
            .map(|row| format!("{} {}", row.method, row.target))
            .collect::<Vec<_>>(),
        [
            "GET /one/private-row-one",
            "POST /two/private-row-one",
            "GET /one/private-row-one",
            "POST /two/private-row-one",
            "GET /one/private-row-two",
            "POST /two/private-row-two",
            "GET /one/private-row-two",
            "POST /two/private-row-two",
        ]
    );
    let tokens = requests
        .iter()
        .filter(|row| row.target.starts_with("/one/"))
        .map(|row| row.header("x-token").unwrap())
        .collect::<Vec<_>>();
    assert_eq!(
        tokens,
        [
            "dev-token-marker",
            "qa-token-marker",
            "dev-token-marker",
            "qa-token-marker"
        ]
    );
    let progress = progress.lock().unwrap().clone();
    assert!(progress.len() >= 3);
    assert_eq!(
        progress.first().unwrap(),
        &nimblepost_core::RunProgress {
            planned: 8,
            ..Default::default()
        }
    );
    assert!(
        progress
            .iter()
            .any(|update| update.executed > 0 && update.executed < 8)
    );
    let last = progress.last().unwrap();
    assert_eq!(last.planned, 8);
    assert_eq!(last.started, 8);
    assert_eq!(last.executed, 8);
    assert_eq!(last.passed, 8);
    assert_eq!(last.failed, 0);
    assert_eq!(last.errors, 0);
    let output = serde_json::to_string(&result).unwrap();
    for private in [
        "dev-token-marker",
        "qa-token-marker",
        "private-row-one",
        "private-row-two",
    ] {
        assert!(!output.contains(private), "leaked {private}");
    }
}

#[tokio::test]
async fn origin_policy_blocks_unapproved_rows_and_script_changes_before_traffic() {
    let approved = TestServer::start(Duration::ZERO).await;
    let blocked = TestServer::start(Duration::ZERO).await;
    let fixture = Fixture::new();
    fixture.collection();
    fixture.environment("prod");
    fixture.write(
        "rows.csv",
        format!("baseUrl\n{}\n{}\n", approved.url, blocked.url),
    );
    fixture.request("01.yml", "GET", "Rows", "{{baseUrl}}/rows", json!({}));
    let contexts = BTreeMap::from([(
        "prod".into(),
        ExecutionContext {
            overrides: BTreeMap::new(),
            secrets: BTreeMap::new(),
        },
    )]);
    let preview = preview_collection_run(
        &fixture.0,
        None,
        &ExecutionContext::default(),
        &RunOptions {
            dataset: Some(fixture.path("rows.csv")),
            environments: vec!["prod".into()],
            ..Default::default()
        },
        &contexts,
        &BTreeSet::from(["prod".to_string()]),
    )
    .await
    .unwrap();
    assert_eq!(
        preview
            .origins
            .get("prod")
            .unwrap()
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>(),
        BTreeSet::from([approved.url.clone(), blocked.url.clone()])
    );
    let mut policy = RunOriginPolicy::default();
    policy
        .approved_origins
        .insert("prod".into(), BTreeSet::from([approved.url.clone()]));
    let result = run_collection_with_progress(
        &fixture.0,
        None,
        &ExecutionContext::default(),
        &RunOptions {
            dataset: Some(fixture.path("rows.csv")),
            environments: vec!["prod".into()],
            ..Default::default()
        },
        &CancellationToken::new(),
        &RunExecution {
            environment_contexts: contexts,
            origin_policy: policy.clone(),
        },
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(result.status, RunStatus::Failed);
    assert_eq!(result.results[0].status, RunRequestStatus::Passed);
    assert_eq!(result.results[1].status, RunRequestStatus::Error);
    assert!(
        result.results[1]
            .error
            .as_deref()
            .unwrap()
            .contains("protected destination")
    );
    assert_eq!(approved.requests().len(), 1);
    assert!(blocked.requests().is_empty());

    let scripted = Fixture::new();
    scripted.collection();
    scripted.environment("prod");
    scripted.write(
        "environments/prod.yml",
        format!(
            "name: prod\nvariables:\n  - name: target\n    value: {}\n",
            approved.url
        ),
    );
    scripted.request(
        "01.yml",
        "GET",
        "Hook origin",
        "{{target}}/hook",
        json!({
            "runtime": {
                "scripts": [{
                    "type": "before-request",
                    "code": format!("api.variables.set('target', '{}');", blocked.url)
                }]
            }
        }),
    );
    let script_contexts = BTreeMap::from([(
        "prod".into(),
        ExecutionContext {
            overrides: BTreeMap::new(),
            secrets: BTreeMap::new(),
        },
    )]);
    let script_preview = preview_collection_run(
        &scripted.0,
        None,
        &ExecutionContext::default(),
        &RunOptions {
            environments: vec!["prod".into()],
            ..Default::default()
        },
        &script_contexts,
        &BTreeSet::from(["prod".to_string()]),
    )
    .await
    .unwrap();
    assert_eq!(
        script_preview.origins.get("prod").unwrap(),
        &vec![approved.url.clone()]
    );
    let result = run_collection_with_progress(
        &scripted.0,
        None,
        &ExecutionContext::default(),
        &RunOptions {
            environments: vec!["prod".into()],
            allow_scripts: true,
            ..Default::default()
        },
        &CancellationToken::new(),
        &RunExecution {
            environment_contexts: script_contexts,
            origin_policy: policy,
        },
        |_| {},
    )
    .await
    .unwrap();
    assert_eq!(result.status, RunStatus::Failed);
    assert_eq!(result.results[0].status, RunRequestStatus::Error);
    assert!(
        result.results[0]
            .error
            .as_deref()
            .unwrap()
            .contains("protected destination")
    );
    assert_eq!(approved.requests().len(), 1);
    assert!(blocked.requests().is_empty());
}
