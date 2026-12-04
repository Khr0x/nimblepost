use reqwest::Url;
use serde::Serialize;
use serde_json::Value;

use super::super::{ImportError, credential_key};
use super::refs::{Converted, Issue};

const MAX_URL_BYTES: usize = 2048;

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Server {
    pub(super) url: String,
    pub(super) relative: bool,
}

pub(super) fn servers(value: Option<&Value>) -> Converted<Option<Vec<Server>>> {
    let Some(value) = value else {
        return Ok(None);
    };
    let values = value
        .as_array()
        .ok_or("The server list must be an array.")?;
    if values.len() > 128 {
        return Err(
            ImportError::new("limit", "OpenAPI", "Use at most 128 servers per scope.").into(),
        );
    }
    if values.is_empty() {
        return Ok(None);
    }
    let mut out = Vec::new();
    for value in values {
        if let Ok(server) = parse(value)
            && !out.contains(&server)
        {
            out.push(server);
        }
    }
    if out.is_empty() {
        return Err("This scope has no usable HTTP server URLs.".into());
    }
    Ok(Some(out))
}

pub(super) fn fallback() -> Vec<Server> {
    vec![Server {
        url: "/".into(),
        relative: true,
    }]
}

fn parse(doc: &Value) -> Converted<Server> {
    let mut source = doc["url"]
        .as_str()
        .filter(|value| !value.is_empty() && value.len() <= MAX_URL_BYTES)
        .ok_or("The server URL is missing or too long.")?;
    let mut url = String::new();
    while let Some((before, rest)) = source.split_once('{') {
        if before.contains('}') {
            return Err(invalid());
        }
        let (name, tail) = rest.split_once('}').ok_or_else(invalid)?;
        let variable = &doc["variables"][name];
        if credential_key(name) || variable["x-secret"] == true {
            return Err("Credential variables cannot be included in an OpenAPI server URL.".into());
        }
        let default = variable["default"]
            .as_str()
            .filter(|v| !v.contains(['{', '}', '?', '#', '\\']))
            .ok_or("Server variables need safe default values.")?;
        if let Some(values) = variable.get("enum")
            && values
                .as_array()
                .is_none_or(|values| !values.iter().any(|v| v == default))
        {
            return Err("A server variable default is not in its allowed values.".into());
        }
        if url.len() + before.len() + default.len() > MAX_URL_BYTES {
            return Err(invalid());
        }
        url.push_str(before);
        url.push_str(default);
        source = tail;
    }
    url.push_str(source);
    if url.is_empty()
        || url.len() > MAX_URL_BYTES
        || url.starts_with("//")
        || url.contains(['{', '}', '?', '#', '\\'])
        || url.chars().any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(invalid());
    }
    // Only a colon in the first segment can introduce a scheme.
    if url
        .split('/')
        .next()
        .is_some_and(|first| first.contains(':'))
    {
        absolute(&url)?;
        Ok(Server {
            url,
            relative: false,
        })
    } else {
        let path = if url.starts_with('/') {
            url
        } else {
            format!("/{url}")
        };
        Ok(Server {
            url: path,
            relative: true,
        })
    }
}

pub(super) fn base(server: &Server, origin: Option<&str>) -> Converted<String> {
    let value = if server.relative {
        let origin = origin.ok_or("Enter an HTTP(S) origin for a relative server.")?;
        if origin.contains(['?', '#', '\\'])
            || origin
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control())
        {
            return Err(invalid());
        }
        let parsed = absolute(origin)?;
        if parsed.path() != "/" {
            return Err("Use a server origin without a path, query or fragment.".into());
        }
        format!("{}{}", parsed.as_str().trim_end_matches('/'), server.url)
    } else {
        server.url.clone()
    };
    let parsed = absolute(&value)?;
    // The root supplies no path prefix. Other server paths keep their empty segments.
    if parsed.path() == "/" {
        return Ok(parsed.origin().ascii_serialization());
    }
    Ok(parsed.to_string())
}

fn absolute(value: &str) -> Converted<Url> {
    let (scheme, rest) = value.split_once("://").ok_or_else(invalid)?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(invalid());
    }
    let authority = rest.split('/').next().unwrap_or_default();
    if authority.is_empty() || authority.contains('@') {
        return Err(invalid());
    }
    let parsed = Url::parse(value).map_err(|_| invalid())?;
    if parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(parsed)
}

fn invalid() -> Issue {
    "Use an HTTP(S) server with no credentials, query or fragment.".into()
}
