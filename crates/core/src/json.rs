//! Read numeric lexemes directly. JSON object keys must remain ordinary keys even
//! if their spelling matches one of serde_json's private number markers.
use json_event_parser::{JsonEvent, SliceJsonParser};
use serde_json::{Map, Number, Value};

use crate::CancellationToken;

pub(crate) struct JsonReader<'a> {
    events: SliceJsonParser<'a>,
    import: Option<&'a CancellationToken>,
}

impl<'a> JsonReader<'a> {
    pub(crate) fn import(data: &'a [u8], cancel: &'a CancellationToken) -> Result<Value, ()> {
        Self {
            events: SliceJsonParser::new(data),
            import: Some(cancel),
        }
        .read()
    }

    pub(crate) fn parse(data: &'a [u8]) -> Result<Value, ()> {
        Self {
            events: SliceJsonParser::new(data),
            import: None,
        }
        .read()
    }

    fn next(&mut self) -> Result<JsonEvent<'a>, ()> {
        if self.import.is_some_and(CancellationToken::is_cancelled) {
            return Err(());
        }
        self.events.next().and_then(Result::ok).ok_or(())
    }

    fn read(mut self) -> Result<Value, ()> {
        let first = self.next()?;
        let value = self.value(first, 1)?;
        if self.events.next().is_some() {
            return Err(());
        }
        Ok(value)
    }

    fn value(&mut self, event: JsonEvent<'a>, depth: usize) -> Result<Value, ()> {
        if matches!(event, JsonEvent::StartObject | JsonEvent::StartArray)
            && depth > if self.import.is_some() { 64 } else { 128 }
        {
            return Err(());
        }
        Ok(match event {
            JsonEvent::Null => Value::Null,
            JsonEvent::Boolean(value) => Value::Bool(value),
            JsonEvent::String(value) => Value::String(value.into_owned()),
            JsonEvent::Number(text) => Value::Number(text.parse().map_err(|_| ())?),
            JsonEvent::StartObject => {
                let mut object = Map::new();
                loop {
                    match self.next()? {
                        JsonEvent::EndObject => break,
                        JsonEvent::ObjectKey(key) => {
                            let event = self.next()?;
                            let value = self.value(event, depth + 1)?;
                            if object.insert(key.into_owned(), value).is_some()
                                && self.import.is_some()
                            {
                                return Err(());
                            }
                        }
                        _ => return Err(()),
                    }
                }
                Value::Object(object)
            }
            JsonEvent::StartArray => {
                let mut array = Vec::new();
                loop {
                    let event = self.next()?;
                    if event == JsonEvent::EndArray {
                        break;
                    }
                    array.push(self.value(event, depth + 1)?);
                }
                Value::Array(array)
            }
            _ => return Err(()),
        })
    }
}

/// YAML also permits a leading plus, leading zeroes, and an omitted digit on
/// either side of the decimal point. Normalize only spelling, never via f64.
pub(crate) fn yaml_number(text: &str) -> Option<Number> {
    if let Ok(number) = text.parse() {
        return Some(number);
    }
    let unsigned = text.trim_start_matches(['+', '-']);
    let (mantissa, exponent) =
        unsigned.split_at(unsigned.find(['e', 'E']).unwrap_or(unsigned.len()));
    let (integer, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let integer = integer.trim_start_matches('0');
    let mut normalized = String::new();
    if text.starts_with('-') {
        normalized.push('-');
    }
    normalized.push_str(if integer.is_empty() { "0" } else { integer });
    if !fraction.is_empty() {
        normalized.push('.');
        normalized.push_str(fraction);
    }
    normalized.push_str(exponent);
    normalized.parse().ok()
}
