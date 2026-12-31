use super::checkpoint::{Checkpoint, EventChanges};
use crate::{config::now, error::Result, run_output, service::Service, validation::text};
use cairn_contracts::EventKind;
use serde_json::{Value, json};
use std::sync::LazyLock;
use tokio::{
    io::{AsyncRead, AsyncReadExt},
    sync::mpsc,
    time::Instant,
};

mod telemetry;

#[cfg(test)]
pub(super) use telemetry::{Capture as SummaryCapture, Probe};
pub(super) use telemetry::{Publisher, Reports};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum OutputKind {
    Stdout,
    Diagnostic,
    Performance,
}

pub(super) struct Output {
    pub kind: OutputKind,
    pub raw: String,
    pub received: Instant,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Attempt {
    pub previously_launched: bool,
    pub antigravity_adapter: bool,
}

struct StartRejection {
    attempt: Attempt,
    message: String,
    capacity: bool,
    native_preparation: bool,
    native_workspace: bool,
    input_not_dispatched: bool,
}

pub(super) fn record_capacity_refusal(
    saved: &mut super::checkpoint::RunCheckpoint,
    db: &crate::store::Db<'_>,
    id: &str,
    vm_disk: bool,
) -> Result<()> {
    let rejection = StartRejection {
        attempt: Attempt {
            previously_launched: saved.launched_before.unwrap_or(true),
            antigravity_adapter: saved.antigravity_controller_turn.is_some(),
        },
        message: if vm_disk {
            crate::runner::vm_disk_wait_error()
        } else {
            super::held::native_workspace_wait_error()
        }
        .message,
        capacity: true,
        native_preparation: !vm_disk,
        native_workspace: !vm_disk,
        input_not_dispatched: true,
    };
    record_start_rejection(saved, db, id, rejection)
}

fn record_start_rejection(
    saved: &mut super::checkpoint::RunCheckpoint,
    db: &crate::store::Db<'_>,
    id: &str,
    rejection: StartRejection,
) -> Result<()> {
    let run = crate::error::required(db.run(id)?, "Run not found")?;
    let message_id = text(&run["chatExecution"], "messageId");
    if rejection.input_not_dispatched {
        saved.release_unstarted_review(db, id, Some(message_id))?;
        // The relay may already have applied this exact canonical rejection.
        if rejection.capacity
            && saved.start_rejected == Some(true)
            && saved
                .last_error()
                .starts_with(crate::nodes::placement::NO_CAPACITY)
        {
            return Ok(());
        }
    }

    let without_session = run["sessionId"].is_null() && saved.managed();
    // An unauthenticated relay failure cannot establish that Antigravity's
    // input was never sent. A canonical capacity rejection can.
    let canonical_antigravity = rejection.capacity
        && rejection.attempt.antigravity_adapter
        && saved.managed()
        && saved.launched_turn.as_deref() == Some(message_id);
    // The controller can refuse the new native admission before dispatching
    // a staged wait, even if a previous turn already used this conversation.
    let native_plan = saved
        .prepared()
        .is_some_and(|plan| plan["backend"] == "native");
    let staged_wait = saved.managed() && run["waitInputId"].as_str() == Some(message_id);
    let wait_start_refused = staged_wait && rejection.input_not_dispatched;
    if wait_start_refused && saved.start_rejected == Some(true) {
        return Ok(());
    }
    let input_refused = ((native_plan && rejection.native_workspace) || wait_start_refused)
        && saved.launched_turn.as_deref() == Some(message_id);
    let recovered_dispatch = match saved.native_resume {
        Some(super::checkpoint::NativeResume::Dispatched { deadline })
            if native_plan && input_refused =>
        {
            Some(deadline)
        }
        _ => None,
    };
    let restored_stop = canonical_antigravity && saved.resolve_unobserved_antigravity_stop();
    let first_rejected = !rejection.attempt.previously_launched
        && without_session
        && (!rejection.attempt.antigravity_adapter
            || (canonical_antigravity
                && saved.launched_turn_before.as_deref() != Some(message_id)));
    let probe_retry_rejected = rejection.capacity
        && without_session
        && saved.antigravity_probe_retry.as_ref().is_some_and(|retry| {
            retry.started
                && saved.launched_turn.as_deref() == Some(retry.message_id.as_str())
                && message_id == retry.message_id
        });
    let paid_retry_rejected = rejection.capacity
        && rejection.attempt.antigravity_adapter
        && saved.antigravity_paid_turn.is_some()
        && saved.antigravity_paid_turn == saved.launched_turn
        && saved.pending_paid_admission.as_ref().is_some_and(|paid| {
            paid.provider_cause.is_some() && saved.runner_id() == Some(paid.attempt.as_str())
        });

    saved.start_rejected = Some(if staged_wait {
        saved.start_rejected == Some(true) || wait_start_refused
    } else {
        !rejection.attempt.antigravity_adapter || rejection.capacity
    });
    saved.native_preparation_refused_at = (recovered_dispatch.is_some()
        || (first_rejected
            && rejection.capacity
            && crate::native::policy::native(&run["snapshot"]["agent"])
            && rejection.native_preparation))
        .then(now);
    saved.last_error = Some(Some(rejection.message));
    if probe_retry_rejected && let Some(retry) = &mut saved.antigravity_probe_retry {
        retry.started = false;
    }
    if paid_retry_rejected {
        saved.antigravity_paid_turn = None;
    }
    if first_rejected || input_refused {
        saved.launched = Some(rejection.attempt.previously_launched);
    }
    if let Some(deadline) = recovered_dispatch {
        saved.native_resume_refused(
            deadline.map(|deadline| super::checkpoint::NativeResume::Preparing { deadline }),
        );
    } else if first_rejected
        || input_refused
        || (canonical_antigravity && saved.launched_turn_before.is_some())
    {
        if input_refused || canonical_antigravity {
            saved.restore_paused_native_preparation();
        }
        // Keep any earlier launch of this same input intact.
        saved.launched_turn = saved.launched_turn_before.take();
    }

    if (first_rejected || probe_retry_rejected) && run["chatExecution"].is_object() {
        let mut execution = run["chatExecution"].clone();
        execution["recovery"] = false.into();
        db.update_run_boundary(id, &json!({ "chatExecution": execution }))?;
    }
    let restored_stop =
        restored_stop || (recovered_dispatch.is_some() && !run["cancelRequestedAt"].is_null());
    if (paid_retry_rejected || restored_stop)
        && run["sessionId"].is_string()
        && !saved.antigravity_replay_refused_for(&run)
        && !saved.native_replay_refused()
    {
        let cancelled = restored_stop && !run["cancelRequestedAt"].is_null();
        db.change_run(
            id,
            crate::runs::RunChanges {
                resume_available: Some(true),
                error: cancelled.then_some(None),
                summary: cancelled.then(|| "Run stopped. You can resume this conversation.".into()),
                ..Default::default()
            },
        )?;
    }
    Ok(())
}

impl Output {
    fn new(diagnostic: bool, raw: String) -> Self {
        Self {
            kind: if diagnostic {
                OutputKind::Diagnostic
            } else {
                OutputKind::Stdout
            },
            raw,
            received: Instant::now(),
        }
    }

    fn performance(raw: String) -> Self {
        Self {
            kind: OutputKind::Performance,
            raw,
            received: Instant::now(),
        }
    }

    fn line(bytes: &[u8], secrets: &[String]) -> Self {
        let raw = String::from_utf8_lossy(bytes);
        if raw.len() > LINE_LIMIT
            && let Ok(event) = serde_json::from_str::<Value>(&raw)
            && text(&event, "type").starts_with("item.")
            && event["item"].is_object()
        {
            // JSON frames already have a transport bound. Conversation text must
            // reach the manager intact for redaction and durable storage.
            if run_output::conversation_item(&event) {
                return Self::new(false, raw.into_owned());
            }

            return Self::new(
                false,
                run_output::compact_activity(&event, secrets).to_string(),
            );
        }

        Self::new(
            false,
            raw[..raw.floor_char_boundary(raw.len().min(LINE_LIMIT))].to_owned(),
        )
    }
}

/// Look ahead by one frame without consuming a control or diagnostic boundary.
/// Stop and pause drains see that same frame first, even if they win the select.
pub(super) struct Queue<'a> {
    pub receiver: &'a mut mpsc::Receiver<Output>,
    pub pending: Option<Output>,
}

impl Queue<'_> {
    pub fn len(&self) -> usize {
        self.receiver.len() + usize::from(self.pending.is_some())
    }

    pub async fn recv(&mut self) -> Option<Output> {
        match self.pending.take() {
            Some(output) => Some(output),
            None => self.receiver.recv().await,
        }
    }

    pub fn try_recv(&mut self) -> Option<Output> {
        self.pending
            .take()
            .or_else(|| self.receiver.try_recv().ok())
    }
}

impl Output {
    /// Only the plain cumulative reply emitted by flush_text. Unknown extensions,
    /// malformed items, tools and terminal frames stay on the ordinary path.
    pub fn text_snapshot(&self) -> Option<Value> {
        if self.kind != OutputKind::Stdout || !self.raw.contains("item.updated") {
            return None;
        }
        let event: Value = serde_json::from_str(&self.raw).ok()?;
        let item = &event["item"];
        (event["type"] == "item.updated"
            && event.as_object()?.len() == 2
            && item["type"] == "agent_message"
            && item.as_object()?.len() == 3
            && super::progress::known_frame(&event))
        .then_some(event)
    }
}

pub(super) fn redact_snapshot(
    id: &str,
    event: &Value,
    secrets: &[String],
) -> super::checkpoint::TextSnapshot {
    let payload = run_output::payload(event, secrets);
    let reply = text(&event["item"], "text");
    super::checkpoint::TextSnapshot {
        kind: event_kind(id, &payload),
        progress_complete: super::progress::same_semantics(event, &payload),
        last_message: (!reply.is_empty())
            .then(|| truncate(text(&payload["item"], "text"), MESSAGE_LIMIT)),
        payload,
    }
}

/// Separate budget for technical logs; tool activity has only a per-item detail limit.
const LOG_BUDGET: usize = 500_000;
const ITEM_DETAIL_LIMIT: usize = run_output::ACTIVITY_DETAIL_LIMIT;
const LINE_LIMIT: usize = 2_000_000;
const DIAGNOSTIC_FRAGMENT_LIMIT: usize = 8192;

// Match the runner's timestamp, level, optional field-bearing spans and target.
// A target name mentioned in another logger's message is still a diagnostic.
static AGENT_PERFORMANCE_RECORD: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(
        r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(?:\.\d+)?Z\s+(?P<level>TRACE|DEBUG|INFO|WARN|ERROR)\s+(?:[A-Za-z_][A-Za-z0-9_]*\{[^{}\r\n]*\}:\s*)*cairn_performance: ",
    )
    .unwrap()
});

// Match the resident Codex transport: supported tool frames must reach the JSON
// parser intact before shortening. Large buffers are released after each frame.
const TOOL_FRAME_LIMIT: usize = 100_000_000;
const MESSAGE_LIMIT: usize = 100_000;
const ERROR_LIMIT: usize = 10_000;
/// Claude Code's notices are status lines; a longer one is cut.
const NOTICE_LIMIT: usize = 4_000;

/// Event types that are always recorded. Clients use turn markers to scope reused message IDs,
/// show the latest context usage, and show the engine's retries and usage limits in the
/// conversation.
const CONVERSATION_EVENTS: [&str; 11] = [
    "thread.started",
    "context.usage",
    "turn.started",
    "turn.completed",
    "turn.failed",
    "turn.waiting",
    "error",
    "runner.failed",
    "runner.finalized",
    "engine.retry",
    "provider.limit",
];

/// An engine notice the conversation shows. Other notices only reach the run log, within its
/// budget.
fn shown_notice(event: &Value) -> bool {
    event["type"] == "engine.notice"
        && (matches!(text(event, "level"), "warning" | "suggestion") || event["stopsTurn"] == true)
}

fn append_bounded(line: &mut Vec<u8>, bytes: &[u8], limit: usize) {
    let take = bytes.len().min(limit - line.len());
    let len = line.len() + take;
    if len > line.capacity() {
        // Keep the same power-of-two growth as byte pushes, even for uneven reads.
        line.reserve(len.next_power_of_two() - line.len());
    }
    line.extend_from_slice(&bytes[..take]);
}

fn append_fragment(line: &mut Vec<u8>, limit: &mut Option<usize>, bytes: &[u8]) {
    if let Some(bound) = *limit {
        return append_bounded(line, bytes, bound);
    }

    // Leading whitespace has the ordinary limit even if a later '{' raises it.
    let rest = bytes.trim_ascii_start();
    let whitespace = bytes.len() - rest.len();
    if whitespace > 0 {
        append_bounded(line, &bytes[..whitespace], LINE_LIMIT);
    }

    if let Some(first) = rest.first() {
        let bound = if *first == b'{' {
            TOOL_FRAME_LIMIT
        } else {
            LINE_LIMIT
        };
        *limit = Some(bound);
        append_bounded(line, rest, bound);
    }
}

// Separate pipe readers keep stderr draining even while stdout applies database backpressure.
pub(super) async fn read_output(
    mut reader: impl AsyncRead + Unpin,
    diagnostic: bool,
    events: mpsc::Sender<Output>,
    secrets: Vec<String>,
) {
    if diagnostic {
        return read_diagnostics(reader, events, None).await;
    }

    let mut bytes = [0; 8192];
    let mut line = Vec::new();
    let mut limit = None;
    loop {
        let n = match reader.read(&mut bytes).await {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };

        let mut remaining = &bytes[..n];
        while let Some(end) = memchr::memchr(b'\n', remaining) {
            append_fragment(&mut line, &mut limit, &remaining[..end]);
            remaining = &remaining[end + 1..];

            if events.send(Output::line(&line, &secrets)).await.is_err() {
                return;
            }

            if line.capacity() > LINE_LIMIT {
                line = Vec::new();
            } else {
                line.clear();
            }
            limit = None;
        }

        append_fragment(&mut line, &mut limit, remaining);
    }
    if !line.is_empty() {
        // The receiver only disappears once the run stopped listening.
        let _ = events.send(Output::line(&line, &secrets)).await;
    }
}

/// Forwards agent stderr by whole lines, so styling and performance records are
/// recognized intact. A long fragment without a line end is still forwarded.
pub(super) async fn read_diagnostics(
    mut reader: impl AsyncRead + Unpin,
    events: mpsc::Sender<Output>,
    mut telemetry: Option<telemetry::Publisher>,
) {
    let mut bytes = [0; 8192];
    let mut pending = Vec::new();
    let mut styling = run_output::TerminalStyling::default();
    let eof = loop {
        let n = match reader.read(&mut bytes).await {
            Ok(0) => break true,
            Err(_) => break false,
            Ok(n) => n,
        };
        styling.push(&bytes[..n], &mut pending);

        // Keep a trailing CR until the next byte, so a split CRLF stays together.
        let complete = match pending.iter().enumerate().rfind(|(index, byte)| {
            **byte == b'\n' || (**byte == b'\r' && index + 1 < pending.len())
        }) {
            Some((end, _)) => end + 1,
            None if pending.len() >= DIAGNOSTIC_FRAGMENT_LIMIT => {
                // Keep an incomplete UTF-8 character for the next read as well.
                match std::str::from_utf8(&pending) {
                    Err(error) if error.error_len().is_none() => error.valid_up_to(),
                    _ => pending.len(),
                }
            }
            None => continue,
        };
        let lines: Vec<u8> = pending.drain(..complete).collect();
        if !forward_diagnostics(&lines, &events, &mut telemetry).await {
            return;
        }
    };
    // The receiver only disappears once the run stopped listening.
    if !pending.is_empty() && !forward_diagnostics(&pending, &events, &mut telemetry).await {
        return;
    }
    if let Some(telemetry) = &mut telemetry {
        telemetry.finish(eof);
    }
}

/// Sends readable diagnostics to the run. The agent process's own performance
/// records belong to the manager log, like the worker's.
async fn forward_diagnostics(
    bytes: &[u8],
    events: &mpsc::Sender<Output>,
    telemetry: &mut Option<telemetry::Publisher>,
) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let mut diagnostics = String::new();
    let mut lines = text.split_inclusive(['\r', '\n']).peekable();
    while let Some(line) = lines.next() {
        if AGENT_PERFORMANCE_RECORD.is_match(line) {
            let aggregated = telemetry
                .as_mut()
                .is_some_and(|metrics| metrics.observe(line));
            // CRLF is one terminator; do not leave its LF as an empty diagnostic.
            if line.ends_with('\r') && lines.peek() == Some(&"\n") {
                lines.next();
            }
            if aggregated {
                continue;
            }
            if events
                .send(Output::performance(line.trim_end().to_owned()))
                .await
                .is_err()
            {
                return false;
            }
        } else {
            diagnostics.push_str(line);
        }
    }

    diagnostics.is_empty() || events.send(Output::new(true, diagnostics)).await.is_ok()
}

/// Records one output line and returns whether it reports exhausted usage.
pub(super) async fn record(
    s: &Service,
    output: &Output,
    checkpoint: &Checkpoint,
    attempt: Attempt,
    secrets: &[String],
    log_total: &mut usize,
    activity: &mut crate::performance::Activity,
) -> Result<bool> {
    let id = checkpoint.id.as_str();
    let raw = output.raw.as_str();
    if output.kind == OutputKind::Performance {
        // The consumer refreshes configured/account redactions before every output.
        // Performance records never consume the run's persisted log budget.
        let record = run_output::redact(raw, secrets);
        tracing::info!(target: "cairn_performance", source = "agent_process", record = %record);
        return Ok(false);
    }
    if output.kind == OutputKind::Diagnostic {
        record_raw(s, id, "diagnostic", raw, secrets, log_total).await?;
        return Ok(false);
    }
    if raw.trim().is_empty() {
        return Ok(false);
    }
    // A disconnected relay can leave half a private review frame. Never send
    // such fragments to the conversation log or to shared views.
    if raw.starts_with(r#"{"@review":"#) {
        if raw.len() <= 1_100_000
            && let Ok(event) = serde_json::from_str::<Value>(raw)
        {
            let status = if event["status"] != "partial"
                && checkpoint
                    .read(super::checkpoint::RunCheckpoint::provider_failed)
                    .await
            {
                "failed"
            } else {
                text(&event, "status")
            };
            match crate::review::record(s, id, &event, status, secrets).await {
                Ok(Some(branch)) => checkpoint.note_branch(branch),
                Ok(None) => {}
                Err(error) => {
                    tracing::warn!(status = error.status, "Could not retain the turn's review");
                }
            }
        }
        return Ok(false);
    }
    let Ok(event) = serde_json::from_str::<Value>(raw) else {
        checkpoint.mark_progress_incomplete().await?;
        record_raw(s, id, "output", raw, secrets, log_total).await?;
        return Ok(false);
    };
    if event["type"] == "runtime.command_failed" {
        // A request for a local capacity check carries no diagnosis.
        return Ok(false);
    }
    if event["type"] == "runtime.disk_failure_hint" {
        // A capacity observation can coincide with an unrelated nonzero exit.
        let message = if event["measured"] == true {
            "Cairn detected an exhausted workspace quota or shared volume during this turn."
        } else {
            "An execution process reported a disk-space or disk-quota error. Check the workspace quota and the failing path before retrying."
        };
        let run = id.to_owned();
        let scoped = checkpoint.snapshot().await.runner_id().map(str::to_owned);
        s.store
            .write(move |db| {
                db.event(
                    &run,
                    &EventKind::EngineNotice,
                    message,
                    Some(&json!({
                        "level": "warning", "message": message, "diskFailureAttempt": scoped,
                    })),
                )
            })
            .await?;
        return Ok(false);
    }
    if event["type"] == "runtime.disk_notice" {
        let event = run_output::payload(&event, secrets);
        let message = text(&event, "text").to_owned();
        // Runtime capacity diagnostics are separate from authoritative storage state.
        let id = id.to_owned();
        s.store
            .transaction(move |db| {
                db.update_run_boundary(&id, &json!({ "diskCapacity": event["capacity"] }))?;
                db.event(&id, &EventKind::Status, &message, Some(&event))
            })
            .await?;
        return Ok(false);
    }
    if event["type"] == "comparison.accepted" {
        let id = id.to_owned();
        let message = text(&event, "messageId").to_owned();
        s.store
            .transaction(move |db| crate::delegation::comparison::delivered(db, &id, &message))
            .await?;
        return Ok(false);
    }
    if event["type"] == "turn.speed" {
        let event = run_output::payload(&event, secrets);
        let (message, outcome) = speed_notice(s, id, &event).await?;
        let id = id.to_owned();
        s.store
            .transaction(move |db| {
                if let Some(message) = message {
                    db.event(&id, &EventKind::Status, message, Some(&event))?;
                }
                crate::delegation::comparison::record_speed(db, &id, &event, &outcome)?;
                db.set(
                    &format!("turn-speed:{id}"),
                    &outcome,
                    Some(now() + 30 * 86_400_000),
                )
            })
            .await?;
        return Ok(false);
    }
    if event["type"] == "runner.output_interrupted" {
        mark_output_interrupted(checkpoint).await?;
        return Ok(false);
    }
    if event["type"] == "antigravity.controller_unstarted" {
        if attempt.antigravity_adapter
            && let Some(runner) = event["runnerId"].as_str().filter(|id| !id.is_empty())
            && let Some(turn) = event["turnId"].as_str().filter(|id| !id.is_empty())
        {
            let (id, runner, turn) = (id.to_owned(), runner.to_owned(), turn.to_owned());
            checkpoint
                .decide(move |saved, db| {
                    if saved.antigravity_controller_turn.as_deref() != Some(&turn)
                        || saved.runner_id() != Some(&runner)
                        || saved.completed()
                    {
                        return Ok(());
                    }
                    let Some(progress) = saved.progress.as_ref().filter(|progress| {
                        progress.runner_id.as_deref() == Some(&runner)
                            && progress.turn_id == saved.launched_turn
                    }) else {
                        return Ok(());
                    };
                    let execution = progress.execution_id.clone();
                    saved.restore_unstarted_antigravity_stop(
                        db,
                        &id,
                        &execution,
                        attempt.previously_launched,
                    )
                })
                .await?;
        }
        return Ok(false);
    }
    if event["type"] == "antigravity.stop_disposition" {
        if attempt.antigravity_adapter
            && let Some(execution) = event["attemptId"].as_str().filter(|id| !id.is_empty())
            && let Some(message) = event["messageId"].as_str().filter(|id| !id.is_empty())
            && let Some(requires_input) = event["requiresFreshInput"].as_bool()
        {
            let input_never_started = event["inputNeverStarted"] == true;
            let (id, execution, message) =
                (id.to_owned(), execution.to_owned(), message.to_owned());
            checkpoint
                .decide(move |saved, db| {
                    let current_attempt = saved
                        .progress
                        .as_ref()
                        .is_some_and(|progress| progress.execution_id == execution);
                    if current_attempt
                        && saved.launched_turn.as_deref() == Some(message.as_str())
                        && db
                            .run(&id)?
                            .is_some_and(|run| run["chatExecution"]["messageId"] == message)
                    {
                        if requires_input {
                            saved.antigravity_fresh_input_for = Some(message);
                            saved.antigravity_unobserved_stop_for = None;
                            db.change_run(
                                &id,
                                crate::runs::RunChanges {
                                    resume_available: Some(false),
                                    ..Default::default()
                                },
                            )?;
                        } else if input_never_started && !saved.completed() {
                            saved.restore_unstarted_antigravity_stop(
                                db,
                                &id,
                                &execution,
                                attempt.previously_launched,
                            )?;
                        }
                        saved.antigravity_stop_observed_for = Some(execution);
                    }
                    Ok(())
                })
                .await?;
        }
        return Ok(false);
    }
    if event["type"] == "runner.disk_admitted" {
        let id = id.to_owned();
        s.store
            .transaction(move |db| {
                if let Some(state) = db.run_state(&id)?
                    && state.status == crate::run_status::RunStatus::Running
                    && state
                        .account_wait_reason
                        .as_deref()
                        .and_then(super::disk_wait)
                        .is_some()
                {
                    db.change_run(
                        &id,
                        crate::runs::RunChanges {
                            account_wait_reason: Some(None),
                            ..Default::default()
                        },
                    )?;
                }
                Ok(())
            })
            .await?;
        return Ok(false);
    }
    if event["type"] == "runner.start_rejected" {
        let rejection = StartRejection {
            attempt,
            message: truncate(
                &run_output::redact(text(&event, "message"), secrets),
                ERROR_LIMIT,
            ),
            capacity: event["capacityRejection"] == true,
            native_preparation: event["nativePreparationRefusal"] == true,
            native_workspace: event["nativeWorkspaceRefusal"] == true,
            input_not_dispatched: event["inputNotDispatched"] == true,
        };
        let id = id.to_owned();
        checkpoint
            .decide(move |saved, db| record_start_rejection(saved, db, &id, rejection))
            .await?;
        return Ok(false);
    }

    activity.observe(&event);
    if event["type"] == "chat.delivered"
        && let Some(message) = event["messageId"].as_str()
        && checkpoint
            .read(|saved| {
                saved.native_recovery_turn.is_some()
                    && saved.native_steering_ready != Some(true)
                    && saved.launched_turn.as_deref() == Some(message)
            })
            .await
    {
        let message = message.to_owned();
        let took_idle = checkpoint.took_idle();
        checkpoint
            .decide(move |saved, _| {
                if saved.native_recovery_turn.is_some()
                    && saved.launched_turn.as_deref() == Some(message.as_str())
                {
                    if took_idle {
                        saved.acknowledge_idle_input();
                    } else {
                        saved.acknowledge_native_input();
                    }
                }
                Ok(())
            })
            .await?;
    }
    // The adapter that reports a failed turn did receive the message. A failure
    // to start needs its receipt first, and its retry settles the rest.
    if event["type"] == "turn.failed"
        && event["error"]["recoveryPhase"] != "startup"
        && checkpoint.took_idle()
    {
        checkpoint
            .decide(|saved, _| {
                if saved.native_recovery_turn.is_some() {
                    saved.acknowledge_idle_input();
                }
                Ok(())
            })
            .await?;
    }
    if handle_chat_control(s, id, &event, secrets).await? {
        return Ok(false);
    }
    if !super::progress::known_frame(&event) {
        // Even an exhausted log budget cannot certify an unsupported protocol.
        checkpoint.mark_progress_incomplete().await?;
    }
    let exhausted = run_output::exhausted(&event);
    // Every activity item has its own detail limit, regardless of earlier output.
    let conversation = run_output::conversation_item(&event)
        || CONVERSATION_EVENTS.contains(&text(&event, "type"))
        || shown_notice(&event);
    let activity_item = text(&event, "type").starts_with("item.") && event["item"].is_object();
    if conversation || activity_item || *log_total < LOG_BUDGET {
        let abbreviated = !conversation && activity_item && raw.len() > ITEM_DETAIL_LIMIT;
        let mut stored = if abbreviated {
            run_output::compact_activity(&event, secrets)
        } else {
            run_output::payload(&event, secrets)
        };
        let tool_structure_lost = crate::chats::wait_activity::tool_structure_lost(&event, &stored);
        if let Some(fields) = stored.as_object_mut() {
            fields.remove("waitToolStructureLost");
            if tool_structure_lost {
                fields.insert("waitToolStructureLost".into(), true.into());
            }
        }
        // Cut once redacted, so a cut cannot expose part of a secret.
        if let Some(message) = stored["message"]
            .as_str()
            .filter(|_| stored["type"] == "engine.notice")
        {
            stored["message"] = cut_notice(message).into();
        }
        let serialized = serde_json::to_string(&stored)?;
        if !conversation && !activity_item {
            *log_total = log_total.saturating_add(serialized.len());
        }
        store_event(
            s,
            &serialized,
            &event,
            &stored,
            checkpoint,
            secrets,
            attempt.antigravity_adapter,
        )
        .await?;
    }
    if event["type"] == "turn.completed" {
        // Title failures cannot change the outcome of the user's turn.
        let _ = crate::chat_titles::enqueue(s, id).await;
    }
    // Antigravity records quota against the lease. Resubmission for quota
    // requires user action, including when another account has capacity.
    Ok(exhausted && !attempt.antigravity_adapter)
}

/// The trusted relay explicitly reports lost output. Other unsupported frames
/// affect monitoring coverage only, without changing provider/replay policy.
async fn mark_output_interrupted(checkpoint: &Checkpoint) -> Result<()> {
    if checkpoint
        .read(|saved| saved.output_interrupted == Some(true))
        .await
    {
        return Ok(());
    }
    let id = checkpoint.id.clone();
    checkpoint
        .decide(move |saved, db| {
            if saved.output_interrupted == Some(true) {
                return Ok(());
            }
            saved.output_interrupted = Some(true);
            db.event(
                &id,
                &EventKind::Status,
                "Execution output was interrupted; some activity may be missing.",
                None,
            )
        })
        .await
}

async fn record_raw(
    s: &Service,
    id: &str,
    kind: &str,
    raw: &str,
    secrets: &[String],
    log_total: &mut usize,
) -> Result<()> {
    if *log_total >= LOG_BUDGET {
        return Ok(());
    }
    let redacted = run_output::redact(raw, secrets);
    let remaining = LOG_BUDGET.saturating_sub(*log_total);
    let recorded = &redacted[..redacted.floor_char_boundary(remaining.min(redacted.len()))];
    *log_total += recorded.len();
    if recorded.len() < redacted.len() {
        *log_total = LOG_BUDGET;
    }
    if recorded.is_empty() {
        return Ok(());
    }
    s.store
        .event(id, &EventKind::from_adapter(kind), recorded, None)
        .await
}

/// Handles chat protocol messages, which are not run output.
async fn handle_chat_control(
    s: &Service,
    id: &str,
    event: &Value,
    secrets: &[String],
) -> Result<bool> {
    match text(event, "type") {
        // Only the authenticated workspace tool can create a questionnaire.
        "chat.question" | "chat.question.closed" => {}
        "chat.codex.receipts" => {
            if let Ok(receipts) =
                serde_json::from_value::<crate::chat_process::Receipts>(event["receipts"].clone())
                && receipts.bounded()
            {
                let mut cache = s.worker.codex_receipts.lock().await;
                if cache.len() >= 256 {
                    cache.clear();
                }
                cache.insert(id.to_owned(), receipts);
            }
        }
        "chat.delivered" => {
            if let Some(message) = event["messageId"].as_str() {
                s.chat_acknowledge(id, message).await?;
            }
        }
        "chat.side.available" => s.side_questions_available(id, true).await?,
        "chat.side.unavailable" => s.side_questions_available(id, false).await?,
        "chat.side.closed" => s.side_questions_closed(id).await?,
        "chat.side.compacting" => {
            s.side_questions_compacting(id, event["compacting"] != false)
                .await?;
        }
        "chat.background_tasks" | "chat.unprojected_tools" => {
            let field = if event["type"] == "chat.unprojected_tools" {
                "providerUnfinishedTools"
            } else {
                "providerBackgroundTasks"
            };
            let mut boundary = json!({});
            boundary[field] = json!({ "active": event["active"] == true, "changedAt": now() });
            s.store.update_run_boundary(id, boundary).await?;
        }
        // Answers come from the live context, which can hold output Cairn masks elsewhere.
        "chat.side.answered" | "chat.side.failed" => {
            // Keep protocol identity intact when a secret overlaps its type or UUID.
            let settled = json!({
                "type": event["type"],
                "sideQuestionId": event["sideQuestionId"],
                "text": run_output::payload(&event["text"], secrets),
                "error": run_output::payload(&event["error"], secrets),
            });
            s.side_question_settle(id, &settled).await?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

fn event_kind(id: &str, stored: &Value) -> EventKind {
    let kind = match text(stored, "type") {
        "" => "output",
        kind => kind,
    };
    let kind = EventKind::from_adapter(kind);
    if matches!(kind, EventKind::External(_)) {
        tracing::warn!(
            run_id = id,
            "Unknown coding-agent event retained as redacted adapter data"
        );
    }

    kind
}

/// Publishes a redacted adapter event and its durable effects together.
async fn store_event(
    s: &Service,
    raw: &str,
    event: &Value,
    stored: &Value,
    checkpoint: &Checkpoint,
    secrets: &[String],
    antigravity_adapter: bool,
) -> Result<()> {
    let value = stored["item"]
        .get("text")
        .or_else(|| stored["item"].get("aggregated_output"))
        .or_else(|| stored["error"].get("message"));
    let text_value = value.map_or_else(
        || raw.to_owned(),
        |v| v.as_str().map_or_else(|| v.to_string(), str::to_owned),
    );
    let kind = event_kind(&checkpoint.id, stored);

    let provider_failure = event["type"] == "turn.failed";
    let retryable_provider_failure = provider_failure && event["runtimeDiskFailure"] != true;
    let controller_failure = event["type"] == "runner.failed";
    let antigravity_probe_failed = retryable_provider_failure
        && event["error"]["code"] == crate::antigravity::CLI_UNAVAILABLE_CODE;
    let failure = text(&event["error"], "message");
    let failure = if provider_failure && failure.is_empty() {
        "Agent turn failed."
    } else {
        failure
    };
    let failure = ((provider_failure || controller_failure) && !failure.is_empty()).then(|| {
        let message = truncate(&run_output::redact(failure, secrets), ERROR_LIMIT);
        let mut error = run_output::payload(&event["error"], secrets);
        error["message"] = message.clone().into();
        let antigravity = (antigravity_adapter && retryable_provider_failure)
            .then(|| crate::antigravity::retry_cause(&error))
            .flatten();
        let antigravity_retry = antigravity
            .is_some()
            .then(|| error["retryAfterMs"].as_i64());
        let cause = antigravity.or_else(|| {
            retryable_provider_failure
                .then(|| crate::run_retry::Cause::classify(&error))
                .flatten()
        });
        (message, cause, antigravity_retry)
    });
    let mut changes = crate::runs::RunChanges::default();
    let mut changed = false;
    if event["type"] == "thread.started" && event["thread_id"].is_string() {
        changes.session_id = Some(serde_json::from_value(event["thread_id"].clone())?);
        changes.resume_available = Some(true);
        changed = true;
    }
    if event["type"] == "context.usage" && event["usage"]["contextTokens"].is_u64() {
        changes.boundary = Some(json!({ "contextUsage": event["usage"] }));
        changed = true;
    }
    let item = &event["item"];
    let reply = item["type"] == "agent_message"
        || (event["type"] == "item.completed" && item["type"] == "proposed_plan");
    let reply_text = text(item, "text");
    let message = (reply && !reply_text.is_empty())
        .then(|| truncate(&run_output::redact(reply_text, secrets), MESSAGE_LIMIT));
    let completed = event["type"] == "turn.completed";
    if completed && !event["usage"].is_null() {
        changes.boundary = Some(json!({ "usage": event["usage"] }));
    }
    if completed || provider_failure || controller_failure {
        // The native consumer has ended even while controller/process finalization
        // still owns a Running run. Commit closure with the terminal frame itself.
        let boundary = changes.boundary.get_or_insert_with(|| json!({}));
        if completed && antigravity_adapter {
            // Missing on headless, older and unadvertised sessions. Clear any
            // previous observation even if this turn reused the same ID.
            boundary["antigravityCompactSession"] = event["antigravityCompactSession"]
                .as_str()
                .filter(|id| crate::validation::uuid(id).is_ok())
                .into();
        }
        boundary["sideQuestionsClosed"] = json!(true);
        boundary["providerTurnTerminal"] = json!(true);
        changed = true;
    }
    let antigravity_unavailable_session = antigravity_adapter
        && retryable_provider_failure
        && event["error"]["code"] == crate::antigravity::SESSION_UNAVAILABLE_CODE;
    if antigravity_unavailable_session {
        changes.session_id = Some(None);
    }
    let antigravity_requires_fresh_input = antigravity_adapter
        && provider_failure
        && (event["error"]["requiresFreshInput"] == true || antigravity_unavailable_session);
    if antigravity_requires_fresh_input {
        changes.resume_available = Some(false);
    }
    let antigravity_retry = failure.as_ref().and_then(|(_, _, retry)| *retry);
    let quota_failure = retryable_provider_failure && run_output::exhausted(event);
    let antigravity_quota_refusal = antigravity_adapter
        && retryable_provider_failure
        && (event["error"]["accountQuotaExhausted"] == true || quota_failure);
    checkpoint
        .record_event(
            kind,
            text_value,
            stored.clone(),
            EventChanges {
                run: changed.then_some(changes),
                failure: failure.map(|(message, cause, _)| (message, cause, provider_failure)),
                quota_failure,
                antigravity_quota_refusal,
                antigravity_retry,
                antigravity_requires_fresh_input,
                antigravity_paid_outcome: antigravity_adapter
                    && provider_failure
                    && (event["error"]["providerOutcomeConfirmed"] == true
                        || antigravity_probe_failed
                        || antigravity_unavailable_session
                        || event["error"]["code"] == crate::antigravity::PREFLIGHT_FAILED_CODE),
                antigravity_probe_failed,
                completed,
                finalizing: completed || provider_failure || controller_failure,
                progress_complete: super::progress::same_semantics(event, stored),
                last_message: message,
            },
        )
        .await?;
    if completed {
        let run = s.store.run(&checkpoint.id).await?;
        let outcome = &run["outcome"];
        if outcome["status"] == "completed"
            && outcome["messageId"].is_string()
            && outcome["messageId"] == *crate::waits::execution_id(&run)
        {
            s.question_complete(&checkpoint.id).await?;
        } else if outcome.is_null()
            && run["earlierQuestionsKept"] != true
            // Plan turns cannot report blocked, so they keep earlier questions.
            && !crate::chats::planning(&run)
            && !crate::chats::is_compaction(&run)
            && let Some(turn_started_at) = run["turnStartedAt"].as_i64()
        {
            s.question_complete_earlier(&checkpoint.id, turn_started_at)
                .await?;
        }
    }
    Ok(())
}

/// The notice a turn's speed check needs: every faster turn states how it runs, since the picker
/// and queue judge from cached catalogs. Each attempt of a turn checks again, on whichever account
/// it runs: only a change of outcome for the message is shown, so retries do not repeat a notice
/// and a later attempt that gets the speed after all says so.
async fn speed_notice(
    s: &Service,
    id: &str,
    event: &Value,
) -> Result<(Option<&'static str>, Value)> {
    let speed = &event["speed"];
    let outcome = if speed["confirmed"] == true {
        "confirmed"
    } else if text(speed, "applied") == crate::models::STANDARD_SPEED {
        "standard"
    } else {
        "unconfirmed"
    };
    let key = format!("turn-speed:{id}");
    let earlier = s
        .store
        .kv(&key)
        .await?
        .filter(|earlier| earlier["messageId"] == event["messageId"])
        .map(|earlier| text(&earlier, "outcome").to_owned());
    let record = json!({ "messageId": event["messageId"], "outcome": outcome });

    let message = match (outcome, earlier.as_deref()) {
        (outcome, Some(earlier)) if outcome == earlier => None,
        ("confirmed", None) => Some(
            "Codex lists the selected speed for this model here, so this turn asks for it. The account’s plan decides whether it applies.",
        ),
        ("confirmed", Some(_)) => Some(
            "Codex now lists the selected speed for this model here, so this turn asks for it. The account’s plan decides whether it applies.",
        ),
        ("standard", _) => Some(
            "Codex doesn’t list the selected speed for this model here, so this turn runs at Standard speed.",
        ),
        _ => Some(
            "The selected speed couldn’t be confirmed for this account and model. This turn asks for it but may run at Standard speed.",
        ),
    };
    Ok((message, record))
}

fn truncate(value: &str, limit: usize) -> String {
    value.chars().take(limit).collect()
}

/// A redacted notice cut to its limit, never inside a redaction marker, marked as cut.
fn cut_notice(message: &str) -> String {
    const MARKER: &str = "[redacted]";
    if message.chars().count() <= NOTICE_LIMIT {
        return message.to_owned();
    }
    let mut cut = truncate(message, NOTICE_LIMIT - 1);
    if let Some(start) = cut.rfind('[')
        && message[start..].starts_with(MARKER)
        && start + MARKER.len() > cut.len()
    {
        cut.truncate(start);
    }
    cut.push('…');
    cut
}

#[cfg(test)]
mod tests;
