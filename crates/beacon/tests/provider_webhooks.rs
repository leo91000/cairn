mod common;

use cairn_installation::{config::now, plugins::connections::Connection};
use common::{Fixture, RelayedInstallation};
use reqwest::StatusCode;
use ring::hmac;
use serde_json::{Value, json};
use sqlx_core::query_as::query_as;
use std::time::Duration;

fn use_plugin_worker(relay: &RelayedInstallation) {
    let worker = std::env::var_os("CAIRN_TEST_CODE_WORKER").map_or_else(
        || {
            std::env::current_exe()
                .unwrap()
                .parent()
                .unwrap()
                .parent()
                .unwrap()
                .join("cairn")
        },
        std::path::PathBuf::from,
    );
    relay.installation.plugins.use_worker(worker);
}

#[tokio::test]
async fn signed_github_deliveries_are_durable_across_a_relay_reconnect() {
    let app = Fixture::with_webhooks(cairn_beacon::OAuthProviders::default()).await;
    let relay = RelayedInstallation::with_app(axum::Router::new(), String::new(), app).await;
    use_plugin_worker(&relay);
    let action = |instance: &str, action: &str, repository: &str| {
        relay
            .app
            .client
            .post(format!(
                "{}/plugins/github/connections/{instance}/actions",
                relay.base
            ))
            .header("origin", &relay.app.url)
            .header("cookie", &relay.cookie)
            .header("x-csrf-token", relay.session["csrf"].as_str().unwrap())
            .json(&json!({"action":action,"payload":{"repository":repository},"values":{}}))
    };
    let connection = Connection {
        enabled: true,
        name: "Webhook fixture".into(),
        revision: uuid::Uuid::new_v4().to_string(),
        ..Connection::draft(
            &uuid::Uuid::new_v4().to_string(),
            "github",
            json!({"watchRepositories":["octo/app","octo/other"]}),
            Vec::new(),
        )
    };
    let mut paused = connection.clone();
    paused.enabled = false;
    relay
        .installation
        .store
        .transaction(move |db| db.save_plugin_instance(&paused))
        .await
        .unwrap();
    let unavailable = action(&connection.id, "show-webhook-secret", "octo/app")
        .send()
        .await
        .unwrap();
    assert_eq!(unavailable.status(), StatusCode::CONFLICT);
    let saved = connection.clone();
    relay
        .installation
        .store
        .transaction(move |db| db.save_plugin_instance(&saved))
        .await
        .unwrap();
    let response = action(&connection.id, "show-webhook-secret", "octo/app")
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let result: Value = response.json().await.unwrap();
    assert_eq!(result["view"][0]["text"], "Webhook URL");
    assert_eq!(result["view"][1]["type"], "code");
    assert_eq!(result["view"][2]["text"], "Signing secret");
    let secret = result["view"][3]["text"].as_str().unwrap().to_owned();
    let refreshed = action(&connection.id, "refresh-webhook-status", "octo/app")
        .send()
        .await
        .unwrap();
    assert_eq!(refreshed.status(), StatusCode::OK);
    let panel: Value = refreshed.json().await.unwrap();
    assert!(panel["view"].is_array());
    assert!(!panel["view"].to_string().contains(&secret));

    let other = action(&connection.id, "show-webhook-secret", "octo/other")
        .send()
        .await
        .unwrap();
    assert_eq!(other.status(), StatusCode::OK);
    let other: Value = other.json().await.unwrap();
    let other_secret = other["view"][3]["text"].as_str().unwrap();
    assert!(
        other_secret != secret,
        "each repository needs its own secret"
    );
    let other_url = other["view"][1]["text"].as_str().unwrap();
    let other_body =
        json!({"repository":{"full_name":"octo/other"},"ref":"refs/heads/main","commits":[],"head_commit":{"message":"x".repeat(8_000_000)}})
            .to_string();
    let other_signature = format!(
        "sha256={}",
        hex::encode(hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, other_secret.as_bytes()),
            other_body.as_bytes()
        ))
    );
    let url = result["view"][1]["text"].as_str().unwrap().to_owned();
    let delivery_id = uuid::Uuid::new_v4().to_string();
    let body = json!({"repository":{"full_name":"Octo/App"},"ref":"refs/heads/main","after":"a".repeat(40),
        "commits":[{"id":"a".repeat(40),"message":"private commit message","unknown":"excluded"}],
        "sender":{"login":"ada","email":"excluded@example.test"}}).to_string();
    let signature = format!(
        "sha256={}",
        hex::encode(hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()),
            body.as_bytes()
        ))
    );
    let send_delivery = |delivery_id: &str, signature: &str| {
        relay
            .app
            .client
            .post(&url)
            .header("x-github-event", "push")
            .header("x-github-delivery", delivery_id)
            .header("x-hub-signature-256", signature)
            .body(body.clone())
    };
    let send = |signature: &str| send_delivery(&delivery_id, signature);

    // The normal owner relay cannot submit a maintenance delivery.
    let injected = relay
        .app
        .client
        .post(format!("{}/provider-webhooks/deliver", relay.base))
        .header("origin", &relay.app.url)
        .header("cookie", &relay.cookie)
        .header("x-csrf-token", relay.session["csrf"].as_str().unwrap())
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(injected.status(), StatusCode::FORBIDDEN);

    relay.stop.cancel();
    tokio::time::timeout(Duration::from_secs(10), async {
        while relay.get("/chats").send().await.unwrap().status() != StatusCode::SERVICE_UNAVAILABLE
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        send("sha256=bad").send().await.unwrap().status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        send(&signature).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        send(&signature).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    sqlx_core::query::query(
        "UPDATE provider_webhook_deliveries SET accepted_at = now() - interval '23 hours 59 minutes 10 seconds'",
    )
    .execute(&relay.app.pool)
    .await
    .unwrap();
    cairn_beacon::cleanup_provider_webhooks(&relay.app.pool)
        .await
        .unwrap();
    let (still_pending,): (bool,) = query_as(
        "SELECT EXISTS (SELECT 1 FROM provider_webhook_deliveries WHERE payload IS NOT NULL)",
    )
    .fetch_one(&relay.app.pool)
    .await
    .unwrap();
    assert!(
        still_pending,
        "cleanup must leave a pending event deliverable during its last minute"
    );
    sqlx_core::query::query(
        "UPDATE provider_webhook_deliveries SET accepted_at = now() - interval '25 hours'",
    )
    .execute(&relay.app.pool)
    .await
    .unwrap();
    assert_eq!(
        send(&signature).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    let (fresh,): (bool,) = query_as(
        "SELECT accepted_at > now() - interval '1 minute' FROM provider_webhook_deliveries",
    )
    .fetch_one(&relay.app.pool)
    .await
    .unwrap();
    assert!(fresh, "an expired receipt must allow a provider replay");
    let pending: (i64, Option<Vec<u8>>) =
        query_as("SELECT count(*), (array_agg(payload))[1] FROM provider_webhook_deliveries")
            .fetch_one(&relay.app.pool)
            .await
            .unwrap();
    assert_eq!(pending.0, 1);
    let encrypted = pending.1.unwrap();
    assert!(!String::from_utf8_lossy(&encrypted).contains("private commit message"));

    sqlx_core::query::query(
        "INSERT INTO provider_webhook_deliveries (installation_id, source_id, delivery_id, payload)
         SELECT installation_id, source_id, 'fixture-full-' || n::text, payload
         FROM provider_webhook_deliveries CROSS JOIN generate_series(1, 63) AS n
         WHERE delivery_id = $1",
    )
    .bind(format!("github:{delivery_id}"))
    .execute(&relay.app.pool)
    .await
    .unwrap();
    assert_eq!(
        send_delivery(&uuid::Uuid::new_v4().to_string(), &signature)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::SERVICE_UNAVAILABLE,
        "an offline repository cannot fill the whole installation's durable queue"
    );
    assert_eq!(
        send(&signature).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );

    let blocked_source = url.rsplit('/').nth(1).unwrap().to_owned();
    let first = connection.clone();
    relay
        .installation
        .store
        .transaction(move |db| {
            for count in 0..32 {
                db.save_plugin_event(&cairn_installation::plugins::queues::Event {
                    id: format!("full-{count}"),
                    instance_id: first.id.clone(),
                    revision: first.revision.clone(),
                    name: "provider-webhook".into(),
                    payload: json!({"sourceId":blocked_source}),
                    author_id: None,
                    attempts: 0,
                    created_at: now(),
                    next_attempt_at: now(),
                })?;
            }
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(
        relay
            .app
            .client
            .post(other_url)
            .header("x-github-event", "push")
            .header("x-github-delivery", uuid::Uuid::new_v4().to_string())
            .header("x-hub-signature-256", other_signature)
            .body(other_body)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    sqlx_core::query::query(
        "DELETE FROM provider_webhook_deliveries WHERE delivery_id LIKE 'fixture-full-%'",
    )
    .execute(&relay.app.pool)
    .await
    .unwrap();

    let stop = tokio_util::sync::CancellationToken::new();
    let after_reconnect = tokio::spawn(cairn_installation::relay::connect_with_direct(
        relay
            .installation
            .config
            .data_dir
            .join("installation-relay"),
        relay.router.clone(),
        relay.installation.clone(),
        stop.clone(),
        cairn_installation::direct::DirectConnections::default(),
    ));
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if relay
                .installation
                .store
                .plugin_events(&connection.id, now())
                .await
                .unwrap()
                .iter()
                .any(|event| event.payload["repository"] == "octo/other")
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a backed-up repository must not hold up another repository on the same connection");
    // A branch update or retargeting is a rule event; other edits only hint CI.
    let hint =
        json!({"repository":{"full_name":"Octo/App"},"action":"ready_for_review","number":42})
            .to_string();
    let hint_signature = format!(
        "sha256={}",
        hex::encode(hmac::sign(
            &hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes()),
            hint.as_bytes()
        ))
    );
    let hint_id = uuid::Uuid::new_v4().to_string();
    assert_eq!(
        relay
            .app
            .client
            .post(&url)
            .header("x-github-event", "pull_request")
            .header("x-github-delivery", &hint_id)
            .header("x-hub-signature-256", hint_signature)
            .body(hint)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    tokio::time::timeout(Duration::from_secs(8), async {
        loop {
            let (cleared,): (bool,) = query_as(
                "SELECT payload IS NULL FROM provider_webhook_deliveries WHERE delivery_id=$1",
            )
            .bind(format!("github:{hint_id}:ci"))
            .fetch_one(&relay.app.pool)
            .await
            .unwrap();
            if cleared {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("a check hint must pass earlier rule events for the same repository");
    let (rule_copy,): (i64,) =
        query_as("SELECT count(*) FROM provider_webhook_deliveries WHERE delivery_id=$1")
            .bind(format!("github:{hint_id}"))
            .fetch_one(&relay.app.pool)
            .await
            .unwrap();
    assert_eq!(
        rule_copy, 0,
        "a CI-only PR event does not occupy the rule queue"
    );
    let first = connection.id.clone();
    relay
        .installation
        .store
        .transaction(move |db| {
            db.0.execute(
                "DELETE FROM plugin_events WHERE instance_id=?1 AND id LIKE 'full-%'",
                [&first],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let events = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let events = relay
                .installation
                .store
                .plugin_events(&connection.id, now())
                .await
                .unwrap();
            let (pending,): (i64,) = query_as(
                "SELECT count(*) FROM provider_webhook_deliveries WHERE payload IS NOT NULL",
            )
            .fetch_one(&relay.app.pool)
            .await
            .unwrap();
            if !events.is_empty() && pending == 0 {
                break events;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(events.len(), 2);
    let first = events
        .iter()
        .find(|event| event.payload["repository"] == "Octo/App")
        .unwrap();
    assert!(first.payload["payload"]["receivedAt"].as_u64().is_some());
    assert_eq!(
        first.payload["payload"]["commits"][0]["message"],
        "private commit message"
    );
    assert!(
        first.payload["payload"]["commits"][0]
            .get("unknown")
            .is_none()
    );
    assert!(first.payload["payload"]["sender"].get("email").is_none());
    // A successful DB commit can outlive an HTTP acknowledgement. Inject its
    // encrypted row without notifying the tunnel and wait for the idle rescan.
    tokio::time::sleep(Duration::from_millis(200)).await;
    sqlx_core::query::query("UPDATE provider_webhook_deliveries SET payload = $1, next_attempt_at = now() WHERE delivery_id = $2")
        .bind(encrypted).bind(format!("github:{delivery_id}"))
        .execute(&relay.app.pool).await.unwrap();
    tokio::time::timeout(Duration::from_secs(80), async {
        loop {
            let (pending,): (i64,) = query_as(
                "SELECT count(*) FROM provider_webhook_deliveries WHERE payload IS NOT NULL",
            )
            .fetch_one(&relay.app.pool)
            .await
            .unwrap();
            if pending == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("an idle tunnel must recover a committed database row without an ingress notification");
    assert_eq!(
        send(&signature).send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        relay
            .installation
            .store
            .plugin_events(&connection.id, now())
            .await
            .unwrap()
            .len(),
        2
    );
    stop.cancel();
    after_reconnect.await.unwrap().unwrap();
    relay.close().await;
}

#[tokio::test]
async fn a_reclaimed_installation_cannot_register_a_previous_owners_webhook() {
    use cairn_protocol::provider_webhooks::{Provider, Source};

    let app = Fixture::with_webhooks(cairn_beacon::OAuthProviders::default()).await;
    let relay = RelayedInstallation::with_app(axum::Router::new(), String::new(), app).await;
    let installation = relay.session["installations"][0]["id"].as_str().unwrap();
    let previous_owner = relay.session["account"]["id"].as_str().unwrap();
    let (_, account) = common::login(&relay.app, "new-webhook-owner@example.test").await;
    let new_owner = account["account"]["id"].as_str().unwrap();
    let token = "b".repeat(64);
    // Model the row written by a completed device reclaim while the installation
    // still has its previous owner's plugin settings and encrypted secrets.
    sqlx_core::query::query(
        "UPDATE installations SET owner_id = $1, token_digest = $2 WHERE id = $3",
    )
    .bind(new_owner)
    .bind(cairn_installation::auth::hex_digest(&token))
    .bind(installation)
    .execute(&relay.app.pool)
    .await
    .unwrap();
    let sync = format!(
        "{}/api/relay/{installation}/provider-webhooks",
        relay.app.url
    );
    let source_id = uuid::Uuid::new_v4().to_string();
    let mut source = Source {
        source_id: source_id.clone(),
        connection_id: uuid::Uuid::new_v4().to_string(),
        owner_access_id: format!("owner:{installation}:{previous_owner}"),
        provider: Provider::Github {
            secret: "s".repeat(43),
            repository: "octo/app".into(),
        },
    };
    let register = |source: &Source| {
        relay
            .app
            .client
            .put(&sync)
            .bearer_auth(&token)
            .json(&[source])
    };
    let response = register(&source).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response: Value = response.json().await.unwrap();
    assert_eq!(response[&source_id]["invalid"], true);
    let (registered,): (i64,) =
        query_as("SELECT count(*) FROM provider_webhook_sources WHERE installation_id = $1")
            .bind(installation)
            .fetch_one(&relay.app.pool)
            .await
            .unwrap();
    assert_eq!(registered, 0);
    source.owner_access_id = format!("owner:{installation}:{new_owner}");
    source.provider = Provider::Github {
        secret: "n".repeat(43),
        repository: "octo/app".into(),
    };
    let response = register(&source).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let response: Value = response.json().await.unwrap();
    assert_eq!(response[&source_id]["invalid"], false);
    relay.close().await;
}

#[tokio::test]
async fn pubsub_binds_the_google_identity_audience_subscription_and_mailbox() {
    use axum::{Json, Router, routing::get};
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use jwt_simple::prelude::*;

    let key = RS256KeyPair::generate(2048)
        .unwrap()
        .with_key_id("fixture-pubsub-key");
    let components = key.public_key().to_components();
    let keys = json!({"keys":[{"kid":"fixture-pubsub-key","kty":"RSA","alg":"RS256",
        "n":URL_SAFE_NO_PAD.encode(components.n),"e":URL_SAFE_NO_PAD.encode(components.e)}]});
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let key_url = format!("http://{}/keys", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().route(
                "/keys",
                get(move || {
                    let keys = keys.clone();
                    async { Json(keys) }
                }),
            ),
        )
        .await
        .unwrap();
    });
    let app = Fixture::with_webhooks(cairn_beacon::OAuthProviders {
        google_jwks_url: Some(key_url),
        ..Default::default()
    })
    .await;
    let relay = RelayedInstallation::with_app(Router::new(), String::new(), app).await;
    use_plugin_worker(&relay);
    let subscription = "projects/fixture/subscriptions/mail";
    let account = "push@fixture.iam.gserviceaccount.com";
    let (_, installation) =
        cairn_installation::relay::beacon_address(&relay.installation.config.data_dir)
            .await
            .unwrap()
            .unwrap();
    let (owner,): (String,) = query_as("SELECT owner_id FROM installations WHERE id = $1")
        .bind(&installation)
        .fetch_one(&relay.app.pool)
        .await
        .unwrap();
    let connection = Connection {
        enabled: true,
        owner_access_id: Some(format!("owner:{installation}:{owner}")),
        name: "Webhook fixture".into(),
        revision: uuid::Uuid::new_v4().to_string(),
        ..Connection::draft(
            &uuid::Uuid::new_v4().to_string(),
            "gmail",
            json!({
                "email":"recipient@example.test","watchMail":true,"pushTopic":"projects/fixture/topics/mail",
                "pushSubscription":subscription,"pushServiceAccount":account,
            }),
            Vec::new(),
        )
    };
    let saved = connection.clone();
    relay
        .installation
        .store
        .transaction(move |db| db.save_plugin_instance(&saved))
        .await
        .unwrap();
    let refreshed = relay
        .app
        .client
        .post(format!(
            "{}/plugins/gmail/connections/{}/actions",
            relay.base, connection.id
        ))
        .header("origin", &relay.app.url)
        .header("cookie", &relay.cookie)
        .header("x-csrf-token", relay.session["csrf"].as_str().unwrap())
        .json(&json!({"action":"refresh-webhook-status","values":{}}))
        .send()
        .await
        .unwrap();
    assert_eq!(refreshed.status(), StatusCode::OK);
    let panel: Value = refreshed.json().await.unwrap();
    let section = panel["view"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["title"] == "Webhook for rules")
        .unwrap();
    assert_eq!(section["children"][0]["text"], "Webhook URL");
    assert_eq!(section["children"][1]["type"], "code");
    let endpoint = reqwest::Url::parse(section["children"][1]["text"].as_str().unwrap()).unwrap();
    assert!(
        endpoint
            .path()
            .starts_with(&format!("/api/provider-webhooks/{installation}/"))
    );
    let url = format!("{}{}", relay.app.url, endpoint.path());
    let sign = |email: &str, audience: &str| {
        key.sign(
            Claims::with_custom_claims(
                json!({"email":email,"email_verified":true}),
                jwt_simple::prelude::Duration::from_secs(60),
            )
            .with_issuer("https://accounts.google.com")
            .with_audience(audience),
        )
        .unwrap()
    };
    let send = |auth: String, mailbox: &str, sub: &str| {
        relay.app.client.post(&url).bearer_auth(auth).json(&json!({
            "subscription":sub,"message":{"messageId":"1256","data":URL_SAFE_NO_PAD.encode(json!({
                "emailAddress":mailbox,"historyId":"18446744073709551615"
            }).to_string())},
        }))
    };
    for (token, mailbox, sub) in [
        (
            sign(account, "https://bad.example.test/"),
            "recipient@example.test",
            subscription,
        ),
        (
            sign("other@fixture.iam.gserviceaccount.com", &url),
            "recipient@example.test",
            subscription,
        ),
        (
            sign(account, &url),
            "recipient@example.test",
            "projects/fixture/subscriptions/other",
        ),
    ] {
        assert_eq!(
            send(token, mailbox, sub).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
    }
    assert_eq!(
        send(sign(account, &url), "other@example.test", subscription)
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::NO_CONTENT
    );
    let (other_work,): (i64,) = query_as("SELECT count(*) FROM provider_webhook_deliveries")
        .fetch_one(&relay.app.pool)
        .await
        .unwrap();
    assert_eq!(
        other_work, 0,
        "an authenticated shared-topic notification for another mailbox must not create work"
    );
    let (verified,): (i64,) = query_as(
        "SELECT count(*) FROM provider_webhook_sources WHERE cardinality(verified_scopes) > 0",
    )
    .fetch_one(&relay.app.pool)
    .await
    .unwrap();
    assert_eq!(
        verified, 0,
        "another mailbox must not verify this signed source"
    );
    let valid = || send(sign(account, &url), "recipient@example.test", subscription);
    assert_eq!(
        valid().send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    assert_eq!(
        valid().send().await.unwrap().status(),
        StatusCode::NO_CONTENT
    );
    let queued = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        loop {
            let events = relay
                .installation
                .store
                .plugin_events(&connection.id, now())
                .await
                .unwrap();
            if events.iter().any(|event| event.name == "provider-webhook") {
                break events;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let events = queued
        .iter()
        .filter(|event| event.name == "provider-webhook")
        .collect::<Vec<_>>();
    assert_eq!(events.len(), 1);
    assert!(events[0].payload.get("historyId").is_none());
    assert!(events[0].payload.get("emailAddress").is_none());
    relay.close().await;
    server.abort();
}
