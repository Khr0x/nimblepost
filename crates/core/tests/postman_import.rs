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
