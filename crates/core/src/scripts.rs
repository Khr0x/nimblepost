use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    time::{Duration, Instant},
};

use rquickjs::{Context, Function, Object, Runtime, Value as JsValue};
use serde_json::{Value, json};

use crate::{
    AssertionResult, CancellationToken, Error, ExecutionContext, HttpResponse, LoadedRequest,
    ResponseBody, Result,
    assertions::{Assertion, evaluate},
    collection::nonempty,
    environment::Variables,
    http::{execute_with_buffer, prepare_http, sensitive_fields, validate_http},
};

const HEAP_BYTES: usize = 8 * 1024 * 1024;
const STACK_BYTES: usize = 256 * 1024;
const INPUT_BYTES: usize = 64 * 1024;
const OUTPUT_BYTES: usize = 16 * 1024;
pub(crate) const SCRIPT_BYTES: usize = 32 * 1024;
pub(crate) const MAX_SCRIPTS: usize = 8;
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

enum HookMode {
    UpdateVariables,
    Test,
}

/// Execute an HTTP request and its explicitly enabled, local JavaScript hooks.
pub async fn run_request(
    loaded: &LoadedRequest,
    context: &ExecutionContext,
    allow_scripts: bool,
    cancel: &CancellationToken,
) -> Result<HttpResponse> {
    run_request_with_origin(loaded, context, allow_scripts, None, cancel).await
}

pub async fn run_request_with_origin(
    loaded: &LoadedRequest,
    context: &ExecutionContext,
    allow_scripts: bool,
    approved_origin: Option<&str>,
    cancel: &CancellationToken,
) -> Result<HttpResponse> {
    run_request_with_history(
        loaded,
        context,
        allow_scripts,
        approved_origin,
        cancel,
        false,
        None,
    )
    .await
    .map(HttpResponse::into_heap)
}

/// Execute a desktop request with a response body that can be released
/// independently of the system heap on macOS.
pub async fn run_request_with_reclaimable_body(
    loaded: &LoadedRequest,
    context: &ExecutionContext,
    allow_scripts: bool,
    approved_origin: Option<&str>,
    cancel: &CancellationToken,
) -> Result<HttpResponse<ResponseBody>> {
    run_request_with_history(
        loaded,
        context,
        allow_scripts,
        approved_origin,
        cancel,
        true,
        None,
    )
    .await
}

/// Capture the initial display URL after preparing the same request that will be sent.
pub async fn run_request_with_history(
    loaded: &LoadedRequest,
    context: &ExecutionContext,
    allow_scripts: bool,
    approved_origin: Option<&str>,
    cancel: &CancellationToken,
    reclaimable: bool,
    history_url: Option<&mut Option<String>>,
) -> Result<HttpResponse<ResponseBody>> {
    let approved_origins = approved_origin.map(|origin| BTreeSet::from([origin.to_owned()]));
    let outcome = execute_with_hooks(
        loaded,
        context,
        allow_scripts,
        approved_origins.as_ref(),
        cancel,
        reclaimable,
        history_url,
    )
    .await?;
    outcome.post_response?;
    Ok(outcome.response)
}

// A hook failure after HTTP completion must not erase already evaluated checks.
pub(crate) struct RequestOutcome {
    pub response: HttpResponse<ResponseBody>,
    pub post_response: Result<()>,
}

pub(crate) async fn execute_with_hooks(
    loaded: &LoadedRequest,
    context: &ExecutionContext,
    allow_scripts: bool,
    approved_origins: Option<&BTreeSet<String>>,
    cancel: &CancellationToken,
    reclaimable: bool,
    history_url: Option<&mut Option<String>>,
) -> Result<RequestOutcome> {
    validate_http(loaded, allow_scripts, true)?;
    let path = loaded.request.path();
    let mut checks = Vec::new();
    let mut assertion_offset = 0;
    let mut before = Vec::new();
    let mut after = Vec::new();
    let mut tests = Vec::new();
    for (doc, scripts, assertions, script_field, assertion_field) in loaded
        .defaults
        .iter()
        .map(|doc| {
            (
                doc,
                &doc.value()["request"]["scripts"],
                &doc.value()["extensions"]["nimblepost"]["assertions"],
                "request.scripts",
                "extensions.nimblepost.assertions",
            )
        })
        .chain(std::iter::once((
            &loaded.request,
            &loaded.request.value()["runtime"]["scripts"],
            &loaded.request.value()["runtime"]["assertions"],
            "runtime.scripts",
            "runtime.assertions",
        )))
    {
        checks.extend(Assertion::parse(
            doc,
            assertions,
            assertion_field,
            assertion_offset,
        )?);
        assertion_offset += assertions.as_array().map_or(0, Vec::len);
        if !nonempty(scripts) {
            continue;
        }
        let rows = scripts
            .as_array()
            .filter(|rows| rows.len() + before.len() + after.len() + tests.len() <= MAX_SCRIPTS)
            .ok_or_else(|| doc.error(script_field, "Use at most eight request scripts"))?;
        for row in rows {
            let phase = match row["type"].as_str() {
                Some("before-request") => &mut before,
                Some("after-response") => &mut after,
                Some("tests") => &mut tests,
                _ => return Err(doc.error(script_field, "Unsupported request script hook")),
            };
            let code = row["code"]
                .as_str()
                .filter(|code| code.len() <= SCRIPT_BYTES)
                .ok_or_else(|| doc.error(script_field, "Use script source up to 32 KiB"))?;
            phase.push(code.to_owned());
        }
    }
    let variables = Variables::new(loaded, context)?;
    let variables = apply_hooks(path, variables, before, None, cancel).await?;
    let prepared = prepare_http(loaded, &variables)?;
    if approved_origins.is_some_and(|approved| !approved.contains(&prepared.origin())) {
        return Err(loaded.request.error(
            "http.url",
            "The protected destination changed before sending. Check the URL or request script.",
        ));
    }
    if let Some(history_url) = history_url {
        *history_url = prepared.history_url(loaded, &variables, context);
    }
    let started = Instant::now();
    let mut response = execute_with_buffer(prepared, cancel, reclaimable).await?;
    let elapsed = started.elapsed().as_millis() as u64;
    response.assertions = evaluate(&checks, &response, elapsed);
    let post_response = async {
        if after.is_empty() && tests.is_empty() {
            return Ok(());
        }
        let summary = json!({
            "status":response.status, "bodyBytes":response.body.len(), "elapsedMs":elapsed
        });
        let variables = apply_hooks(path, variables, after, Some(summary.clone()), cancel).await?;
        if !tests.is_empty() {
            let input = test_response(
                &response,
                summary,
                context.secrets.is_empty()
                    && !variables.has_private_values()
                    && sensitive_fields(loaded).next().is_none(),
            );
            response
                .assertions
                .extend(run_tests(path, variables, tests, input, cancel).await?);
        }
        Ok(())
    }
    .await;
    Ok(RequestOutcome {
        response,
        post_response,
    })
}

fn test_response(response: &HttpResponse<ResponseBody>, mut summary: Value, public: bool) -> Value {
    if !public {
        return summary;
    }
    let mut headers = BTreeMap::new();
    let mut header_bytes = 0;
    for header in &response.headers {
        let name = header.name.to_ascii_lowercase();
        if crate::credentials::credential_key(&name) {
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
        && let Ok(body) = crate::json::JsonReader::parse(&response.body)
    {
        summary["json"] = body;
    }
    summary
}

async fn run_tests(
    path: &Path,
    mut variables: Variables,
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
                    &mut variables,
                    Some(&response),
                    HookMode::Test,
                    &cancel,
                ) {
                    Ok(verdict) => verdict.ok_or("A test script must return a boolean"),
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
            run_hook(
                &worker_path,
                &source,
                &mut variables,
                response.as_ref(),
                HookMode::UpdateVariables,
                &cancel,
            )?;
        }
        Ok(variables)
    })
    .await
    .map_err(|_| script_error(&path, "Script worker failed"))?
}

fn run_hook(
    path: &Path,
    source: &str,
    variables: &mut Variables,
    response: Option<&Value>,
    mode: HookMode,
    cancel: &CancellationToken,
) -> Result<Option<bool>> {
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
        let writes = ctx
            .json_stringify(writes)?
            .ok_or(rquickjs::Error::Unknown)?
            .to_string()?;
        Ok(Some((value.as_bool(), writes)))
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
    let (verdict, writes) = output
        .filter(|_| !runtime.is_job_pending())
        .ok_or_else(|| script_error(path, "Asynchronous scripts are unsupported"))?;
    if writes.len() > OUTPUT_BYTES {
        return Err(script_error(path, "Script variable writes exceed 16 KiB"));
    }
    let writes: BTreeMap<String, String> = serde_json::from_str(&writes)
        .map_err(|_| script_error(path, "Invalid script variable writes"))?;
    variables.apply_hook_writes(path, writes, matches!(mode, HookMode::UpdateVariables))?;
    Ok(verdict)
}

fn script_error(path: &Path, message: &'static str) -> Error {
    Error::config(path, "runtime.scripts", message)
}
