use super::*;
use crate::common::{
    self, McpFixture,
    mcp_oauth_fixture::{consent_callback, oauth_provider},
};
use tempfile::TempDir;
use tokio::io::AsyncWriteExt;

fn slack_oauth_fixture() -> (McpServer, OAuthDiscovery) {
    let server = McpServer {
        url: "https://mcp.slack.com/mcp".into(),
        scopes: "search:read.public channels:history".into(),
        ..McpServer::default()
    };
    let discovery = OAuthDiscovery {
        authorization_server_url: "https://mcp.slack.com".into(),
        resource_metadata_url: "https://mcp.slack.com/.well-known/oauth-protected-resource".into(),
        resource_metadata: json!({
            "resource": "https://mcp.slack.com",
            "scopes_supported": ["search:read.private", "chat:write"],
        }),
        authorization_server_metadata: json!({
            "issuer": "https://mcp.slack.com",
            "authorization_endpoint": "https://slack.com/oauth/v2_user/authorize",
            "token_endpoint": "https://slack.com/api/oauth.v2.user.access",
        }),
    };
    (server, discovery)
}

#[test]
fn resource_covers_enclosing_locations_on_the_same_origin() {
    for (resource, endpoint) in [
        ("https://mcp.slack.com", "https://mcp.slack.com/mcp"),
        ("https://mcp.slack.com/", "https://mcp.slack.com/mcp"),
        ("https://ai-api.weweb.io", "https://ai-api.weweb.io/v1/mcp"),
        (
            "https://api.example.com/v1",
            "https://api.example.com/v1/mcp",
        ),
        (
            "https://api.example.com/v1/",
            "https://api.example.com/v1/mcp",
        ),
        (
            "https://api.example.com/mcp",
            "https://api.example.com/mcp/",
        ),
        (
            "https://api.example.com",
            "https://api.example.com/mcp?tenant=one",
        ),
    ] {
        assert!(
            resource_covers(resource, endpoint),
            "{resource} for {endpoint}"
        );
    }

    for (resource, endpoint) in [
        (
            "https://api.example.com/mcp",
            "https://api.example.com/mcp-other",
        ),
        (
            "https://api.example.com/v1/mcp",
            "https://api.example.com/v1",
        ),
        (
            "https://api.example.com/v2",
            "https://api.example.com/v1/mcp",
        ),
        ("https://other.example.com", "https://api.example.com/mcp"),
        ("https://example.com", "https://api.example.com/mcp"),
        ("http://api.example.com", "https://api.example.com/mcp"),
        (
            "https://api.example.com:8443",
            "https://api.example.com/mcp",
        ),
        (
            "https://api.example.com/x/../mcp",
            "https://api.example.com/mcp",
        ),
        ("https://API.example.com", "https://api.example.com/mcp"),
        (
            "https://api.example.com?tenant=one",
            "https://api.example.com/mcp?tenant=one",
        ),
        ("https://api.example.com#mcp", "https://api.example.com/mcp"),
        ("not a url", "https://api.example.com/mcp"),
    ] {
        assert!(
            !resource_covers(resource, endpoint),
            "{resource} for {endpoint}"
        );
    }
}

#[test]
fn slack_oauth_uses_the_advertised_resource_and_slack_scope_format() {
    let (server, discovery) = slack_oauth_fixture();
    let client = OAuthClient::from_registration(&json!({ "client_id": "test-client" }));
    let redirect = "https://cairn.example/mcps/callback";
    let url =
        authorization_url(&server, &discovery, &client, "verifier", "state", redirect).unwrap();
    let query: HashMap<_, _> = url.query_pairs().collect();
    assert_eq!(query["resource"], "https://mcp.slack.com");
    assert_eq!(query["scope"], "search:read.public,channels:history");
    assert_eq!(query["code_challenge_method"], "S256");
    assert_eq!(query["redirect_uri"], redirect);

    let other_server = McpServer {
        url: "https://elsewhere.example/mcp".into(),
        ..server
    };
    let url = authorization_url(
        &other_server,
        &discovery,
        &client,
        "verifier",
        "state",
        redirect,
    )
    .unwrap();
    let query: HashMap<_, _> = url.query_pairs().collect();
    assert_eq!(query["scope"], "search:read.public channels:history");
}

#[tokio::test]
async fn slack_setup_failures_remain_actionable_after_reading_the_saved_connection() {
    let root = TempDir::new().unwrap();
    let s = Service::new(common::config(root.path())).await.unwrap();
    let (slack, discovery) = slack_oauth_fixture();
    let redirect = "https://cairn.example/mcps/callback";
    for (client_id, scopes, message) in [
        ("test-client", "", SLACK_SCOPES_REQUIRED),
        ("test-client", " , ", SLACK_SCOPES_REQUIRED),
        ("", "search:read.public", SLACK_CLIENT_REQUIRED),
    ] {
        let item = s
            .mcp_fixture(
                json!({
                    "name": "Slack",
                    "url": slack.url,
                    "auth": "oauth",
                    "clientId": client_id,
                    "scopes": scopes,
                }),
                None,
            )
            .await
            .unwrap();
        let id = item["id"].as_str().unwrap();
        let server = s.mcps.server(&s, id).await.unwrap();
        let client = client(
            &s,
            &server,
            &discovery,
            Authorization::new(&s, |_| Ok(())),
            Some(redirect),
        )
        .await;
        let error = match client {
            Ok(client) => {
                authorization_url(&server, &discovery, &client, "verifier", "state", redirect)
                    .unwrap_err()
            }
            Err(error) => error,
        };
        assert_eq!(error.message, message);

        s.mcps.failure(&s, server, &error).await.unwrap();
        let saved = s.mcps.server(&s, id).await.unwrap();
        assert_eq!(saved.state, ConnectionState::Error);
        assert_eq!(saved.error, message);
    }
}

#[test]
fn slack_user_tokens_are_accepted_only_from_the_official_slack_flow() {
    let (server, discovery) = slack_oauth_fixture();
    let user = json!({ "ok": true, "access_token": "fixture-user", "token_type": "user" });
    assert!(validate_tokens(&server, &discovery, &user).is_ok());

    let mut invalid = user.clone();
    invalid["ok"] = false.into();
    assert!(validate_tokens(&server, &discovery, &invalid).is_err());
    invalid["token_type"] = "Bearer".into();
    assert!(validate_tokens(&server, &discovery, &invalid).is_err());
    let bearer = json!({ "access_token": "fixture-bearer", "token_type": "Bearer" });
    assert!(validate_tokens(&server, &discovery, &bearer).is_err());
    let mut slack_bearer = bearer.clone();
    slack_bearer["ok"] = "true".into();
    assert!(validate_tokens(&server, &discovery, &slack_bearer).is_err());
    slack_bearer["ok"] = true.into();
    assert!(validate_tokens(&server, &discovery, &slack_bearer).is_ok());
    invalid = user.clone();
    invalid["expires_in"] = (-1).into();
    assert!(validate_tokens(&server, &discovery, &invalid).is_err());

    for (endpoint, issuer, token_endpoint) in [
        (
            "https://elsewhere.example/mcp",
            "https://mcp.slack.com",
            "https://slack.com/api/oauth.v2.user.access",
        ),
        (
            "https://mcp.slack.com/mcp",
            "https://elsewhere.example",
            "https://slack.com/api/oauth.v2.user.access",
        ),
        (
            "https://mcp.slack.com/mcp",
            "https://mcp.slack.com",
            "https://elsewhere.example/token",
        ),
    ] {
        let server = McpServer {
            url: endpoint.into(),
            ..server.clone()
        };
        let mut discovery = discovery.clone();
        discovery.authorization_server_url = issuer.into();
        discovery.authorization_server_metadata["token_endpoint"] = token_endpoint.into();
        assert!(validate_tokens(&server, &discovery, &user).is_err());
        assert!(validate_tokens(&server, &discovery, &bearer).is_ok());
    }
}

#[tokio::test]
async fn advertised_private_metadata_requires_the_private_network_grant() {
    let root = TempDir::new().unwrap();
    let s = Service::new(common::config(root.path())).await.unwrap();
    let server = McpServer {
        url: "https://public.example.test/mcp".into(),
        ..McpServer::default()
    };
    let mut challenge = HeaderMap::new();
    challenge.insert(
        reqwest::header::WWW_AUTHENTICATE,
        HeaderValue::from_static(r#"Bearer resource_metadata="https://127.0.0.1/metadata""#),
    );

    let error = verify_oauth_metadata(&server, &challenge, Authorization::new(&s, |_| Ok(())))
        .await
        .unwrap_err();
    assert!(network::requires_private_network(&error));

    let (listener, address) = common::bind().await;
    let origin = format!("http://{address}");
    let app = axum::Router::new()
        .route(
            "/metadata",
            axum::routing::get(
                |axum::extract::State(origin): axum::extract::State<String>| async move {
                    axum::Json(json!({
                        "resource": "https://public.example.test/mcp",
                        "authorization_servers": [origin],
                    }))
                },
            ),
        )
        .route(
            "/.well-known/oauth-authorization-server",
            axum::routing::get(
                |axum::extract::State(origin): axum::extract::State<String>| async move {
                    axum::Json(json!({
                        "issuer": origin,
                        "authorization_endpoint": format!("{origin}/authorize"),
                        "token_endpoint": format!("{origin}/token"),
                    }))
                },
            ),
        )
        .with_state(origin.clone());
    let _task = common::serve(listener, app);
    challenge.insert(
        reqwest::header::WWW_AUTHENTICATE,
        format!(r#"Bearer resource_metadata="{origin}/metadata""#)
            .parse()
            .unwrap(),
    );
    let allowed = McpServer {
        allow_private_network: true,
        ..server
    };
    assert!(
        verify_oauth_metadata(&allowed, &challenge, Authorization::new(&s, |_| Ok(())))
            .await
            .unwrap()
            .1
            .private_network
    );
}

async fn publish_fixture(s: &Service, origin: &str, installation: &str) -> String {
    let id = cairn_protocol::mcp_oauth::client_metadata_url(origin, installation);
    let callback = cairn_protocol::mcp_oauth::callback_url(origin, installation);
    s.mcps.cimd_fixture_documents.lock().await.insert(
        id.clone(),
        json!({
            "client_id": id,
            "client_name": "Cairn",
            "redirect_uris": [callback],
        }),
    );
    id
}

#[tokio::test]
async fn browser_local_oauth_hosts_are_private_without_manager_resolution() {
    let root = TempDir::new().unwrap();
    let s = Service::new(common::config(root.path())).await.unwrap();
    let authorize = Authorization::new(&s, |_| Ok(()));
    let server = McpServer::default();
    for (host, expected_private) in [
        ("localhost.", true),
        ("login.localhost", true),
        ("login.local", true),
        ("login.internal", true),
        ("login.home.arpa", true),
        ("browser-only.invalid", false),
    ] {
        let issuer = json!({
            "authorization_endpoint": format!("https://{host}/authorize"),
            "token_endpoint": "https://8.8.8.8/token",
        });
        let probe = authorization_endpoints_are_private(&server, &issuer, &authorize)
            .await
            .unwrap();
        assert_eq!(probe.private_network, expected_private, "{host}");
    }
}

#[tokio::test]
async fn oauth_selects_cimd_for_fresh_authorization_and_refreshes_under_the_original_client() {
    let (_provider, mut stdin, mut output) = oauth_provider("cimd");
    let origin = output.next_line().await.unwrap().unwrap();
    let root = TempDir::new().unwrap();
    let s = Service::new(common::config(root.path())).await.unwrap();
    common::relay_fixture::claimed(&s).await.unwrap();
    let path = s.config.data_dir.join("installation-relay/identity.json");
    let mut identity: Value =
        serde_json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
    let installation = identity["installationId"].as_str().unwrap().to_owned();
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let connection = s.mcp_fixture(json!({
        "name": "CIMD provider", "url": format!("{origin}/mcp"), "auth": "oauth", "allowPrivateNetwork": true,
    }), None).await.unwrap();
    let id = connection["id"].as_str().unwrap();
    let session = "owner-session";
    for local in [
        "https://cairn.localhost",
        "https://192.168.0.23",
        "https://[::1]",
    ] {
        identity["origin"] = local.into();
        tokio::fs::write(&path, identity.to_string()).await.unwrap();
        let consent = s.mcps.connect(&s, id, session).await.unwrap();
        assert!(
            consent["url"]
                .as_str()
                .unwrap()
                .contains("client_id=fixture-client"),
            "{local}"
        );
    }
    let dcr = s.mcps.connect(&s, id, session).await.unwrap();
    let callback = consent_callback(&http, &dcr).await;
    assert_eq!(
        s.mcps.callback(&s, &callback, session).await.unwrap(),
        "connected"
    );

    let beacon = "https://beacon.example.com";
    identity["origin"] = beacon.into();
    tokio::fs::write(&path, identity.to_string()).await.unwrap();
    stdin.write_all(b"expire\n").await.unwrap();
    assert_eq!(output.next_line().await.unwrap().unwrap(), "expired");
    let tested = s.mcps.test(&s, id).await.unwrap();
    assert_eq!(
        tested.server.state,
        cairn_contracts::ConnectionState::Connected
    );

    let expected_id = cairn_protocol::mcp_oauth::client_metadata_url(beacon, &installation);
    s.mcps
        .cimd_fixture_documents
        .lock()
        .await
        .insert(expected_id, Value::Null);
    let probe_input = || cairn_contracts::ProbeMcpInput {
        url: format!("{origin}/mcp"),
        allow_private_network: true,
    };
    let needs_registration = s.mcps.probe(&s, probe_input()).await.unwrap();
    assert_eq!(needs_registration.registration_private_network, Some(true));
    let old_beacon = s.mcps.connect(&s, id, session).await.unwrap();
    assert!(
        old_beacon["url"]
            .as_str()
            .unwrap()
            .contains("client_id=fixture-client")
    );
    consent_callback(&http, &old_beacon).await;
    let client_id = publish_fixture(&s, beacon, &installation).await;
    let published = s.mcps.probe(&s, probe_input()).await.unwrap();
    assert_eq!(published.registration_private_network, None);
    {
        let _delay = s.mcps.cimd_fixture_documents.lock().await;
        let server = s.mcps.server(&s, id).await.unwrap();
        let (_, core) = tokio::time::timeout(
            Duration::from_millis(750),
            verify_oauth_metadata(
                &server,
                &HeaderMap::new(),
                Authorization::new(&s, |_| Ok(())),
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(core.token_error.is_none());
        let pending = s.mcps.probe(&s, probe_input()).await.unwrap();
        assert_eq!(pending.registration_private_network, None);
        assert!(pending.error.is_empty(), "{}", pending.error);
    }
    let cimd = s.mcps.connect(&s, id, session).await.unwrap();
    let consent = url::Url::parse(cimd["url"].as_str().unwrap()).unwrap();
    let query: HashMap<_, _> = consent.query_pairs().collect();
    assert_eq!(query["client_id"], client_id);
    assert_eq!(
        query["redirect_uri"],
        format!("{beacon}/installations/{installation}/mcps/callback")
    );
    let callback = consent_callback(&http, &cimd).await;
    assert_eq!(
        s.mcps.callback(&s, &callback, session).await.unwrap(),
        "connected"
    );
    let secrets = s.mcps.server_secrets(&s, id).await.unwrap();
    assert_eq!(secrets.cimd_client_id.as_deref(), Some(client_id.as_str()));
    identity["origin"] = "https://another-beacon.example.com".into();
    tokio::fs::write(&path, identity.to_string()).await.unwrap();
    let server = s.mcps.server(&s, id).await.unwrap();
    refresh_authorized(&s, &server, Authorization::new(&s, |_| Ok(())))
        .await
        .unwrap();
    stdin.write_all(b"stats\n").await.unwrap();
    let stats: Value = serde_json::from_str(&output.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(stats["refreshes"], 2);
    assert_eq!(stats["registrations"], 4);
    assert_eq!(stats["exchanges"], 2);

    let manual = s
        .mcp_fixture(
            json!({
                "name": "Manual client", "url": format!("{origin}/mcp"), "auth": "oauth",
                "clientId": "configured-client", "allowPrivateNetwork": true,
            }),
            None,
        )
        .await
        .unwrap();
    let manual_id = manual["id"].as_str().unwrap();
    let consent = s.mcps.connect(&s, manual_id, session).await.unwrap();
    assert!(
        consent["url"]
            .as_str()
            .unwrap()
            .contains("client_id=configured-client")
    );
}

#[tokio::test]
async fn oauth_cimd_failures_explain_the_problem_without_dynamic_registration() {
    for mode in ["cimd-refused", "cimd-token-refused", "cimd-no-pkce"] {
        let (_provider, mut stdin, mut output) = oauth_provider(mode);
        let origin = output.next_line().await.unwrap().unwrap();
        let root = TempDir::new().unwrap();
        let s = Service::new(common::config(root.path())).await.unwrap();
        common::relay_fixture::claimed(&s).await.unwrap();
        let path = s.config.data_dir.join("installation-relay/identity.json");
        let mut identity: Value =
            serde_json::from_slice(&tokio::fs::read(&path).await.unwrap()).unwrap();
        let beacon = "https://beacon.example.com";
        identity["origin"] = beacon.into();
        tokio::fs::write(&path, identity.to_string()).await.unwrap();
        publish_fixture(&s, beacon, identity["installationId"].as_str().unwrap()).await;

        let connection = s.mcp_fixture(json!({
        "name": "CIMD refusal", "url": format!("{origin}/mcp"), "auth": "oauth", "allowPrivateNetwork": true,
    }), None).await.unwrap();
        let id = connection["id"].as_str().unwrap();
        let session = "owner-session";
        let result = s.mcps.connect_native(&s, id, session).await;
        if mode == "cimd-no-pkce" {
            let error = result.unwrap_err();
            assert!(
                error.message.contains("advertise S256 PKCE for CIMD"),
                "{error}"
            );
        } else {
            let consent = result.unwrap();
            let http = reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap();
            let callback = consent_callback(&http, &consent).await;
            assert!(s.mcps.capture_native_callback(&s, &callback).await.unwrap());
            assert_eq!(
                s.mcps
                    .finish_native_callback(&s, id, session)
                    .await
                    .unwrap()["result"],
                "failed"
            );
            let items = s.mcps.list(&s).await.unwrap();
            assert!(
                items[0]
                    .server
                    .error
                    .contains("Enter a registered client ID")
            );
        }
        stdin.write_all(b"stats\n").await.unwrap();
        let stats: Value =
            serde_json::from_str(&output.next_line().await.unwrap().unwrap()).unwrap();
        assert_eq!(stats["exchanges"], 0);
        assert_eq!(stats["registrations"], 0);
    }
}
