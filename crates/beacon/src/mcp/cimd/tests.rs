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
    assert!(matches!(
        Document::parse(CLIENT_ID, &bytes(&value)),
        Err(FetchError::InvalidMetadata { .. })
    ));
    value["token_endpoint_auth_methods_supported"] = json!(["none", "private_key_jwt"]);
    assert!(Document::parse(CLIENT_ID, &bytes(&value)).is_ok());
    value["token_endpoint_auth_methods_supported"] = json!(["none", "client_secret_post"]);
    assert!(matches!(
        Document::parse(CLIENT_ID, &bytes(&value)),
        Err(FetchError::InvalidMetadata { .. })
    ));
    value["token_endpoint_auth_methods_supported"] = json!(["none"]);
    value["redirect_uris"] = json!(["http://ordinary.example/return"]);
    assert!(matches!(
        Document::parse(CLIENT_ID, &bytes(&value)),
        Err(FetchError::InvalidMetadata { .. })
    ));
    value["redirect_uris"] = json!(["http://127.0.0.1/return"]);
    assert!(Document::parse(CLIENT_ID, &bytes(&value)).is_ok());
    let mut duplicate_issuer = value.clone();
    duplicate_issuer["redirect_uris"] = json!(["https://assistant.example/return?iss=application"]);
    assert!(matches!(
        Document::parse(CLIENT_ID, &bytes(&duplicate_issuer)),
        Err(FetchError::InvalidMetadata { .. })
    ));
    for property in [
        "grant_types",
        "response_types",
        "token_endpoint_auth_method",
        "token_endpoint_auth_methods_supported",
    ] {
        let mut malformed = value.clone();
        malformed[property] = Value::Null;
        assert!(
            matches!(
                Document::parse(CLIENT_ID, &bytes(&malformed)),
                Err(FetchError::InvalidMetadata { .. })
            ),
            "{property}"
        );
    }
    value["jwks"] = json!({ "keys": [{ "kty": "OKP", "crv": "Ed25519", "x": "test-public-key" }] });
    assert!(Document::parse(CLIENT_ID, &bytes(&value)).is_ok());
    value["jwks"]["keys"][0]["d"] = json!("fixture-private-field");
    assert!(matches!(
        Document::parse(CLIENT_ID, &bytes(&value)),
        Err(FetchError::InvalidMetadata { .. })
    ));
}

#[test]
fn document_classifies_identity_and_callback_loss_even_when_invalid() {
    let parse = |value: Value| Document::parse(CLIENT_ID, &serde_json::to_vec(&value).unwrap());
    let mut missing_id = document(CLIENT_ID, CALLBACK);
    missing_id.as_object_mut().unwrap().remove("client_id");
    let mut empty_redirects = document(CLIENT_ID, CALLBACK);
    empty_redirects["redirect_uris"] = json!([]);
    let mut malformed_redirects = document(CLIENT_ID, CALLBACK);
    malformed_redirects["redirect_uris"] = json!(CALLBACK);
    let mut malformed = document(CLIENT_ID, CALLBACK);
    malformed["client_name"] = json!(123);
    let mut refresh_only = document(CLIENT_ID, CALLBACK);
    refresh_only["grant_types"] = json!(["refresh_token"]);
    assert_eq!(parse(missing_id).err(), Some(FetchError::IdentityMismatch));
    assert_eq!(parse(malformed_redirects).err(), Some(FetchError::Invalid));
    assert_eq!(
        parse(empty_redirects).err(),
        Some(FetchError::InvalidMetadata {
            redirect_uris: vec![]
        })
    );
    assert_eq!(
        parse(malformed).err(),
        Some(FetchError::InvalidMetadata {
            redirect_uris: vec![CALLBACK.into()]
        })
    );
    let refresh_only = parse(refresh_only).unwrap();
    assert!(refresh_only.supports_grant("refresh_token"));
    assert!(!refresh_only.supports_grant("authorization_code"));
}

#[test]
fn loopback_callbacks_only_vary_by_port_and_identity_operations_are_exclusive() {
    for host in ["127.0.0.1", "[::1]", "[0:0:0:0:0:0:0:1]"] {
        let registered = format!("http://{host}:1234/return?q=1");
        assert!(redirect_matches(
            &registered,
            &format!("http://{host}:5678/return?q=1")
        ));
        assert!(!redirect_matches(
            &registered,
            &format!("http://{host}:5678/one/../return?q=1")
        ));
        assert!(!redirect_matches(
            &registered,
            &format!("http://{host}:5678/return?q=2")
        ));
    }
    assert!(!redirect_matches(
        "http://[::1]:1234/return",
        "http://[0:0:0:0:0:0:0:1]:5678/return"
    ));
    let clients = Clients::default();
    let reserved = clients.reserve(CLIENT_ID).unwrap();
    assert!(reserved.is_some());
    assert!(matches!(
        clients.reserve(CLIENT_ID),
        Err(FetchError::Unavailable)
    ));
    drop(reserved);
    assert!(clients.reserve(CLIENT_ID).unwrap().is_some());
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
    assert_eq!(
        remaining_freshness(&headers, Duration::ZERO),
        Duration::from_secs(60)
    );
    headers.insert(
        header::CACHE_CONTROL,
        "public, max-age=3600".parse().unwrap(),
    );
    assert_eq!(
        remaining_freshness(&headers, Duration::ZERO),
        Duration::from_secs(300)
    );
    headers.insert(header::CACHE_CONTROL, "max-age=20".parse().unwrap());
    headers.insert(header::AGE, "5".parse().unwrap());
    assert_eq!(
        remaining_freshness(&headers, Duration::from_secs(2)),
        Duration::from_secs(13)
    );
    assert_eq!(
        remaining_freshness(&headers, Duration::from_secs(16)),
        Duration::ZERO
    );
    headers.append(header::CACHE_CONTROL, "s-maxage=0".parse().unwrap());
    assert_eq!(
        remaining_freshness(&headers, Duration::ZERO),
        Duration::ZERO
    );
    headers.append(header::CACHE_CONTROL, "no-store".parse().unwrap());
    assert_eq!(
        remaining_freshness(&headers, Duration::ZERO),
        Duration::ZERO
    );
}

async fn publish_fixture(service: &Service, value: Result<Value, FetchError>) {
    service.mcp_clients.fixture_documents.lock().await.insert(
        CLIENT_ID.into(),
        value.map(|document| serde_json::to_vec(&document).unwrap()),
    );
    service.mcp_clients.cache.lock().await.clear();
}

async fn response_body(response: Response) -> Value {
    serde_json::from_slice(&to_bytes(response.into_body(), 16 * 1024).await.unwrap()).unwrap()
}

#[tokio::test]
async fn consent_issues_cimd_tokens_and_refresh_revalidates_the_approved_redirect() {
    let relay = RelayedInstallation::new(axum::Router::new()).await;
    let origin = relay.app.url.clone();
    let service = Service {
        pool: relay.app.pool.clone(),
        sender: relay.app.mail.clone(),
        origin: origin.clone(),
        hosts: crate::InstallationHosts::new(&origin, false).unwrap(),
        oauth: crate::OAuthProviders::default(),
        mcp_clients: Arc::default(),
        relay: relay.app.relay.clone(),
        push: None,
        push_receipts: Arc::default(),
        push_pool: relay.app.pool.clone(),
        posthog: crate::PostHog::disabled(),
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

    let (router, _) = crate::router(crate::BeaconConfig::new(
        service.pool.clone(),
        service.sender.clone(),
        crate::InstallationHosts::new("https://beacon.example", false).unwrap(),
    ))
    .await
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            router.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    let published = relay
        .app
        .client
        .get(format!(
            "http://{address}/oauth/mcp-clients/{installation}.json"
        ))
        .header(header::HOST, "beacon.example")
        .send()
        .await
        .unwrap();
    assert_eq!(published.status(), StatusCode::OK);
    assert_eq!(
        published.headers()[header::CACHE_CONTROL],
        "public, max-age=60"
    );
    let published: Value = published.json().await.unwrap();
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
    let owner = relay.session["account"]["id"].as_str().unwrap();
    query("UPDATE installations SET owner_id = NULL WHERE id = $1")
        .bind(installation)
        .execute(&service.pool)
        .await
        .unwrap();
    let withdrawn = relay
        .app
        .client
        .get(format!(
            "http://{address}/oauth/mcp-clients/{installation}.json"
        ))
        .header(header::HOST, "beacon.example")
        .send()
        .await
        .unwrap();
    assert_eq!(withdrawn.status(), StatusCode::GONE);
    assert_eq!(withdrawn.headers()[header::CACHE_CONTROL], "no-store");
    let no_installation = uuid::Uuid::new_v4();
    let missing = relay
        .app
        .client
        .get(format!(
            "http://{address}/oauth/mcp-clients/{no_installation}.json"
        ))
        .header(header::HOST, "beacon.example")
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::GONE);
    query("UPDATE installations SET owner_id = $1 WHERE id = $2")
        .bind(owner)
        .bind(installation)
        .execute(&service.pool)
        .await
        .unwrap();
    let mut invalid_url = Url::parse(&format!("http://{address}/oauth/authorize")).unwrap();
    invalid_url.query_pairs_mut().extend_pairs([
        ("client_id", "https://127.0.0.1/client.json"),
        ("redirect_uri", CALLBACK),
        ("response_type", "code"),
        ("code_challenge_method", "S256"),
        ("code_challenge", &"a".repeat(43)),
    ]);
    let invalid = relay
        .app
        .client
        .get(invalid_url)
        .header(header::HOST, "beacon.example")
        .send()
        .await
        .unwrap();
    assert_eq!(invalid.status(), StatusCode::BAD_REQUEST);
    assert!(!invalid.headers().contains_key(header::LOCATION));
    assert_eq!(
        invalid.json::<Value>().await.unwrap()["error"],
        "invalid_client"
    );
    let legacy_callback = "https://assistant.example/return?iss=application";
    query("INSERT INTO mcp_clients (id, name, redirect_uris) VALUES ('legacy-dcr', 'Legacy', ARRAY[$1]::text[])")
        .bind(legacy_callback).execute(&service.pool).await.unwrap();
    let mut legacy = Url::parse(&format!("http://{address}/oauth/authorize")).unwrap();
    legacy.query_pairs_mut().extend_pairs([
        ("client_id", "legacy-dcr"),
        ("redirect_uri", legacy_callback),
        ("response_type", "code"),
        ("code_challenge_method", "S256"),
        ("code_challenge", &"a".repeat(43)),
    ]);
    let legacy = relay
        .app
        .client
        .get(legacy)
        .header(header::HOST, "beacon.example")
        .send()
        .await
        .unwrap();
    assert_eq!(legacy.status(), StatusCode::BAD_REQUEST);
    assert!(!legacy.headers().contains_key(header::LOCATION));
    assert!(
        legacy.json::<Value>().await.unwrap()["error"]
            .as_str()
            .unwrap()
            .contains("reserved iss parameter")
    );
    server.abort();

    publish_fixture(&service, Ok(document(CLIENT_ID, CALLBACK))).await;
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
        headers.clone(),
        Json(Consent {
            parameters: parameters.clone(),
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

    publish_fixture(&service, Err(FetchError::Unavailable)).await;
    let retry = mcp::exchange_tokens(&service, &refresh)
        .await
        .map_err(|error| error.into_response().status())
        .unwrap();
    assert_eq!(retry.status(), StatusCode::SERVICE_UNAVAILABLE);
    publish_fixture(&service, Ok(document(CLIENT_ID, CALLBACK))).await;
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
    // Seed grants and pending codes for both callbacks to distinguish
    // selective removal from revocation of the entire identity.
    let new_callback = "https://assistant.example/new-return";
    query("INSERT INTO mcp_grants (id, account_id, installation_id, client_id, label, scopes, expires_at)
        SELECT extra.id, g.account_id, g.installation_id, g.client_id, g.label, g.scopes, g.expires_at
        FROM mcp_grants g CROSS JOIN (VALUES ('same-callback'), ('second-grant'), ('third-grant')) AS extra(id)
        WHERE g.client_id = $1")
        .bind(CLIENT_ID).execute(&service.pool).await.unwrap();
    query("INSERT INTO mcp_codes (digest, account_id, installation_id, client_id, redirect_uri, challenge, scopes, expires_at, grant_id)
        SELECT extra.digest, c.account_id, c.installation_id, c.client_id, extra.callback, c.challenge, c.scopes, c.expires_at, extra.grant_id
        FROM mcp_codes c CROSS JOIN (VALUES
            ('same-code', 'same-callback', $2::text),
            ('second-code', 'second-grant', $3::text),
            ('third-code', 'third-grant', $3::text),
            ('pending-removed', NULL, $2::text),
            ('pending-kept', NULL, $3::text)
        ) AS extra(digest, grant_id, callback)
        WHERE c.client_id = $1")
        .bind(CLIENT_ID).bind(CALLBACK).bind(new_callback).execute(&service.pool).await.unwrap();
    let other_token = "fixture-refresh-for-the-remaining-callback";
    query(
        "INSERT INTO mcp_tokens (digest, grant_id, kind, scopes, expires_at)
        VALUES ($1, 'second-grant', 'refresh', ARRAY['read'], now() + interval '1 hour')",
    )
    .bind(crate::digest(other_token))
    .execute(&service.pool)
    .await
    .unwrap();
    publish_fixture(&service, Ok(document(CLIENT_ID, new_callback))).await;
    let renewed = mcp::exchange_tokens(
        &service,
        &json!({
            "grant_type": "refresh_token",
            "client_id": CLIENT_ID,
            "refresh_token": other_token,
        }),
    )
    .await
    .map_err(|error| error.into_response().status())
    .unwrap();
    assert_eq!(renewed.status(), StatusCode::OK);
    let (remaining,): (i64,) = query_as("SELECT count(*) FROM mcp_grants WHERE client_id = $1")
        .bind(CLIENT_ID)
        .fetch_one(&service.pool)
        .await
        .unwrap();
    assert_eq!(remaining, 2);
    let (pending,): (Vec<String>,) = query_as("SELECT array_agg(digest ORDER BY digest) FROM mcp_codes WHERE client_id = $1 AND grant_id IS NULL")
        .bind(CLIENT_ID).fetch_one(&service.pool).await.unwrap();
    assert_eq!(pending, ["pending-kept"]);
    let rejected = mcp::exchange_tokens(&service, &refresh)
        .await
        .map_err(|error| error.into_response().status())
        .unwrap();
    assert_eq!(response_body(rejected).await["error"], "invalid_grant");

    let renewed = response_body(renewed).await;
    let retained_refresh = json!({
        "grant_type": "refresh_token",
        "client_id": CLIENT_ID,
        "refresh_token": renewed["refresh_token"],
    });
    for status in [StatusCode::NOT_FOUND, StatusCode::GONE] {
        publish_fixture(&service, Err(document_status(status).unwrap_err())).await;
        let rejected = mcp::exchange_tokens(&service, &retained_refresh)
            .await
            .map_err(|error| error.into_response().status())
            .unwrap();
        assert_eq!(response_body(rejected).await["error"], "invalid_client");
        let (remaining,): (i64,) = query_as("SELECT count(*) FROM mcp_grants WHERE client_id = $1")
            .bind(CLIENT_ID)
            .fetch_one(&service.pool)
            .await
            .unwrap();
        assert_eq!(remaining, if status == StatusCode::GONE { 0 } else { 2 });
    }
    publish_fixture(&service, Ok(document(CLIENT_ID, new_callback))).await;
    let rejected = mcp::exchange_tokens(&service, &retained_refresh)
        .await
        .map_err(|error| error.into_response().status())
        .unwrap();
    assert_eq!(response_body(rejected).await["error"], "invalid_grant");

    publish_fixture(
        &service,
        Ok(document(
            "https://metadata.example.invalid/other.json",
            new_callback,
        )),
    )
    .await;
    let rejected = mcp::preview(State(service.clone()), headers, Json(parameters))
        .await
        .err()
        .unwrap();
    assert!(matches!(
        rejected,
        ApiError::McpClientMetadata(FetchError::IdentityMismatch)
    ));
    let (grant_exists,): (bool,) =
        query_as("SELECT EXISTS (SELECT 1 FROM mcp_grants WHERE client_id = $1)")
            .bind(CLIENT_ID)
            .fetch_one(&service.pool)
            .await
            .unwrap();
    assert!(!grant_exists);
    let (codes_exist,): (bool,) =
        query_as("SELECT EXISTS (SELECT 1 FROM mcp_codes WHERE client_id = $1)")
            .bind(CLIENT_ID)
            .fetch_one(&service.pool)
            .await
            .unwrap();
    assert!(!codes_exist);

    query("DELETE FROM mcp_clients WHERE id = $1")
        .bind(CLIENT_ID)
        .execute(&service.pool)
        .await
        .unwrap();
    relay.close().await;
}
