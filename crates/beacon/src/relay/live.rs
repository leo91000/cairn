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
use cairn_protocol::live::{Operation, Request};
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

impl Bridge {
    async fn dispatch(
        self: &Arc<Self>,
        tunnel: &Tunnel,
        request: Request,
    ) -> Result<Value, ApiError> {
        let busy = || ApiError::Http(StatusCode::TOO_MANY_REQUESTS, "Live capacity reached");
        let _local = tunnel.live_slots.try_acquire().map_err(|_| busy())?;
        let _global = self.slots.try_acquire().map_err(|_| busy())?;
        let chat = uuid::Uuid::parse_str(&request.chat_id)
            .map_err(|_| invalid())?
            .to_string();

        // Serialize only the typed operation. The owner ID never leaves Beacon.
        let mut command = json!(request.operation);
        command["scope"] = json!(tunnel.live_scope);
        command["chatId"] = json!(chat);
        let result = match request.operation {
            Operation::Create { title, .. } => {
                let id = uuid::Uuid::new_v4().simple().to_string();
                let ticket = random_token();
                command["id"] = json!(id);
                command["domain"] = json!(self.domain);
                command["title"] = title.map_or_else(
                    || command["kind"].clone(),
                    |value| json!(value.chars().take(80).collect::<String>()),
                );
                command["ticket"] = json!(ticket);

                let response = self.call(&command).await?;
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
                let bridge = self.clone();
                tokio::spawn(async move { bridge.maintain(stop, lease).await });
                json!({
                    "session": response["session"],
                    "ticket": ticket,
                    "endpoint": format!("wss://{}/connect/{id}", self.domain),
                })
            }
            Operation::Open { id } | Operation::Share { id } => {
                let ticket = random_token();
                command["human"] = json!(request.owner_id.is_some());
                command["ticket"] = json!(ticket);
                self.call(&command).await?;
                let host = format!("{}.{}", id.as_str(), self.domain);
                json!({
                    "url": format!("https://{host}/_live/enter#{ticket}"),
                })
            }
            Operation::List {}
            | Operation::Frame { .. }
            | Operation::Input { .. }
            | Operation::Stop { .. }
            | Operation::Revoke { .. } => self.call(&command).await?,
        };
        if *tunnel.stop.borrow() {
            return Err(unavailable());
        }
        Ok(result)
    }
}

pub(crate) async fn manage(
    State(service): State<Service>,
    Path(installation): Path<String>,
    headers: HeaderMap,
    Json(input): Json<Request>,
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
    let result = bridge.dispatch(&tunnel, input).await?;
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(result)).into_response())
}
