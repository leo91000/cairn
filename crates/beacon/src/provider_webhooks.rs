//! Authenticated provider ingress. Only bounded rule data reaches the durable queue.
mod github;
mod google;

use super::{ApiError, Service, digest};
use axum::{
    Json,
    body::{Body, Bytes, to_bytes},
    extract::{Path, Request, State},
    http::{HeaderMap, StatusCode},
};
use cairn_protocol::provider_webhooks::{Delivery, Event, Provider, Source};
use ring::{
    aead,
    rand::{SecureRandom, SystemRandom},
};
use serde::Serialize;
use serde_json::Value;
use sqlx_core::{query::query, query_as::query_as};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::sync::Semaphore;

// An installation can hold 64 plugin connections, each with up to 40 repositories.
const MAX_SOURCES: usize = 64 * 40;
const MAX_GITHUB_BODY: usize = 25 * 1024 * 1024;
const MAX_GMAIL_BODY: usize = 16_384;
const MAX_PENDING: i64 = 512;
const MAX_PENDING_HINTS: i64 = 128;
const MAX_PENDING_PER_SOURCE: i64 = 64;
const MAX_HINTS_PER_SOURCE: i64 = 16;
const MAX_RECEIPTS_PER_SOURCE: i64 = 25_000;
const MEBIBYTE: usize = 1024 * 1024;
const GITHUB_BODY_UNITS: usize = 64;
const INSTALLATION_BODY_UNITS: usize = 32;
const MAX_RECEIPTS: i64 = 100_000;
const ACK_BUDGET: Duration = Duration::from_secs(8);

#[derive(Clone, Default)]
pub(super) struct Ingress {
    pub key: Option<Arc<aead::LessSafeKey>>,
    google: Arc<google::Keys>,
    github_bytes: Option<Arc<Semaphore>>,
    github_installations: Arc<Mutex<HashMap<String, Weak<Semaphore>>>>,
    gmail_slots: Option<Arc<Semaphore>>,
}

impl Ingress {
    pub fn new(key: [u8; 32]) -> Self {
        let key = aead::UnboundKey::new(&aead::AES_256_GCM, &key).expect("AES-256 key length");
        Self {
            key: Some(Arc::new(aead::LessSafeKey::new(key))),
            google: Arc::default(),
            github_bytes: Some(Arc::new(Semaphore::new(GITHUB_BODY_UNITS))),
            github_installations: Arc::default(),
            gmail_slots: Some(Arc::new(Semaphore::new(8))),
        }
    }

    fn key(&self) -> Result<&aead::LessSafeKey, ApiError> {
        self.key.as_deref().ok_or_else(unavailable)
    }
}

fn unavailable() -> ApiError {
    ApiError::Http(
        StatusCode::SERVICE_UNAVAILABLE,
        "Webhook service unavailable",
    )
}

fn invalid() -> ApiError {
    ApiError::Http(StatusCode::BAD_REQUEST, "Invalid webhook data")
}

fn refused() -> ApiError {
    ApiError::Http(StatusCode::UNAUTHORIZED, "Invalid webhook authorization")
}

fn absent() -> ApiError {
    ApiError::Http(StatusCode::NOT_FOUND, "Webhook source not found")
}

fn seal(key: &aead::LessSafeKey, context: &str, mut value: Vec<u8>) -> Result<Vec<u8>, ApiError> {
    let mut nonce = [0; 12];
    SystemRandom::new()
        .fill(&mut nonce)
        .map_err(|_| unavailable())?;
    key.seal_in_place_append_tag(
        aead::Nonce::assume_unique_for_key(nonce),
        aead::Aad::from(context),
        &mut value,
    )
    .map_err(|_| unavailable())?;
    Ok([nonce.as_slice(), &value].concat())
}

fn open<'a>(
    key: &aead::LessSafeKey,
    context: &str,
    value: &'a mut [u8],
) -> Result<&'a [u8], ApiError> {
    let (nonce, value) = value.split_at_mut_checked(12).ok_or_else(unavailable)?;
    let nonce = aead::Nonce::try_assume_unique_for_key(nonce).map_err(|_| unavailable())?;
    key.open_in_place(nonce, aead::Aad::from(context), value)
        .map(|value| &*value)
        .map_err(|_| unavailable())
}

fn source_context(installation: &str, connection: &str) -> String {
    format!("source:{installation}:{connection}")
}

fn delivery_context(installation: &str, connection: &str, id: &str) -> String {
    format!("delivery:{installation}:{connection}:{id}")
}

pub(super) fn origin_path(installation: &str, connection: &str, provider: &str) -> String {
    format!("/api/provider-webhooks/{installation}/{connection}/{provider}")
}

pub(super) fn uuid(value: &str) -> bool {
    uuid::Uuid::try_parse(value).is_ok_and(|id| id.to_string() == value)
}

fn valid_source(source: &Source) -> bool {
    uuid(&source.source_id)
        && uuid(&source.connection_id)
        && match &source.provider {
            Provider::Github { secret, repository } => {
                secret.len() == 43
                    && secret
                        .bytes()
                        .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
                    && github::repository(repository)
            }
            Provider::Gmail {
                mailbox,
                topic,
                subscription,
                service_account,
            } => {
                google::email(mailbox)
                    && google::email(service_account)
                    && service_account.ends_with(".gserviceaccount.com")
                    && google::resource(topic, "topics")
                    && google::resource(subscription, "subscriptions")
            }
        }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SourceStatus {
    pub verified_scopes: Vec<String>,
    pub invalid: bool,
}

/// The claimed installation replaces its source list. Ownership changes and config
/// replacement fence any earlier provider traffic, including already queued receipts.
pub(super) async fn synchronize(
    State(service): State<Service>,
    Path(installation): Path<String>,
    headers: HeaderMap,
    Json(sources): Json<Vec<Source>>,
) -> Result<Json<BTreeMap<String, SourceStatus>>, ApiError> {
    let key = service.relay.webhook_ingress.key()?;
    let token = header(&headers, "authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .ok_or_else(refused)?;
    if !uuid(&installation) || token.len() != 64 || sources.len() > MAX_SOURCES {
        return Err(invalid());
    }
    let mut ids = HashSet::new();
    let mut status = BTreeMap::new();
    let mut valid = Vec::new();
    for source in sources {
        if !ids.insert(source.source_id.clone()) {
            return Err(invalid());
        }
        if valid_source(&source) {
            valid.push(source);
        } else {
            status.insert(
                source.source_id,
                SourceStatus {
                    verified_scopes: Vec::new(),
                    invalid: true,
                },
            );
        }
    }
    let mut transaction = service.pool.begin().await?;
    let owner: Option<(String,)> = query_as("SELECT owner_id FROM installations WHERE id = $1 AND token_digest = $2 AND owner_id IS NOT NULL FOR UPDATE")
        .bind(&installation).bind(digest(token)).fetch_optional(&mut *transaction).await?;
    let (owner,) = owner.ok_or_else(refused)?;
    let owner_access_id = super::sharing::owner_access_id(&installation, &owner);
    valid.retain(|source| {
        if source.owner_access_id == owner_access_id {
            return true;
        }
        status.insert(
            source.source_id.clone(),
            SourceStatus {
                verified_scopes: Vec::new(),
                invalid: true,
            },
        );
        false
    });
    let wanted = valid
        .iter()
        .map(|source| source.source_id.clone())
        .collect::<Vec<_>>();
    query("DELETE FROM provider_webhook_sources WHERE installation_id = $1 AND (owner_id <> $2 OR NOT (source_id = ANY($3)))")
        .bind(&installation).bind(&owner).bind(&wanted).execute(&mut *transaction).await?;
    let existing: Vec<(String, String, Vec<String>)> = query_as("SELECT source_id, configuration_digest, verified_scopes FROM provider_webhook_sources WHERE installation_id = $1")
        .bind(&installation).fetch_all(&mut *transaction).await?;
    let mut existing = existing
        .into_iter()
        .map(|(id, digest, scopes)| (id, (digest, scopes)))
        .collect::<BTreeMap<_, _>>();
    let (mut new_ids, mut fingerprints, mut configurations) = (Vec::new(), Vec::new(), Vec::new());
    for source in valid {
        let serialized = serde_json::to_string(&source).map_err(|_| invalid())?;
        let fingerprint = digest(&serialized);
        let source_id = source.source_id;
        if let Some((existing, scopes)) = existing.remove(&source_id)
            && existing == fingerprint
        {
            status.insert(
                source_id,
                SourceStatus {
                    verified_scopes: scopes,
                    invalid: false,
                },
            );
            continue;
        }
        let sealed = seal(
            key,
            &source_context(&installation, &source_id),
            serialized.into_bytes(),
        )?;
        status.insert(
            source_id.clone(),
            SourceStatus {
                verified_scopes: Vec::new(),
                invalid: false,
            },
        );
        new_ids.push(source_id);
        fingerprints.push(fingerprint);
        configurations.push(sealed);
    }
    if !new_ids.is_empty() {
        query("DELETE FROM provider_webhook_sources WHERE installation_id = $1 AND source_id = ANY($2)")
            .bind(&installation).bind(&new_ids).execute(&mut *transaction).await?;
        query("INSERT INTO provider_webhook_sources (installation_id, source_id, owner_id, configuration, configuration_digest) SELECT $1, id, $2, configuration, digest FROM unnest($3::text[], $4::bytea[], $5::text[]) AS source(id, configuration, digest)")
            .bind(&installation).bind(&owner).bind(&new_ids).bind(&configurations).bind(&fingerprints).execute(&mut *transaction).await?;
    }
    transaction.commit().await?;
    Ok(Json(status))
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

enum Proof<'a> {
    Github(github::Headers<'a>),
    Gmail(&'a str),
}

pub(super) async fn receive(
    State(service): State<Service>,
    Path((installation, connection, provider)): Path<(String, String, String)>,
    request: Request,
) -> Result<StatusCode, ApiError> {
    if !uuid(&installation) || !uuid(&connection) {
        return Err(absent());
    }
    let (parts, body) = request.into_parts();
    let (proof, max_body) = match provider.as_str() {
        "github" => (
            Proof::Github(github::headers(&parts.headers)?),
            MAX_GITHUB_BODY,
        ),
        "gmail" => (Proof::Gmail(google::token(&parts.headers)?), MAX_GMAIL_BODY),
        _ => return Err(absent()),
    };
    // Bodies without a length reserve their maximum. Always enforce the reserved
    // size when reading, independently of what the transport sends.
    let limit = header(&parts.headers, "content-length")
        .and_then(|length| length.parse::<usize>().ok())
        .unwrap_or(max_body);
    let too_large = || ApiError::Http(StatusCode::PAYLOAD_TOO_LARGE, "Webhook body is too large");
    if limit > max_body {
        return Err(too_large());
    }
    let ingress = &service.relay.webhook_ingress;
    tokio::time::timeout(ACK_BUDGET, async {
        let key = ingress.key()?;
        let data: Option<(Vec<u8>, String)> = query_as("SELECT source.configuration, source.configuration_digest FROM provider_webhook_sources source JOIN installations i ON i.id = source.installation_id AND i.owner_id = source.owner_id WHERE source.installation_id = $1 AND source.source_id = $2")
            .bind(&installation).bind(&connection).fetch_optional(&service.pool).await?;
        let (mut encrypted, configuration_digest) = data.ok_or_else(absent)?;
        let source: Source = serde_json::from_slice(open(key, &source_context(&installation, &connection), &mut encrypted)?)
            .map_err(|_| unavailable())?;
        let (id, scope, events) = match (source.provider, proof) {
            (Provider::Github { secret, repository }, Proof::Github(headers)) => {
                let size = u32::try_from(limit.div_ceil(MEBIBYTE).max(1)).map_err(|_| too_large())?;
                let local = super::relay::active_slots(&ingress.github_installations, &installation, INSTALLATION_BODY_UNITS);
                let _local = local.acquire_many(size).await.map_err(|_| unavailable())?;
                let _global = ingress.github_bytes.as_ref().ok_or_else(unavailable)?.acquire_many(size).await.map_err(|_| unavailable())?;
                let body = to_bytes(body, limit).await.map_err(|_| too_large())?;
                github::verify(headers, &body, &secret, &repository)?
            }
            (Provider::Gmail { mailbox, subscription, service_account, .. }, Proof::Gmail(token)) => {
                let _slot = ingress.gmail_slots.as_ref().ok_or_else(unavailable)?.acquire().await.map_err(|_| unavailable())?;
                let audience = format!("{}{}", service.origin, origin_path(&installation, &connection, "gmail"));
                let body = to_bytes(body, limit).await.map_err(|_| too_large())?;
                let Some(id) = google::verify(&service, token, &body, &audience, &mailbox, &subscription, &service_account).await? else {
                    return Ok(StatusCode::NO_CONTENT);
                };
                (id, digest(&mailbox), vec![Event::Gmail])
            }
            _ => return Err(absent()),
        };
        let expires_at = i64::try_from(cairn_protocol::direct::unix_time()).map_err(|_| unavailable())?
            .saturating_mul(1_000).saturating_add(86_400_000);
        let deliveries = events.into_iter().map(|event| {
            let id = if matches!(event, Event::GithubHint { .. }) { format!("{id}:ci") } else { id.clone() };
            Delivery { source_id: connection.clone(), connection_id: source.connection_id.clone(), id, configuration_digest: configuration_digest.clone(), expires_at, event }
        });
        let all_saved = accept(&service, &installation, &connection, &configuration_digest, &scope, deliveries).await?;
        if let Some(ready) = service.relay.webhook_ready(&installation) {
            ready.notify_one();
        }
        if all_saved { Ok(StatusCode::NO_CONTENT) } else { Err(unavailable()) }
    }).await.map_err(|_| unavailable())?
}

async fn accept(
    service: &Service,
    installation: &str,
    connection: &str,
    fingerprint: &str,
    scope: &str,
    deliveries: impl Iterator<Item = Delivery>,
) -> Result<bool, ApiError> {
    let key = service.relay.webhook_ingress.key()?;
    let mut transaction = service.pool.begin().await?;
    let owner: Option<(String,)> = query_as(
        "SELECT owner_id FROM installations WHERE id = $1 AND owner_id IS NOT NULL FOR UPDATE",
    )
    .bind(installation)
    .fetch_optional(&mut *transaction)
    .await?;
    let (owner,) = owner.ok_or_else(absent)?;
    let marked = query("UPDATE provider_webhook_sources SET verified_scopes = array_append(verified_scopes, $5) WHERE installation_id = $1 AND source_id = $2 AND configuration_digest = $3 AND owner_id = $4 AND NOT ($5 = ANY(verified_scopes))")
        .bind(installation).bind(connection).bind(fingerprint).bind(&owner).bind(scope).execute(&mut *transaction).await?;
    if marked.rows_affected() == 0 {
        let current: Option<(bool,)> = query_as("SELECT true FROM provider_webhook_sources WHERE installation_id = $1 AND source_id = $2 AND configuration_digest = $3 AND owner_id = $4")
            .bind(installation).bind(connection).bind(fingerprint).bind(&owner).fetch_optional(&mut *transaction).await?;
        if current.is_none() {
            return Err(absent());
        }
    }
    let mut all_saved = true;
    for delivery in deliveries {
        let hint = matches!(delivery.event, Event::GithubHint { .. });
        query("DELETE FROM provider_webhook_deliveries WHERE installation_id = $1 AND source_id = $2 AND delivery_id = $3 AND accepted_at <= now() - interval '24 hours'")
            .bind(installation).bind(connection).bind(&delivery.id).execute(&mut *transaction).await?;
        let exists: Option<(bool,)> = query_as("SELECT true FROM provider_webhook_deliveries WHERE installation_id = $1 AND source_id = $2 AND delivery_id = $3")
            .bind(installation).bind(connection).bind(&delivery.id).fetch_optional(&mut *transaction).await?;
        if exists.is_none() {
            let (total, pending, source_total, source_pending): (i64, i64, i64, i64) = query_as(
                "SELECT count(*), count(payload),
                        count(*) FILTER (WHERE source_id = $3),
                        count(payload) FILTER (WHERE source_id = $3)
                 FROM provider_webhook_deliveries WHERE installation_id = $1 AND ci_hint = $2",
            )
            .bind(installation)
            .bind(hint)
            .bind(connection)
            .fetch_one(&mut *transaction)
            .await?;
            let (max_pending, max_source_pending) = if hint {
                (MAX_PENDING_HINTS, MAX_HINTS_PER_SOURCE)
            } else {
                (MAX_PENDING, MAX_PENDING_PER_SOURCE)
            };
            if pending >= max_pending
                || total >= MAX_RECEIPTS
                || source_pending >= max_source_pending
                || source_total >= MAX_RECEIPTS_PER_SOURCE
            {
                all_saved = false;
                continue;
            }
            let json = serde_json::to_vec(&delivery).map_err(|_| invalid())?;
            let sealed = seal(
                key,
                &delivery_context(installation, connection, &delivery.id),
                json,
            )?;
            query("INSERT INTO provider_webhook_deliveries (installation_id, source_id, delivery_id, payload, ci_hint) VALUES ($1, $2, $3, $4, $5)")
                .bind(installation).bind(connection).bind(&delivery.id).bind(&sealed).bind(hint).execute(&mut *transaction).await?;
        }
    }
    transaction.commit().await?;
    Ok(all_saved)
}

pub(super) struct Pending {
    pub connection: String,
    pub id: String,
    pub body: Bytes,
    token: i64,
}

pub(super) enum NextDelivery {
    Empty,
    RetryAfter(Duration),
    Due(Pending),
}

pub(super) async fn next(service: &Service, installation: &str) -> Result<NextDelivery, ApiError> {
    let key = service.relay.webhook_ingress.key()?;
    let row: Option<(String, String, Vec<u8>, i64, f64)> = query_as(
        "SELECT source_id, delivery_id, payload, receipt_token,
                GREATEST(0, EXTRACT(EPOCH FROM next_attempt_at - now()))::double precision
         FROM (
             SELECT DISTINCT ON (d.source_id, d.ci_hint) d.source_id, d.delivery_id, d.payload,
                    d.receipt_token, d.next_attempt_at
             FROM provider_webhook_deliveries d
             JOIN provider_webhook_sources s USING (installation_id, source_id)
             JOIN installations i ON i.id = d.installation_id AND i.owner_id = s.owner_id
             WHERE d.installation_id = $1 AND d.payload IS NOT NULL
               AND d.accepted_at > now() - interval '24 hours'
             ORDER BY d.source_id, d.ci_hint, d.receipt_token
         ) source_heads
         ORDER BY next_attempt_at > now(), next_attempt_at, receipt_token LIMIT 1",
    )
    .bind(installation)
    .fetch_optional(&service.pool)
    .await?;
    let Some((connection, id, mut sealed, token, delay)) = row else {
        return Ok(NextDelivery::Empty);
    };
    if delay > 0.0 {
        return Ok(NextDelivery::RetryAfter(Duration::from_secs_f64(delay)));
    }
    let body = Bytes::copy_from_slice(open(
        key,
        &delivery_context(installation, &connection, &id),
        &mut sealed,
    )?);
    Ok(NextDelivery::Due(Pending {
        connection,
        id,
        body,
        token,
    }))
}

pub(super) async fn settle(
    service: &Service,
    installation: &str,
    pending: Pending,
    accepted: bool,
) -> Result<(), ApiError> {
    query("UPDATE provider_webhook_deliveries SET payload = CASE WHEN $5 THEN NULL ELSE payload END, next_attempt_at = now() + interval '5 seconds' WHERE installation_id = $1 AND source_id = $2 AND delivery_id = $3 AND receipt_token = $4")
        .bind(installation).bind(pending.connection).bind(pending.id).bind(pending.token).bind(accepted).execute(&service.pool).await?;
    Ok(())
}

pub(super) fn relay_request(body: Bytes) -> Request {
    Request::post(cairn_protocol::provider_webhooks::DELIVERY_PATH)
        .header("content-type", "application/json")
        .body(Body::from(body))
        .expect("fixed webhook request")
}
