use super::*;
use crate::account_fixture::AccountFixtures;
use crate::config::Config;
use crate::run_fixture::DbRunFixture;
use axum::{
    Json, Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
    routing::post,
};
use futures_util::FutureExt;
use tempfile::TempDir;
use tokio::sync::{mpsc, oneshot};
use tower::ServiceExt;

type Reply = oneshot::Sender<(StatusCode, Json<Value>)>;

/// Synthetic Codex credentials whose account ID routes the fixture to `endpoint`.
fn tokens(endpoint: &str) -> Value {
    json!({
        "tokens": {
            "access_token": "synthetic",
            "refresh_token": "synthetic-refresh",
            "account_id": endpoint,
        },
    })
}

/// A queued conversation, which background work yields to.
fn foreground_run() -> Value {
    json!({
        "id": "foreground", "taskId": "chat", "status": "queued", "createdAt": 1,
        "snapshot": { "agent": { "provider": "codex" } },
    })
}

struct Fixture {
    _root: TempDir,
    s: Arc<Service>,
    app: Router,
    requests: mpsc::UnboundedReceiver<(Value, Reply)>,
    provider: tokio::task::JoinHandle<()>,
    endpoint: String,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.s.shutdown.cancel();
        self.provider.abort();
    }
}

impl Fixture {
    async fn new(configured: bool) -> Self {
        Self::with_service(configured, None).await
    }

    async fn with_service(configured: bool, service: Option<Arc<Service>>) -> Self {
        let root = TempDir::new().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/images", listener.local_addr().unwrap());
        let (tx, requests) = mpsc::unbounded_channel();
        let mock = Router::new().route(
            "/images",
            post(move |Json(input): Json<Value>| {
                let tx = tx.clone();
                async move {
                    let (reply, response) = oneshot::channel();
                    tx.send((input, reply)).unwrap();
                    response.await.unwrap()
                }
            }),
        );
        let provider = tokio::spawn(async move { axum::serve(listener, mock).await.unwrap() });
        let codex = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/avatar-codex.mjs");
        let config: Config = serde_json::from_value(json!({
            "dataDir": root.path().join("data"),
            "home": root.path().join("home"),
            "workspaceRoots": [root.path()],
            "publicUrl": "http://localhost:4310",
            "host": "127.0.0.1",
            "port": 0,
            "codexBin": codex,
            "concurrency": 1,
            "logger": false,
            "workerEnabled": false,
            "runnerUrl": "",
        }))
        .unwrap();
        let s = match service {
            Some(service) => {
                let mut service = (*service).clone();
                service.config.codex_bin = config.codex_bin;
                Arc::new(service)
            }
            None => Service::new(config).await.unwrap(),
        };
        s.accounts.initialize(&s).await.unwrap();
        if configured {
            let account = serde_json::to_value(
                s.accounts
                    .create(&s, Provider::Codex, "Portrait fixture")
                    .await
                    .unwrap(),
            )
            .unwrap();
            s.vault
                .set(
                    &format!("codex-account:{}", text(&account, "id")),
                    &tokens(&endpoint),
                )
                .await
                .unwrap();
            s.accounts.refresh(&s, text(&account, "id")).await.unwrap();
        }
        let app = crate::http::router(s.clone()).await.unwrap();
        Self {
            _root: root,
            s,
            app,
            requests,
            provider,
            endpoint,
        }
    }

    async fn request(&self, method: &str, path: &str, bytes: Vec<u8>) -> Response {
        let (method, path, bytes) = if method == "PUT" && path.ends_with("/avatar") {
            let agent_id = path
                .trim_start_matches("/api/agents/")
                .trim_end_matches("/avatar");
            (
                "POST",
                format!("{path}/upload"),
                serde_json::to_vec(&json!({ "agentId": agent_id, "data": STANDARD.encode(bytes) }))
                    .unwrap(),
            )
        } else {
            (method, path.to_owned(), bytes)
        };
        self.app
            .clone()
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("host", "localhost:4310")
                    .extension(crate::auth::InstallationIdentity::trusted(
                        crate::auth::InstallationRole::Owner,
                        "avatar-fixture",
                    ))
                    .header("content-type", "application/json")
                    .body(Body::from(bytes))
                    .unwrap(),
            )
            .await
            .unwrap()
    }

    async fn json(&self, method: &str, path: &str, input: Value) -> Value {
        let response = self
            .request(method, path, input.to_string().into_bytes())
            .await;
        assert_eq!(response.status(), 200);
        body(response).await
    }

    async fn create(&self) -> Value {
        let agent = json!({
            "name": "Release engineer",
            "description": "Ship tested software",
            "instructions": "PRIVATE INSTRUCTIONS NEVER SENT",
        });
        self.json("POST", "/api/agents", json!({
            "settings": { "exclusiveNodes": [], "plugins": [], "access": cairn_contracts::AccessPolicy::default(), "name": agent["name"], "description": agent["description"], "instructions": agent["instructions"] },
            "review": {},
        })).await
    }

    async fn wait(&self, id: &str, status: &str) -> Value {
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let agent = self.s.agent_snapshot(id).await.unwrap();
                if agent["avatar"]["status"] == status {
                    return agent;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap()
    }

    // Closed diagnostic projection only: never format the agent, run, provider
    // request, credentials, or arbitrary errors into a failure message.
    async fn case_snapshot(&self, id: &str, posts: &std::sync::atomic::AtomicUsize) -> Value {
        let id = id.to_owned();
        let state = self.s.store.read(move |db| {
            let avatar = db.agent(&id)?.and_then(|agent| agent.avatar);
            let status = match avatar.as_ref().map(|avatar| avatar.status.as_str()) {
                Some("generating") => "generating",
                Some("failed") => "failed",
                Some("ready") => "ready",
                None => "missing",
                _ => "other",
            };
            let error = match avatar.as_ref().and_then(|avatar| avatar.error.as_deref()) {
                None => "none",
                Some(ACCESS_CHANGED) => "access_changed",
                Some(INTERRUPTED) => "interrupted",
                Some(TIMED_OUT) => "timed_out",
                Some(codex_background::UNAVAILABLE) => "account_unavailable",
                Some("Portrait generation yielded to a conversation or server maintenance. You can try again.") => "yielded",
                Some("Codex could not generate a portrait. Check the account and image quota in Connections, then try again or upload an image.") => "provider_failed",
                Some(_) => "other_public_error",
            };
            let queued = db.0.query_row(
                "SELECT COUNT(*) FROM conversation_executions WHERE status='queued' AND provider='codex'",
                [],
                |row| row.get::<_, i64>(0),
            )?;
            Ok(json!({
                "avatarStatus": status,
                "publicError": error,
                "activeLeases": db.account_leases()?.len(),
                "queuedCodex": queued,
                "maintenance": db.kv("deployment-lease")?.is_some(),
            }))
        }).await;
        let mut state = state.unwrap_or_else(|error| {
            json!({
                "avatarStatus": "snapshot_unavailable",
                "snapshotErrorStatus": error.status,
            })
        });
        state["resolverCount"] = json!(posts.load(std::sync::atomic::Ordering::SeqCst));
        state["shutdown"] = json!(self.s.shutdown.is_cancelled());
        state["portraitStop"] = json!(self.s.avatars.stop.is_cancelled());
        state
    }

    async fn next_case(
        &mut self,
        id: &str,
        case: &str,
        posts: &std::sync::atomic::AtomicUsize,
        started: std::time::Instant,
    ) -> (Value, Reply) {
        let waiting = std::time::Instant::now();
        // Use the upstream request-versus-generation lifecycle, including its
        // original failure. Case observations must not add a startup deadline.
        let result = std::panic::AssertUnwindSafe(self.next())
            .catch_unwind()
            .await;
        match result {
            Ok(request) => request,
            Err(failure) => {
                let state = std::panic::AssertUnwindSafe(self.case_snapshot(id, posts))
                    .catch_unwind()
                    .await
                    .unwrap_or_else(|_| json!({ "avatarStatus": "diagnostic_unavailable" }));
                eprintln!(
                    "AVATAR_CASE case={case} phase=provider_wait_failed elapsed_ms={} wait_ms={} state={state}",
                    started.elapsed().as_millis(),
                    waiting.elapsed().as_millis(),
                );
                std::panic::resume_unwind(failure)
            }
        }
    }

    async fn wait_case(
        &self,
        id: &str,
        status: &str,
        case: &str,
        posts: &std::sync::atomic::AtomicUsize,
        started: std::time::Instant,
    ) -> Value {
        let mut last = json!({ "avatarStatus": "not_sampled" });
        let waiting = std::time::Instant::now();
        let result = tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let agent = self.s.agent_snapshot(id).await.unwrap();
                if agent["avatar"]["status"] == status {
                    return agent;
                }
                last = self.case_snapshot(id, posts).await;
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        result.unwrap_or_else(|_| {
            panic!(
                "AVATAR_CASE case={case} phase=publication_wait elapsed_ms={} wait_ms={} expected={status} state={last}",
                started.elapsed().as_millis(),
                waiting.elapsed().as_millis(),
            )
        })
    }

    async fn next(&mut self) -> (Value, Reply) {
        let tasks = self.s.avatars.tasks.lock().await.clone();
        // Closing permits observation of an empty tracker; later generations may
        // still register tasks. Production RPC deadlines continue to bound startup.
        tasks.close();
        tokio::select! {
            biased;
            request = self.requests.recv() => request.expect("Portrait provider stopped"),
            () = tasks.wait() => {
                panic!("Portrait generation completed without a provider request")
            }
        }
    }
}

async fn body(response: Response) -> Value {
    serde_json::from_slice(&to_bytes(response.into_body(), MAX_RESPONSE).await.unwrap()).unwrap()
}

fn png(color: [u8; 3]) -> Vec<u8> {
    let mut bytes = Cursor::new(Vec::new());
    image::RgbImage::from_pixel(32, 48, image::Rgb(color))
        .write_to(&mut bytes, image::ImageFormat::Png)
        .unwrap();
    bytes.into_inner()
}

fn generated(bytes: Vec<u8>) -> (StatusCode, Json<Value>) {
    (
        StatusCode::OK,
        Json(json!({
            "type": "imageGeneration",
            "id": "image-1",
            "status": "completed",
            "result": STANDARD.encode(bytes),
        })),
    )
}

#[tokio::test]
async fn fixture_waits_for_a_queued_portrait_without_a_separate_startup_deadline() {
    let mut f = Fixture::new(true).await;
    let service = f.s.clone();
    let permits = service.avatars.slots.acquire_many(2).await.unwrap();
    let agent = f.create().await;
    let id = text(&agent, "id");

    let (_, reply) = {
        let request = f.next();
        tokio::pin!(request);
        // Only advance the queue wait: no external Codex process has started yet.
        tokio::time::pause();
        assert!(futures_util::poll!(request.as_mut()).is_pending());
        tokio::time::advance(Duration::from_secs(6)).await;
        assert!(futures_util::poll!(request.as_mut()).is_pending());
        tokio::time::resume();

        drop(permits);
        request.await
    };
    reply.send(generated(png([51, 63, 81]))).unwrap();
    f.wait(id, "ready").await;
    f.s.avatars.close().await;
}

#[tokio::test]
#[should_panic(expected = "Portrait generation completed without a provider request")]
async fn fixture_reports_stopped_generation_without_waiting_for_a_provider_request() {
    let mut f = Fixture::new(true).await;
    let service = f.s.clone();
    let permits = service.avatars.slots.acquire_many(2).await.unwrap();
    let agent = f.create().await;
    f.s.avatars.close().await;
    let stopped = f.s.agent_snapshot(text(&agent, "id")).await.unwrap();
    assert_eq!(stopped["avatar"]["status"], "failed");
    assert_eq!(stopped["avatar"]["error"], INTERRUPTED);
    drop(permits);

    f.next().await;
}

#[tokio::test]
async fn creation_is_nonblocking_and_portrait_survives_edits_with_private_authenticated_delivery() {
    let mut f = Fixture::new(true).await;
    let agent = f.create().await;
    let id = text(&agent, "id");
    assert_eq!(agent["avatar"]["status"], "generating");
    let (request, reply) = f.next().await;
    assert_eq!(request["threadId"], "portrait-thread");
    assert!(text(&request["input"][0], "text").contains("Ship tested software"));
    assert!(!text(&request["input"][0], "text").contains("PRIVATE INSTRUCTIONS"));
    assert_eq!(
        f.request("POST", &format!("/api/agents/{id}/avatar/generate"), vec![])
            .await
            .status(),
        409
    );
    let mut rename = cairn_contracts::ReplaceAgentInput {
        agent_id: serde_json::from_value(agent["id"].clone()).unwrap(),
        revision: text(&agent, "revision").into(),
        settings: serde_json::from_value::<Agent>(agent.clone())
            .unwrap()
            .settings,
        review: cairn_contracts::AgentReview::default(),
    };
    rename.settings.name = "Renamed agent".into();
    f.json(
        "PUT",
        &format!("/api/agents/{id}"),
        serde_json::to_value(rename).unwrap(),
    )
    .await;
    reply.send(generated(png([50, 100, 180]))).unwrap();
    let ready = f.wait(id, "ready").await;
    assert_eq!(ready["name"], "Renamed agent");
    for account in crate::account_fixture::account_values(f.s.accounts.list(&f.s).await.unwrap()) {
        assert!(
            f.s.accounts
                .active(&f.s, text(&account, "id"))
                .await
                .unwrap()
                .is_empty()
        );
    }
    let current: Agent = serde_json::from_value(ready.clone()).unwrap();
    let mut input = cairn_contracts::ReplaceAgentInput {
        agent_id: current.id,
        revision: current.revision,
        settings: current.settings,
        review: cairn_contracts::AgentReview::default(),
    };
    input.settings.name = "New role".into();
    let mut malicious = serde_json::to_value(&input).unwrap();
    malicious["settings"]["avatar"] = json!({ "url": "https://evil.invalid" });
    assert_eq!(
        f.request(
            "PUT",
            &format!("/api/agents/{id}"),
            serde_json::to_vec(&malicious).unwrap()
        )
        .await
        .status(),
        400
    );
    let edited = f
        .json(
            "PUT",
            &format!("/api/agents/{id}"),
            serde_json::to_value(input).unwrap(),
        )
        .await;
    assert_eq!(edited["avatar"], ready["avatar"]);
    assert!(f.requests.try_recv().is_err());
    let url = text(&ready["avatar"], "url");
    let response = f.request("GET", url, vec![]).await;
    assert_eq!(response.status(), 200);
    assert_eq!(response.headers()["cache-control"], "no-store");
    assert_eq!(response.headers()["content-type"], "image/png");
    let bytes = to_bytes(response.into_body(), MAX_UPLOAD).await.unwrap();
    let image = image::load_from_memory(&bytes).unwrap();
    assert_eq!((image.width(), image.height()), (256, 256));
    let response = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .uri(url)
                .header("host", "localhost:4310")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 401);
    let response = f
        .app
        .clone()
        .oneshot(
            Request::builder()
                .method("PUT")
                .uri(url)
                .header("host", "localhost:4310")
                .extension(crate::auth::InstallationIdentity::trusted(
                    crate::auth::InstallationRole::Member,
                    "avatar-member-fixture",
                ))
                .body(Body::from(png([0, 0, 0])))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), 403);
}

#[tokio::test]
async fn upload_wins_over_generation_and_invalid_images_preserve_the_previous_portrait() {
    let mut f = Fixture::new(true).await;
    let idle_refs = Arc::strong_count(&f.s);
    let agent = f.create().await;
    let id = text(&agent, "id");
    let (_, reply) = f.next().await;
    let path = format!("/api/agents/{id}/avatar");
    let uploaded = f.request("PUT", &path, png([255, 0, 0])).await;
    assert_eq!(uploaded.status(), 200);
    let uploaded = body(uploaded).await;
    reply.send(generated(png([0, 0, 255]))).unwrap();
    // Wait for both the provider request and its conditional completion to finish.
    tokio::time::timeout(Duration::from_secs(5), async {
        while Arc::strong_count(&f.s) > idle_refs {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        f.s.agent_snapshot(id).await.unwrap()["avatar"],
        uploaded["avatar"]
    );
    for bytes in [
        b"<svg onload='bad()'/>".to_vec(),
        b"\x89PNG\r\n\x1a\ncorrupt".to_vec(),
    ] {
        assert_eq!(f.request("PUT", &path, bytes).await.status(), 400);
    }
    let mut oversized = Cursor::new(Vec::new());
    image::RgbImage::new(1, 4097)
        .write_to(&mut oversized, image::ImageFormat::Png)
        .unwrap();
    assert_eq!(
        f.request("PUT", &path, oversized.into_inner())
            .await
            .status(),
        400
    );
    assert_eq!(
        f.request("PUT", &path, vec![0; MAX_UPLOAD + 1])
            .await
            .status(),
        413
    );
    let bytes = to_bytes(
        f.request("GET", &path, vec![]).await.into_body(),
        MAX_UPLOAD,
    )
    .await
    .unwrap();
    assert_eq!(
        image::load_from_memory(&bytes)
            .unwrap()
            .to_rgb8()
            .get_pixel(0, 0)
            .0,
        [255, 0, 0]
    );
}

#[tokio::test]
async fn regeneration_failure_keeps_the_image_and_does_not_expose_provider_errors() {
    let mut f = Fixture::new(true).await;
    let agent = f.create().await;
    let id = text(&agent, "id");
    f.next().await.1.send(generated(png([0, 120, 0]))).unwrap();
    let ready = f.wait(id, "ready").await;
    let pending = f
        .json(
            "POST",
            &format!("/api/agents/{id}/avatar/generate"),
            Value::Null,
        )
        .await;
    assert_eq!(pending["avatar"]["url"], ready["avatar"]["url"]);
    f.next()
        .await
        .1
        .send((
            StatusCode::TOO_MANY_REQUESTS,
            Json(json!({ "error": "SECRET PROVIDER RESPONSE" })),
        ))
        .unwrap();
    let failed = f.wait(id, "failed").await;
    assert_eq!(failed["avatar"]["url"], ready["avatar"]["url"]);
    assert!(!failed.to_string().contains("SECRET PROVIDER RESPONSE"));
    assert!(f.requests.try_recv().is_err());
    f.json(
        "POST",
        &format!("/api/agents/{id}/avatar/generate"),
        Value::Null,
    )
    .await;
    let (_, reply) = f.next().await;
    f.json("DELETE", &format!("/api/agents/{id}"), Value::Null)
        .await;
    reply.send(generated(png([0, 0, 0]))).unwrap();
    assert!(f.s.store.agent_snapshot(id).await.unwrap().is_none());
    assert!(
        f.s.store
            .kv(&format!("agent-avatar:{id}"))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn uploads_work_without_provider_configuration_and_restart_never_rebills() {
    let f = Fixture::new(false).await;
    assert_eq!(
        f.json("GET", "/api/agent-avatars", Value::Null).await["configured"],
        false
    );
    let agent = f.create().await;
    let id = text(&agent, "id");
    assert!(agent["avatar"].is_null());
    assert_eq!(
        f.request("POST", &format!("/api/agents/{id}/avatar/generate"), vec![])
            .await
            .status(),
        503
    );
    let path = format!("/api/agents/{id}/avatar");
    let uploaded = body(f.request("PUT", &path, png([120, 80, 40])).await).await;
    let mut interrupted = uploaded.clone();
    interrupted["avatar"]["status"] = "generating".into();
    f.s.store
        .transaction(move |db| db.save_agent(&serde_json::from_value(interrupted.clone())?))
        .await
        .unwrap();
    let restarted = Service::new(f.s.config.clone()).await.unwrap();
    let recovered = restarted.agent_snapshot(id).await.unwrap();
    assert_eq!(recovered["avatar"]["status"], "failed");
    assert_eq!(recovered["avatar"]["url"], uploaded["avatar"]["url"]);
    assert!(
        restarted
            .store
            .kv(&format!("agent-avatar:{id}"))
            .await
            .unwrap()
            .is_some()
    );
    restarted.shutdown.cancel();
}

#[tokio::test]
async fn missing_or_invalid_images_fail_without_retry_and_release_the_account() {
    let mut f = Fixture::new(true).await;
    for item in [
        json!({ "type": "agentMessage", "text": "Here is an SVG instead" }),
        json!({ "type": "imageGeneration", "status": "completed", "result": "not base64" }),
        json!({
            "type": "imageGeneration",
            "status": "completed",
            "result": STANDARD.encode(b"not an image"),
        }),
        json!({
            "type": "imageGeneration",
            "status": "failed",
            "result": "",
            "failure": { "type": "usageLimitExceeded" },
        }),
    ] {
        let agent = f.create().await;
        f.next().await.1.send((StatusCode::OK, Json(item))).unwrap();
        let failed = f.wait(text(&agent, "id"), "failed").await;
        assert!(failed["avatar"]["url"].is_null());
        assert!(f.requests.try_recv().is_err());
        for account in
            crate::account_fixture::account_values(f.s.accounts.list(&f.s).await.unwrap())
        {
            assert!(
                f.s.accounts
                    .active(&f.s, text(&account, "id"))
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    }
}

#[tokio::test]
async fn close_drains_running_and_queued_portraits_and_rejects_new_jobs() {
    let mut f = Fixture::new(true).await;
    let first = f.create().await;
    let (first_request, first_reply) = f.next().await;
    let second = f.create().await;
    let (second_request, second_reply) = f.next().await;
    let queued = f.create().await;
    tokio::time::timeout(Duration::from_secs(5), f.s.avatars.close())
        .await
        .unwrap();
    // close itself must wait for metadata, process exit and lease release; do not poll.
    for agent in [&first, &second, &queued] {
        let failed = f.s.agent_snapshot(text(agent, "id")).await.unwrap();
        assert_eq!(failed["avatar"]["status"], "failed");
        assert_eq!(failed["avatar"]["error"], INTERRUPTED);
    }
    for request in [&first_request, &second_request] {
        let pid = request["fixturePid"].as_i64().unwrap() as i32;
        assert_eq!(
            unsafe { libc::kill(pid, 0) },
            -1,
            "Codex process is still alive after close"
        );
    }
    for account in f.s.store.account_fixtures().await.unwrap() {
        assert!(
            f.s.accounts
                .active(&f.s, text(&account, "id"))
                .await
                .unwrap()
                .is_empty()
        );
    }
    assert!(
        tokio::fs::read_dir(f.s.config.data_dir.join("runs"))
            .await
            .unwrap()
            .next_entry()
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        f.request(
            "POST",
            &format!("/api/agents/{}/avatar/generate", text(&first, "id")),
            vec![]
        )
        .await
        .status(),
        503
    );
    let _ = first_reply.send(generated(png([0, 0, 0])));
    let _ = second_reply.send(generated(png([0, 0, 0])));
    assert!(f.requests.try_recv().is_err());
}

#[tokio::test]
async fn occupied_account_capacity_does_not_start_a_second_codex_session() {
    let mut f = Fixture::new(true).await;
    let mut account = f.s.store.account_fixtures().await.unwrap().remove(0);
    account["maxConcurrentRuns"] = 1.into();
    f.s.store
        .save_account_fixture(account.clone())
        .await
        .unwrap();
    let foreground =
        f.s.accounts
            .acquire(&f.s, "foreground", Provider::Codex, "")
            .await
            .unwrap()
            .unwrap();
    let agent = f.create().await;
    let failed = f.wait(text(&agent, "id"), "failed").await;
    assert!(text(&failed["avatar"], "error").contains("No Codex account is available"));
    assert!(f.requests.try_recv().is_err());
    assert_eq!(
        f.s.accounts
            .active(&f.s, text(&account, "id"))
            .await
            .unwrap()
            .len(),
        1
    );
    f.s.accounts.release(&f.s, &foreground).await.unwrap();
}

#[tokio::test]
async fn portrait_selection_respects_the_explicit_models_quota() {
    let mut f = Fixture::new(true).await;
    let mut limited = f.s.store.account_fixtures().await.unwrap().remove(0);
    limited["usage"]["windows"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "id": "astra:weekly",
            "usedPercent": 100,
            "models": ["gpt-6-astra"],
            "reached": true,
        }));
    f.s.store
        .save_account_fixture(limited.clone())
        .await
        .unwrap();
    let available = serde_json::to_value(
        f.s.accounts
            .create(&f.s, Provider::Codex, "Available")
            .await
            .unwrap(),
    )
    .unwrap();
    f.s.vault
        .set(
            &format!("codex-account:{}", text(&available, "id")),
            &tokens(&format!("{}?available", f.endpoint)),
        )
        .await
        .unwrap();
    f.s.accounts
        .refresh(&f.s, text(&available, "id"))
        .await
        .unwrap();
    let agent = f.create().await;
    let (request, reply) = f.next().await;
    assert_eq!(request["model"], "gpt-6-astra");
    assert!(
        f.s.accounts
            .active(&f.s, text(&limited, "id"))
            .await
            .unwrap()
            .is_empty()
    );
    let leases =
        f.s.accounts
            .active(&f.s, text(&available, "id"))
            .await
            .unwrap();
    assert_eq!(leases.len(), 1);
    assert_eq!(leases[0].model, "gpt-6-astra");
    reply.send(generated(png([10, 20, 30]))).unwrap();
    f.wait(text(&agent, "id"), "ready").await;
}

#[tokio::test]
async fn queued_conversation_interrupts_portrait_and_gets_the_single_account_slot() {
    let mut f = Fixture::new(true).await;
    let mut account = f.s.store.account_fixtures().await.unwrap().remove(0);
    account["maxConcurrentRuns"] = 1.into();
    f.s.store
        .save_account_fixture(account.clone())
        .await
        .unwrap();
    let agent = f.create().await;
    let (_, reply) = f.next().await;
    f.s.store
        .transaction(|db| {
            db.add_run_fixture(&foreground_run())?;
            Ok(())
        })
        .await
        .unwrap();
    let failed = f.wait(text(&agent, "id"), "failed").await;
    assert!(text(&failed["avatar"], "error").contains("yielded to a conversation"));
    let foreground =
        f.s.accounts
            .acquire(&f.s, "foreground", Provider::Codex, "gpt-6-astra")
            .await
            .unwrap()
            .unwrap();
    assert_eq!(foreground.account_id, account["id"].as_str().unwrap());
    f.s.accounts.release(&f.s, &foreground).await.unwrap();
    let _ = reply.send(generated(png([0, 0, 0])));
    assert!(f.requests.try_recv().is_err());
}

#[tokio::test]
async fn foreground_queue_and_deployment_prevent_starting_a_portrait() {
    for deployment in [false, true] {
        let mut f = Fixture::new(true).await;
        if deployment {
            f.s.store
                .set("deployment-lease", "deploy".into(), None)
                .await
                .unwrap();
        } else {
            f.s.store
                .transaction(|db| {
                    db.add_run_fixture(&foreground_run())?;
                    Ok(())
                })
                .await
                .unwrap();
        }
        let agent = f.create().await;
        let failed = f.wait(text(&agent, "id"), "failed").await;
        assert!(text(&failed["avatar"], "error").contains("yielded"));
        assert!(f.requests.try_recv().is_err());
        for account in f.s.store.account_fixtures().await.unwrap() {
            assert!(
                f.s.accounts
                    .active(&f.s, text(&account, "id"))
                    .await
                    .unwrap()
                    .is_empty()
            );
        }
    }
}

#[tokio::test]
async fn accepted_portraits_survive_normal_completion_but_not_revocation_before_publication() {
    use crate::plugin_grant_fixture::Fixture as Grants;
    use crate::run_status::RunStatus;
    use std::sync::atomic::Ordering;

    for change in ["complete", "ancestry", "grant", "delete", "stop"] {
        let started = std::time::Instant::now();
        eprintln!("AVATAR_CASE case={change} phase=grant_setup elapsed_ms=0");
        let (grants, bearer) = Grants::delegated_manager().await;
        eprintln!(
            "AVATAR_CASE case={change} phase=account_setup elapsed_ms={}",
            started.elapsed().as_millis()
        );
        let mut f = Fixture::with_service(true, Some(grants.s.clone())).await;
        eprintln!(
            "AVATAR_CASE case={change} phase=authority_setup elapsed_ms={}",
            started.elapsed().as_millis()
        );
        let caller = crate::installation_mcp::authorize(&f.s, &bearer)
            .await
            .unwrap();
        let source = text(&caller, "chatId").to_owned();
        let chat =
            f.s.store
                .read({
                    let source = source.clone();
                    move |db| db.conversation(&source)
                })
                .await
                .unwrap()
                .unwrap();
        let authority = crate::installation_mcp::management_authorization(&f.s, Some(&bearer))
            .await
            .unwrap();
        let target = crate::config::MAIN_AGENT_ID;
        eprintln!(
            "AVATAR_CASE case={change} phase=generate_live elapsed_ms={}",
            started.elapsed().as_millis()
        );
        f.s.avatars
            .generate_live(&f.s, target, authority)
            .await
            .unwrap();
        eprintln!(
            "AVATAR_CASE case={change} phase=provider_wait elapsed_ms={}",
            started.elapsed().as_millis()
        );
        let (_, reply) = f.next_case(target, change, &grants.posts, started).await;
        eprintln!(
            "AVATAR_CASE case={change} phase=case_mutation elapsed_ms={}",
            started.elapsed().as_millis()
        );
        f.s.store
            .change_run(
                &source,
                crate::runs::RunChanges {
                    status: Some(RunStatus::Succeeded),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        f.s.mcps.revoke_run(&f.s, &source).await.unwrap();
        match change {
            "ancestry" => grants.moved_parent.store(true, Ordering::SeqCst),
            "grant" => {
                grants
                    .remove_for(text(&caller["snapshot"]["agent"], "id"))
                    .await;
            }
            "delete" => {
                f.s.chat_delete_live(
                    &chat.requested_by.unwrap().chat_id,
                    true,
                    crate::authorization::Authorization::default(),
                )
                .await
                .unwrap();
            }
            "stop" => {
                f.s.worker
                    .stop_chat_live(
                        &f.s,
                        &chat.id,
                        crate::authorization::Authorization::default(),
                    )
                    .await
                    .unwrap();
            }
            _ => {}
        }
        // A cancelled RPC may already have dropped its receiver; useful bytes
        // must never be published even if the provider completed the work.
        let _ = reply.send(generated(png([17, 31, 47])));
        let expected = if change == "complete" {
            "ready"
        } else {
            "failed"
        };
        let finished = f
            .wait_case(target, expected, change, &grants.posts, started)
            .await;
        assert_eq!(
            finished["avatar"]["url"].is_string(),
            change == "complete",
            "{change}"
        );
        assert_eq!(
            f.s.store
                .read(move |db| Ok(db.kv(&format!("agent-avatar:{target}"))?.is_some()))
                .await
                .unwrap(),
            change == "complete",
            "{change}"
        );
        eprintln!(
            "AVATAR_CASE case={change} phase=cleanup elapsed_ms={}",
            started.elapsed().as_millis()
        );
        f.s.avatars.close().await;
    }
}

#[tokio::test]
async fn revoked_portrait_waiting_for_a_slot_consumes_no_provider_quota() {
    let (grants, bearer) = crate::plugin_grant_fixture::Fixture::delegated_manager().await;
    let mut f = Fixture::with_service(true, Some(grants.s.clone())).await;
    let permits = f.s.avatars.slots.acquire_many(2).await.unwrap();
    let caller = crate::installation_mcp::authorize(&f.s, &bearer)
        .await
        .unwrap();
    let source = text(&caller, "chatId").to_owned();
    let chat =
        f.s.store
            .read(move |db| db.conversation(&source))
            .await
            .unwrap()
            .unwrap();
    let authority = crate::installation_mcp::management_authorization(&f.s, Some(&bearer))
        .await
        .unwrap();
    f.s.avatars
        .generate_live(&f.s, crate::config::MAIN_AGENT_ID, authority)
        .await
        .unwrap();
    f.s.worker
        .stop_chat_live(
            &f.s,
            &chat.id,
            crate::authorization::Authorization::default(),
        )
        .await
        .unwrap();
    drop(permits);
    f.wait(crate::config::MAIN_AGENT_ID, "failed").await;
    f.s.avatars.close().await;
    assert!(f.requests.try_recv().is_err());
}

#[tokio::test]
async fn automatic_creation_portrait_keeps_its_initiating_ceiling_after_the_request_returns() {
    for revoked in [false, true] {
        let (grants, bearer) = crate::plugin_grant_fixture::Fixture::delegated_manager().await;
        let mut f = Fixture::with_service(true, Some(grants.s.clone())).await;
        let caller = crate::installation_mcp::authorize(&f.s, &bearer)
            .await
            .unwrap();
        let authority = crate::installation_mcp::management_authorization(&f.s, Some(&bearer))
            .await
            .unwrap();
        let mut settings =
            f.s.store
                .agent(crate::config::MAIN_AGENT_ID)
                .await
                .unwrap()
                .unwrap()
                .settings;
        settings.name = "Accepted automatic portrait".into();
        settings.plugins.clear();
        settings.exclusive_nodes.clear();
        settings.access = cairn_contracts::AccessPolicy {
            projects: Some(Vec::new()),
            skills: Some(Vec::new()),
            mcps: Some(Vec::new()),
            nodes: Some(Vec::new()),
            ..Default::default()
        };
        let agent =
            f.s.save_profile_live(
                crate::agents::SaveProfile::Create(cairn_contracts::CreateAgentInput {
                    creation_id: None,
                    settings,
                    review: cairn_contracts::AgentReview::default(),
                }),
                crate::service::AgentEditor::Installation,
                crate::conversation_writers::EntryWriter::Agent,
                authority,
            )
            .await
            .unwrap();
        let (_, reply) = f.next().await;
        f.s.store
            .change_run(
                text(&caller, "chatId"),
                crate::runs::RunChanges {
                    status: Some(crate::run_status::RunStatus::Succeeded),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        f.s.mcps
            .revoke_run(&f.s, text(&caller, "chatId"))
            .await
            .unwrap();
        if revoked {
            grants
                .remove_for(text(&caller["snapshot"]["agent"], "id"))
                .await;
        }
        let _ = reply.send(generated(png([51, 63, 81])));
        let finished = f
            .wait(
                &agent.id.to_string(),
                if revoked { "failed" } else { "ready" },
            )
            .await;
        assert_eq!(finished["avatar"]["url"].is_string(), !revoked);
        f.s.avatars.close().await;
    }
}
