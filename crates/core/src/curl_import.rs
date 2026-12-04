use reqwest::{
    Method, Url,
    header::{HeaderName, HeaderValue},
};
use serde::Serialize;
use serde_json::{Value, json};

use crate::{
    Document, DocumentKind, collection::MAX_YAML_BYTES, credentials::credential_key,
    storage::compact_generated_yaml,
};

const MAX_ARGUMENTS: usize = 2_048;
type ImportResult<T> = std::result::Result<T, CurlImportError>;

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CurlImportError {
    pub code: &'static str,
    pub argument: Option<usize>,
    pub message: &'static str,
}

impl CurlImportError {
    fn invalid(argument: usize, message: &'static str) -> Self {
        Self {
            code: "invalid-source",
            argument: Some(argument),
            message,
        }
    }

    fn unsupported(argument: usize, message: &'static str) -> Self {
        Self {
            code: "unsupported-feature",
            argument: Some(argument),
            message,
        }
    }

    fn limit(message: &'static str) -> Self {
        Self {
            code: "limit",
            argument: None,
            message,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CurlImport {
    pub document: Value,
    pub omitted_credentials: Vec<usize>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Quote {
    Single,
    Double,
}

fn finish_word(words: &mut Vec<String>, word: &mut Option<String>) -> ImportResult<()> {
    if let Some(word) = word.take() {
        if words.len() == MAX_ARGUMENTS {
            return Err(CurlImportError::limit("Use at most 2,048 arguments."));
        }
        words.push(word);
    }
    Ok(())
}

fn tokenize(source: &str) -> ImportResult<Vec<String>> {
    let mut tail = source.chars().peekable();
    let mut words = Vec::new();
    let mut word = None;
    let mut quote = None;
    let mut ended = false;

    while let Some(ch) = tail.next() {
        let argument = words.len() + 1;
        if ended {
            if matches!(ch, ' ' | '\t' | '\r' | '\n') {
                continue;
            }
            return Err(CurlImportError::unsupported(
                argument,
                "Paste one command. End continued lines with a backslash.",
            ));
        }
        match (quote, ch) {
            (Some(Quote::Single), '\'') | (Some(Quote::Double), '"') => quote = None,
            (None, '\'' | '"') => {
                quote = Some(if ch == '\'' {
                    Quote::Single
                } else {
                    Quote::Double
                });
                word.get_or_insert_with(String::new);
            }
            (None | Some(Quote::Double), '\\') => {
                let next = tail.next().ok_or_else(|| {
                    CurlImportError::invalid(argument, "Complete the backslash escape.")
                })?;
                if next == '\r' && tail.peek() == Some(&'\n') {
                    tail.next();
                    continue;
                }
                if next != '\n' {
                    let word = word.get_or_insert_with(String::new);
                    if quote == Some(Quote::Double) && !matches!(next, '$' | '`' | '"' | '\\') {
                        word.push('\\');
                    }
                    word.push(next);
                }
            }
            (None, '~') if word.is_none() => {
                return Err(CurlImportError::unsupported(
                    argument,
                    "Quote a leading tilde to use it literally.",
                ));
            }
            (None, '#') if word.is_none() => {
                return Err(CurlImportError::unsupported(
                    argument,
                    "Remove shell comments.",
                ));
            }
            (None | Some(Quote::Double), '$' | '`')
            | (None, '|' | '&' | ';' | '<' | '>' | '(' | ')' | '*' | '?' | '[' | ']' | '{' | '}') =>
            {
                return Err(CurlImportError::unsupported(
                    argument,
                    "Use a literal cURL command. Quote literal shell characters and remove expansions or shell operators.",
                ));
            }
            (None, ' ' | '\t') => finish_word(&mut words, &mut word)?,
            (None, '\r') if tail.peek() == Some(&'\n') => {}
            (None, '\n') => {
                finish_word(&mut words, &mut word)?;
                ended = !words.is_empty();
            }
            (_, ch) => word.get_or_insert_with(String::new).push(ch),
        }
    }
    if quote.is_some() {
        return Err(CurlImportError::invalid(
            words.len() + 1,
            "Close the quoted argument.",
        ));
    }
    finish_word(&mut words, &mut word)?;
    Ok(words)
}

fn option(arg: &str) -> (&str, Option<&str>) {
    if arg.starts_with("--") {
        return arg
            .split_once('=')
            .map_or((arg, None), |(name, value)| (name, Some(value)));
    }
    match arg.get(..2) {
        Some(name @ ("-X" | "-H" | "-d" | "-u" | "-b")) if arg.len() > 2 => (name, Some(&arg[2..])),
        _ => (arg, None),
    }
}

fn one_url<'a>(
    url: &mut Option<(&'a str, usize)>,
    value: &'a str,
    argument: usize,
) -> ImportResult<()> {
    if url.is_some() {
        return Err(CurlImportError::unsupported(
            argument,
            "Import one URL at a time.",
        ));
    }
    *url = Some((value, argument));
    Ok(())
}

fn check_url(raw: &str, argument: usize) -> ImportResult<()> {
    let invalid = || {
        CurlImportError::invalid(
            argument,
            "Use an absolute HTTP or HTTPS URL without a fragment.",
        )
    };
    let (_, remainder) = raw.split_once("://").ok_or_else(invalid)?;
    let authority = remainder.split(['/', '?', '#']).next().unwrap_or_default();
    let parsed = Url::parse(raw).map_err(|_| invalid())?;
    if !matches!(parsed.scheme(), "http" | "https")
        || parsed.host_str().is_none()
        || parsed.fragment().is_some()
        || authority.is_empty()
        || raw.contains('\\')
        || raw.chars().any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err(invalid());
    }
    if authority.contains('@') || parsed.query_pairs().any(|(name, _)| credential_key(&name)) {
        return Err(CurlImportError {
            code: "secret-decision",
            argument: Some(argument),
            message: "Remove credentials from the URL before importing.",
        });
    }
    let ipv6 = authority.starts_with('[');
    if raw.contains(['{', '}'])
        || (if ipv6 {
            raw.split_once(']').map_or(raw, |(_, rest)| rest)
        } else {
            raw
        })
        .contains(['[', ']'])
    {
        return Err(CurlImportError::unsupported(
            argument,
            "Replace URL ranges and globs with one literal URL.",
        ));
    }
    Ok(())
}

fn read_header(
    headers: &mut Vec<(String, String)>,
    omitted: &mut Vec<usize>,
    value: &str,
    argument: usize,
) -> ImportResult<()> {
    let invalid = || {
        CurlImportError::invalid(
            argument,
            "Use a header in Name: value form with a nonempty value.",
        )
    };
    let (name, data) = value.split_once(':').ok_or_else(invalid)?;
    let canonical = HeaderName::from_bytes(name.as_bytes()).map_err(|_| invalid())?;
    let data = data.trim_matches([' ', '\t']);
    if data.is_empty() || HeaderValue::from_str(data).is_err() {
        return Err(invalid());
    }
    match canonical.as_str() {
        name if credential_key(name) => omitted.push(argument),
        "host" | "content-length" | "transfer-encoding" | "connection" | "upgrade" => {
            return Err(CurlImportError::unsupported(
                argument,
                "Remove manually supplied transport headers.",
            ));
        }
        _ if data.contains("{{") || data.contains("}}") => {
            return Err(CurlImportError::unsupported(
                argument,
                "Remove placeholder delimiters from the header value.",
            ));
        }
        _ => headers.push((name.into(), data.into())),
    }
    Ok(())
}

fn add_default_header(headers: &mut Vec<(String, String)>, name: &str, value: &str) {
    if !headers
        .iter()
        .any(|(header, _)| header.eq_ignore_ascii_case(name))
    {
        headers.push((name.into(), value.into()));
    }
}

/// Convert literal cURL input into a reviewable OpenCollection request without side effects.
pub fn preview_curl_import(source: &str) -> ImportResult<CurlImport> {
    if source.len() > MAX_YAML_BYTES {
        return Err(CurlImportError::limit("The cURL command exceeds 8 MiB."));
    }
    if source.contains('\0') {
        return Err(CurlImportError::invalid(1, "Remove NUL characters."));
    }
    let words = tokenize(source)?;
    if !matches!(words.first().map(String::as_str), Some("curl" | "curl.exe")) {
        return Err(CurlImportError::invalid(
            1,
            "Paste a command starting with curl or curl.exe.",
        ));
    }
    let mut args = words.iter().map(String::as_str).enumerate().skip(1);
    let mut parse_options = true;
    let mut url = None;
    let mut method = None;
    let mut head = false;
    let mut headers = Vec::new();
    let mut body = None;
    let mut omitted_credentials = Vec::new();

    while let Some((index, arg)) = args.next() {
        let argument = index + 1;
        if !parse_options || !arg.starts_with('-') {
            one_url(&mut url, arg, argument)?;
            continue;
        }
        let (flag, inline) = option(arg);
        match (flag, inline) {
            ("--", None) => {
                parse_options = false;
                continue;
            }
            ("-I" | "--head", None) => {
                if head || method.is_some() || body.is_some() {
                    return Err(CurlImportError::unsupported(
                        argument,
                        "Use --head by itself with no method or body option.",
                    ));
                }
                head = true;
                continue;
            }
            _ => {}
        }
        if !matches!(
            flag,
            "--url"
                | "-X"
                | "--request"
                | "-H"
                | "--header"
                | "-d"
                | "--data"
                | "--data-ascii"
                | "--data-raw"
                | "--data-binary"
                | "--json"
                | "-u"
                | "--user"
                | "--oauth2-bearer"
                | "-b"
                | "--cookie"
        ) {
            return Err(CurlImportError::unsupported(
                argument,
                "Remove the unsupported cURL option before importing.",
            ));
        }
        let value = inline
            .or_else(|| args.next().map(|(_, value)| value))
            .ok_or_else(|| {
                CurlImportError::invalid(argument, "Supply a value for this cURL option.")
            })?;
        match flag {
            "--url" => one_url(&mut url, value, argument)?,
            "-X" | "--request" => {
                if head || method.is_some() {
                    return Err(CurlImportError::unsupported(
                        argument,
                        "Use one HTTP method.",
                    ));
                }
                Method::from_bytes(value.as_bytes()).map_err(|_| {
                    CurlImportError::invalid(argument, "Supply a valid HTTP method.")
                })?;
                method = Some(value);
            }
            "-H" | "--header" => {
                if value.starts_with('@') {
                    return Err(CurlImportError::unsupported(
                        argument,
                        "Paste literal headers instead of a file reference.",
                    ));
                }
                read_header(&mut headers, &mut omitted_credentials, value, argument)?;
            }
            "-u" | "--user" | "--oauth2-bearer" => omitted_credentials.push(argument),
            "-b" | "--cookie" => {
                if value.starts_with('@') || !value.contains('=') {
                    return Err(CurlImportError::unsupported(
                        argument,
                        "Cookie files cannot be imported.",
                    ));
                }
                omitted_credentials.push(argument);
            }
            _ => {
                if head || body.is_some() {
                    return Err(CurlImportError::unsupported(
                        argument,
                        "Use one request body and omit --head.",
                    ));
                }
                if (flag != "--data-raw" && value.starts_with('@')) || value.contains("{{") {
                    return Err(CurlImportError::unsupported(
                        argument,
                        "Paste body data without file references or template placeholders.",
                    ));
                }
                body = Some((value, flag == "--json", argument));
            }
        }
    }
    let (url, argument) =
        url.ok_or_else(|| CurlImportError::invalid(1, "Supply one HTTP or HTTPS URL."))?;
    check_url(url, argument)?;
    let method = method.unwrap_or(if head {
        "HEAD"
    } else if body.is_some() {
        "POST"
    } else {
        "GET"
    });
    let mut http = json!({ "method": method, "url": url });
    if let Some((data, json_flag, argument)) = body {
        let default_content_type = if json_flag {
            "application/json"
        } else {
            "application/x-www-form-urlencoded"
        };
        add_default_header(&mut headers, "Content-Type", default_content_type);
        if json_flag {
            add_default_header(&mut headers, "Accept", "application/json");
        }
        let media_type = headers
            .iter()
            .find(|(header, _)| header.eq_ignore_ascii_case("Content-Type"))
            .map(|(_, value)| value.split(';').next().unwrap().trim().to_ascii_lowercase());
        let kind = match media_type.as_deref() {
            Some(value) if value == "application/json" || value.ends_with("+json") => {
                if crate::json::JsonReader::parse(data.as_bytes()).is_err() {
                    return Err(CurlImportError::invalid(
                        argument,
                        "Supply a valid JSON body for the JSON media type.",
                    ));
                }
                "json"
            }
            Some(value)
                if matches!(value, "application/xml" | "text/xml") || value.ends_with("+xml") =>
            {
                "xml"
            }
            _ => "text",
        };
        http["body"] = json!({ "type": kind, "data": data });
    }
    if !headers.is_empty() {
        http["headers"] = Value::Array(
            headers
                .into_iter()
                .map(|(name, value)| json!({ "name": name, "value": value }))
                .collect(),
        );
    }
    let document = json!({
        "info": { "name": "Imported cURL", "type": "http" },
        "http": http,
        "settings": { "followRedirects": false }
    });
    let mut source = document.to_string();
    compact_generated_yaml(&mut source, &document);
    if source.len() > MAX_YAML_BYTES {
        return Err(CurlImportError::limit(
            "The imported request exceeds 8 MiB.",
        ));
    }
    Document::from_generated_yaml("curl-import".into(), source, &document)
        .and_then(|document| document.validate(DocumentKind::HttpRequest))
        .map_err(|_| {
            CurlImportError::invalid(
                1,
                "This request could not be represented in OpenCollection.",
            )
        })?;
    Ok(CurlImport {
        document,
        omitted_credentials,
    })
}
