//! The Discord package runs entirely in Luau: its Gateway session over the generic
//! `socket` capability, its setup form, its test and its panel. Discord is simulated
//! by local HTTP and WebSocket servers.
#[allow(unused_imports)]
use common::{PluginServiceFixture as _, PluginStoreFixture as _};

use common::AgentFixture;

use crate::common;

use axum::{
    Json, Router,
    extract::Path,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::get,
};
use cairn_installation::{
    plugins::{connections::Connection, panels, registry, socket},
    service::Service,
    validation::text,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tempfile::TempDir;
use tokio::net::TcpListener;
use tokio_tungstenite::{accept_async, tungstenite::Message};
use tokio_util::sync::CancellationToken;

const VIEW: u64 = 1 << 10;
const SEND: u64 = 1 << 11;
const HISTORY: u64 = 1 << 16;
const REQUESTED_HEARTBEAT_INTERVAL_MS: u64 = 30_000;

async fn service() -> (TempDir, Arc<Service>, Value) {
    let root = TempDir::new().unwrap();
    std::fs::create_dir_all(root.path().join("home")).unwrap();
    let s = Service::new(common::config(root.path())).await.unwrap();
    common::relay_fixture::claimed(&s).await.unwrap();
    s.plugins
        .use_worker(PathBuf::from(env!("CARGO_BIN_EXE_cairn")));
    let agent = s
        .agent_fixture(
            json!({
                "name": "Discord agent",
                "access": { "projects": [], "skills": [], "mcps": [], "installation": false },
            }),
            None,
        )
        .await
        .unwrap();
    (root, s, agent)
}

fn authorized(headers: &HeaderMap) -> bool {
    headers
        .get("authorization")
        .is_some_and(|value| value == "Bot synthetic_discord_token")
}

fn guild() -> Value {
    json!({
        "id": "100",
        "owner_id": "1",
        "roles": [
            { "id": "100", "permissions": (VIEW | SEND | HISTORY).to_string() },
            { "id": "7", "permissions": "0" },
        ],
    })
}

/// What GET /gateway/bot answers, and how many times it was asked.
#[derive(Clone)]
struct GatewayBot {
    info: Arc<std::sync::Mutex<Value>>,
    calls: Arc<std::sync::atomic::AtomicUsize>,
    active_threads_requested: Arc<std::sync::atomic::AtomicBool>,
    /// Interactions acknowledged, by ID.
    acknowledged: Arc<std::sync::Mutex<Vec<String>>>,
}

impl GatewayBot {
    fn remaining(&self, remaining: u64, reset_after: u64) {
        *self.info.lock().unwrap() = json!({
            "url": "wss://gateway-test.discord.gg",
            "shards": 1,
            "session_start_limit": { "total": 1000, "remaining": remaining, "reset_after": reset_after, "max_concurrency": 1 },
        });
    }

    fn calls(&self) -> usize {
        self.calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

/// Discord's REST API, as much as setup, the Gateway and the tests use.
async fn rest() -> (String, tokio::task::JoinHandle<()>) {
    let (origin, server, _) = rest_with_gateway().await;
    (origin, server)
}

async fn rest_with_gateway() -> (String, tokio::task::JoinHandle<()>, GatewayBot) {
    async fn me(headers: HeaderMap) -> impl IntoResponse {
        if !authorized(&headers) {
            return (StatusCode::UNAUTHORIZED, Json(json!({ "code": 0 })));
        }
        (
            StatusCode::OK,
            Json(json!({ "id": "400", "username": "cairn", "bot": true })),
        )
    }
    let gateway = GatewayBot {
        info: Arc::default(),
        calls: Arc::default(),
        active_threads_requested: Arc::default(),
        acknowledged: Arc::default(),
    };
    gateway.remaining(999, 86_400_000);
    let app = Router::new()
        .route(
            "/api/v10/interactions/{id}/{token}/callback",
            axum::routing::post({
                let acknowledged = gateway.acknowledged.clone();
                move |Path((id, _token)): Path<(String, String)>| async move {
                    acknowledged.lock().unwrap().push(id);
                    StatusCode::NO_CONTENT
                }
            }),
        )
        .route("/api/v10/users/@me", get(me))
        .route(
            "/api/v10/oauth2/applications/@me",
            get(|| async { Json(json!({ "id": "401" })) }),
        )
        .route(
            "/api/v10/users/@me/guilds",
            get(|| async { Json(json!([{ "id": "100", "name": "Acme" }])) }),
        )
        .route(
            "/api/v10/guilds/{id}",
            get(|Path(id): Path<String>| async move {
                if id == "100" {
                    Json(guild()).into_response()
                } else {
                    StatusCode::NOT_FOUND.into_response()
                }
            }),
        )
        .route(
            "/api/v10/guilds/100/members/400",
            get(|| async { Json(json!({ "roles": ["7"] })) }),
        )
        .route(
            "/api/v10/guilds/100/channels",
            get(|| async {
                Json(json!([
                    { "id": "201", "type": 0, "name": "private", "position": 2, "permission_overwrites": [
                        { "id": "100", "type": 0, "allow": "0", "deny": VIEW.to_string() }
                    ] },
                    { "id": "200", "type": 0, "name": "support", "position": 1, "permission_overwrites": [] },
                    { "id": "203", "type": 0, "name": "staff", "position": 3, "permission_overwrites": [
                        { "id": "100", "type": 0, "allow": "0", "deny": VIEW.to_string() },
                        { "id": "7", "type": 0, "allow": VIEW.to_string(), "deny": "0" }
                    ] },
                    { "id": "204", "type": 0, "name": "quiet", "position": 4, "permission_overwrites": [
                        { "id": "400", "type": 1, "allow": "0", "deny": SEND.to_string() }
                    ] },
                    { "id": "202", "type": 2, "name": "voice", "position": 0 }
                ]))
            }),
        )
        .route(
            "/api/v10/gateway/bot",
            get({
                let gateway = gateway.clone();
                move |headers: HeaderMap| async move {
                    assert!(authorized(&headers));
                    gateway
                        .calls
                        .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    Json(gateway.info.lock().unwrap().clone())
                }
            }),
        )
        .route(
            "/api/v10/channels/{id}",
            get(|Path(id): Path<String>| async move {
                match id.as_str() {
                    "200" => Json(json!({ "id": "200", "type": 0, "guild_id": "100", "name": "support" })).into_response(),
                    "700" => Json(json!({ "id": "700", "type": 11, "guild_id": "100", "parent_id": "200", "name": "Question" })).into_response(),
                    "900" => Json(json!({ "id": "900", "type": 0, "guild_id": "999", "name": "elsewhere" })).into_response(),
                    _ => StatusCode::NOT_FOUND.into_response(),
                }
            }),
        )
        .route(
            "/api/v10/guilds/100/threads/active",
            get({
                let requested = gateway.active_threads_requested.clone();
                move || {
                    requested.store(true, std::sync::atomic::Ordering::SeqCst);
                    async {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        Json(json!({
                            "threads": [
                                { "id": "700", "guild_id": "100", "parent_id": "200", "thread_metadata": { "archived": false } },
                                { "id": "701", "guild_id": "100", "parent_id": "999" },
                            ],
                            "members": [],
                        }))
                    }
                }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (origin, server, gateway)
}

async fn save(
    s: &Service,
    agent: &Value,
    settings: Value,
) -> cairn_installation::error::Result<Value> {
    save_for_plugin(s, "discord", agent, settings).await
}

async fn save_for_plugin(
    s: &Service,
    plugin: &str,
    agent: &Value,
    settings: Value,
) -> cairn_installation::error::Result<Value> {
    common::save_plugin(
        s,
        plugin,
        &json!({
            "name": "#support on Acme",
            "settings": settings,
            "userIds": ["300"],
            "agentId": agent["id"],
            "projectId": null,
            "enabled": true,
            "token": "synthetic_discord_token",
        }),
        None,
    )
    .await
}

#[tokio::test]
async fn setup_form_lists_servers_and_channels_the_bot_can_use() {
    let (_root, s, agent) = service().await;
    let (origin, server) = rest().await;
    s.plugins.route_http_to(Some(origin));
    assert!(registry::builtin("discord").unwrap().manifest.instance_form);

    // Before a token: guidance only.
    let empty = common::plugin_form(&s, "discord", &json!({ "settings": {} }))
        .await
        .unwrap();
    assert_eq!(empty["view"][0]["title"], "Create the bot");
    assert_eq!(empty["options"], json!({}));

    let result = common::plugin_form(
        &s,
        "discord",
        &json!({ "token": "synthetic_discord_token", "settings": { "guildId": "100", "channelId": "200" } }),
    )
    .await
    .unwrap();
    assert_eq!(result["errors"], json!({}), "{result}");
    assert_eq!(
        result["options"]["guildId"],
        json!([{ "value": "100", "label": "Acme", "description": "", "disabled": false }])
    );
    let channels = result["options"]["channelId"].as_array().unwrap();
    let names = channels
        .iter()
        .map(|channel| text(channel, "label"))
        .collect::<Vec<_>>();
    assert_eq!(names, ["#support", "#private", "#staff", "#quiet"]);
    let channel = |name: &str| {
        channels
            .iter()
            .find(|channel| channel["label"] == name)
            .unwrap()
            .clone()
    };
    assert_eq!(channel("#support")["disabled"], false);
    assert_eq!(
        channel("#support")["description"],
        "No threads · replies in the channel"
    );
    assert_eq!(channel("#private")["disabled"], true);
    assert_eq!(
        channel("#private")["description"],
        "The bot can’t read this channel"
    );
    assert_eq!(
        channel("#staff")["disabled"],
        false,
        "role overwrite allows"
    );
    assert_eq!(
        channel("#quiet")["description"],
        "The bot can’t send messages here"
    );
    assert_eq!(
        result["values"],
        json!({ "botId": "400", "botName": "cairn", "guildName": "Acme", "channelName": "support" })
    );
    assert_eq!(result["view"][0]["title"], "Signed in as cairn");
    assert_eq!(
        result["view"][1]["url"],
        "https://discord.com/oauth2/authorize?client_id=401&scope=bot&permissions=309237746752"
    );

    // A new server resets the channel; unknown servers and bad tokens explain themselves.
    let changed = common::plugin_form(
        &s,
        "discord",
        &json!({ "token": "synthetic_discord_token", "settings": { "guildId": "100", "channelId": "200" }, "changed": "guildId" }),
    )
    .await
    .unwrap();
    assert_eq!(changed["values"]["channelId"], "");
    let unknown = common::plugin_form(
        &s,
        "discord",
        &json!({ "token": "synthetic_discord_token", "settings": { "guildId": "999" } }),
    )
    .await
    .unwrap();
    assert_eq!(
        unknown["errors"]["guildId"],
        "The bot isn’t in this server yet. Invite it, then refresh."
    );
    let rejected = common::plugin_form(
        &s,
        "discord",
        &json!({ "token": "wrong_token", "settings": {} }),
    )
    .await
    .unwrap();
    assert!(
        text(&rejected["errors"], "credential").starts_with("Discord rejected this token"),
        "{rejected}"
    );

    // Saving checks the IDs and turns on Message Content for support channels.
    for settings in [
        json!({ "guildId": "100" }),
        json!({ "guildId": "100", "channelId": "x" }),
        json!({ "guildId": "100", "channelId": "200", "extra": 1 }),
    ] {
        assert!(save(&s, &agent, settings).await.is_err());
    }
    let saved = save(
        &s,
        &agent,
        json!({ "guildId": "100", "channelId": "200", "everyMessage": true, "channelName": "support" }),
    )
    .await
    .unwrap();
    assert_eq!(saved["settings"]["messageContent"], true);
    let connection: Connection = serde_json::from_value(saved).unwrap();

    // Editing reuses the saved token; the test and the panel run in Luau too.
    let editing = common::plugin_form(
        &s,
        "discord",
        &json!({ "instance": connection.id, "settings": connection.settings }),
    )
    .await
    .unwrap();
    assert_eq!(editing["values"]["botName"], "cairn");
    let tested = common::plugin_test(&s, "discord", &connection.id)
        .await
        .unwrap();
    assert_eq!(tested["message"], "Token works · signed in as cairn");
    let panel = panels::view(&s, "discord", &connection.id).await.unwrap();
    assert_eq!(panel["view"][0]["items"][2]["value"], "#support");
    assert_eq!(
        panel["view"][0]["items"][3]["value"],
        "Every message in the channel"
    );
    server.abort();
}

async fn send(
    socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    value: Value,
) {
    socket
        .send(Message::Text(value.to_string().into()))
        .await
        .unwrap();
}

async fn receive(socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>) -> Value {
    loop {
        match socket.next().await.unwrap().unwrap() {
            Message::Text(text) => return serde_json::from_str(text.as_str()).unwrap(),
            Message::Close(frame) => panic!("closed: {frame:?}"),
            _ => {}
        }
    }
}

async fn receive_op(
    socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    op: u64,
) -> Value {
    loop {
        let payload = receive(socket).await;
        // Discord permits heartbeats before Identify or Resume. Acknowledge them
        // while waiting, so the client does not treat this gateway as a zombie.
        if payload["op"] == 1 && op != 1 {
            send(socket, json!({ "op": 11 })).await;
            continue;
        }

        assert_eq!(payload["op"], op, "unexpected gateway payload: {payload}");
        return payload;
    }
}

async fn acknowledge_heartbeat(
    socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    sequence: u64,
) -> Value {
    loop {
        let heartbeat = receive_op(socket, 1).await;
        send(socket, json!({ "op": 11 })).await;
        if heartbeat["d"] == sequence {
            return heartbeat;
        }
        assert!(
            heartbeat["d"].is_null()
                || heartbeat["d"]
                    .as_u64()
                    .is_some_and(|value| value < sequence),
            "unexpected gateway heartbeat: {heartbeat}"
        );
    }
}

#[tokio::test]
async fn gateway_expectations_acknowledge_heartbeats_until_the_dispatch_sequence() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream = async {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        assert_eq!(
            acknowledge_heartbeat(&mut socket, 3).await,
            json!({ "op": 1, "d": 3 })
        );
    };
    let client = async {
        let stream = tokio::net::TcpStream::connect(address).await.unwrap();
        let (mut socket, _) = tokio_tungstenite::client_async("ws://localhost", stream)
            .await
            .unwrap();
        for sequence in [Value::Null, json!(1), json!(2), json!(3)] {
            send(&mut socket, json!({ "op": 1, "d": sequence })).await;
            assert_eq!(receive(&mut socket).await, json!({ "op": 11 }));
        }
    };

    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(upstream, client);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn gateway_expectations_acknowledge_heartbeats_before_authentication() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let upstream = async {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(stream).await.unwrap();

        for op in [2, 6] {
            let payload = receive_op(&mut socket, op).await;
            assert_eq!(
                payload,
                json!({ "op": op, "d": { "token": "synthetic_discord_token" } })
            );
        }
    };
    let client = async {
        let stream = tokio::net::TcpStream::connect(address).await.unwrap();
        let (mut socket, _) = tokio_tungstenite::client_async("ws://localhost", stream)
            .await
            .unwrap();

        for op in [2, 6] {
            for sequence in [Value::Null, json!(3)] {
                send(&mut socket, json!({ "op": 1, "d": sequence })).await;
                assert_eq!(receive(&mut socket).await, json!({ "op": 11 }));
            }

            send(
                &mut socket,
                json!({ "op": op, "d": { "token": "synthetic_discord_token" } }),
            )
            .await;
        }
    };

    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::join!(upstream, client);
    })
    .await
    .unwrap();
}

async fn gateway_with_requested_heartbeats(s: &Service) -> registry::Package {
    let mut package = registry::active(s, "discord").await.unwrap();
    // These fixtures request heartbeats after dispatches. Put the first periodic
    // tick beyond their deadlines so it cannot race the mock's acknowledgement.
    let gateway = package.source.modules.get_mut("gateway.luau").unwrap();
    *gateway = format!(
        "local math = table.clone(math)\nmath.random = function() return 0.95 end\n{gateway}"
    );
    package
}

fn mention(sequence: u64) -> Value {
    json!({
        "op": 0, "s": sequence, "t": "MESSAGE_CREATE",
        "d": {
            "id": "500", "guild_id": "100", "channel_id": "200", "content": "<@400> hello",
            "author": { "id": "300", "username": "sarah" },
            "mentions": [{ "id": "400" }],
        },
    })
}

#[tokio::test]
async fn gateway_identifies_heartbeats_admits_mentions_and_resumes_in_luau() {
    let (_root, s, agent) = service().await;
    let saved = save(&s, &agent, json!({ "guildId": "100", "channelId": "200" }))
        .await
        .unwrap();
    let connection: Connection = serde_json::from_value(saved).unwrap();
    let (origin, server, gateway) = rest_with_gateway().await;
    s.plugins.route_http_to(Some(origin));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    s.plugins
        .route_sockets_to(Some(format!("ws://{}", listener.local_addr().unwrap())));
    let upstream = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        send(
            &mut socket,
            json!({
                "op": 10,
                "d": { "heartbeat_interval": REQUESTED_HEARTBEAT_INTERVAL_MS },
            }),
        )
        .await;
        let identify = receive_op(&mut socket, 2).await;
        assert_eq!(identify["op"], 2);
        // Guilds, guild messages and reactions; no privileged intent by default.
        assert_eq!(identify["d"]["intents"], 1 + 512 + 1024);
        // The host put the token where the script wrote {{secret}}.
        assert_eq!(identify["d"]["token"], "synthetic_discord_token");
        send(
            &mut socket,
            json!({ "op": 0, "s": 1, "t": "READY", "d": {
                "session_id": "synthetic_session",
                "user": { "id": "400", "username": "Cairn", "bot": true },
                "resume_gateway_url": "wss://gateway-us-east1-b.discord.gg",
            } }),
        )
        .await;
        // A replayed dispatch must not create a second inbox record.
        send(&mut socket, mention(2)).await;
        send(&mut socket, mention(3)).await;
        // A server-requested heartbeat reports the sequence after replay.
        send(&mut socket, json!({ "op": 1, "d": null })).await;
        acknowledge_heartbeat(&mut socket, 3).await;
        send(&mut socket, json!({ "op": 7, "d": null })).await;

        // Reconnect requested: the script resumes the same session.
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        send(
            &mut socket,
            json!({
                "op": 10,
                "d": { "heartbeat_interval": REQUESTED_HEARTBEAT_INTERVAL_MS },
            }),
        )
        .await;
        let resume = receive_op(&mut socket, 6).await;
        assert_eq!(resume["op"], 6);
        assert_eq!(
            resume["d"],
            json!({ "token": "synthetic_discord_token", "session_id": "synthetic_session", "seq": 3 })
        );
        send(
            &mut socket,
            json!({ "op": 0, "s": 4, "t": "RESUMED", "d": {} }),
        )
        .await;
        // An invalid token closes the session for good.
        socket
            .close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
                code: 4004.into(),
                reason: "Authentication failed.".into(),
            }))
            .await
            .unwrap();
    });
    let package = gateway_with_requested_heartbeats(&s).await;
    let stop = CancellationToken::new();
    let result = tokio::time::timeout(
        Duration::from_secs(15),
        socket::run(&s, &connection, &package, &stop),
    )
    .await
    .unwrap();
    upstream.await.unwrap();
    let error = result.unwrap_err();
    assert_eq!(error.status, 403);
    assert!(
        error
            .message
            .starts_with("Discord rejected the bot configuration")
    );
    // A new session asks Discord for its URL and session budget; a resume does not.
    assert_eq!(gateway.calls(), 1);
    server.abort();
    let events = common::plugin_events(&s.store).await.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["payload"]["content"], "<@400> hello");
    assert_eq!(events[0]["payload"]["botId"], "400");
    let status = s
        .store
        .status_fixture(&connection.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status["state"], "connected");
    assert_eq!(status["message"], "Signed in as Cairn");
}

#[tokio::test]
async fn sockets_reach_only_declared_hosts_from_the_transport_worker() {
    let (_root, s, agent) = service().await;
    let saved = save(&s, &agent, json!({ "guildId": "100", "channelId": "200" }))
        .await
        .unwrap();
    let connection: Connection = serde_json::from_value(saved).unwrap();
    let (origin, server, _) = rest_with_gateway().await;
    s.plugins.route_http_to(Some(origin));
    let package = registry::active(&s, "discord").await.unwrap();
    let mut session = s
        .plugins
        .host
        .start(
            &PathBuf::from(env!("CARGO_BIN_EXE_cairn")),
            &package.manifest,
            &package.source,
        )
        .await
        .unwrap();
    let (link, mut commands) = socket::Link::channel();
    for event in [
        json!({ "type": "start", "settings": connection.settings }),
        json!({ "type": "tick", "name": "connect" }),
    ] {
        socket::deliver(&s, &connection, &mut session, &link, event)
            .await
            .unwrap();
    }
    assert!(matches!(
        commands.try_recv().unwrap(),
        socket::Command::Timer { .. }
    ));
    match commands.try_recv().unwrap() {
        socket::Command::Connect { url, header, .. } => {
            assert_eq!(url, "wss://gateway-test.discord.gg/?v=10&encoding=json");
            assert!(header.is_none());
        }
        _ => panic!("expected a connection"),
    }
    let context = cairn_installation::plugins::capabilities::Context {
        management: None,
        connection: connection.clone(),
        manifest: package.manifest.clone(),
        package_digest: None,
        event: json!({ "name": "socket" }),
        link: Some(link.clone()),
        draft: None,
    };
    for url in [
        "wss://gateway.discord.gg.attacker.example",
        "ws://gateway.discord.gg",
        "wss://discord.gg",
        "wss://user@gateway.discord.gg",
    ] {
        let refused = cairn_installation::plugins::capabilities::checked(
            &s,
            &context,
            "socket.connect",
            json!({ "url": url }),
        )
        .await;
        assert!(refused.is_err(), "{url}");
    }
    // Pacing queues the sends without spending the handler deadline.
    let started = std::time::Instant::now();
    for _ in 0..2 {
        cairn_installation::plugins::capabilities::checked(
            &s,
            &context,
            "socket.send",
            json!({ "text": "{\"token\":\"{{secret}}\"}", "auth": true, "pace": 400 }),
        )
        .await
        .unwrap();
    }
    assert!(started.elapsed() < Duration::from_secs(1));
    // Without a transport worker there is no socket, and secrets need their marker.
    let mut detached = context;
    let refused = cairn_installation::plugins::capabilities::checked(
        &s,
        &detached,
        "socket.send",
        json!({ "text": "{\"token\":\"x\"}", "auth": true }),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.status, 400);
    detached.link = None;
    let refused = cairn_installation::plugins::capabilities::checked(
        &s,
        &detached,
        "socket.send",
        json!({ "text": "hello" }),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.status, 403);
    session.stop().await;
    server.abort();
}

/// The transport worker's commands for one `socket` event, in order.
async fn handle(
    s: &Service,
    connection: &Connection,
    session: &mut cairn_plugin_host::Session,
    link: &socket::Link,
    commands: &mut tokio::sync::mpsc::UnboundedReceiver<socket::Command>,
    event: Value,
) -> Vec<socket::Command> {
    socket::deliver(s, connection, session, link, event)
        .await
        .unwrap();
    let mut issued = Vec::new();
    while let Ok(command) = commands.try_recv() {
        issued.push(command);
    }
    issued
}

fn frame(value: &Value) -> Value {
    json!({ "type": "message", "text": value.to_string() })
}

fn connected_to(commands: &[socket::Command]) -> (String, Duration) {
    commands
        .iter()
        .find_map(|command| match command {
            socket::Command::Connect { url, after, .. } => Some((url.clone(), *after)),
            _ => None,
        })
        .expect("a connection")
}

fn sent(commands: &[socket::Command]) -> Vec<Value> {
    commands
        .iter()
        .filter_map(|command| match command {
            socket::Command::Send(message) => serde_json::from_str(&message.text).ok(),
            _ => None,
        })
        .collect()
}

fn timer(commands: &[socket::Command], wanted: &str) -> Option<(Duration, Option<Duration>)> {
    commands.iter().find_map(|command| match command {
        socket::Command::Timer { name, at, every } if name == wanted => Some((*at, *every)),
        _ => None,
    })
}

fn closes(commands: &[socket::Command]) -> Vec<u16> {
    commands
        .iter()
        .filter_map(|command| match command {
            socket::Command::Close(code) => Some(*code),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn unused_session_budget_connects_and_identifies() {
    let (_root, s, agent) = service().await;
    let saved = save(&s, &agent, json!({ "guildId": "100", "channelId": "200" }))
        .await
        .unwrap();
    let connection: Connection = serde_json::from_value(saved).unwrap();
    let (origin, server, gateway) = rest_with_gateway().await;

    // A bot that has never identified has its full budget and no reset countdown.
    gateway.remaining(1000, 0);
    s.plugins.route_http_to(Some(origin));
    let package = registry::active(&s, "discord").await.unwrap();
    let mut session = s
        .plugins
        .host
        .start(
            &PathBuf::from(env!("CARGO_BIN_EXE_cairn")),
            &package.manifest,
            &package.source,
        )
        .await
        .unwrap();
    let (link, mut commands) = socket::Link::channel();
    let mut on = async |event: Value| {
        handle(&s, &connection, &mut session, &link, &mut commands, event).await
    };
    on(json!({ "type": "start", "settings": connection.settings })).await;
    let issued = on(json!({ "type": "tick", "name": "connect" })).await;
    assert_eq!(
        connected_to(&issued).0,
        "wss://gateway-test.discord.gg/?v=10&encoding=json"
    );
    on(json!({ "type": "open" })).await;
    let issued = on(frame(
        &json!({ "op": 10, "d": { "heartbeat_interval": 41250 } }),
    ))
    .await;
    assert_eq!(sent(&issued)[0]["op"], 2);
    on(frame(&json!({
        "op": 0,
        "s": 1,
        "t": "READY",
        "d": {
            "session_id": "synthetic_session",
            "user": { "id": "400", "username": "Cairn", "bot": true },
            "resume_gateway_url": "wss://gateway-test.discord.gg",
        },
    })))
    .await;
    let status = s
        .store
        .status_fixture(&connection.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status["state"], "connected");

    // Zero reset time never grants a session when the balance is exhausted.
    gateway.remaining(0, 0);
    let issued = on(json!({ "type": "close", "code": 1000, "reason": "" })).await;
    assert_eq!(
        timer(&issued, "connect"),
        Some((Duration::from_secs(1), None))
    );
    assert!(
        !issued
            .iter()
            .any(|command| matches!(command, socket::Command::Connect { .. }))
    );
    session.stop().await;
    server.abort();
}

#[tokio::test]
async fn gateway_lifecycle_matches_discord_and_discord_js() {
    let (_root, s, agent) = service().await;
    let saved = save(&s, &agent, json!({ "guildId": "100", "channelId": "200" }))
        .await
        .unwrap();
    let connection: Connection = serde_json::from_value(saved).unwrap();
    let (origin, server, gateway) = rest_with_gateway().await;
    s.plugins.route_http_to(Some(origin));
    let package = registry::active(&s, "discord").await.unwrap();
    let mut session = s
        .plugins
        .host
        .start(
            &PathBuf::from(env!("CARGO_BIN_EXE_cairn")),
            &package.manifest,
            &package.source,
        )
        .await
        .unwrap();
    let (link, mut commands) = socket::Link::channel();
    let mut on = async |event: Value| {
        handle(&s, &connection, &mut session, &link, &mut commands, event).await
    };
    let hello = frame(&json!({ "op": 10, "d": { "heartbeat_interval": 41250 } }));

    // Start connects from a timer, to the URL GET /gateway/bot recommends.
    let issued = on(json!({ "type": "start", "settings": connection.settings })).await;
    assert_eq!(timer(&issued, "connect"), Some((Duration::ZERO, None)));
    let issued = on(json!({ "type": "tick", "name": "connect" })).await;
    let (url, after) = connected_to(&issued);
    assert_eq!(url, "wss://gateway-test.discord.gg/?v=10&encoding=json");
    assert_eq!(after, Duration::ZERO);
    assert_eq!(gateway.calls(), 1);

    // Hello within 60 s, then heartbeats with a random first beat and an Identify.
    let issued = on(json!({ "type": "open" })).await;
    assert_eq!(
        timer(&issued, "hello"),
        Some((Duration::from_secs(60), None))
    );
    let issued = on(hello.clone()).await;
    assert!(matches!(&issued[0], socket::Command::Cancel(name) if name == "hello"));
    let (first, every) = timer(&issued, "heartbeat").unwrap();
    assert!(first <= Duration::from_millis(41250));
    assert_eq!(every, Some(Duration::from_millis(41250)));
    let identify = &sent(&issued)[0];
    assert_eq!(identify["op"], 2);
    assert_eq!(identify["d"]["token"], "synthetic_discord_token");
    assert_eq!(
        timer(&issued, "ready"),
        None,
        "not started until the wire write"
    );
    let issued = on(json!({ "type": "sent", "name": "identify", "sent": true })).await;
    assert_eq!(
        timer(&issued, "ready"),
        Some((Duration::from_secs(15), None))
    );

    // No READY within 15 s: reconnect from a timer with a fresh budget.
    let issued = on(json!({ "type": "tick", "name": "ready" })).await;
    assert_eq!(closes(&issued), [4000]);
    assert_eq!(timer(&issued, "connect"), Some((Duration::ZERO, None)));
    let issued = on(json!({ "type": "tick", "name": "connect" })).await;
    connected_to(&issued);
    assert_eq!(gateway.calls(), 2);
    on(json!({ "type": "open" })).await;
    let started = std::time::Instant::now();
    let issued = on(hello.clone()).await;
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "Identify never sleeps in the handler"
    );
    assert_eq!(sent(&issued)[0]["op"], 2);
    let ready = frame(&json!({ "op": 0, "s": 1, "t": "READY", "d": {
        "session_id": "synthetic_session",
        "user": { "id": "400", "username": "Cairn", "bot": true },
        "resume_gateway_url": "wss://gateway-us-east1-b.discord.gg",
    } }));
    let issued = on(ready).await;
    assert!(matches!(&issued[0], socket::Command::Cancel(name) if name == "ready"));

    // Zombie: a second beat without acknowledgement reconnects and keeps the session.
    let issued = on(json!({ "type": "tick", "name": "heartbeat" })).await;
    assert_eq!(sent(&issued), [json!({ "op": 1, "d": 1 })]);
    let issued = on(json!({ "type": "tick", "name": "heartbeat" })).await;
    assert_eq!(closes(&issued), [4000]);
    assert_eq!(timer(&issued, "connect"), Some((Duration::ZERO, None)));
    let issued = on(json!({ "type": "tick", "name": "connect" })).await;
    assert_eq!(
        connected_to(&issued).0,
        "wss://gateway-us-east1-b.discord.gg/?v=10&encoding=json"
    );

    // Invalid session that can be resumed: wait 1 to 5 s, then Resume.
    let issued = on(frame(&json!({ "op": 9, "d": true }))).await;
    let (after, _) = timer(&issued, "connect").unwrap();
    assert!((Duration::from_secs(1)..=Duration::from_secs(5)).contains(&after));
    let issued = on(json!({ "type": "tick", "name": "connect" })).await;
    assert!(
        connected_to(&issued)
            .0
            .starts_with("wss://gateway-us-east1-b")
    );
    on(json!({ "type": "open" })).await;
    let issued = on(hello.clone()).await;
    assert_eq!(
        sent(&issued)[0],
        json!({ "op": 6, "d": { "token": "synthetic_discord_token", "session_id": "synthetic_session", "seq": 1 } })
    );
    assert_eq!(timer(&issued, "ready"), None);

    // Connected but no Hello: reconnect.
    on(json!({ "type": "open" })).await;
    let issued = on(json!({ "type": "tick", "name": "hello" })).await;
    assert_eq!(closes(&issued), [4000]);
    assert_eq!(timer(&issued, "connect"), Some((Duration::ZERO, None)));

    // Close codes: 4000 resumes, 4009 starts a new session, 4014 stops the bot.
    let issued = on(json!({ "type": "close", "code": 4000, "reason": "" })).await;
    assert!(
        connected_to(&issued)
            .0
            .starts_with("wss://gateway-us-east1-b")
    );
    let issued = on(json!({ "type": "close", "code": 4009, "reason": "" })).await;
    assert!(connected_to(&issued).0.starts_with("wss://gateway-test"));

    // Invalid session that can't be resumed: a new session after 1 to 5 s.
    let issued = on(frame(&json!({ "op": 9, "d": false }))).await;
    let (after, _) = timer(&issued, "connect").unwrap();
    assert!(after >= Duration::from_secs(1));
    let issued = on(json!({ "type": "tick", "name": "connect" })).await;
    assert!(connected_to(&issued).0.starts_with("wss://gateway-test"));

    // Today's session starts used up: wait for Discord's reset rather than burn the token.
    gateway.remaining(0, 7_200_000);
    let issued = on(json!({ "type": "close", "code": 1000, "reason": "" })).await;
    let (after, _) = timer(&issued, "connect").unwrap();
    assert!((Duration::from_secs(7199)..=Duration::from_secs(7200)).contains(&after));
    assert!(
        !issued
            .iter()
            .any(|command| matches!(command, socket::Command::Connect { .. }))
    );
    gateway.remaining(999, 86_400_000);
    let issued = on(json!({ "type": "tick", "name": "connect" })).await;
    connected_to(&issued);
    let status = s
        .store
        .status_fixture(&connection.id)
        .await
        .unwrap()
        .unwrap();
    assert!(text(&status, "message").starts_with("Discord’s daily session limit is reached"));

    let refused = socket::deliver(
        &s,
        &connection,
        &mut session,
        &link,
        json!({ "type": "close", "code": 4014, "reason": "" }),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.status, 403);
    session.stop().await;
    server.abort();
}

#[tokio::test]
async fn oversized_gateway_payloads_keep_threads_without_blocking_on_rest() {
    let (_root, s, agent) = service().await;
    let saved = save(
        &s,
        &agent,
        json!({ "guildId": "100", "channelId": "200", "messageContent": true }),
    )
    .await
    .unwrap();
    let connection: Connection = serde_json::from_value(saved).unwrap();
    let (origin, server, gateway) = rest_with_gateway().await;
    s.plugins.route_http_to(Some(origin));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    s.plugins
        .route_sockets_to(Some(format!("ws://{}", listener.local_addr().unwrap())));
    let (phase, current_phase) = tokio::sync::watch::channel("preparing_large_frame");
    let mut upstream = tokio::spawn(async move {
        // Construct and serialize the large frame before Hello starts heartbeat
        // timers. The mock gateway must keep reading and acknowledging beats.
        let channels = (0..12_000)
            .map(|index| json!({ "id": format!("{}", 10_000 + index), "type": 0, "name": "x".repeat(80) }))
            .collect::<Vec<_>>();
        let large = json!({ "op": 0, "s": 2, "t": "GUILD_CREATE", "d": {
            "id": "100", "channels": channels, "threads": [
                { "id": "700", "guild_id": "100", "parent_id": "200", "thread_metadata": { "archived": false }, "irrelevant": "x".repeat(1_100_000) },
                { "id": "701", "guild_id": "100", "parent_id": "999" },
            ],
        } })
        .to_string();
        assert!(large.len() > 1_048_576);
        phase.send_replace("accepting_connection");
        let (stream, _) = listener.accept().await.unwrap();
        stream.set_nodelay(true).unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        phase.send_replace("sending_hello");
        send(
            &mut socket,
            json!({
                "op": 10,
                "d": { "heartbeat_interval": REQUESTED_HEARTBEAT_INTERVAL_MS },
            }),
        )
        .await;
        phase.send_replace("awaiting_identify");
        assert_eq!(receive_op(&mut socket, 2).await["op"], 2);
        phase.send_replace("sending_ready");
        send(
            &mut socket,
            json!({ "op": 0, "s": 1, "t": "READY", "d": {
                "session_id": "synthetic_session",
                "user": { "id": "400", "username": "Cairn", "bot": true },
                "resume_gateway_url": "wss://gateway-us-east1-b.discord.gg",
            } }),
        )
        .await;
        // Exercise an earlier heartbeat and ACK it before the large dispatch.
        send(&mut socket, json!({ "op": 1 })).await;
        phase.send_replace("acknowledging_earlier_heartbeat");
        acknowledge_heartbeat(&mut socket, 1).await;
        // A large server's GUILD_CREATE, well over what a script receives whole.
        phase.send_replace("sending_large_frame");
        socket.send(Message::Text(large.into())).await.unwrap();

        // Confirm projection before timing thread routing. Otherwise parsing the
        // large guild under CPU contention can consume the reply's entire budget.
        phase.send_replace("acknowledging_large_frame");
        send(&mut socket, json!({ "op": 1 })).await;
        acknowledge_heartbeat(&mut socket, 2).await;

        // A reply in a thread retained by projection, without the slow REST endpoint.
        phase.send_replace("sending_thread_message");
        send(
            &mut socket,
            json!({ "op": 0, "s": 3, "t": "MESSAGE_CREATE", "d": {
                "id": "501", "guild_id": "100", "channel_id": "700", "content": "and staging?",
                "author": { "id": "300", "username": "sarah" }, "mentions": [],
            } }),
        )
        .await;
        send(&mut socket, json!({ "op": 1 })).await;
        phase.send_replace("acknowledging_final_heartbeat");
        let heartbeat = tokio::time::timeout(
            Duration::from_secs(1),
            acknowledge_heartbeat(&mut socket, 3),
        )
        .await
        .expect("oversized thread routing must not block heartbeats on REST");
        assert_eq!(
            heartbeat,
            json!({ "op": 1, "d": 3 }),
            "the session followed the large payload"
        );
        phase.send_replace("closing_connection");
        socket
            .close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
                code: 4004.into(),
                reason: "".into(),
            }))
            .await
            .unwrap();
        phase.send_replace("closed");
    });
    let package = gateway_with_requested_heartbeats(&s).await;
    let stop = CancellationToken::new();
    let result = tokio::time::timeout(Duration::from_secs(20), async {
        let transport = socket::run(&s, &connection, &package, &stop);
        tokio::pin!(transport);
        tokio::select! {
            result = &mut transport => {
                upstream.await.unwrap();
                result
            }
            result = &mut upstream => {
                result.unwrap();
                transport.await
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("gateway timed out during {}", *current_phase.borrow()));
    assert_eq!(result.unwrap_err().status, 403);
    assert!(
        !gateway
            .active_threads_requested
            .load(std::sync::atomic::Ordering::SeqCst),
        "the gateway must retain threads without fetching them over REST"
    );
    let events = common::plugin_events(&s.store).await.unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["payload"]["threadId"], "700");
    server.abort();
}

#[tokio::test]
async fn same_credential_reserves_the_last_session_start_across_instances() {
    use cairn_installation::plugins::capabilities::{self, Context};
    let (_root, s, agent) = service().await;
    let first: Connection = serde_json::from_value(
        save(&s, &agent, json!({ "guildId": "100", "channelId": "200" }))
            .await
            .unwrap(),
    )
    .unwrap();
    let second: Connection = serde_json::from_value(
        save(&s, &agent, json!({ "guildId": "100", "channelId": "200" }))
            .await
            .unwrap(),
    )
    .unwrap();
    let package = registry::active(&s, "discord").await.unwrap();
    let (link, mut commands) = socket::Link::channel();
    let context = |connection| Context {
        management: None,
        connection,
        manifest: package.manifest.clone(),
        package_digest: None,
        event: json!({ "name": "socket" }),
        link: Some(link.clone()),
        draft: None,
    };
    let (first, second) = (context(first), context(second));
    let send = json!({ "text": "{\"token\":\"{{secret}}\"}", "auth": true, "pace": 5000,
        "budget": { "remaining": 1, "resetAfter": 60000 } });
    let (a, b) = tokio::join!(
        capabilities::checked(&s, &first, "socket.send", send.clone()),
        capabilities::checked(&s, &second, "socket.send", send.clone()),
    );
    let results = [a.unwrap(), b.unwrap()];
    assert_eq!(
        results
            .iter()
            .filter(|value| value["queued"] == true)
            .count(),
        1
    );
    let refused = results
        .iter()
        .find(|value| value["queued"] == false)
        .unwrap();
    assert!(refused["retryAfter"].as_u64().unwrap() > 59000);
    drop(commands.try_recv().unwrap());
    assert!(commands.try_recv().is_err());
    // Closing before the write releases the reservation without consuming a start.
    let result = capabilities::checked(&s, &second, "socket.send", send)
        .await
        .unwrap();
    assert_eq!(result["queued"], true);
}

#[tokio::test]
async fn waiting_for_identify_keeps_heartbeats_and_the_worker_alive() {
    let (_root, s, agent) = service().await;
    let mut connections = Vec::new();
    for _ in 0..2 {
        connections.push(
            serde_json::from_value::<Connection>(
                save(&s, &agent, json!({ "guildId": "100", "channelId": "200" }))
                    .await
                    .unwrap(),
            )
            .unwrap(),
        );
    }
    let (origin, server, _) = rest_with_gateway().await;
    s.plugins.route_http_to(Some(origin));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    s.plugins
        .route_sockets_to(Some(format!("ws://{}", listener.local_addr().unwrap())));
    let (events, mut received) = tokio::sync::mpsc::unbounded_channel();
    let upstream = tokio::spawn(async move {
        let mut clients = tokio::task::JoinSet::new();
        for id in 0..2 {
            let (stream, _) = listener.accept().await.unwrap();
            let events = events.clone();
            clients.spawn(async move {
                let mut socket = accept_async(stream).await.unwrap();
                send(&mut socket, json!({ "op": 10, "d": { "heartbeat_interval": 300 } })).await;
                while let Some(Ok(Message::Text(text))) = socket.next().await {
                    let payload: Value = serde_json::from_str(&text).unwrap();
                    let op = payload["op"].as_u64().unwrap();
                    events.send((id, op, tokio::time::Instant::now())).unwrap();
                    if op == 1 {
                        send(&mut socket, json!({ "op": 11 })).await;
                    } else if op == 2 {
                        send(&mut socket, json!({ "op": 0, "s": 1, "t": "READY", "d": {
                            "session_id": format!("session_{id}"), "user": { "id": "400", "username": "Cairn", "bot": true },
                            "resume_gateway_url": "wss://gateway-test.discord.gg",
                        } })).await;
                    }
                }
            });
        }
        while let Some(result) = clients.join_next().await {
            result.unwrap();
        }
    });
    let package = registry::active(&s, "discord").await.unwrap();
    let stop = CancellationToken::new();
    let mut workers = tokio::task::JoinSet::new();
    for connection in connections {
        let (s, package, stop) = (s.clone(), package.clone(), stop.clone());
        workers.spawn(async move { socket::run(&s, &connection, &package, &stop).await });
    }
    let evidence = tokio::time::timeout(Duration::from_secs(15), async {
        let mut identifies = Vec::new();
        let mut beats = [0; 2];
        while identifies.len() < 2 {
            let (id, op, at) = received.recv().await.unwrap();
            if op == 1 {
                beats[id] += 1;
            }
            if op == 2 {
                identifies.push((id, at));
            }
        }
        assert_ne!(identifies[0].0, identifies[1].0);
        assert!(identifies[1].1.duration_since(identifies[0].1) >= Duration::from_millis(4900));
        assert!(
            beats[identifies[1].0] >= 5,
            "the queued instance still heartbeats"
        );
    })
    .await;
    stop.cancel();
    while let Some(result) = workers.join_next().await {
        result.unwrap().unwrap();
    }
    upstream.await.unwrap();
    server.abort();
    evidence.unwrap();
}

#[tokio::test]
async fn expired_session_budget_is_refetched_before_identifying() {
    let (_root, s, agent) = service().await;
    let connection: Connection = serde_json::from_value(
        save(&s, &agent, json!({ "guildId": "100", "channelId": "200" }))
            .await
            .unwrap(),
    )
    .unwrap();
    let (origin, server, gateway) = rest_with_gateway().await;
    gateway.remaining(1, 100);
    s.plugins.route_http_to(Some(origin));
    let package = registry::active(&s, "discord").await.unwrap();
    let mut session = s
        .plugins
        .host
        .start(
            &PathBuf::from(env!("CARGO_BIN_EXE_cairn")),
            &package.manifest,
            &package.source,
        )
        .await
        .unwrap();
    let (link, mut commands) = socket::Link::channel();
    handle(
        &s,
        &connection,
        &mut session,
        &link,
        &mut commands,
        json!({ "type": "start", "settings": connection.settings }),
    )
    .await;
    handle(
        &s,
        &connection,
        &mut session,
        &link,
        &mut commands,
        json!({ "type": "tick", "name": "connect" }),
    )
    .await;
    // Dialing or Hello arrives after the observation's old reset boundary.
    tokio::time::sleep(Duration::from_millis(150)).await;
    gateway.remaining(999, 60000);
    let hello = frame(&json!({ "op": 10, "d": { "heartbeat_interval": 41250 } }));
    let issued = handle(
        &s,
        &connection,
        &mut session,
        &link,
        &mut commands,
        hello.clone(),
    )
    .await;
    assert!(
        sent(&issued).is_empty(),
        "the expired observation must never reserve a send"
    );
    assert_eq!(closes(&issued), [4000]);
    assert_eq!(timer(&issued, "connect"), Some((Duration::ZERO, None)));
    handle(
        &s,
        &connection,
        &mut session,
        &link,
        &mut commands,
        json!({ "type": "tick", "name": "connect" }),
    )
    .await;
    let issued = handle(&s, &connection, &mut session, &link, &mut commands, hello).await;
    assert_eq!(sent(&issued)[0]["op"], 2);
    assert_eq!(gateway.calls(), 2);
    session.stop().await;
    server.abort();
}

#[tokio::test]
async fn every_named_socket_send_delivers_its_completion() {
    let (_root, s, agent) = service().await;
    let connection: Connection = serde_json::from_value(
        save(&s, &agent, json!({ "guildId": "100", "channelId": "200" }))
            .await
            .unwrap(),
    )
    .unwrap();
    let mut package = registry::active(&s, "discord").await.unwrap();
    package.source.main = r#"
        return { socket = function(event)
            if event.type == "start" then
                cairn.socket.connect({ url = "wss://gateway.discord.gg" })
            elseif event.type == "open" then
                cairn.socket.send("one", { name = "first" })
                cairn.socket.send("two", { name = "second" })
            elseif event.type == "sent" then
                cairn.socket.send("done:" .. event.name)
            end
        end }
    "#
    .into();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    s.plugins
        .route_sockets_to(Some(format!("ws://{}", listener.local_addr().unwrap())));
    let upstream = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        let mut texts = Vec::new();
        for _ in 0..4 {
            let Message::Text(text) = socket.next().await.unwrap().unwrap() else {
                panic!("text")
            };
            texts.push(text.to_string());
        }
        assert_eq!(texts, ["one", "two", "done:first", "done:second"]);
    });
    let stop = CancellationToken::new();
    let worker = {
        let (s, stop) = (s.clone(), stop.clone());
        tokio::spawn(async move { socket::run(&s, &connection, &package, &stop).await })
    };
    let result = tokio::time::timeout(Duration::from_secs(5), upstream).await;
    stop.cancel();
    worker.await.unwrap().unwrap();
    result.unwrap().unwrap();
}

#[tokio::test]
async fn continuous_named_send_completions_do_not_starve_reads_or_cancellation() {
    let (_root, s, agent) = service().await;
    let connection: Connection = serde_json::from_value(
        save(&s, &agent, json!({ "guildId": "100", "channelId": "200" }))
            .await
            .unwrap(),
    )
    .unwrap();
    let mut package = registry::active(&s, "discord").await.unwrap();
    package.source.main = r#"
        return { socket = function(event)
            if event.type == "start" then
                cairn.socket.connect({ url = "wss://gateway.discord.gg" })
            elseif event.type == "open" or event.type == "sent" then
                cairn.socket.send("next", { name = "next" })
            elseif event.type == "message" and event.text == "probe" then
                cairn.socket.send("ack")
            end
        end }
    "#
    .into();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    s.plugins
        .route_sockets_to(Some(format!("ws://{}", listener.local_addr().unwrap())));
    let (started, active) = tokio::sync::oneshot::channel();
    let upstream = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        assert!(matches!(socket.next().await, Some(Ok(Message::Text(_)))));
        socket.send(Message::Text("probe".into())).await.unwrap();
        let mut started = Some(started);
        while let Some(Ok(Message::Text(text))) = socket.next().await {
            if text == "ack"
                && let Some(started) = started.take()
            {
                started.send(()).unwrap();
            }
        }
    });
    let stop = CancellationToken::new();
    let mut worker = {
        let (s, stop) = (s.clone(), stop.clone());
        tokio::spawn(async move { socket::run(&s, &connection, &package, &stop).await })
    };
    let probe = tokio::time::timeout(Duration::from_secs(5), active).await;
    stop.cancel();
    let result = tokio::time::timeout(Duration::from_secs(3), &mut worker).await;
    if result.is_err() {
        worker.abort();
    }
    upstream.abort();
    probe
        .expect("socket reads must proceed while completions keep queuing")
        .unwrap();
    result
        .expect("cancellation must be checked between completion events")
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn agent_edits_preview_and_reapprove_the_bot_answering_as_the_agent() {
    let (_root, s, agent) = service().await;
    let saved = save(&s, &agent, json!({ "guildId": "100", "channelId": "200" }))
        .await
        .unwrap();
    let connection = text(&saved, "id").to_owned();
    let id = text(&agent, "id").to_owned();
    let effect = |preview: &Value| preview["delegations"][0].clone();

    // Instructions are not part of the approved access.
    let mut described = agent.clone();
    described["instructions"] = "Be brief.".into();
    let preview = s.agent_preview_fixture(described, &id).await.unwrap();
    assert_eq!(effect(&preview)["id"], connection);
    assert_eq!(effect(&preview)["suspended"], false);

    // A stricter sandbox changes the access the owner approved for Discord people.
    let mut stricter = agent.clone();
    stricter["access"]["sandbox"] = "read-only".into();
    let preview = s
        .agent_preview_fixture(stricter.clone(), &id)
        .await
        .unwrap();
    assert_eq!(effect(&preview)["suspended"], true);
    assert_eq!(effect(&preview)["blocked"], Value::Null);
    assert_eq!(effect(&preview)["alreadySuspended"], false);

    stricter["reapproveDelegations"] = json!([connection]);
    let updated = s.agent_fixture(stricter, Some(&id)).await.unwrap();
    let stored: Connection = serde_json::from_value(
        s.store
            .instance_fixture(&connection)
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        serde_json::to_value(stored.granted_access).unwrap(),
        cairn_installation::service::policy(&updated)
    );
    assert_ne!(stored.revision, text(&saved, "revision"));

    // The owner may approve installation access for Discord people too.
    let mut installation = updated.clone();
    installation["access"]["installation"] = true.into();
    let preview = s
        .agent_preview_fixture(installation.clone(), &id)
        .await
        .unwrap();
    assert_eq!(effect(&preview)["suspended"], true);
    assert_eq!(effect(&preview)["blocked"], Value::Null);
    installation["reapproveDelegations"] = json!([connection]);
    let updated = s.agent_fixture(installation, Some(&id)).await.unwrap();

    // Without reapproval the save succeeds and the bot waits for the owner.
    let mut wider = updated.clone();
    wider["access"]["sandbox"] = "yolo".into();
    let widened = s.agent_fixture(wider, Some(&id)).await.unwrap();
    let stored = s
        .store
        .instance_fixture(&connection)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(
        stored["grantedAccess"],
        cairn_installation::service::policy(&widened)
    );
    // A later unrelated edit reports that the bot was already suspended.
    let mut renamed = widened.clone();
    renamed["description"] = "Renamed".into();
    let preview = s.agent_preview_fixture(renamed.clone(), &id).await.unwrap();
    assert_eq!(effect(&preview)["suspended"], true);
    assert_eq!(effect(&preview)["alreadySuspended"], true);

    // A bot bound to a previous installation owner cannot be reapproved from the agent.
    let mut previous = stored.clone();
    previous["ownerAccessId"] = "previous-owner".into();
    s.store.put_instance_fixture(previous).await.unwrap();
    let mut restored = renamed.clone();
    restored["access"] = updated["access"].clone();
    let preview = s.agent_preview_fixture(restored, &id).await.unwrap();
    assert_eq!(effect(&preview)["suspended"], false);
    assert!(effect(&preview)["blocked"].is_string());
    assert_eq!(effect(&preview)["alreadySuspended"], true);
}

#[tokio::test]
async fn plugin_grants_keep_a_bot_anyone_can_reach_answering() {
    let (_root, s, agent) = service().await;
    let saved = common::save_plugin(
        &s,
        "discord",
        &json!({
            "name": "#support on Acme",
            "settings": { "guildId": "100", "channelId": "200" },
            "accessMode": "everyone",
            "agentId": agent["id"],
            "projectId": null,
            "enabled": true,
            "token": "synthetic_discord_token",
        }),
        None,
    )
    .await
    .unwrap();
    let account = common::save_plugin(
        &s,
        "onepassword",
        &json!({ "name": "Production", "enabled": true, "secrets": { "token": "ops_fixture" } }),
        None,
    )
    .await
    .unwrap();
    let id = text(&agent, "id").to_owned();

    // The approved policy is unchanged: the owner chose who may reach this agent.
    let mut secret = agent.clone();
    secret["plugins"] = json!([account["id"]]);
    let preview = s.agent_preview_fixture(secret.clone(), &id).await.unwrap();
    let effect = &preview["delegations"][0];
    assert_eq!(effect["id"], saved["id"]);
    assert_eq!(effect["suspended"], false);
    assert_eq!(effect["blocked"], Value::Null);
    s.agent_fixture(secret, Some(&id)).await.unwrap();
    let stored: Connection = serde_json::from_value(
        s.store
            .instance_fixture(text(&saved, "id"))
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(stored.revision, text(&saved, "revision"));
}

fn dispatch(sequence: u64, name: &str, mut data: Value) -> Value {
    json!({ "op": 0, "s": sequence, "t": name, "d": data.take() })
}

async fn install_discord_hook_fixture(s: &Service) -> registry::Package {
    let mut package = gateway_with_requested_heartbeats(s).await;
    // Hook intake checks the running package against its approved digest. Install
    // the fixture with its adjusted heartbeat timing as a separate plugin.
    package.manifest.id = "discord-hooks-fixture".into();
    let input = serde_json::from_value(json!({
        "manifestFormat": "json",
        "manifest": package.manifest,
        "source": package.source.main,
        "modules": package.source.modules,
    }))
    .unwrap();
    let installed = registry::install(s, &input).await.unwrap();
    registry::approve(
        s,
        &package.manifest.id,
        &installed.version,
        installed.digest.as_deref().unwrap(),
    )
    .await
    .unwrap();
    registry::active(s, &package.manifest.id).await.unwrap()
}

#[tokio::test]
async fn server_activity_becomes_hooks_rules_listen_to() {
    let (_root, s, agent) = service().await;
    let package = install_discord_hook_fixture(&s).await;
    let saved = save_for_plugin(
        &s,
        &package.manifest.id,
        &agent,
        json!({ "guildId": "100", "channelId": "200", "memberEvents": true }),
    )
    .await
    .unwrap();
    let connection: Connection = serde_json::from_value(saved).unwrap();
    for hook in [
        "message",
        "message-edited",
        "message-deleted",
        "reaction-added",
        "thread-created",
        "channel-created",
        "member-joined",
        "member-left",
        "button-pressed",
        "thread-deleted",
        "channel-deleted",
    ] {
        common::listen(&s.store, &connection.id, hook).await;
    }
    let (origin, server, gateway) = rest_with_gateway().await;
    s.plugins.route_http_to(Some(origin));
    // Resources name the server, its channels and threads, checked against Discord.
    let resolve = |resource_type: &str, id: &str| {
        let input = serde_json::from_value(json!({
            "pluginId": connection.plugin_id,
            "instanceId": connection.id,
            "resourceType": resource_type,
            "id": id,
        }))
        .unwrap();
        let s = s.clone();
        async move {
            cairn_installation::plugins::resources::resolve(&s, input, None)
                .await
                .map(|resolved| serde_json::to_value(resolved).unwrap())
        }
    };
    let thread = resolve("thread", "700").await.unwrap();
    assert_eq!(thread["resource"]["name"], "Question");
    assert_eq!(thread["ancestors"][0]["name"], "#support");
    assert_eq!(thread["ancestors"][1]["id"], "100");
    assert!(
        resolve("channel", "700").await.is_err(),
        "a thread is not a channel"
    );
    assert!(
        resolve("channel", "900").await.is_err(),
        "another server's channel"
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    s.plugins
        .route_sockets_to(Some(format!("ws://{}", listener.local_addr().unwrap())));
    // Discord writes edit times as UTC with microseconds.
    let edited_at = chrono::Utc::now()
        .format("%Y-%m-%dT%H:%M:%S%.6f+00:00")
        .to_string();
    let sent_edit = edited_at.clone();
    let upstream = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut socket = accept_async(stream).await.unwrap();
        send(
            &mut socket,
            json!({
                "op": 10,
                "d": { "heartbeat_interval": REQUESTED_HEARTBEAT_INTERVAL_MS },
            }),
        )
        .await;
        let identify = receive_op(&mut socket, 2).await;
        // Members joining and leaving add Server Members, a privileged intent.
        assert_eq!(identify["d"]["intents"], 1 + 2 + 512 + 1024);
        let author = json!({ "id": "301", "username": "ada", "global_name": "Ada" });
        let dispatches = [
            dispatch(
                1,
                "READY",
                json!({
                    "session_id": "hooks_session",
                    "user": { "id": "400", "username": "Cairn", "bot": true },
                }),
            ),
            dispatch(
                2,
                "GUILD_CREATE",
                json!({ "id": "100", "threads": [
                { "id": "700", "parent_id": "200", "thread_metadata": { "archived": false } },
            ] }),
            ),
            // A message in a thread names the thread and its channel.
            dispatch(
                3,
                "MESSAGE_CREATE",
                json!({
                    "id": "510", "guild_id": "100", "channel_id": "700", "content": "",
                    "author": author, "mentions": [], "timestamp": "2026-11-28T10:00:00Z",
                    "message_reference": { "message_id": "509" },
                    "attachments": [{ "filename": "log.txt", "url": "https://cdn.discordapp.com/log.txt", "size": 12 }],
                }),
            ),
            // The bot's own messages and other servers are not hooks.
            dispatch(
                4,
                "MESSAGE_CREATE",
                json!({
                    "id": "511", "guild_id": "100", "channel_id": "200", "content": "Done",
                    "author": { "id": "400", "username": "Cairn", "bot": true }, "mentions": [],
                }),
            ),
            dispatch(
                5,
                "MESSAGE_CREATE",
                json!({
                    "id": "512", "guild_id": "999", "channel_id": "900", "content": "",
                    "author": author, "mentions": [],
                }),
            ),
            dispatch(
                6,
                "MESSAGE_REACTION_ADD",
                json!({
                    "user_id": "301", "guild_id": "100", "channel_id": "200", "message_id": "510",
                    "emoji": { "name": "👍", "id": null }, "member": { "user": author },
                }),
            ),
            // A replayed dispatch keeps its session and sequence.
            dispatch(
                6,
                "MESSAGE_REACTION_ADD",
                json!({
                    "user_id": "301", "guild_id": "100", "channel_id": "200", "message_id": "510",
                    "emoji": { "name": "👍", "id": null },
                }),
            ),
            dispatch(
                7,
                "MESSAGE_REACTION_ADD",
                json!({
                    "user_id": "301", "guild_id": "100", "channel_id": "200", "message_id": "510",
                    "emoji": { "name": "party", "id": "800" },
                }),
            ),
            // Link previews update messages without an edit.
            dispatch(
                8,
                "MESSAGE_UPDATE",
                json!({ "id": "510", "guild_id": "100", "channel_id": "700" }),
            ),
            dispatch(
                9,
                "MESSAGE_UPDATE",
                json!({
                    "id": "510", "guild_id": "100", "channel_id": "700", "content": "Edited",
                    "author": author, "edited_timestamp": sent_edit,
                }),
            ),
            dispatch(
                10,
                "MESSAGE_DELETE",
                json!({ "id": "510", "guild_id": "100", "channel_id": "700" }),
            ),
            dispatch(
                11,
                "THREAD_CREATE",
                json!({
                    "id": "701", "guild_id": "100", "parent_id": "200", "name": "New question",
                    "owner_id": "301", "newly_created": true, "type": 11,
                }),
            ),
            dispatch(
                12,
                "CHANNEL_CREATE",
                json!({ "id": "205", "guild_id": "100", "name": "launch", "type": 0 }),
            ),
            dispatch(
                13,
                "GUILD_MEMBER_ADD",
                json!({
                    "guild_id": "100", "user": { "id": "302", "username": "grace" },
                    "joined_at": "2026-11-28T10:02:00Z",
                }),
            ),
            dispatch(
                14,
                "GUILD_MEMBER_REMOVE",
                json!({ "guild_id": "100", "user": { "id": "302", "username": "grace" } }),
            ),
            // A press on the bot's message outside its channel is acknowledged and
            // becomes a hook; only the configured channel's press is also admitted.
            dispatch(
                15,
                "INTERACTION_CREATE",
                json!({
                    "id": "900", "token": "press-token", "type": 3, "guild_id": "100",
                    "channel_id": "206", "member": { "user": author },
                    "message": { "id": "520", "author": { "id": "400", "bot": true } },
                    "data": { "custom_id": "approve" },
                }),
            ),
            dispatch(
                16,
                "INTERACTION_CREATE",
                json!({
                    "id": "901", "token": "press-token", "type": 3, "guild_id": "100",
                    "channel_id": "200", "member": { "user": { "id": "300", "username": "sarah" } },
                    "message": { "id": "521", "author": { "id": "400", "bot": true } },
                    "data": { "custom_id": "stop" },
                }),
            ),
            // Another application's message is not the bot's to acknowledge.
            dispatch(
                17,
                "INTERACTION_CREATE",
                json!({
                    "id": "902", "token": "press-token", "type": 3, "guild_id": "100",
                    "channel_id": "200", "member": { "user": author },
                    "message": { "id": "522", "author": { "id": "499", "bot": true } },
                    "data": { "custom_id": "other" },
                }),
            ),
            dispatch(
                18,
                "THREAD_DELETE",
                json!({ "id": "701", "guild_id": "100", "parent_id": "200", "type": 11 }),
            ),
            dispatch(
                19,
                "CHANNEL_DELETE",
                json!({ "id": "205", "guild_id": "100", "name": "launch", "type": 0 }),
            ),
            // Nobody listens to removed reactions: nothing is recorded.
            dispatch(
                20,
                "MESSAGE_REACTION_REMOVE",
                json!({
                    "user_id": "301", "guild_id": "100", "channel_id": "200", "message_id": "510",
                    "emoji": { "name": "👍", "id": null },
                }),
            ),
            dispatch(
                21,
                "MESSAGE_DELETE_BULK",
                json!({ "ids": ["511", "512"], "guild_id": "100", "channel_id": "700" }),
            ),
            // Pinning a message edited long ago updates it with its old edit time: no edit.
            dispatch(
                22,
                "MESSAGE_UPDATE",
                json!({
                    "id": "509", "guild_id": "100", "channel_id": "200", "content": "Old",
                    "author": author, "edited_timestamp": "2020-01-01T00:00:00.000000+00:00",
                    "pinned": true,
                }),
            ),
        ];
        for payload in dispatches {
            send(&mut socket, payload).await;
        }
        // The heartbeat echoes sequence 22 once the dispatches are handled.
        send(&mut socket, json!({ "op": 1, "d": null })).await;
        acknowledge_heartbeat(&mut socket, 22).await;
        socket
            .close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
                code: 4004.into(),
                reason: "Authentication failed.".into(),
            }))
            .await
            .unwrap();
    });
    let stop = CancellationToken::new();
    let result = tokio::time::timeout(
        Duration::from_secs(15),
        socket::run(&s, &connection, &package, &stop),
    )
    .await
    .unwrap();
    upstream.await.unwrap();
    assert_eq!(result.unwrap_err().status, 403);

    let queued = common::queued_hooks(&s.store, &connection.id).await;
    let hook = |id: &str| {
        queued
            .iter()
            .find(|event| event["id"] == id)
            .unwrap_or_else(|| panic!("{id} in {queued:?}"))
            .clone()
    };
    assert_eq!(queued.len(), 15, "{queued:?}");
    assert!(
        queued
            .iter()
            .all(|event| event["name"] != "reaction-removed")
    );
    let message = hook("message:510");
    assert_eq!(message["payload"]["channelId"], "200");
    assert_eq!(message["payload"]["threadId"], "700");
    assert_eq!(message["payload"]["authorName"], "Ada");
    assert_eq!(message["payload"]["authorBot"], false);
    assert_eq!(message["payload"]["mentionsBot"], false);
    assert_eq!(message["payload"]["replyToId"], "509");
    assert_eq!(message["payload"]["attachments"][0]["name"], "log.txt");
    assert_eq!(
        message["payload"]["url"],
        "https://discord.com/channels/100/700/510"
    );
    let reaction = hook("reaction:hooks_session:6");
    assert_eq!(reaction["name"], "reaction-added");
    assert_eq!(reaction["payload"]["emoji"], "👍");
    assert_eq!(reaction["payload"]["userName"], "Ada");
    assert_eq!(
        hook("reaction:hooks_session:7")["payload"]["emoji"],
        "party:800"
    );
    let edited = hook(&format!("edit:510:{edited_at}"));
    assert!(
        queued
            .iter()
            .all(|event| !text(event, "id").starts_with("edit:509"))
    );
    assert_eq!(edited["payload"]["text"], "Edited");
    assert_eq!(edited["payload"]["threadId"], "700");
    assert_eq!(hook("delete:510")["name"], "message-deleted");
    // A purge deletes each message, in its thread.
    for id in ["delete:511", "delete:512"] {
        assert_eq!(hook(id)["payload"]["threadId"], "700");
    }
    let thread = hook("thread:701");
    assert_eq!(thread["payload"]["channelId"], "200");
    assert_eq!(thread["payload"]["ownerId"], "301");
    assert_eq!(hook("channel:205")["payload"]["kind"], "text");
    let joined = hook("member:hooks_session:13");
    assert_eq!(joined["name"], "member-joined");
    assert_eq!(joined["payload"]["userName"], "grace");
    assert_eq!(hook("member:hooks_session:14")["name"], "member-left");
    let pressed = hook("button:900");
    assert_eq!(pressed["payload"]["customId"], "approve");
    assert_eq!(pressed["payload"]["channelId"], "206");
    assert_eq!(pressed["payload"]["userName"], "Ada");
    assert_eq!(hook("button:901")["payload"]["customId"], "stop");
    assert!(queued.iter().all(|event| event["id"] != "button:902"));
    let deleted = hook("threadDeleted:701");
    assert_eq!(deleted["payload"]["channelId"], "200");
    assert_eq!(hook("channelDeleted:205")["payload"]["name"], "launch");
    // Every press on the bot's messages is acknowledged in time; others are left alone.
    assert_eq!(*gateway.acknowledged.lock().unwrap(), ["900", "901"]);
    // Only the configured channel's press reaches the conversational bot.
    let admitted = common::plugin_events(&s.store).await.unwrap();
    assert!(
        admitted
            .iter()
            .any(|event| event["payload"]["customId"] == "stop")
    );
    assert!(
        admitted
            .iter()
            .all(|event| event["payload"]["customId"] != "approve")
    );

    server.abort();
}
