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

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClaudeScope {
    User,
    Project,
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
pub enum CodexAccess {
    #[default]
    Browse,
    Requests,
    Full,
}

impl CodexAccess {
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

fn existing_access(entry: &Item, executable: &str) -> Result<CodexAccess, String> {
    if entry.get("command").and_then(Item::as_str) != Some(executable)
        || entry.get("enabled").and_then(Item::as_bool) == Some(false)
        || entry.get("url").is_some()
    {
        return Err(CONFLICT.into());
    }
    let args = entry.get("args").and_then(Item::as_array).ok_or(CONFLICT)?;
    CodexAccess::ALL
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
    access: CodexAccess,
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

fn edit_json(client: Client, original: &str, executable: &str) -> Result<Option<String>, String> {
    let opencode = client == Client::OpenCode;
    let options = ParseOptions {
        allow_comments: opencode,
        allow_trailing_commas: opencode,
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
    let key = if opencode { "mcp" } else { "mcpServers" };
    let root_servers = object
        .object_value_or_create(key)
        .ok_or("Expected a server configuration object.")?;
    // A legacy server named "servers" has a type or enabled value of its own.
    let v2_servers = opencode
        .then(|| root_servers.object_value("servers"))
        .flatten()
        .filter(|servers| {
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
        let same = if opencode {
            obj["type"] == "local"
                && obj["command"] == serde_json::json!([executable, "mcp"])
                && obj["enabled"] != false
                && obj["disabled"] != true
        } else {
            obj["command"] == executable
                && obj["args"] == serde_json::json!(["mcp"])
                && (obj["type"].is_null() || obj["type"] == "stdio")
        };
        return if same { Ok(None) } else { Err(CONFLICT.into()) };
    }
    let entry = if v2_servers.is_some() {
        json!({type: "local", command: [executable, "mcp"]})
    } else if opencode {
        json!({type: "local", command: [executable, "mcp"], enabled: true})
    } else {
        json!({type: "stdio", command: executable, args: ["mcp"]})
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
    access: CodexAccess,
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
        _ => edit_json(client, original.as_deref().unwrap_or("{}"), executable),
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
pub struct CodexSetup {
    access: Option<CodexAccess>,
    commands: std::collections::BTreeMap<CodexAccess, String>,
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

fn connection_command(executable: &str, access: CodexAccess, registered: bool) -> String {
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
    claude_user: String,
    claude_project: String,
    opencode: String,
}

fn agent_commands(executable: &str) -> AgentCommands {
    let quoted = quote_terminal_path(executable);
    AgentCommands {
        claude_user: format!("claude mcp add --scope user nimblepost -- {quoted} mcp"),
        claude_project: format!("claude mcp add --scope project nimblepost -- {quoted} mcp"),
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
        access: CodexAccess,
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

#[tauri::command]
pub fn codex_connection_setup() -> Result<CodexSetup, String> {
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
    let commands = CodexAccess::ALL
        .into_iter()
        .map(|mode| (mode, connection_command(executable, mode, access.is_some())))
        .collect();
    Ok(CodexSetup { access, commands })
}

#[tauri::command]
pub async fn register_agent(
    app: AppHandle,
    client: Client,
    access: Option<CodexAccess>,
    claude_scope: Option<ClaudeScope>,
) -> Result<Option<Registration>, String> {
    let executable = installed_executable()?;
    let path = match (client, claude_scope) {
        (Client::Codex, _) => codex_config()?,
        (Client::ClaudeCode, Some(ClaudeScope::User)) => {
            claude_user_config(std::env::var_os("CLAUDE_CONFIG_DIR"))?
        }
        _ => {
            let (tx, rx) = tokio::sync::oneshot::channel();
            app.dialog()
                .file()
                .set_title("Choose the project for this agent")
                .pick_folder(move |folder| {
                    let _ = tx.send(folder);
                });
            let Some(folder) = rx
                .await
                .map_err(|_| "Project picker closed unexpectedly.")?
            else {
                return Ok(None);
            };
            project_config(
                client,
                &folder
                    .into_path()
                    .map_err(|_| "Invalid project directory.")?,
            )?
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
                |exe: &Path| register(client, path.clone(), exe, dir.path(), CodexAccess::Browse);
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
                connection_command(path, CodexAccess::Requests, false),
                format!(
                    "codex\nmcp\nadd\nnimblepost\n--\n{path}\nmcp\n--allow-any-origin\n--share-responses\n"
                ),
            ),
            (
                connection_command(path, CodexAccess::Requests, true),
                format!("{path}\nconnect-codex\n--access\nrequests\n"),
            ),
            (
                commands.claude_user,
                format!("claude\nmcp\nadd\n--scope\nuser\nnimblepost\n--\n{path}\nmcp\n"),
            ),
            (
                commands.claude_project,
                format!("claude\nmcp\nadd\n--scope\nproject\nnimblepost\n--\n{path}\nmcp\n"),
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
        let config = edit_json(Client::OpenCode, older, exe).unwrap().unwrap();
        let config: Value = serde_json::from_str(&config).unwrap();
        assert_eq!(config["mcp"]["servers"]["command"][0], "legacy");
        assert_eq!(config["mcp"]["nimblepost"]["command"][0], exe);

        let v2 = "{\n// keep\n\"mcp\": {\"servers\": {\"other\": {\"type\": \"local\", \"command\": [\"example\"]}}}\n}";
        let updated = edit_json(Client::OpenCode, v2, exe).unwrap().unwrap();
        assert!(updated.contains("// keep"));
        let config: Value = serde_json::from_str(&updated.replace("// keep", "")).unwrap();
        assert_eq!(config["mcp"]["servers"]["other"]["command"][0], "example");
        assert_eq!(
            config["mcp"]["servers"]["nimblepost"],
            serde_json::json!({"type": "local", "command": [exe, "mcp"]})
        );
        assert!(config["mcp"].get("nimblepost").is_none());
        assert!(
            edit_json(Client::OpenCode, &updated, exe)
                .unwrap()
                .is_none()
        );
        assert!(edit_json(Client::OpenCode, &updated, "/different/path").is_err());
    }

    #[test]
    fn codex_presets_upgrade_and_downgrade_without_replacing_settings() {
        let executable = "/Applications/Nimble Post";
        let mut config = String::from(
            "# preserve\n[mcp_servers.nimblepost]\ncommand='/Applications/Nimble Post'\nargs=['mcp']\nenabled_tools=['list_items']\n",
        );
        for mode in [
            CodexAccess::Requests,
            CodexAccess::Full,
            CodexAccess::Browse,
        ] {
            config = edit_codex(&config, executable, mode).unwrap().unwrap();
            assert!(config.contains("# preserve"));
            let doc: DocumentMut = config.parse().unwrap();
            let entry = &doc["mcp_servers"]["nimblepost"];
            assert_eq!(existing_access(entry, executable).unwrap(), mode);
            assert_eq!(entry["enabled_tools"][0].as_str(), Some("list_items"));
            assert!(edit_codex(&config, executable, mode).unwrap().is_none());
        }
        let custom = config.replace("[\"mcp\"]", "[\"mcp\", \"--profile\", \"/private\"]");
        assert!(edit_codex(&custom, executable, CodexAccess::Full).is_err());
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
                !register(client, path.clone(), &exe, dir.path(), CodexAccess::Browse)
                    .unwrap()
                    .already_registered
            );
            assert!(
                register(client, path, &exe, dir.path(), CodexAccess::Browse)
                    .unwrap()
                    .already_registered
            );
        }
        fs::write(dir.path().join("opencode.jsonc"), "{}").unwrap();
        assert!(project_config(Client::OpenCode, dir.path()).is_err());
    }
}
