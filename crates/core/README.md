# NimblePost core

The shared Rust library reads OpenCollection YAML 1.2, validates it against
the pinned schema, resolves variables, and executes HTTP/HTTPS with Tokio,
reqwest, and rustls. It can run independently of Desktop and CLI.

```rust,no_run
use nimblepost_core::{
    CancellationToken, ExecutionContext, load_request, run_request,
};

# async fn example() -> nimblepost_core::Result<()> {
let loaded = load_request("examples/basic-http", "users/list.yml", Some("local")).await?;
let context = ExecutionContext::default();
let token = CancellationToken::new(); // Another task can call token.clone().cancel().
let response = run_request(&loaded, &context, false, &token).await?;

assert_eq!(response.status, 200);
// response.headers preserves duplicates. response.body contains the original bytes.
# Ok(())
# }
```

For a standalone file, use `Document::read(path).await` followed by
`LoadedRequest::standalone(document)`. Supply its variables through
`ExecutionContext.overrides`. A `Document` keeps its full `original()` source
available even when `validate()` finds an incompatible field.

Variable precedence, highest first, is transient overrides, request,
environment, folders from nearest to farthest, and collection.
`variable_origins()` returns the source scope and file without exposing values.
Pass declared secrets through `ExecutionContext.secrets`. Only referenced
secrets are required. Preparation and execution leave source files untouched.

The engine supports headers, query parameters, JSON/text/XML bodies, Basic,
Bearer and API Key auth, and inherited defaults from collections and folders.
Active settings outside the supported subset produce an error before sending.

## Collection runner

`plan_collection_run(root, folder)` resolves a collection or one relative folder
into an ordered request list. Filesystem collections follow `collection_index`
order (stable sorted relative paths); bundled collections follow `items` order.
`run_collection` executes that plan with the shared HTTP, script, and assertion
engine:

```rust,no_run
use nimblepost_core::{
    CancellationToken, ExecutionContext, RunOptions, run_collection,
};

# async fn example() -> nimblepost_core::Result<()> {
let options = RunOptions {
    folder: Some("users".into()),
    iterations: 2,
    delay_ms: 100,
    fail_fast: true,
    allow_scripts: false,
    ..RunOptions::default()
};
let cancel = CancellationToken::new();
let result = run_collection(
    "examples/basic-http",
    Some("local"),
    &ExecutionContext::default(),
    &options,
    &cancel,
).await?;
assert_eq!(result.executed, result.results.len());
# Ok(())
# }
```

The defaults preserve the sequential NP-024 behavior: `iterations=1`,
`concurrency=1`, `retries=0`, no dataset and no environment matrix. Limits are
validated before network activity:

- `iterations` accepts `1..=10_000`, `delay_ms` and `retry_delay_ms`
  `0..=3_600_000`, `concurrency` `1..=32`, `retries` `0..=10` and
  `environments` up to 32 nonempty unique names.
- `options.environments` runs a matrix in the given order while the
  `environment` argument remains for single-environment callers; both cannot
  be combined. All environments are validated before the first request.
- `options.dataset` reads a UTF-8 CSV (header row, RFC 4180 quoting) or JSON
  (array of flat objects with scalar values) file up to 8 MiB, 10,000 rows
  and 256 fields per row. CSV rows share one header and use LF or CRLF.
  JSON numbers keep their original spelling, including signs and exponents.
  Invalid datasets fail before sending anything without echoing row content.
  Dataset rows define iterations and override `--var`/context overrides for
  that row, and are never included in results or errors.
- Deterministic task order is iteration (or dataset row) → environment →
  request. Result order is always the planned task index even when concurrent
  tasks finish out of order. Each execution receives a cloned context with
  fresh request variables, isolating script writes, secrets and iteration data.
- With `concurrency=1`, `delay_ms` is awaited after each execution before the
  next. With `concurrency>1`, consecutive dispatch starts are kept at least
  `delay_ms` apart while in-flight requests stay bounded by `concurrency`.
- Retries apply to failed assertions/tests and network/timeout errors only.
  Loading, configuration, variable, script, body-size and cancellation errors
  are not retried; a request retries only when its method is safe (`GET`,
  `HEAD`, `OPTIONS`, `TRACE`, case-sensitive) unless `retry_mutations` is enabled.
  Retry waits
  are cancellable and `attempts` records the final count when above 1.
  Cancellation during a retry wait preserves the last completed HTTP metadata
  and checks. A worker that fails to return produces an ordered error result.
- `fail_fast` stops dispatching after the first final `failed` or `error`.
  In-flight concurrent tasks finish and remain in the result. Ctrl+C cancels
  in-flight requests and retry/delay waits promptly, records started tasks as
  `cancelled`, omits unscheduled tasks and returns `RunStatus::Cancelled`.

For Desktop adapters, `preview_collection_run(root, environment, context, options,
environment_contexts, protected_environments)` validates the same plan and returns
`RunPlanPreview` (requests, iterations, environments, planned count) without sending
traffic, plus sorted unique effective origins for protected environments resolved
from saved files and dataset rows without running scripts. Desktop uses
`prepare_checked_run` with a 100,000-task limit before origin expansion. It checks
references across all environments and rows, then returns a `CheckedRun`.
`into_review()` separates the public preview from its private `RunRevision`.
At start, compare the new plan with `matches()` and consume it with `execute()`.
This reuses the checked grid, dataset and bundled snapshot. Filesystem tasks
verify request, defaults and environment revisions before executing hooks.
`run_collection_with_progress` accepts a `RunExecution` with per-environment
`ExecutionContext`s and a `RunOriginPolicy` (protected environment -> allowed origin
set), and emits bounded `RunProgress` counters (`planned`, `started`, `executed`,
`passed`, `failed`, `errors`, `cancelled`) through a callback. The origin policy is
checked after before-request hooks and before any HTTP traffic: an unapproved
effective origin becomes a redacted task error with zero requests sent. Each
named environment uses its matching context (falling back to the base context) and
dataset rows still override that task's isolated context. `run_collection` remains
the compatible wrapper using the base context and no origin restrictions.

The indexed YAML of a bundled collection is reused throughout the run. Literal
backslashes in Unix paths are rejected during indexing to avoid path collisions.
A failing after-response hook preserves HTTP metadata and completed checks.
HTTP 4xx/5xx responses are valid. `RunResult` contains only metadata, redacted
typed errors, and assertion results; response bodies, headers, resolved URLs,
runtime secrets and dataset values are never included. It does not write files,
history, or recovery data. CLI exit codes and JSON fields are documented in
[the CLI guide](../../bins/cli/README.md).

## Report rendering

`report.rs` renders deterministic CI reports directly from a completed
`RunResult` without touching the filesystem, network or environment:

```rust,no_run
use nimblepost_core::{ReportFormat, render_report};

# fn example(result: &nimblepost_core::RunResult) {
let junit = render_report(result, ReportFormat::Junit);
let html = render_report(result, ReportFormat::Html);
let json = render_report(result, ReportFormat::Json);
# let _ = (junit, html, json);
# }
```

`ReportFormat` has `Json`, `Junit` and `Html` variants with case-insensitive
`parse` and canonical `as_str`. The individual functions
`render_json_report`, `render_junit_report` and `render_html_report` are also
exported. Every renderer ends with a newline and is deterministic (no
timestamps or random identifiers).

- **JSON** is the canonical pretty-printed `RunResult` JSON (the same camelCase
  schema printed by the CLI), without adding timestamps or extra wrapper fields.
- **JUnit XML** is UTF-8 XML 1.0 with a `<testsuites name="NimblePost">` root and
  one `<testsuite>`. Each executed `RunRequestResult` is a `<testcase>` using
  its path as `classname` and a deterministic name with display name/path,
  iteration and optional environment. `tests` counts executed results,
  `failures` counts `failed`, `errors` counts `error`, `skipped` counts
  `cancelled`, and `time` sums `elapsed_ms` as seconds with three decimals.
  Failed results contain `<failure type="AssertionFailure">`, execution errors
  contain `<error type="ExecutionError">`, cancelled results contain
  `<skipped message="Run cancelled"/>`, and assertion details appear in escaped
  failure/error text or `<system-out>`. XML text and attributes escape `&`,
  `<`, `>`, `"` and `'`; invalid XML 1.0 characters become U+FFFD. Unexecuted
  planned tasks are not synthesized as test cases.
- **HTML** is a self-contained HTML5 document with inline CSS, no JavaScript or
  external resources, and CSP `default-src 'none'; style-src 'unsafe-inline'`.
  It renders the run summary, configuration and results table with checks and
  errors. The results table scrolls horizontally inside a keyboard-focusable
  region on narrow screens. Every dynamic value is escaped for HTML (`&`, `<`, `>`, `"`, `'`),
  and NUL/control characters become U+FFFD.

Reports contain only data already present in `RunResult`, so response bodies,
headers, resolved URLs, runtime secrets and dataset values are excluded by
construction. They never write files; the CLI adapter handles `--report`
destinations and write errors. Limits and the CLI contract are documented in
[the CLI guide](../../bins/cli/README.md#reports-for-ci).

`load_defaults(root, folder)` reads the scope and its ancestors without writing,
even if `folder.yml` is absent. `Document::edited` supports collection and folder
headers, auth, and variables. `create_folder_defaults` creates missing metadata
exclusively after validating edits. Use `save_document` for existing documents.
It refuses to recreate a file deleted externally. See the
[defaults editor](../../apps/desktop/README.md#collection-and-folder-defaults).

## Run the example

With a local HTTP server listening on port 3000, run the example from the root.

```sh
cargo run -p nimblepost-core --example send -- examples/basic-http users/list.yml local
```

To override the base URL without editing YAML, pass it as the final argument.

```sh
cargo run -p nimblepost-core --example send -- examples/basic-http users/list.yml local http://127.0.0.1:8080
```

The example prints status, headers, and a text representation of the body as
readable JSON. The library returns original bytes, including binary responses.
Ctrl+C cancels execution. The [CLI](../../bins/cli/README.md) adds named arguments
and base64 output for binary bodies.

## Timeouts, cancellation, and errors

The end-to-end timeout covers connection, redirects, headers, and body reads.
It defaults to 30,000 ms and accepts a positive `settings.timeout` override.
`timeout: 0` uses the nearest inherited timeout or the default.
A cancelled `CancellationToken` prevents the request from starting. Cancelling
during execution drops the HTTP future. Server-side effects may already have
occurred.

Typed errors distinguish unreadable files, revision conflicts, invalid YAML
with line and column, invalid configuration with file and field, missing
variables, timeouts, cancellation, connection and transport errors, and body
size limits. Raw parser and network errors can contain URLs or credentials,
so the library reports typed errors with its own messages. HTTP 4xx and 5xx
are valid responses.

## Supported subset

- Filesystem collections, single-file bundled collections and standalone requests.
  `collection_index()` lists the tree and environments. Bundled request paths
  use one-based item positions, such as `00001/00002.yml`. A bundled edit
  checks the revision of the whole file before replacing its selected node.
- YAML up to 8 MiB and 64 levels deep. Aliases, anchors, tags, merge keys,
  duplicate keys, and multiple documents are rejected. Schema validation runs
  locally.
- Response bodies up to 16 MiB in memory. Desktop retrieves 64 KiB chunks via
  IPC. Streaming to a file is planned.
- The engine disables explicit and system proxies. Persistent cookies, OAuth,
  and custom certificates are outside the supported subset.
- `run_request` evaluates declarative HTTP assertions. Set its
  `allow_scripts` argument to `true` for an execution that may run inline
  JavaScript hooks and boolean tests. Inspect `HttpResponse.assertions`
  alongside the HTTP status and body.
- The engine follows enabled redirects within the original origin up to
  `maxRedirects`. A change of origin returns the original 3xx to protect
  credentials in custom headers and query parameters, even when the YAML
  contains `forwardAuthorizationHeader: true`.
- `encodeUrl: false` and manually set framing or transport headers are rejected.
  reqwest handles encoding and sets transport headers such as Host and
  Content-Length.
- `Document::edited(kind, edits)` edits field paths using the concrete syntax
  tree from yaml-edit 0.3.2. New nodes may use JSON flow syntax (valid YAML 1.2).
  It checks that only requested values changed and that edits introduce no
  new schema errors.
- `save_document(original, edited)` compares bytes, preserves permissions,
  syncs a temporary file, and replaces the original. A no-op save preserves
  modification time. Backend writers are serialized. External writers can
  still race between the final check and rename, and a conflict preserves the
  temporary file if it was already written.
- `History` stores bounded execution metadata and excludes HTTP payloads, URLs,
  and credentials. Desktop uses its own
  [history and secrets policy](../../apps/desktop/README.md#mvp-0-secrets-and-history-policy).

```sh
cargo test --workspace --locked
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
```

Integration tests use ephemeral servers on `127.0.0.1`. The project is
developed and tested with Rust 1.96.1.
