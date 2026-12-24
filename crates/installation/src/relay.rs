//! The installation owns the outbound connection and dispatches through its real HTTP router.
pub(crate) mod application;
pub(crate) mod nodes;

use crate::{
    auth::{InstallationIdentity, InstallationRole},
    error::{Error, Result},
    skills::private_dir,
};
use axum::{
    Router,
    body::{Body, to_bytes},
    extract::ConnectInfo,
    http::{HeaderName, HeaderValue, Request},
};
use cairn_protocol::{
    ApiRequest, ApiResponse, Frame, MAX_BODY, MAX_FILE_IN_FLIGHT, MAX_FRAME, MAX_IN_FLIGHT,
    MAX_NODE_CHANNELS, MAX_NOTIFICATION_IN_FLIGHT, MAX_PUBLIC_IN_FLIGHT, MAX_STREAM_CHUNK,
    PROTOCOL_VERSION, REQUEST_TIMEOUT, Role,
};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::{
    io::AsyncWriteExt,
    sync::{Semaphore, mpsc},
    task::{AbortHandle, JoinSet},
};
use tokio_tungstenite::tungstenite::{
    Message, client::IntoClientRequest, protocol::WebSocketConfig,
};
use tokio_util::sync::CancellationToken;
use tower::ServiceExt;

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Identity {
    origin: String,
    installation_id: String,
    token: String,
}

/// Live uses the same pinned Beacon origin and machine identity as the relay.
/// No node or browser ever receives the installation bearer.
pub(crate) async fn live_request(
    service: &crate::service::Service,
    method: reqwest::Method,
) -> Result<Option<reqwest::RequestBuilder>> {
    let Some(identity) = read_identity(&service.config.data_dir.join("installation-relay")).await?
    else {
        return Ok(None);
    };
    crate::validation::uuid(&identity.installation_id)?;
    let url = origin(&identity.origin)?
        .join(&format!("api/relay/{}/live", identity.installation_id))
        .map_err(Error::internal)?;
    Ok(Some(
        service
            .http
            .request(method, url)
            .bearer_auth(identity.token),
    ))
}

pub(crate) async fn task_author_policy(
    service: &crate::service::Service,
) -> Result<Option<cairn_protocol::TaskAuthorPolicy>> {
    let directory = service.config.data_dir.join("installation-relay");
    let Some(identity) = read_identity(&directory).await? else {
        return Ok(None);
    };
    let beacon = origin(&identity.origin)?;
    let response = service
        .http
        .get(
            beacon
                .join(&format!(
                    "api/relay/{}/task-authors",
                    identity.installation_id
                ))
                .map_err(Error::internal)?,
        )
        .bearer_auth(&identity.token)
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .map_err(|_| Error::unavailable("Task-author check unavailable."))?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(Error::unauthorized("Installation identity revoked."));
    }

    let response = response
        .error_for_status()
        .map_err(|_| Error::unavailable("Task-author check unavailable."))?;
    response
        .json()
        .await
        .map(Some)
        .map_err(|_| Error::unavailable("Task-author check unavailable."))
}

pub(crate) async fn synchronize_provider_webhooks(
    service: &crate::service::Service,
    sources: &[cairn_protocol::provider_webhooks::Source],
) -> Result<
    Option<std::collections::BTreeMap<String, crate::plugins::provider_webhooks::SourceStatus>>,
> {
    let Some(identity) = read_identity(&service.config.data_dir.join("installation-relay")).await?
    else {
        return Ok(None);
    };
    crate::validation::uuid(&identity.installation_id)?;
    let beacon = origin(&identity.origin)?;
    let response = service
        .http
        .put(
            beacon
                .join(&format!(
                    "api/relay/{}/provider-webhooks",
                    identity.installation_id
                ))
                .map_err(Error::internal)?,
        )
        .bearer_auth(&identity.token)
        .json(sources)
        .timeout(Duration::from_secs(8))
        .send()
        .await
        .map_err(|_| Error::unavailable("Beacon webhook configuration unavailable."))?;
    if sources.is_empty() && matches!(response.status().as_u16(), 503) {
        return Ok(None);
    }
    response
        .error_for_status()
        .map_err(|_| Error::unavailable("Beacon webhook configuration unavailable."))?
        .json()
        .await
        .map(Some)
        .map_err(|_| Error::unavailable("Invalid Beacon webhook configuration response."))
}

/// Recheck the originating owner-issued public manage grant before a pending command publishes.
pub(crate) async fn authorize_plugin_mcp(
    service: &crate::service::Service,
    credential_digest: &str,
) -> Result<()> {
    authorize_plugin_mcp_scope(service, credential_digest, "manage").await
}

pub(crate) async fn authorize_plugin_mcp_scope(
    service: &crate::service::Service,
    credential_digest: &str,
    scope: &str,
) -> Result<()> {
    authorize_mcp(
        service,
        credential_digest,
        scope,
        "plugin-mcp-authorization",
    )
    .await
}

pub(crate) async fn authorize_read_mcp(
    service: &crate::service::Service,
    credential_digest: &str,
) -> Result<()> {
    authorize_mcp(service, credential_digest, "read", "mcp-authorization").await
}

async fn authorize_mcp(
    service: &crate::service::Service,
    credential_digest: &str,
    scope: &str,
    endpoint: &str,
) -> Result<()> {
    let identity = read_identity(&service.config.data_dir.join("installation-relay"))
        .await?
        .ok_or_else(|| Error::unauthorized("A claimed installation is required."))?;
    let response = service
        .http
        .post(
            origin(&identity.origin)?
                .join(&format!(
                    "api/relay/{}/{endpoint}",
                    identity.installation_id
                ))
                .map_err(Error::internal)?,
        )
        .bearer_auth(&identity.token)
        .json(&serde_json::json!({ "credentialDigest": credential_digest, "scope": scope }))
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .map_err(|_| Error::unavailable("MCP authorization check unavailable."))?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(Error::unauthorized("Installation identity revoked."));
    }
    let authorized = response
        .error_for_status()
        .map_err(|_| Error::unavailable("MCP authorization check unavailable."))?
        .json::<bool>()
        .await
        .map_err(|_| Error::unavailable("MCP authorization check unavailable."))?;
    if !authorized {
        return Err(Error::forbidden(
            "Public MCP authorization expired or was revoked.",
        ));
    }
    Ok(())
}

/// Fresh membership evidence for explicit native grants, separate from scheduling policy.
pub(crate) async fn native_authority(
    service: &crate::service::Service,
) -> Result<serde_json::Value> {
    let directory = service.config.data_dir.join("installation-relay");
    let identity = read_identity(&directory).await?.ok_or_else(|| {
        Error::forbidden("Claim the installation before enabling native execution.")
    })?;
    let url = origin(&identity.origin)?
        .join(&format!(
            "api/relay/{}/native-authority",
            identity.installation_id
        ))
        .map_err(Error::internal)?;
    let response = service
        .http
        .get(url)
        .bearer_auth(&identity.token)
        .timeout(Duration::from_secs(5))
        .send()
        .await
        .map_err(|_| Error::unavailable("Native caller authority is unavailable."))?;
    if response.status().is_server_error() {
        return Err(Error::unavailable(
            "Native caller authority is unavailable.",
        ));
    }
    if !response.status().is_success() {
        return Err(Error::forbidden(
            "Native caller authority rejected this installation.",
        ));
    }
    let value: serde_json::Value = response.json().await.map_err(Error::internal)?;
    let accounts = value
        .as_object()
        .filter(|accounts| accounts.len() <= 1000)
        .ok_or_else(|| Error::bad("Invalid native authority."))?;
    for (id, account) in accounts {
        crate::validation::uuid(id)?;
        if !account["email"].is_string() || !account["accessId"].is_string() {
            return Err(Error::bad("Invalid native account evidence."));
        }
    }
    Ok(value)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Claimed {
    installation_id: String,
    token: String,
}

fn origin(value: &str) -> Result<url::Url> {
    let url = url::Url::parse(value).map_err(|_| Error::bad("Invalid beacon origin."))?;
    let loopback = url.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    if !(url.scheme() == "https" || url.scheme() == "http" && loopback)
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(Error::bad(
            "Use an HTTPS beacon origin (HTTP only on loopback).",
        ));
    }
    Ok(url)
}

/// The claim code is supplied in memory, never logged or included in a URL.
pub async fn claim(beacon: &str, directory: &Path, code: &str, name: &str) -> Result<()> {
    let beacon = origin(beacon)?;
    private_dir(directory).await?;
    let path = directory.join("identity.json");
    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .await
        .map_err(|_| Error::conflict("Installation identity exists or is not writable."))?;

    let result = async {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(Error::internal)?;
        let response = client
            .post(beacon.join("api/relay/claim").map_err(Error::internal)?)
            .json(&serde_json::json!({
                "code": code,
                "name": name,
                "protocol": PROTOCOL_VERSION,
            }))
            .send()
            .await
            .map_err(|_| Error::unavailable("Cannot reach the Beacon."))?;
        if !response.status().is_success() {
            return Err(Error::bad(
                "Installation claim refused; obtain a new claim code.",
            ));
        }

        let claimed: Claimed = response
            .json()
            .await
            .map_err(|_| Error::bad("Invalid claim response."))?;
        uuid::Uuid::parse_str(&claimed.installation_id)
            .map_err(|_| Error::bad("Invalid installation identity."))?;
        let identity = Identity {
            origin: beacon.origin().ascii_serialization(),
            installation_id: claimed.installation_id,
            token: claimed.token,
        };
        file.write_all(&serde_json::to_vec(&identity)?).await?;
        file.sync_all().await?;
        Ok(())
    }
    .await;

    if result.is_err() {
        let _ = tokio::fs::remove_file(path).await;
    }

    result
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeviceStarted {
    device_code: String,
    user_code: String,
    fingerprint: String,
    name: String,
}

async fn read_private<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>> {
    let metadata = match tokio::fs::symlink_metadata(path).await {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file() || metadata.permissions().mode() & 0o077 != 0 {
        return Err(Error::bad(
            "Installation identity must be a private regular file.",
        ));
    }
    let identity = serde_json::from_str(&crate::skills::small_file(path).await?).map_err(|_| {
        Error::bad("Invalid private installation identity. Back up the file before recovery.")
    })?;
    Ok(Some(identity))
}

/// Beacon's origin and this installation's ID once claimed. Nodes added
/// without a manager address reach the manager through Beacon with them.
pub(crate) async fn node_channel_route(data_dir: &Path) -> Result<Option<(String, String)>> {
    let Some(identity) = read_identity(&data_dir.join("installation-relay")).await? else {
        return Ok(None);
    };
    let beacon = origin(&identity.origin)?;
    Ok(Some((
        beacon.as_str().trim_end_matches('/').to_owned(),
        identity.installation_id,
    )))
}

async fn read_identity(directory: &Path) -> Result<Option<Identity>> {
    read_private(&directory.join("identity.json")).await
}

fn identity_lock(directory: &Path) -> Result<std::fs::File> {
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};

    let lock = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW)
        .open(directory.join("claim.lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(Error::conflict(
            "Another installation identity operation is already running.",
        ));
    }
    Ok(lock)
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Rotation {
    previous_digest: String,
    identity: Identity,
}

/// Persist the replacement before sending it, and reuse it after an interrupted response.
pub async fn rotate_token(directory: &Path) -> Result<()> {
    private_dir(directory).await?;
    let _lock = identity_lock(directory)?;
    let current = read_identity(directory)
        .await?
        .ok_or_else(|| Error::bad("Claim this installation before rotating its credential."))?;
    let beacon = origin(&current.origin)?;
    uuid::Uuid::parse_str(&current.installation_id)
        .map_err(|_| Error::bad("Invalid installation identity."))?;
    let path = directory.join("rotation.json");
    let pending: Rotation = match read_private(&path).await? {
        Some(pending) => pending,
        None => {
            let pending = Rotation {
                previous_digest: crate::auth::hex_digest(&current.token),
                identity: Identity {
                    origin: current.origin.clone(),
                    installation_id: current.installation_id.clone(),
                    token: crate::auth::hex_digest(&crate::auth::token()),
                },
            };
            crate::skills::atomic_write(&path, &serde_json::to_vec(&pending)?).await?;
            pending
        }
    };

    let already_saved = crate::auth::safe_equal(&current.token, &pending.identity.token);
    let same_installation = pending.identity.origin == current.origin
        && pending.identity.installation_id == current.installation_id;
    let valid_replacement = pending.identity.token.len() == 64
        && pending
            .identity
            .token
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit());
    let matches_previous_generation = already_saved
        || crate::auth::safe_equal(
            &pending.previous_digest,
            &crate::auth::hex_digest(&current.token),
        );

    if !same_installation || !valid_replacement || !matches_previous_generation {
        return Err(Error::conflict(
            "Pending rotation belongs to a different installation identity. Back up rotation.json before retrying.",
        ));
    }

    if !already_saved {
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(15))
            .build()
            .map_err(Error::internal)?;
        let response = client
            .post(
                beacon
                    .join(&format!(
                        "api/relay/{}/rotate-token",
                        current.installation_id,
                    ))
                    .map_err(Error::internal)?,
            )
            .bearer_auth(&current.token)
            .json(&serde_json::json!({
                "token": pending.identity.token,
            }))
            .send()
            .await
            .map_err(|_| {
                Error::unavailable("Cannot reach the Beacon. Retry cairn rotate-token.")
            })?;
        if response.status() != reqwest::StatusCode::NO_CONTENT {
            return Err(Error::unavailable(
                "Installation rotation was not acknowledged. Retry cairn rotate-token after checking connectivity and ownership.",
            ));
        }
        crate::skills::atomic_write(
            &directory.join("identity.json"),
            &serde_json::to_vec(&pending.identity)?,
        )
        .await?;
    }
    tokio::fs::remove_file(path).await?;
    Ok(())
}

/// Approve through the beacon app before atomically replacing a private identity.
/// `display` receives the URL, human code, name and public fingerprint, never a token.
pub async fn device_claim(
    beacon: Option<&str>,
    directory: &Path,
    name: &str,
    stop: CancellationToken,
    display: impl FnOnce(&str, &str, &str, &str),
) -> Result<()> {
    private_dir(directory).await?;
    let _lock = identity_lock(directory)?;
    let previous = read_identity(directory).await?;
    let beacon = origin(
        beacon
            .or_else(|| previous.as_ref().map(|identity| identity.origin.as_str()))
            .ok_or_else(|| Error::bad("Set CAIRN_BEACON_ORIGIN to claim this installation."))?,
    )?;
    if previous
        .as_ref()
        .is_some_and(|identity| identity.origin != beacon.origin().ascii_serialization())
    {
        return Err(Error::bad(
            "Beacon origin differs from the private identity. Detach and back up that identity before changing origins.",
        ));
    }
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(Error::internal)?;
    let start = client
        .post(
            beacon
                .join("api/relay/device-claim/start")
                .map_err(Error::internal)?,
        )
        .json(&serde_json::json!({
            "name": name,
            "protocol": PROTOCOL_VERSION,
            "identity": previous,
        }))
        .send()
        .await
        .map_err(|_| Error::unavailable("Cannot reach the Beacon."))?;
    if start.status() == reqwest::StatusCode::CONFLICT {
        return Err(Error::conflict(
            "Detach the installation in the beacon app before running cairn claim.",
        ));
    }
    if !start.status().is_success() {
        return Err(Error::bad(
            "Installation claim refused. Check the beacon origin and private identity.",
        ));
    }
    let started: DeviceStarted = start
        .json()
        .await
        .map_err(|_| Error::bad("Invalid device claim response."))?;
    let browser = beacon.join("claim").map_err(Error::internal)?;
    if started.user_code.len() != 14
        || !started
            .user_code
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() || byte == b'-')
    {
        return Err(Error::bad("Invalid device claim code."));
    }
    if started.fingerprint.len() != 64
        || !started
            .fingerprint
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit())
    {
        return Err(Error::bad("Invalid installation fingerprint."));
    }
    if started.name.is_empty()
        || started.name.chars().count() > 100
        || started.name.chars().any(char::is_control)
    {
        return Err(Error::bad("Invalid installation name."));
    }
    display(
        browser.as_str(),
        &started.user_code,
        &started.name,
        &started.fingerprint,
    );
    let polling = async {
        loop {
            let response = client
                .post(
                    beacon
                        .join("api/relay/device-claim/poll")
                        .map_err(Error::internal)?,
                )
                .json(&serde_json::json!({ "deviceCode": started.device_code }))
                .send()
                .await
                .map_err(|_| {
                    Error::unavailable("Cannot reach the Beacon; run cairn claim again.")
                })?;
            if response.status() == reqwest::StatusCode::ACCEPTED {
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            if response.status() != reqwest::StatusCode::OK {
                return Err(Error::bad(
                    "Device claim expired or refused; run cairn claim again.",
                ));
            }
            let claimed: Claimed = response
                .json()
                .await
                .map_err(|_| Error::bad("Invalid claim response."))?;
            return Ok(claimed);
        }
    };
    let claimed = tokio::select! {
        () = stop.cancelled() => Err(Error::bad("Claim cancelled; run cairn claim again.")),
        result = tokio::time::timeout(Duration::from_secs(600), polling) => {
            result.map_err(|_| Error::bad("Device claim expired; run cairn claim again."))?
        }
    }?;
    uuid::Uuid::parse_str(&claimed.installation_id)
        .map_err(|_| Error::bad("Invalid installation identity."))?;
    if claimed.token.len() != 64 || !claimed.token.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(Error::bad("Invalid installation credential."));
    }
    let identity = Identity {
        origin: beacon.origin().ascii_serialization(),
        installation_id: claimed.installation_id,
        token: claimed.token,
    };
    crate::skills::atomic_write(
        &directory.join("identity.json"),
        &serde_json::to_vec(&identity)?,
    )
    .await?;
    Ok(())
}

/// Reconnect until shutdown; failed in-flight writes are never automatically replayed.
pub async fn connect(
    directory: PathBuf,
    router: Router,
    service: std::sync::Arc<crate::service::Service>,
    stop: CancellationToken,
) -> Result<()> {
    let config = crate::direct::peer::PeerConfig::load().unwrap_or_else(|error| {
        // Configuration errors contain fixed messages only, never environment values.
        tracing::warn!(reason = %error.message, "Invalid direct configuration; retaining relay with direct disabled");
        crate::direct::peer::PeerConfig {
            enabled: false,
            stun_urls: Vec::new(),
            public_ip: None,
        }
    });
    connect_with_peer(directory, router, service, stop, config).await
}

pub async fn connect_with_peer(
    directory: PathBuf,
    router: Router,
    service: std::sync::Arc<crate::service::Service>,
    stop: CancellationToken,
    config: crate::direct::peer::PeerConfig,
) -> Result<()> {
    let direct = crate::direct::DirectConnections::default();
    direct.set_enabled(config.enabled);
    let peer_stop = stop.child_token();
    let peers = tokio::spawn(crate::direct::peer::run(
        router.clone(),
        direct.clone(),
        config,
        peer_stop.clone(),
    ));
    let result = connect_with_direct(directory, router, service, stop, direct).await;
    peer_stop.cancel();
    let _ = peers.await;
    result
}

pub async fn connect_with_direct(
    directory: PathBuf,
    router: Router,
    service: std::sync::Arc<crate::service::Service>,
    stop: CancellationToken,
    direct: crate::direct::DirectConnections,
) -> Result<()> {
    let identity = read_identity(&directory)
        .await?
        .ok_or_else(|| Error::bad("Run cairn claim before starting the relay."))?;
    let beacon = origin(&identity.origin)?;
    // Direct node connections outlive a reconnect of this tunnel.
    let nodes = nodes::NodePeers::new(
        router.clone(),
        directory.clone(),
        direct.clone(),
        stop.clone(),
    );
    let mut delay = Duration::from_millis(250);
    loop {
        let started = tokio::time::Instant::now();
        tokio::select! {
            () = stop.cancelled() => {
                direct.detach();
                return Ok(());
            },
            result = connected(&identity, &beacon, router.clone(), &service, direct.clone(), &nodes) => {
                direct.detach();
                if let Err(error) = result {
                    if error.status == 401 {
                        tracing::warn!("Installation identity revoked; run cairn claim, then restart the manager");
                        return Ok(());
                    }
                    tracing::warn!("Installation relay disconnected; retrying");
                }
            }
        }
        if started.elapsed() > Duration::from_secs(30) {
            delay = Duration::from_millis(250);
        }
        tokio::select! {
            () = stop.cancelled() => return Ok(()),
            () = tokio::time::sleep(delay) => {}
        }
        delay = (delay * 2).min(Duration::from_secs(15));
    }
}

#[derive(Default)]
struct NotificationSchedule {
    recently_sent: HashMap<String, tokio::time::Instant>,
    in_flight: HashSet<String>,
    cursor: String,
    poll: bool,
}

async fn connected(
    identity: &Identity,
    beacon: &url::Url,
    router: Router,
    service: &crate::service::Service,
    direct: crate::direct::DirectConnections,
    nodes: &nodes::NodePeers,
) -> Result<()> {
    service.synchronize_task_authors().await?;
    let mut url = beacon
        .join(&format!("api/relay/{}/connect", identity.installation_id))
        .map_err(Error::internal)?;
    let scheme = if beacon.scheme() == "https" {
        "wss"
    } else {
        "ws"
    };
    url.set_scheme(scheme)
        .map_err(|()| Error::bad("Invalid relay origin."))?;
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(Error::internal)?;
    request.headers_mut().insert(
        "authorization",
        HeaderValue::from_str(&format!("Bearer {}", identity.token))
            .map_err(|_| Error::bad("Invalid installation identity."))?,
    );
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_FRAME))
        .max_frame_size(Some(MAX_FRAME));
    let (mut socket, _) = tokio::time::timeout(
        Duration::from_secs(15),
        tokio_tungstenite::connect_async_with_config(request, Some(config), false),
    )
    .await
    .map_err(|_| Error::unavailable("Relay connection timed out."))?
    .map_err(|error| {
        if matches!(&error, tokio_tungstenite::tungstenite::Error::Http(response) if response.status().as_u16() == 401) {
            Error::unauthorized("Installation identity revoked.")
        } else {
            Error::unavailable("Relay connection refused.")
        }
    })?;

    socket
        .send(Message::Text(
            serde_json::to_string(&Frame::Hello {
                version: PROTOCOL_VERSION,
            })?
            .into(),
        ))
        .await
        .map_err(Error::internal)?;

    let welcome = tokio::time::timeout(Duration::from_secs(5), socket.next())
        .await
        .map_err(|_| Error::unavailable("Relay handshake timed out."))?;
    let welcome = match welcome {
        Some(Ok(Message::Text(welcome))) => welcome,
        Some(Ok(Message::Close(Some(close))))
            if close.code
                == tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode::Protocol =>
        {
            return Err(Error::bad(
                "Relay protocol mismatch. Update required: update Beacon and the installation.",
            ));
        }
        _ => return Err(Error::unavailable("Relay handshake failed.")),
    };
    let Frame::Welcome {
        version,
        turn_alerts,
    } = serde_json::from_str::<Frame>(&welcome)?
    else {
        return Err(Error::bad(
            "Relay protocol mismatch. Update required: update Beacon and the installation.",
        ));
    };
    if version != PROTOCOL_VERSION {
        return Err(Error::bad(
            "Relay protocol mismatch. Update required: update Beacon and the installation.",
        ));
    }

    service
        .plugins
        .provider_reconnected
        .store(true, std::sync::atomic::Ordering::Release);
    service.plugins.provider_sources_changed.notify_one();

    // Node channels end with this connection; Beacon closes their other side too.
    let mut node_channels = JoinSet::new();
    let mut requests = JoinSet::new();
    let mut request_ids = HashMap::new();
    let mut active = HashMap::<String, (AbortHandle, std::sync::Arc<Semaphore>)>::new();
    let slots = std::sync::Arc::new(Semaphore::new(MAX_IN_FLIGHT));
    let public_slots = std::sync::Arc::new(Semaphore::new(MAX_PUBLIC_IN_FLIGHT));
    let file_slots = std::sync::Arc::new(Semaphore::new(MAX_FILE_IN_FLIGHT));
    let (output, mut frames) =
        mpsc::channel::<Frame>(MAX_IN_FLIGHT + MAX_PUBLIC_IN_FLIGHT + MAX_FILE_IN_FLIGHT);
    let mut notifications = tokio::time::interval(Duration::from_secs(1));
    notifications.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut notification_schedule = NotificationSchedule {
        poll: true,
        ..NotificationSchedule::default()
    };
    let (direct_output, mut direct_frames) =
        mpsc::channel::<Frame>(cairn_protocol::direct::MAX_DIRECT_QUEUE);
    direct.attach(direct_output);
    loop {
        if notification_schedule.poll {
            notification_schedule.poll = false;
            let available = MAX_NOTIFICATION_IN_FLIGHT - notification_schedule.in_flight.len();
            if available > 0 {
                let recently_sent = notification_schedule
                    .recently_sent
                    .iter()
                    .filter(|(id, at)| {
                        notification_schedule.in_flight.contains(*id)
                            || at.elapsed() < Duration::from_secs(10)
                    })
                    .map(|(id, _)| id.clone())
                    .collect();
                let events = crate::notifications::pending(
                    service,
                    recently_sent,
                    notification_schedule.cursor.clone(),
                    available,
                    turn_alerts,
                )
                .await?;

                for event in events {
                    let id = event.id.clone();
                    socket
                        .send(Message::Text(
                            serde_json::to_string(&Frame::Notification(event))?.into(),
                        ))
                        .await
                        .map_err(Error::internal)?;
                    notification_schedule.cursor = id.clone();
                    notification_schedule.in_flight.insert(id.clone());
                    notification_schedule
                        .recently_sent
                        .insert(id, tokio::time::Instant::now());
                }
                notification_schedule.recently_sent.retain(|id, at| {
                    notification_schedule.in_flight.contains(id)
                        || at.elapsed() < Duration::from_secs(60)
                });
            }
        }

        tokio::select! {
            _ = notifications.tick() => {
                notification_schedule.poll = true;
            }
            result = requests.join_next_with_id(), if !requests.is_empty() => {
                let completed = result
                    .ok_or_else(|| Error::unavailable("Relay request stopped."))?;
                let (task_id, result) = match completed {
                    Ok((task_id, result)) => (task_id, result),
                    Err(error) => (
                        error.id(),
                        Err(Error::bad_gateway("Installation handler failed.")),
                    ),
                };
                let request_id = request_ids
                    .remove(&task_id)
                    .ok_or_else(|| Error::bad_gateway("Unknown relay request."))?;
                active.remove(&request_id);
                let response = match result {
                    Ok(Some(response)) => response,
                    Ok(None) => continue,
                    Err(error) => request_failure(request_id, error.status, &error.message),
                };

                let frame = serde_json::to_string(&Frame::Response(response))?;
                socket
                    .send(Message::Text(frame.into()))
                    .await
                    .map_err(Error::internal)?;
            }
            Some(frame) = frames.recv() => {
                let message = serde_json::to_string(&frame)?;
                socket
                    .send(Message::Text(message.into()))
                    .await
                    .map_err(Error::internal)?;
            }
            Some(_) = node_channels.join_next(), if !node_channels.is_empty() => {}
            Some(frame) = direct_frames.recv() => {
                let message = serde_json::to_string(&frame)?;
                socket
                    .send(Message::Text(message.into()))
                    .await
                    .map_err(Error::internal)?;
            }
            message = tokio::time::timeout(Duration::from_secs(45), socket.next()) => {
                let message = message.map_err(|_| Error::unavailable("Relay heartbeat lost."))?;
                match message {
                    Some(Ok(Message::Text(message))) => {
                        let request = match serde_json::from_str::<Frame>(&message)? {
                            Frame::DirectKey { public_key, stun_url } => {
                                direct.configure_stun(stun_url)?;
                                direct.set_key(&identity.installation_id, &public_key)?;
                                continue;
                            }
                            Frame::DirectAuthorize { id, authorization } => {
                                let accepted = direct.authorize(authorization, false);
                                let acknowledgement = Frame::DirectAuthorized { id, accepted };
                                let message = serde_json::to_string(&acknowledgement)?;
                                socket
                                    .send(Message::Text(message.into()))
                                    .await
                                    .map_err(Error::internal)?;
                                continue;
                            }
                            Frame::DirectRenew { id, authorization } => {
                                let accepted = direct.authorize(authorization, true);
                                let acknowledgement = Frame::DirectAuthorized { id, accepted };
                                let message = serde_json::to_string(&acknowledgement)?;
                                socket
                                    .send(Message::Text(message.into()))
                                    .await
                                    .map_err(Error::internal)?;
                                continue;
                            }
                            Frame::DirectRevoke { scope } => {
                                direct.revoke(scope);
                                continue;
                            }
                            Frame::DirectSignal { id, signal, request_id } => {
                                let accepted = direct.receive_signal(id, signal);
                                if let Some(id) = request_id {
                                    let acknowledgement = Frame::DirectSignalAck { id, accepted };
                                    let message = serde_json::to_string(&acknowledgement)?;
                                    socket
                                        .send(Message::Text(message.into()))
                                        .await
                                        .map_err(Error::internal)?;
                                }
                                continue;
                            }
                            Frame::NodeChannel { id, address } => {
                                if node_channels.len() >= MAX_NODE_CHANNELS {
                                    continue;
                                }
                                let beacon = beacon.clone();
                                let installation = identity.installation_id.clone();
                                let token = identity.token.clone();
                                let router = router.clone();
                                let nodes = nodes.clone();
                                node_channels.spawn(async move {
                                    let accepted = match nodes.certificate().await {
                                        Ok(certificate) => nodes::accept(
                                            &beacon,
                                            &installation,
                                            &token,
                                            &id,
                                            address.as_deref(),
                                            router,
                                            certificate,
                                        )
                                        .await,
                                        Err(error) => Err(error),
                                    };
                                    if accepted.is_err() {
                                        tracing::debug!("Node channel was not accepted");
                                    }
                                });
                                continue;
                            }
                            Frame::NodeOffer { id, sdp, address } => {
                                if node_channels.len() >= MAX_NODE_CHANNELS {
                                    continue;
                                }
                                let nodes = nodes.clone();
                                let output = output.clone();
                                node_channels.spawn(async move {
                                    let address = address.and_then(|value| value.parse().ok());
                                    let sdp = nodes.answer(sdp, address).await;
                                    let _ = output.send(Frame::NodeAnswer { id, sdp }).await;
                                });
                                continue;
                            }
                            Frame::Request(request) => request,
                            Frame::StreamCredit { id } => {
                                if let Some((_, credit)) = active.get(&id)
                                    && credit.available_permits() == 0 {
                                    credit.add_permits(1);
                                }
                                continue;
                            }
                            Frame::Cancel { id } => {
                                if let Some((task, _)) = active.remove(&id) {
                                    task.abort();
                                }
                                continue;
                            }
                            Frame::NotificationAck {
                                id,
                                delivered: outbox_complete,
                            } => {
                                if notification_schedule.in_flight.remove(&id) {
                                    if outbox_complete {
                                        notification_schedule.recently_sent.remove(&id);
                                        crate::notifications::acknowledge(service, &id).await?;
                                    } else {
                                        notification_schedule.recently_sent.insert(
                                            id,
                                            tokio::time::Instant::now(),
                                        );
                                    }
                                    notification_schedule.poll = true;
                                }
                                continue;
                            }
                            _ => return Err(Error::bad("Unexpected relay frame.")),
                        };
                        let file = request.public_artifact.is_none()
                            && cairn_protocol::file_path(&request.path);
                        let capacity = if request.public_artifact.is_some() {
                            &public_slots
                        } else if file {
                            &file_slots
                        } else {
                            &slots
                        };
                        // The Beacon admits a queued file once its own slot is free, which can
                        // be just before a cancelled task here releases this side's slot.
                        let permit = match capacity.clone().try_acquire_owned() {
                            Ok(permit) => Some(permit),
                            Err(_) if file => None,
                            Err(_) => {
                                let response =
                                    request_failure(request.id, 503, "Installation busy.");
                                let frame = serde_json::to_string(&Frame::Response(response))?;
                                socket
                                    .send(Message::Text(frame.into()))
                                    .await
                                    .map_err(Error::internal)?;
                                continue;
                            }
                        };
                        let file_slots = file_slots.clone();

                        let request_id = request.id.clone();
                        let router = router.clone();
                        let credit = std::sync::Arc::new(Semaphore::new(0));
                        let streaming = StreamOutput {
                            frames: output.clone(),
                            credit: credit.clone(),
                            gzip: false,
                        };
                        let task = requests.spawn(async move {
                            let _permit = match permit {
                                Some(permit) => permit,
                                None => tokio::time::timeout(
                                    Duration::from_secs(5),
                                    file_slots.acquire_owned(),
                                )
                                .await
                                .ok()
                                .and_then(std::result::Result::ok)
                                .ok_or_else(|| Error::unavailable("Installation busy."))?,
                            };
                            dispatch(router, request, streaming).await
                        });
                        active.insert(request_id.clone(), (task.clone(), credit));
                        request_ids.insert(task.id(), request_id);
                    }
                    Some(Ok(Message::Ping(bytes))) => {
                        socket.send(Message::Pong(bytes)).await.map_err(Error::internal)?;
                    }
                    Some(Ok(Message::Pong(_))) => {}
                    _ => return Err(Error::unavailable("Relay connection closed.")),
                }
            }
        }
    }
}

fn request_failure(id: String, status: u16, message: &str) -> ApiResponse {
    ApiResponse {
        id,
        status,
        headers: vec![("content-type".into(), "application/json".into())],
        body: serde_json::to_vec(&serde_json::json!({ "error": message })).unwrap(),
    }
}

struct StreamOutput {
    frames: mpsc::Sender<Frame>,
    credit: std::sync::Arc<Semaphore>,
    /// The direct client decodes a gzip event stream (`x-cairn-stream-encoding: gzip`).
    gzip: bool,
}

/// Compresses an event stream chunk by chunk. Each chunk is flushed, so the client
/// decodes every event as soon as it arrives, while later events share the history
/// of earlier ones: a repeated conversation summary costs a few bytes.
struct StreamEncoder(flate2::write::GzEncoder<Vec<u8>>);

impl StreamEncoder {
    fn new() -> Self {
        Self(flate2::write::GzEncoder::new(
            Vec::new(),
            flate2::Compression::fast(),
        ))
    }

    fn encode(&mut self, chunk: &[u8]) -> std::io::Result<Vec<u8>> {
        use std::io::Write;
        self.0.write_all(chunk)?;
        self.0.flush()?;
        Ok(std::mem::take(self.0.get_mut()))
    }

    fn finish(self) -> std::io::Result<Vec<u8>> {
        self.0.finish()
    }
}

/// Sends one encoded chunk in frames of at most `MAX_STREAM_CHUNK`. The caller holds
/// the credit for the first frame; every further frame waits for its own credit.
async fn send_chunk(output: &StreamOutput, id: &str, chunk: &[u8]) -> Result<()> {
    for (index, piece) in chunk.chunks(MAX_STREAM_CHUNK).enumerate() {
        if index > 0 {
            output
                .credit
                .acquire()
                .await
                .map_err(Error::internal)?
                .forget();
        }
        output
            .frames
            .send(Frame::StreamChunk {
                id: id.to_owned(),
                body: piece.to_vec(),
            })
            .await
            .map_err(|_| Error::unavailable("Relay closed."))?;
    }
    Ok(())
}

async fn dispatch(
    router: Router,
    input: ApiRequest,
    streaming: StreamOutput,
) -> Result<Option<ApiResponse>> {
    if !cairn_protocol::api_path(&input.path) || input.body.len() > MAX_BODY {
        return Err(Error::bad("Invalid relayed API request."));
    }
    let role = match input.role {
        Role::Owner => InstallationRole::Owner,
        Role::Member => InstallationRole::Member,
    };
    let mut request = Request::builder()
        .method(input.method.as_str())
        .uri(&input.path)
        .header("host", "localhost")
        .body(Body::from(input.body))
        .map_err(|_| Error::bad_gateway("Invalid installation request."))?;
    for (name, value) in input.headers {
        if cairn_protocol::request_header(&name)
            && let (Ok(name), Ok(value)) =
                (HeaderName::try_from(name), HeaderValue::try_from(value))
        {
            request.headers_mut().append(name, value);
        }
    }

    request
        .extensions_mut()
        .insert(ConnectInfo("127.0.0.1:0".parse::<SocketAddr>().unwrap()));
    let mut identity = InstallationIdentity::trusted(role, &input.account_id);
    identity.mcp_scopes = input.mcp_scopes;
    identity.mcp_credential_digest = input.mcp_credential_digest;
    identity.public_artifact = input.public_artifact;
    request.extensions_mut().insert(identity);

    let deadline = tokio::time::Instant::now() + REQUEST_TIMEOUT;
    let response = tokio::time::timeout_at(deadline, router.oneshot(request))
        .await
        .map_err(|_| Error::gateway_timeout("Installation request timed out."))?
        .map_err(|_| Error::bad_gateway("Installation handler failed."))?;
    let status = response.status().as_u16();
    let mut headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .filter(|(name, _)| cairn_protocol::response_header(name.as_str()))
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.to_string(), value.to_owned()))
        })
        .collect();
    // A private file that fits one frame stays finite, as before it could stream:
    // no credit round trip per chunk, and relay capacity is released at once.
    // Every peer accepts a finite response on a streamed route. Public files keep
    // streaming, so an anonymous reader never holds a whole file in the Beacon.
    let private_file = cairn_protocol::file_path(&input.path)
        && !input.path.starts_with("/api/shared-artifacts/")
        && !input.path.starts_with("/api/shared-conversations/");
    // A route error is a small handler body, even after compression removes its
    // Content-Length.
    let fits_frame = !(200..300).contains(&status)
        || response
            .extensions()
            .get::<crate::http::FiniteFile>()
            .is_some()
        || response
            .headers()
            .get(axum::http::header::CONTENT_LENGTH)
            .and_then(|length| length.to_str().ok()?.parse::<usize>().ok())
            .is_some_and(|length| length <= MAX_BODY);
    let is_stream = cairn_protocol::stream_path(&input.path) && !(private_file && fits_frame);
    if is_stream {
        let output = streaming;
        let id = input.id;
        // Only live event streams are compressed: files keep their stored bytes and ranges.
        let events = response
            .headers()
            .get(axum::http::header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with("text/event-stream"));
        let mut encoder = (output.gzip
            && events
            && (200..300).contains(&status)
            && !response
                .headers()
                .contains_key(axum::http::header::CONTENT_ENCODING))
        .then(StreamEncoder::new);
        if encoder.is_some() {
            headers.push(("content-encoding".into(), "gzip".into()));
        }
        output
            .frames
            .send(Frame::StreamStart(ApiResponse {
                id: id.clone(),
                status,
                headers,
                body: Vec::new(),
            }))
            .await
            .map_err(|_| Error::unavailable("Relay closed."))?;

        let mut body = response.into_body().into_data_stream();
        let result: Result<()> = async {
            // Acquire credit before polling the installation body. A slow browser
            // therefore pauses this subscription, never the tunnel's receive loop.
            loop {
                output
                    .credit
                    .acquire()
                    .await
                    .map_err(Error::internal)?
                    .forget();
                let Some(chunk) = body.next().await else {
                    // The credit taken for the next chunk carries the gzip trailer.
                    if let Some(encoder) = encoder.take() {
                        let trailer = encoder.finish().map_err(Error::internal)?;
                        send_chunk(&output, &id, &trailer).await?;
                    }
                    break;
                };
                let chunk = chunk.map_err(|_| Error::bad_gateway("Installation stream failed."))?;
                let chunk = match encoder.as_mut() {
                    Some(encoder) => encoder.encode(&chunk).map_err(Error::internal)?.into(),
                    None => chunk,
                };
                if chunk.is_empty() {
                    output.credit.add_permits(1);
                    continue;
                }
                send_chunk(&output, &id, &chunk).await?;
            }
            Ok(())
        }
        .await;
        let _ = output
            .frames
            .send(Frame::StreamEnd {
                id,
                failed: result.is_err(),
            })
            .await;
        return Ok(None);
    }

    let body = tokio::time::timeout_at(deadline, to_bytes(response.into_body(), MAX_BODY))
        .await
        .map_err(|_| Error::gateway_timeout("Installation response timed out."))?
        .map_err(|error| {
            let oversized = std::error::Error::source(&error)
                .is_some_and(<dyn std::error::Error>::is::<http_body_util::LengthLimitError>);
            if oversized {
                Error::too_large("Installation response is too large.")
            } else {
                Error::bad_gateway("Installation response failed.")
            }
        })?
        .to_vec();

    Ok(Some(ApiResponse {
        id: input.id,
        status,
        headers,
        body,
    }))
}

/// Public addressing comes from the claimed identity, never from PUBLIC_URL.
pub async fn beacon_address(data_dir: &Path) -> Result<Option<(String, String)>> {
    let Some(identity) = read_identity(&data_dir.join("installation-relay")).await? else {
        return Ok(None);
    };
    let beacon = origin(&identity.origin)?;
    crate::validation::uuid(&identity.installation_id)?;
    Ok(Some((
        beacon.origin().ascii_serialization(),
        identity.installation_id,
    )))
}

#[cfg(test)]
mod stream_encoding_tests {
    use super::*;
    use axum::{
        response::sse::{Event, Sse},
        routing::get,
    };
    use std::io::Read;

    fn router() -> Router {
        Router::new()
            .route(
                "/api/chats/stream",
                get(|| async {
                    let events = futures_util::stream::iter((0..3).map(|n| {
                        Ok::<_, std::convert::Infallible>(
                            Event::default()
                                .event("batch")
                                .data(format!("{{\"n\":{n}}}")),
                        )
                    }));
                    Sse::new(events)
                }),
            )
            .route("/api/plain/stream", get(|| async { "plain body" }))
    }

    /// Dispatches one streamed request, granting credit for every frame.
    async fn stream(path: &str, gzip: bool) -> (Vec<(String, String)>, Vec<Vec<u8>>) {
        let (frames, mut received) = mpsc::channel(16);
        let credit = std::sync::Arc::new(Semaphore::new(0));
        let output = StreamOutput {
            frames,
            credit: credit.clone(),
            gzip,
        };
        let request = ApiRequest {
            id: "request".into(),
            account_id: "account".into(),
            role: Role::Owner,
            mcp_scopes: None,
            mcp_credential_digest: None,
            public_artifact: None,
            method: "GET".into(),
            path: path.into(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        let task = tokio::spawn(dispatch(router(), request, output));

        let mut headers = Vec::new();
        let mut chunks = Vec::new();
        while let Some(frame) = received.recv().await {
            match frame {
                Frame::StreamStart(response) => headers = response.headers,
                Frame::StreamChunk { body, .. } => chunks.push(body),
                Frame::StreamEnd { failed, .. } => {
                    assert!(!failed);
                    break;
                }
                _ => panic!("unexpected frame"),
            }
            credit.add_permits(1);
        }
        assert!(task.await.unwrap().unwrap().is_none());
        (headers, chunks)
    }

    fn encoding(headers: &[(String, String)]) -> Option<&str> {
        headers
            .iter()
            .find(|(name, _)| name == "content-encoding")
            .map(|(_, value)| value.as_str())
    }

    #[tokio::test]
    async fn requested_event_streams_are_gzip_and_every_chunk_decodes_on_arrival() {
        let (headers, chunks) = stream("/api/chats/stream", true).await;
        assert_eq!(encoding(&headers), Some("gzip"));

        // Each chunk is flushed: the events decode before the stream ends.
        let events: Vec<u8> = chunks[..chunks.len() - 1].concat();
        let mut decoder = flate2::write::GzDecoder::new(Vec::new());
        std::io::Write::write_all(&mut decoder, &events).unwrap();
        std::io::Write::flush(&mut decoder).unwrap();
        let partial = String::from_utf8(decoder.get_ref().clone()).unwrap();
        assert_eq!(partial.matches("event: batch").count(), 3);

        let mut whole = String::new();
        flate2::read::GzDecoder::new(chunks.concat().as_slice())
            .read_to_string(&mut whole)
            .unwrap();
        assert_eq!(whole, partial);
    }

    #[tokio::test]
    async fn streams_stay_identity_unless_requested_or_not_events() {
        let (headers, chunks) = stream("/api/chats/stream", false).await;
        assert_eq!(encoding(&headers), None);
        assert!(
            String::from_utf8(chunks.concat())
                .unwrap()
                .contains("data: {\"n\":2}")
        );

        let (headers, chunks) = stream("/api/plain/stream", true).await;
        assert_eq!(encoding(&headers), None);
        assert_eq!(chunks.concat(), b"plain body");
    }
}
