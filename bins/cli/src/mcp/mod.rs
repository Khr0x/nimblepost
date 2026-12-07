mod catalog;
mod documents;
mod navigation;
mod runs;

use clap::Parser;
use nimblepost_core::{ExecutionContext, workspaces::Store};
use rmcp::{RoleServer, ServerHandler, ServiceExt, model::*, service::RequestContext};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::Mutex;

type Failure = Box<dyn std::error::Error + Send + Sync>;
type Result<T> = std::result::Result<T, Failure>;

#[derive(Parser)]
pub struct Options {
    /// Desktop application data directory (defaults to the platform profile).
    #[arg(long)]
    profile: Option<PathBuf>,
    /// Directory allowed for attaching or creating collections. Repeat for multiple roots.
    #[arg(long = "root")]
    roots: Vec<PathBuf>,
    /// Allow persisted edits to writable collections and the workspace registry.
    #[arg(long)]
    write: bool,
    /// HTTP(S) origin approved for execution. Repeat to allow multiple origins.
    #[arg(long = "allow-origin")]
    origins: Vec<String>,
    /// Allow requests to any resolved HTTP(S) origin for this connection.
    #[arg(long, conflicts_with = "origins")]
    allow_any_origin: bool,
    /// Enable explicit per-run JavaScript opt-in.
    #[arg(long)]
    allow_scripts: bool,
    /// Allow the client to read response bodies for this connection.
    #[arg(long)]
    share_responses: bool,
    /// Named process variable supplying a declared runtime secret.
    #[arg(long="secret-env",value_parser=crate::parse_variable)]
    secrets: Vec<(String, String)>,
}

struct Session {
    profile: PathBuf,
    options: Options,
    workspace: u32,
    collection: Option<PathBuf>,
    environment: Option<String>,
    context: Arc<ExecutionContext>,
    sequence: u64,
    drafts: BTreeMap<u64, documents::Draft>,
    runs: BTreeMap<u64, runs::Run>,
}
struct Server {
    session: Mutex<Session>,
    catalog: BTreeMap<&'static str, catalog::Definition>,
}
fn string<'a>(args: &'a Value, key: &str) -> Result<&'a str> {
    args[key]
        .as_str()
        .ok_or_else(|| format!("Missing {key}").into())
}
fn number(args: &Value, key: &str) -> Result<u64> {
    args[key]
        .as_u64()
        .ok_or_else(|| format!("Invalid {key}").into())
}
fn optional<'a>(args: &'a Value, key: &str) -> &'a str {
    args[key].as_str().unwrap_or_default()
}
fn page(args: &Value, rows: Vec<Value>) -> Value {
    let total = rows.len();
    let offset = args["offset"].as_u64().unwrap_or(0) as usize;
    let limit = args["limit"].as_u64().unwrap_or(50) as usize;
    json!({"total":total,"items":rows.into_iter().skip(offset).take(limit).collect::<Vec<_>>()})
}
impl Session {
    fn next(&mut self) -> u64 {
        self.sequence += 1;
        self.sequence
    }
    fn store(&self) -> Result<Store> {
        Ok(Store::open(self.profile.join("workspaces.json"))?)
    }
    fn selected(&self, write: bool) -> Result<PathBuf> {
        let root = self
            .collection
            .as_ref()
            .ok_or("Select a collection first")?;
        let store = self.store()?;
        let reference = store
            .registry
            .workspaces
            .iter()
            .find(|w| w.id == self.workspace)
            .and_then(|w| w.collections.iter().find(|c| &c.root == root))
            .ok_or("Collection is no longer registered")?;
        if write && (!self.options.write || reference.read_only) {
            return Err("Collection is read-only".into());
        }
        if root.canonicalize()? != *root {
            return Err("Collection location changed".into());
        }
        Ok(root.clone())
    }
    fn context_view(&self) -> Value {
        json!({"workspace_id":self.workspace,"collection_id":self.collection,"environment":self.environment,
        "permissions":{"write":self.options.write,"origins":self.options.origins,"any_origin":self.options.allow_any_origin,"share_responses":self.options.share_responses,"scripts":self.options.allow_scripts}})
    }
    async fn dispatch(&mut self, name: &str, args: &Value) -> Result<Value> {
        match name {
            "get_context" => Ok(self.context_view()),
            "get_run"
            | "cancel_run"
            | "get_response_headers"
            | "get_response_body"
            | "get_test_results"
            | "list_history"
            | "run_request"
            | "preview_request"
            | "compare_environments" => self.execution(name, args).await,
            "get_request"
            | "create_request"
            | "edit_request"
            | "update_request"
            | "get_request_diff"
            | "save_request"
            | "discard_draft"
            | "duplicate_request"
            | "rename_request"
            | "delete_request"
            | "open_in_desktop"
            | "get_defaults"
            | "update_defaults"
            | "get_environment"
            | "create_environment"
            | "duplicate_environment"
            | "update_environment"
            | "delete_environment" => self.document_tool(name, args).await,
            _ => self.navigation(name, args).await,
        }
    }
}
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("nimblepost", env!("CARGO_PKG_VERSION")))
    }
    async fn list_tools(
        &self,
        _: Option<PaginatedRequestParams>,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<ListToolsResult, rmcp::ErrorData> {
        Ok(ListToolsResult::with_all_items(
            self.catalog.values().map(|d| d.tool.clone()).collect(),
        ))
    }
    async fn call_tool(
        &self,
        req: CallToolRequestParams,
        _: RequestContext<RoleServer>,
    ) -> std::result::Result<CallToolResponse, rmcp::ErrorData> {
        let def = self
            .catalog
            .get(req.name.as_ref())
            .ok_or_else(|| rmcp::ErrorData::invalid_params("Unknown tool", None))?;
        let args = Value::Object(req.arguments.unwrap_or_default());
        if !def.validator.is_valid(&args) {
            return Err(rmcp::ErrorData::invalid_params(
                "Arguments do not match the tool schema",
                None,
            ));
        }
        let mut session = self.session.lock().await;
        let result = if def.writes && !session.options.write {
            Err("Start this connection with --write to allow persistent changes".into())
        } else {
            session.dispatch(&req.name, &args).await
        };
        Ok(match result {
            Ok(v) => CallToolResult::structured(v),
            Err(e) => CallToolResult::error(vec![ContentBlock::text(e.to_string())]),
        }
        .into())
    }
}
pub async fn serve(mut options: Options) -> Result<()> {
    let profile = options
        .profile
        .take()
        .or_else(|| dirs::data_dir().map(|p| p.join("dev.nimblepost.desktop")))
        .ok_or("Cannot locate Desktop profile")?;
    for root in &mut options.roots {
        *root = root.canonicalize()?;
        if !root.is_dir() {
            return Err("Root must be a directory".into());
        }
    }
    for origin in &mut options.origins {
        let u = url::Url::parse(origin)?;
        if !matches!(u.scheme(), "http" | "https")
            || u.path() != "/"
            || u.query().is_some()
            || u.fragment().is_some()
            || !u.username().is_empty()
            || u.password().is_some()
        {
            return Err("Expected an HTTP(S) origin without credentials, path or query".into());
        }
        *origin = u.origin().ascii_serialization();
    }
    let mut context = ExecutionContext::default();
    for (name, variable) in options.secrets.drain(..) {
        context.secrets.insert(
            name,
            std::env::var(variable).map_err(|_| "Missing configured secret variable")?,
        );
    }
    let store = Store::open(profile.join("workspaces.json"))?;
    let workspace = store.registry.active();
    let session = Session {
        profile,
        options,
        workspace: workspace.id,
        collection: workspace.active_collection.clone(),
        environment: None,
        context: Arc::new(context),
        sequence: 0,
        drafts: BTreeMap::new(),
        runs: BTreeMap::new(),
    };
    let service = Server {
        session: Mutex::new(session),
        catalog: catalog::catalog(),
    }
    .serve(rmcp::transport::stdio())
    .await?;
    service.waiting().await?;
    Ok(())
}
