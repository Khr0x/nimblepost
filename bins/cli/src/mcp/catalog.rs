//! Tool discovery and validation of tools/call arguments.
use rmcp::model::Tool;
use serde_json::{Map, Value, json};
use std::{collections::BTreeMap, sync::Arc};

pub struct Definition {
    pub tool: Tool,
    pub validator: jsonschema::Validator,
    pub writes: bool,
}

fn object(properties: Value, optional: &[&str]) -> Value {
    let required: Vec<_> = properties
        .as_object()
        .expect("object properties")
        .keys()
        .filter(|key| !optional.contains(&key.as_str()))
        .collect();
    json!({"type":"object","properties":properties,"required":required})
}

fn execution_output(name: &str) -> Option<Value> {
    let text = json!({"type":"string"});
    let nullable_text = json!({"type":["string","null"]});
    let flag = json!({"type":"boolean"});
    let count = json!({"type":"integer","minimum":0});
    let run_id = json!({"type":"integer","minimum":1});
    let variable = || {
        object(
            json!({
                "name":text,"value":nullable_text,"scope":nullable_text,"path":nullable_text,
                "secret":flag,"sensitive":flag,"missing":flag
            }),
            &[],
        )
    };
    let preview = |variable: &Value| {
        let resolution = object(
            json!({
                "origin":nullable_text,"destinationIssue":nullable_text,
                "variables":{"type":"array","items":variable}
            }),
            &[],
        );
        object(json!({"method":text,"resolution":resolution}), &[])
    };
    Some(match name {
        "preview_request" => preview(&variable()),
        "compare_environments" => {
            let variable = variable();
            let preview = preview(&variable);
            let side = json!({"anyOf":[variable,{"type":"null"}]});
            let difference = object(json!({"name":text,"active":side,"compared":side}), &[]);
            object(
                json!({
                    "active":preview,"compared":preview,
                    "differences":{"type":"array","items":difference}
                }),
                &[],
            )
        }
        "run_request" => object(json!({"run_id":run_id,"state":{"const":"started"}}), &[]),
        "get_run" | "cancel_run" => {
            let mut status = object(
                json!({
                    "run_id":run_id,"state":{"enum":["running","completed","failed","cancelled"]},
                    "elapsed_ms":count,"history_warning":flag,"error":text,
                    "http_status":count,"body_bytes":count,"tests":count,"passed":count
                }),
                &["error", "http_status", "body_bytes", "tests", "passed"],
            );
            status["allOf"] = json!([
                {"if":{"properties":{"state":{"const":"completed"}}},
                 "then":{"required":["http_status","body_bytes","tests","passed"]}},
                {"if":{"properties":{"state":{"const":"failed"}}},
                 "then":{"required":["error"]}}
            ]);
            status
        }
        "get_response_headers" => {
            let header = object(json!({"name":text,"value":text}), &[]);
            object(json!({"headers":{"type":"array","items":header}}), &[])
        }
        "get_response_body" => {
            let pointer = object(json!({"value":{}}), &[]);
            let page = object(
                json!({
                    "encoding":{"enum":["utf8","base64"]},"body":text,
                    "next_offset":{"type":"integer","minimum":0,"description":"Byte offset for the next page. Equals total_bytes on the last page."},
                    "total_bytes":count
                }),
                &[],
            );
            json!({"type":"object","oneOf":[pointer,page]})
        }
        "get_test_results" => {
            let test = object(
                json!({
                    "kind":{"enum":["declarative","script"]},"index":count,
                    "status":{"enum":["passed","failed","error"]},"message":text,
                    "expected":{"type":"number"},"actual":count
                }),
                &["expected", "actual"],
            );
            object(json!({"tests":{"type":"array","items":test}}), &[])
        }
        "list_history" => {
            let entry = object(
                json!({
                    "timestamp":count,"requestPath":text,"collectionKey":text,"method":text,
                    "status":{"type":["integer","null"]},"outcome":text,
                    "elapsedMs":count,"bodyBytes":count
                }),
                &["collectionKey"],
            );
            object(
                json!({"total":count,"items":{"type":"array","items":entry}}),
                &[],
            )
        }
        _ => return None,
    })
}

pub fn catalog() -> BTreeMap<&'static str, Definition> {
    let mut tools = BTreeMap::new();
    let mut add = |name, description, fields: &str, writes| {
        let mut required = Vec::new();
        let mut properties = Map::new();
        for field in fields.split_whitespace() {
            let key = field.trim_end_matches('?');
            if field == key {
                required.push(key);
            }
            let schema = match key {
                "workspace_id" | "draft_id" | "run_id" => json!({"type":"integer","minimum":1}),
                "offset" => json!({"type":"integer","minimum":0}),
                "limit" => json!({"type":"integer","minimum":1,"maximum":100}),
                "allow_scripts" => json!({"type":"boolean"}),
                "open_in_desktop" => {
                    json!({"type":"boolean","description":"Also apply this selection in NimblePost Desktop for this profile when it can switch safely. Requires --write."})
                }
                "environment" if matches!(name, "preview_request" | "run_request") => {
                    json!({"type":"string","maxLength":8192,"description":"An environment name. Omit to use the environment selected on this connection, or use an empty string to run without an environment."})
                }
                "edits" => {
                    json!({"type":"array","minItems":1,"maxItems":nimblepost_core::MAX_DRAFT_EDITS,"items":{"type":"object","additionalProperties":false,"required":["path","value"],"properties":{"path":{"type":"array","minItems":1,"maxItems":10,"items":{"type":"string"}},"value":{}}},"description":"Ordered OpenCollection field edits. Set value to null to remove. Address array rows by zero-based string index. Example: [{\"path\":[\"http\",\"headers\",\"0\",\"value\"],\"value\":\"es-MX\"}]."})
                }
                _ => json!({"type":"string","maxLength":8192}),
            };
            properties.insert(key.to_owned(), schema);
        }
        if name == "update_request" {
            let set = properties["edits"]["items"].take();
            let reorder = json!({"type":"object","additionalProperties":false,"required":["path","order"],"properties":{"path":{"enum":[["http","headers"],["http","params"]]},"order":{"type":"array","items":{"type":"integer","minimum":0},"uniqueItems":true}}});
            properties["edits"]["items"] = json!({"oneOf":[set,reorder]});
        }
        let schema = json!({"type":"object","additionalProperties":false,"properties":properties,"required":required});
        let validator = jsonschema::validator_for(&schema).expect("valid built-in tool schema");
        let mut tool = Tool::new(name, description, schema.as_object().unwrap().clone());
        if let Some(Value::Object(schema)) = execution_output(name) {
            tool = tool.with_raw_output_schema(Arc::new(schema));
        }
        tools.insert(
            name,
            Definition {
                tool,
                validator,
                writes,
            },
        );
    };
    add(
        "get_context",
        "Show this connection's selection and launch permissions.",
        "",
        false,
    );
    add(
        "list_workspaces",
        "List workspace IDs and names.",
        "",
        false,
    );
    add(
        "get_workspace",
        "Inspect one workspace and its collection references.",
        "workspace_id",
        false,
    );
    add(
        "select_workspace",
        "Select a workspace for this connection. Set open_in_desktop when the user wants the NimblePost app to switch too.",
        "workspace_id open_in_desktop?",
        false,
    );
    add(
        "create_workspace",
        "Create a named workspace.",
        "name",
        true,
    );
    add(
        "rename_workspace",
        "Rename one workspace.",
        "workspace_id name",
        true,
    );
    add(
        "duplicate_workspace",
        "Copy workspace references to a new named workspace.",
        "workspace_id name",
        true,
    );
    add(
        "remove_workspace",
        "Remove a workspace reference; keep collection files.",
        "workspace_id",
        true,
    );
    add(
        "list_collections",
        "List collections in the selected workspace.",
        "",
        false,
    );
    add(
        "get_collection",
        "Inspect one registered collection by collection_id.",
        "collection_id",
        false,
    );
    add(
        "select_collection",
        "Select a registered collection for this connection. Set open_in_desktop if the user wants to open it in Desktop too.",
        "collection_id open_in_desktop?",
        false,
    );
    add(
        "create_collection",
        "Create and register a new collection. Omit parent to use the collection base folder from NimblePost Settings. An explicit parent must be in an authorized directory.",
        "parent? name folder",
        true,
    );
    add(
        "attach_collection",
        "Attach an existing collection under a configured --root.",
        "path",
        true,
    );
    add(
        "detach_collection",
        "Remove this reference without deleting collection files.",
        "collection_id",
        true,
    );
    add(
        "list_items",
        "List child folders and HTTP requests, with pagination.",
        "folder? offset? limit?",
        false,
    );
    add(
        "search_requests",
        "Find requests by name, method, folder or URL path. Returns paginated matches.",
        "query offset? limit?",
        false,
    );
    add(
        "create_folder",
        "Create a named folder in the selected collection.",
        "folder? name",
        true,
    );
    add(
        "rename_folder",
        "Rename an existing relative folder. Use a new name without spaces, such as Orders-Renamed.",
        "folder name",
        true,
    );
    add(
        "get_defaults",
        "Read editable defaults and ancestors. Omit folder for collection defaults.",
        "folder?",
        false,
    );
    add(
        "update_defaults",
        "Edit defaults at the revision returned by get_defaults.",
        "folder? revision edits",
        true,
    );
    add(
        "get_request",
        "Read a request and its revision. request_id is its collection-relative logical path.",
        "request_id",
        false,
    );
    add(
        "create_request",
        "Start an unsaved named HTTP draft in a folder. Defaults to GET.",
        "name folder? method? url?",
        false,
    );
    add(
        "edit_request",
        "Start an isolated draft from a saved request.",
        "request_id",
        false,
    );
    add(
        "update_request",
        "Apply field edits atomically to a draft. Use http.headers, http.params, http.auth, http.body, runtime.variables, runtime.scripts, runtime.assertions or settings.",
        "draft_id edits",
        false,
    );
    add(
        "get_request_diff",
        "Show changed fields between a draft and its base.",
        "draft_id",
        false,
    );
    add(
        "save_request",
        "Save the draft if its source is current.",
        "draft_id",
        true,
    );
    add(
        "discard_draft",
        "Discard one in-memory draft.",
        "draft_id",
        false,
    );
    add(
        "duplicate_request",
        "Copy a saved request at its current revision. If supplied, file_name is the base name without .yml, such as orders-copy.",
        "request_id revision name file_name?",
        true,
    );
    add(
        "rename_request",
        "Rename a saved request at its current revision.",
        "request_id revision name file_name?",
        true,
    );
    add(
        "delete_request",
        "Delete the exact saved request and revision.",
        "request_id revision",
        true,
    );
    add(
        "open_in_desktop",
        "Queue a proposal in Desktop under Workspace > Review agent drafts.",
        "draft_id",
        true,
    );
    add(
        "list_environments",
        "List environments of the selected collection.",
        "",
        false,
    );
    add(
        "get_environment",
        "Read environment declarations and revision.",
        "environment",
        false,
    );
    add(
        "select_environment",
        "Select the default environment; pass an empty string to clear. Set open_in_desktop if the user wants Desktop to use this environment too.",
        "environment open_in_desktop?",
        false,
    );
    add(
        "create_environment",
        "Create an empty named environment.",
        "name",
        true,
    );
    add(
        "duplicate_environment",
        "Duplicate an environment under a new name.",
        "environment name",
        true,
    );
    add(
        "update_environment",
        "Edit an environment at the supplied revision.",
        "environment revision edits",
        true,
    );
    add(
        "delete_environment",
        "Delete the environment at the supplied revision.",
        "environment revision",
        true,
    );
    add(
        "preview_request",
        "Resolve the origin and variable sources without sending. Supply either request_id or draft_id.",
        "request_id? draft_id? environment?",
        false,
    );
    add(
        "compare_environments",
        "Compare resolved previews in two named environments.",
        "request_id? draft_id? environment compare_with",
        false,
    );
    add(
        "run_request",
        "Start one HTTP execution at an approved origin. Supply either request_id or draft_id. Omit environment to use the selection on this connection. Use get_run with the returned run_id to check completion.",
        "request_id? draft_id? environment? allow_scripts?",
        false,
    );
    add(
        "get_run",
        "Inspect execution state, duration, size, status and test summary.",
        "run_id",
        false,
    );
    add(
        "cancel_run",
        "Cancel an in-flight HTTP request.",
        "run_id",
        false,
    );
    add(
        "get_response_headers",
        "Read sanitized response headers.",
        "run_id",
        false,
    );
    add(
        "get_response_body",
        "Read the completed response body with response-sharing permission. Use an empty pointer for the entire JSON value or a JSON Pointer for a field (16 KiB limit). Omit pointer to read 16 KiB pages by byte offset. Stop when next_offset equals total_bytes.",
        "run_id offset? pointer?",
        false,
    );
    add(
        "get_test_results",
        "Read assertion outcomes for a completed run.",
        "run_id",
        false,
    );
    add(
        "list_history",
        "List retained execution metadata, newest first.",
        "offset? limit?",
        false,
    );
    tools
}
