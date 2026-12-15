use base64::Engine;
use clap::{Parser, Subcommand};
use nimblepost_cli::{
    ReportPlan, ReportTarget, mcp, parse_concurrency, parse_delay, parse_iterations, parse_report,
    parse_retries, parse_variable,
};
use nimblepost_core::{
    CancellationToken, Document, Error, ExecutionContext, LoadedRequest, RunOptions, RunStatus,
    load_request, run_collection, run_request,
};
use std::{
    collections::BTreeMap,
    io::{self, BufWriter, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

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
    /// Execute a collection or folder using the shared Rust core.
    RunCollection {
        collection: PathBuf,
        /// Run only requests inside this relative collection folder.
        #[arg(long)]
        folder: Option<String>,
        /// Environment to run; repeat to execute a matrix in order.
        #[arg(short, long = "env")]
        env: Vec<String>,
        #[arg(long = "var", value_name = "NAME=VALUE", value_parser = parse_variable)]
        variables: Vec<(String, String)>,
        /// Supply a declared secret from one explicitly named process variable.
        #[arg(long = "secret-env", value_name = "NAME=ENV_VAR", value_parser = parse_variable)]
        secret_environment: Vec<(String, String)>,
        /// Allow request inline JavaScript hooks and tests for this run.
        #[arg(long)]
        allow_scripts: bool,
        /// Number of times to execute the selection. Conflicts with --data.
        #[arg(
            long,
            default_value_t = 1,
            value_parser = parse_iterations,
            conflicts_with = "data"
        )]
        iterations: usize,
        /// Pause in milliseconds between consecutive request executions.
        #[arg(long, default_value_t = 0, value_parser = parse_delay)]
        delay: u64,
        /// Stop after the first failed check or request error.
        #[arg(long)]
        fail_fast: bool,
        /// CSV (.csv) or JSON (.json) dataset; each row is one iteration.
        #[arg(long, value_name = "PATH")]
        data: Option<PathBuf>,
        /// Maximum number of requests in flight.
        #[arg(long, default_value_t = 1, value_parser = parse_concurrency)]
        concurrency: usize,
        /// Extra attempts for retryable failures.
        #[arg(long, default_value_t = 0, value_parser = parse_retries)]
        retries: usize,
        /// Pause in milliseconds between retry attempts.
        #[arg(long = "retry-delay", default_value_t = 0, value_parser = parse_delay)]
        retry_delay: u64,
        /// Allow retries for non-safe methods such as POST, PUT, PATCH or DELETE.
        #[arg(long)]
        retry_mutations: bool,
        /// Write a report after the run; repeat for json, junit or html destinations.
        #[arg(long = "report", value_name = "FORMAT:PATH", value_parser = parse_report)]
        report: Vec<ReportTarget>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Outcome {
    InvalidArguments,
    Passed,
    ChecksFailed,
    ExecutionFailed,
    Cancelled,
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
        Ok(Outcome::InvalidArguments) => ExitCode::from(2),
        Ok(Outcome::Passed) => ExitCode::SUCCESS,
        Ok(Outcome::ChecksFailed) => ExitCode::from(3),
        Ok(Outcome::ExecutionFailed) => ExitCode::from(1),
        Ok(Outcome::Cancelled) => ExitCode::from(130),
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

fn build_context(
    path: &Path,
    variables: Vec<(String, String)>,
    secret_environment: Vec<(String, String)>,
) -> nimblepost_core::Result<ExecutionContext> {
    let mut overrides = BTreeMap::new();
    for (name, value) in variables {
        if overrides.insert(name, value).is_some() {
            return Err(Error::Config {
                path: path.to_path_buf(),
                field: "--var".into(),
                message: "Duplicate variable",
            });
        }
    }
    let mut secrets = BTreeMap::new();
    for (name, variable) in secret_environment {
        let value = std::env::var(variable).map_err(|_| Error::Config {
            path: path.to_path_buf(),
            field: "--secret-env".into(),
            message: "The specified environment variable is missing or is not valid Unicode",
        })?;
        if secrets.insert(name, value).is_some() {
            return Err(Error::Config {
                path: path.to_path_buf(),
                field: "--secret-env".into(),
                message: "Duplicate secret",
            });
        }
    }
    Ok(ExecutionContext { overrides, secrets })
}

async fn run(command: Command) -> nimblepost_core::Result<Outcome> {
    match command {
        Command::Mcp(_) => unreachable!(),
        Command::Run {
            request,
            collection,
            env,
            variables,
            secret_environment,
            allow_scripts,
        } => {
            let context = build_context(&request, variables, secret_environment)?;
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
            Ok(if passed {
                Outcome::Passed
            } else {
                Outcome::ChecksFailed
            })
        }
        Command::RunCollection {
            collection,
            folder,
            env,
            variables,
            secret_environment,
            allow_scripts,
            iterations,
            delay,
            fail_fast,
            data,
            concurrency,
            retries,
            retry_delay,
            retry_mutations,
            report,
        } => {
            let reports = match ReportPlan::prepare(&report, Some(&collection), data.as_deref()) {
                Ok(plan) => plan,
                Err(message) => {
                    eprintln!("{message}");
                    return Ok(Outcome::InvalidArguments);
                }
            };
            let context = build_context(&collection, variables, secret_environment)?;
            let options = RunOptions {
                folder,
                iterations,
                delay_ms: delay,
                fail_fast,
                allow_scripts,
                concurrency,
                retries,
                retry_delay_ms: retry_delay,
                retry_mutations,
                dataset: data,
                environments: env,
            };
            let cancel = CancellationToken::new();
            let mut future = Box::pin(run_collection(
                &collection,
                None,
                &context,
                &options,
                &cancel,
            ));
            let result = tokio::select! {
                result = future.as_mut() => result?,
                _ = tokio::signal::ctrl_c() => {
                    cancel.cancel();
                    future.as_mut().await?
                }
            };
            let reports_written = reports.write(&result);
            // Avoid allocating a second copy of the full run in JSON form.
            let mut output = BufWriter::new(io::stdout().lock());
            if serde_json::to_writer_pretty(&mut output, &result).is_err()
                || writeln!(output).and_then(|_| output.flush()).is_err()
            {
                eprintln!("Could not write the collection result");
                return Ok(Outcome::ExecutionFailed);
            }
            let outcome = match result.status {
                RunStatus::Passed => Outcome::Passed,
                RunStatus::Cancelled => Outcome::Cancelled,
                RunStatus::Failed if result.errors > 0 => Outcome::ExecutionFailed,
                RunStatus::Failed => Outcome::ChecksFailed,
            };
            if !reports_written && outcome != Outcome::Cancelled {
                Ok(Outcome::ExecutionFailed)
            } else {
                Ok(outcome)
            }
        }
    }
}
