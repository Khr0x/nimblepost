use crate::{Document, DocumentKind, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{
    Value,
    ser::{CharEscape, CompactFormatter, Formatter},
};
use std::{
    fmt::Write as _,
    fs,
    io::Write,
    path::{Component, Path, PathBuf},
    str::FromStr,
    sync::Mutex,
};
use yaml_edit::AsYaml;
use yaml_edit::path::YamlPath;

// ponytail: one writer lock for the initial single-request app; per-file locks if contention matters.
pub(crate) static WRITER: Mutex<()> = Mutex::new(());
const MAX_EDITS: usize = 1024;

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
        if edits.len() > MAX_EDITS {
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
        Ok(edited)
    }

    pub(crate) fn edit_yaml(
        &self,
        expected: &mut Value,
        kind: DocumentKind,
        prefix: &str,
        edits: &[FieldEdit],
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
            apply_field_edit(self.path(), kind, expected, edit)?;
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
    if !allowed(kind, &edit.path) {
        return Err(Error::config(
            path,
            "edits.path",
            "This field cannot be edited in this version",
        ));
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

fn allowed(kind: DocumentKind, path: &[String]) -> bool {
    let fields: Vec<&str> = path.iter().map(String::as_str).collect();
    match fields.as_slice() {
        ["request", "headers", rest @ ..]
            if matches!(kind, DocumentKind::Collection | DocumentKind::Folder) =>
        {
            row_path(rest, &["name", "value", "disabled"])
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
            row_path(rest, &["name", "value", "disabled", "type"])
        }
        ["runtime", "variables", rest @ ..] if kind == DocumentKind::HttpRequest => {
            variable_path(rest)
        }
        ["name"] if kind == DocumentKind::Environment => true,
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
        let _writer = WRITER.lock().unwrap();
        if original.path() != edited.path() {
            return Err(original.error("path", "The document destination changed"));
        }
        if original.backing.is_some() {
            crate::bundled::save(original, edited)
        } else {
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
    let root = tokio::fs::canonicalize(&root)
        .await
        .map_err(|e| Error::io(&root, e))?;
    if let Some(collection) = crate::collection::optional_collection(&root).await?
        && collection.value()["bundled"] == true
    {
        return Err(collection.error("bundled", "This operation requires a filesystem collection"));
    }
    tokio::task::spawn_blocking(move || {
        let _writer = WRITER.lock().unwrap();
        let root = fs::canonicalize(&root).map_err(|e| Error::io(&root, e))?;
        if name.is_empty()
            || name.len() > 64
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        {
            return Err(Error::config(
                &root,
                "name",
                "Use 1–64 ASCII letters, digits, underscores, or hyphens",
            ));
        }
        let directory = root.join("environments");
        match fs::create_dir(&directory) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(Error::io(&directory, e)),
        }
        let directory = fs::canonicalize(&directory).map_err(|e| Error::io(&directory, e))?;
        if !directory.starts_with(&root) {
            return Err(Error::config(
                directory,
                "path",
                "Path is outside the open collection root",
            ));
        }
        let path = directory.join(format!("{name}.yml"));
        let doc = Document::from_yaml(
            &path,
            format!(
                "name: {}\nvariables: []\n",
                serde_json::to_string(&name).unwrap()
            ),
        )?;
        doc.validate(DocumentKind::Environment)?;
        write_new_document(&doc)?;
        Ok(doc)
    })
    .await
    .map_err(|_| Error::config("", "environment", "Could not create the environment"))?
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
        let _writer = WRITER.lock().unwrap();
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
        let _writer = WRITER.lock().unwrap();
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
        let _writer = WRITER.lock().unwrap();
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
        let _writer = WRITER.lock().unwrap();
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
        let _writer = WRITER.lock().unwrap();
        let file_name = if file_name.is_empty() {
            let stem = name
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_' && c != '-')
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("-")
                .to_ascii_lowercase();
            let stem = stem.chars().take(56).collect::<String>();
            if stem.is_empty() {
                "request".into()
            } else if request_name(&root, &name, &stem).is_err() {
                format!("request-{stem}")
            } else {
                stem
            }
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
        let _writer = WRITER.lock().unwrap();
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
        let _writer = WRITER.lock().unwrap();
        let metadata = check_revision(&original)?;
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
