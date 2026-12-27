//! OpenCode's native HTTP session protocol, as of 2.6.4. Each execution gets a private
//! server, state, and credentials; engine and model-provider identifiers stay separate.
mod history;
mod turn;

pub(crate) use turn::STOPPED;
pub use turn::run;

use crate::{
    config::{Config, now},
    error::{Error, Result},
    process::{Environment, command, read_bounded},
    provider::Provider,
    service::Service,
    skills::private_dir,
    validation::text,
};
use futures_util::StreamExt;
use reqwest::{Method, Response, Url};
use serde_json::{Value, json};
use std::{
    path::Path,
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::Child,
    sync::{Mutex, mpsc, watch},
    task::JoinHandle,
};

/// The oldest release whose HTTP session protocol this adapter speaks. Each image
/// build installs OpenCode's latest release, which CI runs through this adapter's
/// native test before validation (scripts/release/cli-updates.mjs).
pub const MINIMUM: &str = "2.6.4";
const LIMIT: usize = 16_000_000;
// Kept apart from the V1 configuration an older conversation can still hold.
const CONFIG_DIR: &str = "config-v2/opencode";

const API_PROVIDERS: &[&str] = &[
    "opencode",
    "opencode-go",
    "openrouter",
    "openai",
    "anthropic",
    "google",
    "groq",
    "deepseek",
    "mistral",
    "xai",
];

pub fn model_id(value: &str) -> Result<(&str, &str)> {
    value
        .split_once('/')
        .filter(|(provider, model)| {
            !provider.is_empty()
                && !model.is_empty()
                && value.len() <= 300
                && provider
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
                && !model.chars().any(|c| c.is_whitespace() || c.is_control())
        })
        .ok_or_else(|| Error::bad("Choose an OpenCode model in provider/model format."))
}

pub fn isolate(env: &mut Environment, home: &Path) {
    env.retain(|key, _| !key.starts_with("OPENCODE_"));
    for key in [
        "OPENROUTER_API_KEY",
        "GROQ_API_KEY",
        "DEEPSEEK_API_KEY",
        "MISTRAL_API_KEY",
        "XAI_API_KEY",
        "GOOGLE_GENERATIVE_AI_API_KEY",
        "GEMINI_API_KEY",
    ] {
        env.remove(key);
    }
    env.insert("OPENCODE_AUTH_CONTENT".into(), "{}".into());
    env.insert(
        "CAIRN_OPENCODE_HOME".into(),
        home.to_string_lossy().into_owned(),
    );
    env.insert(
        "OPENCODE_CONFIG_DIR".into(),
        home.join(CONFIG_DIR).to_string_lossy().into_owned(),
    );
}

fn environment(config: &Config, home: &Path) -> Environment {
    let mut env = std::env::vars().collect::<Environment>();
    crate::process::remove_storage_environment(&mut env);
    env.insert("HOME".into(), config.home.to_string_lossy().into_owned());
    isolate(&mut env, home);
    for (variable, directory) in [
        ("XDG_DATA_HOME", "data"),
        ("XDG_CONFIG_HOME", "config-v2"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_STATE_HOME", "state"),
    ] {
        env.insert(
            variable.into(),
            home.join(directory).to_string_lossy().into_owned(),
        );
    }
    env.entry("GH_CONFIG_DIR".into()).or_insert_with(|| {
        config
            .home
            .join(".config/gh")
            .to_string_lossy()
            .into_owned()
    });
    // Model-provider environment credentials cannot override a leased API key.
    env.retain(|key, _| {
        !key.ends_with("_API_KEY")
            && key != "ANTHROPIC_AUTH_TOKEN"
            && key != "GOOGLE_APPLICATION_CREDENTIALS"
    });
    // OpenCode reads global plugins from Global.Path.home.
    // Override that lookup without changing HOME for shell tools and GitHub auth.
    env.insert(
        "OPENCODE_TEST_HOME".into(),
        home.join("native-home").to_string_lossy().into_owned(),
    );
    env.insert("OPENCODE_DISABLE_PROJECT_CONFIG".into(), "true".into());
    env.insert("OPENCODE_DISABLE_SHARE".into(), "true".into());
    env.insert("OPENCODE_DISABLE_AUTOUPDATE".into(), "true".into());
    env
}

// A v2 subagent's first shell can run before its creation event is
// consumed. Install the same boundary at shell launch for every session,
// including resumed children whose environment override was process-local.
#[cfg(unix)]
async fn isolated_shell(home: &Path, settings: &mut Value, _env: &mut Environment) -> Result<()> {
    use crate::platform::os::unix::fs::PermissionsExt;
    let shell = settings["shell"].as_str().unwrap_or("/bin/bash");
    let path = home.join("cairn-shell");
    let script = format!(
        "#!/bin/sh\nunset OPENCODE_CONFIG_CONTENT OPENCODE_PASSWORD OPENCODE_SERVER_PASSWORD\nexec '{}' \"$@\"\n",
        shell.replace('\'', "'\\''")
    );
    crate::skills::atomic_write(&path, script.as_bytes()).await?;
    tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).await?;
    settings["shell"] = json!(path);
    Ok(())
}

/// Windows cannot start a script as a shell. Bash itself drops the variables: it
/// reads this file before each command that is not interactive.
#[cfg(windows)]
async fn isolated_shell(home: &Path, settings: &mut Value, env: &mut Environment) -> Result<()> {
    let shell = env
        .get(crate::background_jobs::SHELL_ENV)
        .ok_or_else(|| Error::unavailable("This Windows node has no Bash."))?;
    settings["shell"] = json!(shell);

    let path = home.join("cairn-shell-environment");
    crate::skills::atomic_write(
        &path,
        b"unset BASH_ENV OPENCODE_CONFIG_CONTENT OPENCODE_PASSWORD OPENCODE_SERVER_PASSWORD\n",
    )
    .await?;
    env.insert("BASH_ENV".into(), path.to_string_lossy().replace('\\', "/"));
    Ok(())
}

#[derive(serde::Deserialize)]
struct Inbox {
    data: Vec<InboxItem>,
}

#[derive(serde::Deserialize)]
struct InboxItem {
    id: String,
    #[serde(rename = "type")]
    kind: String,
}

pub(super) struct Server {
    child: Child,
    drains: Vec<JoinHandle<()>>,
    client: reqwest::Client,
    url: Url,
    password: String,
    directory: String,
    disk_failure: Option<watch::Receiver<Option<Instant>>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(pid) = self.child.id() {
            crate::platform::process::kill_group(pid);
        }
        for task in &self.drains {
            task.abort();
        }
    }
}

impl Server {
    pub(super) async fn start(
        config: &Config,
        home: &Path,
        cwd: &Path,
        native: &Value,
        credentials: Option<&Value>,
        native_disk_diagnostics: bool,
    ) -> Result<Self> {
        private_dir(home).await?;
        private_dir(&home.join("tmp")).await?;
        let password = crate::config::id();
        let mut env = environment(config, home);
        env.insert(
            "TMPDIR".into(),
            home.join("tmp").to_string_lossy().into_owned(),
        );
        env.insert("OPENCODE_PASSWORD".into(), password.clone());
        // Also protect the listener if a runner still has a V1 binary.
        env.insert("OPENCODE_SERVER_PASSWORD".into(), password.clone());
        let database = if native["model"].is_string() {
            history::prepare(home).await?
        } else {
            history::DATABASE.to_owned()
        };
        env.insert("OPENCODE_DB".into(), database);
        env.insert("OPENCODE_DISABLE_CLAUDE_CODE".into(), "true".into());

        // V2 no longer reads OPENCODE_AUTH_CONTENT. Inline options avoid writing
        // credentials to the session database and keep Go and Zen keys distinct.
        let mut settings = native.clone();
        if native["model"].is_string() {
            isolated_shell(home, &mut settings, &mut env).await?;
        }
        // Local MCP processes inherit the server environment unless overridden.
        for mcp in settings
            .get_mut("mcp")
            .and_then(Value::as_object_mut)
            .into_iter()
            .flat_map(|servers| servers.values_mut())
        {
            if mcp["type"] == "local" {
                mcp["environment"]["OPENCODE_CONFIG_CONTENT"] = "{}".into();
                mcp["environment"]["OPENCODE_PASSWORD"] = "".into();
                mcp["environment"]["OPENCODE_SERVER_PASSWORD"] = "".into();
            }
        }
        if let Some(credential) = credentials {
            if let Some(auth) = credential["auth"].as_object() {
                for (provider, entry) in auth {
                    settings["provider"][provider]["options"]["apiKey"] = entry["key"].clone();
                }
            } else {
                let provider = text(credential, "modelProvider");
                let key = text(credential, "key");
                if provider.is_empty() || key.is_empty() {
                    return Err(Error::bad(
                        "OpenCode account authentication is unavailable.",
                    ));
                }
                settings["provider"][provider]["options"]["apiKey"] = key.into();
            }
        }
        // OpenCode expands variables before parsing JSON, even in literal secrets.
        let content = settings
            .to_string()
            .replace("{env:", r"\u007benv:")
            .replace("{file:", r"\u007bfile:");
        env.insert("OPENCODE_CONFIG_CONTENT".into(), content);
        let level = native["logLevel"]
            .as_str()
            .unwrap_or("error")
            .to_ascii_lowercase();
        let args = [
            "serve",
            "--hostname",
            "127.0.0.1",
            "--port",
            "0",
            "--log-level",
            &level,
        ]
        .map(str::to_owned);
        let mut cmd = command(&config.opencode_bin, &args, &env, Some(cwd));
        crate::platform::process::group(&mut cmd);
        let client = Self::http_client()?;
        let launched_at = Instant::now();
        let mut child = cmd.spawn().map_err(|_| {
            Error::unavailable(format!(
                "Unable to start OpenCode. Install OpenCode {MINIMUM} or newer on the server."
            ))
        })?;
        crate::platform::process::own(&child)?;
        let stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let (reported_failure, disk_failure) = watch::channel(None);
        let drain = tokio::spawn(async move {
            if !native_disk_diagnostics {
                let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
                return;
            }
            let mut scan = crate::run_output::DiskErrorObservation::default();
            let mut buffer = [0; 8192];
            while let Ok(count) = stderr.read(&mut buffer).await
                && count > 0
            {
                if let Some(at) = scan.push(&buffer[..count]) {
                    reported_failure.send_replace(Some(at));
                }
            }
            reported_failure.send_replace(scan.finish());
        });
        let mut server = Self {
            child,
            drains: vec![drain],
            client,
            url: Url::parse("http://127.0.0.1:1").unwrap(),
            password,
            directory: cwd.to_string_lossy().into_owned(),
            disk_failure: native_disk_diagnostics.then_some(disk_failure),
        };
        let mut stdout = BufReader::new(stdout);
        server.url = match wait_for_server(&mut stdout).await {
            Ok(url) => url,
            Err(error) => {
                return Err(classify_transport_failure(
                    server.disk_failure.clone(),
                    launched_at,
                    error,
                )
                .await);
            }
        };
        server.drains.push(tokio::spawn(async move {
            let _ = tokio::io::copy(&mut stdout, &mut tokio::io::sink()).await;
        }));
        let health = server.get("/api/info").await?;
        if !supported_version(health["version"].as_str().unwrap_or_default()) {
            return Err(Error::bad(format!(
                "This integration requires OpenCode v2 ({MINIMUM} or newer). Update OPENCODE_BIN or the runner image."
            )));
        }
        tokio::time::timeout(Duration::from_secs(120), async {
            loop {
                let status = server.get("/api/experimental/migration/v1").await?;
                match text(&status, "status") {
                    "completed" => return Ok(()),
                    "running" | "required" => tokio::time::sleep(Duration::from_millis(100)).await,
                    _ => return Err(Error::conflict("OpenCode could not import the saved session. The original state was preserved.")),
                }
            }
        }).await.map_err(|_| Error::gateway_timeout("OpenCode session migration timed out."))??;
        Ok(server)
    }

    fn http_client() -> Result<reqwest::Client> {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .build()
            .map_err(Error::internal)
    }

    fn request(
        &self,
        client: &reqwest::Client,
        method: Method,
        path: &str,
    ) -> Result<reqwest::RequestBuilder> {
        let url = self.url.join(path).map_err(Error::internal)?;
        let media_refs = method == Method::GET
            && (url.path().ends_with("/message") || url.path().ends_with("/inbox"));
        let mut request = client
            .request(method, url)
            .basic_auth("opencode", Some(&self.password));
        if media_refs {
            request = request.header("x-opencode-capabilities", "experimental-media-uri");
        }
        Ok(request)
    }

    async fn response(&self, method: Method, path: &str, body: Option<&Value>) -> Result<Response> {
        let mut request = self.request(&self.client, method, path)?;
        if let Some(body) = body {
            request = request.json(body);
        }
        let started_at = Instant::now();
        let Ok(response) = request.timeout(Duration::from_secs(30)).send().await else {
            let error = Error::bad_gateway("OpenCode could not complete a session request.");
            return Err(
                classify_transport_failure(self.disk_failure.clone(), started_at, error).await,
            );
        };
        let status = response.status();
        if !status.is_success() {
            let error = Error::bad_gateway(format!(
                "OpenCode session request failed (HTTP {}).",
                status.as_u16()
            ));
            return Err(self.classify_response_failure(path, response, error).await);
        }
        Ok(response)
    }

    async fn classify_response_failure(
        &self,
        path: &str,
        response: Response,
        error: Error,
    ) -> Error {
        // Health and event subscription fail locally. A model-facing response
        // can quote an upstream disk error or report a separate rejection.
        if self.disk_failure.is_some()
            && matches!(path, "/api/info" | "/api/event")
            && response.status().is_server_error()
            && response_reports_disk_failure(response).await
        {
            disk_error()
        } else {
            error
        }
    }

    pub(super) async fn get(&self, path: &str) -> Result<Value> {
        self.bounded_get(path, LIMIT)
            .await?
            .ok_or_else(|| Error::bad_gateway("OpenCode response exceeded the supported limit."))
    }

    // This endpoint has no pagination. A pre-existing inbox can include
    // every image in the chat inline even when we request media references.
    // Decode just the identities while streaming past the payloads. Allow
    // for base64 expansion, JSON framing and text in the bounded response.
    async fn inbox(&self, session: &str) -> Result<Vec<InboxItem>> {
        const MAX_INBOX: u64 = 2 * crate::attachments::MAX_CHAT;
        let path = format!("/api/session/{session}/inbox");
        let started_at = Instant::now();
        let response = self.response(Method::GET, &path, None).await?;
        let stream = response
            .bytes_stream()
            .map(|chunk| chunk.map_err(std::io::Error::other));
        let reader = tokio_util::io::StreamReader::new(stream).take(MAX_INBOX + 1);
        let decoded = tokio::task::spawn_blocking(move || {
            let bridge = tokio_util::io::SyncIoBridge::new(reader);
            let mut input = std::io::BufReader::with_capacity(64 * 1024, bridge);
            let inbox = serde_json::from_reader::<_, Inbox>(&mut input);
            if input.into_inner().into_inner().limit() == 0 {
                return Err(Error::bad_gateway(
                    "OpenCode inbox exceeded the supported limit.",
                ));
            }
            inbox
                .map(|value| value.data)
                .map_err(|_| Error::bad_gateway("Invalid OpenCode inbox."))
        })
        .await
        .map_err(Error::internal)?;
        match decoded {
            Ok(items) => Ok(items),
            Err(error) => {
                Err(classify_transport_failure(self.disk_failure.clone(), started_at, error).await)
            }
        }
    }

    // Only an oversized response is eligible for a smaller page retry.
    async fn bounded_get(&self, path: &str, limit: usize) -> Result<Option<Value>> {
        let started_at = Instant::now();
        let mut response = self.response(Method::GET, path, None).await?;
        let mut bytes = Vec::new();
        loop {
            let chunk = match response.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => break,
                Err(_) => {
                    let error = Error::bad_gateway("OpenCode response disconnected.");
                    return Err(classify_transport_failure(
                        self.disk_failure.clone(),
                        started_at,
                        error,
                    )
                    .await);
                }
            };
            if bytes.len() + chunk.len() > limit {
                return Ok(None);
            }
            bytes.extend_from_slice(&chunk);
        }
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| Error::bad_gateway("OpenCode returned an invalid session response."))
    }

    async fn start_discovery(
        config: &Config,
        home: &Path,
        credentials: Option<&Value>,
    ) -> Result<Self> {
        let native = json!({
            "share": "disabled",
            "autoupdate": false,
            "update": "disable",
            "automations": false,
            "plugin": [],
        });
        let server = Self::start(config, home, home, &native, credentials, false).await?;
        server.wait_for_plugins().await?;
        Ok(server)
    }

    // Built-in provider and model plugins activate asynchronously after the
    // listener opens. /api/plugin stays empty until the activation batch has
    // committed integrations, providers and models.
    async fn wait_for_plugins(&self) -> Result<()> {
        let start = Instant::now();
        loop {
            let response = self.get("/api/plugin").await?;
            let rows = response["data"]
                .as_array()
                .ok_or_else(|| Error::bad_gateway("Invalid OpenCode catalog."))?;
            if !rows.is_empty() {
                return Ok(());
            }
            if start.elapsed() >= Duration::from_secs(5) {
                return Err(Error::bad_gateway("OpenCode catalog unavailable."));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn catalog_list(&self, path: &str, require_non_empty: bool) -> Result<Value> {
        let response = self.get(path).await?;
        let rows = response["data"]
            .as_array()
            .ok_or_else(|| Error::bad_gateway("Invalid OpenCode catalog."))?;
        if require_non_empty && rows.is_empty() {
            return Err(Error::bad_gateway("OpenCode catalog unavailable."));
        }
        Ok(response)
    }

    pub(super) async fn post(&self, path: &str, body: &Value) -> Result<()> {
        self.response(Method::POST, path, Some(body)).await?;
        Ok(())
    }

    pub(super) async fn abort(&self, session: &str) -> Result<bool> {
        let path = format!("/api/session/{session}/interrupt");
        let response = self
            .response(Method::POST, &path, Some(&serde_json::json!({})))
            .await?;
        let stream = response
            .bytes_stream()
            .map(|chunk| chunk.map_err(std::io::Error::other));
        let body = read_bounded(tokio_util::io::StreamReader::new(stream), 32).await?;
        Ok(serde_json::from_slice::<Value>(&body).unwrap_or_default()["interrupted"] == true)
    }

    pub(super) async fn create(&self, model: &Value) -> Result<Value> {
        let started_at = Instant::now();
        let response = self
            .response(
                Method::POST,
                "/api/session",
                Some(&json!({ "location": { "directory": self.directory }, "model": model })),
            )
            .await?;
        let Ok(bytes) = response.bytes().await else {
            let error = Error::bad_gateway("OpenCode session creation failed.");
            return Err(
                classify_transport_failure(self.disk_failure.clone(), started_at, error).await,
            );
        };
        if bytes.len() > 8192 {
            return Err(Error::bad_gateway(
                "OpenCode returned an oversized session.",
            ));
        }
        serde_json::from_slice(&bytes)
            .map_err(|_| Error::bad_gateway("OpenCode returned an invalid session."))
    }

    pub(super) async fn subscribe(&mut self) -> Result<mpsc::Receiver<Result<Value>>> {
        let started_at = Instant::now();
        // The HTTP/1 pool can report the event connection idle while its response
        // is still streaming. A prompt queued behind that stream can never start.
        let stream_client = Self::http_client()?;
        // The unfiltered feed includes entire base64 attachment payloads
        // in inbox.enqueued. Subscribe only to events consumed by on_event.
        let types = [
            "session.created",
            "form.created",
            "permission.asked",
            "session.inbox.delivered",
            "session.execution.started",
            "session.execution.succeeded",
            "session.execution.interrupted",
            "session.execution.failed",
            "session.text.started",
            "session.text.delta",
            "session.text.ended",
            "session.reasoning.started",
            "session.reasoning.delta",
            "session.reasoning.ended",
            "session.tool.input.started",
            "session.tool.called",
            "session.tool.success",
            "session.tool.failed",
        ];
        let path = format!("/api/event?types={}", types.join("&types="));
        let request = self.request(&stream_client, Method::GET, &path)?;
        let Ok(response) = request.send().await else {
            let error = Error::bad_gateway("OpenCode event stream is unavailable.");
            return Err(
                classify_transport_failure(self.disk_failure.clone(), started_at, error).await,
            );
        };
        if !response.status().is_success() {
            let error = Error::bad_gateway("OpenCode event stream was rejected.");
            return Err(self
                .classify_response_failure("/api/event", response, error)
                .await);
        }
        let (sender, receiver) = mpsc::channel(64);
        self.drains.push(tokio::spawn(forward_events(
            response.bytes_stream(),
            sender,
            self.disk_failure.clone(),
        )));
        Ok(receiver)
    }
}

async fn forward_events<E>(
    mut stream: impl futures_util::Stream<Item = std::result::Result<bytes::Bytes, E>> + Unpin,
    sender: mpsc::Sender<Result<Value>>,
    disk_failure: Option<watch::Receiver<Option<Instant>>>,
) {
    let mut pending = Vec::new();
    while let Some(Ok(chunk)) = stream.next().await {
        // Apply the limit to the whole read before forwarding any of its lines.
        if chunk.len() > LIMIT - pending.len() {
            let _ = sender
                .send(Err(Error::bad_gateway(
                    "OpenCode event exceeded the supported limit.",
                )))
                .await;
            return;
        }

        // Scan only new bytes. Keep an unfinished line intact across UTF-8 splits.
        for part in chunk.split_inclusive(|&byte| byte == b'\n') {
            if !part.ends_with(b"\n") {
                pending.extend_from_slice(part);
                break;
            }

            let line = if pending.is_empty() {
                part
            } else {
                pending.extend_from_slice(part);
                &pending
            };
            let event = line
                .strip_prefix(b"data:")
                .and_then(|data| serde_json::from_slice(data).ok());
            pending.clear();

            if let Some(value) = event
                && sender.send(Ok(value)).await.is_err()
            {
                return;
            }
        }
    }

    let error = Error::bad_gateway("OpenCode disconnected before completing its response.");
    let recent = crate::run_output::disk_error_window(Instant::now());
    let error = classify_transport_failure(disk_failure, recent, error).await;
    let _ = sender.send(Err(error)).await;
}

async fn classify_transport_failure(
    diagnostics: Option<watch::Receiver<Option<Instant>>>,
    earliest: Instant,
    error: Error,
) -> Error {
    let Some(mut diagnostics) = diagnostics else {
        return error;
    };
    let relevant = |reported: &Option<Instant>| reported.is_some_and(|at| at >= earliest);
    // The local HTTP connection can close before the stderr task drains.
    let _ = tokio::time::timeout(Duration::from_millis(250), diagnostics.wait_for(relevant)).await;
    if relevant(&diagnostics.borrow()) {
        disk_error()
    } else {
        error
    }
}

fn disk_error() -> Error {
    Error::conflict("OpenCode reported a local disk error (ENOSPC or EDQUOT).")
}

async fn response_reports_disk_failure(response: Response) -> bool {
    const DIAGNOSTIC_LIMIT: usize = 8192;
    let stream = response
        .bytes_stream()
        .map(|chunk| chunk.map_err(std::io::Error::other));
    let mut reader = tokio_util::io::StreamReader::new(stream).take(DIAGNOSTIC_LIMIT as u64);
    let mut bytes = Vec::new();
    let _ = tokio::time::timeout(Duration::from_millis(250), reader.read_to_end(&mut bytes)).await;
    crate::run_output::reports_disk_error(
        &String::from_utf8_lossy(&bytes),
        true,
        bytes.len() < DIAGNOSTIC_LIMIT,
    )
}

async fn wait_for_server(reader: &mut (impl tokio::io::AsyncBufRead + Unpin)) -> Result<Url> {
    let ready = async {
        loop {
            let line = read_bounded_line(reader, 8192).await?;
            if let Some(start) = line.find("http://127.0.0.1:") {
                let address = line[start..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || ":./".contains(*c))
                    .collect::<String>();
                return Url::parse(&address).map_err(|_| {
                    Error::bad_gateway("OpenCode returned an invalid server address.")
                });
            }
        }
    };
    // Restored native state can take longer to initialize on a cold VM. Keep the
    // wait bounded, while the execution's cancellation still drops the process group.
    tokio::time::timeout(Duration::from_secs(120), ready)
        .await
        .map_err(|_| Error::gateway_timeout("OpenCode did not start in time."))?
}

async fn read_bounded_line(
    reader: &mut (impl tokio::io::AsyncBufRead + Unpin),
    limit: usize,
) -> Result<String> {
    let mut result = Vec::new();
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Err(Error::bad_gateway(
                "OpenCode exited before starting its server.",
            ));
        }
        let end = available.iter().position(|b| *b == b'\n');
        let count = end.map_or(available.len(), |n| n + 1);
        if result.len() + count > limit {
            return Err(Error::bad_gateway(
                "OpenCode server output exceeded the supported limit.",
            ));
        }
        result.extend_from_slice(&available[..count]);
        reader.consume(count);
        if end.is_some() {
            return Ok(String::from_utf8_lossy(&result).into_owned());
        }
    }
}

#[derive(Default)]
pub struct Catalog {
    cached: Mutex<Option<(i64, Value)>>,
    models: Mutex<Option<ModelCache>>,
    /// The last model catalog, readable without waiting for a refresh in progress.
    latest: std::sync::RwLock<Option<Value>>,
}

struct ModelCache {
    accounts: Vec<(String, Option<String>)>,
    expires_at: i64,
    value: Value,
}

impl Catalog {
    pub async fn providers(&self, s: &Service) -> Result<Value> {
        let mut cached = self.cached.lock().await;
        if let Some((at, value)) = &*cached
            && now() - at < 300_000
        {
            return Ok(value.clone());
        }

        let home = s.config.data_dir.join("opencode-catalog");
        let server = Server::start_discovery(&s.config, &home, None).await?;
        let response = server.catalog_list("/api/integration", true).await?;
        let providers = response["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| API_PROVIDERS.contains(&text(p, "id")))
            .map(|p| {
                json!({
                    "id": p["id"],
                    "name": provider_name(p),
                })
            })
            .collect();
        let value = Value::Array(providers);
        *cached = Some((now(), value.clone()));
        Ok(value)
    }

    /// One entry per model, with every connected provider offering it as a route in the
    /// user's connection order. An entry's own `auto/…` id runs on the first available route.
    pub async fn models(&self, s: &Service) -> Result<Value> {
        let mut accounts = s
            .accounts
            .of(s, Provider::Opencode)
            .await?
            .into_iter()
            .filter(crate::accounts::Account::is_active)
            .collect::<Vec<_>>();
        accounts.sort_by(|a, b| a.priority().cmp(&b.priority()).then(a.id.cmp(&b.id)));
        let mut connected = Vec::<String>::new();
        for provider in accounts.iter().filter_map(|a| a.model_provider.as_deref()) {
            if !connected.iter().any(|p| p == provider) {
                connected.push(provider.to_owned());
            }
        }
        if connected.is_empty() {
            return Ok(json!({
                "models": [],
                "checkedAt": null,
                "stale": false,
                "error": "Connect an OpenCode model-provider API key in Connections to choose a model.",
            }));
        }
        let fingerprint = accounts
            .iter()
            .map(|a| (a.id.clone(), a.identity.clone()))
            .collect::<Vec<_>>();
        let mut cached = self.models.lock().await;
        if let Some(cache) = &*cached
            && cache.accounts == fingerprint
            && now() < cache.expires_at
        {
            return Ok(cache.value.clone());
        }
        let mut auth = serde_json::Map::new();
        for account in &accounts {
            let credential = crate::accounts::opencode::credentials(s, &account.id).await?;
            let provider = text(&credential, "modelProvider");
            auth.entry(provider.to_owned()).or_insert_with(|| {
                json!({
                    "type": "api",
                    "key": credential["key"],
                })
            });
        }
        // OpenCode's Zen inventory includes paid models only when a key is connected.
        // Use manager-side keys for discovery, then cache only public model metadata.
        let home = s.config.data_dir.join("opencode-models");
        let server =
            Server::start_discovery(&s.config, &home, Some(&json!({ "auth": auth }))).await?;
        let providers = server.catalog_list("/api/integration", true).await?;
        let models = server.catalog_list("/api/model", false).await?;
        let default = server.get("/api/model/default").await?;
        let raw = inventory(&providers, &models, &default["data"]);
        let value = json!({
            "models": group(&raw, &connected),
            "checkedAt": now(),
            "stale": false,
            "error": "",
        });
        // Avoid pinning a partial startup snapshot for five minutes.
        let complete = connected.iter().all(|provider| {
            value["models"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|model| {
                    model["routes"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|route| route["provider"] == provider.as_str())
                })
        });
        *cached = Some(ModelCache {
            accounts: fingerprint,
            expires_at: now() + if complete { 300_000 } else { 5_000 },
            value: value.clone(),
        });
        *self
            .latest
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(value.clone());
        Ok(value)
    }

    /// The `provider/model` that runs `model` on `provider`, if that provider offers it.
    pub async fn route(&self, s: &Service, model: &str, provider: &str) -> Result<Option<Value>> {
        if !model.starts_with(AUTO) {
            return pinned(model, provider);
        }
        Ok(lookup(&self.models(s).await?, model, provider))
    }

    /// [`Catalog::route`] from the last catalog, without discovery: account selection
    /// asks while holding its locks, after [`Catalog::models`] warmed the catalog.
    pub fn cached_route(&self, model: &str, provider: &str) -> Result<Option<Value>> {
        if !model.starts_with(AUTO) {
            return pinned(model, provider);
        }
        let latest = self
            .latest
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Ok(latest
            .as_ref()
            .and_then(|catalog| lookup(catalog, model, provider)))
    }

    /// Whether the last catalog covers `provider`: a partial one can miss it entirely.
    pub fn lists(&self, provider: &str) -> bool {
        let latest = self
            .latest
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        latest
            .as_ref()
            .and_then(|catalog| catalog["models"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|entry| entry["routes"].as_array())
            .flatten()
            .any(|route| route["provider"] == provider)
    }
}

impl Catalog {
    /// The last catalog's name for `provider/model`.
    pub fn display_name(&self, model: &str) -> Option<String> {
        let latest = self
            .latest
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        latest.as_ref()?["models"]
            .as_array()?
            .iter()
            .find(|entry| {
                entry["routes"]
                    .as_array()
                    .is_some_and(|routes| routes.iter().any(|r| r["model"] == model))
            })
            .map(|entry| text(entry, "displayName").to_owned())
    }
}

fn pinned(model: &str, provider: &str) -> Result<Option<Value>> {
    let (owner, _) = model_id(model)?;
    Ok((owner == provider).then(|| json!({ "model": model, "provider": provider })))
}

/// The route of `auto/…` `model` on `provider`. Auto never selects a deprecated route.
fn lookup(catalog: &Value, model: &str, provider: &str) -> Option<Value> {
    let entry = catalog["models"]
        .as_array()?
        .iter()
        .find(|entry| entry["model"] == model)?;
    let route = entry["routes"]
        .as_array()?
        .iter()
        .find(|route| route["provider"] == provider && route["hidden"] != true)?;
    let mut route = route.clone();
    route["displayName"] = entry["displayName"].clone();
    Some(route)
}

/// Selects a model on whichever connected provider is available first.
pub const AUTO: &str = "auto/";

/// The same model under different providers' names: `opencode/claude-sonnet-4-5`,
/// `anthropic/claude-sonnet-4.5` and `openrouter/anthropic/claude-sonnet-4.5`.
pub fn canonical(model: &str) -> String {
    model
        .rsplit('/')
        .next()
        .unwrap_or(model)
        .to_ascii_lowercase()
        .replace(['.', '_'], "-")
}

/// Who pays for a provider's usage, shown beside each route.
fn billing(provider: &str) -> &'static str {
    match provider {
        "opencode-go" => "subscription",
        "opencode" => "credits",
        _ => "key",
    }
}

/// Reasoning levels from least to most; other variant names follow alphabetically.
const EFFORTS: &[&str] = &[
    "none",
    "minimal",
    "low",
    "medium",
    "high",
    "xhigh",
    "max",
    "ultra",
    "persistent",
];

fn efforts(model: &Value) -> Vec<Value> {
    let mut variants = model["variants"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, value)| {
            let mut chars = name.chars();
            name.len() <= 40
                && chars.next().is_some_and(|c| c.is_ascii_lowercase())
                && chars
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
                && value["disabled"] != true
        })
        .map(|(variant, _)| variant.as_str())
        .collect::<Vec<_>>();
    variants.sort_by_key(|v| {
        (
            EFFORTS.iter().position(|e| e == v).unwrap_or(EFFORTS.len()),
            *v,
        )
    });
    variants
        .into_iter()
        .map(|variant| {
            json!({
                "reasoningEffort": variant,
                "description": "Model variant",
            })
        })
        .collect()
}

// Keep only display metadata. Native settings may include provider secrets.
fn inventory(providers: &Value, models: &Value, default: &Value) -> Value {
    let mut defaults = json!({});
    if let Some(id) = default["providerID"].as_str() {
        defaults[id] = default["id"].clone();
    }
    let mut all = Vec::new();
    for provider in providers["data"].as_array().into_iter().flatten() {
        let mut entries = json!({});
        for model in models["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|model| model["providerID"] == provider["id"] && model["enabled"] != false)
        {
            let mut variants = json!({});
            for variant in model["variants"].as_array().into_iter().flatten() {
                if let Some(id) = variant["id"].as_str().filter(|id| *id != "default") {
                    variants[id] = json!({});
                }
            }
            entries[text(model, "id")] = json!({
                "name": model["name"],
                "status": model["status"],
                "variants": variants,
            });
        }
        all.push(json!({
            "id": provider["id"],
            "name": provider["name"],
            "models": entries,
        }));
    }
    json!({ "all": all, "default": defaults })
}

/// Groups available models across `connected` providers, in that order.
fn group(raw: &Value, connected: &[String]) -> Vec<Value> {
    let providers = raw["all"].as_array().map_or(&[][..], Vec::as_slice);
    // The first connection whose provider names a default model.
    let preferred = connected
        .iter()
        .find(|id| raw["default"][id.as_str()].is_string())
        .unwrap_or(&connected[0]);
    let mut entries = Vec::<Value>::new();
    for provider in connected
        .iter()
        .filter_map(|id| providers.iter().find(|p| p["id"] == id.as_str()))
    {
        let provider_id = text(provider, "id");
        let mut models = provider["models"]
            .as_object()
            .into_iter()
            .flatten()
            .collect::<Vec<_>>();
        // Keep the first alias per provider, preferring active routes over deprecated ones.
        models.sort_by_key(|(id, model)| (model["status"] == "deprecated", id.as_str()));
        for (id, model) in models {
            let qualified = format!("{provider_id}/{id}");
            let key = canonical(id);
            if qualified.len() > 100 || AUTO.len() + key.len() > 100 {
                continue;
            }
            let route = json!({
                "model": qualified,
                "provider": provider_id,
                "providerName": provider_name(provider),
                "billing": billing(provider_id),
                "hidden": model["status"] == "deprecated",
                "supportedReasoningEfforts": efforts(model),
            });
            let is_default = provider_id == preferred && raw["default"][provider_id] == id.as_str();
            if let Some(entry) = entries.iter_mut().find(|e| e["key"] == key.as_str()) {
                if entry["routes"]
                    .as_array()
                    .is_some_and(|r| r.iter().any(|r| r["provider"] == provider_id))
                {
                    continue;
                }
                entry["routes"].as_array_mut().unwrap().push(route);
                entry["isDefault"] = (entry["isDefault"] == true || is_default).into();
                continue;
            }
            entries.push(json!({
                "key": key,
                "model": format!("{AUTO}{key}"),
                "displayName": text(model, "name"),
                "isDefault": is_default,
                "defaultReasoningEffort": "",
                "routes": [route],
            }));
        }
    }
    for entry in &mut entries {
        let routes = entry["routes"].as_array().cloned().unwrap_or_default();
        let available = routes
            .iter()
            .filter(|r| r["hidden"] != true)
            .collect::<Vec<_>>();
        let names = available
            .iter()
            .map(|r| text(r, "providerName"))
            .collect::<Vec<_>>();
        // Auto may run on any route, so it offers only the variants all of them share.
        let shared = available.first().map_or_else(Vec::new, |first| {
            first["supportedReasoningEfforts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter(|effort| {
                    available.iter().all(|r| {
                        r["supportedReasoningEfforts"]
                            .as_array()
                            .is_some_and(|e| e.contains(effort))
                    })
                })
                .cloned()
                .collect()
        });
        entry["hidden"] = available.is_empty().into();
        entry["supportedReasoningEfforts"] = shared.into();
        entry["description"] = match names.as_slice() {
            [] => "Deprecated model".into(),
            [only] => format!("Via {only}"),
            [first, rest @ ..] => format!("Via {first}, then {}", rest.join(", then ")),
        }
        .into();
    }
    entries.sort_by(|a, b| {
        (a["isDefault"] != true)
            .cmp(&(b["isDefault"] != true))
            .then_with(|| {
                compare_display_newest_first(text(a, "displayName"), text(b, "displayName"))
            })
    });
    entries
}

#[derive(Debug, PartialEq, Eq)]
enum NamePart {
    Text(String),
    Version(Vec<u64>),
}

/// Splits a model label into casefolded text and dotted numeric version runs so
/// families stay alphabetical while newer versions come first (`GLM-5.4` before
/// `GLM-5.3`, `GPT-6` before `GPT-5.6`, `DeepSeek V4.1` before `DeepSeek V4`).
fn name_parts(value: &str) -> Vec<NamePart> {
    let bytes = value.as_bytes();
    let mut parts = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let mut nums = Vec::new();
            loop {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_digit() {
                    i += 1;
                }
                nums.push(value[start..i].parse::<u64>().unwrap_or(u64::MAX));
                if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
                    i += 1;
                } else {
                    break;
                }
            }
            parts.push(NamePart::Version(nums));
        } else {
            let start = i;
            while i < bytes.len() && !bytes[i].is_ascii_digit() {
                i += 1;
            }
            parts.push(NamePart::Text(value[start..i].to_lowercase()));
        }
    }
    parts
}

fn compare_display_newest_first(a: &str, b: &str) -> std::cmp::Ordering {
    let pa = name_parts(a);
    let pb = name_parts(b);
    for (left, right) in pa.iter().zip(pb.iter()) {
        let ord = match (left, right) {
            (NamePart::Text(l), NamePart::Text(r)) => l.cmp(r),
            (NamePart::Version(l), NamePart::Version(r)) => r.cmp(l),
            (NamePart::Version(_), NamePart::Text(_)) => std::cmp::Ordering::Less,
            (NamePart::Text(_), NamePart::Version(_)) => std::cmp::Ordering::Greater,
        };
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    pa.len()
        .cmp(&pb.len())
        .then_with(|| a.to_lowercase().cmp(&b.to_lowercase()))
}

/// A stable release at or after [`MINIMUM`]; prereleases and snapshots never qualify.
fn supported_version(version: &str) -> bool {
    super::parse_release(version).is_some_and(|version| {
        super::parse_release(MINIMUM)
            .is_some_and(|minimum| version[0] == minimum[0] && version >= minimum)
    })
}

fn provider_name(provider: &Value) -> &str {
    if provider["id"] == "opencode" {
        "OpenCode Zen"
    } else {
        text(provider, "name")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_server(address: std::net::SocketAddr) -> Server {
        let mut child = tokio::process::Command::new("sleep");
        child.arg("30").process_group(0).kill_on_drop(true);
        Server {
            child: child.spawn().unwrap(),
            drains: Vec::new(),
            client: Server::http_client().unwrap(),
            url: format!("http://{address}").parse().unwrap(),
            password: "fixture".into(),
            directory: "/fixture".into(),
            disk_failure: None,
        }
    }

    #[tokio::test]
    async fn event_stream_preserves_order_at_every_byte_boundary() {
        let input = "data: \"hé🌲\"\r\n\r\n: comment\ndata: {\nevent: update\ndata:2\n\ndata:3";
        for split in 0..=input.len() {
            let (left, right) = input.as_bytes().split_at(split);
            let chunks =
                [left, b"", right].map(|part| Ok::<_, ()>(bytes::Bytes::from_static(part)));
            let (sender, mut events) = mpsc::channel(4);
            forward_events(futures_util::stream::iter(chunks), sender, None).await;

            assert_eq!(events.try_recv().unwrap().unwrap(), "hé🌲");
            assert_eq!(events.try_recv().unwrap().unwrap(), 2);
            let error = events.try_recv().unwrap().unwrap_err();
            assert_eq!(
                error.message,
                "OpenCode disconnected before completing its response."
            );
            assert!(events.recv().await.is_none());
        }
    }

    #[tokio::test]
    async fn event_stream_waits_for_capacity_and_stops_when_receiver_closes() {
        let chunks = b"data:1\ndata:2\ndata:3\n"
            .chunks(1)
            .map(|part| Ok::<_, ()>(bytes::Bytes::from_static(part)));
        let stream = futures_util::stream::iter(chunks).chain(futures_util::stream::pending());
        let (sender, mut events) = mpsc::channel(1);
        let forward = forward_events(stream, sender, None);
        tokio::pin!(forward);

        assert!(futures_util::poll!(&mut forward).is_pending());
        assert_eq!(events.try_recv().unwrap().unwrap(), 1);
        assert!(futures_util::poll!(&mut forward).is_pending());
        assert_eq!(events.try_recv().unwrap().unwrap(), 2);

        drop(events);
        assert!(futures_util::poll!(&mut forward).is_ready());
    }

    #[tokio::test]
    async fn event_limit_counts_pending_bytes_and_the_entire_next_chunk() {
        let mut pending = vec![b' '; LIMIT - 2];
        pending[..6].copy_from_slice(b"data:1");
        let pending = bytes::Bytes::from(pending);
        for tail in [b"\n\n".as_slice(), b"\n\n\n"] {
            let chunks = [
                Ok::<_, ()>(pending.clone()),
                Ok(bytes::Bytes::from_static(tail)),
            ];
            let (sender, mut events) = mpsc::channel(2);
            forward_events(futures_util::stream::iter(chunks), sender, None).await;

            if tail.len() == 2 {
                assert_eq!(events.try_recv().unwrap().unwrap(), 1);
                let error = events.try_recv().unwrap().unwrap_err();
                assert!(error.message.contains("disconnected"));
            } else {
                let error = events.try_recv().unwrap().unwrap_err();
                assert_eq!(
                    error.message,
                    "OpenCode event exceeded the supported limit."
                );
            }
            assert!(events.recv().await.is_none());
        }
    }

    #[tokio::test]
    async fn event_read_failure_stops_the_stream_and_preserves_disk_diagnosis() {
        let chunks = [
            Ok(bytes::Bytes::from_static(b"data:1\ndata:2")),
            Err(()),
            Ok(bytes::Bytes::from_static(b"\n")),
        ];
        let (sender, mut events) = mpsc::channel(3);
        let (_, diagnostics) = watch::channel(Some(Instant::now()));
        forward_events(
            futures_util::stream::iter(chunks),
            sender,
            Some(diagnostics),
        )
        .await;

        assert_eq!(events.try_recv().unwrap().unwrap(), 1);
        assert_eq!(
            events.try_recv().unwrap().unwrap_err().message,
            disk_error().message
        );
        assert!(events.recv().await.is_none());
    }

    #[tokio::test]
    async fn event_stream_uses_a_dedicated_connection_while_submitting_a_prompt() {
        use axum::{
            Json, Router,
            extract::ConnectInfo,
            response::sse::{Event, Sse},
            routing::{get, post},
        };
        use std::{convert::Infallible, net::SocketAddr};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut server = test_server(listener.local_addr().unwrap());
        let router = Router::new()
            .route(
                "/api/session",
                post(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move {
                    Json(json!({ "port": peer.port() }))
                }),
            )
            .route(
                "/api/event",
                get(|ConnectInfo(peer): ConnectInfo<SocketAddr>| async move {
                    let event = Event::default().data(peer.port().to_string());
                    let connected = futures_util::stream::iter([Ok::<_, Infallible>(event)]);
                    Sse::new(connected.chain(futures_util::stream::pending()))
                }),
            )
            .route("/api/session/example/prompt", post(|| async {}));
        let service = tokio::spawn(async move {
            axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
            .unwrap();
        });

        tokio::time::timeout(Duration::from_secs(5), async {
            let session = server.create(&json!({})).await.unwrap();
            let mut events = server.subscribe().await.unwrap();
            let stream_port = events.recv().await.unwrap().unwrap();
            assert_ne!(stream_port, session["port"]);

            server
                .post("/api/session/example/prompt", &json!({}))
                .await
                .unwrap();
        })
        .await
        .expect("prompt submission must not wait for the event stream to end");
        service.abort();
    }

    #[tokio::test]
    async fn native_opencode_http_and_stream_errors_preserve_only_the_disk_diagnosis() {
        use axum::{Router, http::StatusCode, routing::get};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let router = Router::new()
            .route(
                "/api/info",
                get(|| async { (StatusCode::INTERNAL_SERVER_ERROR, "PRIVATE OpenCode EDQUOT") }),
            )
            .route("/api/event", get(|| async { "" }))
            .route(
                "/unauthorized",
                get(|| async { (StatusCode::UNAUTHORIZED, "Remote provider EDQUOT") }),
            )
            .route(
                "/api/session/example",
                get(|| async {
                    (
                        StatusCode::BAD_GATEWAY,
                        "Upstream processing failed: EDQUOT",
                    )
                }),
            );
        let service = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut server = test_server(address);
        let (reported_failure, disk_failure) = watch::channel(None);
        server.disk_failure = Some(disk_failure);
        let diagnosed = server.get("/api/info").await.unwrap_err();
        assert!(diagnosed.message.contains("EDQUOT"));
        assert!(!diagnosed.message.contains("PRIVATE"));
        server.drains.push(tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            reported_failure.send_replace(Some(Instant::now()));
        }));
        let mut events = server.subscribe().await.unwrap();
        let disconnected = events.recv().await.unwrap().unwrap_err();
        assert_eq!(disconnected.message, disk_error().message);
        let unrelated = server.get("/unauthorized").await.unwrap_err();
        assert!(unrelated.message.contains("HTTP 401"));
        let upstream = server.get("/api/session/example").await.unwrap_err();
        assert!(upstream.message.contains("HTTP 502"));
        assert!(!upstream.message.contains("EDQUOT"));
        let expired = classify_transport_failure(
            server.disk_failure.clone(),
            Instant::now() + Duration::from_secs(1),
            Error::bad_gateway("Unrelated connection error"),
        )
        .await;
        assert_eq!(expired.message, "Unrelated connection error");

        server.disk_failure = None;
        let ordinary = server.get("/api/info").await.unwrap_err();
        assert!(ordinary.message.contains("HTTP 500"));
        assert!(!ordinary.message.contains("EDQUOT"));
        service.abort();
        let _ = service.await;
        let (reported_failure, disk_failure) = watch::channel(None);
        server.disk_failure = Some(disk_failure);
        server.drains.push(tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            reported_failure.send_replace(Some(Instant::now()));
        }));
        let error = server.subscribe().await.unwrap_err();
        assert_eq!(error.message, disk_error().message);
    }

    #[test]
    fn only_stable_releases_from_the_minimum_are_supported() {
        for version in ["2.6.4", "2.6.12", "2.7.0", "2.100.0"] {
            assert!(supported_version(version), "{version}");
        }
        for version in [
            "",
            "1.19",
            "1.19.",
            "1.19.6",
            "2.6.3",
            "2.6.5-beta",
            "3.0.0",
            "0.99.99",
            "1.19.4.1",
            "+1.19.4",
            "1.19.5-beta.1",
            "0.0.0-dev-202610221304",
            "1.19.4 ",
            "2.6.4 ",
        ] {
            assert!(!supported_version(version), "{version}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn restored_native_state_can_start_after_the_previous_deadline() {
        use tokio::io::AsyncWriteExt;
        let (mut writer, reader) = tokio::io::duplex(256);
        let output = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(60)).await;
            writer
                .write_all(b"opencode server listening on http://127.0.0.1:12345\n")
                .await
                .unwrap();
        });
        let url = wait_for_server(&mut BufReader::new(reader)).await.unwrap();
        assert_eq!(url.as_str(), "http://127.0.0.1:12345/");
        output.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn native_startup_still_has_a_deadline_and_exits_fail_immediately() {
        let (_writer, reader) = tokio::io::duplex(256);
        let started = tokio::time::Instant::now();
        let error = wait_for_server(&mut BufReader::new(reader))
            .await
            .unwrap_err();
        assert!(error.message.contains("did not start in time"));
        assert_eq!(started.elapsed(), Duration::from_secs(120));

        let (writer, reader) = tokio::io::duplex(256);
        drop(writer);
        let started = tokio::time::Instant::now();
        let error = wait_for_server(&mut BufReader::new(reader))
            .await
            .unwrap_err();
        assert!(error.message.contains("exited before starting"));
        assert_eq!(started.elapsed(), Duration::ZERO);
    }

    fn model(name: &str, variants: &[&str]) -> Value {
        json!({
            "name": name,
            "status": "active",
            "variants": variants.iter().map(|v| (v.to_string(), json!({}))).collect::<serde_json::Map<_, _>>(),
        })
    }

    #[test]
    fn one_model_under_several_providers_is_one_entry_in_connection_order() {
        let raw = json!({
            "all": [
                { "id": "opencode", "name": "OpenCode", "models": {
                    "claude-sonnet-4-5": model("Claude Sonnet 4.5", &["low", "high"]),
                    "kimi-k2": model("Kimi K2", &[]),
                } },
                { "id": "opencode-go", "name": "OpenCode Go", "models": {
                    "claude-sonnet-4.5": model("Claude Sonnet 4.5", &["high", "max"]),
                } },
                { "id": "openrouter", "name": "OpenRouter", "models": {
                    "anthropic/claude-sonnet-4.5": model("Anthropic: Claude Sonnet 4.5", &["high"]),
                } },
                { "id": "anthropic", "name": "Anthropic", "models": {
                    "claude-sonnet-4-5": model("Claude Sonnet 4.5", &["high"]),
                } },
            ],
            "default": { "opencode": "kimi-k2" },
        });
        let connected = ["opencode-go", "opencode", "openrouter"].map(String::from);
        let entries = group(&raw, &connected);
        assert_eq!(entries.len(), 2);
        // Go names no default, so the first connection that does chooses it.
        assert_eq!(entries[0]["model"], "auto/kimi-k2");
        assert_eq!(entries[0]["isDefault"], true);
        assert_eq!(entries[0]["description"], "Via OpenCode Zen");
        let sonnet = &entries[1];
        assert_eq!(sonnet["model"], "auto/claude-sonnet-4-5");
        assert_eq!(sonnet["displayName"], "Claude Sonnet 4.5");
        let routes = sonnet["routes"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| (text(r, "model"), text(r, "billing")))
            .collect::<Vec<_>>();
        // Anthropic is not connected, so it offers no route.
        assert_eq!(
            routes,
            [
                ("opencode-go/claude-sonnet-4.5", "subscription"),
                ("opencode/claude-sonnet-4-5", "credits"),
                ("openrouter/anthropic/claude-sonnet-4.5", "key"),
            ]
        );
        assert_eq!(
            sonnet["description"],
            "Via OpenCode Go, then OpenCode Zen, then OpenRouter"
        );
        // Auto can run on any route, so it offers only the level they all share.
        assert_eq!(
            sonnet["supportedReasoningEfforts"],
            json!([{ "reasoningEffort": "high", "description": "Model variant" }])
        );
    }

    #[test]
    fn auto_uses_the_active_alias_even_when_a_deprecated_name_sorts_first() {
        let providers = json!({ "data": [{ "id": "opencode", "name": "OpenCode" }] });
        let models = json!({
            "data": [
                {
                    "providerID": "opencode",
                    "id": "foo-1-2",
                    "name": "Old Foo",
                    "enabled": true,
                    "status": "deprecated",
                },
                {
                    "providerID": "opencode",
                    "id": "foo-1.2",
                    "name": "Foo 1.2",
                    "enabled": true,
                    "status": "active",
                },
            ],
        });
        let default = json!({ "providerID": "opencode", "id": "foo-1.2" });
        let raw = inventory(&providers, &models, &default);
        let entries = group(&raw, &["opencode".to_owned()]);

        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["routes"].as_array().unwrap().len(), 1);
        assert_eq!(entries[0]["hidden"], false);
        assert_eq!(entries[0]["isDefault"], true);

        let catalog = json!({ "models": entries });
        let route = lookup(&catalog, "auto/foo-1-2", "opencode").unwrap();
        assert_eq!(route["model"], "opencode/foo-1.2");
        assert_eq!(route["displayName"], "Foo 1.2");
    }

    #[test]
    fn canonical_names_ignore_provider_prefixes_and_separators() {
        assert_eq!(
            canonical("anthropic/claude-sonnet-4.5"),
            "claude-sonnet-4-5"
        );
        assert_eq!(canonical("Claude_Sonnet_4-5"), "claude-sonnet-4-5");
        assert_ne!(
            canonical("ling-3.1-flash-free"),
            canonical("ling-3.1-flash")
        );
    }

    #[test]
    fn grouped_models_place_default_first_and_newer_versions_before_older_ones() {
        let raw = json!({
            "all": [{
                "id": "opencode",
                "name": "OpenCode",
                "models": {
                    "glm-5-3": { "name": "GLM-5.3", "status": "active", "variants": {} },
                    "glm-5-4": { "name": "GLM-5.4", "status": "active", "variants": {} },
                    "gpt-5-6-luna": { "name": "GPT-5.6 Luna", "status": "active", "variants": {} },
                    "gpt-6-luna": { "name": "GPT-6 Luna", "status": "active", "variants": {} },
                    "deepseek-v4-pro": { "name": "DeepSeek V4 Pro", "status": "active", "variants": {} },
                    "deepseek-v4-1-flash": { "name": "DeepSeek V4.1 Flash", "status": "active", "variants": {} },
                    "kimi-k3": { "name": "Kimi K3", "status": "active", "variants": {} },
                    "kimi-k3-1-pro": { "name": "Kimi K3.1 Pro", "status": "active", "variants": {} },
                }
            }],
            "default": { "opencode": "gpt-5-6-luna" },
        });
        let entries = group(&raw, &["opencode".to_owned()]);
        let names = entries
            .iter()
            .map(|entry| text(entry, "displayName"))
            .collect::<Vec<_>>();
        assert_eq!(
            names,
            [
                "GPT-5.6 Luna",
                "DeepSeek V4.1 Flash",
                "DeepSeek V4 Pro",
                "GLM-5.4",
                "GLM-5.3",
                "GPT-6 Luna",
                "Kimi K3.1 Pro",
                "Kimi K3",
            ]
        );
    }
}
