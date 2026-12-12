use nimblepost_core::{
    CancellationToken, Document, DocumentKind, Error, ExecutionContext, FieldEdit, LoadedRequest,
    collection_index, create_environment, create_environment_from_keys, delete_environment,
    duplicate_environment, environment_variable_usage, export_environment, import_environment,
    load_environment, load_request, resolve_request, run_request_with_origin, save_document,
};
use serde_json::json;
use std::{collections::BTreeMap, fs};
use tokio::net::TcpListener;

const ENVIRONMENT: &str = r#"name: Staging
color: '#5588dc'
variables:
  - {name: baseUrl, value: 'http://staging.example.test'}
  - {name: token, secret: true, type: string}
externalSecrets:
  type: hashicorp-vault-server
  variables:
    - {name: external, path: staging/api}
"#;

#[tokio::test]
async fn environment_export_is_portable_and_does_not_replace_existing_files() {
    let output = tempfile::tempdir().unwrap();
    for bundled in [false, true] {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let marker = root.join("opencollection.yml");
        let header = "opencollection: '1.0.0'\ninfo: {name: Test}\n";
        let source = format!("{ENVIRONMENT}dotEnvFilePath: private.env\nextends: private-parent\n");
        if bundled {
            let entry = source.lines().collect::<Vec<_>>().join("\n      ");
            fs::write(
                &marker,
                format!("{header}bundled: true\nconfig:\n  environments:\n    - {entry}\n"),
            )
            .unwrap();
        } else {
            fs::write(&marker, header).unwrap();
            fs::create_dir(root.join("environments")).unwrap();
            fs::write(root.join("environments/staging.yml"), &source).unwrap();
        }
        let environment = load_environment(&root, "Staging").await.unwrap();
        let path = output.path().join(format!("staging-{bundled}.yml"));
        export_environment(environment.clone(), path.clone())
            .await
            .unwrap();
        let saved = fs::read_to_string(&path).unwrap();
        let exported = Document::from_yaml(&path, saved.clone()).unwrap();
        exported.validate(DocumentKind::Environment).unwrap();
        assert_eq!(
            exported.value(),
            &json!({
                "name":"Staging", "color":"#5588dc", "variables":[
                    {"name":"baseUrl", "value":"http://staging.example.test"},
                    {"name":"token", "secret":true, "type":"string"}
                ]
            })
        );
        assert!(export_environment(environment, path.clone()).await.is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), saved);
        assert_eq!(
            load_environment(&root, "Staging").await.unwrap().value()["dotEnvFilePath"],
            "private.env"
        );
    }
}

#[tokio::test]
async fn importing_yaml_and_dotenv_declarations_uses_the_collection_layout() {
    for bundled in [false, true] {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        fs::write(
            root.join("opencollection.yml"),
            format!("opencollection: '1.0.0'\ninfo: {{name: Test}}\nbundled: {bundled}\n"),
        )
        .unwrap();
        let source = Document::from_yaml("source.yml", ENVIRONMENT).unwrap();
        import_environment(root.clone(), source.clone())
            .await
            .unwrap();
        let imported = load_environment(&root, "Staging").await.unwrap();
        assert_eq!(imported.value()["color"], "#5588dc");
        assert_eq!(
            imported.value()["variables"][0]["value"],
            "http://staging.example.test"
        );
        assert!(imported.value()["externalSecrets"].is_null());
        assert!(import_environment(root.clone(), source).await.is_err());

        create_environment_from_keys(
            root.clone(),
            "Local file".into(),
            vec!["TOKEN".into(), "HOST".into()],
        )
        .await
        .unwrap();
        let imported = load_environment(&root, "Local file").await.unwrap();
        assert_eq!(
            imported.value()["variables"],
            json!([
                {"name":"TOKEN","type":"string","secret":true},
                {"name":"HOST","type":"string","secret":true}
            ])
        );
        assert!(
            create_environment_from_keys(root.clone(), "Invalid".into(), vec!["bad key".into()])
                .await
                .is_err()
        );
        assert_eq!(
            collection_index(&root).await.unwrap().environments,
            ["Local file", "Staging"]
        );
    }
}

#[tokio::test]
async fn copying_and_deleting_environments_is_revision_checked_in_both_layouts() {
    for bundled in [false, true] {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let marker = root.join("opencollection.yml");
        let header = "opencollection: '1.0.0'\ninfo: {name: Test}\n";
        if bundled {
            let entry = ENVIRONMENT.lines().collect::<Vec<_>>().join("\n      ");
            fs::write(&marker, format!("{header}bundled: true\nconfig:\n  environments:\n    - {entry}\n# retain this comment\n")).unwrap();
        } else {
            fs::write(&marker, header).unwrap();
            fs::create_dir(root.join("environments")).unwrap();
            fs::write(root.join("environments/staging.yml"), ENVIRONMENT).unwrap();
        }
        let original = load_environment(&root, "Staging").await.unwrap();
        let copy = duplicate_environment(root.clone(), "Staging copy".into(), original.clone())
            .await
            .unwrap();
        assert_eq!(copy.value()["color"], "#5588dc");
        assert!(copy.value()["externalSecrets"].is_null());
        assert_eq!(
            copy.value()["variables"][1],
            json!({"name":"token","secret":true,"type":"string"})
        );
        assert!(
            load_environment(&root, "Staging").await.unwrap().value()["externalSecrets"]
                .is_object()
        );
        assert!(
            create_environment(root.clone(), "Staging copy".into())
                .await
                .is_err()
        );

        let bytes = fs::read(copy.file_path()).unwrap();
        let duplicate = copy
            .edited(
                DocumentKind::Environment,
                &[FieldEdit {
                    path: vec!["name".into()],
                    value: Some(json!("Staging")),
                }],
            )
            .unwrap();
        let conflict = save_document(copy.clone(), duplicate).await.err().unwrap();
        assert!(conflict.to_string().contains("already used"), "{conflict}");
        assert_eq!(fs::read(copy.file_path()).unwrap(), bytes);
        assert_eq!(
            collection_index(&root).await.unwrap().environments,
            ["Staging", "Staging copy"]
        );

        let changed = copy
            .edited(
                DocumentKind::Environment,
                &[FieldEdit {
                    path: vec!["color".into()],
                    value: Some(json!("#a171d9")),
                }],
            )
            .unwrap();
        let changed = save_document(copy.clone(), changed).await.unwrap();
        assert!(matches!(
            delete_environment(root.clone(), copy.clone()).await,
            Err(Error::Conflict { .. })
        ));
        assert!(matches!(
            duplicate_environment(root.clone(), "outdated".into(), copy).await,
            Err(Error::Conflict { .. })
        ));
        assert_eq!(
            collection_index(&root).await.unwrap().environment_colors["Staging copy"],
            "#a171d9"
        );
        delete_environment(root.clone(), changed).await.unwrap();
        assert_eq!(
            collection_index(&root).await.unwrap().environments,
            ["Staging"]
        );
        if bundled {
            assert!(
                fs::read_to_string(marker)
                    .unwrap()
                    .contains("# retain this comment")
            );
        }
    }
}

#[tokio::test]
async fn preview_and_usage_share_interpolation_and_provenance_without_disclosing_secrets() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    fs::write(
        root.join("opencollection.yml"),
        r#"opencollection: '1.0.0'
info: {name: Test}
request:
  headers: [{name: X-Tenant, value: '{{ tenant }}'}]
  variables: [{name: tenant, value: default}]
  auth: {type: bearer, token: '{{sharedSecret}}'}
"#,
    )
    .unwrap();
    fs::create_dir(root.join("environments")).unwrap();
    fs::write(
        root.join("environments/staging.yml"),
        &ENVIRONMENT[..ENVIRONMENT.find("externalSecrets:").unwrap()],
    )
    .unwrap();
    fs::write(
        root.join("one.yml"),
        r#"info: {type: http, name: First}
http:
  method: GET
  url: '{{baseUrl}}/path/{{token}}'
  auth: {type: bearer, token: '{{appSecret}}'}
  params:
    - {name: unused, value: '{{ignored}}', disabled: true, type: query}
runtime:
  variables:
    - {name: tenant, value: from-request}
"#,
    )
    .unwrap();
    let mut request = load_request(&root, "one.yml", Some("Staging"))
        .await
        .unwrap();
    let context = ExecutionContext {
        secrets: BTreeMap::from([("token".into(), "private-value.example.test".into())]),
        ..Default::default()
    };
    let preview = serde_json::to_value(resolve_request(&request, &context).unwrap()).unwrap();
    assert_eq!(preview["origin"], "http://staging.example.test");
    assert!(!preview.to_string().contains("private-value"));
    let variables = preview["variables"].as_array().unwrap();
    assert_eq!(
        variables
            .iter()
            .map(|row| row["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["appSecret", "baseUrl", "tenant", "token"]
    );
    assert_eq!(variables[0]["missing"], true);
    assert_eq!(variables[2]["scope"], "request");
    assert_eq!(variables[2]["value"], "from-request");
    assert_eq!(variables[3]["missing"], false);
    assert!(variables[3]["value"].is_null());
    assert!(
        environment_variable_usage(&root, "tenant")
            .await
            .unwrap()
            .requests
            .iter()
            .any(|entry| entry.path == "one.yml")
    );
    assert!(
        environment_variable_usage(&root, "sharedSecret")
            .await
            .unwrap()
            .requests
            .is_empty()
    );
    request.set_http_target("GET".into(), "http://{{token}}/".into());
    let redacted = resolve_request(&request, &context).unwrap();
    assert!(redacted.origin.is_none());
    assert!(
        !serde_json::to_string(&redacted)
            .unwrap()
            .contains("private-value")
    );
}

#[tokio::test]
async fn protected_origin_is_enforced_after_the_before_request_hook() {
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = server.local_addr().unwrap();
    let draft = Document::from_request_draft("protected.yml", json!({
        "info": {"type": "http", "name": "Protected"},
        "http": {"method": "GET", "url": "{{baseUrl}}/protected"},
        "runtime": {
            "variables": [{"name":"baseUrl","value":"http://127.0.0.1:1"}],
            "scripts":[{"type":"before-request","code":format!("api.variables.set('baseUrl', 'http://{address}');")}]
        }
    }), &[]).unwrap();
    let request = LoadedRequest::standalone(draft).unwrap();
    let context = ExecutionContext::default();
    let approval = resolve_request(&request, &context).unwrap().origin.unwrap();
    let cancel = CancellationToken::new();
    let error = run_request_with_origin(&request, &context, true, Some(&approval), &cancel)
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("protected destination changed"));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(75), server.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn bundled_lifecycle_handles_missing_config_and_flow_sequences() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let marker = root.join("opencollection.yml");
    for source in [
        "opencollection: '1.0.0'\ninfo: {name: Test}\nbundled: true\n",
        "opencollection: '1.0.0'\ninfo: {name: Test}\nbundled: true\nconfig: {}\n",
        "opencollection: '1.0.0'\ninfo: {name: Test}\nbundled: true\nconfig: {environments: []}\n",
    ] {
        fs::write(&marker, source).unwrap();
        create_environment(root.clone(), "First".into())
            .await
            .unwrap();
        create_environment(root.clone(), "Second".into())
            .await
            .unwrap();
        let first = load_environment(&root, "First").await.unwrap();
        delete_environment(root.clone(), first).await.unwrap();
        let second = load_environment(&root, "Second").await.unwrap();
        delete_environment(root.clone(), second).await.unwrap();
        assert!(
            collection_index(&root)
                .await
                .unwrap()
                .environments
                .is_empty()
        );
    }
}
