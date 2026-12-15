---
"@nimblepost/desktop": minor
---

Extend the CLI collection runner with CSV/JSON datasets, repeatable environment matrices, bounded concurrency and explicit retries. Datasets and environment values are isolated per execution and never echoed in results; mutations are not retried unless `--retry-mutations` is supplied.
