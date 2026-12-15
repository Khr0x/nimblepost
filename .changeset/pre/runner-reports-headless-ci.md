---
"@nimblepost/desktop": minor
---

Add deterministic JSON, JUnit XML and HTML reports to `nimblepost run-collection` via repeatable `--report FORMAT:PATH`, with escaped output and no runtime secrets or dataset values. Package the standalone headless CLI with licenses and checksums, verify it without display/WebView dependencies, and document a CI example. Reject conflicting report destinations before sending requests, reuse each format across files, and keep wide HTML tables scrollable on mobile.
