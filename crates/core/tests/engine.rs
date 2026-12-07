use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::Duration,
};

use nimblepost_core::{
    CancellationToken, Document, DocumentKind, Error, ExecutionContext, LoadedRequest,
    NetworkError, execute, load_request, prepare, run_request_with_history,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    sync::oneshot,
    task::JoinHandle,
};

enum Stall {
    None,
    Headers,
    Body,
}

struct Server {
    url: String,
    received: oneshot::Receiver<Vec<u8>>,
    response_written: oneshot::Receiver<()>,
    task: JoinHandle<()>,
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn server(response: &[u8], stall: Stall) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (sender, received) = oneshot::channel();
    let (written_sender, response_written) = oneshot::channel();
    let response = response.to_vec();
    let task = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        let mut buf = [0u8; 1024];
        loop {
            let read = socket.read(&mut buf).await.unwrap();
            if read == 0 {
                break;
            }
            request.extend_from_slice(&buf[..read]);
            if let Some(end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") {
                let headers = String::from_utf8_lossy(&request[..end]).to_lowercase();
                let length = headers
                    .lines()
                    .find_map(|line| line.strip_prefix("content-length: "))
                    .map(|value| value.parse::<usize>().unwrap())
                    .unwrap_or(0);
                if request.len() >= end + 4 + length {
                    break;
                }
            }
        }
        let _ = sender.send(request);
        if matches!(stall, Stall::Headers) {
            std::future::pending::<()>().await;
        }
        socket.write_all(&response).await.unwrap();
        let _ = written_sender.send(());
        if matches!(stall, Stall::Body) {
            std::future::pending::<()>().await;
        }
    });
    Server {
        url,
        received,
        response_written,
        task,
    }
}

fn request(yaml: &str) -> LoadedRequest {
    LoadedRequest::standalone(Document::from_yaml("request.yml", yaml).unwrap()).unwrap()
}

fn basic_yaml(extra: &str) -> String {
    format!(
        "info:\n  name: Test\n  type: http\nhttp:\n  method: GET\n  url: '{{{{baseUrl}}}}/users'\n{extra}"
    )
}

const BRUNO_SAVED_SETTINGS: &str = "\
settings:
  encodeUrl: true
  timeout: 0
  followRedirects: true
  maxRedirects: 5
  forwardAuthorizationHeader: true
";

fn context(url: &str) -> ExecutionContext {
    ExecutionContext {
        overrides: BTreeMap::from([("baseUrl".into(), url.into())]),
        ..Default::default()
    }
}

async fn run(yaml: &str, url: &str) -> nimblepost_core::Result<nimblepost_core::HttpResponse> {
    execute(
        prepare(&request(yaml), &context(url))?,
        &CancellationToken::new(),
    )
    .await
}

struct TempCollection(PathBuf);

impl TempCollection {
    fn new() -> Self {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("nimblepost-core-{}-{unique}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        Self(root)
    }
    fn write(&self, file: &str, content: &str) {
        let path = self.0.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
}

impl Drop for TempCollection {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn rust_validates_the_same_fixtures_as_the_contract_tooling() {
    let fixture_root = repo().join("tests/fixtures/opencollection");
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(fixture_root.join("manifest.json")).unwrap())
            .unwrap();
    for fixture in manifest["fixtures"].as_array().unwrap() {
        let path = fixture_root.join(fixture["path"].as_str().unwrap());
        let bytes = std::fs::read(&path).unwrap();
        let doc = Document::from_yaml(&path, String::from_utf8(bytes.clone()).unwrap()).unwrap();
        assert_eq!(doc.original().as_bytes(), bytes);
        let kind = match fixture["definition"].as_str() {
            None => DocumentKind::Collection,
            Some("HttpRequest") => DocumentKind::HttpRequest,
            Some("Environment") => DocumentKind::Environment,
            Some("Folder") => DocumentKind::Folder,
            _ => unreachable!(),
        };
        assert_eq!(
            doc.validate(kind).is_ok(),
            fixture["schemaValid"].as_bool().unwrap(),
            "{}",
            path.display()
        );
    }
}

#[test]
fn invalid_yaml_is_rejected_without_echoing_content() {
    let error = Document::from_yaml("bad.yml", "password: [TOP_SECRET")
        .err()
        .unwrap();
    assert!(matches!(error, Error::Yaml { .. }));
    assert!(!format!("{error:?} {error}").contains("TOP_SECRET"));
    for yaml in [
        "a: 1\na: 2",
        "a: &token secret\nb: *token",
        "a: !foo secret",
        "%YAML 1.1\n---\na: yes",
        "a: 1\n---\na: 2",
        "1: foo",
        "a:\n  <<: foo",
    ] {
        assert!(Document::from_yaml("bad.yml", yaml).is_err(), "{yaml}");
    }
    let source = format!("a: {}0{}", "[".repeat(70), "]".repeat(70));
    assert!(Document::from_yaml("deep.yml", source).is_err());
    assert!(Document::from_yaml("big.yml", "x".repeat(8 * 1024 * 1024 + 1)).is_err());
    // YAML 1.2 treats these words as strings, unlike YAML 1.1.
    Document::from_yaml(
        "valid.yml",
        "info: {name: No, type: http}\nhttp: {method: GET, url: 'http://localhost'}",
    )
    .unwrap()
    .validate(DocumentKind::HttpRequest)
    .unwrap();
}

#[test]
fn missing_malformed_recursive_and_duplicate_variables_fail_before_network() {
    let loaded = request(&basic_yaml(""));
    assert!(
        matches!(prepare(&loaded, &ExecutionContext::default()), Err(Error::MissingVariable { name, .. }) if name == "baseUrl")
    );
    for value in ["http://{{nested}}", "http://localhost/}}"] {
        assert!(prepare(&loaded, &context(value)).is_err());
    }
    for url in [
        "{{baseUrl",
        "{{}}",
        "{{bad name}}",
        "{{baseUrl}}/}}",
        "file:///tmp/test",
        "http://user:password@localhost/",
    ] {
        let yaml = basic_yaml("").replace("{{baseUrl}}/users", url);
        assert!(prepare(&request(&yaml), &context("http://localhost")).is_err());
    }
    let yaml = basic_yaml(
        "runtime:\n  variables:\n    - {name: baseUrl, value: 'http://localhost'}\n    - {name: baseUrl, value: 'http://localhost'}\n",
    );
    assert!(prepare(&request(&yaml), &ExecutionContext::default()).is_err());
}

#[test]
fn request_variable_options_validate_and_restrict_preview_values() {
    let yaml = basic_yaml(
        "runtime:\n  variables:\n    - name: size\n      value: {type: 'number', data: '42'}\n      required: true\n      sensitive: true\n",
    )
    .replace("/users", "/users/{{size}}");
    let context = context("http://localhost");
    let loaded = request(&yaml);
    assert!(prepare(&loaded, &context).is_ok());
    let preview = nimblepost_core::resolve_request(&loaded, &context).unwrap();
    assert_eq!(preview.origin.as_deref(), Some("http://localhost"));
    let size = preview
        .variables
        .iter()
        .find(|row| row.name == "size")
        .unwrap();
    assert!(size.sensitive && !size.secret && !size.missing && size.value.is_none());

    for (kind, invalid, expected) in [
        ("number", "not-for-output", "Enter a number"),
        ("boolean", "yes", "Enter true or false"),
        ("object", "42", "Enter a JSON object or array"),
        ("null", "0", "Enter null"),
    ] {
        let invalid_yaml = yaml.replace("number", kind).replace("42", invalid);
        let error = prepare(&request(&invalid_yaml), &context).err().unwrap();
        assert!(error.to_string().contains(expected));
        assert!(!error.to_string().contains("not-for-output"));
    }
    let empty = yaml.replace("42", "   ");
    assert!(
        matches!(prepare(&request(&empty), &context), Err(Error::MissingVariable { name, .. }) if name == "size")
    );
    let disabled = empty.replace("required: true", "required: true\n      disabled: true");
    assert!(prepare(&request(&disabled.replace("/{{size}}", "")), &context).is_ok());
}

#[tokio::test]
async fn request_header_options_validate_resolved_text_and_mask_its_preview() {
    let mut peer = server(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n", Stall::None).await;
    let yaml = basic_yaml("").replace(
        "/users'\n",
        "/users'\n  headers:\n    - {name: X-Trace-Label, value: '{{label}}', required: true, sensitive: true, description: Trace}\n",
    );
    let mut context = context(&peer.url);
    let loaded = request(&yaml);
    assert!(
        matches!(prepare(&loaded, &context), Err(Error::MissingVariable { name, field })
        if name == "label" && field.contains("X-Trace-Label"))
    );
    context.overrides.insert("label".into(), "  ".into());
    assert!(
        matches!(prepare(&loaded, &context), Err(Error::Config { field, message, .. })
        if field.contains("X-Trace-Label") && message == "A value is required")
    );
    let disabled = request(&yaml.replace("required: true", "required: true, disabled: true"));
    assert!(prepare(&disabled, &context).is_ok());

    context
        .overrides
        .insert("label".into(), "fixture-only".into());
    let preview = nimblepost_core::resolve_request(&loaded, &context).unwrap();
    let label = preview
        .variables
        .iter()
        .find(|row| row.name == "label")
        .unwrap();
    assert!(label.sensitive && !label.missing && label.value.is_none());
    let response = execute(
        prepare(&loaded, &context).unwrap(),
        &CancellationToken::new(),
    )
    .await
    .unwrap();
    assert_eq!(response.status, 200);
    let sent = (&mut peer.received).await.unwrap();
    assert!(
        String::from_utf8_lossy(&sent)
            .to_lowercase()
            .contains("x-trace-label: fixture-only")
    );
}

#[test]
fn required_query_param_names_errors_without_resolved_values() {
    let yaml = basic_yaml("").replace(
        "/users'\n",
        "/users'\n  params:\n    - {name: trace, type: query, value: '{{label}}', required: true, sensitive: true}\n",
    );
    let mut context = context("http://localhost");
    let loaded = request(&yaml);
    assert!(
        matches!(prepare(&loaded, &context), Err(Error::MissingVariable { name, field })
        if name == "label" && field == "http.params.trace.value")
    );
    context.overrides.insert("label".into(), "  ".into());
    assert!(
        matches!(prepare(&loaded, &context), Err(Error::Config { field, message, .. })
        if field == "http.params.trace.value" && message == "A value is required")
    );
    let disabled = request(&yaml.replace("required: true", "required: true, disabled: true"));
    assert!(prepare(&disabled, &context).is_ok());
}

#[tokio::test]
async fn sensitive_query_value_is_sent_but_masked_in_preview_and_test_scripts() {
    let reply = b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{}";
    let mut peer = server(reply, Stall::None).await;
    let yaml = basic_yaml(
        "runtime:\n  scripts:\n    - type: tests\n      code: 'return response.status === 200 && response.headers === undefined && response.json === undefined;'\n",
    ).replace(
        "/users'\n",
        "/users'\n  params:\n    - {name: trace, type: query, value: '{{label}}', sensitive: true}\n    - {name: trace, type: query, value: 'public'}\n",
    );
    let mut context = context(&peer.url);
    context
        .overrides
        .insert("label".into(), "private & value".into());
    let loaded = request(&yaml);
    let preview = nimblepost_core::resolve_request(&loaded, &context).unwrap();
    let label = preview
        .variables
        .iter()
        .find(|row| row.name == "label")
        .unwrap();
    assert!(label.sensitive && !label.missing && label.value.is_none());
    let response = nimblepost_core::run_request(&loaded, &context, true, &CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(response.status, 200);
    assert_eq!(response.assertions[0].status, "passed");
    let sent = (&mut peer.received).await.unwrap();
    assert!(
        String::from_utf8_lossy(&sent)
            .starts_with("GET /users?trace=private+%26+value&trace=public HTTP/")
    );
}

#[test]
fn unsupported_active_configuration_is_not_silently_ignored() {
    for extra in [
        "runtime:\n  scripts: [{type: before-request, code: 'throw 1'}]",
        "runtime:\n  assertions: [{expression: res.status, operator: equals, value: '200'}]",
        "settings: {timeout: -1}",
        "settings: {timeout: 1.5}",
        "settings: {maxRedirects: 21}",
        "settings: {encodeUrl: false}",
        "runtime:\n  variables: [{name: x, value: [{title: A, value: 'variant'}]}]",
    ] {
        assert!(
            prepare(&request(&basic_yaml(extra)), &context("http://localhost")).is_err(),
            "{extra}"
        );
    }
    let yaml = basic_yaml("").replace("  url:", "  unknown: secret\n  url:");
    let doc = Document::from_yaml("request.yml", &yaml).unwrap();
    assert_eq!(doc.original(), yaml);
    assert!(LoadedRequest::standalone(doc).is_err());
}

#[tokio::test]
async fn get_returns_status_duplicate_headers_and_binary_body() {
    let mut response = b"HTTP/1.1 404 Not Found\r\nContent-Length: 3\r\nSet-Cookie: a=1\r\nSet-Cookie: b=2\r\nConnection: close\r\n\r\n".to_vec();
    response.extend_from_slice(&[0, 255, 65]);
    let mut mock = server(&response, Stall::None).await;
    let result = run(&basic_yaml(""), &mock.url).await.unwrap();
    assert_eq!(result.status, 404);
    assert_eq!(result.body, [0, 255, 65]);
    assert_eq!(
        result
            .headers
            .iter()
            .filter(|header| header.name == "set-cookie")
            .count(),
        2
    );
    let sent = (&mut mock.received).await.unwrap();
    assert!(sent.starts_with(b"GET /users HTTP/1.1\r\n"));
}

#[tokio::test]
async fn post_interpolates_body_query_and_bearer_auth() {
    let mut mock = server(
        b"HTTP/1.1 201 Created\r\nContent-Length: 2\r\n\r\n{}",
        Stall::None,
    )
    .await;
    let yaml = "info: {name: Create, type: http}\nhttp:\n  method: POST\n  url: '{{ baseUrl }}/users?existing=1'\n  params:\n    - {name: tag, value: 'a b&c', type: query}\n    - {name: tag, value: second, type: query}\n    - {name: ignore, value: '{{missing}}', type: query, disabled: true}\n  auth: {type: bearer, token: '{{token}}'}\n  body: {type: json, data: '{\"name\":\"{{name}}\"}'}\n";
    let mut ctx = context(&mock.url);
    ctx.overrides.insert("token".into(), "private-token".into());
    ctx.overrides.insert("name".into(), "Ada".into());
    let prepared = prepare(&request(yaml), &ctx).unwrap();
    let result = execute(prepared, &CancellationToken::new()).await.unwrap();
    assert_eq!(result.status, 201);
    let sent = String::from_utf8((&mut mock.received).await.unwrap()).unwrap();
    assert!(sent.starts_with("POST /users?existing=1&tag=a+b%26c&tag=second HTTP/1.1"));
    assert!(sent.contains("authorization: Bearer private-token\r\n"));
    assert!(sent.contains("content-type: application/json\r\n"));
    assert!(sent.ends_with("{\"name\":\"Ada\"}"));
}

#[tokio::test]
async fn basic_and_api_key_auth_are_sent_and_manual_collisions_are_rejected() {
    for (auth, expected) in [
        (
            "{type: basic, username: user, password: pass}",
            "authorization: Basic dXNlcjpwYXNz\r\n",
        ),
        (
            "{type: apikey, key: X-Api-Key, value: key, placement: header}",
            "x-api-key: key\r\n",
        ),
        (
            "{type: apikey, key: api_key, value: 'a b', placement: query}",
            "GET /users?api_key=a+b HTTP/1.1\r\n",
        ),
    ] {
        let mut mock = server(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n", Stall::None).await;
        let yaml =
            basic_yaml("").replace("  method: GET", &format!("  auth: {auth}\n  method: GET"));
        assert_eq!(run(&yaml, &mock.url).await.unwrap().status, 200);
        let sent = String::from_utf8((&mut mock.received).await.unwrap()).unwrap();
        assert!(sent.contains(expected), "{sent}");
    }
    for yaml in [
        "info: {type: http}\nhttp: {method: GET, url: 'http://localhost', auth: {type: bearer, token: secret}, headers: [{name: authorization, value: manual}]}",
        "info: {type: http}\nhttp: {method: GET, url: 'http://localhost?key=manual', auth: {type: apikey, key: key, value: secret, placement: query}}",
        "info: {type: http}\nhttp: {method: GET, url: 'http://localhost', headers: [{name: Content-Length, value: '99'}]}",
        "info: {type: http}\nhttp: {method: POST, url: 'http://localhost', body: {type: json, data: '{invalid'}}",
    ] {
        assert!(prepare(&request(yaml), &ExecutionContext::default()).is_err());
    }
}

#[tokio::test]
async fn collection_environment_folder_request_and_override_precedence() {
    let mut mock = server(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n", Stall::None).await;
    let temp = TempCollection::new();
    temp.write("opencollection.yml", "opencollection: '1.0.0'\ninfo: {name: Test}\nrequest:\n  variables: [{name: baseUrl, value: 'http://collection.invalid'}, {name: limit, value: '1'}]\n  headers: [{name: Accept, value: old}, {name: X-Removed, value: old}]\n  settings: {http: {timeout: 5000}}\n");
    temp.write("users/folder.yml", "info: {name: Users, type: folder}\nrequest:\n  variables: [{name: baseUrl, value: 'http://folder.invalid'}, {name: limit, value: '2'}]\n");
    temp.write("environments/dev.yml", &format!("name: dev\nvariables:\n  - {{name: baseUrl, value: '{}'}}\n  - {{name: token, secret: true, type: string}}\n", mock.url));
    temp.write("users/list.yml", "info: {name: List, type: http}\nhttp:\n  method: GET\n  url: '{{baseUrl}}/users'\n  params: [{name: limit, value: '{{limit}}', type: query}]\n  headers:\n    - {name: ACCEPT, value: new}\n    - {name: x-removed, value: ignored, disabled: true}\n    - {name: X-Duplicate, value: one}\n    - {name: X-Duplicate, value: two}\nruntime:\n  variables: [{name: limit, value: '3'}]\nsettings: {timeout: inherit}\n");
    let loaded = load_request(&temp.0, "users/list.yml", Some("dev"))
        .await
        .unwrap();
    let before = std::fs::read(temp.0.join("users/list.yml")).unwrap();
    let prepared = prepare(&loaded, &ExecutionContext::default()).unwrap();
    assert_eq!(prepared.variable_origins()["baseUrl"].scope, "environment");
    assert_eq!(prepared.variable_origins()["limit"].scope, "request");
    assert!(prepared.variable_origins()["token"].secret);
    let result = execute(prepared, &CancellationToken::new()).await.unwrap();
    assert_eq!(result.status, 200);
    let sent = String::from_utf8((&mut mock.received).await.unwrap()).unwrap();
    assert!(sent.starts_with("GET /users?limit=3 HTTP/1.1"));
    assert!(sent.contains("accept: new\r\n"));
    assert!(!sent.contains("x-removed:"));
    assert_eq!(sent.matches("x-duplicate:").count(), 2);
    assert_eq!(
        before,
        std::fs::read(temp.0.join("users/list.yml")).unwrap()
    );
    let override_ctx = ExecutionContext {
        overrides: BTreeMap::from([("baseUrl".into(), "http://runtime.invalid".into())]),
        ..Default::default()
    };
    assert_eq!(
        prepare(&loaded, &override_ctx).unwrap().variable_origins()["baseUrl"].scope,
        "runtime"
    );
}

#[tokio::test]
async fn inherited_row_options_validate_effective_headers_and_environment_values() {
    let mut mock = server(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n", Stall::None).await;
    let temp = TempCollection::new();
    temp.write("opencollection.yml", "opencollection: '1.0.0'\ninfo: {name: Test}\nrequest:\n  variables:\n    - {name: quantity, value: {type: boolean, data: 'ignored'}, required: true}\n    - {name: shared, value: 'safe-fixture', sensitive: true}\n  headers:\n    - {name: X-Shadowed, value: '{{missing}}', required: true, sensitive: true}\n    - {name: X-Collection, value: '{{shared}}', required: true, sensitive: true}\n    - {name: X-Suppressed, value: '', required: true}\n");
    temp.write("items/folder.yml", "info: {name: Items, type: folder}\nrequest:\n  variables: [{name: quantity, value: {type: number, data: '42'}, required: true, sensitive: true}]\n  headers:\n    - {name: X-Shadowed, value: nearest, required: true}\n    - {name: X-Suppressed, value: '', disabled: true}\n    - {name: X-Folder, value: '{{quantity}}', required: true, sensitive: true}\n");
    temp.write(
        "environments/dev.yml",
        "name: dev\nvariables: [{name: quantity, value: '17'}]\n",
    );
    temp.write(
        "environments/bad.yml",
        "name: bad\nvariables: [{name: quantity, value: 'invalid'}]\n",
    );
    temp.write("items/list.yml", &basic_yaml(""));
    let context = context(&mock.url);

    let bad = load_request(&temp.0, "items/list.yml", Some("bad"))
        .await
        .unwrap();
    assert!(
        matches!(prepare(&bad, &context), Err(Error::Config { path, field, message })
        if path.ends_with("items/folder.yml") && field == "request.variables.quantity" && message == "Enter a number")
    );
    let good = load_request(&temp.0, "items/list.yml", Some("dev"))
        .await
        .unwrap();
    let inherited = nimblepost_core::inherited_variables(&good).unwrap();
    let quantity = inherited.iter().find(|row| row.name == "quantity").unwrap();
    assert!(quantity.sensitive && quantity.value.is_none() && quantity.scope == "environment");
    let preview = nimblepost_core::resolve_request(&good, &context).unwrap();
    assert!(!preview.variables.iter().any(|row| row.name == "missing"));
    for name in ["quantity", "shared"] {
        let row = preview
            .variables
            .iter()
            .find(|row| row.name == name)
            .unwrap();
        assert!(row.sensitive && row.value.is_none());
    }
    let prepared = prepare(&good, &context).unwrap();
    assert_eq!(
        execute(prepared, &CancellationToken::new())
            .await
            .unwrap()
            .status,
        200
    );
    let sent = String::from_utf8((&mut mock.received).await.unwrap()).unwrap();
    assert!(sent.contains("x-collection: safe-fixture\r\n"));
    assert!(sent.contains("x-folder: 17\r\n"));
    assert!(sent.contains("x-shadowed: nearest\r\n"));
    assert!(!sent.contains("x-suppressed:"));

    temp.write(
        "items/list.yml",
        &basic_yaml("runtime:\n  variables: [{name: quantity, value: 'local override'}]\n"),
    );
    let overridden = load_request(&temp.0, "items/list.yml", Some("bad"))
        .await
        .unwrap();
    assert!(prepare(&overridden, &context).is_ok());
}

#[tokio::test]
async fn timeout_applies_before_headers_and_while_reading_body() {
    for stage in [Stall::Headers, Stall::Body] {
        let mock = server(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nx", stage).await;
        let result = run(&basic_yaml("settings: {timeout: 80}"), &mock.url).await;
        assert!(matches!(result, Err(Error::Timeout { timeout_ms: 80 })));
    }
}

#[tokio::test]
async fn bruno_zero_timeout_keeps_the_nearest_inherited_timeout() {
    let temp = TempCollection::new();
    temp.write(
        "opencollection.yml",
        "opencollection: '1.0.0'\ninfo: {name: Test}\nrequest:\n  settings: {http: {timeout: 500}}\n",
    );
    temp.write(
        "users/folder.yml",
        "info: {name: Users, type: folder}\nrequest:\n  settings: {http: {timeout: 80}}\n",
    );
    temp.write("users/list.yml", &basic_yaml(BRUNO_SAVED_SETTINGS));
    let mock = server(
        b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nx",
        Stall::Body,
    )
    .await;
    let loaded = load_request(&temp.0, "users/list.yml", None).await.unwrap();
    let prepared = prepare(&loaded, &context(&mock.url)).unwrap();
    let cancel = CancellationToken::new();
    let result = tokio::time::timeout(Duration::from_secs(2), execute(prepared, &cancel))
        .await
        .unwrap();
    assert!(matches!(result, Err(Error::Timeout { timeout_ms: 80 })));
}

#[tokio::test]
async fn cancellation_applies_before_headers_and_while_reading_body() {
    for stage in [Stall::Headers, Stall::Body] {
        let during_body = matches!(stage, Stall::Body);
        let mut mock = server(b"HTTP/1.1 200 OK\r\nContent-Length: 6\r\n\r\nx", stage).await;
        let prepared = prepare(
            &request(&basic_yaml("settings: {timeout: 5000}")),
            &context(&mock.url),
        )
        .unwrap();
        let token = CancellationToken::new();
        let trigger = token.clone();
        let task = tokio::spawn(async move { execute(prepared, &token).await });
        tokio::time::timeout(Duration::from_secs(2), &mut mock.received)
            .await
            .unwrap()
            .unwrap();
        if during_body {
            (&mut mock.response_written).await.unwrap();
            // Let the HTTP task consume headers and reach the deliberately incomplete body.
            tokio::time::sleep(Duration::from_millis(20)).await;
            assert!(!task.is_finished());
        }
        trigger.cancel();
        let result = tokio::time::timeout(Duration::from_secs(2), task)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(result, Err(Error::Cancelled)));
    }
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let prepared = prepare(&request(&basic_yaml("")), &context("http://127.0.0.1:1")).unwrap();
    assert!(matches!(
        execute(prepared, &cancelled).await,
        Err(Error::Cancelled)
    ));
}

#[tokio::test]
async fn connection_failure_is_readable_and_does_not_leak_url_values() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    let yaml = basic_yaml("").replace("/users", "/users?token=TOP_SECRET");
    let mut history_url = None;
    let error = run_request_with_history(
        &request(&yaml),
        &context(&url),
        false,
        None,
        &CancellationToken::new(),
        false,
        Some(&mut history_url),
    )
    .await
    .err()
    .unwrap();
    assert!(matches!(error, Error::Network(NetworkError::Connect)));
    assert!(!format!("{error:?} {error}").contains("TOP_SECRET"));
    assert_eq!(history_url, Some(format!("{url}/users")));
}

#[tokio::test]
async fn oversized_and_truncated_bodies_are_errors() {
    let mock = server(
        b"HTTP/1.1 200 OK\r\nContent-Length: 16777217\r\n\r\n",
        Stall::Body,
    )
    .await;
    assert!(matches!(
        run(&basic_yaml(""), &mock.url).await,
        Err(Error::BodyTooLarge { .. })
    ));
    let mock = server(
        b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nx",
        Stall::None,
    )
    .await;
    assert!(matches!(
        run(&basic_yaml(""), &mock.url).await,
        Err(Error::Network(NetworkError::Response))
    ));
}

#[tokio::test]
async fn large_binary_receive_buffers_stay_within_the_body_limit() {
    let limit = 16 * 1024 * 1024;
    let payload = vec![0xfc; limit - 13];
    for chunked in [false, true] {
        let mut wire = if chunked {
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec()
        } else {
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                payload.len()
            )
            .into_bytes()
        };
        if chunked {
            for chunk in payload.chunks(63 * 1024 + 13) {
                wire.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
                wire.extend_from_slice(chunk);
                wire.extend_from_slice(b"\r\n");
            }
            wire.extend_from_slice(b"0\r\n\r\n");
        } else {
            wire.extend_from_slice(&payload);
        }
        let mock = server(&wire, Stall::None).await;
        let response = run(&basic_yaml("settings: {timeout: 10000}"), &mock.url)
            .await
            .unwrap();
        assert_eq!(response.body, payload);
        assert!(
            response.body.capacity() <= limit,
            "Receive capacity exceeded the body budget"
        );
    }
}

#[tokio::test]
async fn cross_origin_redirect_returns_3xx_without_sending_credentials_to_target() {
    for settings in ["", BRUNO_SAVED_SETTINGS] {
        let target = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let destination = format!("http://{}/target", target.local_addr().unwrap());
        let response =
            format!("HTTP/1.1 302 Found\r\nLocation: {destination}\r\nContent-Length: 0\r\n\r\n");
        let mut mock = server(response.as_bytes(), Stall::None).await;
        let yaml = basic_yaml(&format!(
            "  auth: {{type: apikey, key: X-Credential, value: test-only, placement: header}}\n{settings}"
        ));
        let result = tokio::time::timeout(Duration::from_secs(2), run(&yaml, &mock.url))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(result.status, 302);
        assert!(
            result.headers.iter().any(|header| {
                header.name == "location" && header.value == destination.as_bytes()
            })
        );
        let sent = String::from_utf8((&mut mock.received).await.unwrap()).unwrap();
        assert!(sent.contains("x-credential: test-only\r\n"));
        assert!(
            tokio::time::timeout(Duration::from_millis(100), target.accept())
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn file_loader_rejects_wrong_versions_missing_environments_and_path_escape() {
    let temp = TempCollection::new();
    temp.write(
        "opencollection.yml",
        "opencollection: '2.0.0'\ninfo: {name: Test}\n",
    );
    temp.write("request.yml", &basic_yaml(""));
    assert!(load_request(&temp.0, "request.yml", None).await.is_err());
    temp.write(
        "opencollection.yml",
        "opencollection: '1.0.0'\ninfo: {name: Test}\n",
    );
    assert!(load_request(&temp.0, "../request.yml", None).await.is_err());
    assert!(
        load_request(&temp.0, "request.yml", Some("missing"))
            .await
            .is_err()
    );
    temp.write("environments/a.yml", "name: dev\nvariables: []\n");
    temp.write("environments/b.yml", "name: dev\nvariables: []\n");
    assert!(
        load_request(&temp.0, "request.yml", Some("dev"))
            .await
            .is_err()
    );
    #[cfg(unix)]
    {
        let outside = TempCollection::new();
        outside.write("request.yml", &basic_yaml(""));
        std::os::unix::fs::symlink(outside.0.join("request.yml"), temp.0.join("escape.yml"))
            .unwrap();
        assert!(load_request(&temp.0, "escape.yml", None).await.is_err());
    }
}

#[tokio::test]
async fn examples_load_and_secrets_remain_outside_source_documents() {
    let root = repo().join("examples/basic-http");
    let loaded = load_request(&root, "users/create.yml", Some("local"))
        .await
        .unwrap();
    assert!(
        matches!(prepare(&loaded, &ExecutionContext::default()), Err(Error::MissingVariable { name, .. }) if name == "token")
    );
    let context = ExecutionContext {
        secrets: BTreeMap::from([("token".into(), "TOP_SECRET".into())]),
        ..Default::default()
    };
    let prepared = prepare(&loaded, &context).unwrap();
    assert!(prepared.variable_origins()["token"].secret);
    assert!(!loaded.request.original().contains("TOP_SECRET"));
    assert!(loaded.request.original().contains("{{token}}"));
    let mut override_ctx = ExecutionContext::default();
    override_ctx
        .overrides
        .insert("token".into(), "OTHER_SECRET".into());
    assert!(prepare(&loaded, &override_ctx).unwrap().variable_origins()["token"].secret);
    let loaded = load_request(&root, "users/list.yml", Some("local"))
        .await
        .unwrap();
    prepare(&loaded, &ExecutionContext::default()).unwrap();
}

#[test]
fn curl_import_preserves_literal_http_fields_and_curl_defaults() {
    use nimblepost_core::preview_curl_import;
    let source = concat!(
        "curl.exe -XPATCH \\\r\n",
        "  --url='https://example.test/items?k=one%20two&k=second' ",
        "-H'X-Repeat: first' --header='x-repeat: second' ",
        "-H 'Content-Type: text/plain' ",
        "--data-raw=\"dollar=\\$value; backslash=\\n; quoted=\\\"ok\\\"\""
    );
    let preview = preview_curl_import(source).unwrap();
    assert!(preview.omitted_credentials.is_empty());
    assert_eq!(
        preview.document["http"],
        serde_json::json!({
            "method": "PATCH",
            "url": "https://example.test/items?k=one%20two&k=second",
            "headers": [
                {"name": "X-Repeat", "value": "first"},
                {"name": "x-repeat", "value": "second"},
                {"name": "Content-Type", "value": "text/plain"}
            ],
            "body": {"type": "text", "data": r#"dollar=$value; backslash=\n; quoted="ok""#}
        })
    );
    assert_eq!(preview.document["settings"]["followRedirects"], false);

    let form = preview_curl_import("curl -d 'x=one&x=two' https://example.test").unwrap();
    assert_eq!(form.document["http"]["method"], "POST");
    assert_eq!(form.document["http"]["body"]["data"], "x=one&x=two");
    assert_eq!(
        form.document["http"]["headers"][0]["value"],
        "application/x-www-form-urlencoded"
    );

    let head = preview_curl_import("curl -I -- 'https://[::1]:1234/'").unwrap();
    assert_eq!(head.document["http"]["method"], "HEAD");

    let xml = preview_curl_import(
        "curl -H 'Content-Type: application/problem+xml; charset=utf-8' --data-binary '<a>café</a>' https://example.test"
    ).unwrap();
    assert_eq!(
        xml.document["http"]["body"],
        serde_json::json!({"type": "xml", "data": "<a>café</a>"})
    );

    let adjacent =
        preview_curl_import(r#"curl -d 'it'\''s literal $HOME `literal`' https://example.test"#)
            .unwrap();
    assert_eq!(
        adjacent.document["http"]["body"]["data"],
        "it's literal $HOME `literal`"
    );
    let literal_at = preview_curl_import("curl --data-raw @literal https://example.test").unwrap();
    assert_eq!(literal_at.document["http"]["body"]["data"], "@literal");
}

#[test]
fn curl_import_applies_shared_credential_rules_to_headers_and_query() {
    use nimblepost_core::preview_curl_import;

    let preview = preview_curl_import(
        "curl 'https://example.test/?page=2' -H 'X-Refresh-Token: fixture' -H 'X-Label: public'",
    )
    .unwrap();
    assert_eq!(preview.omitted_credentials, [3]);
    assert_eq!(
        preview.document["http"]["headers"],
        serde_json::json!([{"name":"X-Label","value":"public"}])
    );
    assert!(!serde_json::to_string(&preview).unwrap().contains("fixture"));
    let error = preview_curl_import("curl 'https://example.test/?client%5Fsecret=fixture'")
        .err()
        .expect("credential in URL must be rejected");
    assert_eq!(error.code, "secret-decision");
    assert!(!serde_json::to_string(&error).unwrap().contains("fixture"));
}

#[test]
fn curl_import_sanitizes_credentials_and_blocks_ambiguous_or_active_inputs() {
    use nimblepost_core::preview_curl_import;
    let source = "curl https://example.test -H 'Authorization: Bearer redacted-token'         -H 'X-Api-Key: redacted-api-key' -H 'Cookie: secret=redacted-cookie' -u 'redacted-user:pass'         --cookie 'x=redacted-cookie-option' --oauth2-bearer=redacted-bearer";
    let preview = preview_curl_import(source).unwrap();
    assert_eq!(preview.omitted_credentials, [3, 5, 7, 9, 11, 13]);
    assert!(
        !serde_json::to_string(&preview)
            .unwrap()
            .contains("redacted-")
    );

    for (source, expected) in [
        ("echo curl https://example.test", "invalid-source"),
        ("curl 'https://example.test", "invalid-source"),
        ("curl -X", "invalid-source"),
        ("curl https://example.test | cat", "unsupported-feature"),
        (
            "curl https://example.test; echo anything",
            "unsupported-feature",
        ),
        ("curl https://example.test > result", "unsupported-feature"),
        (
            "curl https://example.test\necho anything",
            "unsupported-feature",
        ),
        (
            "curl \"https://example.test/$(echo redacted-value)\"",
            "unsupported-feature",
        ),
        (
            "curl \"https://example.test/`echo redacted-value`\"",
            "unsupported-feature",
        ),
        ("curl https://example.test/$HOME", "unsupported-feature"),
        (
            "curl 'https://example.test/items/[1-2]'",
            "unsupported-feature",
        ),
        (
            "curl https://example.test https://other.test",
            "unsupported-feature",
        ),
        (
            "curl --config 'redacted-config' https://example.test",
            "unsupported-feature",
        ),
        (
            "curl -H @redacted-headers https://example.test",
            "unsupported-feature",
        ),
        (
            "curl --data-binary @redacted-content https://example.test",
            "unsupported-feature",
        ),
        (
            "curl -b redacted-file https://example.test",
            "unsupported-feature",
        ),
        (
            "curl -F 'file=@redacted-content' https://example.test",
            "unsupported-feature",
        ),
        (
            "curl '--proxy=redacted-url' https://example.test",
            "unsupported-feature",
        ),
        ("curl -L https://example.test", "unsupported-feature"),
        ("curl -d a -d b https://example.test", "unsupported-feature"),
        ("curl -I -d a https://example.test", "unsupported-feature"),
        (
            "curl -d '{{secret}}' https://example.test",
            "unsupported-feature",
        ),
        (
            "curl -H 'Content-Length: 100' https://example.test",
            "unsupported-feature",
        ),
        ("curl -H 'Accept:' https://example.test", "invalid-source"),
        (
            "curl -H 'X-Unsafe: a\r\nInjected: b' https://example.test",
            "invalid-source",
        ),
        (
            "curl --json not-json https://example.test",
            "invalid-source",
        ),
        ("curl 'file:///redacted-file'", "invalid-source"),
        (
            "curl 'https://example.test/#redacted-fragment'",
            "invalid-source",
        ),
        (
            "curl 'https://redacted-user:pass@example.test/'",
            "secret-decision",
        ),
        (
            "curl 'https://example.test/?access%5Ftoken=redacted-token'",
            "secret-decision",
        ),
    ] {
        let Err(error) = preview_curl_import(source) else {
            panic!("expected rejection for {source}");
        };
        assert_eq!(error.code, expected, "{source}");
        assert!(error.argument.is_some());
        assert!(!serde_json::to_string(&error).unwrap().contains("redacted-"));
    }

    for source in [
        " ".repeat(8 * 1024 * 1024 + 1),
        format!("curl https://example.test {}", "-H 'x: y' ".repeat(1_024)),
    ] {
        let Err(error) = preview_curl_import(&source) else {
            panic!("expected input limit");
        };
        assert_eq!(error.code, "limit");
    }
    let escaped_document = format!(
        "curl https://example.test -d '{}'",
        "\u{1}".repeat(2 * 1024 * 1024)
    );
    let Err(error) = preview_curl_import(&escaped_document) else {
        panic!("expected document size limit");
    };
    assert_eq!(error.message, "The imported request exceeds 8 MiB.");
}

#[tokio::test]
async fn curl_import_preserves_large_bodies_that_fit_in_yaml() {
    check_large_curl_body(format!("{}\n  \\tail\n\n", "\"".repeat(4_250_000))).await;
}

#[tokio::test]
async fn curl_import_keeps_literal_tabs_and_carriage_returns_in_large_bodies() {
    check_large_curl_body(format!("\t{}\r\n\\t\\\t\"\r", "x\t".repeat(3_000_000))).await;
}

async fn check_large_curl_body(payload: String) {
    use nimblepost_core::{create_request_from_draft, preview_curl_import};

    let mut mock = server(
        b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        Stall::None,
    )
    .await;
    let command = format!("curl --data-raw '{payload}' {}/payload", mock.url);
    let imported = preview_curl_import(&command).unwrap();
    assert!(imported.document["http"]["body"]["data"] == payload);

    let collection = tempfile::tempdir().unwrap();
    let root = collection.path();
    std::fs::write(
        root.join("opencollection.yml"),
        "opencollection: '1.0.0'\ninfo: {name: test}\n",
    )
    .unwrap();
    let draft = Document::from_request_draft(
        root.join("draft.yml"),
        imported.document.to_string().into(),
        &[],
    )
    .unwrap();
    let loaded = LoadedRequest::standalone(draft).unwrap();
    assert!(loaded.request.value()["http"]["body"]["data"] == payload);
    assert!(prepare(&loaded, &ExecutionContext::default()).is_ok());

    let saved = create_request_from_draft(
        root.to_owned(),
        String::new(),
        "Imported cURL".into(),
        imported.document,
    )
    .await
    .unwrap();
    assert!(saved.original().len() < 8 * 1024 * 1024);
    let loaded = load_request(root, "imported-curl.yml", None).await.unwrap();
    let request = prepare(&loaded, &ExecutionContext::default()).unwrap();
    assert_eq!(
        execute(request, &CancellationToken::new())
            .await
            .unwrap()
            .status,
        200
    );
    let received = (&mut mock.received).await.unwrap();
    let (_, body) = std::str::from_utf8(&received)
        .unwrap()
        .split_once("\r\n\r\n")
        .unwrap();
    assert!(body == payload);
}

#[tokio::test]
async fn imported_curl_round_trips_through_storage_and_http_without_exposing_source_credentials() {
    use nimblepost_core::{create_request_from_draft, preview_curl_import};

    let mut mock = server(
        b"HTTP/1.1 302 Found\r\nLocation: /redirect\r\nContent-Length: 0\r\n\r\n",
        Stall::None,
    )
    .await;
    let collection = tempfile::tempdir().unwrap();
    let root = collection.path();
    std::fs::write(
        root.join("opencollection.yml"),
        "opencollection: '1.0.0'\ninfo: {name: test}\n",
    )
    .unwrap();
    let payload = r#"{"nested":{"count":1}}"#;
    let command = format!(
        "curl '{}/items?tag=a%20b&tag=c' --json '{}' -H 'X-Repeat: first' -H 'X-Repeat: second' -H 'Authorization: Bearer secret-for-test'",
        mock.url, payload
    );
    let conversion = preview_curl_import(&command).unwrap();
    assert_eq!(conversion.omitted_credentials, [9]);
    assert_eq!(std::fs::read_dir(root).unwrap().count(), 1);
    assert!(matches!(
        mock.received.try_recv(),
        Err(oneshot::error::TryRecvError::Empty)
    ));
    let saved = create_request_from_draft(
        root.to_owned(),
        String::new(),
        "Imported cURL".into(),
        conversion.document,
    )
    .await
    .unwrap();
    assert!(!saved.original().contains("secret-for-test"));
    let loaded = load_request(root, "imported-curl.yml", None).await.unwrap();
    let request = prepare(&loaded, &ExecutionContext::default()).unwrap();
    let result = execute(request, &CancellationToken::new()).await.unwrap();
    assert_eq!(result.status, 302);
    let sent = String::from_utf8((&mut mock.received).await.unwrap()).unwrap();
    assert!(sent.starts_with("POST /items?tag=a%20b&tag=c HTTP/1.1\r\n"));
    assert!(sent.contains("x-repeat: first\r\nx-repeat: second\r\n"));
    assert!(sent.contains("content-type: application/json\r\n"));
    assert!(sent.contains("accept: application/json\r\n"));
    assert!(sent.ends_with(payload));
    assert!(!sent.contains("authorization:"));
}

#[test]
fn curl_allows_literal_tildes_within_words() {
    use nimblepost_core::preview_curl_import;
    let preview =
        preview_curl_import("curl https://example.test/~team -H 'X-Name: '~group").unwrap();
    assert_eq!(
        preview.document["http"]["url"],
        "https://example.test/~team"
    );
    assert_eq!(preview.document["http"]["headers"][0]["value"], "~group");
    assert!(preview_curl_import("curl --data-raw ~user https://example.test").is_err());
}

#[test]
fn curl_keeps_a_hash_inside_an_unquoted_word() {
    use nimblepost_core::preview_curl_import;
    let preview = preview_curl_import("curl --data-raw color=#fff https://example.test").unwrap();
    assert_eq!(preview.document["http"]["body"]["data"], "color=#fff");
    let rejected = preview_curl_import("curl https://example.test # trailing comment")
        .err()
        .unwrap();
    assert_eq!(rejected.code, "unsupported-feature");
}
