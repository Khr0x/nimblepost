use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use percent_encoding::percent_decode_str;
use serde_json::Value;

use super::super::{ImportError, MAX_FILE_BYTES, MAX_OUTPUT_BYTES, check_cancel, json};
use crate::{CancellationToken, collection::parse_yaml};

pub(super) type Converted<T> = Result<T, Issue>;

pub(super) enum Issue {
    Blocked(&'static str),
    Fatal(ImportError),
}

impl From<&'static str> for Issue {
    fn from(message: &'static str) -> Self {
        Self::Blocked(message)
    }
}

impl From<ImportError> for Issue {
    fn from(error: ImportError) -> Self {
        Self::Fatal(error)
    }
}

impl Issue {
    pub(super) fn source_error(self) -> ImportError {
        match self {
            Self::Blocked(message) => ImportError::new("invalid-source", "OpenAPI", message),
            Self::Fatal(error) => error,
        }
    }
}

#[derive(Clone)]
pub(super) struct Documents {
    root: PathBuf,
    files: BTreeMap<PathBuf, Arc<Value>>,
    bytes: usize,
    resolved_bytes: usize,
}

pub(super) struct Node {
    pub(super) file: PathBuf,
    pub(super) value: Value,
}

impl Documents {
    pub(super) fn open(
        path: &Path,
        cancel: &CancellationToken,
    ) -> Converted<(Self, PathBuf, Arc<Value>)> {
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or("Choose an OpenAPI file in a local folder.")?;
        let root =
            fs::canonicalize(parent).map_err(|_| "The OpenAPI source folder could not be read.")?;
        let file = PathBuf::from(path.file_name().ok_or("Choose an OpenAPI file.")?);
        let mut documents = Self {
            root,
            files: BTreeMap::new(),
            bytes: 0,
            resolved_bytes: 0,
        };
        let value = documents.load(&file, cancel)?;
        if !value.is_object() {
            return Err("The OpenAPI document root must be an object.".into());
        }
        Ok((documents, file, value))
    }

    fn load(&mut self, path: &Path, cancel: &CancellationToken) -> Converted<Arc<Value>> {
        check_cancel(cancel)?;
        if let Some(value) = self.files.get(path) {
            return Ok(Arc::clone(value));
        }
        if self.files.len() == 1000 {
            return Err(limit("Use at most 1,000 source and reference files.").into());
        }
        let source = open_local(&self.root, path)?;
        let mut bytes = Vec::new();
        source
            .take((MAX_FILE_BYTES + 1) as u64)
            .read_to_end(&mut bytes)
            .map_err(|_| "A local reference file could not be read.")?;
        if bytes.len() > MAX_FILE_BYTES || self.bytes + bytes.len() > MAX_OUTPUT_BYTES {
            return Err(limit("OpenAPI documents allow 8 MiB per file and 32 MiB total.").into());
        }
        check_cancel(cancel)?;
        self.bytes += bytes.len();
        let source =
            String::from_utf8(bytes).map_err(|_| "Use UTF-8 source and reference files.")?;
        let extension = path
            .extension()
            .and_then(|value| value.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let value = match extension.as_str() {
            "json" => json::parse(&source, "OpenAPI", cancel).map_err(|error| {
                if error.code == "invalid-source" {
                    Issue::Blocked(error.message)
                } else {
                    error.into()
                }
            })?,
            "yaml" | "yml" => parse_yaml(path, &source).map_err(
                |_| "Use YAML with unique keys and no anchors, aliases, tags or merge keys.",
            )?,
            _ => {
                return Err("Use .json, .yaml or .yml for the source and local references.".into());
            }
        };
        let value = Arc::new(value);
        self.files.insert(path.to_owned(), Arc::clone(&value));
        Ok(value)
    }

    pub(super) fn resolve(
        &mut self,
        file: &Path,
        value: &Value,
        cancel: &CancellationToken,
    ) -> Converted<Node> {
        if reference(value)?.is_none() {
            return Ok(Node {
                file: file.to_owned(),
                value: value.clone(),
            });
        }
        let mut file = file.to_owned();
        let mut visited = BTreeSet::new();
        let mut target = reference(value)?.unwrap().to_owned();
        for _ in 0..64 {
            check_cancel(cancel)?;
            let (next, pointer) = resolve_target(&file, &target)?;
            if !visited.insert((next.clone(), pointer.clone())) {
                return Err("A reference cycle affects this operation.".into());
            }
            let doc = self.load(&next, cancel)?;
            let resolved = doc
                .pointer(&pointer)
                .ok_or("A JSON pointer refers to a missing value.")?;
            if let Some(follow) = reference(resolved)? {
                target = follow.to_owned();
                file = next;
            } else {
                self.resolved_bytes += expanded_size(resolved);
                if self.resolved_bytes > MAX_OUTPUT_BYTES {
                    return Err(limit("Resolved reference data exceeds 32 MiB.").into());
                }
                return Ok(Node {
                    file: next,
                    value: resolved.clone(),
                });
            }
        }
        Err(limit("A reference chain exceeds 64 levels.").into())
    }
}

// Count the decoded UTF-8 and its structure for each expansion, without charging JSON escapes.
fn expanded_size(value: &Value) -> usize {
    match value {
        Value::String(text) => text.len() + 2,
        Value::Array(items) => {
            2 + items.len().saturating_sub(1) + items.iter().map(expanded_size).sum::<usize>()
        }
        Value::Object(fields) => {
            2 + fields.len().saturating_sub(1)
                + fields
                    .iter()
                    .map(|(key, value)| key.len() + 3 + expanded_size(value))
                    .sum::<usize>()
        }
        Value::Number(number) => number.as_str().len(),
        Value::Bool(true) | Value::Null => 4,
        Value::Bool(false) => 5,
    }
}

fn limit(message: &'static str) -> ImportError {
    ImportError::new("limit", "OpenAPI", message)
}

pub(super) fn reference(value: &Value) -> Converted<Option<&str>> {
    if ["$id", "$dynamicRef", "$recursiveRef"]
        .iter()
        .any(|key| value.get(*key).is_some())
    {
        return Err("Schema base URI overrides and dynamic references cannot be imported.".into());
    }
    let Some(target) = value.get("$ref") else {
        return Ok(None);
    };
    let reference = target
        .as_str()
        .filter(|target| !target.is_empty())
        .ok_or("A reference needs a nonempty URI.")?;
    if value
        .as_object()
        .unwrap()
        .keys()
        .any(|key| !matches!(key.as_str(), "$ref" | "summary" | "description"))
    {
        return Err("References with adjacent active fields are ambiguous.".into());
    }
    Ok(Some(reference))
}

fn decode(input: &str) -> Converted<String> {
    if input.as_bytes().iter().enumerate().any(|(index, byte)| {
        *byte == b'%'
            && !input
                .as_bytes()
                .get(index + 1..index + 3)
                .is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit))
    }) {
        return Err("A reference contains invalid URL encoding.".into());
    }
    Ok(percent_decode_str(input)
        .decode_utf8()
        .map_err(|_| "References must use UTF-8 encoding.")?
        .into_owned())
}

fn resolve_target(current: &Path, reference: &str) -> Converted<(PathBuf, String)> {
    let (file, fragment) = reference.split_once('#').unwrap_or((reference, ""));
    if file.contains(['?', '\\', ':']) || file.starts_with('/') {
        return Err("Only local relative files and internal references can be imported.".into());
    }
    let mut path = current.to_owned();
    if !file.is_empty() {
        let decoded = decode(file)?;
        if decoded.starts_with('/')
            || decoded.contains(['\\', ':', '?'])
            || decoded.chars().any(char::is_control)
        {
            return Err(
                "Only local relative files and internal references can be imported.".into(),
            );
        }
        path.pop();
        for component in Path::new(&decoded).components() {
            match component {
                Component::Normal(value) => path.push(value),
                Component::CurDir => {}
                Component::ParentDir if path.pop() => {}
                _ => return Err("A reference leaves the selected source folder.".into()),
            }
        }
    }
    let pointer = decode(fragment)?;
    if (!pointer.is_empty() && !pointer.starts_with('/'))
        || pointer.as_bytes().iter().enumerate().any(|(i, byte)| {
            *byte == b'~' && !matches!(pointer.as_bytes().get(i + 1), Some(b'0' | b'1'))
        })
    {
        return Err(
            "Use JSON pointers for OpenAPI references. Named anchors are unsupported.".into(),
        );
    }
    Ok((path, pointer))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn open_local(root: &Path, path: &Path) -> Converted<fs::File> {
    use rustix::fs::{Mode, OFlags, open, openat};
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    let mut directory = open(root, flags | OFlags::DIRECTORY, Mode::empty())
        .map_err(|_| "The OpenAPI source folder could not be read.")?;
    let mut parts = path.components().peekable();
    while let Some(component) = parts.next() {
        let Component::Normal(name) = component else {
            return Err("A reference leaves the selected source folder.".into());
        };
        if parts.peek().is_none() {
            let handle = openat(&directory, name, flags | OFlags::NONBLOCK, Mode::empty())
                .map_err(|_| "A local reference file is missing, linked, or unreadable.")?;
            let file = fs::File::from(handle);
            if !file.metadata().is_ok_and(|info| info.is_file()) {
                return Err("A local reference needs a regular file.".into());
            }
            return Ok(file);
        }
        directory = openat(&directory, name, flags | OFlags::DIRECTORY, Mode::empty())
            .map_err(|_| "A local reference folder is missing, linked, or unreadable.")?;
    }
    Err("A local reference needs a file name.".into())
}

#[cfg(windows)]
fn open_local(root: &Path, path: &Path) -> Converted<fs::File> {
    use std::{
        ffi::OsString,
        os::windows::{
            ffi::OsStringExt,
            fs::{MetadataExt, OpenOptionsExt},
            io::AsRawHandle,
        },
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT, GetFinalPathNameByHandleW,
    };
    let mut current = root.to_owned();
    for component in path.components() {
        let Component::Normal(part) = component else {
            return Err("A reference leaves the selected source folder.".into());
        };
        current.push(part);
        let metadata = current
            .symlink_metadata()
            .map_err(|_| "A local reference file is missing or unreadable.")?;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("The source and reference files cannot use symbolic links.".into());
        }
    }
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(&current)
        .map_err(|_| "A local reference file could not be opened.")?;
    if !file.metadata().is_ok_and(|info| {
        info.is_file() && info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
    }) {
        return Err("A local reference needs a regular file.".into());
    }
    let handle = file.as_raw_handle();
    // Resolve the opened handle so a changed directory cannot redirect reads outside the chosen root.
    let size = unsafe { GetFinalPathNameByHandleW(handle, std::ptr::null_mut(), 0, 0) };
    if size == 0 {
        return Err("The local reference path could not be verified.".into());
    }
    let mut buffer = vec![0u16; size as usize];
    let length =
        unsafe { GetFinalPathNameByHandleW(handle, buffer.as_mut_ptr(), size, 0) } as usize;
    if length == 0
        || length >= buffer.len()
        || !PathBuf::from(OsString::from_wide(&buffer[..length])).starts_with(root)
    {
        return Err("A reference leaves the selected source folder.".into());
    }
    Ok(file)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn open_local(_: &Path, _: &Path) -> Converted<fs::File> {
    Err("Local reference files are unavailable on this platform.".into())
}
