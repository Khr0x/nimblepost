use std::cmp::Ordering;

use bigdecimal::BigDecimal;
use jsonptr::Pointer;
use reqwest::header::HeaderName;
use serde::Serialize;
use serde_json::{Value, json};

use crate::{Document, HttpResponse, ResponseBody, Result, json::JsonReader};

#[derive(Clone, Debug, Serialize)]
pub struct AssertionResult {
    pub kind: &'static str,
    pub index: usize,
    pub status: &'static str,
    pub message: &'static str,
    /// Public numeric evidence for status/time checks, available to interactive callers.
    #[serde(skip)]
    pub numeric_comparison: Option<(Value, u64)>,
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
            numeric_comparison: None,
        }
    }
}

enum Selector<'a> {
    Status,
    Time,
    Header(HeaderName),
    Json(&'a Pointer),
}

enum Operator {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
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
    pub(crate) fn parse(
        doc: &'a Document,
        raw: &'a Value,
        field: &str,
        offset: usize,
    ) -> Result<Vec<Self>> {
        if raw.is_null() {
            return Ok(vec![]);
        }
        let rows = raw
            .as_array()
            .filter(|rows| offset + rows.len() <= 64)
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
                        Selector::Json(Pointer::parse(pointer).map_err(|_| {
                            doc.error(field, "Use a JSON Pointer after response.body#")
                        })?)
                    }
                    _ => return Err(doc.error(field, "Unsupported assertion selector")),
                };
                let operator = match row["operator"].as_str() {
                    Some("eq") => Operator::Eq,
                    Some("ne") => Operator::Ne,
                    Some("lt") => Operator::Lt,
                    Some("lte") => Operator::Le,
                    Some("gt") => Operator::Gt,
                    Some("gte") => Operator::Ge,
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
                    let parsed = JsonReader::parse(text.as_bytes())
                        .unwrap_or_else(|_| Value::String(text.into()));
                    if parsed.is_array() || parsed.is_object() {
                        return Err(doc.error(field, "Use a scalar assertion value"));
                    }
                    parsed
                };
                Ok(Self {
                    index: offset + index + 1,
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
    response: &HttpResponse<ResponseBody>,
    elapsed_ms: u64,
) -> Vec<AssertionResult> {
    let body = checks
        .iter()
        .any(|check| matches!(check.selector, Selector::Json(_)))
        .then(|| {
            if response.body.len() > 1024 * 1024 {
                Err("Response body exceeds the 1 MiB assertion limit")
            } else {
                JsonReader::parse(&response.body).map_err(|_| "Response body is not valid JSON")
            }
        });
    let status = json!(response.status);
    let time = json!(elapsed_ms);
    checks
        .iter()
        .map(|check| {
            let result = match &check.selector {
                Selector::Status => check.compare(Some(&status)),
                Selector::Time => check.compare(Some(&time)),
                Selector::Header(name) => {
                    let header = response
                        .headers
                        .iter()
                        .find(|item| item.name.eq_ignore_ascii_case(name.as_str()));
                    if matches!(check.operator, Operator::Exists) {
                        Ok(header.is_some())
                    } else {
                        header
                            .map(|h| std::str::from_utf8(&h.value).map(Value::from))
                            .transpose()
                            .map_err(|_| "Response header is not valid UTF-8")
                            .and_then(|value| check.compare(value.as_ref()))
                    }
                }
                Selector::Json(pointer) => match &body {
                    Some(Ok(value)) => check.compare(value.pointer(pointer.as_str())),
                    Some(Err(message)) => Err(*message),
                    None => unreachable!("JSON assertion requires parsed body"),
                },
            };
            let mut output = AssertionResult::new("declarative", check.index, result);
            if check.expected.is_number() {
                let actual = match check.selector {
                    Selector::Status => Some(u64::from(response.status)),
                    Selector::Time => Some(elapsed_ms),
                    _ => None,
                };
                output.numeric_comparison = actual.map(|v| (check.expected.clone(), v));
            }
            output
        })
        .collect()
}

impl Assertion<'_> {
    fn compare(&self, actual: Option<&Value>) -> std::result::Result<bool, &'static str> {
        let operator = &self.operator;
        let expected = &self.expected;
        if matches!(operator, Operator::Exists) {
            return Ok(actual.is_some());
        }
        let Some(actual) = actual else {
            return Ok(false);
        };
        match operator {
            Operator::Eq | Operator::Ne => {
                let equal = match (actual.as_number(), expected.as_number()) {
                    (Some(left), Some(right)) => numeric_order(left, right)?.is_eq(),
                    _ => actual == expected,
                };
                Ok(equal == matches!(operator, Operator::Eq))
            }
            Operator::Contains => {
                let (Some(value), Some(part)) = (actual.as_str(), expected.as_str()) else {
                    return Err("Contains requires strings");
                };
                Ok(value.contains(part))
            }
            Operator::Lt | Operator::Le | Operator::Gt | Operator::Ge => {
                let (Some(value), Some(limit)) = (actual.as_number(), expected.as_number()) else {
                    return Err("Numeric comparison requires numbers");
                };
                let order = numeric_order(value, limit)?;
                Ok(match operator {
                    Operator::Lt => order.is_lt(),
                    Operator::Le => order.is_le(),
                    Operator::Gt => order.is_gt(),
                    _ => order.is_ge(),
                })
            }
            Operator::Exists => unreachable!(),
        }
    }
}

fn numeric_order(
    left: &serde_json::Number,
    right: &serde_json::Number,
) -> std::result::Result<Ordering, &'static str> {
    fn decimal(number: &serde_json::Number) -> Option<BigDecimal> {
        let text = number.as_str();
        // Bound work per assertion even for a megabyte-long numeric token.
        if text.len() > 1024 {
            return None;
        }
        if let Some((_, exponent)) = text.split_once(['e', 'E'])
            && exponent.parse::<i32>().ok()?.unsigned_abs() > 1_000_000
        {
            return None;
        }
        text.parse().ok()
    }
    const LIMIT: &str = "Number exceeds the assertion precision limit";
    Ok(decimal(left)
        .ok_or(LIMIT)?
        .cmp(&decimal(right).ok_or(LIMIT)?))
}
