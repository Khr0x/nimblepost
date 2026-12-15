use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use json_event_parser::{JsonEvent, SliceJsonParser};
use sha2::{Digest, Sha256};
use tokio::io::AsyncReadExt;

use crate::{Error, Result, environment::validate_name, runner::MAX_RUN_ITERATIONS};

pub(crate) const MAX_DATASET_BYTES: usize = 8 * 1024 * 1024;
const MAX_DATASET_FIELDS: usize = 256;

/// Row data is transient execution input. It is never included in errors or results.
pub(crate) enum Dataset {
    Csv {
        headers: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Json(Vec<BTreeMap<String, String>>),
}

impl Dataset {
    pub(crate) fn len(&self) -> usize {
        match self {
            Self::Csv { rows, .. } => rows.len(),
            Self::Json(rows) => rows.len(),
        }
    }

    pub(crate) fn apply(&self, row: usize, overrides: &mut BTreeMap<String, String>) {
        // Materialize only the active row in the request's isolated context.
        match self {
            Self::Csv { headers, rows } => {
                overrides.extend(headers.iter().cloned().zip(rows[row].iter().cloned()));
            }
            Self::Json(rows) => overrides.extend(rows[row].clone()),
        }
    }
}

enum Format {
    Csv,
    Json,
}

fn invalid(path: &Path, message: &'static str) -> Error {
    Error::config(path, "data", message)
}

pub(crate) async fn load(path: &Path) -> Result<(Dataset, [u8; 32])> {
    let format = match path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("csv") => Format::Csv,
        Some("json") => Format::Json,
        _ => return Err(invalid(path, "Dataset file must use .csv or .json")),
    };
    let file = tokio::fs::File::open(path)
        .await
        .map_err(|error| Error::io(path, error))?;
    let mut bytes = Vec::new();
    file.take((MAX_DATASET_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .await
        .map_err(|error| Error::io(path, error))?;
    if bytes.len() > MAX_DATASET_BYTES {
        return Err(invalid(path, "Dataset exceeds 8 MiB"));
    }
    let revision = Sha256::digest(&bytes).into();
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(&bytes);
    let dataset = match format {
        Format::Csv => parse_csv(path, bytes),
        Format::Json => parse_json(path, bytes),
    }?;
    Ok((dataset, revision))
}

fn parse_csv(path: &Path, bytes: &[u8]) -> Result<Dataset> {
    let text = std::str::from_utf8(bytes).map_err(|_| invalid(path, "Dataset must be UTF-8"))?;
    let mut chars = text.chars().peekable();
    if chars.peek().is_none() {
        return Err(invalid(path, "Dataset must contain a header row"));
    }
    let headers = csv_record(path, &mut chars, MAX_DATASET_FIELDS)?;
    let mut seen = BTreeSet::new();
    for header in &headers {
        if validate_name(header).is_err() {
            return Err(invalid(
                path,
                "Dataset columns must have valid variable names",
            ));
        }
        if !seen.insert(header.as_str()) {
            return Err(invalid(path, "Dataset columns must be unique"));
        }
    }
    let mut rows = Vec::new();
    while chars.peek().is_some() {
        if rows.len() == MAX_RUN_ITERATIONS {
            return Err(invalid(path, "Dataset exceeds the 10000 row limit"));
        }
        let row = csv_record(path, &mut chars, headers.len())?;
        if row.len() != headers.len() {
            return Err(invalid(
                path,
                "Dataset rows must match the header column count",
            ));
        }
        rows.push(row);
    }
    if rows.is_empty() {
        return Err(invalid(path, "Dataset must contain at least one data row"));
    }
    Ok(Dataset::Csv { headers, rows })
}

fn csv_record(
    path: &Path,
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
    limit: usize,
) -> Result<Vec<String>> {
    let malformed = || invalid(path, "Dataset CSV is malformed");
    let mut record = Vec::new();
    loop {
        if record.len() == limit {
            return Err(invalid(path, "Dataset CSV has too many columns"));
        }
        let mut field = String::new();
        if chars.next_if_eq(&'"').is_some() {
            loop {
                match chars.next().ok_or_else(malformed)? {
                    '"' if chars.next_if_eq(&'"').is_some() => field.push('"'),
                    '"' => break,
                    c => field.push(c),
                }
            }
        } else {
            while let Some(c) = chars.next_if(|c| !matches!(c, ',' | '\r' | '\n' | '"')) {
                field.push(c);
            }
        }
        record.push(field);
        match chars.next() {
            Some(',') => continue,
            None | Some('\n') => return Ok(record),
            Some('\r') if chars.next_if_eq(&'\n').is_some() => return Ok(record),
            _ => return Err(malformed()),
        }
    }
}

fn parse_json(path: &Path, bytes: &[u8]) -> Result<Dataset> {
    // Numeric lexemes such as -0 and 1E2 must survive interpolation unchanged.
    let mut events = SliceJsonParser::new(bytes);
    let malformed = || invalid(path, "Dataset JSON is invalid");
    let mut next = || {
        events
            .next()
            .and_then(std::result::Result::ok)
            .ok_or_else(malformed)
    };
    if next()? != JsonEvent::StartArray {
        return Err(invalid(path, "Dataset JSON must be an array of objects"));
    }
    let mut rows = Vec::new();
    loop {
        match next()? {
            JsonEvent::EndArray => break,
            JsonEvent::StartObject => {}
            _ => return Err(invalid(path, "Dataset rows must be objects")),
        }
        if rows.len() == MAX_RUN_ITERATIONS {
            return Err(invalid(path, "Dataset exceeds the 10000 row limit"));
        }
        let mut row = BTreeMap::new();
        loop {
            let name = match next()? {
                JsonEvent::EndObject => break,
                JsonEvent::ObjectKey(name) => name,
                _ => return Err(malformed()),
            };
            if row.len() == MAX_DATASET_FIELDS {
                return Err(invalid(path, "Dataset supports at most 256 columns"));
            }
            if validate_name(&name).is_err() {
                return Err(invalid(
                    path,
                    "Dataset columns must have valid variable names",
                ));
            }
            let value = match next()? {
                JsonEvent::String(text) | JsonEvent::Number(text) => text.into_owned(),
                JsonEvent::Boolean(value) => value.to_string(),
                JsonEvent::Null => String::new(),
                _ => {
                    return Err(invalid(
                        path,
                        "Dataset values must be strings, numbers, booleans or null",
                    ));
                }
            };
            if row.insert(name.into_owned(), value).is_some() {
                return Err(invalid(path, "Dataset columns must be unique"));
            }
        }
        rows.push(row);
    }
    if events.next().is_some() {
        return Err(malformed());
    }
    if rows.is_empty() {
        return Err(invalid(path, "Dataset must contain at least one data row"));
    }
    Ok(Dataset::Json(rows))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_parser_handles_embedded_newlines_quotes_and_empty_fields() {
        let dataset = parse_csv(
            Path::new("dataset.csv"),
            b"a,b\r\n\"line1\nline2\",\"x\"\"y\"\r\n,\r\n",
        )
        .unwrap();
        assert_eq!(dataset.len(), 2);
        let mut values = BTreeMap::new();
        dataset.apply(0, &mut values);
        assert_eq!(values["a"], "line1\nline2");
        assert_eq!(values["b"], "x\"y");
        dataset.apply(1, &mut values);
        assert_eq!(values["a"], "");
        assert_eq!(values["b"], "");
    }

    #[test]
    fn json_parser_preserves_exact_numbers_and_null_as_empty() {
        let dataset = parse_json(
            Path::new("dataset.json"),
            b"[{\"n\":18446744073709551617,\"z\":null}]",
        )
        .unwrap();
        assert_eq!(dataset.len(), 1);
        let mut values = BTreeMap::new();
        dataset.apply(0, &mut values);
        assert_eq!(values["n"], "18446744073709551617");
        assert_eq!(values["z"], "");
    }

    #[test]
    fn csv_keeps_a_single_header_and_bounds_records() {
        let path = Path::new("rows.csv");
        let header = "a".repeat(16_384);
        let data = format!("{header}\r\n{}", "\"a\rb\"\n".repeat(MAX_RUN_ITERATIONS));
        let Dataset::Csv { headers, rows } = parse_csv(path, data.as_bytes()).unwrap() else {
            unreachable!()
        };
        assert_eq!(headers, [header]);
        assert_eq!(rows.len(), MAX_RUN_ITERATIONS);
        assert!(rows.iter().all(|row| row == &["a\rb"]));
        assert!(parse_csv(path, format!("{data}extra").as_bytes()).is_err());
        let valid = (0..MAX_DATASET_FIELDS)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        assert!(parse_csv(path, format!("{valid}\n{valid}").as_bytes()).is_ok());
        assert!(parse_csv(path, format!("{valid},extra\n{valid},extra").as_bytes()).is_err());
        assert!(parse_csv(path, format!("{valid}\n{valid},").as_bytes()).is_err());
    }

    #[test]
    fn json_rejects_duplicate_decoded_keys_trailing_data_and_excess_columns() {
        let path = Path::new("rows.json");
        for text in [
            r#"[{"n":0,"\u006e":1}]"#,
            "[{}][]",
            "[{}]bad",
            r#"[{"n":01}]"#,
        ] {
            assert!(parse_json(path, text.as_bytes()).is_err());
        }
        let fields = (0..=MAX_DATASET_FIELDS)
            .map(|i| format!("\"n{i}\":0"))
            .collect::<Vec<_>>()
            .join(",");
        assert!(parse_json(path, format!("[{{{fields}}}]").as_bytes()).is_err());
    }
}
