//! Beacon owns Live names, admission, tickets and leases. The isolated relay
//! sees an opaque tunnel generation, never a machine token or account cookie.
use super::{Relay, Tunnel};
use crate::{ApiError, Service, digest, random_token};
use axum::{
    Json,
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx_core::query_as::query_as;
use std::{sync::Arc, time::Duration};
use tokio::sync::{Semaphore, watch};
use url::Url;

pub(super) struct Bridge {
    domain: String,
    endpoint: Url,
    key: String,
    client: reqwest::Client,
    slots: Semaphore,
}

impl Relay {
    /// Configure once per Beacon. The private control endpoint must not be
    /// reachable through the public wildcard serving installation content.
    pub fn with_live(
        mut self,
        beacon: &Url,
        domain: &str,
        origin: &str,
        key: String,
    ) -> Result<Self, &'static str> {
        let host = beacon
            .host_str()
            .ok_or("Missing Beacon host")?
            .trim_end_matches('.');
        if domain.len() > 215
            || !domain.contains('.')
            || domain.split('.').any(|label| {
                label.is_empty()
                    || label.len() > 63
                    || label.starts_with('-')
                    || label.ends_with('-')
                    || !label
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            })
            || domain.parse::<std::net::IpAddr>().is_ok()
            || domain
                .rsplit('.')
                .next()
                .is_none_or(|tld| !tld.bytes().any(|byte| byte.is_ascii_lowercase()))
            || domain == host
            || host.ends_with(&format!(".{domain}"))
            || domain.ends_with(&format!(".{host}"))
        {
            return Err("Use a separate Live DNS domain");
        }
        let mut endpoint = Url::parse(origin).map_err(|_| "Invalid Live control origin")?;
        let local = matches!(
            endpoint.host_str(),
            Some("127.0.0.1" | "[::1]" | "localhost")
        );
        if !(endpoint.scheme() == "https" || local && endpoint.scheme() == "http")
            || !endpoint.username().is_empty()
            || endpoint.password().is_some()
            || endpoint.query().is_some()
            || endpoint.fragment().is_some()
            || endpoint.path() != "/"
            || endpoint.host_str().is_none_or(|name| {
                let name = name.trim_end_matches('.');
                name == domain || name.ends_with(&format!(".{domain}"))
            })
            || key.len() < 32
            || !key.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err("Invalid Live control origin or key");
        }
        endpoint.set_path("/manage");
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(8))
            .build()
            .map_err(|_| "Live client unavailable")?;
        self.live = Some(Arc::new(Bridge {
            domain: domain.to_owned(),
            endpoint,
            key,
            client,
            slots: Semaphore::new(64),
        }));
        Ok(self)
    }
}

fn unavailable() -> ApiError {
    ApiError::Http(StatusCode::SERVICE_UNAVAILABLE, "Live unavailable")
}

fn invalid() -> ApiError {
    ApiError::Http(StatusCode::BAD_REQUEST, "Invalid Live request")
}

impl Bridge {
    async fn call(&self, body: &Value) -> Result<Value, ApiError> {
        let response = self
            .client
            .post(self.endpoint.clone())
            .bearer_auth(&self.key)
            .json(body)
            .send()
            .await
            .map_err(|_| unavailable())?;
        match response.status().as_u16() {
            200 => {}
            400 => return Err(invalid()),
            403 => return Err(ApiError::Http(StatusCode::FORBIDDEN, "Live access refused")),
            404 => {
                return Err(ApiError::Http(
                    StatusCode::NOT_FOUND,
                    "Live session expired",
                ));
            }
            409 => {
                return Err(ApiError::Http(
                    StatusCode::CONFLICT,
                    "Live control unavailable",
                ));
            }
            429 => {
                return Err(ApiError::Http(
                    StatusCode::TOO_MANY_REQUESTS,
                    "Live capacity reached",
                ));
            }
            _ => return Err(unavailable()),
        }
        if response
            .content_length()
            .is_none_or(|size| size > 1_048_576)
        {
            return Err(unavailable());
        }
        response.json().await.map_err(|_| unavailable())
    }

    // One lease per successfully created session. An abrupt Beacon loss is
    // bounded by the relay's own monotonic deadline, even without a stop frame.
    async fn maintain(&self, mut stopped: watch::Receiver<bool>, mut command: Value) {
        let mut last_renewal = tokio::time::Instant::now();
        while !*stopped.borrow() {
            tokio::select! {
                _ = stopped.changed() => break,
                () = tokio::time::sleep(Duration::from_secs(10)) => {}
            }
            if *stopped.borrow() {
                break;
            }
            let renewed = tokio::select! {
                _ = stopped.changed() => break,
                result = self.call(&command) => result,
            };
            match renewed {
                Ok(_) => last_renewal = tokio::time::Instant::now(),
                Err(ApiError::Http(StatusCode::NOT_FOUND, _)) => return,
                Err(_) if last_renewal.elapsed() >= Duration::from_secs(30) => break,
                Err(_) => {}
            }
        }

        command["action"] = json!("stop");
        let _ = self.call(&command).await;
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Command {
    chat_id: String,
    action: String,
    id: Option<String>,
    kind: Option<String>,
    title: Option<String>,
    owner_id: Option<String>,
    event: Option<Value>,
}

async fn authorize(
    service: &Service,
    installation: &str,
    headers: &HeaderMap,
) -> Result<(String, Arc<Tunnel>), ApiError> {
    let denied = || ApiError::Http(StatusCode::UNAUTHORIZED, "Invalid installation identity");
    let token = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.strip_prefix("Bearer "))
        .filter(|s| !s.is_empty())
        .ok_or_else(denied)?;
    // Pin the generation before the database read. A concurrent detach or
    // rotation cannot switch the request onto the replacement connection.
    let tunnel = service
        .relay
        .connections
        .lock()
        .unwrap()
        .get(installation)
        .cloned()
        .ok_or_else(denied)?;
    let (owner,): (String,) = query_as(
        "SELECT owner_id FROM installations WHERE id = $1 AND token_digest = $2 AND owner_id IS NOT NULL",
    )
    .bind(installation)
    .bind(digest(token))
    .fetch_optional(&service.pool)
    .await?
    .ok_or_else(denied)?;
    if *tunnel.stop.borrow() || tunnel.commands.is_closed() {
        return Err(denied());
    }
    Ok((owner, tunnel))
}

pub(crate) async fn available(
    State(service): State<Service>,
    Path(installation): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    authorize(&service, &installation, &headers).await?;
    Ok(if service.relay.live.is_some() {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::NOT_FOUND
    })
}

pub(crate) async fn manage(
    State(service): State<Service>,
    Path(installation): Path<String>,
    headers: HeaderMap,
    Json(input): Json<Command>,
) -> Result<Response, ApiError> {
    let (owner, tunnel) = authorize(&service, &installation, &headers).await?;
    if input.owner_id.as_ref().is_some_and(|id| id != &owner) {
        return Err(ApiError::Http(StatusCode::FORBIDDEN, "Live owner changed"));
    }
    let bridge = service
        .relay
        .live
        .as_ref()
        .ok_or(ApiError::Http(StatusCode::NOT_IMPLEMENTED, "Live disabled"))?;
    let busy = || ApiError::Http(StatusCode::TOO_MANY_REQUESTS, "Live capacity reached");
    let _local = tunnel.live_slots.try_acquire().map_err(|_| busy())?;
    let _global = bridge.slots.try_acquire().map_err(|_| busy())?;
    let chat = uuid::Uuid::parse_str(&input.chat_id)
        .map_err(|_| invalid())?
        .to_string();
    let action = input.action.as_str();
    let mut command = json!({
        "action": action,
        "scope": tunnel.live_scope,
        "chatId": chat,
    });
    let id = match action {
        "create" => uuid::Uuid::new_v4().simple().to_string(),
        "list" => String::new(),
        "open" | "share" | "stop" | "revoke" | "input" | "frame" => input
            .id
            .filter(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or_else(invalid)?,
        _ => return Err(invalid()),
    };
    let ticket = random_token();
    if action != "list" {
        command["id"] = json!(id);
    }
    match action {
        "create" => {
            let kind = input.kind.as_deref().ok_or_else(invalid)?;
            if !matches!(kind, "web" | "browser" | "nodeBrowser" | "android") {
                return Err(invalid());
            }
            command["domain"] = json!(bridge.domain);
            command["kind"] = json!(kind);
            command["title"] = json!(
                input
                    .title
                    .as_deref()
                    .unwrap_or(kind)
                    .chars()
                    .take(80)
                    .collect::<String>()
            );
            command["ticket"] = json!(ticket);
        }
        "open" | "share" => {
            command["human"] = json!(input.owner_id.is_some());
            command["ticket"] = json!(ticket);
        }
        "input" => {
            command["event"] = input.event.filter(Value::is_object).ok_or_else(invalid)?;
        }
        _ => {}
    }
    let response = bridge.call(&command).await?;
    let result = match action {
        "create" => {
            if response["session"]["id"] != id {
                return Err(unavailable());
            }
            let lease = json!({
                "action": "renew",
                "scope": tunnel.live_scope,
                "chatId": chat,
                "id": id,
            });
            let stop = tunnel.stop.subscribe();
            let bridge = bridge.clone();
            let endpoint = format!("wss://{}/connect/{id}", bridge.domain);
            tokio::spawn(async move { bridge.maintain(stop, lease).await });
            json!({
                "session": response["session"],
                "ticket": ticket,
                "endpoint": endpoint,
            })
        }
        "open" | "share" => json!({
            "url": format!("https://{id}.{}/_live/enter#{ticket}", bridge.domain),
        }),
        _ => response,
    };
    if *tunnel.stop.borrow() {
        return Err(unavailable());
    }
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)).into_response())
}
