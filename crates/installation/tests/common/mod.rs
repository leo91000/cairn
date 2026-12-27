//! Helpers shared by the integration test crates.
//!
//! Every test crate compiles this module on its own and uses only part of it.
#![allow(dead_code)]

use self::run_fixture::DbRunFixture;

pub mod github;
pub mod mcp_oauth_fixture;
pub mod policy_read_fault;

use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    http::{Request, request::Builder},
    response::Response,
};
use cairn_installation::{config::Config, service::Service, store::Store};
use serde_json::Value;
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::{net::TcpListener, sync::Notify, task::JoinHandle};
use tower::ServiceExt;

/// An operation travels through the compact MCP execute interface; native tools
/// remain directly callable for discovery and code-composition tests.
pub fn mcp_arguments(name: &str, args: &Value) -> Value {
    if matches!(name, "search" | "execute") {
        serde_json::json!({ "name": name, "arguments": args })
    } else {
        let operation = serde_json::to_string(name).unwrap();
        serde_json::json!({
            "name": "execute",
            "arguments": { "code": format!("return await cairn.call({operation}, input);"), "input": args },
        })
    }
}

/// Return the full JSON-RPC response so callers can also check tool errors.
pub async fn mcp_tool(
    app: &Router,
    endpoint: &str,
    bearer: &str,
    name: &str,
    input: Value,
) -> Value {
    let request = request("POST", endpoint)
        .header("authorization", format!("Bearer {bearer}"))
        .header("content-type", "application/json")
        .body(Body::from(
            serde_json::json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": mcp_arguments(name, &input),
            })
            .to_string(),
        ))
        .unwrap();
    let response = send(app, request).await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    read_json(response).await
}

/// A running execution of an agent granted installation access.
pub async fn installation_token(s: &Arc<Service>) -> String {
    std::fs::create_dir_all(&s.config.home).unwrap();
    let manager = s
        .agent_fixture(
            serde_json::json!({ "name": "Manager", "access": { "installation": true } }),
            None,
        )
        .await
        .unwrap();
    let (_chat, run) = s
        .chat_run_fixture(manager["id"].as_str().unwrap(), None, "Manage")
        .await
        .unwrap();
    let chat_id = run["chatId"].as_str().unwrap();
    s.store
        .change_run(
            chat_id,
            cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Running),
        )
        .await
        .unwrap();
    let run = s.store.run(chat_id).await.unwrap();
    let config = s.mcps.run_configuration(s, &run).await.unwrap();
    config["env"]["CAIRN_MCP_RUN_TOKEN"]
        .as_str()
        .unwrap()
        .to_owned()
}

/// Process CPU time across all threads, in milliseconds.
pub fn process_cpu_ms() -> f64 {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: time is a valid, writable timespec.
    assert_eq!(
        unsafe { libc::clock_gettime(libc::CLOCK_PROCESS_CPUTIME_ID, &mut time) },
        0
    );
    time.tv_sec as f64 * 1000.0 + time.tv_nsec as f64 / 1_000_000.0
}

/// The host every in-process request is addressed to.
pub const HOST: &str = "localhost:4310";
/// Largest response body the helpers read.
const BODY_LIMIT: usize = 1_000_000;

/// A configuration rooted in `root`, without worker or runner, with one run slot.
pub fn config(root: &Path) -> Config {
    Config {
        data_dir: root.join("data"),
        home: root.join("home"),
        workspace_roots: vec![root.to_owned()],
        public_url: format!("http://{HOST}"),
        host: "127.0.0.1".into(),
        port: 0,
        codex_bin: "codex".into(),
        claude_bin: "claude".into(),
        opencode_bin: "opencode".into(),
        opencode_go_usage_url: cairn_installation::accounts::opencode::USAGE_URL.into(),
        antigravity_bin: "agy".into(),
        concurrency: 1,
        logger: false,
        worker_enabled: false,
        runner_url: String::new(),
    }
}

pub fn mode(path: &Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;

    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// The repository checkout, which holds the Node tooling and `tests/`.
pub fn repository() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
}

/// Runs `git` in `directory` with a fixture identity and returns its trimmed output.
pub fn git(directory: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.test")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}

/// Path of a file under the repository's `tests/fixtures`.
pub fn fixture_path(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures")
        .join(name)
}

/// [`fixture_path`] as the string form expected by [`Config`] binaries.
pub fn fixture(name: &str) -> String {
    fixture_path(name).to_string_lossy().into_owned()
}

/// Marks the default Codex home as managed, so runs never read host credentials.
pub fn managed_codex_home(home: &Path) {
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    std::fs::write(home.join(".codex/cairn-managed-auth"), "1").unwrap();
}

/// Binds a loopback listener on a free port.
pub async fn bind() -> (TcpListener, SocketAddr) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    (listener, address)
}

/// Serves `app` on `listener` until the returned task is aborted.
pub fn serve(listener: TcpListener, app: Router) -> JoinHandle<()> {
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() })
}

/// Serves `app` on a free loopback port and returns its base URL.
pub async fn serve_locally(app: Router) -> (String, JoinHandle<()>) {
    let (listener, address) = bind().await;
    (format!("http://{address}"), serve(listener, app))
}

/// Pauses plugin requests to `/check` while the test changes access or setup.
pub async fn plugin_check_barrier(s: &Service) -> (Arc<Notify>, Arc<Notify>, JoinHandle<()>) {
    let started = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let app = Router::new().route(
        "/check",
        axum::routing::get({
            let started = started.clone();
            let release = release.clone();
            move || {
                let started = started.clone();
                let release = release.clone();
                async move {
                    started.notify_one();
                    release.notified().await;
                    axum::Json(serde_json::json!({}))
                }
            }
        }),
    );
    let (origin, server) = serve_locally(app).await;
    s.plugins.route_http_to(Some(origin));
    (started, release, server)
}

/// Polls `probe` until it yields a value, failing the test after `timeout`.
pub async fn eventually<T>(
    timeout: Duration,
    interval: Duration,
    mut probe: impl AsyncFnMut() -> Option<T>,
) -> T {
    tokio::time::timeout(timeout, async {
        loop {
            if let Some(value) = probe().await {
                return value;
            }
            tokio::time::sleep(interval).await;
        }
    })
    .await
    .expect("the awaited condition never held")
}

/// Changes the configuration of a freshly created service.
///
/// `Service::new` hands a clone of the service to a startup task (the artifact
/// preview recovery), so `Arc::get_mut` only succeeds once that task finished.
pub async fn reconfigure(service: &mut Arc<Service>, change: impl FnOnce(&mut Config)) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while Arc::get_mut(service).is_none() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the startup tasks never released the service");
    change(&mut Arc::get_mut(service).unwrap().config);
}

/// Inserts a run record as it would have been persisted.
pub async fn add_run(store: &Store, record: &Value) {
    let record = record.clone();
    store
        .write(move |db| db.add_run_fixture(&record))
        .await
        .unwrap();
}

/// Saves the worker checkpoint of `run`.
pub async fn set_checkpoint(store: &Store, run: &str, checkpoint: Value) {
    store
        .save_checkpoint_boundary(run, checkpoint)
        .await
        .unwrap();
}

/// A request builder addressed to [`HOST`].
pub fn request(method: &str, uri: &str) -> Builder {
    Request::builder()
        .method(method)
        .uri(uri)
        .header("host", HOST)
}

/// Sends one request through an in-process router.
pub async fn send(app: &Router, request: Request<Body>) -> Response {
    app.clone().oneshot(request).await.unwrap()
}

pub async fn read_bytes(response: Response) -> Bytes {
    to_bytes(response.into_body(), BODY_LIMIT).await.unwrap()
}

pub async fn read_json(response: Response) -> Value {
    serde_json::from_slice(&read_bytes(response).await).unwrap()
}

pub async fn read_text(response: Response) -> String {
    String::from_utf8(read_bytes(response).await.to_vec()).unwrap()
}

/// A synthetic authenticated relay context, confined to handler tests.
#[derive(Clone)]
pub struct RelayContext {
    token: String,
}

impl RelayContext {
    pub fn new(context: &Value) -> Self {
        Self {
            token: context["value"].as_str().unwrap().to_owned(),
        }
    }

    pub fn token(&self) -> &str {
        &self.token
    }

    /// The test adapter verifies this token before attaching trusted identity.
    pub fn authorize(&self, request: Builder) -> Builder {
        request.header("x-test-relay-token", &self.token)
    }
}

#[derive(Clone, Copy)]
pub enum Credentials<'a> {
    Anonymous,
    /// Obsolete local cookies must never authenticate an installation request.
    Cookie(&'a RelayContext),
    Owner(&'a RelayContext),
}

impl Credentials<'_> {
    pub fn apply(self, request: Builder) -> Builder {
        match self {
            Self::Anonymous => request,
            Self::Cookie(context) => {
                request.header("cookie", format!("cairn_session={}", context.token))
            }
            Self::Owner(context) => context.authorize(request),
        }
    }
}

/// Authenticated relay transport and task-author adapter, confined to tests.
pub mod relay_fixture;

/// Build a current typed project from the concise setup used by older domain fixtures.
pub trait ProjectFixture {
    fn project_fixture(
        &self,
        input: Value,
        existing: Option<&str>,
    ) -> impl std::future::Future<Output = cairn_installation::error::Result<Value>>;
}

impl ProjectFixture for Service {
    async fn project_fixture(
        &self,
        mut input: Value,
        existing: Option<&str>,
    ) -> cairn_installation::error::Result<Value> {
        let creation = input
            .as_object_mut()
            .and_then(|fields| fields.remove("creationId"));
        let settings: cairn_contracts::ProjectSettings = serde_json::from_value(input)
            .map_err(|error| cairn_installation::error::Error::bad(error.to_string()))?;
        let project = if let Some(id) = existing {
            let current = self.get_project(id).await?;
            self.replace_project(
                cairn_contracts::ReplaceProjectInput {
                    project_id: current.id,
                    revision: current.revision,
                    settings,
                },
                |_| Ok(()),
            )
            .await?
        } else {
            let input = serde_json::from_value(
                serde_json::json!({ "settings": settings, "creationId": creation }),
            );
            let input: cairn_contracts::CreateProjectInput = if creation.is_some() {
                input.map_err(|error| cairn_installation::error::Error::bad(error.to_string()))?
            } else {
                cairn_contracts::CreateProjectInput {
                    settings,
                    creation_id: None,
                }
            };
            self.create_project(input, None, |_| Ok(())).await?
        };
        Ok(serde_json::to_value(project)?)
    }
}

pub mod agent_fixture;

#[allow(unused_imports)]
pub use agent_fixture::{AgentFixture, StoreAgentFixture};

/// Fixture helper for tests of other domains that need an admitted conversation run.
pub trait ChatRunFixture {
    fn chat_run_fixture(
        &self,
        agent_id: &str,
        project_id: Option<&str>,
        prompt: &str,
    ) -> impl std::future::Future<Output = cairn_installation::error::Result<(Value, Value)>>;
}

impl ChatRunFixture for Service {
    async fn chat_run_fixture(
        &self,
        agent_id: &str,
        project_id: Option<&str>,
        prompt: &str,
    ) -> cairn_installation::error::Result<(Value, Value)> {
        let mut create = serde_json::json!({ "agentId": agent_id });
        if let Some(project_id) = project_id {
            create["projectId"] = project_id.into();
        }
        let chat = self.chat_create(create).await?;
        let chat_id = chat["id"].as_str().unwrap().to_owned();
        self.chat_send(
            &chat_id,
            serde_json::json!({ "id": cairn_installation::config::id(), "text": prompt }),
        )
        .await?;
        self.chat_tick(&std::collections::HashSet::new()).await?;
        let detail = self.chat_detail(&chat_id).await?;
        let run = self.store.run(&chat_id).await?;
        Ok((detail, run))
    }
}

/// Starts an isolated chat and returns its workspace MCP bearer.
pub async fn bearer_for_agent(s: &Service, agent: &str, prompt: &str) -> String {
    let (_, run) = s.chat_run_fixture(agent, None, prompt).await.unwrap();
    s.store
        .change_run(
            text(&run, "chatId"),
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Running),
                boundary: Some(serde_json::json!({"isolated": true})),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let run = s.store.run(text(&run, "chatId")).await.unwrap();
    let config = s.mcps.run_configuration(s, &run).await.unwrap();
    text(&config["env"], "CAIRN_MCP_RUN_TOKEN").to_owned()
}

/// JSON is fixture input only; production MCP writers accept the current Rust command.
pub trait McpFixture {
    fn mcp_fixture(
        &self,
        input: Value,
        existing: Option<&str>,
    ) -> impl std::future::Future<Output = cairn_installation::error::Result<Value>>;
}

impl McpFixture for Service {
    async fn mcp_fixture(
        &self,
        input: Value,
        existing: Option<&str>,
    ) -> cairn_installation::error::Result<Value> {
        let input: cairn_contracts::McpInput = serde_json::from_value(input)?;
        let revision = if let Some(id) = existing {
            Some(self.mcps.server(self, id).await?.revision)
        } else {
            None
        };
        Ok(serde_json::to_value(
            self.mcps.save(self, input, existing, revision).await?,
        )?)
    }
}

pub fn plugin_worker() -> PathBuf {
    option_env!("CARGO_BIN_EXE_cairn")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("CAIRN_TEST_CODE_WORKER").map(PathBuf::from))
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/debug/cairn")
        })
}

pub async fn start_plugin_session(
    s: &Service,
    plugin: &str,
) -> (
    cairn_installation::plugins::registry::Package,
    cairn_plugin_host::Session,
) {
    let package = cairn_installation::plugins::registry::active(s, plugin)
        .await
        .unwrap();
    let session = s
        .plugins
        .host
        .start(&plugin_worker(), &package.manifest, &package.source)
        .await
        .unwrap();
    (package, session)
}

pub fn resource_resolver(
    s: &Service,
    plugin: &str,
    instance: &str,
) -> impl AsyncFn(&str, &str) -> cairn_installation::error::Result<Value> {
    async move |resource_type: &str, id: &str| {
        let input = serde_json::from_value(serde_json::json!({
            "pluginId": plugin,
            "instanceId": instance,
            "resourceType": resource_type,
            "id": id,
        }))
        .unwrap();
        let resolved = cairn_installation::plugins::resources::resolve(s, input, None).await?;
        Ok(serde_json::to_value(resolved).unwrap())
    }
}

/// Helpers use the revision a real editor received, while explicit revision tests
/// call the capability directly and deliberately keep stale commands.
pub async fn save_plugin(
    s: &Service,
    plugin: &str,
    input: &Value,
    existing: Option<&str>,
) -> cairn_installation::error::Result<Value> {
    let mut command = input.clone();
    if command.get("settings").is_none() {
        command["settings"] = serde_json::json!({});
    }
    if let Some(id) = existing
        && command.get("revision").is_none()
    {
        command["revision"] =
            serde_json::json!(s.store.plugin_instance(id).await?.unwrap().revision);
    }
    let saved = cairn_installation::plugins::connections::save(
        s,
        plugin,
        serde_json::from_value(command)
            .map_err(|error| cairn_installation::error::Error::bad(error.to_string()))?,
        existing,
    )
    .await?;
    s.instance_fixture(&saved.id).await
}

#[allow(async_fn_in_trait)]
pub trait PluginStoreFixture {
    async fn instance_fixture(&self, id: &str) -> cairn_installation::error::Result<Option<Value>>;

    async fn status_fixture(&self, id: &str) -> cairn_installation::error::Result<Option<Value>>;

    async fn instances_fixture(&self) -> cairn_installation::error::Result<Vec<Value>>;

    async fn put_instance_fixture(&self, value: Value) -> cairn_installation::error::Result<Value>;
}

impl PluginStoreFixture for Store {
    async fn instance_fixture(&self, id: &str) -> cairn_installation::error::Result<Option<Value>> {
        self.plugin_instance(id)
            .await?
            .map(serde_json::to_value)
            .transpose()
            .map_err(Into::into)
    }

    async fn status_fixture(&self, id: &str) -> cairn_installation::error::Result<Option<Value>> {
        let id = id.to_owned();
        self.read(move |db| {
            db.plugin_statuses()?
                .remove(&id)
                .map(serde_json::to_value)
                .transpose()
                .map_err(Into::into)
        })
        .await
    }

    async fn instances_fixture(&self) -> cairn_installation::error::Result<Vec<Value>> {
        self.plugin_instances()
            .await?
            .into_iter()
            .map(|instance| Ok(serde_json::to_value(instance)?))
            .collect()
    }

    async fn put_instance_fixture(&self, value: Value) -> cairn_installation::error::Result<Value> {
        use cairn_installation::plugins::connections::Connection;
        let mut draft = serde_json::to_value(Connection::draft(
            value["id"].as_str().unwrap(),
            value["pluginId"].as_str().unwrap_or("fixture"),
            serde_json::json!({}),
            Vec::new(),
        ))?;
        draft["name"] = serde_json::json!("Fixture");
        draft["revision"] = serde_json::json!("fixture-revision");
        draft["maxMessagesPerHour"] = serde_json::json!(20);
        for (key, value) in value.as_object().unwrap() {
            draft[key] = value.clone();
        }
        if let Some(access) = draft["grantedAccess"].as_object() {
            let mut complete = serde_json::to_value(cairn_contracts::AccessPolicy::default())?;
            for (key, value) in access {
                complete[key] = value.clone();
            }
            draft["grantedAccess"] = complete;
        }
        let mut instance: Connection = serde_json::from_value(draft)?;
        self.transaction(move |db| {
            if !instance.agent_id.is_empty() && instance.granted_access.is_none() {
                instance.granted_access = db
                    .agent(&instance.agent_id)?
                    .map(|agent| agent.settings.access);
            }
            db.save_plugin_version(&instance.plugin_id, "fixture", &"0".repeat(64))?;
            db.save_plugin_instance(&instance)?;
            Ok(serde_json::to_value(&instance)?)
        })
        .await
    }
}

#[allow(async_fn_in_trait)]
pub trait PluginServiceFixture {
    async fn instance_fixture(&self, id: &str) -> cairn_installation::error::Result<Value>;
}

impl PluginServiceFixture for Service {
    async fn instance_fixture(&self, id: &str) -> cairn_installation::error::Result<Value> {
        self.store.instance_fixture(id).await?.ok_or_else(|| {
            cairn_installation::error::Error::not_found("Plugin instance fixture not found")
        })
    }
}

pub async fn plugin_form(
    s: &Service,
    plugin: &str,
    input: &Value,
) -> cairn_installation::error::Result<Value> {
    let mut input = input.clone();
    if input.get("settings").is_none() {
        input["settings"] = serde_json::json!({});
    }
    if input.get("secrets").is_none() {
        input["secrets"] = serde_json::json!({});
    }
    Ok(serde_json::to_value(
        cairn_installation::plugins::forms::form(s, plugin, &serde_json::from_value(input)?)
            .await?,
    )?)
}

pub async fn plugin_action(
    s: &Service,
    plugin: &str,
    instance: &str,
    input: &Value,
) -> cairn_installation::error::Result<Value> {
    let mut input = input.clone();
    if input.get("values").is_none() {
        input["values"] = serde_json::json!({});
    }
    cairn_installation::plugins::panels::action(
        s,
        plugin,
        instance,
        &serde_json::from_value(input)?,
    )
    .await
}

pub async fn enable_plugin(
    s: &Service,
    plugin: &str,
    instance: &str,
    input: &Value,
) -> cairn_installation::error::Result<Value> {
    Ok(serde_json::to_value(
        cairn_installation::plugins::connections::set_enabled(
            s,
            plugin,
            instance,
            &serde_json::from_value(input.clone())?,
        )
        .await?,
    )?)
}

pub async fn plugin_test(
    s: &Service,
    plugin: &str,
    instance: &str,
) -> cairn_installation::error::Result<Value> {
    let message = cairn_installation::plugins::panels::test(s, plugin, instance).await?;
    Ok(serde_json::json!({ "ok": true, "message": message }))
}

pub async fn plugin_people(
    s: &Service,
    plugin: &str,
    instance: &str,
    person: &str,
    action: &str,
) -> cairn_installation::error::Result<Value> {
    let operation: cairn_contracts::PluginPersonAction =
        serde_json::from_value(serde_json::json!(action))
            .map_err(|error| cairn_installation::error::Error::bad(error.to_string()))?;
    let instance =
        cairn_installation::plugins::connections::people(s, plugin, instance, person, operation)
            .await?;
    Ok(serde_json::to_value(instance)?)
}

pub fn instance_configuration(
    instance: &cairn_installation::plugins::connections::Connection,
) -> Value {
    serde_json::to_value(cairn_contracts::PluginConfiguration {
        name: instance.name.clone(),
        enabled: instance.enabled,
        revision: Some(instance.revision.clone()),
        settings: serde_json::from_value(instance.settings.clone()).unwrap(),
        secrets: None,
        token: None,
        credential_flow: None,
        shared_from: None,
        agent_id: instance.agent_id.clone(),
        project_id: instance.project_id.clone(),
        access_mode: instance.access_mode,
        user_ids: instance.user_ids.clone(),
        people: instance.people.clone(),
        unlimited_messages: instance.unlimited_messages,
        max_messages_per_hour: instance.max_messages_per_hour,
        max_per_person_per_hour: instance.max_per_person_per_hour,
        agent_ids: None,
    })
    .unwrap()
}

pub mod run_fixture;

// Existing behavioral suites use JSON wire assertions. Inputs decode through the
// canonical package contract; these helpers own no validation or persistence.
pub async fn package_install(
    s: &Service,
    value: &Value,
) -> cairn_installation::error::Result<Value> {
    let mut value = value.clone();
    if value.get("modules").is_none() {
        value["modules"] = serde_json::json!({});
    }
    let input = serde_json::from_value(value)
        .map_err(|error| cairn_installation::error::Error::bad(error.to_string()))?;
    Ok(serde_json::to_value(
        cairn_installation::plugins::registry::install(s, &input).await?,
    )?)
}

pub async fn package_catalog(s: &Service) -> cairn_installation::error::Result<Value> {
    Ok(serde_json::to_value(
        cairn_installation::plugins::registry::catalog(s).await?,
    )?)
}

pub async fn package_approve(
    s: &Service,
    plugin: &str,
    version: &str,
    digest: &str,
) -> cairn_installation::error::Result<Value> {
    Ok(serde_json::to_value(
        cairn_installation::plugins::registry::approve(s, plugin, version, digest).await?,
    )?)
}

pub async fn plugin_events(store: &Store) -> cairn_installation::error::Result<Vec<Value>> {
    let mut result = Vec::new();
    for instance in store.plugin_instances().await? {
        result.extend(
            store
                .plugin_events(&instance.id, i64::MAX)
                .await?
                .into_iter()
                .map(serde_json::to_value)
                .collect::<serde_json::Result<Vec<_>>>()?,
        );
    }
    Ok(result)
}

pub async fn plugin_deliveries(store: &Store) -> cairn_installation::error::Result<Vec<Value>> {
    let mut result = Vec::new();
    for instance in store.plugin_instances().await? {
        result.extend(
            store
                .plugin_deliveries(&instance.id, i64::MAX)
                .await?
                .into_iter()
                .map(serde_json::to_value)
                .collect::<serde_json::Result<Vec<_>>>()?,
        );
    }
    Ok(result)
}

pub async fn put_plugin_delivery(
    store: &Store,
    value: Value,
) -> cairn_installation::error::Result<()> {
    store
        .save_plugin_delivery(serde_json::from_value(value)?)
        .await
}

pub async fn plugin_requests(store: &Store) -> cairn_installation::error::Result<Vec<Value>> {
    store
        .read(|db| {
            Ok(db
                .plugin_requests()?
                .into_iter()
                .map(serde_json::to_value)
                .collect::<serde_json::Result<_>>()?)
        })
        .await
}

pub async fn plugin_activity(store: &Store) -> cairn_installation::error::Result<Vec<Value>> {
    store
        .read(|db| {
            Ok(db
                .plugin_activity()?
                .into_iter()
                .map(serde_json::to_value)
                .collect::<serde_json::Result<_>>()?)
        })
        .await
}

pub async fn plugin_timers(store: &Store) -> cairn_installation::error::Result<Vec<Value>> {
    store
        .read(|db| {
            let mut result = Vec::new();
            for instance in db.plugin_instances()? {
                result.extend(
                    db.plugin_timers(&instance.id, i64::MAX)?
                        .into_iter()
                        .map(serde_json::to_value)
                        .collect::<serde_json::Result<Vec<_>>>()?,
                );
            }
            Ok(result)
        })
        .await
}

/// Makes every timer of an instance due now, as if its delay had passed.
pub async fn expire_plugin_timers(store: &Store, instance: &str) {
    let instance = instance.to_owned();
    store
        .transaction(move |db| {
            db.0.execute(
                "UPDATE plugin_timers SET at=0 WHERE instance_id=?1",
                [&instance],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

/// An enabled rule listening to `hook` on an instance. It has no version, so the rule
/// engine never receives anything for it; the hook intake records the plugin's events.
pub async fn listen(store: &Store, instance: &str, hook: &str) -> String {
    let (instance, hook) = (instance.to_owned(), hook.to_owned());
    store
        .transaction(move |db| {
            let rule = cairn_installation::config::id();
            db.0.execute(
                "INSERT INTO hook_rules(id,creator_account_id,creator_owner,revision,version,created_at,updated_at) VALUES(?1,'owner',1,'r',1,0,0)",
                [&rule],
            )?;
            db.0.execute(
                "INSERT INTO hook_rule_uses VALUES(?1,'hook','agent',?2,?3)",
                [&rule, &instance, &hook],
            )?;
            Ok(rule)
        })
        .await
        .unwrap()
}

/// Hook events an instance queued, oldest first: `{ id, name, payload }` with the
/// plugin's own ID.
pub async fn queued_hooks(store: &Store, instance: &str) -> Vec<Value> {
    let instance = instance.to_owned();
    store
        .read(move |db| {
            let mut statement = db.0.prepare(
                "SELECT external_id,name,payload FROM plugin_hook_events WHERE instance_id=?1 ORDER BY created_at",
            )?;
            let rows = statement
                .query_map([&instance], |row| {
                    let payload: String = row.get(2)?;
                    Ok(serde_json::json!({
                        "id": row.get::<_, String>(0)?,
                        "name": row.get::<_, String>(1)?,
                        "payload": serde_json::from_str::<Value>(&payload).unwrap_or(Value::Null),
                    }))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .await
        .unwrap()
}

pub fn queued_hook<'a>(queued: &'a [Value], id: &str) -> &'a Value {
    queued
        .iter()
        .find(|event| event["id"] == id)
        .unwrap_or_else(|| panic!("{id} in {queued:?}"))
}

pub async fn put_plugin_timer(
    store: &Store,
    value: Value,
) -> cairn_installation::error::Result<()> {
    let timer: cairn_installation::plugins::state::Timer = serde_json::from_value(value)?;
    store
        .transaction(move |db| {
            db.remove_plugin_timer(&timer.id)?;
            db.save_plugin_timer(&timer)
        })
        .await
}

pub async fn plugin_reply(
    s: &Service,
    connection: &cairn_installation::plugins::connections::Connection,
    value: &Value,
) -> cairn_installation::error::Result<Option<cairn_installation::plugins::work::Reply>> {
    cairn_installation::plugins::work::reply(s, connection, &serde_json::from_value(value.clone())?)
        .await
}

pub async fn plugin_questions(
    s: &Service,
    connection: &cairn_installation::plugins::connections::Connection,
    value: &Value,
) -> cairn_installation::error::Result<Vec<Value>> {
    cairn_installation::plugins::work::questions(
        s,
        connection,
        &serde_json::from_value(value.clone())?,
    )
    .await
}

fn owner_input(method: &str, path: &str, body: Value) -> cairn_installation::http::Input {
    cairn_installation::http::Input {
        method: method.into(),
        path: path.into(),
        body,
        query: std::collections::HashMap::new(),
        headers: axum::http::HeaderMap::new(),
        identity: Some(cairn_installation::auth::InstallationIdentity::trusted(
            cairn_installation::auth::InstallationRole::Owner,
            "fixture-owner",
        )),
    }
}

pub async fn owner_api_route(
    s: &Arc<Service>,
    method: &str,
    path: &str,
    body: Value,
) -> cairn_installation::error::Result<Value> {
    let input = owner_input(method, path, body);
    let value = cairn_installation::api::dispatch(s, &input).await?;
    resource_result(s, value).await
}

pub async fn owner_plugin_route(
    s: &Arc<Service>,
    method: &str,
    path: &str,
    body: Value,
) -> cairn_installation::error::Result<Value> {
    let input = owner_input(method, path, body);
    cairn_installation::plugins::routes(s, &input).await
}

pub mod node_fixture;

pub mod account_fixture;

use cairn_installation::validation::text;

/// Behavioral HTTP suites await the same bounded manager operations as both apps.
pub async fn resource_result(
    s: &Service,
    value: Value,
) -> cairn_installation::error::Result<Value> {
    let Some(id) = value["operation"].as_str() else {
        return Ok(value);
    };
    tokio::time::timeout(std::time::Duration::from_secs(90), async {
        loop {
            let state = s.plugins.operations.get(id)?;
            match text(&state, "state") {
                "completed" => return Ok(resource_output(&state["result"])),
                "failed" | "cancelled" => {
                    return Err(cairn_installation::error::Error::new(
                        state["errorStatus"].as_u64().unwrap_or(502) as u16,
                        text(&state, "error"),
                    ));
                }
                _ => tokio::time::sleep(std::time::Duration::from_millis(5)).await,
            }
        }
    })
    .await
    .expect("Resource preparation did not finish")
}

pub fn resource_output(value: &Value) -> Value {
    let field = match text(value, "kind") {
        "project" => "project",
        "sourceProjects" => "page",
        "skillImport" => "imported",
        "skillSource" => "status",
        "skillBundle" => "bundle",
        other => panic!("Unexpected resource result {other}"),
    };
    value[field].clone()
}

pub mod attempt_fixture;

/// Saves a native preference through the real owner HTTP boundary.
pub async fn save_native_configuration(
    service: &Arc<Service>,
    provider: &str,
    agent: Option<&str>,
    document: &str,
) {
    let app = relay_fixture::router(service.clone()).await.unwrap();
    let token = relay_fixture::grant(service, &["read", "manage"]).await;
    let target = serde_json::json!({ "provider": provider, "agentId": agent });
    let read = request("POST", "/api/settings/coding-agents/read")
        .header("x-test-relay-token", &token)
        .body(Body::from(target.to_string()))
        .unwrap();
    let response = send(&app, read).await;
    assert_eq!(response.status(), axum::http::StatusCode::OK);
    let current = read_json(response).await;
    let input = serde_json::json!({ "provider": provider, "agentId": agent, "revision": current["revision"], "document": document, "changes": [], "reset": false });
    let save = request("PUT", "/api/settings/coding-agents")
        .header("x-test-relay-token", &token)
        .body(Body::from(input.to_string()))
        .unwrap();
    let response = send(&app, save).await;
    let status = response.status();
    let saved = read_json(response).await;
    assert_eq!(status, axum::http::StatusCode::OK, "{saved}");
}

/// Complete persisted metadata, with overrides for a behavior exercised by a test.
pub fn deliverable(chat: &str, id: &str, overrides: &Value) -> cairn_contracts::Deliverable {
    let mut value = serde_json::json!({
        "id": id,
        "chatId": chat,
        "messageId": null,
        "key": "report",
        "version": 1,
        "title": "Report",
        "name": "report.md",
        "group": "",
        "kind": "markdown",
        "mediaType": "text/markdown",
        "size": 0,
        "createdAt": 1,
        "url": "",
        "previewStatus": "none",
        "visibility": "private",
    });

    cairn_installation::store::merge(&mut value, overrides);
    serde_json::from_value(value).unwrap()
}

pub async fn provider_event(
    store: &Store,
    connection: &cairn_installation::plugins::connections::Connection,
    name: &str,
    payload: serde_json::Value,
) {
    use cairn_installation::{
        config::{id, now},
        plugins::queues::Event,
    };
    let event = Event {
        id: id(),
        instance_id: connection.id.clone(),
        revision: connection.revision.clone(),
        name: name.into(),
        payload,
        author_id: None,
        attempts: 0,
        created_at: now(),
        next_attempt_at: now(),
    };
    store
        .transaction(move |db| db.save_plugin_event(&event))
        .await
        .unwrap();
}

/// The home a run's CLI reads its credentials from outside an isolated workspace.
pub fn run_home(
    service: &Service,
    provider: cairn_installation::provider::Provider,
    run_id: &str,
) -> PathBuf {
    let directory = service.config.data_dir.join("runs").join(run_id);
    provider.adapter().state_home(&directory, false)
}
