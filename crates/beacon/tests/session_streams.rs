use crate::common;

use common::TestRequest;

use common::RelayedInstallation;
use reqwest::StatusCode;
use serde_json::json;
use sqlx_core::query::query;
use std::time::Duration;

#[tokio::test]
async fn logout_ends_idle_streams_of_that_session_and_preserves_another_device() {
    let relay = RelayedInstallation::new(axum::Router::new()).await;
    let (other_cookie, other_session) = relay.fresh_owner_session().await;
    let mut revoked = relay.get("/chats/stream").response().await;
    revoked.chunk().await.unwrap().unwrap();
    let mut other = relay
        .app
        .client
        .get(format!("{}/chats/stream", relay.base))
        .header("cookie", &other_cookie)
        .response()
        .await;
    other.chunk().await.unwrap().unwrap();
    relay
        .app
        .client
        .post(format!("{}/api/account/logout", relay.app.url))
        .header("origin", &relay.app.url)
        .header("cookie", &relay.cookie)
        .header("x-csrf-token", relay.session["csrf"].as_str().unwrap())
        .expect_status(StatusCode::NO_CONTENT)
        .await;
    tokio::time::timeout(Duration::from_secs(1), async {
        while let Ok(Some(_)) = revoked.chunk().await {}
    })
    .await
    .expect("logout must close idle streams in other tabs of the same session");
    relay
        .get("/chats")
        .expect_status(StatusCode::UNAUTHORIZED)
        .await;
    relay
        .app
        .client
        .post(format!("{}/chats", relay.base))
        .header("origin", &relay.app.url)
        .header("cookie", &other_cookie)
        .header("x-csrf-token", other_session["csrf"].as_str().unwrap())
        .json(&json!({}))
        .expect_status(StatusCode::OK)
        .await;
    assert!(
        tokio::time::timeout(Duration::from_secs(1), other.chunk())
            .await
            .unwrap()
            .unwrap()
            .is_some()
    );
    drop(other);
    relay.close().await;
}

#[tokio::test]
async fn expiration_ends_idle_streams_without_stopping_the_installation() {
    let relay = RelayedInstallation::new(axum::Router::new()).await;
    query("UPDATE web_sessions SET expires_at = clock_timestamp() + interval '2 seconds'")
        .execute(&relay.app.pool)
        .await
        .unwrap();
    let mut stream = relay.get("/chats/stream").response().await;
    assert_eq!(stream.status(), StatusCode::OK);
    stream.chunk().await.unwrap().unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while let Ok(Some(_)) = stream.chunk().await {}
    })
    .await
    .expect("an idle stream must end when its browser session expires");
    tokio::time::timeout(Duration::from_secs(1), async {
        while relay.get("/chats").response_status().await != StatusCode::UNAUTHORIZED {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the expired session must also lose finite API access");
    let (new_cookie, _) = relay.fresh_owner_session().await;
    relay
        .app
        .client
        .get(format!("{}/chats", relay.base))
        .header("cookie", new_cookie)
        .expect_status(StatusCode::OK)
        .await;
    relay.close().await;
}

#[tokio::test]
async fn revoking_a_login_stops_only_its_pending_dictation() {
    check_pending_dictation(false).await;
}

#[tokio::test]
async fn expiring_a_login_stops_only_its_pending_dictation() {
    check_pending_dictation(true).await;
}

async fn check_pending_dictation(expire: bool) {
    use tokio_util::sync::CancellationToken;

    let started = CancellationToken::new();
    let stopped = CancellationToken::new();
    let release = CancellationToken::new();
    let routes = axum::Router::new().route(
        "/api/chats/voice/dictation",
        axum::routing::post({
            let started = started.clone();
            let stopped = stopped.clone();
            let release = release.clone();
            move || async move {
                // Model a decoder that owns resources until completion or cancellation.
                let _guard = stopped.drop_guard();
                started.cancel();
                release.cancelled().await;
                axum::Json(json!({ "text": "synthetic transcript" }))
            }
        }),
    );
    let relay = RelayedInstallation::new(routes).await;
    let (other_cookie, other_session) = relay.fresh_owner_session().await;
    let dictate = |cookie: &str, session: &serde_json::Value| {
        relay
            .app
            .client
            .post(format!("{}/chats/voice/dictation?test=1", relay.base))
            .header("origin", &relay.app.url)
            .header("cookie", cookie)
            .header("x-csrf-token", session["csrf"].as_str().unwrap())
            .json(&json!({ "action": "transcribe" }))
    };
    if expire {
        query("UPDATE web_sessions SET expires_at = clock_timestamp() + interval '5 seconds' WHERE csrf = $1")
            .bind(other_session["csrf"].as_str().unwrap())
            .execute(&relay.app.pool)
            .await
            .unwrap();
    }
    let pending = tokio::spawn(dictate(&other_cookie, &other_session).send());
    tokio::time::timeout(Duration::from_secs(10), started.cancelled())
        .await
        .expect("the installation must receive the synthetic clip");
    if !expire {
        relay
            .owner_session_request(reqwest::Method::POST, "/api/account/sessions/revoke-others")
            .expect_status(StatusCode::NO_CONTENT)
            .await;
    }
    tokio::time::timeout(Duration::from_secs(10), stopped.cancelled())
        .await
        .expect("revocation must drop the pending decoder before it replies");
    release.cancel();
    let denied = pending.await.unwrap().unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    assert!(
        !denied
            .text()
            .await
            .unwrap()
            .contains("synthetic transcript")
    );

    let active = dictate(&relay.cookie, &relay.session)
        .expect_status(StatusCode::OK)
        .await;
    assert_eq!(
        active.json::<serde_json::Value>().await.unwrap()["text"],
        "synthetic transcript"
    );
    relay.close().await;
}
