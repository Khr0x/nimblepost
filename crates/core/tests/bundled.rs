use nimblepost_core::{
    CancellationToken, Document, DocumentKind, Error, ExecutionContext, FieldEdit,
    collection_index, create_environment, load_environment, load_request, read_collection_request,
    run_request, save_document,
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
    assert!(
        create_environment(root.clone(), "other".into())
            .await
            .is_err()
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
