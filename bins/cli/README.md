# NimblePost CLI

The `nimblepost` binary is a standalone Rust CLI that reads and runs one request, or a collection or folder, with `nimblepost-core`. It runs headless without Desktop, Tauri or a system WebView. From the repository root, start the demo API in a separate terminal.

```sh
node examples/basic-http/server.mjs
```

Run the same YAML that Desktop opens.

```sh
cargo run -p nimblepost-cli -- run users/list.yml --collection examples/basic-http --env local
```

Use `--var NAME=VALUE` for transient overrides. Repeat it with a distinct name
for each value. For a standalone request, omit `--collection` and supply its
variables directly.

```sh
cargo run -p nimblepost-cli -- run examples/basic-http/users/list.yml --var baseUrl=http://127.0.0.1:3000 --var pageSize=5
```

For standalone requests, the CLI loads no collection defaults, environments, or
folder variables. JSON output contains `status`, `headers`, `body`,
`bodyEncoding`, and `bodyBytes`. Duplicate headers are preserved, and each
header's original value is available as `valueBase64`. The body is text for
UTF-8 responses and base64 otherwise.

For bundled collections, use the request's positional path, such as
`00001/00002.yml`, with `--collection`. Pass `--allow-scripts` to enable
inline JavaScript hooks for one invocation. Declarative checks and enabled
JavaScript tests add an `assertions` array to the response.

Ctrl+C cancels the request. The CLI returns 0 for a completed response when
all enabled checks pass, including for HTTP 4xx/5xx. A failed or errored
check returns 3 with the response. Load, preparation, before-request,
after-response and transport failures return 1. Invalid arguments return 2
and cancellation returns 130. See the [core guide](../../crates/core/README.md)
for timeouts and limits.

For an environment declaration such as `{name: token, secret: true, type: string}`,
`--secret-env token=NIMBLEPOST_TOKEN` supplies the value of the named process
environment variable in memory. The variable must exist. The CLI reads only
the environment variables you name and keeps secret values out of both the
command-line arguments and YAML.

```sh
cargo run -p nimblepost-cli -- run users/create.yml --collection examples/basic-http --env local --secret-env token=NIMBLEPOST_TOKEN
```

Desktop provides the editor, saving, history, and single-request Send, and
shares the same engine and storage library with the CLI.

## Run a collection or folder

Use `run-collection` to execute a collection or one of its folders from the
terminal, with optional datasets, environment matrices, bounded concurrency
and explicit retries. The existing `run` command keeps its arguments, output,
and exit codes.

```sh
cargo run -p nimblepost-cli -- run-collection examples/basic-http --env local
cargo run -p nimblepost-cli -- run-collection examples/basic-http --folder users --env local --iterations 2 --delay 100 --fail-fast
cargo run -p nimblepost-cli -- run-collection examples/basic-http --env dev --env qa --data users.csv --concurrency 4
cargo run -p nimblepost-cli -- run-collection examples/basic-http --retries 2 --retry-delay 250
cargo run -p nimblepost-cli -- run-collection examples/basic-http --env local --report json:report.json --report junit:junit.xml --report html:report.html
```

`run-collection` accepts `--folder`, `--env`, `--var`, `--secret-env`, and
`--allow-scripts` with the same variable, secret, and script opt-in rules as
`run`.

| Option | Meaning |
| --- | --- |
| `--folder PATH` | Restrict the run to a relative folder and its descendants. Filesystem paths use `/` (for example `users/admin`); bundled collections use their logical folder IDs (for example `00001`). A missing, invalid, or empty selection is a configuration error. |
| `--env NAME` | Environment for the run. Repeat `-e`/`--env` for a matrix in the given order (up to `32`, nonempty and unique). Without it the run has no environment. Every named environment is validated before the first request. |
| `--iterations N` | Run the whole selection `N` times. Default `1`; accepted range `1`–`10000`. Cannot be combined with `--data`. |
| `--data PATH` | CSV (`.csv`) or JSON (`.json`) dataset. Each row is one iteration and replaces `--iterations`. See the dataset rules below. |
| `--delay MS` | Pause in milliseconds. With concurrency `1`, wait after each completed execution before the next, as in NP-024. With concurrency greater than `1`, keep consecutive dispatch starts at least `MS` apart. Default `0`; accepted range `0`–`3600000`. There is no pause before the first execution or after the last one. |
| `--concurrency N` | Maximum requests in flight. Default `1`; accepted range `1`–`32`. `1` preserves the sequential runner; higher values run independent tasks concurrently. |
| `--fail-fast` | Stop dispatching new executions after the first final failed or errored check or request error. With concurrency greater than `1`, executions already in flight finish and are included. Without it, the runner continues with the remaining tasks. |
| `--retries N` | Extra attempts for retryable failures. Default `0`; accepted range `0`–`10`. |
| `--retry-delay MS` | Wait between retry attempts. Default `0`; accepted range `0`–`3600000`. Ctrl+C interrupts the wait. |
| `--retry-mutations` | Permit retries for non-safe methods (`POST`, `PUT`, `PATCH`, `DELETE` and custom methods). Without it only the exact uppercase methods `GET`, `HEAD`, `OPTIONS` and `TRACE` are retried. |
| `--report FORMAT:PATH` | Write a report after the run. Repeat it for `json`, `junit` and/or `html`; format names are case-insensitive and each destination path must be unique. See [Reports for CI](#reports-for-ci). |
| `--allow-scripts` | Opt in to inline JavaScript hooks and tests for this run. |

### Order, context and matrices

Filesystem collections run in the collection index order (stable sorted
relative paths). Bundled collections run in the order declared by `items`. A
folder selection includes all requests below that folder without matching
partial prefixes. A bundled run uses the indexed YAML for the entire run;
edits take effect on the next invocation. Literal backslashes in Unix file or
folder names cause an index error before anything is sent. Windows directory
separators are supported.

The planned tasks have a deterministic order: **iteration (or dataset row) →
environment → request**. Each execution gets an isolated copy of the execution
context and rebuilds request variables, so script variable writes, iteration
values and runtime secrets do not leak between tasks. `--secret-env` values
remain in memory only; values from dataset rows override `--var` values for
that row and follow the existing variable precedence otherwise.

### Datasets

`--data` reads a file relative to the current terminal directory, up to 8 MiB
and 10,000 rows (256 columns maximum):

- **CSV:** UTF-8 with optional BOM, required header row, comma separator, RFC
  4180 quoting (`""` for a literal quote; commas and newlines inside quoted
  fields are preserved), CRLF or LF. A lone CR outside quotes is invalid.
  Headers must be nonempty, unique valid
  variable names; every row must match the header column count. Values are
  kept exactly without trimming.
- **JSON:** nonempty array of flat objects. Keys must be valid variable names
  and unique within each object (duplicate JSON keys are rejected). Scalar
  values are accepted: strings stay strings, numbers keep their exact JSON
  text (including `-0` and `1E2`), booleans become `"true"`/`"false"`, and `null` becomes an empty
  string. Nested objects or arrays are invalid.

Invalid datasets fail before any request is sent, with a fixed message on
stderr that never copies values, rows or file content (exit code `1`).
Dataset values are never written to YAML, history, recovery, reports or stdout.

### Concurrency, cancellation and retries

With `--concurrency` greater than `1`, the runner dispatches tasks in planned
order while limiting requests in flight. Results are always sorted by the
planned task index, even when tasks finish in a different order. Ctrl+C stops
dispatching, cancels in-flight requests and retry waits promptly, includes
started tasks as `cancelled`, omits unscheduled tasks, prints the JSON result
and exits `130`. With `--fail-fast`, a final failed/errored result stops new
dispatches. Cancelling a retry wait keeps the previous attempt’s HTTP status,
byte count and completed checks. If a parallel task fails to return a result,
the runner records an error at its planned position and applies `--fail-fast`
when enabled.

A request is retried when its final attempt is a failed/errored check (`failed`)
or a network/timeout error (`error`). Loading, configuration, variable, script,
body-size and cancellation errors are not retried. Retries are off by default
and only apply to safe methods unless `--retry-mutations` is supplied, so
mutations are never retried implicitly. Each retry is a full request attempt;
the result keeps only the final attempt, includes `attempts` when it is greater
than `1`, and `elapsedMs` covers all attempts and retry delays. `planned`,
`executed`, `passed`, `failed` and `errors` count final tasks, not attempts.

HTTP 4xx/5xx statuses are valid responses, as in `run`. A request result is
`passed` when it receives a response and every enabled assertion/test passes
(or there are none); it is `failed` when an assertion/test fails or errors, and
`error` when loading, preparation, scripts, timeout, or transport fails.

The runner prints one JSON object for every run that starts:

```json
{
  "status": "passed",
  "iterations": 2,
  "delayMs": 100,
  "failFast": true,
  "concurrency": 2,
  "retries": 1,
  "retryDelayMs": 250,
  "environments": ["dev", "qa"],
  "planned": 8,
  "executed": 8,
  "passed": 8,
  "failed": 0,
  "errors": 0,
  "results": [
    {
      "iteration": 1,
      "environment": "dev",
      "path": "users/list.yml",
      "name": "List Users",
      "method": "GET",
      "status": "passed",
      "httpStatus": 200,
      "elapsedMs": 12,
      "bodyBytes": 42,
      "attempts": 2,
      "assertions": [
        {"kind": "declarative", "index": 1, "status": "passed", "message": "Condition matched"}
      ]
    }
  ]
}
```

`status` is `passed`, `failed`, or `cancelled`. Each result includes
`iteration`, `path`, optional `environment`, `name`/`method`, `status`
(`passed`, `failed`, `error`, or `cancelled`), `httpStatus`/`bodyBytes` when a
response arrived, `elapsedMs`, optional `attempts` when it is greater than `1`,
optional `assertions`, and a redacted `error` message when applicable. If an
after-response hook fails, the row keeps the HTTP status, byte count and checks
already evaluated. Optional top-level fields `concurrency`, `retries`,
`retryDelayMs` and `environments` appear when non-default/applicable.
`iterations` reflects dataset rows when `--data` is used. `planned` is the
planned number of tasks; `executed` is the number recorded in `results`.
Results never include response bodies, headers, resolved URLs, runtime secret
values or dataset values. This CLI does not write YAML, history or recovery
files; report files are written only to the explicit `--report` destinations.

Runner exit codes:

| Code | Meaning |
| --- | --- |
| `0` | All planned executions completed and every enabled check passed, including HTTP 4xx/5xx responses. |
| `1` | Configuration/selection/dataset/environment/plan error before execution (reported on stderr, no JSON on stdout), at least one request result is `error` during execution (JSON is printed), or a report cannot be written (JSON is still printed; cancellation keeps `130`). |
| `2` | Invalid CLI arguments or option values, including `--iterations` with `--data` and malformed/empty/duplicate `--report` targets. |
| `3` | At least one request result is `failed` (assertion/test failure) with no request execution errors; JSON is printed. |
| `130` | Cancelled with Ctrl+C; in-flight requests or pauses stop promptly and the cancelled JSON result is printed. |

After a run starts, cancellation takes precedence over execution errors, which
take precedence over failed checks, which take precedence over success.
Cancellation cannot undo effects already sent to a server.

### Reports for CI

`run-collection` can write reproducible JSON, JUnit XML and HTML reports from
the same `RunResult` printed to stdout. Reports contain only runner metadata,
redacted errors and assertion check results; response bodies, headers, resolved
URLs, runtime secret values and dataset values are never included. Reports are
deterministic: no timestamps or random identifiers are added.

```sh
mkdir -p reports
nimblepost run-collection ./api --env ci \
  --secret-env token=API_TOKEN \
  --report json:reports/result.json \
  --report junit:reports/junit.xml \
  --report html:reports/report.html
```

`--report FORMAT:PATH` is repeatable. `FORMAT` is `json`, `junit` or `html`
(case-insensitive) and `PATH` must be non-empty and unique among the report
targets. A malformed option, unknown format, empty path or duplicate
destination exits with code `2` before sending requests. The CLI resolves parent
directories and checks existing file identities, including hard links. On
macOS and Windows it conservatively treats case variants as duplicates. It
also rejects the dataset, collection YAML paths, final symlinks and special
files (including stdout and named pipes) as destinations before execution.

- **JSON** is the same camelCase `RunResult` schema as stdout, pretty-printed
  with a trailing newline. Its optional fields (`environment`, `attempts`,
  `concurrency`, `retries`, `retryDelayMs`, `environments`) follow the runner
  rules above.
- **JUnit XML** uses a `<testsuites name="NimblePost">` root and one
  `<testsuite name="NimblePost">`. Each executed result is one `<testcase>` with
  its relative path as `classname` and a deterministic name containing the
  display name (or path), iteration and optional environment. `tests` counts
  executed results, `failures` counts `failed`, `errors` counts `error`,
  `skipped` counts `cancelled`, and `time` sums elapsed milliseconds as seconds
  with three decimals. Failed checks emit `<failure type="AssertionFailure">`,
  execution errors emit `<error type="ExecutionError">`, and cancelled results
  emit `<skipped message="Run cancelled"/>`. Available assertion details are
  included as escaped text/system-out. Unstarted tasks omitted by fail-fast or
  cancellation are not fabricated as test cases; `planned` remains in JSON and
  HTML. All text and attributes are XML-escaped (including quotes and
  apostrophes) and invalid XML 1.0 control characters become U+FFFD.
- **HTML** is a self-contained English document with inline CSS, no JavaScript
  or external resources, and a content security policy of
  `default-src 'none'; style-src 'unsafe-inline'`. It shows the summary,
  configuration, exit-relevant totals and a results table with checks and
  errors. Every dynamic value is HTML-escaped; NUL and other control characters
  are replaced by U+FFFD. Failed or errored checks are expanded by default.

Each requested format is rendered once in memory and shared across its
destinations. Reports are written in argument order for every started run,
including failed, cancelled and execution-error runs. Each file is staged in
its destination directory, checked again and published by renaming it. An
existing writable report is replaced. Separate destinations are independent.
Parent directories are not created automatically. If a report cannot be
written, stderr reports the failure, stdout still contains the runner JSON and
the exit code becomes `1` unless the run was cancelled (which keeps precedence
with `130`). Report writing does not change checks/error/cancellation
precedence otherwise. `run` (single request) does not support reports.

## Package and run headless in CI

The CLI is a standalone Rust executable with no Tauri or WebView dependency.
Build a release binary and package it with its license, notices, CLI guide and
checksums:

```sh
cargo build -p nimblepost-cli --release --locked
npm run package:cli -- --target linux-x64
```

The package script accepts `--binary PATH`, `--output DIR` and `--target LABEL`
(default output `dist/` and host label such as `macos-arm64`). It creates
`dist/nimblepost-cli-<target>/` containing `nimblepost` (or `nimblepost.exe`),
`LICENSE`, `THIRD_PARTY_NOTICES.md`, `README.md` and `SHA256SUMS`, plus
`dist/nimblepost-cli-<target>.tar.gz` and its `.sha256` file. Packaging requires
`tar`. The binary name inside the package is fixed for the host even when
`--binary` points to a custom filename. Keep all inputs outside the package
directory and its archive and checksum paths. Overlaps are rejected before
replacing previous output. The target label does not cross-compile the binary.

Verify a package without a display or WebView:

```sh
node scripts/verify-cli-package.mjs dist/nimblepost-cli-linux-x64
```

For a package directory, the verifier requires exactly one matching SHA-256
entry for the binary, license, notices and CLI guide. It rejects duplicate,
unexpected or missing entries before execution. It clears `DISPLAY`, `WAYLAND_DISPLAY` and
`XDG_RUNTIME_DIR`, starts a local HTTP server, runs the packaged executable with
a runtime secret and all three report formats, and asserts that the secret does
not appear in stdout, stderr or any report. The `cli-headless` job in CI builds
and packages the CLI on Ubuntu 24.04 without installing WebKit/GTK or a virtual
display, verifies the archive checksum, tests the extracted CLI and uploads
the package and smoke reports. See
[the CI example](../../examples/ci/README.md) and
[`examples/ci/github-actions.yml`](../../examples/ci/github-actions.yml) for a
collection repository workflow.

## Connect an MCP client

The desktop installer includes the local MCP server. Install NimblePost in its final location, open **Workspace → Connect agent** and choose a client.

For **Codex**, choose an access level and select **Connect** or **Copy command**. Run a copied command in your terminal (PowerShell on Windows). For a first connection, the command uses `codex mcp add nimblepost` with the installed executable and the selected permissions. Reopen an existing connection to choose **Update access** or copy the NimblePost `connect-codex --access` command. Both update paths preserve other settings on the registered server.

| Codex access | Capabilities |
| --- | --- |
| Browse and prepare drafts (initial setting) | Browse workspaces and edit in-memory drafts. |
| Run requests and read responses | Also send saved requests and drafts to any HTTP(S) API and read their responses. |
| Full access | Also save or delete items where writes are allowed, and opt in to scripts per run with `allow_scripts: true`. |

For **Claude Code**, choose **All projects** to register in your local Claude Code profile (`~/.claude.json` by default), or **One project** to select the folder that contains `.mcp.json`. Both scopes offer the same access levels as Codex. Choose **Connect** for a new entry or **Update access** for an existing entry. **Copy command** uses `claude mcp add` for a new entry and NimblePost’s `connect-claude` for updates. Run project-scoped commands from your project folder. Claude Code may ask you to approve a project server. The project entry takes precedence over the profile entry. Start a new local session, including the **Code** tab in Claude Desktop, or use `claude mcp get nimblepost` to check the connection.

For **OpenCode**, choose the project where you use the agent. NimblePost registers its absolute executable path and the `mcp` argument in `opencode.json[c]`. For OpenCode 2, you can also use **Copy command** and run `opencode mcp add` from your project folder.

OpenCode starts with browsing and in-memory drafts. Set additional launch options in the server’s `command` array. The recorded executable path is specific to your machine. Review project configuration before sharing it. A conflicting entry is reported with its file location.

To verify permissions, start a new client session and call `get_context`. The registered executable works with Desktop closed. To remove the integration before uninstalling or after moving the app, remove just the `nimblepost` entry from the indicated client configuration. After moving, register again from the new location.

### Optional standalone CLI

Developers can also install the standalone executable and register it manually:

```sh
cargo install --locked --path bins/cli
codex mcp add nimblepost -- nimblepost mcp
claude mcp add --scope user nimblepost -- nimblepost mcp
opencode mcp add nimblepost -- nimblepost mcp
```

Update Desktop and the CLI together when they share a profile. Both read
workspace registries in versions 1 and 2 and save version 3 on the next
registry write. Version 3 prevents reuse of deleted workspace IDs. Older
clients cannot read the upgraded registry.

Each client launches its own stdio process. The default profile is Desktop's
application data directory. A connection can inspect the workspaces and
collections registered in that profile and prepare in-memory drafts. Its active
workspace, collection, environment, drafts and run IDs are local to that
connection. Desktop can be closed. Use an isolated profile for a smaller
catalog or a test project.

The options below work with either executable. For the installed app, append options after `mcp` in the registered argument list.

| Launch option | Capability |
| --- | --- |
| `--profile DIR` | Use the workspace registry, history and Desktop inbox under DIR. An empty profile starts with My Workspace. |
| `--write` | Save or delete documents and references, or send a proposal to Desktop. Collection read-only flags apply. |
| `--root DIR` | Permit attaching or creating collections under this directory. Repeat for additional directories. Already registered collections are accessible through the profile. |
| `--allow-origin URL` | Permit execution at this exact HTTP(S) origin. Repeat for each approved destination. The motor checks the final origin after scripts and limits redirects to the initial origin. |
| `--allow-any-origin` | Permit any resolved HTTP(S) destination for this connection. Each run stays bound to its initial origin. For an explicit list instead, use `--allow-origin`. |
| `--allow-scripts` | Permit JavaScript when a particular run also supplies `allow_scripts: true`. |
| `--share-responses` | Permit body reads for this connection. A read returns a JSON Pointer or up to 16 KiB of bytes. |
| `--secret-env NAME=ENV_VAR` | Supply a declared secret at execution from a named process environment variable. |

### Create collections in the profile’s base folder

In NimblePost, open **Settings → Collection base folder → Choose folder** to set the parent folder for new collections. In Desktop, use **Choose another folder** to change the location for one collection. In Claude Code or Codex, select **Full access** and ask the agent to create a collection. The agent can omit `parent` in `create_collection` to use the folder in Settings. A running connection reads the setting on its next creation. An explicit `--root` still limits where that connection can create collections.

To register an existing collection, use **Open collection** in Desktop or authorize its folder with the MCP option `--root` and use `attach_collection`. For example, in OpenCode 2, `"--write", "--root", "/absolute/path/to/API Collections"` goes in `mcp.servers.nimblepost.command` in `opencode.json` or `opencode.jsonc`. With the V1 layout, use `mcp.nimblepost.command`.

### Send requests

For example, to edit a test collection and send requests to the demo API from Codex:

```sh
codex mcp add nimblepost-dev -- nimblepost mcp --write --allow-origin http://127.0.0.1:3000 --share-responses
```

### Work with a collection

1. Use `list_workspaces`, `select_workspace`, `list_collections` and `select_collection`. Collection IDs are the registered paths returned by the server. Folder and request IDs are relative to the collection. Filesystem and bundled requests use the same tools. Creation, folder management and file renames require filesystem collections.
2. Use `list_items` or `search_requests`, then `get_request`. Inspect inherited configuration with `get_defaults`. Choose an environment with `select_environment` or pass it to a preview. `compare_environments` returns both origins and the variable differences.
3. Use `edit_request` or `create_request` to obtain a draft ID. Apply an ordered batch with `update_request`, then review with `get_request_diff`. Saving checks the source revision. A conflict leaves the draft available for review or discard.
4. Call `preview_request`, then `run_request` with the draft or saved request ID. Omit `environment` to use the active environment on this connection. Supply a name to override it or `""` to run without an environment. Pass the returned `run_id` to `get_run` to check completion or to `cancel_run` to cancel a pending request. Up to four runs are retained per connection. Starting another run evicts the oldest completed one. Metadata survives in `list_history`.
5. After completion, read `get_test_results`, `get_response_headers` or `get_response_body` with the run ID. The execution and response tools advertise `outputSchema` for their `structuredContent`. Use `pointer: ""` to read the full parsed JSON value (up to 16 KiB), or a JSON Pointer to read a field. For text, binary, or larger bodies, omit `pointer` and read by byte `offset`. Each page includes `encoding` (`utf8` or `base64`). Use `next_offset` to continue until it equals `total_bytes`.
6. Use `save_request` to persist a draft, or `open_in_desktop` to queue it for review. When proposals are waiting, choose **Workspace → Review agent drafts**, open the proposal in the editor and use **Save** when ready. Queued proposals survive client exit. Opening an existing request checks the original revision and protects unsaved Desktop edits.

Execution history keeps the latest 200 records by default. The limit in Desktop
**Settings → History** also applies to MCP sessions using the same profile.
Desktop displays captured request URLs. The MCP `list_history` result contains
execution metadata and request paths.

To open a workspace in NimblePost Desktop as well, call `select_workspace`
with `{"workspace_id": 2, "open_in_desktop": true}` on a connection with
`--write`. Desktop uses the same profile and waits for any active work and
unsaved editors before switching. `select_collection` and `select_environment`
accept the same option. A selection without this option is local to the
calling connection.

Desktop updates the workspace list, registered collections, execution history,
and pending proposals as other processes update the same profile. When MCP
renames a request or a folder, Desktop follows the new path if the destination
still matches the open request. Conflicting changes remain available as a draft.

### Edit a request

The following `update_request` arguments change one header by row, add a query
parameter at the first position of an empty parameter list and add a status test.

```json
{
  "draft_id": 1,
  "edits": [
    {"path": ["http", "headers", "0", "value"], "value": "es-MX"},
    {"path": ["http", "params", "0"], "value": {"name": "status", "value": "pending", "type": "query"}},
    {"path": ["runtime", "assertions", "0"], "value": {"expression": "response.status", "operator": "eq", "value": "200"}}
  ]
}
```

Indices are zero-based strings. Use the next index to append, `null` to remove,
and `disabled`, `required`, `sensitive` or `description` to edit row options.
Use `{"path":["http","headers"],"order":[1,0]}` to reorder two rows, including
rows with masked values. Read the request first so the indices refer to the
intended rows. The batch is atomic. The same field edit format addresses
`http.method`, `http.url`, `http.auth`, `http.body`, `runtime.variables`,
`runtime.scripts`, `runtime.assertions` and `settings`. Use `get_environment`
or `get_defaults` to obtain the revision before editing those documents.

The client receives public collection data, including editable request templates,
script source and configured assertions. Put credentials in declared secret
variables. Authentication values, recognized credential fields and rows marked
sensitive are masked in document views. The response body is data from the
destination service and may contain private application data. Keep body
sharing scoped to the clients and origins that need it.
