//! Adapter for conversations on the Codex app-server.
use super::compacting;
use crate::{
    chat_inbox::MessageKind,
    chats::side_questions,
    config::Config,
    context_usage::ContextUsage,
    error::{Error, Result},
    process::{bounded_output, codex_environment, command},
    rpc::{Incoming, Session},
    skills::atomic_write,
    validation::text,
};
use futures_util::{FutureExt, StreamExt, stream::FuturesUnordered};
use serde::Serialize;
use serde_json::{Map, Value, json};
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    path::Path,
    pin::Pin,
    time::Duration,
};
use tokio::{process::Command, sync::mpsc, time::Instant};
use tokio_util::sync::CancellationToken;

mod receipts;
pub mod resident;
mod streamed_text;

pub(crate) use receipts::Receipts;

use streamed_text::StreamedText;

pub(crate) const STOPPED: &str = "Conversation stopped.";
const MAX_MESSAGE: usize = 5_000_000;
/// Each history request costs a guest round trip on resume. Codex shortens each listed
/// item to about 250 KB, so a page stays within about 25 MB; on a 1 GB rollout of
/// 33,681 items the largest page was 7.7 MB. Codex frames have no size limit here: remeasure
/// the largest page when upgrading Codex.
const HISTORY_ITEM_PAGE: u32 = 100;
const TEXT_IDLE_FLUSH: Duration = Duration::from_millis(250);
/// How long Codex may take to answer one side question.
const SIDE_TIMEOUT: Duration = Duration::from_secs(600);
/// How long a finished turn collects the side answers Codex already sent before it ended.
const SIDE_DRAIN: Duration = Duration::from_millis(100);
/// How long a finished turn waits for Codex to acknowledge the withdrawal of the rest.
const SIDE_WITHDRAWAL: Duration = Duration::from_secs(2);
/// Precedes each side question, which Codex samples as the next user message of a copy of
/// the running turn. It cannot run a tool there, so it is asked not to try.
const SIDE_PROMPT: &str = "The user asks you a side question while you work. Answer it in this one reply from what you already know of the conversation and your work: tools are unavailable here, and this exchange neither changes nor continues your task.";
const SIDE_EMPTY: &str = "Codex gave no answer: it tried to use a tool, which side questions do not allow, or replied without text. Ask in the conversation instead.";

/// A Codex thread item as a chat item: snake_case names, as the conversation events use.
/// `planning` is a Cairn plan turn, whose boundary Cairn enforces.
pub fn chat_item(mut item: Value, planning: bool) -> Value {
    let kind = match text(&item, "type") {
        "agentMessage" => "agent_message",
        "commandExecution" => "command_execution",
        "fileChange" => "file_change",
        "mcpToolCall" => "mcp_tool_call",
        // The approach a Cairn plan turn proposes, distinct from the progress checklist.
        // Elsewhere nothing guarantees it was not acted on: it shows as reasoning.
        "plan" if planning => "proposed_plan",
        "plan" => "reasoning",
        "webSearch" => "web_search",
        "collabAgentToolCall" => "collab_tool_call",
        "contextCompaction" => "context_compaction",
        kind => kind,
    }
    .to_owned();
    item["type"] = kind.into();
    for (source, target) in [
        ("aggregatedOutput", "aggregated_output"),
        ("exitCode", "exit_code"),
        ("durationMs", "duration_ms"),
    ] {
        if let Some(value) = item.get(source).cloned() {
            item[target] = value;
        }
    }
    if item["text"].is_null()
        && let Some(summary) = item["summary"].as_array()
    {
        item["text"] = summary
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n")
            .into();
    }
    if let Some(changes) = item["changes"].as_array_mut() {
        for change in changes {
            if change["kind"].is_object() {
                change["kind"] = change["kind"]["type"].clone();
            }
        }
    }
    item
}

/// A Codex agent status as a subagent status.
fn subagent_status(status: &str) -> &'static str {
    match status {
        "pendingInit" | "running" => "in_progress",
        "completed" => "completed",
        "interrupted" | "shutdown" => "stopped",
        _ => "failed",
    }
}

/// A short name for a subagent Codex identifies only by its prompt or its path.
fn subagent_name(prompt: &str, path: &str) -> String {
    let path = path.rsplit('/').find(|part| !part.is_empty()).unwrap_or("");
    if !path.is_empty() {
        return path.replace(['_', '-'], " ");
    }
    let line = prompt
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("");
    let line = line.trim();
    if line.is_empty() {
        return "Subagent".into();
    }
    if line.chars().count() <= 60 {
        return line.into();
    }
    format!("{}…", line.chars().take(59).collect::<String>().trim_end())
}

/// `thread/start` and `thread/resume`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ThreadParams<'a> {
    cwd: &'a Value,
    approval_policy: &'static str,
    sandbox: &'a str,
    developer_instructions: &'a Value,
    config: ThreadConfig<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    thread_id: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    exclude_turns: Option<bool>,
}

#[derive(Serialize)]
struct ThreadConfig<'a> {
    #[serde(flatten)]
    overrides: &'a Map<String, Value>,
    #[serde(rename = "features.default_mode_request_user_input")]
    request_user_input: bool,
    sandbox_workspace_write: WorkspaceWrite<'a>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model_reasoning_effort: Option<&'a str>,
    /// Off during a plan turn. Codex 0.164.0 still offers its collaboration tools on a
    /// resumed thread: sub-agents keep the read-only sandbox because a plan turn runs in a
    /// process that has not loaded them with another one (`resident.rs`,
    /// `tests/native_plan_turns.rs`).
    #[serde(
        rename = "features.multi_agent",
        skip_serializing_if = "Option::is_none"
    )]
    multi_agent: Option<bool>,
}

#[derive(Serialize)]
struct WorkspaceWrite<'a> {
    network_access: bool,
    writable_roots: &'a Value,
}

/// `turn/start`.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TurnParams<'a> {
    thread_id: &'a str,
    input: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    effort: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    client_user_message_id: Option<&'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    model: Option<&'a Value>,
    /// Codex keeps a turn's sandbox for later turns of the thread.
    #[serde(skip_serializing_if = "Option::is_none")]
    sandbox_policy: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    collaboration_mode: Option<Value>,
    /// Kept by the thread for later turns, as `effort` is.
    #[serde(skip_serializing_if = "Option::is_none")]
    service_tier: Option<&'a str>,
}

/// The turn's sandbox as a `turn/start` override. A plan turn is read-only without
/// network, whatever the agent's access.
fn sandbox_policy(plan: &Value) -> Value {
    match text(plan, "sandbox") {
        "yolo" => json!({ "type": "dangerFullAccess" }),
        "workspace-write" => json!({
            "type": "workspaceWrite",
            "writableRoots": plan["writableRoots"],
            "networkAccess": true,
        }),
        _ => json!({ "type": "readOnly", "networkAccess": false }),
    }
}

/// The plan's model, unless it leaves the choice to Codex.
fn model(plan: &Value) -> Option<&Value> {
    (!text(plan, "model").is_empty()).then(|| &plan["model"])
}

fn inbox(plan: &Value) -> &Path {
    Path::new(text(plan, "inputDirectory"))
}

/// Protects against a server that keeps answering with cursors it already gave.
struct Cursors {
    seen: HashSet<String>,
    limit: usize,
}

impl Cursors {
    fn new(limit: usize) -> Self {
        Self {
            seen: HashSet::new(),
            limit,
        }
    }

    fn fresh(&mut self, cursor: &Value) -> bool {
        self.seen.insert(cursor.to_string()) && self.seen.len() <= self.limit
    }
}

// Codex persists client IDs in history. A reserved wire namespace preserves
// operational identity across turns without changing provider message UUIDs.
const OPERATIONAL_ID: &str = "cairn-runtime-";

/// A side question and Codex's reply to its `thread/sample` request.
type Sample = Pin<Box<dyn Future<Output = (String, Result<Value>)> + Send + Sync>>;

/// Item notifications may precede the initial turn/start response. Keep them
/// bounded and unacknowledged until the native process accepts that request.
#[derive(Default)]
struct StartingItems {
    items: Vec<(Value, String)>,
    bytes: usize,
}

#[derive(Default)]
struct ChildTurns {
    active: Option<String>,
    seen: HashSet<String>,
}

struct Chat<'a> {
    session: &'a mut Session,
    events: mpsc::Sender<Value>,
    cancel: CancellationToken,
    native: bool,
    thread: String,
    /// The model Codex reports for the thread, which a plan without one runs.
    thread_model: String,
    turn: String,
    started_turns: HashSet<String>,
    completed: Option<Value>,
    last_message: String,
    seen: HashSet<String>,
    receipt_turns: Option<Vec<String>>,
    attempted: HashSet<String>,
    turn_submitted: bool,
    texts: HashMap<String, StreamedText>,
    /// Only the latest cumulative update is pending; switching items flushes it.
    pending_text: Option<(String, Option<String>, Instant)>,
    /// Subagents this conversation started, by the ID of the item that started them.
    subagents: HashMap<String, Value>,
    /// The subagent each spawned thread works for.
    children: HashMap<String, String>,
    child_turns: HashMap<String, ChildTurns>,
    child_activity_boundaries: HashSet<(String, String, String)>,
    collaboration_boundaries: HashSet<(String, bool)>,
    /// The latest context usage shown, so unchanged reports are not repeated.
    context: Option<ContextUsage>,
    /// Cumulative usage of this thread, independent of context occupancy.
    thread_tokens: Option<i64>,
    /// Whether Codex reported a completed compaction during this execution.
    compacted: bool,
    /// A Cairn plan turn: only its plans are proposals nothing has acted on.
    planning: bool,
    /// Human request preceding the current native proposal, retained through history replay.
    proposal_request: Option<String>,
    starting_items: Option<StartingItems>,
    /// This Codex release announced side questions for the running turn.
    side_available: bool,
    /// Codex recorded the turn's request in the thread, so a sample of the thread sees it.
    turn_recorded: bool,
    /// Codex is compacting the running turn's context: new side questions wait.
    side_compacting: bool,
    /// The turn completed: Cairn withdraws the samples still running, which Codex would
    /// otherwise finish, and a sample failing now was cut short by that end.
    closing_sides: bool,
    /// Side questions Codex is answering, with the ID of their `thread/sample` request.
    sides: HashMap<String, u64>,
    /// The `thread/sample` requests in progress. The adapter polls them itself, so a reply
    /// Codex sent before the turn ended is still read when it ends.
    samples: FuturesUnordered<Sample>,
}

impl Chat<'_> {
    async fn release(&mut self) -> Result<()> {
        // Codex 0.159.3 reloads an idle, unsubscribed thread when resume supplies
        // overrides. A subscribed thread can silently ignore new MCP permissions.
        let response = self
            .session
            .request(
                "thread/unsubscribe",
                json!({
                    "threadId": self.thread,
                }),
            )
            .await?;
        if !matches!(text(&response, "status"), "unsubscribed" | "notLoaded") {
            return Err(Error::unavailable(
                "Codex did not release its conversation.",
            ));
        }
        if self.session.auth.is_some() {
            self.session.request("account/logout", json!({})).await?;
            self.session.auth = None;
        }
        Ok(())
    }

    async fn send(&self, value: Value) -> Result<()> {
        self.events
            .send(value)
            .await
            .map_err(|_| Error::unavailable("Conversation output stopped."))
    }

    async fn emit(&mut self, value: Value) -> Result<()> {
        // Only a visible event is a causal boundary. Ignored provider output
        // notifications and foreign threads cannot force extra text snapshots.
        self.flush_text().await?;
        self.send(value).await
    }

    async fn acknowledge(&mut self, id: &str) -> Result<()> {
        if self.seen.insert(id.to_owned()) && !id.starts_with(OPERATIONAL_ID) {
            self.proposal_request = Some(id.to_owned());
            self.emit(json!({ "type": "chat.delivered", "messageId": id }))
                .await?;
        }
        Ok(())
    }

    async fn item(&mut self, item: Value, kind: &str) -> Result<()> {
        if let Some(starting) = &mut self.starting_items {
            let bytes = crate::validation::encoded_size(&item)? + kind.len();
            if starting.items.len() >= 4096
                || bytes > (128 * 1024 * 1024_usize).saturating_sub(starting.bytes)
            {
                return Err(Error::bad_gateway(
                    "Codex sent too much item data before accepting the turn.",
                ));
            }
            starting.bytes += bytes;
            starting.items.push((item, kind.to_owned()));
            return Ok(());
        }
        let user_input_result = item["type"] == "functionCallOutput"
            && ["request_user_input", "request_user_input_async"].contains(&text(&item, "name"));
        if user_input_result {
            return Ok(());
        }
        if matches!(
            text(&item, "type"),
            "collabAgentToolCall" | "subAgentActivity"
        ) {
            return self.collaboration(item, kind, None).await;
        }
        if item["type"] == "userMessage" {
            if let Some(id) = item["clientId"].as_str() {
                // Replay acknowledgements may already have been seen. Their native
                // position still determines the causal boundary of following items.
                if !id.starts_with(OPERATIONAL_ID) {
                    self.proposal_request = Some(id.to_owned());
                }
                self.acknowledge(id).await?;
            }
            return Ok(());
        }
        let reply = item["type"] == "agentMessage" || (self.planning && item["type"] == "plan");
        if reply && !text(&item, "text").is_empty() {
            self.last_message = text(&item, "text").to_owned();
        }
        let mut item = chat_item(item, self.planning);
        if item["type"] == "proposed_plan" && kind == "item.completed" {
            item["request_id"] = json!(self.proposal_request);
        }
        if item["type"] == "context_compaction" {
            // Codex reports only the lifecycle; the visible transcript is never rewritten.
            let completed = kind == "item.completed";
            self.compacted |= completed;
            item["status"] = if completed {
                "completed"
            } else {
                "in_progress"
            }
            .into();
        }
        self.emit(json!({ "type": kind, "item": item })).await
    }

    /// `thread/tokenUsage/updated`, also replayed when a saved thread is resumed.
    async fn token_usage(&mut self, params: &Value) -> Result<()> {
        self.thread_tokens = params["tokenUsage"]["total"]["totalTokens"]
            .as_i64()
            .filter(|tokens| *tokens > 0);
        let Some(usage) = ContextUsage::codex(&params["tokenUsage"]) else {
            return Ok(());
        };
        if self.context.as_ref() == Some(&usage) {
            return Ok(());
        }
        let event = usage.event();
        self.context = Some(usage);
        self.emit(event).await
    }

    /// Codex's subagent tools as the subagents they start and the statuses they report. Waiting
    /// for or listing subagents only refreshes those statuses.
    async fn collaboration(&mut self, item: Value, kind: &str, parent: Option<&str>) -> Result<()> {
        let tool = text(&item, "tool");
        let tool_call = item["type"] == "collabAgentToolCall";
        let id = text(&item, "id");
        // The states attached to a tool item were observed when that item ran.
        // Replaying them must not settle or reopen a later child turn.
        if tool_call
            && !id.is_empty()
            && matches!(kind, "item.started" | "item.completed")
            && !self
                .collaboration_boundaries
                .insert((id.to_owned(), kind == "item.completed"))
        {
            return Ok(());
        }
        let spawned = tool_call && tool == "spawnAgent";
        if spawned {
            // The spawned thread is known once the call completes; the call's ID names the
            // subagent throughout.
            let id = text(&item, "id").to_owned();
            let mut subagent = self.subagents.remove(&id).unwrap_or_else(|| {
                json!({
                    "id": id,
                    "type": "subagent",
                    "name": subagent_name(text(&item, "prompt"), ""),
                    "prompt": item["prompt"],
                    "model": item["model"],
                    "status": "in_progress",
                })
            });
            if let Some(parent) = parent {
                subagent["parent_id"] = parent.into();
            }
            if text(&item, "status") == "failed" {
                subagent["status"] = "failed".into();
            } else if text(&item, "status") == "interrupted" {
                subagent["status"] = "stopped".into();
            }
            for thread in item["receiverThreadIds"].as_array().into_iter().flatten() {
                if let Some(thread) = thread.as_str() {
                    // A lifecycle notification can precede the spawn result. Fold its
                    // provisional row and any steps into the original spawn item.
                    if let Some(previous) = self.children.get(thread).filter(|old| **old != id)
                        && let Some(previous) = self.subagents.remove(previous)
                    {
                        subagent["replaces_id"] = previous["id"].clone();
                        for field in ["name", "model", "result", "status"] {
                            if !previous[field].is_null() {
                                subagent[field] = previous[field].clone();
                            }
                        }
                    }
                    self.children.insert(thread.to_owned(), id.clone());
                    if let Some(state) = item["agentsStates"].get(thread) {
                        let status = subagent_status(text(state, "status"));
                        if subagent["status"] == "in_progress" || status != "in_progress" {
                            subagent["status"] = status.into();
                        }
                        if !text(state, "message").is_empty() {
                            subagent["result"] = state["message"].clone();
                        }
                    }
                }
            }
            self.subagents.insert(id, subagent.clone());
            return self.emit(json!({ "type": kind, "item": subagent })).await;
        }

        if item["type"] == "subAgentActivity" {
            let thread = text(&item, "agentThreadId");
            // A child's message to its parent also reports activity on this thread.
            // It must never register the main conversation as its own subagent.
            if thread == self.thread {
                return Ok(());
            }

            let activity = text(&item, "kind");
            let id = text(&item, "id");
            if !id.is_empty()
                && matches!(activity, "started" | "completed" | "interrupted")
                && !self.child_activity_boundaries.insert((
                    thread.to_owned(),
                    id.to_owned(),
                    activity.to_owned(),
                ))
            {
                return Ok(());
            }
            let status = match activity {
                "completed" => "completed",
                "interrupted" => "stopped",
                _ => "in_progress",
            };
            let path = text(&item, "agentPath");
            if thread.is_empty() || self.children.contains_key(thread) {
                return self
                    .update_subagent(thread, activity == "started", |subagent| {
                        // An interaction can message an already finished agent without
                        // starting another turn; only a started activity reopens it.
                        if activity == "started"
                            || (activity != "interacted" && subagent["status"] == "in_progress")
                        {
                            subagent["status"] = status.into();
                        }
                        if !path.is_empty() {
                            subagent["name"] = subagent_name("", path).into();
                        }
                    })
                    .await;
            }
            let id = id.to_owned();
            let mut subagent = json!({
                "id": id,
                "type": "subagent",
                "name": subagent_name("", path),
                "model": item["model"],
                "status": status,
            });
            if let Some(parent) = parent {
                subagent["parent_id"] = parent.into();
            }
            self.children.insert(thread.to_owned(), id.clone());
            self.subagents.insert(id, subagent.clone());
            return self
                .emit(json!({ "type": "item.started", "item": subagent }))
                .await;
        }

        let states = item["agentsStates"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        for (thread, state) in &states {
            let status = subagent_status(text(state, "status"));
            let started = kind == "item.completed" && matches!(tool, "resumeAgent" | "sendInput");
            self.update_subagent(thread, started, |subagent| {
                // Closing a finished subagent does not undo its completion.
                let finished =
                    matches!(text(subagent, "status"), "completed" | "failed" | "stopped");
                if !finished
                    || (status == "in_progress" && started)
                    || matches!(status, "completed" | "failed")
                {
                    subagent["status"] = status.into();
                }
                if !text(state, "message").is_empty() {
                    subagent["result"] = state["message"].clone();
                }
            })
            .await?;
        }
        if matches!(tool, "wait" | "listAgents") {
            return Ok(());
        }
        let mut item = chat_item(item, self.planning);
        if let Some(parent) = parent {
            item["parent_id"] = parent.into();
        }
        self.emit(json!({ "type": kind, "item": item })).await
    }

    /// Applies a change to the subagent working in `thread`, and shows it when it changed.
    async fn update_subagent(
        &mut self,
        thread: &str,
        started: bool,
        change: impl FnOnce(&mut Value),
    ) -> Result<()> {
        let Some(id) = self.children.get(thread).cloned() else {
            return Ok(());
        };
        let Some(subagent) = self.subagents.get_mut(&id) else {
            return Ok(());
        };
        let before = subagent.clone();
        change(subagent);
        let reopened = before["status"] != "in_progress" && subagent["status"] == "in_progress";
        if reopened {
            subagent["result"] = "".into();
        }
        if *subagent == before {
            return Ok(());
        }
        let mut subagent = subagent.clone();
        if reopened && started {
            subagent["run_started"] = true.into();
        }
        if before["status"] == "in_progress" && subagent["status"] != "in_progress" {
            self.settle_subagent_children(&id);
        }
        self.emit(json!({ "type": "item.updated", "item": subagent }))
            .await
    }

    fn settle_subagent_children(&mut self, parent: &str) {
        let mut settled = std::collections::HashSet::from([parent.to_owned()]);
        let mut parents = vec![parent.to_owned()];
        while let Some(parent) = parents.pop() {
            for (id, child) in &mut self.subagents {
                if text(child, "parent_id") == parent && settled.insert(id.clone()) {
                    if child["status"] == "in_progress" {
                        child["status"] = "stopped".into();
                    }
                    parents.push(id.clone());
                }
            }
        }
    }

    /// Activity of a subagent's own thread, shown as its steps. Its messages never become the
    /// conversation's reply, and its turn only settles the subagent.
    async fn subagent_activity(
        &mut self,
        method: &str,
        params: &Value,
        parent: &str,
    ) -> Result<()> {
        match method {
            "item/started" | "item/completed" => {
                let item = &params["item"];
                if item["type"] == "userMessage" {
                    return Ok(());
                }
                let mut item = item.clone();
                item["id"] = format!(
                    "{}:{}:{}",
                    text(params, "threadId"),
                    text(params, "turnId"),
                    text(&item, "id")
                )
                .into();
                if matches!(
                    text(&item, "type"),
                    "collabAgentToolCall" | "subAgentActivity"
                ) {
                    let kind = method.replace('/', ".");
                    return self.collaboration(item, &kind, Some(parent)).await;
                }
                let mut item = chat_item(item, self.planning);
                if item["type"] == "agent_message" {
                    item["type"] = "subagent_message".into();
                    // Its latest message is its report once its turn completes.
                    let subagent = self.subagents.get_mut(parent);
                    if let Some(subagent) = subagent.filter(|_| method == "item/completed") {
                        subagent["result"] = item["text"].clone();
                    }
                }
                item["parent_id"] = parent.into();
                let kind = method.replace('/', ".");
                self.emit(json!({ "type": kind, "item": item })).await
            }
            "item/agentMessage/delta" => {
                let id = format!(
                    "{}:{}:{}",
                    text(params, "threadId"),
                    text(params, "turnId"),
                    text(params, "itemId")
                );
                self.text_delta(&id, Some(parent), text(params, "delta"))
                    .await
            }
            "turn/plan/updated" => {
                let id = format!(
                    "{}:{}:plan",
                    text(params, "threadId"),
                    text(params, "turnId")
                );
                let mut plan = crate::agent_plan::codex(&id, params);
                plan["parent_id"] = parent.into();
                self.emit(json!({ "type": "item.updated", "item": plan }))
                    .await
            }
            "turn/started" | "turn/completed" => {
                let thread = text(params, "threadId");
                let turn = text(&params["turn"], "id");
                if turn.is_empty() {
                    return Ok(());
                }
                let lifecycle = self.child_turns.entry(thread.to_owned()).or_default();
                let first = lifecycle.seen.insert(turn.to_owned());
                let started = method == "turn/started";
                let status = if started {
                    if !first {
                        return Ok(());
                    }
                    lifecycle.active = Some(turn.to_owned());
                    "in_progress"
                } else {
                    let current = lifecycle.active.as_deref();
                    if current != Some(turn) && !(current.is_none() && first) {
                        return Ok(());
                    }
                    lifecycle.active = None;
                    match text(&params["turn"], "status") {
                        "completed" => "completed",
                        "interrupted" => "stopped",
                        _ => "failed",
                    }
                };
                self.update_subagent(thread, started, |subagent| {
                    subagent["status"] = status.into();
                })
                .await
            }
            _ => Ok(()),
        }
    }

    async fn message_delta(&mut self, params: &Value) -> Result<()> {
        self.text_delta(text(params, "itemId"), None, text(params, "delta"))
            .await
    }

    async fn text_delta(&mut self, id: &str, parent: Option<&str>, delta: &str) -> Result<()> {
        if delta.is_empty() {
            return Ok(());
        }
        if self
            .pending_text
            .as_ref()
            .is_some_and(|pending| pending.0 != id)
        {
            self.flush_text().await?;
        }
        let value = self.texts.entry(id.to_owned()).or_default();
        if value.len() + delta.len() > MAX_MESSAGE {
            if parent.is_some() {
                return Ok(());
            }
            return Err(Error::bad_gateway(
                "Conversation output exceeded the supported limit.",
            ));
        }
        value.append(delta);
        let ready = value.ready();
        self.pending_text = Some((id.to_owned(), parent.map(str::to_owned), Instant::now()));
        if ready {
            self.flush_text().await?;
        }
        Ok(())
    }

    async fn flush_text(&mut self) -> Result<()> {
        let Some((id, parent, _)) = self.pending_text.take() else {
            return Ok(());
        };
        let value = self.texts.get_mut(&id).unwrap().publish();
        let kind = if parent.is_some() {
            "subagent_message"
        } else {
            "agent_message"
        };
        let mut item = json!({
            "id": id,
            "type": kind,
            "text": value,
        });
        if let Some(parent) = parent {
            item["parent_id"] = parent.into();
        }
        self.send(json!({ "type": "item.updated", "item": item }))
            .await
    }

    fn text_flush_deadline(&self) -> Option<Instant> {
        self.pending_text
            .as_ref()
            .map(|pending| pending.2 + TEXT_IDLE_FLUSH)
    }

    async fn incoming(&mut self, incoming: Incoming) -> Result<()> {
        if self.session.handle_auth(&incoming).await? {
            return Ok(());
        }
        let params = incoming.params;
        if let Some(request_id) = incoming.id {
            if incoming.method == "item/tool/requestUserInput" {
                self.flush_text().await?;
                return self
                    .session
                    .rpc
                    .reject_with_message(request_id, crate::chats::questions::NATIVE_DENIED)
                    .await;
            }
            return self.session.rpc.reject(request_id).await;
        }
        let thread = text(&params, "threadId");
        let other_thread = params["threadId"].is_string()
            && !self.thread.is_empty()
            && params["threadId"] != self.thread.as_str();
        if other_thread {
            let Some(parent) = self.children.get(thread).cloned() else {
                return Ok(());
            };
            return self
                .subagent_activity(&incoming.method, &params, &parent)
                .await;
        }
        match incoming.method.as_str() {
            "turn/started" => {
                let turn = text(&params["turn"], "id");
                if !turn.is_empty() && self.started_turns.insert(turn.to_owned()) {
                    self.turn = turn.to_owned();
                    self.emit(json!({ "type": "turn.started" })).await?;
                }
            }
            "item/started" | "item/completed" => {
                if incoming.method == "item/completed" && params["item"]["type"] == "userMessage" {
                    self.turn_recorded |= self.turn_submitted;
                }
                if params["item"]["type"] == "contextCompaction" {
                    self.side_compaction(incoming.method == "item/started")
                        .await?;
                }
                let kind = incoming.method.replace('/', ".");
                self.item(params["item"].clone(), &kind).await?;
            }
            "item/agentMessage/delta" => self.message_delta(&params).await?,
            "thread/tokenUsage/updated" => self.token_usage(&params).await?,
            // Each update replaces the turn's whole plan.
            "turn/plan/updated" => {
                let id = format!("plan:{}", text(&params, "turnId"));
                let plan = crate::agent_plan::codex(&id, &params);
                self.emit(json!({ "type": "item.updated", "item": plan }))
                    .await?;
            }
            "error" if params["willRetry"] == true && params["turnId"] == self.turn.as_str() => {
                // Codex owns this retry. Report its progress without failing the turn.
                self.emit(json!({
                    "type": "error",
                    "error": params["error"],
                    "willRetry": true,
                }))
                .await?;
            }
            "turn/completed" => self.completed = Some(params["turn"].clone()),
            _ => {}
        }
        Ok(())
    }

    async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let rpc = self.session.rpc.clone();
        let request = rpc.request(method, params);
        tokio::pin!(request);
        loop {
            let flush_at = self.text_flush_deadline();
            tokio::select! {
                () = self.cancel.cancelled() => {
                    // Codex can persist the user item and notify chat.delivered
                    // before replying to turn/start. Finish only that already
                    // recorded request. A rejection or missing reply cannot
                    // authorize a pause. On acceptance wait() drains the queue.
                    if self.native && method == "turn/start" && self.turn_recorded {
                        return tokio::time::timeout(Duration::from_secs(1), &mut request)
                            .await
                            .map_err(|_| Error::conflict(STOPPED))?;
                    }
                    return Err(Error::conflict(STOPPED));
                }
                result = &mut request => return result,
                () = tokio::time::sleep_until(flush_at.unwrap_or_else(Instant::now)), if flush_at.is_some() => {
                    self.flush_text().await?;
                }
                incoming = self.session.incoming.recv() => {
                    let Some(incoming) = incoming else {
                        return Err(self.session.rpc.failure().await);
                    };
                    self.incoming(incoming).await?;
                }
            }
        }
    }

    /// The reasoning effort to run with. A resumed thread can retain the previous model's
    /// effort, so the new model's default is resolved explicitly instead of inherited.
    async fn effort(&mut self, plan: &Value) -> String {
        let effort = text(plan, "reasoning");
        if !effort.is_empty() {
            return effort.to_owned();
        }
        let Ok(models) = crate::models::discover(self.session).await else {
            return String::new();
        };
        let chosen = models
            .as_array()
            .into_iter()
            .flatten()
            .find(|m| match model(plan) {
                Some(model) => m["model"] == *model,
                None => m["isDefault"] == true,
            });
        chosen.map_or_else(String::new, |m| {
            text(m, "defaultReasoningEffort").to_owned()
        })
    }

    async fn open_thread(&mut self, plan: &Value, effort: &str, resume: bool) -> Result<Value> {
        let sandbox = if plan["sandbox"] == "yolo" {
            "danger-full-access"
        } else {
            text(plan, "sandbox")
        };
        let empty = Map::new();
        let params = ThreadParams {
            cwd: &plan["cwd"],
            approval_policy: "never",
            sandbox,
            developer_instructions: &plan["instructions"],
            config: ThreadConfig {
                overrides: plan["codexConfig"].as_object().unwrap_or(&empty),
                request_user_input: false,
                sandbox_workspace_write: WorkspaceWrite {
                    network_access: true,
                    writable_roots: &plan["writableRoots"],
                },
                model_reasoning_effort: (!effort.is_empty()).then_some(effort),
                multi_agent: (plan["planning"] == true).then_some(false),
            },
            model: model(plan),
            thread_id: resume.then(|| &plan["sessionId"]),
            exclude_turns: resume.then_some(true),
        };
        let method = if resume {
            "thread/resume"
        } else {
            "thread/start"
        };
        let result = self.request(method, serde_json::to_value(params)?).await?;
        self.thread = text(&result["thread"], "id").to_owned();
        self.thread_model = text(&result, "model").to_owned();
        if plan["reconcileNativeInput"] == true && plan["sessionId"] != self.thread {
            return Err(uncertain_input());
        }
        if self.thread.is_empty() {
            return Err(Error::bad_gateway(
                "Codex returned an invalid conversation.",
            ));
        }
        self.emit(json!({ "type": "chat.question.closed" })).await?;
        self.emit(json!({ "type": "thread.started", "thread_id": self.thread }))
            .await?;
        Ok(result)
    }

    /// Every turn of a paginated thread, newest first, without its items.
    async fn list_turns(
        &mut self,
        revision: &Value,
        reconcile: bool,
    ) -> Result<(Vec<Value>, bool)> {
        let mut unchanged = revision.is_string();
        let mut turns = Vec::new();
        let mut cursor = Value::Null;
        let mut cursors = Cursors::new(1000);
        loop {
            let mut params = json!({
                "threadId": self.thread,
                "limit": 100,
                "itemsView": "notLoaded",
                "sortDirection": "desc",
            });
            if !cursor.is_null() {
                params["cursor"] = cursor;
            }
            let page = self.request("thread/turns/list", params).await?;
            if reconcile && page.get("nextCursor").is_none() {
                return Err(uncertain_input());
            }
            unchanged &= page["itemsRevision"] == *revision;
            let data = page["data"].as_array().cloned().ok_or_else(|| {
                Error::bad_gateway("Codex returned invalid conversation history.")
            })?;
            turns.extend(data);
            cursor = page["nextCursor"].clone();
            if cursor.is_null() {
                return Ok((turns, unchanged));
            }
            if cursor.as_str().is_none_or(str::is_empty) || !cursors.fresh(&cursor) {
                return Err(Error::bad_gateway(
                    "Codex returned invalid conversation pagination.",
                ));
            }
        }
    }

    // Read item pages, not full turns: one turn can contain megabytes of command
    // output. Summary view omits steered user messages, whose client IDs are necessary to
    // avoid delivering them twice after restart. One item per request made every resume
    // wait for thousands of guest round trips before the turn could start.
    async fn load_items(&mut self, turns: &mut Vec<Value>, revision: Option<&Value>) -> Result<()> {
        let mut indices: HashMap<String, usize> = turns
            .iter()
            .enumerate()
            .map(|(index, turn)| (text(turn, "id").to_owned(), index))
            .collect();
        let mut cursor = Value::Null;
        let mut cursors = Cursors::new(100_000);
        let mut previous_item_turn = None;
        loop {
            let params = json!({
                "threadId": self.thread,
                "limit": HISTORY_ITEM_PAGE,
                "sortDirection": "asc",
                "cursor": cursor,
            });
            let page = self.request("thread/items/list", params).await?;
            // Require explicit end-of-scan. An omitted cursor or a conflicting
            // optional revision cannot establish that the input was absent.
            if let Some(expected) = revision
                && (page.get("nextCursor").is_none()
                    || page
                        .get("itemsRevision")
                        .is_some_and(|value| value != expected))
            {
                return Err(uncertain_input());
            }
            let entries = page["data"]
                .as_array()
                .ok_or_else(|| Error::bad_gateway("Codex returned invalid conversation items."))?;
            for entry in entries {
                let turn_id = entry["turnId"]
                    .as_str()
                    .filter(|id| !id.is_empty())
                    .ok_or_else(|| {
                        Error::bad_gateway("Codex returned an invalid conversation turn.")
                    })?;
                let index = if let Some(index) = indices.get(turn_id) {
                    *index
                } else {
                    // After interruption, persisted items can outlive their turn metadata.
                    // Recover receipts without assuming completion. Items arrive oldest
                    // first; turns are stored newest first.
                    let index = previous_item_turn.unwrap_or(turns.len());
                    for position in indices.values_mut() {
                        if *position >= index {
                            *position += 1;
                        }
                    }
                    let recovered = json!({
                        "id": turn_id,
                        "status": "interrupted",
                        "items": [],
                    });
                    turns.insert(index, recovered);
                    indices.insert(turn_id.to_owned(), index);
                    index
                };
                previous_item_turn = Some(index);

                let item = &entry["item"];
                if revision.is_some()
                    && (text(item, "type").is_empty()
                        || (item["type"] != "userMessage" && !item["clientId"].is_null()))
                {
                    return Err(uncertain_input());
                }
                keep_item(&mut turns[index], item)?;
            }
            cursor = page["nextCursor"].clone();
            if cursor.is_null() {
                return Ok(());
            }
            if cursor.as_str().is_none_or(str::is_empty) || !cursors.fresh(&cursor) {
                return Err(Error::bad_gateway(
                    "Codex returned invalid conversation item pagination.",
                ));
            }
        }
    }

    /// The turns of the thread, with the items needed to settle the request.
    async fn history(
        &mut self,
        result: &Value,
        plan: &Value,
        resume: bool,
    ) -> Result<(Vec<Value>, bool)> {
        let turns = result["thread"]["turns"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let paginated = result["thread"]["historyMode"] == "paginated";
        let track = paginated
            && plan["runId"].is_string()
            && plan["execution"]["recovery"] == false
            && plan["codexRequireSavedInput"] != true;

        if track
            && !resume
            && result["thread"]["turns"]
                .as_array()
                .is_some_and(Vec::is_empty)
        {
            self.receipt_turns = Some(Vec::new());
        }

        if resume && paginated {
            let reconcile = plan["reconcileNativeInput"] == true;
            let (mut turns, unchanged) =
                self.list_turns(&result["itemsRevision"], reconcile).await?;
            if track && unchanged && self.restore_receipts(plan, result, &turns)? {
                return Ok((Vec::new(), true));
            }

            if reconcile {
                let mut ids = HashSet::new();
                if !unchanged
                    || text(result, "itemsRevision").is_empty()
                    || turns.iter().any(|turn| {
                        let id = text(turn, "id");
                        id.is_empty()
                            || !ids.insert(id)
                            || !turn["items"].as_array().is_some_and(Vec::is_empty)
                            || !matches!(
                                text(turn, "status"),
                                "completed" | "interrupted" | "failed" | "inProgress"
                            )
                    })
                {
                    return Err(uncertain_input());
                }
            }

            self.load_items(&mut turns, reconcile.then_some(&result["itemsRevision"]))
                .await?;
            if reconcile {
                // Item pages have no revision of their own. Bracket the full
                // scan with persisted revision reads on the same thread.
                let header = self
                    .request("thread/turns/list", receipts::latest(&self.thread))
                    .await?;
                if header["itemsRevision"] != result["itemsRevision"] {
                    return Err(uncertain_input());
                }
                verify_dispatched_input(plan, &turns)?;
            }
            if track
                && unchanged
                && plan["codexReceipts"].is_null()
                && plan["sessionId"] == self.thread
            {
                self.seed_receipts(&result["itemsRevision"], &turns).await;
            }
            return Ok((turns, true));
        }
        if resume && turns.is_empty() {
            return Err(Error::bad_gateway(
                "Update Codex to resume conversations with paginated history.",
            ));
        }
        Ok((turns, paginated))
    }

    async fn execute(&mut self, plan: &Value, sandbox_probe: Option<Command>) -> Result<()> {
        self.planning = plan["planning"] == true;
        let effort = self.effort(plan).await;
        let resume = plan["sessionId"].is_string();
        let require_saved_input = plan["codexRequireSavedInput"] == true;
        if require_saved_input && !resume {
            return Err(Error::conflict("The paused Codex session is unavailable."));
        }
        if compacting(plan) && !resume {
            return Err(Error::conflict(
                "This conversation has no saved Codex session to compact.",
            ));
        }
        let reconcile = plan["reconcileNativeInput"] == true;
        if reconcile
            && (!resume
                || compacting(plan)
                || !self.native
                || plan["execution"]["recovery"] != true)
        {
            return Err(uncertain_input());
        }
        let result = self.open_thread(plan, &effort, resume).await?;
        if reconcile && result["thread"]["historyMode"] != "paginated" {
            return Err(uncertain_input());
        }
        if compacting(plan) {
            return self.compact(plan).await;
        }

        let (turns, paginated) = self.history(&result, plan, resume).await?;
        let mut chronological: Vec<_> = turns.iter().collect();
        if paginated {
            chronological.reverse();
        }
        // Open native steering only when this replacement accepts the input.
        // Old history proves prior delivery but cannot establish admission.
        let message_id = &plan["execution"]["messageId"];
        let native_recovery = plan["backend"] == "native" && plan["execution"]["recovery"] == true;
        for turn in chronological {
            for item in turn["items"].as_array().into_iter().flatten() {
                if item["type"] == "userMessage"
                    && let Some(id) = item["clientId"].as_str()
                {
                    if native_recovery && message_id == id {
                        if !id.starts_with(OPERATIONAL_ID) {
                            self.proposal_request = Some(id.to_owned());
                        }
                    } else {
                        self.acknowledge(id).await?;
                    }
                }
            }
        }
        let accepted = turns.iter().rev().find(|t| {
            t["items"].as_array().is_some_and(|items| {
                items
                    .iter()
                    .any(|i| i["type"] == "userMessage" && i["clientId"] == *message_id)
            })
        });
        if require_saved_input && accepted.is_none() {
            return Err(Error::conflict(
                "The saved Codex session does not confirm the paused input. Check its partial output and send a new message to continue.",
            ));
        }
        let previous = if accepted.is_some() && plan["execution"]["recovery"] == true {
            if paginated {
                turns.first()
            } else {
                turns.last()
            }
        } else {
            accepted
        };
        if let Some(previous) = previous {
            if !native_recovery || previous["status"] == "completed" {
                self.acknowledge(text(&plan["execution"], "messageId"))
                    .await?;
            }
            if previous["status"] == "completed" {
                // Native history can place the initial request block after its first
                // output. Subsequent user blocks change only the items that follow them.
                self.proposal_request =
                    if reconcile && accepted.is_some_and(|turn| turn["id"] != previous["id"]) {
                        // A completed synthetic turn can begin with a plan. Its
                        // owner is the last real input before this turn. Replay
                        // any subsequent steering in native item order below.
                        turns
                            .iter()
                            .skip(1)
                            .flat_map(|turn| turn["items"].as_array().into_iter().flatten().rev())
                            .filter(|item| item["type"] == "userMessage")
                            .filter_map(|item| item["clientId"].as_str())
                            .find(|id| !id.starts_with(OPERATIONAL_ID))
                            .map(str::to_owned)
                    } else {
                        previous["items"]
                            .as_array()
                            .into_iter()
                            .flatten()
                            .filter(|item| item["type"] == "userMessage")
                            .filter_map(|item| item["clientId"].as_str())
                            .find(|id| !id.starts_with(OPERATIONAL_ID))
                            .map(str::to_owned)
                    };
                for item in previous["items"].as_array().into_iter().flatten() {
                    self.item(item.clone(), "item.completed").await?;
                }
                return self.finish(plan).await;
            }
        }
        // Replaying a completed turn above never needs a shell.
        if let Some(probe) = sandbox_probe {
            check_native_sandbox(probe).await?;
        }
        self.start_turn(plan, &effort, previous.is_some()).await?;
        self.wait(plan).await
    }

    /// Codex's preset for a plan turn, or its default preset for the turn after one:
    /// a thread keeps its collaboration mode for later turns. `None` when this Codex
    /// lists no such preset or the model is unknown; the turn's sandbox applies anyway.
    async fn collaboration_mode(&mut self, plan: &Value, effort: &str) -> Option<Value> {
        let kind = if plan["planning"] == true {
            "plan"
        } else if plan["afterPlan"] == true {
            "default"
        } else {
            return None;
        };
        let presets = self
            .request("collaborationMode/list", json!({}))
            .await
            .ok()?;
        let preset = presets["data"]
            .as_array()?
            .iter()
            .find(|preset| preset["mode"] == kind)?
            .clone();
        // Preserve a selected or thread-reported model. If Codex does not report the
        // configured thread model, omit the preset model so it cannot replace that config.
        let model = model(plan)
            .cloned()
            .or_else(|| (!self.thread_model.is_empty()).then(|| self.thread_model.clone().into()));
        let effort = if effort.is_empty() {
            preset["reasoning_effort"].clone()
        } else {
            effort.into()
        };
        let mut settings = json!({
            "reasoning_effort": effort,
            "developer_instructions": null,
        });
        if let Some(model) = model {
            settings["model"] = model;
        }
        Some(json!({ "mode": kind, "settings": settings }))
    }

    async fn start_turn(&mut self, plan: &Value, effort: &str, continuing: bool) -> Result<()> {
        // A turn can complete before the first steering tick. Reject an oversized
        // inbox before submitting any input, independently of provider timing.
        crate::chat_inbox::read(inbox(plan), crate::chat_inbox::ADAPTER_LIMIT).await?;

        let from_history = continuing && plan["reconcileNativeInput"] == true;
        let message = if from_history {
            plan["nativeHistoryPrompt"]
                .as_str()
                .filter(|prompt| !prompt.is_empty())
                .ok_or_else(uncertain_input)?
                .to_owned()
        } else if continuing {
            let mut pending = text(&plan["execution"], "text").to_owned();
            if plan["planning"] == true {
                pending = format!("{}\n\n{pending}", crate::chats::PLAN_TURN);
            }
            format!(
                "Continue the interrupted conversation from its last completed step. Preserve completed work and verify external effects before repeating any action. The pending user request is:\n{pending}"
            )
        } else {
            crate::chats::execution_text(plan)
        };
        let attachments = if from_history {
            &Value::Null
        } else {
            &plan["execution"]["attachments"]
        };
        let input = crate::attachments::input(&message, attachments, inbox(plan));
        let collaboration_mode = self.collaboration_mode(plan, effort).await;
        let (service_tier, speed_notice) = self.service_tier(plan).await?;
        // An anonymous synthetic user item would make absence ambiguous
        // for every later dispatch on this thread. Never acknowledge it as
        // a person or let it take ownership of an implementation proposal.
        let resume_id = from_history.then(|| {
            Value::String(format!(
                "{OPERATIONAL_ID}resume:{}:{}",
                text(&plan["execution"], "messageId"),
                crate::config::id()
            ))
        });
        let params = TurnParams {
            thread_id: &self.thread,
            input,
            effort: (!effort.is_empty()).then_some(effort),
            client_user_message_id: resume_id
                .as_ref()
                .or_else(|| (!continuing).then(|| &plan["execution"]["messageId"])),
            model: model(plan),
            sandbox_policy: (plan["planning"] == true || plan["afterPlan"] == true)
                .then(|| sandbox_policy(plan)),
            collaboration_mode,
            service_tier: Some(service_tier.as_str()).filter(|tier| !tier.is_empty()),
        };
        let params = serde_json::to_value(params)?;
        // Before the turn's own items, which Codex may send before accepting it. Side
        // questions are read from the inbox only once it is accepted.
        self.offer_side_questions().await?;
        self.turn_submitted = true;
        self.starting_items = self.planning.then(StartingItems::default);
        let started = self.request("turn/start", params).await?;
        self.turn = text(&started["turn"], "id").to_owned();
        let starting = self.starting_items.take();
        // Admission of a continuation is not another user request. A
        // clarification later in the saved history still owns the proposal.
        let prior_request = self.proposal_request.clone();
        self.acknowledge(text(&plan["execution"], "messageId"))
            .await?;
        // A replayed user item may have acknowledged the same message before
        // turn/start. Only its successful reply identifies a new trial attempt.
        if plan["comparison"] == true {
            self.emit(json!({
                "type": "comparison.accepted",
                "messageId": plan["execution"]["messageId"],
            }))
            .await?;
        }
        if continuing && plan["backend"] == "native" && prior_request.is_some() {
            self.proposal_request = prior_request;
        }
        // The durable initial request must precede proposals that the server sent
        // before its acceptance reply. Rejected starts never flush these items.
        if let Some(starting) = starting {
            for (item, kind) in starting.items {
                self.item(item, &kind).await?;
            }
        }
        // Only an attempt Codex accepted says how it asks for the speed, after its message.
        if let Some(notice) = speed_notice {
            self.emit(notice).await?;
        }
        Ok(())
    }

    /// Codex answers side questions with `thread/sample`: one response sampled from a copy of
    /// the running turn's context. A tool call it attempts there never runs, and the copy
    /// never joins the thread's history (ADR-0093).
    async fn offer_side_questions(&mut self) -> Result<()> {
        let release = self.session.release.clone();
        self.side_available = crate::chats::side_questions::qualified(
            &release,
            crate::chats::side_questions::CODEX_MINIMUM,
        );
        if self.side_available {
            self.emit(json!({ "type": "chat.side.available" })).await
        } else {
            // Says why, instead of leaving the reply "still starting".
            self.emit(json!({ "type": "chat.side.unavailable", "release": release }))
                .await
        }
    }

    /// Like Claude Code's, side questions wait while Codex compacts the turn's context, whose
    /// copy a sample would take; withdrawals still apply.
    async fn side_compaction(&mut self, compacting: bool) -> Result<()> {
        if !self.side_available || self.side_compacting == compacting {
            return Ok(());
        }
        self.side_compacting = compacting;
        self.emit(json!({ "type": "chat.side.compacting", "compacting": compacting }))
            .await
    }

    async fn ask_side(&mut self, side: &Value) -> Result<()> {
        let question = text(side, "id").to_owned();
        let rpc = self.session.rpc.clone();
        let request = rpc.next_id();
        let params = json!({
            "threadId": self.thread,
            "expectedTurnId": self.turn,
            "allowInProgressTurn": true,
            "prompt": format!("{SIDE_PROMPT}\n\n{}", text(side, "text")),
        });
        self.sides.insert(question.clone(), request);
        self.samples.push(Box::pin(async move {
            let result = rpc
                .request_as(request, "thread/sample", params, SIDE_TIMEOUT)
                .await;
            (question, result)
        }));
        // Send the request now, so that a withdrawal or the turn's end normally follows it.
        while let Some(Some((question, result))) = self.samples.next().now_or_never() {
            self.side_settled(question, result).await?;
        }
        Ok(())
    }

    /// Withdraws a side question silently. Its sample settles as cancelled.
    async fn withdraw_side(&mut self, question: &str) -> Result<()> {
        if let Some(request) = self.sides.remove(question) {
            self.cancel_sample(request).await?;
        }
        Ok(())
    }

    async fn cancel_sample(&mut self, request: u64) -> Result<()> {
        let cancelled = self
            .request("thread/sample/cancel", json!({ "requestId": request }))
            .await;
        // A sample that already finished has nothing left to cancel.
        match cancelled {
            Err(error) if error.status == 409 => Err(error),
            _ => Ok(()),
        }
    }

    /// Codex's reply to a side question. It reports no text when the model attempted a
    /// tool, which never ran.
    async fn side_settled(&mut self, question: String, result: Result<Value>) -> Result<()> {
        // A withdrawn or expired question already settled.
        let Some(request) = self.sides.remove(&question) else {
            return Ok(());
        };
        let response = match result {
            Ok(response) => response,
            // Codex would otherwise keep sampling a question nobody waits for.
            Err(error) if error.status == 504 => {
                if !self.closing_sides {
                    self.cancel_sample(request).await?;
                }
                return self
                    .side_failed(
                        &question,
                        "Codex did not answer this side question in time.",
                    )
                    .await;
            }
            // Cut short by the turn's end, or by its withdrawal then.
            Err(_) if self.closing_sides => {
                return self
                    .side_failed(&question, crate::chats::side_questions::EXPIRED)
                    .await;
            }
            Err(_) => {
                return self
                    .side_failed(&question, "Codex could not answer this side question.")
                    .await;
            }
        };
        let answer = text(&response, "text");
        if answer.trim().is_empty() {
            return self.side_failed(&question, SIDE_EMPTY).await;
        }
        self.emit(side_questions::answered_event(&question, answer))
            .await
    }

    async fn side_failed(&mut self, question: &str, error: &str) -> Result<()> {
        self.emit(side_questions::failed_event(question, error))
            .await
    }

    /// Stops taking side questions once the turn ends, after recording answers that
    /// already arrived, and withdraws the rest: they never delay the reply, and can be
    /// asked again during the next one.
    async fn close_sides(&mut self) -> Result<()> {
        if !self.side_available {
            return Ok(());
        }
        self.side_available = false;
        self.closing_sides = true;
        // Codex's replies precede the turn's completion on its output, so one that arrived
        // first settles while the reply still takes answers. Reading it can still wait on
        // the transport's lock, so the remaining samples get a short grace period.
        let deadline = Instant::now() + SIDE_DRAIN;
        while !self.samples.is_empty() {
            let Ok(Some((question, result))) =
                tokio::time::timeout_at(deadline, self.samples.next()).await
            else {
                break;
            };
            self.side_settled(question, result).await?;
        }
        self.emit(json!({ "type": "chat.side.closed" })).await?;
        // Codex would finish them otherwise. Withdrawals go out together and never fail
        // or long delay the completed turn, even if the reply stops meanwhile.
        let open = std::mem::take(&mut self.sides);
        let rpc = self.session.rpc.clone();
        let withdrawals = open
            .values()
            .map(|request| rpc.request("thread/sample/cancel", json!({ "requestId": request })));
        let _ = tokio::time::timeout(SIDE_WITHDRAWAL, futures_util::future::join_all(withdrawals))
            .await;
        for question in open.keys() {
            self.side_failed(question, crate::chats::side_questions::EXPIRED)
                .await?;
        }
        self.samples.clear();
        Ok(())
    }

    /// The tier sent with the turn, and the speed notice to record once Codex accepts it. Codex
    /// silently runs Standard for a tier its own catalog lacks, so a faster tier is checked against
    /// this process's model list first, and against the account's recent cached catalog. Codex
    /// silently answers both with its built-in list, which offers Fast, when it cannot fetch the
    /// account's: a list naming the model without the tier is the account's, and decides Standard;
    /// a list naming the tier is only a request, which the account's plan may still not run.
    async fn service_tier(&mut self, plan: &Value) -> Result<(String, Option<Value>)> {
        let tier = text(plan, "serviceTier").to_owned();
        if tier.is_empty() || tier == crate::models::CODEX_STANDARD_TIER {
            return Ok((tier, None));
        }

        // Without a chosen model, Codex runs the thread's, which its configuration may set
        // rather than the catalog's default.
        let model = match text(plan, "model") {
            "" => self.thread_model.clone(),
            model => model.to_owned(),
        };
        let check = if model.is_empty() {
            // No model is known for the turn, so its catalog row cannot be found.
            crate::models::TierCheck::Unconfirmed
        } else {
            tokio::select! {
                () = self.cancel.cancelled() => return Err(Error::conflict(STOPPED)),
                check = crate::models::check_tier(self.session, &model, &tier) => check,
            }
        };
        let account = plan["accountTiers"][&model]
            .as_array()
            .map(|tiers| tiers.iter().any(|listed| listed == tier.as_str()));
        let check = match (check, account) {
            (_, Some(false)) => crate::models::TierCheck::Lacking,
            (crate::models::TierCheck::Offered, None) => crate::models::TierCheck::Unconfirmed,
            (check, _) => check,
        };
        let speed = match check {
            crate::models::TierCheck::Offered => json!({
                "requested": tier,
                "confirmed": true,
            }),
            crate::models::TierCheck::Lacking => json!({
                "requested": tier,
                "applied": crate::models::STANDARD_SPEED,
            }),
            crate::models::TierCheck::Unconfirmed => json!({
                "requested": tier,
                "unconfirmed": true,
            }),
        };
        let notice = json!({
            "type": "turn.speed",
            "messageId": plan["execution"]["messageId"],
            "speed": speed,
        });
        let sent = if check == crate::models::TierCheck::Lacking {
            crate::models::CODEX_STANDARD_TIER.to_owned()
        } else {
            tier
        };
        Ok((sent, Some(notice)))
    }

    /// Compacts the resumed thread. Codex replaces any running turn with its compaction
    /// turn, so Cairn only starts one while the conversation is idle. A restarted attempt
    /// compacts again: compaction has no external effects and keeps the thread usable.
    async fn compact(&mut self, plan: &Value) -> Result<()> {
        self.request(
            "thread/compact/start",
            json!({
                "threadId": self.thread,
            }),
        )
        .await?;
        self.wait(plan).await
    }

    /// Steers the turn with the user's new messages until it completes.
    async fn wait(&mut self, plan: &Value) -> Result<()> {
        let mut publication = crate::chat_inbox::Publication::new(inbox(plan));
        let mut interval = tokio::time::interval(Duration::from_millis(250));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        while self.completed.is_none() {
            let flush_at = self.text_flush_deadline();
            tokio::select! {
                () = self.cancel.cancelled() => {
                    // A queued terminal notification wins over interruption.
                    // Never certify a closed or still backlogged RPC stream.
                    // Include notifications arriving while we process the
                    // first batch, bounded by one full channel of work.
                    for _ in 0..self.session.incoming.max_capacity() {
                        let Ok(incoming) = self.session.incoming.try_recv() else { break };
                        self.incoming(incoming).await?;
                        if self.completed.is_some() {
                            break;
                        }
                    }
                    if self.completed.is_some() {
                        break;
                    }
                    if self.session.incoming.is_closed() || !self.session.incoming.is_empty()
                        || self.session.rpc.is_closed()
                    {
                        return Err(Error::conflict(STOPPED));
                    }
                    return Err(crate::coding_agent::stopped(409, STOPPED));
                }
                () = tokio::time::sleep_until(flush_at.unwrap_or_else(Instant::now)), if flush_at.is_some() => {
                    self.flush_text().await?;
                }
                incoming = self.session.incoming.recv() => {
                    let Some(incoming) = incoming else {
                        return Err(self.session.rpc.failure().await);
                    };
                    self.incoming(incoming).await?;
                }
                Some((question, result)) = self.samples.next(), if !self.samples.is_empty() => {
                    self.side_settled(question, result).await?;
                }
                () = publication.changed(&self.cancel) => self.steer(plan).await?,
                _ = interval.tick() => self.steer(plan).await?,
            }
        }
        self.close_sides().await?;
        let turn = self.completed.take().unwrap();
        if turn["status"] != "completed" {
            // Keep the provider's error codes: they decide retries and account switches.
            let mut error = turn
                .get("error")
                .filter(|error| error.is_object())
                .cloned()
                .unwrap_or_else(|| json!({}));
            if text(&error, "message").is_empty() {
                error["message"] = "Conversation interrupted.".into();
            }
            self.emit(json!({ "type": "turn.failed", "error": error }))
                .await?;
            return Err(Error::conflict(text(&error, "message")));
        }
        if compacting(plan) && !self.compacted {
            let message = "Codex finished without reporting a context compaction.";
            self.emit(json!({ "type": "turn.failed", "error": { "message": message } }))
                .await?;
            return Err(Error::bad_gateway(message));
        }
        if turn["id"] == self.turn
            && let Some(mut turns) = self.receipt_turns.take()
        {
            turns.push(self.turn.clone());
            self.offer_receipts(&turns).await?;
        }
        self.finish(plan).await
    }

    async fn steer(&mut self, plan: &Value) -> Result<()> {
        // Messages sent meanwhile stay queued for the next turn.
        if compacting(plan) {
            return Ok(());
        }
        for message in crate::chat_inbox::poll(inbox(plan)).await? {
            let id = text(&message, "id");
            let kind = MessageKind::of(&message);
            if matches!(
                kind,
                MessageKind::SideQuestion(_) | MessageKind::SideWithdrawal(_)
            ) {
                // A release that did not announce side questions leaves them unread, and
                // never mistakes one for steering. Until Codex records the turn's request,
                // a sample would not see it: they wait in the inbox, as during compaction.
                let asking = matches!(kind, MessageKind::SideQuestion(_));
                if self.completed.is_some()
                    || !self.side_available
                    || !self.turn_recorded
                    || (asking && self.side_compacting)
                    || !self.attempted.insert(id.to_owned())
                {
                    continue;
                }
                match kind {
                    MessageKind::SideQuestion(side) => self.ask_side(side).await?,
                    MessageKind::SideWithdrawal(question) => self.withdraw_side(question).await?,
                    MessageKind::QuestionWithdrawal | MessageKind::Input => {}
                }
                continue;
            }
            let client_id = if message["operationalNotice"] == true {
                format!("{OPERATIONAL_ID}disk:{id}")
            } else {
                id.to_owned()
            };
            if self.completed.is_some()
                || !crate::chat_inbox::joins_turn(&message, plan)
                || self.seen.contains(&client_id)
                || !self.attempted.insert(id.to_owned())
            {
                continue;
            }
            if matches!(kind, MessageKind::QuestionWithdrawal) {
                continue;
            }
            let input = crate::attachments::input(
                text(&message, "text"),
                &message["attachments"],
                inbox(plan),
            );
            let params = json!({
                "threadId": self.thread,
                "expectedTurnId": self.turn,
                "clientUserMessageId": client_id,
                "input": input,
            });
            if self.request("turn/steer", params).await.is_err() {
                // A failed reply cannot prove that the steer was never persisted.
                self.receipt_turns = None;
                break;
            }
            self.acknowledge(&client_id).await?;
        }
        Ok(())
    }

    async fn finish(&mut self, plan: &Value) -> Result<()> {
        atomic_write(
            Path::new(text(plan, "output")),
            self.last_message.as_bytes(),
        )
        .await?;
        let mut completed = json!({ "type": "turn.completed" });
        if plan["comparison"] == true
            && let Some(tokens) = self.thread_tokens
        {
            completed["usage"] = json!({ "threadTokens": tokens });
        }
        self.emit(completed).await
    }
}

fn uncertain_input() -> Error {
    Error::conflict(crate::worker::checkpoint::NativeResume::UNCERTAIN_MESSAGE)
}

/// Absence is evidence only in a readable saved conversation with identified
/// user inputs. An earlier acknowledgement must never become permission to send.
fn verify_dispatched_input(plan: &Value, turns: &[Value]) -> Result<()> {
    let message = text(&plan["execution"], "messageId");
    let resume_prefix = format!("{OPERATIONAL_ID}resume:{message}:");
    let mut matched = false;
    let mut identified = false;
    let mut ambiguous = false;
    for turn in turns.iter().rev() {
        let items = turn["items"].as_array().ok_or_else(uncertain_input)?;
        let mut continuation = false;
        ambiguous |= !items.iter().any(|item| item["type"] == "userMessage");
        let later = matched;
        for item in items.iter().filter(|item| item["type"] == "userMessage") {
            let id = text(item, "clientId");
            if id.is_empty() {
                ambiguous = true;
            } else if id == message {
                if matched {
                    return Err(uncertain_input());
                }
                matched = true;
            } else if id.starts_with(&resume_prefix) {
                if !later {
                    return Err(uncertain_input());
                }
                continuation = true;
            } else if !id.starts_with(OPERATIONAL_ID) {
                identified = true;
            }
        }
        // Only our own follow-on turns can provide a newer completion
        // for this input. Steering within a turn retains its precedence.
        if later && !continuation {
            return Err(uncertain_input());
        }
    }
    if message.is_empty()
        || (!matched
            && (!identified
                || ambiguous
                || plan["requireNativeInput"] == true
                || plan["codexRequireSavedInput"] == true))
    {
        return Err(uncertain_input());
    }
    Ok(())
}

/// Keeps what settling a turn needs from one of its items.
fn keep_item(turn: &mut Value, item: &Value) -> Result<()> {
    let items = turn["items"]
        .as_array_mut()
        .ok_or_else(|| Error::bad_gateway("Codex returned invalid conversation history."))?;
    match text(item, "type") {
        "userMessage" => {
            items.push(json!({ "type": "userMessage", "clientId": item["clientId"] }));
        }
        // Only the final answer is needed to settle a completed turn: its latest message
        // and, for a plan turn, its proposed plan, which may be the only answer. Its tools
        // are already in our durable event log.
        kind @ ("agentMessage" | "plan") => {
            items.retain(|item| item["type"] != kind);
            items.push(item.clone());
        }
        _ => {}
    }
    Ok(())
}

/// Exercise the installed Codex launcher in the actual native environment. It
/// can use a bundled bwrap, and a system bwrap on PATH may still be unusable.
fn native_sandbox_probe(config: &Config, home: &Path, plan: &Value) -> Option<Command> {
    let sandbox = text(plan, "sandbox");
    if plan["backend"] != "native"
        || !matches!(sandbox, "workspace-write" | "read-only")
        || compacting(plan)
    {
        return None;
    }

    let args = [
        "-c".into(),
        format!("sandbox_mode=\"{sandbox}\""),
        "sandbox".into(),
        "--".into(),
        "/bin/true".into(),
    ];
    Some(command(
        &config.codex_bin,
        &args,
        &codex_environment(config, home),
        Some(Path::new(text(plan, "cwd"))),
    ))
}

async fn check_native_sandbox(probe: Command) -> Result<()> {
    let output = bounded_output(probe, Duration::from_secs(10), 8192).await?;
    if !output.success {
        if crate::run_output::reports_disk_error(&output.stderr, true, true) {
            return Err(crate::rpc::native_disk_error());
        }

        return Err(Error::unavailable(
            "Codex could not run a sandboxed command on this native node. Check that bubblewrap (bwrap) is available and usable. The turn was not started.",
        ));
    }
    Ok(())
}

pub async fn run(
    config: &Config,
    home: &Path,
    plan: Value,
    events: mpsc::Sender<Value>,
    cancel: CancellationToken,
) -> Result<()> {
    // Fail before creating a new thread. On resume, first allow recovery
    // of a saved reply without submitting another turn.
    let mut sandbox_probe = native_sandbox_probe(config, home, &plan);
    if !plan["sessionId"].is_string()
        && let Some(probe) = sandbox_probe.take()
    {
        crate::performance::startup::phase("sandbox_check");
        check_native_sandbox(probe).await?;
    }

    crate::performance::startup::phase("engine_start");
    let mut args = plan["args"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect::<Vec<_>>();
    args.extend(crate::coding_agent_configuration::codex_arguments(&plan)?);
    let mut session =
        match Session::codex(config, home, &args, Some(Path::new(text(&plan, "cwd")))).await {
            Ok(session) => session,
            Err(error) => {
                if let Some(failure) = crate::run_retry::startup_failure(&error) {
                    let _ = events.send(failure).await;
                }
                return Err(error);
            }
        };
    let result = run_session(
        &mut session,
        home,
        plan,
        events,
        cancel,
        false,
        sandbox_probe,
    )
    .await;
    crate::performance::wait("codex_shutdown", session.close()).await;
    result
}

/// A resident owns the native process; one attempt borrows it until every
/// thread access and account lease has been released. Errors retire the process.
async fn run_session(
    session: &mut Session,
    home: &Path,
    plan: Value,
    events: mpsc::Sender<Value>,
    cancel: CancellationToken,
    reusable: bool,
    sandbox_probe: Option<Command>,
) -> Result<()> {
    crate::performance::startup::phase("account_login");
    let mut auth = crate::accounts::codex::Client::new(home);
    if home.join("cairn-managed-auth").exists() && auth.is_none() {
        return Err(Error::unavailable(
            "Account authentication service is unavailable.",
        ));
    }
    if let Some(auth) = &mut auth
        && let Err(error) = auth.login(session).await
    {
        let error = session.classify_native_disk_failure(error, &cancel).await;
        if let Some(failure) = crate::run_retry::startup_failure(&error) {
            let _ = events.send(failure).await;
        }
        return Err(error);
    }
    session.auth = auth;
    let mut chat = Chat {
        session,
        events,
        cancel,
        native: plan["backend"] == "native",
        thread: String::new(),
        thread_model: String::new(),
        turn: String::new(),
        started_turns: HashSet::new(),
        completed: None,
        last_message: String::new(),
        seen: HashSet::new(),
        receipt_turns: None,
        attempted: HashSet::new(),
        turn_submitted: false,
        texts: HashMap::new(),
        pending_text: None,
        subagents: HashMap::new(),
        children: HashMap::new(),
        child_turns: HashMap::new(),
        child_activity_boundaries: HashSet::new(),
        collaboration_boundaries: HashSet::new(),
        context: None,
        thread_tokens: None,
        compacted: false,
        planning: false,
        proposal_request: None,
        starting_items: None,
        side_available: false,
        turn_recorded: false,
        side_compacting: false,
        closing_sides: false,
        sides: HashMap::new(),
        samples: FuturesUnordered::new(),
    };
    crate::performance::startup::phase("session_open");
    let mut result = chat.execute(&plan, sandbox_probe).await;
    // EOF, cancellation and transport errors can end without another provider
    // notification. Preserve the last accepted text before reporting the failure.
    if let Err(error) = chat.flush_text().await
        && result.is_ok()
    {
        result = Err(error);
    }
    if let Err(error) = result {
        let error = chat
            .session
            .classify_native_disk_failure(error, &chat.cancel)
            .await;
        if !chat.turn_submitted
            && let Some(failure) = crate::run_retry::startup_failure(&error)
        {
            chat.emit(failure).await?;
        }
        return Err(error);
    }
    if reusable {
        chat.release().await?;
    }
    Ok(())
}
