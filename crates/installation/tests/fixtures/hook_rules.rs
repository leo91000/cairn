//! HTTP requests and plugin events shared by hook-rule integration tests.

use crate::{
    common,
    fixture::{self, Fixture, contribution, support},
};
use axum::{body::Body, http::StatusCode};
use cairn_installation::{
    auth::{InstallationIdentity, InstallationRole},
    config::MAIN_AGENT_ID,
    validation::text,
};
use serde_json::{Value, json};

pub(crate) const OWNER: &str = "fixture-owner";
pub(crate) const MEMBER: &str = "member-account";

impl Fixture {
    pub(crate) async fn get(&self, account: &str, path: &str) -> (StatusCode, Value) {
        self.request(account, "GET", path, Value::Null).await
    }

    pub(crate) async fn post(&self, account: &str, path: &str, body: Value) -> (StatusCode, Value) {
        self.request(account, "POST", path, body).await
    }

    pub(crate) async fn put(&self, account: &str, path: &str, body: Value) -> (StatusCode, Value) {
        self.request(account, "PUT", path, body).await
    }

    pub(crate) async fn delete(&self, account: &str, path: &str) -> (StatusCode, Value) {
        self.request(account, "DELETE", path, Value::Null).await
    }

    pub(crate) async fn request(
        &self,
        account: &str,
        method: &str,
        path: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let app = cairn_installation::http::router(self.s.clone())
            .await
            .unwrap();
        let role = if account == OWNER {
            InstallationRole::Owner
        } else {
            InstallationRole::Member
        };
        let request = common::request(method, path)
            .extension(InstallationIdentity::trusted(role, account))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = common::send(&app, request).await;
        (response.status(), common::read_json(response).await)
    }
}

pub(crate) async fn granted() -> Fixture {
    let f = Fixture::new().await;
    f.set(json!([
        contribution("hook", "message", support()),
        contribution("tool", "grant_probe_post", support()),
    ]))
    .await;
    f
}

/// A conversation the person creates and writes from the app, whose turn their message
/// launched. Returns the conversation and its installation bearer.
pub(crate) async fn person_conversation(f: &Fixture, account: &str) -> (String, String) {
    let (status, chat) = f
        .post(account, "/api/chats", json!({ "agentId": MAIN_AGENT_ID }))
        .await;
    assert_eq!(status, StatusCode::OK, "{chat}");
    let chat = text(&chat, "id").to_owned();
    let (status, sent) = f
        .post(
            account,
            &format!("/api/chats/{chat}/messages"),
            json!({ "id": cairn_installation::config::id(), "text": "Write my support rule." }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    let bearer = fixture::running_conversation(&f.s, &chat).await;
    (chat, bearer)
}

pub(crate) async fn relay_grant(f: &Fixture, account: &str, scopes: &[&str]) -> String {
    let token = common::relay_fixture::grant(&f.s, scopes).await;
    f.s.store
        .set(
            &format!("test-relay:{}", cairn_installation::auth::digest(&token)),
            json!({ "account": account, "scopes": scopes }),
            None,
        )
        .await
        .unwrap();
    token
}

/// Queue without waking the engine. Conversation tests tick it explicitly.
/// The engine tests also exercise notification and polling separately.
pub(crate) async fn queue_on(f: &Fixture, instance_id: &str, external: &str, payload: Value) {
    let instance =
        f.s.store
            .plugin_instance(instance_id)
            .await
            .unwrap()
            .unwrap();
    let package = cairn_installation::plugins::registry::active(&f.s, &instance.plugin_id)
        .await
        .unwrap();
    let external = external.to_owned();
    f.s.store
        .transaction(move |db| {
            db.0.execute(
                "INSERT INTO plugin_hook_events VALUES(?1,?2,?3,?4,?5,'message',?6,?7)",
                rusqlite::params![
                    format!("queued-{external}"),
                    instance.id,
                    instance.revision,
                    package.digest,
                    external,
                    payload.to_string(),
                    cairn_installation::config::now(),
                ],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

pub(crate) fn mcp_result(response: &Value) -> &Value {
    &response["result"]["structuredContent"]["result"]
}
