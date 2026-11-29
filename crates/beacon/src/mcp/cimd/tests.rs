use super::*;
use crate::{
    mcp::{self, Consent},
    relay::test_common::RelayedInstallation,
};
use axum::{body::to_bytes, response::Response};
use sqlx_core::query::query;

const CLIENT_ID: &str = "https://metadata.example.invalid/client.json";
const CALLBACK: &str = "https://assistant.example/return";

fn document(id: &str, redirect: &str) -> Value {
    json!({
        "client_id": id,
        "client_name": "Assistant",
        "redirect_uris": [redirect],
        "grant_types": ["authorization_code", "refresh_token"],
        "token_endpoint_auth_methods_supported": ["none"],
    })
}

#[test]
fn validates_exact_identity_and_public_client_metadata() {
    let bytes = |document: &Value| serde_json::to_vec(document).unwrap();
    let mut value = document(CLIENT_ID, CALLBACK);
    assert!(Document::parse(CLIENT_ID, &bytes(&value)).is_ok());
    assert_eq!(
        Document::parse(
            "https://metadata.example.invalid:443/client.json",
            &bytes(&value)
        )
        .err(),
        Some(FetchError::IdentityMismatch),
    );
    value["token_endpoint_auth_methods_supported"] = json!(["private_key_jwt"]);
    assert_eq!(
        Document::parse(CLIENT_ID, &bytes(&value)).err(),
        Some(FetchError::Invalid)
    );
    value["token_endpoint_auth_methods_supported"] = json!(["none", "private_key_jwt"]);
    assert!(Document::parse(CLIENT_ID, &bytes(&value)).is_ok());
    value["token_endpoint_auth_methods_supported"] = json!(["none", "client_secret_post"]);
    assert_eq!(
        Document::parse(CLIENT_ID, &bytes(&value)).err(),
        Some(FetchError::Invalid)
    );
    value["token_endpoint_auth_methods_supported"] = json!(["none"]);
    value["redirect_uris"] = json!(["http://ordinary.example/return"]);
    assert_eq!(
        Document::parse(CLIENT_ID, &bytes(&value)).err(),
        Some(FetchError::Invalid)
    );
    value["redirect_uris"] = json!(["http://127.0.0.1/return"]);
    assert!(Document::parse(CLIENT_ID, &bytes(&value)).is_ok());
}

#[test]
fn rejects_non_public_destinations_and_ambiguous_client_urls() {
    for address in [
        "127.0.0.1",
        "169.254.169.254",
        "192.0.2.1",
        "::1",
        "::ffff:127.0.0.1",
        "64:ff9b::a9fe:a9fe",
        "2002:7f00:1::",
    ] {
        assert!(!public_address(address.parse().unwrap()), "{address}");
    }
    for address in ["1.1.1.1", "2606:4700:4700::1111"] {
        assert!(public_address(address.parse().unwrap()), "{address}");
    }
    let origin = "https://beacon.example";
    for url in [
        "http://metadata.example/client.json",
        "https://metadata.example/",
        "https://@metadata.example/client.json",
        "https://metadata.example/../client.json",
        "https://metadata.example/%2e%2E/client.json",
        "https://metadata.example/client.json#fragment",
        "https://beacon.example/mcp",
    ] {
        assert!(identifier_url(url, origin).is_err(), "{url}");
    }
    assert!(identifier_url(CLIENT_ID, origin).is_ok());
}

#[test]
fn bounds_cache_freshness_and_honors_origin_cache_control() {
    let mut headers = HeaderMap::new();
    assert_eq!(cache_age(&headers), Duration::from_secs(60));
    headers.insert(
        header::CACHE_CONTROL,
        "public, max-age=3600".parse().unwrap(),
    );
    assert_eq!(cache_age(&headers), Duration::from_secs(300));
    headers.insert(header::CACHE_CONTROL, "max-age=20".parse().unwrap());
    headers.insert(header::AGE, "5".parse().unwrap());
    assert_eq!(cache_age(&headers), Duration::from_secs(15));
    headers.append(header::CACHE_CONTROL, "no-store".parse().unwrap());
    assert_eq!(cache_age(&headers), Duration::ZERO);
}

async fn cache_document(service: &Service, callback: &str) {
    let bytes = serde_json::to_vec(&document(CLIENT_ID, callback)).unwrap();
    let document = Document::parse(CLIENT_ID, &bytes).unwrap();
    service.mcp_clients.cache.lock().await.insert(
        CLIENT_ID.into(),
        CachedDocument {
            document: Arc::new(document),
            expires: Instant::now() + Duration::from_secs(60),
        },
    );
}

async fn response_body(response: Response) -> Value {
    serde_json::from_slice(&to_bytes(response.into_body(), 16 * 1024).await.unwrap()).unwrap()
}

#[tokio::test]
async fn consent_issues_cimd_tokens_and_refresh_revalidates_the_approved_redirect() {
    let relay = RelayedInstallation::new(axum::Router::new()).await;
    let origin = relay.app.url.clone();
    let mut service = Service {
        pool: relay.app.pool.clone(),
        sender: relay.app.mail.clone(),
        origin: origin.clone(),
        hosts: crate::InstallationHosts::disabled(&origin),
        oauth: crate::OAuthProviders::default(),
        mcp_clients: Arc::default(),
        relay: relay.app.relay.clone(),
        push: None,
        push_receipts: Arc::default(),
        push_pool: relay.app.pool.clone(),
    };
    let installation = relay.session["installations"][0]["id"].as_str().unwrap();
    let headers = relay
        .app
        .authenticated(
            &relay.cookie,
            &relay.session,
            reqwest::Method::POST,
            "/api/mcp/oauth/preview",
        )
        .build()
        .unwrap()
        .headers()
        .clone();

    service.origin = "https://beacon.example".into();
    let published =
        published_document(State(service.clone()), Path(format!("{installation}.json")))
            .await
            .map_err(|error| error.into_response().status())
            .unwrap()
            .into_response();
    let published = response_body(published).await;
    assert_eq!(
        published["client_id"],
        format!("https://beacon.example/oauth/mcp-clients/{installation}.json")
    );
    assert_eq!(
        published["redirect_uris"],
        json!([format!(
            "https://beacon.example/installations/{installation}/mcps/callback"
        )])
    );
    assert_eq!(published["token_endpoint_auth_method"], "none");
    service.origin = origin.clone();

    cache_document(&service, CALLBACK).await;
    let verifier = "a".repeat(43);
    let challenge = mcp::verifier_challenge(&json!({ "code_verifier": verifier })).unwrap();
    let parameters = json!({
        "client_id": CLIENT_ID,
        "redirect_uri": CALLBACK,
        "response_type": "code",
        "code_challenge_method": "S256",
        "code_challenge": challenge,
        "state": "cimd-test",
    });
    let Json(preview) = mcp::preview(
        State(service.clone()),
        headers.clone(),
        Json(parameters.clone()),
    )
    .await
    .map_err(|error| error.into_response().status())
    .unwrap();
    assert_eq!(
        preview["client"]["client_domain"],
        "metadata.example.invalid"
    );
    assert_eq!(preview["client"]["redirect_uri"], CALLBACK);
    let (stored,): (bool,) = query_as("SELECT EXISTS (SELECT 1 FROM mcp_clients WHERE id = $1)")
        .bind(CLIENT_ID)
        .fetch_one(&service.pool)
        .await
        .unwrap();
    assert!(!stored);

    let Json(consent) = mcp::consent(
        State(service.clone()),
        headers,
        Json(Consent {
            parameters,
            installation_id: installation.into(),
            approved: true,
        }),
    )
    .await
    .map_err(|error| error.into_response().status())
    .unwrap();
    let redirect = Url::parse(consent["redirect"].as_str().unwrap()).unwrap();
    let callback: HashMap<_, _> = redirect.query_pairs().collect();
    assert_eq!(callback["iss"], origin);
    assert_eq!(callback["state"], "cimd-test");

    let token = mcp::exchange_tokens(
        &service,
        &json!({
            "grant_type": "authorization_code",
            "client_id": CLIENT_ID,
            "redirect_uri": CALLBACK,
            "code": callback["code"],
            "code_verifier": verifier,
        }),
    )
    .await
    .map_err(|error| error.into_response().status())
    .unwrap();
    assert_eq!(token.status(), StatusCode::OK);
    let token = response_body(token).await;
    let refresh = json!({
        "grant_type": "refresh_token",
        "client_id": CLIENT_ID,
        "refresh_token": token["refresh_token"],
    });

    service.mcp_clients.cache.lock().await.clear();
    let retry = mcp::exchange_tokens(&service, &refresh)
        .await
        .map_err(|error| error.into_response().status())
        .unwrap();
    assert_eq!(retry.status(), StatusCode::SERVICE_UNAVAILABLE);
    cache_document(&service, CALLBACK).await;
    let refreshed = mcp::exchange_tokens(&service, &refresh)
        .await
        .map_err(|error| error.into_response().status())
        .unwrap();
    assert_eq!(refreshed.status(), StatusCode::OK);
    let refreshed = response_body(refreshed).await;
    let refresh = json!({
        "grant_type": "refresh_token",
        "client_id": CLIENT_ID,
        "refresh_token": refreshed["refresh_token"],
    });
    cache_document(&service, "https://assistant.example/new-return").await;
    let rejected = mcp::exchange_tokens(&service, &refresh)
        .await
        .map_err(|error| error.into_response().status())
        .unwrap();
    assert_eq!(response_body(rejected).await["error"], "invalid_client");
    let (grant_exists,): (bool,) =
        query_as("SELECT EXISTS (SELECT 1 FROM mcp_grants WHERE client_id = $1)")
            .bind(CLIENT_ID)
            .fetch_one(&service.pool)
            .await
            .unwrap();
    assert!(!grant_exists);

    query("DELETE FROM mcp_clients WHERE id = $1")
        .bind(CLIENT_ID)
        .execute(&service.pool)
        .await
        .unwrap();
    relay.close().await;
}
