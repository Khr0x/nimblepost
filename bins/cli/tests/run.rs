use std::{
    io::{Read, Write},
    net::TcpListener,
    process::Command,
    thread,
    time::Duration,
};

fn cli() -> Command {
    Command::new(env!("CARGO_BIN_EXE_nimblepost"))
}
fn collection() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/basic-http")
}

#[test]
fn runs_the_saved_collection_request_against_a_local_server() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut request = Vec::new();
        loop {
            let mut buf = [0; 1024];
            let count = socket.read(&mut buf).unwrap();
            request.extend_from_slice(&buf[..count]);
            if count == 0 || request.windows(4).any(|part| part == b"\r\n\r\n") {
                break;
            }
        }
        assert!(request.starts_with(b"GET /users?limit=5 HTTP/1.1"));
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Length: 12\r\nX-Test: local\r\n\r\n{\"users\":[]}",
            )
            .unwrap();
    });
    let output = cli()
        .args(["run", "users/list.yml", "--collection"])
        .arg(collection())
        .args(["--env", "local", "--var", &format!("baseUrl={url}")])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let response: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(response["status"], 200);
    assert_eq!(response["bodyEncoding"], "utf8");
    assert_eq!(response["body"], "{\"users\":[]}");
    assert!(
        response["headers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|h| h["name"] == "x-test" && h["value"] == "local")
    );
    server.join().unwrap();
}

#[test]
fn help_bad_arguments_and_missing_variables_have_useful_exit_codes() {
    assert!(cli().arg("--help").output().unwrap().status.success());
    let output = cli()
        .args(["run", "request.yml", "--env", "local"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let output = cli()
        .arg("run")
        .arg(collection().join("users/list.yml"))
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&output.stderr).contains("Variable 'baseUrl' is missing"));
    assert!(output.stdout.is_empty());
}

#[cfg(unix)]
#[test]
fn sigint_cancels_an_inflight_request() {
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
    let mut child = cli()
        .args(["run", "users/list.yml", "--collection"])
        .arg(collection())
        .args(["--env", "local", "--var", &format!("baseUrl={url}")])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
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
    let start = std::time::Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert_eq!(status.code(), Some(130));
            break;
        }
        if start.elapsed() > Duration::from_secs(3) {
            child.kill().unwrap();
            panic!("CLI did not cancel");
        }
        thread::sleep(Duration::from_millis(10));
    }
    server.join().unwrap();
}

#[test]
fn declared_secret_is_read_only_from_the_named_process_variable() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut bytes = vec![];
        loop {
            let mut buffer = [0; 1024];
            let size = socket.read(&mut buffer).unwrap();
            if size == 0 {
                break;
            }
            bytes.extend_from_slice(&buffer[..size]);
            if bytes.windows(4).any(|slice| slice == b"\r\n\r\n") {
                break;
            }
        }
        let request = String::from_utf8(bytes).unwrap();
        assert!(request.starts_with("POST /users HTTP/1.1"));
        assert!(request.contains("authorization: Bearer cli-supplied-token"));
        socket
            .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
            .unwrap();
    });
    let output = cli()
        .args(["run", "users/create.yml", "--collection"])
        .arg(collection())
        .args([
            "--env",
            "local",
            "--var",
            &format!("baseUrl={url}"),
            "--secret-env",
            "token=NIMBLEPOST_TEST_SECRET",
        ])
        .env("NIMBLEPOST_TEST_SECRET", "cli-supplied-token")
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("cli-supplied-token"));
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["status"],
        202
    );
    server.join().unwrap();
    let output = cli()
        .args(["run", "users/create.yml", "--collection"])
        .arg(collection())
        .args([
            "--env",
            "local",
            "--secret-env",
            "token=NIMBLEPOST_TEST_SECRET",
        ])
        .env_remove("NIMBLEPOST_TEST_SECRET")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    assert!(output.stdout.is_empty());
}

#[test]
fn script_hooks_require_the_cli_flag() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let file = std::env::temp_dir().join(format!("nimblepost-{}-script.yml", std::process::id()));
    let source = serde_json::json!({
        "info":{"type":"http","name":"CLI script"},
        "http":{"method":"GET","url":format!("http://{}/{{{{path}}}}",listener.local_addr().unwrap())},
        "runtime":{"assertions":[{"expression":"response.status","operator":"eq","value":"418"}],"scripts":[
            {"type":"before-request","code":"api.variables.set('path','cli');"},
            {"type":"after-response","code":"if (response.status !== 200) throw new Error();"}
        ]}
    }).to_string();
    std::fs::write(&file, &source).unwrap();
    let denied = cli().arg("run").arg(&file).output().unwrap();
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("Enable request scripts"));
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut input = vec![];
        while !input.ends_with(b"\r\n\r\n") {
            let mut buffer = [0; 512];
            let count = socket.read(&mut buffer).unwrap();
            assert!(count > 0);
            input.extend_from_slice(&buffer[..count]);
        }
        assert!(input.starts_with(b"GET /cli HTTP/1.1"));
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK")
            .unwrap();
    });
    let allowed = cli()
        .arg("run")
        .arg(&file)
        .arg("--allow-scripts")
        .output()
        .unwrap();
    assert_eq!(allowed.status.code(), Some(3));
    let response: serde_json::Value = serde_json::from_slice(&allowed.stdout).unwrap();
    assert_eq!(response["status"], 200);
    assert_eq!(response["assertions"][0]["status"], "failed");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), source);
    std::fs::remove_file(file).unwrap();
    server.join().unwrap();
}

#[test]
fn cli_runs_a_bundled_request_by_its_collection_path() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let root = std::env::temp_dir().join(format!("nimblepost-{}-bundle", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let source = serde_json::json!({
        "opencollection":"1.0.0","bundled":true,"info":{"name":"CLI bundle"},
        "items":[{"info":{"type":"http","name":"CLI fixture"},"http":{"method":"GET","url":format!("http://{}/bundle",listener.local_addr().unwrap())}}]
    }).to_string();
    std::fs::write(root.join("opencollection.yml"), source).unwrap();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut input = vec![];
        while !input.ends_with(b"\r\n\r\n") {
            let mut data = [0; 512];
            let size = socket.read(&mut data).unwrap();
            assert!(size > 0);
            input.extend_from_slice(&data[..size]);
        }
        assert!(input.starts_with(b"GET /bundle HTTP/1.1"));
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK")
            .unwrap();
    });
    let output = cli()
        .args(["run", "00001.yml", "--collection"])
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()["status"],
        200
    );
    std::fs::remove_dir_all(root).unwrap();
    server.join().unwrap();
}

#[test]
fn cli_exits_three_when_adjacent_large_json_integers_differ() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let request = serde_json::json!({
        "info":{"type":"http","name":"Exact receipt"},
        "http":{"method":"GET","url":format!("http://{}",listener.local_addr().unwrap())},
        "runtime":{"assertions":[{"expression":"response.body#","operator":"eq","value":"18446744073709551617"}]}
    });
    let file = std::env::temp_dir().join(format!("nimblepost-{}-receipt.yml", std::process::id()));
    std::fs::write(&file, request.to_string()).unwrap();
    let server = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        let mut buf = [0; 512];
        assert!(socket.read(&mut buf).unwrap() > 0);
        socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 20\r\nConnection: close\r\n\r\n18446744073709551616").unwrap();
    });
    let output = cli().arg("run").arg(&file).output().unwrap();
    std::fs::remove_file(file).unwrap();
    server.join().unwrap();
    assert_eq!(output.status.code(), Some(3));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["assertions"][0]["status"], "failed");
}
