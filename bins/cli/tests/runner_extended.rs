use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread,
    time::{Duration, Instant},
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
            "opencollection: '1.0.0'\ninfo: {name: Runner CLI extended fixture}\n",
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

    fn request(&self, relative: &str, method: &str, name: &str, url: &str) {
        self.write(
            relative,
            json!({
                "info": {"name": name, "type": "http"},
                "http": {"method": method, "url": url}
            })
            .to_string(),
        );
    }

    fn dataset(&self, relative: &str, content: &str) -> PathBuf {
        self.write(relative, content);
        self.root.join(relative)
    }
}

#[derive(Clone)]
struct Recorded {
    target: String,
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
    active: AtomicUsize,
    max_active: AtomicUsize,
    responder: Box<Responder>,
}

struct ActiveGuard(Arc<State>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.active.fetch_sub(1, Ordering::SeqCst);
    }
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
            active: AtomicUsize::new(0),
            max_active: AtomicUsize::new(0),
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

    fn clear(&self) {
        self.state.requests.lock().unwrap().clear();
        self.state.max_active.store(0, Ordering::SeqCst);
    }

    fn max_active(&self) -> usize {
        self.state.max_active.load(Ordering::SeqCst)
    }

    fn active(&self) -> usize {
        self.state.active.load(Ordering::SeqCst)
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
    let target = request_line.next().unwrap_or("").to_owned();
    let mut headers = BTreeMap::new();
    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let record = Recorded { target, headers };
    let active = state.active.fetch_add(1, Ordering::SeqCst) + 1;
    let mut previous = state.max_active.load(Ordering::SeqCst);
    while active > previous {
        match state.max_active.compare_exchange(
            previous,
            active,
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

fn respond(status: u16, body: &str) -> Action {
    Action::Respond {
        status,
        body: body.into(),
        delay: Duration::ZERO,
    }
}

fn run_json(command: &mut Command) -> (i32, Value) {
    let output = command.output().unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let value: Value = serde_json::from_str(&stdout).unwrap_or_else(|error| {
        panic!(
            "stdout is not JSON ({error}): {stdout}\nstderr: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    (output.status.code().unwrap(), value)
}

#[test]
fn run_collection_accepts_csv_dataset_and_environment_matrix() {
    let server = Server::start(|_| respond(200, "OK"));
    let fixture = Fixture::new();
    fixture.write(
        "environments/dev.yml",
        "name: dev\nvariables:\n  - name: stage\n    value: dev\n",
    );
    fixture.write(
        "environments/qa.yml",
        "name: qa\nvariables:\n  - name: stage\n    value: qa\n",
    );
    fixture.write(
        "01-request.yml",
        json!({
            "info": {"name": "Matrix row", "type": "http"},
            "http": {
                "method": "GET",
                "url": "{{baseUrl}}/{{row}}/{{stage}}",
                "headers": [{"name": "X-Value", "value": "{{value}}"}]
            }
        })
        .to_string(),
    );
    let data = fixture.dataset(
        "rows.csv",
        "row,value\r\na,dataset-one-marker\r\nb,\"dataset-two,marker\"\r\n",
    );
    let marker_one = "dataset-one-marker";
    let marker_two = "dataset-two,marker";
    let mut command = cli();
    command
        .args(["run-collection"])
        .arg(&fixture.root)
        .args(["--env", "dev", "--env", "qa", "--data"])
        .arg(&data)
        .args(["--var", &format!("baseUrl={}", server.url)]);
    let (code, result) = run_json(&mut command);
    assert_eq!(code, 0, "{result}");
    assert_eq!(result["status"], "passed");
    assert_eq!(result["iterations"], 2);
    assert_eq!(result["planned"], 4);
    assert_eq!(result["executed"], 4);
    assert_eq!(result["environments"], json!(["dev", "qa"]));
    let rows = result["results"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(
        rows.iter()
            .map(|row| (
                row["iteration"].as_u64().unwrap(),
                row["environment"].as_str().unwrap(),
                row["path"].as_str().unwrap()
            ))
            .collect::<Vec<_>>(),
        vec![
            (1, "dev", "01-request.yml"),
            (1, "qa", "01-request.yml"),
            (2, "dev", "01-request.yml"),
            (2, "qa", "01-request.yml"),
        ]
    );
    let requests = server.requests();
    let mut targets = requests
        .iter()
        .map(|request| request.target.clone())
        .collect::<Vec<_>>();
    targets.sort();
    assert_eq!(targets, vec!["/a/dev", "/a/qa", "/b/dev", "/b/qa"]);
    let mut values = requests
        .iter()
        .map(|request| request.header("x-value").unwrap().to_owned())
        .collect::<Vec<_>>();
    values.sort();
    assert_eq!(
        values,
        vec![
            "dataset-one-marker".to_owned(),
            "dataset-one-marker".to_owned(),
            "dataset-two,marker".to_owned(),
            "dataset-two,marker".to_owned()
        ]
    );
    let stdout = serde_json::to_string(&result).unwrap();
    assert!(!stdout.contains(marker_one));
    assert!(!stdout.contains(marker_two));

    let conflict = cli()
        .args(["run-collection"])
        .arg(&fixture.root)
        .arg("--data")
        .arg(&data)
        .args(["--iterations", "2"])
        .output()
        .unwrap();
    assert_eq!(conflict.status.code(), Some(2));
    assert!(conflict.stdout.is_empty());

    let invalid_data = fixture.dataset("invalid.csv", "row,value\na\n");
    let invalid = cli()
        .args(["run-collection"])
        .arg(&fixture.root)
        .arg("--data")
        .arg(&invalid_data)
        .output()
        .unwrap();
    assert_eq!(invalid.status.code(), Some(1));
    assert!(invalid.stdout.is_empty());
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("Dataset"));

    let invalid_env = cli()
        .args(["run-collection"])
        .arg(&fixture.root)
        .args(["--env", "missing"])
        .output()
        .unwrap();
    assert_eq!(invalid_env.status.code(), Some(1));
    assert!(invalid_env.stdout.is_empty());
}

#[test]
fn run_collection_json_dataset_retries_and_script_mutation_policy() {
    let attempts = Arc::new(Mutex::new(BTreeMap::<String, usize>::new()));
    let counter = attempts.clone();
    let server = Server::start(move |request| {
        let mut counts = counter.lock().unwrap();
        let count = counts.entry(request.target.clone()).or_insert(0);
        *count += 1;
        match request.target.as_str() {
            "/flaky" if *count <= 2 => respond(500, "NO"),
            "/flaky" => respond(200, "OK"),
            "/mutation" => respond(200, "OK"),
            _ => respond(404, "NO"),
        }
    });
    let fixture = Fixture::new();
    fixture.write(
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
    let data = fixture.dataset("rows.json", r#"[{"ignored":"value"}]"#);
    let mut command = cli();
    command
        .args(["run-collection"])
        .arg(&fixture.root)
        .arg("--data")
        .arg(&data)
        .args(["--retries", "2", "--retry-delay", "20"]);
    let (code, result) = run_json(&mut command);
    assert_eq!(code, 0, "{result}");
    assert_eq!(result["status"], "passed");
    assert_eq!(result["retries"], 2);
    assert_eq!(result["retryDelayMs"], 20);
    assert_eq!(result["results"][0]["attempts"], 3);
    assert_eq!(result["results"][0]["httpStatus"], 200);
    assert_eq!(attempts.lock().unwrap().get("/flaky"), Some(&3));

    let mutation = Fixture::new();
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
    server.clear();
    attempts.lock().unwrap().clear();
    let (code, stopped) = run_json(
        cli()
            .args(["run-collection"])
            .arg(&mutation.root)
            .args(["--retries", "2"]),
    );
    assert_eq!(code, 3, "{stopped}");
    assert!(stopped["results"][0].get("attempts").is_none());
    assert_eq!(attempts.lock().unwrap().get("/mutation"), Some(&1));

    server.clear();
    attempts.lock().unwrap().clear();
    let (code, allowed) = run_json(cli().args(["run-collection"]).arg(&mutation.root).args([
        "--retries",
        "1",
        "--retry-mutations",
    ]));
    assert_eq!(code, 3, "{allowed}");
    assert_eq!(allowed["results"][0]["attempts"], 2);
    assert_eq!(attempts.lock().unwrap().get("/mutation"), Some(&2));

    for arguments in [
        vec!["--concurrency", "0"],
        vec!["--concurrency", "33"],
        vec!["--retries", "11"],
        vec!["--retry-delay", "3600001"],
    ] {
        let invalid = cli()
            .args(["run-collection"])
            .arg(&fixture.root)
            .args(&arguments)
            .output()
            .unwrap();
        assert_eq!(invalid.status.code(), Some(2), "{arguments:?}");
        assert!(invalid.stdout.is_empty());
    }
}

#[test]
fn run_collection_concurrency_is_bounded() {
    let server = Server::start(|_| Action::Respond {
        status: 200,
        body: "OK".into(),
        delay: Duration::from_millis(70),
    });
    let fixture = Fixture::new();
    fixture.request(
        "01-request.yml",
        "GET",
        "One",
        &format!("{}/one", server.url),
    );
    let (code, result) = run_json(cli().args(["run-collection"]).arg(&fixture.root).args([
        "--iterations",
        "4",
        "--concurrency",
        "2",
    ]));
    assert_eq!(code, 0, "{result}");
    assert_eq!(result["status"], "passed");
    assert_eq!(result["concurrency"], 2);
    assert_eq!(result["planned"], 4);
    assert_eq!(result["executed"], 4);
    let ordered = result["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["iteration"].as_u64().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(ordered, vec![1, 2, 3, 4]);
    assert_eq!(server.max_active(), 2);
    let wait = Instant::now();
    while server.active() > 0 {
        assert!(wait.elapsed() < Duration::from_secs(2));
        thread::sleep(Duration::from_millis(5));
    }
}

#[cfg(unix)]
#[test]
fn sigint_cancels_parallel_requests_with_json() {
    use std::process::Stdio;
    let hanging = Server::start(|_| Action::Hang);
    let hang_fixture = Fixture::new();
    hang_fixture.request(
        "01-hang.yml",
        "GET",
        "Hang",
        &format!("{}/hang", hanging.url),
    );
    let mut child = cli()
        .args(["run-collection"])
        .arg(&hang_fixture.root)
        .args(["--iterations", "6", "--concurrency", "3"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let wait = Instant::now();
    while hanging.requests().len() < 3 {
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
            panic!("CLI did not cancel the parallel run");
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
    assert_eq!(result["planned"], 6);
    assert_eq!(result["executed"], 3);
    assert!(
        result["results"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row["status"] == "cancelled")
    );
    assert_eq!(hanging.requests().len(), 3);
    let wait = Instant::now();
    while hanging.active() > 0 {
        assert!(wait.elapsed() < Duration::from_secs(2));
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn csv_rejects_bare_cr_before_dispatch() {
    let server = Server::start(|_| respond(200, "OK"));
    let fixture = Fixture::new();
    fixture.request("a.yml", "GET", "Example", &server.url);
    for csv in ["row\rA\rB\r", "row\nA\rB", "row\n\"A\"\rB", "row\n\"A\"\r"] {
        let data = fixture.dataset("rows.csv", csv);
        let out = cli()
            .arg("run-collection")
            .arg(&fixture.root)
            .arg("--data")
            .arg(data)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        assert!(out.stdout.is_empty());
        assert!(server.requests().is_empty());
    }
}
