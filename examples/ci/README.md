# Run NimblePost in CI

`github-actions.yml` is a minimal GitHub Actions example for a collection
repository. It runs `nimblepost run-collection` headless, exits non-zero when
checks fail or the execution errors, and uploads JSON, JUnit and HTML reports
even when the run fails (`if: always()`).

1. Build or download the packaged `nimblepost-cli-linux-x64` directory from the
   headless CLI job in NimblePost CI (or create it locally with
   `cargo build -p nimblepost-cli --release --locked` followed by
   `npm run package:cli -- --target linux-x64`).
2. Extract it under `tools/` in the collection repository. The archive contains
   the `nimblepost` executable, license, third-party notices, CLI guide and
   `SHA256SUMS`.
3. Copy `github-actions.yml` to `.github/workflows/` and adjust the collection
   path (`./api`), environment (`ci`) and secret mapping
   (`--secret-env token=API_TOKEN`) for your repository.

The runtime token is passed only through the named process environment variable
and `--secret-env`; no secret value is written to command arguments, YAML,
reports or logs. `run-collection` keeps its exit codes in CI: `0` passed, `3`
failed checks, `1` execution/configuration error, `2` invalid arguments and
`130` cancelled.

To create and verify the standalone package locally:

```sh
cargo build -p nimblepost-cli --release --locked
npm run package:cli -- --target linux-x64
node scripts/verify-cli-package.mjs dist/nimblepost-cli-linux-x64
```

The headless CI job checks the archive checksum and extracts the package.
`verify-cli-package.mjs` checks all four required manifest entries before
running a packaged CLI. It clears display variables, starts a local HTTP server,
runs the packaged executable with reports and verifies that the runtime secret
does not appear in stdout, stderr or any report. The executable is a Rust binary
and does not require Tauri or a system WebView.
