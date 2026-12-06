use crate::{
    error::{Error, Result},
    mcps::record::{AuthKind, McpSecrets, McpServer},
    network,
    process::{Environment, command},
    rpc::{
        Session,
        jsonrpc::{Frame, METHOD_NOT_FOUND, Message},
    },
    service::Service,
    store::Db,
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
    authorization: Option<Authorization>,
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
        Self::connect_server_authorized(s, server, |_| Ok(())).await
    }

    pub(crate) async fn connect_server_authorized<F>(
        s: &Service,
        server: &McpServer,
        authorize: F,
    ) -> Result<Self>
    where
        F: Fn(&Db<'_>) -> Result<()> + Clone + Send + Sync + 'static,
    {
        Self::connect_authorized(s, server, Authorization::new(s, authorize)).await
    }

    pub(crate) async fn connect_server_live(
        s: &Service,
        server: &McpServer,
        authority: crate::capabilities::plugin_packages::Authority,
    ) -> Result<Self> {
        Self::connect_authorized(s, server, Authorization::live(s, authority)).await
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
            let authorize = Some(authorize);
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

    pub(crate) async fn connect_authorized(
        s: &Service,
        server: &McpServer,
        authorize: Authorization,
    ) -> Result<Self> {
        let authorize = authorize.for_service(s);
        let refreshable =
            |secrets: &McpSecrets| server.uses_oauth() && !secrets.refresh_token().is_empty();
        let (mut secrets, mut credentials) = s.mcps.server_credentials(s, &server.id).await?;
        let expired = secrets
            .token_expires_at
            .is_some_and(|time| time <= crate::config::now());
        if expired && refreshable(&secrets) {
            crate::mcp_oauth::refresh_authorized(s, server, authorize.clone()).await?;
            (secrets, credentials) = s.mcps.server_credentials(s, &server.id).await?;
        }
        authorize.recheck().await?;
        let first = Self::open(s, server, &secrets, credentials, authorize.clone()).await;
        if first.as_ref().is_err_and(Error::is_unauthorized) && refreshable(&secrets) {
            crate::mcp_oauth::refresh_authorized(s, server, authorize.clone()).await?;
            let (secrets, credentials) = s.mcps.server_credentials(s, &server.id).await?;
            authorize.recheck().await?;
            return Self::open(s, server, &secrets, credentials, authorize).await;
        }
        first
    }

    /// Connects, reads the tool catalog and disconnects.
    pub async fn list_tools(s: &Service, server: &McpServer) -> Result<Vec<Value>> {
        Self::list_tools_authorized(s, server, |_| Ok(())).await
    }

    pub(crate) async fn list_tools_authorized<F>(
        s: &Service,
        server: &McpServer,
        authorize: F,
    ) -> Result<Vec<Value>>
    where
        F: Fn(&Db<'_>) -> Result<()> + Clone + Send + Sync + 'static,
    {
        Self::list_tools_live(s, server, Authorization::new(s, authorize))
            .await
            .map(|catalogue| catalogue.tools)
    }

    pub(crate) async fn list_tools_live(
        s: &Service,
        server: &McpServer,
        authorize: Authorization,
    ) -> Result<DiscoveredCatalogue> {
        let authorize = authorize.for_service(s);
        let mut client = Self::connect_authorized(s, server, authorize.clone()).await?;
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

    fn new(transport: Transport, protocol: &str, authorization: Option<Authorization>) -> Self {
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
        authorize: Authorization,
    ) -> Result<Self> {
        let authorization = Some(authorize);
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
        Ok(Self::new(Transport::Http(http), MODERN, Some(authorize)))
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
        authorization: &Option<Authorization>,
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
        if let Some(authorize) = authorization {
            authorize.recheck().await?;
        }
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
        if let Some(authorize) = &self.authorization {
            authorize.recheck().await?;
        }
        let params = self.with_meta(params);
        let result = match &mut self.transport {
            Transport::Stdio(session) => session.request(method, params).await,
            Transport::Http(http) => {
                self.sequence += 1;
                http.request(self.sequence, &self.protocol, method, params)
                    .await
            }
        };
        if let Some(authorize) = &self.authorization {
            authorize.recheck().await?;
        }
        result
    }

    async fn notify(&mut self, method: &str, params: Value) -> Result<()> {
        if let Some(authorize) = &self.authorization {
            authorize.recheck().await?;
        }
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
                if http.session.is_some()
                    && let Some(authorize) = self.authorization
                    && authorize.recheck().await.is_err()
                {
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
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use tempfile::TempDir;

    #[tokio::test]
    async fn stdio_fallback_revalidates_before_restarting_after_revocation() {
        let root = TempDir::new().unwrap();
        let home = root.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let service = Service::new(Config {
            data_dir: root.path().join("data"),
            home,
            workspace_roots: vec![root.path().to_owned()],
            public_url: "http://localhost:4310".into(),
            host: "127.0.0.1".into(),
            port: 0,
            codex_bin: "codex".into(),
            claude_bin: "claude".into(),
            opencode_bin: "opencode".into(),
            opencode_go_usage_url: crate::accounts::opencode::USAGE_URL.into(),
            antigravity_bin: "agy".into(),
            concurrency: 1,
            logger: false,
            worker_enabled: false,
            runner_url: String::new(),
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
                if revoked.load(Ordering::SeqCst) {
                    // A slow denial lets an incorrectly spawned child run its startup
                    // effects before the caller drops it. A pre-spawn check cannot.
                    let deadline = std::time::Instant::now() + Duration::from_secs(2);
                    while std::fs::read_to_string(&starts).unwrap().lines().count() < 2
                        && std::time::Instant::now() < deadline
                    {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(Error::forbidden("Fixture grant revoked"))
                } else {
                    Ok(())
                }
            }
        };
        let authorization = Authorization::new(&service, authorization);
        let pending = tokio::spawn(async move {
            Client::open(
                &service,
                &server,
                &McpSecrets::default(),
                None,
                authorization,
            )
            .await
        });
        tokio::time::timeout(Duration::from_secs(10), async {
            while !tokio::fs::try_exists(&probing).await.unwrap() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        revoked.store(true, Ordering::SeqCst);
        tokio::fs::write(&release, "").await.unwrap();
        let error = tokio::time::timeout(Duration::from_secs(10), pending)
            .await
            .unwrap()
            .unwrap()
            .err()
            .expect("revoked authorization");
        assert_eq!(error.status, 403);
        assert_eq!(
            tokio::fs::read_to_string(starts).await.unwrap(),
            "started\n"
        );
    }
}
