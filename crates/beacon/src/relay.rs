pub(crate) mod direct;
pub(crate) mod live;
pub(crate) mod nodes;

#[cfg(test)]
mod response_deadline_tests;
#[cfg(test)]
mod session_expiry_tests;
#[cfg(test)]
mod session_stream_tests;
#[cfg(test)]
#[path = "../tests/common/fixture.rs"]
pub(crate) mod test_common;

use super::{ApiError, Service, digest, installations};
use axum::{
    body::{Body, to_bytes},
    extract::{
        Path, Request, State, WebSocketUpgrade,
        ws::{Message, WebSocket},
    },
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::{Html, IntoResponse, Response},
};
use cairn_protocol::direct::{DirectRevocation, SignalBudget, unix_time};
use cairn_protocol::{
    ApiRequest, ApiResponse, Frame, MAX_BODY, MAX_FILE_IN_FLIGHT, MAX_FRAME, MAX_IN_FLIGHT,
    MAX_NODE_CHANNELS, MAX_NOTIFICATION_IN_FLIGHT, MAX_PUBLIC_IN_FLIGHT, MAX_STREAM_CHUNK,
    PROTOCOL_VERSION, REQUEST_TIMEOUT, Role,
};
use futures_util::{SinkExt, StreamExt};
use sqlx_core::query_as::query_as;
use std::{
    collections::{HashMap, VecDeque},
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};

// Keep ordinary API capacity available even when browsers hold idle SSE bodies.
const MAX_MCP_PER_GRANT: usize = 4;
const MCP_BODY_TIMEOUT: Duration = Duration::from_secs(10);
// One account's share of an installation's private file transfers.
const MAX_FILES_PER_ACCOUNT: usize = 4;

struct Pending {
    account: String,
    access_generation: u64,
    reply: Option<oneshot::Sender<ApiResponse>>,
    stream: Option<mpsc::Sender<Result<Vec<u8>, std::io::Error>>>,
    // Browser cancellation does not release a slot for work still running remotely.
    _permit: OwnedSemaphorePermit,
    _stream_permit: Option<OwnedSemaphorePermit>,
    _account_stream_permit: Option<OwnedSemaphorePermit>,
    _share_permits: Vec<OwnedSemaphorePermit>,
    _mcp_permit: Option<OwnedSemaphorePermit>,
    // File bodies expire after a deadline without installation progress.
    file_activity: Option<tokio::time::Instant>,
    // Set only when the installation completed the response itself.
    finished: Arc<AtomicBool>,
}

struct Command {
    request: ApiRequest,
    tracks_access: bool,
    pending: Pending,
}

struct Tunnel {
    live_scope: String,
    live_slots: Semaphore,
    commands: mpsc::Sender<Command>,
    control: mpsc::Sender<Frame>,
    signaling: mpsc::Sender<Frame>,
    access: Mutex<Access>,
    access_changed: Notify,
    webhook_ready: Arc<Notify>,
    signing: ring::signature::Ed25519KeyPair,
    signaling_window: Mutex<SignalBudget>,
    signal_replies: Mutex<HashMap<String, oneshot::Sender<bool>>>,
    slots: Arc<Semaphore>,
    stream_slots: Arc<Semaphore>,
    public_slots: Arc<Semaphore>,
    // Shared conversations queue for these and leave the last public slot to other links.
    // Of them, originals, whose transfers can last, leave one to text and previews.
    conversation_slots: Arc<Semaphore>,
    conversation_original_slots: Arc<Semaphore>,
    file_slots: Arc<Semaphore>,
    // Each account's share of this installation's file slots.
    account_file_slots: Mutex<HashMap<String, Weak<Semaphore>>>,
    node_requests: mpsc::Sender<Frame>,
    // Node sockets waiting for the installation to open its side.
    node_channels: Mutex<HashMap<String, oneshot::Sender<WebSocket>>>,
    // Node offers waiting for the installation's answer.
    node_offers: Mutex<HashMap<String, oneshot::Sender<Option<String>>>>,
    node_slots: Arc<Semaphore>,
    node_address_slots: Mutex<HashMap<String, Weak<Semaphore>>>,
    // Replacing a connection closes the old generation and its pending replies.
    stop: watch::Sender<bool>,
    installation_revoked: AtomicBool,
}

impl Tunnel {
    fn access_generation(&self, account: &str) -> u64 {
        let access = self.access.lock().unwrap();
        access.generations.get(account).copied().unwrap_or(0)
    }

    fn request_active(&self, id: &str) -> bool {
        let access = self.access.lock().unwrap();
        access.streams.get(id).is_some_and(|request| {
            !*request.revoked.borrow()
                && request
                    .expires_at
                    .is_none_or(|deadline| deadline > tokio::time::Instant::now())
        })
    }

    fn access_revoked(&self, account: &str, generation: u64) -> bool {
        self.access_generation(account) != generation || *self.stop.borrow()
    }
}

#[derive(Clone, Default)]
pub struct Relay {
    live: Option<Arc<live::Bridge>>,
    #[cfg(test)]
    identity_checks: Arc<Mutex<session_expiry_tests::IdentityChecks>>,
    #[cfg(test)]
    identity_monitor: Arc<Mutex<session_stream_tests::IdentityMonitor>>,
    stun_url: Arc<Mutex<Option<String>>>,
    pub(super) webhook_ingress: super::provider_webhooks::Ingress,
    connections: Arc<Mutex<HashMap<String, Arc<Tunnel>>>>,
    closing: Arc<AtomicBool>,
    mcp_slots: Arc<Mutex<HashMap<String, Weak<Semaphore>>>>,
    account_stream_slots: Arc<Mutex<HashMap<String, Weak<Semaphore>>>>,
    request_timeout_ms: Arc<std::sync::atomic::AtomicU64>,
}

impl Relay {
    /// Override the relay request and file-inactivity timeout (defaults to `REQUEST_TIMEOUT`).
    pub fn set_request_timeout(&self, timeout: Duration) {
        let millis = u64::try_from(timeout.as_millis())
            .unwrap_or(u64::MAX)
            .max(1);
        self.request_timeout_ms.store(millis, Ordering::Relaxed);
    }

    fn request_timeout(&self) -> Duration {
        match self.request_timeout_ms.load(Ordering::Relaxed) {
            0 => REQUEST_TIMEOUT,
            millis => Duration::from_millis(millis),
        }
    }
}

#[derive(Default)]
struct Access {
    generations: HashMap<String, u64>,
    streams: HashMap<String, StreamAccess>,
    direct: HashMap<String, direct::Connection>,
    direct_revocations: VecDeque<DirectRevocation>,
}

struct StreamAccess {
    account: String,
    session: Option<String>,
    expires_at: Option<tokio::time::Instant>,
    revoked: watch::Sender<bool>,
}

impl Relay {
    /// A deployment key kept outside Postgres. Without it, provider ingress is disabled.
    pub fn with_webhook_key(mut self, key: [u8; 32]) -> Self {
        self.webhook_ingress = super::provider_webhooks::Ingress::new(key);
        self
    }

    /// The installation's current connection. Capture it before checking access
    /// in the database, so a concurrent revocation still ends this generation.
    fn tunnel(&self, installation: &str) -> Option<Arc<Tunnel>> {
        self.connections.lock().unwrap().get(installation).cloned()
    }

    pub(super) fn webhook_ready(&self, installation: &str) -> Option<Arc<Notify>> {
        self.tunnel(installation)
            .map(|tunnel| tunnel.webhook_ready.clone())
    }

    pub fn set_stun_url(&self, value: String) -> Result<(), &'static str> {
        if !value.starts_with("stun:") || value.len() > 256 {
            return Err("Invalid beacon STUN URL");
        }
        *self.stun_url.lock().unwrap() = Some(value);
        Ok(())
    }

    pub(super) fn stun_url(&self, origin: &str) -> String {
        self.stun_url
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| crate::stun::url(origin).expect("validated beacon origin"))
    }

    /// Close only this browser session; other devices keep their access.
    pub(super) fn revoke_session(&self, session: &str) {
        for tunnel in self.connections.lock().unwrap().values() {
            for stream in tunnel.access.lock().unwrap().streams.values() {
                if stream.session.as_deref() == Some(session) {
                    stream.revoked.send_replace(true);
                }
            }
            {
                let mut access = tunnel.access.lock().unwrap();
                let affected: Vec<_> = access
                    .direct
                    .iter()
                    .filter(|(_, connection)| connection.session_digest == session)
                    .map(|(id, _)| id.clone())
                    .collect();
                let public_id = affected
                    .first()
                    .and_then(|id| access.direct.get(id))
                    .map(|connection| connection.authorization.claims.session_id.clone());
                for id in affected {
                    if let Some(connection) = access.direct.remove(&id) {
                        connection.revoked.send_replace(true);
                    }
                }
                if let Some(session_id) = public_id {
                    access
                        .direct_revocations
                        .push_back(DirectRevocation::Session { session_id });
                }
            }
            tunnel.access_changed.notify_one();
        }
    }

    /// End live bodies before the beacon HTTP server drains on shutdown.
    pub fn shutdown(&self) {
        let mut tunnels = self.connections.lock().unwrap();
        self.closing.store(true, Ordering::SeqCst);
        for (_, tunnel) in tunnels.drain() {
            tunnel.stop.send_replace(true);
        }
    }

    /// Close existing streams when an installation is detached or a member is removed.
    /// Call after committing the access change, before returning its HTTP response.
    pub fn revoke_access(&self, installation: &str, account: Option<&str>) {
        let tunnel = {
            let mut tunnels = self.connections.lock().unwrap();
            if account.is_none() {
                tunnels.remove(installation)
            } else {
                tunnels.get(installation).cloned()
            }
        };
        let Some(tunnel) = tunnel else {
            return;
        };
        if let Some(account) = account {
            let mut access = tunnel.access.lock().unwrap();
            *access.generations.entry(account.to_owned()).or_default() += 1;
            let generation = access.generations[account];
            access.direct.retain(|_, connection| {
                if connection.authorization.claims.account_id == account {
                    connection.revoked.send_replace(true);
                    false
                } else {
                    true
                }
            });
            access
                .direct_revocations
                .push_back(DirectRevocation::Account {
                    account_id: account.to_owned(),
                    generation,
                });
            for stream in access
                .streams
                .values()
                .filter(|stream| stream.account == account)
            {
                stream.revoked.send_replace(true);
            }
            // Cancellation must not wait for a backpressured HTTP body to poll.
            tunnel.access_changed.notify_one();
        } else {
            tunnel.installation_revoked.store(true, Ordering::SeqCst);
            tunnel.stop.send_replace(true);
        }
    }

    pub(super) fn online(&self, installation: &str) -> bool {
        self.tunnel(installation)
            .is_some_and(|tunnel| !*tunnel.stop.borrow() && !tunnel.commands.is_closed())
    }
}

pub(super) fn active_slots(
    registry: &Mutex<HashMap<String, Weak<Semaphore>>>,
    key: &str,
    maximum: usize,
) -> Arc<Semaphore> {
    let mut active = registry.lock().unwrap();
    active.retain(|_, slots| slots.strong_count() > 0);
    let slots = active
        .get(key)
        .and_then(Weak::upgrade)
        .unwrap_or_else(|| Arc::new(Semaphore::new(maximum)));
    active.insert(key.to_owned(), Arc::downgrade(&slots));
    slots
}

pub(super) async fn upgrade(
    State(service): State<Service>,
    Path(installation): Path<String>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let token_digest = authenticate(&service, &installation, &headers).await?;

    Ok(ws
        .max_message_size(MAX_FRAME)
        .max_frame_size(MAX_FRAME)
        .on_upgrade(move |socket| serve_socket(service, installation, token_digest, socket))
        .into_response())
}

/// Requires the installation's current bearer and returns its digest.
pub(super) async fn authenticate(
    service: &Service,
    installation: &str,
    headers: &HeaderMap,
) -> Result<String, ApiError> {
    let token_digest = digest(super::bearer_token(headers).unwrap_or(""));
    if !identity_is_current(service, installation, &token_digest).await? {
        return Err(ApiError::Http(
            StatusCode::UNAUTHORIZED,
            "Invalid installation identity",
        ));
    }

    Ok(token_digest)
}

async fn identity_is_current(
    service: &Service,
    installation: &str,
    token_digest: &str,
) -> Result<bool, ApiError> {
    #[cfg(test)]
    let _check = session_expiry_tests::track_identity_check(&service.relay);

    let row: Option<(String,)> = query_as(
        "SELECT id FROM installations WHERE id = $1 AND token_digest = $2 AND owner_id IS NOT NULL",
    )
    .bind(installation)
    .bind(token_digest)
    .fetch_optional(&service.pool)
    .await?;
    Ok(row.is_some())
}

async fn serve_socket(
    service: Service,
    installation: String,
    token_digest: String,
    mut socket: WebSocket,
) {
    let relay = &service.relay;
    let hello = tokio::time::timeout(Duration::from_secs(5), socket.next()).await;
    let Ok(Some(Ok(Message::Text(hello)))) = hello else {
        return;
    };
    let update_required = !matches!(
        serde_json::from_str::<Frame>(&hello),
        Ok(Frame::Hello {
            version: PROTOCOL_VERSION
        })
    );
    // Refusing a second peer must not mark an active current tunnel as outdated.
    if !(update_required && relay.online(&installation)) {
        let updated_installation: Result<Option<(String,)>, _> = query_as(
            "UPDATE installations SET update_required = $3 WHERE id = $1 AND token_digest = $2 AND owner_id IS NOT NULL RETURNING id",
        )
        .bind(&installation)
        .bind(&token_digest)
        .bind(update_required)
        .fetch_optional(&service.pool)
        .await;
        if !matches!(updated_installation, Ok(Some(_))) {
            let _ = socket.close().await;
            return;
        }
    }

    if update_required {
        let _ = socket
            .send(Message::Close(Some(axum::extract::ws::CloseFrame {
                code: 1002,
                reason:
                    "Relay protocol mismatch. Update required: update Beacon and the installation."
                        .into(),
            })))
            .await;
        return;
    }
    let welcome = Frame::Welcome {
        version: PROTOCOL_VERSION,
        turn_alerts: true,
    };
    if send_frame(&mut socket, welcome).await.is_err() {
        return;
    }

    let (commands, mut receiver) =
        mpsc::channel::<Command>(MAX_IN_FLIGHT + MAX_PUBLIC_IN_FLIGHT + MAX_FILE_IN_FLIGHT);
    let (stop, mut stopped) = watch::channel(false);
    let (control, mut controls) =
        mpsc::channel::<Frame>((MAX_IN_FLIGHT + MAX_PUBLIC_IN_FLIGHT + MAX_FILE_IN_FLIGHT) * 2);
    let (signaling, mut signals) = mpsc::channel::<Frame>(cairn_protocol::direct::MAX_DIRECT_QUEUE);
    let (node_requests, mut node_frames) = mpsc::channel::<Frame>(MAX_NODE_CHANNELS);
    let Ok(key) = ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
    else {
        return;
    };
    let Ok(signing) = ring::signature::Ed25519KeyPair::from_pkcs8(key.as_ref()) else {
        return;
    };
    let tunnel = Arc::new(Tunnel {
        live_scope: crate::random_token(),
        live_slots: Semaphore::new(8),
        commands,
        control,
        signaling,
        access: Mutex::new(Access::default()),
        access_changed: Notify::new(),
        webhook_ready: Arc::default(),
        signing,
        signaling_window: Mutex::new(SignalBudget::default()),
        signal_replies: Mutex::new(HashMap::new()),
        slots: Arc::new(Semaphore::new(MAX_IN_FLIGHT)),
        stream_slots: Arc::new(Semaphore::new(cairn_protocol::MAX_STREAMS)),
        public_slots: Arc::new(Semaphore::new(MAX_PUBLIC_IN_FLIGHT)),
        conversation_slots: Arc::new(Semaphore::new(MAX_PUBLIC_IN_FLIGHT - 1)),
        conversation_original_slots: Arc::new(Semaphore::new(MAX_PUBLIC_IN_FLIGHT - 2)),
        file_slots: Arc::new(Semaphore::new(MAX_FILE_IN_FLIGHT)),
        account_file_slots: Mutex::new(HashMap::new()),
        node_requests,
        node_channels: Mutex::new(HashMap::new()),
        node_offers: Mutex::new(HashMap::new()),
        node_slots: Arc::new(Semaphore::new(MAX_NODE_CHANNELS)),
        node_address_slots: Mutex::new(HashMap::new()),
        stop,
        installation_revoked: AtomicBool::new(false),
    });
    {
        let frame = Frame::DirectKey {
            public_key: direct::public_key(&tunnel),
            stun_url: service.relay.stun_url(&service.origin),
        };
        if send_frame(&mut socket, frame).await.is_err() {
            return;
        }
    }
    {
        let mut tunnels = relay.connections.lock().unwrap();
        if relay.closing.load(Ordering::SeqCst) {
            return;
        }
        if let Some(previous) = tunnels.insert(installation.clone(), tunnel.clone()) {
            previous.installation_revoked.store(true, Ordering::SeqCst);
            previous.stop.send_replace(true);
        }
    }

    // Register before rechecking the persisted identity: detach may have raced
    // the HTTP upgrade/handshake. Either it removes this generation or this
    // check stops it. An old generation never removes a replacement.
    if !matches!(
        identity_is_current(&service, &installation, &token_digest).await,
        Ok(true)
    ) {
        let _ = tunnel.stop.send(true);
    }

    let webhook_worker = service.relay.webhook_ingress.key.as_ref().map(|_| {
        tokio::spawn(drain_webhooks(
            service.clone(),
            installation.clone(),
            tunnel.clone(),
        ))
    });

    let mut revocation = tokio::spawn(monitor_identity(
        service.clone(),
        installation.clone(),
        token_digest.clone(),
        tunnel.clone(),
    ));
    let mut pending = HashMap::<String, Pending>::new();
    let mut heartbeat = tokio::time::interval(Duration::from_secs(15));
    heartbeat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let sweep_interval = (service.relay.request_timeout() / 4)
        .clamp(Duration::from_millis(50), Duration::from_secs(1));
    let mut deadline_sweep = tokio::time::interval(sweep_interval);
    deadline_sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut received = tokio::time::Instant::now();
    let mut notification_jobs = tokio::task::JoinSet::new();
    let mut notification_ids = HashMap::new();
    'connection: loop {
        let expiry = {
            let access = tunnel.access.lock().unwrap();
            access
                .streams
                .values()
                .filter(|stream| !*stream.revoked.borrow())
                .filter_map(|stream| stream.expires_at)
                .chain(
                    access
                        .direct
                        .values()
                        .map(|connection| connection.session_deadline),
                )
                .min()
        };

        tokio::select! {
            biased;

            _ = stopped.changed() => {
                let revoked = tunnel.installation_revoked.load(Ordering::SeqCst);
                if revoked {
                    let frame = Frame::DirectRevoke {
                        scope: DirectRevocation::Installation,
                    };
                    let _ = send_frame(&mut socket, frame).await;
                }
                break;
            },
            () = async {
                match expiry {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => futures_util::future::pending::<()>().await,
                }
            } => {
                let now = tokio::time::Instant::now();
                for stream in tunnel.access.lock().unwrap().streams.values() {
                    if stream.expires_at.is_some_and(|deadline| deadline <= now) {
                        stream.revoked.send_replace(true);
                    }
                }
                {
                    let mut access = tunnel.access.lock().unwrap();
                    let sessions: std::collections::HashSet<_> = access.direct.values()
                        .filter(|connection| connection.session_deadline <= now)
                        .map(|connection| connection.authorization.claims.session_id.clone())
                        .collect();
                    access.direct.retain(|_, connection| {
                        if sessions.contains(&connection.authorization.claims.session_id) {
                            connection.revoked.send_replace(true);
                            false
                        } else {
                            true
                        }
                    });
                    for session_id in sessions {
                        access.direct_revocations.push_back(DirectRevocation::Session { session_id });
                    }
                }
                tunnel.access_changed.notify_one();
            }
            Some(completed) = notification_jobs.join_next_with_id(), if !notification_jobs.is_empty() => {
                let (task_id, outbox_complete) = match completed {
                    Ok((task_id, outbox_complete)) => (task_id, outbox_complete),
                    Err(error) => {
                        tracing::error!("Push delivery task failed");
                        (error.id(), false)
                    }
                };
                let Some(id) = notification_ids.remove(&task_id) else {
                    break;
                };
                let frame = Frame::NotificationAck {
                    id,
                    delivered: outbox_complete,
                };

                if send_frame(&mut socket, frame).await.is_err() {
                    break;
                }
            }
            () = tunnel.access_changed.notified() => {
                let revocations: Vec<_> = tunnel.access.lock().unwrap()
                    .direct_revocations.drain(..).collect();
                for scope in revocations {
                    let frame = Frame::DirectRevoke { scope };
                    if send_frame(&mut socket, frame).await.is_err() {
                        break 'connection;
                    }
                }
                let revoked = {
                    let mut access = tunnel.access.lock().unwrap();
                    let ids: Vec<_> = access.streams.iter()
                        .filter(|(_, stream)| *stream.revoked.borrow())
                        .map(|(id, _)| id.clone())
                        .collect();
                    for id in &ids {
                        access.streams.remove(id);
                    }
                    ids
                };
                for id in revoked {
                    // A queued request is rejected below before dispatch. A
                    // dispatched request releases its slot and is cancelled now.
                    if pending.remove(&id).is_none() {
                        continue;
                    }
                    if send_frame(&mut socket, Frame::Cancel { id }).await.is_err() {
                        break 'connection;
                    }
                }
            }
            _ = deadline_sweep.tick() => {
                tunnel.access.lock().unwrap().direct.retain(|_, connection| {
                    if connection.authorization.claims.expires_at <= unix_time() {
                        connection.revoked.send_replace(true);
                        false
                    } else {
                        true
                    }
                });
                // Expire file bodies independently of downstream polling,
                // including readers that stopped granting stream credit.
                let file_timeout = service.relay.request_timeout();
                let expired: Vec<_> = pending.iter()
                    .filter(|(_, request)| {
                        request.file_activity.is_some_and(|activity| activity.elapsed() >= file_timeout)
                    })
                    .map(|(id, _)| id.clone())
                    .collect();
                for id in expired {
                    pending.remove(&id);
                    if let Some(stream) = tunnel.access.lock().unwrap().streams.remove(&id) {
                        stream.revoked.send_replace(true);
                    }
                    if send_frame(&mut socket, Frame::Cancel { id }).await.is_err() {
                        break 'connection;
                    }
                }
            }
            result = &mut revocation => {
                if result.is_err() {
                    tracing::warn!("Relay identity monitor stopped");
                }
                break;
            }
            _ = heartbeat.tick() => {
                if received.elapsed() > Duration::from_secs(45) {
                    break;
                }
                if socket.send(Message::Ping(Vec::new().into())).await.is_err() {
                    break;
                }
            }
            command = receiver.recv() => {
                let Some(mut command) = command else {
                    break;
                };
                let access_revoked = tunnel.access_revoked(&command.pending.account, command.pending.access_generation)
                    || (command.tracks_access && !tunnel.request_active(&command.request.id));
                if access_revoked {
                    if let Some(reply) = command.pending.reply.take() {
                        let _ = reply.send(ApiResponse {
                            id: command.request.id,
                            status: 404,
                            headers: Vec::new(),
                            body: br#"{"error":"Installation access revoked"}"#.to_vec(),
                        });
                    }
                    continue;
                }
                if command.pending.reply.as_ref().is_some_and(oneshot::Sender::is_closed) {
                    continue;
                }

                let id = command.request.id.clone();
                pending.insert(id, command.pending);
                if send_frame(&mut socket, Frame::Request(command.request)).await.is_err() {
                    break;
                }
            }
            Some(frame) = controls.recv() => {
                let (Frame::Cancel { id } | Frame::StreamCredit { id }) = &frame else {
                    continue;
                };
                if !pending.contains_key(id) {
                    continue;
                }
                if matches!(frame, Frame::Cancel { .. }) {
                    pending.remove(id);
                }
                if send_frame(&mut socket, frame).await.is_err() {
                    break;
                }
            }
            Some(frame) = node_frames.recv() => {
                if send_frame(&mut socket, frame).await.is_err() {
                    break;
                }
            }
            Some(frame) = signals.recv() => {
                let current = match &frame {
                    Frame::DirectAuthorize { authorization, .. }
                    | Frame::DirectRenew { authorization, .. } => {
                        let access = tunnel.access.lock().unwrap();
                        access.direct.get(&authorization.claims.connection_id)
                            .is_some_and(|connection| {
                                connection.authorization == *authorization
                                    && connection.reply.is_some()
                            })
                    }
                    Frame::DirectSignal { id, .. } => {
                        let access = tunnel.access.lock().unwrap();
                        access.direct.get(id).is_some_and(|connection| connection.accepted)
                    }
                    _ => false,
                };
                if !current
                    && let Frame::DirectSignal { request_id: Some(id), .. } = &frame
                    && let Some(reply) = tunnel.signal_replies.lock().unwrap().remove(id) {
                    let _ = reply.send(false);
                }
                if current && send_frame(&mut socket, frame).await.is_err() {
                    break;
                }
            }
            message = socket.next() => {
                received = tokio::time::Instant::now();
                match message {
                    Some(Ok(Message::Text(message))) => {
                        let Ok(frame) = serde_json::from_str::<Frame>(&message) else {
                            break;
                        };
                        let cancel = match frame {
                            Frame::Notification(event) => {
                                let duplicate = notification_ids.values().any(|id| id == &event.id);
                                if notification_jobs.len() >= MAX_NOTIFICATION_IN_FLIGHT || duplicate {
                                    let frame = Frame::NotificationAck {
                                        id: event.id,
                                        delivered: false,
                                    };

                                    if send_frame(&mut socket, frame).await.is_err() {
                                        break;
                                    }
                                } else {
                                    let id = event.id.clone();
                                    let service = service.clone();
                                    let installation = installation.clone();
                                    let token_digest = token_digest.clone();
                                    let task = notification_jobs.spawn(async move {
                                        super::notifications::deliver(&service, &installation, &token_digest, &event)
                                            .await.unwrap_or(false)
                                    });
                                    notification_ids.insert(task.id(), id);
                                }
                                None
                            }
                            Frame::DirectAuthorized { id, accepted } => {
                                direct::acknowledge(&tunnel, &id, accepted);
                                None
                            }
                            Frame::DirectSignalAck { id, accepted } => {
                                if let Some(reply) = tunnel.signal_replies.lock().unwrap().remove(&id) {
                                    let _ = reply.send(accepted);
                                }
                                None
                            }
                            Frame::DirectSignal { id, signal, .. } => {
                                direct::receive_signal(&tunnel, &id, signal);
                                None
                            }
                            Frame::NodeAnswer { id, sdp } => {
                                if let Some(reply) = tunnel.node_offers.lock().unwrap().remove(&id) {
                                    let _ = reply.send(sdp);
                                }
                                None
                            }
                            Frame::Response(response) => {
                                if let Some(mut completed) = pending.remove(&response.id) {
                                    if let Some(reply) = completed.reply.take() {
                                        completed.finished.store(true, Ordering::Release);
                                        let _ = reply.send(response);
                                    } else if let Some(stream) = completed.stream {
                                        let _ = stream.try_send(Err(std::io::Error::other("Installation handler failed")));
                                    }
                                }
                                None
                            }
                            Frame::StreamStart(response) => {
                                let id = response.id.clone();
                                if let Some(request) = pending.get_mut(&id) {
                                    if request.file_activity.is_some() {
                                        request.file_activity = Some(tokio::time::Instant::now());
                                    }
                                    let valid_stream = request.stream.is_some() && response.body.is_empty();
                                    if valid_stream && let Some(reply) = request.reply.take() {
                                        if reply.send(response).is_ok() {
                                            None
                                        } else {
                                            Some(id)
                                        }
                                    } else {
                                        Some(id)
                                    }
                                } else {
                                    Some(id)
                                }
                            }
                            Frame::StreamChunk { id, body } => {
                                let delivered = body.len() <= MAX_STREAM_CHUNK
                                    && pending.get_mut(&id).is_some_and(|request| {
                                        if request.file_activity.is_some() {
                                            request.file_activity = Some(tokio::time::Instant::now());
                                        }
                                        request.reply.is_none()
                                            && request.stream.as_ref().is_some_and(|stream| {
                                                stream.try_send(Ok(body)).is_ok()
                                            })
                                    });
                                if delivered {
                                    None
                                } else {
                                    Some(id)
                                }
                            }
                            Frame::StreamEnd { id, failed } => {
                                if let Some(completed) = pending.remove(&id) {
                                    if !failed {
                                        completed.finished.store(true, Ordering::Release);
                                    } else if let Some(stream) = completed.stream {
                                        let _ = stream.try_send(Err(std::io::Error::other("Installation stream failed")));
                                    }
                                }
                                None
                            }
                            _ => break,
                        };
                        if let Some(id) = cancel {
                            pending.remove(&id);
                            if send_frame(&mut socket, Frame::Cancel { id }).await.is_err() {
                                break;
                            }
                        }
                    }
                    Some(Ok(Message::Ping(_) | Message::Pong(_))) => {}
                    _ => break,
                }
            }
        }
    }
    let _ = tunnel.stop.send(true);
    revocation.abort();
    if let Some(worker) = webhook_worker {
        worker.abort();
    }
    // An old connection must never remove the replacement's registry entry.
    let mut connections = relay.connections.lock().unwrap();
    if connections
        .get(&installation)
        .is_some_and(|current| Arc::ptr_eq(current, &tunnel))
    {
        connections.remove(&installation);
    }
}

async fn send_frame(socket: &mut WebSocket, frame: Frame) -> Result<(), axum::Error> {
    let message = serde_json::to_string(&frame).unwrap();
    // Keep only the encoded copy of a large body while the peer is slow.
    drop(frame);
    socket.send(Message::Text(message.into())).await
}

/// Ends the tunnel once its installation identity is replaced or cannot be
/// confirmed. Runs beside the socket loop: a database check must not block
/// expiry or cancellation there.
async fn monitor_identity(
    service: Service,
    installation: String,
    token_digest: String,
    tunnel: Arc<Tunnel>,
) {
    let mut stopped = tunnel.stop.subscribe();
    let interval = Duration::from_secs(30);
    let mut ticks = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut failures = 0;
    while !*stopped.borrow() {
        tokio::select! {
            biased;

            _ = stopped.changed() => break,
            _ = ticks.tick() => {
                #[cfg(test)]
                {
                    service.relay.identity_monitor.lock().unwrap().started += 1;
                }

                let current = tokio::time::timeout(
                    Duration::from_secs(5),
                    identity_is_current(&service, &installation, &token_digest),
                ).await;

                #[cfg(test)]
                {
                    use session_stream_tests::CheckOutcome;

                    let outcome = match &current {
                        Ok(Ok(true)) => CheckOutcome::Current,
                        Ok(Ok(false)) => CheckOutcome::Revoked,
                        Ok(Err(_)) => CheckOutcome::DatabaseError,
                        Err(_) => CheckOutcome::TimedOut,
                    };
                    service.relay.identity_monitor.lock().unwrap().completed.push(outcome);
                }

                let end_connection = match current {
                    Ok(Ok(true)) => {
                        failures = 0;
                        false
                    }
                    Ok(Ok(false)) => {
                        tunnel.installation_revoked.store(true, Ordering::SeqCst);
                        true
                    },
                    _ => {
                        failures += 1;
                        tracing::warn!(failures, "Relay identity check unavailable");
                        failures >= 3
                    }
                };
                if end_connection {
                    tunnel.stop.send_replace(true);
                    break;
                }
            }
        }
    }
}

/// A tunnel drains its own queue. Ingress wakes it immediately, and an idle rescan
/// recovers a delivery if the database committed without returning a receipt.
async fn drain_webhooks(service: Service, installation: String, tunnel: Arc<Tunnel>) {
    use super::provider_webhooks;
    use cairn_protocol::provider_webhooks::DELIVERY_PATH;

    loop {
        if *tunnel.stop.borrow() {
            return;
        }
        match provider_webhooks::next(&service, &installation).await {
            Ok(provider_webhooks::NextDelivery::Empty) => {
                tokio::select! {
                    () = tunnel.webhook_ready.notified() => {},
                    () = tokio::time::sleep(Duration::from_secs(30)) => {},
                }
            }
            Ok(provider_webhooks::NextDelivery::RetryAfter(delay)) => {
                tokio::select! {
                    () = tunnel.webhook_ready.notified() => {},
                    () = tokio::time::sleep(delay) => {},
                }
            }
            Ok(provider_webhooks::NextDelivery::Due(pending)) => {
                let request = provider_webhooks::relay_request(pending.body.clone());
                let response = send(
                    &service,
                    Some(tunnel.clone()),
                    0,
                    String::new(),
                    Capability::Maintenance,
                    DELIVERY_PATH,
                    request,
                )
                .await;
                let accepted = matches!(response, Ok(response) if response.status().is_success());
                if provider_webhooks::settle(&service, &installation, pending, accepted)
                    .await
                    .is_err()
                {
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
            }
            Err(_) => tokio::time::sleep(Duration::from_secs(5)).await,
        }
    }
}

pub(super) async fn forward(
    State(service): State<Service>,
    Path((installation, path)): Path<(String, String)>,
    request: Request,
) -> Result<Response, ApiError> {
    let account = installations::account(&service, request.headers(), request.method()).await?;
    // Snapshot the access generation before checking ownership. Revocation
    // racing a slow upload must also prevent that stream from opening later.
    let tunnel = service.relay.tunnel(&installation);
    let access_generation = tunnel
        .as_ref()
        .map_or(0, |tunnel| tunnel.access_generation(&account));
    let role = installations::role(&service, &installation, &account).await?;
    if tunnel.is_none() {
        require_current_protocol(&service, &installation).await?;
    }

    // Preserve the original encoding and query; Path decoding is only for routing.
    let prefix = format!("/api/installations/{installation}");
    let target = request
        .uri()
        .path_and_query()
        .unwrap()
        .as_str()
        .strip_prefix(&prefix)
        .unwrap_or("");
    if !cairn_protocol::api_path(target) || path.is_empty() {
        return Err(ApiError::Http(
            StatusCode::NOT_FOUND,
            "Installation API route not found",
        ));
    }
    let target = target.to_owned();
    send(
        &service,
        tunnel,
        access_generation,
        account,
        Capability::Account(role),
        &target,
        request,
    )
    .await
}

/// Access has already committed. A lost refresh is reconciled before any future
/// scheduled admission and on reconnect, including a removal followed by re-invitation.
pub(super) async fn refresh_task_authors(service: &Service, installation: &str) {
    let tunnel = service.relay.tunnel(installation);
    if tunnel.is_none() {
        return;
    }
    let request = Request::builder()
        .method("POST")
        .body(Body::empty())
        .unwrap();
    let refreshed = tokio::time::timeout(
        Duration::from_secs(5),
        send(
            service,
            tunnel,
            0,
            String::new(),
            Capability::Maintenance,
            "/api/task-authors/refresh",
            request,
        ),
    )
    .await;
    if !matches!(refreshed, Ok(Ok(response)) if response.status().is_success()) {
        tracing::warn!("Task schedules await the next beacon author check");
    }
}

const RECIPIENTS_UNAVAILABLE: ApiError = ApiError::Http(
    StatusCode::SERVICE_UNAVAILABLE,
    "Notification recipients unavailable",
);

/// Ask the current installation immediately before a member's question push is admitted.
pub(super) async fn notification_recipients(
    service: &Service,
    installation: &str,
    chat: &str,
    question: &str,
) -> Result<cairn_protocol::NotificationRecipients, ApiError> {
    let tunnel = service.relay.tunnel(installation);
    let request = Request::builder()
        .method("GET")
        .body(Body::empty())
        .unwrap();
    let response = tokio::time::timeout(
        Duration::from_secs(5),
        send(
            service,
            tunnel,
            0,
            String::new(),
            Capability::Maintenance,
            &format!("/api/notification-recipients/{chat}/{question}"),
            request,
        ),
    )
    .await
    .map_err(|_| RECIPIENTS_UNAVAILABLE)??;
    if !response.status().is_success() {
        return Err(RECIPIENTS_UNAVAILABLE);
    }
    let body = to_bytes(response.into_body(), MAX_BODY)
        .await
        .map_err(|_| RECIPIENTS_UNAVAILABLE)?;
    decode_notification_recipients(&body)
}

fn decode_notification_recipients(
    body: &[u8],
) -> Result<cairn_protocol::NotificationRecipients, ApiError> {
    serde_json::from_slice(body).map_err(|_| RECIPIENTS_UNAVAILABLE)
}

#[cfg(test)]
mod notification_recipients_tests {
    use super::*;

    #[test]
    fn malformed_successful_response_is_unavailable() {
        assert!(matches!(
            decode_notification_recipients(b"not-json"),
            Err(ApiError::Http(StatusCode::SERVICE_UNAVAILABLE, _))
        ));
    }
}

pub(super) async fn mcp(
    service: &Service,
    grant: super::mcp::McpAccess,
    credential_digest: String,
    request: Request,
) -> Result<Response, ApiError> {
    // Uploads and remote work share the grant's small allowance, including
    // access tokens from refresh rotation. Idle grants retain no semaphore.
    let slots = active_slots(&service.relay.mcp_slots, &grant.id, MAX_MCP_PER_GRANT);
    let permit = slots
        .try_acquire_owned()
        .map_err(|_| ApiError::Http(StatusCode::TOO_MANY_REQUESTS, "MCP authorization is busy"))?;

    // Read a bounded body before reserving any installation capacity. The total
    // deadline also ends clients that keep trickling bytes without completing.
    let (parts, body) = request.into_parts();
    let body = tokio::time::timeout(MCP_BODY_TIMEOUT, to_bytes(body, MAX_BODY))
        .await
        .map_err(|_| ApiError::Http(StatusCode::REQUEST_TIMEOUT, "MCP request body timed out"))?
        .map_err(|_| ApiError::Http(StatusCode::PAYLOAD_TOO_LARGE, "MCP request is too large"))?;
    if !super::mcp::still_authorized(service, &credential_digest).await? {
        return Ok(super::mcp::unauthorized(service));
    }
    let request = Request::from_parts(parts, Body::from(body));
    let tunnel = service.relay.tunnel(&grant.installation);
    if tunnel.is_none() {
        require_current_protocol(service, &grant.installation).await?;
    }
    send(
        service,
        tunnel,
        0,
        grant.account,
        Capability::Mcp {
            scopes: grant.scopes,
            credential_digest,
            permit,
        },
        "/api/mcp",
        request,
    )
    .await
}

enum Capability {
    Account(Role),
    Maintenance,
    Mcp {
        scopes: Vec<String>,
        credential_digest: String,
        permit: OwnedSemaphorePermit,
    },
    PublicArtifact(String),
}

// Only an beacon availability page may render inline; relayed HTML stays
// an attachment even when an installation sends an error status.
#[derive(Clone)]
pub(super) struct PublicOfflinePage;

#[derive(Clone)]
pub(super) struct PublicConversationPage;

const PUBLIC_FILE_NOT_FOUND: ApiError =
    ApiError::Http(StatusCode::NOT_FOUND, "Public file not found");

pub(super) async fn public_artifact(
    State(service): State<Service>,
    Path(parameters): Path<std::collections::HashMap<String, String>>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    request: Request,
) -> Result<Response, ApiError> {
    let installation = &parameters["installation"];
    let token = &parameters["token"];
    let conversation = request.uri().path().contains("/conversations/");
    let artifact = parameters.get("artifact");
    if artifact.is_some_and(|artifact| uuid::Uuid::parse_str(artifact).is_err()) {
        return Err(PUBLIC_FILE_NOT_FOUND);
    }
    // Reading a conversation loads its images too, so they have their own allowance.
    let (allowance, maximum) = if conversation && artifact.is_some() {
        ("public-conversation-file", 300)
    } else {
        ("public-file", 30)
    };
    super::consume_limit(
        &service.pool,
        &format!(
            "{allowance}:{}",
            super::network::rate_limit_address(peer.ip())
        ),
        maximum,
    )
    .await?;
    if uuid::Uuid::parse_str(installation).is_err() || uuid::Uuid::parse_str(token).is_err() {
        return Err(PUBLIC_FILE_NOT_FOUND);
    }
    let claimed: Option<(String,)> =
        query_as("SELECT id FROM installations WHERE id = $1 AND owner_id IS NOT NULL")
            .bind(installation)
            .fetch_optional(&service.pool)
            .await?;
    if claimed.is_none() {
        return Err(PUBLIC_FILE_NOT_FOUND);
    }
    let tunnel = service.relay.tunnel(installation);
    if tunnel.is_none() || tunnel.as_ref().is_some_and(|tunnel| *tunnel.stop.borrow()) {
        let page = Html(
            r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Installation offline</title>
</head>
<body>
<h1>Installation offline</h1>
<p>The public file will be available when it reconnects.</p>
</body>
</html>"#,
        );
        let mut response = (StatusCode::SERVICE_UNAVAILABLE, page).into_response();
        response.extensions_mut().insert(PublicOfflinePage);
        return Ok(response);
    }
    let file_navigation = (!conversation || artifact.is_some())
        && request.method() == "GET"
        && request
            .headers()
            .get("accept")
            .and_then(|value| value.to_str().ok())
            .is_some_and(|accept| accept.contains("text/html"));
    let mut target = if conversation {
        format!("/api/shared-conversations/{token}")
    } else {
        format!("/api/shared-artifacts/{token}")
    };
    if let Some(artifact) = artifact {
        target.push_str(&format!("/artifacts/{artifact}"));
    }
    if let Some(query) = request.uri().query() {
        target.push('?');
        target.push_str(query);
    }
    let mut response = send(
        &service,
        tunnel,
        0,
        String::new(),
        Capability::PublicArtifact(token.clone()),
        &target,
        request,
    )
    .await?;
    if file_navigation && response.status() == StatusCode::NOT_FOUND {
        return Ok((
            StatusCode::NOT_FOUND,
            "This file is no longer available. It may have been deleted or its public link revoked.",
        ).into_response());
    }
    if conversation && artifact.is_none() && response.status().is_success() {
        response.extensions_mut().insert(PublicConversationPage);
    }
    Ok(response)
}

async fn require_current_protocol(service: &Service, installation: &str) -> Result<(), ApiError> {
    let status: Option<(bool,)> = query_as(
        "SELECT update_required FROM installations WHERE id = $1 AND owner_id IS NOT NULL",
    )
    .bind(installation)
    .fetch_optional(&service.pool)
    .await?;
    if matches!(status, Some((true,))) {
        return Err(ApiError::Http(
            StatusCode::UPGRADE_REQUIRED,
            "Relay protocol mismatch. Update required: update Beacon and the installation.",
        ));
    }
    Ok(())
}

/// A file of a shared conversation itself, rather than its small preview.
fn original_file(target: &str) -> bool {
    let (path, query) = target.split_once('?').unwrap_or((target, ""));
    path.contains("/artifacts/")
        && !url::form_urlencoded::parse(query.as_bytes()).any(|(name, _)| name == "preview")
}

async fn send(
    service: &Service,
    tunnel: Option<Arc<Tunnel>>,
    access_generation: u64,
    account: String,
    capability: Capability,
    target: &str,
    request: Request,
) -> Result<Response, ApiError> {
    let streaming = cairn_protocol::stream_path(target);
    // A file body ends when its file does: it has a file-progress deadline and its
    // own capacity instead of live-subscription capacity.
    let file = cairn_protocol::file_path(target);
    let live_stream = streaming && !file;
    let public_file = matches!(capability, Capability::PublicArtifact(_));
    let private_file = file && !public_file;
    let browser_session = matches!(capability, Capability::Account(_))
        .then(|| digest(super::session_token(request.headers())));

    // Browser uploads reserve capacity before reading. MCP bodies have already
    // been bounded and reauthorized before they can reserve installation slots.
    let unavailable =
        || ApiError::Http(StatusCode::SERVICE_UNAVAILABLE, "Installation unavailable");
    let tunnel = tunnel.ok_or_else(unavailable)?;
    if *tunnel.stop.borrow() {
        return Err(unavailable());
    }

    // A private file holds a file slot until its transfer ends, so every private
    // file request queues for the account's share of this installation's file
    // slots rather than failing at once, within the request deadline.
    let waits_until = tokio::time::Instant::now() + service.relay.request_timeout();
    let shares = if private_file && browser_session.is_some() {
        vec![(
            active_slots(&tunnel.account_file_slots, &account, MAX_FILES_PER_ACCOUNT),
            "Account file capacity reached",
        )]
    } else if public_file && target.starts_with("/api/shared-conversations/") {
        // A page asks for its data and several images at once; they take turns.
        let mut shares = vec![(tunnel.conversation_slots.clone(), "Installation busy")];
        if original_file(target) {
            shares.insert(
                0,
                (
                    tunnel.conversation_original_slots.clone(),
                    "Installation busy",
                ),
            );
        }
        shares
    } else {
        Vec::new()
    };
    let (slots, busy, queued) = if private_file {
        (
            &tunnel.file_slots,
            "Installation file capacity reached",
            true,
        )
    } else if public_file {
        (
            &tunnel.public_slots,
            "Installation busy",
            !shares.is_empty(),
        )
    } else {
        (&tunnel.slots, "Installation busy", false)
    };
    let wait = |slots: Arc<Semaphore>, busy: &'static str| async move {
        tokio::time::timeout_at(waits_until, slots.acquire_owned())
            .await
            .ok()
            .and_then(Result::ok)
            .ok_or(ApiError::Http(StatusCode::SERVICE_UNAVAILABLE, busy))
    };
    let mut share_permits = Vec::with_capacity(shares.len());
    for (share, busy) in shares {
        share_permits.push(wait(share, busy).await?);
    }
    let permit = if queued {
        wait(slots.clone(), busy).await?
    } else {
        slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| ApiError::Http(StatusCode::SERVICE_UNAVAILABLE, busy))?
    };
    // The tunnel can close while a file waits.
    if *tunnel.stop.borrow() {
        return Err(unavailable());
    }

    let stream_permit = if live_stream {
        Some(
            tunnel
                .stream_slots
                .clone()
                .try_acquire_owned()
                .map_err(|_| {
                    ApiError::Http(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Installation stream capacity reached",
                    )
                })?,
        )
    } else {
        None
    };

    let account_stream_permit = if live_stream && browser_session.is_some() {
        Some(
            active_slots(
                &service.relay.account_stream_slots,
                &account,
                cairn_protocol::MAX_STREAMS_PER_ACCOUNT,
            )
            .try_acquire_owned()
            .map_err(|_| {
                ApiError::Http(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "Account stream capacity reached",
                )
            })?,
        )
    } else {
        None
    };

    let headers = request
        .headers()
        .iter()
        .filter(|(name, _)| cairn_protocol::request_header(name.as_str()))
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|value| (name.to_string(), value.to_owned()))
        })
        .collect();
    let (role, mcp_scopes, public_artifact, mcp_credential, mcp_permit) = match capability {
        Capability::Account(role) => (role, None, None, None, None),
        Capability::Maintenance => (Role::Owner, None, None, None, None),
        Capability::Mcp {
            scopes,
            credential_digest,
            permit,
        } => (
            Role::Owner,
            Some(scopes),
            None,
            Some(credential_digest),
            Some(permit),
        ),
        Capability::PublicArtifact(token) => (Role::Member, None, Some(token), None, None),
    };
    let api_request = ApiRequest {
        id: uuid::Uuid::new_v4().to_string(),
        account_id: account.clone(),
        role,
        mcp_scopes,
        mcp_credential_digest: mcp_credential.clone(),
        public_artifact,
        method: request.method().to_string(),
        path: target.to_owned(),
        headers,
        // GET/HEAD public capabilities have no request payload. Do not let an
        // anonymous slow upload hold a slot before it enters the deadline loop.
        body: if public_file {
            Vec::new()
        } else {
            to_bytes(request.into_body(), MAX_BODY)
                .await
                .map_err(|_| {
                    ApiError::Http(StatusCode::PAYLOAD_TOO_LARGE, "API request is too large")
                })?
                .to_vec()
        },
    };
    // Revoke before dispatch even when the caller suspended its upload after
    // the initial bearer check. Reuse the same current grant/ownership rules.
    if let Some(credential) = mcp_credential
        && !super::mcp::still_authorized(service, &credential).await?
    {
        return Ok(super::mcp::unauthorized(service));
    }

    if tunnel.access_revoked(&account, access_generation) {
        return Err(ApiError::Http(
            StatusCode::NOT_FOUND,
            "Installation access revoked",
        ));
    }

    let (reply, response) = oneshot::channel();
    let id = api_request.id.clone();
    let finished = Arc::new(AtomicBool::new(false));
    let (chunks, receiver) = mpsc::channel(1);
    // Dictation is a finite JSON exchange. Bind it to the originating login
    // using the same cancellation registry as streams, without stream framing,
    // credit or capacity. An account check alone cannot distinguish devices.
    let route = target
        .split('?')
        .next()
        .unwrap_or_default()
        .trim_end_matches('/');
    let dictation = browser_session.is_some()
        && route
            .strip_prefix("/api/chats/")
            .and_then(|path| path.split_once('/'))
            .is_some_and(|(chat, action)| !chat.is_empty() && action == "dictation");
    let tracks_access = streaming || dictation;
    let browser = if tracks_access {
        let (revoked, revocation) = watch::channel(false);
        let mut access = tunnel.access.lock().unwrap();
        if *access.generations.get(&account).unwrap_or(&0) != access_generation
            || *tunnel.stop.borrow()
        {
            return Err(ApiError::Http(
                StatusCode::NOT_FOUND,
                "Installation access revoked",
            ));
        }
        access.streams.insert(
            id.clone(),
            StreamAccess {
                account,
                session: browser_session.clone(),
                expires_at: None,
                revoked,
            },
        );
        Some(BrowserStream {
            receiver,
            tunnel: tunnel.clone(),
            stopped: tunnel.stop.subscribe(),
            revoked: revocation,
            id: id.clone(),
            file,
            finished: finished.clone(),
        })
    } else {
        None
    };
    // Register before checking again: logout during an upload either sees the
    // registered request or removes the persisted session before this check.
    if let Some(session) = browser_session {
        let checked_at = tokio::time::Instant::now();
        let current: Option<(i64,)> = query_as(
            "SELECT (extract(epoch FROM (expires_at - clock_timestamp())) * 1000)::bigint FROM web_sessions WHERE digest = $1 AND expires_at > clock_timestamp()",
        )
        .bind(&session)
        .fetch_optional(&service.pool)
        .await?;
        let Some((remaining,)) = current.filter(|(remaining,)| *remaining > 0) else {
            return Err(ApiError::Http(
                StatusCode::UNAUTHORIZED,
                "Session expired. Please sign in again.",
            ));
        };
        if let Some(stream) = tunnel.access.lock().unwrap().streams.get_mut(&id) {
            stream.expires_at = Some(checked_at + Duration::from_millis(remaining as u64));
            tunnel.access_changed.notify_one();
        }
    }

    let pending_account = api_request.account_id.clone();
    tunnel
        .commands
        .try_send(Command {
            request: api_request,
            tracks_access,
            pending: Pending {
                account: pending_account,
                access_generation,
                reply: Some(reply),
                stream: streaming.then_some(chunks),
                _permit: permit,
                _stream_permit: stream_permit,
                _account_stream_permit: account_stream_permit,
                _share_permits: share_permits,
                _mcp_permit: mcp_permit,
                file_activity: file.then(tokio::time::Instant::now),
                finished,
            },
        })
        .map_err(|_| {
            ApiError::Http(
                StatusCode::SERVICE_UNAVAILABLE,
                "Installation busy or unavailable",
            )
        })?;
    let response =
        installation_response_with_timeout(response, service.relay.request_timeout()).await;
    // A reply can win the socket race with Cancel. Check the registration
    // before releasing any transcript, including on the expiry boundary.
    if dictation && *tunnel.stop.borrow() {
        return Err(unavailable());
    }
    if dictation && !tunnel.request_active(&id) {
        return Err(ApiError::Http(
            StatusCode::UNAUTHORIZED,
            "Session expired. Please sign in again.",
        ));
    }
    let response = response?;
    let status = StatusCode::from_u16(response.status)
        .map_err(|_| ApiError::Http(StatusCode::BAD_GATEWAY, "Invalid installation response"))?;
    let is_stream = streaming && response.body.is_empty();
    let body = if is_stream && let Some(browser) = browser {
        let stream = futures_util::stream::unfold(browser, |mut browser| async move {
            if *browser.stopped.borrow() || *browser.revoked.borrow() {
                return browser.interrupted();
            }
            if browser
                .tunnel
                .control
                .try_send(Frame::StreamCredit {
                    id: browser.id.clone(),
                })
                .is_err()
            {
                return browser.interrupted();
            }
            let chunk = tokio::select! {
                biased;
                _ = browser.stopped.changed() => return browser.interrupted(),
                _ = browser.revoked.changed() => return browser.interrupted(),
                chunk = browser.receiver.recv() => chunk,
            };
            match chunk {
                Some(chunk) => Some((chunk, browser)),
                // Expiry, cancellation and a lost tunnel also close the channel.
                None if !browser.finished.load(Ordering::Acquire) => browser.interrupted(),
                None => None,
            }
        });
        Body::from_stream(stream)
    } else {
        Body::from(response.body)
    };
    let mut output = (status, body).into_response();
    if is_stream {
        output
            .headers_mut()
            .insert("x-accel-buffering", HeaderValue::from_static("no"));
    }
    for (name, value) in response.headers {
        if cairn_protocol::response_header(&name)
            && let (Ok(name), Ok(value)) =
                (HeaderName::try_from(name), HeaderValue::try_from(value))
        {
            output.headers_mut().append(name, value);
        }
    }

    output
        .headers_mut()
        .insert("x-cairn-transport", HeaderValue::from_static("relay"));

    // Apply this even to JSON: peers can send ambiguous content types that
    // browsers interpret differently. Fetching API data is unaffected by CSP.
    output.headers_mut().insert(
        "content-security-policy",
        HeaderValue::from_static("sandbox"),
    );
    output.headers_mut().insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    output
        .headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));

    Ok(output)
}

#[cfg(test)]
async fn installation_response(
    response: oneshot::Receiver<ApiResponse>,
) -> Result<ApiResponse, ApiError> {
    installation_response_with_timeout(response, REQUEST_TIMEOUT).await
}

async fn installation_response_with_timeout(
    response: oneshot::Receiver<ApiResponse>,
    timeout: Duration,
) -> Result<ApiResponse, ApiError> {
    // The deadline must win if a stalled runtime observes both expiry and a
    // response (or connection loss) on the same poll.
    tokio::select! {
        biased;

        () = tokio::time::sleep(timeout) => Err(ApiError::Http(
            StatusCode::GATEWAY_TIMEOUT,
            "Installation request timed out",
        )),
        result = response => result.map_err(|_| ApiError::Http(
            StatusCode::BAD_GATEWAY,
            "Installation connection lost",
        )),
    }
}

// Dropping an HTTP body records cancellation before waking the socket loop.
// Cancellation cannot be lost when the bounded credit queue is full.
struct BrowserStream {
    receiver: mpsc::Receiver<Result<Vec<u8>, std::io::Error>>,
    tunnel: Arc<Tunnel>,
    stopped: watch::Receiver<bool>,
    revoked: watch::Receiver<bool>,
    id: String,
    // An interrupted file must end with an error, never as a complete body.
    file: bool,
    finished: Arc<AtomicBool>,
}

impl BrowserStream {
    fn interrupted(mut self) -> Option<(Result<Vec<u8>, std::io::Error>, Self)> {
        std::mem::take(&mut self.file).then(|| {
            (
                Err(std::io::Error::other("File transfer interrupted")),
                self,
            )
        })
    }
}

impl Drop for BrowserStream {
    fn drop(&mut self) {
        if let Some(stream) = self.tunnel.access.lock().unwrap().streams.get(&self.id) {
            stream.revoked.send_replace(true);
        }
        self.tunnel.access_changed.notify_one();
    }
}
