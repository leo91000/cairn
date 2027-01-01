//! A scheduled continuation whose provider did not start is retried in a new
//! environment. That retry keeps the cutoff of the environment it replaces.
use super::*;

const OWNER: &str = "00000000-0000-4000-8000-000000000010";
const STARTUP_TIMEOUT: &str = "Codex initialize request timed out.";

/// A remote native node, as the manager and its relay reach it.
struct NativeNode {
    id: String,
    token: String,
    jobs: Arc<JobsController>,
    /// The plans started after the first environment. The environment of the first
    /// one leaves before its turn starts.
    replacements: tokio::sync::Mutex<Vec<Value>>,
    start_polls: AtomicUsize,
}

impl NativeNode {
    async fn enroll(fixture: &Fixture, jobs: Arc<JobsController>) -> Arc<Self> {
        let node = Self {
            id: id(),
            token: "n".repeat(43),
            jobs,
            replacements: tokio::sync::Mutex::new(Vec::new()),
            start_polls: AtomicUsize::new(0),
        };
        let store = &fixture.service.store;
        store
            .put_node_fixture(json!({
                "id": node.id,
                "name": "Desktop",
                "local": false,
                "accepting": true,
                "revoked": false,
                "nativeEnabled": true,
                "nativeAccounts": [OWNER],
                "lastSeen": now(),
                "executionReady": true,
                "runtimeId": "development",
                "nativeModeObserved": Self::mode(),
                "capabilities": Self::capabilities(),
                "limits": Self::limits(),
                "slots": 1,
            }))
            .await
            .unwrap();
        let digest = cairn_installation::auth::digest(&node.token);
        store
            .set(&format!("node-token:{digest}"), json!(node.id), None)
            .await
            .unwrap();
        Arc::new(node)
    }

    fn mode() -> Value {
        json!({ "mode": "protected", "generation": null, "status": "applied" })
    }

    fn limits() -> Value {
        json!({ "cpu": 2, "memoryMiB": 4096, "diskMiB": 32768 })
    }

    fn capabilities() -> Value {
        json!({
            "backend": "native",
            "os": "linux",
            "arch": "x86_64",
            "cpu": 4,
            "memoryMiB": 8192,
            "diskMiB": 900_000,
            "diskTotalMiB": 900_000,
            "kvm": false,
        })
    }

    fn clock() -> Value {
        let boot = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap();
        json!({
            "bootId": boot.trim(),
            "bootMs": cairn_installation::background_jobs::boot_ms().unwrap(),
        })
    }

    async fn post(&self, url: String, body: Value) -> reqwest::Response {
        reqwest::Client::new()
            .post(url)
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    /// Keeps the node and its leases alive until the returned task is aborted.
    fn beat(self: &Arc<Self>, manager: String) -> tokio::task::JoinHandle<()> {
        let node = self.clone();
        tokio::spawn(async move {
            loop {
                let heartbeat = json!({
                    "backend": "native",
                    "executionReady": true,
                    "dataRoot": "/fixture",
                    "runtimeId": "development",
                    "capabilities": Self::capabilities(),
                    "pool": { "capacity": 1 },
                    "sharedResources": true,
                    "budget": { "slots": 1, "limits": Self::limits() },
                    "nativeMode": Self::mode(),
                    "usage": { "memoryMiB": 0, "diskMiB": 0, "diskBytes": 0 },
                    "diskGrowth": {
                        "capturedAt": now(),
                        "usedBytes": 0,
                        "freeBytes": 900_u64 << 30,
                        "stamp": Self::clock(),
                        "exclusivePoolUsage": {
                            "unownedPoolBytes": 0,
                            "outsidePoolBytes": 0,
                            "usablePoolBytes": 900_u64 << 30,
                            "matchedAttempts": [],
                        },
                        "ownedBytes": {},
                        "requests": [],
                    },
                });
                let url = format!("{manager}/internal/nodes/heartbeat");
                let response = node.post(url, heartbeat).await;
                assert_eq!(response.status(), StatusCode::OK);
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        })
    }

    async fn start(&self, attempt: &str, request: Request) -> Response {
        if self.jobs.turns.lock().await.is_empty() {
            return serve_jobs_controller(State(self.jobs.clone()), request).await;
        }
        let plans = self.jobs.legacy.data.join("runner-plans");
        let plan = tokio::fs::read(plans.join(format!("{attempt}.json")))
            .await
            .unwrap();
        let plan: Value = serde_json::from_slice(&plan).unwrap();
        let mut replacements = self.replacements.lock().await;
        replacements.push(plan.clone());
        if replacements.len() > 1 {
            self.jobs.start(plan).await;
        }
        Json(json!({})).into_response()
    }

    /// An environment ends with its last turn, or once the manager closes it.
    async fn finished(&self, attempt: &str) {
        loop {
            let closed =
                self.jobs.closed.load(Ordering::SeqCst) || self.jobs.deleted.load(Ordering::SeqCst);
            let running =
                self.jobs
                    .turns
                    .lock()
                    .await
                    .iter()
                    .enumerate()
                    .any(|(index, (plan, _, done))| {
                        plan["id"] == attempt && if index < 2 { !closed } else { !done }
                    });
            if !running {
                return;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
    }

    /// Calls a workspace tool through the channel a node gives its agents.
    async fn call(&self, manager: &str, plan: &Value, name: &str, arguments: Value) -> Value {
        let token = text(&plan["mcpEnv"], "CAIRN_MCP_RUN_TOKEN");
        let server = &plan["chat"]["codexConfig"]["mcp_servers"]["cairn_workspace"];
        let url = reqwest::Url::parse(text(server, "url")).unwrap();
        let call = json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": { "name": name, "arguments": arguments },
        });
        let forwarded = json!({
            "method": "POST",
            "path": url.path(),
            "headers": {
                "authorization": format!("Bearer {token}"),
                "content-type": "application/json",
                "accept": "application/json, text/event-stream",
                "mcp-protocol-version": "2025-11-25",
            },
            "body": call.to_string(),
        });
        let attempt = text(plan, "id");
        let url = format!("{manager}/internal/node-workspace/{attempt}/mcp");
        let response = self.post(url, forwarded).await;
        let status = response.status();
        let reply = response.text().await.unwrap();
        assert_eq!(status, StatusCode::OK, "{reply}");
        let reply: Value = serde_json::from_str(&reply).unwrap();
        assert!(reply["error"].is_null(), "{reply}");
        assert_ne!(reply["result"]["isError"], true, "{reply}");
        reply["result"]["structuredContent"].clone()
    }
}

/// Like `Fixture::until`, but says where the conversation stays when it never arrives.
async fn reach(
    fixture: &Fixture,
    run: &str,
    limit: Duration,
    condition: impl Fn(&Value) -> bool,
) -> Value {
    let arrived = fixture.until(run, condition);
    match tokio::time::timeout(limit, arrived).await {
        Ok(run) => run,
        Err(_) => panic!("{:#}", fixture.service.store.run(run).await.unwrap()),
    }
}

async fn serve_native_node(State(state): State<Arc<NativeNode>>, request: Request) -> Response {
    let path = request.uri().path().to_owned();
    if path.starts_with("/prepare/") {
        return Json(json!({})).into_response();
    }
    if path.ends_with("/resume-clock") {
        return Json(NativeNode::clock()).into_response();
    }

    let attempt = path.split('/').nth(2).unwrap_or_default().to_owned();
    if request.method() == "POST" && path == format!("/runs/{attempt}") {
        return state.start(&attempt, request).await;
    }
    let gone = state
        .replacements
        .lock()
        .await
        .first()
        .is_some_and(|plan| plan["id"] == attempt.as_str());
    if path.ends_with("/wait") {
        if gone {
            return Json(json!({ "StatusCode": 143, "PhysicalFinalized": true })).into_response();
        }
        state.finished(&attempt).await;
        return Json(json!({ "StatusCode": 0 })).into_response();
    }
    if gone && path.contains("/turn/") {
        if path.ends_with("/start") {
            state.start_polls.fetch_add(1, Ordering::SeqCst);
        }
        // What the native controller answers about an environment it retired.
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "error": "Execution environment is not active.",
                "code": "environment_turn_receipt_terminal",
            })),
        )
            .into_response();
    }
    serve_jobs_controller(State(state.jobs.clone()), request).await
}

#[tokio::test]
async fn a_scheduled_continuation_recovers_from_a_lost_start_long_before_the_cutoff() {
    let (mut fixture, jobs, local) = jobs_fixture(None).await;
    let node = NativeNode::enroll(&fixture, jobs.clone()).await;
    let execution = Router::new()
        .fallback(any(serve_native_node))
        .with_state(node.clone());
    let app = Router::new().nest(&format!("/internal/execution/{}", node.id), execution);
    let (transport, server) = common::serve_locally(app).await;
    common::reconfigure(&mut fixture.service, |config| config.public_url = transport).await;
    let service = fixture.service.clone();
    let agent = json!({
        "name": "Native",
        "access": { "backend": "native", "nodes": [node.id] },
    });
    let agent = service.agent_fixture(agent, None).await.unwrap();
    tokio::fs::write(jobs.root.join("fail-wakeup-startup"), "")
        .await
        .unwrap();

    let chat = cairn_installation::native::policy::CALLER
        .scope(Some(OWNER.into()), async {
            let chat = service
                .chat_create(json!({ "agentId": agent["id"] }))
                .await
                .unwrap();
            let chat = text(&chat, "id").to_owned();
            service
                .chat_send(&chat, message("Measure, then continue"))
                .await
                .unwrap();
            chat
        })
        .await;
    drop(service);
    fixture.start().await;
    let heartbeats = node.beat(fixture.url.clone());
    let run = fixture.chat_run(&chat).await;
    let ready = Duration::from_secs(20);
    reach(&fixture, &run, ready, |run| run["sessionId"].is_string()).await;
    let plan = jobs.turns.lock().await[0].0.clone();
    assert_eq!(plan["backend"], "native");
    let arguments = json!({ "name": "measurement", "command": "sleep 2" });
    let job = node.call(&fixture.url, &plan, "start_job", arguments).await;
    let wait = json!({
        "conditions": [{ "type": "job_finished", "jobId": job["jobId"] }],
        "timeoutSeconds": 55,
        "reason": "Await measurement",
    });
    node.call(&fixture.url, &plan, "wait_for", wait).await;
    tokio::fs::write(jobs.root.join("finish-provider"), "")
        .await
        .unwrap();

    let retry = reach(&fixture, &run, ready, |run| run["retry"]["attempt"] == 1).await;
    assert_eq!(retry["retry"]["cause"]["message"], STARTUP_TIMEOUT);
    eventually(
        Duration::from_secs(30),
        Duration::from_millis(50),
        async || (node.start_polls.load(Ordering::SeqCst) > 0).then_some(()),
    )
    .await;
    let cutoff = fixture.checkpoint(&run).await["nativeResume"]["deadline"]
        .as_i64()
        .unwrap();
    assert!(
        cutoff > now() + 600_000,
        "the environment had to last long enough to show an early end"
    );

    // The start is uncertain, so the next environment reads the saved session
    // before it sends anything. The allowance is twice the grace of the relay.
    eventually(
        Duration::from_secs(60),
        Duration::from_millis(50),
        async || (node.replacements.lock().await.len() > 1).then_some(()),
    )
    .await;
    let recovered = reach(&fixture, &run, ready, finished).await;
    assert_eq!(recovered["status"], RunStatus::Succeeded, "{recovered}");
    assert_eq!(recovered["summary"], "Background completion observed");
    let events = Value::from(fixture.events(&run, 500).await).to_string();
    assert!(
        events.contains("The execution environment stopped before the provider turn started."),
        "{events}"
    );

    let replacements = node.replacements.lock().await;
    assert_eq!(replacements.len(), 2);
    assert_eq!(jobs.turns.lock().await.len(), 3);
    for plan in replacements.iter() {
        assert!(plan["nativeRecoveryBeforeBootMs"].is_u64());
    }
    assert!(replacements[0]["chat"]["reconcileNativeInput"].is_null());
    assert_eq!(replacements[1]["chat"]["reconcileNativeInput"], true);
    drop(replacements);

    // The manager refuses connections while it exits, so the node leaves first.
    heartbeats.abort();
    if let Err(error) = heartbeats.await {
        assert!(
            error.is_cancelled(),
            "the manager refused the node: {error}"
        );
    }
    fixture.stop(false).await;
    server.abort();
    local.abort();
}
