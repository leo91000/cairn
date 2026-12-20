use super::{
    ApiError, Service, account as account_security, consume_limit, digest, methods, random_token,
};
use axum::{
    Json,
    extract::{ConnectInfo, Path, State},
    http::{HeaderMap, Method, StatusCode},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx_core::{query::query, query_as::query_as};
use sqlx_postgres::PgExecutor;
use std::net::SocketAddr;

pub(super) async fn account(
    service: &Service,
    headers: &HeaderMap,
    method: &Method,
) -> Result<String, ApiError> {
    let mutation = !matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
    let (id, _) = methods::authenticated(service, headers, mutation).await?;

    Ok(id)
}

pub(super) async fn list<'e>(
    executor: impl PgExecutor<'e>,
    account: &str,
    relay: &super::relay::Relay,
) -> Result<Vec<Value>, ApiError> {
    let rows: Vec<(String, String, String, bool, bool)> =
        query_as("SELECT i.id, i.slug, i.name, i.owner_id = $1, i.update_required FROM installations i LEFT JOIN installation_members m ON m.installation_id = i.id AND m.account_id = $1 WHERE i.owner_id IS NOT NULL AND (i.owner_id = $1 OR m.account_id = $1) ORDER BY i.created_at, i.id")
            .bind(account)
            .fetch_all(executor)
            .await?;
    Ok(rows
        .into_iter()
        .map(|(id, slug, name, owner, update_required)| {
            json!({
                "id": id,
                "slug": slug,
                "name": name,
                "role": if owner { "owner" } else { "member" },
                "online": relay.online(&id),
                "updateRequired": update_required,
            })
        })
        .collect())
}

pub(super) async fn status(
    State(service): State<Service>,
    host: Option<axum::Extension<super::hosts::BrowserHost>>,
    headers: HeaderMap,
) -> Result<Json<Vec<Value>>, ApiError> {
    let account = account(&service, &headers, &Method::GET).await?;
    if matches!(
        host,
        Some(axum::Extension(super::hosts::BrowserHost::PreviousAddress))
    ) {
        return Err(ApiError::Http(
            StatusCode::GONE,
            "Installation address changed",
        ));
    }

    Ok(Json(list(&service.pool, &account, &service.relay).await?))
}

pub(super) async fn claim_code(
    State(service): State<Service>,
    headers: HeaderMap,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let account = account(&service, &headers, &Method::POST).await?;
    consume_limit(&service.pool, &format!("claim-code:{account}"), 10).await?;

    let code = random_token();
    let analytics_opt_out = !crate::posthog::analytics_allowed(&headers);
    query("INSERT INTO installation_claim_codes (digest, account_id, expires_at, analytics_opt_out) VALUES ($1, $2, now() + interval '10 minutes', $3)")
        .bind(digest(&code)).bind(&account).bind(analytics_opt_out).execute(&service.pool).await?;

    service.posthog.capture(
        &headers,
        &account,
        "installation_claim_code_created",
        json!({}),
    );

    Ok((
        StatusCode::CREATED,
        Json(json!({ "code": code, "expiresIn": 600 })),
    ))
}

#[derive(Deserialize)]
pub(super) struct Claim {
    code: String,
    name: String,
    protocol: u16,
}

#[derive(Deserialize)]
pub(super) struct Rename {
    name: String,
}

fn installation_name(name: &str) -> Result<&str, ApiError> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 || name.chars().any(char::is_control) {
        return Err(ApiError::Http(
            StatusCode::BAD_REQUEST,
            "Choose an installation name (1–100 characters)",
        ));
    }

    Ok(name)
}

pub(super) async fn rename(
    State(service): State<Service>,
    Path(installation): Path<String>,
    headers: HeaderMap,
    Json(input): Json<Rename>,
) -> Result<Json<Value>, ApiError> {
    let owner = account(&service, &headers, &Method::PATCH).await?;
    consume_limit(&service.pool, &format!("installation-rename:{owner}"), 10).await?;
    let name = installation_name(&input.name)?;
    let updated: Option<(String, String)> = query_as(
        "UPDATE installations SET name = $1 WHERE id = $2 AND owner_id = $3 RETURNING id, name",
    )
    .bind(name)
    .bind(installation)
    .bind(&owner)
    .fetch_optional(&service.pool)
    .await?;
    let Some((id, name)) = updated else {
        return Err(ApiError::Http(
            StatusCode::NOT_FOUND,
            "Installation not found",
        ));
    };

    service
        .posthog
        .capture(&headers, &owner, "installation_renamed", json!({}));

    Ok(Json(json!({
        "id": id,
        "name": name,
        "role": "owner",
    })))
}

#[derive(Deserialize)]
pub(super) struct Subdomain {
    slug: String,
}

pub(super) async fn set_subdomain(
    State(service): State<Service>,
    Path(installation): Path<String>,
    headers: HeaderMap,
    Json(input): Json<Subdomain>,
) -> Result<Json<Value>, ApiError> {
    let owner = account(&service, &headers, &Method::PUT).await?;
    if !service.hosts.enabled() {
        return Err(ApiError::Http(
            StatusCode::NOT_FOUND,
            "Installation subdomains are disabled",
        ));
    }

    consume_limit(
        &service.pool,
        &format!("installation-subdomain:{owner}"),
        10,
    )
    .await?;
    service.hosts.validate_subdomain(&input.slug)?;

    let result = query("UPDATE installations SET slug = $1 WHERE id = $2 AND owner_id = $3")
        .bind(&input.slug)
        .bind(&installation)
        .bind(&owner)
        .execute(&service.pool)
        .await;
    match result {
        Err(error)
            if error
                .as_database_error()
                .is_some_and(sqlx_core::error::DatabaseError::is_unique_violation) =>
        {
            Err(ApiError::Http(
                StatusCode::CONFLICT,
                "This subdomain is unavailable. Choose another.",
            ))
        }
        Err(error) => Err(error.into()),
        Ok(update) if update.rows_affected() == 0 => Err(ApiError::Http(
            StatusCode::NOT_FOUND,
            "Installation not found",
        )),
        Ok(_) => {
            service.posthog.capture(
                &headers,
                &owner,
                "installation_subdomain_updated",
                json!({}),
            );
            Ok(Json(json!({ "slug": input.slug })))
        }
    }
}

pub(super) async fn claim(
    State(service): State<Service>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Json(input): Json<Claim>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    consume_limit(
        &service.pool,
        &format!("claim:{}", super::network::rate_limit_address(peer.ip())),
        30,
    )
    .await?;
    let name = claim_name(&input.name, input.protocol)?;

    let mut transaction = service.pool.begin().await?;
    let owner: Option<(String, bool)> = query_as("DELETE FROM installation_claim_codes WHERE digest = $1 AND expires_at > now() RETURNING account_id, analytics_opt_out")
        .bind(digest(&input.code)).fetch_optional(&mut *transaction).await?;
    let Some((owner, analytics_opt_out)) = owner else {
        return Err(ApiError::Http(
            StatusCode::UNAUTHORIZED,
            "Invalid or expired claim code",
        ));
    };

    let installation = uuid::Uuid::new_v4().to_string();
    let token = random_token();
    insert(&mut transaction, &installation, &owner, name, &token).await?;
    super::audit::record(
        &mut transaction,
        super::audit::Event {
            actor_id: &owner,
            installation_id: Some(&installation),
            action: super::audit::Action::InstallationClaimed,
            target_id: None,
        },
    )
    .await?;
    transaction.commit().await?;
    if !analytics_opt_out {
        service.posthog.capture_system(
            &owner,
            "installation_claimed",
            json!({ "flow": "claim_code" }),
        );
    }

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "installationId": installation,
            "token": token,
        })),
    ))
}

async fn insert(
    connection: &mut sqlx_postgres::PgConnection,
    installation: &str,
    owner: &str,
    name: &str,
    token: &str,
) -> Result<(), ApiError> {
    query("INSERT INTO installations (id, owner_id, name, token_digest) VALUES ($1, $2, $3, $4)")
        .bind(installation)
        .bind(owner)
        .bind(name)
        .bind(digest(token))
        .execute(&mut *connection)
        .await?;
    Ok(())
}

/// Forget permanently revokes machine proofs and removes only the beacon record.
pub(super) async fn forget(
    State(service): State<Service>,
    Path(installation): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let (owner, _) = account_security::confirmed_session(&service, &headers).await?;
    consume_limit(&service.pool, &format!("installation-forget:{owner}"), 10).await?;
    let mut transaction = service.pool.begin().await?;
    lock_confirmed_owner(&mut transaction, &headers, &installation, &owner).await?;
    let forgotten = query("DELETE FROM installations WHERE id = $1 AND owner_id = $2")
        .bind(&installation)
        .bind(&owner)
        .execute(&mut *transaction)
        .await?;
    if forgotten.rows_affected() == 0 {
        return Err(ApiError::Http(
            StatusCode::NOT_FOUND,
            "Installation not found",
        ));
    }
    // Device claims deliberately have no FK: fresh requests do not reserve an installation row.
    query("DELETE FROM installation_device_claims WHERE installation_id = $1")
        .bind(&installation)
        .execute(&mut *transaction)
        .await?;
    super::audit::record(
        &mut transaction,
        super::audit::Event {
            actor_id: &owner,
            installation_id: Some(&installation),
            action: super::audit::Action::InstallationForgotten,
            target_id: None,
        },
    )
    .await?;
    transaction.commit().await?;
    service.relay.revoke_access(&installation, None);
    service
        .posthog
        .capture(&headers, &owner, "installation_forgotten", json!({}));
    Ok(StatusCode::NO_CONTENT)
}

/// Detach revokes access without removing either installation data or its record.
pub(super) async fn detach(
    State(service): State<Service>,
    Path(installation): Path<String>,
    headers: HeaderMap,
) -> Result<StatusCode, ApiError> {
    let (owner, _) = account_security::confirmed_session(&service, &headers).await?;
    let mut transaction = service.pool.begin().await?;
    lock_confirmed_owner(&mut transaction, &headers, &installation, &owner).await?;
    detach_on(&mut transaction, &installation, &owner).await?;
    transaction.commit().await?;

    service.relay.revoke_access(&installation, None);
    service
        .posthog
        .capture(&headers, &owner, "installation_detached", json!({}));
    Ok(StatusCode::NO_CONTENT)
}

// Match account deletion's lock order. Revalidate after both locks, before any
// access mutation, since a session or its independent proof can expire waiting.
pub(super) async fn lock_confirmed_owner(
    connection: &mut sqlx_postgres::PgConnection,
    headers: &HeaderMap,
    installation: &str,
    owner: &str,
) -> Result<(), ApiError> {
    // Allow FK checks from an OAuth exchange already holding an installation
    // read lock, while serializing account mutations and deletion.
    query("SELECT id FROM cairn_accounts WHERE id = $1 FOR NO KEY UPDATE")
        .bind(owner)
        .execute(&mut *connection)
        .await?;
    let owned: Option<(String,)> =
        query_as("SELECT id FROM installations WHERE id = $1 AND owner_id = $2 FOR UPDATE")
            .bind(installation)
            .bind(owner)
            .fetch_optional(&mut *connection)
            .await?;

    account_security::confirmed_session_on(connection, headers).await?;
    if owned.is_none() {
        return Err(ApiError::Http(
            StatusCode::NOT_FOUND,
            "Installation not found",
        ));
    }
    Ok(())
}

pub(super) async fn detach_on(
    connection: &mut sqlx_postgres::PgConnection,
    installation: &str,
    owner: &str,
) -> Result<(), ApiError> {
    let detached =
        query("UPDATE installations SET owner_id = NULL WHERE id = $1 AND owner_id = $2")
            .bind(installation)
            .bind(owner)
            .execute(&mut *connection)
            .await?;
    if detached.rows_affected() == 0 {
        return Err(ApiError::Http(
            StatusCode::NOT_FOUND,
            "Installation not found",
        ));
    }

    super::sharing::clear(connection, installation).await?;
    query("DELETE FROM provider_webhook_sources WHERE installation_id = $1")
        .bind(installation)
        .execute(&mut *connection)
        .await?;

    query("DELETE FROM mcp_grants WHERE installation_id = $1")
        .bind(installation)
        .execute(&mut *connection)
        .await?;
    query("DELETE FROM mcp_codes WHERE installation_id = $1")
        .bind(installation)
        .execute(&mut *connection)
        .await?;
    query("DELETE FROM installation_device_claims WHERE installation_id = $1")
        .bind(installation)
        .execute(&mut *connection)
        .await?;
    super::audit::record(
        connection,
        super::audit::Event {
            actor_id: owner,
            installation_id: Some(installation),
            action: super::audit::Action::InstallationDetached,
            target_id: None,
        },
    )
    .await?;
    Ok(())
}

fn claim_name(name: &str, protocol: u16) -> Result<&str, ApiError> {
    if protocol != cairn_protocol::PROTOCOL_VERSION {
        return Err(ApiError::Http(
            StatusCode::CONFLICT,
            "Relay protocol mismatch. Update required: update Beacon and the installation.",
        ));
    }

    installation_name(name)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MachineIdentity {
    installation_id: String,
    token: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TokenRotation {
    token: String,
}

/// The machine persists its replacement before calling, so lost responses can be retried.
pub(super) async fn rotate_token(
    State(service): State<Service>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(installation): Path<String>,
    headers: HeaderMap,
    Json(input): Json<TokenRotation>,
) -> Result<StatusCode, ApiError> {
    consume_limit(
        &service.pool,
        &format!(
            "token-rotation:{}",
            super::network::rate_limit_address(peer.ip())
        ),
        30,
    )
    .await?;
    let previous = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("");
    if input.token.len() != 64
        || !input.token.bytes().all(|byte| byte.is_ascii_hexdigit())
        || previous == input.token
    {
        return Err(ApiError::Http(
            StatusCode::BAD_REQUEST,
            "Supply a new installation credential",
        ));
    }

    let replacement = digest(&input.token);
    let mut transaction = service.pool.begin().await?;
    let current: Option<(String,)> = query_as(
        "SELECT token_digest FROM installations WHERE id = $1 AND owner_id IS NOT NULL AND (token_digest = $2 OR token_digest = $3) FOR UPDATE",
    ).bind(&installation).bind(digest(previous)).bind(&replacement)
        .fetch_optional(&mut *transaction).await?;

    let Some((current,)) = current else {
        return Err(ApiError::Http(
            StatusCode::UNAUTHORIZED,
            "Invalid installation identity",
        ));
    };

    let changed = current != replacement;
    if changed {
        query("UPDATE installations SET token_digest = $1, recovery_digest = NULL WHERE id = $2")
            .bind(&replacement)
            .bind(&installation)
            .execute(&mut *transaction)
            .await?;
        query("DELETE FROM installation_device_claims WHERE installation_id = $1")
            .bind(&installation)
            .execute(&mut *transaction)
            .await?;
    }

    transaction.commit().await?;

    if changed {
        service.relay.revoke_access(&installation, None);
    }

    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(super) struct DeviceStart {
    name: String,
    protocol: u16,
    identity: Option<MachineIdentity>,
}

/// Only possession of the private machine token can reclaim an existing record.
pub(super) async fn start_device(
    State(service): State<Service>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Json(input): Json<DeviceStart>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    consume_limit(
        &service.pool,
        &format!(
            "device-start:{}",
            super::network::rate_limit_address(peer.ip())
        ),
        30,
    )
    .await?;
    let requested_name = claim_name(&input.name, input.protocol)?;
    let mut transaction = service.pool.begin().await?;
    let recovering = input.identity.is_some();
    let (installation, name) = if let Some(identity) = input.identity {
        let machine_digest = digest(&identity.token);
        let row: Option<(Option<String>, String)> = query_as(
            "SELECT owner_id, name FROM installations WHERE id = $1 AND (token_digest = $2 OR recovery_digest = $2) FOR UPDATE",
        )
        .bind(&identity.installation_id)
        .bind(&machine_digest)
        .fetch_optional(&mut *transaction)
        .await?;
        let Some((owner, name)) = row else {
            return Err(ApiError::Http(
                StatusCode::UNAUTHORIZED,
                "Invalid installation identity",
            ));
        };
        if owner.is_some() {
            return Err(ApiError::Http(
                StatusCode::CONFLICT,
                "Detach the installation before claiming it again",
            ));
        }
        // Keep the actual file's proof across rotation and interrupted delivery.
        // An owned installation still rejects recovery before this update.
        query("UPDATE installations SET recovery_digest = $1 WHERE id = $2")
            .bind(machine_digest)
            .bind(&identity.installation_id)
            .execute(&mut *transaction)
            .await?;
        (identity.installation_id, name)
    } else {
        (uuid::Uuid::new_v4().to_string(), requested_name.to_owned())
    };

    query("DELETE FROM installation_device_claims WHERE installation_id = $1")
        .bind(&installation)
        .execute(&mut *transaction)
        .await?;
    let device = random_token();
    let code = random_token()[..12].to_uppercase();
    query("INSERT INTO installation_device_claims (device_digest, user_digest, installation_id, installation_name, recovering, expires_at) VALUES ($1, $2, $3, $4, $5, now() + interval '10 minutes')")
        .bind(digest(&device)).bind(digest(&code)).bind(&installation).bind(&name).bind(recovering).execute(&mut *transaction).await?;
    transaction.commit().await?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "deviceCode": device,
            "userCode": format!("{}-{}-{}", &code[..4], &code[4..8], &code[8..]),
            "verificationUri": format!("{}/claim", service.origin),
            "expiresIn": 600,
            "interval": 2,
            "fingerprint": digest(&installation),
            "name": name,
        })),
    ))
}

#[derive(Deserialize)]
pub(super) struct DeviceApproval {
    code: String,
    confirmation: Option<String>,
}

pub(super) async fn preview_device(
    State(service): State<Service>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(input): Json<DeviceApproval>,
) -> Result<Json<Value>, ApiError> {
    let account = account(&service, &headers, &Method::POST).await?;
    consume_limit(&service.pool, &format!("device-review:{account}"), 10).await?;
    consume_limit(
        &service.pool,
        &format!(
            "device-review-ip:{}",
            super::network::rate_limit_address(peer.ip())
        ),
        30,
    )
    .await?;
    let code = input.code.trim().replace('-', "").to_uppercase();
    let confirmation = random_token();
    let reviewed: Option<(String, String)> = query_as(
        "UPDATE installation_device_claims AS claim SET reviewed_by = $1, confirmation_digest = $2 WHERE user_digest = $3 AND approved_by IS NULL AND expires_at > now() AND (NOT recovering OR EXISTS (SELECT 1 FROM installations WHERE id = claim.installation_id AND owner_id IS NULL)) RETURNING installation_id, installation_name",
    )
    .bind(account)
    .bind(digest(&confirmation))
    .bind(digest(&code))
    .fetch_optional(&service.pool)
    .await?;
    let Some((installation, name)) = reviewed else {
        return Err(ApiError::Http(
            StatusCode::NOT_FOUND,
            "Invalid, expired or already approved claim code",
        ));
    };

    Ok(Json(json!({
        "name": name,
        "fingerprint": digest(&installation),
        "confirmation": confirmation,
    })))
}

pub(super) async fn approve_device(
    State(service): State<Service>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Json(input): Json<DeviceApproval>,
) -> Result<Json<Value>, ApiError> {
    let account = account(&service, &headers, &Method::POST).await?;
    consume_limit(&service.pool, &format!("device-approval:{account}"), 10).await?;
    consume_limit(
        &service.pool,
        &format!(
            "device-approval-ip:{}",
            super::network::rate_limit_address(peer.ip())
        ),
        30,
    )
    .await?;
    let code = input.code.trim().replace('-', "").to_uppercase();
    let confirmation = input.confirmation.ok_or(ApiError::Http(
        StatusCode::BAD_REQUEST,
        "Review the installation before confirming its claim",
    ))?;
    let analytics_opt_out = !crate::posthog::analytics_allowed(&headers);
    let approved: Option<(String,)> = query_as("UPDATE installation_device_claims SET approved_by = $1, analytics_opt_out = $4 WHERE user_digest = $2 AND reviewed_by = $1 AND confirmation_digest = $3 AND approved_by IS NULL AND expires_at > now() RETURNING installation_id")
        .bind(account).bind(digest(&code)).bind(digest(&confirmation)).bind(analytics_opt_out).fetch_optional(&service.pool).await?;
    let Some((installation,)) = approved else {
        return Err(ApiError::Http(
            StatusCode::NOT_FOUND,
            "Invalid, expired or already approved claim code",
        ));
    };
    Ok(Json(json!({ "installationId": installation })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DevicePoll {
    device_code: String,
}

pub(super) async fn poll_device(
    State(service): State<Service>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Json(input): Json<DevicePoll>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    consume_limit(
        &service.pool,
        &format!(
            "device-poll:{}",
            super::network::rate_limit_address(peer.ip())
        ),
        120,
    )
    .await?;
    let device_digest = digest(&input.device_code);
    let mut transaction = service.pool.begin().await?;
    let row: Option<(String, bool)> = query_as("SELECT installation_id, recovering FROM installation_device_claims WHERE device_digest = $1 AND expires_at > now()")
        .bind(&device_digest).fetch_optional(&mut *transaction).await?;
    let invalid = || ApiError::Http(StatusCode::UNAUTHORIZED, "Invalid or expired device claim");
    let Some((installation, recovering)) = row else {
        return Err(invalid());
    };
    // Existing records are always locked before their challenge, as in start.
    // Fresh claims have no installation row until approval is collected.
    if recovering {
        let row: Option<(Option<String>,)> =
            query_as("SELECT owner_id FROM installations WHERE id = $1 FOR UPDATE")
                .bind(&installation)
                .fetch_optional(&mut *transaction)
                .await?;
        if !matches!(row, Some((None,))) {
            return Err(invalid());
        }
    }
    let row: Option<(Option<String>, String, bool)> = query_as("SELECT approved_by, installation_name, analytics_opt_out FROM installation_device_claims WHERE device_digest = $1 AND expires_at > now() FOR UPDATE")
        .bind(&device_digest).fetch_optional(&mut *transaction).await?;
    let Some((approved, name, analytics_opt_out)) = row else {
        return Err(invalid());
    };
    let Some(owner) = approved else {
        return Ok((StatusCode::ACCEPTED, Json(json!({ "pending": true }))));
    };
    let token = random_token();
    if recovering {
        super::sharing::clear(&mut transaction, &installation).await?;
        query("UPDATE installations SET owner_id = $1, token_digest = $2 WHERE id = $3")
            .bind(&owner)
            .bind(digest(&token))
            .bind(&installation)
            .execute(&mut *transaction)
            .await?;
    } else {
        insert(&mut transaction, &installation, &owner, &name, &token).await?;
    }
    query("DELETE FROM installation_device_claims WHERE device_digest = $1")
        .bind(device_digest)
        .execute(&mut *transaction)
        .await?;
    super::audit::record(
        &mut transaction,
        super::audit::Event {
            actor_id: &owner,
            installation_id: Some(&installation),
            action: super::audit::Action::InstallationClaimed,
            target_id: None,
        },
    )
    .await?;
    transaction.commit().await?;
    if !analytics_opt_out {
        service.posthog.capture_system(
            &owner,
            "installation_claimed",
            json!({ "flow": "device", "recovering": recovering }),
        );
    }
    Ok((
        StatusCode::OK,
        Json(json!({
            "installationId": installation,
            "token": token,
        })),
    ))
}

pub(super) async fn role(
    service: &Service,
    installation: &str,
    account: &str,
) -> Result<cairn_protocol::Role, ApiError> {
    let access: Option<(bool,)> = query_as("SELECT i.owner_id = $2 FROM installations i LEFT JOIN installation_members m ON m.installation_id = i.id AND m.account_id = $2 WHERE i.id = $1 AND i.owner_id IS NOT NULL AND (i.owner_id = $2 OR m.account_id = $2)")
        .bind(installation).bind(account).fetch_optional(&service.pool).await?;
    match access {
        Some((true,)) => Ok(cairn_protocol::Role::Owner),
        Some((false,)) => Ok(cairn_protocol::Role::Member),
        None => Err(ApiError::Http(
            StatusCode::NOT_FOUND,
            "Installation not found",
        )),
    }
}
