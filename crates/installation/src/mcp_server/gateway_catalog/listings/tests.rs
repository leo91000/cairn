use super::*;
use crate::{
    common::McpFixture, config::MAIN_AGENT_ID, mcps::record::McpServer, runs::RunChanges,
    validation::text,
};
use axum::{
    Json, Router,
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
};
use cairn_contracts::{ConnectionState, RunStatus};
use std::sync::atomic::{AtomicBool, AtomicUsize};
use tokio::sync::Notify;

const WAIT: Duration = Duration::from_secs(5);

/// A remote server that counts what reaches it and can hold or refuse requests.
#[derive(Default)]
struct Upstream {
    prompts: AtomicUsize,
    resources: AtomicUsize,
    tools: AtomicUsize,
    without_prompts: AtomicBool,
    paginated: AtomicBool,
    denied: AtomicBool,
    /// The bearer an OAuth server accepts; empty for a server without sign-in.
    accepted: std::sync::Mutex<String>,
    renewals: AtomicUsize,
    refuses_renewal: AtomicBool,
    hold_renewal: AtomicBool,
    temporary_status: std::sync::atomic::AtomicU16,
    hold_call: AtomicBool,
    hold_prompts: AtomicBool,
    hold_tools: AtomicBool,
    entered: Notify,
    release: Notify,
}

impl Upstream {
    async fn answer(&self, headers: HeaderMap, request: Value) -> Response {
        let accepted = self.accepted.lock().unwrap().clone();
        let bearer = headers
            .get("authorization")
            .map(|value| value.to_str().unwrap());
        if !accepted.is_empty() && bearer != Some(&format!("Bearer {accepted}")) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
        let result = match text(&request, "method") {
            "server/discover" => return StatusCode::METHOD_NOT_ALLOWED.into_response(),
            "initialize" => {
                let mut capabilities = json!({ "tools": {}, "resources": {}, "prompts": {} });
                if self.without_prompts.load(Ordering::SeqCst) {
                    capabilities.as_object_mut().unwrap().remove("prompts");
                }
                json!({
                    "protocolVersion": crate::mcp_client::LEGACY,
                    "capabilities": capabilities,
                })
            }
            "notifications/initialized" => return StatusCode::ACCEPTED.into_response(),
            "tools/list" => {
                self.tools.fetch_add(1, Ordering::SeqCst);
                if self.hold_tools.load(Ordering::SeqCst) {
                    self.hold().await;
                }
                json!({ "tools": [{ "name": "act", "inputSchema": { "type": "object" } }] })
            }
            "tools/call" => {
                if self.hold_call.load(Ordering::SeqCst) {
                    self.hold().await;
                }
                json!({ "content": [] })
            }
            "prompts/list" => {
                let read = self.prompts.fetch_add(1, Ordering::SeqCst) + 1;
                if self.hold_prompts.load(Ordering::SeqCst) {
                    self.hold().await;
                }
                if self.denied.load(Ordering::SeqCst) {
                    return StatusCode::FORBIDDEN.into_response();
                }
                let mut listing = json!({ "prompts": [{ "name": format!("read-{read}") }] });
                if self.paginated.load(Ordering::SeqCst) {
                    listing["nextCursor"] = "page-2".into();
                }
                listing
            }
            "resources/list" => {
                self.resources.fetch_add(1, Ordering::SeqCst);
                json!({ "resources": [] })
            }
            method => panic!("unexpected MCP method {method}"),
        };
        Json(json!({ "jsonrpc": "2.0", "id": request["id"], "result": result })).into_response()
    }

    async fn renew(&self) -> Response {
        let status = self.temporary_status.load(Ordering::SeqCst);
        if status != 0 {
            return StatusCode::from_u16(status).unwrap().into_response();
        }
        if self.refuses_renewal.load(Ordering::SeqCst) {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "error": "invalid_grant" })),
            )
                .into_response();
        }
        let token = format!("token-{}", self.renewals.fetch_add(1, Ordering::SeqCst) + 1);
        self.accepted.lock().unwrap().clone_from(&token);
        if self.hold_renewal.load(Ordering::SeqCst) {
            self.hold().await;
            return Json(json!({
                "access_token": token,
                "refresh_token": "rotated",
                "token_type": "Bearer",
                "expires_in": 3600,
            }))
            .into_response();
        }
        Json(json!({ "access_token": token, "token_type": "Bearer", "expires_in": 3600 }))
            .into_response()
    }

    async fn hold(&self) {
        self.entered.notify_one();
        self.release.notified().await;
    }

    async fn entered(&self) {
        tokio::time::timeout(WAIT, self.entered.notified())
            .await
            .expect("the request must reach the server");
    }

    fn prompts(&self) -> usize {
        self.prompts.load(Ordering::SeqCst)
    }
}

struct Fixture {
    _root: tempfile::TempDir,
    origin: String,
    s: Arc<Service>,
    upstream: Arc<Upstream>,
    id: String,
    run: String,
    bearer: String,
}

impl Fixture {
    async fn new() -> Self {
        Self::with(json!({})).await
    }

    /// Signed in with a token the server no longer accepts, and can renew it.
    async fn signed_in(expires_at: i64) -> Self {
        let fixture = Self::with(json!({ "auth": "oauth", "clientId": "fixture-client" })).await;
        *fixture.upstream.accepted.lock().unwrap() = "unknown".into();
        let origin = fixture.origin.clone();
        fixture
            .change_credentials(move |secrets| {
                secrets.tokens = Some(json!({
                    "access_token": "outdated",
                    "refresh_token": "refresh",
                    "token_type": "Bearer",
                }));
                secrets.token_expires_at = Some(expires_at);
                secrets.discovery = Some(crate::mcps::record::OAuthDiscovery {
                    authorization_server_url: origin.clone(),
                    resource_metadata_url: String::new(),
                    resource_metadata: json!({ "resource": format!("{origin}/mcp") }),
                    authorization_server_metadata: json!({
                        "issuer": origin,
                        "token_endpoint": format!("{origin}/token"),
                    }),
                });
            })
            .await;
        fixture
    }

    async fn with(settings: Value) -> Self {
        let upstream = Arc::new(Upstream::default());
        let server = upstream.clone();
        let issuer = upstream.clone();
        let router = Router::new()
            .route(
                "/mcp",
                post(move |headers: HeaderMap, Json(request): Json<Value>| {
                    let server = server.clone();
                    async move { server.answer(headers, request).await }
                }),
            )
            .route("/token", post(move || async move { issuer.renew().await }));
        let (listener, address) = crate::common::bind().await;
        crate::common::serve(listener, router);

        let root = tempfile::tempdir().unwrap();
        crate::common::managed_codex_home(&root.path().join("home"));
        let s = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        let origin = format!("http://{address}");
        let mut input = json!({
            "name": "Listing fixture",
            "url": format!("{origin}/mcp"),
            "allowPrivateNetwork": true,
        });
        input
            .as_object_mut()
            .unwrap()
            .extend(settings.as_object().unwrap().clone());
        let connection = s.mcp_fixture(input, None).await.unwrap();
        let chat = s
            .chat_create(json!({ "agentId": MAIN_AGENT_ID }))
            .await
            .unwrap();
        let run = text(&chat, "id").to_owned();
        s.chat_send(
            &run,
            json!({ "id": crate::config::id(), "text": "Fixture only" }),
        )
        .await
        .unwrap();
        s.chat_tick(&std::collections::HashSet::new())
            .await
            .unwrap();
        s.store
            .change_run(&run, RunChanges::status(RunStatus::Running))
            .await
            .unwrap();
        let configuration = s
            .mcps
            .run_configuration(&s, &s.store.run(&run).await.unwrap())
            .await
            .unwrap();
        Self {
            id: text(&connection, "id").to_owned(),
            bearer: text(&configuration["env"], crate::mcps::RUN_TOKEN_ENV).to_owned(),
            _root: root,
            origin,
            s,
            upstream,
            run,
        }
    }

    async fn change_credentials(&self, change: impl FnOnce(&mut crate::mcps::record::McpSecrets)) {
        self.s
            .mcps
            .update_secrets(&self.s, &self.id, change)
            .await
            .unwrap();
    }

    /// Whether a caller holds or awaits the shared prompt request. A prepared
    /// request that is already held counts as one, so two mean an engine waits.
    fn waits_for_prompts(&self) -> bool {
        let listings = &self.s.mcps.gateway_catalogs.listings;
        let prepared = usize::from(self.upstream.hold_prompts.load(Ordering::SeqCst));
        listings.requests.callers(&self.id, "prompts/list") > prepared
    }

    async fn wait_for_prompt_request(&self) {
        tokio::time::timeout(WAIT, async {
            while !self.waits_for_prompts() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }

    fn stored(&self, change: impl FnOnce(&mut Entry)) {
        let mut state = self.s.mcps.gateway_catalogs.listings.state.lock().unwrap();
        change(
            state
                .entries
                .get_mut(&(self.id.clone(), "prompts/list"))
                .expect("the listing must be stored"),
        );
    }

    async fn request(&self, method: &str, params: Value) -> Result<Value> {
        tokio::time::timeout(
            WAIT,
            crate::mcp_server::proxy(&self.s, &self.id, &self.bearer, method, params),
        )
        .await
        .expect("the gateway must answer")
    }

    async fn first_prompt(&self) -> String {
        let listing = self.request("prompts/list", json!({})).await.unwrap();
        text(&listing["prompts"][0], "name").to_owned()
    }

    async fn call(&self) {
        self.request("tools/call", json!({ "name": "act", "arguments": {} }))
            .await
            .unwrap();
    }
}

#[test]
fn only_a_first_page_can_be_served_from_the_gateway() {
    for params in [
        Value::Null,
        json!({}),
        json!({ "_meta": { "progressToken": 1 }, "cursor": null }),
    ] {
        assert_eq!(first_page("prompts/list", &params), Some("prompts/list"));
    }
    assert_eq!(
        first_page("prompts/list", &json!({ "cursor": "page-2" })),
        None
    );
    assert_eq!(first_page("resources/read", &json!({})), None);
    assert_eq!(first_page("tools/list", &json!({})), None);
}

#[tokio::test]
async fn a_listing_is_reused_until_a_tool_call_or_a_connection_change() {
    let fixture = Fixture::new().await;
    assert_eq!(fixture.first_prompt().await, "read-1");
    assert_eq!(fixture.first_prompt().await, "read-1");
    assert_eq!(fixture.upstream.prompts(), 1);

    fixture.call().await;
    assert_eq!(fixture.first_prompt().await, "read-2");

    fixture.s.mcps.gateway_catalogs.invalidate(&fixture.id);
    assert_eq!(fixture.first_prompt().await, "read-3");
}

#[tokio::test]
async fn a_stored_listing_is_refused_once_the_grant_is_revoked() {
    let fixture = Fixture::new().await;
    fixture.first_prompt().await;
    fixture
        .s
        .mcps
        .revoke_run(&fixture.s, &fixture.run)
        .await
        .unwrap();
    assert!(fixture.request("prompts/list", json!({})).await.is_err());
    assert_eq!(fixture.upstream.prompts(), 1);
}

#[tokio::test]
async fn another_agents_call_neither_delays_a_listing_nor_leaves_it_stored() {
    let fixture = Fixture::new().await;
    fixture.upstream.hold_call.store(true, Ordering::SeqCst);
    let call = fixture.call();
    let listed_during_call = async {
        fixture.upstream.entered().await;
        let name = fixture.first_prompt().await;
        fixture.upstream.release.notify_one();
        name
    };
    let ((), name) = tokio::join!(call, listed_during_call);
    assert_eq!(name, "read-1");
    // The call may have changed the prompts after they were read.
    assert_eq!(fixture.first_prompt().await, "read-2");
}

#[tokio::test]
async fn a_listing_read_across_a_call_is_not_stored() {
    let fixture = Fixture::new().await;
    fixture.upstream.hold_prompts.store(true, Ordering::SeqCst);
    let called_during_listing = async {
        fixture.upstream.entered().await;
        fixture.call().await;
        fixture.upstream.hold_prompts.store(false, Ordering::SeqCst);
        fixture.upstream.release.notify_one();
    };
    let (name, ()) = tokio::join!(fixture.first_prompt(), called_during_listing);
    assert_eq!(name, "read-1");
    assert_eq!(fixture.first_prompt().await, "read-2");
}

#[tokio::test]
async fn partial_and_denied_listings_are_not_stored() {
    let fixture = Fixture::new().await;
    fixture.upstream.paginated.store(true, Ordering::SeqCst);
    let first = fixture.request("prompts/list", json!({})).await.unwrap();
    assert_eq!(first["nextCursor"], "page-2");
    assert_eq!(fixture.first_prompt().await, "read-2");

    fixture.upstream.paginated.store(false, Ordering::SeqCst);
    fixture.first_prompt().await;
    fixture
        .s
        .mcps
        .gateway_catalogs
        .listings
        .invalidate(&fixture.id);
    fixture.upstream.denied.store(true, Ordering::SeqCst);
    assert!(fixture.request("prompts/list", json!({})).await.is_err());
    assert!(fixture.request("prompts/list", json!({})).await.is_err());
    assert_eq!(fixture.upstream.prompts(), 5);
}

#[tokio::test]
async fn a_server_without_prompts_lists_none() {
    let fixture = Fixture::new().await;
    fixture
        .upstream
        .without_prompts
        .store(true, Ordering::SeqCst);
    for _ in 0..2 {
        let listing = fixture.request("prompts/list", json!({})).await.unwrap();
        assert_eq!(listing, json!({ "prompts": [] }));
    }
    assert_eq!(fixture.upstream.prompts(), 0);
}

#[tokio::test]
async fn an_engine_joins_the_listings_its_launch_already_requested() {
    let fixture = Fixture::new().await;
    fixture.upstream.hold_prompts.store(true, Ordering::SeqCst);
    prepare(&fixture.s, &fixture.bearer, true);
    fixture.upstream.entered().await;
    fixture.upstream.hold_prompts.store(false, Ordering::SeqCst);
    let release = async { fixture.upstream.release.notify_one() };
    let (name, ()) = tokio::join!(fixture.first_prompt(), release);
    assert_eq!(name, "read-1");
    fixture.request("resources/list", json!({})).await.unwrap();
    fixture.request("tools/list", json!({})).await.unwrap();
    assert_eq!(fixture.upstream.prompts(), 1);
    assert_eq!(fixture.upstream.resources.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.upstream.tools.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_launch_that_waits_only_for_tools_prepares_nothing_else() {
    let fixture = Fixture::new().await;
    prepare(&fixture.s, &fixture.bearer, false);
    tokio::time::timeout(WAIT, async {
        while fixture.upstream.tools.load(Ordering::SeqCst) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    fixture.request("tools/list", json!({})).await.unwrap();
    assert_eq!(fixture.upstream.prompts(), 0);
    assert_eq!(fixture.upstream.resources.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn a_stored_listing_expires_with_its_age_credential_or_revision() {
    let fixture = Fixture::new().await;
    assert_eq!(fixture.first_prompt().await, "read-1");
    fixture.stored(|entry| entry.listed_at -= SERVED_FOR);
    assert_eq!(fixture.first_prompt().await, "read-2");
    fixture.stored(|entry| entry.credential_expires_at = Some(crate::config::now() - 1));
    assert_eq!(fixture.first_prompt().await, "read-3");
    fixture.stored(|entry| entry.identity.revision += 1);
    assert_eq!(fixture.first_prompt().await, "read-4");
    fixture
        .change_credentials(|secrets| secrets.token = Some("replaced".into()))
        .await;
    assert_eq!(fixture.first_prompt().await, "read-5");
    assert_eq!(fixture.first_prompt().await, "read-5");
}

#[tokio::test]
async fn a_listing_renews_an_outdated_sign_in_once_and_is_stored() {
    let now = crate::config::now();
    // One token is known to have expired; the other is refused by the server.
    for expires_at in [now - 1, now + 3_600_000] {
        let fixture = Fixture::signed_in(expires_at).await;
        assert_eq!(fixture.first_prompt().await, "read-1");
        assert_eq!(fixture.first_prompt().await, "read-1");
        assert_eq!(fixture.upstream.renewals.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn cancelled_discovery_finishes_the_rotation_before_the_next_caller() {
    let fixture = Fixture::signed_in(crate::config::now() - 1).await;
    fixture.upstream.hold_renewal.store(true, Ordering::SeqCst);
    {
        let discovery = fixture.request("tools/list", json!({}));
        tokio::select! {
            () = fixture.upstream.entered() => {}
            _ = discovery => panic!("the provider has not replied yet"),
        }
    }

    // The provider already consumed the original refresh token.
    fixture
        .upstream
        .refuses_renewal
        .store(true, Ordering::SeqCst);
    fixture.upstream.release.notify_one();
    assert_eq!(fixture.first_prompt().await, "read-1");
    let saved = fixture
        .s
        .mcps
        .server_secrets(&fixture.s, &fixture.id)
        .await
        .unwrap();
    assert!(saved.refresh_token() == "rotated");
    assert_eq!(fixture.upstream.renewals.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn temporary_renewal_failure_clears_after_live_tool_discovery() {
    let fixture = Fixture::signed_in(crate::config::now() - 1).await;
    let read = async || {
        fixture
            .s
            .mcps
            .server(&fixture.s, &fixture.id)
            .await
            .unwrap()
    };
    for status in [429, 503] {
        fixture
            .upstream
            .temporary_status
            .store(status, Ordering::SeqCst);
        assert!(fixture.request("tools/list", json!({})).await.is_err());
        let failed = read().await;
        assert_eq!(failed.state, ConnectionState::Error);
        assert_eq!(failed.error, crate::mcp_oauth::PROVIDER_UNAVAILABLE);
    }

    fixture.upstream.temporary_status.store(0, Ordering::SeqCst);
    fixture.request("tools/list", json!({})).await.unwrap();
    let recovered = read().await;
    assert_eq!(recovered.state, ConnectionState::Connected);
    assert!(recovered.error.is_empty());
    assert_eq!(recovered.tools[0]["name"], "act");
    assert_eq!(fixture.upstream.renewals.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_late_failure_does_not_replace_what_a_newer_check_recorded() {
    let fixture = Fixture::new().await;
    let read = async || {
        let server = fixture.s.mcps.server(&fixture.s, &fixture.id).await;
        let credentials = fixture
            .s
            .mcps
            .server_credentials(&fixture.s, &fixture.id)
            .await;
        (server.unwrap(), credentials.unwrap().1)
    };
    let fail = async |(server, credentials): (McpServer, Option<blake3::Hash>)| {
        fixture
            .s
            .mcps
            .record_unlocked_failure(
                &fixture.s,
                server,
                credentials,
                &Error::unauthorized("Sign in to connect this server."),
                Authorization::new(&fixture.s, |_| Ok(())),
            )
            .await
            .unwrap();
    };

    let outdated = read().await;
    fixture.s.mcps.test(&fixture.s, &fixture.id).await.unwrap();
    let tested = read().await;
    fail(outdated).await;
    assert_eq!(read().await.0, tested.0);

    fixture
        .change_credentials(|secrets| secrets.token = Some("replaced".into()))
        .await;
    fail(tested.clone()).await;
    assert_eq!(read().await.0, tested.0);

    fail(read().await).await;
    let failed = read().await.0;
    assert_eq!(failed.state, ConnectionState::NeedsAuth);
    assert_eq!(failed.tools, tested.0.tools);
}

#[tokio::test]
async fn an_engine_shares_a_prepared_request_that_cannot_be_stored() {
    for denied in [false, true] {
        let fixture = Fixture::new().await;
        fixture.upstream.hold_prompts.store(true, Ordering::SeqCst);
        fixture.upstream.denied.store(denied, Ordering::SeqCst);
        fixture.upstream.paginated.store(!denied, Ordering::SeqCst);
        prepare(&fixture.s, &fixture.bearer, true);
        fixture.upstream.entered().await;
        let request = fixture.request("prompts/list", json!({}));
        let release = async {
            // The engine's request must be waiting before the held one answers.
            fixture.wait_for_prompt_request().await;
            fixture.upstream.release.notify_one();
        };
        let (listing, ()) = tokio::join!(request, release);
        assert_eq!(listing.is_err(), denied);
        assert_eq!(fixture.upstream.prompts(), 1);
    }
}

#[tokio::test]
async fn a_renewal_that_fails_keeps_the_tools_found_while_it_waited() {
    let fixture = Fixture::signed_in(crate::config::now() - 1).await;
    fixture
        .upstream
        .refuses_renewal
        .store(true, Ordering::SeqCst);
    let guard = fixture.s.mcps.lock(&fixture.id).await;
    let request = fixture.request("prompts/list", json!({}));
    let discovered = async {
        fixture.wait_for_prompt_request().await;
        // Let the request reach the connection's lock.
        tokio::time::sleep(Duration::from_millis(100)).await;
        let server = fixture
            .s
            .mcps
            .server(&fixture.s, &fixture.id)
            .await
            .unwrap();
        fixture
            .s
            .mcps
            .record_discovery(&fixture.s, server, &Ok(vec![json!({ "name": "found" })]))
            .await
            .unwrap();
        drop(guard);
    };
    let (listing, ()) = tokio::join!(request, discovered);
    assert!(listing.is_err());
    let server = fixture
        .s
        .mcps
        .server(&fixture.s, &fixture.id)
        .await
        .unwrap();
    assert_eq!(server.state, ConnectionState::NeedsAuth);
    assert_eq!(server.error, crate::mcp_oauth::REFRESH_REJECTED);
    assert_eq!(server.tools[0]["name"], "found");

    fixture
        .upstream
        .refuses_renewal
        .store(false, Ordering::SeqCst);
    assert!(fixture.request("tools/list", json!({})).await.is_err());
    assert_eq!(fixture.upstream.renewals.load(Ordering::SeqCst), 0);

    let tested = fixture.s.mcps.test(&fixture.s, &fixture.id).await.unwrap();
    assert_eq!(tested.server.state, ConnectionState::Connected);
    assert_eq!(fixture.upstream.renewals.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.first_prompt().await, "read-1");
}

#[tokio::test]
async fn tools_discovered_for_a_waiting_engine_reach_it_during_another_agents_call() {
    let fixture = Fixture::new().await;
    fixture.upstream.hold_tools.store(true, Ordering::SeqCst);
    fixture.upstream.hold_call.store(true, Ordering::SeqCst);
    prepare(&fixture.s, &fixture.bearer, false);
    fixture.upstream.entered().await;

    let discoveries = &fixture.s.mcps.gateway_catalogs.discoveries;
    // The call is polled first, so it queues for the connection behind discovery
    // and starts as soon as the tools are known.
    let mut call = std::pin::pin!(fixture.call());
    let listing = async {
        let mut listing = std::pin::pin!(fixture.request("tools/list", json!({})));
        let waiting = async {
            while discoveries.callers(&fixture.id, "tools/list") < 2 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        };
        tokio::select! {
            _ = &mut listing => panic!("the discovery is still held"),
            () = waiting => {}
        }
        fixture.upstream.release.notify_one();
        // Only poll the listing once the call has reached the server.
        fixture.upstream.entered().await;
        listing.await.unwrap()
    };
    let listing = tokio::select! {
        () = &mut call => panic!("the call is still held"),
        listing = listing => listing,
    };
    assert_eq!(listing["tools"][0]["name"], "act");
    assert_eq!(fixture.upstream.tools.load(Ordering::SeqCst), 1);
    fixture.upstream.release.notify_one();
    call.await;
}
