<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="apps/desktop/src/assets/nimblepost-glyph-dark.svg">
  <source media="(prefers-color-scheme: light)" srcset="apps/desktop/src/assets/nimblepost-glyph-light.svg">
  <img src="apps/desktop/src/assets/nimblepost-glyph-light.svg" alt="NimblePost logo" width="64" height="64">
</picture>

<h1>NimblePost</h1>

<p><strong>Built to move fast. Designed to stay light.</strong></p>
<p>An open-source, local-first Postman alternative for desktop and CLI.</p>

<p>
  <a href="https://github.com/Khr0x/nimblepost/actions/workflows/ci.yml"><img src="https://github.com/Khr0x/nimblepost/actions/workflows/ci.yml/badge.svg" alt="CI status"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache--2.0-blue?style=flat-square" alt="License: Apache 2.0"></a>
  <img src="https://img.shields.io/badge/status-alpha-10b981?style=flat-square&amp;labelColor=27272a" alt="Status: alpha">
  <img src="https://img.shields.io/badge/Tauri-2-27272a?style=flat-square" alt="Tauri 2">
  <img src="https://img.shields.io/badge/Svelte-5-27272a?style=flat-square" alt="Svelte 5">
  <img src="https://img.shields.io/badge/core-Rust-27272a?style=flat-square" alt="Rust core">
</p>

<p>
  <a href="#screenshots">Screenshots</a> ·
  <a href="#what-you-can-do">Features</a> ·
  <a href="#benchmark">Benchmark</a> ·
  <a href="#run-the-desktop-app">Getting started</a> ·
  <a href="#try-the-included-example">Try it</a> ·
  <a href="#contributing">Contributing</a> ·
  <a href="#license">License</a> ·
  <a href="https://github.com/Khr0x/nimblepost/issues">Report an issue</a>
</p>

</div>

NimblePost is an open-source API client for sending HTTP requests, inspecting
responses and keeping collections in files you control. The desktop app uses
Tauri 2 and Svelte 5; a shared Rust engine powers both the app and the CLI.
Collections are plain OpenCollection YAML, so you can review them in an editor
and version them with your own Git tools.

**Status: ALPHA.** The HTTP/HTTPS workflow is functional and under active
development. Public installers target macOS. Windows 11 x64 and Debian 13
x86_64 passed interactive validation with the packages from
[run 44791755659](https://github.com/Khr0x/nimblepost/actions/runs/44791755659).
Performance targets are not guarantees. See [current limitations](#current-limitations).

## Benchmark

| Benchmark | NimblePost alpha.6 | Bruno 4.4.0 | Postman 12.38.6 | Test |
|---|---:|---:|---:|---|
| **App launch** | **227 ms** | 1,219 ms | 469 ms | First window · median of 5 launches |
| **Idle memory** | **70 MiB** | 420 MiB | 595 MiB | Empty workspace |
| **Large collection memory** | **101 MiB** | 582 MiB | 982 MiB | 5,000 saved requests |
| **Memory after closing tabs** | **145 MiB** | 1,116 MiB | 2,107 MiB | 9 tabs closed after 114 MiB of responses |
| **CPU during transfers** | **0.43%** | 1.81% | 3.90% | 15 transfers · average share of one core |
| **Local HTTP response** | **3 ms** | 12 ms | 11 ms | 10 MiB JSON · median of 3 app timings |

*Tested on an Apple Mac mini (M4).*

### Linux (Debian x86-64)

| Benchmark | NimblePost alpha.11 | Bruno 4.4.0 | Test |
|---|---:|---:|---|
| **App launch** | **194 ms** | 3,334 ms | First window · median of 5 launches |
| **Idle memory** | **275 MiB** | 633 MiB | Empty workspace |
| **Large collection memory** | **332 MiB** | 602 MiB | 5,000 saved requests |
| **Memory after closing tabs** | **419 MiB** | 624 MiB | 9 tabs closed after 114 MiB of responses |
| **CPU during transfers** | **28.10%** | 120.52% | 15 transfers · average share of one core |
| **Local HTTP response** | **10 ms** | 106 ms | 10 MiB JSON · median of 3 app timings |

*Tested on Debian 13.7 x86-64 in a Proxmox Lab VM with 2 vCPUs and 4 GiB
RAM, using Xvfb, Openbox, and LLVMpipe. Memory is the summed proportional set size
(PSS) of the app and its child processes. CPU is expressed relative to one core.*

### Windows 11 (x86-64)

| Benchmark | NimblePost alpha.11 | Bruno 4.4.0 | Test |
|---|---:|---:|---|
| **App launch** | **51 ms** | 2,917 ms | First native window · median of 5 launches |
| **Idle memory** | **90 MiB** | 442 MiB | Empty workspace |
| **Large collection memory** | **124 MiB** | 443 MiB | 5,000 saved requests |
| **Memory after closing tabs** | **144 MiB** | 844 MiB | 9 tabs closed after 114 MiB of responses |
| **CPU during transfers** | **9.34%** | 128.40% | 15 transfers · average share of one core |
| **Local HTTP response** | **10 ms** | 84 ms | 10 MiB JSON · median of 3 app timings |

*Tested on Windows 11 Pro for Workstations (build 26200) over Remote Desktop,
with an AMD Ryzen 7 2700X and 32 GiB RAM. Memory is the summed private working
set of the app and its child processes. CPU is expressed relative to one core.*

## Screenshots

### Request editor and response

![NimblePost on macOS showing the List Users GET request with its query parameter and a formatted JSON response with status 200](assets/screenshots/http-request.webp)

The [included HTTP example](#try-the-included-example) shows a query parameter
driven by a variable and its formatted JSON response.

### Folder defaults

![Folder defaults Sources tab showing inherited headers and variables from opencollection.yml alongside a variable defined in users/folder.yml](assets/screenshots/folder-defaults.webp)

The **Sources** tab shows which YAML file defines each inherited or local value.

## What you can do

- Organize multiple collections in local workspaces, with folders and request tabs.
- Refresh the tree automatically after external editor or Git changes, while
  keeping edited requests protected with reload and save-copy options.
- Open **Git Changes** from a collection's actions menu to review diffs, stage
  or unstage files and commit a selection with the system Git. At the repository
  root you can switch or create local branches, fetch, pull fast-forward only,
  and review the destination before pushing the active branch.
- Create requests from the sidebar or start an untitled request and choose where
  to save it later.
- Edit query parameters, headers, variables, environments and JSON/text/XML bodies.
- Use Basic, Bearer or API Key authentication, including inherited configuration.
- Edit collection and folder defaults with source information, explicit Save/Discard
  and protection against external changes.
- Send requests, cancel execution and inspect response status, timing and headers.
- Read JSON with formatting, syntax highlighting and collapsible objects and
  arrays, or switch to Text, Raw or Hex views.
- Use **Appearance** to set Light, Dark, or System mode and choose the Nimble,
  Ocean, or Violet palette. Resize the sidebar and response panel.
- Execute a saved request, collection, or folder from the CLI using the same Rust engine. The collection runner supports ordered iterations, CSV/JSON datasets, environment matrices, bounded concurrency, explicit retries, delays, fail-fast, Ctrl+C cancellation and deterministic JSON/JUnit/HTML CI reports. The standalone CLI runs headless without a WebView.
- Run a saved collection or folder from Desktop with **Run collection** / **Run folder**: configure scope, datasets, ordered environments, concurrency and retries, follow live progress, cancel, and review the final summary without disturbing open tabs or drafts. Protected destination approvals and explicit per-run script consent apply to batches; so do Core's limits and isolated per-execution contexts.
- Connect Codex, Claude Code or OpenCode from **Workspace → Connect agent**. The desktop installer includes the local MCP server. Choose Codex permissions when connecting, including running requests against current and future APIs. Connect directly or copy the setup command. [MCP setup and tools](bins/cli/README.md#connect-an-mcp-client).

## Your data stays local

Collections use OpenCollection 1.0.0 YAML files. You choose their location;
NimblePost does not require an account or cloud service. Workspace references
and execution history are stored in the app's local data directory.

Saving preserves comments and fields outside the edited sections, and detects
external file changes before overwriting. Removing a collection from a workspace
or deleting a workspace keeps its collection files on disk.

Declared secrets can be supplied in memory for execution. Use variable templates
such as `{{token}}` in saved requests. History retains metadata for the last
200 executions and excludes URLs, credentials, variable values, headers and
request/response bodies. Request tabs and unsaved drafts are restored after
restarting from a separate local recovery file. Runtime secrets and responses
are excluded from that backup.

## Install

Download the macOS ALPHA DMG from [GitHub Releases](https://github.com/Khr0x/nimblepost/releases).
The universal app includes Apple Silicon and Intel builds; execution on real
Intel hardware has not yet been verified.

The app uses ad-hoc signing and is not notarized with an Apple Developer ID.
If macOS blocks a download you trust, follow
[Apple's instructions for opening an app](https://support.apple.com/en-us/102445).
For other platforms, build from source using the instructions below.

## Run the desktop app

You need Node.js 24 or later, npm, Rust with Cargo, and the
[native prerequisites for Tauri 2](https://v2.tauri.app/start/prerequisites/)
on your operating system. On macOS, install Xcode Command Line Tools. CI uses
Rust 1.96.1; use that toolchain to match its checks.

Clone the repository and install its JavaScript dependencies:

```sh
git clone https://github.com/Khr0x/nimblepost.git
cd nimblepost
npm ci
npm run desktop:dev
```

To create your first request:

1. Choose **New collection**, enter a name and select its location.
2. Choose **New request** in the collection. Only the name is required at creation.
3. Enter the URL, select the method and configure the request.
4. Click **Send** to inspect the response and **Save** to persist your edits.

You can also use **Open collection** to select an existing folder containing
`opencollection.yml`. The **+** button in the tab bar opens **New request**. Choose **Open draft**
to start editing. Its first save asks for a name, collection and destination folder.

Choose **Import cURL** in **New request** to turn one HTTP(S)
cURL command into an editable draft. Review the method, URL, headers and body
before opening it. Confirm the omission of recognized credential headers.
Remove credentials from the URL before importing. The command is parsed locally
and the draft uses the usual **Save** flow.

Choose **Collections → ⋯ → Import → Postman** to migrate a local
Postman Collection v2.1 JSON file and an optional environment export. Review
which requests can be imported and select a location for a new collection.
Unsupported active scripts and settings block the affected requests. Recognized
credentials become empty secret declarations in an environment. Review the
source files for other sensitive data before confirming the import.
When a URL variable can affect the origin, the preview checks that the raw and
structured destinations agree even when the value is supplied at send time.

Choose **Collections → ⋯ → Import → OpenAPI** to review a local OpenAPI 3.0 or
3.1 document in JSON or YAML. Select a server and the compatible operations to
create a new collection. Relative servers require an HTTP(S) origin. Supported
security schemes and sensitive header or query parameters use empty secret
declarations. The importer checks composed schemas and blocks sensitive path
parameters. Local reference files can be read from the source folder.

HTTP requests can include inline `runtime.scripts` with `before-request` and
`after-response` hooks. Desktop runs hooks when you click **Send**. Pass
`--allow-scripts` to `nimblepost run` to run hooks from the CLI. Hooks use
`api.variables.get(name)` and `api.variables.set(name, value)` for public
string variables in the current execution. After-response hooks read
`response.status` and `response.bodyBytes`. The runtime limits time and
memory and exposes no file, network, or process APIs.

Use `runtime.assertions` to check `response.status`, `response.time` (HTTP
milliseconds), `response.headers.<name>` or `response.body#<JSON Pointer>`.
Operators are `eq`, `ne`, `lt`, `lte`, `gt`, `gte`, `contains` and
`exists`. For example, add `{expression: response.status, operator: eq,
value: "200"}` under `runtime.assertions`. JavaScript `tests` hooks return a
boolean. Desktop presents the results in **Tests**. CLI includes them in the
response JSON and exits with code 3 if a test fails. Numeric assertions compare
decimal values exactly. A numeric operand longer than 1,024 characters or an
exponent outside ±1,000,000 produces a test error and the same exit code.

To compile the native executable without creating an installer:

```sh
npm run desktop:build
```

### Bundled collections

Bundle layouts can be opened using **Open collection** on the folder containing
an OpenCollection 1.0.0 `opencollection.yml` with `bundled: true`. Embedded
HTTP requests and environments can be edited in place. CLI uses logical paths,
for example `nimblepost run 00001/00002.yml --collection ./api --env Local`.
Logical paths refer to item positions. The tree and defaults editor provide
structural editing for filesystem collections.

## Try the included example

Start the demo API in a separate terminal:

```sh
node examples/basic-http/server.mjs
```

It listens on `http://127.0.0.1:3000`. In the desktop app, choose **Try example**
to open the included collection in read-only mode.

To execute the same saved request from the CLI:

```sh
cargo run -p nimblepost-cli -- run users/list.yml --collection examples/basic-http --env local
```

To run the whole collection or one folder, use `run-collection`:

```sh
cargo run -p nimblepost-cli -- run-collection examples/basic-http --folder users --env local --iterations 2 --delay 100 --fail-fast
cargo run -p nimblepost-cli -- run-collection examples/basic-http --env dev --env qa --data users.csv --concurrency 4 --retries 1
cargo run -p nimblepost-cli -- run-collection examples/basic-http --env local --report json:report.json --report junit:junit.xml --report html:report.html
```

`run` executes one request per invocation and prints the response as JSON.
`run-collection` prints ordered per-request results and metadata without
response bodies, dataset values or runtime secrets. It supports CSV/JSON
datasets, repeatable environment matrices, bounded concurrency, explicit
retries (safe methods by default; `--retry-mutations` opts into mutation
retries), delays, fail-fast and reproducible JSON, JUnit XML and HTML reports
via repeatable `--report FORMAT:PATH`. Reports contain only runner metadata and
redacted checks, never secrets or dataset values, and leave stdout unchanged.
Both commands accept repeatable `--var NAME=VALUE` overrides and declared
secrets supplied through `--secret-env NAME=ENV_VAR` without putting the secret
value in command-line arguments. Ctrl+C cancels execution with exit code 130. A
completed response or run with passing checks returns 0, including for HTTP
4xx/5xx; a failed check returns 3. Load, plan, dataset, environment, report
write, hook and transport failures return 1, and invalid arguments return 2. See
the [CLI guide](bins/cli/README.md#run-a-collection-or-folder) for the full
contract, including [reports](bins/cli/README.md#reports-for-ci) and the
[headless packaging and CI example](examples/ci/README.md).

To build the CLI binary separately:

```sh
cargo build -p nimblepost-cli --release --locked
```

The executable is `target/release/nimblepost` (`nimblepost.exe` on Windows). It
is a standalone Rust binary without Tauri or WebView dependencies. Create a
versioned package with license, notices, CLI guide and SHA-256 checksums:

```sh
npm run package:cli -- --target linux-x64
node scripts/verify-cli-package.mjs dist/nimblepost-cli-linux-x64
```

See the [CLI guide](bins/cli/README.md#package-and-run-headless-in-ci) and
[CI example](examples/ci/README.md) for the package layout and workflow.

## Development checks

```sh
npm test
npm run check
npm run build
npm run release:check
cargo test --workspace --locked
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
```

Tests cover request editing, response handling, filesystem storage and
OpenCollection compatibility. HTTP integration tests use local servers.

GitHub Actions runs these checks on branch pushes and pull requests using Ubuntu 24.04,
Node.js 24 and Rust 1.96.1. The workflow can also be started manually from the
repository's Actions tab.

Native package validation and performance workflows run manually from
GitHub Actions. Passing the regular CI checks alone does not establish native
package acceptance or performance on every platform.

## Current limitations

- Only the filesystem layout of OpenCollection 1.0.0 and the supported HTTP
  subset are available; arbitrary collections may contain unsupported fields.
- Request bodies support JSON, text and XML. Multipart, binary uploads,
  persistent cookies, OAuth, custom proxies and client certificates are unavailable.
- Responses are held in memory with a 16 MiB limit. Larger responses fail instead
  of being silently truncated; streaming to disk is unavailable.
- Secrets can be supplied for execution in memory; there is no persistent
  operating-system keychain integration. Literal values saved in requests or
  drafts remain local file content, so keep credentials in secret variables.
- Git Changes works with ordinary local checkouts and commits all explicitly
  selected staged paths. Creating a branch keeps local files, staging, and editor
  drafts in place. Switching to an existing branch requires saved editor drafts,
  and Git stops if the switch would overwrite local changes. Pull also requires
  a clean working tree and index. Fetch and Push leave local changes in place.
  Use your Git tools to manage remotes, resolve divergence, sign commits, run
  hooks, or work with Git LFS files.
- Runner retry backoff strategies and per-request result detail/export in
  Desktop are not yet available (NP-112). Desktop runner history is not
  persisted. Reports cover the collection runner (`run-collection`), not the
  single-request `run` command. GraphQL, gRPC and WebSocket support are planned.

## Repository layout

| Path | Purpose |
| --- | --- |
| `apps/desktop` | Svelte UI, Tauri backend and desktop unit tests |
| `crates/core` | Shared Rust HTTP engine, sequential runner and filesystem storage |
| `bins/cli` | Command-line adapter for requests, collections and MCP |
| `examples/basic-http` | Demo API and example collection |
| `schemas` / `tests` | Pinned OpenCollection schema, fixtures and contract tests |
| `scripts` / `.github/workflows` | Release tooling, validation and CI |

## Contributing

Bug reports, documentation fixes, and focused pull requests are welcome.
See the [contributing guide](CONTRIBUTING.md) and
[code of conduct](CODE_OF_CONDUCT.md). Report vulnerabilities privately using
the channel in the [security policy](SECURITY.md).

## macOS ALPHA releases

Releases use Changesets. Run `npm run changeset` with a user-facing change and
commit the generated release note alongside it. After the changes reach `main`,
automation opens or updates a version PR with the changelog and synchronized
desktop, Tauri and Rust versions.

Merging that version PR runs CI, builds a universal macOS app for Apple Silicon
and Intel, and verifies its signature and DMG. It then creates the version tag
and publishes the GitHub prerelease with the installer and release notes.
Tags are generated automatically; ordinary source pushes only update the
version PR. The [release guide](.changeset/README.md) covers the one-time GitHub
setup and local checks.

The build uses ad-hoc signing without an Apple Developer ID certificate or
notarization. macOS may block the first launch; after attempting to open the
app, users who trust the download can select **System Settings → Privacy &
Security → Open Anyway**. See [Apple's instructions](https://support.apple.com/en-us/102445).

For further usage details, see the [desktop guide](apps/desktop/README.md) and
[CLI guide](bins/cli/README.md).

## License

NimblePost is licensed under the [Apache License 2.0](LICENSE).

See [third-party notices](THIRD_PARTY_NOTICES.md) for vendored material and
source attribution. Third-party material retains its own licensing, including
[Inter fonts](apps/desktop/src/assets/fonts/OFL.txt),
[shadcn-svelte components](apps/desktop/src/lib/components/ui/LICENSE.md) and
[Bruno test fixtures](tests/fixtures/opencollection/LICENSE.bruno.md).
Desktop installers include the project license and third-party notices in
the app's `licenses/` resources.
