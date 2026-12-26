use crate::{
    auth::{InstallationIdentity, InstallationRole, safe_equal},
    config::now,
    error::{Error, Result},
    execution::secret,
    service::Service,
    validation::uuid,
};
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    extract::{ConnectInfo, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::any,
};
use serde::Serialize;
use serde_json::Value;
use std::{
    collections::HashMap,
    net::{IpAddr, SocketAddr},
    sync::{Arc, Mutex},
};
use tower_http::compression::{
    CompressionLayer, CompressionLevel,
    predicate::{DefaultPredicate, Predicate},
};

#[derive(Clone)]
pub struct App {
    pub service: Arc<Service>,
    limits: Arc<Mutex<RateLimits>>,
    maintenance: String,
    pub toolkit: Value,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum RateLimitSubject {
    Peer(IpAddr),
    Account(String),
}

struct RateLimitWindow {
    expires: i64,
    requests: u32,
    reported: bool,
}

type RateLimits = HashMap<(RateLimitSubject, String), RateLimitWindow>;

pub async fn router(service: Arc<Service>) -> Result<Router> {
    let maintenance = secret(&service.config.data_dir, "maintenance-token").await?;
    let toolkit = if let Ok(directory) = std::env::var("CAIRN_TOOLKIT_DIR") {
        serde_json::from_slice(
            &tokio::fs::read(std::path::Path::new(&directory).join("manifest.json")).await?,
        )?
    } else {
        Value::Null
    };
    let app = App {
        service,
        maintenance,
        toolkit,
        limits: Arc::default(),
    };
    // Node and execution traffic is never compressed: it carries binary transfers whose
    // readers require the declared Content-Length, and a proxy in front of the public
    // origin may add Accept-Encoding to these machine requests.
    let internal = Router::new()
        .route(
            "/internal/nodes/native-release",
            any(crate::native::releases::download),
        )
        .route(
            "/internal/nodes/native-binary",
            any(crate::native::releases::download),
        )
        .route(
            "/internal/nodes/native-binary/macos-arm64",
            any(crate::native::releases::download),
        )
        .route(
            "/internal/nodes/native-tools",
            any(crate::native::releases::download),
        )
        .route(
            "/internal/nodes/native-tools/macos-arm64",
            any(crate::native::releases::download),
        )
        .route(
            "/internal/nodes/native-browser",
            any(crate::native::releases::download),
        )
        .route(
            "/internal/nodes/native-browser/macos-arm64",
            any(crate::native::releases::download),
        )
        .route(
            "/internal/nodes/native-host.py",
            any(crate::nodes::maintenance::downloads),
        )
        .route(
            "/internal/nodes/macos-host.py",
            any(crate::nodes::maintenance::downloads),
        )
        .route(
            "/internal/nodes/native-install.sh",
            any(crate::nodes::maintenance::downloads),
        )
        .route(
            "/internal/nodes/native-install.ps1",
            any(crate::nodes::maintenance::downloads),
        )
        .route("/internal/deployment-lease", any(lease))
        .route(
            "/internal/nodes/release",
            any(crate::nodes::maintenance::downloads),
        )
        .route(
            "/internal/nodes/install.sh",
            any(crate::nodes::maintenance::downloads),
        )
        .route(
            "/internal/nodes/host.py",
            any(crate::nodes::maintenance::downloads),
        )
        .route("/internal/nodes/{*path}", any(crate::nodes::internal))
        .route(
            "/internal/node-workspace/{*path}",
            any(crate::nodes::workspace::handle),
        )
        .route(
            "/internal/execution/{*path}",
            any(crate::nodes::transport::proxy),
        );

    Ok(Router::new()
        .route("/health", any(health))
        .route("/api/mcp", any(crate::mcp_server::handle))
        .route("/mcp-workspace", any(crate::mcp_server::handle))
        .route("/plugin-command", any(crate::plugins::handle))
        .route("/browser-profile", any(crate::browser_profiles::handle))
        .route("/mcp-installation", any(crate::mcp_server::handle))
        .route("/mcp-gateway/{id}", any(crate::mcp_server::handle))
        .route("/api/{*path}", any(api))
        .fallback(|| async { Error::unauthorized("Access this installation through the Beacon.") })
        .layer(
            CompressionLayer::new()
                .quality(CompressionLevel::Fastest)
                .compress_when(DefaultPredicate::new().and(compressible)),
        )
        .merge(internal)
        .layer(middleware::from_fn_with_state(app.clone(), security))
        .with_state(app))
}

/// Marks a response whose bytes must reach the client as stored: a deliverable
/// file keeps its Content-Length and byte ranges, so a download can resume and a
/// transfer that ends early is detected as incomplete.
#[derive(Clone, Copy)]
pub(crate) struct Uncompressed;

/// Marks a private deliverable that fits one relay frame, so the relay keeps it
/// finite even when compression removes its Content-Length.
#[derive(Clone, Copy)]
pub(crate) struct FiniteFile;

fn compressible(
    _: StatusCode,
    _: axum::http::Version,
    _: &HeaderMap,
    extensions: &axum::http::Extensions,
) -> bool {
    extensions.get::<Uncompressed>().is_none()
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}

async fn security(State(app): State<App>, mut request: Request, next: Next) -> Response {
    let path = request.uri().path().to_owned();
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map_or(IpAddr::from([127, 0, 0, 1]), |peer| peer.0.ip());
    let subject = request
        .extensions()
        .get::<InstallationIdentity>()
        .map_or_else(
            || RateLimitSubject::Peer(peer),
            |identity| RateLimitSubject::Account(identity.oauth_binding().to_owned()),
        );
    let head = request.method() == "HEAD";
    let outcome = (|| {
        check_security(
            &app,
            request.headers(),
            request.method().as_str(),
            &path,
            &subject,
        )?;
        authenticate_installation(&request)
    })();
    let mut response = match outcome {
        Ok(()) => {
            if head {
                *request.method_mut() = axum::http::Method::GET;
            }
            next.run(request).await
        }
        Err(error) => error.into_response(),
    };
    for (name, value) in [
        ("x-content-type-options", "nosniff"),
        ("referrer-policy", "same-origin"),
        ("x-frame-options", "DENY"),
        (
            "content-security-policy",
            "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self' \
            'unsafe-inline'; font-src 'self' data:; img-src 'self' data: blob:; connect-src \
            'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action \
            'self'",
        ),
    ] {
        if !response.headers().contains_key(name) {
            response
                .headers_mut()
                .insert(name, HeaderValue::from_static(value));
        }
    }
    let cache = cache_policy(&path, &response);
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static(cache));
    if head {
        *response.body_mut() = Body::empty();
    }
    response
}

fn is_dynamic(path: &str) -> bool {
    path.starts_with("/api/")
        || path == "/mcp-workspace"
        || path == "/plugin-command"
        || path == "/browser-profile"
        || path == "/mcp-installation"
        || path.starts_with("/mcp-gateway/")
        || path.starts_with("/internal/")
        || path == "/health"
}

/// Dynamic responses are never cached; the app shell revalidates; assets are cached.
fn cache_policy(path: &str, response: &Response) -> &'static str {
    if is_dynamic(path) || !response.status().is_success() {
        return "no-store";
    }
    let html = response
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.to_str().unwrap_or("").starts_with("text/html"));
    if html || ["/theme.js", "/sw.js", "/manifest.webmanifest"].contains(&path) {
        return "no-cache";
    }
    "public, max-age=3600"
}

fn is_node_traffic(path: &str) -> bool {
    path.starts_with("/internal/nodes/")
        || path.starts_with("/internal/execution/")
        || path.starts_with("/internal/node-workspace/")
}

/// Requests per minute shared across paths, with separate account reads and writes.
fn general_limit(subject: &RateLimitSubject, method: &str, path: &str) -> (&'static str, u32) {
    if is_node_traffic(path) {
        ("nodes", 100_000)
    } else if path.starts_with("/mcp-gateway/") {
        ("", 600)
    } else if matches!(subject, RateLimitSubject::Account(_)) {
        if matches!(method, "GET" | "HEAD") {
            ("reads", 300)
        } else if content_read(path) {
            // Opened activity polls while it runs; it must not use up the account's writes.
            ("content", 1200)
        } else {
            ("writes", 300)
        }
    } else {
        ("", 300)
    }
}

/// A read-only POST of a conversation's content, which a reader opens.
fn content_read(path: &str) -> bool {
    let parts: Vec<&str> = path.trim_end_matches('/').split('/').collect();
    matches!(
        parts.as_slice(),
        [
            "",
            "api",
            "chats",
            _,
            "activity" | "event-content" | "timeline-content"
        ]
    )
}

fn too_many_requests() -> Error {
    Error::too_many_requests("Too many requests. Try again later.")
}

fn rate_limit(app: &App, subject: &RateLimitSubject, method: &str, path: &str) -> Result<()> {
    let mut limits = app.limits.lock().unwrap();
    // Expiration also bounds memory used by unauthenticated clients.
    if limits.len() > 10000 {
        limits.retain(|_, window| window.expires > now());
        if limits.len() > 10000 {
            return Err(too_many_requests());
        }
    }
    let (bucket, max) = general_limit(subject, method, path);
    let buckets = std::iter::once((bucket, max, 60_000));
    for (key, max, window) in buckets {
        let entry = limits
            .entry((subject.clone(), key.to_owned()))
            .or_insert(RateLimitWindow {
                expires: now() + window,
                requests: 0,
                reported: false,
            });
        if entry.expires <= now() {
            *entry = RateLimitWindow {
                expires: now() + window,
                requests: 0,
                reported: false,
            };
        }
        entry.requests = entry.requests.saturating_add(1);
        if entry.requests > max {
            if !entry.reported {
                entry.reported = true;
                tracing::warn!(
                    bucket,
                    limit = max,
                    authenticated = matches!(subject, RateLimitSubject::Account(_)),
                    "Installation HTTP rate limit exceeded"
                );
            }
            return Err(too_many_requests());
        }
    }
    Ok(())
}

fn check_security(
    app: &App,
    headers: &HeaderMap,
    method: &str,
    path: &str,
    subject: &RateLimitSubject,
) -> Result<()> {
    let origin = url::Url::parse(&app.service.config.public_url).unwrap();
    let host = header(headers, "host");
    let authority = host
        .parse::<axum::http::uri::Authority>()
        .map_err(|_| Error::forbidden("Unexpected host."))?;
    // A node's private TLS proxy can preserve a LAN/VPN Host unrelated to
    // PUBLIC_URL. These routes authenticate their own codes, bearer tokens or
    // disk grants; Host is not a node credential. Browser Origin checks remain.
    if !is_node_traffic(path)
        && ![
            origin.host_str().unwrap_or(""),
            "localhost",
            "127.0.0.1",
            "[::1]",
        ]
        .contains(&authority.host())
    {
        return Err(Error::forbidden("Unexpected host."));
    }
    let requested = header(headers, "origin");
    if !requested.is_empty() && requested != app.service.config.public_url {
        return Err(Error::forbidden("Unexpected origin."));
    }
    rate_limit(app, subject, method, path)?;
    Ok(())
}

/// Browser credentials never authenticate an installation. Only the outbound
/// relay attaches verified in-process context; machine channels keep their own
/// credentials and remain independent of beacon-account availability.
fn authenticate_installation(request: &Request) -> Result<()> {
    let path = request.uri().path();
    let machine = path == "/health"
        || path == "/internal/deployment-lease"
        || path.starts_with("/internal/nodes/")
        || path.starts_with("/internal/node-workspace/")
        || path.starts_with("/internal/execution/")
        || path == "/mcp-workspace"
        || path == "/plugin-command"
        || path == "/browser-profile"
        || path == "/mcp-installation"
        || path.starts_with("/mcp-gateway/");
    if machine {
        return Ok(());
    }
    let identity = request
        .extensions()
        .get::<InstallationIdentity>()
        .ok_or_else(|| Error::unauthorized("Access this installation through the Beacon."))?;
    if let Some(token) = &identity.public_artifact {
        if crate::conversation_sharing::public_read(path, request.method().as_str(), token) {
            return Ok(());
        }
        if path == format!("/api/shared-artifacts/{token}")
            && crate::artifacts::sharing::public_read(path, request.method().as_str())
        {
            return Ok(());
        }
        return Err(Error::forbidden(
            "This public link only permits reading its file.",
        ));
    }
    if identity.role != InstallationRole::Owner && owner_operation(request.method().as_str(), path)
    {
        return Err(Error::forbidden(
            "Only the installation owner can manage this resource.",
        ));
    }
    Ok(())
}

/// Installation management permissions are declared here, before dispatch.
fn owner_operation(method: &str, path: &str) -> bool {
    let segments = path
        .trim_start_matches("/api/")
        .split('/')
        .collect::<Vec<_>>();
    let read = matches!(method, "GET" | "HEAD");
    match segments.as_slice() {
        // Members read resources through an agent they may use and poll those reads;
        // the plugin capability refuses them everything else.
        ["plugins", _, "connections", _, "resources"]
        | ["plugins", _, "connections", _, "resources", "ancestors"]
        | ["plugins", "resources" | "packages", "operations", _]
            if read =>
        {
            false
        }
        // Storage configuration lives under nodes; credentials also include
        // MCP connection flows and plugin instances, with their sign-ins and sources.
        [
            "nodes" | "accounts" | "plugins" | "mcps" | "settings" | "audit" | "agent-avatars",
            ..,
        ] => true,
        ["agents"] | ["agents", _, "avatar"] => !read,
        // Checking a skill source reads it through the owner's plugin instance.
        ["skills", _, _, "source", ..] => true,
        ["skills" | "projects", ..] => !read,
        ["agents", ..] => true,
        [
            "task-authors" | "notification-recipients" | "provider-webhooks",
            ..,
        ] => true,
        ["chats", _, "artifacts", _, "visibility"] => !read,
        ["chats", _, "share" | "delete-artifacts" | "live"] => true,
        _ => false,
    }
}

pub struct Input {
    pub method: String,
    pub path: String,
    pub query: HashMap<String, String>,
    pub headers: HeaderMap,
    pub body: Value,
    pub identity: Option<InstallationIdentity>,
}

impl Input {
    pub async fn read(request: Request) -> Result<Self> {
        Self::read_with_heartbeat_limit(request, false).await
    }

    pub(crate) async fn read_authenticated_node_heartbeat(request: Request) -> Result<Self> {
        Self::read_with_heartbeat_limit(request, true).await
    }

    async fn read_with_heartbeat_limit(request: Request, authenticated: bool) -> Result<Self> {
        let (parts, body) = request.into_parts();
        let query = serde_urlencoded::from_str(parts.uri.query().unwrap_or(""))
            .map_err(|_| Error::bad("Invalid query parameters."))?;
        let path = parts.uri.path();
        let large = path.ends_with("/result") || path.ends_with("/mcp");
        let skill_batch = parts.method == "POST"
            && matches!(
                path.split('/').collect::<Vec<_>>().as_slice(),
                ["", "api", "skills", _, _, "bundle"]
            );
        let limit =
            if authenticated && path == "/internal/nodes/heartbeat" && parts.method == "POST" {
                // The bounded native report can carry several 4,096-entry maps.
                4 * 1024 * 1024
            } else if path.starts_with("/internal/node-workspace/") && large {
                2_000_000
            } else if path == "/api/plugins/packages" && parts.method == "POST" {
                cairn_plugin_api::MAX_FRAME_BYTES
            } else if (parts.method == "POST"
                && matches!(path, "/api/hook-rules" | "/api/hook-rules/validate"))
                || (parts.method == "PUT" && path.starts_with("/api/hook-rules/"))
            {
                crate::rules::validation::MAX_RULE_WRITE_BYTES
            } else if path == "/browser-profile" {
                // Bounded to match mcps/channel.rs's 1 MB remote-node relay frame limit.
                1_000_000
            } else if skill_batch
                || path == "/api/skills/stage"
                || path.ends_with("/avatar/upload")
                || matches!(path, "/api/mcp" | "/mcp-installation")
            {
                // Batch skill moves and base64 avatar uploads use the existing bounded transport limit.
                cairn_protocol::MAX_BODY
            } else {
                150000
            };
        let bytes = to_bytes(body, limit)
            .await
            .map_err(|_| Error::too_large("Request body is too large."))?;
        let body = if bytes.is_empty() {
            Value::Null
        } else if header(&parts.headers, "content-type")
            .starts_with("application/x-www-form-urlencoded")
        {
            serde_json::to_value(
                serde_urlencoded::from_bytes::<HashMap<String, String>>(&bytes)
                    .map_err(|_| Error::bad("Invalid form body."))?,
            )?
        } else {
            serde_json::from_slice(&bytes).map_err(|_| Error::bad("Invalid JSON body."))?
        };
        Ok(Self {
            method: parts.method.to_string(),
            path: parts.uri.path().to_owned(),
            query,
            headers: parts.headers,
            body,
            identity: parts.extensions.get::<InstallationIdentity>().cloned(),
        })
    }

    pub fn number(&self, name: &str, default: i64, min: i64, max: i64) -> Result<i64> {
        let n = self
            .query
            .get(name)
            .map(|n| {
                n.parse::<i64>()
                    .map_err(|_| Error::bad("Invalid numeric parameter."))
            })
            .transpose()?
            .unwrap_or(default);
        if n < min || n > max {
            return Err(Error::bad(
                "Numeric parameter is outside the permitted range.",
            ));
        }
        Ok(n)
    }

    pub fn string(&self, name: &str, max: usize) -> Result<&str> {
        let text = self.body[name]
            .as_str()
            .ok_or_else(|| Error::bad(format!("{name}: expected text")))?;
        if text.chars().count() > max {
            return Err(Error::bad(format!("{name}: text is too long")));
        }
        Ok(text)
    }

    pub fn boolean(&self, name: &str) -> Result<bool> {
        self.body[name]
            .as_bool()
            .ok_or_else(|| Error::bad(format!("{name}: expected a boolean")))
    }
}

#[derive(Serialize)]
struct Execution {
    backend: &'static str,
    ready: bool,
}

#[derive(Serialize)]
struct Tools {
    codex: Option<String>,
    gh: Option<String>,
    claude: Option<String>,
    opencode: Option<String>,
    antigravity: Option<String>,
    patchright: Option<String>,
    chrome: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Health<'a> {
    status: &'static str,
    commit: String,
    runtime_id: String,
    base_image: Option<String>,
    tools: Tools,
    toolkit: &'a Value,
    execution: Execution,
    active_runs: usize,
    maintenance: bool,
}

fn env(key: &str) -> Option<String> {
    std::env::var(key).ok()
}

/// The Firecracker runner is ready when it reports this release's runtime.
async fn runner_ready(app: &App) -> bool {
    let response = app
        .service
        .http
        .get(format!("{}/health", app.service.config.runner_url))
        .timeout(std::time::Duration::from_secs(2))
        .send()
        .await;
    let Ok(response) = response else {
        return false;
    };
    if !response.status().is_success() {
        return false;
    }
    let Ok(health) = response.json::<Value>().await else {
        return false;
    };
    let runtime = env("APP_RUNTIME_ID").unwrap_or_else(|| "development".into());
    health["backend"] == "firecracker" && health["status"] == "ok" && health["runtimeId"] == runtime
}

async fn health(State(app): State<App>, request: Request) -> Result<Response> {
    if !["GET", "HEAD"].contains(&request.method().as_str()) {
        return Err(Error::method_not_allowed("Method not allowed."));
    }
    let commit = env("APP_COMMIT").unwrap_or_else(|| "development".into());
    let active_runs = app.service.worker.active.lock().await.len();
    let execution = if app.service.config.runner_url.is_empty() {
        Execution {
            backend: "local",
            ready: true,
        }
    } else {
        Execution {
            backend: "firecracker",
            ready: runner_ready(&app).await,
        }
    };
    let status = if execution.ready {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    };
    let body = Health {
        status: "ok",
        runtime_id: env("APP_RUNTIME_ID").unwrap_or_else(|| commit.clone()),
        commit,
        base_image: env("APP_BASE_IMAGE"),
        tools: Tools {
            codex: env("APP_CODEX_VERSION"),
            gh: env("APP_GH_VERSION"),
            claude: env("APP_CLAUDE_VERSION"),
            opencode: env("APP_OPENCODE_VERSION"),
            antigravity: env("APP_ANTIGRAVITY_VERSION"),
            patchright: env("APP_PATCHRIGHT_VERSION"),
            chrome: env("APP_CHROME_VERSION"),
        },
        toolkit: &app.toolkit,
        execution,
        active_runs,
        maintenance: app.service.store.kv("deployment-lease").await?.is_some(),
    };
    Ok((status, Json(body)).into_response())
}

async fn lease(State(app): State<App>, request: Request) -> Result<Json<Value>> {
    let input = Input::read(request).await?;
    if !["POST", "DELETE"].contains(&input.method.as_str()) {
        return Err(Error::method_not_allowed("Method not allowed."));
    }
    if !safe_equal(
        header(&input.headers, "authorization"),
        &format!("Bearer {}", app.maintenance),
    ) {
        return Err(Error::unauthorized("Invalid maintenance credential."));
    }
    let owner = input.string("owner", 100)?.to_owned();
    uuid(&owner)?;
    let release = input.method == "DELETE";
    Ok(Json(
        app.service
            .worker
            .deployment_lease(&app.service, owner, release)
            .await?,
    ))
}

/// A request left for the next router stage.
enum Route {
    Done(Response),
    Next(Request),
}

/// Routes that read the raw request body or stream their response.
async fn raw_route(app: &App, path: &str, request: Request) -> Result<Route> {
    let s = &app.service;
    let segments: Vec<_> = path.split('/').collect();
    let response = match segments.as_slice() {
        ["", "api", "agents", agent, "avatar"] => {
            crate::agent_avatars::http(s, agent, request).await?
        }
        ["", "api", "shared-conversations", token] => {
            crate::conversation_sharing::http(s, token, None, request).await?
        }
        [
            "",
            "api",
            "shared-conversations",
            token,
            "artifacts",
            artifact,
        ] => crate::conversation_sharing::http(s, token, Some(artifact), request).await?,
        ["", "api", "shared-artifacts", token] => {
            crate::artifacts::sharing::http(s, token, request).await?
        }
        ["", "api", "skills", "uploads"] => {
            if request.method() != "POST" {
                return Err(Error::method_not_allowed("Method not allowed."));
            }
            let identity = request
                .extensions()
                .get::<InstallationIdentity>()
                .ok_or_else(|| Error::unauthorized("A verified identity is required."))?;
            let context = crate::capabilities::ResumeContext::identity(identity);
            let limit = crate::skills::bundle::UPLOAD_BYTES;
            let bytes = tokio::time::timeout(
                std::time::Duration::from_secs(60),
                to_bytes(request.into_body(), limit),
            )
            .await
            .map_err(|_| Error::timeout("Upload timed out."))?
            .map_err(|_| {
                Error::too_large(format!("Uploads are limited to {} MiB.", limit >> 20))
            })?;
            let authority =
                crate::skills::lifecycle::Authority::new(s, context, "manage", false).await?;
            axum::Json(crate::capabilities::stage_resource_upload(s, &bytes, authority).await?)
                .into_response()
        }
        ["", "api", "chats", chat, "attachments", id] => {
            let chat = resolve_chat_id(s, chat).await?;
            if !matches!(request.method(), &Method::GET | &Method::HEAD) {
                let identity = request.extensions().get::<InstallationIdentity>();
                crate::agent_access::authorize_upload(s, identity, &chat).await?;
            }
            s.attachment_http(&chat, id, request).await?
        }
        ["", "api", "chats", chat, "attachments", id, "stream"]
            if request.method() == Method::GET =>
        {
            let chat = resolve_chat_id(s, chat).await?;
            s.attachment_http(&chat, id, request).await?
        }
        ["", "api", "chats", chat, "live"] if request.method() == Method::POST => {
            let input = Input::read(request).await?;
            let chat = resolve_chat_id(s, chat).await?;
            if input.body["chatId"] != chat {
                return Err(Error::bad("The conversation ID must match the path."));
            }
            let context = crate::capabilities::ResumeContext::http(&input)?;
            Json(crate::live_sessions::manage(s, context, input.body).await?).into_response()
        }
        // Like visibility, deletion manages stored files even when the
        // conversation's agent or native execution node is no longer available.
        ["", "api", "chats", chat, "delete-artifacts"] if request.method() == Method::POST => {
            let input = Input::read(request).await?;
            let chat = resolve_chat_id(s, chat).await?;
            if input.body["chatId"] != chat {
                return Err(Error::bad("The conversation ID must match the path."));
            }
            let context = crate::capabilities::ResumeContext::http(&input)?;
            let result = crate::capabilities::artifact_operation("delete_chat_artifacts")
                .unwrap()
                .invoke(s, input.body, context)
                .await?;
            Json(result).into_response()
        }
        [
            "",
            "api",
            "chats",
            chat,
            "artifacts",
            artifact,
            "visibility",
        ] => {
            let chat = resolve_chat_id(s, chat).await?;
            let active = chat.clone();
            s.store
                .read(move |db| crate::conversation_lifecycle::require_active_run(db, &active))
                .await?;
            set_artifact_visibility(s, &chat, artifact, request).await?
        }
        ["", "api", "chats", chat, "artifacts", rest @ ..] if rest.len() <= 1 => {
            let chat = resolve_chat_id(s, chat).await?;
            let active = chat.clone();
            s.store
                .read(move |db| crate::conversation_lifecycle::require_active_run(db, &active))
                .await?;
            crate::artifacts::http(s, &chat, rest.first().copied(), request).await?
        }
        ["", "api", "chats", "stream"] => {
            crate::live::http(s.clone(), "", Input::read(request).await?).await?
        }
        ["", "api", "chats", id, "stream"] => {
            let input = Input::read(request).await?;
            let id = resolve_chat_id(s, id).await?;
            crate::live::http(s.clone(), &id, input).await?
        }
        _ => return Ok(Route::Next(request)),
    };
    Ok(Route::Done(response))
}

async fn set_artifact_visibility(
    s: &Service,
    run: &str,
    artifact: &str,
    request: Request,
) -> Result<Response> {
    if request.method() != "PUT" {
        return Err(Error::method_not_allowed("Method not allowed."));
    }
    let input = Input::read(request).await?;
    let visibility = crate::artifacts::sharing::visibility(&input.body)?;
    let result = crate::artifacts::sharing::set(s, run, artifact, visibility, None).await?;
    Ok(Json(result).into_response())
}

/// Resolve conversation aliases without changing internal UUID identities.
async fn resolve_chat_id(service: &Service, key: &str) -> Result<String> {
    if uuid(key).is_ok() {
        return Ok(key.to_owned());
    }
    let slug = key.to_owned();
    service
        .store
        .read(move |db| crate::error::required(db.chat_id_for_slug(&slug)?, "Chat not found"))
        .await
}

async fn api(State(app): State<App>, request: Request) -> Result<Response> {
    let path = request.uri().path().to_owned();
    let request = match raw_route(&app, &path, request).await? {
        Route::Done(response) => return Ok(response),
        Route::Next(request) => request,
    };
    let mut input = Input::read(request).await?;
    let s = &app.service;
    if let Some(rest) = input.path.strip_prefix("/api/chats/") {
        let (key, tail) = rest.split_once('/').unwrap_or((rest, ""));
        if key != "stream" && uuid(key).is_err() {
            let id = resolve_chat_id(s, key).await?;
            input.path = if tail.is_empty() {
                format!("/api/chats/{id}")
            } else {
                format!("/api/chats/{id}/{tail}")
            };
        }
    }

    Ok(Json(crate::api::dispatch(s, &input).await?).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opened_content_reads_do_not_use_the_accounts_writes() {
        let account = RateLimitSubject::Account("account".into());
        for path in [
            "/api/chats/c/activity",
            "/api/chats/c/event-content",
            "/api/chats/c/timeline-content",
        ] {
            assert_eq!(general_limit(&account, "POST", path), ("content", 1200));
        }
        for path in [
            "/api/chats/c/messages",
            "/api/chats/c/activity/x",
            "/api/x/c/activity",
        ] {
            assert_eq!(general_limit(&account, "POST", path), ("writes", 300));
        }
    }
}
