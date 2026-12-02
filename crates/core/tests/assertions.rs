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
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nContent-Type: application/json\r\nSet-Cookie: private\r\nX-Api-Key: sample\r\nConnection: close\r\n",
            body.len()
        );
        let mut response = response.into_bytes();
        response.extend_from_slice(b"X-Binary: \xff\r\n\r\n");
        response.extend_from_slice(body.as_bytes());
        let _ = socket.write_all(&response).await;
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
            {"type":"tests","code":"return response.json.item.id === 42 && response.status === 200 && response.headers['set-cookie'] === undefined && response.headers['x-api-key'] === undefined;"},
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

#[tokio::test]
async fn compares_json_numbers_without_rounding_integer_ids() {
    let result = run(
        r#"{"a/b~c":9007199254740993}"#,
        json!([
            {"expression":"response.body#/a~1b~0c","operator":"gt","value":"9007199254740992"},
            {"expression":"response.body#/a~1b~0c","operator":"lte","value":"9007199254740992.0"},
            {"expression":"response.status","operator":"eq","value":"200.0"},
            {"expression":"response.status","operator":"ne","value":"200.0"}
        ]),
        json!([]),
        Duration::ZERO,
        3000,
    )
    .await
    .unwrap();
    assert_eq!(
        result
            .assertions
            .iter()
            .map(|a| a.status)
            .collect::<Vec<_>>(),
        ["passed", "failed", "passed", "failed"]
    );
}

#[tokio::test]
async fn rejects_invalid_pointer_escapes_before_sending() {
    for expression in ["response.body#/id~", "response.body#/id~2"] {
        let result = run(
            "{}",
            json!([{"expression":expression,"operator":"exists"}]),
            json!([]),
            Duration::ZERO,
            3000,
        )
        .await;
        assert!(
            matches!(result, Err(Error::Config { field, .. }) if field == "runtime.assertions")
        );
    }
}

#[tokio::test]
async fn distinguishes_binary_headers_from_missing_headers() {
    let result = run(
        "{}",
        json!([
            {"expression":"response.headers.x-binary","operator":"exists"},
            {"expression":"response.headers.x-binary","operator":"contains","value":"text"},
            {"expression":"response.headers.x-absent","operator":"exists"}
        ]),
        json!([]),
        Duration::ZERO,
        3000,
    )
    .await
    .unwrap();
    assert_eq!(
        result
            .assertions
            .iter()
            .map(|a| a.status)
            .collect::<Vec<_>>(),
        ["passed", "error", "failed"]
    );
}

#[tokio::test]
async fn compares_large_integers_decimals_and_exponents_exactly() {
    let checks = [
        ("/id", "eq", "18446744073709551617", "failed"),
        ("/id", "eq", "184467440737095516160e-1", "passed"),
        ("/id", "lt", "18446744073709551616.1", "passed"),
        ("/amount", "ne", "1234567890123456.79", "passed"),
        ("/amount", "gte", "123456789012345678e-2", "passed"),
        ("/negative", "gt", "-1e310", "passed"),
        ("/small", "eq", "0", "failed"),
        ("/huge", "eq", "1e1000001", "error"),
        (
            "/object/$serde_json::private::Number",
            "eq",
            "\"42\"",
            "passed",
        ),
    ];
    let result = run(
        r#"{"id":18446744073709551616,"amount":1234567890123456.78,"negative":-1e309,"small":1e-325,"huge":1e1000001,"object":{"$serde_json::private::Number":"42"}}"#,
        checks.iter().map(|(path, op, value, _)| json!({"expression":format!("response.body#{path}"),"operator":op,"value":value})).collect(),
        json!([]), Duration::ZERO, 3000,
    ).await.unwrap();
    assert_eq!(
        result
            .assertions
            .iter()
            .map(|a| a.status)
            .collect::<Vec<_>>(),
        checks.map(|check| check.3)
    );
}
