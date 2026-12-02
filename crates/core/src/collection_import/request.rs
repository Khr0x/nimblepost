use std::collections::BTreeSet;

use reqwest::{Method, Url, header::HeaderValue};
use serde_json::{Value, json};

use super::{
    Converter, GENERATED_SECRET_PREFIX, credential_key, row_enabled, scope_issue,
    supported_variable, validate_header_name,
};
use crate::collection::nonempty;

type Converted<T> = Result<T, &'static str>;
const QUERY_MISMATCH: &str =
    "The URL and its query rows disagree. Review the export before importing this request.";
const BAD_TEMPLATE: &str = "A placeholder is dynamic, malformed, or unsupported.";

// Classification also covers scopes and requests that conversion later skips.
fn classify_slots(text: &str, secrets: &mut BTreeSet<String>) {
    for tail in text.split("{{").skip(1) {
        if let Some((name, _)) = tail.split_once("}}") {
            let name = name.trim();
            if supported_variable(name) {
                secrets.insert(name.to_owned());
            }
        }
    }
}

pub(super) fn classify_auth(auth: &Value, secrets: &mut BTreeSet<String>) {
    if let Some(fields) = auth.as_object() {
        for (kind, rows) in fields {
            for row in rows.as_array().into_iter().flatten() {
                let Some(key) = row["key"].as_str() else {
                    continue;
                };
                let sensitive = match kind.as_str() {
                    "apikey" => key == "value",
                    "hawk" if key == "authKey" => true,
                    "basic" | "digest" | "ntlm" => matches!(key, "username" | "password"),
                    _ => {
                        credential_key(key)
                            || matches!(
                                key,
                                "consumerKey" | "consumerSecret" | "tokenSecret" | "secretKey"
                            )
                    }
                };
                if sensitive && let Some(value) = row["value"].as_str() {
                    classify_slots(value, secrets);
                }
            }
        }
    }
}

pub(super) fn classify_credentials(request: &Value, secrets: &mut BTreeSet<String>) {
    classify_auth(&request["auth"], secrets);
    let url = request.get("url").unwrap_or(request);
    for rows in [&request["header"], &url["query"]] {
        for row in rows.as_array().into_iter().flatten() {
            if row["key"].as_str().is_some_and(credential_key)
                && let Some(value) = row["value"].as_str()
            {
                classify_slots(value, secrets);
            }
        }
    }
    if let Some(headers) = request["header"].as_str() {
        for (name, value) in headers.lines().filter_map(|line| line.split_once(':')) {
            if credential_key(name.trim()) {
                classify_slots(value, secrets);
            }
        }
    }
    let raw = url
        .as_str()
        .or_else(|| url["raw"].as_str())
        .unwrap_or_default();
    if let Some(authority) = raw
        .split_once("://")
        .and_then(|(_, tail)| tail.split(['/', '?', '#']).next())
        && let Some((userinfo, _)) = authority.rsplit_once('@')
    {
        classify_slots(userinfo, secrets);
    }
    if let Some(auth) = url["auth"].as_object() {
        for field in ["user", "username", "password"] {
            if let Some(text) = auth.get(field).and_then(Value::as_str) {
                classify_slots(text, secrets);
            }
        }
    }
    if let Some((_, query)) = raw.split_once('?') {
        for (key, value) in query.split('&').filter_map(|part| part.split_once('=')) {
            if decode_query_field(key).is_ok_and(|key| credential_key(&key)) {
                classify_slots(value, secrets);
            }
        }
    }
}

pub(super) fn convert(
    scan: &mut Converter<'_>,
    item: &Value,
    inherited_auth: &Value,
    name: &str,
    seq: usize,
    location: &str,
) -> Converted<Value> {
    let request = &item["request"];
    if let Some(issue) = scope_issue(request) {
        return Err(issue);
    }
    let (method, url) = if request.is_string() {
        ("GET", request)
    } else {
        (
            request["method"]
                .as_str()
                .ok_or("The request needs an HTTP method.")?,
            &request["url"],
        )
    };
    Method::from_bytes(method.as_bytes()).map_err(|_| "The HTTP method is invalid.")?;
    let (variables, invalid) = scan.variables(&item["variable"], location);
    if let Some(issue) = invalid {
        return Err(issue);
    }
    if nonempty(&request["description"]) {
        scan.notice(location, "Request documentation is omitted.");
    }
    let mut result = RequestConverter {
        secrets: BTreeSet::new(),
        referenced_secrets: BTreeSet::new(),
        request_id: scan.preview.items.len() + 1,
        generated: 0,
    };
    let (url, params) = result.url(url)?;
    let headers = result.headers(&request["header"])?;
    let body = body(&request["body"])?;
    let auth = result.auth(
        request
            .get("auth")
            .filter(|auth| !auth.is_null())
            .unwrap_or(inherited_auth),
        &url,
        &headers,
        &params,
    )?;
    let mut http = json!({"method": method, "url":url});
    if !params.is_empty() {
        http["params"] = params.into();
    }
    if !headers.is_empty() {
        http["headers"] = headers.into();
    }
    if let Some(body) = body {
        http["body"] = body;
    }
    if let Some(auth) = auth {
        http["auth"] = auth;
    }
    let mut out = json!({"info":{"type":"http","name":name,"seq":seq}, "http":http});
    if !variables.is_empty() {
        out["runtime"] = json!({"variables":variables});
    }
    scan.secrets.extend(result.secrets);
    scan.referenced_secrets.extend(result.referenced_secrets);
    Ok(out)
}

struct RequestConverter {
    secrets: BTreeSet<String>,
    referenced_secrets: BTreeSet<String>,
    request_id: usize,
    generated: usize,
}

impl RequestConverter {
    fn credential(&mut self, original: &str) -> Converted<String> {
        substitute_slots(
            original,
            "np-value",
            |name| {
                self.secrets.insert(name.into());
            },
            false,
        )?;
        if let Some(name) = original
            .strip_prefix("{{")
            .and_then(|part| part.strip_suffix("}}"))
            .map(str::trim)
            .filter(|name| supported_variable(name))
        {
            self.referenced_secrets.insert(name.into());
            return Ok(original.to_owned());
        }
        self.generated += 1;
        let name = format!(
            "{GENERATED_SECRET_PREFIX}{}_{}",
            self.request_id, self.generated
        );
        self.referenced_secrets.insert(name.clone());
        Ok(format!("{{{{{name}}}}}"))
    }

    fn headers(&mut self, raw: &Value) -> Converted<Vec<Value>> {
        if raw.is_null() {
            return Ok(Vec::new());
        }
        let rows = raw
            .as_array()
            .ok_or("Use Postman header rows, not a header text block.")?;
        rows.iter()
            .map(|row| {
                let enabled = row_enabled(row).ok_or("A header has an invalid enabled state.")?;
                let name = row["key"].as_str().ok_or("A header needs a name.")?;
                let value = row["value"]
                    .as_str()
                    .ok_or("A header needs a string value.")?;
                validate_header_name(name, enabled)?;
                let value = if credential_key(name) {
                    self.credential(value)?
                } else {
                    let sample = sample(value, false)?;
                    if enabled && HeaderValue::from_str(&sample).is_err() {
                        return Err("A header contains an invalid value.");
                    }
                    value.to_owned()
                };
                let mut header = json!({"name":name,"value":value});
                if !enabled {
                    header["disabled"] = true.into();
                }
                Ok(header)
            })
            .collect()
    }

    fn url(&mut self, input: &Value) -> Converted<(String, Vec<Value>)> {
        let raw = input
            .as_str()
            .or_else(|| input["raw"].as_str())
            .ok_or("Use an HTTP or HTTPS URL with a raw value.")?;
        if raw.is_empty() || raw.chars().any(char::is_control) || raw.contains(['#', '\\']) {
            return Err("The URL contains unsupported characters or a fragment.");
        }
        if nonempty(&input["variable"]) || nonempty(&input["auth"]) {
            return Err("URL path variables and embedded credentials cannot be imported.");
        }
        let (base, raw_query) = raw
            .split_once('?')
            .map_or((raw, None), |(base, query)| (base, Some(query)));
        let mut example = sample(base, false)?;
        if example.chars().any(char::is_whitespace) {
            return Err("The URL contains unsupported whitespace.");
        }
        if let Some(end) = base
            .strip_prefix("{{")
            .and_then(|tail| tail.find("}}"))
            .map(|end| end + 4)
        {
            if !base[end..].contains("://") {
                example.replace_range(.."np-value".len(), "https://postman.invalid");
            } else if base[end..].starts_with("://") {
                example.replace_range(.."np-value".len(), "https");
            }
        }
        let parsed = Url::parse(&example)
            .map_err(|_| "Use an absolute HTTP or HTTPS URL or an HTTP base URL variable.")?;
        if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
            return Err("Only HTTP and HTTPS URLs can be imported.");
        }
        if !parsed.username().is_empty()
            || parsed.password().is_some()
            || example.split_once("://").is_some_and(|(_, tail)| {
                tail.split('/')
                    .next()
                    .is_some_and(|host| host.contains('@'))
            })
        {
            return Err("Credentials embedded in the URL cannot be imported.");
        }
        if parsed
            .path_segments()
            .is_some_and(|parts| parts.into_iter().any(|part| part.starts_with(':')))
        {
            return Err("Postman URL path variables cannot be imported.");
        }
        let raw_rows = query_pairs(raw_query.unwrap_or_default())?;
        let structured = &input["query"];
        if structured.is_null() {
            // Keep literal fields in the URL until the first field that needs a row.
            // The runtime appends rows after that prefix, preserving duplicate order.
            let Some(first) = raw_rows
                .iter()
                .position(|row| row.encoded_value().contains("{{") || credential_key(&row.name))
            else {
                return Ok((raw.to_owned(), vec![]));
            };
            let mut url = base.to_owned();
            for (index, row) in raw_rows[..first].iter().enumerate() {
                url.push(if index == 0 { '?' } else { '&' });
                // URL parsing trims a trailing space before the runtime appends rows.
                url.push_str(&row.raw.replace(' ', "%20"));
            }
            let mut params = Vec::new();
            for row in &raw_rows[first..] {
                let value = if credential_key(&row.name) {
                    // An encoded credential literal gets a fresh secret declaration.
                    row.encoded_value()
                } else {
                    row.param_value()?
                };
                params.push(self.query(&row.name, value, true)?);
            }
            return Ok((url, params));
        }
        let values = structured
            .as_array()
            .ok_or("The URL query list is invalid.")?;
        // Some exports include disabled rows in raw. Others only serialize active rows.
        let includes_disabled = raw_rows.len() == values.len();
        let mut pairs = raw_rows.iter();
        let mut params = Vec::with_capacity(values.len());
        for row in values {
            let name = row["key"]
                .as_str()
                .ok_or("A query parameter needs a name.")?;
            let value = row["value"]
                .as_str()
                .or_else(|| row["value"].is_null().then_some(""))
                .ok_or("A query parameter needs a string value.")?;
            let enabled =
                row_enabled(row).ok_or("A query parameter has an invalid enabled state.")?;
            if !raw_rows.is_empty() && (enabled || includes_disabled) {
                let pair = pairs
                    .next()
                    .filter(|pair| pair.matches(name, value))
                    .ok_or(QUERY_MISMATCH)?;
                params.push(self.query(&pair.name, pair.param_value()?, enabled)?);
            } else {
                // Without a matching raw field, the structured text is authoritative.
                params.push(self.query(name, value, enabled)?);
            }
        }
        if pairs.next().is_some() {
            return Err(QUERY_MISMATCH);
        }
        Ok((base.to_owned(), params))
    }

    fn query(&mut self, name: &str, value: &str, enabled: bool) -> Converted<Value> {
        literal_query_key(name)?;
        let value = if credential_key(name) {
            self.credential(value)?
        } else {
            sample(value, false)?;
            value.to_owned()
        };
        let mut param = json!({"type":"query","name":name,"value":value});
        if !enabled {
            param["disabled"] = true.into();
        }
        Ok(param)
    }

    fn auth(
        &mut self,
        auth: &Value,
        url: &str,
        headers: &[Value],
        params: &[Value],
    ) -> Converted<Option<Value>> {
        let header_in_use = |name: &str| {
            headers.iter().any(|row| {
                row["disabled"] != true && row["name"].as_str().unwrap().eq_ignore_ascii_case(name)
            })
        };
        let kind = if auth.is_null() {
            "noauth"
        } else {
            auth["type"]
                .as_str()
                .ok_or("Postman authentication is invalid.")?
        };
        let auth = match kind {
            "noauth" => return Ok(None),
            "basic" | "bearer" if header_in_use("authorization") => {
                return Err("Postman authentication conflicts with an Authorization header.");
            }
            "basic" => {
                json!({"type":"basic", "username":self.credential(auth_field(auth, kind,"username")?)?, "password":self.credential(auth_field(auth, kind,"password")?)?})
            }
            "bearer" => {
                json!({"type":"bearer", "token":self.credential(auth_field(auth, kind,"token")?)?})
            }
            "apikey" => {
                let key = auth_field(auth, kind, "key")?;
                let placement = auth_field(auth, kind, "in")?;
                match placement {
                    "header" => {
                        validate_header_name(key, true)?;
                        if header_in_use(key) {
                            return Err("API key authentication conflicts with a header.");
                        }
                    }
                    "query" => {
                        literal_query_key(key)?;
                        if params
                            .iter()
                            .any(|row| row["disabled"] != true && row["name"] == key)
                            || url.split_once('?').is_some_and(|(_, query)| {
                                query_pairs(query)
                                    .is_ok_and(|pairs| pairs.iter().any(|row| row.name == key))
                            })
                        {
                            return Err("API key authentication conflicts with a query parameter.");
                        }
                    }
                    _ => {
                        return Err(
                            "The API key has an invalid or conflicting header or placement.",
                        );
                    }
                }
                json!({"type":"apikey","key":key,"placement":placement,"value":self.credential(auth_field(auth,kind,"value")?)?})
            }
            _ => return Err("This Postman authentication type cannot be imported."),
        };
        Ok(Some(auth))
    }
}

fn auth_field<'a>(auth: &'a Value, kind: &str, key: &str) -> Converted<&'a str> {
    let values = auth[kind]
        .as_array()
        .ok_or("Postman authentication fields are invalid.")?;
    let mut fields = values.iter().filter(|field| field["key"] == key);
    let value = fields
        .next()
        .and_then(|field| field["value"].as_str())
        .ok_or("A required authentication value is missing.")?;
    if fields.next().is_some() {
        return Err("Postman authentication has duplicate fields.");
    }
    Ok(value)
}

fn body(input: &Value) -> Converted<Option<Value>> {
    if input.is_null() || input["disabled"] == true {
        return Ok(None);
    }
    if input["mode"] != "raw" {
        return Err("Only raw text, JSON, and XML Postman bodies can be imported.");
    }
    let data = input["raw"]
        .as_str()
        .ok_or("The raw body needs a string value.")?;
    let kind = match input["options"]["raw"]["language"]
        .as_str()
        .unwrap_or("text")
    {
        kind @ ("text" | "json" | "xml") => kind,
        _ => return Err("Only raw text, JSON, and XML Postman bodies can be imported."),
    };
    sample(data, true)?;
    if kind == "json"
        && !data.contains("{{")
        && crate::json::JsonReader::parse(data.as_bytes()).is_err()
    {
        return Err("The raw JSON body is invalid.");
    }
    Ok(Some(json!({"type":kind,"data":data})))
}

struct RawQueryPair<'a> {
    raw: &'a str,
    name: String,
    value: String,
}

impl RawQueryPair<'_> {
    fn encoded_value(&self) -> &str {
        self.raw.split_once('=').map_or("", |(_, value)| value)
    }

    fn param_value(&self) -> Converted<&str> {
        param_value(self.encoded_value(), &self.value)
    }

    fn matches(&self, name: &str, value: &str) -> bool {
        // A structured field may contain decoded text or the SDK's encoded spelling.
        let matches_field = |field: &str, decoded: &str| {
            field == decoded || decode_query_field(field).is_ok_and(|text| text == decoded)
        };
        matches_field(name, &self.name)
            && matches_field(value, &self.value)
            && (value == self.value || param_value(value, &self.value).is_ok())
    }
}

fn param_value<'a>(encoded: &str, decoded: &'a str) -> Converted<&'a str> {
    if decoded.contains("{{") || decoded.contains("}}") {
        let expected = decode_query_field(&sample(encoded, false)?)?;
        if sample(decoded, false).ok().as_ref() != Some(&expected) {
            return Err("Encoded literal braces cannot be represented in this query row.");
        }
    }
    Ok(decoded)
}

fn decode_query_field(field: &str) -> Converted<String> {
    percent_encoding::percent_decode_str(&field.replace('+', " "))
        .decode_utf8()
        .map(|value| value.into_owned())
        .map_err(|_| "The URL query needs valid UTF-8 encoding.")
}

fn query_pairs(raw: &str) -> Converted<Vec<RawQueryPair<'_>>> {
    raw.split('&')
        .filter(|part| !part.is_empty())
        .map(|part| {
            let (key, value) = part.split_once('=').unwrap_or((part, ""));
            let name = decode_query_field(key)?;
            literal_query_key(&name)?;
            sample(value, false)?;
            Ok(RawQueryPair {
                raw: part,
                name,
                value: decode_query_field(value)?,
            })
        })
        .collect()
}

fn literal_query_key(name: &str) -> Converted<()> {
    if name.is_empty() || name.contains(['{', '}']) || name.chars().any(char::is_control) {
        return Err("Use literal nonempty query parameter names.");
    }
    Ok(())
}

fn sample(text: &str, body: bool) -> Converted<String> {
    substitute_slots(text, "np-value", |_| {}, body)
}

fn substitute_slots(
    mut text: &str,
    replacement: &str,
    mut visit: impl FnMut(&str),
    allow_closing_braces: bool,
) -> Converted<String> {
    let mut out = String::with_capacity(text.len());
    while let Some((before, tail)) = text.split_once("{{") {
        if !allow_closing_braces && before.contains("}}") {
            return Err(BAD_TEMPLATE);
        }
        let (name, remainder) = tail.split_once("}}").ok_or(BAD_TEMPLATE)?;
        let name = name.trim();
        if !supported_variable(name) {
            return Err(BAD_TEMPLATE);
        }
        visit(name);
        out.push_str(before);
        out.push_str(replacement);
        text = remainder;
    }
    if !allow_closing_braces && text.contains("}}") {
        return Err(BAD_TEMPLATE);
    }
    out.push_str(text);
    Ok(out)
}
