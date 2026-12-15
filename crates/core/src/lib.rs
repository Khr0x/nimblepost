//! Shared, headless OpenCollection execution engine.
#![doc = include_str!("../README.md")]

mod agent_edits;
pub use agent_edits::{AgentEdit, apply_agent_edits};
mod assertions;
mod bundled;
mod collection;
mod collection_base;
mod collection_import;
mod credentials;
mod curl_import;
mod dataset;
mod environment;
mod error;
mod history;
mod http;
mod json;
mod report;
mod response_body;
mod runner;
mod scripts;
mod storage;
mod workspace;
pub mod workspaces;
pub use credentials::credential_key;

pub use assertions::AssertionResult;
pub use bundled::BundledEnvironmentRevision;
pub use collection::{
    DefaultsDocument, Document, DocumentKind, LoadedRequest, VariableUsage, VariableUsages,
    environment_variable_usage, load_defaults, load_environment, load_request,
    read_collection_request, read_within, visit_collection_requests,
};
pub use collection_base::CollectionBase;
pub use collection_import::{
    CollectionImportPlan as PostmanPlan, CollectionImportPreview as PostmanPreview,
    ImportError as PostmanImportError,
};
pub use collection_import::{
    CollectionImportPlan, CollectionImportPreview, ImportError as CollectionImportError,
    OpenApiCatalog, OpenApiSource, preview_postman_import,
};
pub use curl_import::{CurlImport, CurlImportError, preview_curl_import};
pub use environment::{ExecutionContext, VariableOrigin, VariablePreview, inherited_variables};
pub use error::{Error, NetworkError, Result};
pub use history::{DEFAULT_HISTORY_LIMIT, History, HistoryEntry, MAX_HISTORY_LIMIT};
pub use http::{
    HttpResponse, PreparedRequest, RequestResolution, ResponseHeader, execute, prepare,
    resolve_request,
};
pub use report::{
    ReportFormat, render_html_report, render_json_report, render_junit_report, render_report,
};
pub use response_body::ResponseBody;
pub use runner::{
    CheckedRun, MAX_RUN_CONCURRENCY, MAX_RUN_DELAY_MS, MAX_RUN_ENVIRONMENTS, MAX_RUN_ITERATIONS,
    MAX_RUN_RETRIES, RunExecution, RunOptions, RunOriginPolicy, RunPlan, RunPlanPreview,
    RunProgress, RunRequestResult, RunRequestStatus, RunResult, RunRevision, RunStatus,
    plan_collection_run, prepare_checked_run, preview_collection_run, run_collection,
    run_collection_with_progress,
};
pub use scripts::{
    run_request, run_request_with_history, run_request_with_origin,
    run_request_with_reclaimable_body,
};
pub use storage::{
    FieldEdit, MAX_DRAFT_EDITS, create_collection, create_environment,
    create_environment_from_keys, create_folder, create_folder_defaults, create_request,
    create_request_from_draft, create_request_from_draft_with_edits, create_request_with_edits,
    delete_environment, delete_environment_with_revision, delete_request, duplicate_environment,
    duplicate_request, export_environment, import_environment, rename_folder, rename_request,
    save_document, suggested_request_filename, write_environment,
};
pub use tokio_util::sync::CancellationToken;
pub use workspace::skip_folder_entry as is_hidden_collection_entry;
pub use workspace::{CollectionIndex, RequestInfo, collection_index};
