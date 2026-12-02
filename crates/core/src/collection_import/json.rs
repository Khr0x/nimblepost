use serde_json::Value;

use super::{ImportError, ImportResult, MAX_FILE_BYTES, check_cancel};
use crate::{CancellationToken, json::JsonReader};

pub(super) fn parse(
    source: &str,
    location: &'static str,
    cancel: &CancellationToken,
) -> ImportResult<Value> {
    if source.len() > MAX_FILE_BYTES {
        return Err(ImportError::new(
            "limit",
            location,
            "Use files up to 8 MiB.",
        ));
    }
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let value = JsonReader::import(source.as_bytes(), cancel);
    check_cancel(cancel)?;
    value.map_err(|_| {
        ImportError::new(
            "invalid-source",
            location,
            "Use valid JSON with unique keys and a maximum depth of 64.",
        )
    })
}
