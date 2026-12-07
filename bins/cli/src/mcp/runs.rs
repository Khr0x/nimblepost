use super::*;
use base64::Engine;
use nimblepost_core::{
    CancellationToken, History, HistoryEntry, HttpResponse, ResponseBody, credential_key,
    resolve_request, run_request_with_history,
};
use std::{sync::Mutex as StdMutex, time::Instant};

enum Outcome {
    Pending,
    Response(HttpResponse<ResponseBody>),
    Failed(String),
    Cancelled,
}
struct Status {
    outcome: Outcome,
    elapsed: u64,
    history_warning: bool,
}
pub(super) struct Run {
    cancel: CancellationToken,
    status: Arc<StdMutex<Status>>,
}
impl Drop for Run {
    fn drop(&mut self) {
        self.cancel.cancel()
    }
}
impl Session {
    fn public_preview(&self, loaded: &nimblepost_core::LoadedRequest) -> Result<Value> {
        let mut preview = resolve_request(loaded, &self.context)?;
        for var in &mut preview.variables {
            if var.sensitive || var.secret || credential_key(&var.name) {
                var.value = None
            }
        }
        Ok(json!({"method":loaded.request.value()["http"]["method"],"resolution":preview}))
    }
    pub(super) async fn execution(&mut self, name: &str, a: &Value) -> Result<Value> {
        if name == "list_history" {
            let history = History::open(self.profile.join("history.json"))?;
            return Ok(page(
                a,
                history
                    .entries()
                    .iter()
                    .map(|entry| {
                        let mut entry = entry.clone();
                        entry.request_url = None;
                        json!(entry)
                    })
                    .collect(),
            ));
        }
        if matches!(
            name,
            "preview_request" | "run_request" | "compare_environments"
        ) {
            let env = a["environment"]
                .as_str()
                .or(self.environment.as_deref())
                .filter(|s| !s.is_empty());
            let loaded = self.loaded(a, env).await?;
            let preview = self.public_preview(&loaded)?;
            if name == "preview_request" {
                return Ok(preview);
            }
            if name == "compare_environments" {
                let other_env = string(a, "compare_with")?;
                let other = self.public_preview(
                    &self
                        .loaded(a, (!other_env.is_empty()).then_some(other_env))
                        .await?,
                )?;
                let mut changes = Vec::new();
                let keyed = |v: &Value| {
                    v["resolution"]["variables"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|row| (row["name"].as_str().unwrap_or("").to_owned(), row.clone()))
                        .collect::<BTreeMap<_, _>>()
                };
                let left = keyed(&preview);
                let right = keyed(&other);
                for key in left
                    .keys()
                    .chain(right.keys())
                    .collect::<std::collections::BTreeSet<_>>()
                {
                    if left.get(key) != right.get(key) {
                        changes.push(
                            json!({"name":key,"active":left.get(key),"compared":right.get(key)}),
                        )
                    }
                }
                return Ok(json!({"active":preview,"compared":other,"differences":changes}));
            }
            let origin = preview["resolution"]["origin"]
                .as_str()
                .ok_or("Destination is unresolved or private")?
                .to_owned();
            if !self.options.allow_any_origin && !self.options.origins.contains(&origin) {
                return Err("Destination is outside the approved --allow-origin list".into());
            }
            let scripts = a["allow_scripts"] == true;
            if scripts && !self.options.allow_scripts {
                return Err("Script execution is not enabled for this connection".into());
            }
            if self.runs.len() >= 4 {
                let evict = self
                    .runs
                    .iter()
                    .find(|(_, run)| {
                        !matches!(run.status.lock().unwrap().outcome, Outcome::Pending)
                    })
                    .map(|(id, _)| *id)
                    .ok_or("Four requests are already running")?;
                self.runs.remove(&evict);
            }
            let path = if let Some(p) = a["request_id"].as_str() {
                Some(p.to_owned())
            } else {
                self.drafts[&number(a, "draft_id")?].path.clone()
            };
            let collection_key = self
                .collection
                .as_deref()
                .filter(|_| path.is_some())
                .map(HistoryEntry::collection_key);
            let path = path.unwrap_or_else(|| "draft".into());
            let id = self.next();
            let context = self.context.clone();
            let cancel = CancellationToken::new();
            let status = Arc::new(StdMutex::new(Status {
                outcome: Outcome::Pending,
                elapsed: 0,
                history_warning: false,
            }));
            self.runs.insert(
                id,
                Run {
                    cancel: cancel.clone(),
                    status: status.clone(),
                },
            );
            let history = self.profile.join("history.json");
            tokio::spawn(async move {
                let started = Instant::now();
                let method = loaded.request.value()["http"]["method"]
                    .as_str()
                    .unwrap_or("");
                let mut request_url = None;
                let result = run_request_with_history(
                    &loaded,
                    &context,
                    scripts,
                    Some(&origin),
                    &cancel,
                    false,
                    Some(&mut request_url),
                )
                .await;
                let elapsed = started.elapsed().as_millis() as u64;
                let (mut entry, outcome) = match result {
                    Ok(response) => (
                        HistoryEntry::new(
                            &path,
                            method,
                            Some(response.status),
                            "response",
                            elapsed,
                            response.body.len(),
                        ),
                        Outcome::Response(response),
                    ),
                    Err(e) => {
                        let cancelled = matches!(e, nimblepost_core::Error::Cancelled);
                        let outcome = if cancelled {
                            Outcome::Cancelled
                        } else {
                            Outcome::Failed(e.to_string())
                        };
                        (
                            HistoryEntry::new(
                                &path,
                                method,
                                None,
                                match e {
                                    nimblepost_core::Error::Cancelled => "cancelled",
                                    nimblepost_core::Error::Timeout { .. } => "timeout",
                                    nimblepost_core::Error::Network(_)
                                    | nimblepost_core::Error::BodyTooLarge { .. } => "transport",
                                    _ => "configuration",
                                },
                                elapsed,
                                0,
                            ),
                            outcome,
                        )
                    }
                };
                entry.collection_key = collection_key;
                entry.request_url = request_url;
                let history_warning =
                    tokio::task::spawn_blocking(move || History::open(history)?.record(entry))
                        .await
                        .map_or(true, |r| r.is_err());
                *status.lock().unwrap() = Status {
                    outcome,
                    elapsed,
                    history_warning,
                };
            });
            return Ok(json!({"run_id":id,"state":"started"}));
        }
        let id = number(a, "run_id")?;
        let run = self.runs.get(&id).ok_or("Unknown or expired run")?;
        if name == "cancel_run" {
            run.cancel.cancel();
        }
        let status = run.status.lock().unwrap();
        let outcome = match &status.outcome {
            Outcome::Pending => json!({"state":"running"}),
            Outcome::Cancelled => json!({"state":"cancelled"}),
            Outcome::Failed(e) => json!({"state":"failed","error":e}),
            Outcome::Response(r) => {
                json!({"state":"completed","http_status":r.status,"body_bytes":r.body.len(),"tests":r.assertions.len(),"passed":r.assertions.iter().filter(|x|x.status=="passed").count()})
            }
        };
        if matches!(name, "cancel_run" | "get_run") {
            let mut v = outcome;
            v["run_id"] = json!(id);
            v["elapsed_ms"] = json!(status.elapsed);
            v["history_warning"] = json!(status.history_warning);
            return Ok(v);
        }
        let Outcome::Response(r) = &status.outcome else {
            return Err("Run has no completed response".into());
        };
        match name {
            "get_test_results" => {
                let tests = r
                    .assertions
                    .iter()
                    .map(|check| {
                        let mut row = json!(check);
                        if let Some((expected, actual)) = &check.numeric_comparison {
                            row["expected"] = expected.clone();
                            row["actual"] = json!(actual);
                        }
                        row
                    })
                    .collect::<Vec<_>>();
                Ok(json!({"tests":tests}))
            }
            "get_response_headers" => Ok(json!({"headers":r.headers.iter().map(|h|{
                let text=String::from_utf8_lossy(&h.value);
                let private=credential_key(&h.name)||self.context.secrets.values().any(|v|!v.is_empty()&&text.contains(v));
                json!({"name":h.name,"value":if private{"[redacted]"}else{&text}})
            }).collect::<Vec<_>>()})),
            "get_response_body" => {
                if !self.options.share_responses {
                    return Err("Response sharing is disabled".into());
                }
                if self
                    .context
                    .secrets
                    .values()
                    .any(|v| !v.is_empty() && r.body.windows(v.len()).any(|w| w == v.as_bytes()))
                {
                    return Err("Response contains a configured runtime secret".into());
                }
                if let Some(pointer) = a["pointer"].as_str() {
                    let body: Value =
                        serde_json::from_slice(&r.body).map_err(|_| "Response is not JSON")?;
                    let value = body.pointer(pointer).ok_or("JSON Pointer not found")?;
                    let serialized = value.to_string();
                    if serialized.len() > 16384 {
                        return Err("Select a smaller JSON field (16 KiB limit)".into());
                    }
                    if self
                        .context
                        .secrets
                        .values()
                        .any(|v| !v.is_empty() && serialized.contains(v))
                    {
                        return Err("Field contains a configured runtime secret".into());
                    }
                    return Ok(json!({"value":value}));
                }
                let offset = a["offset"].as_u64().unwrap_or(0) as usize;
                let data = r.body.get(offset..).ok_or("Offset exceeds response size")?;
                let bytes = &data[..data.len().min(16384)];
                let (encoding, body) = match std::str::from_utf8(bytes) {
                    Ok(text) => ("utf8", text.to_owned()),
                    Err(_) => (
                        "base64",
                        base64::engine::general_purpose::STANDARD.encode(bytes),
                    ),
                };
                Ok(
                    json!({"encoding":encoding,"body":body,"next_offset":offset+bytes.len(),"total_bytes":r.body.len()}),
                )
            }
            _ => Err("Unknown run operation".into()),
        }
    }
}
