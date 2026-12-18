use super::{ApiError, Service, Value, header, invalid, refused, unavailable};
use axum::http::HeaderMap;
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use jwt_simple::prelude::{
    Duration as JwtDuration, RS256PublicKey, RSAPublicKeyLike, Token, VerificationOptions,
};
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

#[derive(Default)]
pub(super) struct Keys(Mutex<Option<(Instant, Value)>>);

impl Keys {
    async fn get(&self, service: &Service, token: &str) -> Result<RS256PublicKey, ApiError> {
        let metadata = Token::decode_metadata(token).map_err(|_| refused())?;
        let kid = metadata
            .key_id()
            .filter(|kid| kid.len() <= 128)
            .ok_or_else(refused)?;
        let mut cached = self.0.lock().await;
        if cached
            .as_ref()
            .is_none_or(|(time, _)| time.elapsed() >= Duration::from_secs(300))
        {
            let client = reqwest::Client::builder()
                .timeout(Duration::from_secs(3))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| unavailable())?;
            let url = service
                .oauth
                .google_jwks_url
                .as_deref()
                .unwrap_or("https://www.googleapis.com/oauth2/v3/certs");
            let keys = client
                .get(url)
                .send()
                .await
                .map_err(|_| unavailable())?
                .error_for_status()
                .map_err(|_| unavailable())?
                .json()
                .await
                .map_err(|_| unavailable())?;
            *cached = Some((Instant::now(), keys));
        }
        let (_, keys) = cached.as_ref().ok_or_else(unavailable)?;
        let key = keys["keys"]
            .as_array()
            .and_then(|keys| {
                keys.iter()
                    .find(|key| key["kid"] == kid && key["kty"] == "RSA" && key["alg"] == "RS256")
            })
            .ok_or_else(refused)?;
        let n = URL_SAFE_NO_PAD
            .decode(key["n"].as_str().ok_or_else(refused)?)
            .map_err(|_| refused())?;
        let e = URL_SAFE_NO_PAD
            .decode(key["e"].as_str().ok_or_else(refused)?)
            .map_err(|_| refused())?;
        RS256PublicKey::from_components(&n, &e).map_err(|_| refused())
    }
}

pub(super) fn email(value: &str) -> bool {
    value.len() <= 254
        && value == value.to_ascii_lowercase()
        && email_address::EmailAddress::is_valid(value)
}

pub(super) fn resource(value: &str, kind: &str) -> bool {
    let mut segments = value.split('/');
    let component = |value: &str| {
        !value.is_empty()
            && value.len() <= 255
            && value.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(byte, b'-' | b'_' | b'.' | b'~' | b'+' | b'%')
            })
    };
    segments.next() == Some("projects")
        && segments.next().is_some_and(component)
        && segments.next() == Some(kind)
        && segments.next().is_some_and(component)
        && segments.next().is_none()
}

pub(super) fn token(headers: &HeaderMap) -> Result<&str, ApiError> {
    header(headers, "authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|value| !value.is_empty() && value.len() <= 16_384)
        .ok_or_else(refused)
}

pub(super) async fn verify(
    service: &Service,
    token: &str,
    body: &[u8],
    audience: &str,
    mailbox: &str,
    subscription: &str,
    account: &str,
) -> Result<Option<String>, ApiError> {
    let key = service
        .relay
        .webhook_ingress
        .google
        .get(service, token)
        .await?;
    let claims = key
        .verify_token::<Value>(
            token,
            Some(VerificationOptions {
                allowed_issuers: Some(
                    ["https://accounts.google.com", "accounts.google.com"]
                        .into_iter()
                        .map(str::to_owned)
                        .collect(),
                ),
                allowed_audiences: Some([audience.to_owned()].into_iter().collect()),
                time_tolerance: Some(JwtDuration::from_secs(30)),
                ..Default::default()
            }),
        )
        .map_err(|_| refused())?;
    if claims.expires_at.is_none()
        || claims.issued_at.is_none()
        || claims.custom["email_verified"] != true
        || claims.custom["email"] != account
    {
        return Err(refused());
    }
    let body: Value = serde_json::from_slice(body).map_err(|_| invalid())?;
    if body["subscription"] != subscription {
        return Err(refused());
    }
    let id = body["message"]["messageId"]
        .as_str()
        .filter(|id| decimal(id))
        .ok_or_else(invalid)?;
    let data = body["message"]["data"].as_str().ok_or_else(invalid)?;
    let data = URL_SAFE_NO_PAD
        .decode(data.trim_end_matches('='))
        .map_err(|_| invalid())?;
    let gmail: Value = serde_json::from_slice(&data).map_err(|_| invalid())?;
    let addressed_to = gmail["emailAddress"].as_str().ok_or_else(invalid)?;
    if !gmail["historyId"].as_str().is_some_and(decimal) {
        return Err(invalid());
    }
    // Distinct subscriptions can share a Gmail topic. A delivery for another
    // mailbox has passed authentication, but should not verify or wake this source.
    if !addressed_to.eq_ignore_ascii_case(mailbox) {
        return Ok(None);
    }
    // The mailbox cursor advances only when Gmail's history has been read successfully.
    Ok(Some(format!("gmail:{id}")))
}

fn decimal(value: &str) -> bool {
    !value.is_empty() && value.len() <= 32 && value.bytes().all(|byte| byte.is_ascii_digit())
}
