use super::*;
use serde_json::json;

fn snapshot() -> RecoverySnapshot {
    serde_json::from_value(json!({
        "version":1,"workspaceId":1,"activeTab":2,"home":false,
        "tabs":[{"id":2,"root":null,"path":"","environment":"",
            "value":{"info":{"name":"Untitled","type":"http"},"http":{"method":"POST","url":"https://example.com","body":{"type":"json","data":"{\"draft\":true}"}}},
            "edits":[{"path":["http","method"],"value":"POST"}],"source":null}]
    })).unwrap()
}

#[test]
fn roundtrip_is_private_atomic_and_preserves_last_good_backup_on_failure() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("recovery.json");
    let mut store = RecoveryStore::open(path.clone());
    assert!(store.view.snapshot.is_none());
    store.save(snapshot()).unwrap();
    let bytes = fs::read(&path).unwrap();
    let reopened = RecoveryStore::open(path.clone());
    assert!(reopened.view.warning.is_none());
    assert_eq!(
        reopened.view.snapshot.unwrap().tabs[0].value["http"]["body"]["data"],
        "{\"draft\":true}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    let mut invalid = snapshot();
    invalid.active_tab = Some(99);
    assert!(store.save(invalid).is_err());
    let mut large = snapshot();
    large.tabs[0].value["http"]["url"] = Value::String("x".repeat(MAX_BYTES));
    assert!(store.save(large).is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    assert_eq!(store.view.snapshot.unwrap().active_tab, Some(2));
    let mut store = RecoveryStore::open(path.clone());
    fs::write(&path, b"external change").unwrap();
    assert!(store.save(snapshot()).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"external change");
    let mut corrupt = RecoveryStore::open(path.clone());
    assert!(corrupt.view.warning.is_some());
    assert!(corrupt.save(snapshot()).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"external change");
}

#[test]
fn incompatible_data_and_symlinks_are_never_overwritten() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("recovery.json");
    for version in [0, 2] {
        let mut data = snapshot();
        data.version = version;
        let bytes = serde_json::to_vec(&data).unwrap();
        fs::write(&path, &bytes).unwrap();
        let mut store = RecoveryStore::open(path.clone());
        assert!(store.view.warning.is_some());
        assert!(store.save(snapshot()).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
    let mut data = serde_json::to_value(snapshot()).unwrap();
    data["tabs"][0]["secrets"] = json!({"token":"execution-secret"});
    assert!(serde_json::from_value::<RecoverySnapshot>(data).is_err());
    #[cfg(unix)]
    {
        let outside = directory.path().join("outside.json");
        fs::write(&outside, b"keep").unwrap();
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        let mut store = RecoveryStore::open(path);
        assert!(store.view.warning.is_some());
        assert!(store.save(snapshot()).is_err());
        assert_eq!(fs::read(outside).unwrap(), b"keep");
    }
}

#[test]
fn exact_recovery_source_roundtrips_without_a_rounded_projection() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("recovery.json");
    let mut data = snapshot();
    let exact = r#"{"info":{"name":"Saved","type":"http","seq":9007199254740993},"http":{"method":"GET","url":"https://example.com"}}"#;
    let tab = &mut data.tabs[0];
    tab.root = Some(directory.path().into());
    tab.path = "saved.yml".into();
    tab.value = Value::Null;
    tab.source_document = Some(exact.into());
    // Older builds wrote the exact source as a string in the same v1 snapshot.
    fs::write(&path, serde_json::to_vec(&data).unwrap()).unwrap();
    let mut store = RecoveryStore::open(path.clone());
    assert_eq!(
        store.view.snapshot.as_ref().unwrap().tabs[0]
            .source_document
            .as_deref(),
        Some(exact)
    );
    store.save(data.clone()).unwrap();
    let bytes = fs::read(&path).unwrap();
    let json: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(
        json["tabs"][0]["sourceDocument"]["info"]["seq"],
        json!(9_007_199_254_740_993_u64)
    );
    assert!(json["tabs"][0].get("value").is_none());
    let reopened = RecoveryStore::open(path.clone()).view.snapshot.unwrap();
    assert_eq!(reopened.tabs[0].source_document.as_deref(), Some(exact));
    let webview = serde_json::to_value(&reopened).unwrap();
    assert_eq!(webview["tabs"][0]["sourceDocument"], exact);
    assert_eq!(reopened.tabs[0].edits[0].value, Some(json!("POST")));
    data.tabs[0].source_document = Some("[]".into());
    assert!(store.save(data).is_err());
    assert_eq!(fs::read(path).unwrap(), bytes);
}

#[test]
fn regular_backup_of_a_large_request_does_not_escape_the_body_twice() {
    use nimblepost_core::{Document, DocumentKind};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("recovery.json");
    let yaml = format!(
        "info: {{name: Large, type: http, seq: 9007199254740993}}\nhttp:\n  method: POST\n  url: http://localhost/large\n  body:\n    type: text\n    data: |-\n      {}\n",
        "\"".repeat(4_250_000)
    );
    let document = Document::from_yaml(directory.path().join("large.yml"), yaml).unwrap();
    document.validate(DocumentKind::HttpRequest).unwrap();
    let exact = document.value().to_string();
    let mut data = snapshot();
    data.tabs.push(RecoveryTab {
        id: 3,
        root: Some(directory.path().into()),
        path: "large.yml".into(),
        suggested_folder: None,
        environment: String::new(),
        dotenv_id: None,
        dotenv_path: None,
        value: Value::Null,
        edits: vec![],
        source: None,
        source_document: Some(exact.clone()),
    });

    assert!(serde_json::to_vec(&data).unwrap().len() > MAX_BYTES);
    let mut store = RecoveryStore::open(path.clone());
    store.save(data).unwrap();
    assert!(fs::metadata(&path).unwrap().len() < MAX_BYTES as u64);
    let reopened = RecoveryStore::open(path).view.snapshot.unwrap();
    assert_eq!(reopened.active_tab, Some(2));
    assert_eq!(reopened.tabs[0].edits[0].value, Some(json!("POST")));
    assert_eq!(
        reopened.tabs[1].source_document.as_deref(),
        Some(exact.as_str())
    );
}

#[test]
fn proposal_folder_survives_recovery_and_must_be_relative() {
    let mut data = snapshot();
    data.tabs[0].suggested_folder = Some("nested/qa".into());
    let saved = RecoverySnapshot::from_disk(&data.to_disk().unwrap()).unwrap();
    assert_eq!(saved.tabs[0].suggested_folder.as_deref(), Some("nested/qa"));
    data.tabs[0].suggested_folder = Some("../sibling".into());
    assert!(data.to_disk().is_err());
}
