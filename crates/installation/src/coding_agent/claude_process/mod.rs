//! Adapter for the unmodified Claude Code streaming CLI.
use crate::platform::libc;
use crate::{
    accounts::claude::Client,
    chat_inbox::MessageKind,
    chats::side_questions,
    claude,
    config::Config,
    context_usage::ContextUsage,
    error::{Error, Result},
    process::command,
    skills::atomic_write,
    validation::text,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::FutureExt;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::ChildStdout,
    sync::{mpsc, watch},
};
use tokio_util::sync::CancellationToken;

const WORKSPACE_WAIT: &str = "mcp__cairn_workspace__wait_for";
pub(crate) const STOPPED: &str = "Claude execution stopped.";
const DISCONNECTED: &str = "Claude Code disconnected before completing its response.";
pub(crate) const MAX_LINE: usize = 32_000_000;
const TEXT_IDLE_FLUSH: Duration = Duration::from_millis(250);
const MINIMUM_GROWTH: usize = 32;
const SNAPSHOT_SCALE: usize = 256;
const MAX_IMAGE: usize = 10_000_000;

mod protocol;
mod tools;

use protocol::*;
pub use protocol::{args, item};
use tools::*;

struct UnprojectedTool {
    owner: Option<String>,
    active: bool,
}

struct ToolInput {
    id: String,
    active: bool,
}

/// One execution: the messages submitted to Claude Code and what it reported back.
struct Turn<'a> {
    plan: &'a Value,
    events: mpsc::Sender<Value>,
    stdin: Input,
    inbox: &'a Path,
    receipt: PathBuf,
    /// Where Claude Code keeps plan files, the only writable path of a plan turn.
    plans: PathBuf,
    /// The durable chat ID of the request.
    initial_id: &'a str,
    /// The ID Claude Code knows the request by.
    wire_id: String,
    submitted: HashSet<String>,
    /// What this native continuation sent, for a later attempt to verify.
    submission: Option<Submission>,
    submission_path: PathBuf,
    /// Steering the interrupted attempt delivered, acknowledged after the request.
    recovered: Vec<String>,
    operational_notices: HashSet<String>,
    delivered: HashSet<String>,
    /// Receipt acknowledgements must retain delivery order when manager history was lost.
    delivery_order: Vec<String>,
    /// Last delivered human request, copied onto each proposal when Claude authors it.
    proposal_request: Option<String>,
    /// Submitted messages whose turn has not produced a result yet.
    pending: HashSet<String>,
    /// Submitted messages Claude Code has echoed back.
    consumed: HashSet<String>,
    /// Top-level wait calls made after Claude acknowledged all current input.
    /// Each value records which task notifications the call can answer.
    wait_calls: HashMap<String, HashSet<String>>,
    /// A saved workspace wait can finish this turn once concurrent calls return.
    deferred_wait: bool,
    /// Running tools, by tool use ID.
    tools: HashMap<String, Value>,
    /// Subagents still working, by the ID of the tool use that started them.
    subagents: HashMap<String, Value>,
    /// Subagents that reported back, by the same ID, until a new run resumes them.
    settled: HashMap<String, Value>,
    /// The ID of each subagent, by the task ID Claude Code keeps across its runs.
    tasks: HashMap<String, String>,
    /// The usage limit Claude Code last reported, unless requests run normally.
    limit: Option<UsageLimit>,
    /// Subagents by the tool use that resumed them, such as a SendMessage call: before 2.1.292,
    /// a resumed subagent's messages may name that call rather than an agent ID.
    resumed_by: HashMap<String, String>,
    /// Every tool use of this execution, by tool name, including those that already returned.
    called: HashMap<String, String>,
    /// Whether a response streamed since the usage limit was reported: requests went through.
    answered: bool,
    /// Claude Code opened the session. Until then, a failed result refuses the start.
    session_opened: bool,
    /// The error Claude Code gave the agent's latest message: `rate_limit` when the usage limit
    /// refused its request.
    api_error: String,
    /// Anthropic refused the run's access token: renew it before Claude Code's next retry.
    credentials_refused: bool,
    /// Tool uses whose progress notice was reported: Claude Code repeats it while the tool runs.
    tool_notices: HashSet<String>,
    /// Streamed blocks of the current message, by index.
    streams: HashMap<usize, Value>,
    /// The one block with unpublished growth, and its idle deadline.
    pending_preview: Option<(usize, tokio::time::Instant)>,
    /// Published byte counts by message and block index survive a stream replay.
    streamed_bytes: HashMap<String, HashMap<usize, usize>>,
    /// Argument streams by message and block index. Settled slots prevent a
    /// replayed provider block from appearing to open new work.
    tool_inputs: HashMap<String, HashMap<usize, ToolInput>>,
    /// Calls that do not have an open item in the journal. Keep settled IDs so
    /// a complete assistant frame cannot reopen a tool that settled in its stream.
    unprojected_tools: HashMap<String, UnprojectedTool>,
    /// Content blocks seen per assistant message.
    blocks: HashMap<String, usize>,
    /// Completed prose and reasoning from each provider message and parent.
    completed_blocks: HashMap<(Option<String>, String), HashMap<String, usize>>,
    assistant_frames: HashSet<uuid::Uuid>,
    stream_message: String,
    last: String,
    last_id: String,
    /// Completed plan artifacts, including their actor scope, replayed after a restart.
    proposals: Vec<Value>,
    /// Background tasks that keep the run open, with their descriptions.
    background: BTreeMap<String, String>,
    awaiting_background: HashSet<String>,
    background_replayed: Option<HashSet<String>>,
    /// The agent finished responding and only its background tasks keep the run open.
    waiting_for_background: bool,
    /// Context usage requests sent to Claude Code.
    context_requests: u64,
    /// Requests up to this number were sent before the latest measured response, so their
    /// reports describe an older context.
    context_measured: u64,
    /// The report requested at a compaction boundary, until it answers or a response measures
    /// the compacted context.
    context_pending: Option<u64>,
    /// The execution finished and only waits for [`Self::context_pending`], until this time.
    finishing: Option<tokio::time::Instant>,
    /// The model's context window, from Claude Code's latest context usage report.
    context_window: Option<u64>,
    /// The latest context usage shown, so unchanged reports are not repeated.
    context: Option<ContextUsage>,
    /// The compaction Claude Code is running, by the ID of its chat item.
    compaction: Option<String>,
    /// Compactions Claude Code reported during this execution.
    compactions: usize,
    /// Compactions Claude Code started or reported during this execution, each with its own
    /// item: a resumed or retried compaction never reuses an earlier attempt's divider.
    compaction_attempts: usize,
    /// Identifies this launch's compaction items.
    attempt: String,
    /// Side questions Claude Code is answering, by control request ID.
    sides: HashMap<String, String>,
    /// This Claude Code release announced side questions; it takes none otherwise.
    side_available: bool,
}

impl Turn<'_> {
    async fn emit(&mut self, value: Value) -> Result<()> {
        // Preserve visible order without turning ignored frames or deduplicated
        // progress notices into full copies of the current answer.
        self.flush_preview().await?;
        emit(&self.events, value).await
    }

    /// The chat ID of a message Claude Code reports by its wire ID.
    fn chat_id<'b>(&'b self, id: &'b str) -> &'b str {
        if id == self.wire_id {
            self.initial_id
        } else {
            id
        }
    }

    async fn deliver(&mut self, id: &str) -> Result<()> {
        if self.operational_notices.contains(id) {
            return Ok(());
        }
        if self.delivered.insert(id.to_owned()) {
            self.delivery_order.push(id.to_owned());
            self.proposal_request = Some(id.to_owned());
            self.emit(delivered(id)).await?;
        }
        Ok(())
    }

    async fn submit_initial(&mut self) -> Result<()> {
        if compacting(self.plan) {
            // Claude Code runs its own `/compact` command locally: it is never sent to the
            // model as a user request, and a restarted attempt simply compacts again.
            let command = json!({ "id": self.wire_id, "text": "/compact", "attachments": [] });
            let command = input(&command, self.inbox).await?;
            return send(&mut self.stdin, command).await;
        }
        if self.plan["reconcileNativeInput"] == true {
            // The transcript already holds the request and its attachments.
            let prompt = json!({
                "id": self.wire_id,
                "text": self.plan["nativeHistoryPrompt"],
                "attachments": [],
            });
            let prompt = input(&prompt, self.inbox).await?;
            return send(&mut self.stdin, prompt).await;
        }
        let mut message = crate::chats::execution_text(self.plan);
        if self.plan["execution"]["recovery"] == true {
            message = format!(
                "Continue the interrupted request. Preserve completed work and verify external effects before repeating an action.\n{message}"
            );
        }
        let initial = json!({
            "id": self.wire_id,
            "text": message,
            "attachments": self.plan["execution"]["attachments"],
        });
        let initial = input(&initial, self.inbox).await?;
        send(&mut self.stdin, initial).await
    }

    /// Asks Claude Code how full its context is. Answering does not call the model.
    async fn request_context(&mut self) -> Result<()> {
        self.context_requests += 1;
        let request = json!({
            "type": "control_request",
            "request_id": format!("{CONTEXT_REQUEST}{}", self.context_requests),
            "request": { "subtype": "get_context_usage", "detail": "summary" },
        });
        send(&mut self.stdin, request).await
    }

    async fn show_context(&mut self, usage: Option<ContextUsage>) -> Result<()> {
        let Some(usage) = usage else {
            return Ok(());
        };
        if self.context.as_ref() == Some(&usage) {
            return Ok(());
        }
        let event = usage.event();
        self.context = Some(usage);
        self.emit(event).await
    }

    /// Claude Code's answer to a side question or a context usage request. Answers whether the
    /// execution is now complete.
    async fn on_control_response(&mut self, value: &Value) -> Result<bool> {
        let response = &value["response"];
        if let Some(question) = self.sides.remove(text(response, "request_id")) {
            self.on_side_answer(&question, response).await?;
            return Ok(false);
        }
        let Some(number) = text(response, "request_id")
            .strip_prefix(CONTEXT_REQUEST)
            .and_then(|number| number.parse::<u64>().ok())
        else {
            return Ok(false);
        };

        if response["subtype"] == "success" {
            let report = &response["response"];
            if let Some(window) = report["maxTokens"].as_u64().filter(|window| *window > 0) {
                self.context_window = Some(window);
            }
            // A response measured after this request was sent is more recent than its report.
            if number > self.context_measured {
                self.show_context(ContextUsage::claude_report(report))
                    .await?;
            }
        }
        if self.context_pending == Some(number) {
            self.context_pending = None;
        }
        self.finish_after_report().await
    }

    /// Completes a finished execution once the compaction's context report answered, or once
    /// waiting for it took too long. The run then keeps the last usage it showed.
    async fn finish_after_report(&mut self) -> Result<bool> {
        let Some(deadline) = self.finishing else {
            return Ok(false);
        };
        if self.context_pending.is_some() && tokio::time::Instant::now() < deadline {
            return Ok(false);
        }
        self.complete().await?;
        Ok(true)
    }

    /// A new compaction item's ID, unique to this attempt.
    fn compaction_id(&mut self) -> String {
        self.compaction_attempts += 1;
        format!(
            "{}-compaction-{}-{}",
            self.initial_id, self.attempt, self.compaction_attempts
        )
    }

    /// `status` while Claude Code compacts, and the `compact_boundary` that ends it.
    async fn on_compaction(&mut self, value: &Value) -> Result<()> {
        if value["subtype"] == "status" {
            if value["status"] == "compacting" && self.compaction.is_none() {
                let id = self.compaction_id();
                self.compaction = Some(id.clone());
                self.emit(json!({ "type": "chat.side.compacting", "compacting": true }))
                    .await?;
                let item =
                    json!({ "id": id, "type": "context_compaction", "status": "in_progress" });
                self.emit(json!({ "type": "item.started", "item": item }))
                    .await?;
            }
            let failed = value["compact_result"]
                .as_str()
                .is_some_and(|result| result != "success");
            if failed && let Some(id) = self.compaction.take() {
                let item = json!({ "id": id, "type": "context_compaction", "status": "failed" });
                self.emit(json!({ "type": "item.completed", "item": item }))
                    .await?;
                self.emit(json!({ "type": "chat.side.compacting", "compacting": false }))
                    .await?;
            }
            return Ok(());
        }

        self.compactions += 1;
        let id = match self.compaction.take() {
            Some(id) => id,
            None => self.compaction_id(),
        };
        let metadata = &value["compact_metadata"];
        let mut item = json!({
            "id": id,
            "type": "context_compaction",
            "status": "completed",
        });
        if matches!(text(metadata, "trigger"), "manual" | "auto") {
            item["trigger"] = metadata["trigger"].clone();
        }
        for (source, target) in [("pre_tokens", "pre_tokens"), ("post_tokens", "post_tokens")] {
            if metadata[source].is_u64() {
                item[target] = metadata[source].clone();
            }
        }
        self.emit(json!({ "type": "item.completed", "item": item }))
            .await?;
        self.emit(json!({ "type": "chat.side.compacting", "compacting": false }))
            .await?;
        // The next response measures the compacted context; until then show Claude Code's estimate.
        self.request_context().await?;
        self.context_pending = Some(self.context_requests);
        Ok(())
    }

    /// Submits messages the user added to the inbox, or answers to pending questions.
    async fn poll_inbox(&mut self) -> Result<()> {
        // Messages sent while compacting stay queued for the next turn.
        if compacting(self.plan) {
            return Ok(());
        }
        for message in crate::chat_inbox::poll(self.inbox).await? {
            let id = text(&message, "id");
            if message["operationalNotice"] == true {
                self.operational_notices.insert(id.to_owned());
            }
            if self.submitted.contains(id) || !crate::chat_inbox::joins_turn(&message, self.plan) {
                continue;
            }
            let kind = MessageKind::of(&message);
            let side = matches!(
                kind,
                MessageKind::SideQuestion(_) | MessageKind::SideWithdrawal(_)
            );
            if side && !self.side_available {
                continue;
            }
            self.flush_preview().await?;
            match kind {
                MessageKind::SideWithdrawal(question) => {
                    self.withdraw_side(question).await?;
                    self.submitted.insert(id.into());
                    continue;
                }
                MessageKind::SideQuestion(side) => {
                    // Leave stale entries unsubmitted until compaction finishes. Withdrawals
                    // above remain independent, including for a side request already in flight.
                    if self.compaction.is_none() {
                        self.ask_side(side).await?;
                        self.submitted.insert(id.into());
                    }
                    continue;
                }
                MessageKind::QuestionWithdrawal => {
                    self.submitted.insert(id.into());
                    continue;
                }
                MessageKind::Input => {}
            }
            let steering = input(&message, self.inbox).await?;
            // A notice is not user input: repeating or losing one is harmless.
            if message["operationalNotice"] != true
                && let Some(mut submission) = self.submission.take()
            {
                submission.steering.push(id.to_owned());
                self.submission = submission.save(&self.submission_path).await?;
            }
            send(&mut self.stdin, steering).await?;
            self.submitted.insert(id.into());
            // An earlier wait cannot settle a new instruction, even if Claude
            // echoes that instruction before returning the tool result.
            if !self.operational_notices.contains(id) {
                self.wait_calls.clear();
                self.deferred_wait = false;
            }
            self.pending.insert(id.into());
            self.waiting_for_background = false;
        }
        Ok(())
    }

    /// Claude Code's native side question: answered from the live conversation,
    /// including the running turn, with every tool denied and nothing written to
    /// the session transcript. The main turn continues meanwhile.
    async fn ask_side(&mut self, side: &Value) -> Result<()> {
        let question = text(side, "id").to_owned();
        let request_id = format!("side-question-{question}");
        let request = json!({
            "type": "control_request",
            "request_id": request_id,
            "request": {
                "subtype": "side_question",
                "question": side["text"],
            },
        });
        // Writes no larger than PIPE_BUF are atomic on the nonblocking control pipe:
        // a single poll cannot leave half a JSON frame for the main turn to consume.
        if serde_json::to_vec(&request)?.len() + 1 > libc::PIPE_BUF {
            return self
                .side_failed(
                    &question,
                    "This side question is too large for the agent control channel.",
                )
                .await;
        }
        match send(&mut self.stdin, request).now_or_never() {
            Some(Ok(())) => {
                self.sides.insert(request_id, question);
            }
            Some(Err(_)) | None => {
                self.side_failed(&question, "The agent could not receive this side question.")
                    .await?;
            }
        }
        Ok(())
    }

    /// Withdraws the side questions Claude Code is still answering when the reply ends:
    /// they never delay it, and can be asked again during the next one.
    async fn withdraw_sides(&mut self) -> Result<()> {
        for (request, question) in std::mem::take(&mut self.sides) {
            cancel_side_request(&mut self.stdin, &request).await;
            self.side_failed(&question, crate::chats::side_questions::EXPIRED)
                .await?;
        }
        Ok(())
    }

    /// Stop admitting questions as soon as this turn stops consuming its inbox.
    async fn close_side_admission(&mut self) -> Result<()> {
        if self.side_available {
            self.side_available = false;
            self.emit(json!({ "type": "chat.side.closed" })).await?;
        }
        Ok(())
    }

    async fn withdraw_side(&mut self, question: &str) -> Result<()> {
        let request = self
            .sides
            .iter()
            .find(|(_, id)| *id == question)
            .map(|(request, _)| request.clone());
        if let Some(request) = request {
            self.sides.remove(&request);
            cancel_side_request(&mut self.stdin, &request).await;
        }
        Ok(())
    }

    /// The reply to a side question. Claude reports a missing or synthetic answer
    /// (its own fallback text) when it could not answer.
    async fn on_side_answer(&mut self, question: &str, response: &Value) -> Result<()> {
        let answer = &response["response"];
        let answered = response["subtype"] == "success"
            && answer["synthetic"] != true
            && !text(answer, "response").trim().is_empty();
        if answered {
            let answer = text(answer, "response");
            return self
                .emit(side_questions::answered_event(question, answer))
                .await;
        }
        // A synthetic answer is Claude Code's own explanation, such as a tool it refused.
        // Preserve the whole field until the worker redacts configured secrets.
        let explanation = text(answer, "response");
        let error = if response["subtype"] == "error" && !text(response, "error").is_empty() {
            text(response, "error")
        } else if answer["synthetic"] == true && !explanation.trim().is_empty() {
            explanation
        } else {
            "Claude Code could not answer this side question."
        };
        self.side_failed(question, error).await
    }

    async fn side_failed(&mut self, question: &str, error: &str) -> Result<()> {
        self.emit(side_questions::failed_event(question, error))
            .await
    }

    /// Handles one stream-json line. Answers whether the request is complete.
    async fn handle(&mut self, value: &Value) -> Result<bool> {
        let kind = text(value, "type");
        // A control exchange or result can end the turn or block on stdin
        // without projecting an event of its own.
        if matches!(kind, "control_request" | "control_response" | "result") {
            self.flush_preview().await?;
        }

        match kind {
            "system" if value["subtype"] == "init" => {
                let session = text(value, "session_id");
                crate::validation::uuid(session)?;
                self.session_opened = true;
                self.emit(json!({ "type": "thread.started", "thread_id": session }))
                    .await?;
                let release = text(value, "claude_code_version");
                self.side_available = answers_side_questions(release);
                if self.side_available {
                    self.emit(json!({ "type": "chat.side.available" })).await?;
                } else {
                    // Says why, instead of leaving the reply "still starting".
                    self.emit(json!({ "type": "chat.side.unavailable", "release": release }))
                        .await?;
                }
            }
            "system" if value["subtype"] == "background_tasks_changed" => {
                self.background_tasks(value).await?;
            }
            "system"
                if value["subtype"] == "compact_boundary"
                    || (value["subtype"] == "status"
                        && (value["status"] == "compacting"
                            || value["compact_result"].is_string())) =>
            {
                self.on_compaction(value).await?;
            }
            "system"
                if matches!(
                    text(value, "subtype"),
                    "task_started" | "task_progress" | "task_notification"
                ) =>
            {
                self.subagent_task(value).await?;
            }
            "system" if value["subtype"] == "api_retry" => self.engine_retry(value).await?,
            // A foreground subagent's retry is not shown, but it uses the same access token.
            "tool_progress" => {
                let retry = &value["subagent_retry"];
                self.credentials_refused |=
                    refuses_credentials(&retry["error_status"], &retry["error_category"]);
            }
            "system" if value["subtype"] == "informational" => self.engine_notice(value).await?,
            // Opt-in (CLAUDE_CODE_EMIT_SESSION_STATE_EVENTS) and not enabled: completion stays
            // correlated with results, and Cairn answers permission requests itself.
            "system" if value["subtype"] == "session_state_changed" => {}
            "rate_limit_event" => self.rate_limit(&value["rate_limit_info"]).await?,
            "user" => self.on_user(value).await?,
            "assistant" => self.on_assistant(value).await?,
            "stream_event" if value["parent_tool_use_id"].is_null() => {
                self.on_stream_event(&value["event"]).await?;
            }
            "control_request" => self.on_control_request(value).await?,
            "control_response" => return self.on_control_response(value).await,
            "result" if self.on_result(value).await? => return Ok(true),
            _ => {}
        }
        // A task notification or a streamed server-tool result can release the
        // last concurrent call without another user frame.
        if self.deferred_wait && self.can_yield_to_wait() {
            return self.finish_turn().await;
        }
        Ok(false)
    }

    /// Claude can keep requesting tools indefinitely after wait_for. End at
    /// the first safe boundary without interrupting Claude-owned work.
    fn can_yield_to_wait(&self) -> bool {
        if self.finishing.is_some()
            || !self.background.is_empty()
            || !self.awaiting_background.is_empty()
            || !self.subagents.is_empty()
            || self.unprojected_tool_activity()
        {
            return false;
        }

        // Stopped children can leave calls without results. The foreground
        // Agent call itself belongs to its caller and still needs its result.
        let running_tool = self
            .tools
            .values()
            .any(|item| self.subagent_can_work(item["parent_id"].as_str()));
        !running_tool
    }

    /// Claude Code retries a failed API request itself. The turn goes on: this is not a failure,
    /// and nothing for Cairn to retry or wait for.
    async fn engine_retry(&mut self, value: &Value) -> Result<()> {
        let delay = value["retry_delay_ms"].as_u64().unwrap_or(0);
        let reason = text(value, "error");
        let reason = if !reason.is_empty()
            && reason.len() <= 64
            && reason
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte == b'_')
        {
            reason
        } else {
            "unknown"
        };
        self.credentials_refused |= refuses_credentials(&value["error_status"], &value["error"]);
        let mut retry = json!({
            "type": "engine.retry",
            "attempt": value["attempt"].as_u64(),
            "maxRetries": value["max_retries"].as_u64(),
            "delayMs": delay,
            "retryAt": crate::config::now().saturating_add_unsigned(delay),
            "status": value["error_status"].as_u64(),
            "reason": reason,
        });
        let no_response = &value["no_response"];
        if no_response.is_object() {
            retry["noResponse"] = json!({
                "waitedMs": no_response["waited_ms"].as_u64(),
                "retryWaitMs": no_response["retry_wait_ms"].as_u64(),
            });
        }
        self.emit(retry).await
    }

    /// A warning or notice Claude Code raised during the turn.
    async fn engine_notice(&mut self, value: &Value) -> Result<()> {
        let message = text(value, "content");
        if message.trim().is_empty() {
            return Ok(());
        }
        let level = match text(value, "level") {
            level @ ("info" | "notice" | "suggestion" | "warning") => level,
            _ => "notice",
        };
        // Informational lines naming a tool use report its progress: the first one says it is
        // running. A warning, a suggestion or a notice that stops the turn is always reported.
        let tool_use = text(value, "tool_use_id");
        let progress = matches!(level, "info" | "notice") && value["prevent_continuation"] != true;
        if progress && !tool_use.is_empty() && !self.tool_notices.insert(tool_use.to_owned()) {
            return Ok(());
        }
        // The worker cuts a long notice once it is redacted.
        let mut notice = json!({ "type": "engine.notice", "level": level, "message": message });
        if value["prevent_continuation"] == true {
            notice["stopsTurn"] = true.into();
        }
        self.emit(notice).await
    }

    /// The subscription's usage-limit state. Only changes are shown: a warning, a limit that
    /// stops requests, or a return to normal after either.
    async fn rate_limit(&mut self, info: &Value) -> Result<()> {
        let Some(limit) = UsageLimit::from(info) else {
            return Ok(());
        };
        if limit.status == "allowed" && self.limit.is_none() {
            return Ok(());
        }
        if self.limit.as_ref() == Some(&limit) {
            // While the limit refuses requests, Claude Code re-emits it (at most about every 30
            // seconds per window): a refusal after an answered request. One within that time
            // falls back to recognizing Claude's wording.
            if limit.blocks() {
                self.answered = false;
            }
            return Ok(());
        }
        self.emit(limit.event()).await?;
        self.limit = (limit.status != "allowed").then_some(limit);
        self.answered = false;
        Ok(())
    }

    async fn background_tasks(&mut self, value: &Value) -> Result<()> {
        let tasks = value["tasks"].as_array().into_iter().flatten();
        let (ambient, owned): (Vec<_>, Vec<_>) = tasks.partition(|task| task["ambient"] == true);
        let background: BTreeMap<String, String> = owned
            .iter()
            .map(|task| {
                let id = text(task, "task_id").to_owned();
                (id, text(task, "description").to_owned())
            })
            .collect();
        let changed = background != self.background;
        self.background = background;
        self.awaiting_background
            .extend(self.background.keys().cloned());
        for task in ambient {
            self.awaiting_background.remove(text(task, "task_id"));
        }

        if changed {
            self.emit(json!({
                "type": "chat.background_tasks",
                "active": !self.background.is_empty(),
            }))
            .await?;
            if self.waiting_for_background {
                self.announce_waiting().await?;
            }
        }
        Ok(())
    }

    /// Tells clients which background tasks the idle agent waits for. An empty list
    /// means they finished and the agent is about to continue.
    async fn announce_waiting(&mut self) -> Result<()> {
        let tasks: Vec<Value> = self
            .background
            .iter()
            .map(|(id, description)| json!({ "id": id, "description": description }))
            .collect();
        self.waiting_for_background = !tasks.is_empty();
        self.emit(json!({ "type": "turn.waiting", "tasks": tasks }))
            .await
    }

    fn on_wait_result(&mut self, id: &str, block: &Value, frame: &Value) {
        let replayed = self.wait_calls.remove(id);
        if block["is_error"] == true {
            return;
        }
        let Some(result) = workspace_wait_result(&block["content"]) else {
            return;
        };

        // The conversation has one wakeup. Even an immediate result from a
        // child clears it, but only a top-level call can end the turn.
        if !result.deferred {
            self.deferred_wait = false;
            return;
        }
        let Some(replayed) = replayed else {
            return;
        };
        if self.parent(frame).is_some() {
            return;
        }
        self.deferred_wait = result.wakeup.is_some_and(|wait| {
            !wait.id.is_empty() && wait.message_id.as_deref() == Some(self.initial_id)
        });

        // A wait issued while handling a notification can itself be the
        // reply. Never settle work that finished later.
        if self.deferred_wait {
            self.settle_notifications(&replayed);
        }
    }

    fn settle_notifications(&mut self, replayed: &HashSet<String>) {
        self.awaiting_background
            .retain(|id| !replayed.contains(id) || self.background.contains_key(id));
    }

    async fn on_user(&mut self, value: &Value) -> Result<()> {
        let was_active = self.unprojected_tool_activity();
        let id = self.chat_id(text(value, "uuid")).to_owned();
        if self.submitted.contains(&id) {
            self.consumed.insert(id.clone());
            self.deliver(&id).await?;
            if id == self.initial_id {
                for steering in std::mem::take(&mut self.recovered) {
                    self.deliver(&steering).await?;
                }
            }
        }
        if value["origin"]["kind"] == "task-notification" {
            // A task still running when Claude sees this notification needs
            // its own follow-up, even if it exits during a wait_for call.
            self.background_replayed = Some(
                self.awaiting_background
                    .iter()
                    .filter(|id| !self.background.contains_key(*id))
                    .cloned()
                    .collect(),
            );
        }
        let blocks = value["message"]["content"].as_array().into_iter().flatten();
        let results = blocks
            .clone()
            .filter(|block| block["type"] == "tool_result")
            .count();
        for block in blocks {
            if block["type"] != "tool_result" {
                continue;
            }
            let id = text(block, "tool_use_id");
            if !id.is_empty() {
                self.settle_tool_inputs(id);
            }
            if let Some(tool) = self.unprojected_tools.get_mut(id) {
                tool.active = false;
            }
            let Some(mut item) = self.tools.remove(id) else {
                continue;
            };
            if item["type"] == "subagent" {
                // Claude Code describes the outcome once per message, beside its only result.
                let outcome = if results == 1 {
                    &value["tool_use_result"]
                } else {
                    &Value::Null
                };
                self.subagent_result(item, block, outcome).await?;
                continue;
            }
            if item["type"] == "proposed_plan" {
                // Clarifications delivered before the proposal completes belong to it.
                item["request_id"] = json!(self.proposal_request.clone());
                item["status"] = "completed".into();
                self.proposals.push(item.clone());
                self.emit(json!({ "type": "item.completed", "item": item }))
                    .await?;
                continue;
            }
            let environment_failed = shell_environment_failed(&item, block);
            let status = if block["is_error"] == true {
                "failed"
            } else {
                "completed"
            };
            item["status"] = status.into();

            if item["tool"] == "TaskStop" && block["is_error"] != true {
                // TaskStop can finish without replaying a task-notification
                // turn. Its successful result settles that notification wait.
                let arguments = &item["arguments"];
                let task = arguments["task_id"]
                    .as_str()
                    .or_else(|| arguments["shell_id"].as_str())
                    .unwrap_or_default();
                self.awaiting_background.remove(task);
            }

            let content = &block["content"];
            if item["tool"] == WORKSPACE_WAIT {
                self.on_wait_result(id, block, value);
            }

            // The raw spawn error includes environment exports, which can contain
            // secrets. Persist only the recovery message.
            if environment_failed {
                let output = if item["type"] == "command_execution" {
                    "aggregated_output"
                } else {
                    "result"
                };
                item[output] = SHELL_ENVIRONMENT_ERROR.into();
            } else if item["type"] == "command_execution" {
                item["aggregated_output"] = if content.is_string() {
                    content.clone()
                } else {
                    content.to_string().into()
                };
            } else if item["type"] != "todo_list" {
                item["result"] = content.clone();
            }
            self.emit(json!({ "type": "item.completed", "item": item }))
                .await?;
            if environment_failed {
                return Err(Error::bad_gateway(SHELL_ENVIRONMENT_ERROR));
            }
        }
        self.report_tool_activity_change(was_active).await
    }

    /// The subagent a message comes from, or None for the agent's own. Claude Code names the
    /// tool use that started it and, from 2.1.292, its agent ID (absent on the agent's own
    /// messages): the task ID it keeps when it is resumed, so a resumed subagent's steps stay
    /// with it.
    fn parent(&self, value: &Value) -> Option<String> {
        let agent = text(value, "agent_id");
        if let Some(id) = self.tasks.get(agent) {
            return Some(id.clone());
        }
        let tool_use = value["parent_tool_use_id"].as_str();
        if let Some(id) = tool_use.and_then(|tool_use| self.resumed_by.get(tool_use)) {
            return Some(id.clone());
        }
        tool_use
            .or_else(|| (!agent.is_empty()).then_some(agent))
            .map(str::to_owned)
    }

    // Claude Code emits one assistant event per content block, all sharing the message id.
    // Count blocks per message so ids match the streamed block index. A subagent's messages
    // show as its steps, never as the agent's own reply.
    async fn on_assistant(&mut self, value: &Value) -> Result<()> {
        let frame = value["uuid"]
            .as_str()
            .and_then(|id| uuid::Uuid::parse_str(id).ok());
        if frame.is_some_and(|id| !self.assistant_frames.insert(id)) {
            return Ok(());
        }
        let parent = self.parent(value);
        let message = text(&value["message"], "id").to_owned();
        let content = value["message"]["content"].as_array();
        let mut blocks = Vec::new();
        let mut occurrences = HashMap::new();
        let start = self.blocks.get(&message).copied().unwrap_or_default();
        for block in content.into_iter().flatten() {
            if block["type"] == "tool_use" && !self.subagent_can_work(parent.as_deref()) {
                continue;
            }
            if frame.is_none()
                && !self.fresh_completed_block(
                    &message,
                    parent.as_deref(),
                    start + blocks.len(),
                    block,
                    &mut occurrences,
                )?
            {
                continue;
            }
            blocks.push(block);
        }
        if blocks.is_empty() && content.is_some_and(|content| !content.is_empty()) {
            return Ok(());
        }
        if parent.is_none() {
            // The agent responds again, so it no longer only waits for background tasks.
            self.waiting_for_background = false;
            self.api_error = text(value, "error").to_owned();
            // Subagents have their own context. Local command replies are not model requests.
            let response = &value["message"];
            let usage = (response["model"] != "<synthetic>")
                .then(|| ContextUsage::claude_response(&response["usage"], self.context_window))
                .flatten();
            if let Some(usage) = usage {
                // Reports requested before this response describe the context it replaced.
                self.context_measured = self.context_requests;
                self.context_pending = None;
                self.show_context(Some(usage)).await?;
            }
        }
        for block in blocks {
            let was_active = self.unprojected_tool_activity();
            let next = self.blocks.entry(message.clone()).or_insert(0);
            let index = *next;
            *next += 1;
            let planning = self.plan["planning"] == true;
            let Some(mut item) = item(block, &message, index, planning) else {
                if self.observe_server_tool(block, parent.as_deref()) {
                    self.finish_tool_input(&message, text(block, "id"));
                    self.report_tool_activity_change(was_active).await?;
                }
                continue;
            };
            if item["type"] == "proposed_plan" {
                // Record the request known when Claude authors the proposal; completion
                // refreshes this if a clarification arrives before ExitPlanMode returns.
                item["request_id"] = json!(self.proposal_request.clone());
            }
            if let Some(parent) = &parent {
                item["parent_id"] = parent.as_str().into();
                if item["type"] == "agent_message" {
                    item["type"] = "subagent_message".into();
                }
            }
            if item["type"] == "agent_message" {
                self.last = text(&item, "text").into();
                self.last_id = text(&item, "id").into();
            }
            if item["type"] == "subagent" {
                self.subagents
                    .insert(text(&item, "id").into(), item.clone());
            }
            let running = block["type"] == "tool_use";
            if running {
                if matches!(text(&item, "type"), "todo_list" | "proposed_plan") {
                    self.track_unprojected_tool(text(&item, "id"), parent.as_deref());
                }
                if parent.is_none()
                    && item["tool"] == WORKSPACE_WAIT
                    && self.delivered.contains(self.initial_id)
                    && self.pending.iter().all(|id| {
                        self.consumed.contains(id) || self.operational_notices.contains(id)
                    })
                {
                    self.wait_calls.insert(
                        text(&item, "id").into(),
                        self.background_replayed.clone().unwrap_or_default(),
                    );
                }
                self.tools.insert(text(&item, "id").into(), item.clone());
                self.called
                    .insert(text(&item, "id").into(), text(block, "name").into());
            }
            // The plan counts once Claude Code accepts it, with the call's result.
            if item["type"] != "todo_list" {
                let kind = if running {
                    "item.started"
                } else {
                    "item.completed"
                };
                self.emit(json!({ "type": kind, "item": item })).await?;
            }
            // Some CLI responses deliver the complete block directly. Close
            // the partial stream after publishing the running tool itself.
            if running {
                self.finish_tool_input(&message, text(&item, "id"));
                self.report_tool_activity_change(was_active).await?;
            }
        }
        Ok(())
    }

    fn fresh_completed_block(
        &mut self,
        message: &str,
        parent: Option<&str>,
        index: usize,
        block: &Value,
        occurrences: &mut HashMap<String, usize>,
    ) -> Result<bool> {
        let content = match text(block, "type") {
            "text" => text(block, "text"),
            "thinking" => text(block, "thinking"),
            _ => return Ok(true),
        };
        if message.is_empty() {
            return Ok(true);
        }
        let digest = crate::auth::hex_digest(&serde_json::to_string(block)?);
        let occurrence = occurrences.entry(digest.clone()).or_default();
        *occurrence += 1;
        let seen = self
            .completed_blocks
            .entry((parent.map(str::to_owned), message.to_owned()))
            .or_default()
            .entry(digest)
            .or_default();
        // The same content at separate positions in this frame is distinct.
        let first = *occurrence > *seen;
        *seen = (*seen).max(*occurrence);
        // A distinct streamed block index can legitimately repeat the same text.
        let streamed = parent.is_none()
            && self.stream_message == message
            && self
                .streams
                .get(&index)
                .is_some_and(|streamed| text(streamed, "text") == content);
        Ok(first || streamed)
    }

    /// The tool result of a subagent: its report, or its launch when it keeps working in the
    /// background.
    async fn subagent_result(&mut self, item: Value, block: &Value, outcome: &Value) -> Result<()> {
        let id = text(&item, "id").to_owned();
        let mut item = self
            .subagents
            .remove(&id)
            .or_else(|| self.settled.get(&id).cloned())
            .unwrap_or(item);
        if let Some(agent) = outcome["agentId"]
            .as_str()
            .filter(|agent| !agent.is_empty())
        {
            self.tasks.insert(agent.to_owned(), id.clone());
            if item["task_id"].is_null() {
                item["task_id"] = agent.into();
            }
        }
        // The call that started the subagent can return after a later run resumed it: that run
        // reports for itself, whether it still works or already reported.
        if item["resumed"] == true {
            if item["status"] == "in_progress" {
                self.subagents.insert(id, item);
            } else {
                self.settled.insert(id, item);
            }
            return Ok(());
        }
        let launched = matches!(
            text(outcome, "status"),
            "async_launched" | "remote_launched"
        );
        if block["is_error"] == true {
            item["status"] = "failed".into();
            item["result"] = subagent_report(block, &Value::Null).into();
        } else if launched {
            item["background"] = true.into();
        } else {
            if item["status"] == "in_progress" {
                item["status"] = "completed".into();
            }
            item["result"] = subagent_report(block, outcome).into();
            for (source, target) in [
                ("totalDurationMs", "duration_ms"),
                ("totalTokens", "tokens"),
                ("totalToolUseCount", "tool_uses"),
            ] {
                if outcome[source].is_u64() {
                    item[target] = outcome[source].clone();
                }
            }
        }
        // A background subagent reports through its task notification. Until then, the tool
        // call is complete but the subagent is still working.
        let finished = !launched || item["status"] != "in_progress";
        if finished {
            self.settled.insert(id.clone(), item.clone());
        } else {
            self.subagents.insert(id.clone(), item.clone());
        }
        self.emit(json!({ "type": "item.completed", "item": item }))
            .await?;
        if finished {
            self.finish_subagent_tools(&id).await?;
        }
        Ok(())
    }

    /// Progress and completion that Claude Code reports for a subagent while it works. A resumed
    /// subagent keeps its task ID, while its frames may name another tool use, or none.
    async fn subagent_task(&mut self, value: &Value) -> Result<()> {
        let task = text(value, "task_id");
        let tool_use = text(value, "tool_use_id");
        let id = if self.subagents.contains_key(tool_use) || self.settled.contains_key(tool_use) {
            tool_use.to_owned()
        } else if let Some(id) = self.tasks.get(task) {
            id.clone()
        } else {
            return self.subagent_resumed(value).await;
        };
        if !task.is_empty() {
            self.tasks.insert(task.to_owned(), id.clone());
        }
        if !tool_use.is_empty() && tool_use != id {
            self.resumed_by.insert(tool_use.to_owned(), id.clone());
        }
        let started = value["subtype"] == "task_started";
        if !self.subagents.contains_key(&id) {
            // Only a new run reopens a subagent that reported back: other frames, and another
            // start of the run that reported, are late and leave it settled.
            let run = text(value, "run_id");
            let reopens = started
                && self.settled.get(&id).is_some_and(|item| {
                    let reported = text(item, "run_id");
                    run.is_empty() || reported.is_empty() || run > reported
                });
            if !reopens {
                return Ok(());
            }
            let item = self.settled.remove(&id).unwrap();
            self.subagents.insert(id.clone(), item);
        }
        let item = self.subagents.get_mut(&id).unwrap();

        // Claude Code promises that a task's run IDs sort, by plain string comparison, in the
        // order its runs opened: a frame naming an earlier run is late.
        let run = text(value, "run_id");
        let current = text(item, "run_id").to_owned();
        if !run.is_empty() && !current.is_empty() && run < current.as_str() {
            return Ok(());
        }
        let before = item.clone();
        if !task.is_empty() {
            item["task_id"] = task.into();
        }
        if !run.is_empty() {
            item["run_id"] = run.into();
        }
        let usage = &value["usage"];
        let mut run_started = false;
        match text(value, "subtype") {
            "task_started" => {
                // A start naming another run is a resumption, even before the earlier run's tool
                // result; another start of the current run is not. Frames without run IDs
                // (before 2.1.292) only start again once the subagent finished.
                let resumed = if !current.is_empty() && !run.is_empty() {
                    run != current
                } else {
                    before["status"] != "in_progress"
                };
                if resumed {
                    run_started = true;
                    item["status"] = "in_progress".into();
                    item["resumed"] = true.into();
                    // Its new run reports again; until then the earlier report stays shown.
                    item["activity"] = Value::Null;
                    item["result"] = Value::Null;
                }
                item["background"] = (value["is_backgrounded"] == true).into();
                if item["agent_type"].is_null() {
                    item["agent_type"] = value["subagent_type"].clone();
                }
                if !text(value, "parent_task_id").is_empty() {
                    item["parent_task_id"] = value["parent_task_id"].clone();
                }
            }
            "task_progress" => {
                item["activity"] = value["description"].clone();
                item["last_tool"] = value["last_tool_name"].clone();
            }
            _ => {
                item["status"] = match text(value, "status") {
                    "completed" => "completed",
                    "stopped" | "killed" | "cancelled" => "stopped",
                    _ => "failed",
                }
                .into();
                if text(item, "result").is_empty() {
                    item["result"] = value["summary"].clone();
                }
            }
        }
        for (source, target) in [
            ("duration_ms", "duration_ms"),
            ("total_tokens", "tokens"),
            ("tool_uses", "tool_uses"),
        ] {
            if usage[source].is_u64() {
                item[target] = usage[source].clone();
            }
        }
        if *item == before {
            return Ok(());
        }
        let mut item = item.clone();
        let finished = item["status"] != "in_progress";
        // A foreground subagent's tool result follows its notification and completes it.
        if finished {
            if self.tools.contains_key(&id) {
                // The child has stopped, but its foreground tool call still
                // belongs to the caller until Claude delivers the result.
                let was_active = self.unprojected_tool_activity();
                self.track_unprojected_tool(&id, item["parent_id"].as_str());
                self.report_tool_activity_change(was_active).await?;
            } else {
                self.subagents.remove(&id);
                self.settled.insert(id.clone(), item.clone());
            }
        }
        if run_started {
            item["run_started"] = true.into();
        }
        self.emit(json!({ "type": "item.updated", "item": item }))
            .await?;
        if finished {
            self.finish_subagent_tools(&id).await?;
        }
        Ok(())
    }

    /// A subagent an earlier execution started, resumed in this one: by a SendMessage call, or
    /// by Claude Code itself. It keeps its task ID, but this execution never saw the tool use that
    /// started it, so it shows as a new row of this execution marked resumed. Its run names the
    /// SendMessage call or, when Claude Code resumed it, the earlier execution's call that
    /// started it. Another tool use of this execution, such as a workflow's, starts its own
    /// agents; a start naming no call is a new agent, such as a forked slash command. A call this
    /// execution never made only names a resumed subagent the agent itself started: a nested
    /// agent may start from work this execution does not see.
    async fn subagent_resumed(&mut self, value: &Value) -> Result<()> {
        let task = text(value, "task_id");
        let tool_use = text(value, "tool_use_id");
        let top_level = text(value, "parent_task_id").is_empty()
            && value["spawn_depth"].as_u64().is_none_or(|depth| depth <= 1);
        let resumes = match self.called.get(tool_use) {
            Some(tool) => tool == "SendMessage",
            None => !tool_use.is_empty() && top_level,
        };
        // Housekeeping agents Claude Code starts itself stay out of the transcript.
        if value["subtype"] != "task_started"
            || value["task_type"] != "local_agent"
            || value["skip_transcript"] == true
            || value["ambient"] == true
            || task.is_empty()
            || !resumes
        {
            return Ok(());
        }
        let input = json!({
            "description": value["description"],
            "subagent_type": value["subagent_type"],
            "prompt": value["prompt"],
        });
        // Clients key rows by run and item ID, and a run's later executions may resume the same
        // subagent again: each row gets its own ID, named after the subagent's run when known.
        let row = match text(value, "run_id") {
            "" => format!("{task}:{}", crate::config::id()),
            run => format!("{task}:{run}"),
        };
        let mut item = subagent(&row, &input);
        item["resumed"] = true.into();
        item["task_id"] = task.into();
        item["background"] = (value["is_backgrounded"] == true).into();
        for key in ["run_id", "parent_task_id"] {
            if !text(value, key).is_empty() {
                item[key] = value[key].clone();
            }
        }
        if let Some(parent) = self.tasks.get(text(value, "parent_task_id")) {
            item["parent_id"] = parent.as_str().into();
        }
        self.tasks.insert(task.to_owned(), row.clone());
        if !tool_use.is_empty() {
            self.resumed_by.insert(tool_use.to_owned(), row.clone());
        }
        self.subagents.insert(row, item.clone());
        item["run_started"] = true.into();
        self.emit(json!({ "type": "item.started", "item": item }))
            .await
    }

    fn finish_tool_input(&mut self, message: &str, tool_id: &str) {
        if let Some(inputs) = self.tool_inputs.get_mut(message) {
            for input in inputs.values_mut().filter(|input| input.id == tool_id) {
                input.active = false;
            }
        }
    }

    fn settle_tool_inputs(&mut self, tool_id: &str) {
        for inputs in self.tool_inputs.values_mut() {
            for input in inputs.values_mut().filter(|input| input.id == tool_id) {
                input.active = false;
            }
        }
    }

    async fn finish_subagent_tools(&mut self, agent: &str) -> Result<()> {
        let was_active = self.unprojected_tool_activity();
        let mut finished = HashSet::from([agent.to_owned()]);
        let mut children = vec![agent.to_owned()];
        while let Some(parent) = children.pop() {
            for (id, item) in self.subagents.iter().chain(&self.settled) {
                if text(item, "parent_id") == parent && finished.insert(id.clone()) {
                    children.push(id.clone());
                }
            }
        }
        for tool in self.unprojected_tools.values_mut() {
            if let Some(owner) = &tool.owner {
                let owner = self
                    .tasks
                    .get(owner)
                    .or_else(|| self.resumed_by.get(owner))
                    .unwrap_or(owner);
                if finished.contains(owner) {
                    tool.active = false;
                }
            }
        }
        for id in finished {
            if id != agent
                && let Some(mut item) = self.subagents.remove(&id)
            {
                item["status"] = "stopped".into();
                self.settled.insert(id, item);
            }
        }
        self.report_tool_activity_change(was_active).await
    }

    fn subagent_can_work(&self, owner: Option<&str>) -> bool {
        owner
            .and_then(|owner| {
                self.settled
                    .get(owner)
                    .or_else(|| self.subagents.get(owner))
            })
            .is_none_or(|agent| agent["status"] == "in_progress")
    }

    fn track_unprojected_tool(&mut self, id: &str, owner: Option<&str>) {
        if !id.is_empty() {
            let active = self.subagent_can_work(owner);
            let tool = self
                .unprojected_tools
                .entry(id.to_owned())
                .or_insert_with(|| UnprojectedTool {
                    owner: owner.map(str::to_owned),
                    active,
                });
            if tool.owner.is_none() {
                tool.owner = owner.map(str::to_owned);
                tool.active &= active;
            }
        }
    }

    fn observe_server_tool(&mut self, block: &Value, owner: Option<&str>) -> bool {
        let kind = text(block, "type");
        if matches!(kind, "server_tool_use" | "mcp_tool_use") {
            self.track_unprojected_tool(text(block, "id"), owner);
            return true;
        }
        let id = text(block, "tool_use_id");
        if kind.ends_with("_tool_result") && !id.is_empty() {
            self.settle_tool_inputs(id);
            self.unprojected_tools.insert(
                id.to_owned(),
                UnprojectedTool {
                    owner: owner.map(str::to_owned),
                    active: false,
                },
            );
            return true;
        }
        false
    }

    fn unprojected_tool_activity(&self) -> bool {
        self.tool_inputs
            .values()
            .any(|inputs| inputs.values().any(|input| input.active))
            || self.unprojected_tools.values().any(|tool| tool.active)
    }

    async fn report_tool_activity_change(&mut self, was_active: bool) -> Result<()> {
        let active = self.unprojected_tool_activity();
        if active != was_active {
            self.emit(json!({ "type": "chat.unprojected_tools", "active": active }))
                .await?;
        }
        Ok(())
    }

    async fn flush_preview(&mut self) -> Result<()> {
        let Some((index, _)) = self.pending_preview.take() else {
            return Ok(());
        };
        let item = &self.streams[&index];
        let published = self.streamed_bytes.get_mut(&self.stream_message).unwrap();
        published.insert(index, text(item, "text").len());
        emit(
            &self.events,
            json!({ "type": "item.updated", "item": item }),
        )
        .await
    }

    async fn on_stream_event(&mut self, event: &Value) -> Result<()> {
        let index = event["index"].as_u64().unwrap_or(0) as usize;
        let was_active = self.unprojected_tool_activity();
        match text(event, "type") {
            "message_start" => {
                self.flush_preview().await?;
                self.stream_message = text(&event["message"], "id").into();
                if let std::collections::hash_map::Entry::Vacant(message) =
                    self.streamed_bytes.entry(self.stream_message.clone())
                {
                    message.insert(HashMap::new());
                    self.waiting_for_background = false;
                    self.answered = true;
                    for inputs in self.tool_inputs.values_mut() {
                        for input in inputs.values_mut() {
                            input.active = false;
                        }
                    }
                }
                self.streams.clear();
            }
            "content_block_start" => {
                self.flush_preview().await?;
                let block = &event["content_block"];
                if matches!(
                    text(block, "type"),
                    "tool_use" | "server_tool_use" | "mcp_tool_use"
                ) {
                    let inputs = self
                        .tool_inputs
                        .entry(self.stream_message.clone())
                        .or_default();
                    if let std::collections::hash_map::Entry::Vacant(input) = inputs.entry(index) {
                        input.insert(ToolInput {
                            id: text(block, "id").into(),
                            active: true,
                        });
                        self.observe_server_tool(block, None);
                    }
                    return self.report_tool_activity_change(was_active).await;
                }
                if self.observe_server_tool(block, None) {
                    return self.report_tool_activity_change(was_active).await;
                }
                let Some(item) = item(
                    block,
                    &self.stream_message,
                    index,
                    self.plan["planning"] == true,
                ) else {
                    return Ok(());
                };
                if !["agent_message", "reasoning"].contains(&text(&item, "type")) {
                    return Ok(());
                }
                self.streams.insert(index, item.clone());
                let emitted = self
                    .streamed_bytes
                    .entry(self.stream_message.clone())
                    .or_default();
                if let std::collections::hash_map::Entry::Vacant(block) = emitted.entry(index) {
                    block.insert(text(&item, "text").len());
                    self.emit(json!({ "type": "item.started", "item": item }))
                        .await?;
                }
            }
            "content_block_delta" => {
                let delta = &event["delta"];
                let delta = if delta["type"] == "thinking_delta" {
                    text(delta, "thinking")
                } else {
                    text(delta, "text")
                };
                if delta.is_empty() {
                    return Ok(());
                }

                let Some(item) = self.streams.get_mut(&index) else {
                    return Ok(());
                };
                let bytes = match &mut item["text"] {
                    Value::String(content) => {
                        content.push_str(delta);
                        content.len()
                    }
                    missing => {
                        *missing = delta.into();
                        delta.len()
                    }
                };

                // A replay rebuilds the prefix from scratch. Only publication advances
                // the high-water mark, which survives both block and message restarts.
                let published = self.streamed_bytes[&self.stream_message][&index];
                if bytes > published {
                    if self
                        .pending_preview
                        .is_some_and(|(pending, _)| pending != index)
                    {
                        self.flush_preview().await?;
                    }

                    let idle_deadline = tokio::time::Instant::now() + TEXT_IDLE_FLUSH;
                    self.pending_preview = Some((index, idle_deadline));
                    // As for Codex, ordinary snapshots repeat at most 256 old
                    // bytes per new byte. Timer and boundary flushes are extra.
                    let growth = MINIMUM_GROWTH.max(published.div_ceil(SNAPSHOT_SCALE));
                    if published == 0 || bytes - published >= growth {
                        self.flush_preview().await?;
                    }
                }
            }
            "content_block_stop" => {
                self.flush_preview().await?;
                if let Some(input) = self
                    .tool_inputs
                    .get_mut(&self.stream_message)
                    .and_then(|inputs| inputs.get_mut(&index))
                {
                    input.active = false;
                }
            }
            "message_delta" if event["delta"]["stop_reason"].is_string() => {
                self.flush_preview().await?;
            }
            "message_stop" => {
                self.flush_preview().await?;
                if let Some(inputs) = self.tool_inputs.get_mut(&self.stream_message) {
                    for input in inputs.values_mut() {
                        input.active = false;
                    }
                }
            }
            _ => {}
        }
        self.report_tool_activity_change(was_active).await
    }

    async fn on_control_request(&mut self, value: &Value) -> Result<()> {
        let request = &value["request"];
        let request_id = value["request_id"].clone();
        let can_use_tool = request["subtype"] == "can_use_tool";
        if can_use_tool && request["tool_name"] == "AskUserQuestion" {
            return send(
                &mut self.stdin,
                control_response(
                    &request_id,
                    &json!({
                        "behavior": "deny",
                        "message": crate::chats::questions::NATIVE_DENIED,
                    }),
                ),
            )
            .await;
        }
        let name = text(request, "tool_name");
        let planning = self.plan["planning"] == true;
        let allowed = can_use_tool
            && if planning {
                plan_tool(self.plan, &self.plans, name, &request["input"])
            } else {
                allowed_tool(self.plan, name, &request["input"])
            };
        let response = if allowed {
            json!({ "behavior": "allow", "updatedInput": request["input"] })
        } else if planning && name == "ExitPlanMode" {
            // Approving would let Claude Code implement in this same turn.
            let message = if proposed_plan(&request["input"]).is_empty() {
                PLAN_MISSING
            } else {
                PLAN_RECORDED
            };
            json!({ "behavior": "deny", "message": message })
        } else if planning {
            json!({ "behavior": "deny", "message": PLAN_DENIED })
        } else {
            json!({ "behavior": "deny", "message": DENIED })
        };
        send(&mut self.stdin, control_response(&request_id, &response)).await
    }

    /// The messages a result settles. A result belongs to a turn, not one stdin message:
    /// Claude can merge prompts and emit unrelated results while resuming tasks.
    fn settled(&self, value: &Value) -> HashSet<String> {
        if value["user_message_uuids"].is_array() {
            return strings(&value["user_message_uuids"])
                .map(str::to_owned)
                .collect();
        }
        if let Some(id) = value["user_message_uuid"].as_str() {
            return HashSet::from([id.to_owned()]);
        }
        if value["origin"]["kind"] == "task-notification" {
            return HashSet::new();
        }
        self.consumed.clone()
    }

    async fn on_result(&mut self, value: &Value) -> Result<bool> {
        let result = text(value, "result");
        if value["is_error"] == true || value["subtype"] != "success" {
            if native_result_reports_disk_failure(value, self.plan["backend"] == "native") {
                return Err(Error::conflict(
                    "Claude Code reported a local disk error (ENOSPC or EDQUOT).",
                ));
            }
            // A refused start has no result text: its cause comes first in `errors`. Once the
            // session is open, that list holds internal diagnostics instead.
            let refusal = startup_error(value).filter(|_| !self.session_opened);
            let message = match refusal {
                _ if !result.is_empty() => result.to_owned(),
                Some(error) => format!("Claude Code could not start this turn: {error}"),
                None => "Claude Code could not complete this turn. Check sign-in, model access, or usage limits.".to_owned(),
            };
            // Claude Code said the usage limit stops requests, and refused the agent's request
            // for it: report it as such rather than leaving its wording to be recognized. A limit
            // it answered after (a limit on another model's window, or one a subagent hit), or
            // whose reset passed, does not explain the failure.
            let now = crate::config::now();
            if let Some(limit) = self.limit.as_ref().filter(|limit| {
                limit.blocks()
                    && self.api_error == "rate_limit"
                    && !self.answered
                    && limit.resets_at.is_none_or(|reset| reset > now)
            }) {
                self.emit(json!({
                    "type": "turn.failed",
                    "error": {
                        "message": message,
                        "code": "usage_limit_reached",
                        "window": limit.window,
                        "resetsAt": limit.resets_at,
                    },
                }))
                .await?;
            }
            return Err(Error::bad_gateway(message));
        }
        if compacting(self.plan) && self.compactions == 0 {
            // Claude Code answers `/compact` successfully even when it had nothing to compact.
            let message = if self.last.is_empty() {
                "Claude Code finished without compacting the conversation."
            } else {
                self.last.as_str()
            };
            return Err(Error::bad_gateway(message));
        }
        if !result.is_empty() && !compacting(self.plan) {
            self.last = result.into();
        }
        for id in self.settled(value) {
            let id = self.chat_id(&id).to_owned();
            if self.pending.remove(&id) {
                self.deliver(&id).await?;
            }
        }
        self.consumed.retain(|id| self.pending.contains(id));
        if let Some(replayed) = self.background_replayed.take() {
            self.settle_notifications(&replayed);
        } else if value["origin"]["kind"] == "task-notification" {
            // Older releases may return a notification result without its echo.
            self.awaiting_background
                .retain(|id| self.background.contains_key(id));
        }
        let waiting = !self.pending.is_empty()
            || !self.background.is_empty()
            || !self.awaiting_background.is_empty();
        if waiting {
            // A result without pending messages means the agent stopped responding
            // and now waits for its background tasks to notify it.
            if self.pending.is_empty() && !self.background.is_empty() {
                self.announce_waiting().await?;
            }
            return Ok(false);
        }
        self.finish_turn().await
    }

    async fn finish_turn(&mut self) -> Result<bool> {
        self.close_side_admission().await?;
        self.withdraw_sides().await?;
        if self.context_pending.is_some() {
            // Claude Code answers the compaction's context request after its result: wait
            // briefly for it so the run shows the compacted context.
            self.finishing = Some(tokio::time::Instant::now() + CONTEXT_REPORT_WAIT);
            return Ok(false);
        }
        self.complete().await?;
        Ok(true)
    }

    async fn complete(&mut self) -> Result<()> {
        // Native interruption can finish directly while waiting for a context report.
        self.flush_preview().await?;
        // A compaction has no reply to replay: a restart compacts again instead.
        if !compacting(self.plan) {
            let receipt = Receipt {
                message_id: self.initial_id.into(),
                delivered: self.delivery_order.clone(),
                text: self.last.clone(),
                item_id: self.last_id.clone(),
                proposals: self.proposals.clone(),
            };
            // Save the receipt before completion so restart cannot repeat a finished request.
            atomic_write(&self.receipt, &serde_json::to_vec(&receipt)?).await?;
        }
        atomic_write(Path::new(text(self.plan, "output")), self.last.as_bytes()).await?;
        self.emit(json!({ "type": "chat.question.closed" })).await?;
        self.emit(json!({ "type": "turn.completed" })).await
    }

    async fn interrupted(
        &mut self,
        stdout: &mut BufReader<ChildStdout>,
        buffer: &mut Vec<u8>,
    ) -> Result<()> {
        if self.plan["backend"] != "native" {
            return Err(Error::conflict(STOPPED));
        }
        // A final result may already be buffered behind an acknowledgement.
        // Drain complete frames to a quiet boundary. A truncated frame, EOF
        // or a stream that never settles cannot certify a pause.
        let deadline = tokio::time::Instant::now() + Duration::from_millis(500);
        loop {
            if self.finishing.is_some() {
                // Only an optional context estimate is still missing.
                return self.complete().await;
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(Error::conflict(STOPPED));
            }
            let bytes =
                match tokio::time::timeout(Duration::from_millis(30), stdout.fill_buf()).await {
                    Ok(bytes) => bytes?,
                    Err(_) if buffer.is_empty() => {
                        return Err(crate::coding_agent::stopped(409, STOPPED));
                    }
                    Err(_) => return Err(Error::conflict(STOPPED)),
                };
            let (count, complete) = take_line(bytes, buffer)?;
            stdout.consume(count);
            if complete && self.handle_line(buffer).await? {
                return Ok(());
            }
        }
    }

    async fn handle_line(&mut self, buffer: &mut Vec<u8>) -> Result<bool> {
        let value: Value = serde_json::from_slice(buffer)
            .map_err(|_| Error::bad_gateway("Claude Code returned an invalid streaming event."))?;
        buffer.clear();
        // Claude Code answers before it connects its MCP servers, and announces
        // the session once their lists are complete.
        if value["subtype"] != "init" {
            crate::performance::startup::phase("session_open");
        }
        self.handle(&value).await
    }

    /// The cause of a start Claude Code refused before it read all its input. The write
    /// to its stdin then failed, while its result still waits in its output.
    async fn refused_start(
        &mut self,
        stdout: &mut BufReader<ChildStdout>,
        buffer: &mut Vec<u8>,
    ) -> Option<Error> {
        loop {
            let (count, complete) = take_line(stdout.fill_buf().await.ok()?, buffer).ok()?;
            stdout.consume(count);
            if !complete {
                continue;
            }
            let value: Value = serde_json::from_slice(buffer).ok()?;
            buffer.clear();
            if value["subtype"] == "init" {
                return None;
            }
            if value["type"] == "result" && value["is_error"] == true {
                startup_error(&value)?;
                return self.on_result(&value).await.err();
            }
        }
    }

    async fn execute(
        &mut self,
        stdout: &mut BufReader<ChildStdout>,
        buffer: &mut Vec<u8>,
        mut auth: Option<&mut Client>,
        cancel: &CancellationToken,
    ) -> Result<()> {
        self.request_context().await?;
        self.submit_initial().await?;
        let mut publication = crate::chat_inbox::Publication::new(self.inbox);
        let mut timer = tokio::time::interval(Duration::from_millis(250));
        let next_sync = |auth: Option<&Client>| {
            tokio::time::Instant::now() + auth.map_or(Duration::ZERO, Client::next_sync)
        };
        let mut sync_at = next_sync(auth.as_deref());
        loop {
            // Reset on growth. A periodic flush would still repeat the entire
            // prefix indefinitely during a steady stream of small deltas.
            let flush_at = self.pending_preview.map(|(_, deadline)| deadline);
            tokio::select! {
                () = cancel.cancelled() => return self.interrupted(stdout, buffer).await,
                () = tokio::time::sleep_until(sync_at), if auth.is_some() => {
                    self.flush_preview().await?;
                    let client = auth.as_deref_mut().unwrap();
                    tokio::select! {
                        () = cancel.cancelled() => return self.interrupted(stdout, buffer).await,
                        result = client.sync() => result?,
                    }
                    sync_at = next_sync(auth.as_deref());
                }
                () = tokio::time::sleep_until(flush_at.unwrap_or_else(tokio::time::Instant::now)), if flush_at.is_some() => {
                    self.flush_preview().await?;
                }
                () = publication.changed(cancel), if self.finishing.is_none() => {
                    self.poll_inbox().await?;
                }
                _ = timer.tick() => {
                    if self.finish_after_report().await? {
                        return Ok(());
                    }
                    // A finished execution no longer takes messages.
                    if self.finishing.is_none() {
                        self.poll_inbox().await?;
                    }
                }
                bytes = stdout.fill_buf() => {
                    let (count, complete) = take_line(bytes?, buffer)?;
                    stdout.consume(count);
                    if !complete {
                        continue;
                    }
                    if self.handle_line(buffer).await? {
                        return Ok(());
                    }
                    // Claude Code reads its credential file again before each retry, and
                    // gives up within about two seconds. The login may have rotated since
                    // the last sync.
                    if std::mem::take(&mut self.credentials_refused) {
                        sync_at = tokio::time::Instant::now();
                    }
                }
            }
        }
    }
}

/// Whether Claude Code retries a request because Anthropic refused its access token.
fn refuses_credentials(status: &Value, reason: &Value) -> bool {
    status == 401 || reason == "authentication_failed"
}

/// Appends the next line's bytes to `buffer`. Answers how many bytes were read and whether
/// the line is complete.
fn take_line(bytes: &[u8], buffer: &mut Vec<u8>) -> Result<(usize, bool)> {
    if bytes.is_empty() {
        return Err(Error::bad_gateway(DISCONNECTED));
    }
    let end = bytes.iter().position(|b| *b == b'\n').map(|i| i + 1);
    let count = end.unwrap_or(bytes.len());
    if buffer.len() + count > MAX_LINE {
        return Err(Error::bad_gateway(
            "Claude response exceeded the supported limit.",
        ));
    }
    buffer.extend_from_slice(&bytes[..count]);
    Ok((count, end.is_some()))
}

/// The first entry of a result's `errors`: why Claude Code refused to start.
fn startup_error(result: &Value) -> Option<&str> {
    strings(&result["errors"])
        .map(str::trim)
        .find(|error| !error.is_empty())
}

fn native_result_reports_disk_failure(value: &Value, native: bool) -> bool {
    native
        && (crate::run_output::reports_disk_error(text(value, "result"), true, true)
            || strings(&value["errors"])
                .any(|error| crate::run_output::reports_disk_error(error, true, true)))
}

#[cfg(test)]
#[test]
fn claude_structured_terminal_disk_error_works_without_result_or_stderr() {
    let value = json!({
        "type": "result", "subtype": "error_during_execution", "is_error": true,
        "errors": ["EDQUOT: disk quota exceeded"],
    });
    assert!(native_result_reports_disk_failure(&value, true));
    assert!(!native_result_reports_disk_failure(&value, false));
}

/// The running Cairn program. On Linux this names its inode, which a workload
/// cannot replace at its path.
fn running_program() -> Result<String> {
    #[cfg(unix)]
    return Ok(format!("/proc/{}/exe", std::process::id()));
    #[cfg(windows)]
    std::env::current_exe()?
        .into_os_string()
        .into_string()
        .map_err(|_| Error::bad("Invalid executable path."))
}

fn prepare_stdio_tool_selections(plan: &mut Value) -> Result<Vec<tempfile::NamedTempFile>> {
    let Some(selections) = plan["claudeMcpSelections"].as_object().cloned() else {
        return Ok(Vec::new());
    };
    let mut files = Vec::new();
    for (name, selected) in selections {
        let server = &mut plan["claudeMcps"]["mcpServers"][&name];
        let executable = server["command"]
            .as_str()
            .ok_or_else(|| Error::bad("Missing selected MCP executable."))?
            .to_owned();
        let original_args = server["args"]
            .as_array()
            .ok_or_else(|| Error::bad("Missing selected MCP arguments."))?;
        let file = tempfile::NamedTempFile::new()?;
        serde_json::to_writer(file.as_file(), &selected)?;
        let selection = file
            .path()
            .to_str()
            .ok_or_else(|| Error::bad("MCP selection path is not representable."))?;
        let mut args = vec![
            json!("mcp-stdio-allowlist"),
            json!(selection),
            json!(executable),
        ];
        args.extend(original_args.iter().cloned());
        // Use the running, trusted Cairn inode in both guest and native execution.
        server["command"] = running_program()?.into();
        server["args"] = json!(args);
        files.push(file);
    }
    Ok(files)
}

#[cfg(test)]
#[test]
fn selected_mcp_commands_use_the_running_filter_and_original_arguments() {
    let mut plan = json!({
        "claudeMcpSelections": { "restricted": ["read"] },
        "claudeMcps": { "mcpServers": {
            "restricted": { "type": "stdio", "command": "fixture-mcp", "args": ["--help"] },
            "open": { "type": "stdio", "command": "public-mcp", "args": [] },
        }},
    });
    let files = prepare_stdio_tool_selections(&mut plan).unwrap();
    assert_eq!(files.len(), 1);
    let servers = &plan["claudeMcps"]["mcpServers"];
    assert_eq!(servers["open"]["command"], "public-mcp");
    let restricted = &servers["restricted"];
    assert_eq!(restricted["command"], running_program().unwrap());
    assert_eq!(
        restricted["args"],
        json!([
            "mcp-stdio-allowlist",
            files[0].path(),
            "fixture-mcp",
            "--help",
        ])
    );
    assert_eq!(
        std::fs::read_to_string(files[0].path()).unwrap(),
        r#"["read"]"#
    );
}

pub async fn run(
    config: &Config,
    mut plan: Value,
    events: mpsc::Sender<Value>,
    cancel: CancellationToken,
) -> Result<()> {
    let directory = std::env::var("CLAUDE_CONFIG_DIR")
        .map_or_else(|_| config.home.join(".claude"), PathBuf::from);
    let receipt = Path::new(text(&plan, "output")).with_extension("claude-receipt.json");
    let initial_id = text(&plan["execution"], "messageId").to_owned();
    if let Some(saved) = Receipt::read(&receipt, &initial_id).await {
        return saved.replay(&plan, &events).await;
    }

    if compacting(&plan) && !plan["sessionId"].is_string() {
        return Err(Error::conflict(
            "This conversation has no saved Claude Code session to compact.",
        ));
    }
    // Completed receipts above do not launch Claude and must remain replayable.
    if let Some(session) = plan["sessionId"].as_str() {
        validate_session_environment(&directory, session).await?;
    }
    // Claude acknowledges but does not execute UUIDs already in a resumed session.
    // Keep the durable chat ID while giving each continuation a fresh wire ID.
    let wire_id = if plan["sessionId"].is_string() {
        crate::config::id()
    } else {
        initial_id.clone()
    };
    let submission_path = Path::new(text(&plan, "output")).with_extension("claude-submission.json");
    let mut recovered = Vec::new();
    let submission = if plan["reconcileNativeInput"] == true {
        // Keep the original submission: a later recovery proves the same input.
        let saved = Submission::require_delivered(&submission_path, &directory, &plan).await?;
        if text(&plan, "nativeHistoryPrompt").is_empty() {
            return Err(Error::conflict(
                crate::worker::checkpoint::NativeResume::UNCERTAIN_MESSAGE,
            ));
        }
        recovered.clone_from(&saved.steering);
        Some(saved)
    } else if plan["backend"] == "native"
        && !compacting(&plan)
        && let Some(session) = plan["sessionId"].as_str()
    {
        let saved = Submission {
            message_id: initial_id.clone(),
            session_id: session.to_owned(),
            wire_id: wire_id.clone(),
            steering: Vec::new(),
        };
        saved.save(&submission_path).await?
    } else {
        None
    };
    // Native nodes put the writable secure store outside their journal, while
    // the full user/session directory stays durable. VM runs retain their home.
    let credentials = plan["claudeCredentialsDirectory"]
        .as_str()
        .map_or_else(|| directory.clone(), PathBuf::from);
    let mut auth = if plan["claudeManagedAuth"] == true {
        let mut client = Client::new(&credentials);
        client.sync().await?;
        Some(client)
    } else {
        None
    };
    // Linux limits each argument independently of the total command size. Keep
    // large skill instructions in a private file for this process's lifetime.
    let instructions = tempfile::NamedTempFile::new()?;
    tokio::fs::write(instructions.path(), text(&plan, "instructions")).await?;
    let _mcp_selections = prepare_stdio_tool_selections(&mut plan)?;
    let inbox = Path::new(text(&plan, "inputDirectory"));
    let initial_id = initial_id.as_str();

    let mut cmd = command(
        &config.claude_bin,
        &args(&plan, instructions.path()),
        &claude::environment(config, &directory),
        Some(Path::new(text(&plan, "cwd"))),
    );
    if auth.is_some() {
        cmd.env("CLAUDE_SECURESTORAGE_CONFIG_DIR", &credentials);
    }
    cmd.stdin(std::process::Stdio::piped());
    crate::platform::process::group(&mut cmd);
    crate::performance::startup::phase("engine_start");
    let mut child = cmd.spawn().map_err(|error| {
        Error::unavailable(format!(
            "Unable to start Claude Code: {error}. Check the server installation."
        ))
    })?;
    crate::platform::process::own(&child)?;
    let pid = child.id().unwrap();
    let stdin = Input::new(child.stdin.take().unwrap());
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut stderr = child.stderr.take().unwrap();
    // Classify fixed symptoms while keeping raw diagnostics inside the drain.
    let native_disk_diagnostics = plan["backend"] == "native";
    let (observed_disk_failure, confirmed_disk_failure) = watch::channel(None);
    let mut drain = tokio::spawn(async move {
        const NEEDLE: &[u8] = b"sandbox required but unavailable";
        let mut chunk = [0; 8192];
        let mut window = Vec::new();
        let mut sandbox_unavailable = false;
        let mut disk = crate::run_output::DiskErrorObservation::default();
        while let Ok(count) = stderr.read(&mut chunk).await
            && count > 0
        {
            if native_disk_diagnostics && let Some(at) = disk.push(&chunk[..count]) {
                observed_disk_failure.send_replace(Some(at));
            }
            window.extend_from_slice(&chunk[..count]);
            sandbox_unavailable |= window.windows(NEEDLE.len()).any(|bytes| bytes == NEEDLE);
            // Keep only enough bytes to match a phrase split across reads.
            let keep = window.len().saturating_sub(NEEDLE.len());
            window.drain(..keep);
        }
        observed_disk_failure.send_replace(disk.finish());
        sandbox_unavailable
    });
    let mut turn = Turn {
        plan: &plan,
        events,
        stdin,
        inbox,
        receipt,
        plans: directory.join("plans"),
        initial_id,
        wire_id,
        // The resumed session would run a message it already took during the turn.
        submitted: recovered
            .iter()
            .cloned()
            .chain([initial_id.to_owned()])
            .collect(),
        submission,
        submission_path,
        recovered,
        operational_notices: HashSet::new(),
        delivered: HashSet::new(),
        delivery_order: Vec::new(),
        proposal_request: None,
        pending: HashSet::from([initial_id.to_owned()]),
        consumed: HashSet::new(),
        wait_calls: HashMap::new(),
        deferred_wait: false,
        tools: HashMap::new(),
        subagents: HashMap::new(),
        settled: HashMap::new(),
        tasks: HashMap::new(),
        limit: None,
        resumed_by: HashMap::new(),
        called: HashMap::new(),
        answered: false,
        session_opened: false,
        api_error: String::new(),
        credentials_refused: false,
        tool_notices: HashSet::new(),
        streams: HashMap::new(),
        pending_preview: None,
        streamed_bytes: HashMap::new(),
        tool_inputs: HashMap::new(),
        unprojected_tools: HashMap::new(),
        blocks: HashMap::new(),
        completed_blocks: HashMap::new(),
        assistant_frames: HashSet::new(),
        stream_message: String::new(),
        last: String::new(),
        last_id: format!("{initial_id}-result"),
        proposals: Vec::new(),
        background: BTreeMap::new(),
        awaiting_background: HashSet::new(),
        background_replayed: None,
        waiting_for_background: false,
        context_requests: 0,
        context_measured: 0,
        context_pending: None,
        finishing: None,
        context_window: None,
        context: None,
        compaction: None,
        compactions: 0,
        compaction_attempts: 0,
        attempt: crate::config::id(),
        sides: HashMap::new(),
        side_available: false,
    };
    let mut buffer = Vec::new();
    let operation = turn
        .execute(&mut stdout, &mut buffer, auth.as_mut(), &cancel)
        .await;
    let stderr_cutoff = crate::run_output::disk_error_window(Instant::now());
    let refusal = if operation.is_err() && turn.stdin.closed && !turn.session_opened {
        let refusal = turn.refused_start(&mut stdout, &mut buffer);
        let refusal = tokio::time::timeout(Duration::from_secs(1), refusal);
        cancel.run_until_cancelled(refusal).await
    } else {
        None
    };
    // A disconnect or stop can leave a tail, including in the native drain.
    let operation = operation.and(turn.flush_preview().await);
    let closed = turn.close_side_admission().await;
    // Preserve an original stop/provider error while retiring admission before
    // the potentially slow child-group and stderr cleanup.
    let mut operation = operation.and(closed);
    if operation.as_ref().is_err_and(|error| {
        error.code.as_deref() == Some(crate::background_jobs::environment::ADAPTER_STOPPED)
    }) && child.try_wait()?.is_some()
    {
        operation = Err(Error::bad_gateway(DISCONNECTED));
    }
    // Closes Claude Code's stdin. Never signal an already reaped PID.
    drop(turn);
    if child.id().is_some() {
        stop(&mut child, pid).await;
    }
    let sandbox_unavailable = match tokio::time::timeout(Duration::from_secs(1), &mut drain).await {
        Ok(result) => result.unwrap_or_default(),
        Err(_) => {
            drain.abort();
            false
        }
    };
    let disk_failure = confirmed_disk_failure
        .borrow()
        .is_some_and(|at| at >= stderr_cutoff);
    if operation.is_err() && sandbox_unavailable {
        return Err(Error::unavailable(SANDBOX_UNAVAILABLE));
    }
    if !cancel.is_cancelled()
        && disk_failure
        && operation
            .as_ref()
            .is_err_and(|error| error.message == DISCONNECTED || error.is_internal())
    {
        return Err(Error::conflict(
            "Claude Code reported a local disk error (ENOSPC or EDQUOT).",
        ));
    }
    match refusal {
        Some(Ok(Some(refusal))) => operation.map_err(|_| refusal),
        _ => operation,
    }
}

/// Stops Claude Code's process group, forcefully after three seconds.
async fn stop(child: &mut tokio::process::Child, pid: u32) {
    crate::platform::process::interrupt_group(pid);
    if tokio::time::timeout(Duration::from_secs(3), child.wait())
        .await
        .is_err()
    {
        crate::platform::process::kill_group(pid);
        let _ = child.wait().await;
    }
}
