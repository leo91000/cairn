use super::{
    acp, failure,
    hook::{Mode, Policy},
    side::Sides,
};
use crate::platform::libc;
use crate::{
    accounts::broker,
    chat_inbox::MessageKind,
    coding_agent::generic_runtime,
    config::Config,
    error::{Error, Result},
    skills::{atomic_write, private_dir},
    validation::text,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    process::Stdio,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin},
    sync::{mpsc, watch},
};
use tokio_util::sync::CancellationToken;

const LINE_LIMIT: usize = 16_000_000;
pub(super) const ANSWER_LIMIT: usize = 8_000_000;
// Every answer byte can expand to six JSON bytes. Allow room for the turn's metadata.
const RECEIPT_LIMIT: usize = 6 * ANSWER_LIMIT + 8_000_000;
// Keep short stream-json replies live. Longer replies share a JSON budget
// for periodic updates. Starts, ordering boundaries and final text take priority.
const HEADLESS_IMMEDIATE_BYTES: usize = 128;
const HEADLESS_PREVIEW_BUDGET: usize = 8_000_000;
const SNAPSHOT_INTERVAL: Duration = Duration::from_millis(100);
const ACP_SNAPSHOT_BUDGET: usize = 16_000_000;
// Native controller logs cap the base64-encoded stream at 64 MiB. Keep
// headroom for its framing and other output after accounting for the answer.
const ACP_ANSWER_LOG_BUDGET: usize = 49_000_000;
pub(crate) const STOPPED: &str = "Antigravity execution stopped.";
/// The fresh native HOME of a plan turn, inside the run's native state.
pub(crate) const PLAN_HOME: &str = "plan-turn";
/// A Google account's access token outlives no more than one hour of work; `agy` cannot
/// renew it without the refresh token the manager keeps.
const RENEWALS: usize = 48;
const RENEWED: &str = "Your access was renewed after the previous step failed with an expired token. Continue the interrupted request. Preserve completed work and verify external effects before repeating an action.";
const RESUME_SAVED_ACP: &str = "Continue from the saved Antigravity conversation. Preserve completed work and verify external effects before repeating an action. If the preceding request is missing, ask the user what to continue.";

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Receipt {
    message_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    instance: Option<String>,
    /// Cairn messages sent to the native session, in order.
    submissions: Vec<String>,
    delivered: HashSet<String>,
    previously_delivered: HashSet<String>,
    operational_notices: HashSet<String>,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    admitted_acp_notices: HashSet<String>,
    complete: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    completed_attempt: Option<String>,
    #[serde(default)]
    acp: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    compact_session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    last_submission_acp: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending_acp_admission: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    prepared_session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    acp_refusal: Option<AcpRefusal>,
    #[serde(skip)]
    previous_turn_headless: bool,
    answer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    answer_item_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AcpRefusal {
    submission_id: String,
    before_work: bool,
}

pub(super) async fn emit(events: &mpsc::Sender<Value>, value: Value) -> Result<()> {
    events
        .send(value)
        .await
        .map_err(|_| Error::unavailable("Antigravity output stopped."))
}

impl Receipt {
    async fn read(path: &Path, id: &str) -> Option<Self> {
        let file = tokio::fs::File::open(path).await.ok()?;
        let bytes = crate::process::read_bounded(file, RECEIPT_LIMIT)
            .await
            .ok()?;
        let value = serde_json::from_slice::<Self>(&bytes).ok()?;
        if value.message_id == id {
            return Some(value);
        }
        // Keep only the previous turn's acknowledgements: a new turn never replays old output.
        let previously_delivered = value
            .previously_delivered
            .union(&value.delivered)
            .cloned()
            .collect();
        Some(Self {
            message_id: id.into(),
            previously_delivered,
            instance: value.instance,
            previous_turn_headless: !value.acp && !value.submissions.is_empty(),
            ..Self::default()
        })
    }

    async fn save(&self, path: &Path) -> Result<()> {
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > RECEIPT_LIMIT {
            return Err(Error::bad_gateway(
                "Antigravity receipt exceeded the supported limit.",
            ));
        }
        atomic_write(path, &bytes).await
    }

    async fn replay_deliveries(&self, events: &mpsc::Sender<Value>) -> Result<()> {
        for id in &self.delivered {
            emit(events, json!({ "type": "chat.delivered", "messageId": id })).await?;
        }
        Ok(())
    }

    async fn write_answer(&self, plan: &Value) -> Result<()> {
        atomic_write(Path::new(text(plan, "output")), self.answer.as_bytes()).await
    }

    fn completion(&self) -> Value {
        json!({
            "type": "turn.completed",
            "antigravityCompactSession": self.compact_session,
        })
    }

    async fn replay(&self, plan: &Value, events: &mpsc::Sender<Value>) -> Result<()> {
        self.replay_deliveries(events).await?;
        self.write_answer(plan).await?;
        if let Some(id) = &self.answer_item_id {
            emit(
                events,
                json!({
                    "type": "item.completed",
                    "item": { "id": id, "type": "agent_message", "text": self.answer },
                }),
            )
            .await?;
        }
        emit(events, self.completion()).await
    }
}

/// The text `agy` receives for a Cairn message. Its stream-json input accepts text
/// blocks only: attachments are named by their local paths, which its file tools read.
fn input(body: &str, attachments: &Value, inbox: &Path) -> String {
    crate::attachments::input(body, attachments, inbox)
        .as_array()
        .into_iter()
        .flatten()
        .filter(|part| part["type"] == "text")
        .filter_map(|part| part["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n\n")
}

/// The Cairn conversation item for one native step, or `None` for steps users never see.
pub(super) fn step_item(id: &str, step: &Value, text_so_far: &str, native: bool) -> Option<Value> {
    let status = match text(step, "state") {
        "DONE" => "completed",
        "ERROR" | "CANCELED" | "CANCELLED" => "failed",
        _ => "in_progress",
    };
    Some(match text(step, "step_type") {
        "agent_response" => json!({
            "id": id,
            "type": "agent_message",
            "text": text_so_far,
        }),
        "file_change" => json!({
            "id": id,
            "type": "file_change",
            "changes": step["changes"],
        }),
        "tool" => {
            let info = &step["tool_info"];
            let name = step["tool_name"]
                .as_str()
                .or(info["name"].as_str())
                .unwrap_or_default();
            let parameters = &info["parameters"];
            if let Some((role, prompt)) = subagent_launch(name, parameters) {
                // The call returns once the children start; they report to the agent
                // later. A launch stays in progress until the native turn ends.
                let (status, result) = match status {
                    // Only generic tool wording explains a cancelled launch.
                    "failed" if matches!(text(step, "state"), "CANCELED" | "CANCELLED") => {
                        ("stopped", "")
                    }
                    "failed" => {
                        let error = info["error"]["message"]
                            .as_str()
                            .filter(|error| !error.is_empty())
                            .or(info["output"].as_str())
                            .or(info["output"]["output"].as_str())
                            .unwrap_or_default();
                        ("failed", error)
                    }
                    _ => ("in_progress", ""),
                };
                let mut item = json!({
                    "id": id,
                    "type": "subagent",
                    "name": role,
                    "prompt": prompt,
                    "status": status,
                });
                if !result.is_empty() {
                    item["result"] = result.into();
                }
                item
            } else if name == "run_command" {
                let error = info["error"]["message"].as_str();
                let mut item = json!({
                    "id": id,
                    "type": "command_execution",
                    "command": parameters["CommandLine"],
                    "aggregated_output": info["output"].as_str().or(error).unwrap_or_default(),
                    "status": status,
                });
                if native
                    && status == "failed"
                    && error.is_some_and(|error| {
                        crate::run_output::reports_disk_error(error, true, true)
                    })
                {
                    item["error"] = DISK_ERROR_MESSAGE.into();
                }
                item
            } else if name == "call_mcp_tool" {
                json!({
                    "id": id,
                    "type": "mcp_tool_call",
                    "server": parameters["ServerName"],
                    "tool": parameters["ToolName"],
                    "arguments": parameters["Arguments"],
                    "result": info["output"],
                    "error": info["error"]["message"],
                    "status": status,
                })
            } else {
                json!({
                    "id": id,
                    "type": "mcp_tool_call",
                    "server": "Antigravity",
                    "tool": name,
                    "arguments": parameters,
                    "result": info["output"],
                    "error": info["error"]["message"],
                    "status": status,
                })
            }
        }
        _ => return None,
    })
}

/// The name and task of subagents a native tool call launches: `invoke_subagent` with
/// one `Role` and `Prompt` (a `Subagents` batch before agy 1.5), or `swarm` adding
/// workers. Several children launched by one call share one entry.
fn subagent_launch(name: &str, parameters: &Value) -> Option<(String, String)> {
    let launches: Vec<(String, String)> = match name {
        "invoke_subagent" => {
            let batch = match parameters["Subagents"].as_array() {
                Some(batch) => batch.iter().collect(),
                None => vec![parameters],
            };
            batch
                .into_iter()
                .map(|launch| {
                    (
                        text(launch, "Role").trim().to_owned(),
                        text(launch, "Prompt").trim().to_owned(),
                    )
                })
                .filter(|(role, prompt)| !role.is_empty() || !prompt.is_empty())
                .collect()
        }
        "swarm"
            if text(parameters, "action")
                .trim()
                .eq_ignore_ascii_case("add") =>
        {
            let worker = text(parameters, "name").trim().trim_start_matches('@');
            let role = if worker.is_empty() {
                "Swarm worker".to_owned()
            } else {
                format!("@{worker}")
            };
            let tasks = parameters["tasks"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|task| !task.is_empty());
            let prompt = std::iter::once(text(parameters, "brief").trim())
                .filter(|brief| !brief.is_empty())
                .chain(tasks)
                .collect::<Vec<_>>()
                .join("\n\n");
            vec![(role, prompt)]
        }
        _ => return None,
    };

    match launches.as_slice() {
        [] => None,
        [(role, prompt)] => {
            let role = if role.is_empty() { "Subagent" } else { role };
            Some((role.to_owned(), prompt.clone()))
        }
        batch => {
            let roles = batch
                .iter()
                .map(|(role, _)| if role.is_empty() { "Subagent" } else { role })
                .collect::<Vec<_>>();
            let prompt = batch
                .iter()
                .zip(&roles)
                .map(|((_, prompt), role)| format!("{role}\n{prompt}"))
                .collect::<Vec<_>>()
                .join("\n\n");
            Some((roles.join(", "), prompt))
        }
    }
}

/// `agy` reports provider failures on stderr as `AGY_ERROR: {json}`.
pub(super) fn parse_agy_error(line: &str) -> Option<Value> {
    serde_json::from_str::<Value>(line.strip_prefix("AGY_ERROR:")?.trim())
        .ok()
        .filter(Value::is_object)
}

fn native_settings(plan: &Value, credentials: &Value, mode: Mode) -> Result<Value> {
    let mut settings = json!({
        "disableSlashCommands": true,
        "permissions": {
            "deny": match mode {
                Mode::Turn => json!([]),
                // Native rules double the hook: no shell, writes or URL actions.
                Mode::Plan | Mode::Side | Mode::Compact => json!([
                    "command(*)",
                    "write_file(*)",
                    "read_url(*)",
                    "execute_url(*)",
                    "download_url(*)",
                ]),
            },
        },
    });
    // Native settings from the agent's configuration only add restrictions.
    let native = &plan["antigravitySettings"];
    if let Some(sandbox) = native["enableTerminalSandbox"].as_bool() {
        settings["enableTerminalSandbox"] = sandbox.into();
    }
    // Only deny rules: ask rules do not restrict `agy` 1.5.14 under
    // --dangerously-skip-permissions, and validation refuses them.
    let added = native["permissions"]["deny"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    if added.iter().any(|rule| !rule.is_string()) {
        return Err(Error::bad("Invalid Antigravity native permissions."));
    }
    let mut rules = settings["permissions"]["deny"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    rules.extend(added);
    settings["permissions"]["deny"] = rules.into();
    if credentials["kind"] == super::GEMINI {
        settings["modelProvider"] = super::GEMINI.into();
    }
    Ok(settings)
}

/// Headless launch arguments on older native nodes.
fn args(plan: &Value, credentials: &Value, mode: Mode) -> Result<Vec<String>> {
    let settings = native_settings(plan, credentials, mode)?;
    let model = text(plan, "antigravityModel");
    if !super::valid_slug(model) {
        return Err(Error::bad("Choose an Antigravity model."));
    }
    let mut args = vec![
        "--input-format".into(),
        "stream-json".into(),
        "--output-format".into(),
        "stream-json".into(),
        "--settings".into(),
        settings.to_string(),
        "--model".into(),
        model.into(),
        "--dangerously-skip-permissions".into(),
        "--disable-slash-commands".into(),
    ];
    if mode == Mode::Plan {
        // Guides the model only; the hook and deny rules are the boundary.
        args.extend(["--mode".into(), "plan".into()]);
    }
    Ok(args)
}

pub(super) fn conversation_id(value: &str) -> Result<&str> {
    crate::validation::uuid(value)
        .map(|()| value)
        .map_err(|_| Error::bad_gateway("Antigravity returned an invalid conversation."))
}

/// Writes the per-launch native configuration into the private state.
async fn configure(home: &Path, plan: &Value, policy: &Policy, settings: &Value) -> Result<()> {
    let config = home.join(".gemini/config");
    private_dir(&config).await?;
    let mcp = if policy.mode.tool_less() || !plan["antigravityMcp"].is_object() {
        json!({ "mcpServers": {} })
    } else {
        plan["antigravityMcp"].clone()
    };
    atomic_write(&config.join("mcp_config.json"), &serde_json::to_vec(&mcp)?).await?;
    atomic_write(
        &config.join("hooks.json"),
        &serde_json::to_vec(&super::hook::hooks_config(home)?)?,
    )
    .await?;
    policy.save(home).await?;
    // Replace any settings a previous turn wrote. ACP reads this file; old
    // launches receive session settings on the command line.
    let native = home.join(".gemini/antigravity-cli");
    private_dir(&native).await?;
    atomic_write(
        &native.join("settings.json"),
        &serde_json::to_vec(settings)?,
    )
    .await?;
    // Cairn's instructions are the user rules of every launch.
    atomic_write(
        &home.join(".gemini/GEMINI.md"),
        text(plan, "instructions").as_bytes(),
    )
    .await
}

fn policy(plan: &Value, mode: Mode) -> Policy {
    Policy {
        mode,
        mcp: serde_json::from_value(plan["antigravityPolicyMcp"].clone()).unwrap_or_default(),
    }
}

pub(super) async fn launch(
    config: &Config,
    home: &Path,
    plan: &Value,
    credentials: &Value,
    mode: Mode,
    conversation: &str,
    continue_headless: bool,
) -> Result<(Child, Launched)> {
    let mut env = super::environment(config, home, Some(credentials));
    if mode.tool_less() {
        // No shell customization from the running turn applies to a tool-less launch.
        env.remove("CAIRN_PREVIOUS_BASH_ENV");
    }
    crate::performance::startup::phase("engine_start");
    let version = super::check_version(config, &env).await?;
    let use_acp = !continue_headless && use_acp(version, plan);
    if mode == Mode::Compact && !use_acp {
        return Err(Error::conflict(
            "Antigravity context compaction requires ACP, which this conversation's native settings or Antigravity release prevent.",
        ));
    }
    let (launch, settings) = if use_acp {
        (acp::args(mode), native_settings(plan, credentials, mode)?)
    } else {
        let mut launch = args(plan, credentials, mode)?;
        if !conversation.is_empty() {
            launch.extend(["--conversation".into(), conversation.into()]);
        }
        launch.push("-p=".into());
        (launch, json!({}))
    };
    configure(home, plan, &policy(plan, mode), &settings).await?;
    let cwd = Path::new(text(plan, "cwd"));
    let mut command = crate::process::command(&config.antigravity_bin, &launch, &env, Some(cwd));
    command.stdin(Stdio::piped());
    crate::platform::process::group(&mut command);
    let child = command
        .spawn()
        .map_err(|_| Error::unavailable("Unable to start the Antigravity CLI."))?;
    crate::platform::process::own(&child)?;
    Ok((
        child,
        Launched {
            acp: use_acp,
            settles_subagents: use_acp && version >= super::ACP_SUBAGENTS_MINIMUM,
        },
    ))
}

pub(super) struct Launched {
    pub(super) acp: bool,
    /// The release keeps an ACP prompt open until its subagents finish.
    pub(super) settles_subagents: bool,
}

fn use_acp(version: [u64; 3], plan: &Value) -> bool {
    version >= super::ACP_MINIMUM && !requires_headless(version, plan)
}

fn requires_headless(version: [u64; 3], plan: &Value) -> bool {
    let settings = &plan["antigravitySettings"];
    let denies = settings["permissions"]["deny"]
        .as_array()
        .is_some_and(|deny| !deny.is_empty());
    restricted(settings) || (denies && version < super::ACP_DENY_MINIMUM)
}

/// Native settings that kept a run on stream-json before ACP applied deny rules. With a
/// headless receipt, they show an interrupted turn continues on that transport.
fn native_restrictions(plan: &Value) -> bool {
    let settings = &plan["antigravitySettings"];
    restricted(settings)
        || settings["permissions"]["deny"]
            .as_array()
            .is_some_and(|deny| !deny.is_empty())
}

/// Native settings that keep an agent on per-launch CLI overrides on every release.
pub(crate) fn restricted(settings: &Value) -> bool {
    // The terminal sandbox is not qualified through ACP.
    settings["enableTerminalSandbox"].as_bool().is_some()
}

/// Resets a private native HOME for a turn that must have no effect. Removing it
/// must succeed: the turn never starts on what an earlier turn left there.
pub(super) async fn fresh_home(fresh: &Path) -> Result<()> {
    if let Err(error) = tokio::fs::remove_dir_all(fresh).await
        && error.kind() != std::io::ErrorKind::NotFound
    {
        return Err(Error::unavailable(
            "Cairn could not reset Antigravity's private state for this operation. Working files were preserved.",
        ));
    }
    private_dir(&fresh.join(".gemini/antigravity-cli")).await
}

/// Whether every existing component of `path` below `root`, and `path` itself, is a
/// real directory or file: an earlier YOLO turn could redirect one with a link.
pub(super) fn redirected(root: &Path, path: &Path) -> bool {
    let Ok(relative) = path.strip_prefix(root) else {
        return true;
    };
    let mut current = root.to_owned();
    for component in relative.components() {
        current.push(component);
        match std::fs::symlink_metadata(&current) {
            Ok(metadata) if metadata.file_type().is_symlink() => return true,
            Ok(metadata) if !metadata.is_dir() && !metadata.is_file() => return true,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return false,
            Err(_) => return true,
        }
    }
    false
}

/// Whether anything under `directory` is a link, a hard-linked file or a special file:
/// SQLite opens a database's journal and WAL beside it by name, so any of them could
/// send a plan turn's writes elsewhere.
pub(super) fn planted(directory: &Path) -> bool {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) => return error.kind() != std::io::ErrorKind::NotFound,
    };
    for entry in entries {
        let Ok(metadata) = entry.and_then(|entry| {
            std::fs::symlink_metadata(entry.path()).map(|metadata| (entry.path(), metadata))
        }) else {
            return true;
        };
        let (path, metadata) = metadata;
        if metadata.is_dir() {
            if planted(&path) {
                return true;
            }
        } else if !metadata.is_file()
            || crate::platform::fs::links(&path, &metadata).map_or(true, |links| links > 1)
        {
            return true;
        }
    }
    false
}

const CONVERSATIONS: &str = ".gemini/antigravity-cli/conversations";

/// SQLite may also open the journal or WAL alongside the database.
pub(super) async fn checked_conversations(state: &Path) -> Result<PathBuf> {
    let conversations = state.join(CONVERSATIONS);
    let (root, checked) = (state.to_owned(), conversations.clone());
    let replaced =
        tokio::task::spawn_blocking(move || redirected(&root, &checked) || planted(&checked))
            .await
            .map_err(Error::internal)?;
    if replaced {
        return Err(Error::conflict(
            "Antigravity's saved conversations were replaced by a link, so this plan turn, side question or compaction cannot be bounded. Start a new conversation.",
        ));
    }
    Ok(conversations)
}

/// A plan turn's native HOME: fresh, so plugins or configuration an earlier YOLO turn
/// wrote into the run's native state never load, but sharing the run's conversations
/// through a link. `agy` resumes and records the conversation there directly
/// (measured on 1.5.14), so nothing is copied back and a stopped plan turn loses
/// nothing.
async fn plan_home(state: &Path, bounded: &Path) -> Result<()> {
    fresh_home(bounded).await?;
    let conversations = checked_conversations(state).await?;
    private_dir(&conversations).await?;
    crate::platform::fs::symlink_async(&conversations, bounded.join(CONVERSATIONS)).await?;
    Ok(())
}

/// Removes the credential files `agy` read when its launch ends, on every exit path:
/// the run's home may be a native node's or a microVM's durable disk.
struct CredentialFiles(PathBuf);

impl Drop for CredentialFiles {
    fn drop(&mut self) {
        super::remove_credentials(&self.0);
    }
}

/// Stops a native process tree when its owner ends, including when a cancelled
/// execution future is dropped: commands `agy` started must not outlive the turn.
/// `agy` 1.5.14 runs each command in its own session and leaves it running when it
/// is interrupted, so its own process group is not enough. Once `agy` has exited its
/// commands belong to init, so the groups seen while it ran are remembered.
pub(super) struct Group {
    root: Option<i32>,
    seen: Vec<i32>,
}

impl Group {
    pub(super) fn of(child: &Child) -> Self {
        Self {
            root: child.id().map(|pid| pid as i32),
            seen: Vec::new(),
        }
    }

    /// Records the groups of the commands `agy` is running now, and forgets groups
    /// that no longer have a process: their identifier may be reused by another one.
    pub(super) fn refresh(&mut self) {
        let processes = processes();
        self.seen
            .retain(|group| processes.iter().any(|(_, _, member)| member == group));
        let Some(root) = self.root else { return };
        for group in tree_groups(root, &processes) {
            if group != root && !self.seen.contains(&group) {
                self.seen.push(group);
            }
        }
    }

    /// Kills `agy` and every command it started; call before reaping it.
    pub(super) fn stop(&mut self) {
        if let Some(root) = self.root {
            self.refresh();
            kill_group(root);
        }
        self.finish();
    }

    /// `agy` exited and was reaped: its identifier must not be signalled again.
    pub(super) fn exited(&mut self) {
        self.root = None;
    }

    /// After `agy` exited: kills the commands it left behind. The tree is gone, and
    /// the reaped identifier is never signalled again.
    pub(super) fn finish(&mut self) {
        self.root = None;
        // Linux never reuses the identifier of a group that still has a process,
        // so a group that is still populated now is still one of these commands.
        self.refresh();
        for group in std::mem::take(&mut self.seen) {
            kill_group(group);
        }
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Each process's parent and process group, from `/proc`.
fn processes() -> Vec<(i32, i32, i32)> {
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| {
            let pid: i32 = entry.ok()?.file_name().to_str()?.parse().ok()?;
            let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
            // Fields after the command name: state, parent, process group.
            let mut fields = stat.rsplit_once(')')?.1.split_whitespace().skip(1);
            let parent = fields.next()?.parse().ok()?;
            let group = fields.next()?.parse().ok()?;
            Some((pid, parent, group))
        })
        .collect()
}

/// The process groups of `root` and every live descendant, root first.
fn tree_groups(root: i32, processes: &[(i32, i32, i32)]) -> Vec<i32> {
    let mut members = vec![root];
    let mut index = 0;
    while index < members.len() {
        let parent = members[index];
        let children = processes
            .iter()
            .filter(|(pid, ppid, _)| *ppid == parent && !members.contains(pid))
            .map(|(pid, _, _)| *pid)
            .collect::<Vec<_>>();
        members.extend(children);
        index += 1;
    }
    let mut groups = vec![root];
    for member in &members {
        if let Some((_, _, group)) = processes.iter().find(|(pid, _, _)| pid == member)
            && *group > 1
            && !groups.contains(group)
        {
            groups.push(*group);
        }
    }
    groups
}

/// The job object of the CLI contains every process it started.
#[cfg(windows)]
fn kill_group(group: i32) {
    crate::platform::process::kill_group(group.unsigned_abs());
}

#[cfg(unix)]
fn kill_group(group: i32) {
    // SAFETY: getpgrp has no preconditions. Never signal Cairn's own group or init's.
    if group <= 1 || group == unsafe { libc::getpgrp() } {
        return;
    }
    // SAFETY: signals only groups led by this execution's processes.
    unsafe {
        libc::kill(-group, libc::SIGKILL);
    }
}

pub(super) async fn read_line(
    reader: &mut (impl tokio::io::AsyncBufRead + Unpin),
) -> Result<Option<String>> {
    Ok(read_line_bytes(reader).await?.map(|line| line_text(&line)))
}

fn line_text(line: &[u8]) -> String {
    String::from_utf8_lossy(line)
        .trim_end_matches(['\r', '\n'])
        .to_owned()
}

pub(super) async fn read_line_bytes(
    reader: &mut (impl tokio::io::AsyncBufRead + Unpin),
) -> Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    let read = reader
        .take(LINE_LIMIT as u64 + 1)
        .read_until(b'\n', &mut line)
        .await?;
    if read == 0 {
        return Ok(None);
    }
    if line.len() > LINE_LIMIT {
        return Err(Error::bad_gateway(
            "Antigravity output exceeded the supported limit.",
        ));
    }
    Ok(Some(line))
}

#[derive(Default)]
struct StepText {
    content: String,
    visible: bool,
    preview_too_large: bool,
}

impl StepText {
    fn headless_preview(
        &mut self,
        id: &str,
        used: &mut usize,
        force: bool,
    ) -> Result<Option<Value>> {
        if !force && self.preview_too_large {
            return Ok(None);
        }

        let event = json!({
            "type": "item.updated",
            "item": { "id": id, "type": "agent_message", "text": self.content },
        });
        if !force {
            let bytes = serde_json::to_vec(&event)?.len() + 1;
            if *used + bytes > HEADLESS_PREVIEW_BUDGET {
                // Only this step is known to be too large. Its text can only
                // grow, but a later step may still fit the remaining budget.
                self.preview_too_large = true;
                return Ok(None);
            }
            *used += bytes;
        }

        Ok(Some(event))
    }
}

struct Turn<'a> {
    plan: &'a Value,
    cancel: &'a CancellationToken,
    events: mpsc::Sender<Value>,
    transport: Transport,
    receipt: Receipt,
    receipt_path: PathBuf,
    /// Cairn messages sent in this process, awaiting their native user step.
    unconfirmed: VecDeque<String>,
    /// Messages whose native turn has not produced its result yet.
    unanswered: VecDeque<String>,
    submitted: HashSet<String>,
    /// No native work has been observed since submitting this attempt.
    replayable: bool,
    paid_retry: bool,
    submission_started: bool,
    stop: &'a mut StopEvidence,
    pending_headless_preview: Option<i64>,
    headless_preview_bytes: &'a mut usize,
    acp_snapshot_at: Option<Instant>,
    acp_snapshot_bytes: usize,
    acp_completed_bytes: usize,
    acp_prompt_completed_len: usize,
    items: HashMap<i64, StepText>,
    started: HashSet<i64>,
    finished: HashSet<i64>,
    /// Subagents launched in the current native turn, still working until it ends.
    subagents: Vec<Value>,
    /// A successful native turn proves its subagents finished.
    settles_subagents: bool,
    /// Subagents whose native turn ended: later updates of their launch are stale.
    settled_subagents: HashSet<String>,
    nonce: String,
    conversation: String,
    last_answer: Option<String>,
    sides: Option<Sides>,
    catalog_secrets: Option<&'a [String]>,
    /// This launch uses a Google account's access token, renewed by relaunching.
    google: bool,
    group: Group,
}

#[derive(Default)]
struct StopEvidence {
    // Stream-json accepts several inputs before the first user step. Keep
    // each one pending even if cancellation drops a write or the turn future.
    pending_headless: HashSet<String>,
    awaiting_acp_cancellation: bool,
    submitted: bool,
    unconfirmed: bool,
    saving_acp_admission: bool,
}

impl StopEvidence {
    fn requires_fresh_input(&self, recovering_previous_input: bool) -> bool {
        self.unconfirmed
            || !self.pending_headless.is_empty()
            || (self.saving_acp_admission && (self.submitted || recovering_previous_input))
    }
}

enum Transport {
    Headless(ChildStdin),
    Acp(Box<acp::Session>),
}

enum Outcome {
    Complete,
    /// The access token expired: relaunch the same conversation with a new one.
    Renew {
        resend_initial: bool,
    },
}

async fn prepare_before_stop<T>(
    cancel: &CancellationToken,
    preparation: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(crate::coding_agent::stopped(502, STOPPED)),
        result = preparation => result,
    }
}

#[derive(Clone, Copy)]
enum Refusal<'a> {
    Unknown,
    NativeStop(&'a str),
    Terminal(&'a str),
    BeforeResponse(&'a str),
}

fn expired_token(error: Option<&Value>, message: &str) -> bool {
    let reported = error.map(|e| text(e, "short_error")).unwrap_or_default();
    [reported, message]
        .iter()
        .any(|text| text.contains("token expired"))
}

impl Turn<'_> {
    async fn initialize(&mut self, event: &Value) -> Result<()> {
        let id = text(event, "conversation_id");
        let id = if self.catalog_secrets.is_some() {
            generic_runtime::session_id(id)?
        } else {
            conversation_id(id)?
        };
        if !self.conversation.is_empty() && self.conversation != id {
            return Err(unavailable_session());
        }
        self.conversation = id.to_owned();
        emit(
            &self.events,
            json!({ "type": "thread.started", "thread_id": id }),
        )
        .await?;
        emit(&self.events, json!({ "type": "turn.started" })).await?;
        if self.sides.is_some() {
            emit(&self.events, json!({ "type": "chat.side.available" })).await?;
        }
        Ok(())
    }

    async fn deliver(&mut self, id: &str) -> Result<()> {
        let acp_admitted = self.receipt.pending_acp_admission.as_deref() == Some(id);
        let operational = self.receipt.operational_notices.contains(id);
        if acp_admitted {
            self.receipt.pending_acp_admission = None;
            if operational {
                self.receipt.admitted_acp_notices.insert(id.into());
            }
        }
        let chat_delivered = !operational && self.receipt.delivered.insert(id.into());
        if acp_admitted || chat_delivered {
            self.receipt.save(&self.receipt_path).await?;
        }
        self.stop.pending_headless.remove(id);
        if acp_admitted {
            self.stop.unconfirmed = false;
        }
        // The worker gates steering on admission by this replacement. A
        // previous delivery in the saved history cannot open that gate.
        let resumed = self.plan["antigravityManualResume"] == true
            && id == self.receipt.message_id
            && !operational;
        if chat_delivered || resumed {
            emit(
                &self.events,
                json!({ "type": "chat.delivered", "messageId": id }),
            )
            .await?;
            if let Some(event) = crate::coding_agent::comparison_accepted(self.plan, id) {
                emit(&self.events, event).await?;
            }
        }
        Ok(())
    }

    async fn submit(
        &mut self,
        id: &str,
        body: &str,
        attachments: &Value,
        errors: &mut mpsc::Receiver<ProviderDiagnostic>,
    ) -> Result<()> {
        if self.cancel.is_cancelled() {
            return Err(crate::coding_agent::stopped(502, STOPPED));
        }
        let inbox = Path::new(text(self.plan, "inputDirectory"));
        let acp_prompt = if let Transport::Acp(session) = &mut self.transport {
            let preparation = session.prepare_prompt(body, attachments, inbox);
            Some(prepare_before_stop(self.cancel, preparation).await?)
        } else {
            None
        };
        if self.cancel.is_cancelled() {
            return Err(crate::coding_agent::stopped(502, STOPPED));
        }
        let previous_preparation = self.receipt.prepared_session.take();
        let previous_refusal = self.receipt.acp_refusal.take();
        let previous_acp = self.receipt.acp;
        let previous_transport = self.receipt.last_submission_acp;
        let previous_admission = self.receipt.pending_acp_admission.clone();
        if self.receipt.submissions.is_empty() || acp_prompt.is_some() {
            self.receipt.acp = acp_prompt.is_some();
        }
        self.receipt.last_submission_acp = Some(acp_prompt.is_some());
        if acp_prompt.is_some() {
            self.receipt.pending_acp_admission = Some(id.into());
        }
        self.receipt.submissions.push(id.into());
        // The atomic receipt update can reach disk before its future returns.
        // An interrupted save or rollback can leave an armed marker behind.
        self.stop.saving_acp_admission =
            acp_prompt.is_some() && !self.receipt.operational_notices.contains(id);
        self.receipt.save(&self.receipt_path).await?;
        if acp_prompt.is_some() {
            while errors.try_recv().is_ok() {}
        }
        if self.cancel.is_cancelled() {
            // The durable marker was armed, but no bytes reached the transport.
            self.receipt.submissions.pop();
            self.receipt.prepared_session = previous_preparation;
            self.receipt.acp_refusal = previous_refusal;
            self.receipt.acp = previous_acp;
            self.receipt.last_submission_acp = previous_transport;
            self.receipt.pending_acp_admission = previous_admission;
            self.receipt.save(&self.receipt_path).await?;
            self.stop.saving_acp_admission = false;
            return Err(crate::coding_agent::stopped(502, STOPPED));
        }
        self.submission_started = true;
        // A dropped dispatch future can still have sent bytes. Record the
        // possibility before starting the write, across every renewal.
        self.stop.submitted = true;
        self.stop.unconfirmed = std::mem::take(&mut self.stop.saving_acp_admission);
        match &mut self.transport {
            Transport::Headless(stdin) => {
                if self.plan["backend"] == "native"
                    && !self.receipt.operational_notices.contains(id)
                {
                    self.stop.pending_headless.insert(id.to_owned());
                }
                let mut line = serde_json::to_vec(&json!({
                    "event": "user",
                    "message": { "content": input(body, attachments, inbox) },
                }))?;
                line.push(b'\n');
                stdin
                    .write_all(&line)
                    .await
                    .map_err(|_| Error::bad_gateway("Antigravity stopped receiving messages."))?;
                stdin.flush().await?;
            }
            Transport::Acp(session) => {
                self.stop.awaiting_acp_cancellation = true;
                session
                    .dispatch(acp_prompt.expect("prepared ACP prompt"))
                    .await?;
                self.last_answer = None;
                self.acp_prompt_completed_len = 0;
            }
        }
        self.submitted.insert(id.into());
        self.unconfirmed.push_back(id.into());
        self.unanswered.push_back(id.into());
        Ok(())
    }

    async fn poll_inbox(&mut self, errors: &mut mpsc::Receiver<ProviderDiagnostic>) -> Result<()> {
        // Generic ACP v1 has no per-prompt ID on updates. Give every queued
        // message its own process so late updates cannot cross the turn boundary.
        if self.catalog_secrets.is_some() {
            return Ok(());
        }
        let directory = Path::new(text(self.plan, "inputDirectory"));
        let messages = tokio::select! {
            result = crate::chat_inbox::poll(directory) => result?,
            () = self.cancel.cancelled(), if self.pending_headless_preview.is_some() => return Ok(()),
        };
        for message in messages {
            if self.cancel.is_cancelled() {
                break;
            }
            let id = text(&message, "id");
            if message["operationalNotice"] == true {
                self.receipt.operational_notices.insert(id.to_owned());
            }
            if id.is_empty()
                || !crate::chat_inbox::joins_turn(&message, self.plan)
                || self.submitted.contains(id)
                || self.receipt.previously_delivered.contains(id)
            {
                continue;
            }
            let kind = MessageKind::of(&message);
            if let Some(sides) = &mut self.sides {
                match kind {
                    MessageKind::SideWithdrawal(question) => sides.withdraw(question),
                    MessageKind::SideQuestion(side) => sides.ask(side, &self.conversation),
                    MessageKind::QuestionWithdrawal | MessageKind::Input => {}
                }
            }
            if !matches!(kind, MessageKind::Input) {
                self.submitted.insert(id.into());
                continue;
            }
            // ACP streams updates by session, with no request ID on a chunk.
            // An overlapping prompt would make receipt and error attribution ambiguous.
            if matches!(self.transport, Transport::Acp(_)) && !self.unanswered.is_empty() {
                continue;
            }
            // A blocked stdin write can outlast the cancellation deadline and
            // drop the whole turn before its error path can send pending text.
            self.publish_headless_preview(true).await?;
            self.submit(id, text(&message, "text"), &message["attachments"], errors)
                .await?;
        }
        Ok(())
    }

    fn item_id(&self, index: i64) -> String {
        let engine = if self.catalog_secrets.is_some() {
            "acp"
        } else {
            "agy"
        };
        format!("{engine}-{}-{index}", self.nonce)
    }

    async fn finish_interrupted_acp_prompt(&mut self, stopped: bool) -> Result<()> {
        let Transport::Acp(session) = &mut self.transport else {
            return Ok(());
        };
        let Some(prompt) = session.finish_interrupted_prompt().await else {
            return Ok(());
        };
        for (index, answer) in prompt.answers {
            // Replace the interim preview with the complete partial answer.
            if let Some(text) = self.items.get_mut(&index) {
                text.content.clear();
            }
            self.on_step(&json!({
                "step_type": "agent_response",
                "step_index": index,
                "state": "DONE",
                "text_delta": answer,
                "interrupted": true,
            }))
            .await?;
        }
        for step in prompt.cancelled_tools {
            let index = step["step_index"].as_i64().unwrap_or(-1);
            if stopped || self.started.contains(&index) {
                self.on_step(&step).await?;
            }
        }
        Ok(())
    }

    async fn publish_headless_preview(&mut self, force: bool) -> Result<()> {
        let Some(index) = self.pending_headless_preview else {
            return Ok(());
        };
        let id = self.item_id(index);
        let step = self.items.get_mut(&index).expect("pending answer");
        if let Some(event) = step.headless_preview(&id, self.headless_preview_bytes, force)? {
            self.pending_headless_preview = None;
            emit(&self.events, event).await?;
        }
        Ok(())
    }

    async fn on_step(&mut self, step: &Value) -> Result<()> {
        let index = step["step_index"].as_i64().unwrap_or(-1);
        // Only consecutive fragments of the same answer may be coalesced.
        if let Some(pending) = self.pending_headless_preview
            && (pending != index || step["step_type"] != "agent_response")
        {
            self.publish_headless_preview(true).await?;
        }
        match text(step, "step_type") {
            "user_input" => {
                if step["state"] == "DONE"
                    && let Some(id) = self.unconfirmed.pop_front()
                {
                    self.deliver(&id).await?;
                }
                return Ok(());
            }
            "error_message" => return Ok(()),
            _ => {}
        }
        self.replayable = false;
        let native = self.plan["backend"] == "native";
        if self.finished.contains(&index) {
            if matches!(self.transport, Transport::Acp(_))
                && matches!(text(step, "step_type"), "file_change" | "tool")
                && let Some(item) = step_item(&self.item_id(index), step, "", native)
                && !self.settled_subagents.contains(text(&item, "id"))
            {
                if item["type"] == "subagent" {
                    self.track_subagent(&item, step["tool_name"] == "invoke_subagent");
                }
                emit(
                    &self.events,
                    json!({ "type": "item.updated", "item": item }),
                )
                .await?;
            }
            return Ok(());
        }
        let entry = self.items.entry(index).or_default();
        if self.catalog_secrets.is_some() && step["replace_answer"] == true {
            entry.content.clear();
            self.acp_snapshot_at = None;
        }
        let delta = text(step, "text_delta");
        if entry.content.len() + delta.len() > ANSWER_LIMIT {
            return Err(Error::bad_gateway(
                "Antigravity response exceeded the supported limit.",
            ));
        }
        entry.content.push_str(delta);
        let done = matches!(
            text(step, "state"),
            "DONE" | "ERROR" | "CANCELED" | "CANCELLED"
        );
        if matches!(self.transport, Transport::Headless(_)) && step["step_type"] == "agent_response"
        {
            if done {
                // The terminal item includes the pending tail and any final delta.
                self.pending_headless_preview = None;
            } else if !entry.visible && !delta.trim().is_empty() {
                // A step can start with an empty delta or just indentation.
                entry.visible = true;
                self.pending_headless_preview = None;
            } else if self.started.contains(&index) {
                if delta.is_empty() {
                    return Ok(());
                }
                self.pending_headless_preview = Some(index);
                if entry.content.len() <= HEADLESS_IMMEDIATE_BYTES {
                    self.publish_headless_preview(false).await?;
                }
                return Ok(());
            }
        }
        let acp_answer =
            matches!(self.transport, Transport::Acp(_)) && step["step_type"] == "agent_response";
        let acp_preview = acp_answer && !done;
        if acp_preview
            && self.started.contains(&index)
            && self
                .acp_snapshot_at
                .is_some_and(|last| last.elapsed() < SNAPSHOT_INTERVAL)
        {
            return Ok(());
        }
        let id = self.item_id(index);
        let content = &self.items[&index].content;
        let content = if acp_answer && done {
            content.trim_end()
        } else {
            content
        };
        let redacted;
        let content = if let Some(secrets) = self.catalog_secrets {
            let incomplete = acp_preview || step["interrupted"] == true;
            redacted = generic_runtime::redact(content, secrets, incomplete);
            &redacted
        } else {
            content
        };
        let Some(item) = step_item(&id, step, content, native) else {
            return Ok(());
        };
        let content_len = content.len();
        if acp_preview && !self.started.contains(&index) && content.trim().is_empty() {
            // Keep leading indentation buffered, but never open a blank reply card.
            return Ok(());
        }
        if acp_preview {
            // These are cumulative snapshots. Reserve the complete answer for
            // terminal publication without forwarding every intermediate copy.
            let bytes = serde_json::to_vec(&item)?.len() + 64;
            let previews = self.acp_snapshot_bytes + bytes;
            let remaining =
                ANSWER_LIMIT.saturating_sub(self.acp_prompt_completed_len + content_len);
            let final_bound = self.acp_completed_bytes + bytes + 6 * remaining;
            if previews > ACP_SNAPSHOT_BUDGET || previews + final_bound > ACP_ANSWER_LOG_BUDGET {
                return Ok(());
            }
            self.acp_snapshot_bytes = previews;
            self.acp_snapshot_at = Some(Instant::now());
        }
        if step["step_type"] == "agent_response"
            && content_len == 0
            && done
            && !self.started.contains(&index)
        {
            // A response step that only carried tool calls has nothing to show.
            self.finished.insert(index);
            self.items.remove(&index);
            return Ok(());
        }
        let started = self.started.insert(index);
        if started && !(acp_answer && done) {
            emit(
                &self.events,
                json!({ "type": "item.started", "item": item }),
            )
            .await?;
        }
        if done {
            self.finished.insert(index);
            self.items.remove(&index);
            if acp_answer {
                self.acp_completed_bytes += serde_json::to_vec(&item)?.len() + 64;
                self.acp_prompt_completed_len += content_len;
                self.acp_snapshot_at = None;
            }
            emit(
                &self.events,
                json!({ "type": "item.completed", "item": item }),
            )
            .await?;
            if step["step_type"] == "agent_response" && content_len > 0 {
                self.last_answer = Some(id);
            }
            if item["type"] == "subagent" {
                self.track_subagent(&item, step["tool_name"] == "invoke_subagent");
            }
        } else if !started {
            emit(
                &self.events,
                json!({ "type": "item.updated", "item": item }),
            )
            .await?;
        }
        Ok(())
    }

    /// Recovery resubmits the execution input. Require a refusal before any
    /// native work or steering, since the original action could have succeeded.
    fn recovery(&self, refused_before_response: bool, outcome_known: bool) -> failure::Recovery {
        let initial = text(&self.plan["execution"], "messageId");
        let mut extra = self
            .receipt
            .submissions
            .iter()
            .filter(|submitted| *submitted != initial)
            .peekable();
        if outcome_known && refused_before_response && self.replayable && extra.peek().is_none() {
            return failure::Recovery::Automatic;
        }
        if (self.paid_retry && !outcome_known)
            || extra.any(|id| !self.receipt.operational_notices.contains(id))
        {
            return failure::Recovery::FollowUp;
        }
        failure::Recovery::Manual
    }

    async fn report_failure<T>(
        &mut self,
        native: Option<&Value>,
        message: &str,
        correlated: bool,
        refusal: Refusal<'_>,
    ) -> Result<T> {
        if self.catalog_secrets.is_some() {
            return generic_runtime::interrupted(&self.events, None).await;
        }
        let confirmed = matches!(refusal, Refusal::BeforeResponse(_));
        let native_stop = matches!(refusal, Refusal::NativeStop(_));
        let outcome_known = correlated && !matches!(refusal, Refusal::Unknown);
        let recovery = self.recovery(confirmed, outcome_known);
        let mut error = failure::normalize(native, message, correlated, recovery);
        if self.paid_retry {
            if outcome_known && (native_stop || text(&error, "code") != "antigravity_error") {
                error["providerOutcomeConfirmed"] = true.into();
            } else {
                failure::require_fresh_input(&mut error);
            }
        }
        if error["code"] == "usage_limit_reached" || error["accountQuotaExhausted"] == true {
            error["refusalId"] = crate::config::id().into();
        }
        if native_stop && error["code"] == "antigravity_error" {
            error["message"] = message.into();
        }
        if matches!(self.transport, Transport::Acp(_)) {
            let submission_id = match refusal {
                Refusal::NativeStop(id) | Refusal::Terminal(id) | Refusal::BeforeResponse(id) => {
                    Some(id)
                }
                Refusal::Unknown => None,
            };
            if correlated
                && let Some(submission_id) = submission_id
                && (native_stop || text(&error, "code") != "antigravity_error")
                && error["requiresFreshInput"] != true
            {
                self.receipt.acp_refusal = Some(AcpRefusal {
                    submission_id: submission_id.into(),
                    before_work: confirmed && self.replayable,
                });
                self.receipt.save(&self.receipt_path).await?;
            } else {
                failure::require_fresh_input(&mut error);
            }
        }
        failure::report(&self.events, error).await
    }

    /// One native turn finished. Keep reading while another message is pending.
    async fn on_result(
        &mut self,
        result: &Value,
        stderr_error: Option<&Value>,
        diagnostic_complete: bool,
        acknowledged: bool,
        disk_reported: bool,
        errors: &mut mpsc::Receiver<ProviderDiagnostic>,
    ) -> Result<Option<Outcome>> {
        let correlated = self.unanswered.len() == 1;
        let Some(id) = self.unanswered.pop_front() else {
            return Err(Error::bad_gateway(
                "Antigravity answered a message Cairn did not send.",
            ));
        };
        let token_expired = self.google
            && text(result, "status") != "SUCCESS"
            && expired_token(stderr_error.filter(|_| correlated), text(result, "error"));
        let acp = matches!(self.transport, Transport::Acp(_));
        let verified_diagnostic = correlated && diagnostic_complete && stderr_error.is_some();
        let provider_outcome =
            verified_diagnostic && stderr_error.is_some_and(confirmed_provider_diagnostic);
        let explicit_disk_error =
            crate::run_output::reports_disk_error(text(result, "error"), true, true);
        let disk_failure = self.plan["backend"] == "native"
            && result["status"] == "ERROR"
            && !token_expired
            && !provider_outcome
            && (explicit_disk_error || (disk_reported && !(acp && verified_diagnostic)));
        let renew = token_expired && !self.paid_retry && (diagnostic_complete || !acp);
        // ACP can persist a prompt before streaming any output. Renew from
        // saved history only when Cairn saw the input reach the native turn.
        if renew
            && acp
            && !self.receipt.operational_notices.contains(&id)
            && self.unconfirmed.contains(&id)
        {
            return self
                .report_failure(
                    stderr_error,
                    text(result, "error"),
                    correlated,
                    Refusal::Unknown,
                )
                .await;
        }
        let mut resend_initial = false;
        if let Some(position) = self.unconfirmed.iter().position(|pending| *pending == id) {
            self.unconfirmed.remove(position);
            if !renew && acknowledged {
                self.deliver(&id).await?;
            } else if renew && !acp {
                // Stream-json acknowledges the native user step before answering.
                resend_initial = id == text(&self.plan["execution"], "messageId");
            }
        }
        if disk_failure {
            return Err(antigravity_disk_error());
        }
        match text(result, "status") {
            "SUCCESS" => {
                self.replayable = false;
                self.settle_subagents().await?;
            }
            "WAITING" => {
                return Err(Error::bad_gateway(
                    "Antigravity stopped to wait for an approval Cairn cannot give. Working files were preserved.",
                ));
            }
            _ if renew => return Ok(Some(Outcome::Renew { resend_initial })),
            _ => {
                let refusal = if result["status"] == "ERROR"
                    && diagnostic_complete
                    && !token_expired
                {
                    if text(result, "response").trim().is_empty() {
                        Refusal::BeforeResponse(&id)
                    } else {
                        Refusal::Terminal(&id)
                    }
                } else if acp && acknowledged && !token_expired && result["resumeHistory"] == true {
                    Refusal::NativeStop(&id)
                } else {
                    Refusal::Unknown
                };
                return self
                    .report_failure(stderr_error, text(result, "error"), correlated, refusal)
                    .await;
            }
        }
        if !self.unanswered.is_empty() {
            return Ok(None);
        }
        let answer = text(result, "response").trim_end();
        self.receipt.answer = match self.catalog_secrets {
            Some(secrets) => generic_runtime::redact(answer, secrets, false),
            None => answer.to_owned(),
        };
        self.receipt.answer_item_id.clone_from(&self.last_answer);
        self.receipt.save(&self.receipt_path).await?;

        if acp || !self.cancel.is_cancelled() {
            self.poll_inbox(errors).await?;
        }
        if !self.unanswered.is_empty() {
            return Ok(None);
        }
        self.complete().await?;
        Ok(Some(Outcome::Complete))
    }

    /// Keeps a launched subagent working until its native turn ends. Swarm workers
    /// can outlive the prompt, so only `invoke_subagent` children settle with it.
    fn track_subagent(&mut self, item: &Value, settles: bool) {
        let id = text(item, "id");
        self.subagents.retain(|open| text(open, "id") != id);
        if item["status"] != "in_progress" {
            self.settled_subagents.insert(id.to_owned());
        } else if settles {
            self.subagents.push(item.clone());
        }
    }

    /// From 1.6.2, ACP keeps a prompt open while its subagents work, so a
    /// successful native turn reports their launches completed.
    async fn settle_subagents(&mut self) -> Result<()> {
        if !self.settles_subagents {
            // Without that proof they stay running, and the turn's end shows them stopped.
            return Ok(());
        }
        for mut item in std::mem::take(&mut self.subagents) {
            item["status"] = "completed".into();
            self.settled_subagents.insert(text(&item, "id").to_owned());
            emit(
                &self.events,
                json!({ "type": "item.completed", "item": item }),
            )
            .await?;
        }
        Ok(())
    }

    async fn complete(&mut self) -> Result<()> {
        if let Some(sides) = &mut self.sides {
            sides.expire().await?;
        }
        self.receipt.compact_session = match &self.transport {
            Transport::Acp(session) if session.compact_available => Some(session.id.clone()),
            _ => None,
        };
        self.receipt.complete = true;
        self.receipt.completed_attempt = self.plan["attemptId"].as_str().map(str::to_owned);
        self.receipt.save(&self.receipt_path).await?;
        if matches!(self.transport, Transport::Acp(_)) {
            // ACP has already emitted the final answer and deliveries live.
            self.receipt.write_answer(self.plan).await?;
            emit(&self.events, self.receipt.completion()).await
        } else {
            self.receipt.replay(self.plan, &self.events).await
        }
    }
}

pub async fn run(
    config: &Config,
    plan: Value,
    events: mpsc::Sender<Value>,
    cancel: CancellationToken,
) -> Result<()> {
    run_with_catalog(config, plan, events, cancel, None).await
}

/// Share the ACP receipt, turn stream and controller cancellation contract.
/// A catalog launch supplies a distinct private HOME and never uses agy,
/// its credentials, retry authorizations, diagnostics or side channels.
pub(in crate::coding_agent) async fn run_with_catalog(
    config: &Config,
    plan: Value,
    events: mpsc::Sender<Value>,
    cancel: CancellationToken,
    catalog_home: Option<&Path>,
) -> Result<()> {
    let retry = plan["antigravityRetryAttempt"].as_u64().unwrap_or_default() > 0;
    let retry_authorized = retry && plan["antigravityRetryAuthorized"] == true;
    // The manager can restore an initial input with no earlier submission.
    // An unsettled receipt for a steer or a repeated initial send is ambiguous.
    let recovering_previous_input = plan["antigravityInputNeverStarted"] != true
        && (retry
            || plan["execution"]["recovery"] == true
            || plan["antigravityManualResume"] == true);
    let mut stop = StopEvidence::default();
    let attempt = plan["attemptId"].clone();
    let message = plan["execution"]["messageId"].clone();
    let result = {
        let execution = execute(
            config,
            plan,
            events.clone(),
            cancel.clone(),
            retry_authorized,
            &mut stop,
            catalog_home,
        );
        tokio::pin!(execution);
        tokio::select! {
            biased;
            result = &mut execution => result,
            () = cancel.cancelled() => {
                // Only the adapter can confirm interruption. Preserve a
                // terminal outcome or lost transport observed during drain.
                tokio::time::timeout(Duration::from_millis(1200), &mut execution)
                    .await.unwrap_or_else(|_| Err(Error::bad_gateway(STOPPED)))
            }
        }
    };
    if cancel.is_cancelled() {
        let event = json!({
            "type": "antigravity.stop_disposition",
            "attemptId": attempt,
            "messageId": message,
            "requiresFreshInput": stop.requires_fresh_input(recovering_previous_input),
            "inputNeverStarted": !stop.submitted,
        });
        let _ = tokio::time::timeout(Duration::from_millis(100), emit(&events, event)).await;
    }
    result.map_err(|mut error| {
        // Explicit Stop still reports delivery and permits the same manual
        // actions. Only an interrupted prompt can certify an automatic pause.
        if error.code.as_deref() == Some(crate::background_jobs::environment::ADAPTER_STOPPED)
            && (stop.awaiting_acp_cancellation || !stop.pending_headless.is_empty())
        {
            error.code = None;
        }
        if retry_authorized
            && !stop.submitted
            && !matches!(
                error.code.as_deref(),
                Some(super::CLI_UNAVAILABLE_CODE | super::SESSION_UNAVAILABLE_CODE)
            )
        {
            error.code = Some(super::PREFLIGHT_FAILED_CODE.into());
        }
        error
    })
}

pub(super) async fn credentials(config: &Config) -> Result<(PathBuf, Value)> {
    let home = std::env::var_os("CAIRN_ANTIGRAVITY_HOME")
        .map_or_else(|| config.home.join(".antigravity"), PathBuf::from);
    let credentials = broker::request(
        &broker::socket(&home),
        &broker::Request::default(),
        // A Google account's token may be renewed on the manager first.
        Duration::from_secs(40),
    )
    .await?;
    if !matches!(
        text(&credentials, "kind"),
        super::GEMINI | super::GOOGLE_CLOUD | super::GOOGLE
    ) {
        return Err(Error::bad(
            "Reconnect this Antigravity account, or replace its credentials, in Connections.",
        ));
    }
    Ok((home, credentials))
}

/// A compaction has no message, delivery, steering or receipt to replay. It
/// resumes only the saved session, in a clean HOME with no MCP or tool access.
async fn compact(
    config: &Config,
    plan: &Value,
    events: &mpsc::Sender<Value>,
    cancel: &CancellationToken,
    stop: &mut StopEvidence,
) -> Result<()> {
    let id = conversation_id(text(plan, "sessionId")).map_err(|_| unavailable_session())?;
    if let Some(path) = super::repository_commands(Path::new(text(plan, "cwd"))) {
        return Err(super::repository_commands_refusal(&path));
    }

    let (state, credentials) = credentials(config).await?;
    let home = state.join(PLAN_HOME);
    plan_home(&state, &home).await?;
    let _files = CredentialFiles(home.clone());
    super::prepare_native_home(config, &home, Some(&credentials)).await?;
    let (mut child, _) =
        launch(config, &home, plan, &credentials, Mode::Compact, id, false).await?;
    let mut group = Group::of(&child);
    let stderr = Arc::new(acp::WorkerStderr::default());
    let (tx, mut errors) = mpsc::channel(8);
    let drain = tokio::spawn(drain_provider_stderr(
        child.stderr.take().unwrap(),
        Some(stderr.clone()),
        tx,
        None,
    ));

    let result = async {
        let mut session =
            acp::Session::open(&mut child, plan, &credentials, Mode::Compact, id, stderr).await?;
        emit(events, json!({ "type": "thread.started", "thread_id": id })).await?;
        emit(events, json!({ "type": "turn.started" })).await?;
        let mut item = json!({
            "id": crate::config::id(),
            "type": "context_compaction",
            "trigger": "manual",
            "status": "in_progress",
        });
        emit(events, json!({ "type": "item.started", "item": item })).await?;

        if cancel.is_cancelled() {
            return Err(crate::coding_agent::stopped(502, STOPPED));
        }
        stop.submitted = true;
        stop.awaiting_acp_cancellation = true;
        match session.compact(&mut errors, cancel).await? {
            acp::Compaction::Cancelled => {
                stop.awaiting_acp_cancellation = false;
                return Err(crate::coding_agent::stopped(502, STOPPED));
            }
            acp::Compaction::Refused(mut error) => {
                if error["code"] == "usage_limit_reached" {
                    error["refusalId"] = crate::config::id().into();
                }
                return failure::report(events, error).await;
            }
            acp::Compaction::Completed => {}
        }
        atomic_write(Path::new(text(plan, "output")), b"").await?;
        item["status"] = "completed".into();
        emit(events, json!({ "type": "item.completed", "item": item })).await?;
        emit(
            events,
            json!({
                "type": "turn.completed",
                "antigravityCompactSession": session.compact_available.then_some(id),
            }),
        )
        .await
    }
    .await;

    if result.is_err()
        || cancel.is_cancelled()
        || tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .is_err()
    {
        group.stop();
        let _ = child.wait().await;
    } else {
        group.exited();
    }
    drain.abort();
    let _ = tokio::fs::remove_dir_all(&home).await;
    result
}

async fn execute(
    config: &Config,
    plan: Value,
    events: mpsc::Sender<Value>,
    cancel: CancellationToken,
    retry_authorized: bool,
    stop: &mut StopEvidence,
    catalog_home: Option<&Path>,
) -> Result<()> {
    if plan["sandbox"] != "yolo" && plan["planning"] != true {
        return Err(Error::bad(
            "Antigravity currently requires an isolated YOLO execution environment.",
        ));
    }
    if plan["execution"]["operation"] == crate::chats::COMPACT {
        return compact(config, &plan, &events, &cancel, stop).await;
    }
    let initial = text(&plan["execution"], "messageId");
    let catalog = catalog_home.is_some();
    let extension = if catalog {
        "acp-receipt.json"
    } else {
        "antigravity-receipt.json"
    };
    let receipt_path = Path::new(text(&plan, "output")).with_extension(extension);
    let paid_retry_attempt = plan["antigravityRetryAttempt"].as_u64().unwrap_or_default();
    let recovering = plan["execution"]["recovery"] == true || paid_retry_attempt > 0;
    let mut saved = Receipt::read(&receipt_path, initial).await;
    // A previous instance's record cannot authorize resuming a session or
    // publishing its completed response under a different account.
    let instance = catalog.then(|| {
        text(&plan, "model")
            .split('/')
            .next()
            .unwrap_or_default()
            .to_owned()
    });
    if catalog
        && saved
            .as_ref()
            .is_some_and(|receipt| receipt.instance != instance)
    {
        return Err(Error::conflict(
            "This ACP session belongs to another instance.",
        ));
    }
    let prepared_input = saved.as_ref().is_some_and(|receipt| {
        receipt.submissions.is_empty()
            && receipt
                .prepared_session
                .as_deref()
                .is_some_and(|session| plan["sessionId"] == session)
    });
    // A prior headless receipt and the run's explicit native restrictions
    // distinguish a legacy recovery from a possible ACP send without a receipt.
    // A launch that takes ACP is checked separately.
    let ambiguous_receipt = saved.as_ref().is_none_or(|receipt| {
        receipt.submissions.is_empty()
            && !(receipt.previous_turn_headless && native_restrictions(&plan))
    });
    if !retry_authorized
        && let Some(receipt) = saved.as_ref().filter(|receipt| {
            receipt.complete
                && receipt.delivered.contains(initial)
                && (paid_retry_attempt == 0
                    || plan["antigravityPreviousAttempt"]
                        .as_str()
                        .is_some_and(|attempt| {
                            receipt.completed_attempt.as_deref() == Some(attempt)
                        }))
        })
    {
        // This only restores the answer. The receipt cannot authorize agy.
        return receipt.replay(&plan, &events).await;
    }
    if paid_retry_attempt > 0 && !retry_authorized {
        // The manager consumes the scheduled admission before launching. A
        // workload-owned receipt cannot authorize resubmitting a spent retry.
        if let Some(receipt) = &saved {
            receipt.replay_deliveries(&events).await?;
        }
        return report_uncertain_retry(&events, false).await;
    }
    let manual_resume = plan["antigravityManualResume"] == true;
    let input_never_started = plan["antigravityInputNeverStarted"] == true;
    if input_never_started
        && let Some(receipt) = &mut saved
        && receipt.pending_acp_admission.as_deref() == Some(initial)
    {
        // Stop can prove the prompt never reached the transport even when
        // cancellation interrupted the rollback of its local admission marker.
        receipt.pending_acp_admission = None;
        if receipt.submissions.last().is_some_and(|id| id == initial) {
            receipt.submissions.pop();
        }
    }

    let unproven_recovery =
        recovering && !manual_resume && !retry_authorized && !input_never_started;
    let headless_receipt = saved.as_ref().is_some_and(|receipt| {
        !receipt.last_submission_acp.unwrap_or(receipt.acp) && !receipt.submissions.is_empty()
    });
    // Native recovery needs the manager's exact stop proof even when
    // restrictions keep this conversation on the same headless transport.
    let restricted_headless = plan["backend"] != "native"
        && native_restrictions(&plan)
        && headless_receipt
        && saved.as_ref().is_some_and(|receipt| !receipt.acp);
    if unproven_recovery && catalog {
        return generic_runtime::interrupted(&events, None).await;
    }
    if unproven_recovery && (prepared_input || (headless_receipt && !restricted_headless)) {
        // Local hints can choose the payload and transport of an authorized
        // Resume. They cannot establish that an automatic resend is safe.
        if text(&plan, "sessionId").is_empty() {
            return report_unconfirmed_acp(&events, false, catalog).await;
        }
        return failure::report(
            &events,
            json!({
                "code": "antigravity_resume_required",
                "message": "Cairn could not confirm what happened in the interrupted Antigravity turn. Resume the conversation to continue.",
            }),
        )
        .await;
    }
    // Finish an interrupted headless turn with its original transport even
    // when the new node now has an ACP-capable agy.
    let continue_headless =
        !input_never_started && (recovering || manual_resume) && headless_receipt;
    if let Some(receipt) = saved.as_ref().filter(|receipt| {
        manual_resume
            && receipt.acp
            && (receipt
                .pending_acp_admission
                .as_ref()
                .is_some_and(|id| !receipt.operational_notices.contains(id))
                || receipt.submissions.iter().any(|id| {
                    id != initial
                        && !receipt.delivered.contains(id)
                        && !receipt.operational_notices.contains(id)
                }))
    }) {
        // Stop can requeue a message that agy accepted before it streamed an
        // acknowledgement. The saved conversation cannot settle that delivery.
        receipt.replay_deliveries(&events).await?;
        return report_unconfirmed_acp(&events, false, catalog).await;
    }
    let continue_saved_session = manual_resume
        && !input_never_started
        && !prepared_input
        && !saved
            .as_ref()
            .and_then(|receipt| receipt.acp_refusal.as_ref())
            .is_some_and(|refusal| refusal.before_work && refusal.submission_id == initial);
    if let Some(receipt) = saved.as_ref().filter(|receipt| {
        receipt.acp
            && !retry_authorized
            && !manual_resume
            && !input_never_started
            && !receipt.submissions.is_empty()
    }) {
        // The adapter receipt alone cannot authorize another prompt. A terminal
        // refusal may have reached disk before the manager observed its event.
        receipt.replay_deliveries(&events).await?;
        if receipt.acp_refusal.is_some() {
            return failure::report(
                &events,
                json!({
                    "code": "antigravity_acp_refusal_confirmed",
                    "message": "Antigravity refused the last request. Resume the conversation to continue.",
                }),
            )
            .await;
        }
        return report_unconfirmed_acp(&events, false, catalog).await;
    }
    let mut replayable = retry_authorized
        || input_never_started
        || (!recovering
            && !manual_resume
            && saved
                .as_ref()
                .is_none_or(|receipt| receipt.submissions.is_empty()));
    let mode = if plan["planning"] == true {
        Mode::Plan
    } else {
        Mode::Turn
    };
    let mut receipt = saved.unwrap_or_else(|| Receipt {
        message_id: initial.into(),
        instance,
        ..Receipt::default()
    });
    let mut conversation = match plan["sessionId"].as_str().filter(|id| !id.is_empty()) {
        Some(id) if catalog => generic_runtime::session_id(id)?.to_owned(),
        Some(id) => match conversation_id(id) {
            Ok(id) => id.to_owned(),
            Err(_) if retry_authorized || manual_resume => return Err(unavailable_session()),
            Err(error) => return Err(error),
        },
        None if retry_authorized || manual_resume => return Err(unavailable_session()),
        None => String::new(),
    };
    if (!recovering || input_never_started)
        && !manual_resume
        && !conversation.is_empty()
        && receipt.submissions.is_empty()
    {
        // The saved session is already visible to the manager. Record that
        // this new input is unsent before resolving credentials or any CLI setup.
        receipt.prepared_session = Some(conversation.clone());
        receipt.save(&receipt_path).await?;
    }
    if (mode == Mode::Plan || plan["comparison"] == true)
        && let Some(path) = super::repository_commands(Path::new(text(&plan, "cwd")))
    {
        return Err(super::repository_commands_refusal(&path));
    }
    let mut message = crate::chats::execution_text(&plan);
    if mode == Mode::Plan {
        message = format!(
            "Shell commands, file changes and subagents are unavailable during this plan turn; read and search files instead.\n\n{message}"
        );
    }
    if plan["execution"]["recovery"] == true && !prepared_input && !input_never_started {
        message = format!(
            "Continue the interrupted request. Preserve completed work and verify external effects before repeating an action.\n{message}"
        );
    }
    let mut attachments = plan["execution"]["attachments"].clone();
    // Renewing credentials starts a new process in the same execution log.
    let mut headless_preview_bytes = 0;
    for renewal in 0.. {
        if cancel.is_cancelled() {
            return Err(crate::coding_agent::stopped(502, STOPPED));
        }
        let (state, credentials) = if let Some(home) = catalog_home {
            (home.to_owned(), Value::Null)
        } else {
            credentials(config).await?
        };
        // A plan turn runs in a fresh native HOME with only its conversation.
        let home = if mode == Mode::Plan {
            let bounded = state.join(PLAN_HOME);
            plan_home(&state, &bounded).await?;
            bounded
        } else {
            state.clone()
        };
        // Credential files never stay on an execution node's disk after this launch.
        let _files = (!catalog).then(|| CredentialFiles(home.clone()));
        let launching_at = Instant::now();
        let (mut child, launched, started) = if catalog {
            let (child, started) = generic_runtime::launch(config, &home, &plan).await?;
            (
                child,
                Launched {
                    acp: true,
                    settles_subagents: false,
                },
                Some(started),
            )
        } else {
            super::prepare_native_home(config, &home, Some(&credentials)).await?;
            let (child, launched) = launch(
                config,
                &home,
                &plan,
                &credentials,
                mode,
                &conversation,
                continue_headless,
            )
            .await?;
            (child, launched, None)
        };
        let use_acp = launched.acp;
        let mut group = Group::of(&child);
        if unproven_recovery && (use_acp || ambiguous_receipt) {
            // An absent or older local receipt does not prove that the manager's
            // interrupted input never reached Antigravity.
            group.stop();
            let _ = child.wait().await;
            return report_unconfirmed_acp(&events, false, catalog).await;
        }
        if renewal == 0 && (use_acp || receipt.acp || ambiguous_receipt) && continue_saved_session {
            if !receipt.delivered.contains(initial) {
                group.stop();
                let _ = child.wait().await;
                return report_unconfirmed_acp(&events, false, catalog).await;
            }
            message = if catalog {
                "Continue from the saved ACP session. Preserve completed work and verify external effects before repeating an action. If the preceding request is missing, ask the user what to continue.".into()
            } else {
                RESUME_SAVED_ACP.into()
            };
            attachments = json!([]);
        }
        if catalog {
            // Standard ACP v1 has no system prompt field. Include the current
            // Cairn instructions on every execution, including a resumed one.
            message = format!(
                "{}\n\nUser message:\n{message}",
                text(&plan, "instructions")
            );
        }
        let stderr = child.stderr.take();
        // AGY_ERROR reports a terminal failure. Read in submission order so a
        // queued message's failure cannot overwrite the preceding result.
        let (error_tx, mut error_rx) = mpsc::channel::<ProviderDiagnostic>(8);
        let worker_stderr = Arc::new(acp::WorkerStderr::default());
        let (reported_disk_failure, disk_failure) = watch::channel(None);
        let native = plan["backend"] == "native";
        let disk_failure = native.then_some(disk_failure);
        let stderr_capture = use_acp.then(|| worker_stderr.clone());
        let mut drain = tokio::spawn(async move {
            if let Some(stderr) = stderr {
                drain_provider_stderr(
                    stderr,
                    stderr_capture,
                    error_tx,
                    native.then_some(reported_disk_failure),
                )
                .await;
            }
        });
        // Keep partial lines even as the execution polls its inbox and timers.
        let (line_tx, mut lines) = mpsc::channel::<Result<String>>(64);
        let (transport, reader) = if use_acp {
            let opened = if let Some(started) = &started {
                acp::Session::open_catalog(&mut child, &plan, started, &conversation).await
            } else {
                acp::Session::open(
                    &mut child,
                    &plan,
                    &credentials,
                    mode,
                    &conversation,
                    worker_stderr,
                )
                .await
            };
            let session = match opened {
                Ok(mut session) => {
                    session.settles_subagents = launched.settles_subagents;
                    session
                }
                Err(error) => {
                    group.stop();
                    let _ = child.wait().await;
                    if disk_failure.is_some() {
                        let _ = tokio::time::timeout(Duration::from_millis(250), &mut drain).await;
                    }
                    drain.abort();
                    if mode == Mode::Plan {
                        let _ = tokio::fs::remove_dir_all(&home).await;
                    }
                    if !cancel.is_cancelled()
                        && (error.message == crate::coding_agent::acp::CLOSED_BEFORE_REPLY
                            || error.is_internal())
                        && reported_disk_error(disk_failure.as_ref(), launching_at)
                    {
                        return Err(antigravity_disk_error());
                    }
                    return Err(error);
                }
            };
            receipt.acp = true;
            (Transport::Acp(Box::new(session)), None)
        } else {
            let stdin = child.stdin.take().unwrap();
            let stdout = child.stdout.take().unwrap();
            let reader = tokio::spawn(async move {
                let mut stdout = BufReader::new(stdout);
                while let Some(line) = read_line(&mut stdout).await.transpose() {
                    let failed = line.is_err();
                    if line_tx.send(line).await.is_err() || failed {
                        break;
                    }
                }
            });
            (Transport::Headless(stdin), Some(reader))
        };
        let mut turn = Turn {
            plan: &plan,
            cancel: &cancel,
            events: events.clone(),
            transport,
            submitted: receipt
                .delivered
                .iter()
                .chain(receipt.admitted_acp_notices.iter())
                .cloned()
                .collect(),
            replayable,
            paid_retry: retry_authorized,
            submission_started: false,
            stop,
            pending_headless_preview: None,
            headless_preview_bytes: &mut headless_preview_bytes,
            acp_snapshot_at: None,
            acp_snapshot_bytes: 0,
            acp_completed_bytes: 0,
            acp_prompt_completed_len: 0,
            receipt: std::mem::take(&mut receipt),
            receipt_path: receipt_path.clone(),
            unconfirmed: VecDeque::new(),
            unanswered: VecDeque::new(),
            items: HashMap::new(),
            started: HashSet::new(),
            finished: HashSet::new(),
            subagents: Vec::new(),
            settles_subagents: launched.settles_subagents,
            settled_subagents: HashSet::new(),
            nonce: crate::config::id()[..8].to_owned(),
            conversation: conversation.clone(),
            last_answer: None,
            sides: (!catalog).then(|| Sides::new(config, &state, &plan, events.clone())),
            catalog_secrets: started.as_ref().map(|settings| settings.secrets.as_slice()),
            google: credentials["kind"] == super::GOOGLE,
            group,
        };
        // Messages acknowledged before an interruption are already in the native history.
        let submission = async {
            if let Transport::Acp(session) = &turn.transport {
                let init = json!({ "conversation_id": session.id });
                if turn.receipt.submissions.is_empty()
                    && turn.receipt.prepared_session.as_deref() != Some(session.id.as_str())
                {
                    // The session is visible for Resume only after this receipt
                    // proves the initial prompt has not been dispatched.
                    turn.receipt.prepared_session = Some(session.id.clone());
                    turn.receipt.save(&turn.receipt_path).await?;
                }
                turn.initialize(&init).await?;
            } else if retry_authorized {
                await_paid_init(&mut turn, &mut lines, &mut error_rx, disk_failure.as_ref())
                    .await?;
            }
            if cancel.is_cancelled() {
                return Err(crate::coding_agent::stopped(502, STOPPED));
            }
            turn.submit(initial, &message, &attachments, &mut error_rx)
                .await
        }
        .await;
        let outcome = match submission {
            Ok(()) if use_acp => {
                drive_acp(&mut turn, &mut error_rx, &cancel, disk_failure.as_ref()).await
            }
            Ok(()) => {
                drive(
                    &mut turn,
                    &mut child,
                    &mut lines,
                    &mut error_rx,
                    &cancel,
                    disk_failure.as_ref(),
                )
                .await
            }
            Err(error) => Err(error),
        };
        if outcome.is_err() {
            // Invalid frames and output errors can interrupt a pending prompt.
            // Keep the original error if forwarding the final activity also fails.
            let _ = turn.publish_headless_preview(true).await;
            let _ = turn.finish_interrupted_acp_prompt(false).await;
        }
        let outcome = if cancel.is_cancelled() {
            outcome
        } else if catalog && turn.submission_started {
            match outcome {
                Err(error) if error.code.as_deref() != Some("acp_unconfirmed") => {
                    generic_runtime::interrupted(&events, Some(&error)).await
                }
                outcome => outcome,
            }
        } else {
            settle_uncertain_submission(
                outcome,
                &events,
                retry_authorized && turn.stop.submitted,
                use_acp && turn.submission_started,
            )
            .await
        };
        if let Some(sides) = &mut turn.sides {
            sides.stop();
        }
        receipt = std::mem::take(&mut turn.receipt);
        replayable = turn.replayable;
        conversation = std::mem::take(&mut turn.conversation);
        let Turn {
            transport,
            mut group,
            ..
        } = turn;
        if !matches!(outcome, Ok(Outcome::Complete)) || cancel.is_cancelled() {
            // Stop the tree while `agy` is still the parent of its commands.
            group.stop();
        } else {
            group.refresh();
        }
        // stdin is closed: `agy` exits after its last turn.
        drop(transport);
        if tokio::time::timeout(Duration::from_secs(30), child.wait())
            .await
            .is_err()
        {
            group.stop();
            let _ = child.wait().await;
        }
        group.finish();
        if mode == Mode::Plan {
            // The next plan turn resets it anyway; a failure here never changes the outcome.
            let _ = tokio::fs::remove_dir_all(&home).await;
        }
        drain.abort();
        if let Some(reader) = reader {
            reader.abort();
        }
        match outcome? {
            Outcome::Complete => return Ok(()),
            Outcome::Renew { resend_initial } if renewal < RENEWALS && !conversation.is_empty() => {
                // The first message reaches the model with its own text when the
                // failed launch never recorded it; later ones come back from the inbox.
                if !resend_initial {
                    message = if use_acp {
                        format!(
                            "Your access was renewed after an expired token. {RESUME_SAVED_ACP}"
                        )
                    } else {
                        RENEWED.into()
                    };
                    attachments = json!([]);
                }
            }
            Outcome::Renew { .. } => {
                return Err(Error::bad_gateway(
                    "Antigravity could not continue with a renewed Google account token. Working files were preserved.",
                ));
            }
        }
    }
    unreachable!("the renewal loop returns")
}

async fn settle_uncertain_submission<T>(
    outcome: Result<T>,
    events: &mpsc::Sender<Value>,
    paid_submitted: bool,
    acp_submitted: bool,
) -> Result<T> {
    let Err(error) = &outcome else {
        return outcome;
    };
    let disk = error.code.as_deref() == Some(crate::error::NATIVE_DISK_IO_FAILURE);
    if error.code.is_some() && !disk {
        return outcome;
    }
    if paid_submitted {
        return report_uncertain_retry(events, disk).await;
    }
    if acp_submitted {
        return report_unconfirmed_acp(events, disk, false).await;
    }
    outcome
}

async fn report_unconfirmed_acp<T>(
    events: &mpsc::Sender<Value>,
    disk: bool,
    catalog: bool,
) -> Result<T> {
    if catalog {
        return generic_runtime::interrupted(events, None).await;
    }
    report_unconfirmed_input(
        events,
        "antigravity_acp_unconfirmed",
        "Cairn could not confirm what happened in the interrupted Antigravity turn. Send a new message to continue.",
        disk,
    )
    .await
}

async fn report_uncertain_retry<T>(events: &mpsc::Sender<Value>, disk: bool) -> Result<T> {
    report_unconfirmed_input(
        events,
        "antigravity_retry_unconfirmed",
        failure::RETRY_UNCONFIRMED_MESSAGE,
        disk,
    )
    .await
}

async fn report_unconfirmed_input<T>(
    events: &mpsc::Sender<Value>,
    code: &str,
    message: &str,
    disk: bool,
) -> Result<T> {
    let message = if disk {
        format!(
            "Cairn could not record the turn due to a local disk-space or disk-quota error (ENOSPC or EDQUOT). {message}"
        )
    } else {
        message.to_owned()
    };
    failure::report(
        events,
        json!({
            "code": code,
            "message": message,
            "requiresFreshInput": true,
        }),
    )
    .await
}

pub(super) fn unavailable_session() -> Error {
    Error::coded(
        409,
        super::SESSION_UNAVAILABLE_CODE,
        "The saved Antigravity conversation is unavailable. Send a new message to continue with the preserved files.",
    )
}

fn session_not_found(error: &Value, session: &str) -> bool {
    !session.is_empty()
        && (error["status"] == "NOT_FOUND" || error["error_code"] == 404)
        && text(error, "short_error").contains(session)
}

async fn await_paid_init(
    turn: &mut Turn<'_>,
    lines: &mut mpsc::Receiver<Result<String>>,
    errors: &mut mpsc::Receiver<ProviderDiagnostic>,
    disk_failure: Option<&watch::Receiver<Option<Instant>>>,
) -> Result<()> {
    let initialization = async {
        while let Some(line) = lines.recv().await.transpose()? {
            if line.trim().is_empty() {
                continue;
            }
            let event: Value = serde_json::from_str(&line).map_err(|_| {
                Error::bad_gateway("Antigravity returned an invalid session event.")
            })?;
            if event["event"] != "init" {
                return Err(Error::bad_gateway(
                    "Antigravity did not confirm the saved session.",
                ));
            }
            return turn.initialize(&event).await;
        }
        let since = crate::run_output::disk_error_window(Instant::now());
        let provider = receive_provider_error(errors).await.error;
        match provider {
            Some(error) if session_not_found(&error, &turn.conversation) => {
                Err(unavailable_session())
            }
            error
                if !error.as_ref().is_some_and(confirmed_provider_diagnostic)
                    && reported_disk_error(disk_failure, since) =>
            {
                Err(antigravity_disk_error())
            }
            Some(error) => {
                let diagnostic =
                    failure::normalize(Some(&error), "", true, failure::Recovery::Manual);
                Err(Error::bad_gateway(text(&diagnostic, "message")))
            }
            None => Err(Error::bad_gateway(
                "Antigravity closed before confirming the saved session.",
            )),
        }
    };
    tokio::time::timeout(Duration::from_secs(30), initialization)
        .await
        .map_err(|_| Error::unavailable("Antigravity timed out confirming the saved session."))?
}

pub(super) type ProviderDiagnostic = std::result::Result<Value, ()>;

#[derive(Default)]
pub(super) struct DiagnosticRead {
    error: Option<Value>,
    damaged: bool,
    timed_out: bool,
}

pub(super) const DISK_ERROR_MESSAGE: &str =
    "Antigravity reported a local disk error (ENOSPC or EDQUOT).";

pub(super) fn antigravity_disk_error() -> Error {
    Error::coded(
        409,
        crate::run_output::NATIVE_DISK_FAILURE_CODE,
        DISK_ERROR_MESSAGE,
    )
}

pub(super) async fn drain_provider_stderr(
    stderr: tokio::process::ChildStderr,
    capture: Option<Arc<acp::WorkerStderr>>,
    errors: mpsc::Sender<ProviderDiagnostic>,
    disk_failure: Option<watch::Sender<Option<Instant>>>,
) {
    let mut reader = BufReader::new(stderr);
    loop {
        let line = match read_line_bytes(&mut reader).await {
            Ok(Some(line)) => line,
            Ok(None) => break,
            Err(_) => {
                let _ = errors.send(Err(())).await;
                break;
            }
        };
        if let Some(capture) = &capture {
            capture.record(&line);
        }
        let line = line_text(&line);
        if let Some(seen) = &disk_failure
            && crate::run_output::reports_disk_error(&line, true, true)
        {
            seen.send_replace(Some(Instant::now()));
        }
        let line = line.trim_start();
        if line.starts_with("AGY_ERROR:")
            && errors.send(parse_agy_error(line).ok_or(())).await.is_err()
        {
            break;
        }
    }
}

fn reported_disk_error(
    diagnostics: Option<&watch::Receiver<Option<Instant>>>,
    since: Instant,
) -> bool {
    diagnostics.is_some_and(|seen| seen.borrow().is_some_and(|at| at >= since))
}

impl DiagnosticRead {
    fn verified_error(&self) -> Option<&Value> {
        self.error.as_ref().filter(|_| !self.damaged)
    }
}

async fn receive_provider_error(errors: &mut mpsc::Receiver<ProviderDiagnostic>) -> DiagnosticRead {
    // A result may precede its separate stderr frame. A terminal frame is
    // optional and inherited pipes can stay open, so bound the wait.
    let mut damaged = false;
    let diagnostic = tokio::time::timeout(Duration::from_secs(1), async {
        while let Some(diagnostic) = errors.recv().await {
            match diagnostic {
                Ok(error) => return Some(error),
                Err(()) => damaged = true,
            }
        }
        None
    })
    .await;
    DiagnosticRead {
        timed_out: diagnostic.is_err(),
        error: diagnostic.ok().flatten(),
        damaged,
    }
}

async fn receive_acp_diagnostics(
    errors: &mut mpsc::Receiver<ProviderDiagnostic>,
    wait: Duration,
) -> DiagnosticRead {
    let mut result = DiagnosticRead::default();
    // ACP has one prompt in flight. Inspect the bounded stderr window even
    // after a valid record so a later damaged or second record vetoes replay.
    let _ = tokio::time::timeout(wait, async {
        while let Some(diagnostic) = errors.recv().await {
            match diagnostic {
                Ok(error)
                    if result.error.is_none() && failure::well_formed_acp_diagnostic(&error) =>
                {
                    result.error = Some(error);
                }
                _ => result.damaged = true,
            }
        }
    })
    .await;
    result
}

pub(super) async fn apply_acp_stderr(
    result: &mut Value,
    errors: &mut mpsc::Receiver<ProviderDiagnostic>,
) -> DiagnosticRead {
    // An empty end_turn can be agy's only ACP reply to a provider error.
    let wait = if result["status"] == "ERROR" || text(result, "response").is_empty() {
        Duration::from_secs(1)
    } else {
        Duration::from_millis(50)
    };
    let structured = receive_acp_diagnostics(errors, wait).await;
    if structured.error.is_some() || structured.damaged {
        result["status"] = "ERROR".into();
    }
    structured
}

fn confirmed_provider_diagnostic(error: &Value) -> bool {
    failure::confirms_provider_failure(error) || expired_token(Some(error), "")
}

// A structured diagnostic must substantiate the refusal on its own
// unless stderr also verified the ACP warning. This applies equally to
// ordinary prompts and a provider-backed context summary.
pub(super) async fn acp_diagnostic(
    result: &mut Value,
    diagnostic: Option<acp::NativeWarning>,
    errors: &mut mpsc::Receiver<ProviderDiagnostic>,
) -> (Option<Value>, bool) {
    let structured = apply_acp_stderr(result, errors).await;
    let native_error = structured.verified_error();
    let verified_structured = native_error.is_some_and(confirmed_provider_diagnostic);
    let warning = match &diagnostic {
        Some(acp::NativeWarning::Complete(warning)) => Some(json!({ "short_error": warning })),
        _ => None,
    }
    .filter(failure::well_formed_acp_diagnostic);
    let damaged_warning = diagnostic.is_some() && warning.is_none();
    if damaged_warning {
        result["error"] = Value::Null;
    }
    if structured.damaged || damaged_warning {
        result["resumeHistory"] = false.into();
    }

    let complete =
        !structured.damaged && !damaged_warning && (verified_structured || warning.is_some());
    (native_error.cloned().or(warning), complete)
}

async fn drive_acp(
    turn: &mut Turn<'_>,
    errors: &mut mpsc::Receiver<ProviderDiagnostic>,
    cancel: &CancellationToken,
    disk_failure: Option<&watch::Receiver<Option<Instant>>>,
) -> Result<Outcome> {
    let mut publication =
        crate::chat_inbox::Publication::new(Path::new(text(turn.plan, "inputDirectory")));
    let mut timer = tokio::time::interval(Duration::from_millis(250));
    loop {
        let Transport::Acp(session) = &mut turn.transport else {
            unreachable!("ACP was selected for this launch");
        };
        tokio::select! {
            biased;
            () = cancel.cancelled() => {
                let mut drain = acp::CancellationDrain::default();
                let _ = tokio::time::timeout(
                    Duration::from_millis(800),
                    session.cancel(&mut drain),
                )
                .await;

                if drain.cancelled {
                    turn.stop.awaiting_acp_cancellation = false;
                }
                if drain.admitted
                    && let Some(id) = turn.unconfirmed.pop_front()
                {
                    turn.deliver(&id).await?;
                }
                for step in drain.steps {
                    turn.on_step(&step).await?;
                }
                for (index, overflow) in drain.overflow_steps {
                    if !overflow.compact || !turn.finished.contains(&index) {
                        turn.on_step(&overflow.step).await?;
                    }
                }
                for (_, step, _) in drain.overflow_files {
                    turn.on_step(&step).await?;
                }
                turn.finish_interrupted_acp_prompt(true).await?;
                return Err(crate::coding_agent::stopped(502, STOPPED));
            }
            _ = timer.tick() => {
                turn.group.refresh();
                turn.poll_inbox(errors).await?;
                if let Some(sides) = &mut turn.sides {
                    sides.settle().await?;
                }
            }
            message = session.receive() => {
                let Some(message) = message? else {
                    let since = crate::run_output::disk_error_window(Instant::now());
                    turn.finish_interrupted_acp_prompt(false).await?;
                    let diagnostic = receive_acp_diagnostics(errors, Duration::from_secs(1)).await;
                    let verified = diagnostic.verified_error();
                    if !verified.is_some_and(confirmed_provider_diagnostic)
                        && reported_disk_error(disk_failure, since)
                    {
                        return Err(antigravity_disk_error());
                    }
                    return turn
                        .report_failure(verified, "", true, Refusal::Unknown)
                        .await;
                };

                if session.admits_before_diagnostics(&message)
                    && let Some(id) = turn.unconfirmed.pop_front()
                {
                    turn.deliver(&id).await?;
                }

                let Transport::Acp(session) = &mut turn.transport else {
                    unreachable!("ACP was selected for this launch");
                };
                let events = session.events(message).await?;
                for event in events {
                    match event {
                        acp::Event::Step(step) => {
                            // Unlike stream-json, ACP has no live user_input step.
                            // The first streamed step confirms the prompt was consumed.
                            if let Some(id) = turn.unconfirmed.pop_front() {
                                turn.deliver(&id).await?;
                            }
                            turn.on_step(&step).await?;
                        }
                        acp::Event::Result {
                            mut result,
                            diagnostic,
                            acknowledged,
                        } => {
                            let since = crate::run_output::disk_error_window(Instant::now());
                            let (error, complete) = acp_diagnostic(&mut result, diagnostic, errors).await;
                            if let Some(outcome) = turn
                                .on_result(
                                    &result,
                                    error.as_ref(),
                                    complete,
                                    acknowledged || complete,
                                    reported_disk_error(disk_failure, since),
                                    errors,
                                )
                                .await?
                            {
                                return Ok(outcome);
                            }
                        }
                    }
                }
            }
            () = publication.changed(cancel), if turn.catalog_secrets.is_none() => turn.poll_inbox(errors).await?,
        }
    }
}

// A fixed cadence spends the whole allowance early in a paced reply.
// Double the interval across twelve equal portions of the budget. The
// last portion still permits progress every 205 s, within the ten-minute
// stalled-turn window. Forced boundaries never wait for this timer.
fn headless_preview_interval(bytes: usize) -> Duration {
    let stage = (bytes * 12 / HEADLESS_PREVIEW_BUDGET).min(11);
    SNAPSHOT_INTERVAL * (1 << stage)
}

async fn drive(
    turn: &mut Turn<'_>,
    child: &mut Child,
    lines: &mut mpsc::Receiver<Result<String>>,
    errors: &mut mpsc::Receiver<ProviderDiagnostic>,
    cancel: &CancellationToken,
    disk_failure: Option<&watch::Receiver<Option<Instant>>>,
) -> Result<Outcome> {
    let mut publication =
        crate::chat_inbox::Publication::new(Path::new(text(turn.plan, "inputDirectory")));
    let mut timer = tokio::time::interval(Duration::from_millis(250));
    let mut previews = tokio::time::interval(SNAPSHOT_INTERVAL);
    let mut stdout_complete = true;
    let mut remaining = lines.max_capacity();
    loop {
        // Keep processing queued progress and terminal frames on cancellation.
        // Do not fetch new messages or wait indefinitely for a noisy stream.
        let stopping = cancel.is_cancelled();
        if stopping {
            if lines.is_empty() || remaining == 0 {
                if child.try_wait()?.is_some() {
                    turn.group.exited();
                    return Err(Error::bad_gateway(STOPPED));
                }
                if lines.is_closed() || !lines.is_empty() || !errors.is_empty() || !stdout_complete
                {
                    return Err(Error::bad_gateway(STOPPED));
                }
                return Err(crate::coding_agent::stopped(502, STOPPED));
            }
            remaining -= 1;
        }
        tokio::select! {
            () = cancel.cancelled(), if !stopping => continue,
            _ = previews.tick(), if !stopping && turn.pending_headless_preview
                .is_some_and(|index| !turn.items[&index].preview_too_large) => {
                turn.publish_headless_preview(false).await?;
                previews.reset_after(headless_preview_interval(*turn.headless_preview_bytes));
            }
            () = publication.changed(cancel), if !stopping => turn.poll_inbox(errors).await?,
            _ = timer.tick(), if !stopping => {
                turn.group.refresh();
                turn.poll_inbox(errors).await?;
                if turn.sides.as_ref().is_some_and(Sides::has_answers) {
                    turn.publish_headless_preview(true).await?;
                    if let Some(sides) = &mut turn.sides {
                        sides.settle().await?;
                    }
                }
            }
            line = lines.recv() => {
                let Some(line) = line.transpose()? else {
                    turn.publish_headless_preview(true).await?;
                    let since = crate::run_output::disk_error_window(Instant::now());
                    let mut first_error = None;
                    let status = loop {
                        tokio::select! {
                            result = child.wait() => break result?,
                            Some(diagnostic) = errors.recv() => {
                                if let Ok(error) = diagnostic {
                                    first_error.get_or_insert(error);
                                }
                            }
                            // EOF preceded cancellation. The outcome is unknown.
                            () = cancel.cancelled() => return Err(Error::bad_gateway(STOPPED)),
                        }
                    };
                    turn.group.exited();
                    if first_error.is_none() {
                        first_error = receive_provider_error(errors).await.error;
                    }
                    return match &first_error {
                        Some(error) if session_not_found(error, &turn.conversation) => Err(unavailable_session()),
                        error if !error.as_ref().is_some_and(confirmed_provider_diagnostic)
                            && reported_disk_error(disk_failure, since) => Err(antigravity_disk_error()),
                        Some(error) => {
                            turn.report_failure(Some(error), "", turn.unanswered.len() <= 1, Refusal::Unknown).await
                        }
                        None if turn.paid_retry => report_uncertain_retry(&turn.events, false).await,
                        None if matches!(turn.recovery(false, false), failure::Recovery::FollowUp) => {
                            turn.report_failure(None, "", false, Refusal::Unknown).await
                        }
                        None => Err(Error::bad_gateway(format!("Antigravity stopped unexpectedly ({status})."))),
                    };
                };
                let Ok(event) = serde_json::from_str::<Value>(&line) else {
                    stdout_complete &= line.trim().is_empty();
                    continue;
                };
                if event["event"] != "step_update" {
                    turn.publish_headless_preview(true).await?;
                }
                match text(&event, "event") {
                    "init" => turn.initialize(&event).await?,
                    "step_update" => turn.on_step(&event["step_update"]).await?,
                    "result" => {
                        let since = crate::run_output::disk_error_window(Instant::now());
                        let diagnostic = if event["result"]["status"] == "ERROR" {
                            receive_provider_error(errors).await
                        } else {
                            DiagnosticRead::default()
                        };
                        // A delayed diagnostic may prohibit replay or require a longer wait.
                        let complete = stdout_complete
                            && !diagnostic.damaged
                            && !diagnostic.timed_out;
                        if let Some(outcome) = turn
                            .on_result(
                                &event["result"],
                                diagnostic.error.as_ref(),
                                complete,
                                true,
                                reported_disk_error(disk_failure, since),
                                errors,
                            )
                            .await?
                        {
                            return Ok(outcome);
                        }
                    }
                    _ => stdout_complete = false,
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_native_receipt_error_preserves_disk_evidence_and_requires_fresh_input() {
        for (paid, code) in [
            (false, "antigravity_acp_unconfirmed"),
            (true, "antigravity_retry_unconfirmed"),
        ] {
            let (events, mut received) = mpsc::channel(1);
            let failed_write: Result<()> = Err(Error::coded(
                409,
                crate::error::NATIVE_DISK_IO_FAILURE,
                "PRIVATE EDQUOT",
            ));
            let terminal = settle_uncertain_submission(failed_write, &events, paid, !paid)
                .await
                .unwrap_err();
            assert_eq!(terminal.code.as_deref(), Some(code));
            let frame = received.recv().await.unwrap();
            assert_eq!(frame["error"]["requiresFreshInput"], true);
            assert!(crate::run_output::native_disk_failure_hint(&frame));
            assert!(!frame.to_string().contains("PRIVATE"));
        }
    }

    #[tokio::test]
    async fn antigravity_startup_stderr_sets_only_the_disk_symptom() {
        let mut child = tokio::process::Command::new("/bin/sh")
            .args(["-c", "printf 'PRIVATE ANTIGRAVITY ENOSPC\\n' >&2; exit 1"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stderr = child.stderr.take().unwrap();
        let (send, mut diagnostics) = mpsc::channel(8);
        let started_at = Instant::now();
        let (reported, disk_failure) = watch::channel(None);
        drain_provider_stderr(stderr, None, send, Some(reported)).await;
        assert!(!child.wait().await.unwrap().success());
        assert!(reported_disk_error(Some(&disk_failure), started_at));
        assert!(!reported_disk_error(
            Some(&disk_failure),
            Instant::now() + Duration::from_secs(1),
        ));
        assert!(diagnostics.recv().await.is_none());
        let error = antigravity_disk_error();
        assert!(error.message.contains("ENOSPC"));
        assert!(!error.message.contains("PRIVATE"));
    }

    #[test]
    fn stop_with_an_unsettled_acp_receipt_only_restores_a_new_initial_input() {
        let mut stop = StopEvidence {
            saving_acp_admission: true,
            ..StopEvidence::default()
        };
        assert!(!stop.requires_fresh_input(false));
        assert!(stop.requires_fresh_input(true));

        stop.submitted = true;
        assert!(stop.requires_fresh_input(false));
        stop.saving_acp_admission = false;
        assert!(!stop.requires_fresh_input(true));

        stop.unconfirmed = true;
        assert!(stop.requires_fresh_input(false));
    }

    #[tokio::test]
    async fn stop_during_prompt_preparation_prevents_dispatch() {
        let cancel = CancellationToken::new();
        let (started, preparation_started) = tokio::sync::oneshot::channel();
        let preparing = async {
            started.send(()).unwrap();
            std::future::pending::<Result<()>>().await
        };
        let stop = async {
            preparation_started.await.unwrap();
            cancel.cancel();
        };

        let (result, ()) = tokio::join!(prepare_before_stop(&cancel, preparing), stop);

        assert_eq!(result.unwrap_err().message, STOPPED);
    }

    #[test]
    fn short_and_paced_previews_charge_only_their_encoded_size() {
        let mut used = HEADLESS_PREVIEW_BUDGET - 405;
        let mut step = StepText::default();
        for length in [50, 150] {
            step.content = "x".repeat(length);
            let before = used;
            let event = step
                .headless_preview("agy-12345678-1", &mut used, false)
                .unwrap()
                .unwrap();
            assert_eq!(used - before, crate::run_output::event_line(&event).len());
        }
        assert!(used <= HEADLESS_PREVIEW_BUDGET);
    }

    #[test]
    fn oversized_preview_leaves_room_for_the_next_headless_answer() {
        let mut used = HEADLESS_PREVIEW_BUDGET - 1_000;
        let mut large = StepText {
            content: "\0".repeat(200),
            ..StepText::default()
        };
        assert!(
            large
                .headless_preview("one", &mut used, false)
                .unwrap()
                .is_none()
        );
        assert!(large.preview_too_large);
        large.content.push_str(" tail");
        let forced = large
            .headless_preview("one", &mut used, true)
            .unwrap()
            .unwrap();
        assert_eq!(forced["item"]["text"], large.content);
        assert_eq!(used, HEADLESS_PREVIEW_BUDGET - 1_000);

        let mut next = StepText {
            content: "AB".into(),
            ..StepText::default()
        };
        let update = next
            .headless_preview("two", &mut used, false)
            .unwrap()
            .unwrap();
        assert_eq!(update["item"]["text"], "AB");
        assert!(used > HEADLESS_PREVIEW_BUDGET - 1_000);
    }

    #[test]
    fn paced_headless_text_keeps_updating_beyond_the_fixed_cadence_cutoff() {
        // Charge every snapshot including its envelope. At a fixed 100 ms
        // cadence the 8 MB allowance runs out before the halfway point.
        for spacing_ms in [250, 1_000, 5_000] {
            let spacing = Duration::from_millis(spacing_ms);
            let mut next = Duration::ZERO;
            let mut bytes = 0;
            let mut last = 1;
            let mut longest_gap = Duration::ZERO;
            for step in 2..=800 {
                let elapsed = spacing * step;
                if elapsed < next {
                    continue;
                }

                bytes += 100 * step as usize + 128;
                longest_gap = longest_gap.max(spacing * (step - last));
                last = step;
                next = elapsed + headless_preview_interval(bytes);
            }

            assert!(bytes < HEADLESS_PREVIEW_BUDGET);
            assert!(last > 750);
            assert!(longest_gap < Duration::from_secs(120));
        }
    }

    #[test]
    fn tool_steps_become_conversation_items() {
        let command = step_item(
            "a",
            &json!({
                "state": "DONE",
                "step_type": "tool",
                "tool_name": "run_command",
                "tool_info": { "name": "run_command", "parameters": { "CommandLine": "ls" }, "output": "file" },
            }),
            "",
            false,
        )
        .unwrap();
        assert_eq!(command["type"], "command_execution");
        assert_eq!(command["command"], "ls");
        assert_eq!(command["status"], "completed");

        let mcp = step_item(
            "b",
            &json!({
                "state": "ERROR",
                "step_type": "tool",
                "tool_name": "call_mcp_tool",
                "tool_info": {
                    "parameters": { "ServerName": "cairn_workspace", "ToolName": "list_nodes", "Arguments": {} },
                    "error": { "message": "denied" },
                },
            }),
            "",
            false,
        )
        .unwrap();
        assert_eq!(mcp["server"], "cairn_workspace");
        assert_eq!(mcp["tool"], "list_nodes");
        assert_eq!(mcp["status"], "failed");
        assert_eq!(mcp["error"], "denied");

        assert!(step_item("c", &json!({ "step_type": "checkpoint" }), "", false).is_none());
    }

    fn tool(state: &str, name: &str, parameters: &Value) -> Value {
        json!({
            "state": state,
            "step_type": "tool",
            "tool_name": name,
            "tool_info": { "parameters": parameters, "output": "Started." },
        })
    }

    #[test]
    fn deny_rules_take_acp_from_the_qualified_release() {
        let denies =
            json!({ "antigravitySettings": { "permissions": { "deny": ["command(*)"] } } });
        let sandboxed = json!({ "antigravitySettings": { "enableTerminalSandbox": false } });
        let plain = json!({ "antigravitySettings": { "permissions": { "deny": [] } } });

        assert!(!use_acp([1, 5, 14], &plain));
        assert!(use_acp([1, 5, 21], &plain));
        assert!(!use_acp([1, 6, 1], &denies));
        assert!(use_acp([1, 6, 2], &denies));
        assert!(!use_acp([1, 7, 0], &sandboxed));
        assert!(restricted(&sandboxed["antigravitySettings"]));
        assert!(!restricted(&denies["antigravitySettings"]));
    }

    #[test]
    fn subagent_launches_become_subagent_items() {
        let launch = step_item(
            "s",
            &tool(
                "DONE",
                "invoke_subagent",
                &json!({ "Role": " Reviewer ", "Prompt": "Review the diff." }),
            ),
            "",
            false,
        )
        .unwrap();
        assert_eq!(
            launch,
            json!({
                "id": "s",
                "type": "subagent",
                "name": "Reviewer",
                "prompt": "Review the diff.",
                "status": "in_progress",
            })
        );

        let batch = step_item(
            "b",
            &tool(
                "ACTIVE",
                "invoke_subagent",
                &json!({ "Subagents": [
                    { "Role": "Researcher", "Prompt": "Read the docs." },
                    { "Role": "", "Prompt": "Check the tests." },
                ] }),
            ),
            "",
            false,
        )
        .unwrap();
        assert_eq!(batch["name"], "Researcher, Subagent");
        assert_eq!(
            batch["prompt"],
            "Researcher\nRead the docs.\n\nSubagent\nCheck the tests."
        );

        let swarm = step_item(
            "w",
            &tool(
                "DONE",
                "swarm",
                &json!({ "action": "Add", "name": "@fixer", "brief": "Fix lint.", "tasks": ["crate a", " "] }),
            ),
            "",
            false,
        )
        .unwrap();
        assert_eq!(swarm["type"], "subagent");
        assert_eq!(swarm["name"], "@fixer");
        assert_eq!(swarm["prompt"], "Fix lint.\n\ncrate a");

        let mut failed = tool(
            "ERROR",
            "invoke_subagent",
            &json!({ "Role": "Reviewer", "Prompt": "Review." }),
        );
        failed["tool_info"]["error"] = json!({ "message": "quota exhausted" });
        let failed = step_item("f", &failed, "", false).unwrap();
        assert_eq!(failed["status"], "failed");
        assert_eq!(failed["result"], "quota exhausted");

        let stopped = step_item(
            "c",
            &tool(
                "CANCELLED",
                "invoke_subagent",
                &json!({ "Role": "Reviewer", "Prompt": "Review." }),
            ),
            "",
            false,
        )
        .unwrap();
        assert_eq!(stopped["status"], "stopped");

        // Other swarm actions and empty launches stay ordinary tool calls.
        for (name, parameters) in [
            ("swarm", json!({ "action": "list" })),
            ("invoke_subagent", json!({})),
            ("manage_subagents", json!({ "action": "kill_all" })),
        ] {
            let item = step_item("o", &tool("DONE", name, &parameters), "", false).unwrap();
            assert_eq!(item["type"], "mcp_tool_call", "{name}");
        }
    }

    #[test]
    fn native_command_keeps_disk_failure_evidence_beside_present_output() {
        let step = json!({
            "step_type": "tool", "state": "ERROR", "tool_name": "run_command",
            "tool_info": {
                "parameters": {"CommandLine":"touch result"},
                "output": "",
                "error": {"message":"PRIVATE WORKSPACE EDQUOT"},
            }
        });
        let item = step_item("command", &step, "", true).unwrap();
        assert_eq!(item["aggregated_output"], "");
        assert_eq!(item["error"], DISK_ERROR_MESSAGE);
        assert!(crate::run_output::native_disk_failure_hint(
            &json!({"type":"item.completed","item":item}),
        ));
    }

    #[test]
    fn process_trees_include_commands_in_their_own_sessions() {
        // agy 10 runs a shell 20 in its own group, which starts 21 in that group;
        // 30 belongs to another tree.
        let processes = [
            (10, 1, 10),
            (20, 10, 20),
            (21, 20, 20),
            (30, 1, 30),
            (31, 30, 31),
        ];
        assert_eq!(tree_groups(10, &processes), [10, 20]);
        assert_eq!(tree_groups(30, &processes), [30, 31]);
    }

    #[test]
    fn links_planted_in_the_native_state_are_detected() {
        let root = tempfile::TempDir::new().unwrap();
        let state = root.path().join("state");
        let conversations = state.join(CONVERSATIONS);
        assert!(!redirected(&state, &conversations));
        std::fs::create_dir_all(&conversations).unwrap();
        assert!(!redirected(&state, &conversations));
        let database = conversations.join("conversation.db");
        std::fs::write(root.path().join("elsewhere.db"), "").unwrap();
        crate::platform::os::unix::fs::symlink(root.path().join("elsewhere.db"), &database)
            .unwrap();
        assert!(redirected(&state, &database));
        assert!(planted(&conversations));
        std::fs::remove_file(&database).unwrap();
        assert!(!planted(&conversations));
        std::fs::hard_link(root.path().join("elsewhere.db"), &database).unwrap();
        assert!(planted(&conversations), "a hard link is refused");
        std::fs::remove_file(&database).unwrap();
        std::fs::write(&database, "").unwrap();
        assert!(!planted(&conversations));
        std::fs::remove_dir_all(state.join(".gemini")).unwrap();
        std::fs::create_dir_all(state.join(".gemini")).unwrap();
        crate::platform::os::unix::fs::symlink(root.path(), state.join(".gemini/antigravity-cli"))
            .unwrap();
        assert!(redirected(&state, &conversations));
    }

    #[test]
    fn only_an_expired_access_token_is_renewed() {
        let reported = parse_agy_error(
            r#"AGY_ERROR: {"error_code":0,"short_error":"request failed: oauth2: token expired and refresh token is not set"}"#,
        )
        .unwrap();
        assert!(failure::well_formed_acp_diagnostic(&reported));
        assert!(expired_token(Some(&reported), ""));
        assert!(expired_token(
            None,
            "oauth2: token expired and refresh token is not set"
        ));
        assert!(!expired_token(None, "Error 500"));
    }

    #[test]
    fn plan_turns_deny_native_shell_writes_and_urls_beside_the_hook() {
        let plan = json!({ "antigravityModel": "gemini-4-neon-high" });
        let key = json!({ "kind": "gemini" });
        let planned = args(&plan, &key, Mode::Plan).unwrap();
        let settings: Value = serde_json::from_str(&planned[5]).unwrap();
        assert_eq!(settings["modelProvider"], "gemini");
        assert!(
            settings["permissions"]["deny"]
                .as_array()
                .unwrap()
                .contains(&json!("command(*)"))
        );
        assert!(planned.windows(2).any(|w| w == ["--mode", "plan"]));
        let ordinary = args(&plan, &json!({ "kind": "google-cloud" }), Mode::Turn).unwrap();
        let settings: Value = serde_json::from_str(&ordinary[5]).unwrap();
        assert!(settings.get("modelProvider").is_none());
        assert_eq!(settings["permissions"]["deny"], json!([]));
        assert!(!ordinary.iter().any(|a| a == "--mode"));
        let configured = json!({
            "antigravityModel": "gemini-4-neon-high",
            "antigravitySettings": {
                "enableTerminalSandbox": true,
                "permissions": { "deny": ["command(rm)"], "ask": ["write_file(/etc)"] },
            },
        });
        let restricted = args(&configured, &key, Mode::Plan).unwrap();
        let settings: Value = serde_json::from_str(&restricted[5]).unwrap();
        assert_eq!(settings["enableTerminalSandbox"], true);
        let deny = settings["permissions"]["deny"].as_array().unwrap();
        assert!(deny.contains(&json!("command(*)")) && deny.contains(&json!("command(rm)")));
        // An ask rule would not restrict anything: it never reaches the native settings.
        assert!(settings["permissions"].get("ask").is_none());
        assert!(args(&json!({ "antigravityModel": "bad slug" }), &key, Mode::Turn).is_err());
    }
}
