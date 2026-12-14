---
"@nimblepost/desktop": patch
---

Keep folder defaults when opening agent drafts in Desktop. Prevent stale workspace selections, duplicate environment names and writes that exceed collection or draft limits. MCP now follows successful renames of the selected environment.

Update Desktop and the CLI together. The next workspace registry write upgrades older profiles to version 3, which older clients cannot read.
