use reqwest::header::HeaderName;
use serde::Serialize;
use serde_json::{Value, json};

use crate::{Document, HttpResponse, Result};

#[derive(Clone, Debug, Serialize)]
pub struct AssertionResult {
    pub kind: &'static str,
    pub index: usize,
    pub status: &'static str,
    pub message: &'static str,
}

impl AssertionResult {
    pub(crate) fn new(
        kind: &'static str,
        index: usize,
        result: std::result::Result<bool, &'static str>,
    ) -> Self {
        let (status, message) = match result {
            Ok(true) => ("passed", "Condition matched"),
            Ok(false) => ("failed", "Condition did not match"),
            Err(message) => ("error", message),
        };
        Self {
            kind,
            index,
            status,
            message,
        }
    }
}

enum Selector<'a> {
    Status,
    Time,
    Header(HeaderName),
    Json(&'a str),
}

enum Operator {
    Eq,
    Ne,
    Lt,
    Lte,
    Gt,
    Gte,
    Contains,
    Exists,
}

pub(crate) struct Assertion<'a> {
    index: usize,
    selector: Selector<'a>,
    operator: Operator,
    expected: Value,
}

impl<'a> Assertion<'a> {
    pub(crate) fn parse(doc: &'a Document) -> Result<Vec<Self>> {
        let raw = &doc.value()["runtime"]["assertions"];
        if raw.is_null() {
            return Ok(vec![]);
        }
        let field = "runtime.assertions";
        let rows = raw
            .as_array()
            .filter(|rows| rows.len() <= 64)
            .ok_or_else(|| doc.error(field, "Use at most 64 assertions"))?;
        rows.iter()
            .enumerate()
            .filter(|(_, row)| row["disabled"] != true)
            .map(|(index, row)| {
                let selector = match row["expression"].as_str() {
                    Some("response.status") => Selector::Status,
                    Some("response.time") => Selector::Time,
                    Some(value) if value.starts_with("response.headers.") => Selector::Header(
                        HeaderName::from_bytes(&value.as_bytes()["response.headers.".len()..])
                            .map_err(|_| doc.error(field, "Invalid assertion header name"))?,
                    ),
                    Some(value) if value.starts_with("response.body#") => {
                        let pointer = &value["response.body#".len()..];
                        if !pointer.is_empty() && !pointer.starts_with('/') {
                            return Err(doc.error(field, "Use a JSON Pointer after response.body#"));
                        }
                        Selector::Json(pointer)
                    }
                    _ => return Err(doc.error(field, "Unsupported assertion selector")),
                };
                let operator = match row["operator"].as_str() {
                    Some("eq") => Operator::Eq,
                    Some("ne") => Operator::Ne,
                    Some("lt") => Operator::Lt,
                    Some("lte") => Operator::Lte,
                    Some("gt") => Operator::Gt,
                    Some("gte") => Operator::Gte,
                    Some("contains") => Operator::Contains,
                    Some("exists") => Operator::Exists,
                    _ => return Err(doc.error(field, "Unsupported assertion operator")),
                };
                let expected = if matches!(operator, Operator::Exists) {
                    Value::Null
                } else {
                    let text = row["value"]
                        .as_str()
                        .ok_or_else(|| doc.error(field, "An expected value is required"))?;
                    let parsed =
                        serde_json::from_str(text).unwrap_or_else(|_| Value::String(text.into()));
                    if parsed.is_array() || parsed.is_object() {
                        return Err(doc.error(field, "Use a scalar assertion value"));
                    }
                    parsed
                };
                Ok(Self {
                    index: index + 1,
                    selector,
                    operator,
                    expected,
                })
            })
            .collect()
    }
}

pub(crate) fn evaluate(
    checks: &[Assertion<'_>],
    response: &HttpResponse,
    elapsed_ms: u64,
) -> Vec<AssertionResult> {
    let body = checks
        .iter()
        .any(|check| matches!(check.selector, Selector::Json(_)))
        .then(|| {
            if response.body.len() > 1024 * 1024 {
                Err("Response body exceeds the 1 MiB assertion limit")
            } else {
                serde_json::from_slice::<Value>(&response.body)
                    .map_err(|_| "Response body is not valid JSON")
            }
        });
    let status = json!(response.status);
    let time = json!(elapsed_ms);
    checks
        .iter()
        .map(|check| {
            let result = match &check.selector {
                Selector::Status => Ok(Some(status.clone())),
                Selector::Time => Ok(Some(time.clone())),
                Selector::Header(header) => Ok(response
                    .headers
                    .iter()
                    .find(|item| item.name.eq_ignore_ascii_case(header.as_str()))
                    .and_then(|item| std::str::from_utf8(&item.value).ok())
                    .map(|value| Value::String(value.into()))),
                Selector::Json(pointer) => match &body {
                    Some(Ok(value)) => Ok(value.pointer(pointer).cloned()),
                    Some(Err(message)) => Err(*message),
                    None => unreachable!("JSON assertion requires parsed body"),
                },
            }
            .and_then(|actual| compare(actual.as_ref(), &check.operator, &check.expected));
            AssertionResult::new("declarative", check.index, result)
        })
        .collect()
}

fn compare(
    actual: Option<&Value>,
    operator: &Operator,
    expected: &Value,
) -> std::result::Result<bool, &'static str> {
    if matches!(operator, Operator::Exists) {
        return Ok(actual.is_some());
    }
    let Some(actual) = actual else {
        return Ok(false);
    };
    match operator {
        Operator::Eq => Ok(actual == expected),
        Operator::Ne => Ok(actual != expected),
        Operator::Contains => {
            let (Some(value), Some(part)) = (actual.as_str(), expected.as_str()) else {
                return Err("Contains requires strings");
            };
            Ok(value.contains(part))
        }
        Operator::Lt | Operator::Lte | Operator::Gt | Operator::Gte => {
            let (Some(value), Some(limit)) = (actual.as_f64(), expected.as_f64()) else {
                return Err("Numeric comparison requires numbers");
            };
            Ok(match operator {
                Operator::Lt => value < limit,
                Operator::Lte => value <= limit,
                Operator::Gt => value > limit,
                Operator::Gte => value >= limit,
                _ => unreachable!(),
            })
        }
        Operator::Exists => unreachable!(),
    }
}
