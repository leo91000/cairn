use super::{Server, history, model_id};
use crate::{
    accounts::broker,
    config::Config,
    error::{Error, Result},
    skills::atomic_write,
    validation::text,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const LIMIT: usize = 2_000_000;
// Match the v1 reader as well. This is the encoded receipt including both
// the plain answer and the timeline items needed for replay.
const RECEIPT_LIMIT: usize = 8_000_000;
// V1 could write its 16 MB transcript response twice (answer and items)
// in addition to the delivery record. Never replay that oversized output.
const LEGACY_RECEIPT_LIMIT: usize = 2 * 16_000_000 + RECEIPT_LIMIT;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct LegacyDeliveries {
    message_id: String,
    delivered: HashSet<String>,
    previously_delivered: HashSet<String>,
    complete: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    message_id: String,
    #[serde(default)]
    session_id: Option<String>,
    submissions: Vec<(String, String)>,
    #[serde(default)]
    fingerprints: HashMap<String, String>,
    submitted_at: Option<i64>,
    delivered: HashSet<String>,
    previously_delivered: HashSet<String>,
    operational_notices: HashSet<String>,
    #[serde(default)]
    context_messages: HashSet<String>,
    complete: bool,
    answer: String,
    items: Vec<Value>,
}

async fn emit(events: &mpsc::Sender<Value>, value: Value) -> Result<()> {
    events
        .send(value)
        .await
        .map_err(|_| Error::unavailable("OpenCode output stopped."))
}

impl Receipt {
    fn unexpected_user(&self, info: &Value) -> bool {
        let id = text(info, "id");
        if self.context_messages.contains(id) || self.submissions.iter().any(|(_, wire)| wire == id)
        {
            return false;
        }
        // Native IDs retain only 48 timestamp bits. Creation times distinguish
        // historical messages from continuations even across an ID rollover.
        self.submitted_at
            .zip(info["time"]["created"].as_i64())
            .map_or_else(
                || {
                    self.submissions
                        .first()
                        .is_some_and(|(_, wire)| id >= wire.as_str())
                },
                |(submitted_at, created_at)| created_at >= submitted_at,
            )
    }

    async fn read(path: &Path, plan: &Value) -> Result<Option<Self>> {
        // Only a missing receipt allows a fresh submission. A previous
        // process may have completed work even if its record is unreadable.
        let file = match tokio::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)
            .await
        {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let invalid = || {
            Error::conflict(
                "Cannot verify the saved OpenCode receipt. Check the workspace before repeating the request.",
            )
        };
        if !file.metadata().await?.is_file() {
            return Err(invalid());
        }
        let id = text(&plan["execution"], "messageId");
        let bytes = crate::process::read_bounded(file, LEGACY_RECEIPT_LIMIT).await?;
        if bytes.len() > RECEIPT_LIMIT {
            // Skip the old answer and timeline without allocating either.
            // Only a distinct turn can proceed with delivery evidence alone.
            let prior: LegacyDeliveries = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
            if prior.message_id.is_empty()
                || prior.message_id == id
                || (prior.complete && !prior.delivered.contains(&prior.message_id))
            {
                return Err(invalid());
            }
            return Ok(Some(Self::next_turn(
                id,
                prior.previously_delivered,
                prior.delivered,
            )));
        }
        let value = serde_json::from_slice::<Self>(&bytes).map_err(|_| invalid())?;
        if value.complete && !value.delivered.contains(&value.message_id) {
            return Err(invalid());
        }
        // Switching agents keeps the Cairn message ID but clears the native
        // session and transfers delivered steering in the handoff context.
        // Old receipts without a session ID can still resume on v1 upgrades.
        let same_session = match plan["sessionId"].as_str() {
            Some(session) => value
                .session_id
                .as_deref()
                .is_none_or(|saved| saved == session),
            None => !plan["execution"]["context"].is_string(),
        };
        if value.message_id == id && same_session {
            return Ok(Some(value));
        }

        Ok(Some(Self::next_turn(
            id,
            value.previously_delivered,
            value.delivered,
        )))
    }

    fn next_turn(
        id: &str,
        mut previously_delivered: HashSet<String>,
        delivered: HashSet<String>,
    ) -> Self {
        // The manager can still be replacing the previous turn's inbox file.
        // Keep only its acknowledgements; a new turn must not replay old output.
        previously_delivered.extend(delivered);
        Self {
            message_id: id.into(),
            previously_delivered,
            ..Self::default()
        }
    }

    async fn save(&self, path: &Path) -> Result<()> {
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > RECEIPT_LIMIT {
            return Err(Error::too_large(
                "OpenCode's execution receipt is too large to replay safely. Check the conversation before retrying.",
            ));
        }
        atomic_write(path, &bytes).await
    }

    async fn replay(&self, plan: &Value, events: &mpsc::Sender<Value>) -> Result<()> {
        for id in &self.delivered {
            emit(
                events,
                json!({
                    "type": "chat.delivered",
                    "messageId": id,
                }),
            )
            .await?;
        }
        atomic_write(Path::new(text(plan, "output")), self.answer.as_bytes()).await?;
        for item in &self.items {
            emit(
                events,
                json!({
                    "type": "item.completed",
                    "item": item,
                }),
            )
            .await?;
        }
        emit(events, json!({ "type": "turn.completed" })).await
    }
}

fn has_tool_call(row: &Value) -> bool {
    row["content"]
        .as_array()
        .is_some_and(|parts| parts.iter().any(|part| part["type"] == "tool"))
}

// The transcript is newest first. An interruption or a provider refusal
// can terminate a step without finishing the answer. Keep walking back
// through those steps until the last completed answer or the user boundary.
fn needs_continuation(messages: &[Value], legacy_v1: bool) -> bool {
    let has_v2_turn_marker = messages
        .iter()
        .take_while(|row| text(row, "type") != "user")
        .any(|row| matches!(text(row, "type"), "synthetic" | "compaction" | "idle"));
    let pure_legacy_v1 = legacy_v1 && !has_v2_turn_marker;
    let mut seen_failed_or_interrupted = false;
    for row in messages {
        if row["error"]["type"] == "output-limit" {
            return false;
        }
        match text(row, "type") {
            "user" => return false,
            "idle" if row["outcome"] == "succeeded" => return false,
            "idle" => seen_failed_or_interrupted = true,
            "assistant" if row["finish"] == "stop" => {
                if !has_tool_call(row) {
                    return false;
                }
                if seen_failed_or_interrupted {
                    return true;
                }
                // Native v2 needs a durable idle marker to confirm whether a
                // tool-bearing stop step ended the turn or crashed before the
                // next step; let settle(true) fail closed. Imported v1 has no
                // idle or synthetic marker and never completed on a tool step.
                return pure_legacy_v1;
            }
            "assistant" if row["finish"] == "length" => return true,
            // The server can stop between a compaction checkpoint and the
            // next step. Resume the existing input without submitting it again.
            "synthetic" | "compaction" => return true,
            _ => {}
        }
    }
    false
}

fn fingerprint(message: &Value) -> String {
    let source = (&message["text"], &message["attachments"]);
    blake3::hash(&serde_json::to_vec(&source).expect("JSON message")).to_string()
}

fn wire_id(timestamp: i64, counter: u64) -> String {
    // OpenCode encodes the lower six bytes, followed by 14 random characters.
    let time = (timestamp as u64 * 4096 + counter % 4096) & 0xffff_ffff_ffff;
    let random = crate::config::id().replace('-', "");
    format!("msg_{time:012x}{}", &random[..14])
}

async fn parts(body: &str, attachments: &Value, inbox: &Path) -> Result<Vec<Value>> {
    let input = crate::attachments::input(body, attachments, inbox);
    let mut parts = input
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["type"] == "text")
        .map(|part| {
            json!({
                "type": "text",
                "text": part["text"],
            })
        })
        .collect::<Vec<_>>();
    for attachment in attachments
        .as_array()
        .into_iter()
        .flatten()
        .filter(|a| a["kind"] == "image")
    {
        let path = inbox
            .join("attachments")
            .join(text(attachment, "id"))
            .join(crate::attachments::filename(text(attachment, "name")));
        let file = tokio::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)
            .await?;
        let bytes = crate::process::read_bounded(file, crate::attachments::MAX_FILE).await?;
        let mime = text(attachment, "mediaType");
        if !mime.starts_with("image/") {
            return Err(Error::bad("Invalid OpenCode image attachment."));
        }
        parts.push(json!({
            "type": "file",
            "mime": mime,
            "filename": attachment["name"],
            "url": format!("data:{mime};base64,{}", STANDARD.encode(bytes)),
        }));
    }
    Ok(parts)
}

fn chat_item(part: &Value, native: bool) -> Option<Value> {
    let id = text(part, "id");
    Some(match text(part, "type") {
        "text" => json!({
            "id": id,
            "type": "agent_message",
            "text": part["text"],
        }),
        "reasoning" => json!({
            "id": id,
            "type": "reasoning",
            "text": part["text"],
        }),
        "tool" => {
            let state = &part["state"];
            let status = match text(state, "status") {
                "completed" => "completed",
                "error" => "failed",
                _ => "in_progress",
            };
            if part["tool"] == "todowrite" {
                // The list counts once the call succeeds; it is announced before its arguments.
                if status != "completed" {
                    return None;
                }
                let mut plan = crate::agent_plan::todos(id, &state["input"]);
                plan["status"] = status.into();
                plan
            } else if part["tool"] == "bash" {
                let mut item = json!({
                    "id": id,
                    "type": "command_execution",
                    "command": state["input"]["command"],
                    "aggregated_output": state["output"],
                    "status": status,
                });
                let exit = state["metadata"]["exit"].as_i64();
                if let Some(exit) = exit {
                    item["exit_code"] = exit.into();
                }
                if native
                    && (status == "failed" || exit.is_some_and(|exit| exit != 0))
                    && crate::native::disk_recovery::reports_error(&state["error"])
                {
                    item["error"] = "OpenCode Bash reported a local disk-space or disk-quota error (ENOSPC or EDQUOT).".into();
                }
                item
            } else {
                json!({
                    "id": id,
                    "type": "mcp_tool_call",
                    "server": "OpenCode",
                    "tool": part["tool"],
                    "arguments": state["input"],
                    "result": state["output"],
                    "error": state["error"],
                    "status": status,
                })
            }
        }
        _ => return None,
    })
}

fn native_error(error: &Value, native: bool) -> Error {
    let status = error["status"].as_u64().or(error["data"]["statusCode"]
        .as_u64()
        .or(error["statusCode"].as_u64()));
    // V2 reports account caps in streamed errors too, without an HTTP
    // status. Only the structured category or status can trigger failover.
    let category = text(error, "type");
    let quota = matches!(
        category,
        "provider.quota"
            | "provider.rate-limit"
            | "provider.budget-limit"
            | "provider.model-budget-limit"
            | "provider.free-limit"
            | "provider.go-limit"
            | "provider.chatgpt-limit"
            | "provider.chatgpt-workspace-limit"
    );
    if category == "provider.go-access" {
        return Error::bad_gateway(
            "OpenCode Go access is inactive. Check the subscription in OpenCode Console or choose another model provider.",
        );
    }
    if category == "provider.go-active" {
        return Error::bad_gateway(
            "OpenCode Go is active. Choose an OpenCode Go model to continue.",
        );
    }
    if quota || matches!(status, Some(402 | 429)) {
        return Error::coded(
            502,
            "usage_limit_reached",
            "Usage limit reached for OpenCode. Check this model provider's capacity or connect another account.",
        );
    }
    if category == "provider.auth" || matches!(status, Some(401 | 403)) {
        return Error::bad_gateway(
            "OpenCode authentication failed. Check the model provider and replace its API key in Connections.",
        );
    }
    if category == "output-limit" {
        return Error::bad_gateway(
            "OpenCode reached the output limit after continuing the response. Ask for a shorter answer or split the request into smaller steps.",
        );
    }
    if category == "compaction.failed" {
        return Error::bad_gateway(
            "OpenCode could not compact this conversation. Start a new conversation with a shorter summary of the task.",
        );
    }

    let detail = error["message"]
        .as_str()
        .or(error["data"]["message"].as_str());
    if native
        && status.is_none()
        && detail.is_some_and(|message| crate::run_output::reports_disk_error(message, true, true))
    {
        return super::disk_error();
    }
    let message = match status {
        Some(400)
            if detail.is_some_and(|message| {
                message.contains("exceeds the model context limit")
                    || message.contains("maximum context length")
            }) =>
        {
            "The request and reserved response exceed the model's context window. Start a shorter conversation or choose a model with a larger context window."
        }
        Some(400)
            if detail.is_some_and(|message| {
                message.contains("This Go model requires Global regions.")
            }) =>
        {
            "OpenCode Go requires Global regions for this model. Review your OpenCode workspace Privacy settings and select Global if appropriate, then retry. To keep your current settings, start a new conversation with another model."
        }
        _ => {
            "OpenCode could not complete this response. Check the model, provider connection, and available capacity."
        }
    };
    Error::bad_gateway(message)
}

pub(super) fn valid_id(id: &str, prefix: &str) -> bool {
    id.starts_with(prefix) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub(super) fn answer_fragment(row: &Value) -> bool {
    row["type"] == "assistant" && matches!(text(row, "finish"), "length" | "stop")
}

pub(super) fn content_text(message: &Value) -> String {
    message["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

enum Recovery {
    Submit,
    Resumed,
    Complete,
}

// The native journal holds 64 MiB after base64 and framing. Share a
// smaller JSON budget across all cumulative text and reasoning previews.
// Terminal items and receipt replay always bypass preview throttling.
const TEXT_LIMIT: usize = 8_000_000;
const PREVIEW_BUDGET: usize = 8_000_000;
const PREVIEW_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Default)]
struct Previews {
    bytes: usize,
    last: Option<Instant>,
}

impl Previews {
    fn update(&mut self, item: &Value) -> Result<Option<Value>> {
        if self.bytes >= PREVIEW_BUDGET
            || self
                .last
                .is_some_and(|last| last.elapsed() < PREVIEW_INTERVAL)
        {
            return Ok(None);
        }
        let event = json!({ "type": "item.updated", "item": item });
        let bytes = serde_json::to_vec(&event)?.len() + 1;
        if bytes > PREVIEW_BUDGET - self.bytes {
            self.bytes = PREVIEW_BUDGET;
            return Ok(None);
        }
        self.bytes += bytes;
        self.last = Some(Instant::now());
        Ok(Some(event))
    }
}

struct Turn<'a> {
    server: Server,
    cancel: &'a CancellationToken,
    plan: &'a Value,
    events: mpsc::Sender<Value>,
    session: String,
    sessions: HashSet<String>,
    receipt: Receipt,
    home: PathBuf,
    receipt_path: PathBuf,
    retries: HashMap<String, String>,
    submitted: HashSet<String>,
    pending: HashSet<String>,
    tools: HashMap<String, Value>,
    items: HashMap<String, Value>,
    previews: Previews,
    finished_items: HashSet<String>,
    wire_counter: u64,
    resumed_prompt: Option<String>,
    interrupt_requested: bool,
    parked: HashSet<String>,
    last_success: Option<String>,
    legacy_v1_recovery: bool,
    started: bool,
    settling: bool,
}

impl Turn<'_> {
    // A v1 worker retries the initial prompt on recovery. Preserve the
    // delivered follow-up and its precedence before Cairn removes it from
    // the inbox, even if a quota refusal prevents a completed answer.
    async fn project_steering(&self, id: &str) -> Result<()> {
        let messages = self.messages(&self.parked).await?;
        let mut users = Vec::new();
        let mut confirmed = false;
        for mut row in messages {
            if row["type"] != "user" {
                continue;
            }
            let Some((source, _)) = self
                .receipt
                .submissions
                .iter()
                .find(|(_, wire)| row["id"] == wire.as_str())
            else {
                continue;
            };
            if source == id {
                confirmed = true;
                row["text"] = format!(
                    "Cairn follow-up. If automatic recovery repeats the earlier request, this instruction still applies.\n{}",
                    text(&row, "text")
                ).into();
            } else if source != &self.receipt.message_id {
                continue;
            }
            users.push(row);
        }
        if !confirmed {
            return Err(Error::conflict(
                "OpenCode could not confirm the follow-up in the saved history.",
            ));
        }
        history::project(&self.home, &self.session, self.plan, users).await
    }

    async fn deliver(&mut self, id: &str, resumed: bool) -> Result<()> {
        if self.receipt.operational_notices.contains(id) {
            return Ok(());
        }
        let first = self.receipt.delivered.insert(id.into());
        if first {
            if id != self.receipt.message_id {
                self.project_steering(id).await?;
            }
            self.receipt.save(&self.receipt_path).await?;
        }
        if first || resumed {
            emit(
                &self.events,
                json!({
                    "type": "chat.delivered",
                    "messageId": id,
                }),
            )
            .await?;
        }
        Ok(())
    }

    async fn submit(&mut self, id: &str, body: &str, message: &Value) -> Result<()> {
        let attachments = &message["attachments"];
        self.wire_counter += 1;
        let submitted_at = crate::config::now();
        let wire = self
            .retries
            .remove(id)
            .unwrap_or_else(|| wire_id(submitted_at, self.wire_counter));
        let input = parts(
            body,
            attachments,
            Path::new(text(self.plan, "inputDirectory")),
        )
        .await?;
        self.receipt.submitted_at.get_or_insert(submitted_at);
        self.receipt
            .fingerprints
            .insert(wire.clone(), fingerprint(message));
        self.receipt.submissions.push((id.into(), wire.clone()));
        self.receipt.save(&self.receipt_path).await?;
        let content = input
            .iter()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("\n");
        let files = input
            .iter()
            .filter(|part| part["type"] == "file")
            .map(|part| {
                json!({
                    "uri": part["url"],
                    "name": part["filename"],
                })
            })
            .collect::<Vec<_>>();
        let message = json!({
            "id": wire,
            "text": content,
            "files": files,
            "delivery": "steer",
        });
        let path = format!("/api/session/{}/prompt", self.session);
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => return Err(Error::bad_gateway("OpenCode execution stopped.")),
            result = self.server.post(&path, &message) => result?,
        }
        if id == self.receipt.message_id && self.plan["execution"]["recovery"] == true {
            self.resumed_prompt = Some(wire);
        }
        self.submitted.insert(id.into());
        self.pending.insert(id.into());
        Ok(())
    }

    // A native prompt can be durable but still waiting for delivery. Read
    // the inbox first so promotion between reads cannot hide the prompt.
    async fn recover(&mut self) -> Result<Recovery> {
        let path = format!("/api/session/{}/inbox", self.session);
        let rows = self.server.inbox(&self.session).await?;
        let reconcile = self.plan["reconcileNativeInput"] == true;
        if reconcile {
            // Validate before filtering notices or collecting user IDs into
            // a set. Either operation could hide a conflicting delivery.
            let mut ids = HashSet::new();
            for row in &rows {
                if !valid_id(&row.id, "msg_")
                    || !ids.insert(&row.id)
                    || !matches!(row.kind.as_str(), "user" | "synthetic")
                    || (row.kind != "user"
                        && self
                            .receipt
                            .submissions
                            .iter()
                            .any(|(_, wire)| wire == &row.id))
                {
                    return Err(Error::conflict(
                        crate::worker::checkpoint::NativeResume::UNCERTAIN_MESSAGE,
                    ));
                }
            }
        }
        let notice = rows
            .iter()
            .find(|row| row.kind == "synthetic")
            .map(|row| row.id.clone());
        let mut queued = rows
            .into_iter()
            .filter(|row| row.kind == "user")
            .map(|row| row.id)
            .collect::<HashSet<_>>();
        // Interrupt leaves undelivered rows in the native inbox. A new
        // turn can promote them immediately, including steering the person
        // has since edited or withdrawn. Reconcile before any wakeup.
        if !queued.is_empty() {
            let directory = Path::new(text(self.plan, "inputDirectory"));
            let current: Vec<Value> = match crate::chat_inbox::read(directory, LIMIT).await? {
                Some(bytes) => serde_json::from_slice(&bytes)?,
                None => Vec::new(),
            };
            let mut authorized = HashMap::new();
            for message in current {
                if crate::chat_inbox::joins_turn(&message, self.plan)
                    && !message["sideQuestion"].is_object()
                    && message["sideQuestionCancelled"] != true
                    && message["questionCancelled"] != true
                {
                    authorized.insert(text(&message, "id").to_owned(), fingerprint(&message));
                }
            }
            authorized.insert(
                self.receipt.message_id.clone(),
                fingerprint(&self.plan["execution"]),
            );

            let mut stale = HashSet::new();
            for wire in &queued {
                if !valid_id(wire, "msg_") {
                    return Err(Error::bad_gateway("Invalid OpenCode inbox ID."));
                }
                let allowed = self.receipt.submissions.iter().any(|(id, saved)| {
                    wire == saved
                        && authorized
                            .get(id)
                            .is_some_and(|hash| self.receipt.fingerprints.get(wire) == Some(hash))
                });
                if !allowed {
                    self.server
                        .response(reqwest::Method::DELETE, &format!("{path}/{wire}"), None)
                        .await?;
                    stale.insert(wire.clone());
                }
            }
            self.receipt
                .submissions
                .retain(|(_, wire)| !stale.contains(wire));
            queued.retain(|wire| !stale.contains(wire));
        }
        if self.receipt.submissions.is_empty() {
            return Ok(Recovery::Submit);
        }
        // Each attempt starts a fresh, unmanaged server. It lists jobs
        // persisted by its predecessor but cannot reattach their workers.
        // Never poll those records as live work or implicitly redo them.
        if self.jobs_pending().await? {
            return Err(Error::conflict(
                "OpenCode lost contact with background work during restart. Check the workspace and send a new message before repeating any actions.",
            ));
        }
        // An enqueued item cannot also be in the transcript. In particular,
        // never search years of history for a first prompt still in the inbox.
        let messages = if self
            .receipt
            .submissions
            .iter()
            .all(|(_, wire)| queued.contains(wire))
        {
            Vec::new()
        } else {
            self.messages(&queued).await?
        };
        let mut received = HashSet::new();
        for row in messages.iter().filter(|row| row["type"] == "user") {
            self.observe_user(row)?;
            received.insert(text(row, "id").to_owned());
        }

        for (id, wire) in &self.receipt.submissions {
            if id != &self.receipt.message_id
                && self.receipt.delivered.contains(id)
                && !received.contains(wire)
                && !queued.contains(wire)
            {
                return Err(Error::conflict(
                    "OpenCode could not confirm a delivered follow-up in the saved history.",
                ));
            }
        }

        if reconcile
            && (self.plan["requireNativeInput"] == true
                || self.receipt.delivered.contains(&self.receipt.message_id))
            && !self
                .receipt
                .submissions
                .iter()
                .any(|(id, wire)| *id == self.receipt.message_id && received.contains(wire))
        {
            return Err(Error::conflict(
                crate::worker::checkpoint::NativeResume::UNCERTAIN_MESSAGE,
            ));
        }
        if reconcile
            && !self.receipt.submissions.iter().any(|(id, wire)| {
                *id == self.receipt.message_id && (received.contains(wire) || queued.contains(wire))
            })
            && self.receipt.submissions.len() != 1
        {
            return Err(Error::conflict(
                crate::worker::checkpoint::NativeResume::UNCERTAIN_MESSAGE,
            ));
        }
        let mut wake = None;
        self.receipt.submissions.retain(|(id, wire)| {
            if queued.contains(wire) && !received.contains(wire) {
                if *id == self.receipt.message_id && self.plan["execution"]["recovery"] == true {
                    self.resumed_prompt = Some(wire.clone());
                }
                wake = Some(wire.clone());
            } else if !received.contains(wire) && !self.receipt.delivered.contains(id) {
                // A receipt predates the POST. Keep the idempotency key even
                // if neither store observed it yet.
                self.retries.insert(id.clone(), wire.clone());
                return false;
            }
            self.submitted.insert(id.clone());
            true
        });
        self.pending = self.submitted.clone();

        if let Some(wire) = wake {
            if self.legacy_v1_recovery {
                self.receipt.save(&self.receipt_path).await?;
            }
            // A repeated prompt ID reconciles with the stored item before
            // waking execution. PATCH only changes a different delivery mode.
            self.server
                .post(
                    &format!("/api/session/{}/prompt", self.session),
                    &json!({
                        "id": wire,
                        "delivery": "steer",
                        "text": "",
                    }),
                )
                .await?;
        } else {
            if self.receipt.submissions.is_empty() {
                return Ok(Recovery::Submit);
            }
            if notice.is_none() && !needs_continuation(&messages, self.legacy_v1_recovery) {
                if self.settle(true).await? {
                    return Ok(Recovery::Complete);
                }
                // Follow-ups can narrow or supersede the original request.
                // Keep their precedence across a provider replacement.
                let steered = self.receipt.submissions.iter().any(|(id, _)| {
                    id != &self.receipt.message_id && !self.receipt.operational_notices.contains(id)
                });
                if !steered && !reconcile {
                    return Ok(Recovery::Submit);
                }
            }
            if self.legacy_v1_recovery {
                self.receipt.save(&self.receipt_path).await?;
            }
            self.continue_history(notice).await?;
        }

        // Every replacement needs evidence of the original delivery to open
        // steering. A queued replacement for that same ID still has to wait
        // for its own native delivery event, even if an earlier wire succeeded.
        let mut seen = HashSet::new();
        for (id, wire) in self.receipt.submissions.clone().into_iter().rev() {
            if seen.insert(id.clone()) && received.contains(&wire) {
                self.deliver(&id, true).await?;
            }
        }
        Ok(Recovery::Resumed)
    }

    async fn continue_history(&self, notice: Option<String>) -> Result<()> {
        let prompt = if self.plan["reconcileNativeInput"] == true {
            self.plan["nativeHistoryPrompt"]
                .as_str()
                .filter(|prompt| !prompt.is_empty())
                .ok_or_else(|| {
                    Error::conflict(crate::worker::checkpoint::NativeResume::UNCERTAIN_MESSAGE)
                })?
        } else {
            "Continue from the latest result or interrupted response. Preserve completed work and verify external effects before repeating any action."
        };
        let mut input = json!({
            "text": prompt,
            "delivery": "steer",
        });
        if let Some(id) = notice {
            if !valid_id(&id, "msg_") {
                return Err(Error::bad_gateway("Invalid OpenCode notice ID."));
            }
            input["id"] = id.into();
        }
        self.server
            .post(&format!("/api/session/{}/synthetic", self.session), &input)
            .await?;
        Ok(())
    }

    async fn poll_inbox(&mut self) -> Result<()> {
        let directory = Path::new(text(self.plan, "inputDirectory"));
        let Some(bytes) = crate::chat_inbox::read(directory, LIMIT).await? else {
            return Ok(());
        };
        let Ok(messages) = serde_json::from_slice::<Vec<Value>>(&bytes) else {
            return Ok(());
        };
        for message in messages {
            let id = text(&message, "id");
            if message["operationalNotice"] == true {
                self.receipt.operational_notices.insert(id.to_owned());
            }
            if id.is_empty()
                || !crate::chat_inbox::joins_turn(&message, self.plan)
                || self.submitted.contains(id)
                || self.receipt.delivered.contains(id)
                || self.receipt.previously_delivered.contains(id)
            {
                continue;
            }
            // OpenCode never announces side questions, so none should arrive. Never
            // mistake one for steering if the inbox carries it anyway.
            if message["sideQuestion"].is_object() || message["sideQuestionCancelled"] == true {
                continue;
            }
            if message["questionCancelled"] == true {
                self.submitted.insert(id.into());
                continue;
            }
            self.submit(id, text(&message, "text"), &message).await?;
        }
        Ok(())
    }

    fn observe_user(&self, info: &Value) -> Result<()> {
        if self.receipt.unexpected_user(info) {
            return Err(Error::bad_gateway(
                "OpenCode created an unsupported continuation. The new user message could not be matched to a Cairn submission. Working files were preserved. Start a new conversation.",
            ));
        }
        Ok(())
    }

    async fn append_text(&mut self, id: &str, delta: &str) -> Result<()> {
        let item = self
            .items
            .get_mut(id)
            .ok_or_else(|| Error::bad_gateway("Missing OpenCode text item."))?;
        let Value::String(content) = &mut item["text"] else {
            return Err(Error::bad_gateway("Invalid OpenCode text item."));
        };
        if content.len() + delta.len() > TEXT_LIMIT {
            return Err(Error::bad_gateway(
                "OpenCode response exceeded the supported limit.",
            ));
        }
        content.push_str(delta);
        if let Some(event) = self.previews.update(item)? {
            emit(&self.events, event).await?;
        }
        Ok(())
    }

    async fn publish_part(&mut self, part: &Value) -> Result<()> {
        let Some(item) = chat_item(part, self.plan["backend"] == "native") else {
            return Ok(());
        };
        let id = text(part, "id").to_owned();
        let completed = match text(part, "type") {
            "tool" => ["completed", "error"].contains(&text(&part["state"], "status")),
            _ => !part["time"]["end"].is_null(),
        };
        let previous = self.items.insert(id.clone(), item.clone());
        if previous.is_none() {
            emit(
                &self.events,
                json!({
                    "type": "item.started",
                    "item": item,
                }),
            )
            .await?;
        }
        if completed && self.finished_items.insert(id) {
            emit(
                &self.events,
                json!({
                    "type": "item.completed",
                    "item": item,
                }),
            )
            .await?;
        } else if previous.as_ref() != Some(&item) && !completed && part["type"] == "tool" {
            emit(
                &self.events,
                json!({
                    "type": "item.updated",
                    "item": item,
                }),
            )
            .await?;
        }
        Ok(())
    }

    // A resumed child does not emit session.created again. Only remember
    // ancestors after their chain reaches a session owned by this turn.
    async fn owns_session(&mut self, id: &str) -> Result<bool> {
        let mut child = id.to_owned();
        let mut visited = HashSet::new();
        while !self.sessions.contains(&child) {
            if !valid_id(&child, "ses_") || visited.len() >= 32 || !visited.insert(child.clone()) {
                return Ok(false);
            }
            let session = self.server.get(&format!("/api/session/{child}")).await?;
            if session["data"]["id"] != child {
                return Ok(false);
            }
            child = text(&session["data"], "parentID").to_owned();
        }
        self.sessions.extend(visited);
        Ok(true)
    }

    async fn jobs_pending(&mut self) -> Result<bool> {
        let path = format!(
            "/api/experimental/job?sessionID={}&descendants=true",
            self.session
        );
        let jobs = self.server.get(&path).await?;
        let rows = jobs["data"]
            .as_array()
            .ok_or_else(|| Error::bad_gateway("Invalid OpenCode job list."))?;
        let mut pending = false;
        for job in rows {
            if job["kind"] == "shell" && job["persistent"] == true {
                continue;
            }
            if let (Some(since), Some(started)) =
                (self.receipt.submitted_at, job["time"]["started"].as_i64())
                && started < since
            {
                continue;
            }
            pending = true;
            for key in ["sessionID", "childSessionID"] {
                let owner = text(job, key);
                if valid_id(owner, "ses_") {
                    self.sessions.insert(owner.into());
                }
            }
        }
        Ok(pending)
    }

    // OpenCode can report root success while a background shell or child
    // is still working. A completion moves from job to inbox to execution.
    // Read in that order, then settle from the final transcript.
    async fn background_pending(&mut self) -> Result<bool> {
        if self.jobs_pending().await? {
            return Ok(true);
        }
        self.parked.clear();
        for id in &self.sessions {
            for item in self.server.inbox(id).await? {
                // Interrupt parks undelivered steering in the root inbox.
                // Keep its receipt and native ID intact for reconciliation.
                if self.interrupt_requested
                    && id == &self.session
                    && item.kind == "user"
                    && self
                        .receipt
                        .submissions
                        .iter()
                        .any(|(_, wire)| *wire == item.id)
                {
                    self.parked.insert(item.id);
                } else {
                    return Ok(true);
                }
            }
        }
        let active = self.server.get("/api/session/active").await?;
        let sessions = active["data"]
            .as_object()
            .ok_or_else(|| Error::bad_gateway("Invalid OpenCode active sessions."))?;
        Ok(sessions.keys().any(|id| self.sessions.contains(id)))
    }

    async fn settle_when_idle(&mut self) -> Result<bool> {
        self.settling = self.background_pending().await?;
        if self.settling {
            return Ok(false);
        }
        self.settle(false).await
    }

    async fn on_event(&mut self, event: &Value) -> Result<bool> {
        let kind = text(event, "type");
        let data = &event["data"];
        let session = text(data, "sessionID");
        if kind == "session.created"
            && self.sessions.contains(text(data, "parentID"))
            && valid_id(session, "ses_")
        {
            self.sessions.insert(session.into());
        }
        // Forms include MCP elicitation. Never grant a native prompt, including
        // those from subagents. Cairn's own question tool is the supported path.
        if kind == "form.created" {
            let form = &data["form"];
            let owner = text(form, "sessionID");
            if owner == "global" || self.owns_session(owner).await? {
                let id = text(form, "id");
                if !valid_id(id, "frm_") {
                    return Err(Error::bad_gateway("OpenCode returned an invalid form."));
                }
                let guidance = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair(
                        "message",
                        "Native question tools are disabled. Use cairn_workspace.ask_questions to ask the user.",
                    )
                    .finish();
                self.server
                    .response(
                        reqwest::Method::DELETE,
                        &format!("/api/session/{owner}/form/{id}?{guidance}"),
                        None,
                    )
                    .await?;
            }
        }
        if kind == "permission.asked" && self.owns_session(session).await? {
            let id = text(data, "id");
            if !valid_id(id, "per_") {
                return Err(Error::bad_gateway(
                    "OpenCode returned an invalid permission request.",
                ));
            }
            self.server
                .post(
                    &format!("/api/session/{session}/permission/{id}/reply"),
                    &json!({
                        "decision": "reject",
                        "message": "This tool is outside the agent's access policy. Ask the user in your response.",
                    }),
                )
                .await?;
        }
        if session != self.session {
            return Ok(false);
        }
        let assistant = text(data, "assistantMessageID");
        match kind {
            "session.inbox.delivered" => {
                let wire = text(data, "inboxID");
                if let Some((id, _)) = self
                    .receipt
                    .submissions
                    .iter()
                    .find(|(_, native)| native == wire)
                {
                    let resumed = self
                        .resumed_prompt
                        .take_if(|pending| pending == wire)
                        .is_some();
                    self.deliver(&id.clone(), resumed).await?;
                }
            }
            "session.execution.started" if !self.started => {
                self.started = true;
                emit(&self.events, json!({ "type": "turn.started" })).await?;
            }
            "session.execution.succeeded" => {
                // OpenCode projects each terminal event evt_X into idle
                // message msg_X. This event follows all its streamed activity.
                let Some(suffix) = text(event, "id").strip_prefix("evt_") else {
                    return Err(Error::bad_gateway("Invalid OpenCode completion event."));
                };
                self.last_success = Some(format!("msg_{suffix}"));
                return self.settle_when_idle().await;
            }
            "session.execution.interrupted" if !self.interrupt_requested => {
                return Err(Error::bad_gateway("OpenCode execution stopped."));
            }
            "session.execution.failed" => {
                return Err(native_error(
                    &data["error"],
                    self.plan["backend"] == "native",
                ));
            }
            "session.text.started"
            | "session.text.delta"
            | "session.text.ended"
            | "session.reasoning.started"
            | "session.reasoning.delta"
            | "session.reasoning.ended" => {
                let category = if kind.starts_with("session.text.") {
                    "text"
                } else {
                    "reasoning"
                };
                let id = format!("{assistant}-{category}-{}", data["ordinal"]);
                if self.finished_items.contains(&id) {
                    return Ok(false);
                }
                // A subscription can begin mid-stream. Establish the stable
                // item ID even if the first observed event is a delta or end.
                if !self.items.contains_key(&id) {
                    self.publish_part(&json!({
                        "id": id,
                        "type": category,
                        "text": "",
                    }))
                    .await?;
                }
                if kind.ends_with(".ended") {
                    let content = text(data, "text");
                    if content.len() > TEXT_LIMIT {
                        return Err(Error::bad_gateway(
                            "OpenCode response exceeded the supported limit.",
                        ));
                    }
                    self.publish_part(&json!({
                        "id": id,
                        "type": category,
                        "text": content,
                        "time": { "end": true },
                    }))
                    .await?;
                } else {
                    let delta = if kind.ends_with(".delta") {
                        text(data, "delta")
                    } else {
                        text(data, "text")
                    };
                    if !delta.is_empty() {
                        self.append_text(&id, delta).await?;
                    }
                }
            }
            "session.tool.input.started"
            | "session.tool.called"
            | "session.tool.success"
            | "session.tool.failed" => {
                let id = format!("{assistant}-tool-{}", text(data, "id"));
                if kind == "session.tool.input.started" {
                    let name = match text(data, "name") {
                        "shell" => "bash",
                        other => other,
                    };
                    self.tools.insert(
                        id.clone(),
                        json!({
                            "id": id,
                            "type": "tool",
                            "tool": name,
                            "state": { "status": "running" },
                        }),
                    );
                } else if let Some(part) = self.tools.get_mut(&id) {
                    if kind == "session.tool.called" {
                        part["state"]["input"] = data["input"].clone();
                    } else {
                        part["state"]["status"] = if kind.ends_with(".success") {
                            "completed"
                        } else {
                            "error"
                        }
                        .into();
                        part["state"]["output"] = content_text(data).into();
                        part["state"]["metadata"] = data["metadata"].clone();
                        part["state"]["error"] = data["error"]["message"].clone();
                    }
                    let snapshot = part.clone();
                    self.publish_part(&snapshot).await?;
                }
            }
            _ => {}
        }
        Ok(false)
    }

    /// The abort acknowledgement and subscription use separate connections.
    /// Drain a bounded batch on each side of the response, retaining terminal
    /// outcomes and rejecting a disconnect or a stream that never settles.
    async fn drain_for_pause(
        &mut self,
        stream: &mut mpsc::Receiver<Result<Value>>,
    ) -> Result<bool> {
        for _ in 0..stream.max_capacity() {
            match stream.try_recv() {
                Ok(event) => {
                    if self.on_event(&event?).await? && self.pending.is_empty() {
                        return Ok(true);
                    }
                }
                Err(mpsc::error::TryRecvError::Empty) => return Ok(false),
                Err(mpsc::error::TryRecvError::Disconnected) => break,
            }
        }
        if stream.is_closed() || !stream.is_empty() {
            return Err(Error::bad_gateway("OpenCode execution stopped."));
        }
        Ok(false)
    }

    // V2 returns a newest-first transcript without parent IDs. Pair the
    // latest answer with the user immediately preceding it in transcript order.
    async fn messages(&self, queued: &HashSet<String>) -> Result<Vec<Value>> {
        const TURN_LIMIT: usize = 2000;

        let reconcile = self.plan["reconcileNativeInput"] == true;
        let mut seen_users = HashSet::new();
        let mut cursors = HashSet::new();
        let mut remaining = self
            .receipt
            .submissions
            .iter()
            .map(|(_, wire)| wire.as_str())
            .filter(|wire| !queued.contains(*wire))
            .collect::<HashSet<_>>();
        let mut scanning_older_pages = false;
        let mut limit = 32;
        let mut after = String::new();
        let mut rows = Vec::new();
        loop {
            let path = format!("/api/session/{}/message?limit={limit}{after}", self.session);
            // Without blob storage the CLI still inlines media. Retry the
            // same cursor, allowing a single 40 MiB message encoded as base64.
            let budget = if limit == 1 {
                64 * 1024 * 1024
            } else {
                super::LIMIT
            };
            let Some(mut page) = self.server.bounded_get(&path, budget).await? else {
                if limit == 1 {
                    return Err(Error::bad_gateway(
                        "OpenCode message exceeded the supported limit.",
                    ));
                }
                limit = 1;
                continue;
            };
            let uncertain =
                || Error::conflict(crate::worker::checkpoint::NativeResume::UNCERTAIN_MESSAGE);
            if reconcile {
                if !page["cursor"].is_object() {
                    return Err(uncertain());
                }
                let cursor = &page["cursor"]["next"];
                if !cursor.is_null() {
                    let key = cursor
                        .as_str()
                        .filter(|value| !value.is_empty())
                        .ok_or_else(uncertain)?;
                    if cursors.len() >= 100_000 || !cursors.insert(blake3::hash(key.as_bytes())) {
                        return Err(uncertain());
                    }
                }
            }
            let messages = page["data"]
                .as_array_mut()
                .ok_or_else(|| Error::bad_gateway("Invalid OpenCode transcript."))?;
            if reconcile {
                for row in messages.iter() {
                    let id = text(row, "id");
                    if scanning_older_pages && row["type"] == "user" {
                        // A late match would require a larger turn than we
                        // can restore. Never misclassify it as missing.
                        if remaining.contains(id) {
                            return Err(uncertain());
                        }
                        self.observe_user(row)?;
                    }
                    if text(row, "type").is_empty()
                        || (row["type"] == "user"
                            && (!valid_id(id, "msg_")
                                || (!scanning_older_pages && !seen_users.insert(id.to_owned()))))
                        || (row["type"] != "user"
                            && self.receipt.submissions.iter().any(|(_, wire)| wire == id))
                    {
                        return Err(uncertain());
                    }
                }
            }
            // Overlapping prompts can be promoted in reverse order. Stop
            // only after every submitted user row or a historical boundary
            // (a POST recorded in the receipt might never have arrived).
            let mut historical = false;
            for row in messages.iter().filter(|row| row["type"] == "user") {
                if !remaining.remove(text(row, "id"))
                    && self
                        .receipt
                        .submitted_at
                        .zip(row["time"]["created"].as_i64())
                        .is_some_and(|(submitted, created)| created < submitted)
                {
                    historical = true;
                }
            }
            let empty = messages.is_empty();
            if !scanning_older_pages {
                for row in messages.iter_mut() {
                    if let Some(fields) = row.as_object_mut() {
                        fields.remove("files");
                    }
                }
                rows.append(messages);
            }
            let Some(cursor) = page["cursor"]["next"].as_str() else {
                break;
            };
            if empty && reconcile {
                return Err(uncertain());
            }
            if remaining.is_empty() || (historical && !reconcile) || empty {
                break;
            }
            if rows.len() >= TURN_LIMIT {
                // A receipt predating its POST may have no corresponding
                // turn at all. Scan older pages for the exact key without
                // retaining a whole session or relying on timestamps.
                if !reconcile || self.receipt.submissions.len() != 1 {
                    return Err(Error::bad_gateway(
                        "OpenCode turn exceeded the transcript limit.",
                    ));
                }
                scanning_older_pages = true;
            }
            let query = url::form_urlencoded::Serializer::new(String::new())
                .append_pair("cursor", cursor)
                .finish();
            after = format!("&{query}");
        }
        Ok(rows)
    }

    async fn settle(&mut self, recovering: bool) -> Result<bool> {
        let messages = self.messages(&self.parked).await?;
        for message in messages.iter().filter(|row| row["type"] == "user") {
            self.observe_user(message)?;
        }
        // The job, inbox and transcript reads can overtake SSE. If another
        // execution is already durable, keep consuming the stream until its
        // terminal event arrives. Recovery has no live stream for past turns.
        if !recovering && let Some(latest) = messages.first() {
            if latest["type"] == "idle" && latest["outcome"] == "succeeded" {
                if self.last_success.as_deref() != latest["id"].as_str() {
                    return Ok(false);
                }
            } else if latest["type"] != "idle" {
                return Ok(false);
            }
        }
        let current = self
            .receipt
            .submissions
            .iter()
            .rev()
            .find(|(_, wire)| !self.parked.contains(wire))
            .map(|(_, wire)| wire);
        let position = |wire: &String| {
            messages
                .iter()
                .position(|row| row["id"] == wire.as_str() && row["type"] == "user")
        };
        if self.interrupt_requested && current.and_then(position).is_none() {
            return Err(Error::bad_gateway("OpenCode execution stopped."));
        }

        // Several steering prompts may settle together or in reverse order.
        // Match by Cairn submission order, never by wrapped native IDs.
        let mut response = None;
        for (index, (_, wire)) in self.receipt.submissions.iter().enumerate().rev() {
            let Some(at) = position(wire) else { continue };
            let start = messages[..at]
                .iter()
                .rposition(|row| row["type"] == "user")
                .map_or(0, |previous| previous + 1);
            let turn = &messages[start..at];
            // The transcript is newest first. An earlier execution's
            // answer or idle marker cannot complete a later notification.
            let latest_work = turn
                .split(|row| matches!(text(row, "type"), "synthetic" | "compaction"))
                .next()
                .unwrap_or_default();
            let terminal = latest_work.iter().find(|row| row["type"] == "idle");
            let latest = latest_work.iter().find(|row| row["type"] == "assistant");
            let interrupted = terminal.is_some_and(|idle| idle["outcome"] == "interrupted");
            // A streaming stop records both an aborted assistant and an
            // interrupted idle marker. Only that pair (or the marker alone)
            // confirms a requested stop. Keep any real failure from either row.
            let error = [terminal, latest]
                .into_iter()
                .flatten()
                .filter_map(|row| row.get("error"))
                .filter(|error| !error.is_null())
                .find(|error| !interrupted || error["type"] != "aborted");
            if let Some(error) = error {
                if current != Some(wire) || (recovering && error["type"] != "output-limit") {
                    return Ok(false);
                }
                return Err(native_error(error, self.plan["backend"] == "native"));
            }
            if interrupted {
                if self.interrupt_requested
                    && current == Some(wire)
                    && messages
                        .first()
                        .is_some_and(|row| row["type"] == "idle" && row["outcome"] == "interrupted")
                    && latest_work.first().is_some_and(|row| row["type"] == "idle")
                {
                    return Err(crate::coding_agent::stopped(
                        502,
                        "OpenCode execution stopped.",
                    ));
                }
                return Ok(false);
            }
            let succeeded = terminal.is_some_and(|idle| idle["outcome"] == "succeeded");
            let legacy_v1 = recovering && self.legacy_v1_recovery;
            let unconfirmed_stop =
                |row: &Value| row["finish"] == "stop" && !row["time"]["completed"].is_null();
            if latest_work.len() < turn.len() && (!succeeded || latest.is_none()) {
                if recovering && terminal.is_none() && latest.is_some_and(unconfirmed_stop) {
                    return Err(Error::conflict(
                        "OpenCode saved a response without confirming completion. Check the conversation before retrying.",
                    ));
                }
                return Ok(false);
            }
            let Some(latest) = latest else { continue };
            if !legacy_v1 && !succeeded {
                if recovering && terminal.is_none() && unconfirmed_stop(latest) {
                    return Err(Error::conflict(
                        "OpenCode saved a response without confirming completion. Check the conversation before retrying.",
                    ));
                }
                return Ok(false);
            }
            if latest["time"]["completed"].is_null() {
                return Ok(false);
            }
            if latest["finish"] != "stop" {
                if matches!(text(latest, "finish"), "tool-calls" | "unknown" | "")
                    && terminal.is_none()
                {
                    return Ok(false);
                }
                return Err(Error::bad_gateway(
                    "OpenCode stopped before completing the response. Check the model output limit and provider policy.",
                ));
            }
            if legacy_v1 && !succeeded && has_tool_call(latest) {
                return Ok(false);
            }
            response = Some((index, turn));
            break;
        }
        let Some((parent, turn)) = response else {
            return Ok(false);
        };
        let settled = self.receipt.submissions[..=parent]
            .iter()
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        let later = self.receipt.submissions[parent + 1..]
            .iter()
            .map(|(id, _)| id.clone())
            .collect::<HashSet<_>>();
        for id in settled {
            self.deliver(&id, false).await?;
            if !later.contains(&id) {
                self.pending.remove(&id);
            }
        }
        if !self.pending.is_empty() {
            return Ok(false);
        }
        // An output-limit continuation has its own assistant ID and
        // continues mid-text. Keep the stream IDs and the entire answer.
        self.receipt.answer.clear();
        self.receipt.items.clear();
        let mut separate = false;
        for response in turn.iter().rev().filter(|row| answer_fragment(row)) {
            let fragment = content_text(response);
            if separate && !self.receipt.answer.is_empty() && !fragment.is_empty() {
                self.receipt.answer.push_str("\n\n");
            }
            self.receipt.answer.push_str(&fragment);
            separate = response["finish"] == "stop";
            for (ordinal, part) in response["content"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|part| part["type"] == "text")
                .enumerate()
            {
                self.receipt.items.push(json!({
                    "id": format!("{}-text-{ordinal}", text(response,"id")),
                    "type": "agent_message",
                    "text": part["text"],
                }));
            }
        }
        let mut history = messages;
        if let Some(start) = history.iter().rposition(|row| {
            self.receipt
                .submissions
                .iter()
                .any(|(_, id)| row["id"] == id.as_str())
        }) {
            history.truncate(start + 1);
            history::project(&self.home, &self.session, self.plan, history).await?;
        }
        self.receipt.save(&self.receipt_path).await?;
        Ok(true)
    }

    async fn complete(&mut self) -> Result<()> {
        self.receipt.complete = true;
        self.receipt.save(&self.receipt_path).await?;
        self.receipt.replay(self.plan, &self.events).await
    }
}

pub async fn run(
    config: &Config,
    plan: Value,
    events: mpsc::Sender<Value>,
    cancel: CancellationToken,
) -> Result<()> {
    // Only an active prompt needs time to abort. A stop before dispatch
    // must drop preparation, including subscription and history reads.
    let active = AtomicBool::new(false);
    let running = execute(config, plan, events, cancel.clone(), &active);
    tokio::pin!(running);
    tokio::select! {
        result = &mut running => result,
        () = cancel.cancelled() => {
            if !active.load(Ordering::Relaxed) {
                return Err(Error::bad_gateway("OpenCode execution stopped."));
            }
            tokio::time::timeout(Duration::from_millis(1200), &mut running).await
                .unwrap_or_else(|_| Err(Error::bad_gateway("OpenCode execution stopped.")))
        }
    }
}

async fn execute(
    config: &Config,
    plan: Value,
    events: mpsc::Sender<Value>,
    cancel: CancellationToken,
    active: &AtomicBool,
) -> Result<()> {
    if plan["sandbox"] != "yolo" {
        return Err(Error::bad(
            "OpenCode currently requires an isolated YOLO execution environment.",
        ));
    }
    let initial = text(&plan["execution"], "messageId");
    let receipt_path = Path::new(text(&plan, "output")).with_extension("opencode-receipt.json");
    let saved = Receipt::read(&receipt_path, &plan).await?;
    if plan["reconcileNativeInput"] == true {
        // Only a session-bound receipt can map the Cairn input to the
        // idempotency key persisted before POST. Never invent a new key.
        let uncertain =
            || Error::conflict(crate::worker::checkpoint::NativeResume::UNCERTAIN_MESSAGE);
        let receipt = saved.as_ref().ok_or_else(uncertain)?;
        // Each side of the mapping must be unique before replaying a
        // completion, changing the inbox or waking a pending submission.
        let mut inputs = HashMap::new();
        let mut keys = HashSet::new();
        for (id, wire) in &receipt.submissions {
            if id.is_empty()
                || !valid_id(wire, "msg_")
                || !keys.insert(wire)
                || inputs.insert(id.as_str(), wire.as_str()).is_some()
            {
                return Err(uncertain());
            }
        }
        let wire = inputs.get(initial).copied().ok_or_else(uncertain)?;
        if receipt.session_id.is_none()
            || receipt.session_id.as_deref() != plan["sessionId"].as_str()
            || receipt.fingerprints.get(wire) != Some(&fingerprint(&plan["execution"]))
        {
            return Err(uncertain());
        }
    }
    if let Some(receipt) = saved
        .as_ref()
        .filter(|r| r.complete && r.delivered.contains(initial))
    {
        return receipt.replay(&plan, &events).await;
    }
    let home = std::env::var_os("CAIRN_OPENCODE_HOME")
        .map_or_else(|| config.home.join(".opencode"), PathBuf::from);
    let credentials = broker::request(
        &broker::socket(&home),
        &broker::Request::default(),
        Duration::from_secs(10),
    )
    .await?;
    let (provider, model) = model_id(text(&plan, "model"))?;
    if credentials["modelProvider"] != provider {
        return Err(Error::bad(
            "This OpenCode account does not match the selected model provider.",
        ));
    }
    let mut native = plan["opencodeConfig"].clone();
    if !native.is_object() {
        native = json!({});
    }
    native["model"] = plan["model"].clone();
    native["small_model"] = plan["model"].clone();
    native["enabled_providers"] = json!([provider]);
    // V2 releases ship the agent plan tool and blob storage as opt-ins.
    // Respect explicit preferences in existing native profiles.
    if native["experimental"].is_null() {
        native["experimental"] = json!({});
    }
    if let Some(flags) = native["experimental"].as_object_mut() {
        flags.entry("todo").or_insert(json!(true));
        flags.entry("media_blob").or_insert(json!(true));
    }
    native["automations"] = false.into();
    native["update"] = "disable".into();
    native["share"] = "disabled".into();
    native["autoupdate"] = false.into();
    native["plugin"] = json!([]);
    if !native["compaction"].is_object() {
        native["compaction"] = json!({});
    }
    // V2 keeps the submitted user row and writes a separate compaction
    // checkpoint in the same session. Respect an explicit profile opt-out.
    if native["compaction"]["auto"].is_null() {
        native["compaction"]["auto"] = true.into();
    }
    native["compaction"]["background"] = false.into();
    native["compaction"]["prune"] = false.into();
    if native["permission"].is_null() {
        native["permission"] = json!({ "*": "allow" });
    }
    native["permission"]["question"] = "deny".into();
    let mut selection = json!({ "id": model, "providerID": provider });
    if !text(&plan, "reasoning").is_empty() {
        selection["variant"] = plan["reasoning"].clone();
    }
    // V2 prompts carry user text and files only. Load managed instructions
    // through the isolated global instruction file on every server start.
    let instructions = text(&plan, "instructions").as_bytes();
    // OpenCode silently drops larger guidance files. Never start a turn
    // without the managed instructions that were frozen for it.
    if instructions.len() > 512 * 1024 {
        return Err(Error::bad(
            "OpenCode instructions exceed 512 KiB. Shorten agent instructions or remove skills before retrying.",
        ));
    }
    let directory = home.join(super::CONFIG_DIR);
    crate::skills::private_dir(&directory).await?;
    atomic_write(&directory.join("AGENTS.md"), instructions).await?;
    crate::performance::startup::phase("engine_start");
    let server = tokio::select! {
        result = crate::performance::wait(
            "opencode_startup",
            Server::start(config, &home, Path::new(text(&plan, "cwd")), &native, Some(&credentials), plan["backend"] == "native"),
        ) => result?,
        () = cancel.cancelled() => return Err(Error::bad_gateway("OpenCode execution stopped.")),
    };
    crate::performance::startup::phase("session_open");
    let resume = plan["sessionId"]
        .as_str()
        .or_else(|| saved.as_ref()?.session_id.as_deref());
    let session = if let Some(id) = resume {
        if !valid_id(id, "ses_") {
            return Err(Error::bad("Invalid OpenCode session."));
        }
        let saved_session = server.get(&format!("/api/session/{id}")).await?["data"].take();
        if saved_session["id"] != id {
            return Err(Error::conflict(
                "The OpenCode session is unavailable. Working files were preserved.",
            ));
        }
        if saved_session["location"]["directory"] != plan["cwd"] {
            server
                .post(
                    &format!("/api/session/{id}/move"),
                    &json!({ "directory": plan["cwd"] }),
                )
                .await?;
        }
        server
            .post(
                &format!("/api/session/{id}/model"),
                &json!({ "model": selection }),
            )
            .await?;
        id.to_owned()
    } else {
        text(&server.create(&selection).await?["data"], "id").to_owned()
    };
    if !valid_id(&session, "ses_") {
        return Err(Error::bad_gateway("OpenCode returned an invalid session."));
    }
    // Once thread.started is observed, a downgraded worker can be asked
    // to resume this session even if no prompt has been delivered yet.
    if resume.is_none() {
        history::project(&home, &session, &plan, Vec::new()).await?;
    }
    // A shell must not inherit the server's inline provider and MCP keys.
    server
        .response(
            reqwest::Method::PUT,
            &format!("/api/session/{session}/environment"),
            Some(&json!({ "variables": super::environment(config, &home) })),
        )
        .await?;
    // A handoff can reuse a v1 message ID. Replace its unbound receipt
    // before the manager can retry with the newly announced session ID.
    let bind_handoff =
        resume.is_none() && saved.is_some() && plan["execution"]["context"].is_string();
    let legacy_v1_recovery = saved
        .as_ref()
        .is_some_and(|r| r.session_id.is_none() && !r.submissions.is_empty());
    let mut receipt = saved.unwrap_or_else(|| Receipt {
        message_id: initial.into(),
        ..Receipt::default()
    });
    receipt.session_id = Some(session.clone());
    if bind_handoff {
        receipt.save(&receipt_path).await?;
    }
    emit(
        &events,
        json!({
            "type": "thread.started",
            "thread_id": session,
        }),
    )
    .await?;
    let mut turn = Turn {
        server,
        cancel: &cancel,
        plan: &plan,
        events,
        sessions: HashSet::from([session.clone()]),
        session,
        receipt,
        home,
        receipt_path,
        retries: HashMap::new(),
        submitted: HashSet::new(),
        pending: HashSet::new(),
        tools: HashMap::new(),
        items: HashMap::new(),
        previews: Previews::default(),
        finished_items: HashSet::new(),
        wire_counter: 0,
        resumed_prompt: None,
        interrupt_requested: false,
        parked: HashSet::new(),
        last_success: None,
        legacy_v1_recovery,
        started: false,
        settling: false,
    };
    let mut stream = turn.server.subscribe().await?;
    match turn.recover().await? {
        Recovery::Complete => return turn.complete().await,
        Recovery::Resumed => {}
        Recovery::Submit => {
            let mut message = crate::chats::execution_text(&plan);
            if plan["reconcileNativeInput"] == true {
                if !turn.retries.contains_key(initial) {
                    return Err(Error::conflict(
                        crate::worker::checkpoint::NativeResume::UNCERTAIN_MESSAGE,
                    ));
                }
            } else if plan["execution"]["recovery"] == true {
                message = format!(
                    "Continue the interrupted request. Preserve completed work and verify external effects before repeating an action.\n{message}"
                );
            }
            turn.submit(initial, &message, &plan["execution"]).await?;
        }
    }
    turn.legacy_v1_recovery = false;
    active.store(true, Ordering::Relaxed);
    let mut publication =
        crate::chat_inbox::Publication::new(Path::new(text(turn.plan, "inputDirectory")));
    let mut timer = tokio::time::interval(Duration::from_millis(250));
    loop {
        tokio::select! {
            () = cancel.cancelled() => {
                if turn.drain_for_pause(&mut stream).await? {
                    return turn.complete().await;
                }
                let abort = turn.server.abort(&turn.session);
                let confirmed = tokio::time::timeout(Duration::from_secs(1), abort).await;
                turn.interrupt_requested = matches!(confirmed, Ok(Ok(true)));
                // The HTTP reply only acknowledges the request. The outer
                // cancellation deadline bounds this drain. Only an idle,
                // durably interrupted submission can certify a pause.
                loop {
                    if turn.drain_for_pause(&mut stream).await? {
                        return turn.complete().await;
                    }
                    if !turn.interrupt_requested {
                        return Err(Error::bad_gateway("OpenCode execution stopped."));
                    }
                    if turn.settle_when_idle().await? {
                        return turn.complete().await;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
            }
            () = publication.changed(&cancel) => turn.poll_inbox().await?,
            _ = timer.tick() => {
                turn.poll_inbox().await?;
                if turn.settling && turn.settle_when_idle().await? {
                    return turn.complete().await;
                }
            }
            event = stream.recv() => {
                let event = event.unwrap_or_else(|| Err(Error::bad_gateway("OpenCode event stream closed.")))?;
                if turn.on_event(&event).await? {
                    turn.poll_inbox().await?;
                    if turn.pending.is_empty() { return turn.complete().await; }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escaped_previews_share_one_turn_budget_across_items() {
        let mut previews = Previews {
            bytes: PREVIEW_BUDGET - 256,
            last: None,
        };
        let item = json!({ "id": "first", "type": "agent_message", "text": "\0".repeat(64) });
        assert!(previews.update(&item).unwrap().is_none());
        let next = json!({ "id": "second", "type": "reasoning", "text": "next" });
        assert!(previews.update(&next).unwrap().is_none());
    }

    #[tokio::test]
    async fn replay_after_handoff_requires_the_receipts_native_session() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("receipt");
        let receipt = Receipt {
            message_id: "original".into(),
            session_id: Some("ses_first".into()),
            delivered: HashSet::from(["original".into(), "steer".into()]),
            complete: true,
            ..Receipt::default()
        };
        receipt.save(&path).await.unwrap();

        let mut plan = json!({
            "execution": { "messageId": "original", "context": "User: Inspect only" },
        });
        for session in [Value::Null, json!("ses_second")] {
            plan["sessionId"] = session;
            let fresh = Receipt::read(&path, &plan).await.unwrap().unwrap();
            assert!(!fresh.complete);
            assert!(fresh.session_id.is_none());
            assert!(fresh.previously_delivered.contains("steer"));
        }

        plan["sessionId"] = "ses_first".into();
        assert!(Receipt::read(&path, &plan).await.unwrap().unwrap().complete);
    }

    #[tokio::test]
    async fn unreadable_receipts_block_submission_and_oversized_updates_preserve_the_last_record() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("receipt");
        let plan = json!({ "execution": { "messageId": "original" } });
        assert!(Receipt::read(&path, &plan).await.unwrap().is_none());
        let mut receipt = Receipt {
            message_id: "original".into(),
            delivered: HashSet::from(["original".into()]),
            ..Receipt::default()
        };
        receipt.save(&path).await.unwrap();
        receipt.complete = true;
        for i in 0..4 {
            let fragment = "a".repeat(1_000_000);
            receipt.answer.push_str(&fragment);
            receipt.items.push(json!({
                "type": "agent_message",
                "id": format!("msg_{i}"),
                "text": fragment,
            }));
        }
        assert_eq!(receipt.save(&path).await.unwrap_err().status, 413);
        let saved = Receipt::read(&path, &plan).await.unwrap().unwrap();
        assert!(!saved.complete);
        assert!(saved.delivered.contains("original"));

        tokio::fs::write(&path, b"{").await.unwrap();
        assert!(Receipt::read(&path, &plan).await.is_err());
        tokio::fs::write(&path, serde_json::to_vec(&receipt).unwrap())
            .await
            .unwrap();
        assert!(Receipt::read(&path, &plan).await.is_err());
    }

    #[test]
    fn native_session_error_diagnoses_disk_pressure_without_forwarding_provider_data() {
        let error =
            json!({ "name": "UnknownError", "data": {"message": "PRIVATE OPEN CODE EDQUOT"} });
        let reported = native_error(&error, true);
        assert!(reported.message.contains("EDQUOT"));
        assert!(!reported.message.contains("PRIVATE"));
        assert!(!native_error(&error, false).message.contains("EDQUOT"));
        for status in [401, 403, 429, 503] {
            let provider =
                json!({"data": {"statusCode": status, "message": "Provider reported EDQUOT"}});
            let native = native_error(&provider, true);
            assert_eq!(native.message, native_error(&provider, false).message);
            assert!(!native.message.contains("EDQUOT"));
        }
    }

    #[test]
    fn a_failed_opencode_edit_reports_native_disk_pressure() {
        let part = json!({
            "id": "edit-1", "type": "tool", "tool": "edit",
            "state": { "status": "error", "error": "ENOSPC: no space left on device" },
        });
        let item = chat_item(&part, true).unwrap();
        assert!(crate::run_output::native_disk_failure_hint(
            &json!({ "type": "item.completed", "item": item })
        ));
    }

    #[test]
    fn completed_bash_part_can_contain_a_failed_process() {
        let part = json!({
            "id": "prt_1",
            "type": "tool",
            "tool": "bash",
            "state": {
                "status": "completed",
                "input": { "command": "cargo build" },
                "output": "No space left on device",
                "metadata": { "exit": 101 },
            },
        });
        let item = chat_item(&part, true).unwrap();
        assert_eq!(item["exit_code"], 101);
        assert_eq!(item["aggregated_output"], "No space left on device");
        assert!(!crate::run_output::native_disk_failure_hint(&json!({
            "type": "item.completed",
            "item": item,
        })));
    }

    #[test]
    fn bash_disk_diagnostics_are_bounded_and_native_only() {
        let part = json!({
            "id": "bash", "type": "tool", "tool": "bash",
            "state": { "status": "error", "error": {
                "message": format!("{} EDQUOT", "PRIVATE".repeat(30_000)),
            }},
        });
        let native = chat_item(&part, true).unwrap();
        assert!(crate::run_output::native_disk_failure_hint(&json!({
            "type": "item.completed", "item": native,
        })));
        assert!(!native.to_string().contains("PRIVATE"));
        assert!(chat_item(&part, false).unwrap().get("error").is_none());
    }

    #[test]
    fn todowrite_shows_as_the_agent_plan_once_it_succeeds() {
        let todos = json!([
            {
                "id": "1",
                "content": "Check the workspace",
                "status": "completed",
                "priority": "high",
            },
            {
                "id": "2",
                "content": "Write a changelog",
                "status": "cancelled",
                "priority": "low",
            },
        ]);
        let part = |status: &str| {
            json!({
                "id": "prt_1",
                "type": "tool",
                "tool": "todowrite",
                "state": {
                    "status": status,
                    "input": { "todos": todos },
                    "output": "[]",
                },
            })
        };

        // A call still running, or one that failed, did not change the plan.
        assert!(chat_item(&part("running"), false).is_none());
        assert!(chat_item(&part("error"), false).is_none());
        let item = chat_item(&part("completed"), false).unwrap();

        assert_eq!(item["type"], "todo_list");
        assert_eq!(item["status"], "completed");
        assert_eq!(item["items"][0]["text"], "Check the workspace");
        assert_eq!(item["items"][0]["completed"], true);
        assert_eq!(item["items"][1]["status"], "cancelled");
        assert!(item.get("result").is_none());
    }

    #[test]
    fn wire_ids_use_the_native_six_byte_timestamp() {
        let id = wire_id(1_800_000_000_000, 1);
        assert_eq!(id.len(), 30);
        assert_eq!(&id[..16], "msg_3185c5000001");
    }

    #[test]
    fn continuation_detection_uses_creation_time_instead_of_wrapped_ids() {
        let receipt = Receipt {
            submitted_at: Some(1_800_000_000_000),
            submissions: vec![("initial".into(), "msg_ffffffffffffabcdefghijklmn".into())],
            ..Receipt::default()
        };
        assert!(!receipt.unexpected_user(&json!({
            "id": "msg_ffffffffffffabcdefghijklmn",
            "time": { "created": 1_800_000_000_001_i64 },
        })));
        assert!(!receipt.unexpected_user(&json!({
            "id": "msg_ffffffffffffzyxwvutsrqponm",
            "time": { "created": 1_799_999_999_999_i64 },
        })));
        assert!(receipt.unexpected_user(&json!({
            "id": "msg_000000000000abcdefghijklmn",
            "time": { "created": 1_800_000_000_000_i64 },
        })));
    }
}
