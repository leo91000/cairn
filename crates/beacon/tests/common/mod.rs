#![allow(dead_code)]

mod accounts;
mod direct;
mod jwks;
mod mcp;
mod relay;

pub use accounts::assert_old_proof_refused;
pub use jwks::{jwks_server, signing_key_and_jwks};
pub use mcp::{WorkerGate, code_worker, code_worker_for_target, invalidate_mcp_grant};
pub use relay::{held_route, panicking_handler};

use async_trait::async_trait;
use cairn_beacon::EmailSender;
use reqwest::Client;
use serde_json::{Value, json};
use sqlx_core::query::query;
use sqlx_postgres::{PgConnectOptions, PgPool, PgPoolOptions};
use std::{
    str::FromStr,
    sync::{Arc, Mutex},
};
use tokio::task::JoinHandle;
use uuid::Uuid;

/// Only transport and decoding failures are unexpected for every request.
/// HTTP errors are ordinary responses, including in the JSON helpers.
pub trait TestRequest: Sized {
    async fn response(self) -> reqwest::Response;

    #[track_caller]
    fn expect_status(
        self,
        expected: reqwest::StatusCode,
    ) -> impl Future<Output = reqwest::Response> {
        let caller = std::panic::Location::caller();
        async move {
            let response = self.response().await;
            assert_eq!(response.status(), expected, "request at {caller}");
            response
        }
    }

    async fn response_status(self) -> reqwest::StatusCode {
        self.response().await.status()
    }

    async fn response_json(self) -> Value {
        self.response().await.json().await.unwrap()
    }
}

impl TestRequest for reqwest::RequestBuilder {
    async fn response(self) -> reqwest::Response {
        self.send().await.unwrap()
    }
}

#[derive(Default)]
pub struct Mailbox(
    pub Mutex<Vec<(String, String)>>,
    pub Mutex<Vec<(String, String, String)>>,
);

#[async_trait]
impl EmailSender for Mailbox {
    async fn send_code(&self, email: &str, code: &str) -> Result<(), String> {
        self.0.lock().unwrap().push((email.into(), code.into()));
        Ok(())
    }

    async fn send_invitation(
        &self,
        email: &str,
        installation: &str,
        url: &str,
    ) -> Result<(), String> {
        self.1
            .lock()
            .unwrap()
            .push((email.into(), installation.into(), url.into()));
        Ok(())
    }
}

pub struct Fixture {
    pub url: String,
    pub browser_origin: String,
    pub client: Client,
    pub mail: Arc<Mailbox>,
    pub pool: PgPool,
    pub push_pool: PgPool,
    pub admin: PgPool,
    pub schema: String,
    pub server: JoinHandle<()>,
    pub relay: cairn_beacon::Relay,
}

impl Fixture {
    pub async fn new() -> Self {
        Self::with_oauth(cairn_beacon::OAuthProviders::default()).await
    }

    pub async fn with_oauth(oauth: cairn_beacon::OAuthProviders) -> Self {
        Self::with_pool_size(oauth, 5).await
    }

    pub async fn with_pool_size(oauth: cairn_beacon::OAuthProviders, connections: u32) -> Self {
        Self::with_network(oauth, connections, cairn_beacon::TrustedProxies::default()).await
    }

    pub async fn with_push(push: Arc<dyn cairn_beacon::PushSender>) -> Self {
        Self::with_options(cairn_beacon::OAuthProviders::default(), 5, Some(push)).await
    }

    async fn with_options(
        oauth: cairn_beacon::OAuthProviders,
        connections: u32,
        push: Option<Arc<dyn cairn_beacon::PushSender>>,
    ) -> Self {
        Self::with_server(
            oauth,
            connections,
            cairn_beacon::TrustedProxies::default(),
            push,
            None,
            false,
            cairn_beacon::Relay::default(),
        )
        .await
    }

    pub async fn with_network(
        oauth: cairn_beacon::OAuthProviders,
        connections: u32,
        proxies: cairn_beacon::TrustedProxies,
    ) -> Self {
        Self::with_server(
            oauth,
            connections,
            proxies,
            None,
            None,
            false,
            cairn_beacon::Relay::default(),
        )
        .await
    }

    pub async fn with_small_socket_buffer() -> Self {
        Self::with_server(
            cairn_beacon::OAuthProviders::default(),
            5,
            cairn_beacon::TrustedProxies::default(),
            None,
            Some(1024),
            false,
            cairn_beacon::Relay::default(),
        )
        .await
    }

    pub async fn with_subdomains() -> Self {
        Self::with_server(
            cairn_beacon::OAuthProviders::default(),
            5,
            cairn_beacon::TrustedProxies::default(),
            None,
            None,
            true,
            cairn_beacon::Relay::default(),
        )
        .await
    }

    pub async fn with_live(origin: &str, secret: String) -> Self {
        let relay = cairn_beacon::Relay::default()
            .with_live(
                &reqwest::Url::parse("https://beacon.example").unwrap(),
                "live.example",
                origin,
                secret,
            )
            .unwrap();
        Self::with_server(
            cairn_beacon::OAuthProviders::default(),
            5,
            cairn_beacon::TrustedProxies::default(),
            None,
            None,
            false,
            relay,
        )
        .await
    }

    pub async fn with_webhooks(oauth: cairn_beacon::OAuthProviders) -> Self {
        Self::with_server(
            oauth,
            5,
            cairn_beacon::TrustedProxies::default(),
            None,
            None,
            false,
            cairn_beacon::Relay::default().with_webhook_key([37; 32]),
        )
        .await
    }

    // Preserve localhost origins and cookies while targeting the fixture's IPv4 listener.
    // Another process can own the same port on IPv6 loopback.
    pub fn client_builder() -> reqwest::ClientBuilder {
        Client::builder().resolve("localhost", (std::net::Ipv4Addr::LOCALHOST, 0).into())
    }

    async fn with_server(
        oauth: cairn_beacon::OAuthProviders,
        connections: u32,
        proxies: cairn_beacon::TrustedProxies,
        push: Option<Arc<dyn cairn_beacon::PushSender>>,
        send_buffer: Option<u32>,
        subdomains: bool,
        relay: cairn_beacon::Relay,
    ) -> Self {
        let database = std::env::var("CAIRN_BEACON_TEST_DATABASE_URL")
            .expect("Set CAIRN_BEACON_TEST_DATABASE_URL to a disposable Postgres database");
        let admin = PgPool::connect(&database).await.unwrap();
        let schema = format!("account_{}", Uuid::new_v4().simple());
        query(&format!("CREATE SCHEMA {schema}"))
            .execute(&admin)
            .await
            .unwrap();
        let options = PgConnectOptions::from_str(&database)
            .unwrap()
            .options([("search_path", schema.as_str())]);
        let mut pool_options = PgPoolOptions::new().max_connections(connections);
        if connections == 1 {
            pool_options = pool_options.acquire_timeout(std::time::Duration::from_secs(2));
        }

        let pool = pool_options.connect_with(options).await.unwrap();
        let listener = if let Some(size) = send_buffer {
            let socket = tokio::net::TcpSocket::new_v4().unwrap();
            socket.set_send_buffer_size(size).unwrap();
            socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
            socket.listen(1024).unwrap()
        } else {
            tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap()
        };
        let address = listener.local_addr().unwrap();
        let url = format!("http://localhost:{}", address.port());
        let browser_origin = if subdomains {
            url.replace("localhost", "cairn.localhost")
        } else {
            url.clone()
        };
        let mail = Arc::new(Mailbox::default());
        let (app, push_pool) = cairn_beacon::router(cairn_beacon::BeaconConfig {
            oauth,
            relay: relay.clone(),
            trusted_proxies: proxies,
            push,
            ..cairn_beacon::BeaconConfig::new(
                pool.clone(),
                mail.clone(),
                cairn_beacon::InstallationHosts::new(&browser_origin, subdomains).unwrap(),
            )
        })
        .await
        .unwrap();
        let app = cairn_beacon::observe_performance_uploads(app);
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            .unwrap();
        });
        Self {
            url,
            browser_origin,
            client: Self::client_builder().build().unwrap(),
            mail,
            pool,
            push_pool,
            admin,
            schema,
            server,
            relay,
        }
    }

    pub async fn post(&self, route: &str, body: Value) -> reqwest::Response {
        self.client
            .post(format!("{}{route}", self.url))
            .header("origin", &self.browser_origin)
            .header(
                "host",
                reqwest::Url::parse(&self.browser_origin)
                    .unwrap()
                    .authority(),
            )
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    // Requests to the fixture's own origin, without a browser host override.
    pub fn session_request(
        &self,
        cookie: &str,
        session: &Value,
        method: reqwest::Method,
        route: &str,
    ) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("{}{route}", self.url))
            .header("origin", &self.url)
            .header("cookie", cookie)
            .header("x-csrf-token", session["csrf"].as_str().unwrap())
    }

    pub fn authenticated(
        &self,
        cookie: &str,
        session: &Value,
        method: reqwest::Method,
        route: &str,
    ) -> reqwest::RequestBuilder {
        self.client
            .request(method, format!("{}{route}", self.url))
            .header("origin", &self.browser_origin)
            .header(
                "host",
                reqwest::Url::parse(&self.browser_origin)
                    .unwrap()
                    .authority(),
            )
            .header("cookie", cookie)
            .header("x-csrf-token", session["csrf"].as_str().unwrap())
    }

    pub async fn claim_installation(&self, cookie: &str, session: &Value, name: &str) -> String {
        let code: Value = self
            .authenticated(
                cookie,
                session,
                reqwest::Method::POST,
                "/api/installations/claim-code",
            )
            .json(&json!({}))
            .response_json()
            .await;
        let identity: Value = self
            .post(
                "/api/relay/claim",
                json!({
                    "code": code["code"],
                    "name": name,
                    "protocol": cairn_protocol::PROTOCOL_VERSION,
                }),
            )
            .await
            .json()
            .await
            .unwrap();
        identity["installationId"].as_str().unwrap().to_owned()
    }

    pub async fn wait_for_blocked_request(&self, barrier_pid: i32) {
        // This is an infrastructure watchdog, not an account-lock latency assertion.
        // Allow scheduling stalls while still requiring an observed PostgreSQL waiter.
        self.wait_for_blocked_request_with_timeout(barrier_pid, std::time::Duration::from_secs(35))
            .await;
    }

    pub async fn wait_for_blocked_request_with_timeout(
        &self,
        barrier_pid: i32,
        timeout: std::time::Duration,
    ) {
        tokio::time::timeout(timeout, async {
            loop {
                let (waiting,): (bool,) = sqlx_core::query_as::query_as(
                    "SELECT EXISTS (SELECT 1 FROM pg_stat_activity WHERE $1 = ANY(pg_blocking_pids(pid)))",
                )
                .bind(barrier_pid)
                .fetch_one(&self.pool)
                .await
                .unwrap();

                if waiting {
                    break;
                }

                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the HTTP request must reach the held database lock");
    }

    pub async fn close(self) {
        self.server.abort();

        // Relay jobs can still hold installation locks in the separate push pool.
        tokio::join!(self.pool.close(), self.push_pool.close());

        // Postgres can still be finishing a statement of the aborted server. If it
        // cancels the drop to break a deadlock, only the drop has to run again.
        for attempt in 1.. {
            let dropped = query(&format!("DROP SCHEMA {} CASCADE", self.schema))
                .execute(&self.admin)
                .await;
            let deadlock = matches!(&dropped, Err(sqlx_core::Error::Database(error))
                if error.code().as_deref() == Some("40P01"));
            if !deadlock || attempt == 5 {
                dropped.unwrap();
                break;
            }
        }
        self.admin.close().await;
    }
}

pub async fn login(app: &Fixture, email: &str) -> (String, Value) {
    let challenge: Value = app
        .post("/api/account/email-code", json!({ "email": email }))
        .await
        .json()
        .await
        .unwrap();
    let code = app.mail.0.lock().unwrap().last().unwrap().1.clone();
    let response = app
        .post(
            "/api/account/verify",
            json!({ "challenge": challenge["challenge"], "code": code }),
        )
        .await;
    let cookie = response
        .headers()
        .get_all("set-cookie")
        .iter()
        .next_back()
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    (cookie, response.json().await.unwrap())
}

/// A real installation router behind its outbound connector and beacon HTTP API.
/// Extra HTTP handlers let tests supply slow or broken responses at the transport seam.
pub struct RelayedInstallation {
    pub router: axum::Router,
    pub app: Fixture,
    pub installation: Arc<cairn_installation::service::Service>,
    pub cookie: String,
    pub session: Value,
    pub base: String,
    pub beacon_origin: String,
    pub stop: tokio_util::sync::CancellationToken,
    pub connector: JoinHandle<cairn_installation::error::Result<()>>,
    pub direct: cairn_installation::direct::DirectConnections,
    pub root: tempfile::TempDir,
}

fn persisted_identity_path(relay: &RelayedInstallation) -> std::path::PathBuf {
    relay
        .installation
        .config
        .data_dir
        .join("installation-relay/identity.json")
}

pub fn persisted_identity(relay: &RelayedInstallation) -> Value {
    serde_json::from_slice(&std::fs::read(persisted_identity_path(relay)).unwrap()).unwrap()
}

pub async fn read_persisted_identity(relay: &RelayedInstallation) -> Value {
    serde_json::from_slice(
        &tokio::fs::read(persisted_identity_path(relay))
            .await
            .unwrap(),
    )
    .unwrap()
}

impl RelayedInstallation {
    pub async fn with_oauth(oauth: cairn_beacon::OAuthProviders) -> Self {
        Self::with_app(
            axum::Router::new(),
            String::new(),
            Fixture::with_oauth(oauth).await,
        )
        .await
    }

    pub async fn new(extra_routes: axum::Router) -> Self {
        Self::with_runner_url(extra_routes, String::new()).await
    }

    pub async fn with_small_socket_buffer(extra_routes: axum::Router) -> Self {
        Self::with_app(
            extra_routes,
            String::new(),
            Fixture::with_small_socket_buffer().await,
        )
        .await
    }

    pub async fn with_runner_url(extra_routes: axum::Router, runner_url: String) -> Self {
        Self::with_app(extra_routes, runner_url, Fixture::new().await).await
    }

    pub async fn with_push(push: Arc<dyn cairn_beacon::PushSender>) -> Self {
        Self::with_app(
            axum::Router::new(),
            String::new(),
            Fixture::with_push(push).await,
        )
        .await
    }

    pub async fn with_push_and_pool_size(
        push: Arc<dyn cairn_beacon::PushSender>,
        connections: u32,
    ) -> Self {
        let app = Fixture::with_options(
            cairn_beacon::OAuthProviders::default(),
            connections,
            Some(push),
        )
        .await;
        Self::with_app(axum::Router::new(), String::new(), app).await
    }

    pub async fn with_pool_size(extra_routes: axum::Router, connections: u32) -> Self {
        let app =
            Fixture::with_pool_size(cairn_beacon::OAuthProviders::default(), connections).await;
        Self::with_app(extra_routes, String::new(), app).await
    }

    pub async fn with_app(extra_routes: axum::Router, runner_url: String, app: Fixture) -> Self {
        use cairn_installation::{config::Config, service::Service};
        use serde_json::json;
        use std::time::Duration;
        use tokio_util::sync::CancellationToken;

        let (cookie, session) = login(&app, "relay-owner@example.test").await;
        let claim: Value = app
            .session_request(
                &cookie,
                &session,
                reqwest::Method::POST,
                "/api/installations/claim-code",
            )
            .json(&json!({}))
            .response_json()
            .await;
        let root = tempfile::tempdir().unwrap();
        let codex_bin =
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/codex.mjs");
        let config: Config = serde_json::from_value(json!({
            "dataDir": root.path().join("data"),
            "home": root.path().join("home"),
            "workspaceRoots": [root.path()],
            "publicUrl": "http://localhost:4310",
            "host": "127.0.0.1",
            "port": 0,
            "codexBin": codex_bin,
            "claudeBin": "claude",
            "ghBin": "gh",
            "concurrency": 1,
            "logger": false,
            "workerEnabled": false,
            "runnerUrl": runner_url,
        }))
        .unwrap();
        std::fs::create_dir_all(root.path().join("home/.codex")).unwrap();
        std::fs::write(root.path().join("home/.codex/cairn-managed-auth"), "1").unwrap();
        let installation = Service::new(config).await.unwrap();
        let router = cairn_installation::http::router(installation.clone())
            .await
            .unwrap()
            .merge(extra_routes);
        let identity_dir = installation.config.data_dir.join("installation-relay");
        // Machine clients do not share the HTTP fixture client's DNS override.
        // The claimed origin is also retained by the real relay connector.
        let beacon_origin = app.url.replace("localhost", "127.0.0.1");
        cairn_installation::relay::claim(
            &beacon_origin,
            &identity_dir,
            claim["code"].as_str().unwrap(),
            "Real installation",
        )
        .await
        .unwrap();
        let session: Value = app
            .client
            .get(format!("{}/api/account/session", app.url))
            .header("cookie", &cookie)
            .response_json()
            .await;
        let id = session["installations"][0]["id"].as_str().unwrap();
        let stop = CancellationToken::new();
        let direct = cairn_installation::direct::DirectConnections::default();
        let connector = tokio::spawn(cairn_installation::relay::connect_with_direct(
            identity_dir,
            router.clone(),
            installation.clone(),
            stop.clone(),
            direct.clone(),
        ));
        let base = format!("{}/api/installations/{id}/api", app.url);
        let fixture = Self {
            router,
            app,
            installation,
            cookie,
            session,
            base,
            beacon_origin,
            stop,
            connector,
            direct,
            root,
        };
        // This bounds fixture startup on the shared HTTP/Postgres host, not an
        // authorization or revocation deadline. Keep enough infrastructure slack
        // for a scheduling stall while still requiring a real successful request.
        tokio::time::timeout(Duration::from_secs(35), async {
            loop {
                let response = fixture.get("/chats").send().await.unwrap();
                if response.status() == reqwest::StatusCode::OK {
                    assert_eq!(response.json::<Value>().await.unwrap(), json!([]));
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("installation must become accessible through the relay");
        fixture
    }

    pub async fn fresh_owner_session(&self) -> (String, Value) {
        query("UPDATE account_rate_limits SET resets_at = now() - interval '1 second' WHERE key LIKE 'email:%'")
            .execute(&self.app.pool)
            .await
            .unwrap();
        login(&self.app, "relay-owner@example.test").await
    }

    pub fn owner_session_request(
        &self,
        method: reqwest::Method,
        route: &str,
    ) -> reqwest::RequestBuilder {
        self.app
            .session_request(&self.cookie, &self.session, method, route)
    }

    pub fn owner_request(&self, method: reqwest::Method, route: &str) -> reqwest::RequestBuilder {
        self.app
            .authenticated(&self.cookie, &self.session, method, route)
    }

    pub fn get(&self, route: &str) -> reqwest::RequestBuilder {
        self.app
            .client
            .get(format!("{}{route}", self.base))
            .header("cookie", &self.cookie)
    }

    pub async fn close(self) {
        self.stop.cancel();
        self.connector.await.unwrap().unwrap();
        self.installation.shutdown.cancel();
        self.installation.avatars.close().await;
        self.app.close().await;
    }
}

/// Creates a conversation, sends `prompt`, admits its run via `chat_tick`, and
/// returns `(chat_detail, run)`.
pub async fn chat_run_fixture(
    installation: &cairn_installation::service::Service,
    prompt: &str,
) -> (Value, Value) {
    let chat = installation
        .chat_create(json!({ "agentId": cairn_installation::config::MAIN_AGENT_ID }))
        .await
        .unwrap();
    let chat_id = chat["id"].as_str().unwrap().to_owned();
    installation
        .chat_send(
            &chat_id,
            json!({ "id": uuid::Uuid::new_v4(), "text": prompt }),
        )
        .await
        .unwrap();
    installation
        .chat_tick(&std::collections::HashSet::new())
        .await
        .unwrap();
    let detail = installation.chat_detail(&chat_id).await.unwrap();
    let run = installation.store.run(&chat_id).await.unwrap();
    (detail, run)
}

/// A private conversation deliverable stored directly in the installation, with no preview.
pub async fn seeded_artifact(
    relay: &RelayedInstallation,
    bytes: &[u8],
    media_type: &str,
) -> (String, String) {
    let (_, run, artifact) = seeded_conversation_artifact(relay, bytes, media_type).await;
    (run, artifact)
}

pub async fn seeded_conversation_artifact(
    relay: &RelayedInstallation,
    bytes: &[u8],
    media_type: &str,
) -> (Value, String, String) {
    let installation = &relay.installation;
    let (conversation, run) = chat_run_fixture(installation, "Make a report").await;
    let chat = run["chatId"].as_str().unwrap().to_owned();
    let artifact = uuid::Uuid::new_v4().to_string();
    let directory = installation.config.data_dir.join("artifacts");
    tokio::fs::create_dir_all(&directory).await.unwrap();
    tokio::fs::write(directory.join(&artifact), bytes)
        .await
        .unwrap();
    let record: cairn_contracts::Deliverable = serde_json::from_value(json!({
        "id": artifact, "chatId": chat, "messageId": null,
        "key": "report", "version": 1, "group": "", "kind": "file", "size": bytes.len(), "createdAt": 1,
        "name": "report.html", "title": "Report", "mediaType": media_type,
        "visibility": "private", "previewStatus": "none",
        "url": format!("/api/chats/{chat}/artifacts/{artifact}"),
    })).unwrap();
    installation
        .store
        .transaction(move |db| db.insert_artifact(&record))
        .await
        .unwrap();
    (conversation, chat, artifact)
}

/// Three independent accounts can fill all 24 installation stream slots while
/// respecting the eight-stream allowance per account. Reuse across cancellation
/// cycles so the tests still exercise the full tunnel capacity, not only one quota.
pub async fn stream_accounts(relay: &RelayedInstallation) -> Vec<String> {
    stream_accounts_with_members(relay, 2).await
}

pub async fn stream_accounts_with_members(
    relay: &RelayedInstallation,
    members: usize,
) -> Vec<String> {
    let id = relay.session["installations"][0]["id"].as_str().unwrap();
    let mut cookies = vec![relay.cookie.clone()];
    for number in 0..members {
        let email = format!("stream-member-{number}@example.test");
        let (cookie, session) = login(&relay.app, &email).await;
        let response = relay
            .app
            .authenticated(
                &relay.cookie,
                &relay.session,
                reqwest::Method::POST,
                &format!("/api/installations/{id}/sharing/invitations"),
            )
            .json(&json!({ "email": email }))
            .send()
            .await
            .unwrap();
        assert_eq!(response.status(), reqwest::StatusCode::CREATED);
        let invitation: Value = response.json().await.unwrap();
        let accepted = relay
            .app
            .authenticated(
                &cookie,
                &session,
                reqwest::Method::POST,
                &format!(
                    "/api/account/invitations/{}/accept",
                    invitation["id"].as_str().unwrap()
                ),
            )
            .send()
            .await
            .unwrap();
        assert_eq!(accepted.status(), reqwest::StatusCode::NO_CONTENT);
        cookies.push(cookie);
    }
    cookies
}
