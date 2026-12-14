//! Portable, ordered draft edits used by the MCP process and the Desktop inbox.
use crate::{Document, DocumentKind, Error, FieldEdit, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum AgentEdit {
    Set(FieldEdit),
    Reorder {
        path: Vec<String>,
        order: Vec<usize>,
    },
}
impl AgentEdit {
    pub fn path(&self) -> &[String] {
        match self {
            Self::Set(e) => &e.path,
            Self::Reorder { path, .. } => path,
        }
    }
}
/// Reorders reference row positions so credentials need never be copied into MCP arguments.
pub fn apply_agent_edits(doc: &Document, ops: &[AgentEdit]) -> Result<(Document, Vec<FieldEdit>)> {
    let kind = DocumentKind::HttpRequest;
    if ops.len() > crate::MAX_DRAFT_EDITS {
        return Err(Error::config(
            doc.path(),
            "edits",
            "Use up to 1,024 draft edits",
        ));
    }
    let mut edits = Vec::with_capacity(ops.len());
    let mut projected = doc.clone();
    let mut applied = 0;
    for op in ops {
        match op {
            AgentEdit::Set(edit) => edits.push(edit.clone()),
            AgentEdit::Reorder { path, order } => {
                let [section, field] = path.as_slice() else {
                    return Err(Error::config(
                        doc.path(),
                        "order",
                        "Choose http.headers or http.params",
                    ));
                };
                if section != "http" || !matches!(field.as_str(), "headers" | "params") {
                    return Err(Error::config(
                        doc.path(),
                        "order",
                        "Choose http.headers or http.params",
                    ));
                }
                projected = projected.edited(kind, &edits[applied..])?;
                applied = edits.len();
                let rows = projected.value()[section][field]
                    .as_array()
                    .ok_or_else(|| {
                        Error::config(doc.path(), "order", "Expected an existing row list")
                    })?;
                let mut used = vec![false; rows.len()];
                if order.len() != rows.len()
                    || order
                        .iter()
                        .any(|&i| i >= rows.len() || std::mem::replace(&mut used[i], true))
                {
                    return Err(Error::config(
                        doc.path(),
                        "order",
                        "Supply each current row index exactly once",
                    ));
                }
                edits.push(FieldEdit {
                    path: path.clone(),
                    value: Some(Value::Array(
                        order.iter().map(|&i| rows[i].clone()).collect(),
                    )),
                });
            }
        }
    }
    Ok((projected.edited(kind, &edits[applied..])?, edits))
}
