use nimblepost_core::{
    CancellationToken, Document, Error, ExecutionContext, LoadedRequest, run_request,
};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    time::{Duration, sleep},
};

async fn run(
    body: &'static str,
    checks: Value,
    scripts: Value,
    delay: Duration,
    timeout: u64,
) -> nimblepost_core::Result<nimblepost_core::HttpResponse> {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let document = json!({
        "info":{"type":"http","name":"Checks test"},
        "http":{"method":"GET","url":format!("http://{}",server.local_addr().unwrap())},
        "settings":{"timeout":timeout},
        "runtime":{"assertions":checks,"scripts":scripts}
    });
    let loaded =
        LoadedRequest::standalone(Document::from_yaml("checks.yml", document.to_string()).unwrap())
            .unwrap();
    let wire = tokio::spawn(async move {
        let (mut socket, _) = server.accept().await.unwrap();
        let mut bytes = [0; 1024];
        assert!(socket.read(&mut bytes).await.unwrap() > 0);
        sleep(delay).await;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nSet-Cookie: private\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = socket.write_all(response.as_bytes()).await;
    });
    let result = run_request(
        &loaded,
        &ExecutionContext::default(),
        true,
        &CancellationToken::new(),
    )
    .await;
    wire.abort();
    result
}

#[tokio::test]
async fn evaluates_http_and_script_checks_without_exposing_values() {
    let result = run(
        r#"{"item":{"id":42}}"#,
        json!([
            {"expression":"response.status","operator":"eq","value":"200"},
            {"expression":"response.headers.Content-Type","operator":"contains","value":"application/json"},
            {"expression":"response.body#/item/id","operator":"eq","value":"42"},
            {"expression":"response.time","operator":"gte","value":"0"},
            {"expression":"response.body#/item/missing","operator":"exists"},
            {"expression":"response.status","operator":"eq","value":"500","disabled":true}
        ]),
        json!([
            {"type":"tests","code":"return response.json.item.id === 42 && response.status === 200 && response.headers['set-cookie'] === undefined;"},
            {"type":"tests","code":"return false;"},
            {"type":"tests","code":"throw 'arbitrary-untrusted-message';"}
        ]),
        Duration::ZERO,
        3000,
    ).await.unwrap();
    assert_eq!(result.status, 200);
    let statuses = result
        .assertions
        .iter()
        .map(|item| item.status)
        .collect::<Vec<_>>();
    assert_eq!(
        statuses,
        [
            "passed", "passed", "passed", "passed", "failed", "passed", "failed", "error"
        ]
    );
    assert!(
        !serde_json::to_string(&result.assertions)
            .unwrap()
            .contains("arbitrary-untrusted-message")
    );
}

#[tokio::test]
async fn distinguishes_invalid_json_from_transport_timeout() {
    let body_check = json!([{"expression":"response.body#/id","operator":"exists"}]);
    let rejected = run(
        "not json",
        body_check.clone(),
        json!([]),
        Duration::ZERO,
        3000,
    )
    .await
    .unwrap();
    assert_eq!(rejected.status, 200);
    assert_eq!(rejected.assertions[0].status, "error");
    assert_eq!(
        rejected.assertions[0].message,
        "Response body is not valid JSON"
    );
    assert!(matches!(
        run("{}", body_check, json!([]), Duration::from_millis(150), 20).await,
        Err(Error::Timeout { .. })
    ));
}
