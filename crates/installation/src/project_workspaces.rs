//! Run-scoped project access: authorize, prepare a private seed, then import once.
use crate::{
    error::{Error, Result},
    mcp_server::{ToolResult, empty_listing},
    service::{Service, covers, run_projects},
    validation::{text, uuid},
};
use cairn_contracts::EventKind;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::Path,
    sync::{Arc, Weak},
};
use tokio::sync::Mutex;

#[derive(Default)]
pub struct Projects {
    pub(crate) import: Mutex<()>,
    locks: Mutex<HashMap<String, Weak<Mutex<()>>>>,
}

pub fn catalog(run: &Value) -> Vec<Value> {
    run["snapshot"]["availableProjects"]
        .as_array()
        .cloned()
        .unwrap_or_else(|| run_projects(run))
}

pub fn authorize_in(db: &crate::store::Db<'_>, bearer: &str) -> Result<Value> {
    let denied = || Error::unauthorized("Workspace access expired or was revoked.");
    let (_, run) = db
        .live_run_grant(bearer)?
        .filter(|(grant, _)| grant.workspace)
        .ok_or_else(denied)?;
    let agent = &run["snapshot"]["agent"];
    let current = db.agent_snapshot(text(agent, "id"))?.ok_or_else(denied)?;
    if !covers(&current, agent) {
        return Err(Error::forbidden("Agent permissions were reduced."));
    }
    crate::delegation::authorize_run(db, &run)?;
    Ok(run)
}

pub async fn authorize(s: &Service, bearer: &str) -> Result<Value> {
    Ok(authorize_with_proof(s, bearer).await?.0)
}

pub(crate) async fn authorize_with_proof(
    s: &Service,
    bearer: &str,
) -> Result<(Value, crate::capabilities::plugin_packages::Authority)> {
    let token = bearer.to_owned();
    let bearer = bearer.to_owned();
    let run = s.store.read(move |db| authorize_in(db, &bearer)).await?;
    let authority = crate::capabilities::plugin_packages::Authority::for_execution(&run)
        .with_guard(move |db| authorize_in(db, &token).map(|_| ()));
    let proof = crate::delegation::authorize_async_with(s, &run, authority).await?;
    Ok((run, proof))
}

/// Whether the registered project still matches the one this run was granted.
pub(crate) fn unchanged(current: &cairn_contracts::Project, granted: &Value) -> bool {
    current.settings.path == granted["path"].as_str().unwrap_or("")
        && current.settings.base_branch == granted["baseBranch"].as_str().unwrap_or("")
        && (current.settings.source_mode == "local") == (granted["sourceMode"] == "local")
}

impl Projects {
    /// One open at a time per run and project; entries are dropped once unused.
    pub(crate) async fn lock(&self, key: String) -> Arc<Mutex<()>> {
        let mut locks = self.locks.lock().await;
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = locks.get(&key).and_then(Weak::upgrade).unwrap_or_default();
        locks.insert(key, Arc::downgrade(&lock));
        lock
    }

    pub async fn open(&self, s: &Service, bearer: &str, project_id: &str) -> Result<Value> {
        uuid(project_id)?;
        let run = authorize(s, bearer).await?;
        let lock = self
            .lock(format!("{}:{project_id}", text(&run, "chatId")))
            .await;
        let _guard = lock.lock().await;
        let run = authorize(s, bearer).await?;
        let run_id = text(&run, "chatId");
        let project = catalog(&run)
            .into_iter()
            .find(|p| p["id"] == project_id)
            .ok_or_else(|| Error::forbidden("This project is not authorized for this run."))?;
        let current = s
            .store
            .project(project_id)
            .await?
            .ok_or_else(|| Error::not_found("Project no longer exists."))?;
        if !unchanged(&current, &project) {
            return Err(Error::conflict(
                "Project configuration changed. Start a new conversation.",
            ));
        }
        let checkpoint = s
            .store
            .checkpoint_boundary(run_id)
            .await?
            .unwrap_or_default();
        let prepared = &checkpoint["prepared"];
        let root = Path::new(text(prepared, "projectRoot"));
        if !matches!(prepared["backend"].as_str(), Some("firecracker" | "native"))
            || !root.is_absolute()
        {
            return Err(Error::conflict(
                "The private workspace is not ready. Retry when the run is active.",
            ));
        }
        let attempt = text(&checkpoint, "runnerId");
        uuid(attempt)?;
        let status = format!("Opening {}", text(&project, "name"));
        s.store
            .event(run_id, &EventKind::Status, &status, None)
            .await?;
        let token = bearer.to_owned();
        let expected = current.clone();
        let authority = crate::capabilities::plugin_packages::Authority::for_execution(&run)
            .with_guard(move |db| {
                authorize_in(db, &token)?;
                let current = db
                    .project(&expected.id.to_string())?
                    .ok_or_else(|| Error::not_found("Project no longer exists."))?;
                if current.revision != expected.revision {
                    return Err(Error::conflict(
                        "Project configuration changed during preparation.",
                    ));
                }
                Ok(())
            });
        let authority = crate::delegation::authorize_async_with(s, &run, authority).await?;
        let credentials = crate::plugins::run_credentials::for_execution_authorized(
            s,
            &run,
            &[serde_json::to_value(&current)?],
            authority.clone(),
        )
        .await?;
        let authorization =
            crate::plugins::run_credentials::Authorization::new(s, authority, &credentials);
        let preparation_run = if run["delegatedProject"]["project"] == project_id {
            crate::delegation::snapshot::preparation_run(&s.store, &run).await?
        } else {
            std::borrow::Cow::Borrowed(&run)
        };
        // The task's project may still be pinned at the revision this run started from.
        crate::project_archives::materialize(s, run_id, root, project_id).await?;
        let entry = crate::execution::project_seed_authorized(
            &preparation_run,
            &project,
            &s.config,
            root,
            &credentials,
            &authorization,
        )
        .await?;
        // Recheck the grant after a potentially slow clone and before transferring anything.
        authorize(s, bearer).await?;
        let imported = import(s, &run, attempt, project_id, &entry, &authorization).await?;
        authorization.recheck().await?;
        record_workspace(s, run_id, entry.clone(), authorization).await?;
        Ok(json!({
            "projectId": project_id,
            "name": project["name"],
            "path": entry["path"],
            "reused": imported["reused"],
            "revision": entry["revision"],
        }))
    }
}

fn import_timeout() -> Error {
    Error::gateway_timeout(
        "Project transfer or import timed out. Retry open_project; a completed import will be reused.",
    )
}

/// Asks the run's VM to import the prepared project seed.
async fn import(
    s: &Service,
    run: &Value,
    attempt: &str,
    project_id: &str,
    entry: &Value,
    authorization: &crate::plugins::run_credentials::Authorization,
) -> Result<Value> {
    let credential = crate::execution::secret(&s.config.data_dir, "runner-secret").await?;
    let node = crate::nodes::transport::url(s, text(run, "chatId")).await?;
    let body = json!({
        "runId": run["chatId"],
        "source": entry["path"],
        "target": entry["path"]
    });
    authorization.recheck().await?;
    let response = s
        .http
        .post(format!("{node}/runs/{attempt}/projects/{project_id}"))
        .bearer_auth(credential)
        .json(&body)
        .timeout(crate::nodes::PROJECT_OPEN_REQUEST_TIMEOUT)
        .send()
        .await
        .map_err(|error| {
            if error.is_timeout() {
                import_timeout()
            } else {
                Error::unavailable(
                    "Project transfer was interrupted. Retry open_project; a completed import will be reused.",
                )
            }
        })?;
    authorization.recheck().await?;
    if !response.status().is_success() {
        if response.status() == reqwest::StatusCode::GATEWAY_TIMEOUT {
            return Err(import_timeout());
        }
        return Err(Error::unavailable(
            "The execution node could not import this project. Retry open_project.",
        ));
    }
    let response: Value = response.json().await.map_err(|error| {
        if error.is_timeout() {
            import_timeout()
        } else {
            Error::internal(error)
        }
    })?;
    authorization.recheck().await?;
    if response["ok"] != true {
        return Err(Error::unavailable("Project import was not acknowledged."));
    }
    Ok(response)
}

/// Adds the project to the run's opened workspaces, once.
async fn record_workspace(
    s: &Service,
    run_id: &str,
    entry: Value,
    authorization: crate::plugins::run_credentials::Authorization,
) -> Result<()> {
    let id = run_id.to_owned();
    s.store
        .transaction(move |db| {
            authorization.authorize_in(db)?;
            let run = db
                .run(&id)?
                .ok_or_else(|| Error::not_found("Run not found."))?;
            let mut entries = run["workspaces"].as_array().cloned().unwrap_or_default();
            if !entries.iter().any(|w| w["projectId"] == entry["projectId"]) {
                crate::review::opened(db, &run, &entry)?;
                entries.push(entry);
            }
            db.update_run_boundary(&id, &json!({ "workspaces": entries }))?;
            Ok(())
        })
        .await
}

fn open_project_tool() -> Value {
    json!({
        "name": "open_project",
        "description": "Open an authorized project in this conversation's private workspace. Call only when you need its files. Repeated calls reuse existing files and changes. Use the returned path for commands and read its AGENTS.md before editing.",
        "inputSchema": {
            "type": "object",
            "properties": { "projectId": { "type": "string", "format": "uuid" } },
            "required": ["projectId"],
            "additionalProperties": false,
        },
    })
}

/// Workspace tools of a plan turn: reading Cairn's state, including delegated task
/// reports, or retiring its own obsolete questions. Opening a project imports files into
/// the runner workspace, so it is deliberately unavailable until implementation.
const PLAN_TOOLS: [&str; 6] = [
    "list_nodes",
    "exclusive_status",
    "ask_questions",
    "pending_questions",
    "withdraw_question",
    "task_status",
];

const TRIAL_TOOLS: [&str; 4] = [
    "ask_questions",
    "pending_questions",
    "withdraw_question",
    "report_outcome",
];

const PLAN_DENIED: &str = "This tool is unavailable during a plan turn because it has effects beyond exploring. Include the step in your plan; the user starts implementation explicitly.";

async fn call_tool(s: &Service, bearer: &str, name: &str, args: &Value) -> Result<Value> {
    let summary = Value::to_string;
    let run = authorize(s, bearer).await?;
    let planning = crate::chats::planning(&run);
    if run["snapshot"]["delegation"] == "comparison" && !TRIAL_TOOLS.contains(&name) {
        return ToolResult::from_result(
            Err(Error::forbidden(
                "This tool is unavailable during a comparison trial.",
            )),
            summary,
        );
    }
    if planning && !PLAN_TOOLS.contains(&name) {
        return ToolResult::from_result(Err(Error::forbidden(PLAN_DENIED)), summary);
    }
    match name {
        "acquire_exclusive" => ToolResult::from_result(
            crate::nodes::exclusive::acquire(s, bearer, args).await,
            summary,
        ),
        "release_exclusive" => ToolResult::from_result(
            crate::nodes::exclusive::release(s, bearer, args).await,
            summary,
        ),
        "exclusive_status" => {
            ToolResult::from_result(crate::nodes::exclusive::status(s, bearer).await, summary)
        }
        "renew_exclusive" => ToolResult::from_result(
            crate::nodes::exclusive::renew(s, bearer, args).await,
            summary,
        ),
        "live_session" => {
            let result = crate::live_sessions::workspace(s, bearer, args).await;
            if let Ok(frame) = &result
                && let Some(data) = frame["jpeg"].as_str()
            {
                return Ok(json!({
                    "content": [{
                        "type": "image",
                        "mimeType": "image/jpeg",
                        "data": data,
                    }],
                }));
            }
            ToolResult::from_result(result, summary)
        }
        "start_job" => ToolResult::from_result(
            crate::worker::held::start_job(s, bearer, args).await,
            summary,
        ),
        "link_github_item" => ToolResult::from_result(
            crate::chats::github::automatic::link(s, bearer, args).await,
            summary,
        ),
        "wait_for" => {
            ToolResult::from_result(crate::waits::schedule(s, bearer, args).await, |result| {
                if result["deferred"] == true {
                    "Wait saved. End this turn; Cairn will resume when the scheduled time arrives, the condition resolves or the timeout expires, subject to capacity.".into()
                } else {
                    "Condition already completed. Inspect the observation and continue this turn; no wakeup was scheduled.".into()
                }
            })
        }

        "list_nodes" => {
            let run = authorize(s, bearer).await?;
            ToolResult::from_result(crate::nodes::moves::list(s, &run).await, summary)
        }
        "move_to_node" => {
            let run = authorize(s, bearer).await?;
            let authorize = crate::nodes::moves::Authorization::workspace(bearer, &run);
            let result =
                crate::nodes::moves::request_by_agent_authorized(s, &run, args, authorize).await;
            ToolResult::from_result(result, summary)
        }
        "secret_request" => ToolResult::from_result(
            crate::secret_handoff::workspace(s, bearer, args.clone()).await,
            summary,
        ),
        "ask_questions" => ToolResult::from_result(
            crate::chats::questions::ask(s, bearer, args.clone()).await,
            summary,
        ),
        "pending_questions" | "withdraw_question" => ToolResult::from_result(
            crate::chats::questions::for_agent(
                s,
                bearer,
                (name == "withdraw_question").then_some(args),
            )
            .await,
            summary,
        ),
        "report_outcome" => {
            ToolResult::from_result(crate::outcome::report(s, bearer, args).await, |_| {
                "Outcome saved.".into()
            })
        }
        "schedule_followup" => ToolResult::from_result(
            crate::chats::followups::for_agent(s, bearer, args).await,
            summary,
        ),
        "update_goal" => {
            ToolResult::from_result(crate::chats::goals::report(s, bearer, args).await, |_| {
                "Goal updated. End this turn after your final reply.".into()
            })
        }
        "set_artifact_visibility" => ToolResult::from_result(
            crate::artifacts::sharing::for_agent(s, bearer, args).await,
            |result| {
                format!(
                    "Artifact {}. {}",
                    text(result, "visibility"),
                    text(result, "publicUrl")
                )
            },
        ),
        "publish_artifact" => {
            let published = s.artifacts.publish(s, bearer, args).await.map(|mut file| {
                // Keep model-controlled titles out of the copyable Markdown syntax.
                let label = match text(&file, "kind") {
                    "image" => "Image",
                    "video" => "Video",
                    "code"
                        if text(&file, "name")
                            .rsplit_once('.')
                            .is_some_and(|(_, ext)| {
                                ext.eq_ignore_ascii_case("html") || ext.eq_ignore_ascii_case("htm")
                            }) =>
                    {
                        "HTML"
                    }
                    _ => return file,
                };
                file["inlineMarkdown"] =
                    format!("![{label}](artifact:{})", text(&file, "id")).into();
                file
            });
            ToolResult::from_result(published, |result| {
                let url = result["publicUrl"]
                    .as_str()
                    .unwrap_or_else(|| text(result, "url"));
                let mut summary = format!("Published {}: {url}", text(result, "title"));
                if let Some(markdown) = result["inlineMarkdown"].as_str() {
                    summary.push_str(&format!("\nEmbed in this conversation with `{markdown}`"));
                }
                summary
            })
        }
        "delegate_task" => ToolResult::from_result(
            crate::delegation::delegate(s, bearer, args).await,
            |result| {
                format!(
                    "Delegated “{}” to {} as conversation {}. Wait with wait_for and the task_finished condition.",
                    text(result, "title"),
                    text(result, "agentName"),
                    text(result, "chatId")
                )
            },
        ),
        "task_models" => {
            ToolResult::from_result(crate::delegation::models(s, bearer, args).await, summary)
        }
        "task_status" => {
            ToolResult::from_result(crate::delegation::status(s, bearer, args).await, summary)
        }
        "task_cancel" => {
            ToolResult::from_result(crate::delegation::cancel(s, bearer, args).await, summary)
        }
        "open_project" => ToolResult::from_result(
            s.projects.open(s, bearer, text(args, "projectId")).await,
            |result| {
                format!(
                    "{} is ready at {}",
                    text(result, "name"),
                    text(result, "path")
                )
            },
        ),
        _ => match crate::plugins::agents::call_tool(s, bearer, name, args).await {
            Ok(Some(value)) => ToolResult::from_result(Ok(value), summary),
            Ok(None) => Err(Error::not_found("Unknown workspace operation.")),
            Err(error) if error.status == 401 => Err(error),
            Err(error) => ToolResult::from_result(Err(error), summary),
        },
    }
}

pub async fn rpc(s: &Service, bearer: &str, method: &str, params: &Value) -> Result<Value> {
    if method == "tools/call" {
        return call_tool(s, bearer, text(params, "name"), &params["arguments"]).await;
    }
    if let Some(listing) = empty_listing(method) {
        return Ok(listing);
    }
    if method != "tools/list" {
        return Err(Error::not_found("Unknown workspace operation."));
    }
    // Conditions of granted plugins; listing without a live run offers Cairn's own.
    let (conditions, planning, live, followups, browser) = match authorize(s, bearer).await {
        Ok(run) if run["snapshot"]["delegation"] == "comparison" => {
            let mut tools = vec![
                crate::chats::questions::ask_tool(),
                crate::chats::questions::list_tool(),
                crate::chats::questions::cancel_tool(),
                crate::outcome::tool(),
            ];
            if crate::chats::planning(&run) {
                tools.retain(|tool| PLAN_TOOLS.contains(&text(tool, "name")));
            }
            return Ok(json!({ "tools": tools }));
        }
        Ok(run) => {
            let agent_id = text(&run["snapshot"]["agent"], "id");
            let conditions = crate::plugins::conditions::schemas(s, agent_id)
                .await
                .unwrap_or_default();
            (
                conditions,
                crate::chats::planning(&run),
                crate::live_sessions::offered(s, &run).await,
                s.store.agent(agent_id).await?.is_some_and(|agent| {
                    agent.settings.followup_mode.as_deref() != Some("disabled")
                }),
                crate::service::policy(&run["snapshot"]["agent"])["browser"] == true,
            )
        }
        Err(_) => (Vec::new(), false, false, true, false),
    };
    let token = bearer.to_owned();
    let delegates = s
        .store
        .read(move |db| Ok(crate::delegation::offered(db, &token)))
        .await
        .unwrap_or(false);
    let mut tools = vec![
        open_project_tool(),
        crate::artifacts::tool(),
        crate::nodes::moves::list_tool(),
        crate::nodes::moves::tool(),
        crate::artifacts::sharing::tool(),
        crate::outcome::tool(),
        crate::chats::goals::tool(),
        crate::chats::questions::ask_tool(),
        crate::chats::questions::list_tool(),
        crate::chats::questions::cancel_tool(),
        crate::waits::tool(&conditions, delegates),
        crate::worker::held::tool(),
        crate::nodes::exclusive::acquire_tool(),
        crate::nodes::exclusive::release_tool(),
        crate::nodes::exclusive::status_tool(),
        crate::nodes::exclusive::renew_tool(),
    ];
    if browser {
        tools.push(crate::secret_handoff::tool());
    }
    if followups {
        tools.push(crate::chats::followups::tool());
    }
    if live {
        tools.push(crate::live_sessions::tool());
    }
    if delegates {
        tools.extend(crate::delegation::tools());
    }
    if planning {
        tools.retain(|tool| PLAN_TOOLS.contains(&text(tool, "name")));
        return Ok(json!({ "tools": tools }));
    }
    if conditions
        .iter()
        .any(|schema| schema["properties"]["type"]["const"] == "github_follow")
    {
        tools.push(crate::chats::github::automatic::tool());
    }
    // Package tools never shadow Cairn's own.
    // Listing stays available without a live run; calls authorize on their own.
    let granted = crate::plugins::agents::tools(s, bearer)
        .await
        .unwrap_or_default();
    for tool in granted {
        if !tools
            .iter()
            .any(|existing| existing["name"] == tool["name"])
        {
            tools.push(tool);
        }
    }
    Ok(json!({ "tools": tools }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[tokio::test]
    async fn a_project_import_rechecks_the_caller_after_async_preparation() {
        let root = tempfile::tempdir().unwrap();
        let effects = Arc::new(AtomicUsize::new(0));
        let count = effects.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let app = axum::Router::new().fallback(axum::routing::any(move || {
            let count = count.clone();
            async move {
                count.fetch_add(1, Ordering::SeqCst);
                axum::Json(json!({ "ok": true }))
            }
        }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let config = crate::config::Config {
            codex_bin: "unused".into(),
            runner_url: format!("http://{address}"),
            ..crate::common::config(root.path())
        };
        let s = Service::new(config).await.unwrap();
        let live = Arc::new(AtomicBool::new(true));
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Semaphore::new(0));
        let valid = live.clone();
        let (arrived, proceed) = (entered.clone(), release.clone());
        let authority = crate::capabilities::plugin_packages::Authority::default()
            .with_guard(move |_| {
                if valid.load(Ordering::SeqCst) {
                    Ok(())
                } else {
                    Err(Error::forbidden("Caller revoked"))
                }
            })
            .with_recheck_guard(move |_| {
                let (arrived, proceed) = (arrived.clone(), proceed.clone());
                Box::pin(async move {
                    arrived.notify_one();
                    proceed.acquire().await.unwrap().forget();
                    Ok(())
                })
            });
        let authorization = crate::plugins::run_credentials::Authorization::new(
            &s,
            authority,
            &crate::plugins::run_credentials::RunCredentials::default(),
        );
        let service = s.clone();
        let imported = tokio::spawn(async move {
            import(
                &service,
                &json!({ "id": "run" }),
                "attempt",
                "project",
                &json!({ "path": "/private/seed" }),
                &authorization,
            )
            .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(10), entered.notified())
            .await
            .unwrap();
        live.store(false, Ordering::SeqCst);
        release.add_permits(1);
        assert_eq!(imported.await.unwrap().unwrap_err().status, 403);
        assert_eq!(effects.load(Ordering::SeqCst), 0);
        server.abort();
        s.shutdown.cancel();
    }
}
