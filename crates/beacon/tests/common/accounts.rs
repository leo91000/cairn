use super::{Fixture, TestRequest};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

impl Fixture {
    pub async fn accept_browser_invitation(
        &self,
        cookie: &str,
        session: &Value,
        invitation: &Value,
    ) {
        self.authenticated(
            cookie,
            session,
            Method::POST,
            &format!(
                "/api/account/invitations/{}/accept",
                invitation["id"].as_str().unwrap()
            ),
        )
        .expect_status(StatusCode::NO_CONTENT)
        .await;
    }

    pub async fn cookie_session(&self, cookie: &str) -> Value {
        self.client
            .get(format!("{}/api/account/session", self.url))
            .header("cookie", cookie)
            .response_json()
            .await
    }

    pub async fn accept_session_invitation(
        &self,
        cookie: &str,
        session: &Value,
        invitation: &Value,
    ) {
        self.session_request(
            cookie,
            session,
            Method::POST,
            &format!(
                "/api/account/invitations/{}/accept",
                invitation["id"].as_str().unwrap()
            ),
        )
        .expect_status(StatusCode::NO_CONTENT)
        .await;
    }
}

pub async fn assert_old_proof_refused(app: &Fixture, identity: &Value) {
    let response = app
        .post(
            "/api/relay/device-claim/start",
            json!({
                "name": "Old proof",
                "protocol": cairn_protocol::PROTOCOL_VERSION,
                "identity": identity,
            }),
        )
        .await;
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}
