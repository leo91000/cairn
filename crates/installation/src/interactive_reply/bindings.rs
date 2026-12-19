//! Materialize a bounded authoring shorthand. Neither the JS runtime nor any
//! reader of the resulting Markdown has an ambient capability to resolve IDs.
use crate::{
    capabilities::{self, ResumeContext},
    error::{Error, Result},
    project_workspaces as workspace,
    service::Service,
    validation::{text, uuid},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;

mod files;

pub(crate) enum Access<'a> {
    Workspace(&'a Service, &'a str),
    Management(&'a Arc<Service>, ResumeContext, Option<String>),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Reference {
    kind: String,
    id: String,
    chat_id: Option<String>,
}

impl Access<'_> {
    async fn recheck(&self) -> Result<()> {
        match self {
            Self::Workspace(s, token) => {
                workspace::authorize(s, token).await?;
            }
            Self::Management(s, ResumeContext::Installation(token), _) => {
                crate::installation_mcp::authorize(s, token).await?;
            }
            Self::Management(s, ResumeContext::Public(_, Some(token)), _) => {
                crate::relay::authorize_read_mcp(s, token).await?;
            }
            Self::Management(_, ResumeContext::Human(_), _) => {}
            Self::Management(_, ResumeContext::Public(_, None), _) => {
                return Err(Error::unauthorized(
                    "A current MCP grant is required for bindings.",
                ));
            }
        }
        Ok(())
    }

    async fn record_read(&self, chat: &str) -> Result<()> {
        if let Self::Management(s, ResumeContext::Installation(token), _) = self {
            let run = crate::installation_mcp::authorize(s, token).await?;
            crate::installation_mcp::record_reading(s, &run, "get_chat", &json!({"chatId":chat}))
                .await?;
        }
        Ok(())
    }

    async fn resource(&self, reference: &Reference) -> Result<Value> {
        let id = &reference.id;
        let kind = reference.kind.as_str();
        match self {
            Self::Workspace(s, token) => {
                if kind == "task" {
                    let result = crate::delegation::status(s, token, &json!({"chatId":id})).await?;
                    return Ok(result["tasks"][0].clone());
                }
                let token = token.to_string();
                let kind = kind.to_owned();
                let id = id.to_owned();
                s.store
                    .read(move |db| {
                        let run = workspace::authorize_in(db, &token)?;
                        match kind.as_str() {
                            "project" | "branch" => {
                                let granted = workspace::catalog(&run)
                                    .into_iter()
                                    .find(|p| p["id"] == id)
                                    .ok_or_else(denied)?;
                                let current = db.project(&id)?.ok_or_else(denied)?;
                                if !workspace::unchanged(&current, &granted) {
                                    return Err(denied());
                                }
                                Ok(serde_json::to_value(current)?)
                            }
                            "agent" if run["snapshot"]["agent"]["id"] == id => {
                                Ok(run["snapshot"]["agent"].clone())
                            }
                            "wait" if run["chatId"] == id => wait_snapshot(db, &id),
                            "conversation" | "plan" if run["chatId"] == id => {
                                let chat = db.conversation(&id)?.ok_or_else(denied)?;
                                Ok(json!({
                                    "title": chat.title,
                                    "status": run["status"],
                                    "wakeup": chat.wakeup,
                                    "paused": chat.paused,
                                    "execution": {
                                        "chatExecution": {"plan": crate::chats::planning(&run)},
                                    },
                                }))
                            }
                            "file" => run["chatExecution"]["attachments"]
                                .as_array()
                                .and_then(|files| files.iter().find(|f| f["id"] == id))
                                .cloned()
                                .ok_or_else(denied),
                            "job" => job(db, &run, &id),
                            _ => Err(denied()),
                        }
                    })
                    .await
            }
            Self::Management(s, context, account) => match kind {
                "project" | "branch" => {
                    capabilities::project_operation("get_project")
                        .expect("project read registered")
                        .invoke(s, json!({"projectId":id}), context.clone())
                        .await
                }
                "agent" => {
                    capabilities::agent_operation("get_agent")
                        .expect("agent read registered")
                        .invoke(s, json!({"agentId":id}), context.clone())
                        .await
                }
                "file" if account.is_none() => {
                    let chat = reference.chat_id.as_ref().ok_or_else(denied)?;
                    self.record_read(chat).await?;
                    let bearer = match context {
                        ResumeContext::Installation(token) => Some(token.as_str()),
                        ResumeContext::Public(_, _) => None,
                        ResumeContext::Human(_) => return Err(denied()),
                    };
                    let file = crate::mcp_server::invoke(
                        s,
                        "read_chat_attachment",
                        json!({"chatId":chat,"attachmentId":id,"offset":0}),
                        bearer,
                    )
                    .await?;
                    Ok(file["file"].clone())
                }
                "plugin" if account.is_none() => {
                    // Only inspect a previous resolution. Polling its result
                    // rechecks the plugin grant and operation audience.
                    let operation =
                        capabilities::plugin_package_operation("get_plugin_resource_operation")
                            .expect("plugin resource read registered")
                            .invoke(s, json!({"operationId":id}), context.clone())
                            .await?;
                    let resource = &operation["result"]["resolution"]["resource"];
                    if !resource.is_object() {
                        return Err(Error::bad("Supply a completed resource resolution ID."));
                    }
                    Ok(resource.clone())
                }
                "task" | "conversation" | "plan" | "wait" | "job" => {
                    let chat = if kind == "job" {
                        reference.chat_id.as_ref().ok_or_else(denied)?
                    } else {
                        id
                    };
                    self.record_read(chat).await?;
                    let op = capabilities::chat_operation("get_chat")
                        .expect("conversation read registered");
                    let result = Box::pin(op.invoke(
                        s,
                        json!({"chatId":chat,"limit":1}),
                        context.clone(),
                        account.clone(),
                    ))
                    .await?;
                    if kind == "plan" {
                        // The bounded get_chat response can omit a large execution.
                        // Read the authorized turn without copying its body to the view.
                        let chat = chat.clone();
                        return s.store.read(move |db| {
                            let conversation = crate::chats::conversation(db, &chat)?;
                            let run = db.run(&chat)?;
                            Ok(json!({
                                "title":conversation.title,
                                "status":crate::chats::conversation_status(db, &conversation, run.as_ref())?,
                                "execution":{"chatExecution":{"plan":run.as_ref().map(crate::chats::planning)}},
                            }))
                        }).await;
                    }
                    if kind == "wait" {
                        // get_chat above enforces the caller's scope but intentionally
                        // omits member progress from its bounded list representation.
                        let chat = chat.clone();
                        return s.store.read(move |db| wait_snapshot(db, &chat)).await;
                    }
                    if kind == "job" {
                        let chat = chat.clone();
                        let id = id.clone();
                        return s
                            .store
                            .read(move |db| job(db, &json!({"chatId":chat}), &id))
                            .await;
                    }
                    Ok(result["chat"].clone())
                }
                _ => Err(denied()),
            },
        }
    }
}

fn wait_snapshot(db: &crate::store::Db<'_>, id: &str) -> Result<Value> {
    let chat = crate::chats::conversation(db, id)?;
    let view = crate::chats::conversation_view(db, chat)?;
    Ok(json!({ "wakeup": view.wakeup, "title": view.title }))
}

fn denied() -> Error {
    Error::forbidden("Choose an available resource ID within your grant.")
}

fn job(db: &crate::store::Db<'_>, run: &Value, id: &str) -> Result<Value> {
    let observation = crate::worker::jobs::result(db, run, id, false)?;
    let result = serde_json::to_value(observation)?;
    let receipt = &result["jobResult"]["receipt"];
    let status = match result["state"].as_str() {
        None => "pending",
        Some("completed") if receipt["stopped"] == true => "stopped",
        Some("completed") if receipt["timedOut"] == true => "timed out",
        Some("completed") if receipt["exitCode"] == 0 => "succeeded",
        Some("completed") => "failed",
        _ => "unknown",
    };
    // Omit commands and log tails, even from a preview.
    Ok(json!({
        "status": status,
        "exit": receipt["exitCode"],
        "signal": receipt["signal"],
        "ms": receipt["elapsedMs"],
    }))
}

fn time(value: &Value) -> Option<String> {
    let instant = chrono::DateTime::from_timestamp_millis(value.as_i64()?)?;
    Some(instant.to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
}

/// Explicit projections keep unrelated messages, credentials, commands and
/// execution snapshots out of the document, even in a JSON inspector.
fn details(kind: &str, value: &Value) -> Result<Value> {
    match kind {
        "job" => Ok(value.clone()),
        "task" | "conversation" => {
            let outcome = &value["outcome"];
            let evidence = outcome["evidence"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .take(6)
                .map(|s| s.chars().take(200).collect::<String>())
                .collect::<Vec<_>>();
            Ok(json!({
                "title": value["title"],
                "status": value["status"],
                "paused": value["paused"],
                "pendingQuestions": value["pendingQuestions"],
                "outcome": outcome["status"],
                "reason": text(outcome, "reason").chars().take(300).collect::<String>(),
                "evidence": evidence,
                "finishedAt": time(&value["finishedAt"]),
            }))
        }
        "wait" => {
            let wait = &value["wakeup"];
            let members = wait["members"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|item| item["observation"]["state"].as_str().unwrap_or("pending"))
                .collect::<Vec<_>>();
            Ok(json!({
                "scheduled": wait.is_object(),
                "reason": wait["reason"],
                "wakeAt": time(&wait["wakeAt"]),
                "state": wait["observation"]["state"].as_str().or_else(|| wait.is_object().then_some("pending")),
                "members": members,
            }))
        }
        _ => Err(Error::bad(
            "Use a job, task, conversation, wait or JSON artifact for the inspector.",
        )),
    }
}

fn describe(kind: &str, value: &Value) -> Result<String> {
    let status = text(value, "status");
    let title = text(value, "title").chars().take(40).collect::<String>();
    let name = text(value, "name");
    let label = match kind {
        "agent" => format!("{name} · {}", text(value, "provider")),
        "project" | "branch" => format!("{name} · {}", text(value, "baseBranch")),
        "conversation" | "task" => {
            let outcome = text(&value["outcome"], "status");
            let paused = if value["paused"] == true {
                " · paused"
            } else {
                ""
            };
            format!("{title} · {status}{paused} {outcome}")
        }
        "plan" => {
            let planning = value["execution"]["chatExecution"]["plan"]
                .as_bool()
                .map_or("unavailable", |plan| if plan { "yes" } else { "no" });
            format!("{title} · plan turn {planning} · {status}")
        }
        "wait" => {
            let wait = &value["wakeup"];
            if wait.is_null() {
                format!("{title} · no scheduled wait")
            } else {
                let state = wait["observation"]["state"].as_str().unwrap_or("pending");
                let progress = wait["members"]
                    .as_array()
                    .filter(|v| !v.is_empty())
                    .map(|members| {
                        let done = members
                            .iter()
                            .filter(|m| m["observation"].is_object())
                            .count();
                        format!(" · {done}/{}", members.len())
                    })
                    .unwrap_or_default();
                format!(
                    "{} · until {} · {state}{progress}",
                    text(wait, "reason").chars().take(40).collect::<String>(),
                    time(&wait["wakeAt"]).unwrap_or_else(|| "unknown".into()),
                )
            }
        }
        "job" if !value["ms"].is_null() => {
            format!("{status} · exit {} · {} ms", value["exit"], value["ms"])
        }
        "job" => status.to_owned(),
        "file" => format!("{name} · {} B", value["size"]),
        "plugin" => format!("{} · {name}", text(value, "resourceType")),
        "artifact" => format!("{title} · v{}", value["version"]),
        _ => return Err(denied()),
    };
    Ok(label.trim().chars().take(100).collect())
}

pub(super) async fn materialize(source: &mut String, access: Access<'_>) -> Result<()> {
    let Ok(mut doc) = serde_json::from_str::<Value>(source) else {
        return Ok(());
    };
    let Some(nodes) = doc.get_mut("nodes").and_then(Value::as_array_mut) else {
        return Ok(());
    };
    let mut total = 0;
    for node in nodes {
        let Some(binding) = node.as_object_mut().and_then(|n| n.remove("bind")) else {
            continue;
        };
        if total == 0 {
            access.recheck().await?;
        }
        let refs: Vec<Reference> = serde_json::from_value(binding)
            .map_err(|_| Error::bad("Use bind: [{kind,id}] with optional chatId."))?;
        total += refs.len();
        if refs.is_empty() || total > 12 {
            return Err(Error::bad("Use 1–12 bound references per reply."));
        }
        let target = text(node, "kind").to_owned();
        let picker = matches!(target.as_str(), "select" | "multi" | "radio" | "segmented");
        if !picker && refs.len() != 1 {
            return Err(Error::bad("Use a single reference outside a picker."));
        }
        let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        let mut options = vec![];
        for mut reference in refs {
            if reference.id == "self"
                && let Access::Workspace(s, token) = &access
            {
                let run = workspace::authorize(s, token).await?;
                reference.id = match reference.kind.as_str() {
                    "agent" => text(&run["snapshot"]["agent"], "id"),
                    "conversation" | "plan" | "wait" => text(&run, "chatId"),
                    _ => return Err(denied()),
                }
                .to_owned();
            }
            uuid(&reference.id)?;
            if let Some(chat) = &reference.chat_id {
                uuid(chat)?;
            }
            let key = format!("{}:{}", reference.kind, reference.id);
            let provenance = format!("Snapshot · {key} · {now}");
            let value = if reference.kind == "artifact" {
                let (file, bytes) = files::read(&access, &reference).await?;
                if !picker && target != "text" {
                    files::bind(node, &file, &bytes, &provenance)?;
                    continue;
                }
                file
            } else {
                access.resource(&reference).await?
            };
            let label = describe(&reference.kind, &value)?;
            let key = if reference.kind == "plugin" {
                format!(
                    "{key}:{}:{}",
                    text(&value, "resourceType"),
                    text(&value, "id")
                )
            } else {
                key
            };
            if picker {
                options.push(json!({
                    "id": format!("r{}", &hex::encode(Sha256::digest(&key))[..32]),
                    "label": label,
                    "resource": key,
                }));
            } else if target == "json" {
                node["payload"] = details(&reference.kind, &value)?;
                node["help"] = provenance.into();
            } else if target == "text" {
                node["label"] = label.into();
                node["help"] = provenance.into();
            } else {
                return Err(Error::bad(
                    "Bind resources to text or a picker, data to a table, chart, JSON or media view.",
                ));
            }
        }
        if picker {
            node["options"] = options.into();
            node["help"] = format!("Resource snapshot · {now}").into();
        }
    }
    if total > 0 {
        access.recheck().await?;
        *source = serde_json::to_string(&doc)?;
    }
    Ok(())
}
