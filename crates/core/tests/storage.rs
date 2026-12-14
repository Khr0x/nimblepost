use nimblepost_core::{
    Document, DocumentKind, Error, FieldEdit, History, HistoryEntry, collection_index,
    create_collection, create_environment, create_folder, create_folder_defaults, create_request,
    create_request_from_draft, delete_request, duplicate_request, load_defaults, load_request,
    rename_folder, rename_request, save_document,
};
use serde_json::json;
use std::fs;

fn edit(path: &[&str], value: Option<serde_json::Value>) -> FieldEdit {
    FieldEdit {
        path: path.iter().map(|s| s.to_string()).collect(),
        value,
    }
}
const SOURCE: &str = "# comentario ajeno\ninfo: {name: Test, type: http}\nhttp:\n  method: GET # conservar inline\n  url: '{{baseUrl}}/users'\n  headers:\n    - name: X-Demo # conservar fila\n      value: 'yes'\n      description: untouched\nforeign: {note: 'keep unknown'}\ndocs: |\n  multilínea ñ\n";

#[tokio::test]
async fn request_configuration_edits_preserve_yaml_and_validate_settings_and_hooks() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().canonicalize().unwrap().join("request.yml");
    fs::write(&path, SOURCE).unwrap();
    let document = Document::read(&path).await.unwrap();

    for invalid in [
        edit(&["settings", "timeout"], Some(json!(0))),
        edit(&["settings", "followRedirects"], Some(json!("false"))),
        edit(&["settings", "maxRedirects"], Some(json!(21))),
        edit(
            &["runtime", "scripts", "0"],
            Some(json!({"type": "unknown", "code": "true"})),
        ),
        edit(&["runtime", "scripts", "0", "type"], Some(json!("tests"))),
    ] {
        assert!(
            document
                .edited(DocumentKind::HttpRequest, &[invalid])
                .is_err()
        );
    }

    let edited = document
        .edited(
            DocumentKind::HttpRequest,
            &[
                edit(&["settings", "timeout"], Some(json!(1250))),
                edit(&["settings", "followRedirects"], Some(json!(false))),
                edit(&["settings", "maxRedirects"], Some(json!("inherit"))),
                edit(
                    &["runtime", "scripts", "0"],
                    Some(json!({"type": "tests", "code": ""})),
                ),
                edit(&["runtime", "scripts", "0", "code"], Some(json!("true"))),
                edit(
                    &["runtime", "assertions", "0"],
                    Some(
                        json!({"expression": "response.status", "operator": "eq", "value": "200"}),
                    ),
                ),
            ],
        )
        .unwrap();
    let saved = save_document(document, edited).await.unwrap();
    assert_eq!(
        saved.value()["settings"],
        json!({
            "timeout": 1250, "followRedirects": false, "maxRedirects": "inherit"
        })
    );
    assert_eq!(
        saved.value()["runtime"]["scripts"][0],
        json!({"type": "tests", "code": "true"})
    );
    assert_eq!(saved.value()["runtime"]["assertions"][0]["value"], "200");
    assert!(fs::read_to_string(path).unwrap().starts_with(SOURCE));
}

#[tokio::test]
async fn saving_and_removing_the_only_query_parameter_restores_the_original_yaml() {
    let temporary = tempfile::tempdir().unwrap();
    let path = temporary.path().canonicalize().unwrap().join("request.yml");
    for original in [
        "info: {name: Test, type: http}\nhttp:\n  method: GET\n  url: 'https://example.com/remote'\n",
        SOURCE,
    ] {
        fs::write(&path, original).unwrap();
        let document = Document::from_yaml(path.clone(), original.to_owned()).unwrap();
        let edited = document
            .edited(
                DocumentKind::HttpRequest,
                &[edit(
                    &["http", "params"],
                    Some(json!([{"name":"limit","type":"query","value":"10"}])),
                )],
            )
            .unwrap();
        let saved = save_document(document, edited).await.unwrap();
        assert_eq!(saved.value()["http"]["params"][0]["name"], "limit");
        let removed = saved
            .edited(
                DocumentKind::HttpRequest,
                &[edit(&["http", "params"], None)],
            )
            .unwrap();
        save_document(saved, removed).await.unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }
}

#[tokio::test]
async fn defaults_preserve_yaml_and_only_allow_the_supported_scope_fields() {
    let temp = tempfile::tempdir().unwrap();
    let root = create_collection(temp.path().into(), "API".into(), "api".into())
        .await
        .unwrap();
    let original = "# root comment\nopencollection: '1.0.0'\ninfo: {name: API}\nrequest:\n  headers:\n    - name: X-Demo # keep row comment\n      value: 'before'\n  settings: {http: {timeout: 1234}} # keep settings\nextensions: {foreign: {unknown: true}}\n";
    fs::write(root.join("opencollection.yml"), original).unwrap();
    let scope = load_defaults(&root, std::path::Path::new(""))
        .await
        .unwrap();
    assert!(!scope.missing);
    assert!(scope.ancestors.is_empty());
    assert_eq!(fs::read_to_string(scope.document.path()).unwrap(), original);
    let metadata = fs::metadata(scope.document.path()).unwrap();
    let unchanged = scope
        .document
        .edited(DocumentKind::Collection, &[])
        .unwrap();
    let saved = save_document(scope.document, unchanged).await.unwrap();
    assert_eq!(
        fs::metadata(saved.path()).unwrap().modified().unwrap(),
        metadata.modified().unwrap()
    );
    let edited = saved
        .edited(
            DocumentKind::Collection,
            &[
                edit(&["request", "headers", "0", "value"], Some(json!("after"))),
                edit(
                    &["request", "auth"],
                    Some(json!({"type":"bearer","token":"{{token}}"})),
                ),
                edit(
                    &["request", "variables"],
                    Some(json!([{"name":"host","value":"https://example.test"}])),
                ),
            ],
        )
        .unwrap();
    let saved = save_document(saved, edited).await.unwrap();
    let text = fs::read_to_string(saved.path()).unwrap();
    for fragment in [
        "# root comment",
        "# keep row comment",
        "settings: {http: {timeout: 1234}} # keep settings",
        "extensions: {foreign: {unknown: true}}",
        "{{token}}",
    ] {
        assert!(text.contains(fragment), "{text}");
    }
    assert_eq!(
        fs::metadata(saved.path()).unwrap().permissions(),
        metadata.permissions()
    );
    for path in [
        &["info", "name"][..],
        &["request", "settings"],
        &["opencollection"],
        &["request", "scripts"],
        &["request", "variables", "0", "secret"],
    ] {
        assert!(
            saved
                .edited(DocumentKind::Collection, &[edit(path, Some(json!(true)))])
                .is_err()
        );
    }

    fs::create_dir(root.join("nested")).unwrap();
    let folder = "# folder comment\ninfo: {name: Nested, type: folder}\nrequest:\n  auth: inherit\nforeign: {keep: true}\n".replace('\n', "\r\n");
    fs::write(root.join("nested/folder.yml"), &folder).unwrap();
    let scope = load_defaults(&root, std::path::Path::new("nested"))
        .await
        .unwrap();
    assert_eq!(scope.ancestors.len(), 1);
    let edited = scope
        .document
        .edited(
            DocumentKind::Folder,
            &[edit(
                &["request", "auth"],
                Some(json!({"type":"basic","username":"user","password":"{{password}}"})),
            )],
        )
        .unwrap();
    let saved = save_document(scope.document, edited).await.unwrap();
    assert!(saved.original().contains("foreign: {keep: true}\r\n"));
    assert!(saved.original().contains("# folder comment\r\n"));
    let bytes = fs::read(saved.path()).unwrap();
    fs::write(saved.path(), "# external\n").unwrap();
    assert!(matches!(
        save_document(saved.clone(), saved.clone()).await,
        Err(Error::Conflict { .. })
    ));
    assert_eq!(fs::read_to_string(saved.path()).unwrap(), "# external\n");
    fs::remove_file(saved.path()).unwrap();
    assert!(matches!(
        save_document(saved.clone(), saved).await,
        Err(Error::Conflict { .. })
    ));
    assert!(!root.join("nested/folder.yml").exists());
    assert!(!bytes.is_empty());
}

#[tokio::test]
async fn scoped_request_options_save_without_overwriting_other_http_settings() {
    let temp = tempfile::tempdir().unwrap();
    let root = create_collection(temp.path().into(), "API".into(), "api".into())
        .await
        .unwrap();
    fs::write(
        root.join("opencollection.yml"),
        "opencollection: '1.0.0'\ninfo: {name: API}\nrequest:\n  settings:\n    http:\n      encodeUrl: true # keep this option\n      timeout: 0\n",
    )
    .unwrap();
    let document = load_defaults(&root, std::path::Path::new(""))
        .await
        .unwrap()
        .document;
    let http_option = |name, value| edit(&["request", "settings", "http", name], Some(value));
    for invalid in [
        http_option("timeout", json!(0)),
        http_option("timeout", json!(0.5)),
        http_option("followRedirects", json!("false")),
        http_option("maxRedirects", json!(21)),
        http_option("encodeUrl", json!(false)),
    ] {
        assert!(
            document
                .edited(DocumentKind::Collection, &[invalid])
                .is_err()
        );
    }
    let edited = document
        .edited(
            DocumentKind::Collection,
            &[
                http_option("timeout", json!(1500)),
                http_option("followRedirects", json!(false)),
                http_option("maxRedirects", json!(20)),
            ],
        )
        .unwrap();
    let saved = save_document(document, edited).await.unwrap();
    assert_eq!(
        saved.value()["request"]["settings"]["http"],
        json!({"encodeUrl":true,"timeout":1500,"followRedirects":false,"maxRedirects":20})
    );
    assert!(
        saved
            .original()
            .contains("encodeUrl: true # keep this option")
    );

    fs::create_dir(root.join("nested")).unwrap();
    let folder = std::path::Path::new("nested");
    create_folder_defaults(
        root.clone(),
        folder.into(),
        vec![
            http_option("timeout", json!("inherit")),
            http_option("followRedirects", json!(true)),
            http_option("maxRedirects", json!(0)),
        ],
    )
    .await
    .unwrap();
    let scope = load_defaults(&root, folder).await.unwrap();
    assert_eq!(
        scope.document.value()["request"]["settings"]["http"],
        json!({"timeout":"inherit","followRedirects":true,"maxRedirects":0})
    );
}

#[tokio::test]
async fn missing_folder_defaults_are_explicit_exclusive_and_fenced_to_the_root() {
    let temp = tempfile::tempdir().unwrap();
    let root = create_collection(temp.path().into(), "API".into(), "api".into())
        .await
        .unwrap();
    fs::create_dir_all(root.join("parent/child")).unwrap();
    let folder = std::path::Path::new("parent/child");
    let scope = load_defaults(&root, folder).await.unwrap();
    assert!(scope.missing);
    assert_eq!(scope.ancestors.len(), 1);
    assert!(!root.join(folder).join("folder.yml").exists());
    let saved = create_folder_defaults(
        root.clone(),
        folder.into(),
        vec![edit(
            &["request", "headers"],
            Some(json!([{"name":"X-Scope","value":"child"}])),
        )],
    )
    .await
    .unwrap();
    assert_eq!(saved.value()["request"]["headers"][0]["value"], "child");
    let original = fs::read(saved.path()).unwrap();
    assert!(
        create_folder_defaults(root.clone(), folder.into(), vec![])
            .await
            .is_err()
    );
    assert_eq!(fs::read(saved.path()).unwrap(), original);
    assert!(!root.join("parent/folder.yml").exists());
    for folder in [
        "../",
        "/tmp",
        ".git",
        "environments",
        "node_modules",
        "missing",
        "parent/../../other",
    ] {
        assert!(
            load_defaults(&root, std::path::Path::new(folder))
                .await
                .is_err(),
            "{folder}"
        );
        assert!(
            create_folder_defaults(root.clone(), folder.into(), vec![])
                .await
                .is_err(),
            "{folder}"
        );
    }
    #[cfg(unix)]
    {
        let outside = temp.path().join("outside");
        fs::create_dir(&outside).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("escape")).unwrap();
        assert!(
            load_defaults(&root, std::path::Path::new("escape"))
                .await
                .is_err()
        );
        assert!(
            create_folder_defaults(root.clone(), "escape".into(), vec![])
                .await
                .is_err()
        );
        assert!(!outside.join("folder.yml").exists());
        std::os::unix::fs::symlink(outside.join("absent.yml"), root.join("parent/folder.yml"))
            .unwrap();
        assert!(load_defaults(&root, folder).await.is_err());
    }
}

#[tokio::test]
async fn saving_recovered_copies_keeps_full_configuration_and_never_overwrites_files() {
    let parent = tempfile::tempdir().unwrap();
    let root = create_collection(parent.path().into(), "API".into(), "api".into())
        .await
        .unwrap();
    let original = Document::from_yaml(root.join("original.yml"), SOURCE).unwrap();
    let mut value = original.value().clone();
    value["http"]["body"] = json!({"type":"json","data":"{\"recovered\":true}"});
    value["http"]["headers"] =
        json!([{"name":"X-Repeat","value":"one"},{"name":"X-Repeat","value":"two"}]);
    let saved = create_request_from_draft(
        root.clone(),
        "".into(),
        "Recovered copy".into(),
        value.clone(),
    )
    .await
    .unwrap();
    value["info"]["name"] = json!("Recovered copy");
    assert_eq!(saved.value(), &value);
    assert_eq!(saved.path(), root.join("recovered-copy.yml"));
    let bytes = fs::read(saved.path()).unwrap();
    assert!(
        create_request_from_draft(
            root.clone(),
            "".into(),
            "Recovered copy".into(),
            value.clone()
        )
        .await
        .is_err()
    );
    assert_eq!(fs::read(saved.path()).unwrap(), bytes);
    value["http"]["method"] = json!("bad method");
    assert!(
        create_request_from_draft(root.clone(), "".into(), "Invalid".into(), value)
            .await
            .is_err()
    );
    assert!(!root.join("invalid.yml").exists());
}

#[test]
fn rebuilding_a_dense_multiline_draft_keeps_it_under_the_yaml_file_limit() {
    let mut source = String::from(
        "info: {name: Lines, type: http}\nhttp:\n method: POST\n url: http://localhost/original\n body:\n  type: text\n  data: |\n",
    );
    source.push_str(&"   [\"A\",\"B\"]\n".repeat(575_000));
    source.push_str(
        "   Preserve the Unicode separators \u{0085}, \u{2028}, \u{2029}, and embedded \u{feff}.\n",
    );
    let original = Document::from_yaml("original.yml", source).unwrap();
    original.validate(DocumentKind::HttpRequest).unwrap();
    let exact = original.value().to_string();
    assert!(exact.len() > 8 * 1024 * 1024);
    let rebuilt = Document::from_request_draft(
        "recovered.yml",
        json!(exact),
        &[edit(
            &["http", "url"],
            Some(json!("http://localhost/edited")),
        )],
    )
    .unwrap();
    assert!(rebuilt.original().len() < 8 * 1024 * 1024);
    assert_eq!(rebuilt.value()["http"]["url"], "http://localhost/edited");
    assert_eq!(
        rebuilt.value()["http"]["body"],
        original.value()["http"]["body"]
    );
}

#[tokio::test]
async fn deleting_requests_preserves_neighbors_and_rejects_changed_or_unsafe_files() {
    let parent = tempfile::tempdir().unwrap();
    let root = create_collection(parent.path().into(), "API".into(), "api".into())
        .await
        .unwrap();
    create_folder(root.clone(), "".into(), "Users".into(), "users".into())
        .await
        .unwrap();
    let manifest = fs::read(root.join("opencollection.yml")).unwrap();
    let folder = fs::read(root.join("users/folder.yml")).unwrap();
    fs::write(root.join("keep.yml"), SOURCE).unwrap();
    for path in ["root.yml", "users/list.yaml"] {
        fs::write(root.join(path), SOURCE).unwrap();
        let original = Document::read(root.join(path)).await.unwrap();
        delete_request(root.clone(), original.clone())
            .await
            .unwrap();
        assert!(!original.path().exists());
        assert!(matches!(
            delete_request(root.clone(), original).await,
            Err(Error::Conflict { .. })
        ));
    }
    assert_eq!(
        collection_index(&root).await.unwrap().requests,
        ["keep.yml"]
    );
    assert_eq!(fs::read_to_string(root.join("keep.yml")).unwrap(), SOURCE);
    assert_eq!(fs::read(root.join("opencollection.yml")).unwrap(), manifest);
    assert_eq!(fs::read(root.join("users/folder.yml")).unwrap(), folder);

    let original = Document::read(root.join("keep.yml")).await.unwrap();
    let changed = format!("{SOURCE}# changed externally\n");
    fs::write(original.path(), &changed).unwrap();
    assert!(matches!(
        delete_request(root.clone(), original).await,
        Err(Error::Conflict { .. })
    ));
    assert_eq!(fs::read_to_string(root.join("keep.yml")).unwrap(), changed);
    fs::create_dir(root.join("environments")).unwrap();
    for path in [
        root.join("opencollection.yml"),
        root.join("users/folder.yml"),
        root.join(".hidden.yml"),
        root.join("environments/private.yml"),
        parent.path().join("outside.yml"),
    ] {
        let original = Document::from_yaml(&path, SOURCE).unwrap();
        assert!(delete_request(root.clone(), original).await.is_err());
    }
    #[cfg(unix)]
    {
        let path = root.join("linked.yml");
        fs::write(&path, SOURCE).unwrap();
        let original = Document::read(&path).await.unwrap();
        let outside = parent.path().join("outside.yml");
        fs::write(&outside, SOURCE).unwrap();
        fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&outside, &path).unwrap();
        assert!(matches!(
            delete_request(root.clone(), original).await,
            Err(Error::Conflict { .. })
        ));
        assert!(fs::symlink_metadata(path).unwrap().file_type().is_symlink());
        assert_eq!(fs::read_to_string(outside).unwrap(), SOURCE);
    }
}

#[tokio::test]
async fn new_collections_and_requests_are_valid_editable_and_never_overwrite() {
    let parent = tempfile::tempdir().unwrap();
    let root = create_collection(
        parent.path().into(),
        "Mi API: \"ñ\"".into(),
        "my-api".into(),
    )
    .await
    .unwrap();
    let index = collection_index(&root).await.unwrap();
    assert_eq!(index.name, "Mi API: \"ñ\"");
    assert!(index.requests.is_empty());
    let manifest = fs::read(root.join("opencollection.yml")).unwrap();
    assert!(
        create_collection(parent.path().into(), "Other".into(), "my-api".into())
            .await
            .is_err()
    );
    assert_eq!(fs::read(root.join("opencollection.yml")).unwrap(), manifest);
    let doc = create_request(
        root.clone(),
        String::new(),
        "List: \"users\"".into(),
        "list-users".into(),
        "GET".into(),
        "{{baseUrl}}/users".into(),
    )
    .await
    .unwrap();
    assert!(doc.diagnostics(DocumentKind::HttpRequest).is_empty());
    assert_eq!(doc.request_info().unwrap().name, "List: \"users\"");
    assert_eq!(
        collection_index(&root).await.unwrap().requests,
        ["list-users.yml"]
    );
    load_request(&root, "list-users.yml", None).await.unwrap();
    assert!(
        create_request(
            root.clone(),
            String::new(),
            "Duplicate".into(),
            "list-users".into(),
            "POST".into(),
            "https://example.com".into()
        )
        .await
        .is_err()
    );
    assert_eq!(fs::read_to_string(doc.path()).unwrap(), doc.original());
    let edited = doc
        .edited(
            DocumentKind::HttpRequest,
            &[edit(&["http", "method"], Some(json!("POST")))],
        )
        .unwrap();
    let saved = save_document(doc, edited).await.unwrap();
    assert_eq!(saved.request_info().unwrap().method, "POST");
    let unicode_name = "ñ".repeat(128);
    let unicode = create_request(
        root.clone(),
        String::new(),
        unicode_name.clone(),
        "unicode".into(),
        "GET".into(),
        "https://example.com".into(),
    )
    .await
    .unwrap();
    assert_eq!(unicode.request_info().unwrap().name, unicode_name);
    assert!(
        create_request(
            root,
            String::new(),
            "ñ".repeat(129),
            "too-long".into(),
            "GET".into(),
            "https://example.com".into()
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn requests_can_start_without_a_url_or_explicit_filename() {
    let parent = tempfile::tempdir().unwrap();
    let root = create_collection(parent.path().into(), "Test".into(), "test".into())
        .await
        .unwrap();
    for (name, file) in [
        ("List users", "list-users.yml"),
        ("Folder", "request-folder.yml"),
        ("CON", "request-con.yml"),
        ("東京", "request.yml"),
    ] {
        let doc = create_request(
            root.clone(),
            String::new(),
            name.into(),
            String::new(),
            "GET".into(),
            String::new(),
        )
        .await
        .unwrap();
        assert_eq!(doc.path(), root.join(file));
        assert_eq!(doc.value()["info"]["name"], name);
        assert_eq!(doc.value()["http"]["url"], "");
        assert!(doc.diagnostics(DocumentKind::HttpRequest).is_empty());
        assert!(doc.request_info().is_err());
        load_request(&root, file, None).await.unwrap();
        assert!(
            create_request(
                root.clone(),
                String::new(),
                name.into(),
                String::new(),
                "GET".into(),
                String::new(),
            )
            .await
            .is_err()
        );
        assert_eq!(fs::read_to_string(doc.path()).unwrap(), doc.original());
        let edited = doc
            .edited(
                DocumentKind::HttpRequest,
                &[edit(&["http", "url"], Some(json!("https://example.com")))],
            )
            .unwrap();
        save_document(doc, edited).await.unwrap();
        load_request(&root, file, None).await.unwrap();
    }
}

#[tokio::test]
async fn creation_rejects_escapes_reserved_paths_and_invalid_fields_before_writing() {
    let parent = tempfile::tempdir().unwrap();
    let root = create_collection(parent.path().into(), "Test".into(), "test".into())
        .await
        .unwrap();
    for file in [
        "../escape",
        "/absolute",
        "a/b",
        "a\\b",
        ".git",
        "CON",
        "lpt1",
    ] {
        assert!(
            create_request(
                root.clone(),
                String::new(),
                "Name".into(),
                file.into(),
                "GET".into(),
                "https://example.com".into()
            )
            .await
            .is_err(),
            "{file}"
        );
        assert!(
            create_collection(parent.path().into(), "Name".into(), file.into())
                .await
                .is_err(),
            "{file}"
        );
    }
    assert!(
        create_collection(parent.path().into(), "Name".into(), String::new())
            .await
            .is_err()
    );
    for file in ["opencollection", "folder"] {
        assert!(
            create_request(
                root.clone(),
                String::new(),
                "Name".into(),
                file.into(),
                "GET".into(),
                "https://example.com".into()
            )
            .await
            .is_err()
        );
    }
    for (name, method, url) in [
        (" ", "GET", "https://example.com"),
        ("Name", "GET\nPOST", "https://example.com"),
        ("Name", "", "https://example.com"),
        ("Name", "GET", "https://example.com\nheaders: bad"),
    ] {
        assert!(
            create_request(
                root.clone(),
                String::new(),
                name.into(),
                "invalid".into(),
                method.into(),
                url.into()
            )
            .await
            .is_err()
        );
    }
    assert!(!root.join("invalid.yml").exists());
    #[cfg(unix)]
    {
        let outside = parent.path().join("outside.yml");
        fs::write(&outside, "preserve").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link.yml")).unwrap();
        assert!(
            create_request(
                root.clone(),
                String::new(),
                "Link".into(),
                "link".into(),
                "GET".into(),
                "https://example.com".into()
            )
            .await
            .is_err()
        );
        assert_eq!(fs::read_to_string(outside).unwrap(), "preserve");
    }
    assert!(collection_index(root).await.unwrap().requests.is_empty());
}

#[tokio::test]
async fn no_op_preserves_bytes_mtime_and_permissions_and_scalar_edit_preserves_everything_else() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("request.yml");
    let source = SOURCE.replace('\n', "\r\n");
    fs::write(&file, &source).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&file, fs::Permissions::from_mode(0o640)).unwrap();
    }
    let original = Document::read(&file).await.unwrap();
    let modified = fs::metadata(&file).unwrap().modified().unwrap();
    let noop = original
        .edited(
            DocumentKind::HttpRequest,
            &[edit(&["http", "method"], Some(json!("GET")))],
        )
        .unwrap();
    save_document(original.clone(), noop).await.unwrap();
    assert_eq!(fs::metadata(&file).unwrap().modified().unwrap(), modified);
    assert_eq!(fs::read_to_string(&file).unwrap(), source);
    let changed = original
        .edited(
            DocumentKind::HttpRequest,
            &[edit(&["http", "method"], Some(json!("POST")))],
        )
        .unwrap();
    assert_eq!(
        changed.original(),
        source.replace("method: GET", "method: \"POST\"")
    );
    assert_eq!(
        changed.diagnostics(DocumentKind::HttpRequest),
        original.diagnostics(DocumentKind::HttpRequest)
    );
    save_document(original, changed).await.unwrap();
    assert_eq!(
        fs::read_to_string(&file).unwrap(),
        source.replace("method: GET", "method: \"POST\"")
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }
}

#[test]
fn defaults_row_options_round_trip_for_collections_and_folders() {
    for (kind, prefix) in [
        (
            DocumentKind::Collection,
            "opencollection: '1.0.0'\ninfo: {name: Test}\n",
        ),
        (DocumentKind::Folder, "info: {name: Test, type: folder}\n"),
    ] {
        let doc = Document::from_yaml("scope.yml", format!("{prefix}request:\n  headers:\n    - {{name: X-Trace, value: '{{{{limit}}}}'}} # keep comment\n  variables:\n    - {{name: limit, value: '7'}}\n")).unwrap();
        let changed = doc
            .edited(
                kind,
                &[
                    edit(&["request", "headers", "0", "required"], Some(json!(true))),
                    edit(&["request", "headers", "0", "sensitive"], Some(json!(true))),
                    edit(
                        &["request", "headers", "0", "description"],
                        Some(json!("Trace label")),
                    ),
                    edit(
                        &["request", "variables", "0", "value"],
                        Some(json!({"type":"number", "data":"7"})),
                    ),
                    edit(
                        &["request", "variables", "0", "required"],
                        Some(json!(true)),
                    ),
                    edit(
                        &["request", "variables", "0", "sensitive"],
                        Some(json!(true)),
                    ),
                    edit(
                        &["request", "variables", "0", "description"],
                        Some(json!("Maximum")),
                    ),
                ],
            )
            .unwrap();
        changed.validate(kind).unwrap();
        assert!(changed.original().contains("# keep comment"));
        assert_eq!(
            changed.value()["request"]["headers"][0],
            json!({"name":"X-Trace", "value":"{{limit}}", "required":true, "sensitive":true, "description":"Trace label"})
        );
        assert_eq!(
            changed.value()["request"]["variables"][0],
            json!({"name":"limit", "value":{"type":"number", "data":"7"}, "required":true, "sensitive":true, "description":"Maximum"})
        );
    }
}

#[test]
fn request_query_options_preserve_the_value_and_description_format() {
    let source = SOURCE.replace("  headers:\n", "  params:\n    - {name: trace, value: '{{label}}', type: query, description: {type: text/plain, content: Old}}\n  headers:\n");
    let doc = Document::from_yaml("request.yml", source).unwrap();
    let changed = doc
        .edited(
            DocumentKind::HttpRequest,
            &[
                edit(&["http", "params", "0", "required"], Some(json!(true))),
                edit(&["http", "params", "0", "sensitive"], Some(json!(true))),
                edit(
                    &["http", "params", "0", "description", "content"],
                    Some(json!("Trace label")),
                ),
            ],
        )
        .unwrap();
    assert_eq!(
        changed.value()["http"]["params"][0],
        json!({"name":"trace", "value":"{{label}}", "type":"query", "required":true,
        "sensitive":true, "description":{"type":"text/plain", "content":"Trace label"}})
    );
    assert_eq!(
        changed.value()["http"]["headers"],
        doc.value()["http"]["headers"]
    );
}

#[test]
fn request_header_options_round_trip_with_the_original_header_value() {
    let doc = Document::from_yaml("request.yml", SOURCE).unwrap();
    let changed = doc
        .edited(
            DocumentKind::HttpRequest,
            &[
                edit(&["http", "headers", "0", "required"], Some(json!(true))),
                edit(&["http", "headers", "0", "sensitive"], Some(json!(true))),
                edit(
                    &["http", "headers", "0", "description"],
                    Some(json!("Trace label")),
                ),
            ],
        )
        .unwrap();
    let header = &changed.value()["http"]["headers"][0];
    assert_eq!(header["value"], doc.value()["http"]["headers"][0]["value"]);
    assert_eq!(header["description"], "Trace label");
    assert_eq!(header["required"], true);
    assert_eq!(header["sensitive"], true);
    assert!(changed.original().contains("# conservar fila"));
}

#[test]
fn request_variable_options_round_trip_without_changing_other_rows() {
    let source = format!(
        "{SOURCE}\nruntime:\n  variables:\n    - name: units\n      value: '42'\n      description: {{type: text/plain, content: Old}}\n    - {{name: region, value: MX}} # keep\n"
    );
    let doc = Document::from_yaml("request.yml", source).unwrap();
    let changed = doc
        .edited(
            DocumentKind::HttpRequest,
            &[
                edit(
                    &["runtime", "variables", "0", "value"],
                    Some(json!({"type": "number", "data": "42"})),
                ),
                edit(
                    &["runtime", "variables", "0", "required"],
                    Some(json!(true)),
                ),
                edit(
                    &["runtime", "variables", "0", "sensitive"],
                    Some(json!(true)),
                ),
                edit(
                    &["runtime", "variables", "0", "description", "content"],
                    Some(json!("Quantity")),
                ),
            ],
        )
        .unwrap();
    assert_eq!(
        changed.value()["runtime"]["variables"][0],
        json!({"name": "units", "value": {"type": "number", "data": "42"}, "required": true,
            "sensitive": true, "description": {"type": "text/plain", "content": "Quantity"}})
    );
    assert!(
        changed
            .original()
            .contains("- {name: region, value: MX} # keep")
    );
    let unmasked = changed
        .edited(
            DocumentKind::HttpRequest,
            &[edit(&["runtime", "variables", "0", "sensitive"], None)],
        )
        .unwrap();
    assert!(
        unmasked.value()["runtime"]["variables"][0]
            .get("sensitive")
            .is_none()
    );
}

#[test]
fn edits_rows_body_auth_and_variables_without_losing_siblings_or_unknowns() {
    let doc = Document::from_yaml("request.yml", SOURCE).unwrap();
    let changed = doc
        .edited(
            DocumentKind::HttpRequest,
            &[
                edit(&["http", "headers", "0", "value"], Some(json!("true"))),
                edit(
                    &["http", "params"],
                    Some(json!([{"name":"q","value":"a & b","type":"query"}])),
                ),
                edit(
                    &["http", "body"],
                    Some(json!({"type":"json","data":"{\"name\":\"ñ\"}\n"})),
                ),
                edit(
                    &["http", "auth"],
                    Some(json!({"type":"bearer","token":"{{token}}"})),
                ),
                edit(
                    &["runtime", "variables"],
                    Some(json!([{"name":"local","value":"001"}])),
                ),
            ],
        )
        .unwrap();
    assert!(changed.original().contains("# conservar fila"));
    assert!(changed.original().contains("description: untouched"));
    assert!(
        changed
            .original()
            .contains("foreign: {note: 'keep unknown'}")
    );
    assert!(changed.original().contains("docs: |\n  multilínea ñ\n"));
    assert_eq!(changed.value()["http"]["headers"][0]["value"], "true");
    let changed = changed
        .edited(
            DocumentKind::HttpRequest,
            &[edit(
                &["http", "headers", "1"],
                Some(json!({"name":"X-New","value":"v"})),
            )],
        )
        .unwrap();
    assert_eq!(
        changed.value()["http"]["headers"].as_array().unwrap().len(),
        2
    );
    let changed = changed
        .edited(
            DocumentKind::HttpRequest,
            &[
                edit(&["http", "headers", "0"], None),
                edit(&["http", "body"], None),
            ],
        )
        .unwrap();
    assert_eq!(changed.value()["http"]["headers"][0]["name"], "X-New");
    assert!(changed.value()["http"].get("body").is_none());
    assert!(
        doc.edited(
            DocumentKind::HttpRequest,
            &[edit(&["foreign"], Some(json!("delete")))]
        )
        .is_err()
    );
    assert!(
        doc.edited(
            DocumentKind::HttpRequest,
            &[edit(&["http", "method"], Some(json!(7)))]
        )
        .is_err()
    );
}

#[tokio::test]
async fn external_edit_deletion_and_unwritable_file_never_overwrite_the_original() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("request.yml");
    fs::write(&file, SOURCE).unwrap();
    let original = Document::read(&file).await.unwrap();
    let changed = original
        .edited(
            DocumentKind::HttpRequest,
            &[edit(&["http", "method"], Some(json!("POST")))],
        )
        .unwrap();
    fs::write(&file, "external edit").unwrap();
    assert!(matches!(
        save_document(original.clone(), changed.clone()).await,
        Err(Error::Conflict { .. })
    ));
    assert_eq!(fs::read_to_string(&file).unwrap(), "external edit");
    fs::remove_file(&file).unwrap();
    assert!(matches!(
        save_document(original.clone(), changed.clone()).await,
        Err(Error::Conflict { .. })
    ));
    assert!(!file.exists());
    fs::write(&file, SOURCE).unwrap();
    let mut permissions = fs::metadata(&file).unwrap().permissions();
    permissions.set_readonly(true);
    fs::set_permissions(&file, permissions).unwrap();
    assert!(save_document(original, changed).await.is_err());
    assert_eq!(fs::read_to_string(&file).unwrap(), SOURCE);
}

#[tokio::test]
async fn environments_preserve_secret_declarations_and_refuse_overwrite_or_escape() {
    let dir = tempfile::tempdir().unwrap();
    let doc = create_environment(dir.path().into(), "local".into())
        .await
        .unwrap();
    let changed = doc.edited(DocumentKind::Environment, &[edit(&["variables"], Some(json!([
        {"name":"baseUrl","value":"http://127.0.0.1:3000","description":"API address"},
        {"name":"token","secret":true,"type":"string","description":{"type":"text/markdown","content":"Credential"}}
    ])))]).unwrap();
    let saved = save_document(doc, changed).await.unwrap();
    let described = saved
        .edited(
            DocumentKind::Environment,
            &[
                edit(
                    &["variables", "0", "description"],
                    Some(json!("QA API address")),
                ),
                edit(
                    &["variables", "1", "description", "content"],
                    Some(json!("Runtime credential")),
                ),
            ],
        )
        .unwrap();
    let saved = save_document(saved, described).await.unwrap();
    assert_eq!(
        saved.value()["variables"][0]["description"],
        "QA API address"
    );
    assert_eq!(
        saved.value()["variables"][1]["description"],
        json!({"type":"text/markdown","content":"Runtime credential"})
    );
    assert_eq!(
        saved.value()["variables"][0]["value"],
        "http://127.0.0.1:3000"
    );
    assert!(saved.value()["variables"][1].get("value").is_none());
    let edited = saved
        .edited(
            DocumentKind::Environment,
            &[
                edit(
                    &["variables", "2"],
                    Some(json!({"name":"other","value":"001"})),
                ),
                edit(&["variables", "1"], None),
                edit(&["variables", "0"], None),
                edit(&["variables", "0"], None),
            ],
        )
        .unwrap();
    assert_eq!(edited.value()["variables"], json!([]));
    let edited = edited
        .edited(
            DocumentKind::Environment,
            &[edit(
                &["variables"],
                Some(json!([{"name":"again","value":"value"}])),
            )],
        )
        .unwrap();
    save_document(saved, edited).await.unwrap();
    assert!(
        create_environment(dir.path().into(), "local".into())
            .await
            .is_err()
    );
    assert!(
        create_environment(dir.path().into(), "../escape".into())
            .await
            .is_err()
    );
}

#[test]
fn history_is_bounded_private_metadata_only_and_corruption_is_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.json");
    let mut history = History::open(path.clone()).unwrap();
    history
        .record(HistoryEntry::new(
            "legacy.yml",
            "GET",
            None,
            "timeout",
            0,
            0,
        ))
        .unwrap();
    let legacy = History::open(path.clone()).unwrap();
    assert_eq!(legacy.entries()[0].request_path, "legacy.yml");
    assert!(legacy.entries()[0].collection_key.is_none());
    assert_eq!(legacy.limit(), 200);
    for invalid in [
        "",
        "/private/collection/request.yml",
        "../request.yml",
        "https://token@example.com",
    ] {
        assert_eq!(
            HistoryEntry::new(invalid, "GET", None, "configuration", 0, 0).request_path,
            "[invalid path]"
        );
    }
    let root = dir.path().join("private-collection");
    let key = HistoryEntry::collection_key(&root);
    assert_ne!(key, HistoryEntry::collection_key(&dir.path().join("other")));
    for index in 0..205 {
        let mut entry =
            HistoryEntry::new("users/list.yml", "GET", Some(200), "response", index, 117);
        entry.collection_key = Some(key.clone());
        history.record(entry).unwrap();
    }
    assert_eq!(history.entries().len(), 200);
    let reopened = History::open(path.clone()).unwrap();
    assert_eq!(
        reopened
            .entries()
            .iter()
            .map(|entry| entry.elapsed_ms)
            .collect::<Vec<_>>(),
        (5..205).rev().collect::<Vec<_>>()
    );
    let raw = fs::read_to_string(&path).unwrap();
    assert!(!raw.contains("private-collection"));
    let value: serde_json::Value = serde_json::from_str(&raw).unwrap();
    let entry = value["entries"][0].as_object().unwrap();
    assert_eq!(entry.len(), 8);
    assert_eq!(entry["collectionKey"], key);
    for name in [
        "url",
        "headers",
        "body",
        "secrets",
        "variables",
        "auth",
        "environment",
    ] {
        assert!(!entry.contains_key(name));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    history.clear().unwrap();
    assert!(History::open(path.clone()).unwrap().entries().is_empty());
    fs::write(&path, b"corrupt").unwrap();
    assert!(History::open(path.clone()).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"corrupt");
}

#[test]
fn history_retention_persists_across_writers_and_clear() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("history.json");
    let mut writer = History::open(path.clone()).unwrap();
    let mut settings = History::open(path.clone()).unwrap();
    assert_eq!(settings.limit(), 200);

    settings.set_limit(225).unwrap();
    for index in 0..230 {
        writer
            .record(HistoryEntry::new(
                "request.yml",
                "GET",
                Some(200),
                "response",
                index,
                0,
            ))
            .unwrap();
    }
    assert_eq!(writer.limit(), 225);
    assert_eq!(writer.entries().len(), 225);

    settings.set_limit(3).unwrap();
    let reopened = History::open(path.clone()).unwrap();
    assert_eq!(reopened.limit(), 3);
    assert_eq!(
        reopened
            .entries()
            .iter()
            .map(|entry| entry.elapsed_ms)
            .collect::<Vec<_>>(),
        [229, 228, 227]
    );

    let saved = fs::read(&path).unwrap();
    for invalid in [0, nimblepost_core::MAX_HISTORY_LIMIT + 1] {
        assert!(settings.set_limit(invalid).is_err());
        assert_eq!(fs::read(&path).unwrap(), saved);
    }
    writer.clear().unwrap();
    let reopened = History::open(path.clone()).unwrap();
    assert_eq!(reopened.limit(), 3);
    assert!(reopened.entries().is_empty());

    fs::write(&path, b"corrupt").unwrap();
    assert!(settings.set_limit(200).is_err());
    assert_eq!(fs::read(&path).unwrap(), b"corrupt");
}

#[test]
fn fixture_requests_keep_all_other_lines_and_multiline_body_edits_preserve_following_nodes() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for relative in [
        "tests/fixtures/opencollection/nimblepost/request.yml",
        "tests/fixtures/opencollection/bruno/get-users.yml",
        "tests/fixtures/opencollection/bruno/users/create-user.yml",
    ] {
        let source = fs::read_to_string(root.join(relative)).unwrap();
        let doc = Document::from_yaml(relative, source).unwrap();
        let changed = doc
            .edited(
                DocumentKind::HttpRequest,
                &[edit(&["http", "method"], Some(json!("PATCH")))],
            )
            .unwrap();
        let untouched = |source: &str| {
            source
                .lines()
                .filter(|line| !line.trim_start().starts_with("method:"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        assert_eq!(untouched(doc.original()), untouched(changed.original()));
    }
    let source = fs::read_to_string(root.join("examples/basic-http/users/create.yml")).unwrap()
        + "\ndocs: |\n  following node\n";
    let doc = Document::from_yaml("request.yml", source).unwrap();
    let changed = doc
        .edited(
            DocumentKind::HttpRequest,
            &[edit(
                &["http", "body", "data"],
                Some(json!("{\"new\":true}\n")),
            )],
        )
        .unwrap();
    assert!(changed.original().ends_with("docs: |\n  following node\n"));
    assert_eq!(changed.value()["http"]["body"]["data"], "{\"new\":true}\n");
}

#[tokio::test]
async fn nested_folders_and_requests_are_indexed_and_reject_unsafe_destinations() {
    let parent = tempfile::tempdir().unwrap();
    let root = create_collection(parent.path().into(), "API".into(), "api".into())
        .await
        .unwrap();
    let users = create_folder(root.clone(), "".into(), "Users".into(), "users".into())
        .await
        .unwrap();
    create_folder(root.clone(), "users".into(), "Admin".into(), "admin".into())
        .await
        .unwrap();
    assert_eq!(
        collection_index(&root).await.unwrap().folders,
        ["users", "users/admin"]
    );
    Document::read(users.join("folder.yml"))
        .await
        .unwrap()
        .validate(DocumentKind::Folder)
        .unwrap();
    let doc = create_request(
        root.clone(),
        "users/admin".into(),
        "List".into(),
        "list".into(),
        "GET".into(),
        "https://example.com".into(),
    )
    .await
    .unwrap();
    assert_eq!(doc.path(), root.join("users/admin/list.yml"));
    load_request(&root, "users/admin/list.yml", None)
        .await
        .unwrap();
    let metadata = fs::read(users.join("folder.yml")).unwrap();
    assert!(
        create_folder(root.clone(), "".into(), "Overwrite".into(), "users".into())
            .await
            .is_err()
    );
    assert_eq!(fs::read(users.join("folder.yml")).unwrap(), metadata);
    for folder in [
        "../",
        "/",
        "users/../users",
        "missing",
        "environments",
        ".git",
    ] {
        assert!(
            create_request(
                root.clone(),
                folder.into(),
                "Escape".into(),
                "escape".into(),
                "GET".into(),
                "https://example.com".into()
            )
            .await
            .is_err(),
            "{folder}"
        );
        assert!(
            create_folder(
                root.clone(),
                folder.into(),
                "Escape".into(),
                "escape".into()
            )
            .await
            .is_err(),
            "{folder}"
        );
    }
    assert!(
        create_folder(
            root.clone(),
            "".into(),
            "Reserved".into(),
            "environments".into()
        )
        .await
        .is_err()
    );
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(parent.path(), root.join("link")).unwrap();
        assert!(
            create_folder(
                root.clone(),
                "link".into(),
                "Escape".into(),
                "escape".into()
            )
            .await
            .is_err()
        );
        assert!(!parent.path().join("escape").exists());
    }
    assert_eq!(
        collection_index(root).await.unwrap().requests,
        ["users/admin/list.yml"]
    );
}

#[tokio::test]
async fn folder_rename_preserves_nested_files_and_rejects_collisions_or_unsafe_paths() {
    let parent = tempfile::tempdir().unwrap();
    let root = create_collection(parent.path().into(), "API".into(), "api".into())
        .await
        .unwrap();
    let source = create_folder(root.clone(), "".into(), "Users".into(), "users".into())
        .await
        .unwrap();
    create_folder(root.clone(), "users".into(), "Admin".into(), "admin".into())
        .await
        .unwrap();
    fs::write(source.join("admin/list.yml"), SOURCE).unwrap();
    fs::write(source.join(".notes"), "private notes").unwrap();
    let metadata = fs::read(source.join("folder.yml")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(
            source.join("admin/list.yml"),
            fs::Permissions::from_mode(0o640),
        )
        .unwrap();
    }
    fs::create_dir(root.join("occupied")).unwrap();
    for name in [
        "occupied",
        "../escape",
        "",
        ".hidden",
        "environments",
        "CON",
        "a/b",
    ] {
        assert!(
            rename_folder(root.clone(), "users".into(), name.into())
                .await
                .is_err(),
            "{name}"
        );
        assert_eq!(
            fs::read_to_string(source.join("admin/list.yml")).unwrap(),
            SOURCE
        );
    }
    for folder in ["", "../", "users/../users", "missing"] {
        assert!(
            rename_folder(root.clone(), folder.into(), "members".into())
                .await
                .is_err(),
            "{folder}"
        );
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(parent.path(), root.join("link")).unwrap();
        assert!(
            rename_folder(root.clone(), "link".into(), "members".into())
                .await
                .is_err()
        );
    }
    let renamed = rename_folder(root.clone(), "users".into(), "members".into())
        .await
        .unwrap();
    assert_eq!(renamed, root.join("members"));
    assert!(!source.exists());
    assert!(root.join("occupied").is_dir());
    assert_eq!(fs::read(renamed.join("folder.yml")).unwrap(), metadata);
    assert_eq!(
        fs::read_to_string(renamed.join("admin/list.yml")).unwrap(),
        SOURCE
    );
    assert_eq!(
        fs::read_to_string(renamed.join(".notes")).unwrap(),
        "private notes"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(renamed.join("admin/list.yml"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o640
        );
    }
    assert_eq!(
        collection_index(&root).await.unwrap().requests,
        ["members/admin/list.yml"]
    );
    assert_eq!(
        rename_folder(root.clone(), "members".into(), "members".into())
            .await
            .unwrap(),
        renamed
    );
    rename_folder(root.clone(), "members/admin".into(), "staff".into())
        .await
        .unwrap();
    assert_eq!(
        collection_index(&root).await.unwrap().requests,
        ["members/staff/list.yml"]
    );
}

#[tokio::test]
async fn rename_and_duplicate_preserve_yaml_permissions_and_protect_existing_or_changed_files() {
    let parent = tempfile::tempdir().unwrap();
    let root = create_collection(parent.path().into(), "API".into(), "api".into())
        .await
        .unwrap();
    create_folder(root.clone(), "".into(), "Users".into(), "users".into())
        .await
        .unwrap();
    let source = root.join("users/list.yaml");
    fs::write(&source, SOURCE).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&source, fs::Permissions::from_mode(0o640)).unwrap();
    }
    let original = Document::read(&source).await.unwrap();
    let copy = duplicate_request(
        root.clone(),
        original.clone(),
        "Test copy".into(),
        "list-copy".into(),
    )
    .await
    .unwrap();
    assert_eq!(fs::read_to_string(&source).unwrap(), SOURCE);
    assert_eq!(
        copy.original(),
        SOURCE.replace("name: Test", "name: \"Test copy\"")
    );
    assert_eq!(copy.path(), root.join("users/list-copy.yaml"));
    assert_eq!(
        copy.diagnostics(DocumentKind::HttpRequest),
        original.diagnostics(DocumentKind::HttpRequest)
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(copy.path()).unwrap().permissions().mode() & 0o777,
            0o640
        );
    }
    assert!(
        rename_request(
            root.clone(),
            original.clone(),
            "Collision".into(),
            "list-copy".into()
        )
        .await
        .is_err()
    );
    assert_eq!(fs::read_to_string(&source).unwrap(), SOURCE);
    let renamed = rename_request(
        root.clone(),
        copy.clone(),
        "Renamed".into(),
        "renamed".into(),
    )
    .await
    .unwrap();
    assert!(!copy.path().exists());
    assert_eq!(
        renamed.original(),
        SOURCE.replace("name: Test", "name: \"Renamed\"")
    );
    let same_path = rename_request(
        root.clone(),
        renamed.clone(),
        "Name only".into(),
        "renamed".into(),
    )
    .await
    .unwrap();
    assert_eq!(same_path.path(), renamed.path());
    assert_eq!(same_path.value()["info"]["name"], "Name only");
    fs::write(&source, format!("{SOURCE}# external change\n")).unwrap();
    assert!(
        duplicate_request(
            root.clone(),
            original.clone(),
            "Stale".into(),
            "stale".into()
        )
        .await
        .is_err()
    );
    assert!(
        rename_request(root.clone(), original, "Stale".into(), "stale".into())
            .await
            .is_err()
    );
    assert!(!root.join("users/stale.yaml").exists());
    assert_eq!(
        fs::read_to_string(&source).unwrap(),
        format!("{SOURCE}# external change\n")
    );
    assert_eq!(
        collection_index(root).await.unwrap().requests,
        ["users/list.yaml", "users/renamed.yaml"]
    );
}

#[tokio::test]
async fn concurrent_creates_respect_the_index_limit_and_renames_do_not_consume_a_slot() {
    let dir = tempfile::tempdir().unwrap();
    let root = create_collection(dir.path().into(), "API".into(), "api".into())
        .await
        .unwrap();
    fs::create_dir(root.join("nested")).unwrap();
    for i in 0..9_999 {
        fs::write(root.join(format!("nested/{i}.yml")), "").unwrap();
    }
    fs::write(
        root.join("nested/folder.yml"),
        "info: {name: Nested, type: folder}",
    )
    .unwrap();
    fs::write(root.join(".ignored.yml"), "").unwrap();
    let new_request = |name: &str| {
        create_request(
            root.clone(),
            "".into(),
            name.into(),
            name.into(),
            "GET".into(),
            "https://example.invalid".into(),
        )
    };
    let (a, b) = tokio::join!(new_request("a"), new_request("b"));
    let (created, failure) = match (a, b) {
        (Ok(doc), Err(err)) | (Err(err), Ok(doc)) => (doc, err),
        _ => panic!("exactly one writer can take the final slot"),
    };
    assert!(failure.to_string().contains("10,000"));
    assert!(
        duplicate_request(root.clone(), created.clone(), "Copy".into(), "copy".into())
            .await
            .is_err()
    );
    assert!(!root.join("copy.yml").exists());
    rename_request(root.clone(), created, "Moved".into(), "moved".into())
        .await
        .unwrap();
    assert_eq!(
        collection_index(&root).await.unwrap().requests.len(),
        10_000
    );
}
