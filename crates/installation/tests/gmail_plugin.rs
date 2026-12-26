//! Gmail and Google OAuth are simulated locally; tests never use personal mail.
use common::AgentFixture;
use common::ChatRunFixture;

use crate::common;

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use cairn_installation::{
    config::{MAIN_AGENT_ID, now},
    plugins::{
        connections::{self, Connection},
        oauth, registry,
        scope::{self, Scope},
    },
    service::Service,
    validation::text,
};
use cairn_plugin_host::Host;
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use tempfile::TempDir;

#[derive(Default)]
struct Google {
    calls: Mutex<Vec<Value>>,
    no_refresh: Mutex<bool>,
    send_error: Mutex<bool>,
    broken_send: Mutex<bool>,
    pause_refresh: Mutex<Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>>,
    broken_watch: std::sync::atomic::AtomicBool,
    broken_profile: std::sync::atomic::AtomicBool,
    /// What users.history.list answers; null answers 404, as for an expired position.
    history: Mutex<Value>,
}

async fn answer(google: Arc<Google>, request: Request<Body>) -> Response {
    let path = request.uri().path().to_owned();
    let query = request.uri().query().unwrap_or("").to_owned();
    let method = request.method().to_string();
    let authorization = request
        .headers()
        .get("authorization")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    let bytes = to_bytes(request.into_body(), 60 * 1024 * 1024)
        .await
        .unwrap();
    let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    google.calls.lock().unwrap().push(json!({ "path": path, "query": query, "method": method, "authorization": authorization, "body": body }));
    if path == "/token" {
        let fields: HashMap<String, String> = serde_urlencoded::from_bytes(&bytes).unwrap();
        let refresh = fields.get("refresh_token");
        let pause = google.pause_refresh.lock().unwrap().clone();
        if refresh.is_some()
            && let Some((started, resume)) = pause
        {
            started.notify_one();
            resume.notified().await;
        }
        let account = refresh
            .map(|s| s.trim_start_matches("refresh-"))
            .or_else(|| fields.get("code").map(String::as_str))
            .unwrap();
        let mut result = json!({ "access_token": format!("access-{account}"), "token_type": "Bearer", "expires_in": 3600 });
        if refresh.is_none() {
            assert!(fields.get("code_verifier").is_some_and(|v| v.len() >= 43));
            assert!(fields.contains_key("redirect_uri"));
            if !*google.no_refresh.lock().unwrap() {
                result["refresh_token"] = json!(format!("refresh-{account}"));
            }
        }
        return axum::Json(result).into_response();
    }
    if path == "/revoke" {
        return StatusCode::OK.into_response();
    }
    let account = authorization
        .strip_prefix("Bearer access-")
        .unwrap_or("invalid");
    if path.ends_with("/profile") {
        if google
            .broken_profile
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return StatusCode::SERVICE_UNAVAILABLE.into_response();
        }
        return axum::Json(json!({
            "emailAddress": format!("{account}@example.test"),
            "historyId": "18446744073709551610",
            "messagesTotal": 8,
            "threadsTotal": 3,
        }))
        .into_response();
    }
    if path.ends_with("/watch") {
        if google
            .broken_watch
            .load(std::sync::atomic::Ordering::SeqCst)
        {
            return StatusCode::FORBIDDEN.into_response();
        }
        return axum::Json(json!({"historyId":"18446744073709551610","expiration":(now() + 6 * 86_400_000).to_string()})).into_response();
    }
    if path.ends_with("/history") {
        let history = google.history.lock().unwrap().clone();
        if history.is_null() {
            return (
                StatusCode::NOT_FOUND,
                axum::Json(json!({ "error": { "status": "NOT_FOUND" } })),
            )
                .into_response();
        }
        // As Gmail does, only records after the position asked from.
        let mut history = history;
        let start = serde_urlencoded::from_str::<HashMap<String, String>>(&query)
            .unwrap_or_default()
            .get("startHistoryId")
            .and_then(|id| id.parse::<u128>().ok())
            .unwrap_or(0);
        if let Some(records) = history["history"].as_array_mut() {
            records.retain(|record| {
                text(record, "id")
                    .parse::<u128>()
                    .is_ok_and(|id| id > start)
            });
        }
        return axum::Json(history).into_response();
    }
    if path.ends_with("/labels") {
        return axum::Json(json!({ "labels": [
            { "id": "STARRED", "name": "STARRED" }, { "id": "Label_1", "name": "Clients" },
        ] }))
        .into_response();
    }
    if path.ends_with("/messages/m-in") {
        return axum::Json(
            json!({ "id": "m-in", "threadId": "t1", "snippet": "Hello Ada",
            "labelIds": ["INBOX", "UNREAD", "IMPORTANT"], "payload": { "headers": [
                { "name": "From", "value": "\"Ada Lovelace\" <Ada@Example.test>" },
                { "name": "To", "value": "alice@example.test" },
                { "name": "Subject", "value": "Invoice" },
                { "name": "Date", "value": "Sat, 28 Nov 2026 10:00:00 +0000" },
            ] } }),
        )
        .into_response();
    }
    if path.ends_with("/attachments/large") {
        return axum::Json(json!({ "data": URL_SAFE_NO_PAD.encode(vec![0xa5; 3 * 1024 * 1024]), "size": 3 * 1024 * 1024 })).into_response();
    }
    if path.ends_with("/messages/long-parent") {
        let references = (1..=101)
            .map(|n| format!("<ref{n}@example.test>"))
            .collect::<Vec<_>>()
            .join(" ");
        return axum::Json(json!({
            "id": "long-parent",
            "threadId": "thread-long",
            "payload": { "headers": [
                { "name": "Subject", "value": "Long thread" },
                { "name": "Message-ID", "value": "<parent@example.test>" },
                { "name": "References", "value": references },
            ] },
        }))
        .into_response();
    }
    if path.ends_with("/messages/parent") {
        return axum::Json(json!({ "id": "parent", "threadId": "thread-one", "payload": { "headers": [
            { "name": "Subject", "value": "Facture été" }, { "name": "Message-ID", "value": "<parent@example.test>" },
            { "name": "References", "value": "<first@example.test>" },
        ] }, "raw": URL_SAFE_NO_PAD.encode(b"From: alice@example.test\r\nSubject: Facture\r\n\r\nOriginal") })).into_response();
    }
    if path.ends_with("/messages/send")
        || path.ends_with("/drafts")
        || path.ends_with("/drafts/draft-one")
    {
        if *google.broken_send.lock().unwrap() {
            let broken = futures_util::stream::once(async {
                Err::<axum::body::Bytes, _>(std::io::Error::other("synthetic interrupted send"))
            });
            return Response::new(Body::from_stream(broken));
        }
        if *google.send_error.lock().unwrap() {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                axum::Json(json!({ "error": { "status": "UNAVAILABLE" } })),
            )
                .into_response();
        }
        return axum::Json(
            json!({ "id": "sent-one", "threadId": "thread-one", "labelIds": ["SENT"] }),
        )
        .into_response();
    }
    axum::Json(json!({ "method": method, "path": path, "query": query, "body": body }))
        .into_response()
}

struct Fixture {
    _root: TempDir,
    s: Arc<Service>,
    google: Arc<Google>,
}

async fn fixture() -> Fixture {
    let root = TempDir::new().unwrap();
    common::managed_codex_home(&root.path().join("home"));
    let s = Service::new(cairn_installation::config::Config {
        runner_url: "http://runner:4311".into(),
        ..common::config(root.path())
    })
    .await
    .unwrap();
    common::relay_fixture::claimed(&s).await.unwrap();
    s.plugins
        .use_worker(PathBuf::from(env!("CARGO_BIN_EXE_cairn")));
    let google = Arc::new(Google::default());
    let state = google.clone();
    let app = Router::new().fallback(move |request| answer(state.clone(), request));
    let (origin, _server) = common::serve_locally(app).await;
    s.plugins.route_http_to(Some(origin));
    Fixture {
        _root: root,
        s,
        google,
    }
}

fn settings() -> Value {
    json!({
        "clientId": "fixture-client",
        "allowSend": true,
        "allowDrafts": true,
        "allowModify": true,
        "allowDelete": true,
        "allowSettings": true,
        "allowSharing": true,
        "allowWatch": true,
        "allowAdmin": true,
    })
}

#[tokio::test]
async fn oauth_form_compares_defaulted_scope_settings_without_restoring_cleared_values() {
    let f = fixture().await;
    let settings = json!({ "clientId": "fixture-client", "allowSend": true });
    let started = oauth::start(
        &f.s,
        "gmail",
        &json!({
            "settings": settings, "secrets": { "clientSecret": "fixture-secret" },
        }),
        "cairn-account:fixture-owner",
    )
    .await
    .unwrap();
    oauth::callback(
        &f.s,
        &json!({ "state": started["id"], "code": "alice" }),
        "cairn-account:fixture-owner",
    )
    .await
    .unwrap();

    let completed = common::plugin_form(
        &f.s,
        "gmail",
        &json!({
            "settings": settings, "credentialFlow": started["id"],
            "secrets": { "clientSecret": "fixture-secret" },
        }),
    )
    .await
    .unwrap();
    assert_eq!(completed["values"]["email"], "alice@example.test");
    let changed = common::plugin_form(
        &f.s,
        "gmail",
        &json!({
            "settings": { "clientId": "fixture-client", "allowSend": true, "allowModify": true },
            "credentialFlow": started["id"], "secrets": { "clientSecret": "fixture-secret" },
        }),
    )
    .await;
    assert!(
        changed.is_err(),
        "Changing selected OAuth scopes must still require consent"
    );
}

#[tokio::test]
async fn forwarding_filters_require_sharing_for_inline_and_file_bodies() {
    let f = fixture().await;
    let mut account = connect(&f, "alice").await;
    let forwarding = json!({
        "criteria": { "query": "in:inbox" },
        "action": { "forward": "verified@example.test" },
    });
    let file = tool(
        &f,
        std::slice::from_ref(&account),
        json!({
            "operation": "fileCreate", "accountId": account.id,
            "file": { "name": "filter.json", "mediaType": "application/json",
                "data": forwarding.to_string(), "encoding": "text" },
        }),
    )
    .await
    .unwrap();
    let inline = json!({
        "operation": "request", "accountId": account.id,
        "method": "users.settings.filters.create", "body": forwarding,
    });
    let uploaded = json!({
        "operation": "request", "accountId": account.id,
        "method": "users.settings.filters.create",
        "options": { "bodyFile": { "id": file["id"], "format": "json" } },
    });
    for request in [&inline, &uploaded] {
        assert_eq!(
            tool(&f, std::slice::from_ref(&account), request.clone())
                .await
                .unwrap()["ok"],
            true
        );
    }
    let mut reduced = account.settings.clone();
    reduced["allowSharing"] = json!(false);
    reduced["allowSend"] = json!(false);
    account = serde_json::from_value(
        common::save_plugin(
            &f.s,
            "gmail",
            &json!({
                "name": "alice", "enabled": true, "settings": reduced,
            }),
            Some(&account.id),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    for request in [&inline, &uploaded] {
        let error = tool(&f, std::slice::from_ref(&account), request.clone())
            .await
            .unwrap_err();
        assert!(error.to_string().contains("allowSharing"), "{error}");
    }
    let filter_calls = || {
        f.google
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| {
                call["path"]
                    .as_str()
                    .is_some_and(|path| path.ends_with("/settings/filters"))
            })
            .count()
    };
    assert_eq!(filter_calls(), 2, "Denied forwarding never reaches Google");
    let ordinary = tool(&f, std::slice::from_ref(&account), json!({
        "operation": "request", "accountId": account.id,
        "method": "users.settings.filters.create",
        "body": { "criteria": { "query": "in:inbox" }, "action": { "addLabelIds": ["STARRED"] } },
    })).await.unwrap();
    assert_eq!(ordinary["ok"], true);
    assert_eq!(
        filter_calls(),
        3,
        "Non-forwarding filters still work with settings permission alone"
    );
}

async fn sign_in(f: &Fixture, account: &str, instance: Option<&str>) -> Value {
    let started = oauth::start(&f.s, "gmail", &json!({ "instance": instance, "settings": settings(), "secrets": { "clientSecret": "fixture-secret" } }), "cairn-account:fixture-owner").await.unwrap();
    let url = url::Url::parse(text(&started, "verificationUri")).unwrap();
    let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(params["code_challenge_method"], "S256");
    assert_eq!(params["access_type"], "offline");
    assert_eq!(params["state"], started["id"]);
    assert!(params["state"].starts_with("plugin."));
    assert_eq!(
        url::Url::parse(&params["redirect_uri"]).unwrap().path(),
        "/plugins/oauth/callback"
    );
    assert!(!started.to_string().contains("fixture-secret"));
    oauth::callback(
        &f.s,
        &json!({ "state": started["id"], "code": account }),
        "cairn-account:fixture-owner",
    )
    .await
    .unwrap();
    started
}

async fn connect(f: &Fixture, account: &str) -> Connection {
    connect_with(f, account, settings()).await
}

async fn connect_with(f: &Fixture, account: &str, settings: Value) -> Connection {
    let flow = sign_in(f, account, None).await;
    let saved = common::save_plugin(
        &f.s,
        "gmail",
        &json!({
            "name": account,
            "enabled": true,
            "settings": settings,
            "secrets": { "clientSecret": "fixture-secret" },
            "credentialFlow": flow["id"],
            "agentIds": [MAIN_AGENT_ID],
        }),
        None,
    )
    .await
    .unwrap();
    assert!(!saved.to_string().contains("access-"));
    serde_json::from_value(saved).unwrap()
}

async fn tool(
    f: &Fixture,
    accounts: &[Connection],
    input: Value,
) -> cairn_installation::error::Result<Value> {
    let package = registry::active(&f.s, "gmail").await?;
    let scope = Scope::Agent {
        agent_id: MAIN_AGENT_ID.to_owned(),
        instances: accounts.to_vec(),
    };
    scope::invoke(
        &f.s,
        &package,
        "tool",
        json!({ "input": input, "instances": scope.instances() }),
        &scope,
    )
    .await
}

#[tokio::test]
async fn oauth_accounts_refresh_and_authorization_are_isolated() {
    let f = fixture().await;
    let alice = connect(&f, "alice").await;
    let bob = connect(&f, "bob").await;
    let accounts = vec![alice.clone(), bob.clone()];
    let listed = tool(&f, &accounts, json!({ "operation": "accounts" }))
        .await
        .unwrap();
    assert_eq!(listed["accounts"][0]["email"], "alice@example.test");
    assert_eq!(listed["accounts"][1]["email"], "bob@example.test");
    assert!(
        tool(
            &f,
            &accounts,
            json!({ "operation": "request", "method": "users.getProfile" })
        )
        .await
        .is_err()
    );
    assert!(
        tool(
            &f,
            std::slice::from_ref(&alice),
            json!({ "operation": "request", "accountId": bob.id, "method": "users.getProfile" })
        )
        .await
        .is_err()
    );
    for account in &accounts {
        let profile = tool(&f, &accounts, json!({ "operation": "request", "accountId": account.id, "method": "users.getProfile" })).await.unwrap();
        assert_eq!(profile["data"]["emailAddress"], account.settings["email"]);
        assert_eq!(profile["data"]["historyId"], "18446744073709551610");
    }
    let key = connections::credential_key(&alice.id);
    let mut credential = f.s.vault.get(&key).await.unwrap().unwrap();
    credential["oauth"]["expiresAt"] = json!(now() - 1);
    f.s.vault.set(&key, &credential).await.unwrap();
    let (first, second) = tokio::join!(
        tool(
            &f,
            &accounts,
            json!({ "operation": "request", "accountId": alice.id, "method": "users.getProfile" })
        ),
        tool(
            &f,
            &accounts,
            json!({ "operation": "request", "accountId": alice.id, "method": "users.getProfile" })
        )
    );
    first.unwrap();
    second.unwrap();
    let updated = f.s.vault.get(&key).await.unwrap().unwrap();
    assert_eq!(updated["oauth"]["refreshToken"], "refresh-alice");
    assert!(updated["oauth"]["expiresAt"].as_i64().unwrap() > now());
    let refreshes = f
        .google
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|v| v["path"] == "/token")
        .count();
    assert_eq!(
        refreshes, 3,
        "two initial exchanges, one serialized refresh"
    );
    common::enable_plugin(&f.s, "gmail", &alice.id, &json!({ "enabled": false }))
        .await
        .unwrap();
    assert!(
        tool(
            &f,
            &accounts,
            json!({ "operation": "request", "accountId": alice.id, "method": "users.getProfile" })
        )
        .await
        .is_err()
    );
}

#[tokio::test]
async fn oauth_rejects_wrong_owner_replay_and_missing_offline_access() {
    let f = fixture().await;
    let started = oauth::start(
        &f.s,
        "gmail",
        &json!({ "settings": settings(), "secrets": { "clientSecret": "fixture-secret" } }),
        "owner-one",
    )
    .await
    .unwrap();
    assert!(
        f.s.plugins
            .oauth_flows
            .status("gmail", text(&started, "id"), "owner-two")
            .is_err()
    );
    assert!(
        oauth::callback(
            &f.s,
            &json!({ "state": started["id"], "code": "alice" }),
            "owner-two"
        )
        .await
        .is_err()
    );
    oauth::callback(
        &f.s,
        &json!({ "state": started["id"], "code": "alice" }),
        "owner-one",
    )
    .await
    .unwrap();
    assert!(
        oauth::callback(
            &f.s,
            &json!({ "state": started["id"], "code": "bob" }),
            "owner-one"
        )
        .await
        .is_err()
    );
    *f.google.no_refresh.lock().unwrap() = true;
    let next = oauth::start(
        &f.s,
        "gmail",
        &json!({ "settings": settings(), "secrets": { "clientSecret": "fixture-secret" } }),
        "owner-one",
    )
    .await
    .unwrap();
    let error = oauth::callback(
        &f.s,
        &json!({ "state": next["id"], "code": "bob" }),
        "owner-one",
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("offline"));
    assert_eq!(
        f.s.plugins
            .oauth_flows
            .status("gmail", text(&next, "id"), "owner-one")
            .unwrap()["state"],
        "failed"
    );
}

#[tokio::test]
async fn reply_keeps_the_newest_hundred_references_including_the_parent() {
    let f = fixture().await;
    let account = connect(&f, "alice").await;
    let result = tool(
        &f,
        std::slice::from_ref(&account),
        json!({
            "operation": "reply",
            "accountId": account.id,
            "messageId": "long-parent",
            "requestId": "long-thread-reply",
            "message": { "to": ["bob@example.test"], "text": "Thanks" },
        }),
    )
    .await
    .unwrap();
    assert_eq!(result["ok"], true);

    let calls = f.google.calls.lock().unwrap();
    let send = calls
        .iter()
        .find(|call| text(call, "path").ends_with("/messages/send"))
        .unwrap();
    let raw = URL_SAFE_NO_PAD.decode(text(&send["body"], "raw")).unwrap();
    let raw = String::from_utf8(raw).unwrap();
    let references = raw.split_once("References: ").unwrap().1;
    let ids = references.split_whitespace().take(100).collect::<Vec<_>>();
    assert_eq!(ids[0], "<ref3@example.test>");
    assert_eq!(ids[98], "<ref101@example.test>");
    assert_eq!(ids[99], "<parent@example.test>");
}

#[tokio::test]
async fn mime_reply_draft_large_attachments_and_send_receipts() {
    let f = fixture().await;
    let account = connect(&f, "alice").await;
    let accounts = [account.clone()];
    let file = tool(&f, &accounts, json!({
        "operation": "fileCreate",
        "accountId": account.id,
        "file": { "name": "été.pdf", "mediaType": "application/pdf", "data": "JVBERi1maXh0dXJl", "encoding": "base64" },
    })).await.unwrap();
    let request = json!({
        "operation": "reply",
        "accountId": account.id,
        "messageId": "parent",
        "requestId": "invoice-followup-one",
        "message": { "to": [{ "email": "restaurant@example.test", "name": "Café été" }], "text": "Bonjour, voici la facture.", "html": "<p>Bonjour, voici la facture.</p>", "attachments": [{ "id": file["id"], "name": "été.pdf", "mediaType": "application/pdf" }] },
    });
    let first = tool(&f, &accounts, request.clone()).await.unwrap();
    assert_eq!(first["data"]["id"], "sent-one");
    let replay = tool(&f, &accounts, request.clone()).await.unwrap();
    assert_eq!(replay, first);
    let sends = f
        .google
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|v| {
            v["path"]
                .as_str()
                .is_some_and(|p| p.ends_with("/messages/send"))
        })
        .cloned()
        .collect::<Vec<_>>();
    assert_eq!(sends.len(), 1);
    assert_eq!(sends[0]["body"]["threadId"], "thread-one");
    let raw = URL_SAFE_NO_PAD
        .decode(text(&sends[0]["body"], "raw"))
        .unwrap();
    let raw = String::from_utf8(raw).unwrap();
    assert!(raw.contains("In-Reply-To: <parent@example.test>"), "{raw}");
    assert!(
        raw.contains("References: <first@example.test> <parent@example.test>"),
        "{raw}"
    );
    assert!(
        raw.contains("multipart/alternative") && raw.contains("application/pdf"),
        "{raw}"
    );
    assert!(!raw.contains("fixture-secret") && !raw.contains("access-alice"));
    tool(
        &f,
        &accounts,
        json!({
            "operation": "fileAppend",
            "accountId": account.id,
            "file": { "id": file["id"], "offset": file["size"], "data": "changed" },
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        tool(&f, &accounts, request.clone()).await.unwrap()["ok"],
        false,
        "changed attachment bytes cannot replay a confirmed intent"
    );
    let mut different = request;
    different["message"]["text"] = json!("Different");
    assert_eq!(tool(&f, &accounts, different).await.unwrap()["ok"], false);
    let draft = tool(&f, &accounts, json!({
        "operation": "draft",
        "accountId": account.id,
        "message": { "to": ["restaurant@example.test"], "subject": "Brouillon", "text": "Bonjour" },
    })).await.unwrap();
    assert!(draft["ok"].as_bool().unwrap());
    let call = f
        .google
        .calls
        .lock()
        .unwrap()
        .iter()
        .find(|v| v["path"].as_str().is_some_and(|p| p.ends_with("/drafts")))
        .unwrap()
        .clone();
    assert!(call["body"]["message"]["raw"].as_str().is_some());
    let downloaded = tool(
        &f,
        &accounts,
        json!({
            "operation": "attachment",
            "accountId": account.id,
            "messageId": "parent",
            "attachmentId": "large",
            "name": "large.pdf",
        }),
    )
    .await
    .unwrap();
    assert_eq!(downloaded["file"]["size"], 3 * 1024 * 1024);
    let read = tool(
        &f,
        &accounts,
        json!({
            "operation": "fileRead",
            "accountId": account.id,
            "file": { "id": downloaded["file"]["id"], "offset": 2_000_000, "limit": 100 },
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        URL_SAFE_NO_PAD.decode(text(&read, "data")).unwrap(),
        vec![0xa5; 100]
    );
    let bob = connect(&f, "bob").await;
    assert!(tool(&f, std::slice::from_ref(&bob), json!({ "operation": "fileRead", "accountId": bob.id, "file": { "id": downloaded["file"]["id"] } })).await.is_err());
    assert!(tool(&f, &accounts, json!({
        "operation": "send",
        "accountId": account.id,
        "requestId": "injection",
        "message": { "to": ["victim@example.test\r\nBcc: other@example.test"], "text": "bad" },
    })).await.is_err());
}

#[tokio::test]
async fn every_discovered_gmail_method_is_callable_without_cross_account_paths() {
    let package = registry::builtin("gmail").unwrap();
    let source = include_str!("../../../plugins/gmail/catalog.luau");
    let catalog: Value = serde_json::from_str(
        source
            .split_once("[====[")
            .unwrap()
            .1
            .split_once("]====]")
            .unwrap()
            .0,
    )
    .unwrap();
    assert_eq!(catalog["methods"].as_object().unwrap().len(), 79);
    let mut settings = settings();
    settings["email"] = json!("alice@example.test");
    let host = Host::default();
    for (operation, method) in catalog["methods"].as_object().unwrap() {
        let mut parameters = json!({});
        for (name, rule) in method["parameters"].as_object().unwrap() {
            if rule["required"] != true || name == "userId" {
                continue;
            }
            parameters[name] = if rule["enum"].is_array() {
                rule["enum"][0].clone()
            } else {
                json!("alias+test@example.test")
            };
        }
        let expected = method["method"].clone();
        let result = host.invoke(&PathBuf::from(env!("CARGO_BIN_EXE_cairn")), &package.manifest, &package.source, "tool", json!({
            "input": { "operation": "request", "accountId": "account-a", "method": operation, "parameters": parameters },
            "instances": [{ "id": "account-a", "name": "Alice", "settings": settings }],
        }), |method, args| { let expected = expected.clone(); async move {
            assert_eq!(method, "http.request"); assert_eq!(args["instance"], "account-a"); assert_eq!(args["method"], expected);
            let url = url::Url::parse(text(&args, "url")).unwrap();
            assert_eq!(url.host_str(), Some("gmail.googleapis.com"));
            assert!(url.path().starts_with("/gmail/v1/users/me/"), "{operation}: {url}");
            assert!(url.path().contains("%40") || !url.path().contains("alias"));
            Ok(json!({ "status": 200, "headers": {}, "json": { "routed": true } }))
        }}).await.unwrap_or_else(|e| panic!("{operation}: {e}"));
        assert_eq!(result["data"]["routed"], true, "{operation}");
    }
}

#[tokio::test]
async fn sign_in_is_saved_once_and_cannot_replace_a_mailbox() {
    let f = fixture().await;
    let flow = sign_in(&f, "alice", None).await;
    let input = json!({
        "name": "Alice",
        "enabled": true,
        "settings": settings(),
        "secrets": { "clientSecret": "fixture-secret" },
        "credentialFlow": flow["id"],
    });
    let (first, second) = tokio::join!(
        common::save_plugin(&f.s, "gmail", &input, None),
        common::save_plugin(&f.s, "gmail", &input, None)
    );
    assert_ne!(
        first.is_ok(),
        second.is_ok(),
        "one OAuth flow cannot create two accounts"
    );
    let account = first.or(second).unwrap();
    let next = sign_in(&f, "bob", Some(text(&account, "id"))).await;
    let mut replace = input;
    replace["credentialFlow"] = next["id"].clone();
    let error = common::save_plugin(&f.s, "gmail", &replace, Some(text(&account, "id")))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("different mailbox"));
    assert_eq!(
        connections::get(&f.s, "gmail", text(&account, "id"))
            .await
            .unwrap()
            .settings["email"],
        "alice@example.test"
    );
}

#[tokio::test]
async fn ambiguous_sends_and_confirmed_service_errors_are_never_retried_automatically() {
    let f = fixture().await;
    let account = connect(&f, "alice").await;
    let accounts = [account.clone()];
    let request = json!({
        "operation": "send",
        "accountId": account.id,
        "requestId": "interrupted",
        "message": { "to": ["restaurant@example.test"], "subject": "Facture", "text": "Bonjour" },
    });
    *f.google.broken_send.lock().unwrap() = true;
    let interrupted = tool(&f, &accounts, request.clone()).await.unwrap();
    assert_eq!(interrupted["ok"], false);
    *f.google.broken_send.lock().unwrap() = false;
    let replay = tool(&f, &accounts, request.clone()).await.unwrap();
    assert_eq!(replay["ok"], false);
    assert_eq!(replay["retryable"], false);
    assert_eq!(replay["rfcMessageId"], interrupted["rfcMessageId"]);
    assert_eq!(
        f.google
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|v| v["path"]
                .as_str()
                .is_some_and(|p| p.ends_with("/messages/send")))
            .count(),
        1
    );
    *f.google.send_error.lock().unwrap() = true;
    let mut retry = request;
    retry["requestId"] = json!("confirmed-refusal");
    let refused = tool(&f, &accounts, retry.clone()).await.unwrap();
    assert_eq!(refused["status"], 503);
    assert_eq!(refused["retryable"], false);
    *f.google.send_error.lock().unwrap() = false;
    assert_eq!(tool(&f, &accounts, retry).await.unwrap()["status"], 503);
}

#[tokio::test]
async fn revocation_during_refresh_cannot_publish_new_credentials() {
    let f = fixture().await;
    let account = connect(&f, "alice").await;
    let key = connections::credential_key(&account.id);
    let mut credential = f.s.vault.get(&key).await.unwrap().unwrap();
    credential["oauth"]["expiresAt"] = json!(now() - 1);
    f.s.vault.set(&key, &credential).await.unwrap();
    let started = Arc::new(tokio::sync::Notify::new());
    let resume = Arc::new(tokio::sync::Notify::new());
    *f.google.pause_refresh.lock().unwrap() = Some((started.clone(), resume.clone()));
    let request =
        json!({ "operation": "request", "accountId": account.id, "method": "users.getProfile" });
    let account_id = account.id.clone();
    let revoke = async {
        started.notified().await;
        common::enable_plugin(&f.s, "gmail", &account_id, &json!({ "enabled": false }))
            .await
            .unwrap();
        resume.notify_one();
    };
    let accounts = [account];
    let (result, ()) = tokio::join!(tool(&f, &accounts, request), revoke);
    assert!(result.is_err());
    assert_eq!(
        f.s.vault.get(&key).await.unwrap().unwrap()["oauth"]["expiresAt"],
        credential["oauth"]["expiresAt"]
    );
}

#[tokio::test]
async fn owner_disconnect_removes_tokens_and_confirms_provider_revocation() {
    let f = fixture().await;
    let account = connect(&f, "alice").await;
    let owner = common::relay_fixture::context(&f.s).await;
    let app = common::relay_fixture::router(f.s.clone()).await.unwrap();
    let request = common::request(
        "POST",
        &format!("/api/plugins/gmail/connections/{}/disconnect", account.id),
    )
    .header("x-test-relay-token", text(&owner, "value"))
    .body(Body::empty())
    .unwrap();
    let response = common::send(&app, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    let result = common::read_json(response).await;
    assert_eq!(result["disconnected"], true);
    assert_eq!(result["revoked"], true);
    assert!(
        f.s.vault
            .get(&connections::credential_key(&account.id))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !connections::get(&f.s, "gmail", &account.id)
            .await
            .unwrap()
            .enabled
    );
    assert!(
        common::enable_plugin(&f.s, "gmail", &account.id, &json!({ "enabled": true }))
            .await
            .is_err()
    );
    assert!(
        f.google
            .calls
            .lock()
            .unwrap()
            .iter()
            .any(|v| v["path"] == "/revoke")
    );
}

#[tokio::test]
async fn private_cli_transfers_use_the_run_and_current_account_grant() {
    let f = fixture().await;
    let account = connect(&f, "alice").await;
    let (_chat, run) =
        f.s.chat_run_fixture(MAIN_AGENT_ID, None, "Transfer fixtures")
            .await
            .unwrap();
    let run =
        f.s.store
            .change_run(
                text(&run, "chatId"),
                cairn_installation::runs::RunChanges {
                    status: Some(cairn_contracts::RunStatus::Running),
                    boundary: Some(serde_json::json!({"isolated": true})),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    let run = f.s.store.run(&run.chat_id).await.unwrap();
    let configuration = f.s.mcps.run_configuration(&f.s, &run).await.unwrap();
    let bearer = text(&configuration["env"], "CAIRN_MCP_RUN_TOKEN");
    let created = f.s.plugins.command(&f.s, bearer, &json!({ "plugin": "gmail", "file": { "method": "create", "instance": account.id, "name": "invoice.pdf" } })).await.unwrap()["value"].clone();
    let bytes = vec![0xa6; 65_536];
    let append = json!({
        "plugin": "gmail",
        "file": { "method": "append", "instance": account.id, "id": created["id"], "offset": 0, "data": URL_SAFE_NO_PAD.encode(&bytes), "encoding": "base64url" },
    });
    assert_eq!(
        f.s.plugins.command(&f.s, bearer, &append).await.unwrap()["value"]["size"],
        65_536
    );
    assert!(
        f.s.plugins.command(&f.s, bearer, &append).await.is_err(),
        "a confirmed chunk cannot be appended twice"
    );
    let read = json!({ "plugin": "gmail", "file": { "method": "read", "instance": account.id, "id": created["id"] } });
    let result = f.s.plugins.command(&f.s, bearer, &read).await.unwrap();
    assert_eq!(
        URL_SAFE_NO_PAD
            .decode(text(&result["value"], "data"))
            .unwrap(),
        bytes
    );
    f.s.agent_fixture(
        json!({ "name": "Main agent", "plugins": [] }),
        Some(MAIN_AGENT_ID),
    )
    .await
    .unwrap();
    assert!(f.s.plugins.command(&f.s, bearer, &read).await.is_err());
}

#[tokio::test]
async fn installation_management_revocation_during_oauth_refresh_cannot_publish_tokens() {
    let f = fixture().await;
    let account = connect(&f, "alice").await;
    f.s.agent_fixture(
        json!({ "name": "Main agent", "access": { "installation": true } }),
        Some(MAIN_AGENT_ID),
    )
    .await
    .unwrap();
    let (_chat, run) =
        f.s.chat_run_fixture(MAIN_AGENT_ID, None, "Check Gmail")
            .await
            .unwrap();
    let run =
        f.s.store
            .change_run(
                text(&run, "chatId"),
                cairn_installation::runs::RunChanges {
                    status: Some(cairn_contracts::RunStatus::Running),
                    boundary: Some(serde_json::json!({"isolated": true})),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    let run = f.s.store.run(&run.chat_id).await.unwrap();
    let configuration = f.s.mcps.run_configuration(&f.s, &run).await.unwrap();
    let bearer = text(&configuration["env"], "CAIRN_MCP_RUN_TOKEN");
    let key = connections::credential_key(&account.id);
    let mut credential = f.s.vault.get(&key).await.unwrap().unwrap();
    credential["oauth"]["expiresAt"] = json!(now() - 1);
    f.s.vault.set(&key, &credential).await.unwrap();
    let started = Arc::new(tokio::sync::Notify::new());
    let resume = Arc::new(tokio::sync::Notify::new());
    *f.google.pause_refresh.lock().unwrap() = Some((started.clone(), resume.clone()));
    let app = cairn_installation::http::router(f.s.clone()).await.unwrap();
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": common::mcp_arguments("manage_plugin", &json!({ "pluginId": "gmail", "kind": "test", "instanceId": account.id })),
    });
    let request = common::request("POST", "/mcp-installation")
        .header("authorization", format!("Bearer {bearer}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    let revoke = async {
        started.notified().await;
        f.s.agent_fixture(
            json!({ "name": "Main agent", "access": { "installation": false } }),
            Some(MAIN_AGENT_ID),
        )
        .await
        .unwrap();
        resume.notify_one();
    };
    let (response, ()) = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        tokio::join!(common::send(&app, request), revoke)
    })
    .await
    .unwrap();
    let response = common::read_json(response).await;
    assert_eq!(response["result"]["isError"], true, "{response}");
    assert_eq!(
        f.s.vault.get(&key).await.unwrap().unwrap()["oauth"]["expiresAt"],
        credential["oauth"]["expiresAt"]
    );
}

/// An installation management run of Main agent, through the installation MCP endpoint.
async fn manage(f: &Fixture, args: Value) -> Value {
    f.s.agent_fixture(
        json!({ "name": "Main agent", "access": { "installation": true } }),
        Some(MAIN_AGENT_ID),
    )
    .await
    .unwrap();
    let (_chat, run) =
        f.s.chat_run_fixture(MAIN_AGENT_ID, None, "Add a mailbox")
            .await
            .unwrap();
    let run =
        f.s.store
            .change_run(
                text(&run, "chatId"),
                cairn_installation::runs::RunChanges {
                    status: Some(cairn_contracts::RunStatus::Running),
                    boundary: Some(serde_json::json!({"isolated": true})),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    let run = f.s.store.run(&run.chat_id).await.unwrap();
    let configuration = f.s.mcps.run_configuration(&f.s, &run).await.unwrap();
    let bearer = text(&configuration["env"], "CAIRN_MCP_RUN_TOKEN");
    let app = cairn_installation::http::router(f.s.clone()).await.unwrap();
    let body = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": common::mcp_arguments("manage_plugin", &args),
    });
    let request = common::request("POST", "/mcp-installation")
        .header("authorization", format!("Bearer {bearer}"))
        .body(Body::from(body.to_string()))
        .unwrap();
    common::read_json(common::send(&app, request).await).await
}

async fn plugin_grants(f: &Fixture, method: &str, body: Value) -> Value {
    cairn_installation::api::dispatch(
        &f.s,
        &cairn_installation::http::Input {
            method: method.into(),
            path: format!("/api/agents/{MAIN_AGENT_ID}/plugin-grants"),
            query: std::collections::HashMap::default(),
            headers: axum::http::HeaderMap::default(),
            body,
            identity: Some(cairn_installation::auth::InstallationIdentity::trusted(
                cairn_installation::auth::InstallationRole::Owner,
                "fixture-owner",
            )),
        },
    )
    .await
    .unwrap()
}

#[tokio::test]
async fn a_new_mailbox_reuses_the_google_app_without_exposing_its_secret() {
    let f = fixture().await;
    let alice = connect(&f, "alice").await;
    let owner = "cairn-account:fixture-owner";

    // Only the permissions are typed: the client comes from Alice's account.
    let reuse = json!({ "sharedFrom": alice.id, "settings": { "allowSend": true } });
    let started = oauth::start(&f.s, "gmail", &reuse, owner).await.unwrap();
    let url = url::Url::parse(text(&started, "verificationUri")).unwrap();
    let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
    assert_eq!(params["client_id"], "fixture-client");
    assert!(!started.to_string().contains("fixture-secret"));
    oauth::callback(
        &f.s,
        &json!({ "state": started["id"], "code": "carol" }),
        owner,
    )
    .await
    .unwrap();

    let mut draft = reuse.clone();
    draft["credentialFlow"] = started["id"].clone();
    let form = common::plugin_form(&f.s, "gmail", &draft).await.unwrap();
    assert_eq!(form["values"]["email"], "carol@example.test", "{form}");
    assert!(!form.to_string().contains("fixture-secret"));

    draft["name"] = json!("carol@example.test");
    draft["enabled"] = json!(true);
    let saved = common::save_plugin(&f.s, "gmail", &draft, None)
        .await
        .unwrap();
    assert!(!saved.to_string().contains("fixture-secret"));
    let carol: Connection = serde_json::from_value(saved).unwrap();
    assert_eq!(carol.settings["clientId"], "fixture-client");
    assert_eq!(carol.settings["allowSend"], true);
    assert_eq!(carol.settings["email"], "carol@example.test");
    assert_eq!(carol.secret_keys, ["clientSecret"]);
    let secrets =
        f.s.vault
            .get(&connections::secrets_key(&carol.id))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(secrets["fields"]["clientSecret"], "fixture-secret");
    let credential =
        f.s.vault
            .get(&connections::credential_key(&carol.id))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(credential["oauth"]["clientId"], "fixture-client");
    assert_eq!(credential["oauth"]["clientSecret"], "fixture-secret");

    // An edit keeps its own setup: only a new instance reuses another one's.
    let error = common::save_plugin(&f.s, "gmail", &draft, Some(&carol.id))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Only a new instance"), "{error}");
    let edit = json!({ "instance": carol.id, "sharedFrom": alice.id, "settings": {} });
    let error = oauth::start(&f.s, "gmail", &edit, owner).await.unwrap_err();
    assert!(error.to_string().contains("Only a new instance"), "{error}");

    // Reuse names an instance of the same package, and only shared settings move.
    let unknown = json!({ "sharedFrom": uuid::Uuid::new_v4().to_string(), "settings": {} });
    assert!(oauth::start(&f.s, "gmail", &unknown, owner).await.is_err());
    let invalid = json!({ "sharedFrom": 7, "settings": {} });
    assert!(oauth::start(&f.s, "gmail", &invalid, owner).await.is_err());
    let elsewhere = json!({ "name": "Vault", "enabled": true, "sharedFrom": alice.id, "secrets": { "token": "ops_fixture" } });
    let error = common::save_plugin(&f.s, "onepassword", &elsewhere, None)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("nothing to reuse"), "{error}");
}

#[tokio::test]
async fn installation_management_reuses_only_a_granted_google_app() {
    let f = fixture().await;
    let granted = connect(&f, "alice").await;
    let flow = sign_in(&f, "bob", None).await;
    let ungranted = common::save_plugin(
        &f.s,
        "gmail",
        &json!({
            "name": "bob",
            "enabled": true,
            "settings": settings(),
            "secrets": { "clientSecret": "fixture-secret" },
            "credentialFlow": flow["id"],
        }),
        None,
    )
    .await
    .unwrap();

    let refused = manage(
        &f,
        json!({
            "pluginId": "gmail",
            "kind": "signin",
            "data": { "sharedFrom": ungranted["id"], "settings": {}, "secrets": {} },
        }),
    )
    .await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(refused.to_string().contains("grant"), "{refused}");

    let started = manage(
        &f,
        json!({
            "pluginId": "gmail",
            "kind": "signin",
            "data": { "sharedFrom": granted.id, "settings": {}, "secrets": {} },
        }),
    )
    .await;
    assert_ne!(started["result"]["isError"], true, "{started}");
    assert!(started.to_string().contains("fixture-client"), "{started}");
    assert!(!started.to_string().contains("fixture-secret"));

    let current = plugin_grants(&f, "GET", json!({})).await;
    plugin_grants(
        &f,
        "PUT",
        json!({
            "agentId": MAIN_AGENT_ID,
            "revision": current["revision"],
            "grants": [{ "instanceId": granted.id, "access": { "type": "full" } }],
            "runCredentialInstances": [],
        }),
    )
    .await;
    let current = plugin_grants(&f, "GET", json!({})).await;
    plugin_grants(
        &f,
        "PUT",
        json!({
            "agentId": MAIN_AGENT_ID,
            "revision": current["revision"],
            "grants": [{
                "instanceId": granted.id,
                "access": {
                    "type": "selected",
                    "contributions": [{ "kind": "tool", "name": "gmail", "resources": [] }],
                },
            }],
            "runCredentialInstances": [],
        }),
    )
    .await;

    let refused = manage(
        &f,
        json!({
            "pluginId": "gmail",
            "kind": "signin",
            "data": { "sharedFrom": granted.id, "settings": {}, "secrets": {} },
        }),
    )
    .await;
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    assert!(refused.to_string().contains("grant"), "{refused}");

    let setup = manage(&f, json!({ "pluginId": "gmail", "kind": "setup" })).await;
    let steps = setup.to_string();
    assert!(steps.contains("Google Cloud app"), "{setup}");
    assert!(steps.contains("callbackUrl"), "{setup}");
}

#[tokio::test]
async fn refresh_does_not_post_after_revocation_during_credential_preparation() {
    use std::{sync::mpsc, task::Poll, time::Duration};
    let f = fixture().await;
    let account = connect(&f, "alice").await;
    assert!(account.agent_id.is_empty());
    let key = connections::credential_key(&account.id);
    let mut credential = f.s.vault.get(&key).await.unwrap().unwrap();
    credential["oauth"]["expiresAt"] = json!(now() - 1);
    f.s.vault.set(&key, &credential).await.unwrap();
    let token_requests = || {
        f.google
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|call| call["path"] == "/token")
            .count()
    };
    let before = token_requests();

    // Occupy the current four SQLite readers. Polling the token future queues
    // its initial local validation; the following gate then parks the reader
    // after that validation, before the future can retrieve its credential.
    // The writer remains independent, just as it does during a real I/O wait.
    let mut release = Vec::new();
    let mut readers = Vec::new();
    for _ in 0..4 {
        let entered = Arc::new(tokio::sync::Notify::new());
        let signal = entered.clone();
        let (send, receive) = mpsc::channel();
        let store = f.s.store.clone();
        readers.push(tokio::spawn(async move {
            store
                .read(move |_| {
                    signal.notify_one();
                    let _ = receive.recv();
                    Ok(())
                })
                .await
        }));
        tokio::time::timeout(Duration::from_secs(10), entered.notified())
            .await
            .unwrap();
        release.push(send);
    }
    tokio::task::yield_now().await;
    let mut token = Box::pin(oauth::access_token(&f.s, &account));
    assert!(matches!(futures_util::poll!(token.as_mut()), Poll::Pending));
    let entered = Arc::new(tokio::sync::Notify::new());
    let signal = entered.clone();
    let (send, receive) = mpsc::channel();
    let mut after_validation = Box::pin(f.s.store.read(move |_| {
        signal.notify_one();
        let _ = receive.recv();
        Ok(())
    }));
    assert!(matches!(
        futures_util::poll!(after_validation.as_mut()),
        Poll::Pending
    ));
    release.remove(0).send(()).unwrap();
    tokio::time::timeout(Duration::from_secs(10), entered.notified())
        .await
        .unwrap();
    let mut disabled = account.clone();
    disabled.enabled = false;
    disabled.revision = uuid::Uuid::new_v4().to_string();
    f.s.store
        .transaction(move |db| db.save_plugin_instance(&disabled))
        .await
        .unwrap();
    for gate in release {
        gate.send(()).unwrap();
    }
    send.send(()).unwrap();
    after_validation.await.unwrap();
    for reader in readers {
        reader.await.unwrap().unwrap();
    }
    assert!(
        tokio::time::timeout(Duration::from_secs(10), token)
            .await
            .unwrap()
            .is_err()
    );
    assert_eq!(
        token_requests(),
        before,
        "refresh POST escaped after its local authority was revoked"
    );
    assert!(f.s.vault.get(&key).await.unwrap().as_ref() == Some(&credential));
}

async fn tick_timer(
    f: &Fixture,
    account: &Connection,
    session: &mut cairn_plugin_host::Session,
    name: &str,
) {
    let (instance, name) = (account.id.clone(), name.to_owned());
    f.s.store
        .transaction(move |db| {
            db.0.execute(
                "UPDATE plugin_timers SET at=0 WHERE instance_id=?1 AND name=?2",
                [&instance, &name],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    cairn_installation::plugins::runtime::pump(&f.s, account, session)
        .await
        .unwrap();
}

async fn tick(f: &Fixture, account: &Connection, session: &mut cairn_plugin_host::Session) {
    tick_timer(f, account, session, "read-history").await;
}

async fn signal(
    f: &Fixture,
    account: &Connection,
    session: &mut cairn_plugin_host::Session,
    name: &str,
) {
    common::provider_event(&f.s.store, account, name, Value::Null).await;
    cairn_installation::plugins::runtime::pump(&f.s, account, session)
        .await
        .unwrap();
}

fn history_calls(f: &Fixture) -> Vec<String> {
    f.google
        .calls
        .lock()
        .unwrap()
        .iter()
        .filter(|call| text(call, "path").ends_with("/history"))
        .map(|call| text(call, "query").to_owned())
        .collect()
}

#[tokio::test]
async fn pubsub_and_reconciliation_share_the_saved_mailbox_history_cursor() {
    let f = fixture().await;
    // Mail for rules is off by default: that mailbox's worker never reads it.
    let quiet = connect(&f, "bob").await;
    let mut watching = settings();
    watching["watchMail"] = json!(true);
    watching["pushTopic"] = json!("projects/test/topics/gmail");
    watching["pushSubscription"] = json!("projects/test/subscriptions/gmail");
    watching["pushServiceAccount"] = json!("gmail@test.iam.gserviceaccount.com");
    let account = connect_with(&f, "alice", watching).await;
    for hook in [
        "message-received",
        "message-sent",
        "label-added",
        "message-deleted",
    ] {
        common::listen(&f.s.store, &account.id, hook).await;
    }
    let package = registry::active(&f.s, "gmail").await.unwrap();
    let worker = PathBuf::from(env!("CARGO_BIN_EXE_cairn"));
    let mut session =
        f.s.plugins
            .host
            .start(&worker, &package.manifest, &package.source)
            .await
            .unwrap();
    cairn_installation::plugins::runtime::begin(&f.s, &quiet, &mut session)
        .await
        .unwrap();
    assert!(common::plugin_timers(&f.s.store).await.unwrap().is_empty());
    // A mailbox saved before the setting existed has no value for it: it stays quiet too.
    let legacy = quiet.id.clone();
    f.s.store
        .transaction(move |db| {
            db.0.execute(
                "UPDATE plugin_instances SET settings=json_remove(settings,'$.watchMail') WHERE id=?1",
                [&legacy],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let legacy = connections::get(&f.s, "gmail", &quiet.id).await.unwrap();
    assert!(legacy.settings.get("watchMail").is_none());
    cairn_installation::plugins::runtime::begin(&f.s, &legacy, &mut session)
        .await
        .unwrap();
    assert!(common::plugin_timers(&f.s.store).await.unwrap().is_empty());
    cairn_installation::plugins::runtime::begin(&f.s, &account, &mut session)
        .await
        .unwrap();

    // Until Beacon accepts the push configuration no provider check is scheduled.
    tick(&f, &account, &mut session).await;
    signal(&f, &account, &mut session, "provider-ready").await;
    tick_timer(&f, &account, &mut session, "renew-watch").await;
    assert!(history_calls(&f).is_empty());
    assert!(
        common::queued_hooks(&f.s.store, &account.id)
            .await
            .is_empty()
    );

    let change =
        |message: &str, thread: &str| json!({ "message": { "id": message, "threadId": thread } });
    let many_labels = |system: &[&str]| {
        let mut labels = (1..=50).map(|n| format!("Label_{n}")).collect::<Vec<_>>();
        labels.extend(system.iter().map(|label| label.to_string()));
        labels
    };
    *f.google.history.lock().unwrap() = json!({
        "historyId": "18446744073709551615",
        "history": [
            { "id": "18446744073709551611", "messagesAdded": [{ "message": { "id": "m-in", "threadId": "t1", "labelIds": many_labels(&["INBOX", "UNREAD"]) } }] },
            { "id": "18446744073709551612", "messagesAdded": [{ "message": { "id": "m-out", "threadId": "t1", "labelIds": many_labels(&["SENT"]) } }] },
            { "id": "18446744073709551613",
              "labelsAdded": [{ "message": { "id": "m-in", "threadId": "t1" }, "labelIds": ["STARRED", "Label_1"] }],
              "labelsRemoved": [{ "message": { "id": "m-in", "threadId": "t1" }, "labelIds": ["UNREAD"] }] },
            { "id": "18446744073709551614", "messagesDeleted": [change("m-old", "t0")] },
            { "id": "18446744073709551615", "messagesAdded": [{ "message": { "id": "m-spam", "threadId": "t2", "labelIds": ["SPAM"] } }] },
        ],
    });
    signal(&f, &account, &mut session, "provider-webhook").await;
    let read_due = |id: String| async {
        f.s.store
            .read(move |db| {
                Ok(db
                    .plugin_timers(&id, i64::MAX)?
                    .into_iter()
                    .find(|timer| timer.name == "read-history")
                    .unwrap()
                    .id)
            })
            .await
            .unwrap()
    };
    let pending = read_due(account.id.clone()).await;
    signal(&f, &account, &mut session, "provider-webhook").await;
    assert_eq!(
        read_due(account.id.clone()).await,
        pending,
        "a later push cannot defer an already scheduled history read"
    );
    // A full queue refuses the first change: nothing is lost, the same history is read again.
    let (instance, revision, digest) = (
        account.id.clone(),
        account.revision.clone(),
        package.digest.clone(),
    );
    f.s.store
        .transaction(move |db| {
            for index in 0..50 {
                db.0.execute(
                    "INSERT INTO plugin_hook_events VALUES(?1,?2,?3,?4,?5,'message-received','{}',?6)",
                    rusqlite::params![format!("filler-{index}"), instance, revision, digest, format!("filler-{index}"), now()],
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    tick(&f, &account, &mut session).await;
    assert_eq!(
        common::queued_hooks(&f.s.store, &account.id).await.len(),
        50
    );
    let instance = account.id.clone();
    f.s.store
        .transaction(move |db| {
            db.0.execute(
                "DELETE FROM plugin_hook_events WHERE instance_id=?1",
                [&instance],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    cairn_installation::plugins::runtime::begin(&f.s, &account, &mut session)
        .await
        .unwrap();
    tick(&f, &account, &mut session).await;
    assert_eq!(
        history_calls(&f),
        [
            "maxResults=100&startHistoryId=18446744073709551610",
            "maxResults=100&startHistoryId=18446744073709551610",
        ]
    );
    let queued = common::queued_hooks(&f.s.store, &account.id).await;
    let hook = |id: &str| {
        queued
            .iter()
            .find(|event| event["id"] == id)
            .unwrap_or_else(|| panic!("{id} in {queued:?}"))
            .clone()
    };
    assert_eq!(queued.len(), 4, "{queued:?}");
    let received = hook("received:m-in");
    assert_eq!(received["name"], "message-received");
    assert_eq!(received["payload"]["fromEmail"], "ada@example.test");
    assert_eq!(received["payload"]["fromName"], "Ada Lovelace");
    assert_eq!(received["payload"]["subject"], "Invoice");
    assert_eq!(received["payload"]["snippet"], "Hello Ada");
    assert_eq!(
        received["payload"]["labelIds"],
        json!(["INBOX", "UNREAD", "IMPORTANT"])
    );
    let sent = hook("sent:m-out");
    assert_eq!(sent["name"], "message-sent");
    assert_eq!(sent["payload"]["labelIds"], json!(many_labels(&[])));
    let labelled = hook("labels:18446744073709551613:m-in:add");
    assert_eq!(
        labelled["payload"]["labelNames"],
        json!(["STARRED", "Clients"])
    );
    assert_eq!(hook("deleted:m-old")["payload"]["threadId"], "t0");

    // A profile failure during recovery retains the previous cursor through restart.
    *f.google.history.lock().unwrap() = Value::Null;
    f.google
        .broken_profile
        .store(true, std::sync::atomic::Ordering::SeqCst);
    signal(&f, &account, &mut session, "provider-webhook").await;
    tick(&f, &account, &mut session).await;
    let instance = account.id.clone();
    let expired =
        f.s.store
            .read(move |db| db.plugin_storage(&instance, "history"))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(expired["historyId"], "18446744073709551615");
    assert_eq!(expired["historyGap"], true);
    f.google
        .broken_profile
        .store(false, std::sync::atomic::Ordering::SeqCst);
    cairn_installation::plugins::runtime::begin(&f.s, &account, &mut session)
        .await
        .unwrap();
    tick(&f, &account, &mut session).await;
    assert_eq!(
        history_calls(&f).last().unwrap(),
        "maxResults=100&startHistoryId=18446744073709551615"
    );
    *f.google.history.lock().unwrap() = json!({ "historyId": "18446744073709551610" });
    signal(&f, &account, &mut session, "provider-ready").await;
    tick(&f, &account, &mut session).await;
    assert_eq!(
        history_calls(&f).last().unwrap(),
        "maxResults=100&startHistoryId=18446744073709551610"
    );
    assert_eq!(common::queued_hooks(&f.s.store, &account.id).await.len(), 4);

    // A page of changes more than a handler's host calls is read over several ticks, each
    // from the last record delivered, without the worker failing.
    let records = (1..=100)
        .map(|n| {
            json!({
                "id": format!("2{n:019}"),
                "labelsRemoved": [{ "message": { "id": format!("m{n}"), "threadId": "t9" }, "labelIds": ["UNREAD"] }],
            })
        })
        .collect::<Vec<_>>();
    *f.google.history.lock().unwrap() =
        json!({ "historyId": "20000000000000000100", "history": records });
    let start = history_calls(&f).len();
    signal(&f, &account, &mut session, "provider-webhook").await;
    for _ in 0..4 {
        tick(&f, &account, &mut session).await;
    }
    let reads = history_calls(&f)[start..].to_vec();
    assert_eq!(
        reads[0],
        "maxResults=100&startHistoryId=18446744073709551610"
    );
    assert!(
        reads[1].starts_with("maxResults=100&startHistoryId=2000000000000000")
            && reads[1] != "maxResults=100&startHistoryId=20000000000000000100",
        "the second read resumes within the page: {reads:?}"
    );
    assert!(
        !reads.contains(&"maxResults=100&startHistoryId=20000000000000000100".to_owned()),
        "{reads:?}"
    );
    *f.google.history.lock().unwrap() = json!({ "historyId": "18446744073709551610" });
    tick(&f, &account, &mut session).await;

    let instance = account.id.clone();
    let saved =
        f.s.store
            .read(move |db| db.plugin_storage(&instance, "history"))
            .await
            .unwrap()
            .unwrap();
    let before = history_calls(&f).len();
    tick_timer(&f, &account, &mut session, "renew-watch").await;
    tick(&f, &account, &mut session).await;
    assert_eq!(
        &history_calls(&f)[before..],
        [format!(
            "maxResults=100&startHistoryId={}",
            text(&saved, "historyId")
        )],
        "successful watch renewal must catch up from the saved cursor without a push or daily timer"
    );

    f.google
        .broken_watch
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let before = history_calls(&f).len();
    tick_timer(&f, &account, &mut session, "renew-watch").await;
    tick_timer(&f, &account, &mut session, "reconcile-history").await;
    tick(&f, &account, &mut session).await;
    assert_eq!(
        history_calls(&f).len(),
        before + 1,
        "daily catch-up must work when watch renewal fails"
    );

    // Turned off, the mailbox forgets where it was: turned on again, it starts from then
    // instead of replaying the mail received meanwhile.
    let mut off = account.clone();
    off.settings["watchMail"] = json!(false);
    cairn_installation::plugins::runtime::begin(&f.s, &off, &mut session)
        .await
        .unwrap();
    assert!(common::plugin_timers(&f.s.store).await.unwrap().is_empty());
    let calls = history_calls(&f).len();
    cairn_installation::plugins::runtime::begin(&f.s, &account, &mut session)
        .await
        .unwrap();
    tick(&f, &account, &mut session).await;
    assert_eq!(
        history_calls(&f).len(),
        calls,
        "an unregistered mailbox does not poll"
    );
    session.stop().await;
}

#[tokio::test]
async fn storage_and_timer_faults_preserve_the_gmail_cursor_and_recoverable_timer() {
    use cairn_installation::plugins::capabilities::{Context, call};
    use cairn_plugin_host::Denied;

    let f = fixture().await;
    let mut watching = settings();
    watching["watchMail"] = json!(true);
    watching["pushTopic"] = json!("projects/test/topics/gmail");
    watching["pushSubscription"] = json!("projects/test/subscriptions/gmail");
    watching["pushServiceAccount"] = json!("gmail@test.iam.gserviceaccount.com");
    let account = connect_with(&f, "alice", watching).await;
    let package = registry::active(&f.s, "gmail").await.unwrap();
    let worker = PathBuf::from(env!("CARGO_BIN_EXE_cairn"));
    let mut session =
        f.s.plugins
            .host
            .start(&worker, &package.manifest, &package.source)
            .await
            .unwrap();
    cairn_installation::plugins::runtime::begin(&f.s, &account, &mut session)
        .await
        .unwrap();
    let instance = account.id.clone();
    f.s.store
        .transaction(move |db| {
            db.save_plugin_storage(
                &instance,
                "history",
                &json!({"historyId":"18446744073709551601"}),
            )
        })
        .await
        .unwrap();
    signal(&f, &account, &mut session, "provider-ready").await;
    let timers = common::plugin_timers(&f.s.store).await.unwrap();
    let timer = |name| timers.iter().find(|timer| timer["name"] == name).unwrap();
    let renewed = timer("renew-watch");
    let reconciliation = timer("reconcile-history");
    let context = Context {
        management: None,
        connection: account.clone(),
        manifest: package.manifest.clone(),
        package_digest: Some(package.digest.clone()),
        event: json!({"name":"timer"}),
        link: None,
        draft: None,
    };
    let payload =
        |timer: &Value| json!({"id":timer["id"],"name":timer["name"],"payload":timer["payload"]});
    let (service, ctx) = (&f.s, &context);
    let failed = session
        .dispatch("timer", payload(renewed), |method, args| async move {
            if method == "storage.get" && args["key"] == "history" {
                return Err(Denied("unavailable"));
            }
            Box::pin(call(service, ctx, &method, args)).await
        })
        .await;
    assert!(failed.is_err());
    let instance = account.id.clone();
    let history =
        f.s.store
            .read(move |db| db.plugin_storage(&instance, "history"))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(history["historyId"], "18446744073709551601");
    let timers = common::plugin_timers(&f.s.store).await.unwrap();
    let retry = timers
        .iter()
        .find(|timer| timer["name"] == "renew-watch")
        .unwrap();
    session
        .dispatch("timer", payload(retry), |method, args| async move {
            if method == "http.request"
                && args["url"]
                    .as_str()
                    .is_some_and(|url| url.ends_with("/watch"))
            {
                return Err(Denied("unavailable"));
            }
            Box::pin(call(service, ctx, &method, args)).await
        })
        .await
        .unwrap();
    let instance = account.id.clone();
    let watch =
        f.s.store
            .read(move |db| db.plugin_storage(&instance, "watch"))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(watch["errorTopic"], "projects/test/topics/gmail");
    assert!(
        common::plugin_timers(&f.s.store)
            .await
            .unwrap()
            .iter()
            .any(|timer| timer["name"] == "renew-watch")
    );
    let failed = session
        .dispatch(
            "timer",
            payload(reconciliation),
            |method, args| async move {
                if method == "timers.after" && args["name"] == "reconcile-history" {
                    return Err(Denied("unavailable"));
                }
                Box::pin(call(service, ctx, &method, args)).await
            },
        )
        .await;
    assert!(failed.is_err());
    let instance = account.id.clone();
    let previous =
        f.s.store
            .read(move |db| db.plugin_storage(&instance, "timer:reconcile-history"))
            .await
            .unwrap()
            .unwrap();
    assert_eq!(previous["id"], reconciliation["id"].as_str().unwrap());
    session
        .dispatch(
            "timer",
            payload(reconciliation),
            |method, args| async move { Box::pin(call(service, ctx, &method, args)).await },
        )
        .await
        .unwrap();
    let instance = account.id.clone();
    let successor =
        f.s.store
            .read(move |db| db.plugin_storage(&instance, "timer:reconcile-history"))
            .await
            .unwrap()
            .unwrap();
    assert!(
        successor["id"]
            .as_str()
            .is_some_and(|id| id != reconciliation["id"].as_str().unwrap())
    );
    cairn_installation::plugins::runtime::begin(&f.s, &account, &mut session)
        .await
        .unwrap();
    let restarted = common::plugin_timers(&f.s.store).await.unwrap();
    assert!(
        restarted.iter().any(|timer| timer["name"] == "renew-watch"),
        "a restart must resume the first watch even when its initial attempt failed"
    );
    assert!(
        restarted
            .iter()
            .any(|timer| timer["name"] == "reconcile-history")
    );
    let instance = account.id.clone();
    f.s.store
        .transaction(move |db| {
            db.save_plugin_storage(&instance, "history", &json!("bad fixture state"))
        })
        .await
        .unwrap();
    tick_timer(&f, &account, &mut session, "reconcile-history").await;
    for _ in 0..6 {
        let instance = account.id.clone();
        f.s.store
            .transaction(move |db| {
                let mut failed = db
                    .plugin_events(&instance, i64::MAX)?
                    .into_iter()
                    .find(|event| {
                        event.name == "timer" && event.payload["name"] == "reconcile-history"
                    })
                    .expect("a consumed reconciliation timer must remain retryable");
                failed.next_attempt_at = 0;
                db.save_plugin_event(&failed)
            })
            .await
            .unwrap();
        cairn_installation::plugins::runtime::pump(&f.s, &account, &mut session)
            .await
            .unwrap();
    }
    let instance = account.id.clone();
    f.s.store
        .transaction(move |db| {
            db.save_plugin_storage(
                &instance,
                "history",
                &json!({"historyId":"18446744073709551601"}),
            )?;
            let mut pending = db
                .plugin_events(&instance, i64::MAX)?
                .into_iter()
                .find(|event| event.name == "timer" && event.payload["name"] == "reconcile-history")
                .unwrap();
            pending.next_attempt_at = 0;
            db.save_plugin_event(&pending)
        })
        .await
        .unwrap();
    cairn_installation::plugins::runtime::pump(&f.s, &account, &mut session)
        .await
        .unwrap();
    let recovered = common::plugin_timers(&f.s.store).await.unwrap();
    assert!(
        recovered
            .iter()
            .any(|timer| timer["name"] == "reconcile-history")
    );
    session.stop().await;
}

#[tokio::test]
async fn turning_rules_off_on_a_disabled_mailbox_clears_its_cursor() {
    let f = fixture().await;
    let mut watching = settings();
    watching["watchMail"] = json!(true);
    let account = connect_with(&f, "alice", watching.clone()).await;
    common::save_plugin(
        &f.s,
        "gmail",
        &json!({"name":"Alice","enabled":false,"settings":watching}),
        Some(&account.id),
    )
    .await
    .unwrap();
    let instance = account.id.clone();
    f.s.store
        .transaction(move |db| {
            db.save_plugin_storage(
                &instance,
                "history",
                &json!({"historyId":"18446744073709551601"}),
            )?;
            db.save_plugin_storage(&instance, "watch", &json!({"generation":1}))
        })
        .await
        .unwrap();
    watching["watchMail"] = json!(false);
    let saved = common::save_plugin(
        &f.s,
        "gmail",
        &json!({"name":"Alice","enabled":false,"settings":watching}),
        Some(&account.id),
    )
    .await
    .unwrap();
    assert_eq!(saved["enabled"], false);
    let instance = account.id.clone();
    f.s.store
        .read(move |db| {
            assert!(db.plugin_storage(&instance, "history")?.is_none());
            assert!(db.plugin_storage(&instance, "watch")?.is_none());
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_stale_mail_worker_cannot_remove_current_revision_readiness_or_timers() {
    let f = fixture().await;
    let previous = connect(&f, "alice").await;
    let package = registry::active(&f.s, "gmail").await.unwrap();
    let worker = PathBuf::from(env!("CARGO_BIN_EXE_cairn"));
    let mut session =
        f.s.plugins
            .host
            .start(&worker, &package.manifest, &package.source)
            .await
            .unwrap();
    cairn_installation::plugins::runtime::begin(&f.s, &previous, &mut session)
        .await
        .unwrap();

    let mut current = previous.clone();
    current.revision = uuid::Uuid::new_v4().to_string();
    current.settings["watchMail"] = json!(true);
    let current_snapshot = current.clone();
    f.s.store
        .transaction(move |db| {
            db.save_plugin_instance(&current_snapshot)?;
            db.save_plugin_timer(&cairn_installation::plugins::state::Timer {
                id: uuid::Uuid::new_v4().to_string(),
                instance_id: current_snapshot.id.clone(),
                revision: current_snapshot.revision.clone(),
                name: "renew-watch".into(),
                payload: json!({"generation":2}),
                at: 0,
            })
        })
        .await
        .unwrap();
    common::provider_event(
        &f.s.store,
        &current,
        "provider-ready",
        json!({"sourceId":current.id,"configurationDigest":"current"}),
    )
    .await;

    let stale = cairn_installation::plugins::runtime::pump(&f.s, &previous, &mut session)
        .await
        .unwrap_err();
    assert_eq!(stale.status, 409);
    let events =
        f.s.store
            .plugin_events(&current.id, i64::MAX)
            .await
            .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].name, "provider-ready");
    assert_eq!(events[0].revision, current.revision);
    let timers = common::plugin_timers(&f.s.store).await.unwrap();
    assert_eq!(timers.len(), 1);
    assert_eq!(timers[0]["revision"], current.revision);
    session.stop().await;
}
