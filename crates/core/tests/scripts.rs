use nimblepost_core::{
    CancellationToken, Document, Error, ExecutionContext, LoadedRequest, run_request,
    run_request_with_history,
};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

async fn request(url: &str, scripts: &[(&str, &str)]) -> LoadedRequest {
    let scripts = scripts
        .iter()
        .map(|(kind, code)| json!({ "type": kind, "code": code }))
        .collect::<Vec<_>>();
    let document = json!({
        "info": {"type": "http", "name": "Script fixture"},
        "http": {"method": "GET", "url": url},
        "runtime": {"scripts": scripts, "variables": [
            {"name": "input", "value": "original"}
        ]}
    });
    let directory = tempfile::tempdir().unwrap();
    let canonical = directory.path().canonicalize().unwrap();
    let root = canonical.as_path();
    std::fs::write(
        root.join("opencollection.yml"),
        "opencollection: '1.0.0'\ninfo: {name: Scripts}\nbundled: false\n",
    )
    .unwrap();
    std::fs::create_dir(root.join("environments")).unwrap();
    std::fs::write(
        root.join("environments/test.yml"),
        "name: Test\nvariables:\n  - {name: secret_token, type: string, secret: true}\n",
    )
    .unwrap();
    LoadedRequest::in_collection(
        root,
        Document::from_yaml(root.join("script.yml"), document.to_string()).unwrap(),
        Some("Test"),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn scripts_run_only_when_enabled_and_do_not_persist_writes() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let url = format!("{origin}/{{{{input}}}}?token={{{{secret_token}}}}");
    let expected_history_url = format!("{origin}/changed");
    let loaded = request(
        &url,
        &[
            (
                "before-request",
                r#"
            if (api.variables.get("secret_token") !== undefined) throw "secret visible";
            if (api.variables.get("input") !== "original") throw "unexpected input";
            for (const name of ["fetch", "require", "process", "std", "os", "console"]) {
                if (globalThis[name] !== undefined) throw "host capability available";
            }
            api.variables.set("input", "changed");
        "#,
            ),
            (
                "after-response",
                r#"
            if (response.status !== 200 || response.bodyBytes !== 2) throw "invalid response";
            if (api.variables.get("input") !== "changed") throw "no pre-request write";
            api.variables.set("input", "discarded");
        "#,
            ),
        ],
    )
    .await;
    let mut context = ExecutionContext::default();
    context
        .secrets
        .insert("secret_token".into(), "sample-secret-not-for-script".into());
    let cancel = CancellationToken::new();
    let denied = run_request(&loaded, &context, false, &cancel)
        .await
        .err()
        .unwrap();
    assert!(denied.to_string().contains("scripts"));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(30), listener.accept())
            .await
            .is_err()
    );
    let server = tokio::spawn(async move {
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut received = vec![];
            while !received.ends_with(b"\r\n\r\n") {
                let mut buffer = [0; 1024];
                let count = socket.read(&mut buffer).await.unwrap();
                assert!(count > 0);
                received.extend_from_slice(&buffer[..count]);
            }
            assert!(
                received
                    .starts_with(b"GET /changed?token=sample-secret-not-for-script HTTP/1.1\r\n")
            );
            socket
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await
                .unwrap();
        }
    });
    for _ in 0..2 {
        let mut history_url = None;
        assert_eq!(
            run_request_with_history(
                &loaded,
                &context,
                true,
                None,
                &cancel,
                false,
                Some(&mut history_url)
            )
            .await
            .unwrap()
            .status,
            200
        );
        assert_eq!(history_url.as_deref(), Some(expected_history_url.as_str()));
    }
    server.await.unwrap();
    assert_eq!(
        loaded.request.value()["runtime"]["variables"][0]["value"],
        "original"
    );
}

#[tokio::test]
async fn scripts_enforce_time_memory_cancel_and_redact_failures() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let context = ExecutionContext::default();
    for (script, message) in [
        ("while (true) {}", "200 ms time limit"),
        (
            "const bytes = new ArrayBuffer(32 * 1024 * 1024);",
            "memory or stack limit",
        ),
        (
            "throw new Error('text-that-must-stay-private');",
            "Script failed",
        ),
        (
            "api.variables.set('secret_token', 'text-that-must-stay-private');",
            "cannot set",
        ),
        ("return import('node:fs');", "Asynchronous scripts"),
    ] {
        let loaded = request(&url, &[("before-request", script)]).await;
        let error = run_request(&loaded, &context, true, &CancellationToken::new())
            .await
            .err()
            .unwrap()
            .to_string();
        assert!(error.contains(message), "{error}");
        assert!(!error.contains("text-that-must-stay-private"));
    }
    let loaded = request(&url, &[("before-request", "while (true) {}")]).await;
    let cancel = CancellationToken::new();
    let sender = cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        sender.cancel();
    });
    assert!(matches!(
        run_request(&loaded, &context, true, &cancel).await,
        Err(Error::Cancelled)
    ));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(30), listener.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn secret_overrides_keep_the_js_test_response_metadata_only() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let loaded = request(&url, &[
        ("tests", "api.variables.set('temporary','test'); return response.status === 200 && response.json === undefined && response.headers === undefined;"),
        ("tests", "return api.variables.get('temporary') === undefined;"),
        ("tests", "api.variables.set('secret_token','fixture'); return true;"),
        ("tests", "api.variables.set('temporary','a'.repeat(16384)); return true;"),
    ]).await;
    let mut context = ExecutionContext::default();
    context
        .overrides
        .insert("secret_token".into(), "fixture".into());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut bytes = [0; 1024];
        assert!(socket.read(&mut bytes).await.unwrap() > 0);
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
            .await
            .unwrap();
    });
    let response = run_request(&loaded, &context, true, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(
        response
            .assertions
            .iter()
            .map(|check| check.status)
            .collect::<Vec<_>>(),
        ["passed", "passed", "error", "error"]
    );
    server.await.unwrap();
}
