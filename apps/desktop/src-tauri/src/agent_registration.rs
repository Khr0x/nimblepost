//! Register the installed application itself as a local stdio MCP server.
use std::{
    fs::{self, OpenOptions},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

use clap::{Parser, ValueEnum};
use jsonc_parser::{ParseOptions, cst::CstRootNode, json};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Manager};
use tauri_plugin_dialog::DialogExt;
use toml_edit::{DocumentMut, Item, Table, value};

#[derive(Clone, Copy, Deserialize, PartialEq, Eq)]
pub enum Client {
    Codex,
    #[serde(rename = "Claude Code")]
    ClaudeCode,
    OpenCode,
}

#[derive(Clone, Copy, Deserialize, ValueEnum)]
#[serde(rename_all = "camelCase")]
pub enum ClaudeScope {
    User,
    Project,
}

impl ClaudeScope {
    fn name(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Project => "project",
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Registration {
    config_file: PathBuf,
    already_registered: bool,
}

const CONFLICT: &str = "A different nimblepost entry already exists. Review it in the client configuration before connecting again.";

fn codex_config() -> Result<PathBuf, String> {
    let home = std::env::var_os("CODEX_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| dirs::home_dir().map(|p| p.join(".codex")))
        .ok_or("Cannot locate the Codex configuration directory.")?;
    if !home.is_absolute() {
        return Err("CODEX_HOME must be an absolute path.".into());
    }
    Ok(home.join("config.toml"))
}

fn claude_user_config(config_dir: Option<std::ffi::OsString>) -> Result<PathBuf, String> {
    let dir = config_dir
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(dirs::home_dir)
        .ok_or("Cannot locate the Claude Code configuration directory.")?;
    if !dir.is_absolute() {
        return Err("CLAUDE_CONFIG_DIR must be an absolute path.".into());
    }
    Ok(dir.join(".claude.json"))
}

fn project_config(client: Client, project: &Path) -> Result<PathBuf, String> {
    if client == Client::ClaudeCode {
        return Ok(project.join(".mcp.json"));
    }
    let json = project.join("opencode.json");
    let jsonc = project.join("opencode.jsonc");
    if jsonc.try_exists().map_err(io_error)? {
        if json.try_exists().map_err(io_error)? {
            return Err("Both opencode.json and opencode.jsonc exist. Select one configuration in OpenCode before connecting.".into());
        }
        return Ok(jsonc);
    }
    Ok(json)
}

fn io_error(error: std::io::Error) -> String {
    format!("Could not update the agent configuration: {error}")
}

#[derive(
    Clone, Copy, Default, Deserialize, Serialize, PartialEq, Eq, PartialOrd, Ord, Debug, ValueEnum,
)]
#[serde(rename_all = "camelCase")]
pub enum McpAccess {
    #[default]
    Browse,
    Requests,
    Full,
}

impl McpAccess {
    const ALL: [Self; 3] = [Self::Browse, Self::Requests, Self::Full];

    fn args(self) -> &'static [&'static str] {
        match self {
            Self::Browse => &["mcp"],
            Self::Requests => &["mcp", "--allow-any-origin", "--share-responses"],
            Self::Full => &[
                "mcp",
                "--allow-any-origin",
                "--share-responses",
                "--write",
                "--allow-scripts",
            ],
        }
    }
}

fn existing_access(entry: &Item, executable: &str) -> Result<McpAccess, String> {
    if entry.get("command").and_then(Item::as_str) != Some(executable)
        || entry.get("enabled").and_then(Item::as_bool) == Some(false)
        || entry.get("url").is_some()
    {
        return Err(CONFLICT.into());
    }
    let args = entry.get("args").and_then(Item::as_array).ok_or(CONFLICT)?;
    McpAccess::ALL
        .into_iter()
        .find(|access| {
            args.iter()
                .map(|v| v.as_str())
                .eq(access.args().iter().copied().map(Some))
        })
        .ok_or_else(|| CONFLICT.into())
}

fn edit_codex(
    original: &str,
    executable: &str,
    access: McpAccess,
) -> Result<Option<String>, String> {
    let mut doc: DocumentMut = original.parse().map_err(|_| "Invalid Codex TOML.")?;
    let servers = doc
        .entry("mcp_servers")
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or("mcp_servers must be a table.")?;
    let args = value(access.args().iter().copied().collect::<toml_edit::Array>());
    if let Some(existing) = servers.get_mut("nimblepost") {
        if existing_access(existing, executable)? == access {
            return Ok(None);
        }
        existing["args"] = args;
    } else {
        let mut entry = Table::new();
        entry.insert("command", value(executable));
        entry.insert("args", args);
        servers.insert("nimblepost", Item::Table(entry));
    }
    Ok(Some(doc.to_string()))
}

fn claude_access<'a>(
    entry: &'a Value,
    executable: &str,
) -> Result<(McpAccess, Vec<&'a str>), String> {
    if entry["command"] != executable
        || !(entry["type"].is_null() || entry["type"] == "stdio")
        || entry.get("url").is_some()
    {
        return Err(CONFLICT.into());
    }
    let args = entry["args"]
        .as_array()
        .and_then(|args| args.iter().map(Value::as_str).collect::<Option<Vec<_>>>())
        .ok_or(CONFLICT)?;
    for access in McpAccess::ALL.into_iter().rev() {
        if let Some(roots) = args.strip_prefix(access.args())
            && roots.len() % 2 == 0
            && roots
                .chunks_exact(2)
                .all(|pair| pair[0] == "--root" && Path::new(pair[1]).is_absolute())
        {
            return Ok((access, roots.to_vec()));
        }
    }
    Err(CONFLICT.into())
}

fn parse_claude(original: &str) -> Result<CstRootNode, String> {
    let options = ParseOptions {
        allow_comments: false,
        allow_trailing_commas: false,
        allow_missing_commas: false,
        allow_loose_object_property_names: false,
        allow_single_quoted_strings: false,
        allow_hexadecimal_numbers: false,
        allow_unary_plus_numbers: false,
    };
    CstRootNode::parse(original, &options)
        .map_err(|_| "Invalid Claude Code JSON configuration.".into())
}

fn edit_claude(
    original: &str,
    executable: &str,
    access: McpAccess,
) -> Result<Option<String>, String> {
    let root = parse_claude(original)?;
    let servers = root
        .object_value()
        .and_then(|object| object.object_value_or_create("mcpServers"))
        .ok_or("Expected a server configuration object.")?;
    if let Some(existing) = servers.get("nimblepost") {
        let entry: Value = serde_json::from_str(&existing.value().ok_or(CONFLICT)?.to_string())
            .map_err(|_| CONFLICT)?;
        let (current, roots) = claude_access(&entry, executable)?;
        if current == access {
            return Ok(None);
        }
        let args: Vec<_> = access.args().iter().copied().chain(roots).collect();
        existing
            .object_value()
            .and_then(|object| object.get("args"))
            .ok_or(CONFLICT)?
            .set_value(json!(args));
    } else {
        let args = access.args().to_vec();
        servers.append(
            "nimblepost",
            json!({type: "stdio", command: executable, args: args}),
        );
    }
    let updated = root.to_string();
    let _: Value = serde_json::from_str(&updated)
        .map_err(|_| "Could not serialize Claude Code configuration.")?;
    Ok(Some(updated))
}

fn edit_opencode(original: &str, executable: &str) -> Result<Option<String>, String> {
    let options = ParseOptions {
        allow_comments: true,
        allow_trailing_commas: true,
        allow_missing_commas: false,
        allow_loose_object_property_names: false,
        allow_single_quoted_strings: false,
        allow_hexadecimal_numbers: false,
        allow_unary_plus_numbers: false,
    };
    let root =
        CstRootNode::parse(original, &options).map_err(|_| "Invalid client JSON configuration.")?;
    let object = root
        .object_value()
        .ok_or("Expected a configuration object.")?;
    let root_servers = object
        .object_value_or_create("mcp")
        .ok_or("Expected a server configuration object.")?;
    // A legacy server named "servers" has a type or enabled value of its own.
    let v2_servers = root_servers.object_value("servers").filter(|servers| {
        let legacy_type = servers.get("type").and_then(|prop| prop.value());
        let legacy_enabled = servers.get("enabled").and_then(|prop| prop.value());
        legacy_type.is_none_or(|value| value.as_string_lit().is_none())
            && legacy_enabled.is_none_or(|value| value.as_boolean_lit().is_none())
    });
    let servers = v2_servers.as_ref().unwrap_or(&root_servers);
    if let Some(existing) = servers
        .get("nimblepost")
        .or_else(|| root_servers.get("nimblepost"))
    {
        let text = existing.value().ok_or(CONFLICT)?.to_string();
        let obj: Value =
            jsonc_parser::parse_to_serde_value(&text, &options).map_err(|_| CONFLICT)?;
        let same = obj["type"] == "local"
            && obj["command"] == serde_json::json!([executable, "mcp"])
            && obj["enabled"] != false
            && obj["disabled"] != true;
        return if same { Ok(None) } else { Err(CONFLICT.into()) };
    }
    let entry = if v2_servers.is_some() {
        json!({type: "local", command: [executable, "mcp"]})
    } else {
        json!({type: "local", command: [executable, "mcp"], enabled: true})
    };
    servers.append("nimblepost", entry);
    let updated = root.to_string();
    // Check the serialized result with the target client's grammar before publication.
    let _: Value = jsonc_parser::parse_to_serde_value(&updated, &options)
        .map_err(|_| "Could not serialize client configuration.")?;
    Ok(Some(updated))
}

fn read_config(path: &Path) -> Result<Option<String>, String> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => fs::read_to_string(path).map(Some).map_err(io_error),
        Ok(_) => Err("The agent configuration must be a regular file.".into()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_error(e)),
    }
}

fn register(
    client: Client,
    path: PathBuf,
    executable: &Path,
    lock_dir: &Path,
    access: McpAccess,
) -> Result<Registration, String> {
    fs::create_dir_all(lock_dir).map_err(io_error)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_dir.join("agent-registration.lock"))
        .map_err(io_error)?;
    lock.lock().map_err(io_error)?;
    let original = read_config(&path)?;
    let executable = executable
        .to_str()
        .ok_or("Application path is not valid Unicode.")?;
    let update = match client {
        Client::Codex => edit_codex(original.as_deref().unwrap_or(""), executable, access),
        Client::ClaudeCode => edit_claude(original.as_deref().unwrap_or("{}"), executable, access),
        Client::OpenCode => edit_opencode(original.as_deref().unwrap_or("{}"), executable),
    }
    .map_err(|e| format!("{e} ({})", path.display()))?;
    let already_registered = update.is_none();
    if let Some(content) = update {
        let parent = path.parent().ok_or("Invalid configuration directory.")?;
        fs::create_dir_all(parent).map_err(io_error)?;
        let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(io_error)?;
        if original.is_some() {
            tmp.as_file()
                .set_permissions(fs::metadata(&path).map_err(io_error)?.permissions())
                .map_err(io_error)?;
        }
        tmp.write_all(content.as_bytes()).map_err(io_error)?;
        tmp.as_file().sync_all().map_err(io_error)?;
        if original != read_config(&path)? {
            return Err("The configuration changed while connecting. Try again.".into());
        }
        if original.is_some() {
            tmp.persist(&path)
        } else {
            tmp.persist_noclobber(&path)
        }
        .map_err(|e| io_error(e.error))?;
        #[cfg(unix)]
        fs::File::open(parent)
            .and_then(|f| f.sync_all())
            .map_err(io_error)?;
    }
    Ok(Registration {
        config_file: path,
        already_registered,
    })
}

fn installed_executable() -> Result<PathBuf, String> {
    let executable = std::env::current_exe().map_err(io_error)?;
    #[cfg(target_os = "macos")]
    if executable
        .components()
        .any(|c| c.as_os_str() == "AppTranslocation")
        || executable.ancestors().any(|p| {
            p.parent() == Some(Path::new("/Volumes")) && p.join("Applications").is_symlink()
        })
    {
        return Err("Move NimblePost to Applications, reopen it there and connect again.".into());
    }
    Ok(executable)
}

#[derive(Serialize)]
pub struct AccessSetup {
    access: Option<McpAccess>,
    commands: std::collections::BTreeMap<McpAccess, String>,
}

fn quote_terminal_path(executable: &str) -> String {
    #[cfg(not(windows))]
    let quoted = executable.replace('\'', "'\\''");
    #[cfg(windows)]
    let quoted: String = executable.chars().fold(String::new(), |mut result, c| {
        if matches!(c, '\'' | '‘' | '’' | '‚' | '‛') {
            result.push('\'');
        }
        result.push(c);
        result
    });
    format!("'{quoted}'")
}

fn connection_command(executable: &str, access: McpAccess, registered: bool) -> String {
    let quoted = quote_terminal_path(executable);
    if !registered {
        let args = access.args().join(" ");
        return format!("codex mcp add nimblepost -- {quoted} {args}");
    }
    let launcher = if cfg!(windows) { "& " } else { "" };
    format!(
        "{launcher}{quoted} connect-codex --access {}",
        access.to_possible_value().unwrap().get_name()
    )
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentCommands {
    claude_project: std::collections::BTreeMap<McpAccess, String>,
    opencode: String,
}

fn claude_connection_command(
    executable: &str,
    scope: ClaudeScope,
    access: McpAccess,
    registered: bool,
) -> String {
    let quoted = quote_terminal_path(executable);
    let scope = scope.name();
    if registered {
        let launcher = if cfg!(windows) { "& " } else { "" };
        let mode = access.to_possible_value().unwrap();
        return format!(
            "{launcher}{quoted} connect-claude --scope {scope} --access {}",
            mode.get_name()
        );
    }
    let args = access.args().join(" ");
    format!("claude mcp add --scope {scope} nimblepost -- {quoted} {args}")
}

fn agent_commands(executable: &str) -> AgentCommands {
    let quoted = quote_terminal_path(executable);
    AgentCommands {
        claude_project: McpAccess::ALL
            .into_iter()
            .map(|mode| {
                (
                    mode,
                    claude_connection_command(executable, ClaudeScope::Project, mode, false),
                )
            })
            .collect(),
        opencode: format!("opencode mcp add nimblepost -- {quoted} mcp"),
    }
}

#[tauri::command]
pub fn agent_connection_commands() -> Result<AgentCommands, String> {
    let exe = installed_executable()?;
    let executable = exe
        .to_str()
        .ok_or("Application path is not valid Unicode.")?;
    Ok(agent_commands(executable))
}

/// Configure the same connection as the Desktop dialog without opening a window.
pub fn connect_codex_cli() -> Result<(), String> {
    #[derive(Parser)]
    struct Connect {
        #[arg(long, value_enum)]
        access: McpAccess,
    }
    let options = Connect::parse_from(std::env::args_os().skip(1));
    let dir = dirs::data_dir()
        .ok_or("Cannot locate Desktop profile.")?
        .join("dev.nimblepost.desktop");
    let result = register(
        Client::Codex,
        codex_config()?,
        &installed_executable()?,
        &dir,
        options.access,
    )?;
    println!(
        "Codex connection configured in {}",
        result.config_file.display()
    );
    Ok(())
}

pub fn connect_claude_cli() -> Result<(), String> {
    #[derive(Parser)]
    struct Connect {
        #[arg(long, value_enum)]
        scope: ClaudeScope,
        #[arg(long, value_enum)]
        access: McpAccess,
    }
    let options = Connect::parse_from(std::env::args_os().skip(1));
    let path = match options.scope {
        ClaudeScope::User => claude_user_config(std::env::var_os("CLAUDE_CONFIG_DIR"))?,
        ClaudeScope::Project => std::env::current_dir().map_err(io_error)?.join(".mcp.json"),
    };
    let dir = dirs::data_dir()
        .ok_or("Cannot locate Desktop profile.")?
        .join("dev.nimblepost.desktop");
    let result = register(
        Client::ClaudeCode,
        path,
        &installed_executable()?,
        &dir,
        options.access,
    )?;
    println!(
        "Claude Code connection configured in {}",
        result.config_file.display()
    );
    Ok(())
}

#[tauri::command]
pub fn codex_connection_setup() -> Result<AccessSetup, String> {
    let exe = installed_executable()?;
    let executable = exe
        .to_str()
        .ok_or("Application path is not valid Unicode.")?;
    let path = codex_config()?;
    let original = read_config(&path)?.unwrap_or_default();
    let doc: DocumentMut = original
        .parse()
        .map_err(|_| format!("Invalid Codex TOML ({}).", path.display()))?;
    let access = match doc.get("mcp_servers") {
        None => None,
        Some(servers) => match servers
            .as_table_like()
            .ok_or("mcp_servers must be a table.")?
            .get("nimblepost")
        {
            Some(entry) => Some(
                existing_access(entry, executable)
                    .map_err(|e| format!("{e} ({})", path.display()))?,
            ),
            None => None,
        },
    };
    let commands = McpAccess::ALL
        .into_iter()
        .map(|mode| (mode, connection_command(executable, mode, access.is_some())))
        .collect();
    Ok(AccessSetup { access, commands })
}

async fn pick_project(app: &AppHandle) -> Result<Option<PathBuf>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Choose the project for this agent")
        .pick_folder(move |folder| {
            let _ = tx.send(folder);
        });
    rx.await
        .map_err(|_| "Project picker closed unexpectedly.")?
        .map(|folder| {
            folder
                .into_path()
                .map_err(|_| "Invalid project directory.".into())
        })
        .transpose()
}

#[derive(Serialize)]
pub struct ClaudeSetup {
    #[serde(flatten)]
    setup: AccessSetup,
    project: Option<PathBuf>,
}

#[tauri::command]
pub async fn claude_connection_setup(
    app: AppHandle,
    scope: ClaudeScope,
) -> Result<Option<ClaudeSetup>, String> {
    let project = match scope {
        ClaudeScope::User => None,
        ClaudeScope::Project => {
            let Some(project) = pick_project(&app).await? else {
                return Ok(None);
            };
            Some(project)
        }
    };
    tokio::task::spawn_blocking(move || {
        let path = match &project {
            Some(project) => project_config(Client::ClaudeCode, project)?,
            None => claude_user_config(std::env::var_os("CLAUDE_CONFIG_DIR"))?,
        };
        let executable = installed_executable()?;
        let executable = executable
            .to_str()
            .ok_or("Application path is not valid Unicode.")?;
        let original = read_config(&path)?.unwrap_or_else(|| "{}".into());
        let config: Value = serde_json::from_str(&original).map_err(|_| {
            format!(
                "Invalid Claude Code JSON configuration ({}).",
                path.display()
            )
        })?;
        let object = config
            .as_object()
            .ok_or("Expected a configuration object.")?;
        let access = object
            .get("mcpServers")
            .map(|servers| {
                servers
                    .as_object()
                    .ok_or("Expected a server configuration object.")
            })
            .transpose()?
            .and_then(|servers| servers.get("nimblepost"))
            .map(|entry| {
                claude_access(entry, executable)
                    .map(|(access, _)| access)
                    .map_err(|error| format!("{error} ({})", path.display()))
            })
            .transpose()?;
        let commands = McpAccess::ALL
            .into_iter()
            .map(|mode| {
                (
                    mode,
                    claude_connection_command(executable, scope, mode, access.is_some()),
                )
            })
            .collect();
        Ok(Some(ClaudeSetup {
            setup: AccessSetup { access, commands },
            project,
        }))
    })
    .await
    .map_err(|error| error.to_string())?
}

#[tauri::command]
pub async fn register_agent(
    app: AppHandle,
    client: Client,
    access: Option<McpAccess>,
    claude_scope: Option<ClaudeScope>,
    claude_project: Option<PathBuf>,
) -> Result<Option<Registration>, String> {
    let executable = installed_executable()?;
    let path = match (client, claude_scope) {
        (Client::Codex, _) => codex_config()?,
        (Client::ClaudeCode, Some(ClaudeScope::User)) => {
            claude_user_config(std::env::var_os("CLAUDE_CONFIG_DIR"))?
        }
        (Client::ClaudeCode, _) => {
            let project = claude_project
                .filter(|project| project.is_absolute() && project.is_dir())
                .ok_or("Choose an existing project directory.")?;
            project_config(client, &project)?
        }
        (Client::OpenCode, _) => {
            let Some(folder) = pick_project(&app).await? else {
                return Ok(None);
            };
            project_config(client, &folder)?
        }
    };
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    tokio::task::spawn_blocking(move || {
        register(client, path, &executable, &dir, access.unwrap_or_default())
    })
    .await
    .map_err(|e| e.to_string())?
    .map(Some)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_files_preserve_existing_entries_comments_and_retries() {
        let dir = tempfile::tempdir().unwrap();
        let exe = Path::new(r#"C:\Apps & Tools\Nimble Post\NimblePost.exe"#);
        for (client, file, previous) in [
            (
                Client::Codex,
                "config.toml",
                "# keep\n[mcp_servers.other]\ncommand='example'\n",
            ),
            (
                Client::ClaudeCode,
                ".mcp.json",
                r#"{"mcpServers":{"other":{"command":"example"}}}"#,
            ),
            (
                Client::ClaudeCode,
                ".claude.json",
                r#"{"mcpServers":{"other":{"command":"example"}},"projects":{"/project":{"hasTrustDialogAccepted":true}}}"#,
            ),
            (
                Client::OpenCode,
                "opencode.jsonc",
                "{\n// keep\n\"mcp\": {\"other\": {\"type\": \"local\", \"command\":[\"example\"]},},\n}",
            ),
        ] {
            let path = dir.path().join(file);
            fs::write(&path, previous).unwrap();
            let apply =
                |exe: &Path| register(client, path.clone(), exe, dir.path(), McpAccess::Browse);
            assert!(!apply(exe).unwrap().already_registered);
            let saved = fs::read_to_string(&path).unwrap();
            assert!(saved.contains("example"));
            if file == ".claude.json" {
                let config: Value = serde_json::from_str(&saved).unwrap();
                assert_eq!(
                    config["projects"]["/project"]["hasTrustDialogAccepted"],
                    true
                );
                assert_eq!(
                    config["mcpServers"]["nimblepost"]["args"],
                    serde_json::json!(["mcp"])
                );
            }
            if previous.contains("keep") {
                assert!(saved.contains("keep"));
            }
            assert!(apply(exe).unwrap().already_registered);
            assert!(apply(Path::new("/different/path")).is_err());
            assert_eq!(saved, fs::read_to_string(&path).unwrap());
            fs::write(&path, "this is invalid!").unwrap();
            assert!(apply(exe).is_err());
            assert_eq!(fs::read_to_string(path).unwrap(), "this is invalid!");
        }
    }

    #[test]
    fn claude_user_config_follows_the_client_profile() {
        let profile = tempfile::tempdir().unwrap();
        assert_eq!(
            claude_user_config(Some(profile.path().as_os_str().to_owned())).unwrap(),
            profile.path().join(".claude.json"),
        );
        if let Some(home) = dirs::home_dir() {
            assert_eq!(claude_user_config(None).unwrap(), home.join(".claude.json"));
        }
        assert!(claude_user_config(Some("relative/profile".into())).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn copied_command_passes_the_executable_path_as_one_literal_argument() {
        let path = "/Apps/Team's $test/Nimble Post";
        let commands = agent_commands(path);
        for (cmd, expected) in [
            (
                connection_command(path, McpAccess::Requests, false),
                format!(
                    "codex\nmcp\nadd\nnimblepost\n--\n{path}\nmcp\n--allow-any-origin\n--share-responses\n"
                ),
            ),
            (
                connection_command(path, McpAccess::Requests, true),
                format!("{path}\nconnect-codex\n--access\nrequests\n"),
            ),
            (
                claude_connection_command(path, ClaudeScope::User, McpAccess::Full, false),
                format!(
                    "claude\nmcp\nadd\n--scope\nuser\nnimblepost\n--\n{path}\nmcp\n--allow-any-origin\n--share-responses\n--write\n--allow-scripts\n"
                ),
            ),
            (
                commands.claude_project[&McpAccess::Requests].clone(),
                format!(
                    "claude\nmcp\nadd\n--scope\nproject\nnimblepost\n--\n{path}\nmcp\n--allow-any-origin\n--share-responses\n"
                ),
            ),
            (
                claude_connection_command(path, ClaudeScope::Project, McpAccess::Browse, true),
                format!("{path}\nconnect-claude\n--scope\nproject\n--access\nbrowse\n"),
            ),
            (
                commands.opencode,
                format!("opencode\nmcp\nadd\nnimblepost\n--\n{path}\nmcp\n"),
            ),
        ] {
            let parsed = std::process::Command::new("sh")
                .args(["-c", &format!("set -- {cmd}; printf '%s\\n' \"$@\"")])
                .output()
                .unwrap();
            assert!(parsed.status.success());
            assert_eq!(String::from_utf8(parsed.stdout).unwrap(), expected);
        }
    }

    #[test]
    fn opencode_preserves_legacy_servers_and_native_v2_layout() {
        let exe = "/Applications/Nimble Post";
        let older = r#"{"mcp":{"servers":{"type":"local","command":["legacy"]}}}"#;
        let config = edit_opencode(older, exe).unwrap().unwrap();
        let config: Value = serde_json::from_str(&config).unwrap();
        assert_eq!(config["mcp"]["servers"]["command"][0], "legacy");
        assert_eq!(config["mcp"]["nimblepost"]["command"][0], exe);

        let v2 = "{\n// keep\n\"mcp\": {\"servers\": {\"other\": {\"type\": \"local\", \"command\": [\"example\"]}}}\n}";
        let updated = edit_opencode(v2, exe).unwrap().unwrap();
        assert!(updated.contains("// keep"));
        let config: Value = serde_json::from_str(&updated.replace("// keep", "")).unwrap();
        assert_eq!(config["mcp"]["servers"]["other"]["command"][0], "example");
        assert_eq!(
            config["mcp"]["servers"]["nimblepost"],
            serde_json::json!({"type": "local", "command": [exe, "mcp"]})
        );
        assert!(config["mcp"].get("nimblepost").is_none());
        assert!(edit_opencode(&updated, exe).unwrap().is_none());
        assert!(edit_opencode(&updated, "/different/path").is_err());
    }

    #[test]
    fn claude_presets_update_both_scopes_and_keep_roots() {
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("Nimble Post");
        let root = dir.path().join("my collections");
        for file in [".claude.json", ".mcp.json"] {
            let path = dir.path().join(file);
            let original = serde_json::json!({
                "otherSettings": {"keep": true},
                "mcpServers": {
                    "other": {"command": "example"},
                    "nimblepost": {"command": executable, "args": ["mcp", "--root", root], "env": {"KEEP": "value"}}
                }
            });
            fs::write(&path, original.to_string()).unwrap();
            for mode in [McpAccess::Full, McpAccess::Requests, McpAccess::Browse] {
                let apply = || {
                    register(
                        Client::ClaudeCode,
                        path.clone(),
                        &executable,
                        dir.path(),
                        mode,
                    )
                };
                assert!(!apply().unwrap().already_registered);
                let updated: Value =
                    serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
                let entry = &updated["mcpServers"]["nimblepost"];
                let (level, roots) = claude_access(entry, executable.to_str().unwrap()).unwrap();
                assert_eq!(level, mode);
                assert_eq!(roots, ["--root", root.to_str().unwrap()]);
                assert_eq!(entry["env"], original["mcpServers"]["nimblepost"]["env"]);
                assert_eq!(
                    updated["mcpServers"]["other"],
                    original["mcpServers"]["other"]
                );
                assert_eq!(updated["otherSettings"], original["otherSettings"]);
                assert!(apply().unwrap().already_registered);
            }
            let mut custom = original.clone();
            custom["mcpServers"]["nimblepost"]["args"] =
                serde_json::json!(["mcp", "--allow-origin", "https://example.com"]);
            fs::write(&path, custom.to_string()).unwrap();
            assert!(
                register(
                    Client::ClaudeCode,
                    path.clone(),
                    &executable,
                    dir.path(),
                    McpAccess::Full
                )
                .is_err()
            );
            assert_eq!(fs::read_to_string(&path).unwrap(), custom.to_string());
        }
    }

    #[test]
    fn codex_presets_upgrade_and_downgrade_without_replacing_settings() {
        let executable = "/Applications/Nimble Post";
        let mut config = String::from(
            "# preserve\n[mcp_servers.nimblepost]\ncommand='/Applications/Nimble Post'\nargs=['mcp']\nenabled_tools=['list_items']\n",
        );
        for mode in [McpAccess::Requests, McpAccess::Full, McpAccess::Browse] {
            config = edit_codex(&config, executable, mode).unwrap().unwrap();
            assert!(config.contains("# preserve"));
            let doc: DocumentMut = config.parse().unwrap();
            let entry = &doc["mcp_servers"]["nimblepost"];
            assert_eq!(existing_access(entry, executable).unwrap(), mode);
            assert_eq!(entry["enabled_tools"][0].as_str(), Some("list_items"));
            assert!(edit_codex(&config, executable, mode).unwrap().is_none());
        }
        let custom = config.replace("[\"mcp\"]", "[\"mcp\", \"--profile\", \"/private\"]");
        assert!(edit_codex(&custom, executable, McpAccess::Full).is_err());
    }

    #[test]
    fn clean_profiles_can_register_and_project_selection_is_unambiguous() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("Nimble Post");
        for (client, path) in [
            (Client::Codex, dir.path().join("codex/config.toml")),
            (
                Client::ClaudeCode,
                project_config(Client::ClaudeCode, dir.path()).unwrap(),
            ),
            (
                Client::OpenCode,
                project_config(Client::OpenCode, dir.path()).unwrap(),
            ),
        ] {
            assert!(
                !register(client, path.clone(), &exe, dir.path(), McpAccess::Browse)
                    .unwrap()
                    .already_registered
            );
            assert!(
                register(client, path, &exe, dir.path(), McpAccess::Browse)
                    .unwrap()
                    .already_registered
            );
        }
        fs::write(dir.path().join("opencode.jsonc"), "{}").unwrap();
        assert!(project_config(Client::OpenCode, dir.path()).is_err());
    }
}
