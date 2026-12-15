# @nimblepost/desktop

## 0.2.0-alpha.13

### Minor Changes

- 414eaf5: Add a sequential collection runner to the CLI. Run a whole collection or folder in order with iterations, configurable delays, fail-fast and Ctrl+C cancellation using `nimblepost run-collection`. The existing single-request `run` command keeps its behavior and exit codes.
- 739bbbc: Add the Collection Runner to Desktop: run a saved collection or folder with iterations or a CSV/JSON dataset, ordered environment matrices, bounded concurrency, retries and fail-fast. The dialog preserves tabs and drafts, reports live bounded progress, checks saved inputs again before sending, supports cancellation during preparation, requests and waits, requires explicit protected origins and per-run script consent, and keeps the eight most recent results in memory.
- d25be62: Extend the CLI collection runner with CSV/JSON datasets, repeatable environment matrices, bounded concurrency and explicit retries. Datasets and environment values are isolated per execution and never echoed in results; mutations are not retried unless `--retry-mutations` is supplied.
- b10d76c: Add deterministic JSON, JUnit XML and HTML reports to `nimblepost run-collection` via repeatable `--report FORMAT:PATH`, with escaped output and no runtime secrets or dataset values. Package the standalone headless CLI with licenses and checksums, verify it without display/WebView dependencies, and document a CI example. Reject conflicting report destinations before sending requests, reuse each format across files, and keep wide HTML tables scrollable on mobile.

## 0.2.0-alpha.12

### Patch Changes

- 258a8fa: Keep folder defaults when opening agent drafts in Desktop. Prevent stale workspace selections, duplicate environment names and writes that exceed collection or draft limits. MCP now follows successful renames of the selected environment.
  
  Update Desktop and the CLI together. The next workspace registry write upgrades older profiles to version 3, which older clients cannot read.

## 0.2.0-alpha.11

### Patch Changes

- 1681441: Choose Browse, Requests, or Full access when connecting Claude Code for all local projects or a single project. Update an existing connection while keeping its configured collection folders.
- 1681441: Choose a base folder for new collections in Settings. Desktop and MCP clients with write access can create collections in that folder.
- 1681441: Allow MCP to open a selected workspace in Desktop while preserving unsaved editors.
- 1681441: Keep syntax highlighting and folding in large Pretty JSON responses with the virtualized CodeMirror 6 viewer.
- 1681441: Save Settings with any valid history limit, including the current value.
- 1681441: Keep Desktop workspaces, collections, History, and agent drafts in sync with MCP, and follow verified request moves.

## 0.2.0-alpha.10

### Patch Changes

- 145b694: Connect Claude Code across all local projects from the Workspace menu, with project-specific setup still available.
  
  Copy the matching terminal registration command from the Claude Code or OpenCode connection dialog.

## 0.2.0-alpha.9

### Minor Changes

- eb75364: Connect the built-in MCP server with Codex, Claude Code or OpenCode from Desktop. Agents can browse workspaces, prepare and review request drafts, and send requests with explicit permissions.
  
  The Codex setup dialog supports choosing access, connecting directly, or copying a terminal command. HTTP execution can be enabled for new APIs at connection time.
  
  Execution and response tools advertise structured result schemas. Requests use the connection's selected environment by default, and the setup dialog explains the access granted to each client.

### Patch Changes

- eb75364: Choose how many executions to keep under Settings → History. The default is 200 per profile.
- eb75364: Show the resolved request URL in History and open the saved request from its URL.
- eb75364: Identify requests by collection and path in History and open the request editor directly from an execution.

## 0.2.0-alpha.8

### Patch Changes

- aa5dbf4: Add Scripts, Tests, and Settings to the request editor, with inherited sources and an overflow menu for narrow windows. Load text files from Body and open History from the Response header. The Scripts tab groups hooks in a resizable list next to a JavaScript editor with syntax highlighting. Adjust the width and height with draggable dividers. Send runs request and inherited hooks automatically. Number assertions to match their results and show those results when sending from Tests. Request settings display inherited HTTP values and hide the redirect limit while redirects are off.
  
  Configure a request variable's type, required state, visibility, and description from its row. Sensitive values are masked in the editor and request preview, while the request file retains the value.
  
  Configure Required, Sensitive, and Description from each request header's row. Required headers must resolve to a nonblank value before sending.
  
  Configure Required, Sensitive, and Description on query params. Sensitive rows are hidden from the editable URL and can be opened from the lock icon.
  
  Manage header and variable options in collection and folder settings. Inherited options validate and mask the values used by the request.

## 0.2.0-alpha.7

### Patch Changes

- e38c749: Reduce memory usage on macOS when large responses are replaced or their tabs are closed.

## 0.2.0-alpha.6

### Minor Changes

- 953762a: Import local OpenAPI 3.0 and 3.1 documents. Choose a server, review operations and omissions, and save the selected requests as a new collection.
- 953762a: Import a Postman Collection v2.1 and an optional environment into a new filesystem collection. Review the requests and any omissions before saving. Supported credentials become environment secrets without saved values.

### Patch Changes

- 953762a: Make the Collections sidebar easier to scan with a larger title and medium-weight folder names.
- 953762a: Preserve numeric examples from OpenAPI and compare JSON numbers exactly in assertions. Offer only servers used by operations, protect credentials referenced by blocked Postman requests, and accept literal tildes within cURL arguments.
- 953762a: Run inline JavaScript request hooks with explicit consent, execution limits, and temporary public variables.
- 953762a: Refresh the active request's secret fields after Git checkout. Accept equivalent encoded Postman query rows and flag unsupported API key headers in preview. Preserve unreserved characters in OpenAPI path parameters and allow @ in route and server paths.
- 953762a: Keep open Defaults drafts saveable while browsing requests and refresh all open Defaults editors after switching Git branches. Preserve encoded literals in Postman query strings and allow OpenAPI API keys when a matching optional parameter is omitted.
- 953762a: Warn about the matching unsaved file in Git Changes, including nested collections. Keep a request's response when saving a sibling in a bundled collection. Accept literal hashes inside cURL arguments, Postman port variables, and OpenAPI references into local YAML sequences. Flag Postman query keys that would gain an equals sign during import. Keep OpenAPI parameter overrides ordered as collections grow.
  
  Refresh Git panels that share an index after staging changes. Clear stale HTTP results when reopening a changed request. Import structured Postman URLs, diagnose conflicting destinations, and validate URL templates in their scheme, port, and path positions.
  
  Preserve the original revision of edited requests when switching tabs. Resolve structured Postman hosts from variable scope and accept literal path spaces and empty raw fields with a structured destination. Keep trailing separators in OpenAPI server paths.
  
  Clear stale responses after resolving request conflicts and keep the original draft until a copy is saved. Limit branch and pull checks to drafts in the same Git repository. Refresh inherited Defaults in open descendant editors. Match equivalent Postman URL templates across slot spacing and HTTP scheme case.
  
  Protect drafts by the Git repository of their files, preserve literal query fields when editing a request URL, and keep bundled responses when only object key order changed. Accept equivalent Postman host and port spellings and query template spacing.
  
  Protect query encoding during URL edits, refresh nested Defaults from the checkout's repository, and clear responses when discarding untitled cURL imports. Compare literal Postman hostnames even with a variable port or scheme.
  
  Keep exact integer values when copying or recovering request drafts, preserve repeated query fields when editing a URL, and accept equivalent Postman hostnames that contain variables.
  
  Revalidate restored drafts when opening their tabs, store recovery snapshots without escaping exact request documents twice, and preserve literal queries when pasting edits that also remove structured rows. Match explicit default ports in Postman URLs with templated hostnames.
  
  Keep the draft revision when opening Delete, allow recovered large requests to send and save, preserve literal query encoding and repeated row descriptions during URL edits, and match equivalent Postman root paths.
  
  Keep editor revisions available when confirming or canceling Delete, preserve recovered drafts whose source changed, and allow deletion from clean tabs with expired editor revisions. Open large bundled requests and preserve Unicode separators in recovered drafts. Keep literal encoding when renaming query fields, move descriptions with reordered rows, and accept equivalent Postman paths containing dot segments.
  
  Save changes to large bundled requests without expanding their untouched bodies. Recover large drafts containing U+0085 or U+FEFF. Preserve literal query encoding when a paste removes the structured suffix, and keep row descriptions when a paste combines reordering and editing. Compare Postman paths below templated origins without resolving parent segments against a guessed base path.
  
  Keep edited large request bodies compact in YAML. Preserve query encoding and row descriptions when pasted URLs combine literal renames, reordered rows, and value edits. Compare Postman URL suffixes using the variables' origin shapes so path and query differences remain visible.
  
  Save large multiline bodies inside bundled flow YAML. Preserve literal encoding and unchanged row descriptions when pasting repeated query parameters. Accept case-insensitive Postman HTTP schemes when the host is supplied at runtime.
  
  Save large plain scalars inside bundled flow YAML when quoting would exceed the file limit. Preserve shifted literal query fields and match row descriptions across equivalent percent encodings. Check Postman destination equivalence across runtime origin substitutions.
  
  Keep non-UTF-8 query escapes in literal fields. Recognize the same Unicode whitespace as Core in URL templates and prevent form decoding from activating escaped templates.
  
  Import large cURL and OpenAPI bodies when their exact YAML fits the file limit. Keep compatible OpenAPI operations available when a generated request is too large. Refresh inherited Defaults after a branch switch while preserving open drafts.
  
  Count reused OpenAPI examples toward the expansion limit by decoded size. Preserve tabs and carriage returns in large imported bodies and paginate large cURL previews. Refresh inherited Defaults after branch switches made outside NimblePost.
  
  Preserve exact line endings when undoing and redoing cURL edits. Reload local Defaults in clean tabs after external changes and keep unsaved Defaults edits.
- 953762a: Open, run, and edit HTTP requests and environments within single-file OpenCollection bundles.
- 953762a: Keep partially loaded responses available when sending from other tabs. Import OpenAPI servers with colons in path segments or empty variable defaults, and allow dots inside expanded path segments.
- 953762a: Keep pending environment edits available to save when selecting that environment in a request or switching request tabs.
- 953762a: Show declarative assertions and JavaScript test results beside the HTTP response.
- 953762a: Preserve unsaved environment edits while opening requests. Protect recognized credentials in cURL imports and in OpenAPI parameters with composed schemas.

## 0.2.0-alpha.5

### Minor Changes

- cba1016: Import a cURL command as a reviewable request draft in Desktop.
- cba1016: Switch and create branches, fetch, and pull fast-forward only from Git Changes. Review the destination before pushing and keep editor drafts in place. Prune stale remote references from the Fetch menu and confirm before deleting a merged local branch.
  
  Create a branch from the current commit with local files, staging, and editor drafts intact. Switch to an existing branch when Git can preserve the local changes.
  
  See fetched branches grouped by remote in the branch selector.
  
  Git Changes refreshes the diff automatically when a request is saved or the collection changes on disk.
  
  Keep a staging checkbox selection made while the diff refreshes.
  
  Removing the last query parameter removes the optional field from the saved request.

## 0.2.0-alpha.4

### Patch Changes

- b6be9e1: On Linux, disable WebKit DMA-BUF when the active display uses software rendering. This reduces startup time and idle memory on Debian x64 with LLVMpipe while keeping the JavaScript JIT enabled.

## 0.2.0-alpha.3

### Patch Changes

- 3ca1ece: Run HTTP requests saved by Bruno. A timeout of zero uses the inherited timeout or the 30-second default. Cross-origin redirects stop at the original 3xx to protect credentials.
- 5c4c2bd: Include NimblePost's Apache 2.0 license and third-party notices in desktop installers.

## 0.2.0-alpha.2

### Minor Changes

- 8354ffd: Edit collection and folder headers, authentication and variables from their actions menu. Show inherited sources and overrides, preserve YAML comments and unrelated fields, and protect unsaved changes and external edits. Create missing folder metadata only on explicit Save, without overwriting existing files.

## 0.2.0-alpha.1

### Minor Changes

- abed989: Add Delete to request actions, with confirmation, safe file removal, and updates to the collection tree and open tabs.
- abed989: Watch workspace collections for external file changes, refresh trees and clean requests, and protect edited drafts with reload or save-copy actions.
- abed989: Restore request tabs and unsaved drafts after restarting. Keep backups private and local, protect the final window close, and recover missing or changed files as unsaved copies.

### Patch Changes

- 37118a2: Keep body editor variable forms and completion menus outside clipped containers so they remain visible near the top edge. Preserve keyboard focus and variable editing in the detached hover form.
- abed989: Release closed response bodies, clear stale tab responses when resending, bound request label caches, and coalesce pending recovery backups during slow writes. Add a repeatable workload for many tabs, large responses and prolonged navigation.
- abed989: Build collection trees with a Map index instead of repeated sibling searches. Reuse each collection's tree when request and folder paths are unchanged, and release cached trees when their collection leaves the workspace.
- 37118a2: Organize environment management with a searchable sidebar containing only the active collection's environments and an adjacent variable editor. Add variable descriptions while preserving automatic rows, secret declarations, and Save/Reset protection for pending edits.
- abed989: Use consistent 16-pixel indentation in the collection tree and draw subtle ancestor guides with CSS on visible virtual rows, without adding DOM nodes or scroll handlers.
- abed989: Combine environment selection, creation and editing in one dropdown, matching the workspace selector. Focus the new environment name when creating and return focus to the selector when closing the editor.
  
  Match the workspace creation form with the same compact dialog, icon-only close control, Name field, and Cancel/Create actions. Limit the form to the new name, select the created environment and close the form. Runtime base URL overrides and existing variables remain in the environment editor.
  
  Open environment management as a separate main-area page, preserving request drafts on return. Reuse request-style variable rows that append an empty row while typing, with enable/remove controls and environment secret declarations. Protect pending edits when leaving or switching environments.
- abed989: Load request names and methods only for the visible tree rows and their scroll margin. Reuse cached labels, invalidate affected collections on external changes, and discard outdated reads without changing request drafts.
- abed989: Load workspace management and response inspection only when needed, reuse their modules on subsequent visits, and preserve the editor and raw response data if a panel cannot be loaded.
- abed989: Add Windows/Linux native CI smoke checks and NSIS/Debian packaging configurations. Correct release notes to describe draft recovery.
- abed989: Block collection tree interaction with a single inert container during loading and HTTP execution, avoiding thousands of disabled button updates. Remove an unused checkbox ancestor-disabled style and use explicit selected-row classes instead of descendant :has selectors while preserving request actions and read-only controls.
- 37118a2: Reorder Params, Headers, and Variables rows using drag handles or keyboard arrows. Preserve row metadata, disabled states, and secret declarations, and save the new ordering through the existing draft flow.
  
  Use pointer capture for row dragging so reordering also works inside the desktop WebView without relying on HTML5 drag-and-drop events.
- abed989: Add a CodeMirror body editor loaded on demand for JSON, XML and text, with line numbers, syntax highlighting, indentation, search/replace, undo/redo and explicit JSON formatting. Automatically close JSON brackets and quotes, with pair deletion and closing-character skipping. Preserve request drafts, use a neutral border without an active-line highlight, keep selected syntax readable in dark and light themes, and provide a plain-text fallback if the editor cannot load.
  
  Complete `{{variables}}` with a filtered menu and scope information, highlight placeholders, and edit values from a hover panel. Inherited values become request overrides through the existing Save/Discard flow; secrets remain hidden and are replaced only in memory.
  
  Open variable suggestions when typing or pasting a prefix, including an Add variable action for empty or unmatched catalogs and a visible explanation if inherited variables could not load.
- 37118a2: Show enabled query params automatically in the request URL, updating it when rows are edited, disabled, or removed. Synchronize URL edits back to query params while keeping disabled rows and avoiding duplicate params when sending.
- 37118a2: Autocomplete environment and request variables in the request URL when typing an unfinished {{placeholder, with keyboard and mouse selection. Load the shared variable context without requiring the Body tab to be opened.
  
  Highlight complete {{variable}} placeholders in green within the request URL while preserving native input editing and horizontal scrolling.
  
  Keep URL text selection consistent with Params and Headers, including when selecting part of a highlighted variable.
  
  Share variable highlighting across URL, Params, Headers, Variables, and Auth inputs. Variables appear green and selected text uses the normal foreground color. Auth placeholders are visible while literal credentials remain masked.
  
  Draw a visible selection background in the text overlay and synchronize native selection changes, including collapsing the selection with the keyboard or mouse, so variables immediately recover their green color.
  
  Show a hover card for variables in request inputs with their name, scope, preview value, and copy button. Keep secrets masked, and support opening the card with Alt+Down and dismissing it with Escape.
  
  Use NimblePost's theme colors in the hover card and allow editing variable values through the shared request override flow, with Apply and Save for regular values and memory-only updates for secrets.
- abed989: Reuse the collection tree's visible rows while scrolling instead of rebuilding thousands of row components. Restore menu and dialog focus by request identity so recycled buttons cannot target a different request. Add an isolated six-sweep native memory diagnostic.
- abed989: Remove gray backgrounds from collection and folder chevron controls in the sidebar, including hover and expanded states.
- abed989: Remove the outline around collection tree rows selected with the mouse while preserving visible focus during keyboard navigation.
- abed989: Render only the visible lines of large multiline responses, including the panel fallback. Preserve full-body copying, chunk loading and line wrapping; keep small JSON responses highlighted and foldable.
- abed989: Render only visible collection tree rows and a small margin. Closed collections and folders omit their descendants, while keyboard navigation and restored request tabs reveal their target rows.

## 0.1.1-alpha.0

### Patch Changes

- c06b7ec: Automate macOS ALPHA releases with Changesets version PRs, synchronized desktop
  and Rust versions, and verified universal installers with ad-hoc signing.
