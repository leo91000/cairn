mod common;

use axum::{
    Json, Router,
    body::Bytes,
    extract::{OriginalUri, State},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use cairn_beacon::{InstallationHosts, OAuthProviders, PostHog, Relay, TrustedProxies};
use common::{Mailbox, TestRequest};
use reqwest::Client;
use serde_json::{Value, json};
use sqlx_core::query::query;
use sqlx_postgres::{PgConnectOptions, PgPool, PgPoolOptions};
use std::{
    str::FromStr,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

struct ProxiedRequest {
    uri: String,
    headers: Vec<(String, String)>,
}

#[derive(Default)]
struct CapturedUpstream {
    batches: Mutex<Vec<Value>>,
    proxied: Mutex<Vec<ProxiedRequest>>,
}

async fn spawn_mock_posthog() -> (String, Arc<CapturedUpstream>, tokio::task::JoinHandle<()>) {
    let state = Arc::new(CapturedUpstream::default());
    let router = Router::new()
        .route(
            "/batch/",
            post(
                |State(captured): State<Arc<CapturedUpstream>>,
                 OriginalUri(uri): OriginalUri,
                 headers: HeaderMap,
                 body: Bytes| async move {
                    if let Ok(value) = serde_json::from_slice::<Value>(&body) {
                        captured.batches.lock().unwrap().push(value);
                    }
                    let header_list = headers
                        .iter()
                        .map(|(k, v)| (k.as_str().to_owned(), v.to_str().unwrap_or("").to_owned()))
                        .collect();
                    captured.proxied.lock().unwrap().push(ProxiedRequest {
                        uri: uri.to_string(),
                        headers: header_list,
                    });
                    (StatusCode::OK, Json(json!({ "status": 1 })))
                },
            ),
        )
        .route(
            "/i/v0/e/",
            post(
                |State(captured): State<Arc<CapturedUpstream>>,
                 OriginalUri(uri): OriginalUri,
                 headers: HeaderMap,
                 _body: Bytes| async move {
                    let header_list = headers
                        .iter()
                        .map(|(k, v)| (k.as_str().to_owned(), v.to_str().unwrap_or("").to_owned()))
                        .collect();
                    captured.proxied.lock().unwrap().push(ProxiedRequest {
                        uri: uri.to_string(),
                        headers: header_list,
                    });
                    (StatusCode::OK, Json(json!({ "status": 1 })))
                },
            ),
        )
        .with_state(state.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    (format!("http://{address}"), state, server)
}

#[tokio::test]
async fn posthog_events_config_opt_out_and_first_party_proxy() {
    let database = std::env::var("CAIRN_BEACON_TEST_DATABASE_URL")
        .expect("Set CAIRN_BEACON_TEST_DATABASE_URL to a disposable Postgres database");
    let admin = PgPool::connect(&database).await.unwrap();
    let schema = format!("posthog_{}", Uuid::new_v4().simple());
    query(&format!("CREATE SCHEMA {schema}"))
        .execute(&admin)
        .await
        .unwrap();
    let options = PgConnectOptions::from_str(&database)
        .unwrap()
        .options([("search_path", schema.as_str())]);
    let pool = PgPoolOptions::new()
        .max_connections(4)
        .connect_with(options)
        .await
        .unwrap();

    let (posthog_url, captured, posthog_server) = spawn_mock_posthog().await;
    let posthog = PostHog::new("phc_test_beacon_key", &posthog_url).unwrap();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let origin = format!("http://localhost:{}", address.port());
    let hosts = InstallationHosts::new(&origin, false).unwrap();
    let shell = hosts.shell_with_posthog(r#"<div id="app"></div>"#, posthog.public_key());
    assert!(shell.contains(r#"data-posthog-key="phc_test_beacon_key""#));

    let mail = Arc::new(Mailbox::default());
    let (app, push_pool) = cairn_beacon::router_and_push_pool_with_posthog(
        pool.clone(),
        mail.clone(),
        hosts,
        OAuthProviders::default(),
        Relay::default(),
        TrustedProxies::default(),
        None,
        posthog.clone(),
    )
    .await
    .unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });

    let client = Client::builder()
        .resolve("localhost", std::net::SocketAddr::new(address.ip(), 0))
        .build()
        .unwrap();

    // 1. /api/account/options advertises PostHog config pointing at the first-party proxy.
    let options_body: Value = client
        .get(format!("{origin}/api/account/options"))
        .response_json()
        .await;
    assert_eq!(options_body["posthog"]["apiKey"], "phc_test_beacon_key");
    assert_eq!(
        options_body["posthog"]["host"],
        "/api/account/analytics/posthog"
    );

    // 2. Sign-in emits $identify (with email) + account_created + account_signed_in.
    let challenge: Value = client
        .post(format!("{origin}/api/account/email-code"))
        .header("origin", &origin)
        .json(&json!({ "email": "posthog-user@example.test" }))
        .expect_status(StatusCode::ACCEPTED)
        .await
        .json()
        .await
        .unwrap();
    let code = mail.0.lock().unwrap().last().unwrap().1.clone();
    let verify = client
        .post(format!("{origin}/api/account/verify"))
        .header("origin", &origin)
        .json(&json!({
            "challenge": challenge["challenge"],
            "code": code,
        }))
        .expect_status(StatusCode::OK)
        .await;
    let cookie = verify
        .headers()
        .get_all("set-cookie")
        .iter()
        .find_map(|v| v.to_str().ok()?.split(';').next())
        .unwrap()
        .to_owned();
    let session: Value = verify.json().await.unwrap();
    let account_id = session["account"]["id"].as_str().unwrap().to_owned();
    let csrf = session["csrf"].as_str().unwrap().to_owned();

    posthog.flush().await;
    let events: Vec<Value> = captured
        .batches
        .lock()
        .unwrap()
        .iter()
        .flat_map(|batch| batch["batch"].as_array().cloned().unwrap_or_default())
        .collect();
    assert!(events.iter().any(|event| {
        event["event"] == "$identify"
            && event["distinct_id"] == account_id
            && event["properties"]["$set"]["email"] == "posthog-user@example.test"
    }));
    assert!(events.iter().any(|event| {
        event["event"] == "account_created"
            && event["distinct_id"] == account_id
            && event["properties"]["method"] == "email"
    }));
    assert!(events.iter().any(|event| {
        event["event"] == "account_signed_in"
            && event["distinct_id"] == account_id
            && event["properties"]["method"] == "email"
    }));

    // 3. First-party proxy forwards allowlisted ingestion paths, strips cookies/CSRF and unknown query params.
    client
        .post(format!(
            "{origin}/api/account/analytics/posthog/i/v0/e/?ver=1.467.1&ip=0&bad=secret"
        ))
        .header("origin", &origin)
        .header("cookie", &cookie)
        .header("x-csrf-token", &csrf)
        .json(&json!({ "api_key": "phc_test_beacon_key", "event": "conversation_created" }))
        .expect_status(StatusCode::OK)
        .await;

    {
        let proxied = captured.proxied.lock().unwrap();
        let last = proxied.last().unwrap();
        assert_eq!(last.uri, "/i/v0/e/?ver=1.467.1&ip=0");
        assert!(
            !last
                .headers
                .iter()
                .any(|(name, _)| name == "cookie" || name == "x-csrf-token")
        );
    }

    // 4. Disallowed paths are rejected with 404; missing/bad origin is rejected with 403.
    client
        .post(format!("{origin}/api/account/analytics/posthog/decide/"))
        .header("origin", &origin)
        .json(&json!({}))
        .expect_status(StatusCode::NOT_FOUND)
        .await;
    client
        .post(format!("{origin}/api/account/analytics/posthog/i/v0/e/"))
        .header("origin", "https://evil.example")
        .json(&json!({}))
        .expect_status(StatusCode::FORBIDDEN)
        .await;

    // 5. Opt-out cookie and native opt-out header suppress proxy forwarding and Beacon events.
    let before_proxy_count = captured.proxied.lock().unwrap().len();
    client
        .post(format!("{origin}/api/account/analytics/posthog/i/v0/e/"))
        .header("origin", &origin)
        .header("cookie", format!("{cookie}; cairn_analytics=false"))
        .json(&json!({ "event": "should_not_forward" }))
        .expect_status(StatusCode::NO_CONTENT)
        .await;
    client
        .post(format!("{origin}/api/account/analytics/posthog/i/v0/e/"))
        .header("origin", &origin)
        .header(
            "cookie",
            format!("{cookie}; cairn_analytics=true; cairn_analytics=false"),
        )
        .json(&json!({ "event": "should_not_forward_duplicate_cookie" }))
        .expect_status(StatusCode::NO_CONTENT)
        .await;
    client
        .post(format!("{origin}/api/account/analytics/posthog/i/v0/e/"))
        .header("origin", &origin)
        .header("cookie", format!("{cookie}; cairn_analytics=true"))
        .header("cookie", "cairn_analytics=false")
        .json(&json!({ "event": "should_not_forward_second_header" }))
        .expect_status(StatusCode::NO_CONTENT)
        .await;
    client
        .post(format!("{origin}/api/account/analytics/posthog/batch/"))
        .header("origin", &origin)
        .header("x-cairn-analytics-opt-out", "1")
        .json(&json!({ "batch": [] }))
        .expect_status(StatusCode::NO_CONTENT)
        .await;
    assert_eq!(captured.proxied.lock().unwrap().len(), before_proxy_count);

    // Claiming an installation initiated with opt-out cookie suppresses both claim_code and installation_claimed.
    let before_claim_batches = captured.batches.lock().unwrap().len();
    let opted_out_claim: Value = client
        .post(format!("{origin}/api/installations/claim-code"))
        .header("origin", &origin)
        .header("cookie", format!("{cookie}; cairn_analytics=false"))
        .header("x-csrf-token", &csrf)
        .expect_status(StatusCode::CREATED)
        .await
        .json()
        .await
        .unwrap();
    client
        .post(format!("{origin}/api/relay/claim"))
        .json(&json!({
            "code": opted_out_claim["code"],
            "name": "Opted Out Box",
            "protocol": cairn_protocol::PROTOCOL_VERSION,
        }))
        .expect_status(StatusCode::CREATED)
        .await;
    posthog.flush().await;
    assert_eq!(captured.batches.lock().unwrap().len(), before_claim_batches);

    // Logout with opt-out header does not emit account_signed_out.
    let before_batches = captured.batches.lock().unwrap().len();
    client
        .post(format!("{origin}/api/account/logout"))
        .header("origin", &origin)
        .header("cookie", &cookie)
        .header("x-csrf-token", &csrf)
        .header("x-cairn-analytics-opt-out", "1")
        .expect_status(StatusCode::NO_CONTENT)
        .await;
    posthog.flush().await;
    assert_eq!(captured.batches.lock().unwrap().len(), before_batches);

    // 6. Disabled PostHog omits config and rejects proxy requests with 404.
    let disabled_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let disabled_addr = disabled_listener.local_addr().unwrap();
    let disabled_origin = format!("http://localhost:{}", disabled_addr.port());
    let disabled_hosts = InstallationHosts::new(&disabled_origin, false).unwrap();
    let (disabled_app, disabled_push_pool) = cairn_beacon::router_and_push_pool_with_posthog(
        pool.clone(),
        mail.clone(),
        disabled_hosts,
        OAuthProviders::default(),
        Relay::default(),
        TrustedProxies::default(),
        None,
        PostHog::disabled(),
    )
    .await
    .unwrap();
    let disabled_server = tokio::spawn(async move {
        axum::serve(
            disabled_listener,
            disabled_app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let disabled_client = Client::builder()
        .resolve(
            "localhost",
            std::net::SocketAddr::new(disabled_addr.ip(), 0),
        )
        .build()
        .unwrap();
    let disabled_options: Value = disabled_client
        .get(format!("{disabled_origin}/api/account/options"))
        .response_json()
        .await;
    assert!(disabled_options.get("posthog").is_none());
    disabled_client
        .post(format!(
            "{disabled_origin}/api/account/analytics/posthog/i/v0/e/"
        ))
        .header("origin", &disabled_origin)
        .json(&json!({ "event": "disabled" }))
        .expect_status(StatusCode::NOT_FOUND)
        .await;
    disabled_server.abort();
    disabled_push_pool.close().await;

    server.abort();
    posthog_server.abort();
    push_pool.close().await;
    pool.close().await;
    query(&format!("DROP SCHEMA IF EXISTS {schema} CASCADE"))
        .execute(&admin)
        .await
        .unwrap();
    admin.close().await;
}
