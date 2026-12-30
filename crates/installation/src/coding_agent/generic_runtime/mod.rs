//! ACP v1 sessions for catalog instances. The manager selects an immutable
//! profile and its account. The guest verifies it before starting a process.
//! No process, permission or credential is shared with another execution.
use super::{
    acp::{Client, Message},
    antigravity_runtime, catalog,
};
use crate::{
    accounts::broker,
    config::Config,
    error::{Error, Result},
    process::{Environment, command},
    rpc::jsonrpc::{self, ErrorObject},
    validation::text,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::AsyncWrite,
    process::{Child, ChildStdin},
    sync::mpsc,
};
use tokio_util::sync::CancellationToken;

pub async fn run(
    config: &Config,
    plan: Value,
    events: mpsc::Sender<Value>,
    stop: CancellationToken,
) -> Result<()> {
    validate_turn(&plan)?;
    let home =
        std::env::var_os("CAIRN_ACP_HOME").map_or_else(|| config.home.join(".acp"), PathBuf::from);
    antigravity_runtime::run_with_catalog(config, plan, events, stop, Some(&home)).await
}

fn validate_turn(plan: &Value) -> Result<()> {
    if plan["provider"] != "acp"
        || plan["backend"] != "firecracker"
        || plan["sandbox"] != "yolo"
        || plan["planning"] == true
        || super::compacting(plan)
        || plan["antigravityRetryAuthorized"] == true
        || plan["antigravityRetryAttempt"].is_number()
        || !text(plan, "speed").is_empty()
        || !text(plan, "reasoning").is_empty()
    {
        return Err(Error::bad(
            "ACP requires an ordinary YOLO turn in a microVM without speed or reasoning overrides.",
        ));
    }
    if !plan["acpMcp"].is_array() {
        return Err(Error::bad("Missing ACP tool authorization."));
    }
    Ok(())
}

fn environment(
    guest: &Path,
    home: &Path,
    inherited: impl Iterator<Item = (String, String)>,
) -> Environment {
    // Use a positive list instead of guessing every possible vendor's auth
    // variables. The private HOME also separates Gemini CLI from agy.
    let inherited: Environment = inherited
        .filter(|(key, _)| {
            matches!(
                key.as_str(),
                "PATH"
                    | "LANG"
                    | "LC_ALL"
                    | "TERM"
                    | "TZ"
                    | "TMPDIR"
                    | "SSL_CERT_FILE"
                    | "CAIRN_MCP_RUN_TOKEN"
                    | "CAIRN_MCP_ORIGIN"
                    | "CAIRN_BUILD_GUARD"
                    | "CAIRN_TOOLKIT_DIR"
                    | "PNPM_HOME"
                    | "JAVA_HOME"
                    | "CAIRN_BUILD_CACHE"
                    | "CARGO_BUILD_JOBS"
                    | "GIT_AUTHOR_NAME"
                    | "GIT_AUTHOR_EMAIL"
                    | "GIT_COMMITTER_NAME"
                    | "GIT_COMMITTER_EMAIL"
                    | "GIT_ASKPASS"
            )
        })
        .collect();
    // The guest has already placed its selected build launcher first on PATH.
    // Take the managed homes from the toolkit without prepending the shims again.
    let mut env = crate::toolkit::toolchain_environment(guest, Environment::new());
    env.extend(inherited);
    for (name, path) in [
        ("HOME", home.to_owned()),
        ("GH_CONFIG_DIR", guest.join(".config/gh")),
        ("GIT_CONFIG_GLOBAL", guest.join(".gitconfig")),
    ] {
        env.insert(name.into(), path.to_string_lossy().into_owned());
    }

    env
}

#[cfg(unix)]
async fn link_guest_git(guest: &Path, home: &Path) -> Result<()> {
    // Git's scoped helper expands ~/.config/cairn relative to the engine HOME.
    // Follow the current guest grant, including revocation, without copying it.
    let directory = home.join(".config");
    if directory.is_symlink() {
        return Err(Error::conflict("Invalid ACP configuration directory."));
    }
    crate::skills::private_dir(&directory).await?;
    let link = directory.join("cairn");
    let target = guest.join(".config/cairn");
    match tokio::fs::symlink(&target, &link).await {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if tokio::fs::read_link(link).await? != target {
                return Err(Error::conflict("Invalid ACP Git configuration path."));
            }
        }
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

pub(super) struct Started {
    // Includes the temporary program directory for the lifetime of the process.
    pub launch: catalog::Launch,
    pub secrets: Vec<String>,
}

// Gemini ignores ACP MCP servers in an untrusted folder. Trust exactly the
// active guest directory and never opt into repository-defined startup code,
// hooks, environment variables or extra MCP servers as a side effect.
async fn prepare_gemini(home: &Path, cwd: &Path) -> Result<()> {
    if cwd.parent().is_none()
        || tokio::fs::canonicalize(cwd).await? != cwd
        || home.join(".gemini").is_symlink()
    {
        return Err(Error::conflict(
            "Gemini CLI requires a private home and a canonical workspace.",
        ));
    }
    for ancestor in cwd.ancestors() {
        for name in [".gemini", ".env"] {
            match tokio::fs::symlink_metadata(ancestor.join(name)).await {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                _ => {
                    return Err(Error::conflict(
                        "Gemini CLI cannot trust this workspace with .gemini or .env overrides in it or a parent directory.",
                    ));
                }
            }
        }
    }
    let directory = home.join(".gemini");
    crate::skills::private_dir(&directory).await?;
    let folders = json!({ (cwd.to_string_lossy()): "TRUST_FOLDER" });
    crate::skills::atomic_write(
        &directory.join("trustedFolders.json"),
        &serde_json::to_vec(&folders)?,
    )
    .await
}

// Vibe caches tools by endpoint even when MCP credentials have rotated.
// Refresh only its MCP discovery cache, leaving native session logs intact.
async fn refresh_vibe_tools(home: &Path) -> Result<()> {
    let vibe = home.join(".vibe");
    let logs = vibe.join("logs");
    if vibe.is_symlink() || logs.is_symlink() {
        return Err(Error::conflict(
            "Vibe logs must be in the private ACP home.",
        ));
    }
    match tokio::fs::remove_dir_all(logs.join("mcp-descriptors")).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(_) => Err(Error::conflict(
            "Failed to refresh Vibe's authorized tools.",
        )),
    }
}

pub(super) async fn launch(config: &Config, home: &Path, plan: &Value) -> Result<(Child, Started)> {
    let credentials = broker::request(
        &broker::socket(home),
        &broker::Request::default(),
        Duration::from_secs(40),
    )
    .await?;
    let mut launch = catalog::prepare_launch(plan, home, &credentials).await?;
    let cwd = Path::new(text(plan, "cwd"));
    #[cfg(unix)]
    link_guest_git(&config.home, home).await?;
    let mut env = environment(&config.home, home, std::env::vars());
    env.extend(launch.env.drain());
    match launch.profile.as_str() {
        "gemini" => {
            prepare_gemini(home, cwd).await?;
            env.insert("GEMINI_TELEMETRY_ENABLED".into(), "false".into());
        }
        "vibe" => {
            refresh_vibe_tools(home).await?;
            env.insert("VIBE_ENABLE_TELEMETRY".into(), "false".into());
        }
        "kiro" => {
            let directory = home.join(".kiro/settings");
            if home.join(".kiro").is_symlink() || directory.is_symlink() {
                return Err(Error::conflict(
                    "Kiro settings must be in the private ACP home.",
                ));
            }
            crate::skills::private_dir(&directory).await?;
            let settings = json!({
                "telemetry.enabled": false,
                "codeWhisperer.shareCodeWhispererContentWithAWS": false,
            });
            crate::skills::atomic_write(
                &directory.join("cli.json"),
                &serde_json::to_vec(&settings)?,
            )
            .await?;
        }
        _ => {}
    }
    crate::performance::startup::phase("engine_start");
    let mut command = command(&launch.program, &launch.args, &env, Some(cwd));
    // Native errors may carry credentials and cannot establish a trusted
    // provider failure. ACP error codes are handled on the control channel.
    command.stdin(Stdio::piped()).stderr(Stdio::null());
    crate::platform::process::group(&mut command);
    let child = command.spawn().map_err(|error| match error.kind() {
        std::io::ErrorKind::NotFound => Error::unavailable(
            "The prepared ACP executable or its interpreter is missing on this node.",
        ),
        std::io::ErrorKind::PermissionDenied => {
            Error::unavailable("This node denied execution of the prepared ACP program.")
        }
        _ => Error::unavailable("Unable to start the prepared ACP program."),
    })?;
    crate::platform::process::own(&child)?;
    let mut secrets = vec![text(&credentials, "key").to_owned()];
    if let Some(token) = env.get("CAIRN_MCP_RUN_TOKEN") {
        secrets.push(token.clone());
    }
    for server in plan["acpMcp"].as_array().into_iter().flatten() {
        for variable in server["env"].as_array().into_iter().flatten() {
            // Match MCP's short-value rule for ordinary flags such as DEBUG=1.
            // Always protect explicitly named credentials, even when short.
            let value = text(variable, "value");
            let name = text(variable, "name").to_ascii_uppercase();
            let credential = name.split('_').any(|part| {
                matches!(
                    part,
                    "KEY" | "TOKEN" | "PASSWORD" | "PASS" | "SECRET" | "AUTH" | "CREDENTIAL"
                )
            });
            if value.len() > 3 || credential {
                secrets.push(value.to_owned());
            }
        }
        for header in server["headers"].as_array().into_iter().flatten() {
            let value = text(header, "value");
            secrets.push(value.strip_prefix("Bearer ").unwrap_or(value).to_owned());
        }
    }
    secrets.retain(|secret| !secret.is_empty());
    secrets.sort_unstable_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    secrets.dedup();
    Ok((child, Started { launch, secrets }))
}

pub(super) fn secret_prefix(output: &str, secrets: &[String]) -> Option<usize> {
    secrets
        .iter()
        .filter_map(|secret| {
            let start = output.ceil_char_boundary(output.len().saturating_sub(secret.len()));
            output[start..].char_indices().find_map(|(offset, _)| {
                let position = start + offset;
                secret.starts_with(&output[position..]).then_some(position)
            })
        })
        .min()
}

/// ACP text arrives as deltas. Only publish cumulative text after removing
/// complete credentials and holding back any unfinished credential prefix.
/// The next snapshot either confirms the secret or releases the ordinary text.
pub(super) fn redact(content: &str, secrets: &[String], preview: bool) -> String {
    let mut output = content.to_owned();
    for secret in secrets {
        if output.contains(secret) {
            output = output.replace(secret, "[redacted]");
        }
    }
    if preview && let Some(boundary) = secret_prefix(&output, secrets) {
        output.truncate(boundary);
    }
    crate::run_output::redact(&output, &[])
}

pub(super) fn session_id(value: &str) -> Result<&str> {
    if value.is_empty()
        || value.len() > 256
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
        || matches!(value, "." | "..")
    {
        return Err(Error::bad_gateway(
            "The ACP agent returned an invalid session ID.",
        ));
    }
    Ok(value)
}

pub(super) fn auth_error() -> Error {
    Error::coded(
        409,
        "acp_auth",
        "ACP authentication failed. Check this instance's API key in Connections.",
    )
}

pub(super) async fn open(
    child: &mut Child,
    plan: &Value,
    started: &Started,
    previous: &str,
) -> Result<(Client<ChildStdin>, String)> {
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| Error::bad_gateway("Missing ACP input pipe."))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::bad_gateway("Missing ACP output pipe."))?;
    let mut client = Client::new(stdin, stdout, |method, _| async move {
        // No filesystem or terminal service is exposed by this client.
        // During setup and cancellation even native approvals are refused.
        if method == "session/request_permission" {
            return Ok(cancelled_permission());
        }
        Err(ErrorObject {
            code: jsonrpc::METHOD_NOT_FOUND,
            message: "Method not supported by this client.".into(),
            data: None,
        })
    });
    let settings = &started.launch;
    let id = configure(
        &mut client,
        plan,
        &settings.profile,
        &settings.model,
        &settings.models,
        previous,
    )
    .await?;
    // Session identities are persisted verbatim so they must be safe before
    // thread.started. Redacting an ID would break exact session recovery.
    if started.secrets.iter().any(|secret| id.contains(secret)) {
        return Err(Error::bad_gateway("Invalid ACP session identity."));
    }
    Ok((client, id))
}

async fn configure<W: AsyncWrite + Unpin>(
    client: &mut Client<W>,
    plan: &Value,
    profile: &str,
    model: &str,
    models: &[String],
    previous: &str,
) -> Result<String> {
    let initialized = client.initialize(&json!({})).await?;
    let capabilities = &initialized["agentCapabilities"];
    if capabilities["loadSession"] != true
        && !capabilities["sessionCapabilities"]["resume"].is_object()
    {
        return Err(Error::conflict(
            "The ACP agent does not offer session recovery.",
        ));
    }
    let servers = &plan["acpMcp"];
    if servers
        .as_array()
        .into_iter()
        .flatten()
        .any(|server| server["type"] == "http")
        && capabilities["mcpCapabilities"]["http"] != true
    {
        return Err(Error::conflict(
            "The ACP agent does not support the authorized HTTP MCP servers.",
        ));
    }
    // Vibe, Kiro and local profiles receive the selected key in their environment.
    // Calling authenticate on those profiles can initiate interactive sign-in.
    if profile == "gemini" {
        if !initialized["authMethods"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|method| method["id"] == "gemini-api-key")
        {
            return Err(Error::conflict(
                "This Gemini CLI does not offer API key authentication.",
            ));
        }
        client
            .call("authenticate", json!({ "methodId": "gemini-api-key" }))
            .await
            .map_err(|_| auth_error())?;
    }

    crate::performance::startup::phase("session_open");
    let saved = (!previous.is_empty()).then_some(previous);
    let session = client
        .open(Path::new(text(plan, "cwd")), saved, servers.clone(), |_| {})
        .await
        .map_err(|error| match error.code.as_deref() {
            Some("acp_-32000") => auth_error(),
            _ if saved.is_some() => Error::conflict(
                "The ACP agent could not reopen this session. Its identity and working files were preserved.",
            ),
            _ => error,
        })?;
    let id = session_id(text(&session, "sessionId"))?;
    // Only a single-model profile can defer to an opaque engine default.
    // In a list, "default" is a selectable native ID just like any other.
    if model != "default" || models.len() != 1 {
        select_model(client, &session, id, model, models).await?;
    }
    Ok(id.into())
}

fn model_option(session: &Value) -> Option<&Value> {
    session["configOptions"]
        .as_array()?
        .iter()
        .find(|option| option["category"] == "model" || option["id"] == "model")
}

fn effective_model(report: &Value) -> Option<&str> {
    model_option(report)
        .and_then(|option| option["currentValue"].as_str())
        .or_else(|| report["models"]["currentModelId"].as_str())
        .or_else(|| report["currentModelId"].as_str())
        .or_else(|| report["modelId"].as_str())
}

pub(super) struct ModelGuard {
    expected: String,
    approved: Vec<String>,
    gemini: bool,
    visible_answer: bool,
    final_usage: bool,
}

impl ModelGuard {
    pub(super) fn new(launch: &catalog::Launch) -> Self {
        Self {
            expected: launch.model.clone(),
            approved: launch.models.clone(),
            gemini: launch.profile == "gemini",
            visible_answer: false,
            final_usage: false,
        }
    }

    pub(super) fn begin_stream(&mut self) {
        self.visible_answer = false;
        self.final_usage = false;
    }

    pub(super) fn observe(&mut self, update: &Value) -> Result<()> {
        match text(update, "sessionUpdate") {
            "usage_update" => {
                self.final_usage = update["used"].as_u64().is_some_and(|used| used > 0);
            }
            "agent_message_chunk" => {
                self.final_usage = false;
                let content = &update["content"];
                self.visible_answer |=
                    content["type"] == "text" && !text(content, "text").trim().is_empty();
            }
            "agent_thought_chunk" | "tool_call" | "tool_call_update" => self.begin_stream(),
            "current_model_update" | "config_option_update" => self.check(update)?,
            _ => {}
        }
        Ok(())
    }

    pub(super) fn check(&self, report: &Value) -> Result<()> {
        // Gemini CLI 0.74.1 can emit usage_update and end_turn even when a
        // blocked stream has only input tokens. Totals can include earlier
        // tool rounds, so require visible text in the final stream as well.
        if self.gemini
            && report["stopReason"] == "end_turn"
            && (!self.visible_answer
                || !self.final_usage
                || report["usage"]["outputTokens"].as_u64().unwrap_or_default() == 0
                || report["usage"]["totalTokens"].as_u64().unwrap_or_default() == 0
                || report["_meta"]["quota"]["model_usage"]
                    .as_array()
                    .is_none_or(Vec::is_empty))
        {
            return Err(Error::bad_gateway("Gemini did not confirm the response."));
        }
        // A single implicit default permits the engine to name its actual
        // model. Gemini's auto router can also use more than one model.
        if (self.expected == "default" && self.approved.len() == 1)
            || (self.gemini && self.expected == "auto")
        {
            return Ok(());
        }
        let usage = report["_meta"]["quota"]["model_usage"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|_| self.gemini)
            .filter_map(|entry| entry["model"].as_str());
        if let Some(actual) = effective_model(report)
            .into_iter()
            .chain(usage)
            .find(|reported| *reported != self.expected)
        {
            let current = approved_label(actual, &self.approved);
            return Err(Error::coded(
                409,
                "acp_model_changed",
                format!(
                    "The ACP agent reported a different model after submission.{current} Verify completed work before sending a new message."
                ),
            ));
        }
        Ok(())
    }
}

/// Native response strings can contain credentials. Only display identifiers
/// approved in the pinned profile.
fn approved_label(effective: &str, models: &[String]) -> String {
    models
        .iter()
        .find(|approved| *approved == effective)
        .map_or_else(String::new, |model| {
            format!(" Last reported model: {model}.")
        })
}

fn model_refusal(session: &Value, models: &[String]) -> Error {
    let current = approved_label(effective_model(session).unwrap_or_default(), models);
    Error::conflict(format!(
        "The ACP agent did not confirm the requested model. No prompt was sent.{current}"
    ))
}

pub(super) async fn select_model<W: AsyncWrite + Unpin>(
    client: &mut Client<W>,
    session: &Value,
    id: &str,
    model: &str,
    models: &[String],
) -> Result<()> {
    let refused = || model_refusal(session, models);
    if let Some(option) = model_option(session) {
        if option["currentValue"] == model {
            return Ok(());
        }
        let config_id = option["id"]
            .as_str()
            .filter(|s| !s.is_empty())
            .ok_or_else(refused)?;
        let offered = option["options"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|entry| {
                entry["value"] == model
                    || entry["options"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|nested| nested["value"] == model)
            });
        if !offered {
            return Err(refused());
        }
        let response = client
            .call(
                "session/set_config_option",
                json!({ "sessionId": id, "configId": config_id, "value": model }),
            )
            .await
            .map_err(|_| refused())?;
        if model_option(&response)
            .is_none_or(|current| current["id"] != config_id || current["currentValue"] != model)
        {
            return Err(model_refusal(&response, models));
        }
    } else if effective_model(session) != Some(model) {
        let offered = session["models"]["availableModels"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|entry| entry["modelId"] == model);
        if !offered {
            return Err(refused());
        }
        // Legacy set_model normally replies with an empty result. Honor any
        // effective model explicitly reported for this session during the call.
        let mut reported = None;
        let reply = client
            .call_observing(
                "session/set_model",
                json!({ "sessionId": id, "modelId": model }),
                |event| {
                    if let Message::Update {
                        session_id, update, ..
                    } = event
                        && session_id == id
                        && effective_model(&update).is_some()
                    {
                        reported = Some(update);
                    }
                },
            )
            .await;
        let response = reply
            .as_ref()
            .ok()
            .filter(|value| effective_model(value).is_some());
        if let Some(report) = response.or(reported.as_ref())
            && (effective_model(report) != Some(model) || reply.is_err())
        {
            return Err(model_refusal(report, models));
        }
        reply.map_err(|_| refused())?;
    }
    Ok(())
}

fn cancelled_permission() -> Value {
    json!({ "outcome": { "outcome": "cancelled" } })
}

/// Grant only one native action for the active YOLO prompt. This is not an
/// MCP grant. Gateway tools are independently authorized on every call.
pub(super) fn permission(session: &str, params: &Value) -> Value {
    if params["sessionId"] == session
        && !text(&params["toolCall"], "toolCallId").is_empty()
        && params["toolCall"]["kind"] != "switch_mode"
        && let Some(id) = params["options"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|option| option["kind"] == "allow_once")
            .and_then(|option| option["optionId"].as_str())
            .filter(|id| !id.is_empty())
    {
        return json!({ "outcome": { "outcome": "selected", "optionId": id } });
    }
    cancelled_permission()
}

pub(super) fn tool_activity(update: &Value) -> Value {
    let kind = match text(update, "kind") {
        "read" => "Read",
        "edit" => "Edit",
        "delete" => "Delete",
        "move" => "Move",
        "search" => "Search",
        "execute" => "Execute",
        "think" => "Think",
        "fetch" => "Fetch",
        "switch_mode" => "Switch mode",
        _ => "Tool",
    };
    let mut activity = json!({
        "toolCallId": update["toolCallId"],
        "status": update["status"],
    });
    if update["sessionUpdate"] == "tool_call" || !update["kind"].is_null() {
        activity["name"] = "call_mcp_tool".into();
        activity["rawInput"] = json!({ "ServerName": "ACP", "ToolName": kind });
    }
    activity
}

pub(super) fn check_stop(report: &Value) -> Result<()> {
    let reason = match report["stopReason"].as_str() {
        Some("end_turn") => return Ok(()),
        Some("max_tokens") => "The ACP agent reached its output limit.",
        Some("max_turn_requests") => "The ACP agent reached its turn request limit.",
        Some("refusal") => "The ACP agent refused the request.",
        Some("cancelled") => "The ACP agent cancelled this turn.",
        _ => return Err(Error::bad_gateway("Unknown ACP stop reason.")),
    };
    Err(Error::coded(
        502,
        "acp_stopped",
        format!("{reason} Send a new message to continue."),
    ))
}

pub(super) async fn interrupted<T>(
    events: &mpsc::Sender<Value>,
    error: Option<&Error>,
) -> Result<T> {
    let code = "acp_unconfirmed";
    let message = if let Some(error) =
        error.filter(|e| matches!(e.code.as_deref(), Some("acp_model_changed" | "acp_stopped")))
    {
        error.message.as_str()
    } else if error.is_some_and(|e| e.code.as_deref() == Some("acp_auth")) {
        "ACP authentication failed. Check this instance's API key in Connections. Send a new message to continue."
    } else {
        "Cairn could not confirm what happened in the interrupted ACP turn. Send a new message to continue."
    };
    let _ = events
        .send(json!({
            "type": "turn.failed",
            "error": { "code": code, "message": message, "requiresFreshInput": true },
        }))
        .await;
    Err(Error::coded(502, code, message))
}

#[cfg(test)]
mod tests;
