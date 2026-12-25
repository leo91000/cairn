pub mod channel;
pub mod record;
pub mod sql;

use crate::{
    auth::{hex_digest, safe_equal, token},
    config::{id, now},
    error::{Error, Result, required},
    mcp_oauth::{ADVERTISED_OAUTH_PROBE_LIMIT, OPTIONAL_OAUTH_PROBE_LIMIT},
    network::{PRIVATE_NETWORK_DISABLED, requires_private_network},
    run_status::RunStatus,
    service::{Service, allowed, covers, policy},
    store::Db,
    validation::text,
};
use cairn_contracts::{McpInput, McpToolAnnotations, McpView, ProbeMcpInput, ProbeMcpOutput};
use record::{
    AuthKind, ConnectionState, GrantScope, McpSecrets, McpServer, OAuthDiscovery, RunGrant,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap},
    future::Future,
    sync::Arc,
};
use tokio::sync::Mutex;

const NOT_FOUND: &str = "MCP connection not found.";
pub(crate) const RUN_TOKEN_ENV: &str = "CAIRN_MCP_RUN_TOKEN";

/// Environment variables a command server may not override.
const RESERVED_ENV: [&str; 6] = [
    "HOME",
    "CODEX_HOME",
    "PATH",
    "LD_PRELOAD",
    "LD_LIBRARY_PATH",
    "NODE_OPTIONS",
];

/// Leave the enclosing relay enough time to return the partial result.
pub(crate) const PROBE_DEADLINE: std::time::Duration = std::time::Duration::from_secs(20);
const PROBE_REGISTRATION_LIMIT: std::time::Duration = std::time::Duration::from_secs(3);
const PROBE_CLEANUP_LIMIT: std::time::Duration = std::time::Duration::from_millis(400);
const OAUTH_METADATA_TIMED_OUT: &str = "The advertised OAuth metadata took too long to answer.";

const PROBE_TIMED_OUT: &str = "The server took too long to answer.";

#[derive(serde::Serialize, serde::Deserialize)]
struct CreationReceipt {
    id: String,
    request_hash: String,
}

/// Failures whose message is safe and useful to show as the connection error.
const KNOWN_FAILURES: &[&str] = &[
    PRIVATE_NETWORK_DISABLED,
    "The endpoint redirects. Configure its final URL.",
    "Instance metadata endpoints are unavailable.",
    crate::mcp_oauth::CIMD_REFUSED,
    crate::mcp_oauth::ISSUER_CHANGED,
    crate::mcp_oauth::SLACK_CLIENT_REQUIRED,
    crate::mcp_oauth::SLACK_SCOPES_REQUIRED,
];

#[derive(Default)]
pub struct Mcps {
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    #[cfg(test)]
    pub(crate) cimd_fixture_documents: Mutex<HashMap<String, Value>>,
    pub(super) gateway_catalogs: crate::mcp_server::gateway_catalog::Catalogs,
}

pub async fn callback_url(s: &Service) -> Result<String> {
    let (origin, installation) = crate::relay::beacon_address(&s.config.data_dir)
        .await?
        .ok_or_else(|| {
            Error::unavailable("Claim this installation before connecting an MCP server.")
        })?;
    Ok(cairn_protocol::mcp_oauth::callback_url(
        &origin,
        &installation,
    ))
}

pub(crate) fn grant_key(bearer: &str) -> String {
    hex_digest(bearer)
}

/// The run a bearer was granted to, if its grant still exists.
pub(crate) async fn granted_run(s: &Service, bearer: &str) -> Result<Option<String>> {
    let Some(grant) = s.store.mcp_run_grant(&grant_key(bearer)).await? else {
        return Ok(None);
    };
    Ok(Some(grant.run_id))
}

/// Where the agent of `run` reaches run-scoped MCP. Inside a VM, only its
/// relayed loopback origin is reachable; a host execution uses the manager's.
fn agent_origin<'a>(s: &'a Service, run: &Value) -> &'a str {
    if crate::execution::uses_vm(run, &s.config) {
        crate::microvm::mcp::ORIGIN
    } else {
        &s.config.public_url
    }
}

/// Where each coding agent's chat plan keeps the environment of `cairn_browser`.
const BROWSER_ENVIRONMENTS: [&str; 4] = [
    "/codexConfig/mcp_servers/cairn_browser/env",
    "/claudeMcps/mcpServers/cairn_browser/env",
    "/opencodeConfig/mcp/cairn_browser/environment",
    "/antigravityMcp/mcpServers/cairn_browser/env",
];

/// Lets this turn's browser use the graphics card of the native node it runs on.
/// The MCP configuration is built before a node is chosen, so this completes the chat
/// plan after placement. VMs keep software rendering.
pub(crate) async fn offer_graphics_card(
    s: &Service,
    chat: &mut Value,
    backend: &Value,
    node: Option<&str>,
) -> Result<()> {
    let Some(node) = node.filter(|_| backend == "native") else {
        return Ok(());
    };
    let Some(path) = BROWSER_ENVIRONMENTS
        .into_iter()
        .find(|path| chat.pointer(path).is_some_and(Value::is_object))
    else {
        return Ok(());
    };

    let offered = s.store.node(node).await?.is_some_and(|node| {
        node.capabilities.backend == cairn_contracts::NodeBackend::Native
            && !node.browser_gpu_disabled
    });
    if offered && let Some(environment) = chat.pointer_mut(path) {
        environment["CAIRN_BROWSER_GPU"] = "1".into();
    }
    Ok(())
}

/// Drops OAuth authorizations started for this connection.
pub(crate) fn cancel_pending(db: &Db<'_>, id: &str) -> Result<()> {
    db.cancel_mcp_oauth(id)
}

fn reserved_env(key: &str) -> bool {
    RESERVED_ENV.contains(&key) || key.starts_with("CAIRN_") || key.starts_with("RUNNER_")
}

fn failure_message(error: &Error) -> &str {
    if KNOWN_FAILURES.contains(&error.message.as_str()) {
        &error.message
    } else if error.is_unauthorized() {
        "Sign in to connect this server."
    } else if crate::mcp_client::upstream_access_denied(error) {
        "The MCP server refused access."
    } else {
        "Could not connect. Check the endpoint, credentials, and server availability."
    }
}

fn decode_credentials(s: &Service, id: &str, ciphertext: &[u8]) -> Result<McpSecrets> {
    Ok(serde_json::from_slice(
        &s.vault.decrypt_bytes(id, ciphertext)?,
    )?)
}

/// The name a server announced for itself, preferring its display title.
fn announced_name(server_info: &Value) -> String {
    let title = text(server_info, "title").trim();
    let name = if title.is_empty() {
        text(server_info, "name").trim()
    } else {
        title
    };
    name.chars().take(100).collect()
}

fn url_may_contain_credentials(url: &url::Url) -> bool {
    let looks_like_key = |bytes: &[u8]| {
        bytes.len() >= 20
            && bytes.iter().any(u8::is_ascii_alphabetic)
            && bytes.iter().any(u8::is_ascii_digit)
            && bytes.iter().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(*byte, b'-' | b'_' | b'.' | b'~' | b'+' | b'=' | b'%')
            })
    };
    url.query().is_some()
        || url.path_segments().is_some_and(|mut segments| {
            segments.any(|segment| {
                looks_like_key(segment.as_bytes())
                    || (segment.contains('%')
                        && looks_like_key(
                            percent_encoding::percent_decode_str(segment)
                                .decode_utf8_lossy()
                                .as_bytes(),
                        ))
            })
        })
}

fn record_probe_sign_in(
    output: &mut ProbeMcpOutput,
    verified: Result<(OAuthDiscovery, crate::mcp_oauth::OAuthProbe)>,
    denied: bool,
    advertised: bool,
) -> Option<OAuthDiscovery> {
    match verified {
        Ok((discovery, probe)) => {
            output.auth = AuthKind::OAuth;
            output.private_network |= probe.private_network;
            if probe.token_error.is_some() && output.error.is_empty() {
                output.error = "Unable to reach the OAuth token endpoint.".to_owned();
            }
            return Some(discovery);
        }
        Err(error) if requires_private_network(&error) => {
            output.private_network = true;
            output.error = PRIVATE_NETWORK_DISABLED.to_owned();
        }
        Err(_) if denied && advertised => {
            output.auth = AuthKind::OAuth;
            if output.error.is_empty() {
                output.error = "Unable to verify the advertised OAuth metadata.".to_owned();
            }
        }
        Err(_) if denied => output.auth = AuthKind::Bearer,
        Err(_) => {}
    }
    None
}

fn reset_probe_provider(
    output: &mut ProbeMcpOutput,
    endpoint_requires_private: bool,
    catalogue_error: Option<&Error>,
) {
    output.private_network =
        endpoint_requires_private || catalogue_error.is_some_and(requires_private_network);
    output.error = catalogue_error
        .map(failure_message)
        .unwrap_or_default()
        .to_owned();
}

#[cfg(test)]
#[test]
fn replacing_probe_metadata_preserves_only_the_endpoint_network_requirement() {
    let mut output = ProbeMcpOutput {
        private_network: true,
        endpoint_private_network: Some(false),
        error: PRIVATE_NETWORK_DISABLED.to_owned(),
        ..ProbeMcpOutput::default()
    };

    reset_probe_provider(&mut output, false, None);
    assert!(!output.private_network);
    assert!(output.error.is_empty());

    let catalogue_refusal = crate::network::private_network_disabled();
    reset_probe_provider(&mut output, false, Some(&catalogue_refusal));
    assert!(output.private_network);
    assert_eq!(output.error, PRIVATE_NETWORK_DISABLED);
}

fn validate_credentials(server: &McpServer, secrets: &McpSecrets) -> Result<()> {
    if server.auth == AuthKind::Bearer && secrets.token().is_empty() {
        return Err(Error::bad("Enter a bearer token."));
    }
    let overrides_runtime = secrets
        .env
        .as_ref()
        .is_some_and(|env| env.keys().any(|key| reserved_env(key)));
    if !server.is_http() && overrides_runtime {
        return Err(Error::bad(
            "Environment variables cannot override the agent runtime or home.",
        ));
    }
    Ok(())
}

/// Authorized MCP servers and shared secrets for one execution.
struct RunConfiguration {
    native: crate::coding_agent::mcp::Configuration,
    env: BTreeMap<&'static str, String>,
    redactions: Vec<String>,
}

fn server_name(server: &McpServer) -> String {
    format!("cairn_{}", server.id.replace('-', "_"))
}

impl RunConfiguration {
    fn new(token: String) -> Self {
        Self {
            native: crate::coding_agent::mcp::Configuration::new(token.clone()),
            env: BTreeMap::new(),
            redactions: vec![token],
        }
    }

    /// HTTP servers are reached through this server's gateway with the run token.
    fn add_http(&mut self, origin: &str, server: &McpServer, tools: Option<Vec<String>>) {
        self.native.servers.insert(
            server_name(server),
            crate::coding_agent::mcp::Server::Http {
                url: format!("{origin}/mcp-gateway/{}", server.id),
                timeout: None,
                enabled_tools: tools,
            },
        );
    }

    /// Command servers run inside the task environment with their own secrets.
    fn add_stdio(
        &mut self,
        server: &McpServer,
        tools: Option<Vec<String>>,
        env: BTreeMap<String, String>,
    ) {
        self.native.servers.insert(
            server_name(server),
            crate::coding_agent::mcp::Server::Stdio {
                command: server.command.clone(),
                args: server.args.clone(),
                env,
                enabled_tools: tools,
                tools: server
                    .tools
                    .iter()
                    .map(|tool| text(tool, "name").to_owned())
                    .collect(),
            },
        );
    }

    fn add_workspace(&mut self, origin: &str) {
        self.add_internal(origin, "cairn_workspace", "/mcp-workspace", Some(3660));
    }

    fn add_internal(&mut self, origin: &str, name: &str, path: &str, timeout: Option<u64>) {
        self.native.servers.insert(
            name.into(),
            crate::coding_agent::mcp::Server::Http {
                url: format!("{origin}{path}"),
                timeout,
                enabled_tools: None,
            },
        );
    }

    fn add_browser(
        &mut self,
        origin: &str,
        token: &str,
        propagate_dir: bool,
        firecracker_vm: bool,
    ) {
        let mut env = BTreeMap::from([
            (
                crate::plugins::cli::ORIGIN_ENV.to_owned(),
                origin.to_owned(),
            ),
            (RUN_TOKEN_ENV.to_owned(), token.to_owned()),
        ]);
        if firecracker_vm {
            // Firecracker microVMs run without Chrome's SUID/userns sandbox; pass the
            // hint explicitly so engines that filter stdio MCP env (like Codex) launch
            // Chromium without a wasted failed-sandbox retry. Native nodes leave this
            // unset so Chromium keeps its inner sandbox whenever supported.
            env.insert("CAIRN_BROWSER_NO_SANDBOX".to_owned(), "1".to_owned());
        } else if propagate_dir {
            if let Ok(dir) = std::env::var(crate::browser_profiles::BROWSER_DIR_ENV)
                && !dir.trim().is_empty()
            {
                env.insert(crate::browser_profiles::BROWSER_DIR_ENV.to_owned(), dir);
            }
            if let Ok(no_sandbox) = std::env::var("CAIRN_BROWSER_NO_SANDBOX")
                && !no_sandbox.trim().is_empty()
            {
                env.insert("CAIRN_BROWSER_NO_SANDBOX".to_owned(), no_sandbox);
            }
        }
        self.native.servers.insert(
            "cairn_browser".into(),
            crate::coding_agent::mcp::Server::Stdio {
                command: "cairn".into(),
                args: vec!["browser-mcp".into()],
                env,
                enabled_tools: None,
                tools: crate::browser_profiles::BROWSER_TOOLS
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect(),
            },
        );
    }
}

/// Tools exposed to the agent: its per-connection selection, restricted to the
/// connection's enabled tools. `None` exposes everything.
fn selected_tools(server: &McpServer, selection: &Value) -> Option<Vec<String>> {
    let Some(selected) = selection.as_array() else {
        return server.enabled_tools.clone();
    };
    let enabled = |name: &str| {
        server
            .enabled_tools
            .as_ref()
            .is_none_or(|tools| tools.iter().any(|tool| tool == name))
    };
    Some(
        selected
            .iter()
            .filter_map(Value::as_str)
            .filter(|name| enabled(name))
            .map(str::to_owned)
            .collect(),
    )
}

/// Removes a deleted connection from every agent's access policy. Other settings,
/// including live grants such as 1Password, are kept as saved.
fn revoke_agent_access(db: &Db<'_>, id: &str) -> Result<()> {
    for mut agent in db.agents()? {
        let mut changed = false;
        if let Some(mcps) = &mut agent.settings.access.mcps {
            let before = mcps.len();
            mcps.retain(|mcp| mcp != id);
            changed |= before != mcps.len();
        }
        changed |= agent.settings.access.mcp_tools.remove(id).is_some();
        if changed {
            agent.revision = crate::config::id();
            db.save_agent(&agent)?;
        }
    }
    Ok(())
}

fn record_failure(server: &mut McpServer, error: &Error) {
    server.state = if error.is_unauthorized() {
        ConnectionState::NeedsAuth
    } else {
        ConnectionState::Error
    };
    server.error = failure_message(error).to_owned();
    server.checked_at = Some(now());
}

impl Mcps {
    pub async fn lock(&self, id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let connection = self
            .locks
            .lock()
            .await
            .entry(id.into())
            .or_default()
            .clone();
        connection.lock_owned().await
    }

    pub async fn server(&self, s: &Service, id: &str) -> Result<McpServer> {
        required(s.store.mcp_server(id).await?, NOT_FOUND)
    }

    pub async fn put_server(&self, s: &Service, server: &McpServer) -> Result<()> {
        let server = server.clone();
        s.store
            .transaction(move |db| db.save_mcp_server(&server))
            .await?;
        Ok(())
    }

    pub async fn server_secrets(&self, s: &Service, id: &str) -> Result<McpSecrets> {
        Ok(self.server_credentials(s, id).await?.0)
    }

    pub(crate) async fn server_credentials(
        &self,
        s: &Service,
        id: &str,
    ) -> Result<(McpSecrets, Option<blake3::Hash>)> {
        let id = id.to_owned();
        let ciphertext = s
            .store
            .read({
                let id = id.clone();
                move |db| db.mcp_credentials(&id)
            })
            .await?;
        match ciphertext {
            Some(bytes) => Ok((
                decode_credentials(s, &id, &bytes)?,
                Some(blake3::hash(&bytes)),
            )),
            None => Ok((McpSecrets::default(), None)),
        }
    }

    pub async fn update_secrets(
        &self,
        s: &Service,
        id: &str,
        change: impl FnOnce(&mut McpSecrets),
    ) -> Result<()> {
        self.update_secrets_authorized(s, id, change, |_| Ok(()))
            .await
    }

    pub(crate) async fn update_secrets_authorized<F>(
        &self,
        s: &Service,
        id: &str,
        change: impl FnOnce(&mut McpSecrets),
        authorize: F,
    ) -> Result<()>
    where
        F: FnOnce(&Db<'_>) -> Result<()> + Send + 'static,
    {
        self.update_secrets_live(
            s,
            id,
            change,
            crate::authorization::Authorization::once(authorize),
        )
        .await
    }

    pub(crate) async fn update_secrets_live(
        &self,
        s: &Service,
        id: &str,
        change: impl FnOnce(&mut McpSecrets),
        authorize: crate::authorization::Authorization,
    ) -> Result<()> {
        authorize.recheck().await?;
        let mut secrets = self.server_secrets(s, id).await?;
        change(&mut secrets);
        let secrets = s.vault.encrypt_bytes(id, &serde_json::to_vec(&secrets)?)?;
        let id = id.to_owned();
        authorize.recheck().await?;
        s.store
            .transaction(move |db| {
                authorize.authorize(db)?;
                db.save_mcp_credentials(&id, &secrets)
            })
            .await
    }

    async fn view(&self, s: &Service, server: &McpServer) -> Result<McpView> {
        let secrets = self.server_secrets(s, &server.id).await?;
        Ok(Self::view_with_secrets(s, server, &secrets).await)
    }

    async fn view_with_secrets(s: &Service, server: &McpServer, secrets: &McpSecrets) -> McpView {
        let mut public = server.clone();
        public.tools = server
            .tools
            .iter()
            .map(|tool| {
                let mut public = json!({
                    "name":text(tool,"name"),
                    "title":tool["title"].as_str(),
                    "description":tool["description"].as_str(),
                    "inputSchema":tool.get("inputSchema").cloned().unwrap_or_else(||json!({})),
                });
                if let Some(annotations) = McpToolAnnotations::from_descriptor(tool) {
                    public["annotations"] = json!(annotations);
                }
                public
            })
            .collect();
        McpView {
            server: public,
            has_token: !secrets.token().is_empty(),
            signed_in: !secrets.access_token().is_empty() || !secrets.refresh_token().is_empty(),
            has_client_secret: !secrets.client_secret().is_empty(),
            env_keys: secrets.env_keys(),
            callback_url: callback_url(s).await.unwrap_or_default(),
            replayed_creation: false,
        }
    }

    pub async fn list(&self, s: &Service) -> Result<Vec<McpView>> {
        let mut result = Vec::new();
        for server in s.store.mcp_servers().await? {
            result.push(self.view(s, &server).await?);
        }
        Ok(result)
    }

    pub async fn assert_management(&self, s: &Service, id: &str) -> Result<()> {
        let server = self.server(s, id).await?;
        if !server.is_http() {
            return Ok(());
        }
        let url = url::Url::parse(&server.url).map_err(|_| Error::bad("Invalid MCP endpoint."))?;
        let busy = self
            .locks
            .lock()
            .await
            .get(id)
            .is_some_and(|lock| lock.try_lock().is_err());
        let beacon = crate::relay::beacon_address(&s.config.data_dir).await?;
        let self_connection = beacon.is_some_and(|(origin, _)| {
            url.origin().ascii_serialization() == origin && url.path() == "/mcp"
        });
        if busy && self_connection {
            return Err(Error::conflict(
                "This self-connection is serving an active request. Manage other connections here; test or change this connection directly from the MCP servers page after the request finishes.",
            ));
        }
        Ok(())
    }

    pub async fn save(
        &self,
        s: &Service,
        input: McpInput,
        existing: Option<&str>,
        expected: Option<u64>,
    ) -> Result<McpView> {
        self.save_authorized(s, input, existing, expected, |_| Ok(()))
            .await
    }

    pub(crate) async fn save_authorized<F>(
        &self,
        s: &Service,
        input: McpInput,
        existing: Option<&str>,
        expected: Option<u64>,
        authorize: F,
    ) -> Result<McpView>
    where
        F: FnOnce(&Db<'_>) -> Result<()> + Send + 'static,
    {
        self.save_live(
            s,
            input,
            existing,
            expected,
            crate::authorization::Authorization::once(authorize),
        )
        .await
    }

    pub(crate) async fn save_live(
        &self,
        s: &Service,
        mut input: McpInput,
        existing: Option<&str>,
        expected: Option<u64>,
        authorize: crate::authorization::Authorization,
    ) -> Result<McpView> {
        authorize.recheck().await?;
        validate_input(&mut input)?;
        if existing.is_some() && expected.is_none() {
            return Err(Error::bad("The current connection revision is required."));
        }
        let creating = existing.is_none();
        let creation_request = if creating && let Some(key) = &input.creation_id {
            // Include credential fields in the comparison. The receipt encrypts this hash
            // so a persisted digest cannot be used to verify guesses at low-entropy secrets.
            Some((
                format!("mcp-creation:{key}"),
                hex_digest(&serde_json::to_string(&input)?),
            ))
        } else {
            None
        };
        let mut server = McpServer {
            name: input.name,
            transport: input.transport,
            url: input.url,
            command: input.command,
            args: input.args,
            auth: input.auth,
            client_id: input.client_id,
            scopes: input.scopes,
            allow_private_network: input.allow_private_network,
            enabled: input.enabled,
            enabled_tools: input.enabled_tools,
            ..Default::default()
        };
        let id = existing.map_or_else(id, str::to_owned);
        // Creates have no live connection to lock. The transaction serializes receipt lookups.
        let _guard = if creating {
            None
        } else {
            Some(self.lock(&id).await)
        };
        authorize.recheck().await?;
        let previous = if creating {
            None
        } else {
            s.store.mcp_server(&id).await?
        };
        if existing.is_some() && previous.is_none() {
            return Err(Error::not_found(NOT_FOUND));
        }
        if let Some(expected) = expected
            && previous
                .as_ref()
                .is_none_or(|server| server.revision != expected)
        {
            return Err(Error::conflict(
                "This connection was changed elsewhere. Reload it before saving.",
            ));
        }
        let endpoint_changed = previous
            .as_ref()
            .is_some_and(|previous| !previous.same_endpoint(&server));
        let mut secrets = if creating || endpoint_changed {
            McpSecrets::default()
        } else {
            self.server_secrets(s, &id).await?
        };
        if let Some(token) = input.token {
            secrets.token = Some(token);
        }
        if let Some(secret) = input.client_secret {
            if !server.client_id.is_empty() && secrets.client_secret() != secret {
                secrets.clear_authorization(true);
                secrets.client_issuer = None;
            }
            secrets.client_secret = Some(secret);
        }
        if let Some(env) = input.env {
            secrets.env.get_or_insert_default().extend(env.0);
        }
        if let Some(env) = secrets.env.as_mut() {
            for key in input.remove_env {
                env.remove(&key);
            }
        }
        validate_credentials(&server, &secrets)?;
        server.id.clone_from(&id);
        server.created_at = previous.as_ref().map_or_else(now, |p| p.created_at);
        server.revision = previous.as_ref().map_or(0, |p| p.revision) + 1;
        server.tools = previous.map(|p| p.tools).unwrap_or_default();
        server.reset_state(ConnectionState::Untested);
        let secrets = s.vault.encrypt_bytes(&id, &serde_json::to_vec(&secrets)?)?;
        let vault = s.vault.clone();
        authorize.recheck().await?;
        let (server, ciphertext, replayed_creation) = s.store
            .transaction(move |db| {
                authorize.authorize(db)?;
                if let Some((key, request_hash)) = &creation_request
                    && let Some(encrypted) = db.kv(key)?
                {
                    let receipt: CreationReceipt = serde_json::from_value(vault.decrypt(key, &encrypted)?)?;
                    let previous = db.mcp_server(&receipt.id)?.ok_or_else(|| {
                        Error::conflict("This connection was already created and then deleted.")
                    })?;
                    if previous.revision != 1 || !safe_equal(&receipt.request_hash, request_hash) {
                        return Err(Error::conflict(
                            "This connection was already created and has different settings. Open it before making changes.",
                        ));
                    }
                    let ciphertext = db.mcp_credentials(&receipt.id)?;
                    return Ok((previous, ciphertext, true));
                }
                db.save_mcp_server(&server)?;
                db.save_mcp_credentials(&id, &secrets)?;
                if let Some((key, request_hash)) = &creation_request {
                    let receipt = CreationReceipt {
                        id: id.clone(),
                        request_hash: request_hash.clone(),
                    };
                    db.set(key, &vault.encrypt(key, &serde_json::to_value(receipt)?)?, None)?;
                }
                cancel_pending(db, &id)?;
                db.audit("mcp.saved", &json!({ "id": id }))?;
                Ok((server, Some(secrets), false))
            })
            .await?;
        let secrets = ciphertext
            .as_deref()
            .map(|bytes| decode_credentials(s, &server.id, bytes))
            .transpose()?
            .unwrap_or_default();
        let mut view = Self::view_with_secrets(s, &server, &secrets).await;
        view.replayed_creation = replayed_creation;
        Ok(view)
    }

    pub async fn disconnect(&self, s: &Service, id: &str, remove: bool) -> Result<()> {
        self.disconnect_authorized(s, id, remove, |_| Ok(())).await
    }

    pub(crate) async fn disconnect_authorized<F>(
        &self,
        s: &Service,
        id: &str,
        remove: bool,
        authorize: F,
    ) -> Result<()>
    where
        F: FnOnce(&Db<'_>) -> Result<()> + Send + 'static,
    {
        self.disconnect_live(
            s,
            id,
            remove,
            crate::authorization::Authorization::once(authorize),
        )
        .await
        .map(|_| ())
    }

    pub(crate) async fn disconnect_live(
        &self,
        s: &Service,
        id: &str,
        remove: bool,
        authorize: crate::authorization::Authorization,
    ) -> Result<Option<u64>> {
        authorize.recheck().await?;
        let _guard = self.lock(id).await;
        authorize.recheck().await?;
        let id = id.to_owned();
        s.store
            .transaction(move |db| {
                authorize.authorize(db)?;
                let mut server = required(db.mcp_server(&id)?, NOT_FOUND)?;
                cancel_pending(db, &id)?;
                db.delete_mcp_credentials(&id)?;
                let revision = if remove {
                    revoke_agent_access(db, &id)?;
                    db.delete_mcp_server(&id)?;
                    None
                } else {
                    server.revision += 1;
                    server.reset_state(ConnectionState::Untested);
                    db.save_mcp_server(&server)?;
                    Some(server.revision)
                };
                let action = if remove {
                    "mcp.deleted"
                } else {
                    "mcp.disconnected"
                };
                db.audit(action, &json!({ "id": id }))?;
                Ok(revision)
            })
            .await
    }

    pub async fn failure(&self, s: &Service, mut server: McpServer, error: &Error) -> Result<()> {
        record_failure(&mut server, error);
        self.put_server(s, &server).await
    }

    /// Records a discovery outcome: the tool catalog on success, the failure otherwise.
    pub async fn record_discovery(
        &self,
        s: &Service,
        server: McpServer,
        result: &Result<Vec<Value>>,
    ) -> Result<()> {
        self.record_discovery_authorized(s, server, result, |_| Ok(()))
            .await
    }

    pub(crate) async fn record_discovery_authorized<F>(
        &self,
        s: &Service,
        server: McpServer,
        result: &Result<Vec<Value>>,
        authorize: F,
    ) -> Result<()>
    where
        F: FnOnce(&Db<'_>) -> Result<()> + Send + 'static,
    {
        let result = result
            .clone()
            .map(|tools| crate::mcp_client::DiscoveredCatalogue {
                tools,
                publication: None,
            });
        self.record_discovery_live(
            s,
            server,
            result,
            crate::authorization::Authorization::once(authorize),
        )
        .await
    }

    pub(crate) async fn record_discovery_live(
        &self,
        s: &Service,
        mut server: McpServer,
        result: Result<crate::mcp_client::DiscoveredCatalogue>,
        authorize: crate::authorization::Authorization,
    ) -> Result<()> {
        authorize.recheck().await?;
        let revoked = result
            .as_ref()
            .err()
            .filter(|error| {
                error.is_unauthorized() && !crate::mcp_client::upstream_access_denied(error)
            })
            .map(|_| server.id.clone());
        let publication = match result {
            Ok(catalogue) => {
                server.record_success(catalogue.tools, now());
                catalogue.publication
            }
            Err(error) => {
                record_failure(&mut server, &error);
                None
            }
        };
        let id = server.id.clone();
        let candidate = publication.map(|publication| {
            let tools = crate::mcp_server::gateway_catalog::management_candidate(&server.tools);
            (publication, tools)
        });
        let publish_authority = authorize.clone();
        s.store
            .transaction(move |db| {
                authorize.authorize(db)?;
                db.save_mcp_server(&server)
            })
            .await?;
        if let Some((publication, tools)) = candidate {
            // The durable management result is already committed. Its optional
            // gateway cache still has to pass the current local authority check.
            let mcps = Arc::clone(&s.mcps);
            let _ = s
                .store
                .write(move |db| {
                    publish_authority.check_local(db)?;
                    let credentials = db.mcp_credentials(&id)?;
                    if publication.matches_credentials(credentials.as_deref().map(blake3::hash)) {
                        mcps.gateway_catalogs.insert(publication, tools);
                    }
                    Ok(())
                })
                .await;
        }
        if let Some(id) = revoked {
            self.gateway_catalogs.invalidate(&id);
        }
        Ok(())
    }

    /// Records a failure met without the connection's lock. A sign-in, test or
    /// edit that finished meanwhile knows more than this request: it is kept.
    pub(crate) async fn record_unlocked_failure(
        &self,
        s: &Service,
        server: McpServer,
        credentials: Option<blake3::Hash>,
        error: &Error,
        authorize: crate::authorization::Authorization,
    ) -> Result<()> {
        authorize.recheck().await?;
        let error = error.clone();
        let mcps = Arc::clone(&s.mcps);
        s.store
            .transaction(move |db| {
                authorize.authorize(db)?;
                let used = db.mcp_credentials(&server.id)?.as_deref().map(blake3::hash);
                if used != credentials || db.mcp_server(&server.id)?.as_ref() != Some(&server) {
                    return Ok(());
                }
                let mut failed = server;
                record_failure(&mut failed, &error);
                db.save_mcp_server(&failed)?;
                if failed.state == ConnectionState::NeedsAuth {
                    mcps.gateway_catalogs.invalidate(&failed.id);
                }
                Ok(())
            })
            .await
    }

    pub async fn test(&self, s: &Service, id: &str) -> Result<McpView> {
        self.test_authorized(s, id, |_| Ok(())).await
    }

    pub(crate) async fn test_authorized<F>(
        &self,
        s: &Service,
        id: &str,
        authorize: F,
    ) -> Result<McpView>
    where
        F: Fn(&Db<'_>) -> Result<()> + Clone + Send + Sync + 'static,
    {
        self.test_live(
            s,
            id,
            None,
            crate::authorization::Authorization::local(authorize),
        )
        .await
    }

    pub(crate) async fn test_live(
        &self,
        s: &Service,
        id: &str,
        revision: Option<u64>,
        authorize: crate::authorization::Authorization,
    ) -> Result<McpView> {
        authorize.recheck().await?;
        let _guard = self.lock(id).await;
        authorize.recheck().await?;
        let server = self.server(s, id).await?;
        s.store
            .read({
                let authorize = authorize.clone();
                move |db| authorize.authorize(db)
            })
            .await?;
        if revision.is_some_and(|revision| revision != server.revision) {
            return Err(Error::conflict(
                "This connection changed before it could be tested.",
            ));
        }
        let tools = crate::mcp_client::Client::list_tools_live(s, &server, authorize.clone()).await;
        self.record_discovery_live(s, server, tools, authorize)
            .await?;
        self.view(s, &self.server(s, id).await?).await
    }

    pub async fn probe(&self, s: &Service, input: ProbeMcpInput) -> Result<ProbeMcpOutput> {
        self.probe_live(
            s,
            input,
            crate::authorization::Authorization::local(|_| Ok(())),
        )
        .await
    }

    /// Inspects an unsaved HTTP endpoint without credentials: whether it answers,
    /// the sign-in it asks for and the name it gives itself. Nothing is stored.
    pub(crate) fn probe_live<'a>(
        &'a self,
        s: &'a Service,
        input: ProbeMcpInput,
        authorize: crate::authorization::Authorization,
    ) -> impl Future<Output = Result<ProbeMcpOutput>> + Send + 'a {
        // The probe can poll independent network and metadata futures together.
        // Other operations share its dispatch and should keep their small frames.
        Box::pin(self.probe_endpoint(s, input, authorize))
    }

    async fn probe_endpoint(
        &self,
        s: &Service,
        input: ProbeMcpInput,
        authorize: crate::authorization::Authorization,
    ) -> Result<ProbeMcpOutput> {
        authorize.recheck().await?;
        if input.url.trim().is_empty() || input.url.chars().count() > 2000 {
            return Err(Error::bad("Enter a URL of at most 2000 characters."));
        }
        // Probes reach caller-chosen hosts: record which, never the URL, which may carry a secret.
        let endpoint = url::Url::parse(input.url.trim()).ok();
        let host = endpoint
            .as_ref()
            .and_then(url::Url::host_str)
            .unwrap_or_default();
        let skip = endpoint.as_ref().is_some_and(url_may_contain_credentials);
        let detail = json!({ "host": host, "allowPrivateNetwork": input.allow_private_network });
        s.store
            .transaction({
                let authorize = authorize.clone();
                move |db| {
                    authorize.authorize(db)?;
                    db.audit("mcp.probed", &detail)
                }
            })
            .await?;
        let server = McpServer {
            url: input.url.trim().to_owned(),
            allow_private_network: input.allow_private_network,
            enabled: true,
            // Never a command: probing only ever opens an HTTP connection.
            transport: record::Transport::Http,
            ..McpServer::default()
        };
        // A slow tool list must leave time to check the selected OAuth provider's
        // registration endpoint and close the upstream session.
        let cleanup_deadline = tokio::time::Instant::now() + PROBE_DEADLINE;
        let registration_deadline = cleanup_deadline - PROBE_CLEANUP_LIMIT;
        let deadline = registration_deadline - PROBE_REGISTRATION_LIMIT;

        let resolved =
            tokio::time::timeout_at(deadline, crate::network::private_endpoint(&server.url)).await;
        let output = match resolved {
            Ok(Ok(true)) if !server.allow_private_network => ProbeMcpOutput {
                private_network: true,
                endpoint_private_network: Some(true),
                error: PRIVATE_NETWORK_DISABLED.to_owned(),
                ..ProbeMcpOutput::default()
            },
            Ok(Ok(private_network)) if skip => ProbeMcpOutput {
                skipped: true,
                private_network,
                endpoint_private_network: Some(private_network),
                ..ProbeMcpOutput::default()
            },
            Ok(Ok(private_network)) => {
                let mut client = crate::mcp_client::Client::anonymous(&server, authorize.clone())?;
                let mut output = ProbeMcpOutput {
                    private_network,
                    endpoint_private_network: Some(private_network),
                    ..ProbeMcpOutput::default()
                };
                let mut catalogue_count = None;
                let mut pending_sign_in = None;
                let mut selected_oauth = None;
                let inspected = tokio::time::timeout_at(deadline, async {
                    let mut initial_advertisement = None;
                    let mut initial_oauth_ready = false;
                    let mut catalogue_in_window = false;
                    let catalogue_deadline = tokio::time::Instant::now()
                        + crate::mcp_oauth::VERIFIED_OAUTH_CATALOGUE_WINDOW;
                    let no_advertisement = reqwest::header::HeaderMap::new();
                    let well_known = async {
                        let verify = crate::mcp_oauth::verify_oauth_metadata(
                            &server,
                            &no_advertisement,
                            authorize.clone(),
                        );
                        tokio::time::timeout(OPTIONAL_OAUTH_PROBE_LIMIT, verify)
                            .await
                            .unwrap_or_else(|_| {
                                Err(Error::gateway_timeout(OAUTH_METADATA_TIMED_OUT))
                            })
                    };
                    tokio::pin!(well_known);
                    let (negotiated, early_metadata) = crate::mcp_oauth::negotiate_anonymous(
                        &mut client,
                        deadline,
                        catalogue_deadline,
                        well_known.as_mut(),
                    )
                    .await;
                    let tools = match negotiated {
                        Ok(()) => {
                            output.reachable = true;
                            let challenge = client.auth_challenge().cloned();
                            let verification = async {
                                let Some(challenge) = challenge else {
                                    return;
                                };
                                initial_advertisement =
                                    crate::mcp_oauth::advertised_metadata(&challenge)
                                        .ok()
                                        .flatten();
                                // Public discovery can list tools without waiting for OAuth.
                                let advertised = initial_advertisement.is_some();
                                let verified = if advertised {
                                    let verify = crate::mcp_oauth::verify_oauth_metadata(
                                        &server,
                                        &challenge,
                                        authorize.clone(),
                                    );
                                    tokio::time::timeout(ADVERTISED_OAUTH_PROBE_LIMIT, verify)
                                        .await
                                        .ok()
                                } else if let Some(known) = early_metadata {
                                    Some(known)
                                } else {
                                    Some(well_known.await)
                                };
                                match verified {
                                    Some(verified) => {
                                        initial_oauth_ready = verified
                                            .as_ref()
                                            .is_ok_and(|(_, probe)| probe.token_error.is_none());
                                        selected_oauth = record_probe_sign_in(
                                            &mut output,
                                            verified,
                                            false,
                                            advertised,
                                        );
                                    }
                                    None => {
                                        output.error = OAUTH_METADATA_TIMED_OUT.to_owned();
                                    }
                                }
                            };
                            let catalogue = async {
                                let tools = client.discover_anonymous().await;
                                catalogue_in_window =
                                    tokio::time::Instant::now() <= catalogue_deadline;
                                if let Ok(tools) = &tools {
                                    catalogue_count =
                                        Some(tools.len().try_into().unwrap_or(u32::MAX));
                                } else if tools
                                    .as_ref()
                                    .is_err_and(crate::mcp_client::upstream_access_denied)
                                {
                                    pending_sign_in = Some(if client.has_advertised_oauth() {
                                        AuthKind::OAuth
                                    } else {
                                        AuthKind::Bearer
                                    });
                                }
                                tools
                            };
                            let ((), tools) = tokio::join!(verification, catalogue);
                            tools
                        }
                        Err(error) => {
                            if error.status >= 500
                                && !requires_private_network(&error)
                                && !crate::mcp_client::upstream_access_denied(&error)
                                && !client.has_advertised_oauth()
                            {
                                // The resource can conceal its MCP endpoint from an
                                // anonymous client while publishing valid OAuth metadata.
                                let known = match early_metadata {
                                    Some(known) => known,
                                    None => well_known.await,
                                };
                                initial_oauth_ready = known
                                    .as_ref()
                                    .is_ok_and(|(_, probe)| probe.token_error.is_none());
                                selected_oauth =
                                    record_probe_sign_in(&mut output, known, false, false);
                            }
                            Err(error)
                        }
                    };
                    let challenge = client.take_auth_challenge();
                    let final_advertisement = crate::mcp_oauth::advertised_metadata(&challenge)
                        .ok()
                        .flatten();
                    let initially_private_metadata = output.error == PRIVATE_NETWORK_DISABLED;

                    let (denied, catalogue_error) = match tools {
                        Ok(_) => (false, None),
                        // Discovery can be public while the catalogue asks for credentials.
                        Err(error) if crate::mcp_client::upstream_access_denied(&error) => {
                            output.reachable = true;
                            (true, None)
                        }
                        Err(error) => (false, Some(error)),
                    };
                    let catalogue_requires_private = catalogue_error
                        .as_ref()
                        .is_some_and(requires_private_network);
                    if let Some(error) = &catalogue_error {
                        output.private_network |= catalogue_requires_private;
                        if catalogue_requires_private {
                            output.endpoint_private_network = Some(true);
                        }
                        if output.error.is_empty() {
                            output.error = failure_message(error).to_owned();
                        }
                    }
                    let new_advertisement = final_advertisement.is_some()
                        && final_advertisement != initial_advertisement;
                    let required_advertisement = denied
                        && new_advertisement
                        && (!initial_oauth_ready || catalogue_in_window);
                    let replaces_initial_metadata = initially_private_metadata
                        && !catalogue_requires_private
                        && new_advertisement;
                    if (!initial_oauth_ready || required_advertisement)
                        && (!initially_private_metadata || replaces_initial_metadata)
                        && (denied || new_advertisement)
                    {
                        if required_advertisement {
                            // The old provider's error and private-network requirement
                            // no longer apply, including if this lookup runs out of time.
                            reset_probe_provider(
                                &mut output,
                                private_network,
                                catalogue_error.as_ref(),
                            );
                            output.auth = AuthKind::None;
                            selected_oauth = None;
                        }
                        let verify = crate::mcp_oauth::verify_oauth_metadata(
                            &server,
                            &challenge,
                            authorize.clone(),
                        );
                        let verified = if denied {
                            pending_sign_in = Some(if final_advertisement.is_some() {
                                AuthKind::OAuth
                            } else {
                                AuthKind::Bearer
                            });
                            let verified = verify.await;
                            pending_sign_in = None;
                            Some(verified)
                        } else {
                            tokio::time::timeout(ADVERTISED_OAUTH_PROBE_LIMIT, verify)
                                .await
                                .ok()
                        };
                        if let Some(verified) = verified {
                            let ready = verified
                                .as_ref()
                                .is_ok_and(|(_, probe)| probe.token_error.is_none());
                            if !required_advertisement
                                && ready
                                && (replaces_initial_metadata
                                    || output.auth == AuthKind::OAuth
                                    || output.error == OAUTH_METADATA_TIMED_OUT)
                            {
                                reset_probe_provider(
                                    &mut output,
                                    private_network,
                                    catalogue_error.as_ref(),
                                );
                            }
                            if ready || output.auth != AuthKind::OAuth {
                                selected_oauth = record_probe_sign_in(
                                    &mut output,
                                    verified,
                                    denied,
                                    final_advertisement.is_some(),
                                );
                                if selected_oauth.is_some() && final_advertisement.is_some() {
                                    output.reachable = true;
                                }
                            }
                        } else if output.auth != AuthKind::OAuth && output.error.is_empty() {
                            output.error = OAUTH_METADATA_TIMED_OUT.to_owned();
                        }
                    }
                })
                .await;
                output.tool_count = catalogue_count;
                if let Some(discovery) = selected_oauth
                    && let Ok(registration) = tokio::time::timeout_at(
                        registration_deadline,
                        crate::mcp_oauth::probe_registration_network(s, &discovery, &authorize),
                    )
                    .await
                {
                    output.registration_private_network = registration?;
                }
                if let Some(server_info) = &client.server_info {
                    output.reachable = true;
                    output.name = announced_name(server_info);
                }
                // Attempt to close any upstream session even after a catalogue error.
                let _ =
                    tokio::time::timeout_at(cleanup_deadline, client.close_catalog_refresh()).await;
                if inspected.is_err() {
                    if output.auth == AuthKind::None
                        && let Some(auth) = pending_sign_in
                    {
                        output.auth = auth;
                    }
                    if output.error.is_empty() {
                        let error = if pending_sign_in == Some(AuthKind::OAuth) {
                            OAUTH_METADATA_TIMED_OUT
                        } else {
                            PROBE_TIMED_OUT
                        };
                        output.error = error.to_owned();
                    }
                }
                output
            }
            Ok(Err(error)) => ProbeMcpOutput {
                error: failure_message(&error).to_owned(),
                ..ProbeMcpOutput::default()
            },
            Err(_) => ProbeMcpOutput {
                error: PROBE_TIMED_OUT.to_owned(),
                ..ProbeMcpOutput::default()
            },
        };

        // Failures above may come from a revoked caller: never answer one.
        authorize.recheck().await?;
        Ok(output)
    }

    pub async fn run_configuration(&self, s: &Service, run: &Value) -> Result<Value> {
        let agent = &run["snapshot"]["agent"];
        let provider = crate::provider::Provider::of_agent(agent)?;
        let access = policy(agent);
        let token = token();
        let mut configuration = RunConfiguration::new(token.clone());
        let mut administrator_stdio = Vec::new();
        let planning = crate::chats::planning(run);
        configuration.native.planning = planning;
        let origin = agent_origin(s, run);
        let mut servers = BTreeMap::new();
        for server in s.store.mcp_servers().await? {
            if !server.enabled || !allowed(&access["mcps"], &server.id) {
                continue;
            }
            if planning {
                // Third-party annotations cannot enforce a no-effects boundary. Do not
                // pass connected MCP servers to the native process during Plan, for
                // either transport; keep Cairn-owned tools below their own policy gates.
                continue;
            }
            let tools = selected_tools(&server, &access["mcpTools"][&server.id]);
            let env = self
                .server_secrets(s, &server.id)
                .await?
                .env
                .unwrap_or_default();
            configuration.redactions.extend(env.values().cloned());
            if server.is_http() {
                let scope = GrantScope {
                    revision: server.revision,
                    tools: tools.clone(),
                };
                servers.insert(server.id.clone(), scope);
                configuration.add_http(origin, &server, tools);
            } else {
                // Keep stdio revisions separate from HTTP gateway grants.
                if access["agentAdministration"] == true {
                    let revision = i64::try_from(server.revision).map_err(Error::internal)?;
                    administrator_stdio.push((server.id.clone(), revision));
                }
                configuration.add_stdio(&server, tools, env);
            }
        }
        configuration.add_workspace(origin);
        let installation = access["installation"] == true;
        if installation {
            configuration.add_internal(origin, "cairn_installation", "/mcp-installation", None);
        }
        if access["browser"] == true && !planning {
            let local_host = origin != crate::microvm::mcp::ORIGIN;
            let firecracker_vm = !local_host && access["backend"] == "firecracker";
            configuration.add_browser(origin, &token, local_host, firecracker_vm);
        }
        configuration.env.insert(RUN_TOKEN_ENV, token.clone());
        let grant = RunGrant {
            run_id: text(run, "chatId").to_owned(),
            message_id: crate::waits::execution_id(run).as_str().map(str::to_owned),
            servers,
            workspace: true,
            installation,
        };
        let expires = crate::run_limits::budget_ms(agent).map(|budget| now() + budget);
        s.store
            .transaction(move |db| {
                let digest = grant_key(&token);
                db.save_mcp_run_grant(&digest, &grant, expires)?;
                for (id, revision) in administrator_stdio {
                    db.0.execute(
                        "INSERT INTO administrator_stdio_revisions VALUES(?,?,?)",
                        rusqlite::params![digest, id, revision],
                    )?;
                }
                Ok(())
            })
            .await?;
        configuration.redactions.retain(|r| r.len() > 3);
        let mut rendered = provider
            .adapter()
            .mcp_configuration(&configuration.native)?;
        rendered["env"] = serde_json::to_value(configuration.env)?;
        rendered["redactions"] = serde_json::to_value(configuration.redactions)?;
        Ok(rendered)
    }

    pub async fn grant(
        &self,
        s: &Service,
        id: &str,
        bearer: &str,
    ) -> Result<(McpServer, GrantScope)> {
        let (server, scope, _) = self.grant_authorized(s, id, bearer).await?;
        Ok((server, scope))
    }

    pub(crate) async fn grant_authorized(
        &self,
        s: &Service,
        id: &str,
        bearer: &str,
    ) -> Result<(
        McpServer,
        GrantScope,
        crate::capabilities::plugin_packages::Authority,
    )> {
        let (id, bearer) = (id.to_owned(), bearer.to_owned());
        let (key, token) = (id.clone(), bearer.clone());
        let (server, scope, run) = s
            .store
            .read(move |db| {
                let (server, scope) = grant_in(db, &key, &token)?;
                let grant = crate::error::required(
                    db.mcp_run_grant(&grant_key(&token))?,
                    "MCP grant not found",
                )?;
                let run = crate::error::required(db.run(&grant.run_id)?, "Run not found")?;
                Ok((server, scope, run))
            })
            .await?;
        let authority = crate::capabilities::plugin_packages::Authority::for_execution(&run)
            .with_guard(move |db| grant_in(db, &id, &bearer).map(|_| ()));
        let authority = crate::delegation::authorize_async_with(s, &run, authority).await?;
        Ok((server, scope, authority))
    }

    pub async fn revoke_run(&self, s: &Service, id: &str) -> Result<()> {
        s.browser_profiles.release_for_run(id);
        let id = id.to_owned();
        s.store.write(move |db| db.revoke_mcp_run(&id)).await
    }
}

fn validate_input(input: &mut McpInput) -> Result<()> {
    input.name = input.name.trim().to_owned();
    input.command = input.command.trim().to_owned();
    input.client_id = input.client_id.trim().to_owned();
    input.scopes = input
        .scopes
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let bounded = |value: &str, max| value.chars().count() <= max;
    if input.name.is_empty()
        || !bounded(&input.name, 100)
        || !bounded(&input.url, 2000)
        || !bounded(&input.command, 1000)
        || !bounded(&input.client_id, 500)
        || !bounded(&input.scopes, 2000)
        || input.args.len() > 100
        || input.args.iter().any(|a| !bounded(a, 4000))
        || input.enabled_tools.as_ref().is_some_and(|tools| {
            tools.len() > 500 || tools.iter().any(|t| t.is_empty() || !bounded(t, 200))
        })
        || input.token.as_ref().is_some_and(|t| !bounded(t, 10000))
        || input
            .client_secret
            .as_ref()
            .is_some_and(|t| !bounded(t, 10000))
        || input.remove_env.len() > 100
    {
        return Err(Error::bad(
            "MCP settings exceed the supported content limits.",
        ));
    }
    if let Some(env) = &input.env {
        for (key, value) in &env.0 {
            let mut chars = key.chars();
            if !chars
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
                || !chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
                || !bounded(value, 10000)
            {
                return Err(Error::bad("Invalid environment variable."));
            }
        }
    }
    if input.transport == record::Transport::Http {
        let invalid =
            || Error::bad("Enter an HTTP(S) URL without embedded credentials or a fragment.");
        let url = url::Url::parse(&input.url).map_err(|_| invalid())?;
        if !["http", "https"].contains(&url.scheme())
            || !url.username().is_empty()
            || url.password().is_some()
            || url.fragment().is_some()
        {
            return Err(invalid());
        }
    } else if input.command.is_empty() || input.auth != AuthKind::None {
        return Err(Error::bad(
            "Command servers require an executable and use environment variables for authentication.",
        ));
    }
    Ok(())
}

pub(crate) fn grant_in(db: &Db<'_>, id: &str, bearer: &str) -> Result<(McpServer, GrantScope)> {
    let expired = || Error::unauthorized("MCP run access expired or was revoked.");
    let grant = db.mcp_run_grant(&grant_key(bearer))?.ok_or_else(expired)?;
    let run = db.run(&grant.run_id)?.ok_or_else(expired)?;
    let server = db.mcp_server(id)?.ok_or_else(expired)?;
    let Some(scope) = grant.servers.get(id) else {
        return Err(expired());
    };
    let revoked = grant.message_id.as_deref() != crate::waits::execution_id(&run).as_str()
        || !run["cancelRequestedAt"].is_null()
        || run["status"] != RunStatus::Running
        || !server.enabled
        || server.revision != scope.revision;
    if revoked {
        return Err(expired());
    }
    let agent = &run["snapshot"]["agent"];
    let current = db
        .agent_snapshot(text(agent, "id"))?
        .ok_or_else(|| Error::forbidden("Agent permissions changed."))?;
    if !covers(&current, agent) {
        return Err(Error::forbidden("Agent permissions were reduced."));
    }
    crate::delegation::authorize_run(db, &run)?;
    Ok((server, scope.clone()))
}

#[cfg(test)]
mod management_authorization_tests {
    use super::*;
    use crate::{
        agent_fixture::AgentFixture,
        plugin_grant_fixture::{Fixture, contribution, support},
    };
    use std::sync::{Arc, atomic::Ordering};

    #[tokio::test]
    async fn queued_work_for_one_connection_does_not_hold_the_lock_map() {
        let mcps = Mcps::default();
        let _first = mcps.lock("first").await;
        let mut waiting = std::pin::pin!(mcps.lock("first"));
        assert!(futures_util::poll!(&mut waiting).is_pending());

        let other = tokio::time::timeout(std::time::Duration::from_secs(1), mcps.lock("other"))
            .await
            .expect("a different connection must remain available");
        drop(other);
    }

    #[tokio::test]
    async fn connection_updates_recheck_delegation_after_waiting_for_the_lock() {
        let f = Fixture::new().await;
        f.marker("live-parent").await;
        f.set(json!([contribution("tool", "grant_probe_post", support())]))
            .await;
        let child =
            f.s.agent_fixture(
                json!({
                    "name": "Child",
                    "access": { "installation": true },
                }),
                None,
            )
            .await
            .unwrap();
        let child_id = text(&child, "id");
        f.set_for(
            child_id,
            json!([contribution(
                "tool",
                "grant_probe_post",
                json!([{ "resourceType": "thread", "id": "support-thread" }])
            )]),
        )
        .await;
        let (_, bearer) = f.delegated(crate::config::MAIN_AGENT_ID, child_id).await;
        let initial = f
            .s
            .mcps
            .save(
                &f.s,
                serde_json::from_value(json!({
                    "name": "Original", "url": "https://service.example.test/mcp", "auth": "none",
                }))
                .unwrap(),
                None,
                None,
            )
            .await
            .unwrap();
        let checked = Arc::new(tokio::sync::Notify::new());
        let completed = checked.clone();
        let (_, authority) = crate::installation_mcp::authorize_with_authority(&f.s, &bearer)
            .await
            .unwrap();
        let authority = authority.with_recheck_guard(move |_| {
            let completed = completed.clone();
            Box::pin(async move {
                completed.notify_one();
                Ok(())
            })
        });
        let authorization = crate::authorization::Authorization::live(&f.s, authority);
        let server_id = initial.server.id.clone();
        let lock = f.s.mcps.lock(&server_id).await;
        let service = f.s.clone();
        let id = server_id.clone();
        let update = tokio::spawn(async move {
            service.mcps.save_live(&service, serde_json::from_value(json!({
                "name": "Forbidden change", "url": "https://service.example.test/mcp", "auth": "none",
            })).unwrap(), Some(&id), Some(initial.server.revision), authorization).await
        });
        tokio::time::timeout(std::time::Duration::from_secs(10), checked.notified())
            .await
            .unwrap();
        f.moved_parent.store(true, Ordering::SeqCst);
        drop(lock);
        let error = update.await.unwrap().unwrap_err();
        assert_eq!(error.status, 403);
        let after = f.s.mcps.server(&f.s, &server_id).await.unwrap();
        assert_eq!(after.name, "Original");
        f.s.shutdown.cancel();
    }
}
