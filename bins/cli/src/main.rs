use base64::Engine;
use clap::{Parser, Subcommand};
use nimblepost_cli::{mcp, parse_variable};
use nimblepost_core::{
    CancellationToken, Document, Error, ExecutionContext, LoadedRequest, load_request, run_request,
};
use std::{collections::BTreeMap, path::PathBuf, process::ExitCode};

#[derive(Parser)]
#[command(
    name = "nimblepost",
    version,
    about = "Execute local OpenCollection HTTP requests"
)]
struct Args {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Serve NimblePost tools to a local MCP client over standard input/output.
    Mcp(mcp::Options),
    /// Execute one YAML request using the shared Rust core.
    Run {
        request: PathBuf,
        #[arg(short, long)]
        collection: Option<PathBuf>,
        #[arg(short, long, requires = "collection")]
        env: Option<String>,
        #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_variable)]
        variables: Vec<(String, String)>,
        /// Supply a declared secret from one explicitly named process variable.
        #[arg(long = "secret-env", value_name = "NAME=ENV_VAR", value_parser = parse_variable)]
        secret_environment: Vec<(String, String)>,
        /// Allow this request's inline JavaScript hooks for this execution.
        #[arg(long)]
        allow_scripts: bool,
    },
}

#[tokio::main]
async fn main() -> ExitCode {
    let command = Args::parse().command;
    if let Command::Mcp(options) = command {
        return match mcp::serve(options).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    match run(command).await {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(3),
        Err(error @ Error::Cancelled) => {
            eprintln!("{error}");
            ExitCode::from(130)
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}

async fn run(command: Command) -> nimblepost_core::Result<bool> {
    let Command::Run {
        request,
        collection,
        env,
        variables,
        secret_environment,
        allow_scripts,
    } = command
    else {
        unreachable!()
    };
    let mut overrides = BTreeMap::new();
    for (name, value) in variables {
        if overrides.insert(name, value).is_some() {
            return Err(Error::Config {
                path: request,
                field: "--var".into(),
                message: "Duplicate variable",
            });
        }
    }
    let mut secrets = BTreeMap::new();
    for (name, variable) in secret_environment {
        let value = std::env::var(variable).map_err(|_| Error::Config {
            path: request.clone(),
            field: "--secret-env".into(),
            message: "The specified environment variable is missing or is not valid Unicode",
        })?;
        if secrets.insert(name, value).is_some() {
            return Err(Error::Config {
                path: request.clone(),
                field: "--secret-env".into(),
                message: "Duplicate secret",
            });
        }
    }
    let context = ExecutionContext { overrides, secrets };
    let cancel = CancellationToken::new();
    let result = tokio::select! {
        result = async {
            let loaded = if let Some(root) = collection { load_request(root, &request, env.as_deref()).await? }
                else { LoadedRequest::standalone(Document::read(&request).await?)? };
            run_request(&loaded, &context, allow_scripts, &cancel).await
        } => result,
        _ = tokio::signal::ctrl_c() => { cancel.cancel(); Err(Error::Cancelled) }
    }?;
    let body_text = std::str::from_utf8(&result.body).ok();
    let mut output = serde_json::json!({
        "status": result.status,
        "headers": result.headers.iter().map(|header| serde_json::json!({
            "name": header.name, "value": String::from_utf8_lossy(&header.value),
            "valueBase64": base64::engine::general_purpose::STANDARD.encode(&header.value)
        })).collect::<Vec<_>>(),
        "body": body_text.map(str::to_owned).unwrap_or_else(|| base64::engine::general_purpose::STANDARD.encode(&result.body)),
        "bodyEncoding": if body_text.is_some() { "utf8" } else { "base64" },
        "bodyBytes": result.body.len()
    });
    let passed = result
        .assertions
        .iter()
        .all(|check| check.status == "passed");
    if !result.assertions.is_empty() {
        output["assertions"] = serde_json::json!(result.assertions);
    }
    println!(
        "{}",
        serde_json::to_string_pretty(&output).expect("JSON values serialize")
    );
    Ok(passed)
}
