use crate::common;

use common::TestRequest;

use common::{RelayedInstallation, login};
use reqwest::StatusCode;
use serde_json::json;
use sqlx_core::query::query;
use std::time::Duration;

#[tokio::test]
async fn logout_ends_idle_streams_of_that_session_and_preserves_another_device() {
    let relay = RelayedInstallation::new(axum::Router::new()).await;
    query("UPDATE account_rate_limits SET resets_at = now() - interval '1 second' WHERE key LIKE 'email:%'")
        .execute(&relay.app.pool).await.unwrap();
    let (other_cookie, other_session) = login(&relay.app, "relay-owner@example.test").await;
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
    query("UPDATE account_rate_limits SET resets_at = now() - interval '1 second' WHERE key LIKE 'email:%'")
        .execute(&relay.app.pool).await.unwrap();
    let (new_cookie, _) = login(&relay.app, "relay-owner@example.test").await;
    relay
        .app
        .client
        .get(format!("{}/chats", relay.base))
        .header("cookie", new_cookie)
        .expect_status(StatusCode::OK)
        .await;
    relay.close().await;
}
