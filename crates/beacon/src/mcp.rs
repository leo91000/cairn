//! Beacon MCP grants. Content and tool execution remain on the installation.
pub(super) mod cimd;

use super::{ApiError, Service, digest, installations, random_token, relay};
use axum::{
    Json,
    extract::{Path, Request, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx_core::{from_row::FromRow, query::query, query_as::query_as, row::Row};
use sqlx_postgres::PgRow;

struct GrantListing {
    id: String,
    label: String,
    scopes: Vec<String>,
    client_id: Option<String>,
    created_at: i64,
    expires_at: i64,
}

impl<'r> FromRow<'r, PgRow> for GrantListing {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx_core::error::Error> {
        Ok(Self {
            id: row.try_get("id")?,
            label: row.try_get("label")?,
            scopes: row.try_get("scopes")?,
            client_id: row.try_get("client_id")?,
            created_at: row.try_get("created_at")?,
            expires_at: row.try_get("expires_at")?,
        })
    }
}

struct AuthorizationCode {
    grant_id: Option<String>,
    account_id: String,
    installation_id: String,
    client_id: String,
    redirect_uri: String,
    challenge: String,
    scopes: Vec<String>,
    label: String,
}

impl<'r> FromRow<'r, PgRow> for AuthorizationCode {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx_core::error::Error> {
        Ok(Self {
            grant_id: row.try_get("grant_id")?,
            account_id: row.try_get("account_id")?,
            installation_id: row.try_get("installation_id")?,
            client_id: row.try_get("client_id")?,
            redirect_uri: row.try_get("redirect_uri")?,
            challenge: row.try_get("challenge")?,
            scopes: row.try_get("scopes")?,
            label: row.try_get("label")?,
        })
    }
}

const SCOPES: [&str; 3] = ["read", "run", "manage"];

async fn owner(service: &Service, installation: &str, account: &str) -> Result<(), ApiError> {
    let owned: Option<(String,)> =
        query_as("SELECT id FROM installations WHERE id = $1 AND owner_id = $2")
            .bind(installation)
            .bind(account)
            .fetch_optional(&service.pool)
            .await?;
    if owned.is_none() {
        return Err(ApiError::Http(
            StatusCode::NOT_FOUND,
            "Installation not found",
        ));
    }

    Ok(())
}

fn valid_scopes(scopes: &[String]) -> Result<(), ApiError> {
    if scopes.is_empty() || scopes.iter().any(|scope| !SCOPES.contains(&scope.as_str())) {
        return Err(ApiError::Http(
            StatusCode::BAD_REQUEST,
            "Choose valid MCP scopes",
        ));
    }

    Ok(())
}

#[derive(Deserialize)]
pub(super) struct Personal {
    label: String,
    scopes: Vec<String>,
}

pub(super) async fn personal(
    State(service): State<Service>,
    Path(installation): Path<String>,
    headers: HeaderMap,
    Json(input): Json<Personal>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let (account, _) = super::account::confirmed_session(&service, &headers).await?;
    valid_scopes(&input.scopes)?;

    let label = input.label.trim();
    if label.is_empty() || label.chars().count() > 100 || label.chars().any(char::is_control) {
        return Err(ApiError::Http(
            StatusCode::BAD_REQUEST,
            "Choose a token name (1–100 characters)",
        ));
    }

    let id = random_token();
    let token = random_token();
    let mut transaction = service.pool.begin().await?;
    installations::lock_confirmed_owner(&mut transaction, &headers, &installation, &account)
        .await?;

    query("INSERT INTO mcp_grants (id, account_id, installation_id, label, scopes, expires_at) VALUES ($1, $2, $3, $4, $5, now() + interval '30 days')")
        .bind(&id).bind(&account).bind(&installation).bind(label).bind(&input.scopes)
        .execute(&mut *transaction).await?;
    query("INSERT INTO mcp_tokens (digest, grant_id, kind, scopes, expires_at) VALUES ($1, $2, 'access', $3, now() + interval '30 days')")
        .bind(digest(&token)).bind(&id).bind(&input.scopes).execute(&mut *transaction).await?;
    transaction.commit().await?;

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "id": id,
            "token": token,
        })),
    ))
}

pub(super) async fn list(
    State(service): State<Service>,
    Path(installation): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Vec<Value>>, ApiError> {
    let account = installations::account(&service, &headers, &Method::GET).await?;
    owner(&service, &installation, &account).await?;
    let rows: Vec<GrantListing> = query_as("SELECT id, label, scopes, client_id, (extract(epoch FROM created_at) * 1000)::bigint AS created_at, (extract(epoch FROM expires_at) * 1000)::bigint AS expires_at FROM mcp_grants WHERE account_id = $1 AND installation_id = $2 AND expires_at > now() ORDER BY created_at")
        .bind(account).bind(&installation).fetch_all(&service.pool).await?;
    Ok(Json(
        rows.into_iter()
            .map(|grant| {
                json!({
                    "id": grant.id,
                    "label": grant.label,
                    "scopes": grant.scopes,
                    "clientId": grant.client_id.unwrap_or_else(|| "personal".into()),
                    "installationId": installation,
                    "createdAt": grant.created_at,
                    "expiresAt": grant.expires_at,
                })
            })
            .collect(),
    ))
}

pub(super) async fn revoke(
    State(service): State<Service>,
    Path((installation, grant)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let account = installations::account(&service, &headers, &Method::DELETE).await?;
    owner(&service, &installation, &account).await?;
    query("DELETE FROM mcp_grants WHERE id = $1 AND account_id = $2 AND installation_id = $3")
        .bind(grant)
        .bind(account)
        .bind(installation)
        .execute(&service.pool)
        .await?;
    Ok(Json(json!({ "revoked": true })))
}

pub(super) struct McpAccess {
    pub id: String,
    pub account: String,
    pub installation: String,
    pub scopes: Vec<String>,
}

async fn access(service: &Service, credential_digest: &str) -> Result<Option<McpAccess>, ApiError> {
    let grant: Option<(String, String, String, Vec<String>)> = query_as("SELECT g.id, g.account_id, g.installation_id, t.scopes FROM mcp_tokens t JOIN mcp_grants g ON g.id = t.grant_id JOIN installations i ON i.id = g.installation_id AND i.owner_id = g.account_id WHERE t.digest = $1 AND t.kind = 'access' AND NOT t.used AND t.expires_at > now() AND g.expires_at > now()")
        .bind(credential_digest).fetch_optional(&service.pool).await?;
    Ok(grant.map(|(id, account, installation, scopes)| McpAccess {
        id,
        account,
        installation,
        scopes,
    }))
}

pub(super) async fn still_authorized(
    service: &Service,
    credential_digest: &str,
) -> Result<bool, ApiError> {
    Ok(access(service, credential_digest).await?.is_some())
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum PluginAuthorizationScope {
    Read,
    Run,
    #[default]
    Manage,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct PluginAuthorizationCheck {
    credential_digest: String,
    #[serde(default)]
    scope: PluginAuthorizationScope,
}

/// An authenticated installation revalidates the scope of its pending plugin work.
pub(super) async fn plugin_authorization(
    State(service): State<Service>,
    Path(installation): Path<String>,
    headers: HeaderMap,
    Json(input): Json<PluginAuthorizationCheck>,
) -> Result<
    (
        [(axum::http::header::HeaderName, &'static str); 1],
        Json<bool>,
    ),
    ApiError,
> {
    let token = headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("");
    let valid: Option<(String,)> = query_as(
        "SELECT id FROM installations WHERE id = $1 AND token_digest = $2 AND owner_id IS NOT NULL",
    )
    .bind(&installation)
    .bind(digest(token))
    .fetch_optional(&service.pool)
    .await?;
    if valid.is_none() {
        return Err(ApiError::Http(
            StatusCode::UNAUTHORIZED,
            "Invalid installation identity",
        ));
    }
    let authorized = access(&service, &input.credential_digest)
        .await?
        .is_some_and(|grant| {
            let required_scope = match input.scope {
                PluginAuthorizationScope::Read => "read",
                PluginAuthorizationScope::Run => "run",
                PluginAuthorizationScope::Manage => "manage",
            };
            grant.installation == installation
                && grant.scopes.iter().any(|scope| scope == required_scope)
        });
    Ok((
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(authorized),
    ))
}

pub(super) fn unauthorized(service: &Service) -> Response {
    let mut response = (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "error": "unauthorized" })),
    )
        .into_response();
    response.headers_mut().insert(
        "www-authenticate",
        HeaderValue::from_str(&format!(
            "Bearer resource_metadata=\"{}/.well-known/oauth-protected-resource/mcp\"",
            service.origin,
        ))
        .unwrap(),
    );
    response
        .headers_mut()
        .insert("cache-control", HeaderValue::from_static("no-store"));
    response
}

pub(super) async fn handle(
    State(service): State<Service>,
    request: Request,
) -> Result<Response, ApiError> {
    let token = request
        .headers()
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split_once(' '))
        .filter(|(kind, _)| kind.eq_ignore_ascii_case("bearer"))
        .map_or("", |(_, value)| value);
    let credential_digest = digest(token);
    let Some(grant) = access(&service, &credential_digest).await? else {
        return Ok(unauthorized(&service));
    };

    super::consume_limit(&service.pool, &format!("mcp:{}", grant.id), 120).await?;
    relay::mcp(&service, grant, credential_digest, request).await
}

#[derive(Deserialize)]
pub(super) struct Registration {
    #[serde(default = "default_client_name")]
    client_name: String,
    redirect_uris: Vec<String>,
    token_endpoint_auth_method: Option<String>,
    grant_types: Option<Vec<String>>,
    response_types: Option<Vec<String>>,
}

fn default_client_name() -> String {
    "MCP client".into()
}

fn valid_client_name(name: &str) -> bool {
    !name.is_empty() && name.chars().count() <= 100 && !name.chars().any(char::is_control)
}

fn valid_redirects(redirects: &[String]) -> bool {
    (1..=10).contains(&redirects.len())
        && redirects.iter().all(|uri| {
            url::Url::parse(uri).is_ok_and(|url| {
                let loopback = url.scheme() == "http"
                    && ["localhost", "127.0.0.1", "[::1]"].contains(&url.host_str().unwrap_or(""));
                uri.len() <= 2048
                    && url.host_str().is_some()
                    && url.fragment().is_none()
                    && url.username().is_empty()
                    && url.password().is_none()
                    && (url.scheme() == "https" || loopback)
            })
        })
}

pub(super) async fn register(
    State(service): State<Service>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    Json(input): Json<Registration>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    super::consume_limit(
        &service.pool,
        &format!(
            "mcp-register:{}",
            super::network::rate_limit_address(peer.ip())
        ),
        10,
    )
    .await?;

    let unsupported_client_metadata = input
        .token_endpoint_auth_method
        .as_deref()
        .is_some_and(|method| method != "none")
        || input.grant_types.as_ref().is_some_and(|types| {
            types
                .iter()
                .any(|kind| !["authorization_code", "refresh_token"].contains(&kind.as_str()))
        })
        || input
            .response_types
            .as_ref()
            .is_some_and(|types| types.iter().any(|kind| kind != "code"))
        || !valid_client_name(&input.client_name);

    if !valid_redirects(&input.redirect_uris) || unsupported_client_metadata {
        return Err(ApiError::Http(
            StatusCode::BAD_REQUEST,
            "Register a public code-flow client with valid redirect URIs",
        ));
    }

    let id = random_token();
    query("INSERT INTO mcp_clients (id, name, redirect_uris) VALUES ($1, $2, $3)")
        .bind(&id)
        .bind(&input.client_name)
        .bind(&input.redirect_uris)
        .execute(&service.pool)
        .await?;

    Ok((
        StatusCode::CREATED,
        Json(json!({
            "client_id": id,
            "client_name": input.client_name,
            "redirect_uris": input.redirect_uris,
            "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
        })),
    ))
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value[key].as_str().unwrap_or("")
}

struct Authorization {
    client_id: String,
    name: String,
    client_domain: Option<String>,
    redirect_uri: String,
    challenge: String,
    scopes: Vec<String>,
}

fn redirect_matches(registered: &str, requested: &str) -> bool {
    if registered == requested {
        return true;
    }
    let (Ok(mut registered_url), Ok(requested_url)) =
        (url::Url::parse(registered), url::Url::parse(requested))
    else {
        return false;
    };
    // RFC 8252: native apps obtain an ephemeral loopback port. Keep every
    // other byte of the redirect fixed, and bind the code to the chosen URI.
    if registered_url.scheme() != "http"
        || !matches!(registered_url.host_str(), Some("127.0.0.1" | "[::1]"))
    {
        return false;
    }
    if registered_url.set_port(requested_url.port()).is_err() {
        return false;
    }
    registered_url.as_str() == requested
}

async fn authorization(
    service: &Service,
    params: &Value,
    client: Option<&cimd::Client<'_>>,
) -> Result<Authorization, ApiError> {
    let client_id = text(params, "client_id");
    let redirect = text(params, "redirect_uri");
    let challenge = text(params, "code_challenge");
    let resource = text(params, "resource");
    let valid_pkce = params["code_challenge_method"] == "S256"
        && challenge.len() == 43
        && challenge
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'));
    let valid_resource = resource.is_empty() || resource == format!("{}/mcp", service.origin);

    if params["response_type"] != "code"
        || !valid_pkce
        || !valid_resource
        || text(params, "state").len() > 2048
    {
        return Err(ApiError::Http(
            StatusCode::BAD_REQUEST,
            "Authorization requires a registered redirect, MCP resource and S256 PKCE",
        ));
    }

    let scopes: Vec<String> = match text(params, "scope") {
        "" => vec!["read".into()],
        scopes => scopes.split_whitespace().map(str::to_owned).collect(),
    };
    valid_scopes(&scopes)?;
    let invalid_client =
        || ApiError::Http(StatusCode::BAD_REQUEST, "Unknown client or redirect URI");
    let invalid_redirect = || {
        ApiError::Http(
            StatusCode::BAD_REQUEST,
            "Authorization requires a registered redirect, MCP resource and S256 PKCE",
        )
    };
    let (name, client_domain) = if let Some(client) = client {
        let document = match client.document(&service.origin).await {
            Err(cimd::FetchError::IdentityMismatch) => {
                revoke_cimd_bindings(service, client_id, None).await?;
                return Err(cimd::FetchError::IdentityMismatch.into());
            }
            Err(cimd::FetchError::InvalidMetadata { redirect_uris }) => {
                if !redirect_uris
                    .iter()
                    .any(|uri| cimd::redirect_matches(uri, redirect))
                {
                    revoke_cimd_bindings(service, client_id, Some(&redirect_uris)).await?;
                }
                return Err(cimd::FetchError::InvalidMetadata { redirect_uris }.into());
            }
            result => result?,
        };
        if !document
            .redirect_uris
            .iter()
            .any(|uri| cimd::redirect_matches(uri, redirect))
        {
            revoke_cimd_bindings(service, client_id, Some(&document.redirect_uris)).await?;
            return Err(invalid_redirect());
        }
        if !document.supports_grant("authorization_code") {
            return Err(cimd::FetchError::Invalid.into());
        }
        let url = url::Url::parse(client_id).map_err(|_| invalid_client())?;
        (
            document.client_name.clone(),
            Some(cimd::origin_label(&url).to_owned()),
        )
    } else {
        let registration: Option<(String, Vec<String>)> =
            query_as("SELECT name, redirect_uris FROM mcp_clients WHERE id = $1")
                .bind(client_id)
                .fetch_optional(&service.pool)
                .await?;
        let (name, redirects) = registration.ok_or_else(invalid_client)?;
        if !redirects.iter().any(|uri| redirect_matches(uri, redirect)) {
            return Err(invalid_redirect());
        }
        (name, None)
    };
    Ok(Authorization {
        client_id: client_id.into(),
        name,
        client_domain,
        redirect_uri: redirect.into(),
        challenge: challenge.into(),
        scopes,
    })
}

pub(super) async fn authorize(
    State(service): State<Service>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    axum::extract::Query(params): axum::extract::Query<std::collections::HashMap<String, String>>,
) -> Result<Response, ApiError> {
    if params
        .get("client_id")
        .is_some_and(|id| cimd::is_identifier(id))
    {
        super::consume_limit(
            &service.pool,
            &format!("mcp-cimd:{}", super::network::rate_limit_address(peer.ip())),
            60,
        )
        .await?;
    }
    let client = match service
        .mcp_clients
        .reserve(params.get("client_id").map_or("", String::as_str))
    {
        Ok(client) => client,
        Err(error) => return Ok(error.authorization_response()),
    };
    match authorization(&service, &json!(params), client.as_ref()).await {
        Ok(_) => {}
        Err(ApiError::McpClientMetadata(error)) => return Ok(error.authorization_response()),
        Err(error) => return Err(error),
    }
    let mut destination = url::Url::parse(&format!("{}/authorize", service.origin)).unwrap();
    destination.query_pairs_mut().extend_pairs(&params);
    Ok(axum::response::Redirect::temporary(destination.as_str()).into_response())
}

pub(super) async fn preview(
    State(service): State<Service>,
    headers: HeaderMap,
    Json(params): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let account = installations::account(&service, &headers, &Method::POST).await?;
    if cimd::is_identifier(text(&params, "client_id")) {
        super::consume_limit(&service.pool, &format!("mcp-cimd-preview:{account}"), 60).await?;
    }
    let client = service.mcp_clients.reserve(text(&params, "client_id"))?;
    let details = authorization(&service, &params, client.as_ref()).await?;

    let owned_installations = installations::list(&service.pool, &account, &service.relay)
        .await?
        .into_iter()
        .filter(|installation| installation["role"] == "owner")
        .collect::<Vec<_>>();
    let session_digest = digest(super::session_token(&headers));
    let recent_proof = super::account::has_recent_proof(&service.pool, &session_digest).await?;

    let mut client = json!({
        "client_id": details.client_id,
        "client_name": details.name,
        "redirect_uri": details.redirect_uri,
    });
    if let Some(domain) = details.client_domain {
        client["client_domain"] = domain.into();
    }
    Ok(Json(json!({
        "client": client,
        "resource": format!("{}/mcp", service.origin),
        "scopes": details.scopes,
        "installations": owned_installations,
        "confirmationRequired": !recent_proof,
    })))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Consent {
    parameters: Value,
    installation_id: String,
    approved: bool,
}

pub(super) async fn consent(
    State(service): State<Service>,
    headers: HeaderMap,
    Json(input): Json<Consent>,
) -> Result<Json<Value>, ApiError> {
    let account = if input.approved {
        super::account::confirmed_session(&service, &headers)
            .await?
            .0
    } else {
        installations::account(&service, &headers, &Method::POST).await?
    };
    super::consume_limit(&service.pool, &format!("mcp-consent:{account}"), 30).await?;
    let client = service
        .mcp_clients
        .reserve(text(&input.parameters, "client_id"))?;
    let details = authorization(&service, &input.parameters, client.as_ref()).await?;
    let mut redirect = url::Url::parse(&details.redirect_uri).unwrap();
    if let Some(state) = input.parameters["state"].as_str() {
        redirect.query_pairs_mut().append_pair("state", state);
    }
    if !input.approved {
        redirect
            .query_pairs_mut()
            .append_pair("error", "access_denied");
    } else {
        let code = random_token();
        let mut transaction = service.pool.begin().await?;
        installations::lock_confirmed_owner(
            &mut transaction,
            &headers,
            &input.installation_id,
            &account,
        )
        .await?;

        if let Some(domain) = &details.client_domain {
            // Only a confirmed owner can persist a CIMD client. The row holds
            // its stable identity. Redirects always come from the document.
            query("INSERT INTO mcp_clients (id, name, redirect_uris) VALUES ($1, $2, '{}') ON CONFLICT (id) DO UPDATE SET name = EXCLUDED.name")
                .bind(&details.client_id)
                .bind(domain)
                .execute(&mut *transaction)
                .await?;
        } else {
            // Hold the registered client's key through code creation so
            // maintenance cannot delete it after the validation above.
            let client: Option<(String,)> =
                query_as("SELECT id FROM mcp_clients WHERE id = $1 FOR KEY SHARE")
                    .bind(&details.client_id)
                    .fetch_optional(&mut *transaction)
                    .await?;
            if client.is_none() {
                return Err(ApiError::Http(
                    StatusCode::BAD_REQUEST,
                    "Unknown client or redirect URI",
                ));
            }
        }

        query("DELETE FROM mcp_codes WHERE grant_id IS NULL AND expires_at <= now()")
            .execute(&mut *transaction)
            .await?;
        query("INSERT INTO mcp_codes (digest, account_id, installation_id, client_id, redirect_uri, challenge, scopes, expires_at) VALUES ($1, $2, $3, $4, $5, $6, $7, now() + interval '5 minutes')")
            .bind(digest(&code)).bind(&account).bind(input.installation_id).bind(details.client_id)
            .bind(details.redirect_uri).bind(details.challenge).bind(details.scopes).execute(&mut *transaction).await?;
        transaction.commit().await?;
        redirect.query_pairs_mut().append_pair("code", &code);
    }
    redirect
        .query_pairs_mut()
        .append_pair("iss", &service.origin);
    Ok(Json(json!({ "redirect": redirect.as_str() })))
}

struct OAuthError(&'static str);

impl IntoResponse for OAuthError {
    fn into_response(self) -> Response {
        (StatusCode::BAD_REQUEST, Json(json!({ "error": self.0 }))).into_response()
    }
}

pub(super) async fn exchange(
    State(service): State<Service>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: HeaderMap,
    axum::extract::Form(params): axum::extract::Form<std::collections::HashMap<String, String>>,
) -> Response {
    if let Err(error) = super::consume_limit(
        &service.pool,
        &format!(
            "mcp-token:{}",
            super::network::rate_limit_address(peer.ip())
        ),
        60,
    )
    .await
    {
        return error.into_response();
    }
    let params = json!(params);
    if cimd::is_identifier(text(&params, "client_id"))
        && (headers.contains_key("authorization")
            || ["client_secret", "client_assertion", "client_assertion_type"]
                .iter()
                .any(|key| params.get(key).is_some()))
    {
        return OAuthError("invalid_client").into_response();
    }
    match exchange_tokens(&service, &params).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}

fn verifier_challenge(params: &Value) -> Option<String> {
    use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
    use sha2::{Digest, Sha256};

    let verifier = text(params, "code_verifier");
    let valid = (43..=128).contains(&verifier.len())
        && verifier
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-._~".contains(&byte));
    valid.then(|| URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())))
}

struct TokenClient {
    document: Result<std::sync::Arc<cimd::Document>, cimd::FetchError>,
    redirect_uri: String,
}

impl TokenClient {
    fn redirect_uris(&self) -> Option<&[String]> {
        match &self.document {
            Ok(document) => Some(&document.redirect_uris),
            Err(cimd::FetchError::InvalidMetadata { redirect_uris }) => Some(redirect_uris),
            _ => None,
        }
    }

    fn verify(&self, grant_type: &str) -> Result<&cimd::Document, TokenClientError> {
        if let Some(uris) = self.redirect_uris()
            && !uris
                .iter()
                .any(|uri| cimd::redirect_matches(uri, &self.redirect_uri))
        {
            return Err(TokenClientError::RedirectRemoved);
        }
        match &self.document {
            Ok(document) if document.supports_grant(grant_type) => Ok(document),
            Err(cimd::FetchError::IdentityMismatch) => Err(TokenClientError::IdentityMismatch),
            Err(cimd::FetchError::Unavailable) => Err(TokenClientError::Unavailable),
            _ => Err(TokenClientError::Invalid),
        }
    }
}

enum TokenClientError {
    Invalid,
    RedirectRemoved,
    IdentityMismatch,
    Unavailable,
}

impl IntoResponse for TokenClientError {
    fn into_response(self) -> Response {
        match self {
            Self::Unavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                [("retry-after", "5")],
                Json(json!({"error": "temporarily_unavailable"})),
            )
                .into_response(),
            Self::Invalid | Self::RedirectRemoved | Self::IdentityMismatch => {
                OAuthError("invalid_client").into_response()
            }
        }
    }
}

async fn token_client(
    service: &Service,
    params: &Value,
    challenge: Option<&str>,
    client: &cimd::Client<'_>,
) -> Result<Option<TokenClient>, ApiError> {
    let id = text(params, "client_id");
    if !resource_matches(service, params) {
        return Ok(None);
    }

    // Only a valid unconsumed credential can trigger a fetch. Recheck it under
    // the existing token transaction locks after the network request completes.
    let redirect: Option<(String,)> = match text(params, "grant_type") {
        "authorization_code" if challenge.is_some() => query_as("SELECT redirect_uri FROM mcp_codes WHERE digest = $1 AND client_id = $2 AND redirect_uri = $3 AND challenge = $4 AND grant_id IS NULL AND expires_at > now()")
            .bind(digest(text(params, "code"))).bind(id).bind(text(params, "redirect_uri")).bind(challenge)
            .fetch_optional(&service.pool).await?,
        "refresh_token" => query_as("SELECT c.redirect_uri FROM mcp_tokens t JOIN mcp_grants g ON g.id = t.grant_id JOIN mcp_codes c ON c.grant_id = g.id WHERE t.digest = $1 AND g.client_id = $2 AND t.kind = 'refresh' AND NOT t.used AND t.expires_at > now() AND g.expires_at > now()")
            .bind(digest(text(params, "refresh_token"))).bind(id)
            .fetch_optional(&service.pool).await?,
        _ => None,
    };
    let Some((redirect_uri,)) = redirect else {
        return Ok(None);
    };
    let document = client.document(&service.origin).await;
    Ok(Some(TokenClient {
        document,
        redirect_uri,
    }))
}

async fn exchange_tokens(service: &Service, params: &Value) -> Result<Response, ApiError> {
    let challenge = verifier_challenge(params);
    let client = match service.mcp_clients.reserve(text(params, "client_id")) {
        Ok(client) => client,
        Err(error) => return Ok(error.authorization_response()),
    };
    let token_client = match client.as_ref() {
        Some(client) => token_client(service, params, challenge.as_deref(), client).await?,
        None => None,
    };
    exchange_validated_tokens(service, params, challenge.as_deref(), token_client).await
}

/// Discard established grants and pending codes tied to an invalid identity or
/// a removed callback. Callers keep the same CIMD reservation through commit.
async fn revoke_cimd_bindings(
    service: &Service,
    id: &str,
    allowed_redirects: Option<&[String]>,
) -> Result<(), ApiError> {
    let mut transaction = service.pool.begin().await?;
    if let Some(allowed) = allowed_redirects {
        let bindings: Vec<(String, Option<String>, String)> =
            query_as("SELECT digest, grant_id, redirect_uri FROM mcp_codes WHERE client_id = $1")
                .bind(id)
                .fetch_all(&mut *transaction)
                .await?;
        let mut grants = Vec::new();
        let mut codes = Vec::new();
        for (code, grant, callback) in bindings {
            if !allowed
                .iter()
                .any(|uri| cimd::redirect_matches(uri, &callback))
            {
                if let Some(grant) = grant {
                    grants.push(grant);
                } else {
                    codes.push(code);
                }
            }
        }
        query("DELETE FROM mcp_grants WHERE id = ANY($1)")
            .bind(grants)
            .execute(&mut *transaction)
            .await?;
        query("DELETE FROM mcp_codes WHERE digest = ANY($1)")
            .bind(codes)
            .execute(&mut *transaction)
            .await?;
    } else {
        query("DELETE FROM mcp_grants WHERE client_id = $1")
            .bind(id)
            .execute(&mut *transaction)
            .await?;
        query("DELETE FROM mcp_codes WHERE client_id = $1")
            .bind(id)
            .execute(&mut *transaction)
            .await?;
    }
    transaction.commit().await?;
    Ok(())
}

async fn exchange_validated_tokens(
    service: &Service,
    params: &Value,
    challenge: Option<&str>,
    token_client: Option<TokenClient>,
) -> Result<Response, ApiError> {
    if let Some(client) = &token_client {
        // Preflight proved possession of an unconsumed credential. If its
        // binding is lost, revoke every affected credential before proceeding.
        let revoked_redirects = match client.verify(text(params, "grant_type")) {
            Err(TokenClientError::IdentityMismatch) => Some(None),
            Err(TokenClientError::RedirectRemoved) => Some(client.redirect_uris()),
            _ => None,
        };
        if let Some(redirects) = revoked_redirects {
            revoke_cimd_bindings(service, text(params, "client_id"), redirects).await?;
            return Ok(OAuthError("invalid_client").into_response());
        }
    }
    let mut transaction = service.pool.begin().await?;
    let (grant_id, scopes, issue_refresh_token) = match text(params, "grant_type") {
        "authorization_code" => {
            let code: Option<AuthorizationCode> = query_as("SELECT c.grant_id, c.account_id, c.installation_id, c.client_id, c.redirect_uri, c.challenge, c.scopes, cl.name AS label FROM mcp_codes c JOIN mcp_clients cl ON cl.id = c.client_id JOIN installations i ON i.id = c.installation_id AND i.owner_id = c.account_id WHERE c.digest = $1 AND c.grant_id IS NULL AND c.expires_at > now() FOR UPDATE OF c FOR SHARE OF i")
                .bind(digest(text(params, "code"))).fetch_optional(&mut *transaction).await?;
            let code = if let Some(code) = code {
                code
            } else {
                // Lock the grant, not its immutable consumed code, so refresh
                // replay and code replay use the same deletion lock order.
                let used: Option<AuthorizationCode> = query_as("SELECT c.grant_id, c.account_id, c.installation_id, c.client_id, c.redirect_uri, c.challenge, c.scopes, cl.name AS label FROM mcp_codes c JOIN mcp_grants g ON g.id = c.grant_id JOIN mcp_clients cl ON cl.id = c.client_id JOIN installations i ON i.id = c.installation_id AND i.owner_id = c.account_id WHERE c.digest = $1 FOR UPDATE OF g FOR SHARE OF i")
                    .bind(digest(text(params, "code"))).fetch_optional(&mut *transaction).await?;
                let Some(used) = used else {
                    return Ok(OAuthError("invalid_grant").into_response());
                };
                used
            };
            if text(params, "client_id") != code.client_id
                || text(params, "redirect_uri") != code.redirect_uri
                || challenge != Some(code.challenge.as_str())
                || !resource_matches(service, params)
            {
                return Ok(OAuthError("invalid_grant").into_response());
            }
            if let Some(grant) = code.grant_id {
                query("DELETE FROM mcp_grants WHERE id = $1")
                    .bind(grant)
                    .execute(&mut *transaction)
                    .await?;
                transaction.commit().await?;
                return Ok(OAuthError("invalid_grant").into_response());
            }
            let issue_refresh_token = if cimd::is_identifier(&code.client_id) {
                let Some(client) = token_client else {
                    return Ok(OAuthError("invalid_grant").into_response());
                };
                match client.verify("authorization_code") {
                    Ok(document) => document.supports_grant("refresh_token"),
                    Err(error) => return Ok(error.into_response()),
                }
            } else {
                true
            };
            let grant = random_token();
            query("INSERT INTO mcp_grants (id, account_id, installation_id, client_id, label, scopes, expires_at) VALUES ($1, $2, $3, $4, $5, $6, now() + interval '30 days')")
                .bind(&grant).bind(code.account_id).bind(code.installation_id).bind(code.client_id).bind(code.label).bind(&code.scopes).execute(&mut *transaction).await?;
            query("UPDATE mcp_codes SET grant_id = $2 WHERE digest = $1")
                .bind(digest(text(params, "code")))
                .bind(&grant)
                .execute(&mut *transaction)
                .await?;
            (grant, code.scopes, issue_refresh_token)
        }
        "refresh_token" => {
            let previous: Option<(String, Vec<String>, bool, String)> = query_as("SELECT g.id, t.scopes, t.used, g.client_id FROM mcp_tokens t JOIN mcp_grants g ON g.id = t.grant_id JOIN installations i ON i.id = g.installation_id AND i.owner_id = g.account_id WHERE t.digest = $1 AND t.kind = 'refresh' AND t.expires_at > now() AND g.expires_at > now() FOR UPDATE OF g, t FOR SHARE OF i")
                .bind(digest(text(params, "refresh_token"))).fetch_optional(&mut *transaction).await?;
            let Some((grant, mut scopes, used, client)) = previous else {
                return Ok(OAuthError("invalid_grant").into_response());
            };
            if text(params, "client_id") != client || !resource_matches(service, params) {
                return Ok(OAuthError("invalid_grant").into_response());
            }
            if used {
                query("DELETE FROM mcp_grants WHERE id = $1")
                    .bind(grant)
                    .execute(&mut *transaction)
                    .await?;
                transaction.commit().await?;
                return Ok(OAuthError("invalid_grant").into_response());
            }
            if cimd::is_identifier(&client) {
                let Some(client) = token_client else {
                    return Ok(OAuthError("invalid_grant").into_response());
                };
                if let Err(error) = client.verify("refresh_token") {
                    return Ok(error.into_response());
                }
            }
            let requested = text(params, "scope");
            if !requested.is_empty() {
                let narrowed: Vec<String> =
                    requested.split_whitespace().map(str::to_owned).collect();
                if narrowed.is_empty() || narrowed.iter().any(|scope| !scopes.contains(scope)) {
                    return Ok(OAuthError("invalid_scope").into_response());
                }
                scopes = narrowed;
            }
            query("UPDATE mcp_tokens SET used = true WHERE digest = $1")
                .bind(digest(text(params, "refresh_token")))
                .execute(&mut *transaction)
                .await?;
            query("UPDATE mcp_grants SET scopes = $2, expires_at = now() + interval '30 days' WHERE id = $1").bind(&grant).bind(&scopes).execute(&mut *transaction).await?;
            (grant, scopes, true)
        }
        _ => return Ok(OAuthError("unsupported_grant_type").into_response()),
    };
    let access = random_token();
    let refresh = issue_refresh_token.then(random_token);
    query("INSERT INTO mcp_tokens (digest, grant_id, kind, scopes, expires_at)
        SELECT $1::text, $2::text, 'access', $3::text[], now() + interval '1 hour'
        UNION ALL SELECT $4::text, $2, 'refresh', $3, now() + interval '30 days' WHERE $4 IS NOT NULL")
        .bind(digest(&access)).bind(grant_id).bind(&scopes).bind(refresh.as_deref().map(digest)).execute(&mut *transaction).await?;
    transaction.commit().await?;
    let mut response = json!({
        "access_token": access,
        "token_type": "Bearer",
        "expires_in": 3600,
        "scope": scopes.join(" "),
    });
    if let Some(refresh) = refresh {
        response["refresh_token"] = refresh.into();
    }
    Ok(Json(response).into_response())
}

fn resource_matches(service: &Service, params: &Value) -> bool {
    let resource = text(params, "resource");
    resource.is_empty() || resource == format!("{}/mcp", service.origin)
}

pub(super) async fn revoke_token(
    State(service): State<Service>,
    axum::extract::Form(params): axum::extract::Form<std::collections::HashMap<String, String>>,
) -> Result<Json<Value>, ApiError> {
    let params = json!(params);
    query("DELETE FROM mcp_grants g USING mcp_tokens t WHERE t.grant_id = g.id AND t.digest = $1 AND g.client_id = $2")
        .bind(digest(text(&params, "token"))).bind(text(&params, "client_id")).execute(&service.pool).await?;
    Ok(Json(json!({})))
}

pub(super) async fn resource_metadata(State(service): State<Service>) -> Json<Value> {
    Json(json!({
        "resource": format!("{}/mcp", service.origin),
        "authorization_servers": [service.origin],
        "scopes_supported": SCOPES,
        "bearer_methods_supported": ["header"],
        "resource_name": "Cairn",
    }))
}

pub(super) async fn server_metadata(State(service): State<Service>) -> Json<Value> {
    let origin = &service.origin;
    Json(json!({
        "issuer": origin,
        "authorization_endpoint": format!("{origin}/oauth/authorize"),
        "token_endpoint": format!("{origin}/oauth/token"),
        "registration_endpoint": format!("{origin}/oauth/register"),
        "revocation_endpoint": format!("{origin}/oauth/revoke"),
        "response_types_supported": ["code"],
        "grant_types_supported": ["authorization_code", "refresh_token"],
        "code_challenge_methods_supported": ["S256"],
        "client_id_metadata_document_supported": true,
        "authorization_response_iss_parameter_supported": true,
        "token_endpoint_auth_methods_supported": ["none"],
        "scopes_supported": SCOPES,
    }))
}

pub(super) async fn public_security(request: Request, next: axum::middleware::Next) -> Response {
    let public_file = request
        .uri()
        .path()
        .starts_with("/api/public/installations/");
    let mut response = next.run(request).await;
    let conversation_page = response
        .extensions()
        .get::<relay::PublicConversationPage>()
        .is_some();
    let beacon_offline_page = response
        .extensions()
        .get::<relay::PublicOfflinePage>()
        .is_some();
    let client_document = response
        .extensions()
        .get::<cimd::PublicDocument>()
        .is_some();
    let headers = response.headers_mut();
    if !client_document {
        headers.insert("cache-control", HeaderValue::from_static("no-store"));
    }
    for (name, value) in [
        ("x-content-type-options", "nosniff"),
        ("content-security-policy", "default-src 'none'; sandbox"),
        ("referrer-policy", "no-referrer"),
        ("x-robots-tag", "noindex, nofollow"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    headers.remove("set-cookie");

    if public_file {
        headers.insert("access-control-allow-origin", HeaderValue::from_static("*"));
        headers.remove("access-control-allow-credentials");
        let active_content = headers
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.split(';').next())
            .is_some_and(|media_type| {
                media_type.trim().eq_ignore_ascii_case("text/html")
                    || media_type.trim().eq_ignore_ascii_case("image/svg+xml")
            });
        if conversation_page {
            headers.insert(
                "x-robots-tag",
                HeaderValue::from_static("noindex, nofollow, noarchive"),
            );
            headers.insert(
                "content-security-policy",
                HeaderValue::from_static(
                    "default-src 'none'; style-src 'unsafe-inline'; sandbox allow-downloads",
                ),
            );
        }
        if active_content && !beacon_offline_page && !conversation_page {
            headers.insert(
                "content-disposition",
                HeaderValue::from_static("attachment"),
            );
        }
    }

    response
}
