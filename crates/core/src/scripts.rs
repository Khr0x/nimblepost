use std::{
    collections::BTreeMap,
    path::Path,
    time::{Duration, Instant},
};

use rquickjs::{Context, Function, Object, Runtime, Value as JsValue};
use serde::Serialize;

use crate::{
    CancellationToken, Error, ExecutionContext, HttpResponse, LoadedRequest, Result,
    collection::nonempty,
    environment::Variables,
    execute,
    http::{prepare_http, validate_http},
    prepare,
};

const HEAP_BYTES: usize = 8 * 1024 * 1024;
const STACK_BYTES: usize = 256 * 1024;
const INPUT_BYTES: usize = 64 * 1024;
const OUTPUT_BYTES: usize = 16 * 1024;
const SCRIPT_BYTES: usize = 32 * 1024;
const DEADLINE: Duration = Duration::from_millis(200);

const API: &str = r#"(input => {
    const writes = Object.create(null);
    const own = Object.hasOwn;
    const variables = Object.freeze({
        get(name) {
            if (typeof name !== "string") throw new TypeError();
            if (own(writes, name)) return writes[name];
            return own(input.variables, name) ? input.variables[name] : undefined;
        },
        set(name, value) {
            if (typeof name !== "string" || typeof value !== "string") throw new TypeError();
            writes[name] = value;
        },
    });
    return { api: Object.freeze({ variables }), writes, response: Object.freeze(input.response) };
})"#;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ResponseSummary {
    status: u16,
    body_bytes: usize,
}

/// Execute an HTTP request and its explicitly enabled, local JavaScript hooks.
pub async fn run_request(
    loaded: &LoadedRequest,
    context: &ExecutionContext,
    allow_scripts: bool,
    cancel: &CancellationToken,
) -> Result<HttpResponse> {
    let raw = &loaded.request.value()["runtime"]["scripts"];
    if !allow_scripts || !nonempty(raw) {
        return execute(prepare(loaded, context)?, cancel).await;
    }
    validate_http(loaded, true)?;
    let path = loaded.request.path();
    let rows = raw
        .as_array()
        .filter(|rows| rows.len() <= 8)
        .ok_or_else(|| script_error(path, "Use at most eight request scripts"))?;
    let mut before = Vec::new();
    let mut after = Vec::new();
    for row in rows {
        let phase = match row["type"].as_str() {
            Some("before-request") => &mut before,
            Some("after-response") => &mut after,
            _ => return Err(script_error(path, "Unsupported request script hook")),
        };
        let code = row["code"]
            .as_str()
            .filter(|code| code.len() <= SCRIPT_BYTES)
            .ok_or_else(|| script_error(path, "Use script source up to 32 KiB"))?;
        phase.push(code.to_owned());
    }
    let variables = Variables::new(loaded, context)?;
    let variables = apply_hooks(path, variables, before, None, cancel).await?;
    let response = execute(prepare_http(loaded, &variables)?, cancel).await?;
    apply_hooks(
        path,
        variables,
        after,
        Some(ResponseSummary {
            status: response.status,
            body_bytes: response.body.len(),
        }),
        cancel,
    )
    .await?;
    Ok(response)
}

async fn apply_hooks(
    path: &Path,
    mut variables: Variables,
    sources: Vec<String>,
    response: Option<ResponseSummary>,
    cancel: &CancellationToken,
) -> Result<Variables> {
    if sources.is_empty() {
        return Ok(variables);
    }
    let path = path.to_owned();
    let worker_path = path.clone();
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || {
        for source in sources {
            let writes = run_hook(
                &worker_path,
                &source,
                &variables,
                response.as_ref(),
                &cancel,
            )?;
            for (name, value) in writes {
                variables.set_public(&worker_path, name, value)?;
            }
        }
        Ok(variables)
    })
    .await
    .map_err(|_| script_error(&path, "Script worker failed"))?
}

fn run_hook(
    path: &Path,
    source: &str,
    variables: &Variables,
    response: Option<&ResponseSummary>,
    cancel: &CancellationToken,
) -> Result<BTreeMap<String, String>> {
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    let mut size = 0;
    let mut input_variables = BTreeMap::new();
    for (name, value) in variables.public_values() {
        size += name.len() + value.len() + 1;
        if size > INPUT_BYTES {
            return Err(script_error(path, "Script input exceeds 64 KiB"));
        }
        input_variables.insert(name, value);
    }
    let input = serde_json::to_vec(
        &serde_json::json!({ "variables": input_variables, "response": response }),
    )
    .map_err(|_| script_error(path, "Could not encode script input"))?;
    if input.len() > INPUT_BYTES {
        return Err(script_error(path, "Script input exceeds 64 KiB"));
    }
    let deadline = Instant::now() + DEADLINE;
    let runtime =
        Runtime::new().map_err(|_| script_error(path, "Could not start the script runtime"))?;
    runtime.set_memory_limit(HEAP_BYTES);
    runtime.set_max_stack_size(STACK_BYTES);
    let interrupt = cancel.clone();
    runtime.set_interrupt_handler(Some(Box::new(move || {
        interrupt.is_cancelled() || Instant::now() >= deadline
    })));
    let context = Context::full(&runtime)
        .map_err(|_| script_error(path, "Could not start the script context"))?;
    let result = context.with(|ctx| {
        let input = ctx.json_parse(input)?;
        let build: Function = ctx.eval(API)?;
        let state: Object = build.call((input,))?;
        let api: Object = state.get("api")?;
        let response: JsValue = state.get("response")?;
        let writes: Object = state.get("writes")?;
        let script: Function = ctx.eval(format!(
            "(function(api, response) {{ 'use strict';\n{source}\n}})"
        ))?;
        let value: JsValue = script.call((api, response))?;
        if value.is_promise() {
            return Ok(None);
        }
        ctx.json_stringify(writes)?
            .map(|text| text.to_string())
            .transpose()
    });
    if cancel.is_cancelled() {
        return Err(Error::Cancelled);
    }
    if Instant::now() >= deadline {
        return Err(script_error(path, "Script exceeded the 200 ms time limit"));
    }
    let output = result.map_err(|_: rquickjs::Error| {
        script_error(path, "Script failed or exceeded its memory or stack limit")
    })?;
    let output = output
        .filter(|_| !runtime.is_job_pending())
        .ok_or_else(|| script_error(path, "Asynchronous scripts are unsupported"))?;
    if output.len() > OUTPUT_BYTES {
        return Err(script_error(path, "Script variable writes exceed 16 KiB"));
    }
    serde_json::from_str(&output).map_err(|_| script_error(path, "Invalid script variable writes"))
}

fn script_error(path: &Path, message: &'static str) -> Error {
    Error::config(path, "runtime.scripts", message)
}
