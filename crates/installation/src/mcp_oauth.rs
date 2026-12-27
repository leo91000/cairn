use crate::mcp_client::Authorization;
use crate::{
    auth::{digest, hex_digest, token},
    config::now,
    error::{Error, Result, required},
    mcp_client::Client,
    mcps::{
        ConnectionGuard, Mcps, PROBE_DEADLINE, callback_url,
        record::{ConnectionState, McpServer, OAuthDiscovery, PendingAuthorization},
    },
    network,
    service::Service,
    validation::text,
};
use base64::Engine;
use reqwest::{
    Method,
    header::{HeaderMap, HeaderValue},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::HashMap, future::Future, pin::Pin, sync::LazyLock, time::Duration};
use tokio::time::{Instant, timeout_at};

/// Prefer a protected catalogue's newer challenge when it answers during this session window.
pub(crate) const VERIFIED_OAUTH_CATALOGUE_WINDOW: std::time::Duration =
    std::time::Duration::from_secs(2);

pub(crate) const OPTIONAL_OAUTH_PROBE_LIMIT: std::time::Duration =
    std::time::Duration::from_secs(3);

pub(crate) const ADVERTISED_OAUTH_PROBE_LIMIT: std::time::Duration =
    std::time::Duration::from_secs(6);

#[cfg(test)]
mod tests;

/// Pending authorizations expire after ten minutes.
const PENDING_TTL_MS: i64 = 600_000;

pub(crate) const PROVIDER_UNAVAILABLE: &str =
    "The OAuth provider is temporarily unavailable. Try again.";

pub(crate) const REFRESH_REJECTED: &str =
    "The OAuth provider rejected the refresh token. Sign in again.";

const EXPIRED: &str = "Authorization session expired. Start again from MCP servers.";
pub(crate) const CIMD_REFUSED: &str = "The provider rejected Cairn's OAuth client metadata. Enter a registered client ID under OAuth settings and connect again.";
pub(crate) const ISSUER_CHANGED: &str = "The OAuth issuer changed. Verify the provider, then replace its OAuth client credentials or remove the saved credentials before connecting again.";

pub(crate) const SLACK_CLIENT_REQUIRED: &str =
    "Enter the Client ID from your Slack app under OAuth settings.";

pub(crate) const SLACK_SCOPES_REQUIRED: &str =
    "Enter the Slack user scopes approved for your app under OAuth settings.";

const SLACK_MCP_ENDPOINT: &str = "https://mcp.slack.com/mcp";
const SLACK_OAUTH_ORIGIN: &str = "https://mcp.slack.com";
const SLACK_AUTHORIZATION_ENDPOINT: &str = "https://slack.com/oauth/v2_user/authorize";
const SLACK_TOKEN_ENDPOINT: &str = "https://slack.com/api/oauth.v2.user.access";

static RESOURCE_METADATA: LazyLock<regex::bytes::Regex> = LazyLock::new(|| {
    // An absolute metadata URL requires quotes in an auth parameter. Read the
    // raw field and consume other quoted strings as a whole.
    regex::bytes::Regex::new(
        r#"(?-u)"(?:[^"\\]|\\.)*"|(?:^|[ \t,])(?i:resource_metadata)[ \t]*=[ \t]*"((?:[^"\\]|\\.)*)""#,
    )
    .unwrap()
});

fn pending_key(state: &str) -> String {
    hex_digest(state)
}

fn content_type(value: &'static str) -> HeaderMap {
    HeaderMap::from_iter([(
        "content-type".parse().unwrap(),
        HeaderValue::from_static(value),
    )])
}

async fn get(server: &McpServer, url: &str, authorize: Authorization) -> Result<network::Response> {
    authorize.recheck().await?;
    let response = network::fetch(
        url,
        Method::GET,
        HeaderMap::new(),
        None,
        server.allow_private_network,
    )
    .await?;
    if !(200..300).contains(&response.status) {
        return Err(Error::bad_gateway("OAuth metadata is unavailable."));
    }
    Ok(response)
}

fn valid_url(server: &McpServer, value: &str) -> Result<url::Url> {
    let invalid = || Error::bad("Unsupported authorization URL.");
    let url = url::Url::parse(value).map_err(|_| invalid())?;
    if !["http", "https"].contains(&url.scheme())
        || !url.username().is_empty()
        || url.password().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    if !server.allow_private_network && url.scheme() != "https" {
        return Err(network::private_network_disabled());
    }
    Ok(url)
}

pub(crate) fn advertised_metadata(headers: &HeaderMap) -> Result<Option<String>> {
    let quoted = headers
        .get_all("www-authenticate")
        .iter()
        .flat_map(|value| RESOURCE_METADATA.captures_iter(value.as_bytes()))
        .find_map(|capture| capture.get(1));
    let Some(quoted) = quoted else {
        return Ok(None);
    };

    let mut url = Vec::with_capacity(quoted.len());
    let mut escaped = false;
    for &byte in quoted.as_bytes() {
        if byte == b'\\' && !escaped {
            escaped = true;
            continue;
        }
        url.push(byte);
        escaped = false;
    }
    String::from_utf8(url)
        .map(Some)
        .map_err(|_| Error::bad("Unsupported authorization URL."))
}

pub(crate) fn has_oauth_advertisement(headers: &HeaderMap) -> bool {
    advertised_metadata(headers).is_ok_and(|metadata| metadata.is_some())
}

struct ProtectedResourceMetadata {
    url: String,
    document: Value,
    authorization_server: String,
    private_network: bool,
}

async fn resource_document(
    server: &McpServer,
    url: &str,
    expected_resource: &str,
    equivalent_root: Option<&str>,
    authorize: Authorization,
) -> Result<ProtectedResourceMetadata> {
    let response = get(server, url, authorize).await?;
    let document = response.json()?;
    let resource = text(&document, "resource");
    valid_url(server, resource)?;
    if resource != expected_resource
        && equivalent_root != Some(resource)
        && !resource_covers(resource, expected_resource)
    {
        return Err(Error::bad(
            "OAuth resource does not match the configured MCP server.",
        ));
    }
    let authorization_server = document["authorization_servers"]
        .as_array()
        .and_then(|servers| servers.first())
        .and_then(Value::as_str)
        .ok_or_else(|| Error::bad("OAuth authorization server is missing."))?
        .to_owned();
    valid_url(server, &authorization_server)?;
    Ok(ProtectedResourceMetadata {
        url: url.to_owned(),
        document,
        authorization_server,
        private_network: response.private_network,
    })
}

/// Accept the resource identifier of an enclosing location on the same origin, as the
/// MCP SDKs do (`checkResourceAllowed`): Slack names `https://mcp.slack.com` for its
/// `/mcp` endpoint. The resource must be spelled canonically, without a query, and its
/// path must end on a segment boundary of the endpoint path, so `/api` covers `/api/mcp`
/// but not `/api-other`, `/mcp/` does not cover `/mcp`, and another scheme, host or port
/// never matches.
fn resource_covers(resource: &str, endpoint: &str) -> bool {
    let (Ok(resource_url), Ok(endpoint_url)) =
        (url::Url::parse(resource), url::Url::parse(endpoint))
    else {
        return false;
    };

    let canonical = resource_url.as_str();
    let bare_origin = resource_url.path() == "/" && format!("{resource}/") == canonical;
    if resource != canonical && !bare_origin {
        return false;
    }
    if resource_url.query().is_some() || resource_url.fragment().is_some() {
        return false;
    }
    if resource_url.origin() != endpoint_url.origin() {
        return false;
    }

    let with_slash = |path: &str| {
        if path.ends_with('/') {
            path.to_owned()
        } else {
            format!("{path}/")
        }
    };
    let resource_path = resource_url.path();
    let endpoint_path = endpoint_url.path();
    resource_path.len() <= endpoint_path.len()
        && with_slash(endpoint_path).starts_with(&with_slash(resource_path))
}

/// Try advertised metadata first. Without an advertised URL, validate each
/// well-known candidate before accepting it (RFC 9728 §3.3).
async fn protected_resource(
    server: &McpServer,
    endpoint: &url::Url,
    probe_url: &str,
    advertised: Option<String>,
    authorize: Authorization,
) -> Result<ProtectedResourceMetadata> {
    if let Some(url) = advertised {
        return resource_document(server, &url, probe_url, None, authorize).await;
    }

    let origin = &endpoint[..url::Position::BeforePath];
    let root = format!("{origin}/.well-known/oauth-protected-resource");
    let path = endpoint.path();
    let metadata_path = path.strip_suffix('/').unwrap_or(path);
    let query = &endpoint[url::Position::AfterPath..];
    let metadata_url = format!("{root}{metadata_path}{query}");
    // HTTP treats an empty path and `/` as equivalent at the origin. Both exact
    // identifiers derive the same well-known URL and keep the same query.
    let bare_root = format!("{origin}{query}");
    let equivalent_root = (path == "/").then(|| {
        if probe_url == bare_root {
            endpoint.as_str()
        } else {
            bare_root.as_str()
        }
    });
    let candidate = resource_document(
        server,
        &metadata_url,
        probe_url,
        equivalent_root,
        authorize.clone(),
    )
    .await;
    if candidate.is_ok() || metadata_url == root {
        return candidate;
    }
    // The origin-level document may name the origin or any other enclosing location.
    let fallback = resource_document(server, &root, probe_url, None, authorize).await;
    if fallback
        .as_ref()
        .is_err_and(network::requires_private_network)
    {
        return fallback;
    }
    fallback.or(candidate)
}

#[derive(Debug)]
pub(crate) struct OAuthProbe {
    pub private_network: bool,
    pub token_error: Option<Error>,
}

/// Verify OAuth metadata separately from the token endpoint's current availability.
pub(crate) async fn verify_oauth_metadata(
    server: &McpServer,
    challenge: &HeaderMap,
    authorize: Authorization,
) -> Result<(OAuthDiscovery, OAuthProbe)> {
    let (endpoint, resource) = resource_endpoint(server)?;
    let advertised = advertised_metadata(challenge)?;
    load_oauth_candidate(server, &endpoint, &resource, advertised, authorize).await
}

/// The selected provider's client registration is optional, separate from OAuth discovery.
pub(crate) async fn probe_registration_network(
    s: &Service,
    discovery: &OAuthDiscovery,
    authorize: &Authorization,
) -> Result<Option<bool>> {
    let registration = discovery.server("registration_endpoint");
    if registration.is_empty() {
        return Ok(None);
    }
    authorize.recheck().await?;
    let private = tokio::time::timeout(
        Duration::from_secs(1),
        network::private_endpoint(registration),
    )
    .await
    .ok()
    .and_then(Result::ok);
    if private == Some(true)
        && discovery.server_flag("client_id_metadata_document_supported")
        && let Ok(callback) = callback_url(s).await
    {
        let cimd = tokio::time::timeout(
            Duration::from_secs(1),
            published_cimd_client(s, discovery, &callback, authorize),
        )
        .await;
        // A probe timeout cannot establish that sign-in uses dynamic registration.
        if match cimd {
            Ok(result) => result?.is_some(),
            Err(_) => true,
        } {
            return Ok(None);
        }
    }
    Ok(private)
}

async fn authorization_endpoints_are_private(
    server: &McpServer,
    issuer: &Value,
    authorize: &Authorization,
) -> Result<OAuthProbe> {
    // Registration is optional. Its policy is enforced when the client uses that path.
    let browser = valid_url(server, text(issuer, "authorization_endpoint"))?;
    // The browser resolves its own authorization host. For literals, the network
    // check classifies the address without making a DNS request.
    let private_browser = match browser.host() {
        Some(url::Host::Ipv4(_) | url::Host::Ipv6(_)) => {
            authorize.recheck().await?;
            network::private_endpoint(browser.as_str()).await?
        }
        Some(url::Host::Domain(host)) => {
            let host = host.trim_end_matches('.');
            browser.scheme() == "http"
                || matches!(host, "localhost" | "home.arpa")
                || [".localhost", ".local", ".internal", ".home.arpa"]
                    .into_iter()
                    .any(|suffix| host.ends_with(suffix))
        }
        None => false,
    };
    authorize.recheck().await?;
    let token = valid_url(server, text(issuer, "token_endpoint"))?;
    match network::private_endpoint(token.as_str()).await {
        Ok(private_token) => Ok(OAuthProbe {
            private_network: private_browser || private_token,
            token_error: None,
        }),
        Err(error) if matches!(error.status, 502 | 504) => Ok(OAuthProbe {
            private_network: private_browser || token.scheme() == "http",
            token_error: Some(error),
        }),
        Err(error) => Err(error),
    }
}

fn resource_endpoint(server: &McpServer) -> Result<(url::Url, String)> {
    let endpoint = valid_url(server, &server.url)?;
    let configured_without_query = server.url.split('?').next().unwrap_or(&server.url);
    let configured_has_path = configured_without_query
        .split_once("://")
        .is_some_and(|(_, authority_and_path)| authority_and_path.contains('/'));
    let origin = &endpoint[..url::Position::BeforePath];
    let path_and_query = &endpoint[url::Position::BeforePath..];
    // Preserve a bare origin as the resource identifier, with the canonical
    // authority. HTTP uses `/` as the request target for an empty path.
    let resource_suffix = if endpoint.path() == "/" && !configured_has_path {
        &path_and_query[1..]
    } else {
        path_and_query
    };
    let resource = format!("{origin}{resource_suffix}");
    Ok((endpoint, resource))
}

async fn load_oauth_candidate(
    server: &McpServer,
    endpoint: &url::Url,
    resource: &str,
    advertised: Option<String>,
    authorize: Authorization,
) -> Result<(OAuthDiscovery, OAuthProbe)> {
    let resource =
        protected_resource(server, endpoint, resource, advertised, authorize.clone()).await?;
    let issuer =
        authorization_metadata(server, &resource.authorization_server, authorize.clone()).await?;
    authorize.recheck().await?;
    let private_issuer = network::private_endpoint(&resource.authorization_server).await?;
    let mut probe = authorization_endpoints_are_private(server, &issuer, &authorize).await?;
    probe.private_network |= resource.private_network || private_issuer;
    if probe.private_network && !server.allow_private_network {
        return Err(network::private_network_disabled());
    }
    Ok((
        OAuthDiscovery {
            authorization_server_url: resource.authorization_server,
            resource_metadata_url: resource.url,
            resource_metadata: resource.document,
            authorization_server_metadata: issuer,
        },
        probe,
    ))
}

fn reachable_oauth_candidate(
    (discovery, probe): (OAuthDiscovery, OAuthProbe),
) -> Result<OAuthDiscovery> {
    match probe.token_error {
        Some(error) => Err(error),
        None => Ok(discovery),
    }
}

struct CatalogueAdvertisement {
    metadata: Option<String>,
    denied: bool,
    in_window: bool,
}

impl CatalogueAdvertisement {
    fn requires_new_metadata(&self, discovery: &Option<String>) -> bool {
        self.denied && self.metadata.is_some() && self.metadata != *discovery
    }
}

async fn ready_oauth_candidate(
    deadline: Instant,
    server: &McpServer,
    endpoint: &url::Url,
    resource: &str,
    advertised: Option<String>,
    authorize: Authorization,
) -> Result<OAuthDiscovery> {
    timeout_at(
        deadline,
        load_oauth_candidate(server, endpoint, resource, advertised, authorize),
    )
    .await
    .map_err(|_| Error::gateway_timeout("OAuth metadata took too long to answer."))?
    .and_then(reachable_oauth_candidate)
}

/// Try the anonymous handshake first so its advertisement can choose the provider.
/// After that window, verify well-known metadata even if negotiation is still pending.
pub(crate) async fn negotiate_anonymous<T>(
    client: &mut Client,
    deadline: Instant,
    preferred_until: Instant,
    mut well_known: Pin<&mut impl Future<Output = Result<T>>>,
) -> (Result<()>, Option<Result<T>>) {
    let handshake = timeout_at(deadline, client.negotiate_http());
    let speculative = async {
        tokio::time::sleep_until(preferred_until).await;
        well_known.as_mut().await
    };
    tokio::pin!(handshake, speculative);
    let timed_out = || Err(Error::gateway_timeout("MCP negotiation timed out."));
    tokio::select! {
        biased;
        result = &mut handshake => (result.unwrap_or_else(|_| timed_out()), None),
        fallback = &mut speculative => {
            let result = if fallback.is_ok() {
                timed_out()
            } else {
                handshake.await.unwrap_or_else(|_| timed_out())
            };
            (result, Some(fallback))
        }
    }
}

async fn discover_oauth(server: &McpServer, authorize: Authorization) -> Result<OAuthDiscovery> {
    let (endpoint, resource) = resource_endpoint(server)?;
    let mut client = Client::anonymous(server, authorize.clone())?;
    let started = Instant::now();
    let preferred_until = started + VERIFIED_OAUTH_CATALOGUE_WINDOW;
    // Leave room inside the enclosing relay deadline to publish the authorization.
    let deadline = started + Duration::from_secs(22);
    let result = async {
        let well_known = ready_oauth_candidate(
            deadline, server, &endpoint, &resource, None, authorize.clone(),
        );
        tokio::pin!(well_known);
        let (negotiated, verified_well_known) =
            negotiate_anonymous(&mut client, deadline, preferred_until, well_known.as_mut()).await;
        let initial_metadata = client.auth_challenge().map(advertised_metadata).transpose()?.flatten();
        let verify_initial = async {
            if initial_metadata.is_some() {
                ready_oauth_candidate(
                    deadline, server, &endpoint, &resource, initial_metadata.clone(), authorize.clone(),
                ).await
            } else if let Some(result) = verified_well_known {
                result
            } else {
                well_known.await
            }
        };
        if let Err(error) = negotiated {
            let recognized = crate::mcp_client::upstream_access_denied(&error)
                || client.server_info.is_some();
            if network::requires_private_network(&error) {
                return Err(error);
            }
            let candidate = verify_initial.await;
            if recognized || candidate.is_ok() || candidate.as_ref().is_err_and(network::requires_private_network) {
                return candidate;
            }
            return Err(error);
        }

        let metadata_preference_deadline = Instant::now() + if initial_metadata.is_some() {
            ADVERTISED_OAUTH_PROBE_LIMIT
        } else {
            OPTIONAL_OAUTH_PROBE_LIMIT
        };
        let inspect_catalogue = async {
            let result = timeout_at(started + PROBE_DEADLINE, client.discover_anonymous()).await;
            Ok::<_, Error>(CatalogueAdvertisement {
                metadata: client.auth_challenge().map(advertised_metadata).transpose()?.flatten(),
                denied: matches!(result, Ok(Err(error)) if crate::mcp_client::upstream_access_denied(&error)),
                in_window: Instant::now() <= preferred_until,
            })
        };
        tokio::pin!(verify_initial, inspect_catalogue);
        let (initial, initial_preferred, observed) = tokio::select! {
            initial = &mut verify_initial => {
                let initial_preferred = initial.is_ok() && Instant::now() <= metadata_preference_deadline;
                let observed = if initial_preferred {
                    timeout_at(preferred_until, &mut inspect_catalogue).await.ok().transpose()?
                } else {
                    Some(inspect_catalogue.await?)
                };
                (Some(initial), initial_preferred, observed)
            }
            observed = &mut inspect_catalogue => {
                let observed = observed?;
                let (initial, initial_preferred) = if !observed.requires_new_metadata(&initial_metadata) {
                    // The initial metadata is the only candidate. An explicit Sign in can wait
                    // longer for that candidate than a best-effort form probe.
                    (Some(verify_initial.await), false)
                } else if observed.in_window {
                    (None, false)
                } else {
                    let result = timeout_at(metadata_preference_deadline, &mut verify_initial).await.ok();
                    let preferred = result.as_ref().is_some_and(Result::is_ok);
                    (result, preferred)
                };
                (initial, initial_preferred, Some(observed))
            }
        };
        if let Some(initial) = initial
            && observed.as_ref().is_none_or(|catalogue| {
                !catalogue.requires_new_metadata(&initial_metadata)
                    || (initial_preferred && !catalogue.in_window)
            })
        {
            return initial;
        }
        let observed = observed.expect("a superseding catalogue always supplies its evidence");
        ready_oauth_candidate(deadline, server, &endpoint, &resource, observed.metadata, authorize.clone()).await
    }.await;
    let _ = tokio::time::timeout(
        std::time::Duration::from_millis(400),
        client.close_catalog_refresh(),
    )
    .await;
    result
}

async fn discover(
    s: &Service,
    server: &McpServer,
    authorize: Authorization,
) -> Result<OAuthDiscovery> {
    let discovery = Box::pin(discover_oauth(server, authorize.clone())).await?;
    let stored = discovery.clone();
    authorize.recheck().await?;
    s.mcps
        .update_secrets_live(
            s,
            &server.id,
            |secrets| secrets.discovery = Some(stored),
            authorize,
        )
        .await?;
    Ok(discovery)
}

async fn authorization_metadata(
    server: &McpServer,
    issuer: &str,
    authorize: Authorization,
) -> Result<Value> {
    let issuer_url = valid_url(server, issuer)?;
    let suffix = issuer_url.path().trim_end_matches('/');
    let origin = issuer_url.origin().ascii_serialization();
    let urls = [
        format!("{origin}/.well-known/oauth-authorization-server{suffix}"),
        format!("{origin}/.well-known/openid-configuration{suffix}"),
        format!("{origin}{suffix}/.well-known/openid-configuration"),
    ];
    let mut metadata = None;
    for url in urls {
        match get(server, &url, authorize.clone())
            .await
            .and_then(|response| response.json())
        {
            Ok(value) => {
                metadata = Some(value);
                break;
            }
            Err(error) if network::requires_private_network(&error) => return Err(error),
            Err(_) => {}
        }
    }
    let metadata = required(metadata, "OAuth authorization metadata is unavailable.")?;
    if text(&metadata, "issuer") != issuer {
        return Err(Error::bad(
            "OAuth authorization server identity does not match discovery.",
        ));
    }
    for key in ["authorization_endpoint", "token_endpoint"] {
        valid_url(server, text(&metadata, key))?;
    }
    let lacks_s256 = metadata["code_challenge_methods_supported"]
        .as_array()
        .is_some_and(|methods| !methods.iter().any(|m| m == "S256"));
    if lacks_s256 {
        return Err(Error::bad("This OAuth server does not support S256 PKCE."));
    }
    Ok(metadata)
}

/// Credentials for a configured, dynamically registered or CIMD client.
struct OAuthClient {
    id: String,
    secret: String,
    auth_method: String,
    cimd: bool,
}

impl OAuthClient {
    fn from_registration(client: &Value) -> Self {
        Self {
            id: text(client, "client_id").to_owned(),
            secret: text(client, "client_secret").to_owned(),
            auth_method: text(client, "token_endpoint_auth_method").to_owned(),
            cimd: false,
        }
    }

    fn cimd(id: String) -> Self {
        Self {
            id,
            secret: String::new(),
            auth_method: "none".into(),
            cimd: true,
        }
    }
}

#[derive(Serialize)]
struct ClientRegistration<'a> {
    client_name: &'static str,
    redirect_uris: [&'a str; 1],
    grant_types: [&'static str; 2],
    response_types: [&'static str; 1],
    token_endpoint_auth_method: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope: Option<&'a str>,
}

async fn register(
    server: &McpServer,
    endpoint: &str,
    redirect_uri: &str,
    authorize: Authorization,
) -> Result<Value> {
    authorize.recheck().await?;
    valid_url(server, endpoint)?;
    let registration = ClientRegistration {
        client_name: "Cairn",
        redirect_uris: [redirect_uri],
        grant_types: ["authorization_code", "refresh_token"],
        response_types: ["code"],
        token_endpoint_auth_method: "none",
        scope: Some(server.scopes.as_str()).filter(|scopes| !scopes.is_empty()),
    };
    authorize.recheck().await?;
    let response = network::fetch(
        endpoint,
        Method::POST,
        content_type("application/json"),
        Some(serde_json::to_vec(&registration)?),
        server.allow_private_network,
    )
    .await?;
    if !(200..300).contains(&response.status) {
        return Err(Error::bad("OAuth client registration failed."));
    }
    let client = response.json()?;
    if text(&client, "client_id").is_empty() {
        return Err(Error::bad(
            "OAuth server returned invalid client information.",
        ));
    }
    if client.get("redirect_uris").is_some() && !includes_redirect(&client, redirect_uri) {
        return Err(Error::bad(
            "The OAuth provider did not register Cairn's callback URL.",
        ));
    }
    Ok(client)
}

async fn client(
    s: &Service,
    server: &McpServer,
    discovery: &OAuthDiscovery,
    authorize: Authorization,
    authorization_redirect: Option<&str>,
) -> Result<OAuthClient> {
    let secrets = s.mcps.server_secrets(s, &server.id).await?;
    let issuer = discovery.server("issuer");
    if !server.client_id.is_empty() {
        match secrets.client_issuer.as_deref() {
            Some(previous) if previous != issuer => {
                return Err(Error::unauthorized(ISSUER_CHANGED));
            }
            None if authorization_redirect.is_some() => {
                s.mcps
                    .update_secrets_live(
                        s,
                        &server.id,
                        |secrets| {
                            secrets.client_issuer = Some(issuer.to_owned());
                        },
                        authorize,
                    )
                    .await?;
            }
            // A legacy refresh can use its stored discovery without writing
            // credentials before the token exchange is complete.
            _ => {}
        }
        return Ok(OAuthClient {
            id: server.client_id.clone(),
            secret: secrets.client_secret().to_owned(),
            auth_method: String::new(),
            cimd: false,
        });
    }
    if let Some(id) = secrets.cimd_client_id {
        return Ok(OAuthClient::cimd(id));
    }
    if let Some(callback) = authorization_redirect
        && let Some(id) = published_cimd_client(s, discovery, callback, &authorize).await?
    {
        if !discovery.authorization_server_metadata["code_challenge_methods_supported"]
            .as_array()
            .is_some_and(|methods| methods.iter().any(|method| method == "S256"))
        {
            return Err(Error::bad(
                "The OAuth provider must advertise S256 PKCE for CIMD.",
            ));
        }
        return Ok(OAuthClient::cimd(id));
    }
    let registration_matches = secrets.client_issuer.as_deref() == Some(issuer)
        || (authorization_redirect.is_none() && secrets.client_issuer.is_none());
    if let Some(client) = secrets.client.as_ref().filter(|registration| {
        registration_matches
            && !text(registration, "client_id").is_empty()
            && authorization_redirect.is_none_or(|callback| {
                match secrets.registration_redirect_uri.as_deref() {
                    Some(registered) => callback == registered,
                    None => includes_redirect(registration, callback),
                }
            })
    }) {
        return Ok(OAuthClient::from_registration(client));
    }
    if authorization_redirect.is_none() && secrets.client.is_some() {
        return Err(Error::unauthorized(ISSUER_CHANGED));
    }
    let endpoint = discovery.server("registration_endpoint");
    if endpoint.is_empty() {
        if is_slack_oauth(server, discovery) {
            return Err(Error::bad(SLACK_CLIENT_REQUIRED));
        }
        return Err(Error::bad(
            "Enter an OAuth client ID registered with this provider.",
        ));
    }
    let redirect_uri = match authorization_redirect {
        Some(redirect) => redirect.to_owned(),
        None => callback_url(s).await?,
    };
    let client = register(server, endpoint, &redirect_uri, authorize.clone()).await?;
    let registered = OAuthClient::from_registration(&client);
    authorize.recheck().await?;
    s.mcps
        .update_secrets_live(
            s,
            &server.id,
            |secrets| {
                secrets.client = Some(client);
                secrets.client_issuer = Some(issuer.to_owned());
                secrets.registration_redirect_uri = Some(redirect_uri);
            },
            authorize,
        )
        .await?;
    Ok(registered)
}

fn public_cimd_origin(origin: &str) -> bool {
    url::Url::parse(origin).is_ok_and(|url| {
        url.scheme() == "https"
            && url.host().is_some_and(|host| match host {
                url::Host::Domain(host) => {
                    let host = host.trim_end_matches('.');
                    host.contains('.')
                        && ![
                            ".localhost",
                            ".local",
                            ".home.arpa",
                            ".invalid",
                            ".test",
                            ".example",
                        ]
                        .into_iter()
                        .any(|suffix| host.ends_with(suffix))
                        && host != "home.arpa"
                }
                url::Host::Ipv4(ip) => !network::private(ip.into()) && !ip.is_documentation(),
                url::Host::Ipv6(ip) => !network::private(ip.into()),
            })
    })
}

async fn published_cimd_client(
    s: &Service,
    discovery: &OAuthDiscovery,
    callback: &str,
    authorize: &Authorization,
) -> Result<Option<String>> {
    if discovery.server_flag("client_id_metadata_document_supported")
        && let Some((origin, installation)) =
            crate::relay::beacon_address(&s.config.data_dir).await?
        && public_cimd_origin(&origin)
    {
        let id = cairn_protocol::mcp_oauth::client_metadata_url(&origin, &installation);
        authorize.recheck().await?;
        if has_cimd_document(s, &id, callback).await {
            return Ok(Some(id));
        }
    }
    Ok(None)
}

async fn has_cimd_document(_s: &Service, id: &str, callback: &str) -> bool {
    let matches = |document: &Value| {
        document["client_id"] == id
            && !text(document, "client_name").is_empty()
            && includes_redirect(document, callback)
    };
    #[cfg(test)]
    if let Some(document) = _s.mcps.cimd_fixture_documents.lock().await.get(id) {
        return matches(document);
    }

    // Check the public Beacon route before choosing CIMD. A claimed HTTPS
    // origin by itself does not make its document reachable or deployed.
    let mut headers = HeaderMap::new();
    headers.insert("accept", HeaderValue::from_static("application/json"));
    let response = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        network::fetch_with_response_limit(
            id,
            Method::GET,
            headers,
            None,
            false,
            Some(16 * 1024),
            |_, _| None,
        ),
    )
    .await;
    matches!(response, Ok(Ok(response)) if response.status == 200 && response.json().is_ok_and(|document| matches(&document)))
}

fn includes_redirect(document: &Value, callback: &str) -> bool {
    document["redirect_uris"]
        .as_array()
        .is_some_and(|uris| uris.iter().any(|uri| uri == callback))
}

/// Applies the client's token endpoint authentication: HTTP Basic credentials
/// (returned as an `Authorization` value) or a `client_secret` form parameter.
fn authenticate_client(
    client: &OAuthClient,
    discovery: &OAuthDiscovery,
    parameters: &mut HashMap<String, String>,
) -> Result<Option<String>> {
    if client.secret.is_empty() {
        return Ok(None);
    }
    let method = client.auth_method.as_str();
    let supported =
        &discovery.authorization_server_metadata["token_endpoint_auth_methods_supported"];
    let only_basic = supported.as_array().is_some_and(|methods| {
        methods.iter().any(|m| m == "client_secret_basic")
            && !methods.iter().any(|m| m == "client_secret_post")
    });
    if method == "client_secret_basic" || (method.is_empty() && only_basic) {
        let encode = |value: &str| {
            url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>()
        };
        let credentials = format!("{}:{}", encode(&client.id), encode(&client.secret));
        parameters.remove("client_id");
        let encoded = base64::engine::general_purpose::STANDARD.encode(credentials);
        return Ok(Some(format!("Basic {encoded}")));
    }
    if method.is_empty() || method == "client_secret_post" {
        parameters.insert("client_secret".into(), client.secret.clone());
        return Ok(None);
    }
    Err(Error::bad(
        "Unsupported OAuth client authentication method.",
    ))
}

fn is_slack_oauth(server: &McpServer, discovery: &OAuthDiscovery) -> bool {
    discovery.authorization_server_url == SLACK_OAUTH_ORIGIN
        && resource_endpoint(server).is_ok_and(|(_, url)| url == SLACK_MCP_ENDPOINT)
}

fn validate_tokens(server: &McpServer, discovery: &OAuthDiscovery, tokens: &Value) -> Result<()> {
    let token_type = text(tokens, "token_type");
    let slack_exchange = discovery.server("token_endpoint") == SLACK_TOKEN_ENDPOINT
        && is_slack_oauth(server, discovery);
    // Slack's user-token exchange labels a bearer credential with its user token class.
    let slack_user_token = slack_exchange && token_type == "user";
    // Slack's authorization-code and refresh responses carry a Boolean success flag.
    let slack_failed = slack_exchange && tokens["ok"] != true;
    if text(tokens, "access_token").is_empty()
        || slack_failed
        || !(token_type.eq_ignore_ascii_case("bearer") || slack_user_token)
    {
        return Err(Error::unauthorized("OAuth returned invalid credentials."));
    }
    let valid_lifetime = tokens["expires_in"]
        .as_f64()
        .is_some_and(|n| n.is_finite() && (0. ..=315_360_000.).contains(&n));
    if tokens.get("expires_in").is_some() && !valid_lifetime {
        return Err(Error::unauthorized(
            "OAuth returned an invalid token lifetime.",
        ));
    }
    Ok(())
}

async fn exchange(
    s: &Service,
    server: &McpServer,
    mut parameters: HashMap<String, String>,
    discovery: &OAuthDiscovery,
    authorize: Authorization,
) -> Result<()> {
    let client = client(s, server, discovery, authorize.clone(), None).await?;
    parameters.insert("client_id".into(), client.id.clone());
    let authorization = authenticate_client(&client, discovery, &mut parameters)?;
    parameters.insert("resource".into(), discovery.resource().to_owned());
    let endpoint = discovery.server("token_endpoint");
    valid_url(server, endpoint)?;
    let mut headers = content_type("application/x-www-form-urlencoded");
    if let Some(value) = authorization {
        let value = HeaderValue::from_str(&value)
            .map_err(|_| Error::bad("Invalid OAuth client credentials."))?;
        headers.insert("authorization", value);
    }
    let body = serde_urlencoded::to_string(&parameters).map_err(Error::internal)?;
    authorize.recheck().await?;
    let response = network::fetch(
        endpoint,
        Method::POST,
        headers,
        Some(body.into_bytes()),
        server.allow_private_network,
    )
    .await?;
    let refreshing = parameters
        .get("grant_type")
        .is_some_and(|grant| grant == "refresh_token");
    if !(200..300).contains(&response.status) {
        let body = response.json().unwrap_or_default();
        let code = text(&body, "error");
        if matches!(response.status, 408 | 429 | 500..=599)
            || matches!(code, "temporarily_unavailable" | "server_error")
        {
            return Err(Error::bad_gateway(PROVIDER_UNAVAILABLE));
        }
        if client.cimd && cimd_refused(code) {
            return Err(Error::unauthorized(CIMD_REFUSED));
        }
        if refreshing && code == "invalid_grant" {
            return Err(Error::unauthorized(REFRESH_REJECTED));
        }
        return Err(Error::unauthorized("Sign in to connect this server."));
    }
    let mut tokens = response.json()?;
    validate_tokens(server, discovery, &tokens)?;
    // Servers may omit an unchanged refresh token from a refresh response.
    if refreshing && tokens.get("refresh_token").is_none() {
        let previous = parameters.get("refresh_token").cloned().unwrap_or_default();
        tokens["refresh_token"] = previous.into();
    }
    let expires = tokens["expires_in"]
        .as_f64()
        .map(|seconds| now() + (seconds * 1000.) as i64);
    authorize.recheck().await?;
    s.mcps
        .update_secrets_live(
            s,
            &server.id,
            |secrets| {
                secrets.tokens = Some(tokens);
                secrets.token_expires_at = expires;
            },
            authorize,
        )
        .await
}

pub(crate) async fn refresh_authorized(
    s: &Service,
    server: &McpServer,
    authorize: Authorization,
) -> Result<()> {
    let secrets = s.mcps.server_secrets(s, &server.id).await?;
    let refresh = secrets.refresh_token();
    if refresh.is_empty() {
        return Err(Error::unauthorized("Sign in to connect this server."));
    }
    let discovery = match secrets.discovery.clone() {
        Some(discovery) => discovery,
        None if !server.client_id.is_empty() => {
            return Err(Error::unauthorized(
                "The OAuth issuer is unknown. Connect this server again.",
            ));
        }
        None => discover(s, server, authorize.clone()).await?,
    };
    let parameters = HashMap::from([
        ("grant_type".into(), "refresh_token".into()),
        ("refresh_token".into(), refresh.into()),
    ]);
    exchange(s, server, parameters, &discovery, authorize).await
}

/// The authorization endpoint URL with PKCE, state, resource and scope parameters.
fn authorization_url(
    server: &McpServer,
    discovery: &OAuthDiscovery,
    client: &OAuthClient,
    verifier: &str,
    nonce: &str,
    redirect_uri: &str,
) -> Result<url::Url> {
    let mut url = valid_url(server, discovery.server("authorization_endpoint"))?;
    url.query_pairs_mut().extend_pairs([
        ("response_type", "code"),
        ("client_id", &client.id),
        ("redirect_uri", redirect_uri),
        ("code_challenge", &digest(verifier)),
        ("code_challenge_method", "S256"),
        ("state", nonce),
        ("resource", discovery.resource()),
    ]);
    let scope = if discovery.server("authorization_endpoint") == SLACK_AUTHORIZATION_ENDPOINT
        && is_slack_oauth(server, discovery)
    {
        let scope = server
            .scopes
            .split(|c: char| c == ',' || c.is_ascii_whitespace())
            .filter(|scope| !scope.is_empty())
            .collect::<Vec<_>>()
            .join(",");
        if scope.is_empty() {
            return Err(Error::bad(SLACK_SCOPES_REQUIRED));
        }
        scope
    } else if server.scopes.is_empty() {
        discovery.resource_metadata["scopes_supported"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        server.scopes.clone()
    };
    if !scope.is_empty() {
        url.query_pairs_mut().append_pair("scope", &scope);
    }
    Ok(url)
}

use cairn_contracts::McpConnectionStatus as NativeCallback;

pub(crate) const SIGN_IN_CHANGED: &str = "This connection changed before sign-in could start.";

pub(crate) struct CallbackOutcome {
    pub(crate) result: String,
    pub(crate) connection_id: String,
}

impl Mcps {
    pub async fn connect(&self, s: &Service, id: &str, session: &str) -> Result<Value> {
        self.connect_mode(s, id, session, false, None).await
    }

    pub async fn connect_native(&self, s: &Service, id: &str, session: &str) -> Result<Value> {
        self.connect_mode(s, id, session, true, None).await
    }

    pub(crate) async fn connect_mode(
        &self,
        s: &Service,
        id: &str,
        session: &str,
        native: bool,
        revision: Option<u64>,
    ) -> Result<Value> {
        let _guard = self.lock(id).await;
        let mut server = self.server(s, id).await?;
        if revision.is_some_and(|revision| revision != server.revision) {
            return Err(Error::conflict(SIGN_IN_CHANGED));
        }
        if !server.uses_oauth() || !server.is_http() {
            return Err(Error::bad("This connection does not use OAuth."));
        }
        let connection_id = id.to_owned();
        s.store
            .write(move |db| db.cancel_mcp_oauth(&connection_id))
            .await?;
        let manual_client = !server.client_id.is_empty();
        self.update_secrets(s, id, |secrets| secrets.clear_authorization(manual_client))
            .await?;
        server.reset_state(ConnectionState::NeedsAuth);
        self.put_server(s, &server).await?;
        let result = self.authorize(s, &server, session, native).await;
        if let Err(error) = &result {
            self.failure(s, server, error).await?;
        }
        result
    }

    /// Starts an authorization and returns the URL the user signs in at.
    async fn authorize(
        &self,
        s: &Service,
        server: &McpServer,
        session: &str,
        native: bool,
    ) -> Result<Value> {
        let discovery = discover(s, server, Authorization::new(s, |_| Ok(()))).await?;
        let redirect_uri = callback_url(s).await?;
        let client = client(
            s,
            server,
            &discovery,
            Authorization::new(s, |_| Ok(())),
            Some(&redirect_uri),
        )
        .await?;
        let verifier = token();
        let nonce = token();
        let url = authorization_url(
            server,
            &discovery,
            &client,
            &verifier,
            &nonce,
            &redirect_uri,
        )?;
        self.update_secrets(s, &server.id, |secrets| {
            secrets.verifier = Some(verifier);
            secrets.cimd_client_id = client.cimd.then_some(client.id);
            secrets.oauth_redirect_uri = Some(redirect_uri);
        })
        .await?;
        let expires = now() + PENDING_TTL_MS;
        let pending = PendingAuthorization {
            connection_id: server.id.clone(),
            revision: server.revision,
            session: hex_digest(session),
            nonce: nonce.clone(),
            native,
            expires_at: expires,
            callback: None,
        };
        let vault = s.vault.clone();
        s.store
            .transaction(move |db| {
                db.save_pending_mcp_oauth(&pending_key(&nonce), &pending, &vault)
            })
            .await?;
        Ok(json!({ "url": url.as_str() }))
    }

    /// The browser may return a code, but only the initiating authenticated native
    /// session can exchange it. No session cookie or token is transferred to the browser.
    pub async fn capture_native_callback(
        &self,
        s: &Service,
        parameters: &HashMap<String, String>,
    ) -> Result<bool> {
        let Some(state) = parameters.get("state").filter(|v| v.len() <= 1000) else {
            return Ok(false);
        };
        let key = pending_key(state);
        let values: HashMap<String, String> = parameters
            .iter()
            .filter(|(key, _)| ["state", "code", "iss", "error"].contains(&key.as_str()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        if values.values().any(|v| v.len() > 10000) {
            return Err(Error::bad("Invalid OAuth callback."));
        }
        let vault = s.vault.clone();
        s.store
            .transaction(move |db| {
                let Some(mut pending) = db.pending_mcp_oauth(&key, &vault)? else {
                    return Ok(false);
                };
                if !pending.native {
                    return Ok(false);
                }
                // First response wins; a replay cannot replace the captured code or extend its TTL.
                if pending.callback.is_none() {
                    pending.callback = Some(values);
                    db.save_pending_mcp_oauth(&key, &pending, &vault)?;
                }
                Ok(true)
            })
            .await
    }

    pub async fn finish_native_callback(
        &self,
        s: &Service,
        id: &str,
        session: &str,
    ) -> Result<Value> {
        let session_digest = hex_digest(session);
        let id = id.to_owned();
        let vault = s.vault.clone();
        let pending = s
            .store
            .read(move |db| db.pending_mcp_session(&id, &session_digest, &vault))
            .await?;
        let status = match pending {
            None => NativeCallback {
                pending: false,
                result: Some("expired".into()),
            },
            Some(PendingAuthorization { callback: None, .. }) => NativeCallback {
                pending: true,
                result: None,
            },
            Some(PendingAuthorization {
                callback: Some(parameters),
                ..
            }) => NativeCallback {
                pending: false,
                result: Some(self.callback(s, &parameters, session).await?),
            },
        };
        Ok(serde_json::to_value(status)?)
    }

    pub async fn callback(
        &self,
        s: &Service,
        parameters: &HashMap<String, String>,
        session: &str,
    ) -> Result<String> {
        Ok(self.callback_outcome(s, parameters, session).await?.result)
    }

    pub(crate) async fn callback_outcome(
        &self,
        s: &Service,
        parameters: &HashMap<String, String>,
        session: &str,
    ) -> Result<CallbackOutcome> {
        let state = parameters.get("state").map_or("", String::as_str);
        let key = pending_key(state);
        let vault = s.vault.clone();
        let pending = required(
            s.store
                .read({
                    let key = key.clone();
                    let vault = vault.clone();
                    move |db| db.pending_mcp_oauth(&key, &vault)
                })
                .await?,
            EXPIRED,
        )?;
        if pending.session != hex_digest(session) {
            return Err(Error::bad(EXPIRED));
        }
        let id = pending.connection_id.as_str();
        let outcome = |result: &str| CallbackOutcome {
            result: result.to_owned(),
            connection_id: id.to_owned(),
        };
        let guard = self.lock(id).await;
        s.store
            .transaction(move |db| {
                if db.pending_mcp_oauth(&key, &vault)?.is_none() {
                    return Err(Error::bad("Authorization has already been completed."));
                }
                db.delete_pending_mcp_oauth(&key)
            })
            .await?;
        let server = self.server(s, id).await?;
        if pending.revision != server.revision {
            return Err(Error::bad(
                "Connection settings changed. Start authorization again.",
            ));
        }
        if let Some(error) = parameters.get("error") {
            let secrets = self.server_secrets(s, &server.id).await?;
            if secrets.cimd_client_id.is_some() {
                let discovery = required(secrets.discovery, EXPIRED)?;
                verify_callback_issuer(&discovery, parameters)?;
                if cimd_refused(error) {
                    self.failure(s, server, &Error::unauthorized(CIMD_REFUSED))
                        .await?;
                    return Ok(outcome("failed"));
                }
                if error != "access_denied" {
                    self.failure(s, server, &Error::unauthorized("The OAuth provider could not authorize this connection. Try again from MCP servers.")).await?;
                    return Ok(outcome("failed"));
                }
            }
            return Ok(outcome("denied"));
        }
        let code = parameters
            .get("code")
            .filter(|code| !code.is_empty() && code.len() <= 10000)
            .ok_or_else(|| Error::bad("Missing authorization code."))?;
        let tools = self.complete(s, &server, parameters, code, &guard).await;
        let result = if tools.is_ok() { "connected" } else { "failed" };
        self.record_discovery_live(s, server, tools, Authorization::new(s, |_| Ok(())))
            .await?;
        Ok(outcome(result))
    }

    /// Exchanges the authorization code, then reads the now-authorized tool catalog.
    async fn complete(
        &self,
        s: &Service,
        server: &McpServer,
        parameters: &HashMap<String, String>,
        code: &str,
        guard: &ConnectionGuard,
    ) -> Result<crate::mcp_client::DiscoveredCatalogue> {
        let secrets = self.server_secrets(s, &server.id).await?;
        let discovery = match &secrets.discovery {
            Some(discovery) if !secrets.verifier().is_empty() => discovery,
            _ => return Err(Error::bad("Authorization session expired.")),
        };
        verify_callback_issuer(discovery, parameters)?;
        let expected = discovery.server("issuer");
        // Re-discover the issuer metadata before exchanging the code, binding it to
        // the issuer recorded at redirect time instead of trusting callback input.
        let metadata =
            authorization_metadata(server, expected, Authorization::new(s, |_| Ok(()))).await?;
        if metadata["issuer"] != discovery.authorization_server_metadata["issuer"] {
            return Err(Error::bad(
                "OAuth authorization server changed during sign-in.",
            ));
        }
        let redirect_uri = match secrets.oauth_redirect_uri {
            Some(ref redirect) => redirect.clone(),
            None => callback_url(s).await?,
        };
        let parameters = HashMap::from([
            ("grant_type".into(), "authorization_code".into()),
            ("code".into(), code.to_owned()),
            ("redirect_uri".into(), redirect_uri),
            ("code_verifier".into(), secrets.verifier().to_owned()),
        ]);
        exchange(
            s,
            server,
            parameters,
            discovery,
            Authorization::new(s, |_| Ok(())),
        )
        .await?;
        self.update_secrets(s, &server.id, |secrets| {
            secrets.verifier = None;
            secrets.oauth_redirect_uri = None;
        })
        .await?;
        Client::list_tools_live(s, server, Authorization::new(s, |_| Ok(())), guard).await
    }
}

fn cimd_refused(code: &str) -> bool {
    matches!(
        code,
        "invalid_client" | "unauthorized_client" | "invalid_client_metadata"
    )
}

fn verify_callback_issuer(
    discovery: &OAuthDiscovery,
    parameters: &HashMap<String, String>,
) -> Result<()> {
    let mismatch = match parameters.get("iss") {
        Some(issuer) => issuer != discovery.server("issuer"),
        None => discovery.server_flag("authorization_response_iss_parameter_supported"),
    };
    if mismatch {
        return Err(Error::bad(
            "OAuth callback issuer does not match the authorization server.",
        ));
    }
    Ok(())
}
