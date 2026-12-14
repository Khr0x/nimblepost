use crate::{BundledEnvironmentRevision, Document, DocumentKind, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{
    Value,
    ser::{CharEscape, CompactFormatter, Formatter},
};
use std::{
    fmt::Write as _,
    fs,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    str::FromStr,
};
use yaml_edit::AsYaml;
use yaml_edit::path::YamlPath;

/// Serialize revision checks and file replacement across Desktop and MCP processes.
pub(crate) fn writer_lock() -> std::io::Result<fs::File> {
    let cache =
        dirs::cache_dir().ok_or_else(|| std::io::Error::other("No user cache directory"))?;
    let directory = cache.join("dev.nimblepost.desktop");
    fs::create_dir_all(&directory)?;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(directory.join("storage.lock"))?;
    file.lock()?;
    Ok(file)
}
/// Maximum number of ordered field edits accepted for a single document.
pub const MAX_DRAFT_EDITS: usize = 1024;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FieldEdit {
    pub path: Vec<String>,
    /// None (JSON null over IPC) removes the addressed node.
    pub value: Option<Value>,
}

impl Document {
    /// Rebuild a generated request from a value or the exact JSON carried by Desktop.
    pub fn from_request_draft(
        path: impl Into<PathBuf>,
        value: Value,
        edits: &[FieldEdit],
    ) -> Result<Self> {
        let path = path.into();
        let value = match value {
            Value::String(source) => crate::json::JsonReader::parse(source.as_bytes())
                .map_err(|_| Error::config(&path, "request", "Invalid draft JSON"))?,
            value => value,
        };
        if !value.is_object() {
            return Err(Error::config(path, "yaml", "The root must be an object"));
        }
        let mut draft = Self {
            path,
            source: String::new(),
            value,
            backing: None,
        };
        draft.check_edit_count(edits)?;
        let kind = DocumentKind::HttpRequest;
        if !edits.is_empty() {
            let before = draft.validation_signatures(kind);
            for edit in edits {
                apply_field_edit(&draft.path, kind, &mut draft.value, edit)?;
            }
            if !draft.validation_signatures(kind).is_subset(&before) {
                return Err(draft.error("edits", "The edit introduces schema errors"));
            }
        }
        Self::from_generated_value(draft.path, &draft.value)
    }

    pub(crate) fn from_generated_value(path: PathBuf, value: &Value) -> Result<Self> {
        let mut source = value.to_string();
        compact_generated_yaml(&mut source, value);
        Self::from_generated_yaml(path, source, value)
    }

    pub(crate) fn from_generated_yaml(
        path: PathBuf,
        source: String,
        value: &Value,
    ) -> Result<Self> {
        let document = Self::from_yaml(path, source)?;
        if document.value() != value {
            return Err(document.error("yaml", "The generated YAML would change document values"));
        }
        Ok(document)
    }

    fn check_edit_count(&self, edits: &[FieldEdit]) -> Result<()> {
        if edits.len() > MAX_DRAFT_EDITS {
            return Err(self.error("edits", "You can save up to 1,024 edits at once"));
        }
        Ok(())
    }

    pub fn edited(&self, kind: DocumentKind, edits: &[FieldEdit]) -> Result<Self> {
        self.check_edit_count(edits)?;
        if edits.is_empty() {
            return Ok(self.clone());
        }
        let mut expected = self.value.clone();
        let edited = if let Some(backing) = &self.backing {
            for edit in edits {
                apply_field_edit(self.path(), kind, &mut expected, edit)?;
            }
            if expected == self.value {
                return Ok(self.clone());
            }
            let mut edited = Self::from_generated_value(self.path.clone(), &expected)?;
            edited.backing = Some(backing.with_edits(edits));
            edited
        } else {
            let source = self.edit_yaml(&mut expected, kind, "", edits)?;
            if expected == self.value {
                return Ok(self.clone());
            }
            Self::from_yaml(self.path.clone(), source)?
        };
        if edited.value != expected {
            return Err(self.error(
                "yaml",
                "The edit would change other values and cannot be saved",
            ));
        }
        if !edited
            .validation_signatures(kind)
            .is_subset(&self.validation_signatures(kind))
        {
            return Err(self.error("edits", "The edit introduces schema errors"));
        }
        if edits.iter().any(|edit| {
            edit.path
                .get(..2)
                .is_some_and(|fields| fields == ["request", "scripts"])
        }) && edited.value["request"]["scripts"]
            .as_array()
            .is_some_and(|rows| rows.len() > crate::scripts::MAX_SCRIPTS)
        {
            return Err(edited.error("request.scripts", "Use at most eight request scripts"));
        }
        if edits.iter().any(|edit| {
            edit.path
                .get(..3)
                .is_some_and(|fields| fields == ["extensions", "nimblepost", "assertions"])
        }) {
            crate::assertions::Assertion::parse(
                &edited,
                &edited.value["extensions"]["nimblepost"]["assertions"],
                "extensions.nimblepost.assertions",
                0,
            )?;
        }
        Ok(edited)
    }

    pub(crate) fn edit_yaml(
        &self,
        expected: &mut Value,
        kind: DocumentKind,
        prefix: &str,
        edits: &[FieldEdit],
    ) -> Result<String> {
        self.edit_yaml_with(expected, prefix, edits, |expected, edit| {
            apply_field_edit(self.path(), kind, expected, edit)
        })
    }

    pub(crate) fn edit_environment_structure(
        &self,
        expected: &mut Value,
        edit: FieldEdit,
    ) -> Result<String> {
        self.edit_yaml_with(expected, "", &[edit], |expected, edit| {
            change_value(expected, &edit.path, edit.value.as_ref())
                .map_err(|_| self.error("config.environments", "Invalid environment structure"))
        })
    }

    fn edit_yaml_with(
        &self,
        expected: &mut Value,
        prefix: &str,
        edits: &[FieldEdit],
        apply: impl Fn(&mut Value, &FieldEdit) -> Result<()>,
    ) -> Result<String> {
        let mut syntax = yaml_edit::YamlFile::from_str(self.original())
            .map_err(|_| self.error("yaml", "This YAML cannot be edited safely"))?;
        if syntax.to_string() != self.original() {
            return Err(self.error(
                "yaml",
                "The editor cannot preserve this document byte for byte",
            ));
        }
        for edit in edits {
            let tree = syntax
                .document()
                .ok_or_else(|| self.error("yaml", "Document is missing"))?;
            let before = expected.clone();
            apply(expected, edit)?;
            if *expected == before {
                continue;
            }
            let mut path = prefix.to_owned();
            for segment in &edit.path {
                if segment.bytes().all(|b| b.is_ascii_digit()) {
                    path.push_str(&format!("[{segment}]"));
                } else {
                    if !path.is_empty() {
                        path.push('.');
                    }
                    path.push_str(segment);
                }
            }
            if let Some(value) = &edit.value {
                // Existing values are replaced only at their exact CST span. Preserve
                // trailing trivia: block scalars/collections own the next line separator.
                let existing = tree.try_get_path(&path).ok();
                let is_new = existing.is_none();
                let node = if let Some(node) = existing {
                    node
                } else {
                    // yaml-edit 0.3.2 misindents inserted collections. Create a scalar
                    // slot, then insert a JSON flow value (valid YAML 1.2) at its span.
                    tree.try_set_path(&path, yaml_edit::YamlValue::parse_raw("null"))
                        .map_err(|_| self.error("edits.path", "Could not create the node"))?;
                    tree.try_get_path(&path)
                        .map_err(|_| self.error("edits.path", "Inserted node is missing"))?
                };
                let range = node
                    .as_node()
                    .ok_or_else(|| self.error("edits.path", "Node position is missing"))?
                    .text_range();
                let mut rendered = syntax.to_string();
                let start = usize::from(range.start());
                let end = usize::from(range.end());
                let old = &rendered[start..end];
                let trivia = &old[old.trim_end().len()..];
                let mut replacement = value.to_string();
                let budget =
                    crate::collection::MAX_YAML_BYTES.saturating_sub(rendered.len() - old.len());
                if replacement.len() + trivia.len() > budget
                    && let Some(text) = value.as_str()
                {
                    replacement = quote_yaml_string(text);
                }
                let compact = if replacement.len() + trivia.len() > budget
                    && let Some(text) = value.as_str()
                {
                    let block_mapping = path.rsplit_once('.').is_some_and(|(parent, _)| {
                        tree.try_get_path(parent).ok().is_some_and(|node| {
                            node.as_mapping()
                                .is_some_and(|mapping| !mapping.is_flow_style())
                        })
                    });
                    compact_text_patch(
                        self.path(),
                        text,
                        &rendered,
                        start..end,
                        block_mapping,
                        budget,
                    )
                } else {
                    None
                };
                if let Some(compact) = compact {
                    replacement = compact;
                } else {
                    replacement.push_str(trivia);
                }
                // The library omits a separator after an appended block-sequence item.
                if is_new
                    && edit
                        .path
                        .last()
                        .is_some_and(|part| part.parse::<usize>().is_ok())
                    && rendered[end..].starts_with(' ')
                {
                    replacement.push('\n');
                }
                rendered.replace_range(start..end, &replacement);
                syntax = yaml_edit::YamlFile::from_str(&rendered)
                    .map_err(|_| self.error("yaml", "The edit cannot be preserved"))?;
            } else {
                if let Some(index) = edit.path.last().and_then(|part| part.parse::<usize>().ok()) {
                    let parent = path.rsplit_once('[').unwrap().0;
                    tree.try_get_path(parent)
                        .ok()
                        .and_then(|node| node.as_sequence().cloned())
                        .and_then(|sequence| sequence.remove(index))
                        .ok_or_else(|| self.error("edits.path", "Could not remove the row"))?;
                } else {
                    tree.try_remove_path(&path)
                        .map_err(|_| self.error("edits.path", "Could not remove the node"))?;
                }
            }
        }
        Ok(syntax.to_string())
    }
}

fn apply_field_edit(
    path: &Path,
    kind: DocumentKind,
    value: &mut Value,
    edit: &FieldEdit,
) -> Result<()> {
    let fields: Vec<&str> = edit.path.iter().map(String::as_str).collect();
    if !allowed(kind, &fields) {
        return Err(Error::config(
            path,
            "edits.path",
            "This field cannot be edited in this version",
        ));
    }
    if let (["request", "settings", "http", field] | ["settings", field], Some(value)) =
        (fields.as_slice(), edit.value.as_ref())
        && value != "inherit"
    {
        let issue = match *field {
            "timeout" if matches!(value.as_u64(), None | Some(0)) => {
                Some("Set a positive integer in milliseconds or inherit the timeout")
            }
            "followRedirects" if !value.is_boolean() => {
                Some("Set a boolean or inherit the redirect policy")
            }
            "maxRedirects" if value.as_u64().is_none_or(|limit| limit > 20) => {
                Some("Set an integer from 0 to 20 or inherit the redirect limit")
            }
            _ => None,
        };
        if let Some(message) = issue {
            return Err(Error::config(path, edit.path.join("."), message));
        }
    }
    if let Some(value) = edit.value.as_ref() {
        let code = match fields.as_slice() {
            [scope @ ("request" | "runtime"), "scripts", _] => {
                let hook = value["type"].as_str();
                if !(matches!(hook, Some("before-request" | "after-response"))
                    || (*scope == "runtime" && hook == Some("tests")))
                {
                    return Err(Error::config(
                        path,
                        edit.path.join("."),
                        "Choose an HTTP request script hook",
                    ));
                }
                Some(&value["code"])
            }
            ["request" | "runtime", "scripts", _, "code"] => Some(value),
            _ => None,
        };
        if code.is_some_and(|code| {
            code.as_str()
                .is_none_or(|code| code.len() > crate::scripts::SCRIPT_BYTES)
        }) {
            return Err(Error::config(
                path,
                edit.path.join("."),
                "Use script source up to 32 KiB",
            ));
        }
    }
    change_value(value, &edit.path, edit.value.as_ref())
        .map_err(|_| Error::config(path, "edits.path", "Invalid path or index"))
}

pub(crate) fn compact_generated_yaml(source: &mut String, value: &Value) {
    if source.len() > crate::collection::MAX_YAML_BYTES {
        // YAML scalars can represent text with fewer escapes than JSON.
        source.clear();
        write_draft_yaml(source, value, 0);
    }
}

fn write_draft_yaml(output: &mut String, value: &Value, indent: usize) {
    match value {
        Value::Object(entries) if !entries.is_empty() => {
            output.push('\n');
            for (key, value) in entries {
                let quoted = serde_json::to_string(key).unwrap();
                if quoted.chars().count() > 1024 {
                    writeln!(output, "{:indent$}? {quoted}", "").unwrap();
                    write!(output, "{:indent$}:", "").unwrap();
                } else {
                    write!(output, "{:indent$}{quoted}:", "").unwrap();
                }
                write_draft_yaml(output, value, indent + 1);
            }
        }
        Value::Array(items) if !items.is_empty() => {
            output.push('\n');
            for item in items {
                write!(output, "{:indent$}-", "").unwrap();
                write_draft_yaml(output, item, indent + 1);
            }
        }
        Value::String(text) => {
            output.push(' ');
            write_yaml_string(output, text, indent);
        }
        _ => writeln!(output, " {value}").unwrap(),
    }
}

pub(crate) fn write_yaml_string(output: &mut String, text: &str, indent: usize) {
    let quoted = quote_yaml_string(text);
    if !write_block_scalar(output, text, indent, quoted.len()) {
        writeln!(output, "{quoted}").unwrap();
    }
}

fn quote_yaml_string(text: &str) -> String {
    struct YamlStringFormatter;

    impl Formatter for YamlStringFormatter {
        fn write_char_escape<W: Write + ?Sized>(
            &mut self,
            writer: &mut W,
            escape: CharEscape,
        ) -> std::io::Result<()> {
            match escape {
                CharEscape::Tab => writer.write_all(b"\t"),
                CharEscape::AsciiControl(byte) => write!(writer, "\\x{byte:02x}"),
                escape => CompactFormatter.write_char_escape(writer, escape),
            }
        }
    }

    let mut serializer = serde_json::Serializer::with_formatter(Vec::new(), YamlStringFormatter);
    text.serialize(&mut serializer).unwrap();
    String::from_utf8(serializer.into_inner()).unwrap()
}

fn printable_yaml_text(ch: char) -> bool {
    (matches!(ch, '\n' | '\t' | '\u{0085}') || !ch.is_control())
        && !matches!(ch, '\u{fffe}' | '\u{ffff}')
}

fn write_block_scalar(output: &mut String, text: &str, indent: usize, limit: usize) -> bool {
    let lines = text.split_inclusive('\n');
    let content_len = text.len() + lines.clone().filter(|line| *line != "\n").count() * indent;
    let needs_newline = !text.is_empty() && !text.ends_with('\n');
    if content_len + 4 + usize::from(needs_newline) > limit
        || !text.chars().all(printable_yaml_text)
    {
        return false;
    }
    let chomp = if text.ends_with('\n') { '+' } else { '-' };
    writeln!(output, "|1{chomp}").unwrap();
    for line in lines {
        if line == "\n" {
            output.push('\n');
        } else {
            write!(output, "{:indent$}{line}", "").unwrap();
        }
        if !line.ends_with('\n') {
            output.push('\n');
        }
    }
    true
}

fn compact_text_patch(
    path: &Path,
    text: &str,
    source: &str,
    span: std::ops::Range<usize>,
    block_mapping: bool,
    budget: usize,
) -> Option<String> {
    let old = &source[span.clone()];
    let before = source[..span.start].rsplit('\n').next().unwrap_or_default();
    let after = &source[span.end..];
    let was_block = old.starts_with(['|', '>']);
    let next_line = after.starts_with(['\n', '\r']);
    let mut key = before.trim_start_matches(' ');
    while let Some(item) = key.strip_prefix("- ") {
        key = item.trim_start_matches(' ');
    }
    let indent = before.len() - key.len() + 1;
    if block_mapping
        && before.trim_end().ends_with(':')
        && (was_block || next_line || after.is_empty())
    {
        let mut block = String::new();
        if write_block_scalar(&mut block, text, indent, budget + usize::from(next_line)) {
            if was_block
                && let Some((_, comment)) =
                    old.lines().next().and_then(|header| header.split_once('#'))
            {
                block.insert_str(3, &format!(" #{comment}"));
            }
            if next_line {
                block.pop();
            }
            if block.len() <= budget {
                return Some(block);
            }
        }
    }
    let trivia = &old[old.trim_end().len()..];
    let limit = budget.checked_sub(trivia.len())?;
    if text.len() > limit || !text.chars().all(printable_yaml_text) {
        return None;
    }
    let quoted_len = text.len() + text.bytes().filter(|byte| *byte == b'\'').count() + 2;

    if quoted_len <= limit
        && let Some(mut quoted) = folded_flow_scalar(text, indent, limit, true)
    {
        quoted.push_str(trivia);
        return Some(quoted);
    }
    let mut plain = folded_flow_scalar(text, indent, limit, false)?;
    // The parser checks both the flow syntax and the implicit type of a plain scalar.
    let parsed = crate::collection::parse_yaml(path, &format!("[{plain}]")).ok()?;
    let items = parsed.as_array()?;
    if items.len() != 1 || items[0].as_str() != Some(text) {
        return None;
    }
    plain.push_str(trivia);
    Some(plain)
}

fn folded_flow_scalar(text: &str, indent: usize, limit: usize, quoted: bool) -> Option<String> {
    let mut scalar = String::with_capacity(text.len());
    if quoted {
        scalar.push('\'');
    }
    let mut continuation = false;
    let mut lines = text.split('\n').peekable();
    while let Some(line) = lines.next() {
        let more = lines.peek().is_some();
        // YAML flow folding trims spaces and tabs next to physical line breaks.
        if (continuation && line.starts_with([' ', '\t'])) || (more && line.ends_with([' ', '\t']))
        {
            return None;
        }
        if continuation && (!line.is_empty() || !more) {
            if scalar.len() + indent > limit {
                return None;
            }
            write!(scalar, "{:indent$}", "").unwrap();
        }
        if quoted {
            scalar.push_str(&line.replace('\'', "''"));
        } else {
            scalar.push_str(line);
        }
        if more {
            // One extra physical break per run preserves the logical line breaks.
            if !continuation || !line.is_empty() {
                scalar.push('\n');
            }
            scalar.push('\n');
            continuation = true;
        }
        if scalar.len() > limit {
            return None;
        }
    }
    if quoted {
        scalar.push('\'');
    }
    (scalar.len() <= limit).then_some(scalar)
}

fn allowed(kind: DocumentKind, fields: &[&str]) -> bool {
    let scope = matches!(kind, DocumentKind::Collection | DocumentKind::Folder);
    match fields {
        ["info", "summary" | "version"] if kind == DocumentKind::Collection => true,
        ["info", "description"] | ["info", "description", "content"]
            if kind == DocumentKind::Folder =>
        {
            true
        }
        ["docs"] | ["docs", "content"] if scope => true,
        ["request", "scripts", index] | ["request", "scripts", index, "code"] if scope => {
            index.parse::<usize>().is_ok()
        }
        ["extensions", "nimblepost", "assertions", rest @ ..] if scope => {
            row_path(rest, &["expression", "operator", "value", "disabled"])
        }
        [
            "request",
            "settings",
            "http",
            "timeout" | "followRedirects" | "maxRedirects",
        ] if matches!(kind, DocumentKind::Collection | DocumentKind::Folder) => true,
        ["request", "headers", rest @ ..]
            if matches!(kind, DocumentKind::Collection | DocumentKind::Folder) =>
        {
            row_path(rest, &["name", "value", "disabled"]) || row_options_path(rest)
        }
        ["request", "auth"]
        | [
            "request",
            "auth",
            "type" | "username" | "password" | "token" | "key" | "value" | "placement",
        ] if matches!(kind, DocumentKind::Collection | DocumentKind::Folder) => true,
        ["request", "variables", rest @ ..]
            if matches!(kind, DocumentKind::Collection | DocumentKind::Folder) =>
        {
            row_path(rest, &["name", "value", "disabled"])
                || matches!(rest, [index, "value", "type" | "data"] if index.parse::<usize>().is_ok())
                || row_options_path(rest)
        }
        ["info", "name"] | ["http", "method" | "url" | "auth" | "body"]
            if kind == DocumentKind::HttpRequest =>
        {
            true
        }
        [
            "http",
            "auth",
            "type" | "username" | "password" | "token" | "key" | "value" | "placement",
        ] if kind == DocumentKind::HttpRequest => true,
        ["http", "body", "type" | "data"] if kind == DocumentKind::HttpRequest => true,
        ["http", "headers" | "params", rest @ ..] if kind == DocumentKind::HttpRequest => {
            row_path(rest, &["name", "value", "disabled", "type"]) || row_options_path(rest)
        }
        ["settings", "timeout" | "followRedirects" | "maxRedirects"]
            if kind == DocumentKind::HttpRequest =>
        {
            true
        }
        ["runtime", "scripts", index] | ["runtime", "scripts", index, "code"]
            if kind == DocumentKind::HttpRequest =>
        {
            index.parse::<usize>().is_ok()
        }
        ["runtime", "assertions", rest @ ..] if kind == DocumentKind::HttpRequest => {
            row_path(rest, &["expression", "operator", "value", "disabled"])
        }
        ["runtime", "variables", rest @ ..] if kind == DocumentKind::HttpRequest => {
            variable_path(rest) || row_options_path(rest)
        }
        ["name" | "color"] if kind == DocumentKind::Environment => true,
        ["variables", rest @ ..] if kind == DocumentKind::Environment => {
            variable_path(rest)
                || matches!(rest, [index, "description"] | [index, "description", "content"] if index.parse::<usize>().is_ok())
        }
        _ => false,
    }
}
fn row_path(path: &[&str], fields: &[&str]) -> bool {
    match path {
        [] => true,
        [index] => index.parse::<usize>().is_ok(),
        [index, field] => index.parse::<usize>().is_ok() && fields.contains(field),
        _ => false,
    }
}
fn variable_path(path: &[&str]) -> bool {
    row_path(path, &["name", "value", "disabled", "secret", "type"])
        || matches!(path, [index, "value", "type" | "data"] if index.parse::<usize>().is_ok())
}

fn row_options_path(path: &[&str]) -> bool {
    matches!(path, [index, "required" | "sensitive" | "description"] | [index, "description", "content"] if index.parse::<usize>().is_ok())
}

fn change_value(
    node: &mut Value,
    path: &[String],
    value: Option<&Value>,
) -> std::result::Result<(), ()> {
    let (first, tail) = path.split_first().ok_or(())?;
    if let Some(object) = node.as_object_mut() {
        if tail.is_empty() {
            if let Some(value) = value {
                object.insert(first.clone(), value.clone());
            } else {
                object.remove(first);
            }
        } else {
            let child = object.entry(first).or_insert_with(|| {
                if tail[0].parse::<usize>().is_ok() {
                    Value::Array(vec![])
                } else {
                    serde_json::json!({})
                }
            });
            change_value(child, tail, value)?;
        }
    } else if let Some(array) = node.as_array_mut() {
        let index: usize = first.parse().map_err(|_| ())?;
        if tail.is_empty() {
            if let Some(value) = value {
                if index == array.len() {
                    array.push(value.clone());
                } else {
                    *array.get_mut(index).ok_or(())? = value.clone();
                }
            } else {
                if index >= array.len() {
                    return Err(());
                }
                array.remove(index);
            }
        } else {
            change_value(array.get_mut(index).ok_or(())?, tail, value)?;
        }
    } else {
        return Err(());
    }
    Ok(())
}

fn conflict(path: &Path, temporary: Option<PathBuf>) -> Error {
    Error::Conflict {
        path: path.into(),
        temporary,
    }
}
fn check_revision(original: &Document) -> Result<fs::Metadata> {
    let path = original.path();
    let metadata = fs::symlink_metadata(path).map_err(|_| conflict(path, None))?;
    if !metadata.is_file()
        || fs::canonicalize(path).ok().as_deref() != Some(path)
        || fs::read(path).ok().as_deref() != Some(original.original().as_bytes())
    {
        return Err(conflict(path, None));
    }
    Ok(metadata)
}

/// Atomically replace one opened document, preserving permissions and checking its original bytes twice.
pub async fn save_document(original: Document, edited: Document) -> Result<Document> {
    tokio::task::spawn_blocking(move || {
        let _writer = writer_lock().map_err(|e| Error::io("storage.lock", e))?;
        if original.path() != edited.path() {
            return Err(original.error("path", "The document destination changed"));
        }
        if original.backing.is_some() {
            crate::bundled::save(original, edited)
        } else {
            if original.value()["name"] != edited.value()["name"]
                && let Some(dir) = original.path().parent()
                && dir.file_name().is_some_and(|name| name == "environments")
            {
                check_revision(&original)?;
                check_environment_name(dir, edited.value()["name"].as_str().unwrap_or_default())?;
            }
            save_atomic(original, edited)
        }
    })
    .await
    .map_err(|_| Error::config("", "save", "Could not complete the save"))?
}

pub(crate) fn save_atomic(original: Document, edited: Document) -> Result<Document> {
    let metadata = check_revision(&original)?;
    if original.original() == edited.original() {
        return Ok(original);
    }
    if metadata.permissions().readonly() {
        return Err(Error::io(
            original.path(),
            std::io::ErrorKind::PermissionDenied.into(),
        ));
    }
    let path = original.path();
    let mut temporary = tempfile::Builder::new()
        .prefix(".nimblepost-")
        .tempfile_in(path.parent().unwrap())
        .map_err(|e| Error::io(path, e))?;
    temporary
        .as_file()
        .set_permissions(metadata.permissions())
        .map_err(|e| Error::io(path, e))?;
    temporary
        .write_all(edited.original().as_bytes())
        .map_err(|e| Error::io(path, e))?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|e| Error::io(path, e))?;
    if check_revision(&original).is_err() {
        let (_, recovery) = temporary.keep().map_err(|e| Error::io(path, e.error))?;
        return Err(conflict(path, Some(recovery)));
    }
    temporary
        .persist(path)
        .map_err(|e| Error::io(path, e.error))?;
    #[cfg(unix)]
    fs::File::open(path.parent().unwrap())
        .and_then(|file| file.sync_all())
        .map_err(|_| {
            original.error(
                "save",
                "File replaced, but the directory could not be synced",
            )
        })?;
    Ok(edited)
}

pub async fn create_environment(root: PathBuf, name: String) -> Result<Document> {
    write_environment(root, name, None)
        .await
        .map(|(document, _)| document)
}

pub async fn duplicate_environment(
    root: PathBuf,
    name: String,
    original: Document,
) -> Result<Document> {
    write_environment(root, name, Some(original))
        .await
        .map(|(document, _)| document)
}

/// Create or duplicate an environment and report the exact bundled write, if any.
pub async fn write_environment(
    root: PathBuf,
    name: String,
    original: Option<Document>,
) -> Result<(Document, Option<BundledEnvironmentRevision>)> {
    let mut value = original
        .as_ref()
        .map(|doc| doc.value().clone())
        .unwrap_or_else(|| serde_json::json!({"variables": []}));
    if let Some(fields) = value.as_object_mut() {
        fields.remove("externalSecrets");
        fields.remove("dotEnvFilePath");
        fields.remove("clientCertificates");
    }
    write_environment_value(root, name, original, value).await
}

pub async fn import_environment(
    root: PathBuf,
    source: Document,
) -> Result<(Document, Option<BundledEnvironmentRevision>)> {
    source.validate(DocumentKind::Environment)?;
    let name = source.value()["name"].as_str().unwrap().to_owned();
    write_environment_value(root, name, None, portable_environment(&source)).await
}

pub async fn create_environment_from_keys(
    root: PathBuf,
    name: String,
    keys: Vec<String>,
) -> Result<(Document, Option<BundledEnvironmentRevision>)> {
    let mut seen = std::collections::BTreeSet::new();
    let mut variables = Vec::new();
    for key in keys {
        if crate::environment::validate_name(&key).is_err() || !seen.insert(key.clone()) {
            return Err(Error::config(
                &root,
                "variables",
                "Invalid or duplicate variable name",
            ));
        }
        variables.push(serde_json::json!({"name": key, "secret": true, "type": "string"}));
    }
    write_environment_value(
        root,
        name,
        None,
        serde_json::json!({"variables": variables}),
    )
    .await
}

fn check_environment_name(directory: &Path, name: &str) -> Result<()> {
    if name.is_empty() {
        return Err(Error::config(
            directory,
            "name",
            "Environment name cannot be empty",
        ));
    }
    for entry in fs::read_dir(directory).map_err(|e| Error::io(directory, e))? {
        let entry = entry.map_err(|e| Error::io(directory, e))?;
        let path = entry.path();
        if !crate::workspace::is_yaml(&path)
            || !entry
                .file_type()
                .map_err(|e| Error::io(&path, e))?
                .is_file()
        {
            continue;
        }
        let source = fs::File::open(&path).map_err(|e| Error::io(&path, e))?;
        let mut text = String::new();
        source
            .take((crate::collection::MAX_YAML_BYTES + 1) as u64)
            .read_to_string(&mut text)
            .map_err(|e| Error::io(&path, e))?;
        let doc = Document::from_yaml(&path, text)?;
        if doc.value()["name"] == name {
            return Err(doc.error("name", "Environment name is already used"));
        }
    }
    Ok(())
}

async fn write_environment_value(
    root: PathBuf,
    name: String,
    original: Option<Document>,
    mut value: Value,
) -> Result<(Document, Option<BundledEnvironmentRevision>)> {
    let root = tokio::fs::canonicalize(&root)
        .await
        .map_err(|e| Error::io(&root, e))?;
    if name.trim() != name
        || name.is_empty()
        || name.chars().count() > 128
        || name.chars().any(char::is_control)
        || name.contains(['/', '\\'])
    {
        return Err(Error::config(
            &root,
            "name",
            "Use 1–128 characters without slashes or leading/trailing whitespace",
        ));
    }
    let collection = crate::collection::optional_collection(&root).await?;
    tokio::task::spawn_blocking(move || {
        let _writer = writer_lock().map_err(|e| Error::io("storage.lock", e))?;
        let bundled = collection
            .as_ref()
            .filter(|doc| doc.value()["bundled"] == true);
        if let Some(original) = original.as_ref() {
            if let Some(collection) = bundled {
                let current = crate::bundled::environment(
                    collection,
                    original.value()["name"].as_str().unwrap_or_default(),
                )?;
                if !current.same_revision(original) {
                    return Err(conflict(collection.path(), None));
                }
            } else {
                check_environment_path(&root, original)?;
                check_revision(original)?;
            }
        }
        value["name"] = Value::String(name.clone());
        if let Some(collection) = bundled {
            return crate::bundled::append_environment(collection, value)
                .map(|(document, revision)| (document, Some(revision)));
        }
        let directory = root.join("environments");
        match fs::create_dir(&directory) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(Error::io(&directory, e)),
        }
        if fs::canonicalize(&directory).ok().as_ref() != Some(&directory) {
            return Err(Error::config(
                directory,
                "path",
                "Environment directory must be inside the collection",
            ));
        }
        check_environment_name(&directory, &name)?;
        // Display names need not be valid portable file stems.
        let file_name = if validate_new_name(&root, &name, &name).is_ok()
            && !directory.join(format!("{name}.yml")).exists()
        {
            name.clone()
        } else {
            let unique = tempfile::Builder::new()
                .prefix("environment-")
                .tempfile_in(&directory)
                .map_err(|e| Error::io(&directory, e))?;
            unique
                .path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        };
        let doc =
            Document::from_generated_value(directory.join(format!("{file_name}.yml")), &value)?;
        doc.validate(DocumentKind::Environment)?;
        write_new_document(&doc)?;
        Ok((doc, None))
    })
    .await
    .map_err(|_| Error::config("", "environment", "Could not write the environment"))?
}

/// Export the portable fields of a saved environment to a new YAML file.
pub async fn export_environment(original: Document, path: PathBuf) -> Result<()> {
    original.validate(DocumentKind::Environment)?;
    if !path.is_absolute() || !crate::workspace::is_yaml(&path) {
        return Err(Error::config(
            path,
            "fileName",
            "Choose a .yml or .yaml file",
        ));
    }
    let value = portable_environment(&original);
    let document = Document::from_generated_value(path, &value)?;
    document.validate(DocumentKind::Environment)?;
    tokio::task::spawn_blocking(move || write_new_document(&document))
        .await
        .map_err(|_| Error::config("", "environment", "Could not export the environment"))?
}

fn portable_environment(document: &Document) -> Value {
    let mut value = document.value().clone();
    value
        .as_object_mut()
        .unwrap()
        .retain(|key, _| matches!(key.as_str(), "name" | "color" | "description" | "variables"));
    if let Some(variables) = value.get_mut("variables").and_then(Value::as_array_mut) {
        for variable in variables {
            if variable["secret"] == true {
                variable.as_object_mut().unwrap().remove("value");
            }
        }
    }
    value
}

fn check_environment_path(root: &Path, original: &Document) -> Result<()> {
    if original.backing.is_some()
        || original.path().parent() != Some(root.join("environments").as_path())
    {
        return Err(original.error("path", "Select an environment inside this collection"));
    }
    Ok(())
}

pub async fn delete_environment(root: PathBuf, original: Document) -> Result<()> {
    delete_environment_with_revision(root, original)
        .await
        .map(|_| ())
}

/// Delete an environment and report the exact bundled write, if any.
pub async fn delete_environment_with_revision(
    root: PathBuf,
    original: Document,
) -> Result<Option<BundledEnvironmentRevision>> {
    let root = tokio::fs::canonicalize(&root)
        .await
        .map_err(|e| Error::io(&root, e))?;
    let collection = crate::collection::optional_collection(&root).await?;
    tokio::task::spawn_blocking(move || {
        let _writer = writer_lock().map_err(|e| Error::io("storage.lock", e))?;
        if let Some(collection) = collection.filter(|doc| doc.value()["bundled"] == true) {
            return crate::bundled::delete_environment(&collection, original).map(Some);
        }
        check_environment_path(&root, &original)?;
        check_revision(&original)?;
        fs::remove_file(original.path()).map_err(|e| Error::io(original.path(), e))?;
        Ok(None)
    })
    .await
    .map_err(|_| Error::config("", "environment", "Could not delete the environment"))?
}

/// Explicitly create missing folder metadata; never replace a file that appeared meanwhile.
pub async fn create_folder_defaults(
    root: PathBuf,
    folder: PathBuf,
    edits: Vec<FieldEdit>,
) -> Result<Document> {
    let scope = crate::load_defaults(&root, &folder).await?;
    if !scope.missing {
        return Err(scope.document.error(
            "folder",
            "The defaults file already exists. Reload from disk.",
        ));
    }
    let document = scope.document.edited(DocumentKind::Folder, &edits)?;
    document.validate(DocumentKind::Folder)?;
    tokio::task::spawn_blocking(move || {
        let _writer = writer_lock().map_err(|e| Error::io("storage.lock", e))?;
        write_new_document(&document)?;
        Ok(document)
    })
    .await
    .map_err(|_| Error::config("", "folder", "Could not create the defaults file"))?
}

fn write_new_document(doc: &Document) -> Result<()> {
    write_new_with_permissions(doc, None)
}

fn write_new_with_permissions(doc: &Document, permissions: Option<fs::Permissions>) -> Result<()> {
    let path = doc.path();
    let mut temporary =
        tempfile::NamedTempFile::new_in(path.parent().unwrap()).map_err(|e| Error::io(path, e))?;
    if let Some(permissions) = permissions {
        temporary
            .as_file()
            .set_permissions(permissions)
            .map_err(|e| Error::io(path, e))?;
    }
    temporary
        .write_all(doc.original().as_bytes())
        .and_then(|_| temporary.as_file().sync_all())
        .map_err(|e| Error::io(path, e))?;
    temporary.persist_noclobber(path).map_err(|e| {
        if e.error.kind() == std::io::ErrorKind::AlreadyExists {
            Error::config(
                path,
                "fileName",
                "A file with this name already exists. Choose a different name.",
            )
        } else {
            Error::io(path, e.error)
        }
    })?;
    Ok(())
}

pub(crate) fn validate_new_name(root: &Path, name: &str, file_name: &str) -> Result<()> {
    if name.trim().is_empty() || name.chars().count() > 128 || name.chars().any(char::is_control) {
        return Err(Error::config(
            root,
            "name",
            "Use a name with 1–128 characters and no control characters",
        ));
    }
    if file_name.is_empty()
        || file_name.len() > 64
        || !file_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        || ["con", "prn", "aux", "nul"].contains(&file_name.to_ascii_lowercase().as_str())
        || (file_name.len() == 4
            && ["com", "lpt"]
                .iter()
                .any(|prefix| file_name.to_ascii_lowercase().starts_with(prefix))
            && matches!(file_name.as_bytes()[3], b'1'..=b'9'))
    {
        return Err(Error::config(
            root,
            "fileName",
            "Use 1–64 ASCII letters, digits, underscores, or hyphens. Reserved names are unavailable.",
        ));
    }
    Ok(())
}

/// Create a filesystem collection in a new folder; never reuse an existing destination.
pub async fn create_collection(parent: PathBuf, name: String, folder: String) -> Result<PathBuf> {
    tokio::task::spawn_blocking(move || {
        let _writer = writer_lock().map_err(|e| Error::io("storage.lock", e))?;
        validate_new_name(&parent, &name, &folder)?;
        let parent = fs::canonicalize(&parent).map_err(|e| Error::io(&parent, e))?;
        let root = parent.join(folder);
        let doc = Document::from_yaml(
            root.join("opencollection.yml"),
            format!(
                "opencollection: \"1.0.0\"\ninfo:\n  name: {}\nbundled: false\n",
                serde_json::to_string(name.trim()).unwrap()
            ),
        )?;
        doc.validate(DocumentKind::Collection)?;
        fs::create_dir(&root).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                Error::config(
                    &root,
                    "folder",
                    "A folder with this name already exists. Choose a different name.",
                )
            } else {
                Error::io(&root, e)
            }
        })?;
        if let Err(error) = write_new_document(&doc) {
            // Only remove our still-empty folder; preserve anything another writer added.
            let _ = fs::remove_dir(&root);
            return Err(error);
        }
        Ok(root)
    })
    .await
    .map_err(|_| Error::config("", "collection", "Could not create the collection"))?
}

fn request_name(root: &Path, name: &str, file_name: &str) -> Result<()> {
    validate_new_name(root, name, file_name)?;
    if ["opencollection", "folder"].contains(&file_name.to_ascii_lowercase().as_str()) {
        return Err(Error::config(
            root,
            "fileName",
            "This name is reserved for collection metadata",
        ));
    }
    Ok(())
}

fn directory_within(root: &Path, folder: &str) -> Result<PathBuf> {
    let relative = Path::new(folder);
    if relative.is_absolute()
        || relative.components().any(|component| {
            !matches!(component, Component::Normal(_))
                || component.as_os_str().to_str().is_none_or(|name| {
                    name.starts_with('.')
                        || [
                            "environments",
                            "node_modules",
                            "scripts",
                            "fixtures",
                            "auth",
                        ]
                        .contains(&name)
                })
        })
    {
        return Err(Error::config(
            relative,
            "folder",
            "Select a folder in the collection",
        ));
    }
    let path = root.join(relative);
    let resolved = fs::canonicalize(&path).map_err(|e| Error::io(&path, e))?;
    if !resolved.starts_with(root) || resolved != path || !resolved.is_dir() {
        return Err(Error::config(
            path,
            "folder",
            "Choose a folder inside the collection that is not a link",
        ));
    }
    Ok(resolved)
}

fn validate_folder_name(root: &Path, name: &str, folder: &str) -> Result<()> {
    validate_new_name(root, name, folder)?;
    if [
        "environments",
        "node_modules",
        "scripts",
        "fixtures",
        "auth",
    ]
    .contains(&folder.to_ascii_lowercase().as_str())
    {
        return Err(Error::config(root, "folder", "Reserved folder name"));
    }
    Ok(())
}

/// Rename a directory in place, preserving all its files and metadata.
pub async fn rename_folder(root: PathBuf, folder: String, name: String) -> Result<PathBuf> {
    let root = tokio::fs::canonicalize(&root)
        .await
        .map_err(|e| Error::io(&root, e))?;
    crate::collection::require_filesystem(&root).await?;
    tokio::task::spawn_blocking(move || {
        let _writer = writer_lock().map_err(|e| Error::io("storage.lock", e))?;
        validate_folder_name(&root, &name, &name)?;
        let source = directory_within(&root, &folder)?;
        if source == root {
            return Err(Error::config(source, "folder", "Select a subfolder"));
        }
        let destination = source.parent().unwrap().join(name);
        if source == destination {
            return Ok(source);
        }
        match fs::symlink_metadata(&destination) {
            Ok(_) => {
                return Err(Error::config(
                    destination,
                    "folder",
                    "A folder with this name already exists. Choose a different name.",
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(Error::io(destination, error)),
        }
        // ponytail: path checks serialize app writes; handle-relative no-replace APIs if external writers require stronger race protection.
        fs::rename(&source, &destination).map_err(|e| Error::io(&source, e))?;
        Ok(destination)
    })
    .await
    .map_err(|_| Error::config("", "folder", "Could not rename the folder"))?
}

pub async fn create_folder(
    root: PathBuf,
    parent: String,
    name: String,
    folder: String,
) -> Result<PathBuf> {
    let root = tokio::fs::canonicalize(&root)
        .await
        .map_err(|e| Error::io(&root, e))?;
    crate::collection::require_filesystem(&root).await?;
    tokio::task::spawn_blocking(move || {
        let _writer = writer_lock().map_err(|e| Error::io("storage.lock", e))?;
        validate_folder_name(&root, &name, &folder)?;
        if Path::new(&parent).components().count() >= 64 {
            return Err(Error::config(
                &root,
                "folder",
                "Reserved folder name or maximum folder depth reached",
            ));
        }
        let path = directory_within(&root, &parent)?.join(folder);
        let doc = Document::from_yaml(
            path.join("folder.yml"),
            format!(
                "info:\n  name: {}\n  type: folder\n",
                serde_json::to_string(name.trim()).unwrap()
            ),
        )?;
        doc.validate(DocumentKind::Folder)?;
        crate::workspace::check_capacity(&root, crate::workspace::EntryKind::Folder)?;
        fs::create_dir(&path).map_err(|e| Error::io(&path, e))?;
        if let Err(error) = write_new_document(&doc) {
            let _ = fs::remove_dir(&path);
            return Err(error);
        }
        Ok(path)
    })
    .await
    .map_err(|_| Error::config("", "folder", "Could not create the folder"))?
}

pub fn suggested_request_filename(root: &Path, name: &str) -> String {
    let stem = name
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join("-")
        .to_ascii_lowercase();
    let stem = stem.chars().take(56).collect::<String>();
    if stem.is_empty() {
        "request".into()
    } else if request_name(root, name, &stem).is_err() {
        format!("request-{stem}")
    } else {
        stem
    }
}

/// Create a request in an existing collection folder with an exclusive, validated YAML write.
pub async fn create_request(
    root: PathBuf,
    folder: String,
    name: String,
    file_name: String,
    method: String,
    url: String,
) -> Result<Document> {
    create_request_with_edits(root, folder, name, file_name, method, url, Vec::new()).await
}

/// Validate the entire draft before the exclusive first write.
pub async fn create_request_with_edits(
    root: PathBuf,
    folder: String,
    name: String,
    file_name: String,
    method: String,
    url: String,
    edits: Vec<FieldEdit>,
) -> Result<Document> {
    if reqwest::Method::from_bytes(method.as_bytes()).is_err() {
        return Err(Error::config(&root, "method", "Invalid HTTP method"));
    }
    if url.len() > 8192 || url.chars().any(char::is_control) {
        return Err(Error::config(
            &root,
            "url",
            "URL must be at most 8,192 bytes and contain no control characters",
        ));
    }
    let source = format!(
        "info:\n  name: {}\n  type: http\nhttp:\n  method: {}\n  url: {}\n",
        serde_json::to_string(name.trim()).unwrap(),
        serde_json::to_string(&method).unwrap(),
        serde_json::to_string(url.trim()).unwrap()
    );
    create_request_from_source(
        root,
        folder,
        name,
        file_name,
        move |path| Document::from_yaml(path, source),
        edits,
        true,
    )
    .await
}

/// Save the complete configuration of an untitled or recovered request.
pub async fn create_request_from_draft(
    root: PathBuf,
    folder: String,
    name: String,
    value: Value,
) -> Result<Document> {
    create_request_from_draft_with_edits(root, folder, name, value, vec![]).await
}

pub async fn create_request_from_draft_with_edits(
    root: PathBuf,
    folder: String,
    name: String,
    value: Value,
    edits: Vec<FieldEdit>,
) -> Result<Document> {
    create_request_from_source(
        root,
        folder,
        name,
        String::new(),
        move |path| Document::from_request_draft(path, value, &edits),
        vec![],
        false,
    )
    .await
}

async fn create_request_from_source(
    root: PathBuf,
    folder: String,
    name: String,
    file_name: String,
    source: impl FnOnce(PathBuf) -> Result<Document> + Send + 'static,
    mut edits: Vec<FieldEdit>,
    validate_new: bool,
) -> Result<Document> {
    let root = tokio::fs::canonicalize(&root)
        .await
        .map_err(|e| Error::io(&root, e))?;
    crate::collection::require_filesystem(&root).await?;
    tokio::task::spawn_blocking(move || {
        let _writer = writer_lock().map_err(|e| Error::io("storage.lock", e))?;
        let file_name = if file_name.is_empty() {
            suggested_request_filename(&root, &name)
        } else {
            file_name
        };
        request_name(&root, &name, &file_name)?;
        let doc = source(directory_within(&root, &folder)?.join(format!("{file_name}.yml")))?;
        let method = doc.value()["http"]["method"]
            .as_str()
            .ok_or_else(|| doc.error("method", "Invalid HTTP method"))?;
        let url = doc.value()["http"]["url"]
            .as_str()
            .ok_or_else(|| doc.error("url", "Invalid URL"))?;
        if doc.value()["info"]["type"] != "http" {
            return Err(doc.error("info.type", "An HTTP request is required"));
        }
        if reqwest::Method::from_bytes(method.as_bytes()).is_err() {
            return Err(Error::config(&root, "method", "Invalid HTTP method"));
        }
        if url.len() > 8192 || url.chars().any(char::is_control) {
            return Err(Error::config(
                &root,
                "url",
                "URL must be at most 8,192 bytes and contain no control characters",
            ));
        }
        edits.push(FieldEdit {
            path: vec!["info".into(), "name".into()],
            value: Some(serde_json::json!(name.trim())),
        });
        let doc = doc.edited(DocumentKind::HttpRequest, &edits)?;
        // Recovered copies retain pre-existing unsupported fields, just like opened requests.
        if validate_new {
            doc.validate(DocumentKind::HttpRequest)?;
        }
        crate::workspace::check_capacity(&root, crate::workspace::EntryKind::Request)?;
        write_new_document(&doc)?;
        Ok(doc)
    })
    .await
    .map_err(|_| Error::config("", "request", "Could not create the request"))?
}

pub async fn duplicate_request(
    root: PathBuf,
    original: Document,
    name: String,
    file_name: String,
) -> Result<Document> {
    copy_request(root, original, name, file_name, false).await
}

pub async fn rename_request(
    root: PathBuf,
    original: Document,
    name: String,
    file_name: String,
) -> Result<Document> {
    copy_request(root, original, name, file_name, true).await
}

fn request_parent(root: &Path, original: &Document) -> Result<PathBuf> {
    let relative = original
        .path()
        .strip_prefix(root)
        .map_err(|_| original.error("path", "The request belongs to a different collection"))?;
    if original.value()["info"]["type"] != "http"
        || !matches!(
            relative.extension().and_then(|s| s.to_str()),
            Some("yml" | "yaml")
        )
        || matches!(
            relative.file_name().and_then(|s| s.to_str()),
            Some("opencollection.yml" | "folder.yml")
        )
        || relative
            .file_name()
            .is_some_and(|s| s.to_string_lossy().starts_with('.'))
    {
        return Err(original.error("path", "Select an HTTP request file"));
    }
    directory_within(
        root,
        relative.parent().and_then(|p| p.to_str()).unwrap_or(""),
    )
}

/// Delete one opened HTTP request only if its original bytes still match.
pub async fn delete_request(root: PathBuf, original: Document) -> Result<()> {
    let root = tokio::fs::canonicalize(&root)
        .await
        .map_err(|e| Error::io(&root, e))?;
    crate::collection::require_filesystem(&root).await?;
    tokio::task::spawn_blocking(move || {
        let _writer = writer_lock().map_err(|e| Error::io("storage.lock", e))?;
        request_parent(&root, &original)?;
        check_revision(&original)?;
        // ponytail: the final unlink can race external writers; use handle-relative OS APIs if stronger protection is required.
        fs::remove_file(original.path()).map_err(|e| Error::io(original.path(), e))
    })
    .await
    .map_err(|_| Error::config("", "request", "Could not delete the request"))?
}

async fn copy_request(
    root: PathBuf,
    original: Document,
    name: String,
    file_name: String,
    rename: bool,
) -> Result<Document> {
    let root = tokio::fs::canonicalize(&root)
        .await
        .map_err(|e| Error::io(&root, e))?;
    crate::collection::require_filesystem(&root).await?;
    request_name(&root, &name, &file_name)?;
    let parent = request_parent(&root, &original)?;
    let destination = parent.join(format!(
        "{file_name}.{}",
        original.path().extension().unwrap().to_str().unwrap()
    ));
    let edited = original.edited(
        DocumentKind::HttpRequest,
        &[FieldEdit {
            path: vec!["info".into(), "name".into()],
            value: Some(serde_json::json!(name.trim())),
        }],
    )?;
    if rename && destination == original.path() {
        return save_document(original, edited).await;
    }
    let copy = Document::from_yaml(destination, edited.original())?;
    tokio::task::spawn_blocking(move || {
        let _writer = writer_lock().map_err(|e| Error::io("storage.lock", e))?;
        let metadata = check_revision(&original)?;
        if !rename {
            crate::workspace::check_capacity(&root, crate::workspace::EntryKind::Request)?;
        }
        write_new_with_permissions(&copy, Some(metadata.permissions()))?;
        if rename {
            if check_revision(&original).is_err() {
                return Err(conflict(original.path(), Some(copy.path().into())));
            }
            // ponytail: path-based checks have a final unlink race with non-cooperating writers, like save's final replace; use handle-relative OS APIs if required.
            fs::remove_file(original.path())
                .map_err(|_| conflict(original.path(), Some(copy.path().into())))?;
        }
        Ok(copy)
    })
    .await
    .map_err(|_| Error::config("", "request", "Could not complete the request operation"))?
}
