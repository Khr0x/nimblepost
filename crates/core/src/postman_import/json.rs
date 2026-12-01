use std::fmt;

use serde::de::{self, DeserializeSeed, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};

use super::{ImportError, ImportResult, MAX_FILE_BYTES, check_cancel};
use crate::CancellationToken;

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
    let mut input =
        serde_json::Deserializer::from_str(source.strip_prefix('\u{feff}').unwrap_or(source));
    let invalid = |_| {
        ImportError::new(
            "invalid-source",
            location,
            "Use valid JSON with unique keys and a maximum depth of 64.",
        )
    };
    let value = Node { depth: 1, cancel }.deserialize(&mut input);
    check_cancel(cancel)?;
    let value = value.map_err(invalid)?;
    input.end().map_err(invalid)?;
    Ok(value)
}

struct Node<'a> {
    depth: u8,
    cancel: &'a CancellationToken,
}

impl Node<'_> {
    fn child(&self) -> Self {
        Self {
            depth: self.depth + 1,
            cancel: self.cancel,
        }
    }
}

impl<'de> DeserializeSeed<'de> for Node<'_> {
    type Value = Value;

    fn deserialize<D: de::Deserializer<'de>>(self, input: D) -> Result<Value, D::Error> {
        if self.cancel.is_cancelled() {
            return Err(de::Error::custom("Cancelled"));
        }
        input.deserialize_any(self)
    }
}

impl<'de> Visitor<'de> for Node<'_> {
    type Value = Value;

    fn expecting(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output.write_str("JSON with unique keys")
    }

    fn visit_map<M: MapAccess<'de>>(self, mut map: M) -> Result<Value, M::Error> {
        if self.depth > 64 {
            return Err(de::Error::custom("Depth exceeded"));
        }
        let mut fields = Map::new();
        while let Some(key) = map.next_key::<String>()? {
            if fields.contains_key(&key) {
                return Err(de::Error::custom("Duplicate key"));
            }
            fields.insert(key, map.next_value_seed(self.child())?);
        }
        Ok(Value::Object(fields))
    }

    fn visit_seq<S: SeqAccess<'de>>(self, mut seq: S) -> Result<Value, S::Error> {
        if self.depth > 64 {
            return Err(de::Error::custom("Depth exceeded"));
        }
        let mut values = Vec::new();
        while let Some(value) = seq.next_element_seed(self.child())? {
            values.push(value);
        }
        Ok(Value::Array(values))
    }

    fn visit_unit<E: de::Error>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_bool<E: de::Error>(self, value: bool) -> Result<Value, E> {
        Ok(Value::from(value))
    }
    fn visit_i64<E: de::Error>(self, value: i64) -> Result<Value, E> {
        Ok(Value::from(value))
    }
    fn visit_u64<E: de::Error>(self, value: u64) -> Result<Value, E> {
        Ok(Value::from(value))
    }
    fn visit_f64<E: de::Error>(self, value: f64) -> Result<Value, E> {
        Ok(Value::from(value))
    }
    fn visit_str<E: de::Error>(self, value: &str) -> Result<Value, E> {
        Ok(Value::from(value))
    }
    fn visit_string<E: de::Error>(self, value: String) -> Result<Value, E> {
        Ok(Value::from(value))
    }
}
