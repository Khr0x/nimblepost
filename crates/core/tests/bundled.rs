use nimblepost_core::{
    CancellationToken, Document, DocumentKind, Error, ExecutionContext, FieldEdit,
    collection_index, create_environment, load_environment, load_request, prepare,
    read_collection_request, run_request, save_document,
};
use serde_json::json;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

fn source(address: std::net::SocketAddr) -> String {
    format!(
        r#"# whole-file comment
opencollection: '1.0.0'
info: {{name: Example bundle}}
bundled: true
request:
  headers:
    - {{name: X-Scope, value: collection}}
items:
  - info: {{type: folder, name: Folder}}
    request:
      headers:
        - {{name: X-Scope, value: folder}}
    items:
      - info: {{type: http, name: First}}
        http:
          method: GET
          url: 'http://{address}/{{{{part}}}}'
      # keep this sibling comment
      - info: {{type: http, name: Second}}
        http: {{method: HEAD, url: 'https://example.test'}}
config:
  environments:
    - name: Test
      variables:
        - {{name: part, value: from-env}}
"#
    )
}

#[tokio::test]
async fn bundled_requests_keep_index_order_and_edit_only_the_selected_node() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let file = root.join("opencollection.yml");
    std::fs::write(&file, source(server.local_addr().unwrap())).unwrap();
    let first = "00001/00001.yml";
    let second = "00001/00002.yml";
    let index = collection_index(&root).await.unwrap();
    assert!(index.bundled);
    assert_eq!(index.requests, [first, second]);
    assert_eq!(index.folder_names["00001"], "Folder");
    assert_eq!(index.environments, ["Test"]);
    let original = read_collection_request(&root, first.as_ref())
        .await
        .unwrap();
    let edited = original
        .edited(
            DocumentKind::HttpRequest,
            &[FieldEdit {
                path: vec!["info".into(), "name".into()],
                value: Some(json!("Edited")),
            }],
        )
        .unwrap();
    let sibling = read_collection_request(&root, second.as_ref())
        .await
        .unwrap();
    save_document(original, edited).await.unwrap();
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains("# keep this sibling comment")
    );
    assert_eq!(
        read_collection_request(&root, second.as_ref())
            .await
            .unwrap()
            .value(),
        sibling.value()
    );
    let env = load_environment(&root, "Test").await.unwrap();
    let changed = env
        .edited(
            DocumentKind::Environment,
            &[FieldEdit {
                path: vec!["variables".into(), "0".into(), "value".into()],
                value: Some(json!("edited-env")),
            }],
        )
        .unwrap();
    save_document(env, changed).await.unwrap();
    assert!(!root.join("environments").exists());
    let loaded = load_request(&root, first, Some("Test")).await.unwrap();
    assert_eq!(loaded.request.request_info().unwrap().name, "Edited");
    let wire = tokio::spawn(async move {
        let (mut socket, _) = server.accept().await.unwrap();
        let mut request = vec![];
        while !request.ends_with(b"\r\n\r\n") {
            let mut data = [0; 512];
            let n = socket.read(&mut data).await.unwrap();
            assert!(n > 0);
            request.extend_from_slice(&data[..n]);
        }
        let request = String::from_utf8(request).unwrap().to_ascii_lowercase();
        assert!(request.starts_with("get /edited-env http/1.1"));
        assert!(request.contains("x-scope: folder"));
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
            .await
            .unwrap();
    });
    assert_eq!(
        run_request(
            &loaded,
            &ExecutionContext::default(),
            false,
            &CancellationToken::new()
        )
        .await
        .unwrap()
        .status,
        200
    );
    wire.await.unwrap();
}

#[tokio::test]
async fn opens_edits_and_saves_large_bundled_requests_with_compact_yaml() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("opencollection.yml");
    let mut body = "\"".repeat(4_250_000);
    body.insert(2_000_000, '\u{2028}');
    let source = format!(
        "opencollection: 1.0.0\ninfo: {{name: Bundle}}\nbundled: true\nitems:\n - info: {{type: http, name: Large, seq: 9007199254740993}}\n   http:\n    method: POST\n    url: http://localhost/items\n    body:\n     type: text\n     data: |-\n      {body}\n # keep this sibling comment\n - info: {{type: http, name: Neighbor}}\n   http: {{method: GET, url: 'http://localhost/neighbor'}}\n"
    );
    let max_bytes = 8 * 1024 * 1024;
    assert!(source.len() < max_bytes);
    std::fs::write(&file, &source).unwrap();

    let original = read_collection_request(&root, "00001.yml".as_ref())
        .await
        .unwrap();
    assert_eq!(original.file_path(), file);
    assert!(original.value().to_string().len() > max_bytes);
    assert_eq!(original.value()["http"]["body"]["data"], body);
    assert_eq!(original.value()["info"]["seq"], 9_007_199_254_740_993_u64);
    let loaded = load_request(&root, "00001.yml", None).await.unwrap();
    assert_eq!(loaded.request.value(), original.value());
    prepare(&loaded, &ExecutionContext::default()).unwrap();

    let edited = original
        .edited(
            DocumentKind::HttpRequest,
            &[
                FieldEdit {
                    path: vec!["http".into(), "url".into()],
                    value: Some(json!("http://localhost/edited")),
                },
                FieldEdit {
                    path: vec!["info".into(), "name".into()],
                    value: Some(json!("Renamed")),
                },
            ],
        )
        .unwrap();
    assert_eq!(edited.value()["http"]["body"]["data"], body);
    let saved = save_document(original, edited).await.unwrap();
    let reopened = read_collection_request(&root, "00001.yml".as_ref())
        .await
        .unwrap();
    assert!(saved.same_revision(&reopened));
    assert_eq!(saved.value(), reopened.value());
    assert_eq!(reopened.value()["http"]["url"], "http://localhost/edited");
    assert_eq!(reopened.value()["info"]["name"], "Renamed");
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        source.replace("name: Large", "name: \"Renamed\"").replace(
            "url: http://localhost/items",
            "url: \"http://localhost/edited\""
        )
    );

    let edited_body = format!("{body}X\n  last line\n\n");
    let edited = reopened
        .edited(
            DocumentKind::HttpRequest,
            &[FieldEdit {
                path: vec!["http".into(), "body".into(), "data".into()],
                value: Some(json!(edited_body)),
            }],
        )
        .unwrap();
    let saved = save_document(reopened, edited).await.unwrap();
    let after = read_collection_request(&root, "00001.yml".as_ref())
        .await
        .unwrap();
    assert!(saved.same_revision(&after));
    assert_eq!(after.value()["http"]["body"]["data"], edited_body);
    assert_eq!(after.value()["http"]["url"], "http://localhost/edited");
    let physical = std::fs::read_to_string(&file).unwrap();
    assert!(physical.len() < max_bytes);
    assert_eq!(
        physical
            .split_once("# keep this sibling comment")
            .unwrap()
            .1,
        source.split_once("# keep this sibling comment").unwrap().1,
    );

    let oversized = " ".repeat(max_bytes - source.len() + 1);
    std::fs::write(&file, source + &oversized).unwrap();
    assert!(
        load_request(&root, "00001.yml", None)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("File exceeds 8 MiB")
    );
}

#[tokio::test]
async fn saves_large_multiline_body_inside_a_bundled_flow_mapping() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("opencollection.yml");
    let body = "\"".repeat(4_250_000);
    let prefix = "opencollection: 1.0.0\ninfo: {name: Flow}\nbundled: true\nitems:\n - info: {type: http, name: Large}\n   http: {method: POST, url: http://localhost/large, body: {type: text, data: ";
    let suffix = "}} # keep inline comment\n # keep neighboring comment\n - info: {type: http, name: Neighbor}\n   http: {method: GET, url: http://localhost/neighbor}\n";
    let physical = |scalar: &str| format!("{prefix}{scalar}{suffix}");
    std::fs::write(&file, physical(&format!("'{body}'"))).unwrap();
    let original = read_collection_request(&root, "00001.yml".as_ref())
        .await
        .unwrap();
    let new_body = format!("\n{body}\n\nIt's still the same body.\n\n");
    let equivalent = physical(&format!(
        "'\n\n    {body}\n\n\n    It''s still the same body.\n\n\n    '"
    ));
    assert!(equivalent.len() < 8 * 1024 * 1024);
    let reference = Document::from_yaml(&file, equivalent).unwrap();
    assert_eq!(
        reference.value()["items"][0]["http"]["body"]["data"],
        new_body
    );
    let edited = original
        .edited(
            DocumentKind::HttpRequest,
            &[FieldEdit {
                path: vec!["http".into(), "body".into(), "data".into()],
                value: Some(json!(new_body)),
            }],
        )
        .unwrap();
    let saved = save_document(original, edited).await.unwrap();
    let reopened = load_request(&root, "00001.yml", None).await.unwrap();
    assert_eq!(reopened.request.value()["http"]["body"]["data"], new_body);
    assert!(saved.same_revision(&reopened.request));
    prepare(&reopened, &ExecutionContext::default()).unwrap();
    let result = std::fs::read_to_string(&file).unwrap();
    assert!(result.len() < 8 * 1024 * 1024);
    assert!(result.starts_with(prefix) && result.ends_with(suffix));
}

#[tokio::test]
async fn saves_large_plain_flow_body_when_both_quoted_forms_exceed_the_limit() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("opencollection.yml");
    let body = format!("prefix-{}", "\"'".repeat(3_000_000));
    let prefix = "opencollection: 1.0.0\ninfo: {name: Flow}\nbundled: true\nitems:\n - info: {type: http, name: Large}\n   http: {method: POST, url: http://localhost/large, body: {type: text, data: ";
    let suffix = "}} # keep inline comment\n # keep neighboring comment\n - info: {type: http, name: Neighbor}\n   http: {method: GET, url: http://localhost/neighbor}\n";
    std::fs::write(&file, format!("{prefix}{body}{suffix}")).unwrap();
    let request = "00001.yml";
    let data = |text: &str| FieldEdit {
        path: vec!["http".into(), "body".into(), "data".into()],
        value: Some(json!(text)),
    };
    let physical = format!("{prefix}{body}\n\n    X{suffix}");
    let expected = format!("{body}\nX");
    let reference = Document::from_yaml(&file, &physical).unwrap();
    assert_eq!(
        reference.value()["items"][0]["http"]["body"]["data"],
        expected
    );
    let original = read_collection_request(&root, request.as_ref())
        .await
        .unwrap();
    let edited = original
        .edited(DocumentKind::HttpRequest, &[data(&expected)])
        .unwrap();
    save_document(original, edited).await.unwrap();

    let loaded = load_request(&root, request, None).await.unwrap();
    assert_eq!(loaded.request.value()["http"]["body"]["data"], expected);
    prepare(&loaded, &ExecutionContext::default()).unwrap();
    assert!(std::fs::read_to_string(&file).unwrap() == physical);

    // Flow scalars cannot hold this comma unquoted, and both quoted forms are over budget.
    let edited = loaded
        .request
        .edited(DocumentKind::HttpRequest, &[data(&format!("{body}\nX, Y"))])
        .unwrap();
    assert!(
        save_document(loaded.request, edited)
            .await
            .err()
            .is_some_and(|error| error.to_string().contains("File exceeds 8 MiB"))
    );
    assert!(std::fs::read_to_string(&file).unwrap() == physical);
}

#[tokio::test]
async fn bundled_edits_refuse_an_external_change_and_mixed_layout() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let file = root.join("opencollection.yml");
    let initial = source("127.0.0.1:1".parse().unwrap());
    std::fs::write(&file, &initial).unwrap();
    let first = "00001/00001.yml";
    let original = read_collection_request(&root, first.as_ref())
        .await
        .unwrap();
    let edited = original
        .edited(
            DocumentKind::HttpRequest,
            &[FieldEdit {
                path: vec!["info".into(), "name".into()],
                value: Some(json!("Conflict")),
            }],
        )
        .unwrap();
    let external = format!("{initial}# external change\n");
    std::fs::write(&file, &external).unwrap();
    assert!(matches!(
        save_document(original, edited).await,
        Err(Error::Conflict { .. })
    ));
    assert_eq!(Document::read(&file).await.unwrap().original(), external);
    create_environment(root.clone(), "other".into())
        .await
        .unwrap();
    assert_eq!(
        collection_index(&root).await.unwrap().environments,
        ["Test", "other"]
    );
    std::fs::write(
        root.join("outside.yml"),
        "info: {type: http, name: Other}\n",
    )
    .unwrap();
    assert!(
        collection_index(&root)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("cannot be mixed")
    );
    assert!(load_request(&root, first, None).await.is_err());
    std::fs::remove_file(root.join("outside.yml")).unwrap();
    std::fs::write(&file, initial.replace("bundled: true", "bundled: false")).unwrap();
    assert!(collection_index(&root).await.is_err());
}
