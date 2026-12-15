use std::{
    io::{Read, Write},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    process::Command,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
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
            "opencollection: '1.0.0'\ninfo: {name: Runner CLI fixture}\n",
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

struct Server {
    url: String,
    log: Arc<Mutex<Vec<(String, Instant)>>>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Server {
    fn start(response_body: &'static str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let log = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_log = log.clone();
        let thread_stop = stop.clone();
        let thread = thread::spawn(move || {
            while !thread_stop.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((socket, _)) => handle(socket, response_body, &thread_log),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            url,
            log,
            stop,
            thread: Some(thread),
        }
    }

    fn paths(&self) -> Vec<String> {
        self.log
            .lock()
            .unwrap()
            .iter()
            .map(|(path, _)| path.clone())
            .collect()
    }

    fn clear(&self) {
        self.log.lock().unwrap().clear();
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

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn handle(mut socket: TcpStream, response_body: &str, log: &Mutex<Vec<(String, Instant)>>) {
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
    let path = text
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("")
        .to_owned();
    log.lock().unwrap().push((path, Instant::now()));
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response_body}",
        response_body.len()
    );
    let _ = socket.write_all(response.as_bytes());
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
fn run_collection_executes_order_iterations_delay_and_folder() {
    let server = Server::start("OK");
    let fixture = Fixture::new();
    fixture.write(
        "environments/local.yml",
        format!(
            "name: local\nvariables:\n  - name: baseUrl\n    value: {}\n",
            server.url
        ),
    );
    fixture.request("01-first.yml", "First", "{{baseUrl}}/one");
    fixture.request("02-second.yml", "Second", "{{baseUrl}}/two");
    fixture.request("sub/03-third.yml", "Third", "{{baseUrl}}/three");

    let (code, result) = run_json(cli().args(["run-collection"]).arg(&fixture.root).args([
        "--env",
        "local",
        "--iterations",
        "2",
        "--delay",
        "60",
    ]));
    assert_eq!(code, 0, "{result}");
    assert_eq!(result["status"], "passed");
    assert_eq!(result["iterations"], 2);
    assert_eq!(result["delayMs"], 60);
    assert_eq!(result["failFast"], false);
    assert_eq!(result["planned"], 6);
    assert_eq!(result["executed"], 6);
    assert_eq!(result["passed"], 6);
    assert_eq!(result["failed"], 0);
    assert_eq!(result["errors"], 0);
    let rows = result["results"].as_array().unwrap();
    assert_eq!(rows.len(), 6);
    assert_eq!(
        rows.iter()
            .map(|row| (
                row["iteration"].as_u64().unwrap(),
                row["path"].as_str().unwrap()
            ))
            .collect::<Vec<_>>(),
        vec![
            (1, "01-first.yml"),
            (1, "02-second.yml"),
            (1, "sub/03-third.yml"),
            (2, "01-first.yml"),
            (2, "02-second.yml"),
            (2, "sub/03-third.yml"),
        ]
    );
    assert_eq!(rows[0]["status"], "passed");
    assert_eq!(rows[0]["httpStatus"], 200);
    assert_eq!(rows[0]["bodyBytes"], 2);
    assert_eq!(rows[0]["method"], "GET");
    assert_eq!(rows[0]["name"], "First");
    assert!(rows[0].get("assertions").is_none());
    assert!(rows[0].get("body").is_none());
    assert_eq!(
        server.paths(),
        vec!["/one", "/two", "/three", "/one", "/two", "/three"]
    );
    let times = server.times();
    for pair in times.windows(2) {
        assert!(pair[1].duration_since(pair[0]) >= Duration::from_millis(45));
    }

    server.clear();
    let (code, folder) = run_json(
        cli()
            .args(["run-collection"])
            .arg(&fixture.root)
            .args(["--env", "local", "--folder", "sub"]),
    );
    assert_eq!(code, 0, "{folder}");
    assert_eq!(folder["status"], "passed");
    assert_eq!(folder["executed"], 1);
    assert_eq!(folder["results"][0]["path"], "sub/03-third.yml");
    assert_eq!(server.paths(), vec!["/three"]);
}

#[test]
fn run_collection_bundled_keeps_order_and_does_not_echo_secrets() {
    let secret = "cli-secret-value";
    let server = Server::start(secret);
    let fixture = Fixture::new();
    fixture.write(
        "opencollection.yml",
        json!({
            "opencollection": "1.0.0",
            "bundled": true,
            "info": {"name": "Bundle CLI"},
            "config": {"environments": [{
                "name": "local",
                "variables": [{"name": "token", "secret": true, "type": "string"}]
            }]},
            "items": [
                {"info": {"name": "First", "type": "http"}, "http": {"method": "GET", "url": "{{baseUrl}}/z?token={{token}}"}},
                {"info": {"name": "Folder", "type": "folder"}, "items": [
                    {"info": {"name": "Second", "type": "http"}, "http": {"method": "GET", "url": "{{baseUrl}}/a"}}
                ]}
            ]
        })
        .to_string(),
    );
    let output = cli()
        .args(["run-collection"])
        .arg(&fixture.root)
        .args([
            "--env",
            "local",
            "--var",
            &format!("baseUrl={}", server.url),
            "--secret-env",
            "token=NIMBLEPOST_RUNNER_SECRET",
        ])
        .env("NIMBLEPOST_RUNNER_SECRET", secret)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let result: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(result["status"], "passed");
    assert_eq!(result["results"][0]["path"], "00001.yml");
    assert_eq!(result["results"][1]["path"], "00002/00001.yml");
    assert_eq!(server.paths(), vec!["/z?token=cli-secret-value", "/a"]);
    assert!(!stdout.contains(secret));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(secret));
    assert!(!stdout.contains("\"body\""));

    server.clear();
    let (code, folder) = run_json(
        cli()
            .args(["run-collection"])
            .arg(&fixture.root)
            .args([
                "--env",
                "local",
                "--folder",
                "00002",
                "--var",
                &format!("baseUrl={}", server.url),
                "--secret-env",
                "token=NIMBLEPOST_RUNNER_SECRET",
            ])
            .env("NIMBLEPOST_RUNNER_SECRET", secret),
    );
    assert_eq!(code, 0, "{folder}");
    assert_eq!(folder["results"][0]["path"], "00002/00001.yml");
    assert_eq!(server.paths(), vec!["/a"]);
}

#[test]
fn run_collection_documents_exit_codes_for_failed_checks_and_transport() {
    let server = Server::start("OK");
    let fixture = Fixture::new();
    fixture.write(
        "01-fail.yml",
        json!({
            "info": {"name": "Fails", "type": "http"},
            "http": {"method": "GET", "url": format!("{}/fail", server.url)},
            "runtime": {"assertions": [
                {"expression": "response.status", "operator": "eq", "value": "500"}
            ]}
        })
        .to_string(),
    );
    fixture.request("02-ok.yml", "Ok", &format!("{}/ok", server.url));

    let (code, stopped) = run_json(
        cli()
            .args(["run-collection"])
            .arg(&fixture.root)
            .arg("--fail-fast"),
    );
    assert_eq!(code, 3, "{stopped}");
    assert_eq!(stopped["status"], "failed");
    assert_eq!(stopped["failFast"], true);
    assert_eq!(stopped["planned"], 2);
    assert_eq!(stopped["executed"], 1);
    assert_eq!(stopped["failed"], 1);
    assert_eq!(stopped["errors"], 0);
    assert_eq!(stopped["results"][0]["status"], "failed");
    assert_eq!(stopped["results"][0]["httpStatus"], 200);
    assert_eq!(stopped["results"][0]["assertions"][0]["status"], "failed");
    assert_eq!(server.paths(), vec!["/fail"]);

    server.clear();
    let (code, continued) = run_json(cli().args(["run-collection"]).arg(&fixture.root));
    assert_eq!(code, 3, "{continued}");
    assert_eq!(continued["status"], "failed");
    assert_eq!(continued["executed"], 2);
    assert_eq!(continued["passed"], 1);
    assert_eq!(continued["failed"], 1);
    assert_eq!(continued["results"][1]["status"], "passed");
    assert_eq!(server.paths(), vec!["/fail", "/ok"]);

    let dead = TcpListener::bind("127.0.0.1:0").unwrap();
    let dead_url = format!("http://{}/unreachable", dead.local_addr().unwrap());
    drop(dead);
    let transport = Fixture::new();
    transport.request("01-dead.yml", "Dead", &dead_url);
    transport.request("02-ok.yml", "Ok", &format!("{}/ok", server.url));
    server.clear();
    let (code, stopped) = run_json(
        cli()
            .args(["run-collection"])
            .arg(&transport.root)
            .arg("--fail-fast"),
    );
    assert_eq!(code, 1, "{stopped}");
    assert_eq!(stopped["status"], "failed");
    assert_eq!(stopped["executed"], 1);
    assert_eq!(stopped["errors"], 1);
    assert_eq!(stopped["results"][0]["status"], "error");
    assert!(
        stopped["results"][0]["error"]
            .as_str()
            .unwrap()
            .contains("Could not connect")
    );
    assert!(server.paths().is_empty());

    let (code, continued) = run_json(cli().args(["run-collection"]).arg(&transport.root));
    assert_eq!(code, 1, "{continued}");
    assert_eq!(continued["status"], "failed");
    assert_eq!(continued["executed"], 2);
    assert_eq!(continued["passed"], 1);
    assert_eq!(continued["errors"], 1);
    assert_eq!(continued["results"][1]["status"], "passed");
    assert_eq!(server.paths(), vec!["/ok"]);

    let invalid = cli()
        .args(["run-collection"])
        .arg(&fixture.root)
        .args(["--iterations", "0"])
        .output()
        .unwrap();
    assert_eq!(invalid.status.code(), Some(2));
    assert!(invalid.stdout.is_empty());

    let missing = cli()
        .args(["run-collection"])
        .arg(&fixture.root)
        .args(["--folder", "missing"])
        .output()
        .unwrap();
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("folder does not exist"));
}

#[test]
fn run_collection_requires_allow_scripts() {
    let server = Server::start("OK");
    let fixture = Fixture::new();
    fixture.write(
        "01-script.yml",
        json!({
            "info": {"name": "Script", "type": "http"},
            "http": {"method": "GET", "url": format!("{}/script", server.url)},
            "runtime": {"scripts": [
                {"type": "after-response", "code": "if (response.status !== 200) throw 0;"}
            ]}
        })
        .to_string(),
    );
    let (code, denied) = run_json(cli().args(["run-collection"]).arg(&fixture.root));
    assert_eq!(code, 1, "{denied}");
    assert_eq!(denied["results"][0]["status"], "error");
    assert_eq!(denied["errors"], 1);
    assert!(server.paths().is_empty());

    let (code, allowed) = run_json(
        cli()
            .args(["run-collection"])
            .arg(&fixture.root)
            .arg("--allow-scripts"),
    );
    assert_eq!(code, 0, "{allowed}");
    assert_eq!(allowed["status"], "passed");
    assert_eq!(allowed["executed"], 1);
    assert_eq!(server.paths(), vec!["/script"]);
}

#[cfg(unix)]
#[test]
fn sigint_cancels_a_running_collection_request() {
    use std::process::Stdio;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (ready, receiver) = std::sync::mpsc::channel();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut data = [0u8; 4096];
        assert!(socket.read(&mut data).unwrap() > 0);
        ready.send(()).unwrap();
        // Client cancellation closes the connection; no response is sent.
        let _ = socket.read(&mut data);
    });
    let fixture = Fixture::new();
    fixture.request("01-hang.yml", "Hang", &format!("{url}/hang"));
    let mut child = cli()
        .args(["run-collection"])
        .arg(&fixture.root)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    receiver.recv_timeout(Duration::from_secs(5)).unwrap();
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
            panic!("CLI did not cancel the collection run");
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
    assert_eq!(result["executed"], 1);
    assert_eq!(result["results"][0]["status"], "cancelled");
    assert_eq!(result["results"][0]["path"], "01-hang.yml");
    server.join().unwrap();
}

#[test]
fn after_response_failure_preserves_safe_http_metadata_and_stops() {
    let server = Server::start("private-body");
    let fixture = Fixture::new();
    fixture.write(
        "01.yml",
        json!({
            "info":{"name":"First","type":"http"},
            "http":{"method":"GET","url":format!("{}/first",server.url)},
            "runtime":{
                "assertions":[{"expression":"response.status","operator":"eq","value":"200"}],
                "scripts":[{"type":"after-response","code":"throw 0;"}]
            }
        })
        .to_string(),
    );
    fixture.request("02.yml", "Second", &format!("{}/second", server.url));
    let (code, result) = run_json(
        cli()
            .arg("run-collection")
            .arg(&fixture.root)
            .args(["--allow-scripts", "--fail-fast"]),
    );
    assert_eq!(code, 1);
    assert_eq!(server.paths(), vec!["/first"]);
    assert_eq!(result["errors"], 1);
    assert_eq!(result["failed"], 0);
    let row = &result["results"][0];
    assert_eq!(row["status"], "error");
    assert_eq!(row["httpStatus"], 200);
    assert_eq!(row["bodyBytes"], 12);
    assert_eq!(row["assertions"][0]["status"], "passed");
    assert!(row["error"].as_str().unwrap().contains("Script"));
    assert!(!result.to_string().contains("private-body"));
    assert!(!result.to_string().contains(&server.url));
}

#[cfg(unix)]
#[test]
fn ambiguous_paths_fail_before_execution() {
    let server = Server::start("OK");
    let fixture = Fixture::new();
    fixture.request("sub/a.yml", "Nested", &server.url);
    fixture.request(r"sub\a.yml", "Literal", &server.url);
    let output = cli()
        .arg("run-collection")
        .arg(&fixture.root)
        .args(["--folder", "sub"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
    assert!(server.paths().is_empty());
}
