use crate::session::Session;
use std::{collections::BTreeMap, path::Path};
use tauri::State;
use tauri_plugin_dialog::DialogExt;
use tokio::io::AsyncReadExt;

const MAX_BYTES: u64 = 1024 * 1024;

#[derive(Clone, serde::Serialize)]
pub(crate) struct DotenvFile {
    pub id: u32,
    pub path: String,
    pub name: String,
    pub keys: Vec<String>,
}

#[tauri::command]
pub(crate) async fn choose_dotenv(
    app: tauri::AppHandle,
    session: State<'_, Session>,
) -> Result<Option<DotenvFile>, String> {
    let (sender, receiver) = tokio::sync::oneshot::channel();
    app.dialog()
        .file()
        .set_title("Choose a .env file")
        .pick_file(move |file| {
            let _ = sender.send(file);
        });
    let Some(file) = receiver
        .await
        .map_err(|_| "File picker closed unexpectedly")?
    else {
        return Ok(None);
    };
    let path = file.into_path().map_err(|_| "Invalid .env file path")?;
    session.attach_dotenv(path).await.map(Some)
}

pub(crate) fn file_name(path: &Path) -> Result<&str, String> {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| *name == ".env" || name.starts_with(".env.") || name.ends_with(".env"))
        .ok_or_else(|| "Choose a .env file".into())
}

pub(crate) async fn read_attached(path: &Path) -> Result<BTreeMap<String, String>, &'static str> {
    if tokio::fs::canonicalize(path).await.ok().as_deref() != Some(path) {
        return Err("The attached .env file is unavailable or moved");
    }
    read_dotenv(path)
        .await
        .map_err(|_| "Could not read the attached .env file. Check its format and permissions")
}

pub(crate) async fn read_dotenv(path: &Path) -> Result<BTreeMap<String, String>, String> {
    file_name(path)?;
    if !tokio::fs::symlink_metadata(path)
        .await
        .is_ok_and(|metadata| metadata.is_file())
    {
        return Err("The .env file is unavailable or is not a regular file".into());
    }
    let mut options = tokio::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    let file = options
        .open(path)
        .await
        .map_err(|_| "Could not open the .env file")?;
    if !file
        .metadata()
        .await
        .is_ok_and(|metadata| metadata.is_file())
    {
        return Err("The .env file is not a regular file".into());
    }
    let mut source = String::new();
    file.take(MAX_BYTES + 1)
        .read_to_string(&mut source)
        .await
        .map_err(|_| "Could not read the .env file as UTF-8")?;
    if source.len() as u64 > MAX_BYTES {
        return Err("The .env file exceeds 1 MiB".into());
    }
    parse_dotenv(&source)
}

fn parse_dotenv(source: &str) -> Result<BTreeMap<String, String>, String> {
    let mut values = BTreeMap::new();
    let mut lines = source.trim_start_matches('\u{feff}').lines().enumerate();
    while let Some((index, line)) = lines.next() {
        let line = line.trim_start();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let declaration = line
            .strip_prefix("export")
            .filter(|rest| rest.starts_with(char::is_whitespace))
            .unwrap_or(line);
        let (key, value) = declaration
            .split_once('=')
            .ok_or_else(|| format!("Expected a variable assignment on line {}", index + 1))?;
        let key = key.trim();
        let mut chars = key.chars();
        if !chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            return Err(format!("Invalid variable name on line {}", index + 1));
        }
        let value = value.trim_start();
        let value = if let Some(open @ ('\'' | '"' | '`')) = value.chars().next() {
            let mut part = &value[1..];
            let mut text = String::new();
            loop {
                if let Some(end) = quote_end(part, open) {
                    let trailing = part[end + 1..].trim_start();
                    if !trailing.is_empty() && !trailing.starts_with('#') {
                        return Err(format!(
                            "Unexpected text after a quoted value on line {}",
                            index + 1
                        ));
                    }
                    text.push_str(&part[..end]);
                    break;
                }
                text.push_str(part);
                text.push('\n');
                part = lines
                    .next()
                    .ok_or("The .env file contains an unclosed quoted value")?
                    .1;
            }
            if open == '"' {
                unescape_double_quotes(&text)
            } else {
                text
            }
        } else {
            value.split('#').next().unwrap().trim_end().to_owned()
        };
        values.insert(key.to_owned(), value);
    }
    Ok(values)
}

fn quote_end(line: &str, quote: char) -> Option<usize> {
    let mut escaped = false;
    for (index, ch) in line.char_indices() {
        if !escaped && ch == quote {
            return Some(index);
        }
        escaped = quote == '"' && ch == '\\' && !escaped;
    }
    None
}

fn unescape_double_quotes(value: &str) -> String {
    let mut result = String::new();
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => result.push('\n'),
                Some('r') => result.push('\r'),
                Some('t') => result.push('\t'),
                Some(ch @ ('"' | '\\')) => result.push(ch),
                Some(ch) => {
                    result.push('\\');
                    result.push(ch);
                }
                None => result.push('\\'),
            }
        } else {
            result.push(ch);
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::parse_dotenv;

    #[test]
    fn resolves_dotenv_literals_without_shell_expansion() {
        let source = "\u{feff}# Example\r\nexport TOKEN = \"first\nFAKE=inside\nlast # kept\"\nHOST=old\nHOST=now # comment\nEMPTY=\nLITERAL='${HOST} # kept'\nESCAPED=\"one\\n\\\"two\\\"\"";
        let values = parse_dotenv(source).unwrap();
        assert_eq!(values["TOKEN"], "first\nFAKE=inside\nlast # kept");
        assert_eq!(values["HOST"], "now");
        assert_eq!(values["EMPTY"], "");
        assert_eq!(values["LITERAL"], "${HOST} # kept");
        assert_eq!(values["ESCAPED"], "one\n\"two\"");
        assert!(!values.contains_key("FAKE"));
        assert_eq!(
            parse_dotenv("TOKEN='secret").unwrap_err(),
            "The .env file contains an unclosed quoted value"
        );
        assert_eq!(
            parse_dotenv("bad name=secret").unwrap_err(),
            "Invalid variable name on line 1"
        );
    }
}
