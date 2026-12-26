use crate::common;

use common::TestRequest;

use common::{RelayedInstallation, login};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

#[tokio::test]
async fn access_changes_have_a_private_transactional_audit_without_email_or_credentials() {
    let relay = RelayedInstallation::new(axum::Router::new()).await;
    let app = &relay.app;
    let id = relay.session["installations"][0]["id"].as_str().unwrap();
    let response = relay
        .owner_request(Method::GET, "/api/account/audit")
        .expect_status(StatusCode::OK)
        .await;
    let initial: Value = response.json().await.unwrap();
    assert_eq!(initial["events"][0]["action"], "installation.claimed");
    assert_eq!(initial["events"][0]["installationId"], id);
    let sharing = format!("/api/installations/{id}/sharing");
    let invitation: Value = relay
        .owner_request(Method::POST, &format!("{sharing}/invitations"))
        .json(&json!({ "email": "member@example.test" }))
        .response_json()
        .await;
    let (cookie, session) = login(app, "member@example.test").await;
    app.authenticated(
        &cookie,
        &session,
        Method::POST,
        &format!(
            "/api/account/invitations/{}/accept",
            invitation["id"].as_str().unwrap()
        ),
    )
    .expect_status(StatusCode::NO_CONTENT)
    .await;
    let member_id = session["account"]["id"].as_str().unwrap();
    relay
        .owner_request(Method::DELETE, &format!("{sharing}/members/{member_id}"))
        .expect_status(StatusCode::NO_CONTENT)
        .await;
    relay
        .owner_request(Method::DELETE, &format!("{sharing}/members/{member_id}"))
        .expect_status(StatusCode::NOT_FOUND)
        .await;
    relay
        .owner_request(Method::POST, &format!("/api/installations/{id}/detach"))
        .expect_status(StatusCode::NO_CONTENT)
        .await;
    let audit: Value = relay
        .owner_request(Method::GET, "/api/account/audit")
        .response_json()
        .await;
    let events = audit["events"].as_array().unwrap();
    let actions: Vec<&str> = events
        .iter()
        .map(|event| event["action"].as_str().unwrap())
        .collect();
    assert_eq!(
        actions,
        [
            "installation.detached",
            "member.removed",
            "invitation.accepted",
            "invitation.created",
            "installation.claimed"
        ]
    );
    assert_eq!(events[1]["targetId"], member_id);
    let serialized = serde_json::to_string(&audit).unwrap();
    for secret in [
        "member@example.test",
        "relay-owner@example.test",
        "digest",
        relay.session["csrf"].as_str().unwrap(),
        relay.cookie.split('=').nth(1).unwrap(),
    ] {
        assert!(
            !serialized.contains(secret),
            "audit must contain only access metadata"
        );
    }
    let (stranger_cookie, stranger_session) = login(app, "stranger@example.test").await;
    let foreign: Value = app
        .authenticated(
            &stranger_cookie,
            &stranger_session,
            Method::GET,
            "/api/account/audit",
        )
        .response_json()
        .await;
    assert_eq!(foreign["events"], json!([]));
    app.client
        .get(format!("{}/api/account/audit", app.url))
        .expect_status(StatusCode::UNAUTHORIZED)
        .await;
    relay.close().await;
}

#[tokio::test]
async fn a_member_can_read_their_own_access_history_after_leaving() {
    let relay = RelayedInstallation::new(axum::Router::new()).await;
    let app = &relay.app;
    let id = relay.session["installations"][0]["id"].as_str().unwrap();
    let (cookie, session) = login(app, "member@example.test").await;
    let invitation: Value = relay
        .owner_request(
            Method::POST,
            &format!("/api/installations/{id}/sharing/invitations"),
        )
        .json(&json!({ "email": "member@example.test" }))
        .response_json()
        .await;
    app.authenticated(
        &cookie,
        &session,
        Method::POST,
        &format!(
            "/api/account/invitations/{}/accept",
            invitation["id"].as_str().unwrap()
        ),
    )
    .expect_status(StatusCode::NO_CONTENT)
    .await;
    app.authenticated(
        &cookie,
        &session,
        Method::DELETE,
        &format!("/api/installations/{id}/sharing/membership"),
    )
    .expect_status(StatusCode::NO_CONTENT)
    .await;
    let audit: Value = app
        .authenticated(&cookie, &session, Method::GET, "/api/account/audit")
        .response_json()
        .await;
    let actions: Vec<&str> = audit["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["action"].as_str().unwrap())
        .collect();
    assert_eq!(actions, ["member.left", "invitation.accepted"]);
    relay.close().await;
}

#[tokio::test]
async fn audit_failure_rolls_back_access_changes_and_retention_is_enforced_without_cleanup() {
    let relay = RelayedInstallation::new(axum::Router::new()).await;
    let app = &relay.app;
    let id = relay.session["installations"][0]["id"].as_str().unwrap();
    // Inject a write failure at the external Postgres boundary. Observe only
    // beacon HTTP sharing/audit responses, not persisted implementation state.
    sqlx_core::query::query("ALTER TABLE account_audit ADD CONSTRAINT fixture_failure CHECK (action <> 'invitation.created')")
        .execute(&app.pool).await.unwrap();
    relay
        .owner_request(
            Method::POST,
            &format!("/api/installations/{id}/sharing/invitations"),
        )
        .json(&json!({ "email": "member@example.test" }))
        .expect_status(StatusCode::INTERNAL_SERVER_ERROR)
        .await;
    let sharing: Value = relay
        .owner_request(Method::GET, &format!("/api/installations/{id}/sharing"))
        .response_json()
        .await;
    assert_eq!(sharing["invitations"], json!([]));
    let audit: Value = relay
        .owner_request(Method::GET, "/api/account/audit")
        .response_json()
        .await;
    assert_eq!(audit["events"].as_array().unwrap().len(), 1);
    sqlx_core::query::query("UPDATE account_audit SET created_at = now() - interval '91 days'")
        .execute(&app.pool)
        .await
        .unwrap();
    for clean in [false, true] {
        if clean {
            cairn_beacon::cleanup_expired(&app.pool).await.unwrap();
        }
        let expired: Value = relay
            .owner_request(Method::GET, "/api/account/audit")
            .response_json()
            .await;
        assert_eq!(expired["events"], json!([]));
    }
    relay.close().await;
}
