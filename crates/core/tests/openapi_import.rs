mod support;

use std::{
    fs,
    path::{Path, PathBuf},
};

use nimblepost_core::{
    CancellationToken, CollectionImportPlan, ExecutionContext, OpenApiSource, collection_index,
    execute, load_environment, load_request, prepare,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const YAML: &str = include_str!("../../../tests/fixtures/openapi/catalog.yaml");
const SHARED: &str = include_str!("../../../tests/fixtures/openapi/support/shared.yaml");
const JSON: &str = include_str!("../../../tests/fixtures/openapi/status.json");

fn ids(plan: &CollectionImportPlan) -> Vec<usize> {
    let preview = serde_json::to_value(plan.preview()).unwrap();
    preview["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["blocked"].is_null())
        .map(|row| row["id"].as_u64().unwrap() as usize)
        .collect()
}

fn server(source: &OpenApiSource, url: &str) -> usize {
    serde_json::to_value(source.catalog()).unwrap()["servers"]
        .as_array()
        .unwrap()
        .iter()
        .position(|server| server["url"] == url)
        .unwrap()
}

fn file(parent: &Path, name: &str, data: &str) -> PathBuf {
    let path = parent.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, data).unwrap();
    path
}

async fn request(root: &Path, suffix: &str) -> nimblepost_core::LoadedRequest {
    let index = collection_index(root).await.unwrap();
    let path = index
        .requests
        .iter()
        .find(|path| path.ends_with(suffix))
        .unwrap();
    load_request(
        root,
        Path::new(path),
        index.environments.first().map(String::as_str),
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn openapi_previews_large_bodies_using_their_generated_yaml_size() {
    let input = tempfile::tempdir().unwrap();
    let output = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let payload = "\"".repeat(4_250_000);
    for media in ["text/plain", "application/json"] {
        let source = format!(
            "openapi: 3.1.0\ninfo: {{title: Transfer, version: '1'}}\nservers:\n - url: https://example.test\npaths:\n /health:\n  get: {{}}\n /payload:\n  post:\n   requestBody:\n    required: true\n    content:\n     {media}:\n      schema: {{type: string}}\n      example: |-\n       {payload}\n"
        );
        let source =
            OpenApiSource::open(&file(input.path(), "large.yml", &source), &cancel).unwrap();
        let plan = source.preview(0, None, &cancel).unwrap();
        let preview = serde_json::to_value(plan.preview()).unwrap();
        let items = preview["items"].as_array().unwrap();
        assert_eq!(items.len(), 2);
        let get = items.iter().find(|item| item["method"] == "GET").unwrap();
        let post = items.iter().find(|item| item["method"] == "POST").unwrap();
        let get_id = get["id"].as_u64().unwrap() as usize;
        let post_id = post["id"].as_u64().unwrap() as usize;
        assert!(get["blocked"].is_null());

        if media == "text/plain" {
            assert!(post["blocked"].is_null());
            let root = plan
                .publish(
                    output.path(),
                    "text",
                    &[get_id, post_id],
                    true,
                    false,
                    &cancel,
                )
                .unwrap();
            let post = load_request(&root, post["path"].as_str().unwrap(), None)
                .await
                .unwrap();
            assert!(post.request.original().len() < 8 * 1024 * 1024);
            assert!(post.request.value()["http"]["body"]["data"] == payload);
            assert!(prepare(&post, &ExecutionContext::default()).is_ok());
        } else {
            assert!(post["blocked"].as_str().unwrap().contains("8 MiB"));
            assert_eq!(
                plan.publish(output.path(), "blocked", &[post_id], true, true, &cancel)
                    .unwrap_err()
                    .code,
                "invalid-selection"
            );
            let root = plan
                .publish(output.path(), "health", &[get_id], true, true, &cancel)
                .unwrap();
            assert_eq!(
                collection_index(root).await.unwrap().requests,
                [get["path"].as_str().unwrap()]
            );
        }
    }
}

#[tokio::test]
async fn openapi_reused_examples_are_bounded_by_expanded_data_size() {
    let input = tempfile::tempdir().unwrap();
    let output = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let payload = "\"".repeat(4_250_000);
    file(
        input.path(),
        "example.yml",
        &format!("value: |-\n {payload}\n"),
    );
    let mut spec = String::from(
        "openapi: 3.1.0\ninfo: {title: Reused, version: '1'}\nservers: [{url: 'https://example.test'}]\npaths:\n /health:\n  get: {}\n",
    );
    for index in 1..=8 {
        spec.push_str(&format!(
            " /chunk-{index}:\n  post:\n   requestBody:\n    content:\n     text/plain:\n      examples:\n       shared: {{$ref: example.yml}}\n"
        ));
        if index == 4 {
            let source =
                OpenApiSource::open(&file(input.path(), "api.yml", &spec), &cancel).unwrap();
            let plan = source.preview(0, None, &cancel).unwrap();
            let selected = ids(&plan);
            assert_eq!(selected.len(), 5);
            let root = plan
                .publish(output.path(), "reused", &selected, true, false, &cancel)
                .unwrap();
            let index = collection_index(&root).await.unwrap();
            assert_eq!(index.requests.len(), 5);
            for path in index.requests.iter().filter(|path| path.contains("chunk")) {
                let request = load_request(&root, path, None).await.unwrap();
                assert!(request.request.value()["http"]["body"]["data"] == payload);
            }
        }
    }
    let source = OpenApiSource::open(&file(input.path(), "api.yml", &spec), &cancel).unwrap();
    let Err(error) = source.preview(0, None, &cancel) else {
        panic!("expected expanded reference size limit");
    };
    assert_eq!(error.code, "limit");
    assert_eq!(error.message, "Resolved reference data exceeds 32 MiB.");
}

#[tokio::test]
async fn openapi_keeps_literal_tabs_and_carriage_returns_in_large_bodies() {
    let input = tempfile::tempdir().unwrap();
    let output = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let tabs = "x\t".repeat(3_000_000);
    let source = format!(
        "openapi: 3.1.0\ninfo: {{title: Tabs, version: '1'}}\nservers: [{{url: 'https://example.test'}}]\npaths:\n /health:\n  get: {{}}\n /payload:\n  post:\n   requestBody:\n    content:\n     text/plain:\n      example: \"{tabs}\\r\\n\\\\t\t\\r\"\n"
    );
    let source = OpenApiSource::open(&file(input.path(), "api.yml", &source), &cancel).unwrap();
    let plan = source.preview(0, None, &cancel).unwrap();
    let selected = ids(&plan);
    assert_eq!(selected.len(), 2);
    let root = plan
        .publish(output.path(), "with-tabs", &selected, true, false, &cancel)
        .unwrap();
    let post = request(&root, "-post--payload.yml").await;
    assert!(post.request.original().len() < 8 * 1024 * 1024);
    assert!(post.request.value()["http"]["body"]["data"] == format!("{tabs}\r\n\\t\t\r"));
    assert!(prepare(&post, &ExecutionContext::default()).is_ok());
}

#[tokio::test]
async fn openapi_round_trip_selects_servers_resolves_examples_and_runs_http() {
    let input = tempfile::tempdir().unwrap();
    let output = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let source_path = file(input.path(), "catalog.yaml", YAML);
    file(input.path(), "support/shared.yaml", SHARED);
    let source = OpenApiSource::open(&source_path, &cancel).unwrap();
    let base = server(&source, "https://staging.example.test/v1");
    let relative = server(&source, "/sandbox");
    let plan = source.preview(base, None, &cancel).unwrap();
    assert_eq!(ids(&plan).len(), 3);
    let preview = serde_json::to_value(plan.preview()).unwrap();
    assert_eq!(preview["requestCount"], 6);
    assert!(preview.to_string().contains("different server"));
    assert!(preview.to_string().contains("required parameter needs"));
    assert_eq!(fs::read_dir(output.path()).unwrap().count(), 0);
    assert_eq!(
        plan.publish(output.path(), "catalog", &ids(&plan), true, false, &cancel)
            .unwrap_err()
            .code,
        "review-required"
    );
    let root = plan
        .publish(output.path(), "catalog", &ids(&plan), true, true, &cancel)
        .unwrap();
    let loaded = request(&root, "-find-item.yml").await;
    assert_eq!(
        loaded.request.value()["http"]["url"],
        "https://staging.example.test/v1/items/A%2FB%20%235"
    );
    assert_eq!(
        loaded.request.value()["http"]["params"],
        json!([{"type":"query","name":"detail","value":"expanded"}])
    );
    assert_eq!(loaded.request.value()["http"]["headers"][0]["value"], "EU");
    assert_eq!(loaded.request.value()["http"]["auth"]["type"], "bearer");
    assert!(prepare(&loaded, &ExecutionContext::default()).is_err());
    let env = load_environment(&root, "Imported secrets").await.unwrap();
    assert!(
        env.value()["variables"]
            .as_array()
            .unwrap()
            .iter()
            .all(|v| v["secret"] == true && v.get("value").is_none())
    );
    let json_body = request(&root, "-publish-payload.yml").await;
    assert!(json_body.request.value()["http"].get("auth").is_none());
    assert_eq!(json_body.request.value()["http"]["method"], "POST");
    assert_eq!(
        json_body.request.value()["http"]["headers"][0]["value"],
        "application/example+json"
    );
    assert_eq!(
        serde_json::from_str::<Value>(
            json_body.request.value()["http"]["body"]["data"]
                .as_str()
                .unwrap()
        )
        .unwrap(),
        json!({"active": true,"count":2})
    );
    assert!(prepare(&json_body, &ExecutionContext::default()).is_ok());
    let xml = request(&root, "-xml-patch.yml").await;
    assert_eq!(
        xml.request.value()["http"]["body"],
        json!({"type":"xml","data":"<order enabled=\"true\"/>"})
    );
    assert_eq!(xml.request.value()["http"]["auth"]["placement"], "query");
    assert_eq!(
        plan.publish(output.path(), "catalog", &ids(&plan), true, true, &cancel)
            .unwrap_err()
            .code,
        "destination-exists"
    );
    assert_eq!(
        source.preview(relative, None, &cancel).err().unwrap().code,
        "invalid-server"
    );
    assert_eq!(
        source
            .preview(relative, Some("https://example.test/path"), &cancel)
            .err()
            .unwrap()
            .code,
        "invalid-server"
    );
    let tenant = source
        .preview(
            server(&source, "/tenant-api"),
            Some("https://example.test"),
            &cancel,
        )
        .unwrap();
    assert_eq!(ids(&tenant).len(), 1);
    let tenant_root = tenant
        .publish(output.path(), "tenant", &ids(&tenant), true, true, &cancel)
        .unwrap();
    let tenant = request(&tenant_root, "-tenant-status.yml").await;
    assert_eq!(
        tenant.request.value()["http"]["url"],
        "https://example.test/tenant-api/tenant"
    );
    assert_eq!(tenant.request.value()["http"]["method"], "HEAD");
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let plan = source.preview(relative, Some(&origin), &cancel).unwrap();
    assert_eq!(ids(&plan).len(), 1);
    let root = plan
        .publish(output.path(), "sandbox", &ids(&plan), true, true, &cancel)
        .unwrap();
    let plain = request(&root, "-plain-replacement.yml").await;
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut received = Vec::new();
        let mut bytes = [0; 1024];
        loop {
            let n = socket.read(&mut bytes).await.unwrap();
            received.extend_from_slice(&bytes[..n]);
            if n == 0 || received.ends_with(b"some words") {
                break;
            }
        }
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await
            .unwrap();
        String::from_utf8(received).unwrap()
    });
    let response = execute(
        prepare(&plain, &ExecutionContext::default()).unwrap(),
        &cancel,
    )
    .await
    .unwrap();
    assert_eq!(response.status, 200);
    let wire = server.await.unwrap().to_ascii_lowercase();
    assert!(wire.starts_with("put /sandbox/plain http/1.1"));
    assert!(wire.contains("content-type: text/plain"));
    assert_eq!(fs::read_to_string(source_path).unwrap(), YAML);
    assert_eq!(
        fs::read_to_string(input.path().join("support/shared.yaml")).unwrap(),
        SHARED
    );

    let source = OpenApiSource::open(&file(input.path(), "status.json", JSON), &cancel).unwrap();
    let plan = source
        .preview(server_id(&source), Some(&origin), &cancel)
        .unwrap();
    let status = plan
        .publish(output.path(), "status", &ids(&plan), true, true, &cancel)
        .unwrap();
    let status = request(&status, "-check-readiness.yml").await;
    assert_eq!(status.request.value()["http"]["params"][0]["value"], "4");
    assert!(prepare(&status, &ExecutionContext::default()).is_ok());
}

fn server_id(source: &OpenApiSource) -> usize {
    server(source, "/")
}

#[test]
fn openapi_checks_body_schema_rules_before_saving_examples() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let mut paths = serde_json::Map::new();
    for (path, schema, example) in [
        (
            "/tuple",
            json!({"type":"array","prefixItems":[{"$ref":"#/components/schemas/Secret"}]}),
            json!(["synthetic-tuple-value"]),
        ),
        (
            "/additional",
            json!({
                "type":"object",
                "additionalProperties":{"allOf":[{"x-secret":true}]}
            }),
            json!({"label":"synthetic-additional-value"}),
        ),
        (
            "/pattern",
            json!({"type":"object","patternProperties":{".*":{"format":"password"}}}),
            json!({"label":"synthetic-pattern-value"}),
        ),
        (
            "/private",
            json!({"writeOnly":true,"allOf":[{"$ref":"unused.json"}]}),
            json!("synthetic-private"),
        ),
        (
            "/safe",
            json!({"type":"array","prefixItems":[{"type":"string"}],"items":{"type":"integer"}}),
            json!(["public-label", 42]),
        ),
    ] {
        paths.insert(
            path.to_owned(),
            json!({
                "post": {
                    "requestBody":{"content":{"application/json":{"schema":schema,"example":example}}},
                    "responses":{"200":{"description":"OK"}}
                }
            }),
        );
    }
    let source = json!({
        "openapi":"3.1.1","info":{"title":"Body schema fixtures","version":"1"},
        "servers":[{"url":"https://example.test"}],"paths":paths,
        "components":{"schemas":{"Secret":{"type":"string","format":"password"}}}
    });
    let source = OpenApiSource::open(
        &file(dir.path(), "body-schemas.json", &source.to_string()),
        &cancel,
    )
    .unwrap();
    let plan = source.preview(0, None, &cancel).unwrap();
    let preview = serde_json::to_value(plan.preview()).unwrap();
    let items = preview["items"].as_array().unwrap();
    for (name, reason) in [
        ("POST /tuple", "contains a declared secret"),
        ("POST /additional", "contains a declared secret"),
        ("POST /pattern", "cannot be checked for credentials"),
        ("POST /private", "contains a declared secret"),
    ] {
        let item = items.iter().find(|item| item["name"] == name).unwrap();
        assert!(item["blocked"].as_str().unwrap().contains(reason));
    }
    assert!(!preview.to_string().contains("synthetic-"));
    let selection = ids(&plan);
    assert_eq!(selection.len(), 1);
    let root = plan
        .publish(dir.path(), "eligible-only", &selection, true, true, &cancel)
        .unwrap();
    let request =
        fs::read_to_string(root.join(items[selection[0]]["path"].as_str().unwrap())).unwrap();
    assert!(request.contains("public-label"));
    assert!(!request.contains("synthetic-"));
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
}

#[tokio::test]
async fn openapi_classifies_composed_scalar_parameters_before_publication() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let private = json!({"type":"string","allOf":[{"$ref":"rules.json#/label"}]});
    file(
        dir.path(),
        "rules.json",
        r#"{"label":{"anyOf":[{"oneOf":[{"format":"password"}]}]}}"#,
    );
    let spec = json!({
        "openapi":"3.1.1","info":{"title":"Parameters"},"servers":[{"url":"https://example.test"}],
        "paths":{
            "/ok":{"get":{"parameters":[
                {"in":"query","name":"label","required":true,"schema":private,"example":"fixture-private"},
                {"in":"header","name":"X-Label","required":true,"schema":{"oneOf":[{"writeOnly":true}]}},
                {"in":"query","name":"page","schema":{"allOf":[{"type":"string"}]},"example":"public"}
            ]}},
            "/{label}":{"get":{"parameters":[
                {"in":"path","name":"label","required":true,"schema":private,"example":"fixture-private"}
            ]}},
            "/conditional":{"get":{"parameters":[
                {"in":"query","name":"label","schema":{"anyOf":[{"if":{},"then":{"x-secret":true}}]},"example":"fixture-private"}
            ]}}
        }
    });
    let source =
        OpenApiSource::open(&file(dir.path(), "api.json", &spec.to_string()), &cancel).unwrap();
    let plan = source.preview(0, None, &cancel).unwrap();
    let preview = serde_json::to_value(plan.preview()).unwrap();
    let items = preview["items"].as_array().unwrap();
    let item = |name| items.iter().find(|row| row["name"] == name).unwrap();
    assert!(
        item("GET /{label}")["blocked"]
            .as_str()
            .unwrap()
            .contains("Credentials in path")
    );
    assert!(
        item("GET /conditional")["blocked"]
            .as_str()
            .unwrap()
            .contains("cannot be checked")
    );
    assert!(!preview.to_string().contains("fixture-private"));

    let selection = ids(&plan);
    assert_eq!(selection.len(), 1);
    let root = plan
        .publish(dir.path(), "out", &selection, true, true, &cancel)
        .unwrap();
    let ok = item("GET /ok");
    let loaded = load_request(
        &root,
        ok["path"].as_str().unwrap(),
        Some("Imported secrets"),
    )
    .await
    .unwrap();
    let names = ok["secretNames"].as_array().unwrap();
    assert_eq!(names.len(), 2);
    let environment = load_environment(&root, "Imported secrets").await.unwrap();
    let variables = &environment.value()["variables"];
    assert_eq!(variables.as_array().unwrap().len(), 2);
    for (name, row) in names.iter().zip(variables.as_array().unwrap()) {
        assert_eq!(row, &json!({"name":name,"type":"string","secret":true}));
    }
    let placeholder = |i: usize| format!("{{{{{}}}}}", names[i].as_str().unwrap());
    let http = &loaded.request.value()["http"];
    assert_eq!(http["params"][0]["value"], placeholder(0));
    assert_eq!(http["headers"][0]["value"], placeholder(1));
    assert_eq!(http["params"][1]["value"], "public");
    assert!(!loaded.request.original().contains("fixture-private"));
}

#[tokio::test]
async fn openapi_publishes_only_secrets_required_by_selected_requests() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let source_file = file(dir.path(), "catalog.yaml", YAML);
    file(dir.path(), "support/shared.yaml", SHARED);
    let source = OpenApiSource::open(&source_file, &cancel).unwrap();
    let plan = source
        .preview(
            server(&source, "https://staging.example.test/v1"),
            None,
            &cancel,
        )
        .unwrap();
    let preview = serde_json::to_value(plan.preview()).unwrap();
    let items = preview["items"].as_array().unwrap();
    let find = |name: &str| items.iter().find(|item| item["name"] == name).unwrap();
    let id = |item: &Value| item["id"].as_u64().unwrap() as usize;
    let bearer = find("Find item");
    let keyed = find("XML patch");
    let public = find("Publish payload");
    let bearer_name = bearer["secretNames"][0].as_str().unwrap();
    let keyed_name = keyed["secretNames"][0].as_str().unwrap();
    assert_ne!(bearer_name, keyed_name);
    assert!(public.get("secretNames").is_none());
    let selected = plan
        .publish(
            dir.path(),
            "one-secret",
            &[id(bearer), id(public)],
            true,
            true,
            &cancel,
        )
        .unwrap();
    let environment = load_environment(&selected, "Imported secrets")
        .await
        .unwrap();
    assert_eq!(
        environment.value()["variables"],
        json!([{"name":bearer_name,"secret":true,"type":"string"}])
    );
    let public_only = plan
        .publish(
            dir.path(),
            "public-only",
            &[id(public)],
            true,
            true,
            &cancel,
        )
        .unwrap();
    assert!(
        collection_index(&public_only)
            .await
            .unwrap()
            .environments
            .is_empty()
    );
    assert!(!public_only.join("environments").exists());
}

#[test]
fn openapi_blocks_unrepresentable_operations_and_unsafe_references() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let description = json!({
        "openapi":"3.1.1","info":{"title":"Blocked examples"},"servers":[{"url":"https://example.test"}],
        "paths":{
            "/dots/{name}":{"get":{"parameters":[{"in":"path","name":"name","required":true,"schema":{"type":"string"},"example":".."}]}},
            "/cycle":{"get":{"parameters":[{"$ref":"#/components/parameters/Loop"}]}},
            "/remote":{"$ref":"https://example.invalid/should-not-load.yaml"},
            "/escape":{"$ref":"%2e%2e/outside.yaml"},
            "/missing":{"get":{"parameters":[{"$ref":"#/missing"}]}},
            "/unsupported":{"get":{"security":[{"BadAuth":[]}]}},
            "/ambiguous":{"get":{"parameters":[{"name":"value","in":"query","style":"deepObject","example":"x"}]}},
            "/body-secret":{"post":{"requestBody":{"required":true,"content":{"application/json":{"example":{"password":"private-body"}}}}}},
            "/body-missing":{"post":{"requestBody":{"required":true,"content":{"application/json":{"schema":{"type":"object"}}}}}},
            "/basic":{"get":{"security":[{"Basic":[]}],"parameters":[{"name":"X-Api-Key","in":"header","example":"private-header"}]}},
            "/security-override":{"get":{"security":[]}},
        },
        "components":{"parameters":{"Loop":{"$ref":"#/components/parameters/Loop"}},"securitySchemes":{"BadAuth":{"type":"oauth2"},"Basic":{"type":"http","scheme":"basic"}}}
    });
    let path = file(dir.path(), "adversarial.json", &description.to_string());
    let source = OpenApiSource::open(&path, &cancel).unwrap();
    let plan = source.preview(0, None, &cancel).unwrap();
    let serialized = serde_json::to_string(plan.preview()).unwrap();
    assert_eq!(ids(&plan).len(), 2);
    for reason in [
        "cycle",
        "Path dot segments cannot be imported",
        "local relative",
        "leaves the selected",
        "missing value",
        "security scheme",
        "serialization",
        "credential fields",
        "required request body",
    ] {
        assert!(serialized.contains(reason), "{reason}: {serialized}");
    }
    assert!(
        !serialized.contains("private-body")
            && !serialized.contains("private-header")
            && !serialized.contains("should-not-load")
    );
    let root = plan
        .publish(dir.path(), "safe-export", &ids(&plan), true, true, &cancel)
        .unwrap();
    let files = fs::read_dir(&root)
        .unwrap()
        .filter_map(|file| {
            let path = file.unwrap().path();
            path.is_file().then(|| fs::read_to_string(path).unwrap())
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(!files.contains("private-header") && !files.contains("private-body"));
    assert!(files.contains("\"basic\"") && files.contains("__np_import_"));
}

#[test]
fn openapi_rejects_duplicate_keys_aliases_large_sources_and_cancelled_publication() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    for (name, data, error) in [
        (
            "dup.json",
            "{\"openapi\":\"3.1.0\",\"openapi\":\"3.1.0\"}".to_owned(),
            "invalid-source",
        ),
        (
            "dup.yml",
            "openapi: 3.1.0\nopenapi: 3.1.0".to_owned(),
            "invalid-source",
        ),
        (
            "alias.yml",
            "openapi: &x 3.1.0\ninfo: *x".to_owned(),
            "invalid-source",
        ),
        ("large.json", " ".repeat(8 * 1024 * 1024 + 1), "limit"),
        (
            "wrong.json",
            JSON.replace("3.1.1", "2.0"),
            "unsupported-version",
        ),
    ] {
        assert_eq!(
            OpenApiSource::open(&file(dir.path(), name, &data), &cancel)
                .err()
                .unwrap()
                .code,
            error
        );
    }
    let source = OpenApiSource::open(&file(dir.path(), "status.json", JSON), &cancel).unwrap();
    let plan = source
        .preview(0, Some("https://example.test"), &cancel)
        .unwrap();
    cancel.cancel();
    assert_eq!(
        source
            .preview(0, Some("https://example.test"), &cancel)
            .err()
            .unwrap()
            .code,
        "cancelled"
    );
    assert_eq!(
        plan.publish(dir.path(), "cancelled", &ids(&plan), true, true, &cancel)
            .unwrap_err()
            .code,
        "cancelled"
    );
    assert!(!dir.path().join("cancelled").exists());
}

#[cfg(unix)]
#[test]
fn openapi_refuses_linked_files_and_directories() {
    let source_dir = tempfile::tempdir().unwrap();
    let external = tempfile::tempdir().unwrap();
    let target = file(
        external.path(),
        "path.yaml",
        "get: {summary: External fixture}",
    );
    std::os::unix::fs::symlink(target, source_dir.path().join("linked.yaml")).unwrap();
    std::os::unix::fs::symlink(external.path(), source_dir.path().join("link-dir")).unwrap();
    let data = json!({"openapi":"3.1.1","info":{"title":"Local references"},"servers":[{"url":"https://example.test"}],"paths":{
        "/regular":{"get":{}},"/file":{"$ref":"linked.yaml"},"/folder":{"$ref":"link-dir/path.yaml"}
    }});
    let cancel = CancellationToken::new();
    let source = OpenApiSource::open(
        &file(source_dir.path(), "spec.json", &data.to_string()),
        &cancel,
    )
    .unwrap();
    let plan = source.preview(0, None, &cancel).unwrap();
    assert_eq!(ids(&plan).len(), 1);
    let preview = serde_json::to_string(plan.preview()).unwrap();
    assert_eq!(preview.matches("linked, or unreadable").count(), 4);
    assert!(!preview.contains("External fixture"));
}

#[tokio::test]
async fn openapi_api_keys_only_conflict_with_emitted_parameters() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    for placement in ["header", "query"] {
        let key = "X-Access";
        let name = if placement == "header" {
            "x-access"
        } else {
            key
        };
        let optional = json!({"in":placement,"name":name,"schema":{"type":"string"}});
        let mut emitted = optional.clone();
        emitted["example"] = json!("example");
        let spec = json!({
            "openapi":"3.1.0","info":{"title":"Key"},"servers":[{"url":"https://example.test"}],
            "components":{"securitySchemes":{"Access":{"type":"apiKey","in":placement,"name":key}}},
            "security":[{"Access":[]}],"paths":{
                "/omitted":{"get":{"parameters":[optional]}},
                "/emitted":{"get":{"parameters":[emitted]}}
            }
        });
        let source =
            OpenApiSource::open(&file(dir.path(), "api.json", &spec.to_string()), &cancel).unwrap();
        let plan = source.preview(0, None, &cancel).unwrap();
        let preview = serde_json::to_value(plan.preview()).unwrap();
        let items = preview["items"].as_array().unwrap();
        let omitted = items
            .iter()
            .find(|item| item["name"] == "GET /omitted")
            .unwrap();
        let emitted = items
            .iter()
            .find(|item| item["name"] == "GET /emitted")
            .unwrap();
        assert!(emitted["blocked"].as_str().unwrap().contains("conflicts"));
        assert_eq!(ids(&plan), [omitted["id"].as_u64().unwrap() as usize]);
        let root = plan
            .publish(dir.path(), placement, &ids(&plan), true, true, &cancel)
            .unwrap();
        let loaded = load_request(
            &root,
            omitted["path"].as_str().unwrap(),
            Some("Imported secrets"),
        )
        .await
        .unwrap();
        let http = &loaded.request.value()["http"];
        assert!(http["params"].is_null() && http["headers"].is_null());
        let secrets = omitted["secretNames"].as_array().unwrap();
        assert_eq!(secrets.len(), 1);
        let slot = secrets[0].as_str().unwrap();
        assert_eq!(
            http["auth"],
            json!({"type":"apikey","key":key,"placement":placement,"value":format!("{{{{{slot}}}}}")})
        );
        let mut ctx = ExecutionContext::default();
        ctx.secrets.insert(slot.into(), "test-key".into());
        prepare(&loaded, &ctx).unwrap();
    }
}

#[tokio::test]
async fn openapi_allows_at_in_route_and_server_path_segments() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let spec = json!({"openapi":"3.1.1","info":{"title":"Members"},"paths":{"/members/@me":{"get":{}}},
        "servers":[{"url":"https://example.test/@catalog"},{"url":"/{prefix}","variables":{"prefix":{"default":"@relative"}}},
                   {"url":"https://user@example.test/api"},{"url":"https://@example.test/api"},
                   {"url":"https://{host}/api","variables":{"host":{"default":"reader@example.test"}}}]});
    let source =
        OpenApiSource::open(&file(dir.path(), "api.json", &spec.to_string()), &cancel).unwrap();
    let catalog = serde_json::to_value(source.catalog()).unwrap();
    assert_eq!(catalog["servers"].as_array().unwrap().len(), 2);
    for (i, (url, path)) in [
        ("https://example.test/@catalog", "@catalog"),
        ("/@relative", "@relative"),
    ]
    .iter()
    .enumerate()
    {
        let plan = source
            .preview(server(&source, url), Some("https://example.test"), &cancel)
            .unwrap();
        assert_eq!(ids(&plan), [0]);
        let root = plan
            .publish(
                dir.path(),
                &format!("members-{i}"),
                &[0],
                true,
                true,
                &cancel,
            )
            .unwrap();
        let req = load_request(
            &root,
            &collection_index(&root).await.unwrap().requests[0],
            None,
        )
        .await
        .unwrap();
        assert_eq!(
            req.request.value()["http"]["url"],
            format!("https://example.test/{path}/members/@me")
        );
    }
}

#[tokio::test]
async fn openapi_simple_path_expansion_preserves_unreserved_bytes_on_the_wire() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let spec = json!({"openapi":"3.0.3","info":{"title":"Releases"},"servers":[{"url":format!("http://{}", listener.local_addr().unwrap())}],
      "paths":{"/releases/{id}":{"get":{"parameters":[{"in":"path","name":"id","required":true,"schema":{"type":"string"},"example":"release-2_1.0~rc/a #%"}]}}}});
    let source =
        OpenApiSource::open(&file(dir.path(), "api.json", &spec.to_string()), &cancel).unwrap();
    let plan = source.preview(0, None, &cancel).unwrap();
    let root = plan
        .publish(dir.path(), "release", &[0], true, true, &cancel)
        .unwrap();
    let req = load_request(
        &root,
        &collection_index(&root).await.unwrap().requests[0],
        None,
    )
    .await
    .unwrap();
    let prepared = prepare(&req, &Default::default()).unwrap();
    let line = support::received_request_line(&listener, prepared).await;
    assert_eq!(
        line,
        "GET /releases/release-2_1.0~rc%2Fa%20%23%25 HTTP/1.1\r\n"
    );
}

#[tokio::test]
async fn openapi_expands_servers_and_composite_parameters_before_validating_paths() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let parameter = json!({"in":"path","name":"suffix","required":true,"schema":{"type":"string"},"example":"."});
    let empty =
        json!({"in":"path","name":"empty","required":true,"schema":{"type":"string"},"example":""});
    let operation = json!({"get":{"parameters":[parameter]}});
    let spec = json!({
        "openapi":"3.1.1","info":{"title":"Releases"},
        "servers":[
            {"url":"/rpc:v2"}, {"url":"rpc/v2:archive"},
            {"url":format!("{origin}{{basePath}}"),"variables":{"basePath":{"default":"","enum":["","/v2"]}}},
            {"url":"ftp://example.test"}, {"url":"https:missing-authority"}, {"url":"//example.test"},
            {"url":"https://{host}/api","variables":{"host":{"default":""}}},
            {"url":"https://example.test{basePath}","variables":{"basePath":{"default":"","enum":["/v2"]}}}
        ],
        "paths":{
            "/release/v1{suffix}0{empty}": {"get":{"parameters":[parameter, empty]}},
            "/{empty}/status": {"get":{"parameters":[empty]}},
            "/dot/{suffix}": operation, "/dot/.{suffix}": operation, "/dot/%2e{suffix}": operation
        }
    });
    let source =
        OpenApiSource::open(&file(dir.path(), "api.json", &spec.to_string()), &cancel).unwrap();
    let catalog = serde_json::to_value(source.catalog()).unwrap();
    assert_eq!(catalog["servers"].as_array().unwrap().len(), 3);
    for (index, (url, prefix)) in [
        ("/rpc:v2", "/rpc:v2"),
        ("/rpc/v2:archive", "/rpc/v2:archive"),
        (origin.as_str(), ""),
    ]
    .into_iter()
    .enumerate()
    {
        let plan = source
            .preview(server(&source, url), Some(&origin), &cancel)
            .unwrap();
        let compatible = ids(&plan);
        assert_eq!(compatible.len(), 1);
        let root = plan
            .publish(
                dir.path(),
                &format!("release-{index}"),
                &compatible,
                true,
                true,
                &cancel,
            )
            .unwrap();
        let loaded = load_request(
            &root,
            &collection_index(&root).await.unwrap().requests[0],
            None,
        )
        .await
        .unwrap();
        let line = support::received_request_line(
            &listener,
            prepare(&loaded, &Default::default()).unwrap(),
        )
        .await;
        assert_eq!(line, format!("GET {prefix}/release/v1.0 HTTP/1.1\r\n"));
    }
}

#[test]
fn catalog_only_lists_servers_inherited_by_operations() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let mut spec = json!({"openapi":"3.1.1","info":{"title":"Servers"},"paths":{
        "/a":{"get":{"servers":[{"url":"https://used.test"}]}},
        "/b":{"servers":[{"url":"https://used.test"}],"post":{}}
    }});
    for root in [Value::Null, json!([{"url":"https://unused.test"}])] {
        if !root.is_null() {
            spec["servers"] = root;
        }
        let path = file(dir.path(), "servers.json", &spec.to_string());
        let source = OpenApiSource::open(&path, &cancel).unwrap();
        assert_eq!(
            serde_json::to_value(source.catalog()).unwrap()["servers"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            ids(&source
                .preview(server(&source, "https://used.test"), None, &cancel)
                .unwrap())
            .len(),
            2
        );
    }
    spec["paths"]["/c"] = json!({"get":{}});
    let path = file(dir.path(), "mixed.json", &spec.to_string());
    let source = OpenApiSource::open(&path, &cancel).unwrap();
    assert_eq!(
        ids(&source
            .preview(server(&source, "https://unused.test"), None, &cancel)
            .unwrap())
        .len(),
        1
    );
}

#[tokio::test]
async fn published_openapi_examples_preserve_exact_numeric_values() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let expected = r#"{"amount":1234567890123456.78,"id":18446744073709551617}"#;
    // JSON is also YAML. Opening the same bytes through both readers exercises
    // each decoder up to the body stored in the published request.
    for extension in ["json", "yaml"] {
        let spec = r#"{"openapi":"3.1.1","info":{"title":"Exact"},"paths":{"/quote":{"post":{"summary":"Quote","requestBody":{"required":true,"content":{"application/json":{"example":EXAMPLE}}}}}}}"#.replace("EXAMPLE",expected);
        let path = file(dir.path(), &format!("exact.{extension}"), &spec);
        let source = OpenApiSource::open(&path, &cancel).unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let plan = source.preview(0, Some(&origin), &cancel).unwrap();
        let root = plan
            .publish(dir.path(), extension, &ids(&plan), true, true, &cancel)
            .unwrap();
        let loaded = request(&root, "-quote.yml").await;
        assert_eq!(loaded.request.value()["http"]["body"]["data"], expected);
        let receive = async {
            use tokio::io::{AsyncBufReadExt, BufReader};
            let (socket, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(socket);
            let mut length = None;
            let mut line = String::new();
            loop {
                line.clear();
                assert!(reader.read_line(&mut line).await.unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    length = Some(value.trim().parse::<usize>().unwrap());
                }
            }
            assert_eq!(length, Some(expected.len()));
            let mut body = vec![0; expected.len()];
            reader.read_exact(&mut body).await.unwrap();
            assert_eq!(body, expected.as_bytes());
            reader
                .get_mut()
                .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                .await
                .unwrap();
        };
        let prepared = prepare(&loaded, &ExecutionContext::default()).unwrap();
        let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
            tokio::join!(execute(prepared, &cancel), receive)
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap().status, 204);
    }
}

#[test]
fn an_unresolvable_path_reports_its_cause_without_offering_a_server() {
    let dir = tempfile::tempdir().unwrap();
    let path = file(
        dir.path(),
        "broken.json",
        r##"{"openapi":"3.1.1","info":{"title":"Broken"},"paths":{"/broken":{"$ref":"#/components/pathItems/missing"}}}"##,
    );
    let error = OpenApiSource::open(&path, &CancellationToken::new())
        .err()
        .unwrap();
    assert_eq!(error.message, "A JSON pointer refers to a missing value.");
}

#[tokio::test]
async fn local_yaml_sequences_and_parameter_overrides_preserve_order() {
    let dir = tempfile::tempdir().unwrap();
    let first =
        json!({"name":"first","in":"query","schema":{"type":"string"},"example":"inherited"});
    file(
        dir.path(),
        "parameters.yaml",
        "- name: first\n  in: query\n  schema: {type: string}\n  example: inherited\n",
    );
    file(dir.path(), "parameters.json", &json!([first]).to_string());
    file(
        dir.path(),
        "duplicate.yaml",
        "- name: first\n  name: duplicate\n",
    );
    let param = |name, example| json!({"name":name,"in":"query","schema":{"type":"string"},"example":example});
    let operation =
        json!({"parameters":[param("third", "local-only"), param("first", "override")]});
    let spec = json!({
        "openapi":"3.1.0","info":{"title":"Parameters","version":"1"},
        "servers":[{"url":"https://example.test"}],
        "paths":{
            "/yaml":{"parameters":[{"$ref":"parameters.yaml#/0"},param("second","unchanged")],"get":operation},
            "/json":{"parameters":[{"$ref":"parameters.json#/0"},param("second","unchanged")],"get":operation},
            "/duplicate":{"parameters":[{"$ref":"duplicate.yaml#/0"}],"get":operation}
        }
    });
    let cancel = CancellationToken::new();
    let path = file(dir.path(), "openapi.json", &spec.to_string());
    let source = OpenApiSource::open(&path, &cancel).unwrap();
    let plan = source.preview(0, None, &cancel).unwrap();
    assert_eq!(ids(&plan), [1, 2]);
    assert!(OpenApiSource::open(&dir.path().join("parameters.yaml"), &cancel).is_err());
    let root = plan
        .publish(dir.path(), "orders", &ids(&plan), true, true, &cancel)
        .unwrap();
    for suffix in ["get--yaml.yml", "get--json.yml"] {
        let loaded = request(&root, suffix).await;
        assert_eq!(
            loaded.request.value()["http"]["params"],
            json!([
                {"name":"first","type":"query","value":"override"},
                {"name":"second","type":"query","value":"unchanged"},
                {"name":"third","type":"query","value":"local-only"}
            ])
        );
    }
}

#[tokio::test]
async fn openapi_publishes_absolute_and_relative_server_paths_with_empty_segments() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let absolute = format!("{origin}/tenant//");
    let spec = json!({
        "openapi":"3.1.1",
        "info":{"title":"Catalog","version":"1"},
        "servers":[{"url":absolute},{"url":"/reports/"},{"url":"/"}],
        "paths":{"/catalog":{"get":{"responses":{"200":{"description":"OK"}}}}}
    });
    let path = file(dir.path(), "catalog.json", &spec.to_string());
    let source = OpenApiSource::open(&path, &cancel).unwrap();
    for (name, server_url, target) in [
        ("absolute", absolute.as_str(), "/tenant///catalog"),
        ("relative", "/reports/", "/reports//catalog"),
        ("root", "/", "/catalog"),
    ] {
        let plan = source
            .preview(server(&source, server_url), Some(&origin), &cancel)
            .unwrap();
        let root = plan
            .publish(dir.path(), name, &[0], true, true, &cancel)
            .unwrap();
        let loaded = request(&root, "get--catalog.yml").await;
        assert_eq!(
            loaded.request.value()["http"]["url"],
            format!("{origin}{target}")
        );
        let wire = support::received_request_line(
            &listener,
            prepare(&loaded, &Default::default()).unwrap(),
        )
        .await;
        assert_eq!(wire, format!("GET {target} HTTP/1.1\r\n"));
    }
}
