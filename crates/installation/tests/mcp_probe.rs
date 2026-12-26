use common::McpFixture;

use crate::common;

use axum::{
    Json, Router,
    body::{Body, Bytes},
    extract::{Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use cairn_contracts::{AuthKind, ProbeMcpInput, ProbeMcpOutput};
use cairn_installation::{config::Config, service::Service};
use futures_util::{StreamExt, stream};
use serde_json::{Value, json};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicUsize, Ordering},
};
use tempfile::TempDir;

const PRIVATE_NETWORK: &str = "Private network access is disabled for this connection.";

/// Answers MCP anonymously on `/open/mcp`, asks for OAuth on `/oauth/mcp` and
/// for an unspecified token on `/token/mcp`.
async fn upstream() -> String {
    upstream_with_catalogue_fallback(false, false).await
}

async fn upstream_with_catalogue_fallback(valid_discovery: bool, slow_challenge: bool) -> String {
    let (listener, address) = common::bind().await;
    let origin = format!("http://{address}");
    let app = Router::new()
        .route("/open/mcp", post(open))
        .route("/modern/mcp", post(modern))
        .route("/public-oauth/mcp", post(public_oauth))
        .route("/public-oauth/resource", get(public_oauth_resource))
        .route("/oauth/mcp", post(oauth))
        .route(
            "/catalogue/mcp",
            if slow_challenge {
                post(slow_protected_catalogue)
            } else {
                post(protected_catalogue)
            },
        )
        .route(
            "/catalogue/resource",
            if slow_challenge {
                get(slow_catalogue_resource)
            } else {
                get(catalogue_resource)
            },
        )
        .route(
            "/.well-known/oauth-authorization-server/catalogue-issuer",
            get(|State(origin): State<String>| async move {
                let Json(mut issuer) = authorization_metadata(State(origin.clone())).await;
                issuer["issuer"] = json!(format!("{origin}/catalogue-issuer"));
                issuer["registration_endpoint"] = json!(format!("{origin}/register"));
                Json(issuer)
            }),
        )
        .route(
            "/catalogue/stale-resource",
            if valid_discovery {
                get(catalogue_fallback)
            } else {
                get(inaccessible_catalogue_issuer)
            },
        )
        .route(
            "/.well-known/oauth-protected-resource/catalogue/mcp",
            get(catalogue_fallback),
        )
        .route("/legacy-oauth/mcp", post(legacy_oauth))
        .route("/legacy-public-oauth/mcp", post(open))
        .route("/header-only/mcp", post(header_only_advertisement))
        .route(
            "/header-only/metadata",
            get(|State(origin): State<String>| async move {
                Json(json!({
                    "resource": format!("{origin}/header-only/mcp"),
                    "authorization_servers": [origin],
                    "scopes_supported": ["header"],
                }))
            }),
        )
        .route(
            "/legacy-competing/mcp",
            post(legacy_with_competing_metadata),
        )
        .route(
            "/legacy-competing/advertised",
            get(|State(origin): State<String>| async move {
                Json(json!({
                    "resource": format!("{origin}/legacy-competing/mcp"),
                    "authorization_servers": [origin],
                    "scopes_supported": ["initialize"],
                }))
            }),
        )
        .route(
            "/.well-known/oauth-protected-resource/legacy-competing/mcp",
            get(|State(origin): State<String>| async move {
                Json(json!({
                    "resource": format!("{origin}/legacy-competing/mcp"),
                    "authorization_servers": [origin],
                    "scopes_supported": ["fallback"],
                }))
            }),
        )
        .route(
            "/.well-known/oauth-protected-resource/legacy-public-oauth/mcp",
            get(|State(origin): State<String>| async move {
                Json(json!({
                    "resource": format!("{origin}/legacy-public-oauth/mcp"),
                    "authorization_servers": [origin],
                }))
            }),
        )
        .route("/legacy-advertised/mcp", post(legacy_advertised))
        .route(
            "/legacy-advertised/resource",
            get(legacy_advertised_resource),
        )
        .route("/legacy-notification/mcp", post(legacy_notification))
        .route(
            "/legacy-notification/resource",
            get(legacy_notification_resource),
        )
        .route("/split-dns/mcp", post(modern))
        .route(
            "/.well-known/oauth-protected-resource/split-dns/mcp",
            get(split_dns_resource),
        )
        .route(
            "/.well-known/oauth-authorization-server/split-issuer",
            get(split_dns_issuer),
        )
        .route("/paginated/mcp", post(paginated))
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_metadata),
        )
        .route("/token/mcp", post(token))
        .route("/refused/mcp", post(|| async { StatusCode::FORBIDDEN }))
        .route(
            "/.well-known/oauth-protected-resource/oauth/mcp",
            get(resource),
        )
        .route(
            "/.well-known/oauth-protected-resource/legacy-oauth/mcp",
            get(legacy_resource),
        )
        .with_state(origin.clone());
    common::serve(listener, app);
    origin
}

async fn open(Json(request): Json<Value>) -> Response {
    let Some(id) = request.get("id").cloned() else {
        return StatusCode::ACCEPTED.into_response();
    };
    let result = match request["method"].as_str().unwrap_or_default() {
        // Without the modern protocol, the client falls back to `initialize`.
        "server/discover" => return StatusCode::BAD_REQUEST.into_response(),
        "initialize" => json!({
            "protocolVersion": "2025-11-25",
            "capabilities": { "tools": {} },
            "serverInfo": { "name": "fixture-server", "title": "Fixture Server", "version": "1" },
        }),
        "tools/list" => json!({
            "tools": [
                {
                    "name": "read_notes",
                    "inputSchema": { "type": "object" },
                    "annotations": { "readOnlyHint": true, "title": "Read", "vendorHint": 7 },
                },
                { "name": "write_note", "inputSchema": { "type": "object" } },
            ],
        }),
        _ => json!({}),
    };
    Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })).into_response()
}

/// Answers the modern protocol, which announces its name in `server/discover` metadata.
async fn modern(Json(request): Json<Value>) -> Response {
    let Some(id) = request.get("id").cloned() else {
        return StatusCode::ACCEPTED.into_response();
    };
    let result = match request["method"].as_str().unwrap_or_default() {
        "server/discover" => json!({
            "supportedVersions": [cairn_installation::mcp_client::MODERN],
            "capabilities": { "tools": {} },
            "_meta": {
                "io.modelcontextprotocol/serverInfo": { "name": "modern-fixture", "version": "1" },
            },
        }),
        "tools/list" => {
            json!({ "tools": [{ "name": "ping", "inputSchema": { "type": "object" } }] })
        }
        _ => json!({}),
    };
    Json(json!({ "jsonrpc": "2.0", "id": id, "result": result })).into_response()
}

async fn public_oauth(State(origin): State<String>, request: Json<Value>) -> Response {
    let discovery = request["method"] == "server/discover";
    let mut response = modern(request).await;
    if discovery {
        let challenge = format!(r#"Bearer resource_metadata="{origin}/public-oauth/resource""#);
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, challenge.parse().unwrap());
    }
    response
}

async fn public_oauth_resource(State(origin): State<String>) -> Json<Value> {
    Json(json!({
        "resource": format!("{origin}/public-oauth/mcp"),
        "authorization_servers": [origin],
    }))
}

async fn oauth(State(origin): State<String>) -> Response {
    let challenge = format!(
        r#"Bearer resource_metadata="{origin}/.well-known/oauth-protected-resource/oauth/mcp""#
    );
    let mut headers = HeaderMap::new();
    headers.insert(header::WWW_AUTHENTICATE, challenge.parse().unwrap());
    (StatusCode::UNAUTHORIZED, headers).into_response()
}

async fn protected_catalogue(State(origin): State<String>, request: Json<Value>) -> Response {
    if request["method"] != "tools/list" {
        let discovery = request["method"] == "server/discover";
        let mut response = modern(request).await;
        if discovery {
            let stale = format!(r#"Bearer resource_metadata="{origin}/catalogue/stale-resource""#);
            response
                .headers_mut()
                .insert(header::WWW_AUTHENTICATE, stale.parse().unwrap());
        }
        return response;
    }
    let mut headers = HeaderMap::new();
    let challenge = format!(r#"Bearer resource_metadata="{origin}/catalogue/resource""#);
    headers.insert(header::WWW_AUTHENTICATE, challenge.parse().unwrap());
    (StatusCode::FORBIDDEN, headers).into_response()
}

async fn slow_protected_catalogue(state: State<String>, request: Json<Value>) -> Response {
    if request["method"] == "tools/list" {
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
    }
    protected_catalogue(state, request).await
}

async fn slow_catalogue_resource(State(origin): State<String>) -> Json<Value> {
    let Json(mut document) = catalogue_resource(State(origin.clone())).await;
    document["authorization_servers"] = json!([format!("{origin}/catalogue-issuer")]);
    Json(document)
}

async fn catalogue_resource(State(origin): State<String>) -> Json<Value> {
    Json(json!({
        "resource": format!("{origin}/catalogue/mcp"),
        "authorization_servers": [origin],
        "scopes_supported": ["catalogue"],
    }))
}

async fn inaccessible_catalogue_issuer(State(origin): State<String>) -> Json<Value> {
    Json(json!({
        "resource": format!("{origin}/catalogue/mcp"),
        "authorization_servers": ["https://169.254.169.254"],
    }))
}

async fn catalogue_fallback(State(origin): State<String>) -> Json<Value> {
    Json(json!({
        "resource": format!("{origin}/catalogue/mcp"),
        "authorization_servers": [origin],
        "scopes_supported": ["fallback"],
    }))
}

async fn legacy_oauth(Json(request): Json<Value>) -> StatusCode {
    if request["method"] == "server/discover" {
        StatusCode::BAD_REQUEST
    } else {
        StatusCode::UNAUTHORIZED
    }
}

async fn legacy_resource(State(origin): State<String>) -> Json<Value> {
    Json(json!({
        "resource": format!("{origin}/legacy-oauth/mcp"),
        "authorization_servers": [origin],
    }))
}

async fn legacy_advertised(State(origin): State<String>, request: Json<Value>) -> Response {
    let method = request["method"].as_str().unwrap_or_default();
    if method == "tools/list" {
        return (
            StatusCode::UNAUTHORIZED,
            [(header::WWW_AUTHENTICATE, r#"Bearer realm="legacy""#)],
        )
            .into_response();
    }
    let initialize = method == "initialize";
    let mut response = open(request).await;
    if initialize {
        let challenge =
            format!(r#"Bearer resource_metadata="{origin}/legacy-advertised/resource""#);
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, challenge.parse().unwrap());
    }
    response
}

async fn legacy_advertised_resource(State(origin): State<String>) -> Json<Value> {
    Json(json!({
        "resource": format!("{origin}/legacy-advertised/mcp"),
        "authorization_servers": [origin],
    }))
}

async fn legacy_with_competing_metadata(
    State(origin): State<String>,
    request: Json<Value>,
) -> Response {
    if request["method"] == "server/discover" {
        return Json(json!({
            "jsonrpc": "2.0",
            "id": request["id"],
            "error": { "code": -32601, "message": "Method not found" },
        }))
        .into_response();
    }
    let initialize = request["method"] == "initialize";
    let mut response = open(request).await;
    if initialize {
        let challenge =
            format!(r#"Bearer resource_metadata="{origin}/legacy-competing/advertised""#);
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, challenge.parse().unwrap());
    }
    response
}

async fn header_only_advertisement(State(origin): State<String>) -> Response {
    let advertisement = format!(r#"Bearer resource_metadata="{origin}/header-only/metadata""#);
    ([(header::WWW_AUTHENTICATE, advertisement)], Json(json!({}))).into_response()
}

async fn legacy_notification(State(origin): State<String>, request: Json<Value>) -> Response {
    if request["method"] == "notifications/initialized" {
        let challenge =
            format!(r#"Bearer resource_metadata="{origin}/legacy-notification/resource""#);
        let mut headers = HeaderMap::new();
        headers.insert(header::WWW_AUTHENTICATE, challenge.parse().unwrap());
        return (StatusCode::UNAUTHORIZED, headers).into_response();
    }
    open(request).await
}

async fn legacy_notification_resource(State(origin): State<String>) -> Json<Value> {
    Json(json!({
        "resource": format!("{origin}/legacy-notification/mcp"),
        "authorization_servers": [origin],
    }))
}

async fn split_dns_resource(State(origin): State<String>) -> Json<Value> {
    Json(json!({
        "resource": format!("{origin}/split-dns/mcp"),
        "authorization_servers": [format!("{origin}/split-issuer")],
    }))
}

async fn split_dns_issuer(State(origin): State<String>) -> Json<Value> {
    Json(json!({
        "issuer": format!("{origin}/split-issuer"),
        "authorization_endpoint": "https://browser-only.invalid/authorize",
        "token_endpoint": format!("{origin}/token"),
    }))
}

async fn paginated(request: Json<Value>) -> Response {
    if request["method"] != "tools/list" {
        return modern(request).await;
    }
    let page = request["params"]["cursor"]
        .as_str()
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or_default();
    Json(json!({
        "jsonrpc": "2.0",
        "id": request["id"],
        "result": {
            "tools": [],
            "nextCursor": (page + 1).to_string(),
        },
    }))
    .into_response()
}

async fn authorization_metadata(State(origin): State<String>) -> Json<Value> {
    Json(json!({
        "issuer": origin,
        "authorization_endpoint": format!("{origin}/authorize"),
        "token_endpoint": format!("{origin}/token"),
        "code_challenge_methods_supported": ["S256"],
    }))
}

async fn resource(State(origin): State<String>) -> Json<Value> {
    Json(json!({
        "resource": format!("{origin}/oauth/mcp"),
        "authorization_servers": [origin],
    }))
}

async fn token() -> StatusCode {
    StatusCode::UNAUTHORIZED
}

async fn probe(s: &Service, url: String, allow_private_network: bool) -> ProbeMcpOutput {
    s.mcps
        .probe(
            s,
            ProbeMcpInput {
                url,
                allow_private_network,
            },
        )
        .await
        .unwrap()
}

async fn service(root: &TempDir) -> std::sync::Arc<Service> {
    Service::new(Config {
        ..common::config(root.path())
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn probe_reads_an_anonymous_server_without_saving_it() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let origin = upstream().await;

    let answered = probe(&s, format!("{origin}/open/mcp"), true).await;

    assert_eq!(
        answered,
        ProbeMcpOutput {
            skipped: false,
            reachable: true,
            auth: AuthKind::None,
            name: "Fixture Server".into(),
            tool_count: Some(2),
            private_network: true,
            endpoint_private_network: Some(true),
            registration_private_network: None,
            error: String::new(),
        }
    );
    assert!(s.mcps.list(&s).await.unwrap().is_empty());
    let audit = s
        .store
        .read(|db| db.json_rows("SELECT detail FROM audit WHERE action='mcp.probed'", []))
        .await
        .unwrap();
    assert_eq!(audit.len(), 1);
    assert_eq!(audit[0]["host"], "127.0.0.1", "{audit:?}");
    assert!(!audit[0].to_string().contains("/open/mcp"));

    let modern = probe(&s, format!("{origin}/modern/mcp"), true).await;
    assert_eq!(
        (modern.name.as_str(), modern.tool_count, modern.auth),
        ("modern-fixture", Some(1), AuthKind::None)
    );
}

#[tokio::test]
async fn probe_tells_oauth_from_token_sign_in() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let origin = upstream().await;

    let oauth = probe(&s, format!("{origin}/oauth/mcp"), true).await;
    let token = probe(&s, format!("{origin}/token/mcp"), true).await;

    assert!(oauth.reachable && token.reachable);
    assert_eq!(oauth.auth, AuthKind::OAuth);
    assert_eq!(token.auth, AuthKind::Bearer);
    assert_eq!(oauth.tool_count, None);
    assert!(oauth.error.is_empty() && token.error.is_empty());
}

#[tokio::test]
async fn probe_reads_the_oauth_advertisement_on_public_discovery() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let origin = upstream().await;
    let answer = probe(&s, format!("{origin}/public-oauth/mcp"), true).await;

    assert!(answer.reachable);
    assert_eq!(answer.tool_count, Some(1));
    assert_eq!(answer.auth, AuthKind::OAuth);
}

#[tokio::test]
async fn probes_and_sign_in_follow_advertised_and_well_known_oauth_metadata() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    common::relay_fixture::claimed(&s).await.unwrap();
    let origin = upstream().await;
    let valid_discovery = upstream_with_catalogue_fallback(true, false).await;
    for (origin, path) in [
        (&origin, "catalogue/mcp"),
        (&origin, "legacy-oauth/mcp"),
        (&origin, "legacy-public-oauth/mcp"),
        (&origin, "legacy-competing/mcp"),
        (&origin, "header-only/mcp"),
        (&origin, "legacy-advertised/mcp"),
        (&origin, "legacy-notification/mcp"),
        (&valid_discovery, "catalogue/mcp"),
    ] {
        let endpoint = format!("{origin}/{path}");
        let answer = probe(&s, endpoint.clone(), true).await;
        assert!(answer.reachable, "{path}");
        assert_eq!(answer.auth, AuthKind::OAuth, "{path}");
        if path == "legacy-notification/mcp" {
            assert_eq!(answer.name, "Fixture Server");
        }

        let item = s
            .mcp_fixture(
                json!({
                    "name": path,
                    "url": endpoint,
                    "auth": answer.auth,
                    "allowPrivateNetwork": true,
                    "clientId": "catalogue-fixture",
                }),
                None,
            )
            .await
            .unwrap();
        let id = item["id"].as_str().unwrap();
        let consent = s.mcps.connect(&s, id, "owner").await.unwrap();
        let url = url::Url::parse(consent["url"].as_str().unwrap()).unwrap();
        assert_eq!(url.path(), "/authorize");
        if path == "catalogue/mcp" {
            assert!(
                url.query_pairs()
                    .any(|(key, value)| key == "scope" && value == "catalogue")
            );
        }
        if path == "legacy-competing/mcp" {
            assert!(
                url.query_pairs()
                    .any(|(key, value)| key == "scope" && value == "initialize")
            );
        }
        if path == "header-only/mcp" {
            assert!(
                url.query_pairs()
                    .any(|(key, value)| key == "scope" && value == "header")
            );
        }
        assert!(
            url.query_pairs()
                .any(|(key, value)| key == "resource" && value == endpoint)
        );
    }
}

#[tokio::test]
async fn advertised_oauth_survives_stalled_legacy_negotiation() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    common::relay_fixture::claimed(&s).await.unwrap();
    let (listener, address) = common::bind().await;
    let origin = format!("http://{address}");
    let closed = Arc::new(AtomicUsize::new(0));
    let app =
        Router::new()
            .route(
                "/legacy/{phase}/mcp",
                post(
                    |State(origin): State<String>,
                     Path(phase): Path<String>,
                     request: Json<Value>| async move {
                        let method = request["method"].as_str().unwrap_or_default();
                        let during_discovery = phase == "discovery";
                        if (during_discovery && method == "initialize")
                            || (!during_discovery && method == "notifications/initialized")
                        {
                            return std::future::pending::<Response>().await;
                        }
                        let advertised = (during_discovery && method == "server/discover")
                            || (!during_discovery && method == "initialize");
                        let stalled_body = phase == "initialize-body" && method == "initialize";
                        let mut response = if stalled_body {
                            let body = stream::once(async {
                                Ok::<_, std::io::Error>(Bytes::from_static(b"{"))
                            })
                            .chain(stream::pending());
                            let mut response = Body::from_stream(body).into_response();
                            response.headers_mut().insert(
                                "mcp-session-id",
                                "stalled-legacy-session".parse().unwrap(),
                            );
                            response
                        } else if during_discovery && method == "server/discover" {
                            Json(json!({
                                "jsonrpc": "2.0", "id": request["id"],
                                "error": { "code": -32601, "message": "Method not found" },
                            }))
                            .into_response()
                        } else {
                            open(request).await
                        };
                        if advertised {
                            let challenge = format!(
                                r#"Bearer resource_metadata="{origin}/legacy/{phase}/metadata""#
                            );
                            response
                                .headers_mut()
                                .insert(header::WWW_AUTHENTICATE, challenge.parse().unwrap());
                        }
                        response
                    },
                )
                .delete({
                    let closed = closed.clone();
                    move |headers: HeaderMap| {
                        let closed = closed.clone();
                        async move {
                            if headers
                                .get("mcp-session-id")
                                .is_some_and(|id| id == "stalled-legacy-session")
                            {
                                closed.fetch_add(1, Ordering::SeqCst);
                            }
                            StatusCode::NO_CONTENT
                        }
                    }
                }),
            )
            .route(
                "/legacy/{phase}/metadata",
                get(
                    |State(origin): State<String>, Path(phase): Path<String>| async move {
                        Json(json!({
                            "resource": format!("{origin}/legacy/{phase}/mcp"),
                            "authorization_servers": [origin],
                        }))
                    },
                ),
            )
            .route(
                "/.well-known/oauth-authorization-server",
                get(authorization_metadata),
            )
            .with_state(origin.clone());
    common::serve(listener, app);
    for phase in ["discovery", "initialize", "initialize-body"] {
        let endpoint = format!("{origin}/legacy/{phase}/mcp");
        let answer = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            probe(&s, endpoint.clone(), true),
        )
        .await
        .unwrap();
        assert!(answer.reachable, "{phase}");
        assert_eq!(answer.auth, AuthKind::OAuth, "{phase}");
        let item = s
            .mcp_fixture(
                json!({
                    "name": phase, "url": endpoint, "auth": "oauth",
                    "allowPrivateNetwork": true, "clientId": "catalogue-fixture",
                }),
                None,
            )
            .await
            .unwrap();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            s.mcps.connect(&s, item["id"].as_str().unwrap(), "owner"),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(
            result["url"]
                .as_str()
                .unwrap()
                .starts_with(&format!("{origin}/authorize"))
        );
    }
    assert_eq!(closed.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn sign_in_uses_an_explicit_catalogue_challenge_before_stalled_well_known_metadata() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    common::relay_fixture::claimed(&s).await.unwrap();
    let (listener, address) = common::bind().await;
    let origin = format!("http://{address}");
    let pending = || async { std::future::pending::<Response>().await };
    let app = Router::new()
        .route(
            "/catalogue/mcp",
            post(|state: State<String>, request: Json<Value>| async {
                if request["method"] == "tools/list" {
                    protected_catalogue(state, request).await
                } else {
                    modern(request).await
                }
            }),
        )
        .route("/catalogue/resource", get(catalogue_resource))
        .route(
            "/.well-known/oauth-protected-resource/catalogue/mcp",
            get(pending),
        )
        .route("/.well-known/oauth-protected-resource", get(pending))
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_metadata),
        )
        .with_state(origin.clone());
    common::serve(listener, app);
    let endpoint = format!("{origin}/catalogue/mcp");

    let answer = probe(&s, endpoint.clone(), true).await;
    assert_eq!(answer.auth, AuthKind::OAuth);
    let item = s
        .mcp_fixture(
            json!({
                "name": "Explicit catalogue OAuth", "url": endpoint, "auth": "oauth",
                "allowPrivateNetwork": true, "clientId": "catalogue-fixture",
            }),
            None,
        )
        .await
        .unwrap();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        s.mcps.connect(&s, item["id"].as_str().unwrap(), "owner"),
    )
    .await
    .unwrap()
    .unwrap();
    let url = url::Url::parse(result["url"].as_str().unwrap()).unwrap();
    assert!(
        url.query_pairs()
            .any(|(key, value)| key == "scope" && value == "catalogue")
    );
}

#[tokio::test]
async fn probe_and_sign_in_select_the_same_provider_when_discovery_metadata_answers_late() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    common::relay_fixture::claimed(&s).await.unwrap();
    let (listener, address) = common::bind().await;
    let origin = format!("http://{address}");
    let app = Router::new()
        .route(
            "/catalogue/mcp",
            post(|state: State<String>, request: Json<Value>| async {
                if request["method"] == "tools/list" {
                    tokio::time::sleep(std::time::Duration::from_secs(8)).await;
                }
                protected_catalogue(state, request).await
            }),
        )
        .route(
            "/catalogue/stale-resource",
            get(|state: State<String>| async {
                tokio::time::sleep(std::time::Duration::from_secs(7)).await;
                catalogue_fallback(state).await
            }),
        )
        .route("/catalogue/resource", get(slow_catalogue_resource))
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_metadata),
        )
        .route(
            "/.well-known/oauth-authorization-server/catalogue-issuer",
            get(|State(origin): State<String>| async move {
                let Json(mut issuer) = authorization_metadata(State(origin.clone())).await;
                issuer["issuer"] = json!(format!("{origin}/catalogue-issuer"));
                issuer["registration_endpoint"] = json!(format!("{origin}/register"));
                Json(issuer)
            }),
        )
        .with_state(origin.clone());
    common::serve(listener, app);
    let endpoint = format!("{origin}/catalogue/mcp");
    let item = s
        .mcp_fixture(
            json!({
                "name": "Late initial metadata", "url": endpoint, "auth": "oauth",
                "allowPrivateNetwork": true, "clientId": "catalogue-fixture",
            }),
            None,
        )
        .await
        .unwrap();

    let (preview, consent) = tokio::join!(
        probe(&s, endpoint, true),
        s.mcps.connect(&s, item["id"].as_str().unwrap(), "owner"),
    );
    assert_eq!(preview.auth, AuthKind::OAuth);
    assert_eq!(preview.registration_private_network, Some(true));
    let consent = consent.unwrap();
    let url = url::Url::parse(consent["url"].as_str().unwrap()).unwrap();
    assert!(
        url.query_pairs()
            .any(|(key, value)| key == "scope" && value == "catalogue")
    );
}

#[tokio::test]
async fn a_late_catalogue_challenge_does_not_replace_verified_discovery() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    common::relay_fixture::claimed(&s).await.unwrap();
    let origin = upstream_with_catalogue_fallback(true, true).await;
    let endpoint = format!("{origin}/catalogue/mcp");

    let answer = probe(&s, endpoint.clone(), true).await;
    assert_eq!(answer.auth, AuthKind::OAuth);
    assert_eq!(answer.registration_private_network, None);
    let item = s
        .mcp_fixture(
            json!({
                "name": "Verified discovery", "url": endpoint, "auth": "oauth",
                "allowPrivateNetwork": true, "clientId": "catalogue-fixture",
            }),
            None,
        )
        .await
        .unwrap();
    let result = s
        .mcps
        .connect(&s, item["id"].as_str().unwrap(), "owner")
        .await
        .unwrap();
    let url = url::Url::parse(result["url"].as_str().unwrap()).unwrap();
    assert!(
        url.query_pairs()
            .any(|(key, value)| key == "scope" && value == "fallback")
    );
}

#[tokio::test]
async fn explicit_sign_in_can_use_well_known_metadata_before_anonymous_mcp_is_available() {
    well_known_sign_in_without_anonymous_session(AnonymousSession::MissingInitialize).await;
}

#[tokio::test]
async fn explicit_sign_in_can_use_well_known_metadata_when_anonymous_init_stalls() {
    well_known_sign_in_without_anonymous_session(AnonymousSession::StalledInitialize).await;
}

#[tokio::test]
async fn probe_and_sign_in_use_well_known_metadata_after_anonymous_discovery_404() {
    well_known_sign_in_without_anonymous_session(AnonymousSession::MissingDiscovery).await;
}

#[tokio::test]
async fn probe_and_sign_in_use_well_known_metadata_when_modern_discovery_stalls() {
    well_known_sign_in_without_anonymous_session(AnonymousSession::StalledDiscovery).await;
}

#[derive(Clone, Copy)]
enum AnonymousSession {
    MissingDiscovery,
    MissingInitialize,
    StalledDiscovery,
    StalledInitialize,
}

async fn well_known_sign_in_without_anonymous_session(session: AnonymousSession) {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    common::relay_fixture::claimed(&s).await.unwrap();
    let (listener, address) = common::bind().await;
    let origin = format!("http://{address}");
    let app = Router::new()
        .route(
            "/oauth/mcp",
            post(move |Json(request): Json<Value>| async move {
                if matches!(session, AnonymousSession::MissingDiscovery) {
                    StatusCode::NOT_FOUND.into_response()
                } else if matches!(session, AnonymousSession::StalledDiscovery) {
                    std::future::pending().await
                } else if request["method"] == "server/discover" {
                    Json(json!({
                        "jsonrpc": "2.0", "id": request["id"],
                        "error": { "code": -32601, "message": "Method not found" },
                    }))
                    .into_response()
                } else if matches!(session, AnonymousSession::StalledInitialize) {
                    std::future::pending().await
                } else {
                    StatusCode::NOT_FOUND.into_response()
                }
            }),
        )
        .route(
            "/.well-known/oauth-protected-resource/oauth/mcp",
            get(resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_metadata),
        )
        .with_state(origin.clone());
    common::serve(listener, app);
    let endpoint = format!("{origin}/oauth/mcp");
    let answer = tokio::time::timeout(
        std::time::Duration::from_secs(8),
        probe(&s, endpoint.clone(), true),
    )
    .await
    .unwrap();
    assert!(!answer.reachable);
    assert_eq!(answer.auth, AuthKind::OAuth);
    assert_eq!(answer.tool_count, None);
    assert!(!answer.error.is_empty());
    let item = s
        .mcp_fixture(
            json!({
                "name": "Explicit OAuth",
                "url": endpoint,
                "auth": "oauth",
                "allowPrivateNetwork": true,
                "clientId": "catalogue-fixture",
            }),
            None,
        )
        .await
        .unwrap();

    let result = tokio::time::timeout(
        std::time::Duration::from_secs(8),
        s.mcps.connect(&s, item["id"].as_str().unwrap(), "owner"),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        result["url"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{origin}/authorize"))
    );
}

#[tokio::test]
async fn explicit_sign_in_can_wait_for_delayed_well_known_metadata() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    common::relay_fixture::claimed(&s).await.unwrap();
    let (listener, address) = common::bind().await;
    let origin = format!("http://{address}");
    let app = Router::new()
        .route("/oauth/mcp", post(modern))
        .route(
            "/.well-known/oauth-protected-resource/oauth/mcp",
            get(|state: State<String>| async move {
                tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                resource(state).await
            }),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_metadata),
        )
        .with_state(origin.clone());
    common::serve(listener, app);
    let item = s
        .mcp_fixture(
            json!({
                "name": "Slow well-known metadata",
                "url": format!("{origin}/oauth/mcp"),
                "auth": "oauth",
                "allowPrivateNetwork": true,
                "clientId": "catalogue-fixture",
            }),
            None,
        )
        .await
        .unwrap();

    let result = tokio::time::timeout(
        std::time::Duration::from_secs(8),
        s.mcps.connect(&s, item["id"].as_str().unwrap(), "owner"),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(
        result["url"]
            .as_str()
            .unwrap()
            .starts_with(&format!("{origin}/authorize"))
    );
}

#[tokio::test]
async fn a_browser_only_authorization_host_need_not_resolve_on_the_manager() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    common::relay_fixture::claimed(&s).await.unwrap();
    let origin = upstream().await;
    let endpoint = format!("{origin}/split-dns/mcp");

    let found = probe(&s, endpoint.clone(), true).await;
    assert_eq!(found.auth, AuthKind::OAuth);
    let saved = s
        .mcp_fixture(
            json!({
                "name": "Split DNS",
                "url": endpoint,
                "auth": "oauth",
                "allowPrivateNetwork": true,
                "clientId": "fixture",
            }),
            None,
        )
        .await
        .unwrap();
    let consent = s
        .mcps
        .connect(&s, saved["id"].as_str().unwrap(), "owner")
        .await
        .unwrap();
    assert!(
        consent["url"]
            .as_str()
            .unwrap()
            .starts_with("https://browser-only.invalid/authorize?")
    );
}

#[tokio::test]
async fn probe_defers_urls_with_credential_shapes_until_creation() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed = requests.clone();
    let (origin, _server) = common::serve_locally(Router::new().fallback(move || {
        let observed = observed.clone();
        async move {
            observed.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            StatusCode::NOT_FOUND
        }
    }))
    .await;
    let encoded = b"A1B2C3D4E5F6A7B8C9D0"
        .iter()
        .map(|byte| format!("%{byte:02X}"))
        .collect::<String>();
    let encoded_path = format!("/open/{encoded}");
    for suffix in [
        "/open/mcp?token=fixture",
        "/open/fixture_a1b2c3d4e5f6g7h8",
        &encoded_path,
    ] {
        let result = probe(&s, format!("{origin}{suffix}"), true).await;
        assert!(result.skipped);
        assert!(!result.reachable);
        assert_eq!(result.tool_count, None);
        assert!(result.private_network);
    }
    assert_eq!(requests.load(std::sync::atomic::Ordering::Relaxed), 0);
}

#[tokio::test]
async fn probe_stops_a_catalogue_with_continuous_empty_pages() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let origin = upstream().await;
    let endless = probe(&s, format!("{origin}/paginated/mcp"), true).await;

    assert!(endless.reachable);
    assert_eq!(endless.tool_count, None);
    assert!(!endless.error.is_empty());
}

#[tokio::test]
async fn a_probe_deadline_keeps_a_completed_handshake() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let listing = std::sync::Arc::new(tokio::sync::Notify::new());
    let (origin, _server) = common::serve_locally(Router::new().route(
        "/mcp",
        post({
            let listing = listing.clone();
            move |request: Json<Value>| {
                let listing = listing.clone();
                async move {
                    if request["method"] == "tools/list" {
                        listing.notify_one();
                        return std::future::pending::<Response>().await;
                    }
                    modern(request).await
                }
            }
        }),
    ))
    .await;
    let inspecting = tokio::spawn(async move { probe(&s, format!("{origin}/mcp"), true).await });
    listing.notified().await;
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(31)).await;

    let answer = inspecting.await.unwrap();
    assert!(answer.reachable);
    assert_eq!(answer.name, "modern-fixture");
    assert_eq!(answer.tool_count, None);
    assert_eq!(answer.error, "The server took too long to answer.");
}

#[tokio::test]
async fn a_catalogue_timeout_leaves_time_to_close_a_legacy_probe_session() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let closed = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (origin, _server) = common::serve_locally(
        Router::new().route(
            "/mcp",
            post(|request: Json<Value>| async {
                if request["method"] == "tools/list" {
                    return std::future::pending::<Response>().await;
                }
                let initialize = request["method"] == "initialize";
                let mut response = open(request).await;
                if initialize {
                    response
                        .headers_mut()
                        .insert("mcp-session-id", "probe-session".parse().unwrap());
                }
                response
            })
            .delete({
                let closed = closed.clone();
                move |headers: HeaderMap| {
                    let closed = closed.clone();
                    async move {
                        if headers
                            .get("mcp-session-id")
                            .is_some_and(|id| id == "probe-session")
                        {
                            closed.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                        StatusCode::NO_CONTENT
                    }
                }
            }),
        ),
    )
    .await;
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(25),
        probe(&s, format!("{origin}/mcp"), true),
    )
    .await
    .unwrap();
    assert!(result.reachable);
    assert!(closed.load(std::sync::atomic::Ordering::SeqCst));
}

#[tokio::test]
async fn slow_catalogues_do_not_hide_verified_oauth_or_delay_starting_sign_in() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    common::relay_fixture::claimed(&s).await.unwrap();
    let (listener, address) = common::bind().await;
    let origin = format!("http://{address}");
    let slow_catalogue = |advertises_metadata| {
        move |State(origin): State<String>, request: Json<Value>| async move {
            if request["method"] == "tools/list" {
                return std::future::pending::<Response>().await;
            }
            if advertises_metadata {
                public_oauth(State(origin), request).await
            } else {
                modern(request).await
            }
        }
    };
    let app = Router::new()
        .route("/public-oauth/mcp", post(slow_catalogue(true)))
        .route("/well-known-only/mcp", post(slow_catalogue(false)))
        .route("/public-oauth/resource", get(public_oauth_resource))
        .route(
            "/.well-known/oauth-protected-resource/well-known-only/mcp",
            get(|State(origin): State<String>| async move {
                Json(json!({
                    "resource": format!("{origin}/well-known-only/mcp"),
                    "authorization_servers": [origin],
                }))
            }),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(|state: State<String>| async move {
                let Json(mut issuer) = authorization_metadata(state).await;
                issuer["registration_endpoint"] = json!("https://localhost:9/register");
                Json(issuer)
            }),
        )
        .with_state(origin.clone());
    common::serve(listener, app);
    let check = |path| {
        let s = &s;
        let origin = &origin;
        async move {
            let endpoint = format!("{origin}/{path}");
            let item = s
                .mcp_fixture(
                    json!({
                        "name": "Slow catalogue",
                        "url": endpoint,
                        "auth": "oauth",
                        "allowPrivateNetwork": true,
                        "clientId": "fixture",
                    }),
                    None,
                )
                .await
                .unwrap();
            let id = item["id"].as_str().unwrap();
            let consent = tokio::time::timeout(
                std::time::Duration::from_secs(5),
                s.mcps.connect(s, id, "owner"),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(
                consent["url"]
                    .as_str()
                    .unwrap()
                    .starts_with(&format!("{origin}/authorize")),
                "{path}"
            );

            let answer = probe(s, endpoint, true).await;
            assert!(answer.reachable, "{path}");
            assert_eq!(answer.auth, AuthKind::OAuth, "{path}");
            assert_eq!(answer.tool_count, None);
            assert_eq!(answer.registration_private_network, Some(true), "{path}");
            assert_eq!(answer.error, "The server took too long to answer.");
        }
    };
    tokio::join!(check("public-oauth/mcp"), check("well-known-only/mcp"));
}

#[tokio::test]
async fn a_denied_probe_keeps_advertised_oauth_when_metadata_never_answers() {
    let answer = denied_probe_with_stalled_metadata(true).await;
    assert!(answer.reachable);
    assert_eq!(answer.auth, AuthKind::OAuth);
    assert_eq!(
        answer.error,
        "The advertised OAuth metadata took too long to answer."
    );
}

#[tokio::test]
async fn a_denied_probe_keeps_the_token_requirement_when_well_known_metadata_stalls() {
    let answer = denied_probe_with_stalled_metadata(false).await;
    assert!(answer.reachable);
    assert_eq!(answer.auth, AuthKind::Bearer);
    assert_eq!(answer.tool_count, None);
    assert_eq!(answer.error, "The server took too long to answer.");
}

#[tokio::test]
async fn a_denied_catalogue_keeps_its_advertised_oauth_while_metadata_is_pending() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let denied = Arc::new(AtomicBool::new(false));
    let (listener, address) = common::bind().await;
    let origin = format!("http://{address}");
    let app = Router::new()
        .route(
            "/mcp",
            post({
                let denied = denied.clone();
                move |State(origin): State<String>, request: Json<Value>| {
                    let denied = denied.clone();
                    async move {
                        if request["method"] == "tools/list" {
                            denied.store(true, Ordering::SeqCst);
                            return StatusCode::UNAUTHORIZED.into_response();
                        }

                        tokio::time::sleep(std::time::Duration::from_secs(16)).await;
                        let mut reply = modern(request).await;
                        let challenge =
                            format!(r#"Bearer resource_metadata="{origin}/slow-metadata""#);
                        reply
                            .headers_mut()
                            .insert(header::WWW_AUTHENTICATE, challenge.parse().unwrap());
                        reply
                    }
                }
            }),
        )
        .route("/slow-metadata", get(std::future::pending::<Response>))
        .with_state(origin.clone());
    common::serve(listener, app);

    let answer = probe(&s, format!("{origin}/mcp"), true).await;
    assert!(denied.load(Ordering::SeqCst));
    assert!(answer.reachable);
    assert_eq!(answer.auth, AuthKind::OAuth);
    assert_eq!(answer.tool_count, None);
    assert_eq!(
        answer.error,
        "The advertised OAuth metadata took too long to answer."
    );
}

async fn denied_probe_with_stalled_metadata(advertised: bool) -> ProbeMcpOutput {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let started = std::sync::Arc::new(tokio::sync::Notify::new());
    let (listener, address) = common::bind().await;
    let origin = format!("http://{address}");
    let app = Router::new()
        .route(
            "/oauth/mcp",
            if advertised {
                post(oauth)
            } else {
                post(|| async {
                    (
                        StatusCode::UNAUTHORIZED,
                        [(header::WWW_AUTHENTICATE, r#"Bearer realm="fixture""#)],
                    )
                })
            },
        )
        .route(
            "/.well-known/oauth-protected-resource/oauth/mcp",
            get({
                let started = started.clone();
                move || {
                    let started = started.clone();
                    async move {
                        started.notify_one();
                        std::future::pending::<Response>().await
                    }
                }
            }),
        )
        .with_state(origin.clone());
    common::serve(listener, app);
    let request = tokio::spawn(async move { probe(&s, format!("{origin}/oauth/mcp"), true).await });
    started.notified().await;
    tokio::time::pause();
    tokio::time::advance(std::time::Duration::from_secs(31)).await;
    let answer = request.await.unwrap();
    tokio::time::resume();
    answer
}

#[tokio::test]
async fn unavailable_advertised_oauth_metadata_does_not_require_a_bearer_token() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let (listener, address) = common::bind().await;
    let origin = format!("http://{address}");
    let app = Router::new()
        .route("/oauth/mcp", post(oauth))
        .route(
            "/.well-known/oauth-protected-resource/oauth/mcp",
            get(resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(|| async { StatusCode::SERVICE_UNAVAILABLE }),
        )
        .with_state(origin.clone());
    common::serve(listener, app);

    let answer = probe(&s, format!("{origin}/oauth/mcp"), true).await;
    assert!(answer.reachable);
    assert_eq!(answer.auth, AuthKind::OAuth);
    assert_eq!(
        answer.error,
        "Unable to verify the advertised OAuth metadata."
    );
}

#[tokio::test]
async fn a_replayed_creation_keeps_the_credentials_of_its_returned_revision() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let input = json!({
        "creationId": "c0f24481-74b4-40d1-92e3-97015ea24340",
        "name": "Token fixture",
        "url": "https://replay.example.test/mcp",
        "auth": "bearer",
        "token": "synthetic-token",
    });
    let created = s.mcp_fixture(input.clone(), None).await.unwrap();
    let id = created["id"].as_str().unwrap();
    let (replay, disconnected) =
        tokio::join!(s.mcp_fixture(input, None), s.mcps.disconnect(&s, id, false),);
    disconnected.unwrap();
    match replay {
        Ok(view) => {
            assert_eq!(view["revision"], 1);
            assert_eq!(view["hasToken"], true);
            assert_eq!(view["replayedCreation"], true);
        }
        Err(conflict) => assert!(conflict.is_conflict()),
    }
}

#[tokio::test]
async fn slow_oauth_metadata_does_not_hide_an_anonymous_catalogue() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let (listener, address) = common::bind().await;
    let origin = format!("http://{address}");
    let app = Router::new()
        .route("/public-oauth/mcp", post(public_oauth))
        .route(
            "/public-oauth/resource",
            get(|| async { std::future::pending::<Response>().await }),
        )
        .with_state(origin.clone());
    common::serve(listener, app);

    let result = tokio::time::timeout(
        std::time::Duration::from_secs(8),
        probe(&s, format!("{origin}/public-oauth/mcp"), true),
    )
    .await
    .unwrap();
    assert!(result.reachable);
    assert_eq!(result.tool_count, Some(1));
    assert_eq!(
        result.error,
        "The advertised OAuth metadata took too long to answer."
    );
}

#[tokio::test]
async fn advertised_oauth_is_verified_when_public_tools_answer_first() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let (listener, address) = common::bind().await;
    let origin = format!("http://{address}");
    let app = Router::new()
        .route("/public-oauth/mcp", post(public_oauth))
        .route(
            "/public-oauth/resource",
            get(|state: State<String>| async {
                tokio::time::sleep(std::time::Duration::from_secs(4)).await;
                public_oauth_resource(state).await
            }),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(authorization_metadata),
        )
        .with_state(origin.clone());
    common::serve(listener, app);

    let result = probe(&s, format!("{origin}/public-oauth/mcp"), true).await;
    assert_eq!(result.tool_count, Some(1));
    assert_eq!(result.auth, AuthKind::OAuth);
    assert!(result.error.is_empty(), "{}", result.error);
}

#[tokio::test]
async fn verified_oauth_keeps_its_auth_mode_when_the_token_host_cannot_resolve() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    common::relay_fixture::claimed(&s).await.unwrap();
    let (listener, address) = common::bind().await;
    let origin = format!("http://{address}");
    let app = Router::new()
        .route("/oauth/mcp", post(oauth))
        .route(
            "/.well-known/oauth-protected-resource/oauth/mcp",
            get(resource),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            get(|State(origin): State<String>| async move {
                let Json(mut issuer) = authorization_metadata(State(origin)).await;
                issuer["token_endpoint"] = json!("https://unavailable-token.invalid/token");
                issuer["registration_endpoint"] = json!("http://127.0.0.1:9/register");
                Json(issuer)
            }),
        )
        .with_state(origin.clone());
    common::serve(listener, app);
    let endpoint = format!("{origin}/oauth/mcp");

    let result = probe(&s, endpoint.clone(), true).await;
    assert!(result.reachable);
    assert_eq!(result.auth, AuthKind::OAuth);
    assert_eq!(result.error, "Unable to reach the OAuth token endpoint.");
    assert_eq!(result.registration_private_network, Some(true));

    let item = s
        .mcp_fixture(
            json!({
                "name": "Token lookup unavailable",
                "url": endpoint,
                "auth": "oauth",
                "allowPrivateNetwork": true,
                "clientId": "fixture",
            }),
            None,
        )
        .await
        .unwrap();
    let failure = s
        .mcps
        .connect(&s, item["id"].as_str().unwrap(), "owner")
        .await
        .unwrap_err();
    assert_eq!(failure.message, "Unable to resolve MCP endpoint.");
}

#[tokio::test]
async fn probe_reports_private_endpoints_before_connecting() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let origin = upstream().await;

    let refused = probe(&s, format!("{origin}/open/mcp"), false).await;
    let metadata = probe(&s, "http://169.254.169.254/latest/meta-data/".into(), false).await;
    let unsupported = probe(&s, "ftp://example.com/mcp".into(), true).await;
    let non_mcp = probe(&s, format!("{origin}/no-such-mcp"), true).await;

    assert!(!refused.reachable && refused.private_network);
    assert_eq!(refused.endpoint_private_network, Some(true));
    assert_eq!(refused.error, PRIVATE_NETWORK);
    assert!(!metadata.reachable && !metadata.private_network);
    assert_eq!(
        metadata.error,
        "Instance metadata endpoints are unavailable."
    );
    assert!(!unsupported.reachable && !unsupported.error.is_empty());
    assert!(!non_mcp.reachable && !non_mcp.error.is_empty());

    let oversized = s
        .mcps
        .probe(
            &s,
            ProbeMcpInput {
                url: format!("https://example.com/{}", "a".repeat(2000)),
                allow_private_network: true,
            },
        )
        .await;
    assert_eq!(oversized.unwrap_err().status, 400);
}

#[tokio::test]
async fn views_keep_only_the_boolean_effects_of_tool_annotations() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let origin = upstream().await;
    let item = s
        .mcp_fixture(
            json!({
                "name": "Annotated fixture",
                "url": format!("{origin}/open/mcp"),
                "allowPrivateNetwork": true,
            }),
            None,
        )
        .await
        .unwrap();

    let tested = s.mcps.test(&s, item["id"].as_str().unwrap()).await.unwrap();
    let tools = serde_json::to_value(&tested.server.tools).unwrap();

    assert_eq!(tools[0]["annotations"], json!({ "readOnlyHint": true }));
    assert!(tools[1].get("annotations").is_none());
}

#[tokio::test]
async fn a_refused_token_remains_a_connection_error_with_an_access_reason() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let origin = upstream().await;
    let item = s
        .mcp_fixture(
            json!({
                "name": "Refused token fixture",
                "url": format!("{origin}/refused/mcp"),
                "allowPrivateNetwork": true,
                "auth": "bearer",
                "token": "fixture-token",
            }),
            None,
        )
        .await
        .unwrap();
    let view = s.mcps.test(&s, item["id"].as_str().unwrap()).await.unwrap();
    assert_eq!(view.server.state, cairn_contracts::ConnectionState::Error);
    assert_eq!(view.server.error, "The MCP server refused access.");
}

#[tokio::test]
async fn a_creation_id_deduplicates_concurrent_retries() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let id = uuid::Uuid::new_v4();
    let input = json!({
        "creationId": id,
        "name": "Retried connection",
        "transport": "stdio",
        "command": "node",
        "args": ["fixture.js"],
        "env": { "API_TOKEN": "fixture-original" },
    });
    let (first, second) = tokio::join!(
        s.mcp_fixture(input.clone(), None),
        s.mcp_fixture(input.clone(), None),
    );
    let first = first.unwrap();
    let second = second.unwrap();
    assert_ne!(first["id"], id.to_string());
    assert_eq!(first["id"], second["id"]);
    assert_eq!(second["revision"], 1);
    let replayed = [&first, &second]
        .iter()
        .filter(|view| view["replayedCreation"] == true)
        .count();
    assert_eq!(replayed, 1);
    assert_eq!(s.mcps.list(&s).await.unwrap().len(), 1);

    for (field, value) in [
        ("command", json!("printf")),
        ("env", json!({ "API_TOKEN": "fixture-replacement" })),
    ] {
        let mut changed = input.clone();
        changed[field] = value;
        assert!(
            s.mcp_fixture(changed, None)
                .await
                .unwrap_err()
                .is_conflict()
        );
    }

    s.mcps
        .disconnect(&s, first["id"].as_str().unwrap(), true)
        .await
        .unwrap();
    let error = s.mcp_fixture(input, None).await.unwrap_err();
    assert!(error.is_conflict());
    assert!(error.message.contains("then deleted"));
    assert!(s.mcps.list(&s).await.unwrap().is_empty());
}
