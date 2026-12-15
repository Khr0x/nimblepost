use crate::{Document, Error, LoadedRequest, Result, collection::reject_active};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

#[derive(Clone, Default)]
pub struct ExecutionContext {
    pub overrides: BTreeMap<String, String>,
    pub secrets: BTreeMap<String, String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VariableOrigin {
    pub scope: &'static str,
    pub path: PathBuf,
    pub secret: bool,
}

/// Editor metadata. Private values never leave the execution context in previews.
#[derive(serde::Serialize)]
pub struct VariablePreview {
    pub name: String,
    pub value: Option<String>,
    pub scope: &'static str,
    pub path: PathBuf,
    pub secret: bool,
    pub sensitive: bool,
}

pub fn inherited_variables(loaded: &LoadedRequest) -> Result<Vec<VariablePreview>> {
    Ok(Variables::inherited(loaded, &ExecutionContext::default())?
        .values
        .into_iter()
        .map(|(name, variable)| VariablePreview {
            name,
            value: if variable.redacted() {
                None
            } else {
                variable.value
            },
            scope: variable.origin.scope,
            path: variable.origin.path,
            secret: variable.origin.secret,
            sensitive: variable.sensitive,
        })
        .collect())
}

struct Variable {
    value: Option<String>,
    origin: VariableOrigin,
    sensitive: bool,
}

impl Variable {
    fn redacted(&self) -> bool {
        self.origin.secret || self.sensitive
    }
}

pub(crate) struct Variables {
    values: BTreeMap<String, Variable>,
}

impl Variables {
    pub(crate) fn private_for_history(&self, name: &str) -> bool {
        crate::credentials::credential_key(name)
            || self.values.get(name).is_some_and(Variable::redacted)
    }

    pub(crate) fn private_history_values(&self) -> impl Iterator<Item = &str> {
        self.values
            .iter()
            .filter(|(name, _)| self.private_for_history(name))
            .filter_map(|(_, variable)| variable.value.as_deref())
    }

    pub(crate) fn has_private_values(&self) -> bool {
        self.values
            .values()
            .any(|variable| variable.redacted() && variable.value.is_some())
    }

    pub(crate) fn public_values(&self) -> impl Iterator<Item = (&str, &str)> {
        self.values
            .iter()
            .filter(|(_, variable)| !variable.redacted())
            .filter_map(|(name, variable)| Some((name.as_str(), variable.value.as_deref()?)))
    }

    pub(crate) fn apply_hook_writes(
        &mut self,
        path: &std::path::Path,
        writes: BTreeMap<String, String>,
        persist: bool,
    ) -> Result<()> {
        for (name, value) in writes {
            if validate_name(&name).is_err()
                || self.values.get(&name).is_some_and(Variable::redacted)
            {
                return Err(Error::config(
                    path,
                    "runtime.scripts",
                    "Script cannot set an invalid variable name or a private variable",
                ));
            }
            if persist {
                self.values.insert(
                    name,
                    Variable {
                        value: Some(value),
                        sensitive: false,
                        origin: VariableOrigin {
                            scope: "script",
                            path: path.into(),
                            secret: false,
                        },
                    },
                );
            }
        }
        Ok(())
    }

    pub(crate) fn new(loaded: &LoadedRequest, context: &ExecutionContext) -> Result<Self> {
        let mut resolver = Self::inherited(loaded, context)?;
        resolver.add(
            &loaded.request,
            &loaded.request.value["runtime"]["variables"],
            "request",
            context,
        )?;
        for (name, value) in &context.overrides {
            validate_name(name)
                .map_err(|_| loaded.request.error("overrides", "Invalid variable name"))?;
            let previous = resolver.values.get(name);
            let secret =
                previous.is_some_and(|v| v.origin.secret) || context.secrets.contains_key(name);
            let sensitive = previous.is_some_and(|v| v.sensitive);
            resolver.values.insert(
                name.clone(),
                Variable {
                    value: Some(value.clone()),
                    sensitive,
                    origin: VariableOrigin {
                        scope: "runtime",
                        path: loaded.request.path.clone(),
                        secret,
                    },
                },
            );
        }
        Ok(resolver)
    }

    pub(crate) fn validate_request(&self, loaded: &LoadedRequest) -> Result<()> {
        let mut seen = BTreeSet::new();
        let scopes = std::iter::once((&loaded.request, "runtime"))
            .chain(loaded.defaults.iter().rev().map(|doc| (doc, "request")));
        for (doc, scope) in scopes {
            let rows = doc.value[scope]["variables"].as_array();
            for item in rows.into_iter().flatten() {
                let Some(name) = item["name"].as_str() else {
                    continue;
                };
                if item["disabled"] == true || !seen.insert(name) {
                    continue;
                }
                let value = self.values.get(name).and_then(|item| item.value.as_deref());
                let Some(value) = value.map(str::trim).filter(|text| !text.is_empty()) else {
                    if item["required"] == true {
                        return Err(missing(name, &format!("{scope}.variables")));
                    }
                    continue;
                };
                if let Some(message) = variable_type_error(item["value"]["type"].as_str(), value) {
                    return Err(doc.error(&format!("{scope}.variables.{name}"), message));
                }
            }
        }
        Ok(())
    }

    fn inherited(loaded: &LoadedRequest, context: &ExecutionContext) -> Result<Self> {
        let mut resolver = Self {
            values: BTreeMap::new(),
        };
        for (index, doc) in loaded.defaults.iter().enumerate() {
            resolver.add(
                doc,
                &doc.value["request"]["variables"],
                if index == 0 { "collection" } else { "folder" },
                context,
            )?;
        }
        if let Some(doc) = &loaded.environment {
            reject_active(
                doc,
                &doc.value,
                &[
                    "extends",
                    "dotEnvFilePath",
                    "externalSecrets",
                    "clientCertificates",
                ],
            )?;
            let scope = if loaded.dotenv {
                "dotenv"
            } else {
                "environment"
            };
            resolver.add(doc, &doc.value["variables"], scope, context)?;
        }
        Ok(resolver)
    }

    fn add(
        &mut self,
        doc: &Document,
        variables: &Value,
        scope: &'static str,
        context: &ExecutionContext,
    ) -> Result<()> {
        let mut seen = BTreeSet::new();
        let from_environment = matches!(scope, "environment" | "dotenv");
        for item in variables.as_array().into_iter().flatten() {
            if item["disabled"] == true {
                continue;
            }
            let name = item["name"]
                .as_str()
                .ok_or_else(|| doc.error("variables.name", "Variable name is required"))?;
            validate_name(name)
                .map_err(|_| doc.error("variables.name", "Invalid variable name"))?;
            if !seen.insert(name) {
                return Err(doc.error(
                    "variables.name",
                    "Duplicate enabled variable in the same scope",
                ));
            }
            let secret = item["secret"] == true;
            let value = if secret {
                if item["type"] != "string" {
                    return Err(doc.error("variables.type", "Only string secrets are supported"));
                }
                context.secrets.get(name).cloned()
            } else if !from_environment && item.get("value").is_none() {
                None
            } else if let Some(value) = item["value"].as_str() {
                Some(value.to_owned())
            } else if item["value"]["type"] == "string"
                || (!from_environment
                    && matches!(
                        item["value"]["type"].as_str(),
                        Some("number" | "boolean" | "object" | "null")
                    ))
            {
                Some(
                    item["value"]["data"]
                        .as_str()
                        .ok_or_else(|| doc.error("variables.value.data", "A string is required"))?
                        .to_owned(),
                )
            } else {
                return Err(doc.error("variables.value", "Unsupported variable value"));
            };
            let sensitive = item["sensitive"] == true
                || (from_environment && self.values.get(name).is_some_and(|value| value.sensitive));
            self.values.insert(
                name.to_owned(),
                Variable {
                    value,
                    sensitive,
                    origin: VariableOrigin {
                        scope,
                        path: doc.path.clone(),
                        secret,
                    },
                },
            );
        }
        Ok(())
    }

    pub(crate) fn interpolate(&self, input: &str, field: &str) -> Result<String> {
        self.interpolate_with(input, field, None)
    }

    pub(crate) fn interpolate_with(
        &self,
        input: &str,
        field: &str,
        mask: Option<&str>,
    ) -> Result<String> {
        let mut output = String::new();
        for part in placeholders(input, field) {
            let (prefix, name) = part?;
            output.push_str(prefix);
            let Some(name) = name else { continue };
            let variable = self.values.get(name).ok_or_else(|| missing(name, field))?;
            let value = if variable.redacted() && mask.is_some() {
                mask
            } else {
                variable.value.as_deref()
            }
            .ok_or_else(|| missing(name, field))?;
            if value.contains("{{") || value.contains("}}") {
                return Err(Error::config(
                    "",
                    field,
                    "Recursive variables are unsupported",
                ));
            }
            output.push_str(value);
        }
        Ok(output)
    }

    pub(crate) fn preview(&self, name: String) -> crate::http::ResolvedVariable {
        let variable = self.values.get(&name);
        let secret = variable.is_some_and(|v| v.origin.secret);
        crate::http::ResolvedVariable {
            name,
            value: variable
                .filter(|v| !v.redacted())
                .and_then(|v| v.value.clone()),
            scope: variable.map(|v| v.origin.scope),
            path: variable.map(|v| v.origin.path.clone()),
            secret,
            sensitive: variable.is_some_and(|v| v.sensitive),
            missing: variable.is_none_or(|v| v.value.is_none()),
        }
    }

    pub(crate) fn mask_for_preview(&mut self, name: &str) {
        if let Some(variable) = self.values.get_mut(name) {
            variable.sensitive = true;
        }
    }

    pub(crate) fn origins(&self) -> BTreeMap<String, VariableOrigin> {
        self.values
            .iter()
            .map(|(name, v)| (name.clone(), v.origin.clone()))
            .collect()
    }
}

fn variable_type_error(kind: Option<&str>, value: &str) -> Option<&'static str> {
    Some(match kind {
        Some("number") if !value.parse::<f64>().is_ok_and(f64::is_finite) => "Enter a number",
        Some("boolean") if !matches!(value, "true" | "false") => "Enter true or false",
        Some("object")
            if !serde_json::from_str::<Value>(value)
                .is_ok_and(|value| value.is_object() || value.is_array()) =>
        {
            "Enter a JSON object or array"
        }
        Some("null") if value != "null" => "Enter null",
        _ => return None,
    })
}

fn missing(name: &str, field: &str) -> Error {
    Error::MissingVariable {
        name: name.into(),
        field: field.into(),
    }
}

pub(crate) fn placeholders<'a>(
    input: &'a str,
    field: &str,
) -> impl Iterator<Item = Result<(&'a str, Option<&'a str>)>> {
    let strict = field != "http.body.data";
    let field = field.to_owned();
    let mut remaining = Some(input);
    std::iter::from_fn(move || {
        let rest = remaining.take()?;
        let Some((prefix, tail)) = rest.split_once("{{") else {
            return Some(if strict && rest.contains("}}") {
                Err(Error::config("", &field, "Placeholder mal formado"))
            } else {
                Ok((rest, None))
            });
        };
        if strict && prefix.contains("}}") {
            return Some(Err(Error::config("", &field, "Placeholder mal formado")));
        }
        let Some((name, tail)) = tail.split_once("}}") else {
            return Some(Err(Error::config("", &field, "Placeholder sin cierre")));
        };
        let name = name.trim();
        Some(
            validate_name(name)
                .map_err(|_| Error::config("", &field, "Invalid placeholder name"))
                .map(|_| {
                    remaining = Some(tail);
                    (prefix, Some(name))
                }),
        )
    })
}

pub(crate) fn validate_name(name: &str) -> std::result::Result<(), ()> {
    if !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    {
        Ok(())
    } else {
        Err(())
    }
}
