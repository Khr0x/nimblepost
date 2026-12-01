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
fn openapi_blocks_unrepresentable_operations_and_unsafe_references() {
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let description = json!({
        "openapi":"3.1.1","info":{"title":"Blocked examples"},"servers":[{"url":"https://example.test"}],
        "paths":{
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
