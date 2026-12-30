use super::{GEMINI, GOOGLE_CLOUD, failure, hook::Mode, turn};
use crate::coding_agent::generic_runtime;
use crate::platform::libc;
use crate::{
    attachments,
    coding_agent::acp::{Client, Message, PreparedRequest, RequestResult, SESSION_ID_MISMATCH},
    error::{Error, Result},
    rpc::jsonrpc::{self, ErrorObject},
    validation::text,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use regex::bytes::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, VecDeque},
    path::{Component, Path},
    sync::{Arc, LazyLock, Mutex},
    time::Duration,
};
use tokio::{
    process::{Child, ChildStdin},
    sync::Notify,
};

const NATIVE_WARNING: &str = "\n⚠ ";
const EXECUTOR_ERROR: &str = "agent executor error: ";
// agy 1.5.21 limits the raw worker record, including its header and newline.
const WORKER_RECORD_LIMIT: usize = 15_000;
const MAX_TOOL_STATE_BYTES: usize = 32 * 1024 * 1024;

static WORKER_LOG_HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?m)^[IWEF][0-9]{4} [0-9]{2}:[0-9]{2}:[0-9]{2}\.[0-9]+ +[0-9]+ ([^:\s]+):[0-9]+\] ",
    )
    .expect("valid Antigravity worker log header")
});

pub(super) fn args(mode: Mode) -> Vec<String> {
    let mut args: Vec<_> = [
        "acp",
        "--process-per-session",
        "--disable-telemetry",
        "--log-file",
        "/dev/stderr",
    ]
    .map(str::to_owned)
    .into();
    if !mode.tool_less() {
        // The native hook enforces the Plan allowlist even when agy skips its
        // own consent prompts. Cairn's MCP endpoint also enforces turn scope.
        args.push("--dangerously-skip-permissions".into());
    }
    args
}

pub(super) enum Event {
    Step(Value),
    Result {
        result: Value,
        diagnostic: Option<NativeWarning>,
        acknowledged: bool,
    },
}

pub(super) enum Compaction {
    Completed,
    Cancelled,
    Refused(Value),
}

pub(super) enum NativeWarning {
    Complete(String),
    Incomplete,
}

impl NativeWarning {
    /// Combines a warning with a later one from the same prompt. Repeated quota
    /// refusals can differ in their countdown, so the latest one applies.
    fn followed_by(self, later: Option<Self>) -> Self {
        let Some(later) = later else {
            return self;
        };
        let same = match (&self, &later) {
            (Self::Complete(first), Self::Complete(last)) => {
                first == last || (failure::reports_quota(first) && failure::reports_quota(last))
            }
            _ => false,
        };
        if same { later } else { Self::Incomplete }
    }
}

#[derive(Default)]
pub(super) struct CancellationDrain {
    pub admitted: bool,
    pub cancelled: bool,
    pub steps: Vec<Value>,
    pub overflow_steps: HashMap<i64, OverflowStep>,
    pub overflow_files: VecDeque<(i64, Value, usize)>,
    bytes: usize,
    file_bytes: usize,
}

pub(super) struct InterruptedPrompt {
    pub answers: Vec<(i64, String)>,
    pub cancelled_tools: Vec<Value>,
}

pub(super) struct OverflowStep {
    pub step: Value,
    pub compact: bool,
}

impl CancellationDrain {
    fn record_step(&mut self, mut step: Value) {
        self.admitted = true;
        let kind = text(&step, "step_type");
        if matches!(kind, "agent_response" | "checkpoint") {
            // Prompt.answer already contains answer chunks. Checkpoints only
            // establish admission and have no visible activity.
            return;
        }
        let index = step["step_index"].as_i64();
        let terminal_tool =
            kind == "tool" && matches!(text(&step, "state"), "DONE" | "ERROR" | "CANCELLED");
        let file_change = kind == "file_change";
        let bytes = step.to_string().len();
        if file_change
            && let Some(index) = index
            && let Some(position) = self
                .overflow_files
                .iter()
                .position(|(id, _, _)| *id == index)
        {
            let (_, _, old_size) = self.overflow_files.remove(position).unwrap();
            self.file_bytes -= old_size;
        }
        if self.steps.len() < 256 && self.bytes + bytes <= 8 * 1024 * 1024 {
            if let Some(index) = index {
                self.overflow_steps.remove(&index);
            }
            self.steps.push(step);
            self.bytes += bytes;
        } else if file_change
            && let Some(index) = index
            && bytes <= MAX_TOOL_STATE_BYTES
        {
            // File projections contain paths only. Keep the latest full path
            // set per item and evict old projections only at the aggregate cap.
            while self.file_bytes + bytes > MAX_TOOL_STATE_BYTES {
                let (_, _, old_size) = self.overflow_files.pop_front().unwrap();
                self.file_bytes -= old_size;
            }
            self.overflow_files.push_back((index, step, bytes));
            self.file_bytes += bytes;
        } else if terminal_tool && let Some(index) = index {
            // Keep one bounded terminal tool snapshot per item.
            let compact = bytes > 2048;
            if compact {
                compact_stop_tool(&mut step);
            }
            self.overflow_steps
                .insert(index, OverflowStep { step, compact });
        }
    }
}

fn compact_stop_tool(step: &mut Value) {
    if step["tool_name"].to_string().len() > 256 {
        step["tool_name"] = "Antigravity tool".into();
    }
    let info = &mut step["tool_info"];
    if info["parameters"].to_string().len() > 1024 {
        info["parameters"] = json!({});
    }
    info["output"] = Value::Null;
    info["error"] = Value::Null;
}

/// Translates Antigravity's ACP events into native steps for the same Cairn
/// receipt, delivery and provider-diagnostic handling as the headless adapter.
pub(super) struct Session {
    client: Client<ChildStdin>,
    catalog: Option<generic_runtime::ModelGuard>,
    catalog_secrets: Vec<String>,
    pub id: String,
    pub compact_available: bool,
    pending: Option<Prompt>,
    next_step: i64,
    stderr: Arc<WorkerStderr>,
    native_disk_diagnostics: bool,
    /// Whether agy keeps a prompt open until its `invoke_subagent` children end.
    pub settles_subagents: bool,
    /// Whether subagents can still work after the prompt that started them.
    lasting_subagents: bool,
}

/// The subprocess stderr pipe corroborates native warnings rendered into ACP
/// text. Workload files and uncorroborated model output carry no authority.
#[derive(Default)]
pub(super) struct WorkerStderr {
    capture: Mutex<StderrLines>,
    changed: Notify,
}

#[derive(Default)]
struct StderrLines {
    lines: VecDeque<Vec<u8>>,
    bytes: usize,
    /// Whether the last line belongs to an executor error record.
    in_error: bool,
    /// Whether executor errors exceeded the limit.
    lost: bool,
}

struct WorkerError {
    message: Vec<u8>,
    capped: bool,
    /// Another record follows, so no line of this one is still in the pipe.
    closed: bool,
}

/// Executor errors in the order the worker logged them.
type WorkerErrors = Vec<WorkerError>;

impl WorkerStderr {
    /// Keeps executor error records only, so other output cannot displace them.
    pub fn record(&self, line: &[u8]) {
        const LIMIT: usize = 128 * 1024;
        if line.trim_ascii_start().starts_with(b"AGY_ERROR:") {
            return;
        }
        let mut capture = self.capture.lock().unwrap();
        let mut line = line.to_vec();
        if let Some(header) = WORKER_LOG_HEADER.find(&line).filter(|h| h.start() == 0) {
            let was_error = capture.in_error;
            capture.in_error = executor_error_record(&line).is_some();
            if !capture.in_error {
                if !was_error {
                    return;
                }
                // The next header shows where the error record ends.
                line = [header.as_bytes(), b"\n"].concat();
            }
        } else if !capture.in_error {
            return;
        }
        let size = line.len();
        while capture.bytes.saturating_add(size) > LIMIT {
            capture.lost = true;
            let Some(discarded) = capture.lines.pop_front() else {
                return;
            };
            capture.bytes -= discarded.len();
        }
        capture.lines.push_back(line);
        capture.bytes += size;
        self.changed.notify_one();
    }

    fn reset(&self) {
        *self.capture.lock().unwrap() = StderrLines::default();
    }

    fn lost(&self) -> bool {
        self.capture.lock().unwrap().lost
    }

    fn errors(&self) -> WorkerErrors {
        let log: Vec<u8> = self
            .capture
            .lock()
            .unwrap()
            .lines
            .iter()
            .flatten()
            .copied()
            .collect();
        let mut errors = WorkerErrors::new();
        collect_worker_errors(&log, &mut errors);
        errors
    }

    async fn executor_errors(
        &self,
        text: &[DeferredText],
        subagents: bool,
        wait: Duration,
    ) -> WorkerErrors {
        let mut expected = HashMap::<&str, usize>::new();
        for chunk in text {
            if let DeferredText::Warning(delta) = chunk
                && let Some(warning) = executor_warning(delta)
            {
                *expected.entry(warning).or_default() += 1;
            }
        }
        // A presented warning cannot show whether its record is complete.
        let presented = text
            .iter()
            .any(|chunk| matches!(chunk, DeferredText::Presented(_)));
        let total = expected.values().sum::<usize>() + usize::from(presented || text.is_empty());
        // The two subprocess pipes are drained independently. A reply can
        // arrive just before the corresponding stderr records are read.
        tokio::time::timeout(wait, async {
            loop {
                let changed = self.changed.notified();
                let errors = self.errors();
                let matched = expected.iter().all(|(warning, count)| {
                    let seen = errors
                        .iter()
                        .filter(|error| error.message == warning.as_bytes());
                    seen.count() >= *count
                });
                // With subagents, an earlier record can be from one of them.
                let complete =
                    !presented || (!subagents && errors.last().is_some_and(|error| error.closed));
                if matched && complete && errors.len() >= total {
                    return errors;
                }
                changed.await;
            }
        })
        .await
        .unwrap_or_else(|_| self.errors())
    }
}

struct Prompt {
    id: u64,
    answer: String,
    answer_step: Option<i64>,
    /// Byte offsets of tool calls that may have interrupted a credential.
    pending_boundaries: Vec<usize>,
    answer_bytes: usize,
    closed_answer: bool,
    last_answer: String,
    cancelling: bool,
    cancelled_answers: Vec<(i64, String)>,
    tools: HashMap<String, ToolCall>,
    active_tool_bytes: usize,
    terminal_tool_bytes: usize,
    deferred_text: Vec<DeferredText>,
    deferred_bytes: usize,
    /// Subagents share the worker log, and can wake the main agent after a
    /// provider error ended its own work.
    subagents: bool,
    /// A summary has no answer text, and must release the worker promptly.
    compacting: bool,
}

impl Prompt {
    fn total_answer_bytes(&self) -> usize {
        self.answer_bytes
            .saturating_add(self.answer.len())
            .saturating_add(self.deferred_bytes)
    }

    fn append_answer(&mut self, delta: &str, next_step: &mut i64) -> Option<Value> {
        // Separate replies written after tool calls without carrying
        // over agy's inter-step blank lines into the next bubble.
        let delta = if self.answer.is_empty() && self.closed_answer {
            let stripped = delta.trim_start_matches(['\r', '\n']);
            self.answer_bytes = self
                .answer_bytes
                .saturating_add(delta.len() - stripped.len());
            stripped
        } else {
            delta
        };
        if delta.is_empty() {
            return None;
        }

        self.answer.push_str(delta);
        let step = *self.answer_step.get_or_insert_with(|| {
            *next_step += 1;
            *next_step
        });
        Some(answer_step(step, "ACTIVE", delta))
    }

    /// Without subagents, agy ends the prompt after a presented warning. Later
    /// output proves that a lone candidate was answer text, so show it.
    fn release_presented(&mut self, next_step: &mut i64) -> Option<Value> {
        if self.subagents {
            return None;
        }
        let [DeferredText::Presented(delta)] = self.deferred_text.as_mut_slice() else {
            return None;
        };
        let delta = std::mem::take(delta);
        self.deferred_text.clear();
        self.deferred_bytes -= delta.len();
        self.append_answer(&delta, next_step)
    }

    fn close_answer(&mut self) -> Option<Value> {
        if self.answer.is_empty() || !self.deferred_text.is_empty() {
            return None;
        }
        let step = self.answer_step.take()?;
        let text = std::mem::take(&mut self.answer);
        self.answer_bytes = self.answer_bytes.saturating_add(text.len());
        self.closed_answer = true;
        let trimmed = text.trim_end();
        if !trimmed.is_empty() {
            self.last_answer = trimmed.to_owned();
        }
        if self.cancelling {
            self.cancelled_answers.push((step, text));
        }
        Some(answer_step(step, "DONE", ""))
    }

    fn tool_boundary(&mut self, secrets: &[String]) -> Option<Value> {
        if self.pending_boundaries.is_empty()
            && generic_runtime::secret_prefix(self.answer.trim_end(), secrets).is_none()
        {
            return self.close_answer();
        }
        if self.pending_boundaries.last() != Some(&self.answer.len()) {
            self.pending_boundaries.push(self.answer.len());
        }
        None
    }

    /// Only join replies across a tool when a credential actually crosses it.
    /// Until the suffix is unambiguous, leave the original preview unchanged.
    fn resolve_boundaries(
        &mut self,
        secrets: &[String],
        next_step: &mut i64,
        finished: bool,
    ) -> Vec<Event> {
        let Some(&first) = self.pending_boundaries.first() else {
            return Vec::new();
        };
        let mut separate = Vec::new();
        for &boundary in &self.pending_boundaries {
            let (before, after) = self.answer.split_at(boundary);
            let mut pending = false;
            let joined = secrets.iter().any(|secret| {
                let start = before.ceil_char_boundary(before.len().saturating_sub(secret.len()));
                before[start..].char_indices().any(|(offset, _)| {
                    let Some(rest) = secret.strip_prefix(&before[start + offset..]) else {
                        return false;
                    };
                    pending |= rest.starts_with(after);
                    !rest.is_empty() && after.starts_with(rest)
                })
            });
            if !joined {
                if pending && !finished {
                    return Vec::new();
                }
                separate.push(boundary - first);
            }
        }
        self.pending_boundaries.clear();
        let tail = self.answer.split_off(first);
        let mut events = Vec::new();
        let mut offset = 0;
        for end in separate {
            events.extend(
                self.append_answer(&tail[offset..end], next_step)
                    .map(Event::Step),
            );
            events.extend(self.close_answer().map(Event::Step));
            offset = end;
        }
        events.extend(
            self.append_answer(&tail[offset..], next_step)
                .map(Event::Step),
        );
        events
    }

    fn final_response(&self) -> &str {
        let trimmed = self.answer.trim_end();
        if !trimmed.is_empty() {
            trimmed
        } else {
            &self.last_answer
        }
    }

    fn settle_tools(&mut self, catalog: bool) -> Vec<Value> {
        std::mem::take(&mut self.tools)
            .into_values()
            .filter_map(|mut tool| {
                if matches!(
                    text(&tool.fields, "status"),
                    "completed" | "failed" | "cancelled"
                ) {
                    return None;
                }
                tool.fields["status"] = "cancelled".into();
                Some(tool_step(tool.index, &tool.fields, false, catalog))
            })
            .collect()
    }
}

struct ToolCall {
    index: i64,
    fields: Value,
    bytes: usize,
    retained_details: bool,
    file_changes: Option<[u8; 32]>,
}

enum DeferredText {
    Literal(String),
    /// Repeats the executor error that the worker logged.
    Warning(String),
    /// agy 1.6.3 can replace that error with a message for the user, such as
    /// "You have exhausted your quota on this model."
    Presented(String),
}

fn offers_compaction(message: &Message, id: &str) -> Option<bool> {
    let Message::Update {
        session_id, update, ..
    } = message
    else {
        return None;
    };
    if session_id != id || update["sessionUpdate"] != "available_commands_update" {
        return None;
    }
    Some(
        update["availableCommands"]
            .as_array()?
            .iter()
            .any(|command| command["name"] == "compact"),
    )
}

impl Session {
    pub async fn open_catalog(
        child: &mut Child,
        plan: &Value,
        launch: &generic_runtime::Started,
        previous: &str,
    ) -> Result<Self> {
        let (client, id) = generic_runtime::open(child, plan, launch, previous).await?;
        Ok(Self {
            client,
            catalog: Some(generic_runtime::ModelGuard::new(&launch.launch)),
            catalog_secrets: launch.secrets.clone(),
            id,
            compact_available: false,
            pending: None,
            next_step: 0,
            stderr: Arc::default(),
            native_disk_diagnostics: false,
            settles_subagents: false,
            lasting_subagents: false,
        })
    }

    pub async fn open(
        child: &mut Child,
        plan: &Value,
        credentials: &Value,
        mode: Mode,
        previous: &str,
        stderr: Arc<WorkerStderr>,
    ) -> Result<Self> {
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| Error::bad_gateway("Missing Antigravity input pipe."))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| Error::bad_gateway("Missing Antigravity output pipe."))?;
        let mut client = Client::new(stdin, stdout, |method, params| async move {
            reject_request(&method, &params)
        });
        client.initialize(&json!({})).await?;
        crate::performance::startup::phase("session_open");
        // A consumer lease is already written to the private native HOME.
        // Calling authenticate for it would start a fresh browser sign-in.
        let auth_method = match text(credentials, "kind") {
            GEMINI => Some("gemini-api-key"),
            GOOGLE_CLOUD => Some("agent-platform"),
            _ => None,
        };
        if let Some(method) = auth_method {
            client
                .call("authenticate", json!({ "methodId": method }))
                .await?;
        }
        let cwd = Path::new(text(plan, "cwd"));
        // The private native MCP configuration preserves enabledTools as well
        // as headers. No MCP servers are sent over ACP.
        // session/new can advertise its commands before returning the new ID.
        let mut advertised = None;
        let opened = if mode == Mode::Side {
            client.fork_or_resume_copy(cwd, previous).await
        } else {
            let saved = (!previous.is_empty()).then_some(previous);
            client
                .open(cwd, saved, json!([]), |event| {
                    if let Message::Update { session_id, .. } = &event
                        && let Some(supported) = offers_compaction(&event, session_id)
                    {
                        advertised = Some((session_id.clone(), supported));
                    }
                })
                .await
        };
        let session = opened.map_err(|error| match error.code.as_deref() {
            Some("acp_-32000") => Error::conflict(
                "Antigravity could not use this account. Reconnect it or update its credentials in Connections.",
            ),
            Some("acp_-32002" | SESSION_ID_MISMATCH) if !previous.is_empty() => {
                turn::unavailable_session()
            }
            _ => error,
        })?;
        let id = turn::conversation_id(text(&session, "sessionId"))?.to_owned();
        let mut compact_available = advertised
            .filter(|(owner, _)| owner == &id)
            .map(|(_, supported)| supported);
        let mut observe_commands = |event| {
            if let Some(supported) = offers_compaction(&event, &id) {
                compact_available = Some(supported);
            }
        };
        let model = text(plan, "antigravityModel");
        if !super::valid_slug(model) {
            return Err(Error::bad("Choose an Antigravity model."));
        }
        let model_unavailable = || {
            Error::conflict(
                "The Antigravity ACP session does not offer the requested model or reasoning level.",
            )
        };
        if let Some(models) = session["models"]["availableModels"].as_array()
            && !models.is_empty()
            && !models.iter().any(|entry| entry["modelId"] == model)
        {
            return Err(model_unavailable());
        }
        if model != text(&session["models"], "currentModelId") {
            client
                .call_observing(
                    "session/set_model",
                    json!({ "sessionId": id, "modelId": model }),
                    &mut observe_commands,
                )
                .await
                .map_err(|error| {
                    if error.code.as_deref() == Some(crate::run_output::NATIVE_DISK_FAILURE_CODE) {
                        error
                    } else {
                        model_unavailable()
                    }
                })?;
        }
        let compacting = mode == Mode::Compact;
        let mode = if mode == Mode::Plan {
            "plan"
        } else {
            "default"
        };
        if mode != text(&session["modes"], "currentModeId") {
            client
                .call_observing(
                    "session/set_mode",
                    json!({ "sessionId": id, "modeId": mode }),
                    &mut observe_commands,
                )
                .await?;
        }
        if compacting {
            // agy can advertise commands immediately before or after resume.
            // Never send a slash command as ordinary model input on old nodes.
            let supported = tokio::time::timeout(Duration::from_secs(5), async {
                while compact_available.is_none() {
                    let Some(event) = client.receive().await? else {
                        break;
                    };
                    compact_available = offers_compaction(&event, &id);
                    if let Message::Request { id, method, params } = event {
                        client.respond(id, method, params).await?;
                    }
                }
                Ok::<_, Error>(compact_available == Some(true))
            })
            .await
            .unwrap_or(Ok(false))?;
            if !supported {
                return Err(Error::conflict(
                    "This Antigravity session does not offer context compaction.",
                ));
            }
        }
        Ok(Self {
            client,
            catalog: None,
            catalog_secrets: Vec::new(),
            id,
            compact_available: compact_available == Some(true),
            pending: None,
            next_step: 0,
            stderr,
            native_disk_diagnostics: plan["backend"] == "native",
            settles_subagents: true,
            lasting_subagents: false,
        })
    }

    /// Only the explicit operation may issue /compact. A successful summary
    /// produces billed output but no assistant text. A bare end_turn can also
    /// accompany provider failures, so neither signal alone is sufficient.
    pub async fn compact(
        &mut self,
        errors: &mut tokio::sync::mpsc::Receiver<turn::ProviderDiagnostic>,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Result<Compaction> {
        let request = self.client.prepare_prompt(
            &self.id,
            vec![json!({ "type": "text", "text": "/compact" })],
        )?;
        // Discard setup diagnostics before correlating the single prompt.
        while errors.try_recv().is_ok() {}
        self.dispatch(request).await?;
        if let Some(prompt) = &mut self.pending {
            prompt.compacting = true;
        }
        let mut cancelling = false;
        let mut unexpected_activity = false;
        loop {
            // Keep reading the same request after cancellation. A successful
            // summary can race the notification, even if stdin already closed.
            let message = tokio::select! {
                biased;
                () = cancel.cancelled(), if !cancelling => {
                    cancelling = true;
                    let _ = self.client.cancel(&self.id).await;
                    continue;
                }
                received = self.receive() => received?,
            };
            let Some(message) = message else {
                return Err(Error::bad_gateway(
                    "Antigravity closed during context compaction.",
                ));
            };
            let cancelled = cancelling
                && matches!(&message, Message::Reply { result: Ok(reply), .. }
                if reply["stopReason"] == "cancelled");
            let summarized = matches!(&message, Message::Reply { result: Ok(reply), .. }
                if reply["usage"]["outputTokens"].as_u64().is_some_and(|tokens| tokens > 0));
            let mut events = self.events(message).await?;
            // events validates the reply ID against the pending request.
            if cancelled {
                return Ok(Compaction::Cancelled);
            }
            // A warning may be streamed before the reply. Drain through
            // the correlated result but never present activity as a summary.
            unexpected_activity |= events.iter().any(|event| matches!(event, Event::Step(_)));
            if let Some(Event::Result {
                result, diagnostic, ..
            }) = events.last_mut()
            {
                // Compaction owns a single-use worker. After the correlated reply,
                // send EOF so it can flush diagnostics and exit within the stop
                // budget. Keep reading stderr until EOF or the usual deadline.
                self.client.close_output();
                let (native, confirmed) =
                    turn::acp_diagnostic(result, diagnostic.take(), errors).await;
                if confirmed {
                    let error = super::failure::normalize(
                        native.as_ref(),
                        text(result, "error"),
                        true,
                        super::failure::Recovery::Manual,
                    );
                    return Ok(Compaction::Refused(error));
                }
                if summarized
                    && !unexpected_activity
                    && result["status"] == "SUCCESS"
                    && text(result, "response").is_empty()
                {
                    return Ok(Compaction::Completed);
                }
                return Err(Error::bad_gateway(
                    "Antigravity did not confirm context compaction.",
                ));
            }
        }
    }

    pub async fn prepare_prompt(
        &mut self,
        body: &str,
        attachments: &Value,
        inbox: &Path,
    ) -> Result<PreparedRequest> {
        if self.pending.is_some() {
            return Err(Error::conflict(
                "Antigravity already has an active ACP prompt.",
            ));
        }
        let input = attachments::input(body, attachments, inbox);
        let mut prompt = Vec::new();
        for part in input.as_array().into_iter().flatten() {
            if part["type"] == "text" {
                let mut value = text(part, "text").to_owned();
                if prompt.is_empty() && value.trim_start().starts_with('/') {
                    // ACP accepts native slash commands. Cairn chat messages
                    // remain user text, including in protected plan turns.
                    value = format!("User message:\n{value}");
                }
                if !value.is_empty() {
                    prompt.push(json!({ "type": "text", "text": value }));
                }
            }
        }
        let capabilities = self.client.prompt_capabilities();
        let mut remaining = attachments::MAX_FILE;
        for attachment in attachments.as_array().into_iter().flatten() {
            if let Some((block, size)) =
                attachment_block(attachment, inbox, remaining, capabilities).await
            {
                remaining -= size;
                prompt.push(block);
            }
        }
        if prompt.is_empty() {
            return Err(Error::bad("Give Antigravity a message or attachment."));
        }
        self.client.prepare_prompt(&self.id, prompt)
    }

    pub async fn dispatch(&mut self, prompt: PreparedRequest) -> Result<()> {
        self.stderr.reset();
        let id = self.client.dispatch(prompt).await?;
        if let Some(guard) = &mut self.catalog {
            guard.begin_stream();
        }
        self.pending = Some(Prompt {
            id,
            answer: String::new(),
            answer_step: None,
            pending_boundaries: Vec::new(),
            answer_bytes: 0,
            closed_answer: false,
            last_answer: String::new(),
            cancelling: false,
            cancelled_answers: Vec::new(),
            tools: HashMap::new(),
            active_tool_bytes: 0,
            terminal_tool_bytes: 0,
            deferred_text: Vec::new(),
            deferred_bytes: 0,
            subagents: self.lasting_subagents,
            compacting: false,
        });
        Ok(())
    }

    pub async fn cancel(&mut self, drain: &mut CancellationDrain) {
        let Some(pending) = &mut self.pending else {
            return;
        };
        pending.cancelling = true;
        let prompt_id = pending.id;
        let mut writable = self.client.cancel(&self.id).await.is_ok();
        // Let agy commit its interrupted session before the owner stops it.
        // Its stdout can still contain replies after it closes stdin.
        while let Ok(Some(message)) = self.client.receive().await {
            match message {
                Message::Reply { id, result } if id == prompt_id => {
                    // This proof is independent of stderr and survives a slow
                    // or missing diagnostic record.
                    if let Ok(result) = result
                        && let Ok((_, _, acknowledged)) = prompt_stop(&result)
                    {
                        drain.admitted |= acknowledged;
                        // A terminal result can overtake session/cancel. It
                        // proves admission but never authorizes another prompt.
                        drain.cancelled = result["stopReason"] == "cancelled";
                    }
                    return;
                }
                Message::Request { id, method, params } if writable => {
                    let reply = if method == "session/request_permission" {
                        let result = Ok(json!({ "outcome": { "outcome": "cancelled" } }));
                        self.client.reply(id, result).await
                    } else {
                        self.client.respond(id, method, params).await
                    };
                    writable = reply.is_ok();
                }
                Message::Request { .. } => {}
                message => {
                    let Ok(events) = self.events(message).await else {
                        return;
                    };
                    for event in events {
                        if let Event::Step(step) = event {
                            drain.record_step(step);
                        }
                    }
                }
            }
        }
    }

    pub async fn finish_interrupted_prompt(&mut self) -> Option<InterruptedPrompt> {
        let mut prompt = self.pending.take()?;
        let (delta, _) = self
            .flush_deferred_text(&mut prompt, Duration::from_millis(100), None)
            .await;
        prompt.answer.push_str(&delta);
        let cancelled_tools = prompt.settle_tools(self.catalog.is_some());
        let mut answers = std::mem::take(&mut prompt.cancelled_answers);
        if !prompt.answer.is_empty() {
            let step = prompt.answer_step.unwrap_or_else(|| {
                self.next_step += 1;
                self.next_step
            });
            answers.push((step, prompt.answer));
        }
        Some(InterruptedPrompt {
            answers,
            cancelled_tools,
        })
    }

    /// Resolves deferred warnings against the worker log. `completed` is the
    /// reply of a prompt that agy reported as successful.
    async fn flush_deferred_text(
        &mut self,
        prompt: &mut Prompt,
        wait: Duration,
        completed: Option<&Value>,
    ) -> (String, Option<NativeWarning>) {
        if self.catalog.is_some() || (prompt.deferred_text.is_empty() && completed.is_none()) {
            return (String::new(), None);
        }
        let mut errors = self
            .stderr
            .executor_errors(&prompt.deferred_text, prompt.subagents, wait)
            .await;
        let mut refusal = None;
        // A terminal warning follows model text. One observed log record
        // corroborates one chunk, even for identical text.
        for chunk in prompt.deferred_text.iter_mut().rev() {
            if let DeferredText::Warning(delta) = chunk
                && let Some(warning) = executor_warning(delta)
                && let Some(matched) = take_worker_warning(&mut errors, warning)
            {
                refusal = Some(matched.followed_by(refusal));
                delta.clear();
            }
        }
        // A presented warning hides the provider details. The errors logged
        // for this prompt still have them.
        let candidates = if prompt.subagents { usize::MAX } else { 1 };
        for chunk in prompt.deferred_text.iter_mut().rev().take(candidates) {
            if let DeferredText::Presented(delta) = chunk
                && let Some(warning) = take_presented_warning(&mut errors, delta, prompt.subagents)
            {
                refusal = Some(warning.followed_by(refusal));
                delta.clear();
            }
        }
        if refusal.is_none()
            && let Some(reply) = completed
        {
            let ends_with_warning = matches!(
                prompt.deferred_text.last(),
                Some(DeferredText::Warning(_) | DeferredText::Presented(_))
            );
            // Every model response has usage. Without it, a missing record
            // cannot prove that this is answer text.
            let unverifiable = ends_with_warning && !reply["usage"].is_object();
            // An unclaimed error means agy reported it in an unknown format,
            // unless a subagent failed and the main agent still answered.
            let answered = prompt.deferred_text.is_empty() && !prompt.answer.trim().is_empty();
            let logged = !errors.is_empty() || self.stderr.lost();
            let unclaimed = logged && !(prompt.subagents && answered);
            if unverifiable || unclaimed {
                refusal = Some(NativeWarning::Incomplete);
            }
        }
        let text = std::mem::take(&mut prompt.deferred_text)
            .into_iter()
            .map(|chunk| match chunk {
                DeferredText::Literal(delta)
                | DeferredText::Warning(delta)
                | DeferredText::Presented(delta) => delta,
            })
            .collect();
        (text, refusal)
    }

    pub async fn receive(&mut self) -> Result<Option<Message>> {
        self.client.receive().await
    }

    pub fn admits_before_diagnostics(&self, message: &Message) -> bool {
        let Message::Reply {
            id,
            result: Ok(result),
        } = message
        else {
            return false;
        };
        self.pending.as_ref().is_some_and(|prompt| prompt.id == *id)
            && explicit_terminal_stop(result)
    }

    pub async fn events(&mut self, message: Message) -> Result<Vec<Event>> {
        if self.catalog.is_none()
            && let Some(supported) = offers_compaction(&message, &self.id)
        {
            self.compact_available = supported;
        }
        match message {
            Message::Request { id, method, params }
                if self.catalog.is_some()
                    && method == "session/request_permission"
                    && self.pending.as_ref().is_some_and(|p| !p.cancelling) =>
            {
                let outcome = generic_runtime::permission(&self.id, &params);
                self.client.reply(id, Ok(outcome)).await?;
            }
            Message::Request { id, method, params } => {
                self.client.respond(id, method, params).await?;
            }
            Message::Update {
                session_id,
                mut update,
                metadata,
            } if session_id == self.id => {
                let Some(prompt) = &mut self.pending else {
                    return Ok(Vec::new());
                };
                let reset = self.catalog.is_some()
                    && [&update["_meta"], &metadata]
                        .iter()
                        .any(|meta| meta["retry"] == true && meta["reset"] == true);
                if let Some(guard) = &mut self.catalog {
                    if reset {
                        guard.begin_stream();
                    }
                    guard.observe(&update)?;
                }
                let step = match text(&update, "sessionUpdate") {
                    "agent_message_chunk" => {
                        let content = &update["content"];
                        let kind = content["type"]
                            .as_str()
                            .filter(|kind| !kind.is_empty())
                            .ok_or_else(|| {
                                Error::bad_gateway(
                                    "Antigravity returned an invalid ACP message chunk.",
                                )
                            })?;
                        if kind != "text" {
                            // Cairn renders text here, but any returned content
                            // establishes activity before a terminal refusal.
                            return Ok(vec![Event::Step(json!({ "step_type": "checkpoint" }))]);
                        }
                        let delta = content["text"].as_str().ok_or_else(|| {
                            Error::bad_gateway("Antigravity returned an invalid ACP text chunk.")
                        })?;
                        if delta.is_empty() {
                            return Ok(Vec::new());
                        }
                        if prompt.total_answer_bytes().saturating_add(delta.len())
                            > turn::ANSWER_LIMIT
                        {
                            return Err(Error::bad_gateway(
                                "Antigravity response exceeded the supported limit.",
                            ));
                        }
                        if let Some(&boundary) = prompt.pending_boundaries.first() {
                            if reset {
                                prompt.answer_bytes += prompt.answer.len() - boundary;
                                prompt.answer.truncate(boundary);
                                prompt.pending_boundaries.truncate(1);
                            }
                            prompt.answer.push_str(delta);
                            return Ok(prompt.resolve_boundaries(
                                &self.catalog_secrets,
                                &mut self.next_step,
                                false,
                            ));
                        }
                        // Gemini marks the first replacement chunk after a
                        // native retry. Replace the active answer in both the
                        // stream and the durable response, keeping its item ID.
                        if reset {
                            prompt.answer_bytes += prompt.answer.len();
                            prompt.answer.clear();
                        }
                        let released = prompt.release_presented(&mut self.next_step);
                        let warning = if self.catalog.is_some() {
                            None
                        } else if executor_warning(delta).is_some() {
                            Some(DeferredText::Warning(delta.into()))
                        } else if presented_warning(delta) {
                            Some(DeferredText::Presented(delta.into()))
                        } else {
                            None
                        };
                        let step = if let Some(warning) = warning {
                            prompt.deferred_bytes += delta.len();
                            prompt.deferred_text.push(warning);
                            None
                        } else if prompt.deferred_text.is_empty() {
                            let mut step = prompt.append_answer(delta, &mut self.next_step);
                            if reset && let Some(step) = &mut step {
                                step["replace_answer"] = true.into();
                            }
                            step
                        } else {
                            // Keep succeeding text in order until the worker
                            // log can distinguish answer text from a refusal.
                            prompt.deferred_bytes += delta.len();
                            if let Some(DeferredText::Literal(previous)) =
                                prompt.deferred_text.last_mut()
                            {
                                previous.push_str(delta);
                            } else {
                                prompt
                                    .deferred_text
                                    .push(DeferredText::Literal(delta.into()));
                            }
                            // Literal text proves admission even while its
                            // display waits behind a possible diagnostic.
                            Some(json!({ "step_type": "checkpoint" }))
                        };
                        return Ok(released.into_iter().chain(step).map(Event::Step).collect());
                    }
                    "tool_call" | "tool_call_update" => {
                        let id = text(&update, "toolCallId");
                        if id.is_empty() || id.len() > 256 {
                            return Err(Error::bad_gateway(
                                "Antigravity returned an invalid tool call ID.",
                            ));
                        }
                        // ACP tool details can contain credentials and arbitrary command
                        // output. For catalog agents retain only typed activity, never
                        // project native arguments or transcripts into the timeline.
                        if self.catalog.is_some() {
                            update = generic_runtime::tool_activity(&update);
                        }
                        let id = text(&update, "toolCallId");
                        let new_tool = !prompt.tools.contains_key(id);
                        if prompt.tools.len() >= 16_384 && new_tool {
                            return Err(Error::bad_gateway(
                                "Antigravity returned too many tool calls.",
                            ));
                        }
                        let released = new_tool
                            .then(|| prompt.release_presented(&mut self.next_step))
                            .flatten();
                        let tool = prompt.tools.entry(id.into()).or_insert_with(|| {
                            self.next_step += 1;
                            ToolCall {
                                index: self.next_step,
                                fields: json!({}),
                                bytes: 0,
                                retained_details: true,
                                file_changes: None,
                            }
                        });
                        let call = &mut tool.fields;
                        let was_terminal =
                            matches!(text(call, "status"), "completed" | "failed" | "cancelled");
                        if was_terminal {
                            update["status"] = call["status"].clone();
                            if !updates_tool_activity(&update) || !tool.retained_details {
                                // Diff-only updates still need the completed tool's
                                // name, target path and create-only flags.
                                let metadata: &Value = if tool.retained_details {
                                    call
                                } else {
                                    if update["kind"].is_null() && call["kind"] == "delete" {
                                        update["kind"] = "delete".into();
                                    }
                                    &update
                                };
                                return Ok(file_changes(
                                    tool.index,
                                    metadata,
                                    &update["content"],
                                    &mut tool.file_changes,
                                )
                                .into_iter()
                                .map(Event::Step)
                                .collect());
                            }
                            prompt.terminal_tool_bytes -= tool.bytes;
                        } else {
                            prompt.active_tool_bytes -= tool.bytes;
                        }
                        for (name, value) in update.as_object().into_iter().flatten() {
                            if !value.is_null() {
                                call[name] = value.clone();
                            }
                        }
                        let terminal =
                            matches!(text(call, "status"), "completed" | "failed" | "cancelled");
                        if !terminal {
                            tool.bytes = call.to_string().len();
                            prompt.active_tool_bytes += tool.bytes;
                            if prompt.active_tool_bytes > MAX_TOOL_STATE_BYTES {
                                return Err(Error::bad_gateway(
                                    "Antigravity returned too much active tool data.",
                                ));
                            }
                        }

                        let step = tool_step(
                            tool.index,
                            call,
                            self.native_disk_diagnostics,
                            self.catalog.is_some(),
                        );
                        // These calls complete once the child starts or resumes.
                        if step["state"] == "DONE" {
                            let tool_name = text(&step, "tool_name");
                            let starts =
                                matches!(tool_name, "invoke_subagent" | "send_message" | "swarm");
                            prompt.subagents |= starts;
                            self.lasting_subagents |=
                                starts && (tool_name == "swarm" || !self.settles_subagents);
                        }
                        let changes = if !was_terminal || update["content"].is_array() {
                            file_changes(tool.index, call, &call["content"], &mut tool.file_changes)
                        } else {
                            None
                        };
                        if terminal {
                            let metadata = completed_tool_metadata(call, &step);
                            let bytes = metadata.to_string().len();
                            tool.retained_details =
                                prompt.terminal_tool_bytes + bytes <= MAX_TOOL_STATE_BYTES;
                            if tool.retained_details {
                                *call = metadata;
                                tool.bytes = bytes;
                                prompt.terminal_tool_bytes += bytes;
                            } else {
                                let kind = if call["kind"] == "delete" {
                                    "delete"
                                } else {
                                    ""
                                };
                                *call = json!({ "status": call["status"].take(), "kind": kind });
                                tool.bytes = 0;
                            }
                        }
                        let closed_answer = new_tool
                            .then(|| prompt.tool_boundary(&self.catalog_secrets))
                            .flatten();
                        return Ok(released
                            .into_iter()
                            .chain(closed_answer)
                            .chain(std::iter::once(step))
                            .chain(changes)
                            .map(Event::Step)
                            .collect());
                    }
                    // A thought is evidence of execution but is not user output.
                    "agent_thought_chunk" => json!({ "step_type": "checkpoint" }),
                    _ => return Ok(Vec::new()),
                };
                return Ok(vec![Event::Step(step)]);
            }
            Message::Reply { id, result } => {
                if self.pending.as_ref().is_none_or(|prompt| prompt.id != id) {
                    return Err(Error::bad_gateway(
                        "Antigravity returned an unexpected ACP response.",
                    ));
                }
                if let Err(error) = &result {
                    if self.catalog.is_some() {
                        return Err(if error.code == -32000 {
                            generic_runtime::auth_error()
                        } else {
                            Error::bad_gateway("The ACP agent rejected the prompt.")
                        });
                    }
                    if crate::coding_agent::acp::native_disk_failure(error) {
                        return Err(turn::antigravity_disk_error());
                    }
                    match error.code {
                        -32002
                            if error
                                .data
                                .as_ref()
                                .and_then(|data| data["sessionId"].as_str())
                                .is_none_or(|session| session == self.id) =>
                        {
                            return Err(turn::unavailable_session());
                        }
                        -32600 | -32601 | -32602 | -32000 | -32002 => {
                            return Err(Error::bad_gateway(
                                "Antigravity rejected the ACP prompt request.",
                            ));
                        }
                        _ => {}
                    }
                }
                if let (Some(guard), Ok(report)) = (&self.catalog, &result) {
                    guard.check(report)?;
                    // Keep the pending response so the interrupted-answer path
                    // withholds incomplete secrets at an output boundary.
                    generic_runtime::check_stop(report)?;
                }
                let (status, error, acknowledged) = match &result {
                    Ok(result) => prompt_stop(result)?,
                    // JSON-RPC error messages are not native provider diagnostics.
                    Err(_) => ("ERROR", "", false),
                };
                let explicit_stop = result.as_ref().is_ok_and(explicit_terminal_stop);
                // Keep the pending tool state available if validating the reply fails.
                let mut prompt = self.pending.take().unwrap();
                let completed = result.as_ref().ok().filter(|_| status == "SUCCESS");
                let answered = !prompt.answer.trim().is_empty()
                    && completed.is_some_and(|reply| reply["usage"].is_object());
                let wait = if (answered || prompt.compacting) && prompt.deferred_text.is_empty() {
                    Duration::from_millis(50)
                } else {
                    Duration::from_secs(1)
                };
                let (delta, refusal) = self.flush_deferred_text(&mut prompt, wait, completed).await;
                let mut events =
                    prompt.resolve_boundaries(&self.catalog_secrets, &mut self.next_step, true);
                if !delta.is_empty() {
                    prompt.answer.push_str(&delta);
                    let step = *prompt.answer_step.get_or_insert_with(|| {
                        self.next_step += 1;
                        self.next_step
                    });
                    events.push(Event::Step(answer_step(step, "ACTIVE", &delta)));
                }
                let (status, error) = match &refusal {
                    Some(NativeWarning::Complete(warning)) => ("ERROR", warning.as_str()),
                    Some(NativeWarning::Incomplete) => ("ERROR", ""),
                    None => (status, error),
                };
                let finished = (!prompt.answer.is_empty())
                    .then(|| prompt.answer_step.take())
                    .flatten()
                    .map(|step| answer_step(step, "DONE", ""));
                let result = json!({
                    "status": status,
                    "response": prompt.final_response(),
                    "error": error,
                    "resumeHistory": explicit_stop && refusal.is_none(),
                });
                if let Some(finished) = finished {
                    events.push(Event::Step(finished));
                }
                events.extend(
                    prompt
                        .settle_tools(self.catalog.is_some())
                        .into_iter()
                        .map(Event::Step),
                );
                events.push(Event::Result {
                    result,
                    diagnostic: refusal,
                    acknowledged,
                });
                return Ok(events);
            }
            Message::Notification { method, params } => drop((method, params)),
            Message::Update { .. } => {}
        }
        Ok(Vec::new())
    }
}

fn prompt_stop(result: &Value) -> Result<(&'static str, &'static str, bool)> {
    let outcome = match result["stopReason"].as_str() {
        Some("end_turn") => ("SUCCESS", "", true),
        Some("max_tokens") => ("ERROR", "Antigravity reached its output limit.", true),
        Some("cancelled") => ("ERROR", "Antigravity cancelled this prompt.", false),
        Some("max_turn_requests" | "refusal") => (
            "ERROR",
            "Antigravity stopped before completing the prompt.",
            true,
        ),
        _ => {
            return Err(Error::bad_gateway(
                "Antigravity returned an invalid ACP prompt result.",
            ));
        }
    };
    Ok(outcome)
}

fn explicit_terminal_stop(result: &Value) -> bool {
    matches!(
        result["stopReason"].as_str(),
        Some("max_tokens" | "max_turn_requests" | "refusal")
    )
}

fn executor_warning(delta: &str) -> Option<&str> {
    delta
        .strip_prefix(NATIVE_WARNING)?
        .strip_prefix(EXECUTOR_ERROR)?
        .strip_suffix('\n')
}

fn presented_warning(delta: &str) -> bool {
    delta
        .strip_prefix(NATIVE_WARNING)
        .is_some_and(|warning| warning.ends_with('\n') && !warning.trim().is_empty())
}

fn reject_request(method: &str, params: &Value) -> RequestResult {
    if method != "session/request_permission" {
        return Err(ErrorObject {
            code: jsonrpc::METHOD_NOT_FOUND,
            message: "Method not supported by this client.".into(),
            data: None,
        });
    }

    let options = params["options"].as_array();
    let rejected = ["reject_once", "reject_always"]
        .into_iter()
        .find_map(|kind| {
            options.into_iter().flatten().find_map(|option| {
                (option["kind"] == kind)
                    .then(|| option["optionId"].as_str())
                    .flatten()
            })
        });
    if let Some(option) = rejected {
        return Ok(json!({ "outcome": { "outcome": "selected", "optionId": option } }));
    }
    Err(ErrorObject {
        code: -32602,
        message: "The permission request has no reject option.".into(),
        data: None,
    })
}

/// The text of a log record that reports an executor error.
fn executor_error_record(record: &[u8]) -> Option<&[u8]> {
    let header = WORKER_LOG_HEADER.captures(record)?;
    let frame = header.get(0).expect("log header capture");
    if !frame.as_bytes().starts_with(b"E") || &header[1] != b"errorreport.go" {
        return None;
    }
    record[frame.end()..].strip_prefix(EXECUTOR_ERROR.as_bytes())
}

fn collect_worker_errors(log: &[u8], errors: &mut WorkerErrors) {
    let mut headers = WORKER_LOG_HEADER.captures_iter(log).peekable();
    while let Some(header) = headers.next() {
        let frame = header.get(0).expect("log header capture");
        let following = headers.peek().and_then(|next| next.get(0));
        let next = following.map_or(log.len(), |next| next.start());
        if let Some(warning) = executor_error_record(&log[frame.start()..next])
            .and_then(|record| record.strip_suffix(b"\n"))
        {
            let capped = next - frame.start() == WORKER_RECORD_LIMIT;
            let warning = warning.strip_suffix(b"\r").unwrap_or(warning);
            let message = if capped {
                warning.to_vec()
            } else {
                String::from_utf8_lossy(warning).into_owned().into_bytes()
            };
            errors.push(WorkerError {
                message,
                capped,
                closed: following.is_some(),
            });
        }
    }
}

impl WorkerError {
    fn reports_quota(&self) -> bool {
        !self.capped && std::str::from_utf8(&self.message).is_ok_and(failure::reports_quota)
    }

    fn into_warning(self) -> NativeWarning {
        if self.capped {
            return NativeWarning::Incomplete;
        }
        String::from_utf8(self.message).map_or(NativeWarning::Incomplete, NativeWarning::Complete)
    }
}

fn take_worker_warning(errors: &mut WorkerErrors, warning: &str) -> Option<NativeWarning> {
    let bytes = warning.as_bytes();
    let position = errors
        .iter()
        .position(|error| !error.capped && error.message == bytes)
        // A cap can bisect a UTF-8 character, so compare the original prefix bytes.
        .or_else(|| {
            errors
                .iter()
                .position(|error| error.capped && bytes.starts_with(&error.message))
        })?;
    Some(errors.remove(position).into_warning())
}

/// Takes the logged error that a presented warning stands for. Subagents log
/// their own errors, so with them the text must agree with the error.
fn take_presented_warning(
    errors: &mut WorkerErrors,
    delta: &str,
    subagents: bool,
) -> Option<NativeWarning> {
    let embedded = delta
        .split_once(EXECUTOR_ERROR)
        .and_then(|(_, detail)| detail.strip_suffix(")\n"));
    if let Some(matched) = embedded.and_then(|detail| take_worker_warning(errors, detail)) {
        return Some(matched);
    }
    if !subagents {
        return errors.pop().map(WorkerError::into_warning);
    }
    if delta.contains("exhausted your quota") {
        if let Some(position) = errors.iter().rposition(WorkerError::reports_quota) {
            return Some(errors.remove(position).into_warning());
        }
        return errors.pop().map(|_| NativeWarning::Incomplete);
    }
    let error = errors.pop()?;
    let quota = error.reports_quota();
    if errors.iter().any(|other| other.reports_quota() != quota) {
        return Some(NativeWarning::Incomplete);
    }
    Some(error.into_warning())
}

fn classify_iso_bmff(name: &str, bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.len() < 16 || bytes.get(4..8) != Some(b"ftyp") {
        return None;
    }
    let box_size = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    if box_size < 16 || box_size > bytes.len() || !(box_size - 16).is_multiple_of(4) {
        return None;
    }
    let major = &bytes[8..12];
    let compatible = &bytes[16..box_size];
    let is_image_brand = |brand: &[u8]| {
        matches!(
            brand,
            b"heic"
                | b"heix"
                | b"hevc"
                | b"hevx"
                | b"heim"
                | b"heis"
                | b"hevm"
                | b"hevs"
                | b"mif1"
                | b"msf1"
                | b"avif"
                | b"avis"
        )
    };
    if is_image_brand(major) || compatible.chunks_exact(4).any(is_image_brand) {
        return None;
    }
    let extension = Path::new(name)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let has_brand = |brands: &[&[u8; 4]]| {
        compatible
            .chunks_exact(4)
            .any(|brand| brands.iter().any(|candidate| brand == candidate.as_slice()))
    };
    if major == b"M4A " {
        return Some(("audio", "audio/mp4"));
    }
    if matches!(major, b"mp41" | b"mp42" | b"M4V ") {
        if major != b"M4V " && (extension == "m4a" || has_brand(&[b"M4A "])) {
            return Some(("audio", "audio/mp4"));
        }
        return Some(("video", "video/mp4"));
    }
    if matches!(major, b"isom" | b"iso2" | b"avc1") {
        if has_brand(&[b"M4A "]) || (extension == "m4a" && has_brand(&[b"mp41", b"mp42"])) {
            return Some(("audio", "audio/mp4"));
        }
        if major == b"avc1" || has_brand(&[b"mp41", b"mp42", b"M4V ", b"avc1"]) {
            return Some(("video", "video/mp4"));
        }
    }
    None
}

fn classify_inline_media(name: &str, bytes: &[u8]) -> Option<(&'static str, &'static str)> {
    if bytes.starts_with(b"%PDF-") {
        return Some(("pdf", "application/pdf"));
    }
    if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WAVE") {
        return Some(("audio", "audio/wav"));
    }
    if bytes.starts_with(b"OggS") {
        return Some(("audio", "audio/ogg"));
    }
    if bytes.starts_with(b"fLaC") {
        return Some(("audio", "audio/flac"));
    }
    if bytes.starts_with(b"ID3")
        || (bytes.len() >= 4
            && bytes[0] == 0xff
            && bytes[1] & 0xe0 == 0xe0
            && (bytes[1] >> 3) & 0x03 != 1
            && (bytes[1] >> 1) & 0x03 == 1
            && (bytes[2] >> 4) != 0x0f
            && (bytes[2] >> 2) & 0x03 != 0x03)
    {
        return Some(("audio", "audio/mpeg"));
    }
    if bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]) {
        let header = &bytes[..bytes.len().min(64)];
        if header
            .windows(7)
            .any(|window| window == b"\x42\x82\x84webm")
        {
            return Some(("video", "video/webm"));
        }
        return None;
    }
    classify_iso_bmff(name, bytes)
}

/// Keep the local path for every upload. Only verified staged bytes may
/// also travel inline, sharing one budget across all media in this prompt.
async fn attachment_block(
    attachment: &Value,
    inbox: &Path,
    remaining: usize,
    capabilities: &Value,
) -> Option<(Value, usize)> {
    let image = capabilities["image"] == true && attachment["kind"] == "image";
    // agy advertised embeddedContext for text before 1.5.27. Audio is
    // the capability introduced alongside binary resource support.
    let multimedia = capabilities["audio"] == true && attachment["kind"] == "file";
    if remaining == 0 || !(image || multimedia) {
        return None;
    }
    let id = text(attachment, "id");
    crate::validation::uuid(id).ok()?;
    let path = inbox
        .join("attachments")
        .join(id)
        .join(attachments::filename(text(attachment, "name")));
    let file = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .await
        .ok()?;
    if !file.metadata().await.ok()?.is_file() {
        return None;
    }
    let bytes = crate::process::read_bounded(file, remaining).await.ok()?;
    if hex::encode(Sha256::digest(&bytes)) != text(attachment, "digest") {
        return None;
    }
    // Cairn uploads non-images as application/octet-stream. Detect the
    // format conservatively from verified bytes without trusting a filename alone.
    let (kind, mime) = if image {
        crate::artifacts::file::classify(text(attachment, "name"), &bytes)
    } else {
        classify_inline_media(text(attachment, "name"), &bytes)?
    };
    let block = match kind {
        "image" if image && attachment["mediaType"] == mime => json!({
            "type": "image",
            "mimeType": mime,
            "data": STANDARD.encode(&bytes),
        }),
        "audio" if multimedia => json!({
            "type": "audio",
            "mimeType": mime,
            "data": STANDARD.encode(&bytes),
        }),
        "video" | "pdf" if multimedia && capabilities["embeddedContext"] == true => json!({
            "type": "resource",
            "resource": {
                "uri": format!("urn:uuid:{id}"),
                "mimeType": mime,
                "blob": STANDARD.encode(&bytes),
            },
        }),
        _ => return None,
    };
    Some((block, bytes.len()))
}

fn answer_step(index: i64, state: &str, delta: &str) -> Value {
    json!({
        "step_type": "agent_response",
        "step_index": index,
        "state": state,
        "text_delta": delta,
    })
}

fn native_file_tool(call: &Value, name: &str) -> bool {
    // agy also uses the ACP search kind for its non-file web search tool.
    !matches!(name, "call_mcp_tool" | "run_command" | "search_web")
        && (matches!(
            text(call, "kind"),
            "read" | "edit" | "delete" | "move" | "search"
        ) || matches!(
            name,
            "read_file" | "view_file" | "write_file" | "replace_file_content"
        ))
}

fn updates_tool_activity(update: &Value) -> bool {
    [
        "title",
        "name",
        "kind",
        "args",
        "rawInput",
        "rawOutput",
        "locations",
    ]
    .into_iter()
    .any(|name| !update[name].is_null())
        || update["content"].as_array().is_some_and(|content| {
            content.is_empty() || content.iter().any(|item| item["type"] != "diff")
        })
}

fn completed_tool_metadata(call: &Value, step: &Value) -> Value {
    // Keep fields needed for sparse updates within the prompt's terminal budget.
    // Keep `locations` distinct from native parameters so it can be replaced.
    let tool_name = text(step, "tool_name");
    let file_tool = native_file_tool(call, tool_name);
    let retain_paths = |parameters: &Value| {
        let mut paths = path_parameters(parameters);
        if tool_name == "write_file" {
            // Sparse diff updates need both the create-only defaults and the
            // explicit overwrite/append vetoes. Do not retain arbitrary values.
            for flag in ["Overwrite", "Append"] {
                if let Some(value) = parameters.get(flag).filter(|value| !value.is_null()) {
                    paths[flag] = value.as_bool().unwrap_or(true).into();
                }
            }
        }
        paths
    };
    let mut retained = serde_json::Map::new();
    for name in [
        "status",
        "name",
        "kind",
        "title",
        "args",
        "rawInput",
        "rawOutput",
        "content",
        "locations",
    ] {
        let value = match name {
            "args" if file_tool && call[name].is_object() => retain_paths(&call[name]),
            "rawInput" if file_tool && call[name]["parameters"].is_object() => {
                json!({ "parameters": retain_paths(&call[name]["parameters"]) })
            }
            "rawInput" if file_tool && call[name].is_object() => retain_paths(&call[name]),
            "rawOutput" if file_tool => step["tool_info"]["error"]["message"].clone(),
            "content" if file_tool => continue,
            "content" if call[name].is_array() => Value::Array(
                call[name]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|item| item["type"] != "diff")
                    .cloned()
                    .collect(),
            ),
            _ => call[name].clone(),
        };
        if !value.is_null() {
            retained.insert(name.into(), value);
        }
    }
    retained.into()
}

fn path_parameters(parameters: &Value) -> Value {
    parameters
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, value)| {
            matches!(
                name.as_str(),
                "Path" | "path" | "FilePath" | "SourcePath" | "DestinationPath"
            ) && value.is_string()
        })
        .map(|(name, value)| (name.clone(), value.clone()))
        .collect::<serde_json::Map<String, Value>>()
        .into()
}

fn native_parameters(call: &Value) -> &Value {
    let input = &call["rawInput"];
    call.get("args")
        .or_else(|| input.get("parameters"))
        .unwrap_or(input)
}

fn creates_without_overwrite(parameters: &Value) -> bool {
    (parameters["Overwrite"].is_null() || parameters["Overwrite"] == false)
        && (parameters["Append"].is_null() || parameters["Append"] == false)
}

fn same_native_path(left: &str, right: &str) -> bool {
    Path::new(left)
        .components()
        .filter(|component| *component != Component::CurDir)
        .eq(Path::new(right)
            .components()
            .filter(|component| *component != Component::CurDir))
}

/// Subagent tools named only by their title, read so they become subagents. Other
/// unnamed tools keep their title as before.
fn titled_tool(title: &str) -> &str {
    let tool = ["Running ", "Run "]
        .into_iter()
        .find_map(|prefix| title.strip_prefix(prefix))
        .map(|rest| rest.strip_suffix('?').unwrap_or(rest));
    match tool {
        Some(tool @ ("invoke_subagent" | "send_message" | "swarm")) => tool,
        _ => title,
    }
}

fn tool_step(index: i64, call: &Value, native: bool, catalog: bool) -> Value {
    let input = &call["rawInput"];
    let name = match text(call, "name") {
        "" if !text(input, "ServerName").is_empty() => "call_mcp_tool",
        "" if call["kind"] == "execute" => "run_command",
        // Without a name, a native tool's title reads `Run <tool>`, `Running <tool>` or,
        // awaiting approval, `Run <tool>?`.
        "" => titled_tool(text(call, "title")),
        name => name,
    };
    let parameters = native_parameters(call);
    let file_tool = native_file_tool(call, name);
    let mut parameters = if file_tool {
        path_parameters(parameters)
    } else if parameters.is_object() {
        parameters.clone()
    } else {
        json!({})
    };
    if file_tool {
        // Native file tools expose full bodies and diffs through ACP. Keep
        // the paths in activity and leave the contents in native history.
        if parameters
            .as_object()
            .is_some_and(serde_json::Map::is_empty)
            && let Some(path) = call["locations"][0]["path"].as_str()
        {
            parameters["Path"] = path.into();
        }
    }
    if name == "run_command" && parameters.get("CommandLine").is_none() {
        parameters["CommandLine"] = text(call, "title").into();
    }
    let mut output = if file_tool {
        Some(Value::Null)
    } else if name == "run_command" {
        call["rawOutput"]
            .get("output")
            .cloned()
            .or_else(|| call["rawOutput"].as_str().map(Value::from))
    } else {
        call.get("rawOutput").cloned()
    }
    .unwrap_or_else(|| {
        call["content"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item["content"]["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n")
            .into()
    });
    let state = match text(call, "status") {
        "completed" => "DONE",
        "failed" => "ERROR",
        "cancelled" => "CANCELLED",
        _ => "ACTIVE",
    };
    let error = if state == "CANCELLED" {
        let message = if catalog {
            "The ACP agent ended this tool before confirming its result."
        } else {
            "Antigravity ended this tool before confirming its result."
        };
        if name == "run_command" {
            output = match output.as_str().filter(|output| !output.is_empty()) {
                Some(output) => format!("{output}\n\n{message}").into(),
                None => message.into(),
            };
        }
        json!({ "message": message })
    } else if state != "ERROR" || name == "run_command" {
        // ACP only supplied the shell transcript. Do not copy it into a diagnostic.
        Value::Null
    } else if file_tool {
        // The native failure string explains rejected parameters and I/O errors.
        // The worker redacts it before saving the activity.
        let guidance = call["rawOutput"].as_str().unwrap_or_default();
        let guidance = if guidance.len() <= 2048 {
            guidance
        } else if native
            && matches!(name, "write_file" | "replace_file_content")
            && crate::run_output::reports_disk_error(guidance, true, true)
        {
            turn::DISK_ERROR_MESSAGE
        } else {
            "Antigravity reported a file tool error."
        };
        json!({ "message": guidance })
    } else {
        json!({ "message": output.as_str().unwrap_or_default() })
    };
    json!({
        "step_type": "tool",
        "step_index": index,
        "state": state,
        "tool_name": name,
        "tool_info": {
            "parameters": parameters,
            "output": output,
            "error": error,
        },
    })
}

fn file_changes(
    index: i64,
    call: &Value,
    content: &Value,
    previous: &mut Option<[u8; 32]>,
) -> Option<Value> {
    if call["status"] != "completed" {
        return None;
    }
    let parameters = native_parameters(call);
    let changes = content
        .as_array()?
        .iter()
        .filter_map(|content| {
            let path = text(content, "path");
            if content["type"] != "diff" || path.is_empty() {
                return None;
            }
            let kind = if call["kind"] == "delete" {
                "delete"
            } else if call["name"] == "write_file"
                && content["oldText"].is_null()
                && creates_without_overwrite(parameters)
                && parameters["Path"]
                    .as_str()
                    .is_some_and(|target| !target.is_empty() && same_native_path(target, path))
            {
                "add"
            } else {
                // agy can omit oldText both for a new file and an empty file.
                "update"
            };
            Some(json!({ "path": path, "kind": kind }))
        })
        .collect::<Vec<_>>();
    if changes.is_empty() && previous.is_none() {
        return None;
    }
    let fingerprint: [u8; 32] = Sha256::digest(serde_json::to_vec(&changes).ok()?).into();
    if *previous == Some(fingerprint) {
        return None;
    }
    *previous = Some(fingerprint);
    Some(json!({
        "step_type": "file_change",
        // ACP tool calls also have their own item. Keep this ID stable on
        // repeated notifications without consuming another native step index.
        "step_index": -index,
        "state": "DONE",
        "changes": changes,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unnamed_subagent_tools_are_read_from_their_title() {
        for (title, tool) in [
            ("Run invoke_subagent", "invoke_subagent"),
            ("Running invoke_subagent", "invoke_subagent"),
            ("Run invoke_subagent?", "invoke_subagent"),
            ("Run send_message", "send_message"),
            ("Run swarm", "swarm"),
            ("Run view_file", "Run view_file"),
            ("Run the tests", "Run the tests"),
            ("cat docs; false", "cat docs; false"),
        ] {
            assert_eq!(titled_tool(title), tool, "{title}");
        }
    }

    #[tokio::test]
    async fn media_requires_capabilities_verified_regular_files_and_shared_budget() {
        let root = tempfile::tempdir().unwrap();
        let id = crate::config::id();
        let dir = root.path().join("attachments").join(&id);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("upload.bin");
        let bytes = b"%PDF-1.6\n%%EOF";
        std::fs::write(&path, bytes).unwrap();
        let upload = json!({
            "id": id,
            "name": "upload.bin",
            "mediaType": "application/octet-stream",
            "kind": "file",
            "digest": hex::encode(Sha256::digest(bytes)),
        });
        let caps = json!({ "embeddedContext": true, "audio": true });
        let read = async |budget, capabilities: &Value| {
            attachment_block(&upload, root.path(), budget, capabilities).await
        };
        let size = bytes.len();
        let (block, used) = read(size, &caps).await.unwrap();
        assert_eq!(used, size);
        assert_eq!(block["resource"]["mimeType"], "application/pdf");
        assert!(read(size - 1, &caps).await.is_none());
        assert!(read(size, &json!({ "audio": true })).await.is_none());
        assert!(
            read(size, &json!({ "embeddedContext": true }))
                .await
                .is_none()
        );
        std::fs::write(&path, b"%PDF-1.5\n%%EOF").unwrap();
        assert!(read(size, &caps).await.is_none());

        std::fs::remove_file(&path).unwrap();
        let target = root.path().join("elsewhere");
        std::fs::write(&target, bytes).unwrap();
        crate::platform::os::unix::fs::symlink(target, path).unwrap();
        assert!(read(size, &caps).await.is_none());
    }

    #[tokio::test]
    async fn heic_and_unrelated_iso_or_ebml_containers_remain_reference_only() {
        let root = tempfile::tempdir().unwrap();
        let caps = json!({ "embeddedContext": true, "audio": true, "image": true });
        let ftyp = |major: &[u8; 4], compatible: &[&[u8; 4]]| {
            let size = (16 + compatible.len() * 4) as u32;
            let mut out = Vec::with_capacity(size as usize);
            out.extend_from_slice(&size.to_be_bytes());
            out.extend_from_slice(b"ftyp");
            out.extend_from_slice(major);
            out.extend_from_slice(&[0, 0, 0, 0]);
            for brand in compatible {
                out.extend_from_slice(*brand);
            }
            out
        };
        let stage = |name: &str, bytes: &[u8]| {
            let id = crate::config::id();
            let dir = root.path().join("attachments").join(&id);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join(name), bytes).unwrap();
            json!({
                "id": id,
                "name": name,
                "mediaType": "application/octet-stream",
                "kind": "file",
                "digest": hex::encode(Sha256::digest(bytes)),
            })
        };

        let rejected = [
            ("photo.heic", ftyp(b"heic", &[b"mif1", b"heic"])),
            ("photo.m4a", ftyp(b"heic", &[b"mif1", b"heic"])),
            ("image.heif", ftyp(b"mif1", &[b"mif1", b"heic", b"isom"])),
            ("clip.mov", ftyp(b"qt  ", &[b"qt  "])),
            ("raw.cr3", ftyp(b"crx ", &[b"crx ", b"isom"])),
            ("generic.bin", ftyp(b"isom", &[b"isom", b"iso2"])),
            (
                "movie.mkv",
                b"\x1a\x45\xdf\xa3\x9f\x42\x82\x88matroska".to_vec(),
            ),
        ];
        for (name, bytes) in rejected {
            let upload = stage(name, &bytes);
            assert!(
                attachment_block(&upload, root.path(), bytes.len(), &caps)
                    .await
                    .is_none(),
                "{name} must stay reference-only"
            );
            let references = attachments::input("Check attachment", &json!([upload]), root.path());
            assert!(
                references.to_string().contains(name),
                "{name} must keep its local path reference"
            );
        }

        let mp4 = stage(
            "clip.mp4",
            &ftyp(b"isom", &[b"isom", b"iso2", b"avc1", b"mp41"]),
        );
        let (mp4_block, _) = attachment_block(&mp4, root.path(), 64, &caps)
            .await
            .unwrap();
        assert_eq!(mp4_block["type"], "resource");
        assert_eq!(mp4_block["resource"]["mimeType"], "video/mp4");

        let m4a = stage("voice.m4a", &ftyp(b"M4A ", &[b"M4A ", b"mp42", b"isom"]));
        let (m4a_block, _) = attachment_block(&m4a, root.path(), 64, &caps)
            .await
            .unwrap();
        assert_eq!(m4a_block["type"], "audio");
        assert_eq!(m4a_block["mimeType"], "audio/mp4");

        let webm = stage("clip.webm", b"\x1a\x45\xdf\xa3\x9f\x42\x82\x84webm");
        let (webm_block, _) = attachment_block(&webm, root.path(), 64, &caps)
            .await
            .unwrap();
        assert_eq!(webm_block["type"], "resource");
        assert_eq!(webm_block["resource"]["mimeType"], "video/webm");
    }

    #[test]
    fn failed_shell_output_is_not_an_acp_error_message() {
        let call = json!({
            "kind": "execute", "status": "failed", "title": "cat docs; false",
            "rawOutput": { "output": "Example: EDQUOT" },
        });
        let step = tool_step(1, &call, true, false);
        assert_eq!(step["tool_info"]["output"], "Example: EDQUOT");
        assert!(step["tool_info"]["error"].is_null());
    }

    #[test]
    fn a_capped_raw_native_prefix_matches_even_when_it_splits_utf8() {
        let header = b"E1201 12:00:00.000001   321 errorreport.go:42] agent executor error: ";
        let cap = WORKER_RECORD_LIMIT - header.len() - 1;
        let warning = format!("{}é remaining details", "x".repeat(cap - 1));
        let mut bytes = header.to_vec();
        bytes.extend_from_slice(&warning.as_bytes()[..cap]);
        bytes.push(b'\n');
        assert!(std::str::from_utf8(&bytes).is_err());

        let mut errors = WorkerErrors::new();
        collect_worker_errors(&bytes, &mut errors);
        assert!(take_worker_warning(&mut errors, &format!("z{warning}")).is_none());
        assert!(matches!(
            take_worker_warning(&mut errors, &warning),
            Some(NativeWarning::Incomplete)
        ));
        assert!(take_worker_warning(&mut errors, &warning).is_none());
    }

    #[tokio::test]
    async fn a_presented_warning_waits_for_the_whole_multiline_record() {
        let header = "E1201 12:00:00.000001   321 errorreport.go:42] ";
        let stderr = WorkerStderr::default();
        let warning = [DeferredText::Presented("\n⚠ Quota exhausted.\n".into())];
        stderr
            .record(format!("{header}agent executor error: Error 429, Message: One\n").as_bytes());

        let (errors, ()) = tokio::join!(
            stderr.executor_errors(&warning, false, Duration::from_secs(5)),
            async {
                tokio::task::yield_now().await;
                stderr.record(b"Two, Status: RESOURCE_EXHAUSTED\n");
                tokio::task::yield_now().await;
                stderr.record(format!("{header}generating and executing\n").as_bytes());
            }
        );

        assert_eq!(errors.len(), 1);
        assert_eq!(
            String::from_utf8_lossy(&errors[0].message),
            "Error 429, Message: One\nTwo, Status: RESOURCE_EXHAUSTED"
        );
    }

    #[test]
    fn worker_output_cannot_displace_executor_errors() {
        let header = "E1201 12:00:00.000001   321 errorreport.go:42] ";
        let stderr = WorkerStderr::default();
        let noise = format!("{header}{}\n", "x".repeat(1000));
        let error = |name: &str| format!("{header}agent executor error: {name}\nSecond line\n");
        let record = |text: &str| {
            for line in text.split_inclusive('\n') {
                stderr.record(line.as_bytes());
            }
        };

        record("Not a record\n");
        record(&error("First"));
        assert!(!stderr.errors()[0].closed);
        for _ in 0..200 {
            record(&noise);
            record("A continuation\n");
        }
        let errors = stderr.errors();
        assert_eq!(errors.len(), 1);
        assert_eq!(errors[0].message, b"First\nSecond line");
        assert!(errors[0].closed && !errors[0].capped);
        record(&error("Next"));
        let errors = stderr.errors();
        assert_eq!(errors.len(), 2);
        assert_eq!(errors[1].message, b"Next\nSecond line");
        assert!(!stderr.lost());

        for _ in 0..200 {
            record(&error(&"y".repeat(1000)));
        }
        assert!(stderr.lost());
        stderr.reset();
        assert!(!stderr.lost() && stderr.errors().is_empty());
    }

    #[test]
    fn an_exact_match_to_a_capped_record_is_still_incomplete() {
        let header = "E1201 12:00:00.000001   321 errorreport.go:42] agent executor error: ";
        let warning = "x".repeat(WORKER_RECORD_LIMIT - header.len() - 1);
        let bytes = format!("{header}{warning}\n");
        let mut errors = WorkerErrors::new();
        collect_worker_errors(bytes.as_bytes(), &mut errors);

        assert!(matches!(
            take_worker_warning(&mut errors, &warning),
            Some(NativeWarning::Incomplete)
        ));
    }
}
