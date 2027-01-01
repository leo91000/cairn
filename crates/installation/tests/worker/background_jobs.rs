//! Whole manager/runner-client journey; only the execution controller and provider are fixtures.
use super::*;
use cairn_installation::background_jobs::{
    DiskRecovery, Outcome, Registry,
    controller::TurnReceipt,
    protocol::{Event, Request as JobRequest},
};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[path = "recovered_start.rs"]
mod recovered_start;

const QUOTA_FAILURE: &str =
    "Usage limit reached for Antigravity. Check this account's quota or connect another account.";

/// What an environment reported for any Docker check that failed.
const INTERNAL: &str = "An internal error occurred. Check the server logs.";

const FOLLOW_UP_FAILURE: &str = "The follow-up turn failed.";

const REQUEST_WITHOUT_ANSWER: &str =
    "Environment request outcome is unknown; do not restart this job.";

const CODEX_ROUTING_FAILURE: &str = "workspace routing discovery timed out";

#[derive(Clone, Copy, PartialEq, Eq)]
enum ObservationInterruption {
    JobStatus,
    Activity,
}

struct JobsController {
    legacy: Arc<Controller>,
    root: PathBuf,
    jobs: tokio::sync::Mutex<Registry>,
    turns: tokio::sync::Mutex<Vec<(Value, Vec<Value>, bool)>>,
    turn_completed: tokio::sync::Notify,
    quota_wait_started: tokio::sync::Notify,
    activity: tokio::sync::Notify,
    /// A container the finished turn left running.
    containers: AtomicBool,
    /// How often the environment could not list its containers, once it fails.
    container_checks_failed: AtomicUsize,
    /// Requests that reached the node while it answered none.
    unanswered: AtomicUsize,
    observation_interruption: tokio::sync::Mutex<Option<ObservationInterruption>>,
    observation_interrupted: tokio::sync::Notify,
    disk_recovery_observed: tokio::sync::Notify,
    disconnect_activity: Option<tokio_util::sync::CancellationToken>,
    close_started: tokio::sync::Notify,
    hold_close: Option<tokio_util::sync::CancellationToken>,
    deadline: Option<DeadlineCase>,
    closed: AtomicBool,
    delete_requested: AtomicBool,
    deleted: AtomicBool,
    leases: AtomicUsize,
    receipt_requested: tokio::sync::Notify,
}

fn invalid_control_response() -> Response {
    (
        StatusCode::BAD_GATEWAY,
        Json(json!({
            "error": "Execution environment sent an invalid control frame.",
            "code": "environment_invalid_control_frame",
        })),
    )
        .into_response()
}

impl JobsController {
    fn codex_failure(&self) -> bool {
        self.root.join("fail-codex-routing").exists()
            || self.root.join("fail-codex-credits").exists()
    }

    fn turn_failure(&self, index: usize) -> Option<Value> {
        if index == 0 && self.root.join("fail-codex-credits").exists() {
            return Some(json!({
                "additionalDetails": null,
                "codexErrorInfo": "usageLimitExceeded",
                "message": "Your workspace is out of credits. Ask your workspace owner to refill in order to continue.",
                "misalignment": null,
            }));
        }
        if index == 0 && self.root.join("fail-claude-quota").exists() {
            return Some(json!({ "message": "Claude AI usage limit reached" }));
        }
        if self.root.join("fail-provider-quota").exists() {
            return Some(json!({ "message": QUOTA_FAILURE }));
        }
        if index == 1 && self.root.join("fail-follow-up").exists() {
            return Some(json!({ "message": FOLLOW_UP_FAILURE, "codexErrorInfo": "badRequest" }));
        }
        if index == 1 && self.root.join("fail-wakeup-startup").exists() {
            return Some(json!({
                "code": "cairn_startup_timeout",
                "recoveryPhase": "startup",
                "message": "Codex initialize request timed out.",
            }));
        }
        (index == 0 && self.root.join("fail-codex-routing").exists())
            .then(|| json!({ "message": CODEX_ROUTING_FAILURE, "codexErrorInfo": "other" }))
    }

    async fn start(self: &Arc<Self>, plan: Value) {
        let turn = text(&plan, "turnId").to_owned();
        let mut turns = self.turns.lock().await;
        if turns.iter().any(|(old, _, _)| old["turnId"] == turn) {
            return;
        }
        let index = turns.len();
        let output = if index == 1 && self.root.join("fail-wakeup-startup").exists() {
            String::new()
        } else {
            format!(
                "{}\n{}\n",
                json!({"type":"thread.started","thread_id":"fixture-session"}),
                json!({"type":"chat.delivered","messageId":plan["chat"]["execution"]["messageId"]})
            )
        };
        let packet = json!({"offset":1,"event":{"type":"output","stderr":false,"data":STANDARD.encode(output)}});
        turns.push((plan, vec![packet], false));
        drop(turns);
        let state = self.clone();
        tokio::spawn(async move {
            if index == 0 {
                while !state.root.join("finish-provider").exists()
                    && !state.closed.load(Ordering::SeqCst)
                {
                    if state.root.join("stopped-turn").exists() {
                        state.turns.lock().await[index].2 = true;
                        state.turn_completed.notify_waiters();
                        return;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
            let item = if index == 0 && state.root.join("propose-plan").exists() {
                json!({"id":"answer","type":"proposed_plan","text":"## Proposed plan"})
            } else {
                json!({"id":"answer","type":"agent_message","text":if index == 0 {"Background work started"} else {"Background completion observed"}})
            };
            let output = if let Some(error) = state.turn_failure(index) {
                format!("{}\n", json!({"type":"turn.failed","error":error}))
            } else {
                format!(
                    "{}\n{}\n",
                    json!({"type":"item.completed","item":item}),
                    json!({"type":"turn.completed","usage":{"input_tokens":1,"output_tokens":1}})
                )
            };
            let mut turns = state.turns.lock().await;
            turns[index].1.push(json!({"offset":2,"event":{"type":"output","stderr":false,"data":STANDARD.encode(output)}}));
            turns[index].2 = true;
            state.turn_completed.notify_waiters();
        });
    }
}

async fn serve_jobs_controller(
    State(state): State<Arc<JobsController>>,
    request: Request,
) -> Response {
    let path = request.uri().path().to_owned();
    if state.unreachable() {
        // A lost node never sends response headers.
        state.unanswered.fetch_add(1, Ordering::SeqCst);
        return std::future::pending().await;
    }
    if path.ends_with("/environment") {
        let bytes = axum::body::to_bytes(request.into_body(), 256 * 1024)
            .await
            .unwrap();
        let operation: JobRequest = serde_json::from_slice(&bytes).unwrap();
        let response = match operation {
            JobRequest::StartJob {
                request_id,
                name,
                command,
            } => {
                let job_id = state
                    .jobs
                    .lock()
                    .await
                    .start(&request_id, &name, &command)
                    .await
                    .unwrap();
                Event::JobStarted { request_id, job_id }
            }
            JobRequest::LookupJob {
                request_id,
                call_id,
            } => Event::JobLookup {
                request_id,
                job_id: state.jobs.lock().await.lookup(&call_id),
            },
            JobRequest::JobStatus { request_id, job_id } => {
                if state.codex_failure() {
                    // No observation is available before the manager fences this attempt.
                    state.activity.notify_one();
                    return std::future::pending().await;
                }
                if *state.observation_interruption.lock().await
                    == Some(ObservationInterruption::JobStatus)
                {
                    state.observation_interrupted.notify_one();
                    return StatusCode::GATEWAY_TIMEOUT.into_response();
                }
                let mut outcome = state.jobs.lock().await.status(&job_id).unwrap();
                if let Outcome::Finished {
                    receipt,
                    disk_recovery,
                    ..
                } = &mut outcome
                    && receipt
                        .log_tail
                        .contains("measurement-complete: No space left on device")
                {
                    *disk_recovery = Some(if state.root.join("pool-full").exists() {
                        DiskRecovery::PoolFull
                    } else if state.root.join("quota-applied").exists() {
                        DiskRecovery::QuotaApplied {
                            quota_bytes: 80 << 30,
                        }
                    } else {
                        std::fs::write(state.root.join("readback-pending"), "").unwrap();
                        state.disk_recovery_observed.notify_one();
                        DiskRecovery::Pending
                    });
                }
                Event::JobStatus {
                    request_id,
                    job_id,
                    outcome,
                }
            }
            JobRequest::Activity { request_id } => {
                if state.root.join("unstopped").exists() {
                    return (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({ "code": "environment_control_interrupted" })),
                    )
                        .into_response();
                }
                if state.root.join("readback-pending").exists()
                    && !state.root.join("quota-applied").exists()
                    && !state.root.join("pool-full").exists()
                {
                    // The native host has the reaped receipt but a frozen guest
                    // cannot report cgroup activity while the pool is protected.
                    return std::future::pending().await;
                }
                if *state.observation_interruption.lock().await
                    == Some(ObservationInterruption::Activity)
                {
                    state.observation_interrupted.notify_one();
                    return std::future::pending().await;
                }
                if let Some(disconnect) = &state.disconnect_activity {
                    use futures_util::StreamExt;

                    let disconnect = disconnect.clone();
                    state.activity.notify_one();
                    if state.deadline == Some(DeadlineCase::InvalidActivity) {
                        disconnect.cancelled().await;
                        return invalid_control_response();
                    }
                    if state.deadline == Some(DeadlineCase::GatewayDuringActivity) {
                        disconnect.cancelled().await;
                        return StatusCode::BAD_GATEWAY.into_response();
                    }
                    if state.deadline == Some(DeadlineCase::GatewayTimeoutDuringActivity) {
                        disconnect.cancelled().await;
                        return StatusCode::GATEWAY_TIMEOUT.into_response();
                    }
                    let header =
                        futures_util::stream::iter([Ok(axum::body::Bytes::from_static(b"{"))]);
                    let disconnected = futures_util::stream::once(async move {
                        disconnect.cancelled().await;
                        Err(std::io::Error::new(
                            std::io::ErrorKind::ConnectionReset,
                            "fixture disconnected",
                        ))
                    });
                    return Body::from_stream(header.chain(disconnected)).into_response();
                }
                let jobs = state.jobs.lock().await.active();
                if !jobs && state.root.join("docker-silent").exists() {
                    state.container_checks_failed.fetch_add(1, Ordering::SeqCst);
                    return Json(Event::Refused {
                        request_id,
                        message: INTERNAL.into(),
                    })
                    .into_response();
                }
                state.activity.notify_one();
                Event::Activity {
                    request_id,
                    jobs,
                    containers: state.containers.load(Ordering::SeqCst),
                    disk: None,
                }
            }
            JobRequest::ResumeTurn {
                request_id, plan, ..
            } => {
                state.start(plan).await;
                Event::Accepted { request_id }
            }
            JobRequest::PauseTurn { request_id, .. }
            | JobRequest::CancelTurn { request_id, .. } => Event::Refused {
                request_id,
                message: "The fixture does not run Antigravity turns.".into(),
            },
            JobRequest::Close { request_id } => {
                if let Some(hold) = &state.hold_close {
                    state.close_started.notify_one();
                    hold.cancelled().await;
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                state.jobs.lock().await.close().await.unwrap();
                state.closed.store(true, Ordering::SeqCst);
                if state.deadline == Some(DeadlineCase::InvalidClose) {
                    return invalid_control_response();
                }
                if state.deadline == Some(DeadlineCase::MalformedClose) {
                    return "{invalid".into_response();
                }
                if state.deadline == Some(DeadlineCase::UnexpectedCloseResponse) {
                    return Json(Event::Activity {
                        request_id,
                        jobs: false,
                        containers: false,
                        disk: None,
                    })
                    .into_response();
                }
                Event::Accepted { request_id }
            }
        };
        return Json(response).into_response();
    }
    if path.contains("/turn/") {
        let turn = path.split('/').nth(4).unwrap();
        let starting = path.ends_with("/start");
        // As on the native controller, hold a completion request until the
        // receipt is ready or the server's observation window expires.
        let response = async {
            loop {
                let completed = state.turn_completed.notified();
                if !starting && state.root.join("hold-codex-receipt").exists() {
                    state.receipt_requested.notify_one();
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    continue;
                }
                {
                    let turns = state.turns.lock().await;
                    let Some((index, (plan, _, done))) = turns
                        .iter()
                        .enumerate()
                        .find(|(_, (plan, _, _))| plan["turnId"] == turn)
                    else {
                        return StatusCode::ACCEPTED.into_response();
                    };
                    if starting {
                        return Json(json!({"offset":0})).into_response();
                    }
                    if *done {
                        if state.root.join("stopped-turn").exists() {
                            return fixture_turn_receipt(text(plan, "id"), turn, 143, 1);
                        }
                        return Json(TurnReceipt {
                            attempt_id: text(plan, "id").into(),
                            generation: "fixture-generation".into(),
                            turn_id: turn.into(),
                            code: i32::from(state.turn_failure(index).is_some()),
                            log_start: 0,
                            log_end: 2,
                        })
                        .into_response();
                    }
                }
                completed.await;
            }
        };
        return tokio::time::timeout(Duration::from_secs(20), response)
            .await
            .unwrap_or_else(|_| StatusCode::ACCEPTED.into_response());
    }
    if path.ends_with("/logs") {
        let offset = request
            .uri()
            .query()
            .and_then(|q| q.split('&').find_map(|p| p.strip_prefix("offset=")))
            .unwrap()
            .parse::<usize>()
            .unwrap();
        let index = state.turns.lock().await.len() - 1;
        let stream = futures_util::stream::unfold(
            (state, index, offset),
            |(state, index, offset)| async move {
                let frame = state.turns.lock().await[index].1.get(offset).cloned();
                let (frame, next) = match frame {
                    Some(frame) => (frame, offset + 1),
                    None => {
                        tokio::time::sleep(Duration::from_millis(30)).await;
                        (json!({"type":"heartbeat"}), offset)
                    }
                };
                Some((
                    Ok::<_, std::io::Error>(axum::body::Bytes::from(format!("{frame}\n"))),
                    (state, index, next),
                ))
            },
        );
        return Body::from_stream(stream).into_response();
    }
    if request.method() == "POST" && path.starts_with("/runs/") && path.split('/').count() == 3 {
        let attempt = path.split('/').nth(2).unwrap();
        if let Some((latest, _, _)) = state.turns.lock().await.last() {
            if latest["id"] == attempt {
                return Json(json!({})).into_response();
            }
            assert!(
                state.codex_failure()
                    || state.root.join("fail-claude-quota").exists()
                    || state.unanswered.load(Ordering::SeqCst) > 0,
                "Managed job continuation replaced its environment",
            );
            assert!(
                state.deleted.load(Ordering::SeqCst),
                "Provider retry admitted before fencing the previous environment",
            );
        }
        {
            let plan: Value = serde_json::from_slice(
                &tokio::fs::read(
                    state
                        .legacy
                        .data
                        .join("runner-plans")
                        .join(format!("{attempt}.json")),
                )
                .await
                .unwrap(),
            )
            .unwrap();
            state.legacy.plans.lock().await.push(plan.clone());
            state.start(plan).await;
        }
        return Json(json!({})).into_response();
    }
    if request.method() == "DELETE" && path.starts_with("/runs/") {
        let flush_failed = state.root.join("flush-failed").exists();
        if let Some(turn) = request
            .uri()
            .query()
            .and_then(|query| query.strip_prefix("turn="))
            && let Some((plan, _, false)) = state.turns.lock().await.last()
            && plan["chat"]["provider"] == "acp"
        {
            assert_eq!(plan["turnId"], turn);
            std::fs::write(state.root.join("stopped-turn"), turn).unwrap();
        }
        state.delete_requested.store(true, Ordering::SeqCst);
        state.jobs.lock().await.close().await.unwrap();
        state.deleted.store(true, Ordering::SeqCst);
        if flush_failed
            || matches!(
                state.deadline,
                Some(
                    DeadlineCase::FlushFailedOnDelete
                        | DeadlineCase::ShutdownDuringWaitWithFlushFailure
                )
            )
        {
            return Json(json!({ "StatusCode": 70, "FinalizationFailed": true })).into_response();
        }
        return Json(json!({})).into_response();
    }
    if path.ends_with("/wait") {
        if state.deleted.load(Ordering::SeqCst) && state.root.join("unstopped").exists() {
            return Json(json!({
                "StatusCode": 75,
                "TerminalReason": { "unstopped_process": 113 },
            }))
            .into_response();
        }
        let attempt = path.split('/').nth(2);
        let failed_attempt = state
            .turns
            .lock()
            .await
            .first()
            .is_some_and(|(plan, _, _)| {
                plan["id"].as_str() == attempt && state.turn_failure(0).is_some()
            });
        if failed_attempt {
            // The provider turn has a receipt, while its environment is still
            // alive. The full wait only finishes when the environment is closed.
            state.quota_wait_started.notify_one();
            while !state.deleted.load(Ordering::SeqCst) {
                if state.codex_failure()
                    && state.closed.load(Ordering::SeqCst)
                    && !state.root.join("hold-codex-close-exit").exists()
                {
                    let code = tokio::fs::read_to_string(state.root.join("codex-environment-exit"))
                        .await
                        .map_or(0, |text| text.parse::<i32>().unwrap());
                    return Json(json!({ "StatusCode": code })).into_response();
                }
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            return Json(json!({ "StatusCode": 143, "PhysicalFinalized": true })).into_response();
        }
    }
    if path.ends_with("/wait")
        && matches!(
            state.deadline,
            Some(DeadlineCase::FlushFailedOnWait | DeadlineCase::WaitingWithFlushFailure)
        )
        && state.deleted.load(Ordering::SeqCst)
    {
        return Json(json!({ "StatusCode": 70, "FinalizationFailed": true })).into_response();
    }
    if path.ends_with("/wait") && state.deadline == Some(DeadlineCase::OfflineAtDeadline) {
        return Json(json!({ "StatusCode": 143, "PhysicalFinalized": true })).into_response();
    }
    if path.ends_with("/wait") && state.deadline == Some(DeadlineCase::RetiredNativeCleanup) {
        return Json(json!({
            "StatusCode": 70,
            "FinalizationFailed": true,
            "NativeCleanup": {
                "attemptId": path.split('/').nth(2).unwrap(),
                "workloadFenced": true,
                "message": "The old cleanup receipt is stale.",
            },
        }))
        .into_response();
    }
    if request.method() == "POST" && path.ends_with("/lease") {
        state.leases.fetch_add(1, Ordering::SeqCst);
    }
    serve_controller(State(state.legacy.clone()), request).await
}

async fn workspace_call(plan: &Value, name: &str, args: Value, call: u64) -> Value {
    let home = plan["imports"]
        .as_array()
        .unwrap()
        .iter()
        .find(|import| import["target"] == "/home/node")
        .unwrap();
    let client = reqwest::Client::builder()
        .unix_socket(Path::new(text(home, "source")).join("cairn-mcp.sock"))
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap();
    let token = text(&plan["mcpEnv"], "CAIRN_MCP_RUN_TOKEN");
    let server = if plan["chat"]["provider"] == "acp" {
        let server = plan["chat"]["acpMcp"]
            .as_array()
            .unwrap()
            .iter()
            .find(|server| server["name"] == "cairn_workspace")
            .unwrap();
        assert_eq!(server["type"], "http");
        assert_eq!(server["headers"][0]["name"], "Authorization");
        assert!(server["headers"][0]["value"] == format!("Bearer {token}"));
        server
    } else {
        &plan["chat"]["codexConfig"]["mcp_servers"]["cairn_workspace"]
    };
    let response = client.post(text(server, "url"))
        .bearer_auth(token)
        .header("mcp-protocol-version","2025-11-25")
        .json(&json!({"jsonrpc":"2.0","id":call,"method":"tools/call","params":{"name":name,"arguments":args}})).send().await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    let reply: Value = response.json().await.unwrap();
    assert!(reply["error"].is_null(), "{reply}");
    assert_ne!(reply["result"]["isError"], true, "{reply}");
    reply["result"]["structuredContent"].clone()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DeadlineCase {
    Completed,
    DisconnectedDuringActivity,
    GatewayDuringActivity,
    GatewayTimeoutDuringActivity,
    InvalidActivity,
    InvalidClose,
    MalformedClose,
    UnexpectedCloseResponse,
    Waiting,
    FlushFailedOnDelete,
    FlushFailedOnWait,
    WaitingWithFlushFailure,
    RestartDuringFence,
    ShutdownDuringWait,
    ShutdownDuringWaitWithFlushFailure,
    OfflineAtDeadline,
    RetiredNativeCleanup,
}

async fn jobs_fixture(
    deadline: Option<DeadlineCase>,
) -> (Fixture, Arc<JobsController>, tokio::task::JoinHandle<()>) {
    let mut fixture = Fixture::with_concurrency(1).await;
    fixture.stop(false).await;
    if deadline.is_some() {
        fixture.clock = Some(FixtureClock::new(fixture.root.path()));
    }
    let service = fixture.service.clone();
    let mut account = serde_json::to_value(
        service
            .accounts
            .create(&service, Provider::Codex, "Background fixture")
            .await
            .unwrap(),
    )
    .unwrap();
    account["state"] = "ready".into();
    account["maxConcurrentRuns"] = 1.into();
    service
        .store
        .save_account_fixture(account.clone())
        .await
        .unwrap();
    codex_credentials(&service,text(&account,"id"),json!({"access_token":"synthetic","refresh_token":"synthetic-refresh","account_id":"job-journey"})).await;
    let state = Arc::new(JobsController {
        legacy: Arc::new(Controller::new(&fixture)),
        root: fixture.root.path().to_owned(),
        jobs: tokio::sync::Mutex::new(Registry::new(
            Path::new(env!("CARGO_BIN_EXE_cairn")),
            fixture.root.path(),
            cairn_installation::process::Environment::new(),
            cairn_installation::background_jobs::boot_ms().unwrap() + 60_000,
        )),
        turns: tokio::sync::Mutex::new(Vec::new()),
        turn_completed: tokio::sync::Notify::new(),
        quota_wait_started: tokio::sync::Notify::new(),
        activity: tokio::sync::Notify::new(),
        containers: AtomicBool::new(false),
        container_checks_failed: AtomicUsize::new(0),
        unanswered: AtomicUsize::new(0),
        observation_interruption: tokio::sync::Mutex::new(None),
        observation_interrupted: tokio::sync::Notify::new(),
        disk_recovery_observed: tokio::sync::Notify::new(),
        disconnect_activity: matches!(
            deadline,
            Some(
                DeadlineCase::DisconnectedDuringActivity
                    | DeadlineCase::GatewayDuringActivity
                    | DeadlineCase::GatewayTimeoutDuringActivity
                    | DeadlineCase::InvalidActivity
            )
        )
        .then(tokio_util::sync::CancellationToken::new),
        close_started: tokio::sync::Notify::new(),
        hold_close: matches!(
            deadline,
            Some(
                DeadlineCase::RestartDuringFence
                    | DeadlineCase::ShutdownDuringWait
                    | DeadlineCase::ShutdownDuringWaitWithFlushFailure
            )
        )
        .then(tokio_util::sync::CancellationToken::new),
        deadline,
        closed: AtomicBool::new(false),
        delete_requested: AtomicBool::new(false),
        deleted: AtomicBool::new(false),
        leases: AtomicUsize::new(0),
        receipt_requested: tokio::sync::Notify::new(),
    });
    drop(service);
    let app = Router::new()
        .route(
            "/runs/{attempt}/artifact",
            axum::routing::post(|| async { "# Fixture report" }),
        )
        .fallback(any(serve_jobs_controller))
        .with_state(state.clone());
    let server = fixture.serve_runner(app).await;
    cairn_installation::nodes::refresh_local(&fixture.service)
        .await
        .unwrap();
    (fixture, state, server)
}

#[tokio::test]
async fn managed_acp_queues_a_model_change_on_the_same_instance_and_session() {
    verify_managed_acp(false).await;
}

#[tokio::test]
async fn managed_acp_stops_the_delivered_turn_without_replaying_it() {
    verify_managed_acp(true).await;
}

async fn verify_managed_acp(stop: bool) {
    use sha2::{Digest, Sha256};

    let (mut fixture, state, server) = jobs_fixture(None).await;
    let service = fixture.service.clone();
    let program = state.root.join("acp-worker-fixture");
    let bytes = b"#!/bin/false\n";
    std::fs::write(&program, bytes).unwrap();
    let policy = json!({
        "allow": [],
        "local": [{
            "name": "Worker-fixture",
            "version": "1",
            "license": "MIT",
            "program": program,
            "sha256": format!("{:x}", Sha256::digest(bytes)),
            "args": ["literal"],
            "env": {},
            "keyEnv": "ACP_KEY",
            "models": ["first", "second"],
        }],
    });
    std::fs::write(
        service.config.data_dir.join("acp-policy.json"),
        policy.to_string(),
    )
    .unwrap();
    let profiles = Provider::Acp
        .driver()
        .api_key_providers(&service)
        .await
        .unwrap();
    let revision = text(&profiles[0], "id");
    let mut instances = Vec::new();
    for name in ["Other", "Selected"] {
        let account = service
            .accounts
            .connect_api_key(
                &service,
                Provider::Acp,
                name,
                revision,
                &format!("synthetic-acp-worker-{name}"),
                None,
            )
            .await
            .unwrap();
        instances.push(account.id);
    }

    let model = format!("{}/first", instances[1]);
    let agent = service
        .agent_fixture(
            json!({
                "name": "ACP fixture",
                "provider": "acp",
                "model": model,
                "reasoning": "",
                "access": {"sandbox": "yolo", "backend": "firecracker", "installation": false},
            }),
            None,
        )
        .await
        .unwrap();
    let chat = service
        .chat_create(json!({"agentId": agent["id"]}))
        .await
        .unwrap();
    let chat = text(&chat, "id");
    let first = message("Run a managed ACP turn");
    service.chat_send(chat, first.clone()).await.unwrap();
    fixture.start().await;
    let run = fixture.chat_run(chat).await;
    let running = fixture
        .until(&run, |run| run["sessionId"] == "fixture-session")
        .await;
    fixture.until_first_message_delivered(chat).await;
    let lease = service
        .accounts
        .lease(&service, &run)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lease.provider, Provider::Acp);
    assert_eq!(lease.account_id, instances[1]);
    assert_eq!(lease.model, model);
    assert_eq!(
        running["snapshot"]["nativeConfiguration"]["revision"],
        revision
    );

    let check_plan = |plan: &Value, message: &Value, model: &str| {
        let chat = &plan["chat"];
        assert_eq!(plan["backend"], "firecracker");
        assert_eq!(chat["sandbox"], "yolo");
        assert_eq!(chat["provider"], "acp");
        assert_eq!(chat["model"], model);
        assert_eq!(chat["execution"]["messageId"], message["id"]);
        assert_eq!(chat["nativeConfigurationRevision"], revision);
        assert_eq!(chat["acpProfile"], revision);
        let servers = chat["acpMcp"].as_array().unwrap();
        assert!(
            servers
                .iter()
                .any(|server| server["name"] == "cairn_workspace")
        );
        assert!(
            !servers
                .iter()
                .any(|server| server["name"] == "cairn_installation")
        );
        assert!(!plan.to_string().contains("synthetic-acp-worker-"));
    };
    let plan = state.turns.lock().await[0].0.clone();
    check_plan(&plan, &first, &model);
    assert!(plan["chat"]["sessionId"].is_null());

    if stop {
        let relay = common::relay_fixture::context(&service).await;
        fixture
            .stop_chat(&reqwest::Client::new(), chat, text(&relay, "value"))
            .await;
        let cancelled = fixture
            .until(&run, |run| run["status"] == "cancelled")
            .await;
        // A delivered prompt must never become eligible for one-click replay.
        assert_eq!(cancelled["resumeAvailable"], false);
        assert!(text(&cancelled, "error").contains("Send a new message"));
        assert_eq!(cancelled["sessionId"], "fixture-session");
        assert_eq!(
            std::fs::read_to_string(state.root.join("stopped-turn")).unwrap(),
            plan["turnId"]
        );
        assert_eq!(state.turns.lock().await.len(), 1);
    } else {
        // Keep the environment alive across turns through the actual workspace gateway.
        let job = workspace_call(
            &plan,
            "start_job",
            json!({
                "name": "ACP fixture",
                "command": "while [ ! -e finish-job ]; do sleep 0.05; done",
            }),
            71,
        )
        .await;
        assert!(job["jobId"].is_string());
        let mut refused = message("Change the instance");
        refused["model"] = format!("{}/second", instances[0]).into();
        let error = service.chat_send(chat, refused).await.unwrap_err();
        assert!(error.message.contains("change an ACP instance"));

        let next_model = format!("{}/second", instances[1]);
        let mut next = message("Continue on another model");
        next["mode"] = "queue".into();
        next["model"] = next_model.clone().into();
        service.chat_send(chat, next.clone()).await.unwrap();
        assert_eq!(state.turns.lock().await.len(), 1);
        std::fs::write(state.root.join("finish-provider"), []).unwrap();
        let completed = fixture
            .until(&run, |run| {
                run["status"] == "succeeded" && run["summary"] == "Background completion observed"
            })
            .await;
        assert_eq!(completed["sessionId"], "fixture-session");
        std::fs::write(state.root.join("finish-job"), []).unwrap();
        let turns = state.turns.lock().await;
        assert_eq!(turns.len(), 2);
        let resumed = &turns[1].0;
        check_plan(resumed, &next, &next_model);
        assert_eq!(resumed["id"], plan["id"]);
        assert_ne!(resumed["turnId"], plan["turnId"]);
        assert_eq!(resumed["chat"]["sessionId"], "fixture-session");
    }

    fixture.stop(false).await;
    server.abort();
}

#[tokio::test]
async fn managed_worker_records_the_artifact_published_during_the_turn() {
    let (mut fixture, state, server) = jobs_fixture(None).await;
    let chat = fixture.start_chat(message("Publish a report")).await;
    fixture.start().await;
    let run = fixture.chat_run(&chat).await;
    fixture
        .until(&run, |run| run["sessionId"] == "fixture-session")
        .await;

    let plan = state.turns.lock().await[0].0.clone();
    let report = workspace_call(
        &plan,
        "publish_artifact",
        json!({
            "path": "/tmp/report.md",
            "title": "Fixture report",
            "key": "report",
        }),
        71,
    )
    .await;
    let artifact_id = report["id"].as_str().unwrap();
    tokio::fs::write(state.root.join("finish-provider"), "")
        .await
        .unwrap();
    let completed = fixture.until_finished(&run).await;
    assert_eq!(completed["status"], RunStatus::Succeeded, "{completed}");
    let events = fixture.events(&run, 500).await;
    assert!(
        events
            .iter()
            .any(|event| event["type"] == "artifact" && event["payload"]["id"] == artifact_id)
    );
    fixture.stop(false).await;
    server.abort();
}

#[tokio::test]
async fn managed_turn_quota_failure_exhausts_the_account_without_replaying() {
    verify_managed_turn_quota_failure(false).await;
}

#[tokio::test]
async fn managed_turn_quota_exhaustion_survives_manager_restart() {
    verify_managed_turn_quota_failure(true).await;
}

async fn verify_managed_turn_quota_failure(restart: bool) {
    let (mut fixture, state, server) = jobs_fixture(None).await;
    common::reconfigure(&mut fixture.service, |config| {
        config.antigravity_bin = common::fixture("antigravity.mjs");
    })
    .await;
    let service = fixture.service.clone();
    let account = service
        .accounts
        .connect_api_key(
            &service,
            Provider::Antigravity,
            "Antigravity fixture",
            "gemini",
            "synthetic-gemini-key-never-a-real-credential",
            None,
        )
        .await
        .unwrap();
    let model = "gemini-4-neon";
    let agent = service
        .agent_fixture(
            json!({
                "name": "Antigravity fixture",
                "provider": "antigravity",
                "model": model,
                "access": {"sandbox": "yolo", "backend": "firecracker"},
            }),
            None,
        )
        .await
        .unwrap();
    let chat = service
        .chat_create(json!({"agentId":agent["id"]}))
        .await
        .unwrap();
    let chat = text(&chat, "id");
    service
        .chat_send(chat, message("Run a managed turn"))
        .await
        .unwrap();
    fixture.start().await;
    let run = fixture.chat_run(chat).await;
    let running = fixture
        .until(&run, |run| run["sessionId"] == "fixture-session")
        .await;
    assert!(state.turns.lock().await[0].0["turnId"].is_string());
    tokio::fs::write(state.root.join("fail-provider-quota"), "")
        .await
        .unwrap();
    tokio::fs::write(state.root.join("finish-provider"), "")
        .await
        .unwrap();

    if restart {
        tokio::time::timeout(Duration::from_secs(15), state.quota_wait_started.notified())
            .await
            .unwrap();
        assert_eq!(fixture.checkpoint(&run).await["lastError"], QUOTA_FAILURE);
        fixture.stop(true).await;
        fixture.start().await;
    }

    let failed = fixture.until_finished(&run).await;
    assert_eq!(failed["status"], RunStatus::Failed);
    assert_eq!(failed["error"], QUOTA_FAILURE);
    assert_eq!(failed["sessionId"], running["sessionId"]);
    assert_eq!(failed["workspace"], running["workspace"]);
    assert_eq!(failed["resumeAvailable"], true);
    eventually(
        Duration::from_secs(15),
        Duration::from_millis(30),
        async || {
            let released = service
                .accounts
                .lease(&service, &run)
                .await
                .unwrap()
                .is_none();
            (released && state.deleted.load(Ordering::SeqCst)).then_some(())
        },
    )
    .await;
    assert_eq!(state.turns.lock().await.len(), 1);
    let account = service
        .accounts
        .account(&service, &account.id)
        .await
        .unwrap();
    let exhaustion = account
        .exhausted
        .expect("the failed turn must exhaust its account");
    assert_eq!(exhaustion.model, model);
    let next = service
        .accounts
        .acquire(&service, &id(), Provider::Antigravity, model)
        .await
        .unwrap_err();
    assert!(next.is_conflict(), "{next:?}");
    fixture.stop(false).await;
    server.abort();
}

#[tokio::test]
async fn managed_codex_workspace_credits_switch_accounts_and_preserve_the_turn() {
    verify_codex_credit_switch(false).await;
}

#[tokio::test]
async fn managed_codex_workspace_credits_manual_resume_prefers_another_eligible_account() {
    verify_codex_credit_switch(true).await;
}

async fn verify_codex_credit_switch(manual: bool) {
    let (mut fixture, state, server) = jobs_fixture(None).await;
    let usage = state.root.join("usage.json");
    tokio::fs::write(&usage, "{}").await.unwrap();
    let chat = fixture.start_chat(message("Start a managed turn")).await;
    fixture.start().await;
    let run = fixture.chat_run(&chat).await;
    let running = fixture
        .until(&run, |run| run["sessionId"] == "fixture-session")
        .await;
    let service = fixture.service.clone();
    let mut backup = serde_json::to_value(
        service
            .accounts
            .create(&service, Provider::Codex, "Backup")
            .await
            .unwrap(),
    )
    .unwrap();
    let limits = |allowed: bool, used: u64| {
        json!({
            "ordinaryUsageAllowed": allowed,
            "rateLimits": {
                "limitId": "codex",
                "secondary": { "usedPercent": used, "windowDurationMins": 10080 },
            },
        })
    };
    backup["state"] = "ready".into();
    backup["usage"] = accounts::codex::normalize(&limits(true, 51));
    let backup_id = text(&backup, "id").to_owned();
    service.store.save_account_fixture(backup).await.unwrap();
    codex_credentials(
        &service,
        &backup_id,
        json!({
            "access_token": "synthetic",
            "refresh_token": "synthetic-refresh",
            "account_id": "job-backup",
        }),
    )
    .await;

    if manual {
        // An unclean exit must not replay automatically.
        tokio::fs::write(state.root.join("codex-environment-exit"), "143")
            .await
            .unwrap();
    }
    let mut exhausted = limits(false, 100);
    let monitor = if manual {
        None
    } else {
        let path = state.root.join("usage.sock");
        exhausted["fixtureUsageGate"] = json!(path);
        Some(tokio::net::UnixListener::bind(path).unwrap())
    };
    tokio::fs::write(&usage, json!({ "job-journey": exhausted }).to_string())
        .await
        .unwrap();
    tokio::fs::write(state.root.join("fail-codex-credits"), "")
        .await
        .unwrap();
    tokio::fs::write(state.root.join("finish-provider"), "")
        .await
        .unwrap();
    if manual {
        let failed = fixture.until_finished(&run).await;
        assert_eq!(failed["status"], RunStatus::Failed);
        fixture.until_worker_quiescent().await;
        // A failure saved by an older worker left this account eligible.
        let mut previous = service
            .store
            .account_fixture(text(&running, "accountId"))
            .await
            .unwrap()
            .unwrap();
        previous["exhausted"] = Value::Null;
        previous["usage"] = accounts::codex::normalize(&limits(true, 1));
        service.store.save_account_fixture(previous).await.unwrap();
        service.worker.resume(&service, &run).await.unwrap();
    }
    let completed = fixture.until_finished(&run).await;
    assert_eq!(
        completed["status"],
        RunStatus::Succeeded,
        "{}",
        completed["error"]
    );
    assert_eq!(completed["accountId"], backup_id);
    assert_eq!(completed["sessionId"], running["sessionId"]);
    assert_eq!(completed["workspace"], running["workspace"]);
    if let Some(monitor) = monitor {
        // The backup completed before this refresh could return.
        use tokio::io::AsyncWriteExt;
        let (mut socket, _) = tokio::time::timeout(Duration::from_secs(5), monitor.accept())
            .await
            .unwrap()
            .unwrap();
        socket.write_all(&[1]).await.unwrap();
        eventually(
            Duration::from_secs(5),
            Duration::from_millis(30),
            async || {
                let account = service
                    .accounts
                    .account(&service, text(&running, "accountId"))
                    .await
                    .unwrap();
                (!account.usage().allowed).then_some(())
            },
        )
        .await;
    }
    let original = service
        .accounts
        .account(&service, text(&running, "accountId"))
        .await
        .unwrap();
    if manual {
        assert!(original.exhausted.is_none());
    } else {
        assert!(original.exhausted.is_some());
        assert!(
            !original.usage().allowed,
            "the failed account must be refreshed immediately"
        );
    }

    let turns = state.turns.lock().await;
    assert_eq!(turns.len(), 2);
    assert_ne!(turns[0].0["id"], turns[1].0["id"]);
    assert_eq!(turns[1].0["chat"]["sessionId"], running["sessionId"]);
    assert_eq!(turns[1].0["runId"], run);
    assert_eq!(turns[1].0["resumeWorkspace"], true);
    drop(turns);
    fixture.stop(false).await;
    server.abort();
}

#[tokio::test]
async fn a_codex_turn_without_usage_left_continues_on_the_fallback() {
    verify_fallback_during_a_turn(
        Provider::Codex,
        Provider::Claude,
        "fail-codex-credits",
        true,
    )
    .await;
}

#[tokio::test]
async fn a_claude_turn_without_usage_left_continues_on_the_fallback() {
    verify_fallback_during_a_turn(Provider::Claude, Provider::Codex, "fail-claude-quota", true)
        .await;
}

#[tokio::test]
async fn a_turn_stopped_in_a_live_environment_says_why_its_fallback_cannot_run() {
    verify_fallback_during_a_turn(
        Provider::Claude,
        Provider::Codex,
        "fail-claude-quota",
        false,
    )
    .await;
}

async fn verify_fallback_during_a_turn(
    first: Provider,
    second: Provider,
    failure: &str,
    available: bool,
) {
    let (mut fixture, state, server) = jobs_fixture(None).await;
    tokio::fs::write(state.root.join("usage.json"), "{}")
        .await
        .unwrap();
    let service = fixture.service.clone();
    claude_account(&service, 1).await;
    let agent = service
        .agent_fixture(
            json!({
                "name": "Covered agent",
                "provider": first.as_str(),
                "access": { "sandbox": "yolo", "backend": "firecracker" },
                "fallback": { "provider": second.as_str() },
            }),
            None,
        )
        .await
        .unwrap();
    let chat = service
        .chat_create(json!({ "agentId": agent["id"] }))
        .await
        .unwrap();
    let chat = text(&chat, "id");
    service
        .chat_send(chat, message("Finish this whatever happens"))
        .await
        .unwrap();
    fixture.start().await;
    let run = fixture.chat_run(chat).await;
    let running = fixture
        .until(&run, |run| run["sessionId"] == "fixture-session")
        .await;
    assert_eq!(running["snapshot"]["agent"]["provider"], first.as_str());

    if !available {
        for mut account in service.store.account_fixtures().await.unwrap() {
            if account["provider"] == second.as_str() {
                account["enabled"] = false.into();
                service.store.save_account_fixture(account).await.unwrap();
            }
        }
    }
    tokio::fs::write(state.root.join(failure), "")
        .await
        .unwrap();
    tokio::fs::write(state.root.join("finish-provider"), "")
        .await
        .unwrap();
    let completed = fixture.until_finished(&run).await;
    if !available {
        assert_eq!(completed["error"], "Claude AI usage limit reached");
        let refusal = format!(
            "The fallback, {}, is not available either: no account signed in and active.",
            second.label()
        );
        let events = fixture.events(&run, 500).await;
        let logged = events
            .iter()
            .filter(|event| event["type"] == "status" && event["text"] == refusal);
        assert_eq!(logged.count(), 1, "{events:#?}");
        assert_eq!(completed["snapshot"]["agent"]["provider"], first.as_str());
        fixture.stop(false).await;
        server.abort();
        return;
    }
    assert_eq!(
        completed["status"],
        RunStatus::Succeeded,
        "{}",
        completed["error"]
    );
    assert_eq!(completed["snapshot"]["agent"]["provider"], second.as_str());
    assert_eq!(
        completed["chatExecution"]["messageId"],
        running["chatExecution"]["messageId"]
    );

    let detail = service.chat_detail(chat).await.unwrap();
    assert_eq!(detail["fallback"]["provider"], first.as_str());
    assert_eq!(detail["fallback"]["reason"], "usage");
    assert_eq!(detail["messages"].as_array().unwrap().len(), 1);

    let events = fixture.events(&run, 500).await;
    let status = |text: &str| {
        events
            .iter()
            .filter(|event| event["type"] == "status" && event["text"] == text)
            .collect::<Vec<_>>()
    };
    let switched = format!(
        "{}: usage limit reached. Switching to the agent's fallback, {}.",
        first.label(),
        second.label()
    );
    assert_eq!(status(&switched).len(), 1, "{events:#?}");
    let turn = &running["chatExecution"]["messageId"];
    let marks = events
        .iter()
        .filter(|event| event["payload"]["switchedTurnId"] == *turn)
        .count();
    assert_eq!(marks, 2, "{events:#?}");
    // Codex parks the turn before it moves. Claude Code ends it in its live environment:
    // rules, plugins and delegating tasks read this stop as the same turn going on.
    let stopped = status("cancelled");
    assert_eq!(
        stopped.len(),
        usize::from(first == Provider::Claude),
        "{events:#?}"
    );
    assert!(stopped.iter().all(|event| {
        event["payload"]["switchedTurnId"] == running["chatExecution"]["messageId"]
    }));
    assert!(status("failed").is_empty(), "{events:#?}");

    let turns = state.turns.lock().await;
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[1].0["chat"]["provider"], second.as_str());
    assert!(turns[1].0["chat"]["sessionId"].is_null());
    assert_eq!(turns[1].0["resumeWorkspace"], true);
    drop(turns);
    fixture.stop(false).await;
    server.abort();
}

#[tokio::test]
async fn managed_codex_workspace_credits_wait_only_until_the_original_deadline() {
    let (mut fixture, state, server) = jobs_fixture(None).await;
    fixture.clock = Some(FixtureClock::new(fixture.root.path()));
    let service = &fixture.service;
    let agent = service
        .agent_fixture(
            json!({
                "name": "Time-limited Codex",
                "provider": "codex",
                "timeoutMinutes": 1,
                "access": { "sandbox": "yolo", "backend": "firecracker" },
            }),
            None,
        )
        .await
        .unwrap();
    let chat = service
        .chat_create(json!({ "agentId": agent["id"] }))
        .await
        .unwrap();
    let chat = text(&chat, "id");
    service
        .chat_send(chat, message("Start a timed turn"))
        .await
        .unwrap();
    fixture.start().await;
    let run = fixture.chat_run(chat).await;
    fixture
        .until(&run, |run| run["sessionId"] == "fixture-session")
        .await;
    tokio::fs::write(state.root.join("fail-codex-credits"), "")
        .await
        .unwrap();
    tokio::fs::write(state.root.join("finish-provider"), "")
        .await
        .unwrap();
    let waiting = fixture
        .until(&run, |run| {
            finished(run)
                || (run["status"] == "queued"
                    && run["recoveryPending"] != true
                    && text(run, "accountWaitReason").contains("available usage"))
        })
        .await;
    assert_eq!(waiting["status"], RunStatus::Queued);
    assert!(waiting["retry"].is_null());
    fixture.clock.as_mut().unwrap().advance(60_001);
    let expired = fixture.until_finished(&run).await;
    assert_eq!(expired["status"], RunStatus::Failed);
    assert_eq!(expired["error"], "Run exceeded its time limit.");
    assert_eq!(state.turns.lock().await.len(), 1);
    fixture.stop(false).await;
    server.abort();
}

#[tokio::test]
async fn managed_codex_routing_retry_fences_jobs_and_reuses_the_session() {
    verify_managed_codex_routing_retry(None).await;
}

#[tokio::test]
async fn managed_codex_routing_retry_observes_close_after_graceful_restart() {
    verify_managed_codex_routing_retry(Some(ManagedRetryRestart::Graceful)).await;
}

#[tokio::test]
async fn managed_codex_routing_retry_observes_close_after_manager_crash() {
    verify_managed_codex_routing_retry(Some(ManagedRetryRestart::Crash)).await;
}

#[tokio::test]
async fn managed_codex_routing_retry_reads_a_pending_receipt_after_restart() {
    verify_managed_codex_routing_retry(Some(ManagedRetryRestart::BeforeReceipt)).await;
}

#[tokio::test]
async fn managed_codex_routing_retry_reads_a_pending_receipt_after_manager_crash() {
    verify_managed_codex_routing_retry(Some(ManagedRetryRestart::CrashBeforeReceipt)).await;
}

#[tokio::test]
async fn a_live_codex_failure_fences_the_guest_when_no_turn_receipt_arrives() {
    let (mut fixture, state, server) = jobs_fixture(None).await;
    tokio::fs::write(state.root.join("hold-codex-receipt"), "")
        .await
        .unwrap();
    tokio::fs::write(state.root.join("fail-codex-routing"), "")
        .await
        .unwrap();
    let chat = fixture.start_chat(message("Start the managed turn")).await;
    fixture.start().await;
    let run = fixture.chat_run(&chat).await;
    let running = fixture
        .until(&run, |run| run["sessionId"].is_string())
        .await;
    tokio::fs::write(state.root.join("finish-provider"), "")
        .await
        .unwrap();

    let failed = tokio::time::timeout(Duration::from_secs(40), fixture.until_finished(&run))
        .await
        .unwrap();
    assert_eq!(failed["status"], RunStatus::Failed);
    assert_eq!(failed["error"], CODEX_ROUTING_FAILURE);
    assert_eq!(failed["sessionId"], running["sessionId"]);
    assert_eq!(failed["workspace"], running["workspace"]);
    assert!(failed["retry"].is_null());
    assert!(state.deleted.load(Ordering::SeqCst));
    assert_eq!(state.turns.lock().await.len(), 1);
    fixture.stop(false).await;
    server.abort();
}

#[tokio::test]
async fn a_manager_crash_stops_a_managed_codex_turn_without_a_recorded_failure() {
    let (mut fixture, state, server) = jobs_fixture(None).await;
    tokio::fs::write(state.root.join("hold-codex-receipt"), "")
        .await
        .unwrap();
    let chat = fixture.start_chat(message("Start the managed turn")).await;
    fixture.start().await;
    let run = fixture.chat_run(&chat).await;
    fixture
        .until(&run, |run| run["sessionId"].is_string())
        .await;
    tokio::time::timeout(Duration::from_secs(5), state.receipt_requested.notified())
        .await
        .unwrap();
    assert_ne!(fixture.checkpoint(&run).await["providerFailed"], true);

    fixture.stop(true).await;
    eventually(
        Duration::from_secs(10),
        Duration::from_millis(20),
        async || state.deleted.load(Ordering::SeqCst).then_some(()),
    )
    .await;
    server.abort();
}

enum ManagedRetryRestart {
    Graceful,
    Crash,
    BeforeReceipt,
    CrashBeforeReceipt,
}

async fn verify_managed_codex_routing_retry(restart: Option<ManagedRetryRestart>) {
    let (mut fixture, state, server) = jobs_fixture(None).await;
    let service = fixture.service.clone();
    let held_exit = state.root.join("hold-codex-close-exit");
    let held_receipt = state.root.join("hold-codex-receipt");
    let before_receipt = matches!(
        restart,
        Some(ManagedRetryRestart::BeforeReceipt | ManagedRetryRestart::CrashBeforeReceipt)
    );
    if restart.is_some() {
        tokio::fs::write(&held_exit, "").await.unwrap();
    }
    if before_receipt {
        tokio::fs::write(&held_receipt, "").await.unwrap();
    }
    let chat = fixture.start_chat(message("Start a managed job")).await;
    fixture.start().await;
    let run = fixture.chat_run(&chat).await;
    let running = fixture
        .until(&run, |run| run["sessionId"] == "fixture-session")
        .await;
    let plan = state.turns.lock().await[0].0.clone();
    assert!(plan["turnId"].is_string());
    tokio::fs::write(state.root.join("fail-codex-routing"), "")
        .await
        .unwrap();
    let job = workspace_call(
        &plan,
        "start_job",
        json!({"name":"unfinished","command":"while true; do sleep 0.05; done"}),
        71,
    )
    .await;
    let job = text(&job, "jobId").to_owned();
    tokio::time::timeout(Duration::from_secs(5), state.activity.notified())
        .await
        .unwrap();
    if before_receipt {
        tokio::time::timeout(Duration::from_secs(5), state.receipt_requested.notified())
            .await
            .unwrap();
    }
    tokio::fs::write(state.root.join("finish-provider"), "")
        .await
        .unwrap();

    if let Some(restart) = restart {
        eventually(
            Duration::from_secs(15),
            Duration::from_millis(20),
            async || {
                if before_receipt {
                    (fixture.checkpoint(&run).await["providerFailed"] == true).then_some(())
                } else {
                    state.closed.load(Ordering::SeqCst).then_some(())
                }
            },
        )
        .await;
        fixture
            .stop(matches!(
                restart,
                ManagedRetryRestart::Crash | ManagedRetryRestart::CrashBeforeReceipt
            ))
            .await;
        assert!(!state.delete_requested.load(Ordering::SeqCst));
        if before_receipt {
            tokio::fs::remove_file(held_receipt).await.unwrap();
        }
        let previous_leases = state.leases.load(Ordering::SeqCst);
        fixture.start().await;
        eventually(
            Duration::from_secs(10),
            Duration::from_millis(20),
            async || (state.leases.load(Ordering::SeqCst) > previous_leases).then_some(()),
        )
        .await;
        assert!(!state.delete_requested.load(Ordering::SeqCst));
        tokio::fs::remove_file(held_exit).await.unwrap();
    }

    let retry = fixture
        .until(&run, |run| run["retry"]["attempt"] == 1)
        .await;
    assert_eq!(retry["retry"]["cause"]["message"], CODEX_ROUTING_FAILURE);
    eventually(
        Duration::from_secs(3),
        Duration::from_millis(20),
        async || {
            let job = job.clone();
            let outcome: Option<String> = service
                .store
                .read(move |db| {
                    let outcome = db.0.query_row(
                        "SELECT json_extract(outcome,'$.state') FROM background_jobs WHERE job_id=?",
                        [job],
                        |row| row.get(0),
                    )?;
                    Ok(outcome)
                })
                .await
                .unwrap();
            (state.deleted.load(Ordering::SeqCst) && outcome.as_deref() == Some("unknown"))
                .then_some(())
        },
    )
    .await;
    let completed = fixture
        .until(&run, |run| {
            run["summary"] == "Background completion observed"
        })
        .await;
    assert_eq!(completed["status"], RunStatus::Succeeded);
    assert_eq!(completed["sessionId"], running["sessionId"]);
    assert_eq!(completed["workspace"], running["workspace"]);
    let turns = state.turns.lock().await;
    assert_eq!(turns.len(), 2);
    assert_ne!(turns[0].0["id"], turns[1].0["id"]);
    let replacement = &turns[1].0;
    assert_eq!(replacement["chat"]["sessionId"], running["sessionId"]);
    assert_eq!(replacement["resumeWorkspace"], true);
    assert_eq!(replacement["runId"], run);
    assert_eq!(replacement["storage"]["owner"], run);
    assert_eq!(replacement["cwd"], turns[0].0["cwd"]);
    drop(turns);

    fixture.stop(false).await;
    server.abort();
}

#[tokio::test]
async fn a_failed_workspace_close_withdraws_the_scheduled_codex_retry() {
    verify_codex_close_failure(
        Some(DeadlineCase::FlushFailedOnDelete),
        None,
        "filesystem",
        Some(1),
    )
    .await;
}

#[tokio::test]
async fn an_unclean_environment_exit_prevents_the_codex_retry() {
    for exit in [1, 143] {
        verify_codex_close_failure(None, Some(exit), CODEX_ROUTING_FAILURE, None).await;
    }
}

async fn verify_codex_close_failure(
    deadline: Option<DeadlineCase>,
    exit: Option<i32>,
    expected_error: &str,
    reserved_retry: Option<u64>,
) {
    let (mut fixture, state, server) = jobs_fixture(deadline).await;
    let chat = fixture.start_chat(message("Start a managed turn")).await;
    fixture.start().await;
    let run = fixture.chat_run(&chat).await;
    fixture
        .until(&run, |run| run["sessionId"] == "fixture-session")
        .await;
    tokio::fs::write(state.root.join("fail-codex-routing"), "")
        .await
        .unwrap();
    if let Some(code) = exit {
        tokio::fs::write(state.root.join("codex-environment-exit"), code.to_string())
            .await
            .unwrap();
    }
    tokio::fs::write(state.root.join("finish-provider"), "")
        .await
        .unwrap();

    let failed = fixture.until_finished(&run).await;
    assert_eq!(failed["status"], RunStatus::Failed);
    assert!(text(&failed, "error").contains(expected_error), "{failed}");
    assert_eq!(failed["retry"]["attempt"].as_u64(), reserved_retry);
    assert!(failed["retry"]["nextAttemptAt"].is_null());
    assert!(state.deleted.load(Ordering::SeqCst));
    assert!(state.closed.load(Ordering::SeqCst));
    assert_eq!(state.turns.lock().await.len(), 1);

    fixture.stop(false).await;
    server.abort();
}

#[tokio::test]
async fn managed_job_wait_releases_account_and_resumes_the_same_environment() {
    verify_managed_job_wait(None, false).await;
}

#[tokio::test]
async fn claude_without_a_terminal_frame_stops_before_resuming_its_job_wait() {
    let mut fixture = Fixture::new().await;
    fixture.stop(false).await;
    fixture.clock = Some(FixtureClock::new(fixture.root.path()));
    let service = fixture.service.clone();
    claude_account(&service, 1).await;
    fixture.start().await;

    let mut sent = message("fixture:blocked-wait");
    sent["provider"] = "claude".into();
    sent["model"] = "sonnet".into();
    let turn = text(&sent, "id").to_owned();
    let chat = fixture.start_chat(sent).await;
    let run = fixture.chat_run(&chat).await;
    let active = fixture
        .until(&run, |run| {
            run["status"] == RunStatus::Running
                && run["sessionId"].is_string()
                && run["workspace"].is_string()
        })
        .await;
    fixture.until_first_message_delivered(&chat).await;

    // The local provider fixture has no managed-job controller. Store the same
    // durable wait and receipt that a controller would leave for this run.
    let (wake, job) = (id(), id());
    let created = now();
    let wakeup = serde_json::from_value(json!({
        "id": wake, "messageId": turn, "reason": "Await measurement", "seconds": 1_800,
        "createdAt": created, "wakeAt": created + 1_800_000,
        "condition": { "type": "job_finished", "jobId": job },
    }))
    .unwrap();
    let waiting_chat = chat.clone();
    service
        .store
        .transaction(move |db| db.save_wakeup(&waiting_chat, Some(&wakeup)))
        .await
        .unwrap();

    tokio::fs::write(
        Path::new(text(&active, "workspace")).join("finish-provider-reply"),
        "",
    )
    .await
    .unwrap();
    eventually(
        WORKER_FIXTURE_TIMEOUT,
        Duration::from_millis(30),
        async || {
            let run = run.clone();
            service
                .store
                .read(move |db| {
                    let events = db.event_page(&run, 0, 100)?;
                    assert!(!events.iter().any(|event| matches!(
                        event.kind,
                        cairn_contracts::EventKind::TurnCompleted
                            | cairn_contracts::EventKind::TurnFailed
                    )));
                    Ok(events.iter().any(|event| {
                        event.kind == cairn_contracts::EventKind::ItemCompleted
                            && event.payload.as_ref().is_some_and(|payload| {
                                payload
                                    .get()
                                    .contains("The measurement finished and its checks passed.")
                            })
                    }))
                })
                .await
                .unwrap()
                .then_some(())
        },
    )
    .await;

    let (receipt_run, receipt_job) = (run.clone(), job.clone());
    service
        .store
        .transaction(move |db| {
            let outcome = json!({
                "state": "finished", "receiptObservedAt": now(),
                "receipt": {
                    "exitCode": 0, "elapsedMs": 500, "stopped": false, "timedOut": false,
                    "logTail": "measurement-complete", "logTruncated": false,
                },
            });
            db.0.execute(
                "INSERT INTO background_jobs VALUES(?,?,'fixture-attempt',?,'fixture',?)",
                rusqlite::params![id(), receipt_run, receipt_job, outcome.to_string()],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    assert_eq!(
        service.chat_detail(&chat).await.unwrap()["waitResume"]["state"],
        "waiting_for_turn"
    );
    fixture.clock.as_mut().unwrap().advance(11 * 60_000);
    let relay = common::relay_fixture::context(&service).await;
    let token = text(&relay, "value");
    let client = reqwest::Client::new();
    let chat_url = format!("{}/api/chats/{chat}", fixture.url);
    let wait_state = async |expected: &str| {
        eventually(
            WORKER_FIXTURE_TIMEOUT,
            Duration::from_millis(30),
            async || {
                let detail: Value = client
                    .get(&chat_url)
                    .header("x-test-relay-token", token)
                    .send()
                    .await
                    .unwrap()
                    .error_for_status()
                    .unwrap()
                    .json()
                    .await
                    .unwrap();
                (detail["waitResume"]["state"] == expected).then_some(())
            },
        )
        .await;
    };
    let resume = || {
        client
            .post(format!("{chat_url}/wait/resume"))
            .header("x-test-relay-token", token)
            .json(&json!({ "wakeupId": wake }))
    };
    wait_state("blocked").await;

    // A real partial input stream can begin after the client reads "blocked".
    let workspace = Path::new(text(&active, "workspace"));
    tokio::fs::write(workspace.join("start-provider-tool-input"), "")
        .await
        .unwrap();
    fixture
        .until(&run, |run| run["providerUnfinishedTools"]["active"] == true)
        .await;
    wait_state("waiting_for_turn").await;
    let refused = resume().send().await.unwrap();
    assert_eq!(refused.status(), StatusCode::CONFLICT);
    assert!(service.store.run(&run).await.unwrap()["cancelRequestedAt"].is_null());
    tokio::fs::write(workspace.join("stop-provider-tool-input"), "")
        .await
        .unwrap();
    fixture
        .until(&run, |run| {
            run["providerUnfinishedTools"]["active"] == false
        })
        .await;
    wait_state("waiting_for_turn").await;

    // Neither the internal todo tool nor a provider-side tool that already
    // finished receiving arguments has an open item in the journal.
    for tool in ["todo", "server-tool"] {
        tokio::fs::write(workspace.join(format!("start-provider-{tool}")), "")
            .await
            .unwrap();
        fixture
            .until(&run, |run| run["providerUnfinishedTools"]["active"] == true)
            .await;
        if tool == "server-tool" {
            eventually(
                WORKER_FIXTURE_TIMEOUT,
                Duration::from_millis(30),
                async || {
                    let run = run.clone();
                    service
                        .store
                        .read(move |db| {
                            Ok(db
                                .event_page(&run, 0, 100)?
                                .iter()
                                .any(|event| event.text == "Server tool arguments sent."))
                        })
                        .await
                        .unwrap()
                        .then_some(())
                },
            )
            .await;
        }
        fixture.clock.as_mut().unwrap().advance(11 * 60_000);
        wait_state("waiting_for_turn").await;
        let refused = resume().send().await.unwrap();
        assert_eq!(refused.status(), StatusCode::CONFLICT, "{tool}");
        tokio::fs::write(workspace.join(format!("stop-provider-{tool}")), "")
            .await
            .unwrap();
        fixture
            .until(&run, |run| {
                run["providerUnfinishedTools"]["active"] == false
            })
            .await;
    }

    fixture.clock.as_mut().unwrap().advance(11 * 60_000);
    wait_state("blocked").await;

    let response = resume().send().await.unwrap();
    let status = response.status();
    let stopping: Value = response.json().await.unwrap();
    assert_eq!(status, StatusCode::OK, "{stopping}");
    assert_eq!(stopping["waitResume"]["state"], "stopping");
    let resumed = fixture
        .until(&run, |run| {
            run["status"] == RunStatus::Succeeded && run["chatExecution"]["messageId"] == wake
        })
        .await;
    assert_eq!(resumed["sessionId"], active["sessionId"]);
    assert_eq!(resumed["workspace"], active["workspace"]);
    let prompt = text(&resumed["chatExecution"], "text");
    assert!(!prompt.contains("measurement-complete"), "{prompt}");
    assert!(!text(&resumed["snapshot"]["task"], "prompt").contains("measurement-complete"));

    let claude_home = fixture.run_directory(&run).join("home/.claude");
    let launches = std::fs::read_to_string(claude_home.join("invocations.jsonl")).unwrap();
    let resumed_cli = launches.lines().any(|line| {
        let invocation: Value = serde_json::from_str(line).unwrap();
        invocation["args"]
            .as_array()
            .unwrap()
            .windows(2)
            .any(|args| args[0] == "--resume" && args[1] == active["sessionId"])
    });
    assert!(resumed_cli, "{launches}");
    let inputs = std::fs::read_to_string(claude_home.join("inputs.jsonl")).unwrap();
    assert_eq!(inputs.matches("fixture:blocked-wait").count(), 1);
    assert_eq!(inputs.matches("measurement-complete").count(), 1);
    assert!(inputs.contains(&job), "{inputs}");

    let events = service
        .store
        .read(move |db| db.event_page(&run, 0, 100))
        .await
        .unwrap();
    let stopped = events
        .iter()
        .find(|event| event.kind == cairn_contracts::EventKind::Status && event.text == "cancelled")
        .unwrap();
    let woke = events
        .iter()
        .find(|event| event.kind == cairn_contracts::EventKind::ChatWakeup)
        .unwrap();
    let completed = events
        .iter()
        .find(|event| event.kind == cairn_contracts::EventKind::TurnCompleted)
        .unwrap();
    assert!(stopped.id < woke.id && woke.id < completed.id, "{events:?}");
    assert!(!events.iter().any(|event| {
        event
            .payload
            .as_ref()
            .is_some_and(|payload| payload.get().contains("partial-argument-fixture"))
    }));
    fixture.stop(false).await;
}

#[tokio::test]
#[ignore = "requires a delegated cgroup and passwordless sudo"]
async fn privileged_daemon_cleanup_wakes_the_registered_job_wait() {
    verify_supervised_wait(false).await;
}

#[tokio::test]
async fn registered_job_wait_keeps_the_uid_from_the_final_fence() {
    verify_supervised_wait(true).await;
}

async fn verify_supervised_wait(unstopped: bool) {
    let (mut fixture, state, server) = jobs_fixture(None).await;
    let chat = fixture
        .start_chat(message("Wait for a service check"))
        .await;
    fixture.start().await;
    let run = fixture.chat_run(&chat).await;
    fixture
        .until(&run, |run| run["sessionId"].is_string())
        .await;
    let plan = state.turns.lock().await[0].0.clone();
    let command = if unstopped {
        "exec sleep 60"
    } else {
        r#"while ! test -f finish-job; do sleep .05; done
           /usr/bin/sudo -n /bin/sh -c 'setsid /bin/sleep 8 </dev/null >/dev/null 2>&1 & echo $!' > daemon.pid && printf service-checked"#
    };
    let job = workspace_call(
        &plan,
        "start_job",
        json!({
            "name": "service",
            "command": command,
        }),
        71,
    )
    .await;
    let wait = workspace_call(
        &plan,
        "wait_for",
        json!({
            "conditions": [{ "type": "job_finished", "jobId": job["jobId"] }],
            "timeoutSeconds": 55,
            "reason": "Await service check",
        }),
        72,
    )
    .await;
    assert_eq!(wait["deferred"], true);
    std::fs::write(state.root.join("finish-provider"), []).unwrap();
    fixture
        .until(&run, |run| run["status"] == "succeeded")
        .await;
    tokio::time::timeout(WORKER_FIXTURE_TIMEOUT, state.activity.notified())
        .await
        .unwrap();
    if unstopped {
        std::fs::write(state.root.join("unstopped"), []).unwrap();
        let failed = fixture
            .until(&run, |run| {
                run["status"] == "failed" && run["recoveryPending"] == false
            })
            .await;
        let error = text(&failed, "error");
        assert!(
            error.contains("UID 113") && error.contains("Stop the service"),
            "{error}"
        );
        assert_eq!(state.turns.lock().await.len(), 1);
    } else {
        std::fs::write(state.root.join("finish-job"), []).unwrap();
        fixture
            .until(&run, |run| {
                run["summary"] == "Background completion observed"
            })
            .await;
        let pid = std::fs::read_to_string(state.root.join("daemon.pid")).unwrap();
        assert!(!Path::new(&format!("/proc/{}", pid.trim().parse::<u32>().unwrap())).exists());
        let turns = state.turns.lock().await;
        assert_eq!(turns.len(), 2);
        assert_eq!(turns[1].0["id"], plan["id"]);
        assert!(turns[1].0["chat"].to_string().contains("service-checked"));
    }
    fixture.stop(false).await;
    server.abort();
}

#[tokio::test]
async fn managed_job_wait_survives_a_temporary_gateway_timeout() {
    verify_managed_job_wait(Some(ObservationInterruption::JobStatus), false).await;
}

#[tokio::test]
async fn managed_job_wait_survives_an_activity_request_timing_out_before_headers() {
    verify_managed_job_wait(Some(ObservationInterruption::Activity), false).await;
}

#[tokio::test]
async fn a_finished_disk_job_delivers_the_shared_reserve_diagnosis_to_its_continuation() {
    verify_managed_job_wait(None, true).await;
}

async fn verify_managed_job_wait(
    interruption: Option<ObservationInterruption>,
    shared_reserve_low: bool,
) {
    let (mut fixture, state, server) = jobs_fixture(None).await;
    let service = fixture.service.clone();
    let chat = fixture
        .start_chat(message("Start and await a managed measurement"))
        .await;
    fixture.start().await;
    let run = fixture.chat_run(&chat).await;
    fixture
        .until(&run, |run| run["sessionId"].is_string())
        .await;
    let plan = state.turns.lock().await[0].0.clone();
    assert!(plan["turnId"].is_string());
    let command = "echo $$ > job.pid; while [ ! -e finish-job ]; do sleep 0.05; done; printf 'measurement-complete: No space left on device'; exit 7";
    let job = workspace_call(
        &plan,
        "start_job",
        json!({"name":"measurement","command":command}),
        71,
    )
    .await;
    let repeated = workspace_call(
        &plan,
        "start_job",
        json!({"name":"measurement","command":command}),
        71,
    )
    .await;
    assert_eq!(job, repeated);
    let job_id = text(&job, "jobId");
    let wait = workspace_call(&plan,"wait_for",json!({"conditions":[{"type":"job_finished","jobId":job_id},{"type":"delay","seconds":45}],"mode":"any","timeoutSeconds":55,"reason":"Await measurement"}),72).await;
    assert_eq!(
        wait["wakeup"]["members"][0]["display"]["short"],
        "measurement"
    );
    assert_eq!(wait["deferred"], true);
    tokio::fs::write(state.root.join("finish-provider"), "")
        .await
        .unwrap();
    fixture
        .until(&run, |run| run["status"] == "succeeded")
        .await;
    eventually(
        Duration::from_secs(5),
        Duration::from_millis(20),
        async || {
            service
                .accounts
                .lease(&service, &run)
                .await
                .unwrap()
                .is_none()
                .then_some(())
        },
    )
    .await;
    assert!(
        !state.closed.load(Ordering::SeqCst),
        "run={}, checkpoint={}, job={:?}",
        fixture.service.store.run(&run).await.unwrap(),
        fixture.checkpoint(&run).await,
        state.jobs.lock().await.status(job_id).unwrap()
    );
    assert!(
        !state.deleted.load(Ordering::SeqCst),
        "run={}, checkpoint={}",
        fixture.service.store.run(&run).await.unwrap(),
        fixture.checkpoint(&run).await
    );
    assert!(matches!(
        state.jobs.lock().await.status(job_id).unwrap(),
        Outcome::Running
    ));
    assert_eq!(state.turns.lock().await.len(), 1);
    let saved = fixture.checkpoint(&run).await;
    assert_eq!(saved["prepared"]["backend"], "firecracker");
    assert_eq!(saved["heldEnvironment"]["attempt"], plan["id"]);
    assert_eq!(saved["heldEnvironment"]["generation"], "fixture-generation");

    // Running can precede the shell's first command. Wait for the complete PID line.
    let pid = eventually(
        Duration::from_secs(5),
        Duration::from_millis(20),
        async || {
            let line = match tokio::fs::read_to_string(state.root.join("job.pid")).await {
                Ok(line) => line,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return None,
                Err(error) => panic!("could not read job PID: {error}"),
            };
            let pid = line.strip_suffix('\n')?;
            Some(pid.parse::<u32>().expect("invalid job PID"))
        },
    )
    .await;
    let process = PathBuf::from(format!("/proc/{pid}"));
    assert!(process.exists());
    if let Some(interruption) = interruption {
        *state.observation_interruption.lock().await = Some(interruption);
        tokio::time::timeout(
            Duration::from_secs(5),
            state.observation_interrupted.notified(),
        )
        .await
        .expect("the controller receives an observation during the outage");
        // Keep the failure active across the first missed observation. The
        // activity request's 12-second timeout happens before any headers.
        let outage = match interruption {
            ObservationInterruption::JobStatus => Duration::from_secs(2),
            ObservationInterruption::Activity => Duration::from_secs(14),
        };
        tokio::time::sleep(outage).await;
        assert_eq!(
            fixture.service.store.run(&run).await.unwrap()["status"],
            "succeeded"
        );
        assert!(!state.closed.load(Ordering::SeqCst));
        assert!(process.exists());
        *state.observation_interruption.lock().await = None;
    }
    let finished_after = now();
    tokio::fs::write(state.root.join("finish-job"), "")
        .await
        .unwrap();
    for _ in 0..2 {
        tokio::time::timeout(
            WORKER_FIXTURE_TIMEOUT,
            state.disk_recovery_observed.notified(),
        )
        .await
        .expect("the manager must keep polling while quota recovery is pending");
    }
    assert_eq!(state.turns.lock().await.len(), 1);
    if shared_reserve_low {
        tokio::fs::write(state.root.join("pool-full"), "")
            .await
            .unwrap();
    } else {
        tokio::fs::write(state.root.join("quota-applied"), "")
            .await
            .unwrap();
    }
    let completed = fixture
        .until(&run, |run| {
            run["status"] == "succeeded" && run["summary"] == "Background completion observed"
        })
        .await;
    assert_eq!(completed["sessionId"], "fixture-session");
    let (observed_run, observed_job) = (run.clone(), job_id.to_owned());
    let receipt_observed_at: Option<i64> = service.store.read(move |db| {
        Ok(db.0.query_row(
            "SELECT json_extract(outcome,'$.receiptObservedAt') FROM background_jobs WHERE chat_id=? AND job_id=?",
            [observed_run, observed_job],
            |row| row.get(0),
        )?)
    }).await.unwrap();
    assert!(receipt_observed_at.is_some_and(|at| at >= finished_after));
    let turns = state.turns.lock().await;
    assert_eq!(turns.len(), 2);
    assert_eq!(turns[0].0["id"], turns[1].0["id"]);
    let resumed_input = turns[1].0["chat"].to_string();
    assert!(resumed_input.contains("measurement-complete"));
    assert!(resumed_input.contains("exitCode"));
    if shared_reserve_low {
        assert!(
            resumed_input.contains("shared work volume"),
            "{resumed_input}"
        );
        assert!(resumed_input.contains("pool_full"), "{resumed_input}");
    } else {
        assert!(
            resumed_input.contains("workspace quota has increased to 80.00 GiB"),
            "{resumed_input}"
        );
        assert!(resumed_input.contains("quota_applied"), "{resumed_input}");
    }
    drop(turns);
    assert!(!process.exists());
    eventually(
        Duration::from_secs(5),
        Duration::from_millis(20),
        async || state.deleted.load(Ordering::SeqCst).then_some(()),
    )
    .await;
    assert!(state.closed.load(Ordering::SeqCst));
    assert_eq!(state.legacy.plans.lock().await.len(), 1);
    fixture.stop(false).await;
    server.abort();
}

#[tokio::test]
async fn background_deadline_preserves_a_completed_chat_without_a_wait() {
    check_background_deadline(DeadlineCase::Completed).await;
}

#[tokio::test]
async fn background_deadline_preserves_success_when_the_controller_stream_disconnects() {
    check_background_deadline(DeadlineCase::DisconnectedDuringActivity).await;
}

#[tokio::test]
async fn background_deadline_preserves_success_when_the_gateway_loses_the_controller() {
    for case in [
        DeadlineCase::GatewayDuringActivity,
        DeadlineCase::GatewayTimeoutDuringActivity,
    ] {
        check_background_deadline(case).await;
    }
}

#[tokio::test]
async fn background_deadline_keeps_an_observed_controller_protocol_failure() {
    check_background_deadline(DeadlineCase::InvalidActivity).await;
}

#[tokio::test]
async fn background_deadline_keeps_a_controller_protocol_failure_during_close() {
    for case in [
        DeadlineCase::InvalidClose,
        DeadlineCase::MalformedClose,
        DeadlineCase::UnexpectedCloseResponse,
    ] {
        check_background_deadline(case).await;
    }
}

#[tokio::test]
async fn background_deadline_reports_interruption_when_the_chat_is_waiting() {
    check_background_deadline(DeadlineCase::Waiting).await;
}

#[tokio::test]
async fn background_deadline_surfaces_a_flush_failure_in_the_delete_receipt() {
    check_background_deadline(DeadlineCase::FlushFailedOnDelete).await;
}

#[tokio::test]
async fn background_deadline_observes_a_flush_failure_after_delete() {
    check_background_deadline(DeadlineCase::FlushFailedOnWait).await;
}

#[tokio::test]
async fn background_deadline_keeps_a_confirmed_flush_failure_for_an_active_wait() {
    check_background_deadline(DeadlineCase::WaitingWithFlushFailure).await;
}

#[tokio::test]
async fn background_deadline_finishes_fencing_after_the_manager_restarts() {
    check_background_deadline(DeadlineCase::RestartDuringFence).await;
}

#[tokio::test]
async fn background_deadline_keeps_a_wait_during_graceful_manager_shutdown() {
    check_background_deadline(DeadlineCase::ShutdownDuringWait).await;
}

#[tokio::test]
async fn shutdown_at_deadline_keeps_the_already_confirmed_provider_reply() {
    check_shutdown_after_receipt(ReceiptExit::Graceful).await;
}

#[tokio::test]
async fn restart_at_deadline_keeps_the_confirmed_plan_without_an_agent_message() {
    check_shutdown_after_receipt(ReceiptExit::Plan).await;
}

#[tokio::test]
async fn restart_at_deadline_keeps_the_whole_confirmed_multipart_reply() {
    check_shutdown_after_receipt(ReceiptExit::Multipart).await;
}

/// The conversation as its web and Android clients read it.
async fn read_chat(fixture: &Fixture, chat: &str) -> Value {
    let relay = common::relay_fixture::context(&fixture.service).await;
    reqwest::Client::new()
        .get(format!("{}/api/chats/{chat}", fixture.url))
        .header("x-test-relay-token", text(&relay, "value"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn event_texts(fixture: &Fixture, run: &str, kind: &str) -> Vec<String> {
    fixture
        .events(run, 500)
        .await
        .iter()
        .filter(|event| event["type"] == kind)
        .map(|event| text(event, "text").to_owned())
        .collect()
}

/// Finish a turn that reports a blocker for the person and leaves a container
/// running, with a background job when `job` says so.
async fn blocked_turn(
    job: bool,
) -> (
    Fixture,
    Arc<JobsController>,
    tokio::task::JoinHandle<()>,
    String,
    Value,
) {
    let (mut fixture, state, server) = jobs_fixture(None).await;
    state.containers.store(true, Ordering::SeqCst);
    let chat = fixture.start_chat(message("Open the pull request")).await;
    fixture.start().await;
    let run = fixture.chat_run(&chat).await;
    fixture
        .until(&run, |run| run["sessionId"] == "fixture-session")
        .await;
    let plan = state.turns.lock().await[0].0.clone();
    if job {
        let command = format!(
            "echo started >> '{}/job-starts'; sleep 600",
            state.root.display()
        );
        let arguments = json!({ "name": "Server", "command": command });
        workspace_call(&plan, "start_job", arguments, 70).await;
    }
    workspace_call(
        &plan,
        "report_outcome",
        json!({
            "status": "blocked",
            "waitingOn": "user",
            "reason": "The hosted checks did not start.",
            "evidence": ["Seven jobs were refused."],
        }),
        71,
    )
    .await;
    tokio::fs::write(state.root.join("finish-provider"), "")
        .await
        .unwrap();
    let completed = fixture
        .until(&run, |run| run["status"] == "succeeded")
        .await;
    assert_eq!(completed["outcome"]["status"], "blocked");
    tokio::time::timeout(WORKER_FIXTURE_TIMEOUT, state.activity.notified())
        .await
        .expect("the finished turn did not keep its environment");
    assert_eq!(fixture.worker_active_runs().await, Some(1));
    (fixture, state, server, chat, completed)
}

/// As `blocked_turn`, then stop Docker from answering.
async fn blocked_turn_with_silent_docker() -> (
    Fixture,
    Arc<JobsController>,
    tokio::task::JoinHandle<()>,
    String,
    Value,
) {
    let (fixture, state, server, chat, completed) = blocked_turn(false).await;
    tokio::fs::write(state.root.join("docker-silent"), "")
        .await
        .unwrap();
    eventually(
        WORKER_FIXTURE_TIMEOUT,
        Duration::from_millis(20),
        async || (state.container_checks_failed.load(Ordering::SeqCst) > 0).then_some(()),
    )
    .await;
    (fixture, state, server, chat, completed)
}

#[tokio::test]
async fn a_finished_blocked_chat_keeps_its_outcome_when_docker_stops_answering() {
    let (mut fixture, state, server, chat, completed) = blocked_turn_with_silent_docker().await;
    let run = text(&completed, "chatId").to_owned();

    // Longer than the period during which the owner repeats the check.
    fixture.until_worker_quiescent().await;
    let detail = read_chat(&fixture, &chat).await;
    let shown = &detail["execution"];
    assert_eq!(shown["status"], "succeeded", "{shown}");
    assert!(shown["error"].is_null(), "{shown}");
    assert_eq!(shown["finishedAt"], completed["finishedAt"]);
    assert_eq!(shown["outcome"], completed["outcome"]);
    assert_eq!(event_texts(&fixture, &run, "error").await, [""; 0]);
    let notices = event_texts(&fixture, &run, "diagnostic").await;
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].starts_with("Docker in this environment could not report"));
    assert!(state.closed.load(Ordering::SeqCst));
    assert!(state.deleted.load(Ordering::SeqCst));
    assert_eq!(state.turns.lock().await.len(), 1, "no turn was replayed");
    fixture.stop(false).await;
    server.abort();
}

#[tokio::test]
async fn failed_container_checks_neither_reach_the_next_turn_nor_hide_its_own_failure() {
    let (mut fixture, state, server, chat, completed) = blocked_turn_with_silent_docker().await;
    let run = text(&completed, "chatId").to_owned();
    tokio::fs::write(state.root.join("fail-follow-up"), "")
        .await
        .unwrap();
    fixture
        .service
        .chat_send(&chat, message("Try again"))
        .await
        .unwrap();
    let failed = fixture.until(&run, |run| run["status"] == "failed").await;
    fixture.until_worker_quiescent().await;

    let turns = state.turns.lock().await;
    assert_eq!(turns.len(), 2);
    assert_eq!(
        turns[0].0["id"], turns[1].0["id"],
        "the next turn used the environment whose checks had failed"
    );
    drop(turns);
    assert_ne!(
        failed["chatExecution"]["messageId"],
        completed["chatExecution"]["messageId"]
    );
    let detail = read_chat(&fixture, &chat).await;
    let shown = &detail["execution"];
    assert_eq!(shown["status"], "failed", "{shown}");
    assert_eq!(shown["error"], FOLLOW_UP_FAILURE, "{shown}");
    let errors = event_texts(&fixture, &run, "error").await;
    assert!(!errors.iter().any(|text| text == INTERNAL), "{errors:?}");
    fixture.stop(false).await;
    server.abort();
}

/// How long a lost node can keep the owner of a finished turn undecided: one
/// request without an answer and the retries after it, with a margin.
const NODE_LOSS_DECISION: Duration = Duration::from_secs(90);

impl JobsController {
    fn unreachable(&self) -> bool {
        self.root.join("node-unreachable").exists()
    }

    async fn lose_node(&self) {
        let marker = self.root.join("node-unreachable");
        tokio::fs::write(marker, "").await.unwrap();
    }

    async fn recover_node(&self) {
        let marker = self.root.join("node-unreachable");
        tokio::fs::remove_file(marker).await.unwrap();
    }
}

/// Wait until the owner gave up its environment while the node is still lost.
async fn until_hold_ended(fixture: &Fixture, run: &str) {
    eventually(NODE_LOSS_DECISION, Duration::from_millis(100), async || {
        fixture.checkpoint(run).await["heldEnvironment"]
            .is_null()
            .then_some(())
    })
    .await;
}

#[tokio::test]
async fn a_finished_blocked_chat_keeps_its_outcome_when_its_node_is_lost() {
    let (mut fixture, state, server, chat, completed) = blocked_turn(false).await;
    let run = text(&completed, "chatId").to_owned();
    state.lose_node().await;
    until_hold_ended(&fixture, &run).await;

    let detail = read_chat(&fixture, &chat).await;
    let shown = &detail["execution"];
    assert_eq!(event_texts(&fixture, &run, "error").await, [""; 0]);
    assert_eq!(shown["status"], "succeeded", "{shown}");
    assert!(shown["error"].is_null(), "{shown}");
    assert_eq!(shown["outcome"], completed["outcome"]);
    let notices = event_texts(&fixture, &run, "diagnostic").await;
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].starts_with("Cairn lost contact with this environment"));

    // The next message cannot start while the old environment may still run.
    fixture
        .service
        .chat_send(&chat, message("Try again"))
        .await
        .unwrap();
    let asked = state.unanswered.load(Ordering::SeqCst);
    eventually(
        WORKER_FIXTURE_TIMEOUT,
        Duration::from_millis(100),
        async || (state.unanswered.load(Ordering::SeqCst) > asked + 1).then_some(()),
    )
    .await;
    let waiting = fixture.service.store.run(&run).await.unwrap();
    assert_eq!(waiting["recoveryPending"], true, "{waiting}");
    assert_eq!(waiting["chatExecution"], completed["chatExecution"]);
    assert!(waiting["error"].is_null(), "{waiting}");
    assert!(!state.deleted.load(Ordering::SeqCst));
    assert_eq!(state.turns.lock().await.len(), 1);

    // Its stop is confirmed once the node answers; only then a turn starts.
    state.recover_node().await;
    fixture
        .until(&run, |run| {
            run["status"] == "succeeded"
                && run["chatExecution"]["messageId"] != completed["chatExecution"]["messageId"]
        })
        .await;
    assert!(state.deleted.load(Ordering::SeqCst));
    let turns = state.turns.lock().await;
    assert_eq!(turns.len(), 2);
    assert_ne!(turns[0].0["id"], turns[1].0["id"]);
    drop(turns);
    assert_eq!(event_texts(&fixture, &run, "error").await, [""; 0]);
    fixture.stop(false).await;
    server.abort();
}

#[tokio::test]
async fn a_lost_node_does_not_hide_a_failed_workspace_flush() {
    let (mut fixture, state, server, chat, completed) = blocked_turn(false).await;
    let run = text(&completed, "chatId").to_owned();
    tokio::fs::write(state.root.join("flush-failed"), "")
        .await
        .unwrap();
    state.lose_node().await;
    until_hold_ended(&fixture, &run).await;
    let held = fixture.service.store.run(&run).await.unwrap();
    assert_eq!(held["status"], "succeeded", "{held}");
    assert_eq!(held["recoveryPending"], true, "{held}");

    state.recover_node().await;
    fixture.until(&run, |run| run["status"] == "failed").await;
    let detail = read_chat(&fixture, &chat).await;
    let shown = &detail["execution"];
    let error = text(shown, "error");
    assert!(error.contains("filesystem could not be flushed"), "{shown}");
    assert_eq!(state.turns.lock().await.len(), 1, "no turn was replayed");
    fixture.stop(false).await;
    server.abort();
}

#[tokio::test]
async fn a_lost_node_still_reports_a_job_whose_outcome_is_unknown() {
    let (mut fixture, state, server, chat, completed) = blocked_turn(true).await;
    let run = text(&completed, "chatId").to_owned();
    state.lose_node().await;
    until_hold_ended(&fixture, &run).await;
    assert_eq!(
        event_texts(&fixture, &run, "error").await,
        [REQUEST_WITHOUT_ANSWER]
    );
    assert!(!state.deleted.load(Ordering::SeqCst));

    state.recover_node().await;
    fixture.until(&run, |run| run["status"] == "failed").await;
    fixture.until_worker_quiescent().await;
    let detail = read_chat(&fixture, &chat).await;
    let shown = &detail["execution"];
    assert_eq!(shown["status"], "failed", "{shown}");
    assert_eq!(shown["error"], REQUEST_WITHOUT_ANSWER, "{shown}");
    assert!(state.deleted.load(Ordering::SeqCst));
    assert_eq!(state.turns.lock().await.len(), 1, "no turn was replayed");
    let starts = tokio::fs::read_to_string(state.root.join("job-starts")).await;
    assert_eq!(starts.unwrap(), "started\n", "the job was not replayed");
    fixture.stop(false).await;
    server.abort();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReceiptExit {
    Graceful,
    Plan,
    Multipart,
}

async fn set_runner_deadline(fixture: &Fixture, mut plan: Value) -> i64 {
    let deadline = fixture.clock.as_ref().unwrap().millis + 10_000;
    let plan_path = fixture
        .service
        .config
        .data_dir
        .join("runner-plans")
        .join(format!("{}.json", text(&plan, "id")));
    plan["expires"] = deadline.into();
    tokio::fs::write(plan_path, serde_json::to_vec(&plan).unwrap())
        .await
        .unwrap();
    deadline
}

async fn check_shutdown_after_receipt(exit: ReceiptExit) {
    let (mut fixture, state, server) = jobs_fixture(Some(DeadlineCase::Completed)).await;
    let summary = match exit {
        ReceiptExit::Plan => {
            tokio::fs::write(state.root.join("propose-plan"), "")
                .await
                .unwrap();
            "## Proposed plan"
        }
        ReceiptExit::Multipart => "First part\nBackground work started",
        ReceiptExit::Graceful => "Background work started",
    };
    let chat = fixture.start_chat(message("Start a background job")).await;
    fixture.start().await;
    let run = fixture.chat_run(&chat).await;
    fixture
        .until(&run, |run| run["sessionId"].is_string())
        .await;
    let plan = state.turns.lock().await[0].0.clone();
    let deadline = set_runner_deadline(&fixture, plan).await;
    if exit == ReceiptExit::Multipart {
        let path = fixture.run_directory(&run).join("output/result.md");
        tokio::fs::write(path, summary).await.unwrap();
    }
    let gate =
        tokio::net::UnixListener::bind(fixture.run_directory(&run).join("fixture-receipt.sock"))
            .unwrap();
    tokio::fs::write(state.root.join("finish-provider"), "")
        .await
        .unwrap();
    let (_connection, _) = tokio::time::timeout(Duration::from_secs(10), gate.accept())
        .await
        .unwrap()
        .unwrap();
    let saved = fixture.checkpoint(&run).await;
    let reported_at = saved["retainedCompletion"]["finishedAt"].as_i64().unwrap();
    if exit == ReceiptExit::Multipart {
        assert_eq!(saved["retainedCompletion"]["outputSummary"], summary);
    }

    assert_eq!(
        fixture.service.store.run(&run).await.unwrap()["status"],
        "running"
    );
    let clock = fixture.clock.as_mut().unwrap();
    clock.advance(deadline - clock.millis + 1);
    let abrupt = exit != ReceiptExit::Graceful;
    fixture.stop(abrupt).await;
    let retired = if abrupt {
        fixture.start().await;
        fixture
            .until(&run, |run| {
                run["status"] == "succeeded"
                    && run["recoveryPending"] == false
                    && state.deleted.load(Ordering::SeqCst)
            })
            .await
    } else {
        fixture.service.store.run(&run).await.unwrap()
    };
    assert_eq!(retired["status"], "succeeded");
    assert_eq!(retired["finishedAt"], reported_at);
    assert_eq!(retired["summary"], summary);
    assert!(state.deleted.load(Ordering::SeqCst));
    assert_eq!(state.turns.lock().await.len(), 1);
    server.abort();
}

#[tokio::test]
async fn background_deadline_clears_the_chat_wait_if_ordinary_close_confirms_failed_flush() {
    check_background_deadline(DeadlineCase::ShutdownDuringWaitWithFlushFailure).await;
}

#[tokio::test]
async fn background_deadline_retires_a_completed_chat_when_the_manager_missed_expiry() {
    check_background_deadline(DeadlineCase::OfflineAtDeadline).await;
}

#[tokio::test]
async fn background_deadline_trusts_confirmed_retirement_over_stale_native_cleanup() {
    check_background_deadline(DeadlineCase::RetiredNativeCleanup).await;
}

async fn check_background_deadline(case: DeadlineCase) {
    let (mut fixture, state, server) = jobs_fixture(Some(case)).await;
    let chat = fixture.start_chat(message("Start a background job")).await;
    fixture.start().await;
    let run = fixture.chat_run(&chat).await;
    fixture
        .until(&run, |run| run["sessionId"].is_string())
        .await;
    let plan = state.turns.lock().await[0].0.clone();
    let job = workspace_call(
        &plan,
        "start_job",
        json!({"name":"measurement","command":"exec sleep 120"}),
        71,
    )
    .await;
    let job_id = text(&job, "jobId");
    let waiting = matches!(
        case,
        DeadlineCase::Waiting
            | DeadlineCase::WaitingWithFlushFailure
            | DeadlineCase::ShutdownDuringWait
            | DeadlineCase::ShutdownDuringWaitWithFlushFailure
    );
    if waiting {
        let wait = workspace_call(
            &plan,
            "wait_for",
            json!({"conditions":[{"type":"job_finished","jobId":job_id},{"type":"delay","seconds":45}],"mode":"any","timeoutSeconds":55,"reason":"Await measurement"}),
            72,
        )
        .await;
        assert_eq!(wait["deferred"], true);
    }
    // The controller's deadline comes before the wait's own timeout. Keep the
    // worker clock fixed until the provider receipt and its success are saved.
    let deadline = set_runner_deadline(&fixture, plan).await;
    tokio::fs::write(state.root.join("finish-provider"), "")
        .await
        .unwrap();
    let completed = fixture
        .until(&run, |run| run["status"] == "succeeded")
        .await;
    assert_eq!(completed["summary"], "Background work started");
    assert_eq!(fixture.worker_active_runs().await, Some(1));
    let outcome = state.jobs.lock().await.status(job_id).unwrap();
    assert!(
        matches!(outcome, Outcome::Running),
        "background job ended before advancing the fixture clock: {outcome:?}"
    );

    tokio::time::timeout(WORKER_FIXTURE_TIMEOUT, state.activity.notified())
        .await
        .expect("worker fixture did not observe the retained controller's activity");
    if matches!(
        case,
        DeadlineCase::ShutdownDuringWait | DeadlineCase::ShutdownDuringWaitWithFlushFailure
    ) {
        let mut clock = fixture.clock.take().unwrap();
        let release_close = async {
            tokio::time::timeout(WORKER_FIXTURE_TIMEOUT, state.close_started.notified())
                .await
                .unwrap();
            clock.advance(deadline - clock.millis + 1);
            state.hold_close.as_ref().unwrap().cancel();
        };
        tokio::join!(fixture.stop(false), release_close);
        let retired = fixture.service.store.run(&run).await.unwrap();
        let flush_failed = case == DeadlineCase::ShutdownDuringWaitWithFlushFailure;
        if flush_failed {
            assert_eq!(retired["status"], "failed");
            assert!(text(&retired, "error").contains("filesystem could not be flushed"));
        } else {
            assert_eq!(retired["status"], "succeeded");
            assert_eq!(retired["finishedAt"], completed["finishedAt"]);
        }
        assert!(fixture.checkpoint(&run).await["heldEnvironment"].is_null());
        let waiting = fixture
            .service
            .store
            .read(move |db| Ok(db.conversation(&chat)?.unwrap().wakeup.is_some()))
            .await
            .unwrap();
        assert_eq!(waiting, !flush_failed);
        assert!(state.deleted.load(Ordering::SeqCst));
        server.abort();
        return;
    }
    if case == DeadlineCase::OfflineAtDeadline {
        assert!(fixture.checkpoint(&run).await["heldEnvironment"].is_object());
        fixture.stop(true).await;
    }
    let clock = fixture.clock.as_mut().unwrap();
    clock.advance(deadline - clock.millis + 1);
    if let Some(disconnect) = &state.disconnect_activity {
        disconnect.cancel();
    }
    if let Some(hold) = &state.hold_close {
        tokio::time::timeout(WORKER_FIXTURE_TIMEOUT, state.close_started.notified())
            .await
            .unwrap();
        let recovering = fixture.service.store.run(&run).await.unwrap();
        assert_eq!(recovering["recoveryPending"], true);
        assert_eq!(recovering["status"], "succeeded");
        assert_eq!(recovering["finishedAt"], completed["finishedAt"]);
        let saved = fixture.checkpoint(&run).await;
        assert_eq!(saved["settled"]["status"], "succeeded");
        assert!(saved["heldEnvironment"].is_null());
        assert!(!state.deleted.load(Ordering::SeqCst));
        let relay = common::relay_fixture::context(&fixture.service).await;
        reqwest::Client::new()
            .post(format!("{}/api/chats/{chat}/stop", fixture.url))
            .header("x-test-relay-token", text(&relay, "value"))
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap();
        assert!(fixture.service.store.run(&run).await.unwrap()["cancelRequestedAt"].is_null());
        fixture.stop(true).await;
        hold.cancel();
        fixture.start().await;
    }
    if case == DeadlineCase::OfflineAtDeadline {
        fixture.start().await;
    }
    let restarted = matches!(
        case,
        DeadlineCase::RestartDuringFence | DeadlineCase::OfflineAtDeadline
    );
    if restarted {
        fixture
            .until(&run, |run| {
                matches!(run["status"].as_str(), Some("succeeded" | "failed"))
                    && run["recoveryPending"] == false
                    && state.deleted.load(Ordering::SeqCst)
            })
            .await;
    }
    fixture.until_worker_quiescent().await;
    assert_eq!(state.closed.load(Ordering::SeqCst), !restarted);
    assert!(state.deleted.load(Ordering::SeqCst));
    assert_eq!(state.turns.lock().await.len(), 1);
    assert!(fixture.checkpoint(&run).await["heldEnvironment"].is_null());

    let retired = fixture.service.store.run(&run).await.unwrap();
    assert_eq!(retired["recoveryPending"], false);
    let control_fault = match case {
        DeadlineCase::InvalidActivity | DeadlineCase::InvalidClose => {
            Some("Execution controller failed to complete the control request.")
        }
        DeadlineCase::MalformedClose | DeadlineCase::UnexpectedCloseResponse => {
            Some("Execution environment sent an invalid control frame.")
        }
        _ => None,
    };
    let expected_status = match case {
        DeadlineCase::InvalidActivity
        | DeadlineCase::InvalidClose
        | DeadlineCase::MalformedClose
        | DeadlineCase::UnexpectedCloseResponse => {
            assert_eq!(retired["error"], control_fault.unwrap());
            "failed"
        }
        DeadlineCase::Waiting => {
            assert_eq!(
                retired["error"],
                "Environment background work reached its time limit."
            );
            "failed"
        }
        DeadlineCase::FlushFailedOnDelete
        | DeadlineCase::FlushFailedOnWait
        | DeadlineCase::WaitingWithFlushFailure => {
            assert!(text(&retired, "error").contains("filesystem could not be flushed"));
            "failed"
        }
        DeadlineCase::Completed
        | DeadlineCase::DisconnectedDuringActivity
        | DeadlineCase::GatewayDuringActivity
        | DeadlineCase::GatewayTimeoutDuringActivity
        | DeadlineCase::RestartDuringFence
        | DeadlineCase::OfflineAtDeadline
        | DeadlineCase::RetiredNativeCleanup => {
            assert_eq!(retired["summary"], completed["summary"]);
            assert_eq!(retired["finishedAt"], completed["finishedAt"]);
            assert!(retired["error"].is_null());
            "succeeded"
        }
        DeadlineCase::ShutdownDuringWait | DeadlineCase::ShutdownDuringWaitWithFlushFailure => {
            unreachable!("shutdown verified while worker is stopped")
        }
    };
    assert_eq!(retired["status"], expected_status, "{}", retired["error"]);
    assert_eq!(retired["sessionId"], completed["sessionId"]);
    assert_eq!(retired["workspace"], completed["workspace"]);
    let job_id = job_id.to_owned();
    let (outcome, deadline_event): (String, String) = fixture
        .service
        .store
        .read(move |db| {
            let outcome = db.0.query_row(
                "SELECT json_extract(outcome,'$.state') FROM background_jobs WHERE job_id=?",
                [job_id],
                |row| row.get(0),
            )?;
            let deadline_event = db.0.query_row(
                "SELECT type FROM events WHERE chat_id=? AND text=? ORDER BY id DESC LIMIT 1",
                [
                    run,
                    control_fault
                        .unwrap_or("Environment background work reached its time limit.")
                        .into(),
                ],
                |row| row.get(0),
            )?;
            Ok((outcome, deadline_event))
        })
        .await
        .unwrap();
    assert_eq!(outcome, "unknown");
    assert_eq!(
        deadline_event,
        if waiting || control_fault.is_some() {
            "error"
        } else {
            "diagnostic"
        }
    );
    fixture.stop(false).await;
    server.abort();
}
