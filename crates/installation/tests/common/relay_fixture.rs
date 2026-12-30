//! Test transport for installation handlers. This is a synthetic authenticated
//! relay seam, never a browser login, OAuth authority or application web host.
//! The browser journeys use the real beacon and installation binaries.
use axum::{
    Json, Router,
    extract::{Request, State},
    http::{HeaderMap, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{any, get, post},
};
use cairn_installation::{
    auth::{InstallationIdentity, InstallationRole, digest, token},
    error::{Error, Result},
    service::Service,
    validation::text,
};
use cairn_protocol::{TaskAuthorGrant, TaskAuthorPolicy};
use serde_json::{Value, json};
use std::sync::Arc;
use tokio::io::AsyncWriteExt;
use tower::ServiceExt;

async fn register_context(service: &Service, context: Value) -> String {
    let value = token();
    service
        .store
        .set(&format!("test-relay:{}", digest(&value)), context, None)
        .await
        .unwrap();
    value
}

pub async fn context(service: &Service) -> Value {
    let value = register_context(service, json!({})).await;
    json!({ "value": value })
}

/// A relay context for another Cairn account, as a member of the installation.
pub async fn member_context(service: &Service, account: &str) -> Value {
    let value = register_context(service, json!({ "account": account })).await;
    json!({ "value": value })
}

pub async fn grant(service: &Service, scopes: &[&str]) -> String {
    register_context(service, json!({ "scopes": scopes })).await
}

const NATIVE_ACCOUNTS: &str = "test-relay:native-accounts";

/// Keep the initial account set independent of the installation's expiring cache.
pub async fn serve_seeded_native_accounts(service: &Service) {
    let proof = service.store.kv("native-authority").await.unwrap().unwrap();
    service
        .store
        .set(NATIVE_ACCOUNTS, proof["accounts"].clone(), None)
        .await
        .unwrap();
}

pub async fn native_authority_unavailable(service: &Service) {
    service
        .store
        .set("test-relay:native-authority-unavailable", json!(true), None)
        .await
        .unwrap();
}

pub async fn router(service: Arc<Service>) -> Result<Router> {
    claimed(&service).await?;
    installation_router(service).await
}

async fn installation_router(service: Arc<Service>) -> Result<Router> {
    let installation = cairn_installation::http::router(service.clone()).await?;
    let mcp = installation.clone();
    // The synthetic authority advertises /mcp, just like the beacon authority.
    // Dispatch its verified request through the real installation MCP route.
    Ok(installation
        .route(
            "/mcp",
            any(move |request: Request| {
                let installation = mcp.clone();
                async move { installation.oneshot(request).await.unwrap() }
            }),
        )
        .layer(middleware::from_fn_with_state(service, transport)))
}

async fn transport(
    State(service): State<Arc<Service>>,
    mut request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_owned();
    let bearer = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "));
    let supplied = request
        .headers()
        .get("x-test-relay-token")
        .and_then(|value| value.to_str().ok())
        .or(if path == "/mcp" { bearer } else { None });
    if let Some(value) = supplied
        && request.extensions().get::<InstallationIdentity>().is_none()
    {
        match service
            .store
            .kv(&format!("test-relay:{}", digest(value)))
            .await
        {
            Ok(Some(context)) => {
                let mut identity = match context["account"].as_str() {
                    Some(account) => {
                        InstallationIdentity::trusted(InstallationRole::Member, account)
                    }
                    None => InstallationIdentity::trusted(InstallationRole::Owner, "fixture-owner"),
                };
                if path == "/mcp" {
                    identity.mcp_scopes = serde_json::from_value(context["scopes"].clone()).ok();
                    identity.mcp_credential_digest = Some(digest(value));
                    *request.uri_mut() = "/api/mcp".parse().unwrap();
                }
                request.extensions_mut().insert(identity);
            }
            Ok(None) => {}
            Err(error) => return error.into_response(),
        }
    }
    // Test recipients use the same public capability as the beacon relay.
    if path.starts_with("/api/public/installations/") {
        let value = path.rsplit('/').next().unwrap();
        let mut identity = InstallationIdentity::trusted(InstallationRole::Member, "");
        identity.public_artifact = Some(value.into());
        request.extensions_mut().insert(identity);
        request.headers_mut().remove(header::ORIGIN);
        *request.uri_mut() = format!("/api/shared-artifacts/{value}").parse().unwrap();
    }
    next.run(request).await
}

/// The fixture Beacon's members: each holds one membership until it is removed.
const MEMBERS: &str = "test-relay-members";

/// Make the account a current member of the fixture installation, with this membership.
pub async fn add_member(service: &Service, account: &str, access: &str) {
    let mut members = service.store.kv(MEMBERS).await.unwrap().unwrap_or_default();
    members[account] = json!({ "accessId": access });
    service.store.set(MEMBERS, members, None).await.unwrap();
}

pub async fn remove_member(service: &Service, account: &str) {
    let mut members = service.store.kv(MEMBERS).await.unwrap().unwrap_or_default();
    if let Some(members) = members.as_object_mut() {
        members.remove(account);
    }
    service.store.set(MEMBERS, members, None).await.unwrap();
}

/// Make the fixture Beacon's membership endpoint fail, or answer again.
pub async fn authority_unavailable(service: &Service, unavailable: bool) {
    if unavailable {
        service
            .store
            .set(AUTHORITY_DOWN, json!(true), None)
            .await
            .unwrap();
    } else {
        service.store.delete(AUTHORITY_DOWN).await.unwrap();
    }
}

const AUTHORITY_DOWN: &str = "test-relay-authority-down";

/// A member who may use the agent, as if the owner gave the access from the apps.
pub async fn allow_member(service: &Service, account: &str, agent: &str) {
    let access = format!("membership-{account}");
    add_member(service, account, &access).await;
    let (agent, account) = (agent.to_owned(), account.to_owned());
    service
        .store
        .transaction(move |db| {
            db.0.execute(
                "INSERT OR IGNORE INTO agent_account_access VALUES(?1,?2,?3,0)",
                [agent, account, access],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

async fn fixture_live(
    State(service): State<Arc<Service>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response> {
    use axum::http::StatusCode;
    if headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        != Some("Bearer fixture-only")
    {
        return Ok(StatusCode::UNAUTHORIZED.into_response());
    }
    let Some(chat) = service.store.kv("test-live-chat").await? else {
        return Ok(StatusCode::NOT_IMPLEMENTED.into_response());
    };
    if body["chatId"] != chat {
        return Ok(StatusCode::NOT_FOUND.into_response());
    }
    let id = "a".repeat(32);
    let url = format!("https://{id}.live.example/_live/enter#fixture");
    let response = match text(&body, "action") {
        "list" => json!({
            "sessions": [{
                "id": id,
                "kind": "web",
                "title": "Project",
                "ready": true,
                "remaining": 300,
                "controlled": false,
                "shared": false,
            }],
        }),
        "open" if body["id"] == "b".repeat(32) => {
            if body["ownerId"] != "fixture-owner" {
                return Ok(StatusCode::FORBIDDEN.into_response());
            }
            json!({ "url": format!("https://{}.live.example/_live/enter#fixture", "b".repeat(32)) })
        }
        "input" | "frame" if body["id"] == "c".repeat(32) => {
            return Ok(StatusCode::CONFLICT.into_response());
        }
        "frame" if body["id"] == "b".repeat(32) && body["event"]["reference"] == "historical" => {
            assert_eq!(body["event"]["marks"][0]["action"], "redact");
            json!({ "jpeg": "flattened", "annotated": true })
        }
        "input"
            if body["id"] == "b".repeat(32)
                && body["event"] == json!({ "action": "key", "key": "Home" }) =>
        {
            json!({ "jpeg": service.store.kv("test-live-jpeg").await? })
        }
        "frame" if body["id"] == "b".repeat(32) => {
            json!({ "jpeg": service.store.kv("test-live-jpeg").await? })
        }
        _ if body["id"] != id => return Ok(StatusCode::NOT_FOUND.into_response()),
        "open" | "share" => json!({ "url": url }),
        "stop" | "revoke" => json!({ "ok": true }),
        _ => return Ok(StatusCode::BAD_REQUEST.into_response()),
    };
    Ok(Json(response).into_response())
}

fn check_installation_token(headers: &HeaderMap) -> Result<()> {
    if headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        != Some("Bearer fixture-only")
    {
        return Err(Error::unauthorized("Incorrect fixture installation token."));
    }
    Ok(())
}

async fn fixture_task_authors(
    State(service): State<Arc<Service>>,
    headers: HeaderMap,
) -> Result<Json<TaskAuthorPolicy>> {
    check_installation_token(&headers)?;

    if service.store.kv(AUTHORITY_DOWN).await?.is_some() {
        return Err(Error::unavailable("Synthetic membership outage."));
    }
    let members = service.store.kv(MEMBERS).await?.unwrap_or_default();
    Ok(Json(TaskAuthorPolicy {
        owner: TaskAuthorGrant {
            account_id: "fixture-owner".to_owned(),
            access_id: "fixture-owner".to_owned(),
        },
        members: members
            .as_object()
            .into_iter()
            .flatten()
            .map(|(account, access)| TaskAuthorGrant {
                account_id: account.clone(),
                access_id: access["accessId"].as_str().unwrap_or_default().to_owned(),
            })
            .collect(),
    }))
}

async fn fixture_native_authority(
    State(service): State<Arc<Service>>,
    headers: HeaderMap,
) -> Result<Json<Value>> {
    check_installation_token(&headers)?;

    if service
        .store
        .kv("test-relay:native-authority-unavailable")
        .await?
        .is_some()
    {
        return Err(Error::unavailable(
            "Fixture native authority is unavailable.",
        ));
    }

    if let Some(accounts) = service.store.kv(NATIVE_ACCOUNTS).await? {
        return Ok(Json(accounts));
    }

    Ok(Json(json!({
        "00000000-0000-4000-8000-000000000010": {
            "email": "owner@example.test",
            "accessId": "owner:fixture",
        },
        "00000000-0000-4000-8000-000000000011": {
            "email": "member@example.test",
            "accessId": "member:fixture",
        },
    })))
}

async fn fixture_plugin_authorization(
    State(service): State<Arc<Service>>,
    headers: HeaderMap,
    Json(input): Json<Value>,
) -> Result<Json<bool>> {
    check_installation_token(&headers)?;
    let context = service
        .store
        .kv(&format!("test-relay:{}", text(&input, "credentialDigest")))
        .await?;
    let required_scope = input["scope"].as_str().unwrap_or("manage");
    Ok(Json(context.is_some_and(|context| {
        context["scopes"]
            .as_array()
            .is_some_and(|scopes| scopes.iter().any(|scope| scope == required_scope))
    })))
}

/// Synthetic authority for installation-only worker/handler tests.
pub async fn claimed(service: &Service) -> Result<()> {
    // Integration tests need the real binary; the worker_fixture example
    // already dispatches the private worker subcommand in its own executable.
    if let Some(executable) = option_env!("CARGO_BIN_EXE_cairn") {
        service.code_mode.use_worker(executable.into());
    }

    let directory = service.config.data_dir.join("installation-relay");
    tokio::fs::create_dir_all(&directory).await?;
    let path = directory.join("identity.json");
    let previous_origin = if path.exists() {
        if service.synchronize_task_authors().await.is_ok() {
            return Ok(());
        }
        let previous: Value = serde_json::from_slice(&tokio::fs::read(&path).await?)?;
        Some(text(&previous, "origin").to_owned())
    } else {
        None
    };
    // Rebind the same fixture origin after a process restart so existing links
    // remain readable. Another router in the same runtime reuses the live server.
    let port = previous_origin
        .as_ref()
        .and_then(|origin| url::Url::parse(origin).ok())
        .and_then(|origin| origin.port())
        .unwrap_or(0);
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await?;
    let origin = format!("http://{}", listener.local_addr()?);
    // Handler tests keep their synthetic owner, but exercise the real
    // installation handlers and the same HTTP policy lookup as production.
    let app = installation_router(Arc::new(service.clone()))
        .await?
        .route(
            "/api/relay/00000000-0000-4000-8000-000000000055/live",
            get(|| async { axum::http::StatusCode::NOT_IMPLEMENTED })
                .post(fixture_live)
                .with_state(Arc::new(service.clone())),
        )
        .route(
            "/api/relay/00000000-0000-4000-8000-000000000055/task-authors",
            get(fixture_task_authors).with_state(Arc::new(service.clone())),
        )
        .route(
            "/api/relay/00000000-0000-4000-8000-000000000055/native-authority",
            get(fixture_native_authority).with_state(Arc::new(service.clone())),
        )
        .route(
            "/api/relay/00000000-0000-4000-8000-000000000055/plugin-mcp-authorization",
            post(fixture_plugin_authorization).with_state(Arc::new(service.clone())),
        )
        .route(
            "/api/relay/00000000-0000-4000-8000-000000000055/mcp-authorization",
            post(fixture_plugin_authorization).with_state(Arc::new(service.clone())),
        );
    let shutdown = service.shutdown.clone();

    let identity = serde_json::to_vec(&json!({
        "origin": origin,
        "installationId": "00000000-0000-4000-8000-000000000055",
        "token": "fixture-only",
    }))?;

    let mut file = tokio::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)
        .await?;
    file.write_all(&identity).await?;
    file.flush().await?;

    tokio::spawn(async move {
        axum::serve(listener, app)
            .with_graceful_shutdown(shutdown.cancelled_owned())
            .await
            .unwrap();
    });
    Ok(())
}
