use std::collections::{BTreeMap, BTreeSet};

use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use reqwest::{
    Url,
    header::{HeaderName, HeaderValue},
};
use serde_json::{Value, json};

use super::super::{GENERATED_SECRET_PREFIX, check_cancel, credential_key};
use super::{
    OpenApiSource, Operation,
    refs::{Converted, Documents, Node},
};
use crate::CancellationToken;

pub(super) struct Request {
    pub(super) document: Value,
    pub(super) secrets: Vec<String>,
    pub(super) warnings: BTreeSet<&'static str>,
}

pub(super) fn convert(
    source: &OpenApiSource,
    documents: &mut Documents,
    operation: &Operation,
    base: &str,
    seq: usize,
    cancel: &CancellationToken,
) -> Converted<Request> {
    let node = operation.node.as_ref().ok_or("The path item is missing.")?;
    let inherited = parameters(
        documents,
        &node.file,
        &operation.inherited_parameters,
        cancel,
    )?;
    let local = parameters(documents, &node.file, &node.value["parameters"], cancel)?;
    let mut all = inherited;
    for (key, value) in local {
        if let Some((_, previous)) = all.iter_mut().find(|(candidate, _)| *candidate == key) {
            *previous = value;
        } else {
            all.push((key, value));
        }
    }
    let mut parts = Parts {
        seq,
        paths: BTreeMap::new(),
        used_query: BTreeSet::new(),
        used_headers: BTreeSet::new(),
        query: vec![],
        headers: vec![],
        secrets: vec![],
        warnings: BTreeSet::new(),
    };
    for (_, parameter) in &all {
        parts.add_parameter(documents, parameter, cancel)?;
    }
    let route = route(&operation.route, &parts.paths)?;
    let url = format!("{base}{route}");
    let parsed = Url::parse(&url).map_err(|_| "The generated request URL is invalid.")?;
    if parsed.fragment().is_some()
        || parsed.query().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return Err("The generated URL has unsupported parts.".into());
    }
    let security = node
        .value
        .get("security")
        .unwrap_or(&source.root["security"]);
    let body = parts.body(documents, node, cancel)?;
    let auth = parts.auth(source, documents, security, cancel)?;
    let mut http = json!({"method":operation.method,"url":url});
    if !parts.query.is_empty() {
        http["params"] = parts.query.into();
    }
    if !parts.headers.is_empty() {
        http["headers"] = parts.headers.into();
    }
    if let Some(auth) = auth {
        http["auth"] = auth;
    }
    if let Some(body) = body {
        http["body"] = body;
    }
    Ok(Request {
        document: json!({"info":{"type":"http","name":operation.name,"seq":seq},"http":http}),
        secrets: parts.secrets,
        warnings: parts.warnings,
    })
}

type Parameters = Vec<((String, String), Node)>;

fn parameters(
    documents: &mut Documents,
    file: &std::path::Path,
    raw: &Value,
    cancel: &CancellationToken,
) -> Converted<Parameters> {
    if raw.is_null() {
        return Ok(vec![]);
    }
    let mut result = vec![];
    let mut seen = BTreeSet::new();
    for value in raw
        .as_array()
        .ok_or("The parameter list must be an array.")?
    {
        check_cancel(cancel)?;
        let node = documents.resolve(file, value, cancel)?;
        let location = node.value["in"]
            .as_str()
            .ok_or("A parameter needs a location.")?;
        let name = node.value["name"]
            .as_str()
            .filter(|name| !name.is_empty() && !name.chars().any(char::is_control))
            .ok_or("A parameter needs a valid name.")?;
        let key = (
            location.to_owned(),
            if location == "header" {
                name.to_ascii_lowercase()
            } else {
                name.to_owned()
            },
        );
        if !seen.insert(key.clone()) {
            return Err("The parameter list contains a duplicate name and location.".into());
        }
        result.push((key, node));
    }
    Ok(result)
}

struct Parts {
    seq: usize,
    paths: BTreeMap<String, String>,
    used_query: BTreeSet<String>,
    used_headers: BTreeSet<String>,
    query: Vec<Value>,
    headers: Vec<Value>,
    secrets: Vec<String>,
    warnings: BTreeSet<&'static str>,
}

impl Parts {
    fn secret(&mut self) -> String {
        let name = format!(
            "{GENERATED_SECRET_PREFIX}{}_{}",
            self.seq,
            self.secrets.len() + 1
        );
        self.secrets.push(name.clone());
        format!("{{{{{name}}}}}")
    }

    fn add_parameter(
        &mut self,
        documents: &mut Documents,
        node: &Node,
        cancel: &CancellationToken,
    ) -> Converted<()> {
        let value = &node.value;
        let name = value["name"].as_str().unwrap();
        let location = value["in"].as_str().unwrap();
        let lower = name.to_ascii_lowercase();
        if location == "header"
            && matches!(lower.as_str(), "accept" | "content-type" | "authorization")
        {
            self.warnings.insert(
                "OpenAPI ignores Accept, Content-Type and Authorization header parameters.",
            );
            return Ok(());
        }
        let required = boolean(value.get("required"))?;
        let expected_style = match location {
            "path" | "header" => "simple",
            "query" => "form",
            _ => return Err("This parameter location cannot be imported.".into()),
        };
        if value
            .get("style")
            .is_some_and(|style| style != expected_style)
            || value
                .get("explode")
                .is_some_and(|explode| !explode.is_boolean())
            || boolean(value.get("allowReserved"))?
            || boolean(value.get("allowEmptyValue"))?
            || value.get("content").is_some()
        {
            return Err("This parameter serialization cannot be imported.".into());
        }
        if location == "path" && !required {
            return Err("Path parameters must be required.".into());
        }
        let schema = documents.resolve(&node.file, &value["schema"], cancel)?;
        if schema.value.get("type").is_some_and(|kind| {
            !matches!(
                kind.as_str(),
                Some("string" | "integer" | "number" | "boolean")
            )
        }) {
            return Err("Only scalar parameters can be imported.".into());
        }
        let example = example(documents, node, &schema, cancel)?;
        let sensitive = credential_key(name) || secret_schema(&schema.value);
        if location == "path" && sensitive {
            return Err("Credentials in path parameters cannot be imported.".into());
        }
        if location == "header" {
            header_name(name)?;
            self.used_headers.insert(lower);
        } else if location == "query" {
            query_name(name)?;
            self.used_query.insert(name.to_owned());
        }
        let text = match example.as_ref() {
            Some(value) => scalar(value)?,
            None if sensitive && required => String::new(),
            None if required => return Err("A required parameter needs a scalar example.".into()),
            None => {
                self.warnings
                    .insert("Optional parameters without examples are omitted.");
                return Ok(());
            }
        };
        let text = if sensitive { self.secret() } else { text };
        match location {
            "header" => {
                HeaderValue::from_str(&text)
                    .map_err(|_| "A header example has an invalid value.")?;
                self.headers.push(json!({"name":name,"value":text}));
            }
            "query" => self
                .query
                .push(json!({"name":name,"value":text,"type":"query"})),
            "path" => {
                self.paths.insert(name.into(), text);
            }
            _ => unreachable!(),
        }
        Ok(())
    }

    fn auth(
        &mut self,
        source: &OpenApiSource,
        documents: &mut Documents,
        requirements: &Value,
        cancel: &CancellationToken,
    ) -> Converted<Option<Value>> {
        if requirements.is_null() {
            return Ok(None);
        }
        let values = requirements
            .as_array()
            .ok_or("Security requirements must be an array.")?;
        if values.is_empty() {
            return Ok(None);
        }
        let [value] = values.as_slice() else {
            return Err(
                "Multiple security alternatives require an explicit choice and cannot be imported."
                    .into(),
            );
        };
        let requirement = value
            .as_object()
            .ok_or("A security requirement must be an object.")?;
        if requirement.is_empty() {
            return Ok(None);
        }
        if requirement.len() != 1 {
            return Err("Combined security schemes cannot be imported.".into());
        }
        let (name, scopes) = requirement.iter().next().unwrap();
        if !scopes.as_array().is_some_and(Vec::is_empty) {
            return Err("Security requirements with scopes cannot be imported.".into());
        }
        let raw = source.root["components"]["securitySchemes"]
            .get(name)
            .ok_or("The security scheme is missing.")?;
        let scheme = documents.resolve(&source.root_file, raw, cancel)?.value;
        let auth = match (scheme["type"].as_str(), scheme["scheme"].as_str()) {
            (Some("http"), Some(method)) if method.eq_ignore_ascii_case("basic") => {
                json!({"type":"basic","username":self.secret(),"password":self.secret()})
            }
            (Some("http"), Some(method)) if method.eq_ignore_ascii_case("bearer") => {
                json!({"type":"bearer","token":self.secret()})
            }
            (Some("apiKey"), _) => {
                let name = scheme["name"].as_str().ok_or("The API key needs a name.")?;
                let placement = scheme["in"]
                    .as_str()
                    .ok_or("The API key needs a placement.")?;
                match placement {
                    "header" => {
                        header_name(name)?;
                        if self.used_headers.contains(&name.to_ascii_lowercase()) {
                            return Err(
                                "API key security conflicts with a header parameter.".into()
                            );
                        }
                    }
                    "query" => {
                        query_name(name)?;
                        if self.used_query.contains(name) {
                            return Err("API key security conflicts with a query parameter.".into());
                        }
                    }
                    _ => return Err("Only header and query API keys can be imported.".into()),
                }
                json!({"type":"apikey","key":name,"placement":placement,"value":self.secret()})
            }
            _ => return Err("This OpenAPI security scheme cannot be imported.".into()),
        };
        Ok(Some(auth))
    }

    fn body(
        &mut self,
        documents: &mut Documents,
        operation: &Node,
        cancel: &CancellationToken,
    ) -> Converted<Option<Value>> {
        let Some(raw) = operation.value.get("requestBody") else {
            return Ok(None);
        };
        let body = documents.resolve(&operation.file, raw, cancel)?;
        let required = boolean(body.value.get("required"))?;
        let content = body.value["content"]
            .as_object()
            .ok_or("The request body needs a content object.")?;
        let mut candidates = vec![];
        for (media, value) in content {
            check_cancel(cancel)?;
            let Some(kind) = media_kind(media) else {
                continue;
            };
            let node = Node {
                file: body.file.clone(),
                value: value.clone(),
            };
            let schema = documents.resolve(&node.file, &value["schema"], cancel)?;
            let Some(data) = example(documents, &node, &schema, cancel)? else {
                continue;
            };
            privacy(documents, &schema, &data, cancel, 0)?;
            let data = if kind == "json" {
                data.to_string()
            } else {
                data.as_str()
                    .ok_or("Text and XML body examples must be strings.")?
                    .to_owned()
            };
            if data.contains("{{") {
                return Err("OpenAPI body examples cannot contain NimblePost placeholders.".into());
            }
            candidates.push((media, kind, data));
        }
        if candidates.len() > 1 {
            return Err("Multiple body examples or media types need an explicit choice.".into());
        }
        let Some((media, kind, data)) = candidates.pop() else {
            if required {
                return Err(
                    "A required request body needs a supported JSON, text, or XML example.".into(),
                );
            }
            self.warnings
                .insert("An optional request body without a supported example is omitted.");
            return Ok(None);
        };
        if content.len() > 1 {
            self.warnings
                .insert("Other request body media types are omitted.");
        }
        HeaderValue::from_str(media).map_err(|_| "The body media type is invalid.")?;
        self.used_headers.insert("content-type".into());
        self.headers
            .push(json!({"name":"Content-Type","value":media}));
        Ok(Some(json!({"type":kind,"data":data})))
    }
}

fn example(
    documents: &mut Documents,
    node: &Node,
    schema: &Node,
    cancel: &CancellationToken,
) -> Converted<Option<Value>> {
    if let Some(value) = node.value.get("example") {
        if node.value.get("examples").is_some() {
            return Err("Both example and examples are defined.".into());
        }
        return Ok(Some(value.clone()));
    }
    if let Some(values) = node.value.get("examples") {
        let values = values
            .as_object()
            .ok_or("Named examples must be an object.")?;
        if values.len() > 1 {
            return Err("Multiple named examples need an explicit choice.".into());
        }
        if let Some(value) = values.values().next() {
            let sample = documents.resolve(&node.file, value, cancel)?;
            if sample.value.get("externalValue").is_some() {
                return Err("External examples are not loaded.".into());
            }
            return Ok(sample.value.get("value").cloned());
        }
    }
    if let Some(value) = schema.value.get("example") {
        return Ok(Some(value.clone()));
    }
    if let Some(values) = schema.value["examples"].as_array() {
        if values.len() > 1 {
            return Err("Multiple schema examples need an explicit choice.".into());
        }
        return Ok(values.first().cloned());
    }
    Ok(None)
}

fn privacy(
    documents: &mut Documents,
    schema: &Node,
    data: &Value,
    cancel: &CancellationToken,
    depth: usize,
) -> Converted<()> {
    check_cancel(cancel)?;
    if depth >= 64 {
        return Err("A request body example is too deeply nested.".into());
    }
    if secret_schema(&schema.value) {
        return Err("The request body example contains a declared secret.".into());
    }
    for key in ["allOf", "anyOf", "oneOf"] {
        for branch in schema.value[key].as_array().into_iter().flatten() {
            let node = documents.resolve(&schema.file, branch, cancel)?;
            privacy(documents, &node, data, cancel, depth + 1)?;
        }
    }
    if let Some(fields) = data.as_object() {
        for (key, data) in fields {
            if credential_key(key) {
                return Err("The request body example contains credential fields.".into());
            }
            let node = documents.resolve(&schema.file, &schema.value["properties"][key], cancel)?;
            privacy(documents, &node, data, cancel, depth + 1)?;
        }
    }
    if let Some(items) = data.as_array() {
        let node = documents.resolve(&schema.file, &schema.value["items"], cancel)?;
        for data in items {
            privacy(documents, &node, data, cancel, depth + 1)?;
        }
    }
    Ok(())
}

fn secret_schema(schema: &Value) -> bool {
    schema["format"] == "password" || schema["writeOnly"] == true || schema["x-secret"] == true
}

fn media_kind(media: &str) -> Option<&'static str> {
    let kind = media.split(';').next()?.trim().to_ascii_lowercase();
    match kind.as_str() {
        "application/json" => Some("json"),
        "application/xml" | "text/xml" => Some("xml"),
        "text/plain" => Some("text"),
        kind if kind.ends_with("+json") && kind.contains('/') => Some("json"),
        kind if kind.ends_with("+xml") && kind.contains('/') => Some("xml"),
        _ => None,
    }
}

fn boolean(value: Option<&Value>) -> Converted<bool> {
    value.map_or(Ok(false), |value| {
        value
            .as_bool()
            .ok_or_else(|| "An OpenAPI flag must be boolean.".into())
    })
}

fn scalar(value: &Value) -> Converted<String> {
    let text = match value {
        Value::String(value) => value.clone(),
        Value::Bool(_) | Value::Number(_) => value.to_string(),
        _ => return Err("Only scalar parameter examples can be imported.".into()),
    };
    if text.contains(['\u{0000}', '\r', '\n']) || text.contains("{{") || text.contains("}}") {
        return Err("A parameter example contains invalid characters or placeholders.".into());
    }
    Ok(text)
}

fn header_name(name: &str) -> Converted<()> {
    let name = HeaderName::from_bytes(name.as_bytes()).map_err(|_| "A header name is invalid.")?;
    if matches!(
        name.as_str(),
        "host"
            | "content-length"
            | "transfer-encoding"
            | "connection"
            | "upgrade"
            | "expect"
            | "te"
            | "trailer"
            | "proxy-connection"
    ) {
        return Err("Manually managed transport headers cannot be imported.".into());
    }
    Ok(())
}

fn query_name(name: &str) -> Converted<()> {
    if name.is_empty() || name.contains(['{', '}']) || name.chars().any(char::is_control) {
        return Err("Use a literal nonempty query parameter name.".into());
    }
    Ok(())
}

fn route(raw: &str, values: &BTreeMap<String, String>) -> Converted<String> {
    if !raw.starts_with('/')
        || raw.starts_with("//")
        || raw.contains(['?', '#', '\\', '@'])
        || raw.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(
            "Use an OpenAPI path beginning with one slash, without a query or fragment.".into(),
        );
    }
    let mut out = String::new();
    let mut rest = raw;
    let mut used = BTreeSet::new();
    while let Some((before, tail)) = rest.split_once('{') {
        if before.contains('}') {
            return Err("The path template is malformed.".into());
        }
        let (name, tail) = tail
            .split_once('}')
            .ok_or("The path template is malformed.")?;
        let value = values
            .get(name)
            .filter(|value| !value.is_empty() && *value != "." && *value != "..")
            .ok_or("A path placeholder needs a safe scalar example.")?;
        used.insert(name);
        out.push_str(before);
        out.push_str(&utf8_percent_encode(value, NON_ALPHANUMERIC).to_string());
        rest = tail;
    }
    if rest.contains('}') || used.len() != values.len() {
        return Err("The path and its parameter definitions disagree.".into());
    }
    out.push_str(rest);
    if out.split('/').any(|part| {
        matches!(
            part.to_ascii_lowercase().replace("%2e", ".").as_str(),
            "." | ".."
        )
    }) {
        return Err("Path dot segments cannot be imported.".into());
    }
    Ok(out)
}
