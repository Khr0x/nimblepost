use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

use serde_json::{Value, json};
use tempfile::TempDir;

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_nimblepost"))
}

struct Fixture {
    root: PathBuf,
    _directory: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().canonicalize().unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(
            root.join("opencollection.yml"),
            "opencollection: '1.0.0'\ninfo: {name: Report CLI fixture}\n",
        )
        .unwrap();
        Self {
            root,
            _directory: directory,
        }
    }

    fn write(&self, relative: &str, value: impl Into<String>) {
        let path = self.root.join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, value.into()).unwrap();
    }

    fn request(
        &self,
        relative: &str,
        name: &str,
        url: &str,
        method: &str,
        assertion_value: Option<&str>,
    ) {
        let mut document = json!({
            "info": {"name": name, "type": "http"},
            "http": {"method": method, "url": url}
        });
        if let Some(value) = assertion_value {
            document["runtime"] = json!({
                "assertions": [
                    {"expression": "response.status", "operator": "eq", "value": value}
                ]
            });
        }
        self.write(relative, document.to_string());
    }

    fn path(&self, relative: &str) -> PathBuf {
        self.root.join(relative)
    }
}

#[derive(Clone)]
struct Recorded {
    headers: BTreeMap<String, String>,
}

impl Recorded {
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
    #[cfg(unix)]
    Hang,
}

type Responder = dyn Fn(&Recorded) -> Action + Send + Sync;

struct State {
    requests: Mutex<Vec<Recorded>>,
    responder: Box<Responder>,
}

struct Server {
    url: String,
    state: Arc<State>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Server {
    fn start(responder: impl Fn(&Recorded) -> Action + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(State {
            requests: Mutex::new(Vec::new()),
            responder: Box::new(responder),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let thread_state = state.clone();
        let thread_stop = stop.clone();
        let thread = thread::spawn(move || {
            while !thread_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((socket, _)) => {
                        let state = thread_state.clone();
                        thread::spawn(move || handle(socket, state));
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            url,
            state,
            stop,
            thread: Some(thread),
        }
    }

    fn requests(&self) -> Vec<Recorded> {
        self.state.requests.lock().unwrap().clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn handle(mut socket: TcpStream, state: Arc<State>) {
    let _ = socket.set_nonblocking(false);
    let _ = socket.set_read_timeout(Some(Duration::from_secs(5)));
    let mut request = Vec::new();
    let mut buffer = [0u8; 1024];
    loop {
        let Ok(count) = socket.read(&mut buffer) else {
            return;
        };
        if count == 0 {
            return;
        }
        request.extend_from_slice(&buffer[..count]);
        if request.windows(4).any(|part| part == b"\r\n\r\n") {
            break;
        }
    }
    let text = String::from_utf8_lossy(&request);
    let mut lines = text.lines();
    let mut request_line = lines.next().unwrap_or("").split_whitespace();
    let _method = request_line.next().unwrap_or("");
    let _target = request_line.next().unwrap_or("");
    let mut headers = BTreeMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let record = Recorded { headers };
    state.requests.lock().unwrap().push(record.clone());
    match (state.responder)(&record) {
        Action::Respond {
            status,
            body,
            delay,
        } => {
            if !delay.is_zero() {
                thread::sleep(delay);
            }
            let response = format!(
                "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = socket.write_all(response.as_bytes());
        }
        #[cfg(unix)]
        Action::Hang => {
            let mut ignored = [0u8; 1];
            let _ = socket.read(&mut ignored);
        }
    }
}

fn ok(status: u16, body: &str) -> Action {
    Action::Respond {
        status,
        body: body.into(),
        delay: Duration::ZERO,
    }
}

fn run_json(command: &mut Command) -> (i32, Value, String) {
    let output = command.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    let value: Value = serde_json::from_str(&stdout)
        .unwrap_or_else(|error| panic!("stdout is not JSON ({error}): {stdout}\nstderr: {stderr}"));
    (output.status.code().unwrap(), value, stderr)
}

#[test]
fn reports_cover_pass_fail_error_escaping_and_exit_codes() {
    let server = Server::start(|_| ok(200, "{}"));
    let fixture = Fixture::new();
    fixture.write(
        "environments/qa.yml",
        "name: qa\nvariables:\n  - name: stage\n    value: qa\n",
    );
    fixture.request(
        "01-pass.yml",
        "Pass <ok> & \"quoted\" 'single'",
        &format!("{}/ok", server.url),
        "GET",
        Some("200"),
    );
    fixture.request(
        "02-fail.yml",
        "Fail <script>alert(\"x\")</script> & 'quoted'",
        &format!("{}/fail", server.url),
        "POST",
        Some("500"),
    );
    fixture.request(
        "03-error.yml",
        "Error <b>name</b>",
        &format!("{}/{{{{missing}}}}", server.url),
        "GET",
        None,
    );
    let json_path = fixture.path("result.json");
    let junit_path = fixture.path("junit.xml");
    let html_path = fixture.path("report.html");
    let (code, stdout, stderr) = run_json(
        cli()
            .args(["run-collection"])
            .arg(&fixture.root)
            .args(["--env", "qa", "--report"])
            .arg(format!("json:{}", json_path.display()))
            .arg("--report")
            .arg(format!("junit:{}", junit_path.display()))
            .arg("--report")
            .arg(format!("HTML:{}", html_path.display())),
    );
    assert_eq!(code, 1, "{stderr}");
    assert_eq!(stdout["status"], "failed");
    assert_eq!(stdout["planned"], 3);
    assert_eq!(stdout["executed"], 3);
    assert_eq!(stdout["passed"], 1);
    assert_eq!(stdout["failed"], 1);
    assert_eq!(stdout["errors"], 1);
    assert_eq!(stdout["environments"], json!(["qa"]));

    let json_report: Value =
        serde_json::from_str(&std::fs::read_to_string(&json_path).unwrap()).unwrap();
    assert_eq!(json_report, stdout);
    let junit = std::fs::read_to_string(&junit_path).unwrap();
    assert!(junit.starts_with("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n"));
    assert!(junit.contains(
        "<testsuites name=\"NimblePost\" tests=\"3\" failures=\"1\" errors=\"1\" skipped=\"0\""
    ));
    assert!(junit.contains(
        "Pass &lt;ok&gt; &amp; &quot;quoted&quot; &apos;single&apos; · iteration 1 · environment qa"
    ));
    assert!(junit.contains(
        "Fail &lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt; &amp; &apos;quoted&apos;"
    ));
    assert!(junit.contains("Error &lt;b&gt;name&lt;/b&gt;"));
    assert!(junit.contains("<failure type=\"AssertionFailure\""));
    assert!(junit.contains("<error type=\"ExecutionError\""));
    assert!(junit.contains("Condition did not match"));
    assert!(!junit.contains("<script>"));
    let html = std::fs::read_to_string(&html_path).unwrap();
    assert!(html.starts_with("<!doctype html>\n"));
    assert!(html.contains("default-src 'none'; style-src 'unsafe-inline'"));
    assert!(html.contains("Status: failed"));
    assert!(html.contains("Pass &lt;ok&gt; &amp; &quot;quoted&quot; &#39;single&#39;"));
    assert!(
        html.contains(
            "Fail &lt;script&gt;alert(&quot;x&quot;)&lt;/script&gt; &amp; &#39;quoted&#39;"
        )
    );
    assert!(html.contains("Error &lt;b&gt;name&lt;/b&gt;"));
    assert!(html.contains("01-pass.yml"));
    assert!(html.contains("Condition did not match"));
    assert!(!html.contains("<script"));
    assert!(!html.contains("<b>name</b>"));

    let checks = Fixture::new();
    checks.request(
        "01-fail.yml",
        "Check failed",
        &format!("{}/fail", server.url),
        "GET",
        Some("500"),
    );
    let failure_report = checks.path("failure.json");
    let (code, result, stderr) = run_json(
        cli()
            .args(["run-collection"])
            .arg(&checks.root)
            .arg("--report")
            .arg(format!("json:{}", failure_report.display())),
    );
    assert_eq!(code, 3, "{stderr}");
    assert_eq!(result["status"], "failed");
    assert_eq!(result["failed"], 1);
    assert_eq!(result["errors"], 0);
    let report: Value =
        serde_json::from_str(&std::fs::read_to_string(&failure_report).unwrap()).unwrap();
    assert_eq!(report, result);

    let passing = Fixture::new();
    passing.request(
        "01-ok.yml",
        "Check passed",
        &format!("{}/ok", server.url),
        "GET",
        Some("200"),
    );
    for arguments in [
        vec!["--report".to_owned(), "xml:out.xml".to_owned()],
        vec!["--report".to_owned(), "junit:".to_owned()],
        vec!["--report".to_owned(), "json".to_owned()],
        vec![
            "--report".to_owned(),
            format!("json:{}", passing.path("same.out").display()),
            "--report".to_owned(),
            format!("html:{}", passing.path("same.out").display()),
        ],
    ] {
        let output = cli()
            .args(["run-collection"])
            .arg(&passing.root)
            .args(&arguments)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2), "{arguments:?}");
        assert!(output.stdout.is_empty(), "{arguments:?}");
        assert!(!passing.path("same.out").exists());
    }

    let missing_parent = passing.path("missing/report.json");
    let valid_html = passing.path("still-written.html");
    let (code, result, stderr) = run_json(
        cli()
            .args(["run-collection"])
            .arg(&passing.root)
            .arg("--report")
            .arg(format!("html:{}", valid_html.display()))
            .arg("--report")
            .arg(format!("json:{}", missing_parent.display())),
    );
    assert_eq!(code, 1);
    assert_eq!(result["status"], "passed");
    assert!(stderr.contains("Could not write json report"));
    assert!(valid_html.exists());
    assert!(!missing_parent.exists());
}

#[test]
fn reports_exclude_runtime_secret_and_dataset_values() {
    let server = Server::start(|_| ok(200, "{}"));
    let fixture = Fixture::new();
    fixture.write(
        "environments/ci.yml",
        "name: ci\nvariables:\n  - name: token\n    secret: true\n    type: string\n",
    );
    fixture.write(
        "01-secret.yml",
        json!({
            "info": {"name": "Secret check", "type": "http"},
            "http": {
                "method": "GET",
                "url": format!("{}/secret", server.url),
                "headers": [
                    {"name": "Authorization", "value": "Bearer {{token}}"},
                    {"name": "X-Row", "value": "{{row}}"}
                ]
            },
            "runtime": {
                "assertions": [
                    {"expression": "response.status", "operator": "eq", "value": "200"}
                ]
            }
        })
        .to_string(),
    );
    let secret = "np026-runtime-token-9f3a7c";
    let dataset_value = "np026-dataset-value-5d1e2b";
    fixture.write("rows.csv", format!("row\n{dataset_value}\n"));
    let json_path = fixture.path("secret.json");
    let junit_path = fixture.path("secret.xml");
    let html_path = fixture.path("secret.html");
    let mut command = cli();
    command
        .args(["run-collection"])
        .arg(&fixture.root)
        .args([
            "--env",
            "ci",
            "--data",
            &fixture.path("rows.csv").to_string_lossy(),
            "--secret-env",
            "token=NIMBLEPOST_NP026_REPORT_TOKEN",
            "--report",
        ])
        .arg(format!("json:{}", json_path.display()))
        .arg("--report")
        .arg(format!("junit:{}", junit_path.display()))
        .arg("--report")
        .arg(format!("html:{}", html_path.display()))
        .env("NIMBLEPOST_NP026_REPORT_TOKEN", secret);
    let output = command.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert_eq!(output.status.code(), Some(0), "{stderr}");
    let result: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(result["status"], "passed");
    assert_eq!(result["results"][0]["path"], "01-secret.yml");
    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(
        requests[0].header("authorization"),
        Some(format!("Bearer {secret}").as_str())
    );
    assert_eq!(requests[0].header("x-row"), Some(dataset_value));

    let artifacts = [
        ("stdout", stdout),
        ("stderr", stderr),
        ("json report", std::fs::read_to_string(&json_path).unwrap()),
        (
            "junit report",
            std::fs::read_to_string(&junit_path).unwrap(),
        ),
        ("html report", std::fs::read_to_string(&html_path).unwrap()),
    ];
    for (label, content) in artifacts {
        assert!(!content.contains(secret), "{label} leaked runtime secret");
        assert!(
            !content.contains(dataset_value),
            "{label} leaked dataset value"
        );
    }
    let json_report: Value =
        serde_json::from_str(&std::fs::read_to_string(&json_path).unwrap()).unwrap();
    assert_eq!(json_report, result);
    assert!(
        std::fs::read_to_string(&junit_path)
            .unwrap()
            .contains("Secret check")
    );
    assert!(
        std::fs::read_to_string(&html_path)
            .unwrap()
            .contains("Secret check")
    );
}

#[test]
fn reports_run_without_display_variables_and_when_cancelled() {
    let server = Server::start(|_| ok(200, "{}"));
    let fixture = Fixture::new();
    fixture.request(
        "01-ok.yml",
        "Headless check",
        &format!("{}/ok", server.url),
        "GET",
        Some("200"),
    );
    let json_path = fixture.path("headless.json");
    let junit_path = fixture.path("headless.xml");
    let html_path = fixture.path("headless.html");
    let output = cli()
        .args(["run-collection"])
        .arg(&fixture.root)
        .arg("--report")
        .arg(format!("json:{}", json_path.display()))
        .arg("--report")
        .arg(format!("junit:{}", junit_path.display()))
        .arg("--report")
        .arg(format!("html:{}", html_path.display()))
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .env_remove("XDG_RUNTIME_DIR")
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["status"], "passed");
    assert_eq!(
        serde_json::from_str::<Value>(&std::fs::read_to_string(&json_path).unwrap()).unwrap(),
        result
    );
    assert!(
        std::fs::read_to_string(&junit_path)
            .unwrap()
            .contains("<testcase ")
    );
    assert!(
        std::fs::read_to_string(&html_path)
            .unwrap()
            .contains("Headless check")
    );

    #[cfg(unix)]
    {
        use std::{process::Stdio, time::Instant};
        let hanging = Server::start(|_| Action::Hang);
        let cancelled = Fixture::new();
        cancelled.request(
            "01-hang.yml",
            "Hanging check",
            &format!("{}/hang", hanging.url),
            "GET",
            None,
        );
        let cancel_json = cancelled.path("cancel.json");
        let cancel_junit = cancelled.path("cancel.xml");
        let cancel_html = cancelled.path("cancel.html");
        let mut child = cli()
            .args(["run-collection"])
            .arg(&cancelled.root)
            .arg("--report")
            .arg(format!("json:{}", cancel_json.display()))
            .arg("--report")
            .arg(format!("junit:{}", cancel_junit.display()))
            .arg("--report")
            .arg(format!("html:{}", cancel_html.display()))
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let wait = Instant::now();
        while hanging.requests().is_empty() {
            assert!(wait.elapsed() < Duration::from_secs(3));
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            Command::new("kill")
                .args(["-INT", &child.id().to_string()])
                .status()
                .unwrap()
                .success()
        );
        let start = Instant::now();
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if start.elapsed() > Duration::from_secs(3) {
                child.kill().unwrap();
                panic!("CLI did not cancel the run");
            }
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(status.code(), Some(130));
        let mut stdout = String::new();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut stdout)
            .unwrap();
        let result: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(result["status"], "cancelled");
        let report: Value =
            serde_json::from_str(&std::fs::read_to_string(&cancel_json).unwrap()).unwrap();
        assert_eq!(report, result);
        assert!(
            std::fs::read_to_string(&cancel_junit)
                .unwrap()
                .contains("<skipped message=\"Run cancelled\"/>")
        );
        assert!(
            std::fs::read_to_string(&cancel_html)
                .unwrap()
                .contains("Status: cancelled")
        );
    }
}

fn assert_rejected_before_send(fixture: &Fixture, server: &Server, args: &[&str]) {
    let output = cli()
        .current_dir(&fixture.root)
        .args(["run-collection", "."])
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{args:?}");
    assert!(output.stdout.is_empty());
    assert!(server.requests().is_empty());
}

#[test]
fn report_aliases_are_rejected_before_a_post() {
    let server = Server::start(|_| ok(200, "{}"));
    let fixture = Fixture::new();
    fixture.request("send.yml", "Post", &server.url, "POST", None);
    std::fs::create_dir(fixture.path("sub")).unwrap();
    for alias in [
        "./out".to_owned(),
        "sub/../out".into(),
        fixture.path("out").display().to_string(),
        #[cfg(any(windows, target_os = "macos"))]
        "OUT".into(),
    ] {
        assert_rejected_before_send(
            &fixture,
            &server,
            &["--report", "json:out", "--report", &format!("html:{alias}")],
        );
        assert!(!fixture.path("out").exists());
    }
    fixture.write("out", "previous");
    std::fs::hard_link(fixture.path("out"), fixture.path("other")).unwrap();
    assert_rejected_before_send(
        &fixture,
        &server,
        &["--report", "json:out", "--report", "html:other"],
    );
    assert_eq!(
        std::fs::read_to_string(fixture.path("out")).unwrap(),
        "previous"
    );
}

#[test]
fn report_destinations_preserve_dataset_and_collection_inputs() {
    let server = Server::start(|_| ok(200, "{}"));
    let fixture = Fixture::new();
    fixture.request("send.yml", "Post", &server.url, "POST", None);
    fixture.write("rows.json", r#"[{"row":"original"}]"#);
    std::fs::hard_link(fixture.path("rows.json"), fixture.path("alias")).unwrap();
    for name in ["rows.json", "alias", "send.yml", "opencollection.yml"] {
        let original = std::fs::read(fixture.path(name)).unwrap();
        assert_rejected_before_send(
            &fixture,
            &server,
            &["--data", "./rows.json", "--report", &format!("json:{name}")],
        );
        assert_eq!(std::fs::read(fixture.path(name)).unwrap(), original);
    }
}

#[cfg(unix)]
#[test]
fn report_symlinks_and_special_files_are_invalid() {
    let server = Server::start(|_| ok(200, "{}"));
    let fixture = Fixture::new();
    fixture.request("send.yml", "Post", &server.url, "POST", None);
    let before = std::fs::read(fixture.path("send.yml")).unwrap();
    std::os::unix::fs::symlink("send.yml", fixture.path("link")).unwrap();
    for name in ["link", "/dev/stdout", "/dev/null"] {
        assert_rejected_before_send(&fixture, &server, &["--report", &format!("html:{name}")]);
    }
    assert_eq!(std::fs::read(fixture.path("send.yml")).unwrap(), before);
}

#[test]
fn repeated_formats_replace_reports_and_continue_after_write_errors() {
    let server = Server::start(|_| ok(200, "{}"));
    let fixture = Fixture::new();
    fixture.request("send.yml", "Post", &server.url, "POST", None);
    fixture.write("first.html", "old report");
    std::fs::hard_link(fixture.path("first.html"), fixture.path("old")).unwrap();
    let (code, stdout, stderr) = run_json(cli().current_dir(&fixture.root).args([
        "run-collection",
        ".",
        "--report",
        "html:first.html",
        "--report",
        "json:missing/out",
        "--report",
        "html:last.html",
        "--report",
        "json:result.json",
    ]));
    assert_eq!(code, 1);
    assert!(stderr.contains("Could not write json report"));
    assert_eq!(
        std::fs::read_to_string(fixture.path("old")).unwrap(),
        "old report"
    );
    assert_eq!(
        std::fs::read(fixture.path("first.html")).unwrap(),
        std::fs::read(fixture.path("last.html")).unwrap()
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&std::fs::read(fixture.path("result.json")).unwrap())
            .unwrap(),
        stdout
    );
}

#[cfg(unix)]
#[test]
fn a_link_created_during_execution_cannot_redirect_publication() {
    let fixture = Fixture::new();
    let request = fixture.path("send.yml");
    let report = fixture.path("out");
    let server = Server::start(move |_| {
        std::os::unix::fs::symlink("send.yml", &report).unwrap();
        ok(200, "{}")
    });
    fixture.request("send.yml", "Post", &server.url, "POST", None);
    let before = std::fs::read(&request).unwrap();
    let (code, result, stderr) = run_json(cli().current_dir(&fixture.root).args([
        "run-collection",
        ".",
        "--report",
        "html:out",
        "--report",
        "json:valid.json",
    ]));
    assert_eq!(code, 1);
    assert_eq!(result["status"], "passed");
    assert!(stderr.contains("Could not write html report"));
    assert!(fixture.path("valid.json").exists());
    assert_eq!(std::fs::read(request).unwrap(), before);
}
