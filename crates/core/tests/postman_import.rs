mod support;

use std::{fs, path::Path};

use nimblepost_core::{
    CancellationToken, Document, ExecutionContext, FieldEdit, PostmanPlan, collection_index,
    execute, inherited_variables, load_environment, load_request, prepare, preview_postman_import,
};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const COLLECTION: &str = include_str!("../../../tests/fixtures/postman/collection.json");
const ENVIRONMENT: &str = include_str!("../../../tests/fixtures/postman/environment.json");

fn preview(source: &str, environment: Option<&str>) -> PostmanPlan {
    preview_postman_import(source, environment, &CancellationToken::new()).unwrap()
}

fn report(plan: &PostmanPlan) -> Value {
    serde_json::to_value(plan.preview()).unwrap()
}

fn compatible(report: &Value) -> Vec<usize> {
    report["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|item| item["kind"] == "request" && item["blocked"].is_null())
        .map(|item| item["id"].as_u64().unwrap() as usize)
        .collect()
}

fn assert_sanitized(source: &str) {
    for hidden in [
        "private-query",
        "private-cookie",
        "private-user",
        "private-password",
        "private-key",
        "private-inherited-bearer",
        "private-marked",
        "ignored-source-script",
        "/never/read/this/file",
    ] {
        assert!(!source.contains(hidden), "found fixture sentinel {hidden}");
    }
}

#[tokio::test]
async fn postman_round_trip_preserves_http_scopes_and_runtime_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let source = COLLECTION.replace("127.0.0.1:1", &listener.local_addr().unwrap().to_string());
    let plan = preview(&source, Some(ENVIRONMENT));
    let review = report(&plan);
    assert_eq!(
        (
            review["requestCount"].as_u64(),
            review["folderCount"].as_u64()
        ),
        (Some(6), Some(3))
    );
    assert_eq!(review["environment"], "Development");
    assert_eq!(compatible(&review), [2, 3, 4, 5]);
    assert!(review["diagnostics"].as_array().unwrap().iter().any(|d| {
        d["message"]
            .as_str()
            .unwrap()
            .contains("active Postman script")
    }));
    assert!(
        review["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["message"].as_str().unwrap().contains("Only raw"))
    );
    assert_sanitized(&review.to_string());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    let root = plan
        .publish(
            dir.path(),
            "imported",
            &compatible(&review),
            true,
            true,
            &CancellationToken::new(),
        )
        .unwrap();
    let index = collection_index(&root).await.unwrap();
    assert_eq!(index.name, "Postman migration fixture");
    assert_eq!(index.environments, ["Development"]);
    assert_eq!(index.folder_names["00001-team-apis"], "Team APIs");
    assert_eq!(index.folder_names["00001-team-apis/00001-events"], "Events");
    assert_eq!(index.requests.len(), 4);
    assert!(
        index
            .folders
            .iter()
            .any(|path| path.ends_with("00001-team-apis/00001-events"))
    );
    let path = index
        .requests
        .iter()
        .find(|p| p.ends_with("-publish-event.yml"))
        .unwrap();
    let loaded = load_request(&root, Path::new(path), Some("Development"))
        .await
        .unwrap();
    let value = loaded.request.value();
    assert_eq!(value["http"]["params"][2]["disabled"], true);
    assert_eq!(value["http"]["params"][3]["type"], "query");
    assert_eq!(value["http"]["auth"]["token"], "{{session}}");
    assert_eq!(value["http"]["body"]["type"], "json");
    assert_sanitized(loaded.request.original());
    assert_sanitized(&fs::read_to_string(root.join("opencollection.yml")).unwrap());
    assert_sanitized(
        load_environment(&root, "Development")
            .await
            .unwrap()
            .original(),
    );
    let vars = inherited_variables(&loaded).unwrap();
    assert!(vars.iter().any(|row| row.name == "session"
        && row.secret
        && row.value.is_none()
        && row.scope == "environment"));
    assert!(
        vars.iter()
            .any(|row| row.name == "baseUrl" && row.scope == "collection")
    );
    assert!(vars.iter().all(|row| row.name != "disabledValue"));
    let edited = loaded
        .request
        .edited(
            nimblepost_core::DocumentKind::HttpRequest,
            &[FieldEdit {
                path: vec!["info".into(), "name".into()],
                value: Some(json!("Edited request")),
            }],
        )
        .unwrap();
    assert_eq!(edited.value()["info"]["name"], "Edited request");
    assert_eq!(edited.value()["http"], value["http"]);

    assert!(prepare(&loaded, &ExecutionContext::default()).is_err());
    let mut context = ExecutionContext::default();
    context
        .secrets
        .insert("session".into(), "runtime-session".into());
    for (slot, value) in [
        ("__np_import_3_1", "runtime-key"),
        ("__np_import_3_2", "runtime-cookie"),
    ] {
        context.secrets.insert(slot.into(), value.into());
    }
    let request = prepare(&loaded, &context).unwrap();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        let mut received = Vec::new();
        let mut buf = [0; 1024];
        loop {
            let count = socket.read(&mut buf).await.unwrap();
            received.extend_from_slice(&buf[..count]);
            if count == 0 || received.ends_with(b"\"ok\":true}}") {
                break;
            }
        }
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
            .await
            .unwrap();
        String::from_utf8(received).unwrap()
    });
    let response = execute(request, &CancellationToken::new()).await.unwrap();
    assert_eq!(response.status, 200);
    let received = server.await.unwrap().to_ascii_lowercase();
    assert!(received.starts_with("post /events?tag=first&tag=second&api_key=runtime-key "));
    assert!(received.contains("authorization: bearer runtime-session"));
    assert!(received.contains("cookie: runtime-cookie"));
    assert!(received.find("x-label: first") < received.find("x-label: second"));
    assert!(received.contains("\"region\":\"environment\""));

    for (name, auth_type) in [
        ("public-status", None),
        ("profile-credentials", Some("basic")),
        ("keyed-service", Some("apikey")),
    ] {
        let path = index
            .requests
            .iter()
            .find(|p| p.ends_with(&format!("-{name}.yml")))
            .unwrap();
        let request = Document::read(root.join(path)).await.unwrap();
        let value = &request.value()["http"]["auth"];
        assert_eq!(value["type"].as_str(), auth_type);
        assert_sanitized(request.original());
        if auth_type.is_none() {
            let public = load_request(&root, Path::new(path), None).await.unwrap();
            assert!(prepare(&public, &ExecutionContext::default()).is_ok());
        }
    }
}

#[test]
fn postman_rejects_bad_sources_and_preserves_existing_or_unselected_files() {
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let valid = CancellationToken::new();
    for (source, code) in [
        ("{\"info\":{},\"info\":{}}".to_owned(), "invalid-source"),
        (
            format!("{}null{}", "[".repeat(65), "]".repeat(65)),
            "invalid-source",
        ),
        (
            COLLECTION.replace("v2.1.0", "v2.0.0"),
            "unsupported-version",
        ),
        (" ".repeat(8 * 1024 * 1024 + 1), "limit"),
    ] {
        let issue = preview_postman_import(&source, None, &valid).err().unwrap();
        assert_eq!(issue.code, code);
    }
    assert_eq!(
        preview_postman_import(
            COLLECTION,
            Some(r#"{"name":"globals","values":[],"_postman_variable_scope":"globals"}"#),
            &valid
        )
        .err()
        .unwrap()
        .code,
        "invalid-source"
    );
    assert_eq!(
        preview_postman_import(COLLECTION, None, &cancelled)
            .err()
            .unwrap()
            .code,
        "cancelled"
    );

    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("source.json");
    fs::write(&original, COLLECTION).unwrap();
    let plan = preview(&fs::read_to_string(&original).unwrap(), Some(ENVIRONMENT));
    let put = |folder, ids: &[usize], approve, cancel: &CancellationToken| {
        plan.publish(dir.path(), folder, ids, true, approve, cancel)
    };
    assert_eq!(
        put("unused", &[2], false, &valid).unwrap_err().code,
        "review-required"
    );
    assert_eq!(
        put("unused", &[2, 2], true, &valid).unwrap_err().code,
        "invalid-selection"
    );
    assert_eq!(
        put("unused", &[7], true, &valid).unwrap_err().code,
        "invalid-selection"
    );
    assert_eq!(
        put("../escape", &[2], true, &valid).unwrap_err().code,
        "invalid-path"
    );
    assert_eq!(
        put("cancelled", &[2], true, &cancelled).unwrap_err().code,
        "cancelled"
    );
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    assert_eq!(
        put("source.json", &[2], true, &valid).unwrap_err().code,
        "invalid-path"
    );
    fs::write(dir.path().join("taken"), "existing").unwrap();
    assert_eq!(
        put("taken", &[2], true, &valid).unwrap_err().code,
        "destination-exists"
    );
    assert_eq!(
        fs::read_to_string(dir.path().join("taken")).unwrap(),
        "existing"
    );
    let root = put("selected", &[2], true, &valid).unwrap();
    assert_eq!(
        put("selected", &[3], true, &valid).unwrap_err().code,
        "destination-exists"
    );
    assert_eq!(
        plan.publish(&root, "nested", &[2], true, true, &valid)
            .unwrap_err()
            .code,
        "invalid-path"
    );
    let requests = root.join("00001-team-apis/00001-events");
    assert!(requests.join("00001-publish-event.yml").is_file());
    assert!(!requests.join("00002-public-status.yml").exists());
    assert_eq!(fs::read_to_string(original).unwrap(), COLLECTION);
    assert!(fs::read_dir(dir.path()).unwrap().all(|entry| {
        !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with(".nimblepost-import")
    }));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.path().join("missing"), dir.path().join("link")).unwrap();
        assert_eq!(
            put("link", &[2], true, &valid).unwrap_err().code,
            "destination-exists"
        );
        assert!(!dir.path().join("missing").exists());
    }
}

#[test]
fn postman_reports_dynamic_inputs_and_ambiguous_queries() {
    let schema = json!({"name":"Adversarial fixtures", "schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"});
    let source = json!({"info":schema,"item":[
        {"name":"Dynamic", "request":{"method":"GET", "url":"https://example.test/{{$randomUUID}}"}},
        {"name":"Conflicting", "request":{"method":"GET", "url":{"raw":"https://example.test/?tag=one", "query":[{"key":"tag","value":"two"}]}}},
        {"name":"Userinfo", "request":{"method":"GET", "url":"https://private-user:private-password@example.test"}},
        {"name":"Unsupported auth", "request":{"method":"GET", "url":"https://example.test/", "auth":{"type":"oauth2"}}},
        {"name":"Template URL", "request":{"method":"GET", "url":"{{ baseUrl }}/path?q=a%20b", "header":[{"key":"Authorization","value":"{{ session }}"}]}},
        {"name":"Encoded literal disagrees with a raw template","request":{"method":"GET","url":{"raw":"https://example.test/?tag={{term}}","query":[{"key":"tag","value":"%7B%7Bterm%7D%7D"}]}}}
    ]});
    let plan = preview(&source.to_string(), None);
    let review = report(&plan);
    assert_eq!(compatible(&review), [4]);
    let reasons = review["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["message"].as_str().unwrap())
        .collect::<Vec<_>>();
    for category in [
        "placeholder",
        "disagree",
        "Credentials embedded",
        "authentication type",
    ] {
        assert!(
            reasons.iter().any(|reason| reason.contains(category)),
            "{category}: {reasons:?}"
        );
    }
    assert!(
        review["variables"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["name"] == "session" && row["secret"] == true)
    );
    assert_sanitized(&review.to_string());
}

#[tokio::test]
async fn postman_raw_query_preserves_encoded_literals_and_real_templates_on_the_wire() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}/", listener.local_addr().unwrap());
    let literal = "tag=%7B%7Bdemo%7D%7D&plus=A%2BB";
    let mixed = format!("{literal}&space=end &tag={{{{term}}}}&api%5Fkey=%7B%7Bprivate%7D%7D");
    let item = |name, query| json!({"name":name,"request":{"method":"GET","url":format!("{base}?{query}")}});
    let source = json!({
        "info":{"name":"Queries","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "variable":[{"key":"term","value":"a&b"}],
        "item":[item("Literal",literal),item("Mixed",&mixed),
            item("Unrepresentable","tag={{term}}&tag=%7B%7Bdemo%7D%7D"),
            {"name":"Conflicting rows","request":{"method":"GET","url":{"raw":format!("{base}?{literal}"),"query":[{"key":"tag","value":"{{demo}}"},{"key":"plus","value":"A+B"}]}}}
        ]
    });
    let cancel = CancellationToken::new();
    let plan = preview(&source.to_string(), None);
    let review = report(&plan);
    assert_eq!(compatible(&review), [0, 1]);
    for row in &review["items"].as_array().unwrap()[2..] {
        assert!(row["blocked"].as_str().unwrap().contains("literal braces"));
    }
    let root = plan
        .publish(dir.path(), "import", &[0, 1], true, true, &cancel)
        .unwrap();
    let env = load_environment(&root, "Imported secrets").await.unwrap();
    let declarations = env.value()["variables"].as_array().unwrap();
    assert_eq!(declarations.len(), 1);
    let slot = declarations[0]["name"].as_str().unwrap();
    assert!(slot.starts_with("__np_import_"));
    assert_eq!(
        declarations[0],
        json!({"name":slot,"secret":true,"type":"string"})
    );
    for (i, expected) in [
        literal.to_owned(),
        format!("{literal}&space=end%20&tag=a%26b&api_key=runtime"),
    ]
    .iter()
    .enumerate()
    {
        let row = &review["items"][i];
        let loaded = load_request(
            &root,
            row["path"].as_str().unwrap(),
            Some("Imported secrets"),
        )
        .await
        .unwrap();
        let mut ctx = ExecutionContext::default();
        if i == 1 {
            assert!(!loaded.request.original().contains("private"));
            ctx.secrets.insert(slot.into(), "runtime".into());
        }
        let prepared = prepare(&loaded, &ctx).unwrap();
        let first = support::received_request_line(&listener, prepared).await;
        assert_eq!(first, format!("GET /?{expected} HTTP/1.1\r\n"));
    }
}

#[tokio::test]
async fn postman_structured_queries_accept_encoded_and_decoded_fields_in_order() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/report", listener.local_addr().unwrap());
    let raw = "q=A%2BB&q=a+b&q=tea%20time&q=tea%20time&q=%26&q=%252B&row%5Fname={{term}}";
    let rows = json!([
        {"key":"q","value":"A%2BB"}, {"key":"q","value":"a+b"}, {"key":"off+key","value":"C++","disabled":true},
        {"key":"q","value":"tea%20time"}, {"key":"q","value":"tea time"}, {"key":"q","value":"%26"}, {"key":"q","value":"%2B"},
        {"key":"row%5fname","value":"{{term}}"}
    ]);
    let items = [raw.to_owned(), raw.replace("a+b&", "a+b&off%2Bkey=C%2B%2B&")].map(|query|
        json!({"name":"Report","request":{"method":"GET","url":{"raw":format!("{url}?{query}"),"query":rows}}}));
    let source = json!({"info":{"name":"SDK queries","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "variable":[{"key":"term","value":"a&b"}], "item":items});
    let dir = tempfile::tempdir().unwrap();
    let cancel = CancellationToken::new();
    let plan = preview(&source.to_string(), None);
    let review = report(&plan);
    assert_eq!(compatible(&review), [0, 1]);
    let root = plan
        .publish(dir.path(), "reports", &[0, 1], true, true, &cancel)
        .unwrap();
    for path in collection_index(&root).await.unwrap().requests {
        let loaded = load_request(&root, path, None).await.unwrap();
        let params = loaded.request.value()["http"]["params"].as_array().unwrap();
        assert_eq!(
            params[2],
            json!({"name":"off+key","value":"C++","type":"query","disabled":true})
        );
        let prepared = prepare(&loaded, &Default::default()).unwrap();
        let line = support::received_request_line(&listener, prepared).await;
        assert_eq!(
            line,
            "GET /report?q=A%2BB&q=a+b&q=tea+time&q=tea+time&q=%26&q=%252B&row_name=a%26b HTTP/1.1\r\n"
        );
    }
}

#[test]
fn postman_blocks_managed_api_key_headers_in_preview() {
    let items = ["X-Access", "hOsT", "Content-Length", "Connection", "Trailer"].map(|key|
        json!({"name":key,"request":{"method":"GET","url":"https://example.test/",
            "auth":{"type":"apikey","apikey":[{"key":"in","value":"header"},{"key":"key","value":key},{"key":"value","value":"{{demo}}"}]}}}));
    let source = json!({"info":{"name":"Keys","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},"item":items});
    let plan = preview(&source.to_string(), None);
    let review = report(&plan);
    assert_eq!(compatible(&review), [0]);
    for item in &review["items"].as_array().unwrap()[1..] {
        assert!(item["blocked"].as_str().unwrap().contains("transport"));
    }
}

#[tokio::test]
async fn postman_unpaired_structured_query_fields_remain_literal() {
    let dir = tempfile::tempdir().unwrap();
    let source = json!({
        "info":{"name":"Structured rows","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "item":[{"name":"Report","request":{"method":"GET","url":{"raw":"https://example.test/report",
            "query":[{"key":"lang","value":"C++"},{"key":"off+key","value":"%7B%7Bname%7D%7D","disabled":true}]}}}]
    });
    let plan = preview(&source.to_string(), None);
    assert_eq!(compatible(&report(&plan)), [0]);
    let root = plan
        .publish(
            dir.path(),
            "out",
            &[0],
            true,
            true,
            &CancellationToken::new(),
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
        req.request.value()["http"]["params"],
        json!([
            {"type":"query","name":"lang","value":"C++"},
            {"type":"query","name":"off+key","value":"%7B%7Bname%7D%7D","disabled":true}
        ])
    );
    prepare(&req, &Default::default()).unwrap();
}

#[tokio::test]
async fn blocked_credentials_are_classified_before_publishing_siblings() {
    let names = [
        "collectionRef",
        "folderRef",
        "authRef",
        "headerRef",
        "queryRef",
        "rawRef",
        "hawkRef",
        "userRef",
    ];
    let variables: Vec<_> = names
        .iter()
        .map(|name| json!({"key":name,"value":"fixture-marker"}))
        .collect();
    let bearer = |name: &str| json!({"type":"bearer","bearer":[{"key":"token","value":format!("{{{{{name}}}}}")}]});
    let source = json!({"info":{"name":"Review","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "variable":variables,"auth":bearer("collectionRef"),
        "item":[{"name":"OK","request":{"method":"GET","url":"https://example.test","auth":{"type":"noauth"}}},
          {"name":"Group","auth":bearer("folderRef"),"item":[{"name":"Blocked","request":{
          "method":"bad method","auth":bearer("authRef"),"header":[{"key":"Authorization","value":"Bearer {{headerRef}}","disabled":true}],
          "url":{"raw":"https://{{userRef}}@example.test?api_key={{rawRef}}","query":[{"key":"token","value":"{{queryRef}}"}]}}}]},
          {"name":"Hawk","request":{"method":"GET","url":"https://example.test","auth":{"type":"hawk","hawk":[{"key":"authKey","value":"{{hawkRef}}"}]}}}]});
    let plan = preview(&source.to_string(), None);
    let preview = report(&plan);
    let ids = compatible(&preview);
    assert_eq!(ids.len(), 1);
    let dir = tempfile::tempdir().unwrap();
    let root = plan
        .publish(
            dir.path(),
            "out",
            &ids,
            true,
            true,
            &CancellationToken::new(),
        )
        .unwrap();
    let collection = fs::read_to_string(root.join("opencollection.yml")).unwrap();
    assert!(!collection.contains("fixture-marker"));
    let env = Document::read(root.join("environments/postman.yml"))
        .await
        .unwrap();
    let rows = env.value()["variables"].as_array().unwrap();
    for name in names {
        assert!(
            rows.iter().any(|row| row["name"] == name
                && row["secret"] == true
                && row.get("value").is_none())
        );
    }
}

#[test]
fn blocked_oauth_keeps_public_configuration_variables() {
    let source = json!({"info":{"name":"Review","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "variable":[{"key":"serviceRoot","value":"https://example.test"},{"key":"appValue","value":"fixture"}],
        "item":[{"name":"OK","request":{"method":"GET","url":"{{serviceRoot}}/items"}},
                {"name":"OAuth","request":{"method":"GET","url":"https://example.test","auth":{"type":"oauth2","oauth2":[
                    {"key":"authUrl","value":"{{serviceRoot}}"},{"key":"clientSecret","value":"{{appValue}}"}]}}}]});
    let plan = preview(&source.to_string(), None);
    let result = report(&plan);
    assert_eq!(compatible(&result).len(), 1);
    let vars = result["variables"].as_array().unwrap();
    assert!(
        vars.iter()
            .any(|v| v["name"] == "serviceRoot" && v["secret"] == false)
    );
    assert!(
        vars.iter()
            .any(|v| v["name"] == "appValue" && v["secret"] == true)
    );
}

#[tokio::test]
async fn postman_port_templates_and_valueless_query_fields_survive_or_are_diagnosed() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = "http://127.0.0.1:{{port}}/catalog";
    let item = |name, url: Value| json!({"name":name,"request":{"method":"GET","url":url}});
    let source = json!({
        "info":{"name":"Catalog","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "variable":[{"key":"port","value":listener.local_addr().unwrap().port().to_string()},
                    {"key":"mode","value":"read"}],
        "item":[
            item("Flag before template", json!(format!("{base}?flag&mode={{{{mode}}}}&empty="))),
            item("Flag after template", json!(format!("{base}?mode={{{{mode}}}}&flag"))),
            item("Structured flag", json!({"raw":format!("{base}?flag"),"query":[{"key":"flag","value":null}]})),
            item("Non-numeric literal port", json!("http://127.0.0.1:np-value/catalog")),
            item("Out-of-range literal port", json!("http://127.0.0.1:65536/catalog")),
            item("IPv6 port template", json!("https://[::1]:{{port}}/catalog")),
            item("Base plus port template", json!("{{origin}}:{{port}}/catalog"))
        ],
    });
    let plan = preview(&source.to_string(), None);
    let review = report(&plan);
    assert_eq!(compatible(&review), [0, 5, 6]);
    for id in [1, 2] {
        assert!(
            review["items"][id]["blocked"]
                .as_str()
                .unwrap()
                .contains("without an equals sign")
        );
    }
    let cancel = CancellationToken::new();
    let root = plan
        .publish(dir.path(), "catalog", &[0], true, true, &cancel)
        .unwrap();
    let loaded = load_request(&root, review["items"][0]["path"].as_str().unwrap(), None)
        .await
        .unwrap();
    assert_eq!(
        loaded.request.value()["http"]["url"],
        format!("{base}?flag")
    );
    let prepared = prepare(&loaded, &ExecutionContext::default()).unwrap();
    assert_eq!(
        support::received_request_line(&listener, prepared).await,
        "GET /catalog?flag&mode=read&empty= HTTP/1.1\r\n"
    );
}

#[tokio::test]
async fn postman_structured_urls_import_without_raw_and_block_conflicting_destinations() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let origin = format!("http://127.0.0.1:{port}");
    let url = |host: Value, path: Value| {
        json!({
            "protocol":"http","host":host,"port":port,"path":path,
            "query":[{"key":"tag","value":"one"},{"key":"tag","value":"ignored","disabled":true},{"key":"tag","value":"two"}]
        })
    };
    let with_raw = |mut url: Value, raw: String| {
        url["raw"] = raw.into();
        url
    };
    let structured = url(json!(["127", "0", "0", "1"]), json!(["catalog", "current"]));
    let item = |name, url| json!({"name":name,"request":{"method":"GET","url":url}});
    let mut extra_query = url(json!("127.0.0.1"), json!("/catalog/current"));
    extra_query.as_object_mut().unwrap().remove("query");
    let mut implicit_protocol = url(
        json!(["{{first}}", "0", "0", "1"]),
        json!(["catalog", "current"]),
    );
    implicit_protocol
        .as_object_mut()
        .unwrap()
        .remove("protocol");
    let source = json!({
        "info":{"name":"Catalog","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "variable":[{"key":"first","value":"127"}],
        "item":[
            item("Structured", structured.clone()),
            item("Matching", with_raw(url(json!("127.0.0.1"), json!("/catalog/current")), format!("{origin}/catalog/current?tag=one&tag=two"))),
            item("Different path", with_raw(structured.clone(), format!("{origin}/catalog/draft"))),
            item("Different host", with_raw(structured, format!("http://example.test:{port}/catalog/current"))),
            item("Only raw query", with_raw(extra_query, format!("{origin}/catalog/current?stale=yes"))),
            item("Invalid protocol", json!({"protocol":"http://unrelated.test","host":"127.0.0.1"})),
            item("Implicit protocol with variable host label", implicit_protocol),
        ],
    });
    let plan = preview(&source.to_string(), None);
    let review = report(&plan);
    assert_eq!(compatible(&review), [0, 1, 6]);
    for id in [2, 3] {
        assert!(
            review["items"][id]["blocked"]
                .as_str()
                .unwrap()
                .contains("destinations disagree")
        );
    }
    assert!(
        review["items"][4]["blocked"]
            .as_str()
            .unwrap()
            .contains("query rows disagree")
    );
    let cancel = CancellationToken::new();
    let root = plan
        .publish(dir.path(), "catalog", &[0, 1, 6], true, true, &cancel)
        .unwrap();
    for id in [0, 1, 6] {
        let loaded = load_request(&root, review["items"][id]["path"].as_str().unwrap(), None)
            .await
            .unwrap();
        let params = loaded.request.value()["http"]["params"].as_array().unwrap();
        assert_eq!(params[1]["disabled"], true);
        let sent = support::received_request_line(
            &listener,
            prepare(&loaded, &Default::default()).unwrap(),
        )
        .await;
        assert_eq!(sent, "GET /catalog/current?tag=one&tag=two HTTP/1.1\r\n");
    }
}

#[tokio::test]
async fn postman_templates_validate_the_actual_scheme_authority_and_path_parts() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let item = |name, url| json!({"name":name,"request":{"method":"GET","url":url}});
    let source = json!({
        "info":{"name":"Catalog","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "variable":[{"key":"padding","value":"0"}, {"key":"port","value":port},
                    {"key":"origin","value":format!("http://127.0.0.1:{port}")},
                    {"key":"hostBase","value":"http://127.0.0.1"}],
        "item":[
            item("Padded", format!("http://127.0.0.1:{{{{padding}}}}{port}/catalog")),
            item("URL in path", "{{origin}}/preview/https://example.test/catalog".into()),
            item("Port and URL in path", "{{hostBase}}:{{port}}/preview/https://example.test/catalog".into()),
            item("Alpha in port", "http://127.0.0.1:{{port}}oops/catalog".into()),
            item("Out of range", "http://127.0.0.1:65536/catalog".into()),
            item("Late range validation", "http://127.0.0.1:6{{port}}/catalog".into()),
        ]
    });
    let plan = preview(&source.to_string(), None);
    let review = report(&plan);
    assert_eq!(compatible(&review), [0, 1, 2, 5]);
    let cancel = CancellationToken::new();
    let root = plan
        .publish(dir.path(), "catalog", &[0, 1, 2, 5], true, true, &cancel)
        .unwrap();
    for id in [0, 1, 2, 5] {
        let loaded = load_request(&root, review["items"][id]["path"].as_str().unwrap(), None)
            .await
            .unwrap();
        let result = prepare(&loaded, &Default::default());
        if id == 5 {
            let context = ExecutionContext {
                overrides: [("port".into(), "99999".into())].into(),
                ..Default::default()
            };
            assert!(prepare(&loaded, &context).is_err());
        } else {
            let expected = if id == 0 {
                "/catalog"
            } else {
                "/preview/https://example.test/catalog"
            };
            assert_eq!(
                support::received_request_line(&listener, result.unwrap()).await,
                format!("GET {expected} HTTP/1.1\r\n")
            );
        }
    }
}

#[tokio::test]
async fn postman_resolves_a_whole_structured_host_using_variable_scope() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let origin = format!("http://127.0.0.1:{port}");
    let item = |name, url| json!({"name":name,"request":{"method":"GET","url":url}});
    let mut local = item(
        "Request host",
        json!({"host":["{{envBase}}"],"port":port,"path":["local"]}),
    );
    local["variable"] = json!([{"key":"envBase","value":"127.0.0.1"}]);
    let collection_base = format!("{origin}/collection");
    let source = json!({
        "info":{"name":"Catalog","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "variable":[{"key":"base","value":collection_base},{"key":"envBase","value":"127.0.0.1"},
                    {"key":"invalid","value":"ftp://example.test"}],
        "item":[
            item("Collection base", json!({"host":["{{base}}"],"path":["requests"]})),
            {"name":"Folder","variable":[{"key":"base","value":"127.0.0.1"},{"key":"envBase","value":format!("{origin}/folder")}],
             "item":[
                item("Folder host", json!({"host":["{{base}}"],"port":port,"path":["folder"],"raw":format!("HTTP://{{{{base}}}}:{port}/folder")})),
                item("Environment base", json!({"host":["{{envBase}}"],"path":["requests"]})),
                local
             ]},
            item("Missing variable defaults to a host", json!({"host":["{{provided}}"],"port":port,"path":["runtime"]})),
            item("Unsupported variable URL", json!({"host":["{{invalid}}"],"path":["blocked"]}))
        ]
    });
    let env = json!({"name":"Review","values":[{"key":"envBase","value":format!("{origin}/environment")} ]});
    let plan = preview(&source.to_string(), Some(&env.to_string()));
    let review = report(&plan);
    let selected = [0, 2, 3, 4, 5];
    assert_eq!(compatible(&review), selected);
    assert!(
        review["items"][6]["blocked"]
            .as_str()
            .unwrap()
            .contains("host variable")
    );
    let cancel = CancellationToken::new();
    let root = plan
        .publish(dir.path(), "catalog", &selected, true, true, &cancel)
        .unwrap();
    let context = ExecutionContext {
        overrides: [("provided".into(), "127.0.0.1".into())].into(),
        ..Default::default()
    };
    for (id, target) in selected.into_iter().zip([
        "/collection/requests",
        "/folder",
        "/environment/requests",
        "/local",
        "/runtime",
    ]) {
        let loaded = load_request(
            &root,
            review["items"][id]["path"].as_str().unwrap(),
            Some("Review"),
        )
        .await
        .unwrap();
        assert!(
            loaded.request.value()["http"]["url"]
                .as_str()
                .unwrap()
                .contains("{{")
        );
        let wire =
            support::received_request_line(&listener, prepare(&loaded, &context).unwrap()).await;
        assert_eq!(wire, format!("GET {target} HTTP/1.1\r\n"));
    }
}

#[tokio::test]
async fn postman_structured_urls_allow_empty_raw_and_encode_only_literal_path_spaces() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let origin = format!("http://127.0.0.1:{port}");
    let item = |name, url| json!({"name":name,"request":{"method":"GET","url":url}});
    let source = json!({
        "info":{"name":"Catalog","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "variable":[{"key":"day","value":"monday"},{"key":"hostname","value":"127.0.0.1"}],
        "item":[
            item("Structured literal path", json!({"protocol":"http","host":"127.0.0.1","port":port,
                 "path":["reports","daily sales","already%20encoded","{{ day }} report "]})),
            item("Raw blank", json!({"raw":"","protocol":"http","host":"127.0.0.1","port":port,"path":"/catalog"})),
            item("Raw percent encoding", json!({"raw":format!("{origin}/daily%20sales"),
                 "host":"127.0.0.1","port":port,"path":"/daily sales"})),
            item("No destination", json!({"raw":""})),
            item("Raw templated host and literal space", json!({
                "raw":format!("http://{{{{hostname}}}}:{port}/daily sales"),
                "protocol":"http","host":["{{hostname}}"],"port":port,"path":["daily sales"]
            }))
        ]
    });
    let plan = preview(&source.to_string(), None);
    let review = report(&plan);
    let selected = [0, 1, 2, 4];
    assert_eq!(compatible(&review), selected);
    let cancel = CancellationToken::new();
    let root = plan
        .publish(dir.path(), "catalog", &selected, true, true, &cancel)
        .unwrap();
    let targets = [
        "/reports/daily%20sales/already%20encoded/monday%20report%20",
        "/catalog",
        "/daily%20sales",
        "/daily%20sales",
    ];
    for (id, target) in selected.into_iter().zip(targets) {
        let loaded = load_request(&root, review["items"][id]["path"].as_str().unwrap(), None)
            .await
            .unwrap();
        let wire = support::received_request_line(
            &listener,
            prepare(&loaded, &Default::default()).unwrap(),
        )
        .await;
        assert_eq!(wire, format!("GET {target} HTTP/1.1\r\n"));
    }
}

#[tokio::test]
async fn postman_raw_and_structured_templates_ignore_slot_spacing_and_http_scheme_case() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let item = |name, raw| {
        json!({"name":name,"request":{"method":"GET","url":{
            "raw":raw,"protocol":"http","host":"{{host}}","port":"{{port}}","path":["catalog","{{segment}}"]
        }}})
    };
    let source = json!({
        "info":{"name":"Catalog","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "variable":[{"key":"host","value":address.ip().to_string()},{"key":"port","value":address.port().to_string()},
                    {"key":"segment","value":"current"},{"key":"other","value":"current"}],
        "item":[
            item("Equivalent", "HTTP://{{ host }}:{{ port }}/catalog/{{ segment }}"),
            item("Different path", "HTTP://{{ host }}:{{ port }}/archive/{{ segment }}"),
            item("Different slot name", "HTTP://{{ host }}:{{ port }}/catalog/{{ other }}"),
            item("Different scheme", "HTTPS://{{ host }}:{{ port }}/catalog/{{ segment }}")
        ]
    });
    let plan = preview(&source.to_string(), None);
    let review = report(&plan);
    assert_eq!(compatible(&review), [0]);
    for id in 1..4 {
        assert!(
            review["items"][id]["blocked"]
                .as_str()
                .unwrap()
                .contains("destinations disagree")
        );
    }
    let root = plan
        .publish(
            dir.path(),
            "catalog",
            &[0],
            true,
            true,
            &CancellationToken::new(),
        )
        .unwrap();
    let loaded = load_request(&root, review["items"][0]["path"].as_str().unwrap(), None)
        .await
        .unwrap();
    assert_eq!(
        loaded.request.value()["http"]["url"],
        "http://{{host}}:{{port}}/catalog/{{segment}}"
    );
    let wire =
        support::received_request_line(&listener, prepare(&loaded, &Default::default()).unwrap())
            .await;
    assert_eq!(wire, "GET /catalog/current HTTP/1.1\r\n");
}

#[tokio::test]
async fn postman_compares_the_suffix_of_a_runtime_host_even_with_a_declared_value() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let item = |name, url: Value| json!({"name":name,"request":{"method":"GET","url":url}});
    let structured =
        |raw: &str, path| json!({"raw":raw,"protocol":"http","host":"{{runtimeHost}}","path":path});
    let mut source = json!({
        "info":{"name":"Runtime authority","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "item":[
            item("Both forms", structured("HTTP://{{ runtimeHost }}/catalog", json!(["catalog"]))),
            item("Raw only", json!("HTTP://{{runtimeHost}}/catalog")),
            item("Structured only", json!({"protocol":"http","host":"{{runtimeHost}}","path":["catalog"]})),
            item("Different scheme", structured("HTTPS://{{runtimeHost}}/catalog", json!(["catalog"]))),
            item("Different variable case", structured("HTTP://{{RuntimeHost}}/catalog", json!(["catalog"]))),
            item("Dot segment in a possible injected query", structured("HTTP://{{runtimeHost}}/./catalog", json!(["catalog"]))),
            item("Slash can change the injected path", structured("HTTP://{{runtimeHost}}", json!("/"))),
            item("Dot segment raw control", json!("HTTP://{{runtimeHost}}/./catalog")),
        ]
    });
    let ids = [0, 1, 2, 7];
    let undeclared = preview(&source.to_string(), None);
    assert_eq!(compatible(&report(&undeclared)), ids);
    source["variable"] = json!([{"key":"runtimeHost","value":address.to_string()}]);
    let plan = preview(&source.to_string(), None);
    let review = report(&plan);
    assert_eq!(compatible(&review), ids);
    for id in [3, 4, 5, 6] {
        assert!(
            review["items"][id]["blocked"]
                .as_str()
                .unwrap()
                .contains("destinations disagree")
        );
    }
    let root = plan
        .publish(
            dir.path(),
            "runtime-host",
            &ids,
            true,
            true,
            &CancellationToken::new(),
        )
        .unwrap();
    for (context, targets) in [
        (ExecutionContext::default(), ["/catalog"; 4]),
        (
            ExecutionContext {
                overrides: [("runtimeHost".into(), format!("{address}/v1?next="))].into(),
                ..Default::default()
            },
            [
                "/v1?next=/catalog",
                "/v1?next=/catalog",
                "/v1?next=/catalog",
                "/v1?next=/./catalog",
            ],
        ),
    ] {
        for (id, target) in ids.into_iter().zip(targets) {
            let path = review["items"][id]["path"].as_str().unwrap();
            let loaded = load_request(&root, path, None).await.unwrap();
            let request = prepare(&loaded, &context).unwrap();
            assert_eq!(
                support::received_request_line(&listener, request).await,
                format!("GET {target} HTTP/1.1\r\n")
            );
        }
    }
}

#[tokio::test]
async fn postman_normalizes_literal_authority_without_replacing_path_variables() {
    let dir = tempfile::tempdir().unwrap();
    let item = |name, raw| {
        json!({"name":name,"request":{"method":"GET","url":{
            "raw":raw,"protocol":"https","host":["example","invalid"],"path":["{{slug}}"]
        }}})
    };
    let source = json!({
        "info":{"name":"Catalog","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "variable":[{"key":"slug","value":"Catalog"},{"key":"other","value":"Catalog"}],
        "item":[
            item("Uppercase hostname", "https://EXAMPLE.Invalid/{{slug}}"),
            item("Explicit default port", "https://example.invalid:443/{{slug}}"),
            item("Different port", "https://example.invalid:444/{{slug}}"),
            item("Different hostname", "https://other.invalid/{{slug}}"),
            item("Different variable", "https://EXAMPLE.Invalid:443/{{other}}"),
            item("Different path", "https://EXAMPLE.Invalid:443/catalog/{{slug}}")
        ]
    });
    let plan = preview(&source.to_string(), None);
    let review = report(&plan);
    let ids = [0, 1];
    assert_eq!(compatible(&review), ids);
    let root = plan
        .publish(
            dir.path(),
            "catalog",
            &ids,
            true,
            true,
            &CancellationToken::new(),
        )
        .unwrap();
    for id in ids {
        let loaded = load_request(&root, review["items"][id]["path"].as_str().unwrap(), None)
            .await
            .unwrap();
        assert_eq!(
            loaded.request.value()["http"]["url"],
            "https://example.invalid/{{slug}}"
        );
        prepare(&loaded, &Default::default()).unwrap();
    }
}

#[tokio::test]
async fn postman_normalizes_hostname_case_only_before_the_first_authority_variable() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let item = |name, raw_host, host| {
        json!({"name":name,"request":{"method":"GET","url":{
            "raw":format!("HTTP://{raw_host}:{{{{port}}}}/catalog"),
            "protocol":"http","host":host,"port":"{{port}}","path":["catalog"]
        }}})
    };
    let source = json!({
        "info":{"name":"Catalog","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "variable":[{"key":"suffix","value":"host"},{"key":"Suffix","value":"host"},
            {"key":"prefix","value":"local"},{"key":"port","value":port}],
        "item":[
            item("Literal prefix", "LOCAL{{ suffix }}", "local{{suffix}}"),
            item("Case after the variable changes a possible path or query", "{{ prefix }}HOST", "{{prefix}}host"),
            item("Different key case", "LOCAL{{Suffix}}", "local{{suffix}}"),
            item("Different literal", "REMOTE{{suffix}}", "local{{suffix}}"),
            item("Literal suffix agrees", "{{ prefix }}host", "{{prefix}}host")
        ]
    });
    let plan = preview(&source.to_string(), None);
    let review = report(&plan);
    let ids = [0, 4];
    assert_eq!(compatible(&review), ids);
    for id in [1, 2, 3] {
        assert!(
            review["items"][id]["blocked"]
                .as_str()
                .unwrap()
                .contains("destinations disagree")
        );
    }
    let root = plan
        .publish(
            dir.path(),
            "catalog",
            &ids,
            true,
            true,
            &CancellationToken::new(),
        )
        .unwrap();
    for id in ids {
        let loaded = load_request(&root, review["items"][id]["path"].as_str().unwrap(), None)
            .await
            .unwrap();
        let request = prepare(&loaded, &Default::default()).unwrap();
        let wire = support::received_request_line(&listener, request).await;
        assert_eq!(wire, "GET /catalog HTTP/1.1\r\n");
    }
}

#[tokio::test]
async fn postman_keeps_the_port_spelling_after_hostname_slots() {
    let dir = tempfile::tempdir().unwrap();
    let item = |name: &str, raw: &str, protocol: &str, structured_port: Option<&str>| {
        let mut url =
            json!({"raw":raw,"protocol":protocol,"host":"local{{suffix}}","path":["catalog"]});
        if let Some(port) = structured_port {
            url["port"] = json!(port);
        }
        json!({"name":name,"request":{"method":"GET","url":url}})
    };
    let source = json!({
        "info":{"name":"Catalog","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "variable":[{"key":"suffix","value":"host"},{"key":"scheme","value":"http"},{"key":"port","value":"80"}],
        "item":[
            item("Explicit HTTP port in raw", "HTTP://LOCAL{{suffix}}:80/catalog", "http", None),
            item("Explicit HTTPS port in raw", "https://LOCAL{{suffix}}:443/catalog", "https", None),
            item("Explicit default in structured", "http://LOCAL{{suffix}}/catalog", "http", Some("080")),
            item("Explicit same port under variable scheme", "{{scheme}}://local{{suffix}}:80/catalog", "{{scheme}}", Some("80")),
            item("Different port", "https://LOCAL{{suffix}}:444/catalog", "https", None),
            item("Port variable", "http://LOCAL{{suffix}}:{{port}}/catalog", "http", None),
            item("Scheme variable", "{{scheme}}://LOCAL{{suffix}}:80/catalog", "{{scheme}}", None),
            item("Malformed raw port", "http://LOCAL{{suffix}}:+80/catalog", "http", None),
            item("Explicit same port under literal scheme", "HTTP://LOCAL{{suffix}}:80/catalog", "http", Some("80"))
        ]
    });
    let plan = preview(&source.to_string(), None);
    let review = report(&plan);
    let ids = [3, 8];
    assert_eq!(compatible(&review), ids);
    for id in [0, 1, 2, 4, 5, 6, 7] {
        assert!(
            review["items"][id]["blocked"]
                .as_str()
                .unwrap()
                .contains("destinations disagree")
        );
    }
    let root = plan
        .publish(
            dir.path(),
            "defaults",
            &ids,
            true,
            true,
            &CancellationToken::new(),
        )
        .unwrap();
    for id in ids {
        let loaded = load_request(&root, review["items"][id]["path"].as_str().unwrap(), None)
            .await
            .unwrap();
        prepare(&loaded, &Default::default()).unwrap();
    }
}

#[tokio::test]
async fn postman_matches_only_unchanged_paths_after_a_templated_authority() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let item = |name, raw, path| {
        json!({"name":name,"request":{"method":"GET","url":{
            "raw":raw,"protocol":"http","host":"local{{suffix}}","port":"{{port}}","path":path
        }}})
    };
    let source = json!({
        "info":{"name":"Root","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "variable":[{"key":"suffix","value":"host"},{"key":"port","value":port},{"key":"route","value":"one/two"}],
        "item":[
            item("Implicit raw root", "http://LOCAL{{suffix}}:{{port}}", json!("/")),
            item("Implicit structured root", "http://LOCAL{{suffix}}:{{port}}/", Value::Null),
            item("Different path", "http://LOCAL{{suffix}}:{{port}}/catalog", json!("/")),
            item("Two slashes", "http://LOCAL{{suffix}}:{{port}}//", json!("/")),
            item("Dot in raw", "http://LOCAL{{suffix}}:{{port}}/./catalog", json!(["catalog"])),
            item("Encoded dot segments in structured", "http://LOCAL{{suffix}}:{{port}}/catalog", json!(["obsolete","%2e%2e","catalog"])),
            item("Do not normalize through a variable", "http://LOCAL{{suffix}}:{{port}}/{{route}}/../catalog", json!(["catalog"])),
            item("Identical root", "HTTP://LOCAL{{suffix}}:{{port}}/", json!("/")),
            item("Identical dot segment", "HTTP://LOCAL{{suffix}}:{{port}}/./catalog", json!([".","catalog"]))
        ]
    });
    let plan = preview(&source.to_string(), None);
    let review = report(&plan);
    let ids = [7, 8];
    assert_eq!(compatible(&review), ids);
    for id in [0, 1, 2, 3, 4, 5, 6] {
        assert!(
            review["items"][id]["blocked"]
                .as_str()
                .unwrap()
                .contains("destinations disagree")
        );
    }
    let root = plan
        .publish(
            dir.path(),
            "root",
            &ids,
            true,
            true,
            &CancellationToken::new(),
        )
        .unwrap();
    for (id, target) in ids.into_iter().zip(["/", "/catalog"]) {
        let loaded = load_request(&root, review["items"][id]["path"].as_str().unwrap(), None)
            .await
            .unwrap();
        let request = prepare(&loaded, &Default::default()).unwrap();
        assert_eq!(
            support::received_request_line(&listener, request).await,
            format!("GET {target} HTTP/1.1\r\n")
        );
    }
}

#[tokio::test]
async fn postman_rejects_paths_that_can_differ_after_a_templated_origin() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let item = |name, url| json!({"name":name,"request":{"method":"GET","url":url}});
    let source = json!({
        "info":{"name":"Path prefixes","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "variable":[{"key":"host","value":format!("{address}/v1")},{"key":"base","value":format!("http://{address}/v1")},
            {"key":"queryHost","value":format!("{address}/v1?next=")},{"key":"plainHost","value":address.to_string()}],
        "item":[
            item("Different parent path", json!({"raw":"http://{{host}}/../catalog","protocol":"http","host":"{{host}}","path":["catalog"]})),
            item("Different encoded parent path", json!({"raw":"http://{{host}}/%2e%2E/catalog","protocol":"http","host":"{{host}}","path":["catalog"]})),
            item("Raw parent control", json!("http://{{host}}/../catalog")),
            item("Structured path control", json!({"protocol":"http","host":"{{host}}","path":["catalog"]})),
            item("Dot under a base URL", json!({"raw":"{{base}}/./catalog","host":"{{base}}","path":["catalog"]})),
            item("Balanced parent under a base URL", json!({"raw":"{{base}}/other/../catalog","host":"{{base}}","path":["catalog"]})),
            item("Different parent under a base URL", json!({"raw":"{{base}}/../catalog","host":"{{base}}","path":["catalog"]})),
            item("Different path with marker segment", json!({"raw":"{{base}}/../postman-path-a/catalog","host":"{{base}}","path":["catalog"]})),
            item("Slash changes the injected path", json!({"raw":"http://{{host}}","protocol":"http","host":"{{host}}","path":"/"})),
            item("Bare raw control", json!("http://{{host}}")),
            item("Explicit structured slash control", json!({"protocol":"http","host":"{{host}}","path":"/"})),
            item("Dot segment is inside the injected query", json!({"raw":"http://{{queryHost}}/./catalog","protocol":"http","host":"{{queryHost}}","path":["catalog"]})),
            item("Raw query suffix control", json!("http://{{queryHost}}/./catalog")),
            item("Structured query suffix control", json!({"protocol":"http","host":"{{queryHost}}","path":["catalog"]})),
            item("A declared hostname can be overridden", json!({"raw":"http://{{plainHost}}","protocol":"http","host":"{{plainHost}}","path":"/"})),
            item("Dot segment after an injected path", json!({"raw":"http://{{host}}/./catalog","protocol":"http","host":"{{host}}","path":["catalog"]})),
            item("Unresolved variable does not guarantee a root", json!({"raw":"http://{{unbound}}","protocol":"http","host":"{{unbound}}","path":"/"})),
            item("Literal origin normalizes dot segments", json!({"raw":format!("HTTP://{address}/other/../catalog"),"protocol":"http","host":address.ip().to_string(),"port":address.port().to_string(),"path":["catalog"]})),
            item("Identical suffix under a base URL", json!({"raw":"{{base}}/./catalog","host":"{{base}}","path":[".","catalog"]})),
        ]
    });
    let plan = preview(&source.to_string(), None);
    let review = report(&plan);
    let ids = [2, 3, 9, 10, 12, 13, 17, 18];
    assert_eq!(compatible(&review), ids);
    for id in [0, 1, 4, 5, 6, 7, 8, 11, 14, 15, 16] {
        assert!(
            review["items"][id]["blocked"]
                .as_str()
                .unwrap()
                .contains("destinations disagree")
        );
    }
    let root = plan
        .publish(
            dir.path(),
            "paths",
            &ids,
            true,
            true,
            &CancellationToken::new(),
        )
        .unwrap();
    let targets = [
        "/catalog",
        "/v1/catalog",
        "/v1",
        "/v1/",
        "/v1?next=/./catalog",
        "/v1?next=/catalog",
        "/catalog",
        "/v1/catalog",
    ];
    for (id, path) in ids.into_iter().zip(targets) {
        let loaded = load_request(&root, review["items"][id]["path"].as_str().unwrap(), None)
            .await
            .unwrap();
        let request = prepare(&loaded, &Default::default()).unwrap();
        assert_eq!(
            support::received_request_line(&listener, request).await,
            format!("GET {path} HTTP/1.1\r\n")
        );
    }
}

#[tokio::test]
async fn postman_normalizes_literal_hosts_with_variable_or_implicit_scheme_and_port() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let item = |name: &str, raw: &str, protocol: &str, port: &str| {
        json!({"name":name,"request":{"method":"GET","url":{
            "raw":raw,"protocol":protocol,"host":"localhost","port":port,"path":["{{part}}"]
        }}})
    };
    let source = json!({
        "info":{"name":"Review","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "variable":[{"key":"protocol","value":"http"},{"key":"otherProtocol","value":"http"},
            {"key":"port","value":port},{"key":"otherPort","value":port},
            {"key":"part","value":"daily"},{"key":"otherPart","value":"daily"}],
        "item":[
            item("Variable port", "http://LOCALHOST:{{port}}/{{part}}", "http", "{{port}}"),
            item("Variable scheme", &format!("{{{{protocol}}}}://localhost:{port}/{{{{part}}}}"), "{{protocol}}", &port),
            item("Implicit HTTP", "LOCALHOST:{{port}}/{{part}}", "", "{{port}}"),
            item("Different host", "http://other.invalid:{{port}}/{{part}}", "http", "{{port}}"),
            item("Different port variable", "http://LOCALHOST:{{otherPort}}/{{part}}", "http", "{{port}}"),
            item("Different scheme variable", "{{otherProtocol}}://LOCALHOST:{{port}}/{{part}}", "{{protocol}}", "{{port}}"),
            item("Different path variable", "http://LOCALHOST:{{port}}/{{otherPart}}", "http", "{{port}}"),
            item("Port for unknown scheme", "{{protocol}}://LOCALHOST:443/{{part}}", "{{protocol}}", "")
        ]
    });
    let plan = preview(&source.to_string(), None);
    let review = report(&plan);
    let ids = [0, 1, 2];
    assert_eq!(compatible(&review), ids);
    let root = plan
        .publish(
            dir.path(),
            "catalog",
            &ids,
            true,
            true,
            &CancellationToken::new(),
        )
        .unwrap();
    let urls = [
        "http://localhost:{{port}}/{{part}}".to_owned(),
        format!("{{{{protocol}}}}://localhost:{port}/{{{{part}}}}"),
        "http://localhost:{{port}}/{{part}}".to_owned(),
    ];
    for (id, url) in ids.into_iter().zip(urls) {
        let loaded = load_request(&root, review["items"][id]["path"].as_str().unwrap(), None)
            .await
            .unwrap();
        assert_eq!(loaded.request.value()["http"]["url"], url);
        let wire = support::received_request_line(
            &listener,
            prepare(&loaded, &Default::default()).unwrap(),
        )
        .await;
        assert_eq!(wire, "GET /daily HTTP/1.1\r\n");
    }
}

#[tokio::test]
async fn postman_query_matches_slot_spacing_without_reinterpreting_encoded_literals() {
    let dir = tempfile::tempdir().unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let item = |name, raw, structured| {
        json!({"name":name,"request":{"method":"GET","url":{
            "raw":format!("http://{address}/catalog?filter={raw}"),
            "query":[{"key":"filter","value":structured}]
        }}})
    };
    let source = json!({
        "info":{"name":"Catalog","schema":"https://schema.getpostman.com/json/collection/v2.1.0/collection.json"},
        "variable":[{"key":"term","value":"red & blue"},{"key":"other","value":"red & blue"}],
        "item":[
            item("Spaces in raw", "{{ term }}", "{{term}}"),
            item("Spaces in row", "{{term}}", "{{ term }}"),
            item("SDK encoded prefix", "A%2BB-{{ term }}", "A%2BB-{{term}}"),
            item("Different variable", "{{ term }}", "{{other}}"),
            item("Changed literal", "new-{{ term }}", "old-{{term}}"),
            item("Raw braces encoded", "%7B%7B%20term%20%7D%7D", "{{term}}"),
            item("Structured braces encoded", "{{ term }}", "%7B%7Bterm%7D%7D")
        ]
    });
    let plan = preview(&source.to_string(), None);
    let review = report(&plan);
    let ids = [0, 1, 2];
    assert_eq!(compatible(&review), ids);
    let root = plan
        .publish(
            dir.path(),
            "catalog",
            &ids,
            true,
            true,
            &CancellationToken::new(),
        )
        .unwrap();
    for (id, prefix) in ids.into_iter().zip(["", "", "A%2BB-"]) {
        let loaded = load_request(&root, review["items"][id]["path"].as_str().unwrap(), None)
            .await
            .unwrap();
        let wire = support::received_request_line(
            &listener,
            prepare(&loaded, &Default::default()).unwrap(),
        )
        .await;
        assert_eq!(
            wire,
            format!("GET /catalog?filter={prefix}red+%26+blue HTTP/1.1\r\n")
        );
    }
}
