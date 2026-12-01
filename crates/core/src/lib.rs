//! Shared, headless OpenCollection execution engine.
#![doc = include_str!("../README.md")]

mod collection;
mod curl_import;
mod environment;
mod error;
mod history;
mod http;
mod postman_import;
mod storage;
mod workspace;

pub use collection::{
    DefaultsDocument, Document, DocumentKind, LoadedRequest, load_defaults, load_environment,
    load_request, read_within,
};
pub use curl_import::{CurlImport, CurlImportError, preview_curl_import};
pub use environment::{ExecutionContext, VariableOrigin, VariablePreview, inherited_variables};
pub use error::{Error, NetworkError, Result};
pub use history::{History, HistoryEntry};
pub use http::{HttpResponse, PreparedRequest, ResponseHeader, execute, prepare};
pub use postman_import::{
    ImportError as PostmanImportError, PostmanPlan, PostmanPreview, preview_postman_import,
};
pub use storage::{
    FieldEdit, create_collection, create_environment, create_folder, create_folder_defaults,
    create_request, create_request_from_draft, create_request_with_edits, delete_request,
    duplicate_request, rename_folder, rename_request, save_document,
};
pub use tokio_util::sync::CancellationToken;
pub use workspace::{CollectionIndex, RequestInfo, collection_index};
