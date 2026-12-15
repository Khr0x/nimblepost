use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::{
    AssertionResult, CollectionIndex, Error, ExecutionContext, LoadedRequest, Result,
    bundled::RunBundle,
    collection_index,
    dataset::{Dataset, load as load_dataset},
    load_environment, load_request,
    scripts::execute_with_hooks,
    workspace::index_with_bundle,
};

pub const MAX_RUN_ITERATIONS: usize = 10_000;
pub const MAX_RUN_DELAY_MS: u64 = 3_600_000;
pub const MAX_RUN_CONCURRENCY: usize = 32;
pub const MAX_RUN_RETRIES: usize = 10;
pub const MAX_RUN_ENVIRONMENTS: usize = 32;

/// Bounded counters emitted while a collection run progresses.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunProgress {
    pub planned: usize,
    pub started: usize,
    pub executed: usize,
    pub passed: usize,
    pub failed: usize,
    pub errors: usize,
    pub cancelled: usize,
}

/// Per-environment destination restrictions. An environment present in
/// `approved_origins` may only send to one of its allowed origins; environments
/// absent from the map are unrestricted.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunOriginPolicy {
    pub approved_origins: BTreeMap<String, BTreeSet<String>>,
}

/// Per-environment execution contexts and destination restrictions for a
/// controlled collection run. Contains runtime secrets and is intentionally
/// neither serializable nor printable.
#[derive(Clone, Default)]
pub struct RunExecution {
    pub environment_contexts: BTreeMap<String, ExecutionContext>,
    pub origin_policy: RunOriginPolicy,
}

/// Validated plan metadata for Desktop before a run starts. Contains no
/// resolved variable values, request bodies or secrets.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunPlanPreview {
    pub folder: Option<String>,
    pub requests: Vec<String>,
    pub iterations: usize,
    pub environments: Vec<String>,
    pub planned: usize,
    /// Protected environment name -> sorted unique effective origins, resolved
    /// without running scripts. Empty unless protected environments were requested.
    pub origins: BTreeMap<String, Vec<String>>,
}

/// Ordered selection resolved before any request is sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunPlan {
    pub root: PathBuf,
    pub folder: Option<String>,
    pub requests: Vec<String>,
}

/// Collection runner configuration. Limits are validated by `run_collection`.
///
/// The defaults preserve the sequential NP-024 behavior. A dataset defines the
/// iterations instead of `iterations`, and `environments` defines the matrix
/// instead of the single `environment` argument of `run_collection`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunOptions {
    pub folder: Option<String>,
    pub iterations: usize,
    pub delay_ms: u64,
    pub fail_fast: bool,
    pub allow_scripts: bool,
    pub concurrency: usize,
    pub retries: usize,
    pub retry_delay_ms: u64,
    pub retry_mutations: bool,
    pub dataset: Option<PathBuf>,
    pub environments: Vec<String>,
}

impl Default for RunOptions {
    fn default() -> Self {
        Self {
            folder: None,
            iterations: 1,
            delay_ms: 0,
            fail_fast: false,
            allow_scripts: false,
            concurrency: 1,
            retries: 0,
            retry_delay_ms: 0,
            retry_mutations: false,
            dataset: None,
            environments: Vec::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    Passed,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RunRequestStatus {
    Passed,
    Failed,
    Error,
    Cancelled,
}

fn is_one(value: &usize) -> bool {
    *value == 1
}

fn is_zero(value: &usize) -> bool {
    *value == 0
}

fn is_zero_delay(value: &u64) -> bool {
    *value == 0
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunRequestResult {
    pub iteration: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    pub status: RunRequestStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub http_status: Option<u16>,
    pub elapsed_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub body_bytes: Option<usize>,
    #[serde(skip_serializing_if = "is_one")]
    pub attempts: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub assertions: Vec<AssertionResult>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Collection runner outcome. Contains only metadata and assertion results,
/// never response bodies, headers, resolved URLs, runtime secrets or dataset values.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RunResult {
    pub status: RunStatus,
    pub iterations: usize,
    pub delay_ms: u64,
    pub fail_fast: bool,
    #[serde(skip_serializing_if = "is_one")]
    pub concurrency: usize,
    #[serde(skip_serializing_if = "is_zero")]
    pub retries: usize,
    #[serde(skip_serializing_if = "is_zero_delay")]
    pub retry_delay_ms: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub environments: Vec<String>,
    pub planned: usize,
    pub executed: usize,
    pub passed: usize,
    pub failed: usize,
    pub errors: usize,
    pub results: Vec<RunRequestResult>,
}

/// Resolve a collection or one of its folders in execution order.
///
/// Filesystem collections follow the collection index order (sorted relative
/// paths). Bundled collections follow the declared `items` order. A folder
/// includes all requests in its descendants without partial prefix matches.
pub async fn plan_collection_run(root: impl AsRef<Path>, folder: Option<&str>) -> Result<RunPlan> {
    select_requests(collection_index(root).await?, folder)
}

fn select_requests(index: CollectionIndex, folder: Option<&str>) -> Result<RunPlan> {
    let folder = match folder {
        Some(raw) => {
            let trimmed = raw.trim_end_matches('/');
            if raw.is_empty()
                || trimmed.is_empty()
                || raw.starts_with('/')
                || trimmed
                    .split('/')
                    .any(|segment| segment.is_empty() || matches!(segment, "." | ".."))
            {
                return Err(Error::config(
                    &index.root,
                    "folder",
                    "Folder must be a relative collection path",
                ));
            }
            if !index.folders.iter().any(|candidate| candidate == trimmed) {
                return Err(Error::config(
                    &index.root,
                    "folder",
                    "The selected folder does not exist",
                ));
            }
            Some(trimmed.to_owned())
        }
        None => None,
    };
    let requests = match &folder {
        Some(folder) => {
            let prefix = format!("{folder}/");
            index
                .requests
                .into_iter()
                .filter(|path| path.starts_with(&prefix))
                .collect()
        }
        None => index.requests,
    };
    if requests.is_empty() {
        return Err(Error::config(
            &index.root,
            if folder.is_some() {
                "folder"
            } else {
                "requests"
            },
            "The selection contains no HTTP requests",
        ));
    }
    Ok(RunPlan {
        root: index.root,
        folder,
        requests,
    })
}

fn validate_options(root: &Path, options: &RunOptions) -> Result<()> {
    if !(1..=MAX_RUN_ITERATIONS).contains(&options.iterations) {
        return Err(Error::config(
            root,
            "iterations",
            "Iterations must be between 1 and 10000",
        ));
    }
    if options.delay_ms > MAX_RUN_DELAY_MS {
        return Err(Error::config(
            root,
            "delayMs",
            "Delay must be at most 3600000 ms",
        ));
    }
    if !(1..=MAX_RUN_CONCURRENCY).contains(&options.concurrency) {
        return Err(Error::config(
            root,
            "concurrency",
            "Concurrency must be between 1 and 32",
        ));
    }
    if options.retries > MAX_RUN_RETRIES {
        return Err(Error::config(
            root,
            "retries",
            "Retries must be between 0 and 10",
        ));
    }
    if options.retry_delay_ms > MAX_RUN_DELAY_MS {
        return Err(Error::config(
            root,
            "retryDelayMs",
            "Retry delay must be at most 3600000 ms",
        ));
    }
    if options.dataset.is_some() && options.iterations != 1 {
        return Err(Error::config(
            root,
            "iterations",
            "Iterations cannot be combined with a dataset",
        ));
    }
    if options.environments.len() > MAX_RUN_ENVIRONMENTS {
        return Err(Error::config(
            root,
            "environments",
            "Use at most 32 environments",
        ));
    }
    let mut names = BTreeSet::new();
    for name in &options.environments {
        if name.is_empty() {
            return Err(Error::config(
                root,
                "environments",
                "Environment names cannot be empty",
            ));
        }
        if !names.insert(name.as_str()) {
            return Err(Error::config(
                root,
                "environments",
                "Environment names must be unique",
            ));
        }
    }
    Ok(())
}

fn resolve_environments(
    root: &Path,
    environment: Option<&str>,
    options: &RunOptions,
) -> Result<Vec<Option<String>>> {
    if !options.environments.is_empty() {
        if environment.is_some() {
            return Err(Error::config(
                root,
                "environments",
                "Pass one environment or a matrix, not both",
            ));
        }
        return Ok(options.environments.iter().cloned().map(Some).collect());
    }
    if environment == Some("") {
        return Err(Error::config(
            root,
            "environment",
            "Environment names cannot be empty",
        ));
    }
    Ok(vec![environment.map(str::to_owned)])
}

struct TaskGrid {
    requests: Vec<String>,
    environments: Vec<Option<String>>,
    iterations: usize,
}

struct TaskInfo {
    source_index: usize,
    iteration: usize,
    path: String,
    environment: Option<String>,
}

impl TaskGrid {
    fn total(&self) -> Option<usize> {
        self.requests
            .len()
            .checked_mul(self.environments.len())?
            .checked_mul(self.iterations)
    }

    fn task(&self, index: usize) -> TaskInfo {
        let per_environment = self.requests.len();
        let per_iteration = per_environment * self.environments.len();
        let iteration = index / per_iteration + 1;
        let within_iteration = index % per_iteration;
        let environment_index = within_iteration / per_environment;
        let request_index = within_iteration % per_environment;
        TaskInfo {
            source_index: within_iteration,
            iteration,
            path: self.requests[request_index].clone(),
            environment: self.environments[environment_index].clone(),
        }
    }
}

struct SharedRun {
    root: PathBuf,
    bundle: Option<Arc<RunBundle>>,
    context: ExecutionContext,
    environment_contexts: BTreeMap<String, ExecutionContext>,
    origin_policy: RunOriginPolicy,
    dataset: Option<Dataset>,
    source_revisions: Vec<[u8; 32]>,
    allow_scripts: bool,
    retries: usize,
    retry_delay_ms: u64,
    retry_mutations: bool,
}

impl SharedRun {
    fn context_for(&self, iteration: usize, environment: Option<&str>) -> ExecutionContext {
        let mut context = environment
            .and_then(|name| self.environment_contexts.get(name))
            .unwrap_or(&self.context)
            .clone();
        if let Some(dataset) = &self.dataset {
            dataset.apply(iteration - 1, &mut context.overrides);
        }
        context
    }
}

struct ProgressObserver<'a> {
    progress: RunProgress,
    on_progress: &'a mut (dyn FnMut(RunProgress) + Send),
}

impl<'a> ProgressObserver<'a> {
    fn new(planned: usize, on_progress: &'a mut (dyn FnMut(RunProgress) + Send)) -> Self {
        let mut observer = Self {
            progress: RunProgress {
                planned,
                ..Default::default()
            },
            on_progress,
        };
        observer.emit();
        observer
    }

    fn emit(&mut self) {
        (self.on_progress)(self.progress.clone());
    }

    fn start(&mut self) {
        self.progress.started += 1;
        self.emit();
    }

    fn finish(&mut self, result: &RunRequestResult) {
        self.progress.executed += 1;
        match result.status {
            RunRequestStatus::Passed => self.progress.passed += 1,
            RunRequestStatus::Failed => self.progress.failed += 1,
            RunRequestStatus::Error => self.progress.errors += 1,
            RunRequestStatus::Cancelled => self.progress.cancelled += 1,
        }
        self.emit();
    }
}

impl RunRequestResult {
    fn new(task: &TaskInfo) -> Self {
        Self {
            iteration: task.iteration,
            environment: task.environment.clone(),
            path: task.path.clone(),
            name: None,
            method: None,
            status: RunRequestStatus::Passed,
            http_status: None,
            elapsed_ms: 0,
            body_bytes: None,
            attempts: 1,
            assertions: Vec::new(),
            error: None,
        }
    }

    fn stops_dispatch(&self, fail_fast: bool) -> bool {
        self.status == RunRequestStatus::Cancelled
            || (fail_fast
                && matches!(
                    self.status,
                    RunRequestStatus::Failed | RunRequestStatus::Error
                ))
    }

    fn apply(&mut self, attempt: AttemptOutcome) {
        self.status = attempt.status;
        self.http_status = attempt.http_status;
        self.body_bytes = attempt.body_bytes;
        self.assertions = attempt.assertions;
        self.error = attempt.error;
    }
}

struct AttemptOutcome {
    status: RunRequestStatus,
    http_status: Option<u16>,
    body_bytes: Option<usize>,
    assertions: Vec<AssertionResult>,
    error: Option<String>,
    retryable: bool,
}

impl AttemptOutcome {
    fn cancelled() -> Self {
        Self {
            status: RunRequestStatus::Cancelled,
            http_status: None,
            body_bytes: None,
            assertions: Vec::new(),
            error: Some(Error::Cancelled.to_string()),
            retryable: false,
        }
    }
}

async fn execute_attempt(
    loaded: &LoadedRequest,
    context: &ExecutionContext,
    allow_scripts: bool,
    approved_origins: Option<&BTreeSet<String>>,
    cancel: &CancellationToken,
) -> AttemptOutcome {
    if cancel.is_cancelled() {
        return AttemptOutcome::cancelled();
    }
    match execute_with_hooks(
        loaded,
        context,
        allow_scripts,
        approved_origins,
        cancel,
        false,
        None,
    )
    .await
    {
        Err(error) => {
            let cancelled = matches!(error, Error::Cancelled);
            AttemptOutcome {
                status: if cancelled {
                    RunRequestStatus::Cancelled
                } else {
                    RunRequestStatus::Error
                },
                http_status: None,
                body_bytes: None,
                assertions: Vec::new(),
                error: Some(error.to_string()),
                retryable: matches!(error, Error::Network(_) | Error::Timeout { .. }),
            }
        }
        Ok(outcome) => {
            let mut attempt = AttemptOutcome {
                status: RunRequestStatus::Passed,
                http_status: Some(outcome.response.status),
                body_bytes: Some(outcome.response.body.len()),
                assertions: outcome.response.assertions,
                error: None,
                retryable: false,
            };
            if attempt
                .assertions
                .iter()
                .any(|check| check.status != "passed")
            {
                attempt.status = RunRequestStatus::Failed;
                attempt.retryable = true;
            }
            if let Err(error) = outcome.post_response {
                let cancelled = matches!(error, Error::Cancelled);
                attempt.status = if cancelled {
                    RunRequestStatus::Cancelled
                } else {
                    RunRequestStatus::Error
                };
                attempt.error = Some(error.to_string());
                attempt.retryable = false;
            }
            attempt
        }
    }
}

fn safe_method(method: Option<&str>) -> bool {
    matches!(method, Some("GET" | "HEAD" | "OPTIONS" | "TRACE"))
}

async fn execute_task(
    shared: Arc<SharedRun>,
    task: TaskInfo,
    cancel: CancellationToken,
) -> RunRequestResult {
    let started = Instant::now();
    let mut result = RunRequestResult::new(&task);
    if cancel.is_cancelled() {
        result.apply(AttemptOutcome::cancelled());
        result.elapsed_ms = elapsed_ms(started);
        return result;
    }
    tokio::task::consume_budget().await;
    let context = shared.context_for(task.iteration, task.environment.as_deref());
    let environment = task.environment.as_deref();
    let approved_origins =
        environment.and_then(|name| shared.origin_policy.approved_origins.get(name));
    let loaded = match &shared.bundle {
        Some(bundle) => bundle.load(Path::new(&task.path), environment),
        None => load_request(&shared.root, &task.path, environment).await,
    };
    let loaded = match loaded {
        Ok(loaded) => loaded,
        Err(error) => {
            let cancelled = matches!(error, Error::Cancelled);
            result.status = if cancelled {
                RunRequestStatus::Cancelled
            } else {
                RunRequestStatus::Error
            };
            result.error = Some(error.to_string());
            result.elapsed_ms = elapsed_ms(started);
            return result;
        }
    };
    // Filesystem requests are loaded lazily to keep the plan bounded. Never
    // execute a replacement document, including defaults or an environment.
    if let Some(expected) = shared.source_revisions.get(task.source_index)
        && request_revision(&loaded) != *expected
    {
        result.status = RunRequestStatus::Error;
        result.error = Some("Saved files changed. Review the collection again.".into());
        result.elapsed_ms = elapsed_ms(started);
        return result;
    }
    result.name = loaded.request.value()["info"]["name"]
        .as_str()
        .map(str::to_owned);
    result.method = loaded.request.value()["http"]["method"]
        .as_str()
        .map(str::to_owned);
    let retryable_method = shared.retry_mutations || safe_method(result.method.as_deref());
    for attempt_number in 1..=shared.retries + 1 {
        tokio::task::consume_budget().await;
        if cancel.is_cancelled() {
            result.status = RunRequestStatus::Cancelled;
            result.error = Some(Error::Cancelled.to_string());
            break;
        }
        result.attempts = attempt_number;
        let attempt = execute_attempt(
            &loaded,
            &context,
            shared.allow_scripts,
            approved_origins,
            &cancel,
        )
        .await;
        let retry = attempt.retryable && retryable_method && attempt_number <= shared.retries;
        result.apply(attempt);
        if !retry {
            break;
        }
        // Keep the completed attempt until the next one actually starts.
        if shared.retry_delay_ms > 0 {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {}
                _ = tokio::time::sleep(Duration::from_millis(shared.retry_delay_ms)) => {}
            }
        }
    }
    result.elapsed_ms = elapsed_ms(started);
    result
}

async fn run_sequential(
    grid: &TaskGrid,
    planned: usize,
    shared: Arc<SharedRun>,
    delay: Duration,
    fail_fast: bool,
    cancel: &CancellationToken,
    observer: &mut ProgressObserver<'_>,
) -> (Vec<(usize, RunRequestResult)>, bool) {
    let mut collected = Vec::new();
    let mut cancelled = false;
    let mut index = 0usize;
    while index < planned {
        if cancel.is_cancelled() {
            cancelled = true;
            break;
        }
        if index > 0 && !delay.is_zero() {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => {
                    cancelled = true;
                    break;
                }
                _ = tokio::time::sleep(delay) => {}
            }
        }
        if cancel.is_cancelled() {
            cancelled = true;
            break;
        }
        let task = grid.task(index);
        observer.start();
        let result = execute_task(shared.clone(), task, cancel.clone()).await;
        let stop = result.stops_dispatch(fail_fast);
        if result.status == RunRequestStatus::Cancelled {
            cancelled = true;
        }
        observer.finish(&result);
        collected.push((index, result));
        index += 1;
        if stop {
            break;
        }
    }
    (collected, cancelled)
}

async fn run_parallel<F>(
    grid: &TaskGrid,
    planned: usize,
    options: &RunOptions,
    cancel: &CancellationToken,
    observer: &mut ProgressObserver<'_>,
    execute: impl Fn(TaskInfo) -> F,
) -> (Vec<(usize, RunRequestResult)>, bool)
where
    F: Future<Output = RunRequestResult> + Send + 'static,
{
    let mut collected = Vec::new();
    let mut tasks = JoinSet::new();
    // A failed join has no return value. Keep its plan position until it is collected.
    let mut positions = HashMap::new();
    let mut next = 0;
    let mut stopped = false;
    let mut cancelled = false;
    let delay = Duration::from_millis(options.delay_ms);
    let mut deadline = None;
    while !tasks.is_empty() || (!stopped && next < planned) {
        let ready = !stopped && next < planned && tasks.len() < options.concurrency;
        tokio::select! {
            biased;
            _ = cancel.cancelled(), if !cancelled => {
                stopped = true;
                cancelled = true;
            }
            Some(done) = tasks.join_next_with_id(), if !tasks.is_empty() => {
                let id = match &done {
                    Ok((id, _)) => *id,
                    Err(error) => error.id(),
                };
                let index = positions.remove(&id).expect("every spawned task has a plan position");
                let result = match done {
                    Ok((_, result)) => result,
                    Err(_) => {
                        let mut row = RunRequestResult::new(&grid.task(index));
                        row.status = RunRequestStatus::Error;
                        row.error = Some("Collection task failed unexpectedly".into());
                        row
                    }
                };
                observer.finish(&result);
                stopped |= result.stops_dispatch(options.fail_fast);
                collected.push((index, result));
            }
            _ = async {
                if let Some(at) = deadline {
                    tokio::time::sleep_until(at).await;
                }
            }, if ready => {
                let handle = tasks.spawn(execute(grid.task(next)));
                positions.insert(handle.id(), next);
                next += 1;
                observer.start();
                if !delay.is_zero() {
                    deadline = Some(tokio::time::Instant::now() + delay);
                }
            }
        }
    }
    (collected, cancelled)
}

struct PreparedRun {
    dataset_revision: Option<[u8; 32]>,
    root: PathBuf,
    folder: Option<String>,
    grid: TaskGrid,
    planned: usize,
    bundle: Option<Arc<RunBundle>>,
    dataset: Option<Dataset>,
    source_revisions: Vec<[u8; 32]>,
}

async fn prepare_run(
    root: &Path,
    environment: Option<&str>,
    options: &RunOptions,
) -> Result<PreparedRun> {
    validate_options(root, options)?;
    let (index, bundle) = index_with_bundle(root).await?;
    let plan = select_requests(index, options.folder.as_deref())?;
    let bundle = bundle.map(RunBundle::new).transpose()?.map(Arc::new);
    let environments = resolve_environments(&plan.root, environment, options)?;
    for name in environments.iter().flatten() {
        match &bundle {
            Some(bundle) => bundle.validate_environment(name)?,
            None => {
                load_environment(&plan.root, name).await?;
            }
        }
    }
    let (dataset, dataset_revision) = match &options.dataset {
        Some(path) => {
            let (rows, revision) = load_dataset(path).await?;
            (Some(rows), Some(revision))
        }
        None => (None, None),
    };
    let iterations = dataset.as_ref().map_or(options.iterations, Dataset::len);
    let grid = TaskGrid {
        requests: plan.requests,
        environments,
        iterations,
    };
    let planned = grid.total().ok_or_else(|| {
        Error::config(
            &plan.root,
            "plan",
            "The planned execution count is too large",
        )
    })?;
    Ok(PreparedRun {
        dataset_revision,
        source_revisions: Vec::new(),
        root: plan.root,
        folder: plan.folder,
        grid,
        planned,
        bundle,
        dataset,
    })
}

// Length framing keeps adjacent documents and context values unambiguous.
// Digests are private session state, never part of the IPC preview.
fn hash_part(hash: &mut Sha256, bytes: &[u8]) {
    hash.update(bytes.len().to_le_bytes());
    hash.update(bytes);
}

fn request_revision(loaded: &LoadedRequest) -> [u8; 32] {
    let mut hash = Sha256::new();
    for doc in std::iter::once(&loaded.request)
        .chain(&loaded.defaults)
        .chain(&loaded.environment)
    {
        hash_part(&mut hash, doc.path().as_os_str().as_encoded_bytes());
        hash_part(&mut hash, doc.original().as_bytes());
    }
    hash.finalize().into()
}

/// A small, opaque record of the inputs reviewed before dispatch.
#[derive(Clone, PartialEq, Eq)]
pub struct RunRevision {
    root: PathBuf,
    options: RunOptions,
    protected: BTreeSet<String>,
    digest: [u8; 32],
    environments: Vec<Option<String>>,
    iterations: usize,
    planned: usize,
}

impl RunRevision {
    /// Cancellation during revalidation has no started tasks.
    pub fn cancelled_result(&self) -> RunResult {
        finish_run(
            TaskGrid {
                requests: Vec::new(),
                environments: self.environments.clone(),
                iterations: self.iterations,
            },
            &self.options,
            self.planned,
            vec![],
            true,
        )
    }
}

/// A validated grid, dataset and bundled snapshot. Consumed once on dispatch.
pub struct CheckedRun {
    prepared: PreparedRun,
    preview: RunPlanPreview,
    revision: RunRevision,
    context: ExecutionContext,
    environment_contexts: BTreeMap<String, ExecutionContext>,
}

impl CheckedRun {
    pub fn into_review(self) -> (RunPlanPreview, RunRevision) {
        (self.preview, self.revision)
    }

    pub fn matches(&self, reviewed: &RunRevision) -> bool {
        &self.revision == reviewed
    }

    pub async fn execute(
        self,
        policy: RunOriginPolicy,
        cancel: &CancellationToken,
        on_progress: impl FnMut(RunProgress) + Send,
    ) -> Result<RunResult> {
        for (name, origins) in &self.preview.origins {
            let approved = policy.approved_origins.get(name);
            if origins.is_empty()
                || approved.is_none_or(|set| origins.iter().any(|origin| !set.contains(origin)))
            {
                return Err(Error::config(
                    &self.prepared.root,
                    "environments",
                    "Approve every protected destination before starting the run.",
                ));
            }
        }
        let execution = RunExecution {
            environment_contexts: self.environment_contexts,
            origin_policy: policy,
        };
        execute_prepared(
            self.prepared,
            &self.context,
            &self.revision.options,
            cancel,
            &execution,
            on_progress,
        )
        .await
    }
}

/// Resolve the plan without running hooks or sending traffic.
pub async fn preview_collection_run(
    root: impl AsRef<Path>,
    environment: Option<&str>,
    context: &ExecutionContext,
    options: &RunOptions,
    environment_contexts: &BTreeMap<String, ExecutionContext>,
    protected_environments: &BTreeSet<String>,
) -> Result<RunPlanPreview> {
    Ok(prepare_checked_run(
        root,
        environment,
        context,
        options,
        environment_contexts,
        protected_environments,
        usize::MAX,
    )
    .await?
    .preview)
}

/// Check the task budget before expanding rows or resolving destinations.
pub async fn prepare_checked_run(
    root: impl AsRef<Path>,
    environment: Option<&str>,
    context: &ExecutionContext,
    options: &RunOptions,
    environment_contexts: &BTreeMap<String, ExecutionContext>,
    protected_environments: &BTreeSet<String>,
    max_tasks: usize,
) -> Result<CheckedRun> {
    let mut prepared = prepare_run(root.as_ref(), environment, options).await?;
    if prepared.planned > max_tasks {
        return Err(Error::config(
            &prepared.root,
            "plan",
            "The run plans too many tasks. Reduce requests, iterations, or environments.",
        ));
    }
    let selected = prepared
        .grid
        .environments
        .iter()
        .flatten()
        .cloned()
        .collect::<BTreeSet<_>>();
    for name in protected_environments {
        if name.is_empty() || !selected.contains(name) {
            return Err(Error::config(
                &prepared.root,
                "environments",
                "Protected environments must be selected",
            ));
        }
    }
    let mut origins: BTreeMap<String, BTreeSet<String>> = protected_environments
        .iter()
        .map(|name| (name.clone(), BTreeSet::new()))
        .collect();
    let mut digest = Sha256::new();
    if let Some(revision) = prepared.dataset_revision {
        digest.update(revision);
    }
    for environment in &prepared.grid.environments {
        let name = environment.as_deref();
        let base = name
            .and_then(|n| environment_contexts.get(n))
            .unwrap_or(context);
        hash_part(&mut digest, name.unwrap_or_default().as_bytes());
        for values in [&base.overrides, &base.secrets] {
            digest.update(values.len().to_le_bytes());
            for (key, value) in values {
                hash_part(&mut digest, key.as_bytes());
                hash_part(&mut digest, value.as_bytes());
            }
        }
        for path in &prepared.grid.requests {
            let loaded = match &prepared.bundle {
                Some(bundle) => bundle.load(Path::new(path), name)?,
                None => load_request(&prepared.root, path, name).await?,
            };
            hash_part(&mut digest, path.as_bytes());
            let revision = request_revision(&loaded);
            digest.update(revision);
            if prepared.bundle.is_none() {
                prepared.source_revisions.push(revision);
            }
            let may_set_variables = options.allow_scripts
                && loaded
                    .defaults
                    .iter()
                    .map(|doc| &doc.value()["request"]["scripts"])
                    .chain(std::iter::once(
                        &loaded.request.value()["runtime"]["scripts"],
                    ))
                    .flat_map(|scripts| scripts.as_array().into_iter().flatten())
                    .any(|script| script["type"] == "before-request");
            // Identical iterations need only one static check without a dataset.
            for iteration in 0..prepared.dataset.as_ref().map_or(1, Dataset::len) {
                tokio::task::consume_budget().await;
                let mut execution = base.clone();
                if let Some(dataset) = &prepared.dataset {
                    dataset.apply(iteration, &mut execution.overrides);
                }
                let resolution = crate::http::resolve_request(&loaded, &execution)?;
                if let Some(destinations) = name.and_then(|n| origins.get_mut(n)) {
                    let origin = resolution.origin.ok_or_else(|| {
                        Error::config(
                            &prepared.root,
                            "http.url",
                            "The protected destination could not be resolved for every request",
                        )
                    })?;
                    destinations.insert(origin);
                }
                // Before-request hooks may supply public values, never secrets.
                if let Some(missing) = resolution
                    .variables
                    .into_iter()
                    .find(|v| v.missing && (!may_set_variables || v.secret || v.sensitive))
                {
                    return Err(Error::MissingVariable {
                        name: missing.name,
                        field: format!("{} (environment: {})", path, name.unwrap_or("none")),
                    });
                }
            }
        }
    }
    let environments = prepared
        .grid
        .environments
        .iter()
        .flatten()
        .cloned()
        .collect();
    let origins = origins
        .into_iter()
        .map(|(name, values)| (name, values.into_iter().collect()))
        .collect();
    let preview = RunPlanPreview {
        folder: prepared.folder.clone(),
        requests: prepared.grid.requests.clone(),
        iterations: prepared.grid.iterations,
        environments,
        planned: prepared.planned,
        origins,
    };
    let revision = RunRevision {
        root: prepared.root.clone(),
        options: options.clone(),
        protected: protected_environments.clone(),
        digest: digest.finalize().into(),
        environments: prepared.grid.environments.clone(),
        iterations: prepared.grid.iterations,
        planned: prepared.planned,
    };
    Ok(CheckedRun {
        prepared,
        preview,
        revision,
        context: context.clone(),
        environment_contexts: environment_contexts.clone(),
    })
}

/// Execute a collection or folder with per-environment contexts, origin
/// restrictions and bounded progress callbacks.
///
/// Environments present in `origin_policy.approved_origins` may only send to
/// one of their allowed origins, checked after before-request hooks and before
/// any HTTP traffic. Named environments use their matching context from
/// `environment_contexts` (falling back to `context`); dataset rows still
/// override that task's isolated context. Progress callbacks receive only
/// counters, never names, values or secrets.
pub async fn run_collection_with_progress<F>(
    root: impl AsRef<Path>,
    environment: Option<&str>,
    context: &ExecutionContext,
    options: &RunOptions,
    cancel: &CancellationToken,
    execution: &RunExecution,
    on_progress: F,
) -> Result<RunResult>
where
    F: FnMut(RunProgress) + Send,
{
    let prepared = prepare_run(root.as_ref(), environment, options).await?;
    execute_prepared(prepared, context, options, cancel, execution, on_progress).await
}

async fn execute_prepared(
    prepared: PreparedRun,
    context: &ExecutionContext,
    options: &RunOptions,
    cancel: &CancellationToken,
    execution: &RunExecution,
    mut on_progress: impl FnMut(RunProgress) + Send,
) -> Result<RunResult> {
    let shared = Arc::new(SharedRun {
        source_revisions: prepared.source_revisions,
        root: prepared.root.clone(),
        bundle: prepared.bundle,
        context: context.clone(),
        environment_contexts: execution.environment_contexts.clone(),
        origin_policy: execution.origin_policy.clone(),
        dataset: prepared.dataset,
        allow_scripts: options.allow_scripts,
        retries: options.retries,
        retry_delay_ms: options.retry_delay_ms,
        retry_mutations: options.retry_mutations,
    });
    let delay = Duration::from_millis(options.delay_ms);
    let mut observer = ProgressObserver::new(prepared.planned, &mut on_progress);
    let (collected, dispatch_cancelled) = if options.concurrency == 1 {
        run_sequential(
            &prepared.grid,
            prepared.planned,
            shared,
            delay,
            options.fail_fast,
            cancel,
            &mut observer,
        )
        .await
    } else {
        run_parallel(
            &prepared.grid,
            prepared.planned,
            options,
            cancel,
            &mut observer,
            |task| execute_task(shared.clone(), task, cancel.clone()),
        )
        .await
    };
    observer.emit();
    Ok(finish_run(
        prepared.grid,
        options,
        prepared.planned,
        collected,
        dispatch_cancelled,
    ))
}

/// Execute a collection or folder with the shared HTTP engine.
///
/// With the default options this preserves the NP-024 sequential behavior.
/// Datasets replace `iterations`; `options.environments` defines an environment
/// matrix; concurrency and retries are opt-in and bounded. Cancellation returns
/// a `RunResult` with `RunStatus::Cancelled` rather than an error so completed
/// and cancelled executions remain visible.
pub async fn run_collection(
    root: impl AsRef<Path>,
    environment: Option<&str>,
    context: &ExecutionContext,
    options: &RunOptions,
    cancel: &CancellationToken,
) -> Result<RunResult> {
    run_collection_with_progress(
        root,
        environment,
        context,
        options,
        cancel,
        &RunExecution::default(),
        |_| {},
    )
    .await
}

fn finish_run(
    grid: TaskGrid,
    options: &RunOptions,
    planned: usize,
    mut collected: Vec<(usize, RunRequestResult)>,
    dispatch_cancelled: bool,
) -> RunResult {
    collected.sort_unstable_by_key(|(index, _)| *index);
    let cancelled = dispatch_cancelled
        || collected
            .iter()
            .any(|(_, result)| result.status == RunRequestStatus::Cancelled);
    let results = collected
        .into_iter()
        .map(|(_, result)| result)
        .collect::<Vec<_>>();
    let executed = results.len();
    let passed = results
        .iter()
        .filter(|result| result.status == RunRequestStatus::Passed)
        .count();
    let failed = results
        .iter()
        .filter(|result| result.status == RunRequestStatus::Failed)
        .count();
    let errors = results
        .iter()
        .filter(|result| result.status == RunRequestStatus::Error)
        .count();
    let status = if cancelled {
        RunStatus::Cancelled
    } else if passed != planned || failed + errors > 0 {
        RunStatus::Failed
    } else {
        RunStatus::Passed
    };
    RunResult {
        status,
        iterations: grid.iterations,
        delay_ms: options.delay_ms,
        fail_fast: options.fail_fast,
        concurrency: options.concurrency,
        retries: options.retries,
        retry_delay_ms: options.retry_delay_ms,
        environments: grid.environments.into_iter().flatten().collect(),
        planned,
        executed,
        passed,
        failed,
        errors,
        results,
    }
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn failed_join_is_an_ordered_redacted_error_and_honors_fail_fast() {
        for fail_fast in [true, false] {
            let grid = TaskGrid {
                requests: vec!["one.yml".into(), "two.yml".into(), "three.yml".into()],
                environments: vec![Some("qa".into())],
                iterations: 1,
            };
            let options = RunOptions {
                concurrency: 2,
                fail_fast,
                ..Default::default()
            };
            let planned = grid.total().unwrap();
            let mut no_progress = |_| {};
            let mut observer = ProgressObserver::new(planned, &mut no_progress);
            let (rows, cancelled) = run_parallel(
                &grid,
                planned,
                &options,
                &CancellationToken::new(),
                &mut observer,
                |task| async move {
                    if task.path == "two.yml" {
                        panic!("private panic payload");
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    RunRequestResult::new(&task)
                },
            )
            .await;
            let result = finish_run(grid, &options, planned, rows, cancelled);
            assert_eq!(result.status, RunStatus::Failed);
            assert_eq!(result.errors, 1);
            assert_eq!(result.executed, if fail_fast { 2 } else { 3 });
            assert_eq!(result.passed, result.executed - 1);
            let row = &result.results[1];
            assert_eq!(row.path, "two.yml");
            assert_eq!(row.iteration, 1);
            assert_eq!(row.environment.as_deref(), Some("qa"));
            assert_eq!(row.status, RunRequestStatus::Error);
            assert!(
                !serde_json::to_string(&result)
                    .unwrap()
                    .contains("private panic payload")
            );
        }
    }
}
