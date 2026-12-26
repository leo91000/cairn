use crate::common;

use axum::{Json, Router, http::HeaderMap, routing::post};
use common::{Fixture, RelayedInstallation, TestRequest};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use std::time::Duration;

#[test]
fn live_requires_distinct_hosts_and_private_management_transport() {
    let beacon = reqwest::Url::parse("https://cairn.build").unwrap();
    let configure = |domain, origin| {
        cairn_beacon::Relay::default().with_live(&beacon, domain, origin, "k".repeat(32))
    };
    for domain in [
        "cairn.build",
        "live.cairn.build",
        "invalid",
        "192.0.2.1",
        "live.dev/path",
    ] {
        assert!(configure(domain, "https://control.example").is_err());
    }
    for origin in [
        "http://control.example",
        "https://live.example",
        "https://tenant.live.example",
        "https://control.example/path",
    ] {
        assert!(configure("live.example", origin).is_err());
    }
    assert!(configure("live.example", "https://control.example").is_ok());
}

#[tokio::test]
async fn claimed_installation_discovers_live_and_beacon_fences_worker_tickets_on_disconnect() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let (tx, mut requests) = tokio::sync::mpsc::unbounded_channel();
    let secret = "private-live-test".repeat(3);
    let expected = format!("Bearer {secret}");
    let target = Router::new().route(
        "/manage",
        post(move |headers: HeaderMap, Json(body): Json<Value>| {
            let expected = expected.clone();
            let tx = tx.clone();
            async move {
                assert!(headers.get("authorization").is_some_and(|h| h == &expected));
                assert!(!headers.contains_key("cookie"));
                let reply = match body["action"].as_str().unwrap() {
                    "create" => json!({
                        "session": { "id": body["id"] },
                        "endpoint": "wss://untrusted.invalid",
                    }),
                    "list" => json!({ "sessions": [] }),
                    "open" => json!({ "url": "https://untrusted.invalid" }),
                    _ => json!({ "ok": true }),
                };
                tx.send(body).unwrap();
                Json(reply)
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, target).await.unwrap() });
    let app = Fixture::with_live(&origin, secret).await;
    let relay = RelayedInstallation::with_app(Router::new(), String::new(), app).await;
    let identity: Value = serde_json::from_slice(
        &tokio::fs::read(
            relay
                .installation
                .config
                .data_dir
                .join("installation-relay/identity.json"),
        )
        .await
        .unwrap(),
    )
    .unwrap();
    let installation = identity["installationId"].as_str().unwrap();
    let token = identity["token"].as_str().unwrap();
    let endpoint = format!("{}/api/relay/{installation}/live", relay.app.url);
    let machine = || relay.app.client.post(&endpoint).bearer_auth(token);
    let (chat, run) = common::chat_run_fixture(&relay.installation, "Show me the app").await;
    let chat_id = chat["id"].as_str().unwrap();
    let active = chat_id.to_owned();
    relay
        .installation
        .store
        .transaction(move |db| {
            db.change_run(
                &active,
                cairn_installation::runs::RunChanges {
                    status: Some(cairn_installation::run_status::RunStatus::Running),
                    ..Default::default()
                },
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let config = relay
        .installation
        .mcps
        .run_configuration(&relay.installation, &run)
        .await
        .unwrap();
    let workspace_token = config["env"]["CAIRN_MCP_RUN_TOKEN"].as_str().unwrap();
    let tools = cairn_installation::project_workspaces::rpc(
        &relay.installation,
        workspace_token,
        "tools/list",
        &json!({}),
    )
    .await
    .unwrap();
    assert!(
        tools["tools"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tool| tool["name"] == "live_session")
    );

    let owner = || {
        relay.owner_request(
            Method::POST,
            &format!("/api/installations/{installation}/api/chats/{chat_id}/live"),
        )
    };

    relay
        .app
        .client
        .get(&endpoint)
        .bearer_auth("wrong")
        .expect_status(StatusCode::UNAUTHORIZED)
        .await;
    relay
        .app
        .client
        .get(&endpoint)
        .bearer_auth(token)
        .expect_status(StatusCode::NO_CONTENT)
        .await;
    let list = json!({ "chatId": chat_id, "action": "list" });
    relay
        .app
        .client
        .post(&endpoint)
        .bearer_auth("wrong")
        .json(&list)
        .expect_status(StatusCode::UNAUTHORIZED)
        .await;
    for forged in [
        json!({ "chatId": chat_id, "action": "list", "scope": "another" }),
        json!({ "chatId": chat_id, "action": "list", "human": true }),
        json!({ "chatId": chat_id, "action": "renew" }),
        json!({ "chatId": chat_id, "action": "list", "ownerId": "other" }),
    ] {
        assert!(
            machine()
                .json(&forged)
                .response_status()
                .await
                .is_client_error()
        );
    }
    assert!(requests.try_recv().is_err());

    let listing = owner().json(&list).response_json().await;
    assert_eq!(listing, json!({ "sessions": [] }));
    let envelope = requests.recv().await.unwrap();
    let scope = envelope["scope"].as_str().unwrap();
    assert_eq!(scope.len(), 64);
    assert!(!envelope.to_string().contains(token));
    assert!(envelope.get("ownerId").is_none());

    let created = machine()
        .json(&json!({
            "action": "create",
            "chatId": chat_id,
            "kind": "browser",
            "title": "Login",
        }))
        .response_json()
        .await;
    let id = created["session"]["id"].as_str().unwrap();
    let command = requests.recv().await.unwrap();
    assert_eq!(command["scope"], scope);
    assert_eq!(command["domain"], "live.example");
    assert_eq!(command["ticket"], created["ticket"]);
    assert_eq!(
        created["endpoint"],
        format!("wss://live.example/connect/{id}")
    );
    assert!(!created.to_string().contains(scope));

    let open = json!({ "chatId": chat_id, "id": id, "action": "open" });
    let response = owner().json(&open).response_json().await;
    let grant = requests.recv().await.unwrap();
    let ticket = grant["ticket"].as_str().unwrap();
    assert_eq!(grant["human"], true);
    assert_ne!(created["ticket"], ticket);
    assert_eq!(
        response["url"],
        format!("https://{id}.live.example/_live/enter#{ticket}")
    );

    relay.app.relay.revoke_access(installation, None);
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let item = requests.recv().await.unwrap();
            assert_eq!(item["scope"], scope);
            assert_eq!(item["id"], id);
            if item["action"] == "stop" {
                break;
            }
        }
    })
    .await
    .unwrap();
    relay.close().await;
    server.abort();
}
