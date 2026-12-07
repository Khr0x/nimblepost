use base64::Engine;
use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    time::Duration,
};

use reqwest::{
    Method, Url,
    header::{AUTHORIZATION, CONTENT_TYPE, HeaderMap, HeaderName, HeaderValue},
};
use serde_json::Value;

use crate::{
    AssertionResult, CancellationToken, Document, DocumentKind, Error, ExecutionContext,
    LoadedRequest, NetworkError, ResponseBody, Result, VariableOrigin,
    collection::reject_active,
    environment::{Variables, placeholders},
};

pub const MAX_RESPONSE_BYTES: usize = 16 * 1024 * 1024;

/// Contains resolved credentials. Intentionally neither Debug nor Serialize.
pub struct PreparedRequest {
    method: Method,
    url: Url,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
    timeout_ms: u64,
    follow_redirects: bool,
    max_redirects: usize,
    origins: BTreeMap<String, VariableOrigin>,
}

impl PreparedRequest {
    pub(crate) fn origin(&self) -> String {
        self.url.origin().ascii_serialization()
    }

    /// Provenance contains no resolved values or secrets.
    pub fn variable_origins(&self) -> &BTreeMap<String, VariableOrigin> {
        &self.origins
    }

    pub(crate) fn history_url(
        &self,
        loaded: &LoadedRequest,
        variables: &Variables,
        context: &ExecutionContext,
    ) -> Option<String> {
        let mut url = self.url.clone();
        url.set_query(None);
        if url.as_str().len() > 1024 {
            return None;
        }

        let source = loaded.request.value["http"]["url"]
            .as_str()?
            .split('?')
            .next()?;
        let sensitive_names: BTreeSet<_> = sensitive_fields(loaded)
            .flat_map(|(value, field)| placeholders(value, field).map_while(Result::ok))
            .filter_map(|(_, name)| name)
            .collect();
        if placeholders(source, "http.url")
            .map_while(Result::ok)
            .filter_map(|(_, name)| name)
            .any(|name| variables.private_for_history(name) || sensitive_names.contains(name))
        {
            return None;
        }

        // Check the original spelling as well as the decoded destination for reused secrets.
        let expanded = variables.interpolate(source, "http.url").ok()?;
        let original = expanded.split('?').next()?;
        let decoded = percent_encoding::percent_decode_str(url.as_str()).decode_utf8_lossy();
        let contains_private = |value: &str| {
            !value.is_empty()
                && (original.contains(value)
                    || url.as_str().contains(value)
                    || decoded.contains(value))
        };
        if variables
            .private_history_values()
            .chain(context.secrets.values().map(String::as_str))
            .any(contains_private)
            || sensitive_fields(loaded)
                .filter_map(|(value, field)| variables.interpolate(value, field).ok())
                .any(|value| contains_private(&value))
            || self.headers.iter().any(|(name, value)| {
                (value.is_sensitive() || crate::credentials::credential_key(name.as_str()))
                    && value.to_str().is_ok_and(|text| {
                        contains_private(text)
                            || (name == AUTHORIZATION
                                && text
                                    .split_once(' ')
                                    .is_some_and(|(_, token)| contains_private(token)))
                    })
            })
            || self.url.query_pairs().any(|(name, value)| {
                crate::credentials::credential_key(&name) && contains_private(&value)
            })
        {
            return None;
        }
        Some(url.into())
    }
}

pub struct ResponseHeader {
    pub name: String,
    pub value: Vec<u8>,
}

pub struct HttpResponse<B = Vec<u8>> {
    pub status: u16,
    /// An array, not a map: duplicate headers and non-UTF-8 values survive.
    pub headers: Vec<ResponseHeader>,
    /// Raw bytes; callers choose decoding instead of losing binary data.
    pub body: B,
    pub assertions: Vec<AssertionResult>,
}

impl HttpResponse<ResponseBody> {
    pub(crate) fn into_heap(self) -> HttpResponse {
        let Self {
            status,
            headers,
            body,
            assertions,
        } = self;
        HttpResponse {
            status,
            headers,
            body: body.into_vec(),
            assertions,
        }
    }
}

pub fn prepare(loaded: &LoadedRequest, context: &ExecutionContext) -> Result<PreparedRequest> {
    validate_http(loaded, false, false)?;
    prepare_http(loaded, &Variables::new(loaded, context)?)
}

pub(crate) fn validate_http(
    loaded: &LoadedRequest,
    allow_scripts: bool,
    allow_assertions: bool,
) -> Result<()> {
    let doc = &loaded.request;
    doc.validate(DocumentKind::HttpRequest)?;
    if doc.value["info"]["type"] != "http" {
        return Err(doc.error("info.type", "An HTTP request is required"));
    }
    let runtime = &doc.value["runtime"];
    if !allow_scripts && crate::collection::nonempty(&runtime["scripts"]) {
        return Err(doc.error(
            "runtime.scripts",
            "Enable request scripts to send this request",
        ));
    }
    if !allow_assertions {
        reject_active(doc, runtime, &["assertions"])?;
    }
    reject_active(doc, runtime, &["actions"])?;
    for defaults in &loaded.defaults {
        let scope = &defaults.value["request"];
        reject_active(defaults, scope, &["metadata"])?;
        if !allow_scripts && crate::collection::nonempty(&scope["scripts"]) {
            return Err(defaults.error(
                "request.scripts",
                "Enable request scripts to send this request",
            ));
        }
        if !allow_assertions {
            reject_active(
                defaults,
                &defaults.value["extensions"]["nimblepost"],
                &["assertions"],
            )?;
        }
    }
    Ok(())
}

pub(crate) fn prepare_http(
    loaded: &LoadedRequest,
    variables: &Variables,
) -> Result<PreparedRequest> {
    let doc = &loaded.request;
    variables.validate_request(loaded)?;
    let interpolate = |value: &Value, field: &str| -> Result<String> {
        let text = value
            .as_str()
            .ok_or_else(|| doc.error(field, "A string is required"))?;
        variables
            .interpolate(text, field)
            .map_err(|error| with_path(error, doc))
    };
    let method_text = doc.value["http"]["method"]
        .as_str()
        .filter(|v| !v.is_empty())
        .ok_or_else(|| doc.error("http.method", "HTTP method is required"))?;
    let method = Method::from_bytes(method_text.as_bytes())
        .map_err(|_| doc.error("http.method", "Invalid HTTP method"))?;
    let mut url = target_url(doc, variables, None)?;
    let mut headers = resolve_headers(loaded, variables)?;
    let mut settings = BTreeMap::new();
    let mut auth = None;
    for defaults in &loaded.defaults {
        merge_settings(
            &defaults.value["request"]["settings"]["http"],
            &mut settings,
        );
        let candidate = &defaults.value["request"]["auth"];
        if !candidate.is_null() && candidate != "inherit" {
            auth = Some(candidate);
        }
    }
    merge_settings(&doc.value["settings"], &mut settings);
    let candidate = &doc.value["http"]["auth"];
    if !candidate.is_null() && candidate != "inherit" {
        auth = Some(candidate);
    }

    for param in doc.value["http"]["params"].as_array().into_iter().flatten() {
        if param["disabled"] == true {
            continue;
        }
        if param["type"] != "query" {
            return Err(doc.error("http.params.type", "Path parameters are unsupported"));
        }
        let name = interpolate(&param["name"], "http.params.name")?;
        let required = param["required"] == true;
        let required_field = required.then(|| {
            let label = param["name"].as_str().unwrap_or_default();
            format!("http.params.{label}.value")
        });
        let field = required_field.as_deref().unwrap_or("http.params.value");
        let value = interpolate(&param["value"], field)?;
        if required && value.trim().is_empty() {
            return Err(doc.error(field, "A value is required"));
        }
        url.query_pairs_mut().append_pair(&name, &value);
    }

    let mut body = None;
    let raw_body = &doc.value["http"]["body"];
    if !raw_body.is_null() {
        let content_type = match raw_body["type"].as_str() {
            Some("json") => "application/json",
            Some("text") => "text/plain; charset=utf-8",
            Some("xml") => "application/xml",
            _ => {
                return Err(doc.error(
                    "http.body",
                    "Only JSON, text, and XML bodies without variants are supported",
                ));
            }
        };
        let data = interpolate(&raw_body["data"], "http.body.data")?;
        if raw_body["type"] == "json" && crate::json::JsonReader::parse(data.as_bytes()).is_err() {
            return Err(doc.error("http.body.data", "Invalid JSON after variable substitution"));
        }
        if !headers.contains_key(CONTENT_TYPE) {
            headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
        }
        body = Some(data.into_bytes());
    }
    if let Some(auth) = auth {
        apply_auth(doc, auth, variables, &mut headers, &mut url)?;
    }
    for omitted in settings
        .get("omitHeaders")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
    {
        let name = HeaderName::from_bytes(omitted.as_str().unwrap().as_bytes())
            .map_err(|_| doc.error("settings.omitHeaders", "Invalid header name"))?;
        headers.remove(name);
    }
    // reqwest handles framing. Accepting manual framing can create ambiguous sends.
    for name in [
        "host",
        "content-length",
        "transfer-encoding",
        "connection",
        "upgrade",
    ] {
        if headers.contains_key(name) {
            return Err(doc.error(
                "http.headers",
                "Manually set transport headers are unsupported",
            ));
        }
    }
    let timeout_ms = settings
        .get("timeout")
        .map_or(Some(30_000), |v| v.as_u64())
        .ok_or_else(|| {
            doc.error(
                "settings.timeout",
                "The timeout must be zero or a positive integer in milliseconds",
            )
        })?;
    let max_redirects = settings
        .get("maxRedirects")
        .map_or(Some(5), |v| v.as_u64())
        .filter(|v| *v <= 20)
        .ok_or_else(|| {
            doc.error(
                "settings.maxRedirects",
                "maxRedirects must be an integer between 0 and 20",
            )
        })? as usize;
    if settings.get("encodeUrl").copied() == Some(&Value::Bool(false)) {
        return Err(doc.error(
            "settings.encodeUrl",
            "Disabling URL encoding is unsupported",
        ));
    }
    Ok(PreparedRequest {
        method,
        url,
        headers,
        body,
        timeout_ms,
        follow_redirects: settings.get("followRedirects").copied() != Some(&Value::Bool(false)),
        max_redirects,
        origins: variables.origins(),
    })
}

fn target_url(doc: &Document, variables: &Variables, mask: Option<&str>) -> Result<Url> {
    let text = doc.value["http"]["url"]
        .as_str()
        .ok_or_else(|| doc.error("http.url", "A string is required"))?;
    let url_text = variables
        .interpolate_with(text, "http.url", mask)
        .map_err(|error| with_path(error, doc))?;
    let url = Url::parse(&url_text).map_err(|_| doc.error("http.url", "Invalid absolute URL"))?;
    if !matches!(url.scheme(), "http" | "https") || url.host_str().is_none() {
        return Err(doc.error(
            "http.url",
            "Only absolute HTTP and HTTPS URLs are supported",
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(doc.error("http.url", "Use http.auth to supply credentials"));
    }
    if url.fragment().is_some() {
        return Err(doc.error("http.url", "Request URLs cannot include fragments"));
    }

    Ok(url)
}

#[derive(serde::Serialize)]
pub struct ResolvedVariable {
    pub name: String,
    pub value: Option<String>,
    pub scope: Option<&'static str>,
    pub path: Option<std::path::PathBuf>,
    pub secret: bool,
    pub sensitive: bool,
    pub missing: bool,
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestResolution {
    pub origin: Option<String>,
    pub destination_issue: Option<String>,
    pub variables: Vec<ResolvedVariable>,
}

pub fn resolve_request(
    loaded: &LoadedRequest,
    context: &ExecutionContext,
) -> Result<RequestResolution> {
    let mut variables = Variables::new(loaded, context)?;
    for (value, field) in sensitive_fields(loaded) {
        for (_, name) in placeholders(value, field).map_while(Result::ok) {
            if let Some(name) = name {
                variables.mask_for_preview(name);
            }
        }
    }
    let names = referenced_names(
        loaded.request.value(),
        loaded.defaults.iter().map(Document::value),
    );
    let (origin, destination_issue) = match target_url(&loaded.request, &variables, None) {
        Ok(url) => {
            let origin = url.origin();
            // A secret used only in the path/query is safe. Never return an origin
            // whose host, scheme or port depends on a substituted secret.
            let public = ["nimblepost-redacted", "8021"].into_iter().all(|mask| {
                target_url(&loaded.request, &variables, Some(mask))
                    .is_ok_and(|masked| masked.origin() == origin)
            });
            if public {
                (Some(origin.ascii_serialization()), None)
            } else {
                (
                    None,
                    Some("The destination depends on a private variable.".into()),
                )
            }
        }
        Err(error) => (None, Some(error.to_string())),
    };
    Ok(RequestResolution {
        origin,
        destination_issue,
        variables: names
            .into_iter()
            .map(|name| variables.preview(name))
            .collect(),
    })
}

pub(crate) fn sensitive_fields(
    loaded: &LoadedRequest,
) -> impl Iterator<Item = (&str, &'static str)> {
    let headers = request_header_rows(loaded).map(|(_, row)| (row, "headers.value"));
    let params = loaded.request.value["http"]["params"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["type"] == "query")
        .map(|row| (row, "http.params.value"));
    headers
        .chain(params)
        .filter(|(row, _)| row["disabled"] != true && row["sensitive"] == true)
        .filter_map(|(row, field)| row["value"].as_str().map(|value| (value, field)))
}

pub(crate) fn referenced_names<'a>(
    request: &Value,
    defaults: impl IntoIterator<Item = &'a Value>,
) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut add = |value: &Value, field: &str| {
        if let Some(text) = value.as_str() {
            for (_, name) in placeholders(text, field).map_while(Result::ok) {
                if let Some(name) = name {
                    names.insert(name.into());
                }
            }
        }
    };
    let http = &request["http"];
    add(&http["url"], "http.url");
    add(&http["body"]["data"], "http.body.data");
    for row in http["params"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row["disabled"] != true && row["type"] == "query")
    {
        add(&row["name"], "http.params.name");
        add(&row["value"], "http.params.value");
    }
    let scopes: Vec<_> = defaults
        .into_iter()
        .map(|doc| &doc["request"])
        .chain(std::iter::once(http))
        .collect();
    for (_, row) in effective_header_rows(scopes.iter().map(|&scope| ((), scope))) {
        if row["disabled"] != true {
            add(&row["value"], "headers.value");
        }
    }
    let mut auth = &Value::Null;
    for scope in scopes {
        let candidate = &scope["auth"];
        if !candidate.is_null() && candidate != "inherit" {
            auth = candidate;
        }
    }
    let fields: &[&str] = match auth["type"].as_str() {
        Some("basic") => &["username", "password"],
        Some("bearer") => &["token"],
        Some("apikey") => &["key", "value"],
        _ => &[],
    };
    for field in fields {
        add(&auth[field], "http.auth");
    }
    names
}

fn with_path(error: Error, doc: &Document) -> Error {
    match error {
        Error::Config { field, message, .. } => Error::config(doc.path(), field, message),
        other => other,
    }
}

fn effective_header_rows<'a, Source: Copy>(
    scopes: impl IntoIterator<Item = (Source, &'a Value)>,
) -> impl Iterator<Item = (Source, &'a Value)> {
    let mut groups = HashMap::new();
    for (source, scope) in scopes {
        let mut local = HashMap::<_, Vec<_>>::new();
        for row in scope["headers"].as_array().into_iter().flatten() {
            let name = row["name"]
                .as_str()
                .unwrap_or_default()
                .to_ascii_lowercase();
            local.entry(name).or_default().push((source, row));
        }
        // A scope replaces a whole header group, even if all its rows are disabled.
        groups.extend(local);
    }
    groups.into_values().flatten()
}

fn request_header_rows(loaded: &LoadedRequest) -> impl Iterator<Item = (&Document, &Value)> {
    effective_header_rows(
        loaded
            .defaults
            .iter()
            .map(|doc| (doc, &doc.value["request"]))
            .chain(std::iter::once((
                &loaded.request,
                &loaded.request.value["http"],
            ))),
    )
}

fn resolve_headers(loaded: &LoadedRequest, variables: &Variables) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    for (doc, row) in request_header_rows(loaded) {
        let label = row["name"].as_str().unwrap_or_default();
        let name = HeaderName::from_bytes(label.as_bytes())
            .map_err(|_| doc.error("headers.name", "Invalid header name"))?;
        if row["disabled"] == true {
            continue;
        }
        let required = row["required"] == true;
        let required_field = required.then(|| format!("headers.{label}.value"));
        let field = required_field.as_deref().unwrap_or("headers.value");
        let value = variables
            .interpolate(row["value"].as_str().unwrap(), field)
            .map_err(|e| with_path(e, doc))?;
        if required && value.trim().is_empty() {
            return Err(doc.error(field, "A value is required"));
        }
        let mut value = HeaderValue::from_str(&value).map_err(|_| {
            doc.error(
                field,
                "Invalid header value (contains CR, LF, or other disallowed characters)",
            )
        })?;
        value.set_sensitive(row["sensitive"] == true);
        headers.append(name, value);
    }
    Ok(headers)
}

fn merge_settings<'a>(source: &'a Value, settings: &mut BTreeMap<&'a str, &'a Value>) {
    if let Some(object) = source.as_object() {
        for (name, value) in object {
            // Interpret Bruno's zero as inheritance to keep a finite timeout.
            if value == "inherit" || (name == "timeout" && value.as_u64() == Some(0)) {
                continue;
            }
            settings.insert(name.as_str(), value);
        }
    }
}

fn apply_auth(
    doc: &Document,
    auth: &Value,
    variables: &Variables,
    headers: &mut HeaderMap,
    url: &mut Url,
) -> Result<()> {
    let field = |key: &str| -> Result<String> {
        let value = auth[key]
            .as_str()
            .ok_or_else(|| doc.error("http.auth", "Required authentication field is missing"))?;
        variables
            .interpolate(value, "http.auth")
            .map_err(|e| with_path(e, doc))
    };
    match auth["type"].as_str() {
        Some("basic") => {
            if headers.contains_key(AUTHORIZATION) {
                return Err(doc.error(
                    "http.auth",
                    "Authentication conflicts with a manually set Authorization header",
                ));
            }
            let user = field("username")?;
            let password = field("password")?;
            if user.contains(':') {
                return Err(doc.error(
                    "http.auth.username",
                    "Basic authentication username cannot contain ':'",
                ));
            }
            let encoded =
                base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"));
            let mut value = HeaderValue::from_str(&format!("Basic {encoded}"))
                .map_err(|_| doc.error("http.auth", "Invalid Basic authentication"))?;
            value.set_sensitive(true);
            headers.insert(AUTHORIZATION, value);
        }
        Some("bearer") => {
            if headers.contains_key(AUTHORIZATION) {
                return Err(doc.error(
                    "http.auth",
                    "Authentication conflicts with a manually set Authorization header",
                ));
            }
            let token = field("token")?;
            if token.is_empty() {
                return Err(doc.error("http.auth.token", "Bearer token cannot be empty"));
            }
            let mut value = HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| {
                doc.error(
                    "http.auth.token",
                    "Bearer token is not a valid header value",
                )
            })?;
            value.set_sensitive(true);
            headers.insert(AUTHORIZATION, value);
        }
        Some("apikey") => {
            let key = field("key")?;
            let value = field("value")?;
            if key.is_empty() {
                return Err(doc.error("http.auth.key", "API key name is required"));
            }
            match auth["placement"].as_str() {
                Some("header") => {
                    let name = HeaderName::from_bytes(key.as_bytes())
                        .map_err(|_| doc.error("http.auth.key", "Invalid API key header name"))?;
                    if headers.contains_key(&name) {
                        return Err(
                            doc.error("http.auth", "API key conflicts with a manually set header")
                        );
                    }
                    let mut value = HeaderValue::from_str(&value)
                        .map_err(|_| doc.error("http.auth.value", "Invalid API key value"))?;
                    value.set_sensitive(true);
                    headers.insert(name, value);
                }
                Some("query") => {
                    if url.query_pairs().any(|(name, _)| name == key) {
                        return Err(doc.error(
                            "http.auth",
                            "API key conflicts with a manually set query parameter",
                        ));
                    }
                    url.query_pairs_mut().append_pair(&key, &value);
                }
                _ => {
                    return Err(doc.error(
                        "http.auth.placement",
                        "API key placement must be header or query",
                    ));
                }
            }
        }
        _ => return Err(doc.error("http.auth.type", "Authentication type is unsupported")),
    }
    Ok(())
}

/// Cancelling drops the in-flight HTTP future; it cannot undo server-side effects.
pub async fn execute(
    prepared: PreparedRequest,
    cancel: &CancellationToken,
) -> Result<HttpResponse> {
    execute_with_buffer(prepared, cancel, false)
        .await
        .map(HttpResponse::into_heap)
}

pub(crate) async fn execute_with_buffer(
    prepared: PreparedRequest,
    cancel: &CancellationToken,
    reclaimable: bool,
) -> Result<HttpResponse<ResponseBody>> {
    let timeout_ms = prepared.timeout_ms;
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(Error::Cancelled),
        result = tokio::time::timeout(Duration::from_millis(timeout_ms), send(prepared, reclaimable)) =>
            result.map_err(|_| Error::Timeout { timeout_ms })?,
    }
}

async fn send(prepared: PreparedRequest, reclaimable: bool) -> Result<HttpResponse<ResponseBody>> {
    // Keep redirects on the original origin even with forwardAuthorizationHeader enabled.
    // This also protects credentials in custom headers and query parameters.
    let original = prepared.url.clone();
    let follow = prepared.follow_redirects;
    let limit = prepared.max_redirects;
    let policy = reqwest::redirect::Policy::custom(move |attempt| {
        if !follow {
            return attempt.stop();
        }
        if attempt.url().origin() != original.origin() {
            return attempt.stop();
        }
        if attempt.previous().len() > limit {
            return attempt.error("redirect limit");
        }
        attempt.follow()
    });
    // ponytail: one client per execution supports per-request redirect settings;
    // reuse a small client pool when measured connection overhead warrants it.
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(policy)
        .build()
        .map_err(network_error)?;
    let mut request = client
        .request(prepared.method, prepared.url)
        .headers(prepared.headers);
    if let Some(body) = prepared.body {
        request = request.body(body);
    }
    let mut response = request.send().await.map_err(network_error)?;
    let status = response.status().as_u16();
    let headers = response
        .headers()
        .iter()
        .map(|(name, value)| ResponseHeader {
            name: name.as_str().to_owned(),
            value: value.as_bytes().to_vec(),
        })
        .collect();
    if response
        .content_length()
        .is_some_and(|length| length > MAX_RESPONSE_BYTES as u64)
    {
        return Err(Error::BodyTooLarge {
            limit: MAX_RESPONSE_BYTES,
        });
    }
    let mut body = ResponseBody::new(response.content_length().unwrap_or(0) as usize, reclaimable);
    while let Some(chunk) = response.chunk().await.map_err(network_error)? {
        if chunk.len() > MAX_RESPONSE_BYTES - body.len() {
            return Err(Error::BodyTooLarge {
                limit: MAX_RESPONSE_BYTES,
            });
        }
        body.append(&chunk);
    }
    Ok(HttpResponse {
        status,
        headers,
        body,
        assertions: vec![],
    })
}

fn network_error(error: reqwest::Error) -> Error {
    Error::Network(if error.is_connect() {
        NetworkError::Connect
    } else if error.is_redirect() {
        NetworkError::Redirect
    } else if error.is_body() || error.is_decode() {
        NetworkError::Response
    } else {
        NetworkError::Transport
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn history_urls_omit_queries_and_destinations_with_private_values() {
        let context = ExecutionContext {
            overrides: BTreeMap::from([
                ("baseUrl".into(), "https://example.test".into()),
                ("apiKey".into(), "fixture-api-key".into()),
                ("route".into(), "sensitive-route".into()),
            ]),
            secrets: BTreeMap::from([("unused".into(), "private path".into())]),
        };
        for (path, expected) in [
            (
                "/ability?key={{apiKey}}",
                Some("https://example.test/ability"),
            ),
            ("/{{apiKey}}", None),
            ("/{{route}}", None),
            ("/private%20path", None),
            ("/literal-auth-token", None),
            ("/literal-query-token?token=literal-query-token", None),
        ] {
            let document = json!({
                "info": {"type":"http", "name":"History fixture"},
                "http": {
                    "method":"GET",
                    "url": format!("{{{{baseUrl}}}}{path}"),
                    "headers":[
                        {"name":"X-Private","value":"{{route}}","sensitive":true},
                        {"name":"Authorization","value":"Bearer literal-auth-token"}
                    ]
                }
            });
            let loaded = LoadedRequest::standalone(
                Document::from_yaml("request.yml", document.to_string()).unwrap(),
            )
            .unwrap();
            let variables = Variables::new(&loaded, &context).unwrap();
            let prepared = prepare_http(&loaded, &variables).unwrap();
            assert_eq!(
                prepared
                    .history_url(&loaded, &variables, &context)
                    .as_deref(),
                expected,
                "{path}"
            );
        }
    }
}
