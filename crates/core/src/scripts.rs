use std::{
    collections::BTreeMap,
    path::Path,
    time::{Duration, Instant},
};

use rquickjs::{Context, Function, Object, Runtime, Value as JsValue};
use serde_json::{Value, json};

use crate::{
    AssertionResult, CancellationToken, Error, ExecutionContext, HttpResponse, LoadedRequest,
    Result,
    assertions::{Assertion, evaluate},
    collection::nonempty,
    environment::Variables,
    execute,
    http::{prepare_http, validate_http},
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

enum HookOutput {
    Writes(String),
    Test(Option<bool>),
    Async,
}

/// Execute an HTTP request and its explicitly enabled, local JavaScript hooks.
pub async fn run_request(
    loaded: &LoadedRequest,
    context: &ExecutionContext,
    allow_scripts: bool,
    cancel: &CancellationToken,
) -> Result<HttpResponse> {
    validate_http(loaded, allow_scripts, true)?;
    let path = loaded.request.path();
    let checks = Assertion::parse(&loaded.request)?;
    let raw = &loaded.request.value()["runtime"]["scripts"];
    let mut before = Vec::new();
    let mut after = Vec::new();
    let mut tests = Vec::new();
    if nonempty(raw) {
        let rows = raw
            .as_array()
            .filter(|rows| rows.len() <= 8)
            .ok_or_else(|| script_error(path, "Use at most eight request scripts"))?;
        for row in rows {
            let phase = match row["type"].as_str() {
                Some("before-request") => &mut before,
                Some("after-response") => &mut after,
                Some("tests") => &mut tests,
                _ => return Err(script_error(path, "Unsupported request script hook")),
            };
            let code = row["code"]
                .as_str()
                .filter(|code| code.len() <= SCRIPT_BYTES)
                .ok_or_else(|| script_error(path, "Use script source up to 32 KiB"))?;
            phase.push(code.to_owned());
        }
    }
    let variables = Variables::new(loaded, context)?;
    let variables = apply_hooks(path, variables, before, None, cancel).await?;
    let prepared = prepare_http(loaded, &variables)?;
    let started = Instant::now();
    let mut response = execute(prepared, cancel).await?;
    let elapsed = started.elapsed().as_millis() as u64;
    response.assertions = evaluate(&checks, &response, elapsed);
    let summary = json!({
        "status":response.status, "bodyBytes":response.body.len(), "elapsedMs":elapsed
    });
    let variables = apply_hooks(path, variables, after, Some(summary.clone()), cancel).await?;
    if !tests.is_empty() {
        let input = test_response(&response, summary, context.secrets.is_empty());
        response
            .assertions
            .extend(run_tests(path, variables, tests, input, cancel).await?);
    }
    Ok(response)
}

fn test_response(response: &HttpResponse, mut summary: Value, public: bool) -> Value {
    if !public {
        return summary;
    }
    let mut headers = BTreeMap::new();
    let mut header_bytes = 0;
    for header in &response.headers {
        let name = header.name.to_ascii_lowercase();
        if matches!(
            name.as_str(),
            "authorization" | "proxy-authorization" | "cookie" | "set-cookie"
        ) {
            continue;
        }
        if let Ok(value) = std::str::from_utf8(&header.value) {
            header_bytes += name.len() + value.len() + 1;
            if header_bytes > 4096 {
                break;
            }
            headers.entry(name).or_insert(value);
        }
    }
    summary["headers"] = json!(headers);
    if response.body.len() <= 16 * 1024
        && let Ok(body) = serde_json::from_slice::<Value>(&response.body)
    {
        summary["json"] = body;
    }
    summary
}

async fn run_tests(
    path: &Path,
    variables: Variables,
    sources: Vec<String>,
    response: Value,
    cancel: &CancellationToken,
) -> Result<Vec<AssertionResult>> {
    let path = path.to_owned();
    let worker_path = path.clone();
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || {
        sources
            .iter()
            .enumerate()
            .map(|(index, source)| {
                let result = match run_hook(
                    &worker_path,
                    source,
                    &variables,
                    Some(&response),
                    true,
                    &cancel,
                ) {
                    Ok(HookOutput::Test(Some(passed))) => Ok(passed),
                    Ok(_) => Err("A test script must return a boolean"),
                    Err(Error::Cancelled) => return Err(Error::Cancelled),
                    Err(_) => Err("Test script failed or exceeded a runtime limit"),
                };
                Ok(AssertionResult::new("script", index + 1, result))
            })
            .collect()
    })
    .await
    .map_err(|_| script_error(&path, "Test worker failed"))?
}

async fn apply_hooks(
    path: &Path,
    mut variables: Variables,
    sources: Vec<String>,
    response: Option<Value>,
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
            let HookOutput::Writes(writes) = run_hook(
                &worker_path,
                &source,
                &variables,
                response.as_ref(),
                false,
                &cancel,
            )?
            else {
                unreachable!("hook produces variable writes")
            };
            if writes.len() > OUTPUT_BYTES {
                return Err(script_error(
                    &worker_path,
                    "Script variable writes exceed 16 KiB",
                ));
            }
            let writes: BTreeMap<String, String> = serde_json::from_str(&writes)
                .map_err(|_| script_error(&worker_path, "Invalid script variable writes"))?;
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
    response: Option<&Value>,
    test: bool,
    cancel: &CancellationToken,
) -> Result<HookOutput> {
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
            return Ok(HookOutput::Async);
        }
        if test {
            return Ok(HookOutput::Test(value.as_bool()));
        }
        let writes = ctx
            .json_stringify(writes)?
            .ok_or(rquickjs::Error::Unknown)?
            .to_string()?;
        Ok(HookOutput::Writes(writes))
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
    if matches!(output, HookOutput::Async) || runtime.is_job_pending() {
        return Err(script_error(path, "Asynchronous scripts are unsupported"));
    }
    Ok(output)
}

fn script_error(path: &Path, message: &'static str) -> Error {
    Error::config(path, "runtime.scripts", message)
}
