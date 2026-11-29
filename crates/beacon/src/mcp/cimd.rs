use super::{Service, valid_client_name, valid_redirects};
use crate::ApiError;
use axum::{
    Extension, Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::IntoResponse,
};
use serde_json::{Value, json};
use sqlx_core::query_as::query_as;
use std::{
    collections::HashMap,
    hash::{DefaultHasher, Hash, Hasher},
    net::{IpAddr, SocketAddr},
    sync::{Arc, LazyLock},
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, MutexGuard, Semaphore};
use url::{Position, Url};

#[cfg(test)]
mod tests;

const MAX_DOCUMENT_BYTES: usize = 16 * 1024;
const MAX_CACHE_ENTRIES: usize = 256;
const DEFAULT_MAX_AGE: u64 = 60;
const MAX_MAX_AGE: u64 = 300;
const FETCH_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug, PartialEq, Eq)]
#[cfg_attr(test, derive(Clone))]
pub(crate) enum FetchError {
    Invalid,
    InvalidMetadata { redirect_uris: Vec<String> },
    IdentityMismatch,
    Withdrawn,
    Unavailable,
}

impl From<FetchError> for ApiError {
    fn from(error: FetchError) -> Self {
        Self::McpClientMetadata(error)
    }
}

impl FetchError {
    pub(crate) fn description(&self) -> (StatusCode, &'static str) {
        match self {
            Self::Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "The OAuth client metadata document is temporarily unavailable",
            ),
            _ => (
                StatusCode::BAD_REQUEST,
                "Invalid OAuth client metadata document",
            ),
        }
    }

    pub(super) fn authorization_response(&self) -> axum::response::Response {
        let (status, description) = self.description();
        let error = if matches!(self, Self::Unavailable) {
            "temporarily_unavailable"
        } else {
            "invalid_client"
        };
        (
            status,
            Json(json!({
                "error": error,
                "error_description": description,
            })),
        )
            .into_response()
    }
}

#[derive(serde::Deserialize)]
pub(super) struct Document {
    pub(super) client_name: String,
    pub(super) redirect_uris: Vec<String>,
    grant_types: Option<Vec<String>>,
    response_types: Option<Vec<String>>,
    token_endpoint_auth_method: Option<String>,
    token_endpoint_auth_methods_supported: Option<Vec<String>>,
}

impl Document {
    fn parse(client_id: &str, bytes: &[u8]) -> Result<Self, FetchError> {
        let value: Value = serde_json::from_slice(bytes).map_err(|_| FetchError::Invalid)?;
        if !value.is_object() {
            return Err(FetchError::Invalid);
        }
        if value.get("client_id").and_then(Value::as_str) != Some(client_id) {
            return Err(FetchError::IdentityMismatch);
        }
        let invalid_metadata = || {
            let redirect_uris = match value.get("redirect_uris") {
                Some(redirects) => redirects.as_array().and_then(|uris| {
                    uris.iter()
                        .map(|uri| uri.as_str().map(str::to_owned))
                        .collect::<Option<Vec<_>>>()
                }),
                None => Some(Vec::new()),
            };
            redirect_uris.map_or(FetchError::Invalid, |redirect_uris| {
                FetchError::InvalidMetadata { redirect_uris }
            })
        };
        if value.get("client_secret").is_some()
            || value.get("client_secret_expires_at").is_some()
            || (value.get("jwks").is_some() && value.get("jwks_uri").is_some())
            || value.get("jwks").is_some_and(|set| !public_keys(set))
            || [
                "grant_types",
                "response_types",
                "token_endpoint_auth_method",
                "token_endpoint_auth_methods_supported",
            ]
            .into_iter()
            .any(|property| value.get(property).is_some_and(Value::is_null))
        {
            return Err(invalid_metadata());
        }
        let document: Self = serde_json::from_slice(bytes).map_err(|_| invalid_metadata())?;
        let singular = document.token_endpoint_auth_method.as_deref();
        let supported = document.token_endpoint_auth_methods_supported.as_deref();
        let shared_secret = |method: &str| method.starts_with("client_secret_");
        let public_client = match supported {
            Some(methods) => {
                methods.iter().any(|method| method == "none")
                    && !methods.iter().any(|method| shared_secret(method))
                    && singular.is_none_or(|method| methods.iter().any(|item| item == method))
            }
            None => singular.is_none_or(|method| method == "none"),
        };
        let supports_grant = document.supports_grant("authorization_code")
            || document.supports_grant("refresh_token");
        if !public_client
            || !valid_client_name(&document.client_name)
            || !valid_redirects(&document.redirect_uris)
            || !supports_grant
            || document
                .response_types
                .as_ref()
                .is_some_and(|types| !types.iter().any(|kind| kind == "code"))
        {
            return Err(invalid_metadata());
        }
        Ok(document)
    }

    pub(super) fn supports_grant(&self, grant_type: &str) -> bool {
        self.grant_types
            .as_ref()
            .map_or(grant_type == "authorization_code", |types| {
                types.iter().any(|kind| kind == grant_type)
            })
    }
}

fn public_keys(set: &Value) -> bool {
    set["keys"].as_array().is_some_and(|keys| {
        keys.iter().all(|key| {
            key.is_object()
                && ["d", "p", "q", "dp", "dq", "qi", "oth", "k"]
                    .into_iter()
                    .all(|property| key.get(property).is_none())
        })
    })
}

struct CachedDocument {
    document: Arc<Document>,
    expires: Instant,
}

pub(crate) struct Clients {
    cache: Mutex<HashMap<String, CachedDocument>>,
    fetch_slots: Semaphore,
    client_locks: [Mutex<()>; 64],
    #[cfg(test)]
    fixture_documents: Mutex<HashMap<String, Result<Vec<u8>, FetchError>>>,
}

impl Default for Clients {
    fn default() -> Self {
        Self {
            cache: Mutex::default(),
            fetch_slots: Semaphore::new(8),
            client_locks: std::array::from_fn(|_| Mutex::default()),
            #[cfg(test)]
            fixture_documents: Mutex::default(),
        }
    }
}

/// A document observation and its resulting authorization decision are ordered
/// together. Beacon's relay and revocation state run on one replica.
pub(super) struct Client<'a> {
    id: &'a str,
    clients: &'a Clients,
    _guard: MutexGuard<'a, ()>,
}

impl Client<'_> {
    pub(super) async fn document(&self, service: &Service) -> Result<Arc<Document>, ApiError> {
        self.clients.resolve(self.id, service).await
    }
}

impl Clients {
    pub(super) fn reserve<'a>(&'a self, id: &'a str) -> Result<Option<Client<'a>>, FetchError> {
        if !is_identifier(id) {
            return Ok(None);
        }
        let mut hasher = DefaultHasher::new();
        id.hash(&mut hasher);
        let slot = hasher.finish() as usize % self.client_locks.len();
        let guard = self.client_locks[slot]
            .try_lock()
            .map_err(|_| FetchError::Unavailable)?;
        Ok(Some(Client {
            id,
            clients: self,
            _guard: guard,
        }))
    }

    async fn cached(&self, id: &str) -> Option<Arc<Document>> {
        self.cache
            .lock()
            .await
            .get(id)
            .filter(|entry| Instant::now() < entry.expires)
            .map(|entry| entry.document.clone())
    }

    async fn resolve(&self, id: &str, service: &Service) -> Result<Arc<Document>, ApiError> {
        let url = identifier_url(id, &service.origin)?;
        if let Some(document) = self.cached(id).await {
            return Ok(document);
        }

        let _slot = self
            .fetch_slots
            .try_acquire()
            .map_err(|_| FetchError::Unavailable)?;
        let fetched = tokio::time::timeout(FETCH_TIMEOUT, self.retrieve(id, url))
            .await
            .map_err(|_| FetchError::Unavailable)?;
        let (document, expires) = match fetched {
            Ok((document, expires)) => {
                super::revoke_cimd_bindings(service, id, Some(&document.redirect_uris)).await?;
                (document, expires)
            }
            Err(error) => {
                match &error {
                    FetchError::IdentityMismatch | FetchError::Withdrawn => {
                        super::revoke_cimd_bindings(service, id, None).await?;
                    }
                    FetchError::InvalidMetadata { redirect_uris } => {
                        super::revoke_cimd_bindings(service, id, Some(redirect_uris)).await?;
                    }
                    _ => {}
                }
                return Err(error.into());
            }
        };
        let document = Arc::new(document);
        let mut cache = self.cache.lock().await;
        let now = Instant::now();
        cache.retain(|_, entry| now < entry.expires);
        if now < expires {
            if cache.len() == MAX_CACHE_ENTRIES
                && let Some(earliest) = cache
                    .iter()
                    .min_by_key(|(_, entry)| entry.expires)
                    .map(|(id, _)| id.clone())
            {
                cache.remove(&earliest);
            }
            cache.insert(
                id.to_owned(),
                CachedDocument {
                    document: document.clone(),
                    expires,
                },
            );
        }
        Ok(document)
    }

    async fn retrieve(&self, id: &str, url: Url) -> Result<(Document, Instant), FetchError> {
        #[cfg(test)]
        if let Some(result) = self.fixture_documents.lock().await.get(id) {
            return match result {
                Ok(bytes) => Document::parse(id, bytes)
                    .map(|document| (document, Instant::now() + Duration::from_secs(60))),
                Err(error) => Err(error.clone()),
            };
        }
        fetch(id, url).await
    }
}

pub(super) fn is_identifier(id: &str) -> bool {
    id.get(..8)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https://"))
}

pub(super) fn redirect_matches(registered: &str, requested: &str) -> bool {
    registered == requested
        || loopback_redirect(registered)
            .is_some_and(|registered| Some(registered) == loopback_redirect(requested))
}

fn loopback_redirect(uri: &str) -> Option<(&str, &str, &str)> {
    let (scheme, rest) = uri.split_once("://")?;
    let url = Url::parse(uri).ok()?;
    let is_loopback = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        _ => false,
    };
    if url.scheme() != "http" || !is_loopback {
        return None;
    }
    let path = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, callback) = rest.split_at(path);
    // The dynamic-port exception keeps the original host, path and query bytes.
    let host_end = if authority.starts_with('[') {
        authority.find(']')? + 1
    } else {
        authority.find(':').unwrap_or(authority.len())
    };
    let (host, port) = authority.split_at(host_end);
    let valid_port = port.is_empty()
        || port.strip_prefix(':').is_some_and(|digits| {
            digits.bytes().all(|byte| byte.is_ascii_digit()) && digits.parse::<u16>().is_ok()
        });
    valid_port.then_some((scheme, host, callback))
}

fn identifier_url(id: &str, origin: &str) -> Result<Url, FetchError> {
    let remainder = id
        .get(8..)
        .filter(|_| is_identifier(id))
        .ok_or(FetchError::Invalid)?;
    let (authority, path) = remainder.split_once('/').ok_or(FetchError::Invalid)?;
    let raw_path = path.split('?').next().unwrap_or_default();
    if id.len() > 2048
        || authority.is_empty()
        || authority.contains(['@', '?', '#'])
        || id.bytes().any(|b| b <= b' ' || b == b'\x7f' || b == b'\\')
        || raw_path.split('/').any(|part| {
            matches!(
                part.to_ascii_lowercase().as_str(),
                "." | ".." | "%2e" | ".%2e" | "%2e." | "%2e%2e"
            )
        })
    {
        return Err(FetchError::Invalid);
    }
    let url = Url::parse(id).map_err(|_| FetchError::Invalid)?;
    if url.host().is_none()
        || url.path() == "/"
        || url.fragment().is_some()
        || url.as_str() == format!("{origin}/mcp")
    {
        return Err(FetchError::Invalid);
    }
    Ok(url)
}

fn public_address(address: IpAddr) -> bool {
    // Permit ordinary global unicast. Exclude special-use ranges, including
    // transition addresses that can encode a forbidden IPv4 destination.
    static BLOCKED: LazyLock<Vec<ipnet::IpNet>> = LazyLock::new(|| {
        [
            "0.0.0.0/8",
            "10.0.0.0/8",
            "100.64.0.0/10",
            "127.0.0.0/8",
            "169.254.0.0/16",
            "172.16.0.0/12",
            "192.0.0.0/24",
            "192.0.2.0/24",
            "192.31.196.0/24",
            "192.52.193.0/24",
            "192.88.99.0/24",
            "192.168.0.0/16",
            "192.175.48.0/24",
            "198.18.0.0/15",
            "198.51.100.0/24",
            "203.0.113.0/24",
            "224.0.0.0/3",
            "2001::/23",
            "2001:db8::/32",
            "2002::/16",
            "2620:4f:8000::/48",
            "3fff::/20",
        ]
        .into_iter()
        .map(|network| network.parse().unwrap())
        .collect()
    });
    let address = address.to_canonical();
    if let IpAddr::V6(ip) = address
        && ip.segments()[0] & 0xe000 != 0x2000
    {
        return false;
    }
    !BLOCKED.iter().any(|network| network.contains(&address))
}

async fn fetch(id: &str, url: Url) -> Result<(Document, Instant), FetchError> {
    let host = url
        .host_str()
        .ok_or(FetchError::Invalid)?
        .trim_matches(['[', ']']);
    let port = url.port_or_known_default().ok_or(FetchError::Invalid)?;
    let addresses = if let Ok(ip) = host.parse::<IpAddr>() {
        vec![SocketAddr::new(ip, port)]
    } else {
        tokio::net::lookup_host((host, port))
            .await
            .map_err(|_| FetchError::Unavailable)?
            .take(33)
            .collect::<Vec<_>>()
    };
    if addresses.is_empty() {
        return Err(FetchError::Unavailable);
    }
    if addresses.len() > 32
        || addresses
            .iter()
            .any(|address| !public_address(address.ip()))
    {
        return Err(FetchError::Invalid);
    }
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(host, &addresses)
        .build()
        .map_err(|_| FetchError::Unavailable)?;
    let request_time = Instant::now();
    let mut response = client
        .get(url)
        .header(header::ACCEPT, "application/json")
        .send()
        .await
        .map_err(|_| FetchError::Unavailable)?;
    let response_time = Instant::now();
    document_status(response.status())?;
    if response
        .content_length()
        .is_some_and(|length| length > MAX_DOCUMENT_BYTES as u64)
    {
        return Err(FetchError::Invalid);
    }
    let expires =
        response_time + remaining_freshness(response.headers(), response_time - request_time);
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| FetchError::Unavailable)?
    {
        if chunk.len() > MAX_DOCUMENT_BYTES.saturating_sub(bytes.len()) {
            return Err(FetchError::Invalid);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok((Document::parse(id, &bytes)?, expires))
}

fn document_status(status: StatusCode) -> Result<(), FetchError> {
    match status {
        StatusCode::OK => Ok(()),
        StatusCode::GONE => Err(FetchError::Withdrawn),
        StatusCode::TOO_MANY_REQUESTS | StatusCode::REQUEST_TIMEOUT => Err(FetchError::Unavailable),
        status if status.is_server_error() => Err(FetchError::Unavailable),
        _ => Err(FetchError::Invalid),
    }
}

fn remaining_freshness(headers: &HeaderMap, response_delay: Duration) -> Duration {
    let mut max_age = None;
    let mut shared_max_age = None;
    for directive in headers
        .get_all(header::CACHE_CONTROL)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
    {
        let (name, value) = directive
            .trim()
            .split_once('=')
            .unwrap_or((directive.trim(), ""));
        let name = name.trim();
        if name.eq_ignore_ascii_case("no-store")
            || name.eq_ignore_ascii_case("no-cache")
            || name.eq_ignore_ascii_case("private")
        {
            return Duration::ZERO;
        }
        let age = if name.eq_ignore_ascii_case("s-maxage") {
            &mut shared_max_age
        } else if name.eq_ignore_ascii_case("max-age") {
            &mut max_age
        } else {
            continue;
        };
        let seconds = value.trim().trim_matches('"').parse::<u64>().unwrap_or(0);
        *age = Some(age.map_or(seconds, |previous: u64| previous.min(seconds)));
    }
    let age = headers
        .get(header::AGE)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or_default();
    // RFC 9111 §4.2.3 permits corrected age based on Age plus the request delay.
    let initial_age = Duration::from_secs(age).saturating_add(response_delay);
    let lifetime = Duration::from_secs(shared_max_age.or(max_age).unwrap_or(DEFAULT_MAX_AGE));
    lifetime
        .saturating_sub(initial_age)
        .min(Duration::from_secs(MAX_MAX_AGE))
}

#[derive(Clone)]
pub(super) struct PublicDocument;

pub(crate) async fn published_document(
    State(service): State<Service>,
    Path(file): Path<String>,
) -> Result<impl IntoResponse, ApiError> {
    let not_found = || ApiError::Http(StatusCode::NOT_FOUND, "Client metadata document not found");
    let installation = file.strip_suffix(".json").ok_or_else(not_found)?;
    let canonical_id =
        uuid::Uuid::parse_str(installation).is_ok_and(|id| id.to_string() == installation);
    if !service.origin.starts_with("https://") || !canonical_id {
        return Err(not_found());
    }
    let installation_state: Option<(bool,)> =
        query_as("SELECT owner_id IS NOT NULL FROM installations WHERE id = $1")
            .bind(installation)
            .fetch_optional(&service.pool)
            .await?;
    match installation_state {
        Some((true,)) => {}
        Some((false,)) | None => {
            return Err(ApiError::Http(
                StatusCode::GONE,
                "Client metadata document withdrawn",
            ));
        }
    }

    let client_id = cairn_protocol::mcp_oauth::client_metadata_url(&service.origin, installation);
    let callback = cairn_protocol::mcp_oauth::callback_url(&service.origin, installation);
    Ok((
        Extension(PublicDocument),
        [(header::CACHE_CONTROL, "public, max-age=60")],
        Json(json!({
            "client_id": client_id,
            "client_name": "Cairn",
            "redirect_uris": [callback],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "token_endpoint_auth_methods_supported": ["none"],
            "token_endpoint_auth_method": "none",
        })),
    ))
}

pub(super) fn origin_label(url: &Url) -> &str {
    &url[Position::BeforeHost..Position::AfterPort]
}
