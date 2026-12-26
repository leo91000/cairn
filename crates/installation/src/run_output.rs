use crate::{service::policy, validation::text};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::LazyLock,
    time::{Duration, Instant},
};

pub const ACTIVITY_DETAIL_LIMIT: usize = 16 * 1024;
const NOTICE: &str = "Details shortened: arguments and output were omitted.";

/// Items whose text is what the user reads in the conversation: an answer, or the
/// approach a plan turn proposes for approval. Unlike tool activity, they are never
/// replaced by a preview.
pub fn conversation_item(event: &Value) -> bool {
    matches!(
        event["item"]["type"].as_str(),
        Some("agent_message" | "proposed_plan")
    )
}

pub const NATIVE_DISK_FAILURE_HINT: &[u8] = b"{\"type\":\"runtime.disk_failure_hint\"}\n";
pub const NATIVE_COMMAND_FAILED: &[u8] = b"{\"type\":\"runtime.command_failed\"}\n";

pub(crate) const NATIVE_CAPACITY_EXHAUSTED: &[u8] =
    b"{\"type\":\"runtime.disk_failure_hint\",\"measured\":true}\n";

pub fn failed_command(event: &Value) -> bool {
    let item = &event["item"];
    matches!(
        event["type"].as_str(),
        Some("item.completed" | "item.updated")
    ) && item["type"] == "command_execution"
        && (item["status"] == "failed" || item["exit_code"].as_i64().is_some_and(|code| code != 0))
}

pub fn native_disk_failure_hint(event: &Value) -> bool {
    crate::native::disk_recovery::reported_failure(event)
}

pub use crate::error::NATIVE_ATTEMPT_ENV;

pub(crate) const NATIVE_DISK_FAILURE_CODE: &str = "native_disk_failure";

pub(crate) fn reports_disk_error(output: &str, start: bool, end: bool) -> bool {
    let tokens = ["ENOSPC", "EDQUOT"];
    let word = |byte: &u8| byte.is_ascii_alphanumeric() || *byte == b'_';
    [
        "No space left on device",
        "Disk quota exceeded",
        "[Errno 28]",
        "[Errno 122]",
    ]
    .iter()
    .any(|phrase| {
        let head = phrase.as_bytes()[0];
        output
            .match_indices([
                head.to_ascii_lowercase() as char,
                head.to_ascii_uppercase() as char,
            ])
            .any(|(offset, _)| {
                output
                    .as_bytes()
                    .get(offset..offset + phrase.len())
                    .is_some_and(|bytes| bytes.eq_ignore_ascii_case(phrase.as_bytes()))
            })
    }) || tokens.iter().any(|token| {
        output.match_indices(token).any(|(offset, matched)| {
            let bytes = output.as_bytes();
            let left = if offset == 0 {
                start
            } else {
                !word(&bytes[offset - 1])
            };
            let right = bytes
                .get(offset + matched.len())
                .map_or(end, |byte| !word(byte));
            left && right
        })
    })
}

#[derive(Default)]
struct DiskErrorScan {
    // Keep at most one read and the longest possible overlap between reads.
    sample: Vec<u8>,
    clipped: bool,
    reported: bool,
}

impl DiskErrorScan {
    fn push(&mut self, data: &[u8]) {
        if self.reported {
            return;
        }
        self.sample.extend_from_slice(data);
        self.reported = crate::run_output::reports_disk_error(
            &String::from_utf8_lossy(&self.sample),
            !self.clipped,
            false,
        );
        if self.sample.len() > 32 {
            self.sample.drain(..self.sample.len() - 32);
            self.clipped = true;
        }
    }

    fn reported(&self) -> bool {
        self.reported
            || crate::run_output::reports_disk_error(
                &String::from_utf8_lossy(&self.sample),
                !self.clipped,
                true,
            )
    }
}

/// Keep the latest complete stderr symptom for correlation with a process failure.
#[derive(Default)]
pub(crate) struct DiskErrorObservation {
    scan: DiskErrorScan,
    latest: Option<Instant>,
}

impl DiskErrorObservation {
    pub(crate) fn push(&mut self, data: &[u8]) -> Option<Instant> {
        self.scan.push(data);
        if self.scan.reported {
            let at = Instant::now();
            self.latest = Some(at);
            self.scan = DiskErrorScan::default();
            return Some(at);
        }
        None
    }

    pub(crate) fn latest(&self) -> Option<Instant> {
        self.latest
    }

    pub(crate) fn finish(&mut self) -> Option<Instant> {
        if self.scan.reported() {
            self.latest = Some(Instant::now());
        }
        self.latest
    }
}

pub(crate) fn disk_error_window(at: Instant) -> Instant {
    at.checked_sub(Duration::from_secs(1)).unwrap_or(at)
}

/// Serialize UI activity before it crosses the guest transport. The native
/// session retains full tool results; the manager already stores these previews.
pub fn event_line(event: &Value) -> Vec<u8> {
    let mut bytes = event.to_string().into_bytes();
    let activity = text(event, "type").starts_with("item.")
        && event["item"].is_object()
        && !conversation_item(event);
    if bytes.len() > ACTIVITY_DETAIL_LIMIT {
        if event["type"] == "turn.failed" && event["runtimeDiskFailure"] == true {
            // Preserve the typed failure independently of arbitrary provider error details.
            let message = text(&event["error"], "message");
            let message = if !message.is_empty() && message.len() <= 2_000 {
                message
            } else {
                "The execution process failed with a disk-space or disk-quota error."
            };
            bytes = json!({
                "type": "turn.failed",
                "runtimeDiskFailure": true,
                "error": {
                    "message": message,
                    "requiresFreshInput": event["error"]["requiresFreshInput"] == true,
                },
            })
            .to_string()
            .into_bytes();
        } else if activity {
            bytes = compact_activity_preview(event, None)
                .to_string()
                .into_bytes();
        }
    }
    bytes.push(b'\n');
    bytes
}

/// A controller can fail after writing only part of a guest stdout line.
/// Establish a fresh line so the failure remains independently parseable.
pub fn controller_failure_line(message: &str) -> Vec<u8> {
    let failure = json!({
        "type": "runner.failed",
        "error": { "message": message },
    });
    let mut bytes = vec![b'\n'];
    bytes.extend(event_line(&failure));
    bytes
}

static TOKEN: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"\b(?:ops_[\w.-]{15,}|sk-[\w-]{12,})\b").unwrap());

/// Token formats active plugins declare (`secretPatterns`), masked like the above.
static PLUGIN_TOKENS: LazyLock<std::sync::RwLock<Vec<regex::Regex>>> =
    LazyLock::new(std::sync::RwLock::default);

/// Replaces the token formats of active plugins.
pub fn set_plugin_secret_patterns(patterns: Vec<regex::Regex>) {
    *PLUGIN_TOKENS.write().unwrap() = patterns;
}

static BEARER: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(?i)(Bearer\s+)[\w.~-]+").unwrap());

static CREDENTIAL: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r#"(?i)("?(?:access_token|refresh_token|id_token|OPENAI_API_KEY|CODEX_API_KEY|ANTHROPIC_API_KEY|ANTHROPIC_AUTH_TOKEN|CLAUDE_CODE_OAUTH_TOKEN|accessToken|refreshToken|OP_SERVICE_ACCOUNT_TOKEN)"?\s*[:=]\s*"?)[^"\s,}]+"#).unwrap()
});

// Codex and Claude Code subscription limits. Claude Code reports them as the turn's result.
static EXHAUSTED: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)^(?:you['’]ve hit your (?:usage |session |weekly |(?:individual )?spend )?limit|you have hit your (?:usage )?limit|usage limit (?:has been )?(?:reached|exceeded)|claude ai usage limit reached|(?:5-hour|session|weekly|opus) limit reached)\b").unwrap()
});

#[derive(Default)]
enum TerminalState {
    #[default]
    Text,
    Escape,
    Csi,
    Osc,
    OscEscape,
}

/// Removes CSI, OSC and two-byte escapes without buffering control-sequence bodies.
#[derive(Default)]
pub(crate) struct TerminalStyling {
    state: TerminalState,
}

impl TerminalStyling {
    pub(crate) fn push(&mut self, bytes: &[u8], plain: &mut Vec<u8>) {
        use TerminalState::*;

        for &byte in bytes {
            match self.state {
                Text if byte == 0x1b => self.state = Escape,
                Text => plain.push(byte),
                Escape => match byte {
                    b'[' => self.state = Csi,
                    b']' => self.state = Osc,
                    0x1b => {}
                    b'@'..=b'Z' | b'\\'..=b'_' => self.state = Text,
                    _ => {
                        plain.extend_from_slice(&[0x1b, byte]);
                        self.state = Text;
                    }
                },
                Csi => match byte {
                    b'@'..=b'~' => self.state = Text,
                    0x1b => self.state = Escape,
                    b'\r' | b'\n' => {
                        plain.push(byte);
                        self.state = Text;
                    }
                    _ => {}
                },
                Osc => match byte {
                    0x07 => self.state = Text,
                    0x1b => self.state = OscEscape,
                    _ => {}
                },
                OscEscape => match byte {
                    b'\\' | 0x07 => self.state = Text,
                    0x1b => {}
                    _ => self.state = Osc,
                },
            }
        }
    }
}

/// Removes terminal styling that agent processes write to stderr.
pub fn strip_terminal_styling(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.contains('\x1b') {
        return std::borrow::Cow::Borrowed(text);
    }
    let mut plain = Vec::with_capacity(text.len());
    TerminalStyling::default().push(text.as_bytes(), &mut plain);
    std::borrow::Cow::Owned(String::from_utf8_lossy(&plain).into_owned())
}

pub fn redact(text: &str, secrets: &[String]) -> String {
    let mut text = TOKEN.replace_all(text, "[redacted]").into_owned();
    for pattern in PLUGIN_TOKENS.read().unwrap().iter() {
        text = pattern.replace_all(&text, "[redacted]").into_owned();
    }
    let text = BEARER.replace_all(&text, "${1}[redacted]");
    let mut text = CREDENTIAL.replace_all(&text, "${1}[redacted]").into_owned();
    for secret in secrets {
        if !secret.is_empty() {
            text = text.replace(secret, "[redacted]");
        }
    }
    text
}

/// Keys whose values are credentials, compared case-insensitively.
const CREDENTIAL_KEYS: [&str; 11] = [
    "access_token",
    "refresh_token",
    "id_token",
    "openai_api_key",
    "codex_api_key",
    "op_service_account_token",
    "anthropic_api_key",
    "anthropic_auth_token",
    "claude_code_oauth_token",
    "accesstoken",
    "refreshtoken",
];

pub fn payload(value: &Value, secrets: &[String]) -> Value {
    match value {
        Value::String(s) => redact(s, secrets).into(),
        Value::Array(a) => a.iter().map(|v| payload(v, secrets)).collect(),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(key, value)| {
                    let value = if CREDENTIAL_KEYS.contains(&key.to_lowercase().as_str()) {
                        "[redacted]".into()
                    } else {
                        payload(value, secrets)
                    };
                    (key.clone(), value)
                })
                .collect(),
        ),
        _ => value.clone(),
    }
}

/// Keep an inspectable activity and its outcome without retaining large tool data.
/// Redact complete fields before shortening them, so a cut cannot expose part of a secret.
pub fn compact_activity(event: &Value, secrets: &[String]) -> Value {
    compact_activity_preview(event, Some(secrets))
}

/// Unknown configured secrets prohibit cutting fields: omit oversized values
/// whole, and let the manager redact every complete value that remains.
fn compact_activity_preview(event: &Value, secrets: Option<&[String]>) -> Value {
    let source = &event["item"];
    let mut item = serde_json::Map::new();
    for key in [
        "status",
        "tool",
        "server",
        "cwd",
        "working_directory",
        "query",
        "exit_code",
        "exitCode",
        "duration_ms",
        "durationMs",
        "parent_id",
        "replaces_id",
        "task_id",
        "name",
        "agent_type",
        "background",
        "run_id",
        "parent_task_id",
        "resumed",
        "run_started",
    ] {
        if let Some(value) = source
            .get(key)
            .filter(|value| !value.is_object() && !value.is_array())
        {
            item.insert(key.to_owned(), activity_preview(value, 256, secrets));
        }
    }
    for key in ["id", "type"] {
        if let Some(value) = source.get(key) {
            item.insert(key.to_owned(), payload(value, secrets.unwrap_or_default()));
        }
    }
    if let Some(command) = source.get("command") {
        item.insert("command".into(), activity_preview(command, 1024, secrets));
    }
    if let Some(error) = source.get("error") {
        let error = if error.is_object() {
            json!({ "message": activity_preview(&error["message"], 512, secrets) })
        } else if error.is_array() {
            json!({ "message": NOTICE })
        } else {
            activity_preview(error, 512, secrets)
        };
        item.insert("error".into(), error);
    }
    item.insert("details_truncated".into(), true.into());
    // Thinking snapshots grow cumulatively. Keep their size through either
    // preview boundary so the wait detector can recognize growth without text.
    if source["type"] == "reasoning"
        && let Some(bytes) = if source["details_truncated"] == true {
            source["reasoning_bytes"].as_u64()
        } else {
            source["text"].as_str().map(|text| text.len() as u64)
        }
    {
        item.insert("reasoning_bytes".into(), bytes.into());
    }
    match text(source, "type") {
        "command_execution" => {
            item.insert("aggregated_output".into(), NOTICE.into());
        }
        "file_change" => {
            let changes: Vec<_> = source["changes"]
                .as_array()
                .into_iter()
                .flatten()
                .take(16)
                .map(|change| {
                    json!({
                        "path": activity_preview(&change["path"], 256, secrets),
                        "kind": activity_preview(&change["kind"], 64, secrets),
                        "diff": NOTICE,
                    })
                })
                .collect();
            item.insert("changes".into(), changes.into());
        }
        "mcp_tool_call" | "web_search" => {
            item.insert("arguments".into(), json!({ "notice": NOTICE }));
            item.insert(
                "result".into(),
                json!({
                    "isError": source["result"]["isError"] == true,
                    "content": [{ "type": "text", "text": NOTICE }],
                }),
            );
        }
        "todo_list" => {
            let tasks: Vec<_> = source["items"]
                .as_array()
                .into_iter()
                .flatten()
                .take(16)
                .map(|task| {
                    let mut step = json!({
                        "text": activity_preview(&task["text"], 256, secrets),
                        "completed": task["completed"] == true,
                    });
                    for (key, limit) in [("status", 32), ("active_text", 256)] {
                        if let Some(value) = task.get(key) {
                            step[key] = activity_preview(value, limit, secrets);
                        }
                    }
                    step
                })
                .collect();
            item.insert("items".into(), tasks.into());
            if let Some(explanation) = source.get("explanation") {
                item.insert(
                    "explanation".into(),
                    activity_preview(explanation, 1024, secrets),
                );
            }
        }
        "subagent" => {
            for (key, limit) in [
                ("prompt", 4096),
                ("result", 4096),
                ("activity", 1024),
                ("model", 256),
                ("tokens", 0),
                ("tool_uses", 0),
            ] {
                if let Some(value) = source.get(key) {
                    item.insert(key.into(), activity_preview(value, limit, secrets));
                }
            }
        }
        _ => {
            item.insert("text".into(), NOTICE.into());
        }
    }
    json!({ "type": event["type"], "item": item })
}

fn activity_preview(value: &Value, limit: usize, secrets: Option<&[String]>) -> Value {
    if value.is_object() || value.is_array() {
        return Value::Null;
    }
    let redacted = payload(value, secrets.unwrap_or_default());
    let Some(text) = redacted.as_str() else {
        return redacted;
    };
    if text.len() <= limit {
        return redacted;
    }
    if secrets.is_none() {
        return NOTICE.into();
    }

    format!("{}…", &text[..text.floor_char_boundary(limit)]).into()
}

/// Codex's and Claude Code's report that the account's usage limit was reached.
pub(crate) fn exhausted_message(message: &str) -> bool {
    EXHAUSTED.is_match(message.trim())
}

pub fn exhausted(event: &Value) -> bool {
    quota_message(text(event, "type"), event, "").is_some()
}

/// Old journal entries may store the message only in the event text.
pub(crate) fn quota_message<'a>(kind: &str, data: &'a Value, fallback: &'a str) -> Option<&'a str> {
    if data["willRetry"] == true || data["runtimeDiskFailure"] == true {
        return None;
    }
    let error = match kind {
        "turn.failed" => &data["error"],
        "error" => data,
        _ => return None,
    };
    let message = match text(error, "message") {
        "" => fallback,
        message => message,
    };
    let exhausted = error["code"] == "usage_limit_reached"
        || error["codexErrorInfo"] == "usageLimitExceeded"
        || exhausted_message(message);
    exhausted.then_some(if message.is_empty() {
        "Usage limit reached"
    } else {
        message
    })
}

/// The rule that sets chat turns apart from scheduled work.
pub const INTERACTIVE: &str = "This is an interactive chat. Use cairn_workspace.ask_questions when \
    clarification is useful; native question tools are disabled. Supply a stable UUID requestId for retries. Questions can use single or multiple choice, bounds and recommendations without preselection. Answers distinguish selected options from a free-text comment. The tool returns immediately; durable questions let you continue independent \
    work while the user considers the options; a suggested answer is never user \
    approval. Follow the latest user instructions and do not treat a question \
    as authorization to publish changes. Use cairn_workspace.pending_questions and \
    cairn_workspace.withdraw_question to retire a question that became unnecessary \
    or was answered in ordinary chat. Withdrawal never supplies approval. A later \
    turn, including one resumed by a wait, that ends without a blocked report retires earlier \
    questions: report blocked while you still need an answer.";

pub(crate) const RESUME_PROMPT: &str = "Continue the same task from the saved conversation and current workspace. Execution was interrupted. Resume the original task from its last completed step. Preserve completed work and verify external effects before repeating any action.";

pub fn prompt(run: &Value, _chat: bool) -> String {
    // Set at launch from the plugins granting this run's agent (`agents::with_instructions`).
    let plugins = if run["isolated"] == true {
        text(run, "pluginInstructions")
    } else {
        ""
    };
    let deliverables = if run["isolated"] == true {
        "When the user requests files, screenshots, videos or documents, publish \
            each finished deliverable with cairn_workspace.publish_artifact. Use a stable \
            key for revisions and a shared group for related screenshots. Artifacts are \
            private by default. When the user requests public sharing, set visibility \
            to public or use cairn_workspace.set_artifact_visibility on an existing \
            artifact, and share its returned publicUrl. Never make an artifact public \
            merely because it is a deliverable. Store export files in the current run \
            workspace or /tmp. Wait for successful publication. To show a screenshot, \
            video or HTML preview in this conversation, paste the returned inlineMarkdown \
            (![description](artifact:<id>)) in your reply. Never embed GitHub \
            user-attachments or private URLs. For other files include the returned \
            durable URL in your reply. Call cairn_workspace.report_outcome with blocked before \
            your final response only if you cannot finish your assigned work, including when \
            a required push, CI check or release fails. Do not report blocked for a confirmed \
            deferred wait with cairn_workspace.wait_for. A turn without a \
            blocked report counts as completed. Report completed only to clear an earlier \
            blocked report of this turn. Never include credentials in evidence. Do not \
            present VM-local paths as downloadable links."
    } else {
        ""
    };
    let interaction = INTERACTIVE;
    let projects = crate::project_workspaces::catalog(run)
        .iter()
        .map(|project| project_line(run, project))
        .collect::<Vec<_>>()
        .join("\n");
    let git_history = if projects.is_empty() {
        ""
    } else {
        "Git projects may start with one branch at depth 1. Before reviews, comparisons, \
         rebases or history searches, check git rev-parse --is-shallow-repository and \
         the available refs. In an authorized writable private clone, fetch the actual \
         base explicitly (git fetch origin refs/heads/BASE:refs/remotes/origin/BASE), \
         deepen both sides (git fetch --deepen=64 origin refs/heads/SOURCE refs/heads/BASE) and verify the merge-base with refs/remotes/origin/BASE. \
         For local-only work, SOURCE is the remote branch it started from. \
         For complete ancestry, log, blame, bisect or release history, use git fetch \
         --unshallow origin refs/heads/SOURCE refs/heads/BASE while shallow (omit duplicate refs), fetch other required branches and \
         git fetch origin --tags for tags. Verify completeness before drawing conclusions. \
         Integrate concurrent pushes by fetching and rebasing before retrying without force. \
         Never modify the registered source. If history or an authorized remote is \
         unavailable (including detached delegations), report the limitation.\n\n"
    };
    let skills = skill_index(&run["snapshot"]["skills"]);
    let native = crate::native::policy::native(&run["snapshot"]["agent"]);
    let storage = if native && run["nativeOs"] == "macos" {
        "Use $TMPDIR for temporary files: Cairn deletes it with the execution environment, while /tmp belongs to the whole Mac. \
            Keep SDKs and build caches (including DerivedData and Cargo target directories) in the managed home or workspace. \
            Cairn stops an execution that exceeds its disk budget."
    } else if native && run["nativeOs"] == "windows" {
        "The managed temporary directory (TEMP) is cleared on every execution attempt. Keep SDKs \
            and build caches (including Cargo target directories) in the managed home or workspace. \
            Every conversation on this machine shares one disk budget."
    } else if native {
        "The managed /tmp is cleared on every execution attempt. Keep SDKs and build caches \
            (including Cargo target directories) in the managed home or workspace, never in /tmp. \
            Moving a large directory across filesystems copies it before removing the source \
            and can temporarily exceed the disk budget; managed /tmp and workspace share that budget."
    } else {
        ""
    };
    let access = policy(&run["snapshot"]["agent"]);
    let docker = if run["isolated"] == true
        && access["backend"] == "firecracker"
        && matches!(
            access["sandbox"].as_str(),
            Some("workspace-write" | "read-only")
        ) {
        "This Firecracker sandbox disables sudo and the built-in Docker daemon. Use supported user-space services when available. If validation requires Docker, report the sandbox restriction and preserve the workspace.\n"
    } else {
        ""
    };
    let tooling = if native && run["nativeOs"] == "macos" {
        "Tooling: This execution runs directly on a real Mac with Apple silicon, in the account of its owner and outside any sandbox. \
            Cairn supplies the pinned coding engines, Node.js and GitHub CLI. Xcode, simulators, Homebrew and project SDKs depend on this Mac; check availability before using them. \
            HOME is a managed directory that persists between turns. Keep durable work in it or in the workspace; do not read or change the owner's own home unless the user asks. \
            Linux tools and paths such as apt, systemd and /proc do not exist here, and system commands are the BSD versions. \
            Changes outside HOME and the workspace persist on this Mac and may affect other work. Apps opened with `open`, and simulator devices, outlive this execution: close what you started. \
            Respect the user's scope; this mode does not grant new remote Cairn accounts or resources. Do not expose credentials."
    } else if native && run["nativeOs"] == "windows" {
        "Tooling: This execution uses Native administrator directly on a real Windows computer, \
            without WSL, a container or a desktop session. The owner entrusted this machine to \
            admitted conversations. Cairn supplies the pinned coding engines, Node.js, Git for \
            Windows with Bash, and GitHub CLI. Claude Code, OpenCode and background jobs run shell \
            commands in Git Bash; start powershell.exe for Windows administration. Codex runs them \
            in PowerShell; start Git Bash from the path in $env:CAIRN_NODE_SHELL. Write paths with forward slashes (C:/work/file). Linux \
            packages, sudo and Cairn's managed browser are unavailable. Other tools and project \
            SDKs depend on this machine; check availability before using them, respect the \
            repository's pins and install user tools under HOME when authorized. Where an \
            instruction names /tmp, use the directory in TEMP. System changes persist on this \
            node and may affect other work and the owner's own use of the computer. An \
            administrator can read credentials present on this host and alter or escape its \
            supervisor, cooperative budgets, leases and cancellation. Do not expose credentials."
    } else if native && crate::native::administrator(run) {
        "Tooling: This execution uses Native administrator on the real Linux host as an ordinary user with unrestricted passwordless sudo. The owner entrusted this machine to admitted conversations. Keep the managed HOME/workspace for durable work. System changes persist on this node and may affect other work. Respect the user's scope; this mode does not grant new remote Cairn accounts or resources. Root can read credentials present on this host and alter or escape its supervisor, cooperative budgets, leases and cancellation. Do not expose credentials. Returning to protected does not clean or restore this machine."
    } else if native {
        "Tooling: This execution runs on a native Linux node using its installed GPU driver. \
            Cairn supplies the pinned coding engines, Node.js and GitHub CLI. Other tools and \
            project SDKs depend on this node; check availability before using them. Respect \
            the repository's runtime and package-manager pins. Install user tools under HOME \
            when authorized; system directories and the owner's desktop are unavailable. \
            Do not change drivers, GPU ownership or host services. Files in the managed home \
            and workspace persist between turns; /tmp is temporary. Run GPU jobs with care \
            because this GPU also serves the owner's desktop."
    } else {
        "Tooling: mise manages \
            project runtimes and global tools. Prefer rg and fd for search. Respect \
            mise.toml, .tool-versions, .nvmrc, .node-version, .python-version, \
            .java-version, rust-toolchain.toml, and package.json packageManager pins. \
            For Android use cairn-android setup --accept-licenses followed by the \
            project-required SDK packages (for example platforms;android-36 and \
            build-tools;36.0.0). The JDK is managed by mise; use the project Gradle \
            Wrapper. ANDROID_HOME, ANDROID_USER_HOME and GRADLE_USER_HOME are \
            persistent. Never install SDKs or large caches in /tmp or publish them as \
            deliverables. For real device tests use cairn-android emulator start <API> \
            --accept-licenses, then adb -s emulator-5580 or the project \
            connectedAndroidTest task. Stop it with cairn-android emulator stop when \
            finished. Use --aosp for UI tests that do not require Google Play services; \
            it keeps a separate device from the default Google APIs image. The emulator \
            status reports kvm or software acceleration. Nested Android can take \
            several minutes to boot and consumes run memory. Report actual device \
            evidence; Robolectric and JVM tests are not emulator tests. Use mise exec \
            -- <command> when project environment variables are needed; use uv for \
            Python environments. Do not upgrade project pins unless the task requests \
            it."
    };
    let browser = if run["nativeOs"] != "windows"
        && !crate::chats::planning(run)
        && crate::service::policy(&run["snapshot"]["agent"])["browser"] == true
    {
        crate::browser_profiles::INSTRUCTIONS
    } else {
        ""
    };
    let prompt = format!(
        "{}\n\n{}\n\nAuthorized projects (open only those needed for the task; \
            unopened repositories are not on disk):\n{}\n\n{git_history}{tooling}\n{docker}{storage}\n\nSelected skills (read a skill's SKILL.md before using it; its \
            scripts and references sit beside it):\n{skills}\n\n{plugins}\n{browser}\n\nRun this task to completion within \
            its stated scope. Preserve unrelated files. Do not expose credentials. \
            {interaction}\n{presentation}{deliverables}{requested}\n{waiting}{delegation} All task-authorized effects such as creating \
            PRs or releasing must follow their checks. Use .agents/skills for skills. \
            Summarize actual changes, validation, external links and remaining blockers \
            at the end.",
        text(&run["snapshot"]["agent"], "instructions"),
        text(&run["snapshot"]["task"], "prompt"),
        if projects.is_empty() {
            "No projects assigned; use the task workspace."
        } else {
            &projects
        },
        presentation = if run["isolated"] == true && !crate::chats::planning(run) {
            "Use prose for facts and simple tables for short comparisons. Respect requests for text alone. \
                Embed a published, self-contained HTML file (up to 512 KiB) with its returned inlineMarkdown only \
                for requested prototypes or when changing a value or exploring a visualization \
                materially helps answer the question. Skip controls that merely restate a fact. \
                Give the conclusion, assumptions and sources in Markdown. Keep the page compact, \
                responsive, accessible and in the conversation language. Use the system font, \
                one accent and light/dark themes. Avoid decorative cards, gradients, emoji and \
                duplicate headings. Show useful initial content without scripts. No external \
                requests, sensitive inputs or approvals. Use Cairn questions for decisions.\n"
        } else {
            ""
        },
        requested = if run["isolated"] == true
            && (run["requestedBy"].is_object() || run["snapshot"]["delegation"] == "delegated")
        {
            format!(" {}", crate::outcome::DELEGATED_OUTCOME)
        } else {
            String::new()
        },
        waiting = if run["isolated"] == true {
            crate::waits::INSTRUCTIONS
        } else {
            ""
        },
        delegation = match (
            run["isolated"] == true,
            text(&run["snapshot"], "delegation")
        ) {
            (true, "requester") => format!(" {}", crate::delegation::INSTRUCTIONS),
            (true, "delegated") => {
                let tools =
                    if crate::service::policy(&run["snapshot"]["agent"])["delegation"] == true {
                        crate::delegation::INSTRUCTIONS
                    } else {
                        "You cannot use cairn_workspace.delegate_task to start another Cairn task."
                    };
                format!(" {} {tools}", crate::delegation::DELEGATED_INSTRUCTIONS)
            }
            _ => String::new(),
        },
    );
    prompt
}

fn project_line(run: &Value, project: &Value) -> String {
    let (name, id) = (text(project, "name"), text(project, "id"));
    let path = run["workspaces"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|w| w["projectId"] == project["id"])
        .map_or("", |w| text(w, "path"));
    if !path.is_empty() {
        format!("- {name} ({id}): {path}")
    } else if run["isolated"] == true && crate::chats::planning(run) {
        format!(
            "- {name} ({id}): not loaded; Plan turns cannot import project files into the \
            workspace. Include opening this project in your plan; it becomes available \
            after the user starts implementation."
        )
    } else if run["isolated"] == true {
        format!(
            "- {name} ({id}): not loaded; call cairn_workspace.open_project \
            with this projectId when needed."
        )
    } else {
        format!("- {name}: {}", text(project, "path"))
    }
}

pub(crate) fn prepared_skills(run: &Value, prepared: &Value) -> Value {
    let mut installed = prepared["skills"].clone();
    if run["snapshot"]["skills"].is_array() {
        crate::skills::retain_matching(&mut installed, &run["snapshot"]["skills"]);
    }
    installed
}

pub fn chat_plan(
    run: &Value,
    prepared: &Value,
    directory: &Path,
    mcp: &Value,
    session: Option<&str>,
) -> crate::error::Result<Value> {
    let mut context = run.clone();
    context["snapshot"]["task"]["prompt"] = "".into();
    context["snapshot"]["skills"] = prepared_skills(run, prepared);
    if prepared["isolated"] == true {
        context["isolated"] = true.into();
    }
    let mut roots = vec![
        Path::new(text(prepared, "output"))
            .parent()
            .unwrap()
            .to_string_lossy()
            .into_owned(),
    ];
    if let Some(root) = prepared["projectRoot"].as_str() {
        roots.push(root.to_owned());
    }
    roots.extend(
        prepared["workspaces"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|w| text(w, "path").into()),
    );
    let input_directory = if prepared["isolated"] == true {
        Path::new("/run/cairn-chat").to_owned()
    } else {
        directory.join("chat-input")
    };
    let agent = &run["snapshot"]["agent"];
    let provider = crate::provider::Provider::of_run(run)?;
    let mut plan = json!({
        "provider": provider,
        "execution": run["chatExecution"],
        "environmentExpiredAt": run["environmentExpiredAt"],
        "environmentExpirationCause": run["environmentExpirationCause"],
        "instructions": prompt(&context, true),
        "inputDirectory": input_directory,
        "output": prepared["output"],
        "cwd": prepared["cwd"],
        "model": agent["model"],
        "reasoning": agent["reasoning"],
        "speed": agent["speed"],
        "sandbox": policy(agent)["sandbox"],
        "writableRoots": roots,
    });
    crate::store::merge(&mut plan, &provider.adapter().chat_mcp(mcp));
    crate::coding_agent_configuration::apply(&mut plan, &run["snapshot"]["nativeConfiguration"])?;
    if provider == crate::provider::Provider::Codex {
        disable_manual_codex_skills(&mut plan, &run["snapshot"]["skills"], &prepared["skills"])?;
    }
    // The engine sandbox of a plan turn is read-only whatever the agent's access.
    if crate::chats::planning(run) {
        plan["planning"] = true.into();
        plan["sandbox"] = "read-only".into();
    }
    if run["chatExecution"]["afterPlan"] == true {
        plan["afterPlan"] = true.into();
    }
    if let Some(session) = session {
        plan["sessionId"] = session.into();
    }
    let retry = &run["retry"];
    if let Some(startup) = retry["cause"]["startup"].as_bool() {
        let antigravity = provider == crate::provider::Provider::Antigravity;
        let attempt = retry["attempt"].as_u64();
        let authorized = attempt.is_some()
            && retry["nextAttemptAt"]
                .as_i64()
                .is_some_and(|at| at <= crate::config::now());
        if antigravity && !startup {
            plan["antigravityRetryAttempt"] = attempt.into();
            plan["antigravityRetryAuthorized"] = authorized.into();
        }
    }
    Ok(plan)
}

/// A visible same-name skill can otherwise be injected by Codex when the
/// person mentions a hidden project skill. Cairn resolves the scoped path.
fn disable_manual_codex_skills(
    plan: &mut Value,
    selected: &Value,
    installed: &Value,
) -> crate::error::Result<()> {
    let disabled = [selected, installed]
        .into_iter()
        .filter_map(Value::as_array)
        .flatten()
        .filter(|s| crate::skills::manual_only(s))
        .map(|s| text(s, "name"))
        .collect::<std::collections::BTreeSet<_>>();
    if disabled.is_empty() {
        return Ok(());
    }

    let settings = &mut plan["codexConfig"]["skills"];
    if settings.is_null() {
        *settings = json!({});
    }
    let rules = settings
        .as_object_mut()
        .and_then(|object| {
            object
                .entry("config")
                .or_insert_with(|| json!([]))
                .as_array_mut()
        })
        .ok_or_else(|| crate::error::Error::bad("Invalid Codex skills configuration."))?;
    rules.extend(
        disabled
            .into_iter()
            .map(|value| json!({ "name": value, "enabled": false })),
    );
    Ok(())
}

/// One line per selected skill: name, description and `SKILL.md` path. The
/// agent reads the file itself, so supporting files load only when used.
fn skill_index(skills: &Value) -> String {
    skills
        .as_array()
        .into_iter()
        .flatten()
        .filter(|skill| !crate::skills::manual_only(skill))
        .map(|skill| {
            let description = text(skill, "description")
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            format!(
                "- {}: {description}\n  {}",
                text(skill, "name"),
                text(skill, "path")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Chat runners consume their chat payload instead of RunnerPlan.prompt. Both
/// fresh instructions and the actual turn carry the confirmed mode on resumption.
pub(crate) fn native_chat_privileges(chat: &mut Value, run: &Value, prepared: &Value) {
    let mut context = run.clone();
    context["snapshot"]["skills"] = prepared_skills(run, prepared);
    context["snapshot"]["task"]["prompt"] = "".into();
    let notice = native_privileges(run);
    if chat["reconcileNativeInput"] == true {
        let plan_boundary = if chat["planning"] == true {
            format!("{}\n\n", crate::chats::PLAN_TURN)
        } else {
            String::new()
        };
        chat["nativeHistoryPrompt"] = format!(
            "{notice}\n\n{plan_boundary}Continue the interrupted conversation from its last completed step. Preserve completed work and verify external effects before repeating any action."
        ).into();
    }
    chat["instructions"] = format!("{notice}\n\n{}", prompt(&context, true)).into();
    chat["execution"]["text"] = format!("{notice}\n\n{}", text(&chat["execution"], "text")).into();
}

/// Always delivered on a native attempt, including an engine session resumed after a switch.
pub(crate) fn native_privileges(run: &Value) -> &'static str {
    if run["nativeOs"] == "macos" {
        "Effective node mode: Native administrator on a Mac. You run with the full access of the account that installed Cairn, including its personal files; sudo works without a password only if that account allows it. The owner confirmed this access. Budgets, leases and cancellation are cooperative. Existing remote Cairn authorizations remain unchanged. Stay within the user's instructions."
    } else if run["nativeOs"] == "windows" {
        "Effective node mode: Native administrator. You run as a service account with administrator rights on the real Windows computer. The owner confirmed this access. An administrator can alter the supervisor and local credentials; budgets, leases and cancellation are cooperative. Existing remote Cairn authorizations remain unchanged. Stay within the user's instructions."
    } else if run["nativeMode"]["mode"] == "administrator" {
        "Effective node mode: Native administrator. You run as an ordinary user with unrestricted passwordless sudo on the real host. The owner confirmed this access. Root can alter the supervisor and local credentials; budgets, leases and cancellation are cooperative. Existing remote Cairn authorizations remain unchanged. Stay within the user's instructions."
    } else {
        "Effective node mode: Native protected. Host sudo and personal host paths are unavailable. Use the managed HOME/workspace. Previous administrator changes, if any, persist: this mode change did not clean or restore the machine."
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_restricted_firecracker_runs_warn_about_guest_docker() {
        for (backend, sandbox, expected) in [
            ("firecracker", "workspace-write", true),
            ("firecracker", "read-only", true),
            ("firecracker", "yolo", false),
            ("native", "workspace-write", false),
        ] {
            let run = serde_json::json!({
                "isolated": true,
                "snapshot": {"agent": {"access": {"backend": backend, "sandbox": sandbox}}},
            });
            assert_eq!(
                super::prompt(&run, true).contains("built-in Docker daemon"),
                expected
            );
        }
    }

    #[test]
    fn agents_on_a_mac_receive_its_own_rules() {
        let run = serde_json::json!({
            "isolated": true,
            "nativeOs": "macos",
            "nativeMode": { "mode": "administrator" },
            "snapshot": { "agent": { "access": { "backend": "native", "sandbox": "yolo" } } },
        });
        let mut chat = serde_json::json!({ "execution": { "text": "Build the app." } });
        super::native_chat_privileges(&mut chat, &run, &serde_json::json!({}));
        for text in [&chat["instructions"], &chat["execution"]["text"]] {
            let text = text.as_str().unwrap();
            assert!(text.contains("Native administrator on a Mac"));
            assert!(!text.contains("unrestricted passwordless sudo"));
        }
        let instructions = chat["instructions"].as_str().unwrap();
        assert!(instructions.contains("Use $TMPDIR for temporary files"));
        assert!(!instructions.contains("real Linux host"));
    }

    #[test]
    fn provider_disk_diagnostics_can_span_read_boundaries() {
        let mut scan = super::DiskErrorScan::default();
        scan.push(b"prefix: ENO");
        scan.push(b"SPC");
        assert!(scan.reported());
        scan.push(b"_PENDING");
        assert!(!scan.reported());
        scan.push(b"\nDisk quota");
        scan.push(b" exceeded");
        assert!(scan.reported());
    }

    #[test]
    fn history_guidance_covers_unopened_projects_on_both_backends() {
        for backend in ["native", "firecracker"] {
            let run = json!({
                "isolated": true,
                "snapshot": {
                    "agent": { "access": { "backend": backend } },
                    "availableProjects": [{ "id": "p", "name": "Project" }],
                },
            });
            let instructions = super::prompt(&run, true);
            for command in [
                "--is-shallow-repository",
                "--deepen=64 origin refs/heads/SOURCE refs/heads/BASE",
                "--unshallow",
                "--tags",
                "merge-base",
            ] {
                assert!(instructions.contains(command), "{backend} {command}");
            }
        }
    }

    #[test]
    fn delegated_tasks_always_allow_native_subagents_and_follow_the_cairn_grant() {
        let run = serde_json::json!({
            "isolated": true,
            "snapshot": { "delegation": "delegated" },
        });
        let prompt = super::prompt(&run, true);

        assert!(prompt.contains("You cannot use cairn_workspace.delegate_task"));
        assert!(prompt.contains("You may use your coding agent's native subagents"));

        let mut authorized = run;
        authorized["snapshot"]["agent"] = serde_json::json!({ "access": { "delegation": true } });
        let prompt = super::prompt(&authorized, true);
        assert!(prompt.contains("This agent may delegate"));
        assert!(!prompt.contains("You cannot use cairn_workspace.delegate_task"));
        assert!(prompt.contains("You may use your coding agent's native subagents"));
    }

    #[test]
    fn native_chat_turns_and_resumed_instructions_use_the_confirmed_mode() {
        for provider in ["codex", "claude", "opencode"] {
            let mut run = serde_json::json!({
                "id": "chat", "isolated": true,
                "nativeMode": { "mode": "administrator" },
                "snapshot": { "agent": { "provider": provider, "access": { "backend": "native" } }, "task": {} },
            });
            for mode in ["protected", "administrator"] {
                run["nativeMode"]["mode"] = mode.into();
                let mut chat = serde_json::json!({ "instructions": "stale mode instructions", "execution": { "text": "continue the task", "recovery": true } });
                chat["reconcileNativeInput"] = true.into();
                super::native_chat_privileges(
                    &mut chat,
                    &run,
                    &serde_json::json!({
                        "skills": [{
                            "name": "review",
                            "path": "/home/node/.agents/skills/0/skills/review/SKILL.md",
                        }],
                    }),
                );
                assert!(
                    chat["instructions"]
                        .as_str()
                        .unwrap()
                        .contains("/home/node/.agents/skills/0/skills/review/SKILL.md")
                );
                let expected = if mode == "administrator" {
                    "Effective node mode: Native administrator."
                } else {
                    "Effective node mode: Native protected."
                };
                assert!(chat["instructions"].as_str().unwrap().starts_with(expected));
                let prompt = chat["nativeHistoryPrompt"].as_str().unwrap();
                assert!(prompt.starts_with(expected));
                assert!(!prompt.contains("continue the task"));
                assert!(
                    chat["execution"]["text"]
                        .as_str()
                        .unwrap()
                        .starts_with(expected)
                );
                assert!(
                    chat["execution"]["text"]
                        .as_str()
                        .unwrap()
                        .ends_with("continue the task")
                );
                assert!(
                    !chat["instructions"]
                        .as_str()
                        .unwrap()
                        .contains("stale mode instructions")
                );
                assert_eq!(chat["execution"]["recovery"], true);
                if mode == "administrator" {
                    assert!(
                        !chat["instructions"]
                            .as_str()
                            .unwrap()
                            .contains("system directories and the owner's desktop are unavailable")
                    );
                }
            }
        }
    }

    use super::*;

    #[test]
    fn transport_preserves_large_messages_control_events_and_small_activity() {
        let text = "Long message é\n".repeat(3000);
        for event in [
            json!({ "type": "item.completed", "item": { "id": "message", "type": "agent_message", "text": text } }),
            json!({ "type": "chat.question", "question": { "title": text } }),
            json!({ "type": "turn.failed", "error": { "message": text } }),
            json!({ "type": "item.completed", "item": { "id": "tool", "type": "mcp_tool_call", "result": { "isError": true } } }),
        ] {
            let line = event_line(&event);
            assert_eq!(line.last(), Some(&b'\n'));
            assert_eq!(serde_json::from_slice::<Value>(&line).unwrap(), event);
        }
    }

    #[test]
    fn terminal_styling_is_removed_from_diagnostics() {
        let styled = "\x1b[2m2026-10-22T12:08:49Z\x1b[0m \x1b[32m INFO\x1b[0m \x1b[1magent_attempt\x1b[0m\x1b[1m{\x1b[0m\x1b[3mrun_id\x1b[0m\x1b[2m=\x1b[0m\"run\"\x1b[1m}\x1b[0m: \x1b]8;;https://example.com\x07link\x1b]8;;\x07 done\x1bM";
        assert_eq!(
            strip_terminal_styling(styled),
            "2026-10-22T12:08:49Z  INFO agent_attempt{run_id=\"run\"}: link done"
        );
        assert_eq!(
            strip_terminal_styling("Reconnecting... 2/5 [é]"),
            "Reconnecting... 2/5 [é]"
        );
    }

    #[test]
    fn selected_skills_list_paths_instead_of_contents() {
        let skills = json!([
            { "name": "review", "description": "Review a\n  change.", "path": "/home/node/.agents/skills/0/review/SKILL.md", "content": "body" },
        ]);
        assert_eq!(
            skill_index(&skills),
            "- review: Review a change.\n  /home/node/.agents/skills/0/review/SKILL.md"
        );
    }

    #[test]
    fn shared_codex_hides_both_frozen_and_new_manual_skills() {
        let manual = |name: &str| {
            json!({
                "name": name,
                "content": format!("---\nname: {name}\ndescription: Publish\ndisable-model-invocation: true\n---\n"),
            })
        };
        let run = json!({
            "snapshot": {
                "task": {},
                "agent": { "provider": "codex" },
                "skills": [manual("new"), { "name": "review", "description": "Review changes", "path": "/review/SKILL.md" }],
            },
        });
        let prepared = json!({
            "isolated": false,
            "output": "/run/output/result.md",
            "skills": [
                manual("old"),
                { "name": "review", "description": "Review changes", "path": "/review/SKILL.md" },
            ],
        });
        let plan = chat_plan(
            &run,
            &prepared,
            Path::new("/run"),
            &json!({}),
            Some("session"),
        )
        .unwrap();
        assert_eq!(
            plan["codexConfig"]["skills"]["config"],
            json!([
                { "name": "new", "enabled": false },
                { "name": "old", "enabled": false },
            ])
        );
        assert!(!text(&plan, "instructions").contains("Publish"));
        assert!(text(&plan, "instructions").contains("/review/SKILL.md"));
    }

    #[test]
    fn conversation_protocol_preserves_instructions_and_the_saved_turn() {
        let guest = "/home/node/.agents/skills/0/review/SKILL.md";
        let host = "/installation/skills/review/SKILL.md";
        for provider in ["codex", "claude", "opencode"] {
            let run = json!({
                "id": "run", "isolated": true,
                "chatExecution": { "messageId": "message", "text": "Hello" },
                "pluginInstructions": "Mail: never print credentials.",
                "snapshot": {
                    "agent": { "provider": provider, "instructions": "Agent rules." },
                    "task": { "prompt": "Check the deployment." },
                    "skills": [{ "name": "review", "description": "Review a change.", "path": host }],
                },
            });
            let prepared = json!({
                "isolated": true,
                "output": "/run/output/result.md",
                "skills": [{ "name": "review", "description": "Review a change.", "path": guest }],
            });
            let plan = chat_plan(&run, &prepared, Path::new("/tmp"), &json!({}), None).unwrap();
            let instructions = text(&plan, "instructions");
            for expected in [
                "Agent rules.",
                "Mail: never print credentials.",
                guest,
                "This is an interactive chat",
            ] {
                assert!(instructions.contains(expected), "{provider}: {expected}");
            }
            assert!(!instructions.contains(host));
            assert_eq!(plan["execution"]["text"], "Hello");
        }
    }

    #[test]
    fn retained_instructions_only_name_selected_installed_revisions() {
        let run = json!({
            "snapshot": {
                "task": {},
                "agent": { "provider": "codex" },
                "skills": [
                    { "name": "review", "bundle": "pinned" },
                    { "name": "changed", "bundle": "new" },
                    { "name": "added", "bundle": "new" },
                ],
            },
        });
        let prepared = json!({
            "skills": [
                { "name": "removed", "bundle": "old", "path": "/removed" },
                { "name": "changed", "bundle": "old", "path": "/changed" },
                { "name": "review", "bundle": "pinned", "path": "/installed/review" },
            ],
        });
        let mut selected = run["snapshot"]["skills"].clone();
        crate::skills::retain_matching(&mut selected, &prepared["skills"]);
        assert_eq!(selected, json!([{ "name": "review", "bundle": "pinned" }]));
        let mut chat = json!({ "execution": { "text": "continue" } });
        native_chat_privileges(&mut chat, &run, &prepared);
        let instructions = text(&chat, "instructions");
        assert!(instructions.contains("/installed/review"));
        assert!(!instructions.contains("/removed"));
        assert!(!instructions.contains("/changed"));
    }

    #[test]
    fn windows_conversations_describe_windows_only() {
        let run = json!({
            "isolated": true,
            "nativeOs": "windows",
            "nativeMode": { "mode": "administrator" },
            "snapshot": {
                "agent": { "access": { "backend": "native", "browser": true } },
                "task": { "prompt": "Check." },
            },
        });
        let mut chat = json!({ "execution": { "text": "Check." } });
        native_chat_privileges(&mut chat, &run, &json!({}));

        let instructions = text(&chat, "instructions");
        assert!(instructions.contains("real Windows computer"));
        assert!(instructions.contains("Git Bash"));
        assert!(!instructions.contains("real Linux host"));
        assert!(!instructions.contains(crate::browser_profiles::INSTRUCTIONS));
    }

    #[test]
    fn native_conversations_preserve_the_interactive_frame() {
        for provider in ["codex", "claude", "opencode"] {
            let run = json!({
                "id": "run",
                "isolated": true,
                "chatExecution": { "messageId": "message", "text": "Check the deployment." },
                "pluginInstructions": "Mail: never print credentials.",
                "snapshot": {
                    "agent": { "provider": provider, "access": { "backend": "native" } },
                    "task": { "prompt": "Check the deployment." },
                },
            });
            let mut chat = json!({
                "execution": { "text": "Task brief:\nCheck the deployment." },
            });
            native_chat_privileges(&mut chat, &run, &json!({}));
            let instructions = text(&chat, "instructions");
            assert!(instructions.contains("Mail: never print credentials."));
            assert!(
                instructions.contains("This is an interactive chat"),
                "{provider}"
            );
            assert!(!instructions.contains("Check the deployment."));
            let execution = text(&chat["execution"], "text");
            assert!(execution.contains("Effective node mode: Native protected."));
            assert!(execution.ends_with("Task brief:\nCheck the deployment."));
        }
    }

    #[test]
    fn subscription_limits_of_both_coding_agents_are_exhaustion() {
        for message in [
            "You've hit your usage limit. Upgrade or try again later.",
            "You've hit your individual spend limit · run /usage-credits to ask your admin for a higher limit · your weekly limit resets 3pm (UTC)",
            "You’ve hit your individual spend limit",
            "You've hit your spend limit",
            "Usage limit reached for this plan",
            "Claude AI usage limit reached|1790000000",
            "You've hit your limit · resets 3pm (Europe/Paris)",
            "5-hour limit reached ∙ resets 5pm",
        ] {
            assert!(
                exhausted(&json!({"type":"turn.failed","error":{"message":message}})),
                "{message}"
            );
        }
        assert!(exhausted(
            &json!({"type":"error","code":"usage_limit_reached"})
        ));
        assert!(!exhausted(&json!({
            "type": "error",
            "code": "usage_limit_reached",
            "message": "Usage limit reached",
            "willRetry": true,
        })));
        for message in ["Rate limit exceeded, retrying", "The usage limit docs say"] {
            assert!(
                !exhausted(&json!({"type":"turn.failed","error":{"message":message}})),
                "{message}"
            );
        }
    }
}
