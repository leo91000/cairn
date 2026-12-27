use crate::{
    error::{Error, Result},
    mcps::{
        ConnectionGuard,
        record::{AuthKind, McpSecrets, McpServer},
    },
    network,
    process::{Environment, command},
    rpc::{
        Session,
        jsonrpc::{Frame, METHOD_NOT_FOUND, Message},
    },
    service::Service,
    validation::{encoded_size, text},
};
use reqwest::{
    Method,
    header::{HeaderMap, HeaderValue, WWW_AUTHENTICATE},
};
use serde_json::{Map, Value, json};
use std::{collections::HashSet, sync::Arc, time::Duration};
use tokio::time::{Instant, timeout_at};

pub const MODERN: &str = "2026-07-28";
const ADVERTISED_LEGACY_NEGOTIATION_LIMIT: Duration = Duration::from_secs(2);

/// Every supported protocol version, newest first. The others use `initialize`.
pub const VERSIONS: &[&str] = &[
    MODERN,
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
];

/// Offered to servers without the modern protocol, and chosen for legacy clients.
pub const LEGACY: &str = "2025-11-25";
const MAX_TOOLS: usize = 1000;
pub(crate) const MAX_CATALOG_BYTES: usize = 1024 * 1024;
pub(crate) const MAX_CATALOG_PAGES: usize = 64;
const UPSTREAM_ACCESS_DENIED: &str = "mcp-upstream-access-denied";

pub(crate) fn upstream_access_denied(error: &Error) -> bool {
    error.code.as_deref() == Some(UPSTREAM_ACCESS_DENIED)
}

pub fn client_info() -> Value {
    json!({
        "name": "cairn-mcp-client",
        "version": env!("CARGO_PKG_VERSION")
    })
}

/// Request `_meta` that replaces the `initialize` handshake in the modern protocol.
pub fn modern_meta() -> Map<String, Value> {
    Map::from_iter([
        (
            "io.modelcontextprotocol/protocolVersion".to_owned(),
            MODERN.into(),
        ),
        (
            "io.modelcontextprotocol/clientInfo".to_owned(),
            client_info(),
        ),
        (
            "io.modelcontextprotocol/clientCapabilities".to_owned(),
            json!({}),
        ),
    ])
}

fn unsupported_version() -> Error {
    Error::bad_gateway("No supported MCP protocol version.")
}

// Management and transport effects carry the same local/live proof.
pub(crate) use crate::authorization::Authorization;

pub struct Client {
    authorization: Authorization,
    transport: Transport,
    pub capabilities: Value,
    /// Set on a successful negotiation response, even if it omitted `serverInfo`.
    pub server_info: Option<Value>,
    protocol: String,
    sequence: u64,
}

enum Transport {
    Stdio(Session),
    Http(HttpTransport),
}

struct HttpTransport {
    url: String,
    allow_private: bool,
    bearer: String,
    session: Option<String>,
    response_budget: Option<usize>,
    on_access_denied: Option<DenialCallback>,
    auth_challenge: Option<HeaderMap>,
    catalogue_credential: Option<CatalogueCredential>,
}

type DenialCallback = Box<dyn Fn() + Send + Sync>;

fn report_access_denied(handler: &Option<DenialCallback>, status: u16) {
    if matches!(status, 401 | 403)
        && let Some(handler) = handler
    {
        handler();
    }
}

#[derive(Clone, Copy)]
pub(crate) struct CatalogueCredential {
    pub(crate) fingerprint: Option<blake3::Hash>,
    pub(crate) expires_at: Option<i64>,
}

pub(crate) struct DiscoveredCatalogue {
    pub(crate) tools: Vec<Value>,
    pub(crate) publication: Option<crate::mcp_server::gateway_catalog::CataloguePublication>,
}

impl Client {
    pub(crate) fn catalogue_publication(
        &self,
        s: &Service,
        server: &McpServer,
    ) -> Option<crate::mcp_server::gateway_catalog::CataloguePublication> {
        match &self.transport {
            Transport::Http(http) => http.catalogue_credential.map(|credential| {
                s.mcps
                    .gateway_catalogs
                    .register(&server.id, server.revision, credential)
            }),
            Transport::Stdio(_) => None,
        }
    }

    /// Connects with the stored credentials, refreshing OAuth tokens that expired
    /// or that the server rejects.
    pub async fn connect_server(s: &Service, server: &McpServer) -> Result<Self> {
        let guard = s.mcps.lock(&server.id).await;
        Self::connect_authorized(s, server, Authorization::default(), &guard).await
    }

    pub(crate) async fn connect_server_live(
        s: &Service,
        server: &McpServer,
        authority: crate::capabilities::plugin_packages::Authority,
        guard: &ConnectionGuard,
    ) -> Result<Self> {
        // Agent startup can request several catalogues at once. Do not replay a
        // rejected refresh token on every request. Explicit tests can still retry.
        if server.uses_oauth() && server.error == crate::mcp_oauth::REFRESH_REJECTED {
            return Err(Error::unauthorized(crate::mcp_oauth::REFRESH_REJECTED));
        }
        Self::connect_authorized(s, server, Authorization::live(s, authority), guard).await
    }

    /// Background discovery owns a credential snapshot. Refreshing OAuth is
    /// left to live requests, which serialize the exchange and its commit.
    pub(crate) async fn begin_catalog_refresh(
        s: &Service,
        server: &McpServer,
        authorize: Authorization,
        deadline: Instant,
        response_budget: usize,
        on_access_denied: Option<DenialCallback>,
    ) -> Result<Self> {
        if !server.is_http() {
            return Err(Error::bad("Background catalogue discovery requires HTTP."));
        }
        timeout_at(deadline, async {
            authorize.recheck().await?;
            let secrets = s.mcps.server_secrets(s, &server.id).await?;
            let mut transport = Self::transport(s, server, &secrets, &authorize).await?;
            if let Transport::Http(http) = &mut transport {
                http.response_budget = Some(response_budget);
                http.on_access_denied = on_access_denied;
            }
            Ok::<_, Error>(Self::new(transport, MODERN, authorize))
        })
        .await
        .map_err(|_| Error::timeout("MCP catalogue connection timed out."))?
    }

    pub(crate) async fn negotiate_http(&mut self) -> Result<()> {
        if !self.probe_modern().await? {
            self.negotiate_legacy_http().await?;
        }
        Ok(())
    }

    async fn negotiate_legacy_http(&mut self) -> Result<()> {
        if self.has_advertised_oauth() {
            // Retain the modern response's OAuth metadata even if legacy initialize stalls.
            tokio::time::timeout(
                ADVERTISED_LEGACY_NEGOTIATION_LIMIT,
                self.open_legacy_session(),
            )
            .await
            .map_err(|_| Error::gateway_timeout("MCP legacy initialization timed out."))?
        } else {
            self.open_legacy_session().await
        }
    }

    async fn connect_authorized(
        s: &Service,
        server: &McpServer,
        authorize: Authorization,
        guard: &ConnectionGuard,
    ) -> Result<Self> {
        let authorize = authorize.for_service(s);
        if let Some(client) = Self::connect_current(s, server, authorize.clone()).await? {
            return Ok(client);
        }

        // A provider can consume a single-use refresh token even if the caller
        // stops waiting. Keep the lock and the original authorization through
        // the commit, then let only a still-live caller open a session.
        let rotation = {
            let service = s.clone();
            let server = server.clone();
            let authorize = authorize.clone();
            let guard = guard.clone();
            tokio::spawn(async move {
                let _guard = guard;
                crate::mcp_oauth::refresh_authorized(&service, &server, authorize).await
            })
        };
        rotation.await.map_err(Error::internal)??;

        let (secrets, credentials) = s.mcps.server_credentials(s, &server.id).await?;
        authorize.recheck().await?;
        Self::open(s, server, &secrets, credentials, authorize).await
    }

    pub(crate) fn sent_bearer(&self) -> bool {
        matches!(&self.transport, Transport::Http(http) if !http.bearer.is_empty())
    }

    /// Connects with the stored credentials as they are. Answers `None` when they
    /// need an OAuth renewal, which only the holder of the connection's lock does.
    pub(crate) async fn connect_current(
        s: &Service,
        server: &McpServer,
        authorize: Authorization,
    ) -> Result<Option<Self>> {
        let authorize = authorize.for_service(s);
        let (secrets, credentials) = s.mcps.server_credentials(s, &server.id).await?;
        let refreshable = server.uses_oauth() && !secrets.refresh_token().is_empty();
        let expired = secrets
            .token_expires_at
            .is_some_and(|time| time <= crate::config::now());
        if refreshable && expired {
            return Ok(None);
        }

        authorize.recheck().await?;
        match Self::open(s, server, &secrets, credentials, authorize).await {
            Err(error) if refreshable && error.is_unauthorized() => Ok(None),
            result => result.map(Some),
        }
    }

    /// Connects, reads the tool catalog and disconnects.
    pub(crate) async fn list_tools_live(
        s: &Service,
        server: &McpServer,
        authorize: Authorization,
        guard: &ConnectionGuard,
    ) -> Result<DiscoveredCatalogue> {
        let authorize = authorize.for_service(s);
        let mut client = Self::connect_authorized(s, server, authorize.clone(), guard).await?;
        authorize.recheck().await?;
        let publication = client.catalogue_publication(s, server);
        let tools = client.discover().await;
        client.close().await;
        authorize.recheck().await?;
        Ok(DiscoveredCatalogue {
            tools: tools?,
            publication,
        })
    }

    fn new(transport: Transport, protocol: &str, authorization: Authorization) -> Self {
        Self {
            authorization,
            transport,
            capabilities: json!({}),
            server_info: None,
            protocol: protocol.into(),
            sequence: 0,
        }
    }

    fn is_stdio(&self) -> bool {
        matches!(self.transport, Transport::Stdio(_))
    }

    async fn open(
        s: &Service,
        server: &McpServer,
        secrets: &McpSecrets,
        credentials: Option<blake3::Hash>,
        authorization: Authorization,
    ) -> Result<Self> {
        let mut transport = Self::transport(s, server, secrets, &authorization).await?;
        if let Transport::Http(http) = &mut transport {
            http.catalogue_credential = Some(CatalogueCredential {
                fingerprint: credentials,
                expires_at: if server.uses_oauth() {
                    secrets.token_expires_at
                } else {
                    None
                },
            });
            let mcps = Arc::clone(&s.mcps);
            let (id, revision) = (server.id.clone(), server.revision);
            http.on_access_denied = Some(Box::new(move || {
                mcps.gateway_catalogs
                    .invalidate_matching(&id, revision, credentials);
            }));
        }
        Self::new(transport, MODERN, authorization)
            .negotiate(s, server, secrets)
            .await
    }

    /// Opens an HTTP client that never uses stored credentials and keeps auth
    /// challenges from the upstream requests it makes.
    pub(crate) fn anonymous(server: &McpServer, authorize: Authorization) -> Result<Self> {
        if !server.is_http() {
            return Err(Error::bad("Anonymous inspection requires HTTP."));
        }
        let mut http = HttpTransport::new(server, "");
        http.auth_challenge = Some(HeaderMap::new());
        http.response_budget = Some(MAX_CATALOG_BYTES);
        Ok(Self::new(Transport::Http(http), MODERN, authorize))
    }

    pub(crate) fn auth_challenge(&self) -> Option<&HeaderMap> {
        match &self.transport {
            Transport::Http(http) => http.auth_challenge.as_ref(),
            Transport::Stdio(_) => None,
        }
    }

    pub(crate) fn has_advertised_oauth(&self) -> bool {
        self.auth_challenge()
            .is_some_and(crate::mcp_oauth::has_oauth_advertisement)
    }

    pub(crate) fn take_auth_challenge(&mut self) -> HeaderMap {
        match &mut self.transport {
            Transport::Http(http) => http.auth_challenge.take().unwrap_or_default(),
            Transport::Stdio(_) => HeaderMap::new(),
        }
    }

    async fn negotiate(
        mut self,
        s: &Service,
        server: &McpServer,
        secrets: &McpSecrets,
    ) -> Result<Self> {
        match self.probe_modern().await {
            Ok(true) => Ok(self),
            Ok(false) => self.initialize_legacy(s, server, secrets).await,
            Err(error) => {
                self.close().await;
                Err(error)
            }
        }
    }

    /// True when the modern session is ready, false when legacy negotiation
    /// is appropriate for this transport and response.
    async fn probe_modern(&mut self) -> Result<bool> {
        match self.request("server/discover", json!({})).await {
            Ok(discovery) => {
                let modern = discovery["supportedVersions"]
                    .as_array()
                    .is_some_and(|versions| versions.iter().any(|v| v == MODERN));
                if !modern {
                    return Err(unsupported_version());
                }
                self.capabilities = discovery["capabilities"].clone();
                self.server_info =
                    Some(discovery["_meta"]["io.modelcontextprotocol/serverInfo"].clone());
                Ok(true)
            }
            Err(error) if [401, 403].contains(&error.status) || upstream_access_denied(&error) => {
                Err(error)
            }
            Err(error) if [400, 405, 501].contains(&error.status) || self.is_stdio() => Ok(false),
            Err(error) => Err(error),
        }
    }

    async fn initialize_legacy(
        self,
        s: &Service,
        server: &McpServer,
        secrets: &McpSecrets,
    ) -> Result<Self> {
        // Command servers may exit on the unknown modern probe: restart them.
        let mut client = if self.is_stdio() {
            let authorization = self.authorization.clone();
            self.close().await;
            Self::new(
                Self::transport(s, server, secrets, &authorization).await?,
                LEGACY,
                authorization,
            )
        } else {
            self
        };
        client.open_legacy_session().await?;
        Ok(client)
    }

    async fn open_legacy_session(&mut self) -> Result<()> {
        self.protocol = LEGACY.into();
        let params = json!({
            "protocolVersion": LEGACY,
            "capabilities": {},
            "clientInfo": client_info(),
        });
        let result = self.request("initialize", params).await?;
        let version = text(&result, "protocolVersion");
        if !VERSIONS[1..].contains(&version) {
            return Err(unsupported_version());
        }
        self.protocol = version.into();
        self.capabilities = result["capabilities"].clone();
        self.server_info = Some(result["serverInfo"].clone());
        let advertised = self.has_advertised_oauth();
        let notification = self.notify("notifications/initialized", json!({}));
        if advertised {
            // A successful initialize can publish the first usable OAuth advertisement.
            tokio::time::timeout(ADVERTISED_LEGACY_NEGOTIATION_LIMIT, notification)
                .await
                .map_err(|_| Error::gateway_timeout("MCP legacy notification timed out."))?
        } else {
            notification.await
        }
    }

    async fn transport(
        s: &Service,
        server: &McpServer,
        secrets: &McpSecrets,
        authorization: &Authorization,
    ) -> Result<Transport> {
        if server.is_http() {
            let bearer = match server.auth {
                AuthKind::Bearer => secrets.token(),
                AuthKind::OAuth => secrets.access_token(),
                AuthKind::None => "",
            };
            return Ok(Transport::Http(HttpTransport::new(server, bearer)));
        }
        let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into());
        let env = Environment::from([
            ("HOME".into(), s.config.home.to_string_lossy().into_owned()),
            ("PATH".into(), path),
        ]);
        let mut env = crate::toolkit::environment(&s.config.home, env).await?;
        if let Some(secrets) = &secrets.env {
            env.extend(secrets.clone());
        }
        let command = command(&server.command, &server.args, &env, Some(&s.config.home));
        authorization.recheck().await?;
        Ok(Transport::Stdio(
            Session::spawn_with_protocol(command, true).await?,
        ))
    }

    fn is_modern(&self) -> bool {
        self.protocol == MODERN
    }

    fn with_meta(&self, params: Value) -> Value {
        let mut params = if params.is_object() {
            params
        } else {
            json!({})
        };

        // Forwarded handshake metadata describes the caller's session with Cairn,
        // not this upstream session; a legacy server rejects a mismatched version.
        let handshake = modern_meta();
        if let Some(meta) = params.get_mut("_meta").and_then(Value::as_object_mut) {
            meta.retain(|key, _| !handshake.contains_key(key));
        }

        if self.is_modern() {
            let meta = &mut params["_meta"];
            if !meta.is_object() {
                *meta = json!({});
            }
            if let Some(meta) = meta.as_object_mut() {
                meta.extend(handshake);
            }
        }
        params
    }

    pub async fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        self.authorization.recheck().await?;
        let params = self.with_meta(params);
        let result = match &mut self.transport {
            Transport::Stdio(session) => session.request(method, params).await,
            Transport::Http(http) => {
                self.sequence += 1;
                http.request(self.sequence, &self.protocol, method, params)
                    .await
            }
        };
        self.authorization.recheck().await?;
        result
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        self.authorization.recheck().await?;
        match &mut self.transport {
            Transport::Stdio(session) => session.rpc.notify(method, params).await,
            Transport::Http(http) => http.notify(&self.protocol, method, params).await,
        }
    }

    pub async fn discover(&mut self) -> Result<Vec<Value>> {
        self.discover_tools(None).await
    }

    pub(crate) async fn discover_catalog(
        &mut self,
        bytes: usize,
        pages: usize,
    ) -> Result<Vec<Value>> {
        self.discover_tools(Some((bytes, pages))).await
    }

    pub(crate) async fn discover_anonymous(&mut self) -> Result<Vec<Value>> {
        self.discover_catalog(MAX_CATALOG_BYTES, MAX_CATALOG_PAGES)
            .await
    }

    async fn discover_tools(&mut self, mut budget: Option<(usize, usize)>) -> Result<Vec<Value>> {
        if self.capabilities.get("tools").is_none() {
            return Ok(vec![]);
        }
        let mut tools = Vec::new();
        let mut cursors = HashSet::new();
        let mut cursor = Value::Null;
        loop {
            if let Some((_, pages)) = &mut budget {
                *pages = pages.checked_sub(1).ok_or_else(|| {
                    Error::too_large("MCP catalogue exceeds the background page limit.")
                })?;
            }
            let params = if cursor.is_null() {
                json!({})
            } else {
                json!({ "cursor": cursor })
            };
            let page = self.request("tools/list", params).await?;
            if let Some((bytes, _)) = &mut budget {
                *bytes = bytes.checked_sub(encoded_size(&page)?).ok_or_else(|| {
                    Error::too_large("MCP catalogue exceeds the background byte limit.")
                })?;
            }
            let Some(batch) = page["tools"].as_array() else {
                return Err(Error::bad_gateway(
                    "MCP server returned an invalid tool catalog.",
                ));
            };
            cursor = page["nextCursor"].clone();
            let repeated = !cursor.is_null() && !cursors.insert(cursor.to_string());
            if tools.len().saturating_add(batch.len()) > MAX_TOOLS || repeated {
                return Err(Error::bad_gateway(
                    "Tool catalog is too large or has an invalid cursor.",
                ));
            }
            tools.extend(batch.iter().cloned());
            if cursor.is_null() {
                return Ok(tools);
            }
        }
    }

    pub async fn close(self) {
        match self.transport {
            Transport::Stdio(session) => session.close().await,
            Transport::Http(http) => {
                if http.session.is_some() && self.authorization.recheck().await.is_err() {
                    // Revocation also fences best-effort remote session cleanup.
                    return;
                }
                http.close(&self.protocol).await;
            }
        }
    }

    pub(crate) async fn close_catalog_refresh(self) {
        let _ = tokio::time::timeout(Duration::from_secs(5), self.close()).await;
    }
}

fn check_status(status: u16) -> Result<()> {
    match status {
        200..=299 => Ok(()),
        401 => Err(Error::coded(
            401,
            UPSTREAM_ACCESS_DENIED,
            "Sign in to connect this server.",
        )),
        403 => Err(Error::coded(
            502,
            UPSTREAM_ACCESS_DENIED,
            "MCP request failed.",
        )),
        400 | 405 => Err(Error::new(status, "MCP protocol negotiation failed.")),
        _ => Err(Error::bad_gateway("MCP request failed.")),
    }
}

fn response_result(reply: &Value, id: u64) -> Result<Value> {
    if reply["id"] != id {
        return Err(Error::bad_gateway("MCP response identifier mismatch."));
    }
    if !reply["error"].is_null() {
        let status = if reply["error"]["code"] == METHOD_NOT_FOUND {
            501
        } else {
            502
        };
        return Err(Error::new(
            status,
            "MCP server could not complete the request.",
        ));
    }
    Ok(reply["result"].clone())
}

impl HttpTransport {
    fn new(server: &McpServer, bearer: &str) -> Self {
        Self {
            url: server.url.clone(),
            allow_private: server.allow_private_network,
            bearer: bearer.into(),
            session: None,
            response_budget: None,
            on_access_denied: None,
            auth_challenge: None,
            catalogue_credential: None,
        }
    }

    fn headers(&self, protocol: &str) -> Result<HeaderMap> {
        headers(&self.bearer, protocol, self.session.as_deref())
    }

    async fn post(
        &mut self,
        headers: HeaderMap,
        frame: &Frame,
        legacy_initialize: bool,
    ) -> Result<network::Response> {
        let body = serde_json::to_vec(frame)?;
        let session = &mut self.session;
        let on_access_denied = &self.on_access_denied;
        let auth_challenge = &mut self.auth_challenge;
        let discovering = matches!(
            &frame.message,
            Message::Request { method, .. } if matches!(method.as_str(), "server/discover" | "initialize")
        );
        let response = network::fetch_with_response_limit(
            &self.url,
            Method::POST,
            headers,
            Some(body),
            self.allow_private,
            self.response_budget,
            |status, headers| {
                report_access_denied(on_access_denied, status);
                if (matches!(status, 401 | 403) || (discovering && (200..300).contains(&status)))
                    && headers.contains_key(WWW_AUTHENTICATE)
                    && let Some(challenge) = auth_challenge
                {
                    let mut observed = HeaderMap::new();
                    for value in headers.get_all(WWW_AUTHENTICATE) {
                        observed.append(WWW_AUTHENTICATE, value.clone());
                    }
                    // A protected request may return only a realm after discovery advertised
                    // the metadata URL. Prefer the latest challenge that carries that URL.
                    if crate::mcp_oauth::has_oauth_advertisement(&observed)
                        || !crate::mcp_oauth::has_oauth_advertisement(challenge)
                    {
                        *challenge = observed;
                    }
                }
                if legacy_initialize
                    && (200..300).contains(&status)
                    && let Some(value) = headers
                        .get("mcp-session-id")
                        .and_then(|value| value.to_str().ok())
                {
                    // Successful headers can allocate an upstream session
                    // even if the initialize body times out or is too large.
                    *session = Some(value.to_owned());
                }
                // Once anonymous negotiation has a usable OAuth advertisement,
                // reserve time to verify it and close any allocated session.
                (discovering
                    && auth_challenge
                        .as_ref()
                        .is_some_and(crate::mcp_oauth::has_oauth_advertisement))
                .then_some(ADVERTISED_LEGACY_NEGOTIATION_LIMIT)
            },
        )
        .await?;
        if let Some(remaining) = &mut self.response_budget {
            *remaining = remaining.saturating_sub(response.bytes.len());
        }
        Ok(response)
    }

    async fn request(
        &mut self,
        id: u64,
        protocol: &str,
        method: &str,
        params: Value,
    ) -> Result<Value> {
        let modern = protocol == MODERN;
        let mut headers = self.headers(protocol)?;
        if modern {
            let value =
                HeaderValue::from_str(method).map_err(|_| Error::bad("Invalid MCP method."))?;
            headers.insert("mcp-method", value);
            if ["tools/call", "prompts/get"].contains(&method) {
                let value = HeaderValue::from_str(text(&params, "name"))
                    .map_err(|_| Error::bad("Invalid MCP name."))?;
                headers.insert("mcp-name", value);
            }
        }
        let legacy_initialize = self.response_budget.is_some() && !modern && method == "initialize";
        let method = method.to_owned();
        let frame = Frame::strict(Message::Request { id, method, params });
        let response = self.post(headers, &frame, legacy_initialize).await?;
        check_status(response.status)?;
        if !modern
            && let Some(value) = response
                .headers
                .get("mcp-session-id")
                .and_then(|v| v.to_str().ok())
        {
            self.session = Some(value.into());
        }
        let reply = if network::is_event_stream(&response.headers) {
            sse_result(&response.bytes, &json!(id))?
        } else {
            response.json()?
        };
        response_result(&reply, id)
    }

    async fn notify(&mut self, protocol: &str, method: &str, params: Value) -> Result<()> {
        let method = method.to_owned();
        let frame = Frame::strict(Message::Notification { method, params });
        let response = self.post(self.headers(protocol)?, &frame, false).await?;
        match response.status {
            200..=299 => Ok(()),
            401 | 403 => Err(Error::coded(
                502,
                UPSTREAM_ACCESS_DENIED,
                "MCP initialization failed.",
            )),
            _ => Err(Error::bad_gateway("MCP initialization failed.")),
        }
    }

    /// Ends a legacy session. Best effort: the server expires abandoned sessions.
    async fn close(self, protocol: &str) {
        if self.session.is_none() {
            return;
        }
        let Ok(headers) = self.headers(protocol) else {
            return;
        };
        let _ = tokio::time::timeout(
            Duration::from_secs(5),
            network::fetch_with_response_limit(
                &self.url,
                Method::DELETE,
                headers,
                None,
                self.allow_private,
                self.response_budget.map(|_| 4096),
                |status, _| {
                    report_access_denied(&self.on_access_denied, status);
                    None
                },
            ),
        )
        .await;
    }
}

pub fn headers(bearer: &str, version: &str, session: Option<&str>) -> Result<HeaderMap> {
    let mut headers = HeaderMap::new();
    headers.insert("content-type", HeaderValue::from_static("application/json"));
    headers.insert(
        "accept",
        HeaderValue::from_static("application/json, text/event-stream"),
    );
    headers.insert(
        "mcp-protocol-version",
        HeaderValue::from_str(version).map_err(|_| Error::bad("Invalid protocol version."))?,
    );
    if !bearer.is_empty() {
        headers.insert(
            "authorization",
            HeaderValue::from_str(&format!("Bearer {bearer}"))
                .map_err(|_| Error::bad("Invalid MCP credential."))?,
        );
    }
    if let Some(session) = session {
        headers.insert(
            "mcp-session-id",
            HeaderValue::from_str(session)
                .map_err(|_| Error::bad_gateway("Invalid MCP session."))?,
        );
    }
    Ok(headers)
}

/// Detect a reply in a growing response without re-parsing earlier events or
/// incomplete JSON. Only offsets and framing state survive between chunks.
#[derive(Default)]
pub(crate) struct SseReplyDetector {
    scanned: usize,
    event_start: usize,
    line_start: usize,
    object: ObjectBoundary,
}

impl SseReplyDetector {
    pub(crate) fn has_reply(&mut self, bytes: &[u8], id: &Value) -> bool {
        let mut candidate = false;
        for part in bytes[self.scanned..].split_inclusive(|&byte| byte == b'\n') {
            let start = self.scanned;
            self.scanned += part.len();
            let line = &bytes[self.line_start..self.scanned];

            // Match the non-overlapping "\n\n" split after CRLF normalization.
            if self.line_start > self.event_start && matches!(line, b"\n" | b"\r\n") {
                if candidate && sse_result(&bytes[self.event_start..self.scanned], id).is_ok() {
                    return true;
                }
                self.event_start = self.scanned;
                self.object = ObjectBoundary::default();
                candidate = false;
            } else if line.starts_with(b"data:") {
                let from = start.max(self.line_start + b"data:".len());
                candidate |= self.object.push(&bytes[from..self.scanned]);
            }

            if part.ends_with(b"\n") {
                self.line_start = self.scanned;
            }
        }

        // A persistent server may omit the delimiter. Check the entire chunk
        // tail, since further data in the same event can invalidate a reply.
        candidate && sse_result(&bytes[self.event_start..], id).is_ok()
    }
}

/// A matching JSON value must be an object. Once its outer brace closes,
/// appending data cannot turn a rejected object into a matching one. Leave
/// UTF-8 conversion, JSON validation and ID matching to sse_result.
#[derive(Default)]
struct ObjectBoundary {
    depth: usize,
    quoted: bool,
    escaped: bool,
    closed: bool,
}

impl ObjectBoundary {
    fn push(&mut self, data: &[u8]) -> bool {
        if self.closed {
            return false;
        }
        for &byte in data {
            match byte {
                _ if self.escaped => self.escaped = false,
                b'\\' if self.quoted => self.escaped = true,
                b'"' => self.quoted = !self.quoted,
                b'{' if !self.quoted => self.depth += 1,
                b'}' if !self.quoted && self.depth > 0 => {
                    self.depth -= 1;
                    if self.depth == 0 {
                        self.closed = true;
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    }
}

pub fn sse_result(bytes: &[u8], id: &Value) -> Result<Value> {
    let data = String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    for event in data.split("\n\n") {
        let data = event
            .lines()
            .filter_map(|line| {
                line.strip_prefix("data:")
                    .map(|line| line.strip_prefix(' ').unwrap_or(line))
            })
            .collect::<Vec<_>>()
            .join("\n");
        if let Ok(value) = serde_json::from_str::<Value>(&data)
            && value.get("id") == Some(id)
            && (value.get("result").is_some() || value.get("error").is_some())
        {
            return Ok(value);
        }
    }
    Err(Error::bad_gateway("MCP stream ended without a response."))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;
    use crate::store::Db;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use tempfile::TempDir;

    #[test]
    fn sse_detection_matches_whole_response_at_chunk_boundaries() {
        let cases: &[&[u8]] = &[
            concat!(
                ": { heartbeat\r\nevent: message\r\ndata: {broken\r\n\r\n",
                "data: {\"id\":\"7\",\"result\":0}\n\n",
                "data: {\"method\":\"notifications/progress\"}\n\r\n",
                "data: {\"id\":7}\r\n\n",
                "data: {\"result\":[{\"text\":\"🎒 } { \\\" \\\\\"}],\r\n",
                "event: }\ndata:\ndata:\"id\":7}\r\n\r\n: still open",
            )
            .as_bytes(),
            b"data:{\"id\":7,\"error\":{\"code\":-32601}}",
            b"data: {\"id\":7,\"result\":true}\ndata: extra\n\n",
            b"data: {\"id\":7,\"result\":1}{}\n\ndata: {\"result\":null,\"id\":7}",
            b"data: {\"id\":7,\"result\":\"\xff\"}\n: heartbeat",
            b"\n\n\n\r\ndata: {\"id\":7,\n\ndata: \"result\":1}\n",
            b"data: {\"id\":7,\r\r\n\r\r\ndata: \"result\":1}\n",
            b"data: {\"id\":7,\"result\":false}\n\ndata: {\"id\":7,\"error\":null}",
        ];
        let id = json!(7);
        for &bytes in cases {
            for width in 1..=bytes.len() {
                let mut detector = SseReplyDetector::default();
                let mut end = 0;
                for chunk in bytes.chunks(width) {
                    end += chunk.len();
                    let prefix = &bytes[..end];
                    let matched = detector.has_reply(prefix, &id);
                    assert_eq!(
                        matched,
                        sse_result(prefix, &id).is_ok(),
                        "{width} {prefix:?}"
                    );
                    if matched {
                        break;
                    }
                }
            }
        }
    }

    #[tokio::test]
    async fn sse_http_reader_stops_on_fragmented_reply_and_charges_full_chunks() {
        use axum::{
            Router,
            body::{Body, Bytes},
            routing::post,
        };
        use futures_util::{StreamExt, stream};
        use std::sync::atomic::AtomicUsize;

        let mut chunks = vec![Bytes::from_static(
            b"data: {\"id\":8,\"result\":1}\r\n\r\ndata: {\"method\":\"progress\"}\n\n",
        )];
        let text = "} { \\\"🎒".repeat(32 * 1024);
        let result = json!({ "text": text });
        let data = format!("data: {{\"id\":7,\r\ndata:\"result\":{result}}}");
        let (body, tail) = data.as_bytes().split_at(data.len() - 24);
        chunks.extend(body.chunks(8192).map(Bytes::copy_from_slice));
        chunks.extend(tail.chunks(1).map(Bytes::copy_from_slice));
        let expected = chunks.concat();

        let calls = Arc::new(AtomicUsize::new(0));
        let requests = calls.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().route(
            "/",
            post(move || {
                requests.fetch_add(1, Ordering::SeqCst);
                let chunks = chunks.clone();
                async move {
                    let stream = stream::iter(chunks)
                        .map(Ok::<_, std::io::Error>)
                        .chain(stream::pending());
                    (
                        [
                            ("content-type", "text/event-stream; charset=utf-8"),
                            ("mcp-session-id", "session"),
                        ],
                        Body::from_stream(stream),
                    )
                }
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let fetch = |limit| {
            network::fetch_with_response_limit(
                &url,
                Method::POST,
                HeaderMap::new(),
                Some(br#"{"id":7}"#.to_vec()),
                true,
                Some(limit),
                |_, _| Some(Duration::from_secs(5)),
            )
        };
        let response = fetch(expected.len()).await.unwrap();
        assert_eq!(response.bytes, expected);
        assert!(response.private_network);
        assert_eq!(response.headers["mcp-session-id"], "session");
        assert_eq!(
            sse_result(&response.bytes, &json!(7)).unwrap()["result"],
            result
        );

        let error = fetch(expected.len() - 1).await.err().unwrap();
        assert_eq!(error.status, 413);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        server.abort();
    }

    #[tokio::test]
    async fn stdio_probe_stops_on_revocation() {
        check_stdio_revocation(Revocation::DuringProbe).await;
    }

    #[tokio::test]
    async fn stdio_fallback_revalidates_before_restarting_after_revocation() {
        check_stdio_revocation(Revocation::BeforeRestart).await;
    }

    #[derive(Clone, Copy)]
    enum Revocation {
        DuringProbe,
        BeforeRestart,
    }

    async fn check_stdio_revocation(when: Revocation) {
        let root = TempDir::new().unwrap();
        let home = root.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let service = Service::new(Config {
            home,
            codex_bin: "codex".into(),
            claude_bin: "claude".into(),
            opencode_bin: "opencode".into(),
            ..Config::for_test(root.path())
        })
        .await
        .unwrap();
        let starts = root.path().join("starts.log");
        let probing = root.path().join("probing");
        let release = root.path().join("release");
        let script = root.path().join("legacy.mjs");
        std::fs::write(
            &script,
            r#"
import { appendFileSync, existsSync, writeFileSync } from 'node:fs';
import { createInterface } from 'node:readline';
import { setTimeout } from 'node:timers/promises';
const [starts, probing, release] = process.argv.slice(2);
appendFileSync(starts, 'started\n');
createInterface({ input: process.stdin }).on('line', async line => {
    const request = JSON.parse(line);
    if (request.method === 'server/discover') {
        writeFileSync(probing, '');
        while (!existsSync(release)) await setTimeout(5);
        process.exit(1);
    }
    if (!request.id) return;
    const result = request.method === 'initialize'
        ? { protocolVersion: '2025-11-25', capabilities: { tools: {} } }
        : { tools: [] };
    console.log(JSON.stringify({ jsonrpc: '2.0', id: request.id, result }));
});
"#,
        )
        .unwrap();
        let server = McpServer {
            id: "00000000-0000-4000-8000-000000000001".into(),
            name: "Delayed legacy command".into(),
            transport: cairn_contracts::Transport::Stdio,
            command: "node".into(),
            args: [&script, &starts, &probing, &release]
                .map(|path| path.to_string_lossy().into_owned())
                .to_vec(),
            ..Default::default()
        };
        let revoked = Arc::new(AtomicBool::new(false));
        let authorization = {
            let revoked = revoked.clone();
            let starts = starts.clone();
            move |_: &Db<'_>| {
                if !revoked.load(Ordering::SeqCst) {
                    return Ok(());
                }
                if matches!(when, Revocation::BeforeRestart) {
                    // A slow denial lets an incorrectly spawned child run its startup
                    // effects before the caller drops it. A pre-spawn check cannot.
                    let deadline = std::time::Instant::now() + Duration::from_secs(2);
                    while std::fs::read_to_string(&starts).unwrap().lines().count() < 2
                        && std::time::Instant::now() < deadline
                    {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                Err(Error::forbidden("Fixture grant revoked"))
            }
        };
        let authorization = Authorization::new(&service, authorization);
        let secrets = McpSecrets::default();
        let error = tokio::time::timeout(Duration::from_secs(10), async {
            let release_probe = async {
                while !tokio::fs::try_exists(&probing).await.unwrap() {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                if matches!(when, Revocation::DuringProbe) {
                    revoked.store(true, Ordering::SeqCst);
                }
                tokio::fs::write(&release, "").await.unwrap();
            };
            match when {
                Revocation::DuringProbe => {
                    let opening = Client::open(&service, &server, &secrets, None, authorization);
                    let (result, ()) = tokio::join!(opening, release_probe);
                    result.err().expect("the probe must report revocation")
                }
                Revocation::BeforeRestart => {
                    let transport = Client::transport(&service, &server, &secrets, &authorization)
                        .await
                        .unwrap();
                    let mut client = Client::new(transport, MODERN, authorization);
                    let (probe, ()) = tokio::join!(client.probe_modern(), release_probe);
                    assert!(!probe.unwrap(), "the command requires a legacy restart");
                    revoked.store(true, Ordering::SeqCst);
                    client
                        .initialize_legacy(&service, &server, &secrets)
                        .await
                        .err()
                        .expect("restart must report revocation")
                }
            }
        })
        .await
        .unwrap();
        assert_eq!(error.status, 403);
        assert_eq!(
            tokio::fs::read_to_string(starts).await.unwrap(),
            "started\n"
        );
    }
}
