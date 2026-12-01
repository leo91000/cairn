use super::{GEMINI, GOOGLE_CLOUD, hook::Mode, turn};
use crate::{
    attachments,
    coding_agent::acp::{Client, Message, PreparedRequest, RequestResult},
    error::{Error, Result},
    rpc::jsonrpc::{self, ErrorObject},
    validation::text,
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use regex::Regex;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::LazyLock,
};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt},
    process::{Child, ChildStdin},
};

const EXECUTOR_WARNING: &str = "\n⚠ agent executor error: ";

static WORKER_LOG_HEADER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?m)^[IWEF][0-9]{4} [0-9]{2}:[0-9]{2}:[0-9]{2}\.[0-9]+ +[0-9]+ ([^:\s]+):[0-9]+\] ",
    )
    .expect("valid Antigravity worker log header")
});

pub(super) fn args(mode: Mode) -> Vec<String> {
    let mut args: Vec<_> = ["acp", "--process-per-session", "--disable-telemetry"]
        .map(str::to_owned)
        .into();
    if mode != Mode::Side {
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
        diagnostic: Option<Value>,
    },
}

/// Translates Antigravity's ACP events into native steps for the same Cairn
/// receipt, delivery and provider-diagnostic handling as the headless adapter.
pub(super) struct Session {
    client: Client<ChildStdin>,
    pub id: String,
    pending: Option<Prompt>,
    next_step: i64,
    logs: Vec<WorkerLog>,
}

struct WorkerLog {
    file: tokio::fs::File,
    offset: Option<u64>,
}

struct Prompt {
    id: u64,
    answer: String,
    answer_step: i64,
    tools: HashMap<String, (i64, Value)>,
    deferred_text: Vec<DeferredText>,
    deferred_bytes: usize,
}

enum DeferredText {
    Literal(String),
    Warning(String),
}

impl Session {
    pub async fn open(
        child: &mut Child,
        home: &Path,
        plan: &Value,
        credentials: &Value,
        mode: Mode,
        previous: &str,
    ) -> Result<Self> {
        let log_directory = home.join(".gemini/antigravity-cli/log");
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
        let previous_logs = worker_paths(&log_directory).await;
        let cwd = Path::new(text(plan, "cwd"));
        let session = client
            // The private native MCP configuration preserves enabledTools as well
            // as headers. ACP's MCP server descriptors carry connection details.
            .open(cwd, (!previous.is_empty()).then_some(previous), json!([]))
            .await
            .map_err(|error| match error.code.as_deref() {
                Some("acp_-32000") => Error::conflict(
                    "Antigravity could not use this account. Reconnect it or update its credentials in Connections.",
                ),
                Some("acp_-32002") if !previous.is_empty() => turn::unavailable_session(),
                _ => error,
            })?;
        let id = turn::conversation_id(text(&session, "sessionId"))?.to_owned();
        if !previous.is_empty() && previous != id {
            return Err(turn::unavailable_session());
        }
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
                .call(
                    "session/set_model",
                    json!({ "sessionId": id, "modelId": model }),
                )
                .await
                .map_err(|_| model_unavailable())?;
        }
        let mode = if mode == Mode::Plan {
            "plan"
        } else {
            "default"
        };
        if mode != text(&session["modes"], "currentModeId") {
            client
                .call(
                    "session/set_mode",
                    json!({ "sessionId": id, "modeId": mode }),
                )
                .await?;
        }
        let logs = match child.id().and_then(|id| i32::try_from(id).ok()) {
            Some(root) => open_worker_logs(&log_directory, root, &previous_logs).await,
            None => Vec::new(),
        };
        Ok(Self {
            client,
            id,
            pending: None,
            next_step: 0,
            logs,
        })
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
        if self.client.accepts_images() {
            let mut remaining = attachments::MAX_FILE;
            for attachment in attachments.as_array().into_iter().flatten() {
                if let Some((image, size)) = image_block(attachment, inbox, remaining).await {
                    remaining -= size;
                    prompt.push(image);
                }
            }
        }
        if prompt.is_empty() {
            return Err(Error::bad("Give Antigravity a message or attachment."));
        }
        for log in &mut self.logs {
            log.offset = log
                .file
                .metadata()
                .await
                .ok()
                .map(|metadata| metadata.len());
        }
        self.client.prepare_prompt(&self.id, prompt)
    }

    pub async fn dispatch(&mut self, prompt: PreparedRequest) -> Result<()> {
        let id = self.client.dispatch(prompt).await?;
        self.next_step += 1;
        self.pending = Some(Prompt {
            id,
            answer: String::new(),
            answer_step: self.next_step,
            tools: HashMap::new(),
            deferred_text: Vec::new(),
            deferred_bytes: 0,
        });
        Ok(())
    }

    pub async fn cancel(&mut self) {
        let _ = self.client.cancel(&self.id).await;
    }

    pub async fn receive(&mut self) -> Result<Option<Message>> {
        self.client.receive().await
    }

    pub async fn events(&mut self, message: Message) -> Result<Vec<Event>> {
        match message {
            Message::Request { id, method, params } => {
                self.client.respond(id, method, params).await?;
            }
            Message::Update { session_id, update } if session_id == self.id => {
                let Some(prompt) = &mut self.pending else {
                    return Ok(Vec::new());
                };
                let step = match text(&update, "sessionUpdate") {
                    "agent_message_chunk" => {
                        let delta = text(&update["content"], "text");
                        if delta.is_empty() {
                            return Ok(Vec::new());
                        }
                        if prompt
                            .answer
                            .len()
                            .saturating_add(prompt.deferred_bytes)
                            .saturating_add(delta.len())
                            > 8_000_000
                        {
                            return Err(Error::bad_gateway(
                                "Antigravity response exceeded the supported limit.",
                            ));
                        }
                        let warning = executor_warning(delta).is_some();
                        if !prompt.deferred_text.is_empty() || warning {
                            // Keep succeeding text in order until the worker
                            // log can distinguish answer text from a refusal.
                            prompt.deferred_bytes += delta.len();
                            if warning {
                                prompt
                                    .deferred_text
                                    .push(DeferredText::Warning(delta.into()));
                            } else if let Some(DeferredText::Literal(previous)) =
                                prompt.deferred_text.last_mut()
                            {
                                previous.push_str(delta);
                            } else {
                                prompt
                                    .deferred_text
                                    .push(DeferredText::Literal(delta.into()));
                            }
                            return Ok(Vec::new());
                        }
                        prompt.answer.push_str(delta);
                        answer_step(prompt.answer_step, "ACTIVE", delta)
                    }
                    "tool_call" | "tool_call_update" => {
                        let id = text(&update, "toolCallId");
                        if id.is_empty() {
                            return Err(Error::bad_gateway(
                                "Antigravity returned a tool call without an ID.",
                            ));
                        }
                        let (index, call) = prompt.tools.entry(id.into()).or_insert_with(|| {
                            self.next_step += 1;
                            (self.next_step, json!({}))
                        });
                        for (name, value) in update.as_object().into_iter().flatten() {
                            call[name] = value.clone();
                        }
                        let mut events = vec![Event::Step(tool_step(*index, call))];
                        if let Some(changes) = file_changes(*index, call) {
                            events.push(Event::Step(changes));
                        }
                        return Ok(events);
                    }
                    // A thought is evidence of execution but is not user output.
                    "agent_thought_chunk" => json!({ "step_type": "checkpoint" }),
                    _ => return Ok(Vec::new()),
                };
                return Ok(vec![Event::Step(step)]);
            }
            Message::Reply { id, result } => {
                let mut prompt = self
                    .pending
                    .take()
                    .filter(|prompt| prompt.id == id)
                    .ok_or_else(|| {
                        Error::bad_gateway("Antigravity returned an unexpected ACP response.")
                    })?;
                let mut events = Vec::new();
                let mut refusal = None;
                if !prompt.deferred_text.is_empty() {
                    let mut errors = self.executor_errors().await;
                    // A terminal warning follows model text. One observed log
                    // record corroborates one chunk, even for identical text.
                    for chunk in prompt.deferred_text.iter_mut().rev() {
                        if let DeferredText::Warning(delta) = chunk
                            && let Some(warning) = executor_warning(delta)
                            && let Some(count) = errors.get_mut(warning)
                            && *count > 0
                        {
                            *count -= 1;
                            refusal.get_or_insert_with(|| warning.to_owned());
                            delta.clear();
                        }
                    }
                    let delta: String = prompt
                        .deferred_text
                        .into_iter()
                        .map(|chunk| match chunk {
                            DeferredText::Literal(delta) | DeferredText::Warning(delta) => delta,
                        })
                        .collect();
                    if !delta.is_empty() {
                        prompt.answer.push_str(&delta);
                        events.push(Event::Step(answer_step(
                            prompt.answer_step,
                            "ACTIVE",
                            &delta,
                        )));
                    }
                }
                let diagnostic = refusal
                    .as_deref()
                    .map(|warning| json!({ "short_error": warning }));
                let (status, error) = match &result {
                    _ if refusal.is_some() => ("ERROR", refusal.as_deref().unwrap_or_default()),
                    Ok(result) if result["stopReason"] == "end_turn" => ("SUCCESS", ""),
                    Ok(result) if result["stopReason"] == "max_tokens" => {
                        ("ERROR", "Antigravity reached its output limit.")
                    }
                    Ok(result) if result["stopReason"] == "cancelled" => {
                        ("ERROR", "Antigravity cancelled this prompt.")
                    }
                    Ok(_) => ("ERROR", "Antigravity stopped before completing the prompt."),
                    Err(error) => ("ERROR", text(error, "message")),
                };
                let finished = answer_step(prompt.answer_step, "DONE", "");
                let result = json!({
                    "status": status,
                    "response": prompt.answer,
                    "error": error,
                });
                if !prompt.answer.is_empty() {
                    events.push(Event::Step(finished));
                }
                events.push(Event::Result { result, diagnostic });
                return Ok(events);
            }
            Message::Notification | Message::Update { .. } => {}
        }
        Ok(Vec::new())
    }

    async fn executor_errors(&mut self) -> HashMap<String, usize> {
        let mut errors = HashMap::new();
        for log in &mut self.logs {
            if let Some(offset) = log.offset
                && let Ok(content) = read_log_since(&mut log.file, offset).await
            {
                collect_worker_errors(&content, &mut errors);
            }
        }
        errors
    }
}

fn executor_warning(delta: &str) -> Option<&str> {
    delta.strip_prefix(EXECUTOR_WARNING)?.strip_suffix('\n')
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

async fn worker_paths(directory: &Path) -> HashSet<PathBuf> {
    let mut paths = HashSet::new();
    if let Ok(mut entries) = tokio::fs::read_dir(directory).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            if name.starts_with("acp-worker-") && name.ends_with(".log") {
                paths.insert(entry.path());
            }
        }
    }
    paths
}

/// Pin only logs open by our native processes before any prompt can run tools.
async fn open_worker_logs(
    directory: &Path,
    root: i32,
    previous: &HashSet<PathBuf>,
) -> Vec<WorkerLog> {
    let processes = tokio::task::spawn_blocking(move || turn::process_tree(root))
        .await
        .unwrap_or_default();
    let paths = worker_paths(directory).await;
    let mut logs = Vec::new();
    for path in paths.difference(previous) {
        let Some(pid) = path
            .file_stem()
            .and_then(|name| name.to_str())
            .and_then(|name| name.rsplit_once('-'))
            .and_then(|(_, pid)| pid.parse::<i32>().ok())
        else {
            continue;
        };
        if !processes.contains(&pid) {
            continue;
        }
        if let Some(file) = open_owned_log(path, pid).await {
            logs.push(WorkerLog { file, offset: None });
        }
    }
    logs
}

async fn open_owned_log(path: &Path, pid: i32) -> Option<tokio::fs::File> {
    let file = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .await
        .ok()?;
    let metadata = file
        .metadata()
        .await
        .ok()
        .filter(std::fs::Metadata::is_file)?;
    let mut fds = tokio::fs::read_dir(format!("/proc/{pid}/fd")).await.ok()?;
    while let Ok(Some(fd)) = fds.next_entry().await {
        if tokio::fs::metadata(fd.path())
            .await
            .is_ok_and(|opened| opened.dev() == metadata.dev() && opened.ino() == metadata.ino())
        {
            return Some(file);
        }
    }
    None
}

async fn read_log_since(file: &mut tokio::fs::File, offset: u64) -> std::io::Result<String> {
    const LIMIT: u64 = 128 * 1024;
    let end = file.metadata().await?.len();
    if end <= offset {
        return Ok(String::new());
    }
    let start = offset.max(end.saturating_sub(LIMIT));
    file.seek(std::io::SeekFrom::Start(start)).await?;
    let mut content = Vec::new();
    file.take(end - start).read_to_end(&mut content).await?;
    let content = if start > offset {
        content
            .splitn(2, |&byte| byte == b'\n')
            .nth(1)
            .unwrap_or_default()
    } else {
        &content
    };
    Ok(String::from_utf8_lossy(content).into_owned())
}

fn collect_worker_errors(log: &str, errors: &mut HashMap<String, usize>) {
    let mut headers = WORKER_LOG_HEADER.captures_iter(log).peekable();
    while let Some(header) = headers.next() {
        let frame = header.get(0).expect("log header capture");
        let next = headers
            .peek()
            .and_then(|next| next.get(0))
            .map_or(log.len(), |next| next.start());
        if frame.as_str().starts_with('E')
            && &header[1] == "errorreport.go"
            && let Some(warning) = log[frame.end()..next]
                .strip_suffix('\n')
                .and_then(|record| record.strip_prefix("agent executor error: "))
        {
            *errors.entry(warning.to_owned()).or_default() += 1;
        }
    }
}

/// Keep the existing file reference for images that cannot fit inline. Only
/// verified staged uploads can be read by the runner for inline submission.
async fn image_block(attachment: &Value, inbox: &Path, remaining: usize) -> Option<(Value, usize)> {
    let id = text(attachment, "id");
    let mime = text(attachment, "mediaType");
    if attachment["kind"] != "image" || !mime.starts_with("image/") || remaining == 0 {
        return None;
    }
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
    Some((
        json!({
            "type": "image",
            "mimeType": mime,
            "data": STANDARD.encode(&bytes),
        }),
        bytes.len(),
    ))
}

fn answer_step(index: i64, state: &str, delta: &str) -> Value {
    json!({
        "step_type": "agent_response",
        "step_index": index,
        "state": state,
        "text_delta": delta,
    })
}

fn tool_step(index: i64, call: &Value) -> Value {
    let input = &call["rawInput"];
    let name = match text(call, "name") {
        "" if !text(input, "ServerName").is_empty() => "call_mcp_tool",
        "" if call["kind"] == "execute" => "run_command",
        "" => text(call, "title"),
        name => name,
    };
    let parameters = call
        .get("args")
        .or_else(|| input.get("parameters"))
        .unwrap_or(input);
    let mut parameters = if parameters.is_object() {
        parameters.clone()
    } else {
        json!({})
    };
    if name == "run_command" && parameters.get("CommandLine").is_none() {
        parameters["CommandLine"] = text(call, "title").into();
    }
    let output = if name == "run_command" {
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
        _ => "ACTIVE",
    };
    json!({
        "step_type": "tool",
        "step_index": index,
        "state": state,
        "tool_name": name,
        "tool_info": {
            "parameters": parameters,
            "output": output,
            "error": if state == "ERROR" {
                json!({ "message": output.as_str().unwrap_or_default() })
            } else {
                Value::Null
            },
        },
    })
}

fn file_changes(index: i64, call: &Value) -> Option<Value> {
    if call["status"] != "completed" {
        return None;
    }
    let changes = call["content"]
        .as_array()?
        .iter()
        .filter_map(|content| {
            let path = text(content, "path");
            if content["type"] != "diff" || path.is_empty() {
                return None;
            }
            let kind = if content["oldText"].is_null() {
                "add"
            } else {
                "update"
            };
            Some(json!({ "path": path, "kind": kind }))
        })
        .collect::<Vec<_>>();
    if changes.is_empty() {
        return None;
    }
    Some(json!({
        "step_type": "file_change",
        // ACP tool calls also have their own item. Keep this ID stable on
        // repeated notifications without consuming another native step index.
        "step_index": -index,
        "state": "DONE",
        "changes": changes,
    }))
}
