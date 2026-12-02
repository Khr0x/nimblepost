use std::path::Path;

use serde_json::Value;

use super::{
    super::{check_cancel, credential_key},
    refs::{Converted, Documents, Node, reference},
};
use crate::CancellationToken;

const MAX_VISITS: usize = 100_000;
const UNSUPPORTED: &str = "A schema rule cannot be checked for credentials.";

fn secret_schema(schema: &Value) -> bool {
    schema["format"] == "password" || schema["writeOnly"] == true || schema["x-secret"] == true
}

pub(super) fn parameter_is_secret(
    documents: &mut Documents,
    schema: &Node,
    cancel: &CancellationToken,
) -> Converted<bool> {
    let mut inspection = Inspection::new(documents, cancel);
    inspection.visit(&schema.file, &schema.value, None, 0)?;
    Ok(inspection.declared_secret)
}

pub(super) fn check_body(
    documents: &mut Documents,
    schema: &Node,
    data: &Value,
    cancel: &CancellationToken,
) -> Converted<()> {
    Inspection::new(documents, cancel).visit(&schema.file, &schema.value, Some(data), 0)
}

struct Inspection<'a> {
    documents: &'a mut Documents,
    cancel: &'a CancellationToken,
    remaining: usize,
    declared_secret: bool,
}

impl<'a> Inspection<'a> {
    fn new(documents: &'a mut Documents, cancel: &'a CancellationToken) -> Self {
        Self {
            documents,
            cancel,
            remaining: MAX_VISITS,
            declared_secret: false,
        }
    }

    fn visit(
        &mut self,
        file: &Path,
        schema: &Value,
        data: Option<&Value>,
        depth: usize,
    ) -> Converted<()> {
        check_cancel(self.cancel)?;
        if depth >= 64 || self.remaining == 0 {
            return Err("The schema is too complex to check for credentials.".into());
        }
        self.remaining -= 1;

        let resolved;
        let (file, schema) = if reference(schema)?.is_some() {
            resolved = self.documents.resolve(file, schema, self.cancel)?;
            (resolved.file.as_path(), &resolved.value)
        } else {
            (file, schema)
        };
        if !schema.is_object() && !schema.is_boolean() && !schema.is_null() {
            return Err(UNSUPPORTED.into());
        }
        if secret_schema(schema) {
            if data.is_some() {
                return Err("The request body example contains a declared secret.".into());
            }
            self.declared_secret = true;
        }
        // These keywords can apply another schema that this importer cannot inspect.
        if ["if", "then", "else", "not", "contentSchema"]
            .iter()
            .any(|key| schema.get(*key).is_some())
            || schema.get("$schema").is_some_and(|dialect| {
                !matches!(
                    dialect.as_str(),
                    Some(
                        "https://json-schema.org/draft/2020-12/schema"
                            | "https://spec.openapis.org/oas/3.1/dialect/base"
                    )
                )
            })
        {
            return Err(UNSUPPORTED.into());
        }
        for key in ["allOf", "anyOf", "oneOf"] {
            if let Some(branches) = schema.get(key) {
                for branch in branches.as_array().ok_or(UNSUPPORTED)? {
                    self.visit(file, branch, data, depth + 1)?;
                }
            }
        }
        if let Some(fields) = data.and_then(Value::as_object) {
            if [
                "patternProperties",
                "dependentSchemas",
                "dependencies",
                "propertyNames",
                "unevaluatedProperties",
            ]
            .iter()
            .any(|key| schema.get(*key).is_some())
                || schema
                    .get("properties")
                    .is_some_and(|fields| !fields.is_object())
            {
                return Err(UNSUPPORTED.into());
            }
            for (key, data) in fields {
                if credential_key(key) {
                    return Err("The request body example contains credential fields.".into());
                }
                let child = schema["properties"]
                    .get(key)
                    .unwrap_or(&schema["additionalProperties"]);
                self.visit(file, child, Some(data), depth + 1)?;
            }
        }
        if let Some(items) = data.and_then(Value::as_array) {
            if ["contains", "unevaluatedItems", "additionalItems"]
                .iter()
                .any(|key| schema.get(*key).is_some())
            {
                return Err(UNSUPPORTED.into());
            }
            let prefix = match schema.get("prefixItems") {
                Some(prefix) => prefix.as_array().ok_or(UNSUPPORTED)?.as_slice(),
                None => &[],
            };
            for (index, data) in items.iter().enumerate() {
                let child = prefix.get(index).unwrap_or(&schema["items"]);
                self.visit(file, child, Some(data), depth + 1)?;
            }
        }
        Ok(())
    }
}
