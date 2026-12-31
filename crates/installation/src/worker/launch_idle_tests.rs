//! A finished turn keeps its environment only while nothing else needs it.
use super::tests::preparation_fixture;
use super::*;
use crate::{
    accounts::{Account, AccountState},
    attempt_fixture::DbAttemptFixture,
    authorization::Authorization,
    background_jobs::protocol::{self, DiskActivity, Event, Request},
    environment_expiration::Expiration,
    node_fixture::DbNodeFixture,
    plugins::run_credentials::RunCredentials,
};
use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::post};
use cairn_contracts::EnvironmentExpirationCause as Cause;
use std::sync::{
    Mutex,
    atomic::{AtomicBool, Ordering},
};

const WINDOW: Duration = Duration::from_secs(60);

/// How the fake node answers the fence of a closed environment.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum Disk {
    #[default]
    Flushed,
    Pending,
    Refused,
}

/// How the environment answers the turn sent to it after the idle period.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TurnReply {
    Accepted,
    Refused,
    /// The node answers with this proof that its controller never saw the turn.
    NotSent(&'static str),
    /// The connection fails while the turn may already have started.
    Lost,
}

/// What the fake controller received and how it answers.
#[derive(Default)]
struct Controller {
    closed: AtomicBool,
    /// Activity requests get this status, with a code that names the failure.
    unreachable: Mutex<Option<(StatusCode, &'static str)>>,
    jobs: AtomicBool,
    containers: AtomicBool,
    /// The environment refuses activity requests with this message, as it does
    /// when Docker cannot list its containers and no job runs.
    activity_refusal: Mutex<Option<&'static str>>,
    frozen: AtomicBool,
    close_fails: AtomicBool,
    /// The agent loses access after the environment took the message.
    access_reduced: AtomicBool,
    /// Finish the turn as the ordinary outer fence does after the hold.
    fences: AtomicBool,
    disk: Mutex<Disk>,
    /// Send the turn when the environment is reused, and answer it so.
    turn: Mutex<Option<TurnReply>>,
    turns: Mutex<usize>,
    /// Statuses for readiness queries, in order. After a success the environment
    /// accepts the turn. Without any, storage stays paused.
    readiness: Mutex<Vec<StatusCode>>,
    activity: Mutex<usize>,
    /// Holds activity replies back while a test owns it.
    replies: tokio::sync::Mutex<()>,
}

struct Fixture {
    root: tempfile::TempDir,
    service: Arc<Service>,
    provider: Provider,
    run: Value,
    node: String,
    attempt: String,
    checkpoint: Checkpoint,
    credentials: RunCredentials,
    controller: Arc<Controller>,
    cancel: CancellationToken,
    _server: AbortOnDropHandle<()>,
}

async fn fixture(provider: Provider, window: Duration) -> Fixture {
    let root = tempfile::tempdir().unwrap();
    let (original, mut run) = preparation_fixture(root.path()).await;
    crate::common::managed_codex_home(&original.config.home);

    let (node, attempt) = (crate::config::id(), crate::config::id());
    let person = crate::config::id();
    let controller = Arc::new(Controller::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut service = (*original).clone();
    service.config.public_url = format!("http://{}", listener.local_addr().unwrap());
    let service = Arc::new(service);
    service.worker.set_idle_window(window);
    service
        .worker
        .set_activity_refusal_grace(Duration::from_secs(3));
    service
        .worker
        .set_observation_retry_grace(Duration::from_secs(5));
    let state = controller.clone();
    let router = Router::new().route(
        &format!("/internal/execution/{node}/runs/{attempt}/environment"),
        post(move |Json(request): Json<Request>| {
            let state = state.clone();
            async move {
                let reply: std::result::Result<Json<Event>, StatusCode> = match request {
                    Request::Close { request_id } => {
                        state.closed.store(true, Ordering::SeqCst);
                        if state.close_fails.load(Ordering::SeqCst) {
                            let request_id = crate::config::id();
                            return Json(Event::Accepted { request_id }).into_response();
                        }
                        Ok(Json(Event::Accepted { request_id }))
                    }
                    Request::Activity { request_id } => {
                        *state.activity.lock().unwrap() += 1;
                        let failure = *state.unreachable.lock().unwrap();
                        if let Some((status, code)) = failure {
                            let _reply = state.replies.lock().await;
                            return (status, Json(json!({ "code": code }))).into_response();
                        }
                        let refusal = *state.activity_refusal.lock().unwrap();
                        let _reply = state.replies.lock().await;
                        if let Some(message) = refusal {
                            let message = message.into();
                            return Json(Event::Refused {
                                request_id,
                                message,
                            })
                            .into_response();
                        }
                        Ok(Json(Event::Activity {
                            request_id,
                            jobs: state.jobs.load(Ordering::SeqCst),
                            containers: state.containers.load(Ordering::SeqCst),
                            disk: state.frozen.load(Ordering::SeqCst).then(|| DiskActivity {
                                pending: true,
                                results: Vec::new(),
                            }),
                        }))
                    }
                    Request::ResumeTurn { request_id, .. } => {
                        *state.turns.lock().unwrap() += 1;
                        let reply = *state.turn.lock().unwrap();
                        Ok(match reply.expect("this test sends no turn") {
                            TurnReply::Accepted => Json(Event::Accepted { request_id }),
                            TurnReply::Refused => Json(Event::Refused {
                                request_id,
                                message: "The turn could not be prepared.".into(),
                            }),
                            TurnReply::Lost => {
                                return StatusCode::SERVICE_UNAVAILABLE.into_response();
                            }
                            TurnReply::NotSent(code) => {
                                let body = Json(json!({ "code": code }));
                                return (StatusCode::BAD_GATEWAY, body).into_response();
                            }
                        })
                    }
                    // A start this environment never acknowledged stays pending.
                    Request::LookupJob { request_id, .. } => Ok(Json(Event::JobLookup {
                        request_id,
                        job_id: None,
                    })),
                    _ => panic!("unexpected request to an idle environment"),
                };
                reply.into_response()
            }
        }),
    );
    let router = router.route(
        &format!("/internal/execution/{node}/runs/{attempt}/resume-clock"),
        axum::routing::get(|| async {
            Json(json!({ "bootMs": 1_000, "bootId": crate::config::id() }))
        }),
    );
    // Only a message that waits for storage asks this, instead of leaving.
    let state = controller.clone();
    let router = router.route(
        &format!(
            "/internal/execution/{node}/runs/{attempt}/{}",
            protocol::NATIVE_RESUME_READINESS_PATH
        ),
        post(move |Json(request): Json<Request>| async move {
            let scripted = {
                let mut statuses = state.readiness.lock().unwrap();
                (!statuses.is_empty()).then(|| statuses.remove(0))
            };
            let Request::ResumeTurn { request_id, .. } = request else {
                panic!("expected a readiness query");
            };
            match scripted {
                Some(StatusCode::OK) => {
                    *state.turn.lock().unwrap() = Some(TurnReply::Accepted);
                    Json(Event::Accepted { request_id }).into_response()
                }
                Some(StatusCode::SERVICE_UNAVAILABLE) => (
                    StatusCode::SERVICE_UNAVAILABLE,
                    [(nodes::transport::NODE_TRANSPORT_UNAVAILABLE_HEADER, "1")],
                )
                    .into_response(),
                Some(status) => status.into_response(),
                None => {
                    *state.turns.lock().unwrap() += 1;
                    let body = Json(json!({ "code": protocol::RESUME_PAUSED_BY_STORAGE }));
                    (StatusCode::BAD_GATEWAY, body).into_response()
                }
            }
        }),
    );
    let (state, closing) = (controller.clone(), attempt.clone());
    let router = router.route(
        &format!("/internal/execution/{node}/runs/{attempt}"),
        axum::routing::delete(move || async move {
            match *state.disk.lock().unwrap() {
                Disk::Flushed => Ok(Json(json!({ "StatusCode": 0, "PhysicalFinalized": true }))),
                Disk::Pending => Ok(Json(json!({ "NativeCleanup": {
                    "attemptId": closing, "workloadFenced": true, "message": "Disk pending.",
                } }))),
                Disk::Refused => Err(StatusCode::CONFLICT),
            }
        }),
    );
    let (state, closing) = (controller.clone(), attempt.clone());
    let router = router.route(
        &format!("/internal/execution/{node}/runs/{attempt}/cleanup-status"),
        axum::routing::get(move || async move {
            let flushed = *state.disk.lock().unwrap() == Disk::Flushed;
            Json(json!({ "attemptId": closing, "flushed": flushed, "reusable": flushed }))
        }),
    );
    let server = AbortOnDropHandle::new(tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    }));

    let id = text(&run, "chatId").to_owned();
    run["snapshot"]["agent"]["provider"] = json!(provider);
    run["snapshot"]["agent"]["access"]["backend"] = "native".into();
    run["snapshot"]["agent"]["access"]["nodes"] = json!([node]);
    let snapshot = serde_json::from_value(run["snapshot"].clone()).unwrap();
    let mut saved = RunCheckpoint::fresh(None);
    saved.prepared = Some(Some(json!({ "backend": "native", "isolated": true })));
    saved.completed = Some(true);
    saved.launched = Some(true);
    saved.launched_turn = Some("first".into());
    saved.runner_id = Some(Some(attempt.clone()));
    saved.node_id = Some(Some(node.clone()));
    saved.held_environment = Some(HeldEnvironment {
        attempt: attempt.clone(),
        generation: "generation".into(),
        expires_at: crate::microvm::plan::execution_deadline(None, now()),
    });
    let (chat, node_id, attempt_id) = (id.clone(), node.clone(), attempt.clone());
    let stored = saved.clone();
    let run = service
        .store
        .transaction(move |db| {
            let mut agent = db.agent(crate::config::MAIN_AGENT_ID)?.unwrap();
            agent.settings.provider = serde_json::from_value(json!(provider))?;
            agent.settings.access.backend = serde_json::from_value(json!("native"))?;
            agent.settings.access.nodes = Some(vec![node_id.clone()]);
            db.save_agent(&agent)?;
            if provider == Provider::Claude {
                db.save_coding_account(&Account::new(provider, "Claude", AccountState::Ready))?;
            }
            db.set(
                "native-authority",
                &json!({ "observedAt": now(), "accounts": {
                    (person.as_str()): { "accessId": format!("owner:installation:{person}") },
                } }),
                None,
            )?;
            db.put_node_fixture(&json!({
                "id": node_id, "nativeEnabled": true, "nativeAccounts": [person],
                "accepting": true, "executionReady": true, "slots": 2,
                "runtimeId": nodes::component_runtime(), "lastSeen": now(),
                "capabilities": { "backend": "native", "kvm": false },
                "nativeModeObserved": {
                    "mode": "protected", "generation": null, "status": "applied",
                },
            }))?;
            db.put_attempt_fixture(&json!({
                "id": attempt_id, "runId": chat, "nodeId": node_id, "released": false,
                "runtimeId": nodes::component_runtime(),
                "nativeMode": { "mode": "protected", "generation": null },
            }))?;
            db.change_run(
                &chat,
                crate::runs::RunChanges {
                    snapshot: Some(snapshot),
                    status: Some(RunStatus::Succeeded),
                    session_id: Some(Some("saved-session".into())),
                    boundary: Some(json!({
                        "nativePrincipals": [person],
                        "nativeAuthorityNodes": [node_id],
                        "nativeProvenanceUnknown": false,
                        "chatExecution": { "messageId": "first", "text": "Hello" },
                    })),
                    ..Default::default()
                },
            )?;
            let mut record = db.conversation_boundary(&chat)?.unwrap();
            record["nativePrincipals"] = json!([person]);
            record["nativeAuthorityNodes"] = json!([node_id]);
            record["nativeProvenanceUnknown"] = false.into();
            db.save_conversation_boundary(&record)?;
            stored.store_in(db, &chat)?;
            Ok(db.run(&chat)?.unwrap())
        })
        .await
        .unwrap();
    // The owner started before its turn left an environment to hold.
    let held = saved.held_environment.take();
    let checkpoint = Checkpoint::new(service.store.clone(), id, saved);
    checkpoint
        .update(|saved| saved.held_environment = held)
        .await
        .unwrap();
    Fixture {
        checkpoint,
        credentials: RunCredentials::default(),
        root,
        service,
        provider,
        run,
        node,
        attempt,
        controller,
        cancel: CancellationToken::new(),
        _server: server,
    }
}

impl Fixture {
    fn id(&self) -> String {
        text(&self.run, "chatId").to_owned()
    }

    /// Run the owner of the environment while `script` acts on the conversation.
    async fn hold(&self, script: impl Future<Output = ()>) -> bool {
        let mut run = self.run.clone();
        let mut account = None;
        let sensitive = History::default();
        let directory = self.service.config.data_dir.join("runs").join(self.id());
        tokio::fs::create_dir_all(&directory).await.unwrap();
        let mut execution = Execution {
            s: &self.service,
            id: self.id(),
            admission_revision: run["environmentAdmissionRevision"].clone(),
            run: &mut run,
            account: &mut account,
            preparation: None,
            cancel: &self.cancel,
            checkpoint: &self.checkpoint,
            sensitive: &sensitive,
            observation: None,
            provider: self.provider,
            directory,
            attempt_id: self.attempt.clone(),
            reservation: None,
            retained: false,
            construction: Some(idle::identity(&self.run)),
            turn: String::new(),
            output_probe: None,
        };
        let mut workspace = Workspace {
            prepared: json!({ "backend": "native", "isolated": true }),
            state_home: self.root.path().into(),
            env: Environment::new(),
            mcp: json!({}),
            authorization: crate::plugins::run_credentials::Authorization::new(
                &self.service,
                crate::capabilities::plugin_packages::Authority::default(),
                &self.credentials,
            ),
        };
        self.service
            .worker
            .active
            .lock()
            .await
            .insert(self.id(), self.cancel.clone());
        let mut window = ResumeWindow::default();
        let owner = async {
            let resumed = execution
                .wait_for_next_turn(&mut workspace, &mut window)
                .await
                .unwrap();
            if resumed && self.controller.access_reduced.load(Ordering::SeqCst) {
                self.service
                    .store
                    .transaction(|db| {
                        let mut agent = db.agent(crate::config::MAIN_AGENT_ID)?.unwrap();
                        agent.revision = crate::config::id();
                        agent.settings.access.projects = Some(Vec::new());
                        db.save_agent(&agent)
                    })
                    .await
                    .unwrap();
                execution.run_turns(workspace, None, window).await.unwrap();
            } else if resumed && self.controller.turn.lock().unwrap().is_some() {
                let sent = self
                    .send_turn(&mut execution, &mut workspace, &mut window)
                    .await;
                if let Err(error) = sent {
                    let returned = self.checkpoint.took_idle()
                        && execution.return_unsent(&error).await.unwrap();
                    if !returned {
                        self.record_failure(&error).await;
                    }
                }
            }
            if self.controller.fences.load(Ordering::SeqCst) {
                self.fence().await;
            }
            let worker = &self.service.worker;
            let mut active = worker.active.lock().await;
            worker.owner_left(&mut active, &self.id()).await;
            resumed
        };
        tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(owner, script).0
        })
        .await
        .expect("the owner did not decide")
    }

    async fn send_turn(
        &self,
        execution: &mut Execution<'_>,
        workspace: &mut Workspace,
        window: &mut ResumeWindow,
    ) -> Result<()> {
        let plan = nodes::workspace::runner_plan_path(&self.service, &self.attempt);
        tokio::fs::create_dir_all(plan.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&plan, br#"{"backend":"native"}"#)
            .await
            .unwrap();
        execution.turn = crate::config::id();
        let mut launch = Launch {
            delivery: None,
            native: None,
            binary: String::new(),
            args: Vec::new(),
            prompt: String::new(),
            wait_input: None,
        };
        execution
            .resume_environment(workspace, json!({}), &mut launch, window)
            .await
    }

    /// The worker records what its launch reported.
    async fn record_failure(&self, error: &Error) {
        crate::worker::execution::record_failure_fixture(
            &self.service,
            &self.checkpoint,
            &self.cancel,
            error,
            &[],
        )
        .await
        .unwrap();
    }

    /// The relay delivers a frame of the engine's adapter.
    async fn record_event(&self, event: Value) {
        let (tx, mut events) = tokio::sync::mpsc::channel(1);
        output::read_output(format!("{event}\n").as_bytes(), false, tx, Vec::new()).await;
        output::record(
            &self.service,
            &events.recv().await.unwrap(),
            &self.checkpoint,
            output::Attempt::default(),
            &[],
            &mut 0,
            &mut crate::performance::Activity::new("run", "attempt", "worker", Provider::Codex),
        )
        .await
        .unwrap();
    }

    /// What the worker does with every execution its launch leaves behind.
    async fn fence(&self) {
        let (service, checkpoint) = (&self.service, &self.checkpoint);
        let fenced = crate::worker::execution::fence(service, checkpoint)
            .await
            .unwrap();
        checkpoint.persist().await.unwrap();
        crate::worker::execution::release(service, checkpoint, None, fenced)
            .await
            .unwrap();
    }

    async fn idle(&self) {
        tokio::time::timeout(Duration::from_secs(15), async {
            while !self.marked().await {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the environment did not become idle");
        assert!(!self.controller.closed.load(Ordering::SeqCst));
    }

    /// When the environment of the next execution has to end.
    async fn next_deadline(&self) -> Option<i64> {
        let (store, id) = (&self.service.store, self.id());
        let saved = crate::worker::execution::load_to_start(store, &id);
        let saved = saved.await.unwrap().unwrap();
        Checkpoint::new(store.clone(), id, saved).deadline()
    }

    async fn marked(&self) -> bool {
        let id = self.id();
        self.service
            .store
            .read(move |db| {
                let saved = RunCheckpoint::load_in(db, &id)?.unwrap();
                idle::resting(db, &id, &saved)
            })
            .await
            .unwrap()
    }

    async fn follow_up_when_idle(&self) -> bool {
        self.hold(async {
            self.idle().await;
            self.follow_up(|_| {}).await;
        })
        .await
    }

    async fn mark_idle_before_restart(&self) {
        let id = self.id();
        self.service
            .store
            .transaction(move |db| {
                let held = RunCheckpoint::load_in(db, &id)?.unwrap().held_environment;
                let built = idle::identity(&db.run(&id)?.unwrap());
                assert!(idle::begin(db, &id, &held.unwrap(), &built)?.is_some());
                Ok(())
            })
            .await
            .unwrap();
    }

    /// Queue the next message as the conversation does, then wake its owner.
    async fn follow_up(&self, change: impl FnOnce(&mut Value) + Send + 'static) {
        self.queue_follow_up(change).await;
        self.service.worker.wake_held(&self.id()).await;
    }

    async fn queue_follow_up(&self, change: impl FnOnce(&mut Value) + Send + 'static) {
        let id = self.id();
        self.service
            .store
            .transaction(move |db| {
                let mut run = db.run(&id)?.unwrap();
                change(&mut run["snapshot"]);
                let mut saved = RunCheckpoint::load_in(db, &id)?.unwrap();
                saved.completed = Some(false);
                saved.turn_pending = Some(true);
                saved.remaining_ms = Some(crate::run_limits::budget_ms(&run["snapshot"]["agent"]));
                saved.native_resume =
                    saved
                        .held_environment
                        .as_ref()
                        .map(|held| NativeResume::Preparing {
                            deadline: held.expires_at,
                        });
                saved.store_in(db, &id)?;
                db.change_run(
                    &id,
                    crate::runs::RunChanges {
                        snapshot: Some(serde_json::from_value(run["snapshot"].clone())?),
                        status: Some(RunStatus::Queued),
                        boundary: Some(json!({
                            "chatExecution": { "messageId": "second", "text": "Next" },
                        })),
                        ..Default::default()
                    },
                )?;
                Ok(())
            })
            .await
            .unwrap();
    }

    async fn status(&self) -> RunStatus {
        self.service
            .store
            .run_state(&self.id())
            .await
            .unwrap()
            .status
    }

    /// The accepted message waits for an ordinary start and nothing failed.
    async fn assert_returned_to_queue(&self) {
        assert!(self.controller.closed.load(Ordering::SeqCst));
        let saved = self.checkpoint.snapshot().await;
        assert!(saved.held_environment.is_none());
        assert!(saved.native_resume.is_none());
        assert!(saved.settled().is_none());
        assert_eq!(saved.turn_pending, Some(true));
        let run = self.service.store.run_state(&self.id()).await.unwrap();
        assert_eq!(run.status, RunStatus::Queued);
        // A manager lost before the fence must find the environment to stop.
        assert!(run.recovery_pending);
        self.assert_no_error().await;
    }

    async fn assert_closed_quietly(&self) {
        assert!(self.controller.closed.load(Ordering::SeqCst));
        let saved = self.checkpoint.snapshot().await;
        assert!(saved.held_environment.is_none());
        assert_eq!(saved.settled().unwrap().status, RunStatus::Succeeded);
        assert_eq!(self.status().await, RunStatus::Succeeded);
        self.assert_no_error().await;
    }

    async fn assert_no_error(&self) {
        let id = self.id();
        let errors: i64 = self
            .service
            .store
            .read(move |db| {
                Ok(db.0.query_row(
                    "SELECT count(*) FROM events WHERE chat_id=? AND type='error'",
                    [id],
                    |row| row.get(0),
                )?)
            })
            .await
            .unwrap();
        assert_eq!(errors, 0);
    }
}

#[tokio::test]
async fn a_disabled_window_closes_the_environment_with_its_turn() {
    let fixture = fixture(Provider::Codex, Duration::ZERO).await;
    assert!(!fixture.hold(async {}).await);
    assert!(!fixture.marked().await);
    fixture.assert_closed_quietly().await;
}

#[tokio::test]
async fn a_close_follow_up_reuses_the_environment_for_both_engines() {
    for provider in [Provider::Claude, Provider::Codex] {
        let fixture = fixture(provider, WINDOW).await;
        let resumed = fixture
            .hold(async {
                fixture.idle().await;
                // These belong to one turn: its new engine starts with them.
                fixture
                    .follow_up(|snapshot| {
                        snapshot["agent"]["model"] = "another-model".into();
                        snapshot["agent"]["reasoning"] = "low".into();
                        snapshot["agent"]["revision"] = crate::config::id().into();
                        snapshot["task"]["prompt"] = "Next".into();
                    })
                    .await;
            })
            .await;
        assert!(resumed, "{provider:?}");
        assert!(!fixture.controller.closed.load(Ordering::SeqCst));
        assert!(!fixture.marked().await);
        assert_eq!(fixture.status().await, RunStatus::Running);
        let saved = fixture.checkpoint.snapshot().await;
        assert_eq!(saved.held_environment.unwrap().attempt, fixture.attempt);
        assert!(
            fixture.service.worker.held.lock().await.is_empty(),
            "a running turn counts as provider work again"
        );
    }
}

#[tokio::test]
async fn a_message_no_engine_received_starts_again_in_a_new_environment() {
    for (reply, disk) in [
        (TurnReply::Refused, Disk::Flushed),
        (TurnReply::Refused, Disk::Pending),
        (
            TurnReply::NotSent(protocol::RESUME_ATTACHMENTS_UNAVAILABLE),
            Disk::Flushed,
        ),
        (
            TurnReply::NotSent(protocol::RESUME_STAGING_FAILED),
            Disk::Flushed,
        ),
        (
            TurnReply::NotSent(protocol::RESUME_DEADLINE_ELAPSED),
            Disk::Flushed,
        ),
        // Waiting for storage would keep a place that pressure cannot release.
        (
            TurnReply::NotSent(protocol::RESUME_PAUSED_BY_STORAGE),
            Disk::Flushed,
        ),
    ] {
        let case = format!("{reply:?} {disk:?}");
        let fixture = fixture(Provider::Codex, WINDOW).await;
        *fixture.controller.turn.lock().unwrap() = Some(reply);
        *fixture.controller.disk.lock().unwrap() = disk;
        let resumed = fixture.follow_up_when_idle().await;
        assert!(resumed, "{case}");
        assert_eq!(*fixture.controller.turns.lock().unwrap(), 1, "{case}");
        let check = async |to_stop: bool| {
            let saved = fixture.checkpoint.snapshot().await;
            assert!(saved.held_environment.is_none(), "{case}");
            assert!(saved.native_resume.is_none(), "{case}");
            assert!(saved.settled().is_none(), "{case}");
            assert_eq!(saved.launched_turn.as_deref(), Some("first"), "{case}");
            assert_eq!(saved.turn_pending, Some(true), "{case}");
            assert_eq!(saved.controller_recoveries(), 0, "{case}");
            let id = fixture.id();
            let run = fixture.service.store.run_state(&id).await.unwrap();
            assert_eq!(run.status, RunStatus::Queued, "{case}");
            // Until its fence, a restarted manager must find the environment.
            assert_eq!(run.recovery_pending, to_stop, "{case}");
            fixture.assert_no_error().await;
        };
        check(true).await;
        // The old environment can still be writing files the message needs.
        fixture.fence().await;
        check(disk == Disk::Pending).await;
    }
}

/// An environment held for its background work, whose storage is paused when the
/// next message arrives. The relay loses a query, then the storage is usable.
#[tokio::test]
async fn a_lost_readiness_query_keeps_the_environment_and_sends_the_message_once() {
    let fixture = fixture(Provider::Codex, Duration::ZERO).await;
    fixture.controller.jobs.store(true, Ordering::SeqCst);
    *fixture.controller.turn.lock().unwrap() =
        Some(TurnReply::NotSent(protocol::RESUME_PAUSED_BY_STORAGE));
    *fixture.controller.readiness.lock().unwrap() =
        vec![StatusCode::SERVICE_UNAVAILABLE, StatusCode::OK];
    let resumed = fixture.hold(fixture.follow_up(|_| {})).await;
    assert!(resumed);
    assert_eq!(
        *fixture.controller.turns.lock().unwrap(),
        2,
        "one refused, one accepted"
    );
    assert!(!fixture.controller.closed.load(Ordering::SeqCst));
    assert_eq!(fixture.status().await, RunStatus::Running);
    let saved = fixture.checkpoint.snapshot().await;
    assert_eq!(saved.held_environment.unwrap().attempt, fixture.attempt);
    assert_eq!(saved.launched_turn.as_deref(), Some("second"));
    fixture.assert_no_error().await;
}

/// A controller that refuses the wait ends it. The first error names the refusal;
/// the pending disk then replaces it as the outcome and keeps the disk fenced.
#[tokio::test]
async fn a_refused_storage_wait_stays_resumable_while_its_disk_is_pending() {
    let fixture = fixture(Provider::Codex, Duration::ZERO).await;
    fixture.controller.jobs.store(true, Ordering::SeqCst);
    fixture.controller.fences.store(true, Ordering::SeqCst);
    *fixture.controller.disk.lock().unwrap() = Disk::Pending;
    *fixture.controller.turn.lock().unwrap() =
        Some(TurnReply::NotSent(protocol::RESUME_PAUSED_BY_STORAGE));
    *fixture.controller.readiness.lock().unwrap() = vec![StatusCode::CONFLICT];
    let id = fixture.id();
    fixture
        .service
        .store
        .transaction(move |db| {
            // What the first turn recorded together with its session.
            let resumable = crate::runs::RunChanges {
                resume_available: Some(true),
                ..Default::default()
            };
            db.change_run(&id, resumable).map(|_| ())
        })
        .await
        .unwrap();
    assert!(fixture.hold(fixture.follow_up(|_| {})).await);

    assert_eq!(*fixture.controller.turns.lock().unwrap(), 1, "never resent");
    let saved = fixture.checkpoint.snapshot().await;
    assert!(!saved.native_replay_refused());
    assert_eq!(saved.launched_turn.as_deref(), Some("first"));
    let id = fixture.id();
    let (run, events, saved, next_waits) = fixture
        .service
        .store
        .transaction(move |db| {
            Ok((
                db.run_state(&id)?.unwrap(),
                db.events_before(&id, i64::MAX)?.0,
                RunCheckpoint::load_in(db, &id)?.unwrap(),
                RunCheckpoint::hold_for_failed_native_cleanup_in(db, &id)?,
            ))
        })
        .await
        .unwrap();
    let messages: Vec<_> = events.iter().map(|event| event.text.as_str()).collect();
    let position = |text: &str| messages.iter().position(|message| *message == text);
    let refused = position("Execution environment rejected the request.");
    let pending = position("Disk pending.");
    assert!(refused.is_some() && refused < pending, "{messages:?}");
    assert_eq!(run.status, RunStatus::Failed);
    assert_eq!(run.error.as_deref(), Some("Disk pending."));
    assert!(run.resume_available);
    assert_eq!(saved.finalization_error(), Some("Disk pending."));
    assert!(next_waits, "a resume first waits for this disk to close");
}

/// What ends the turn of an engine that took over an idle environment.
#[derive(Clone, Copy, Debug)]
enum Ending {
    ConnectionLost,
    ProviderError,
    Stop,
    Restart,
    Shutdown,
    Maintenance,
}

/// Once its engine confirmed the message, the turn recovers, retries, resumes
/// and pauses like one started in a new environment. Before that, none of these
/// may send the message again.
#[tokio::test]
async fn a_confirmed_message_follows_the_rules_of_a_new_environment() {
    for ending in [
        Ending::ConnectionLost,
        Ending::ProviderError,
        Ending::Stop,
        Ending::Restart,
        Ending::Shutdown,
        Ending::Maintenance,
    ] {
        for confirmed in [true, false] {
            check_ending(ending, confirmed).await;
        }
    }
}

async fn check_ending(ending: Ending, confirmed: bool) {
    let case = format!("{ending:?}, confirmed {confirmed}");
    let fixture = fixture(Provider::Codex, WINDOW).await;
    *fixture.controller.turn.lock().unwrap() = Some(TurnReply::Accepted);
    let resumed = fixture.follow_up_when_idle().await;
    assert!(resumed, "{case}");
    let (service, checkpoint) = (&fixture.service, &fixture.checkpoint);
    // The relay of the accepted turn has started.
    let attempt = fixture.attempt.clone();
    checkpoint
        .update(|saved| {
            saved.turn_pending = None;
            saved.progress = Some(crate::worker::progress::Progress::launched(
                "execution".into(),
                Some(attempt),
                None,
                Some("second".into()),
                0,
            ));
        })
        .await
        .unwrap();
    let dispatched = checkpoint.snapshot().await.native_resume;
    assert!(
        matches!(dispatched, Some(NativeResume::Dispatched { .. })),
        "{case}"
    );
    if confirmed {
        fixture
            .record_event(json!({ "type": "chat.delivered", "messageId": "second" }))
            .await;
    }

    let id = fixture.id();
    let retries = confirmed && matches!(ending, Ending::ConnectionLost | Ending::ProviderError);
    match ending {
        Ending::ConnectionLost => {
            let error = Error::unavailable("The node is unreachable.");
            fixture.record_failure(&error).await;
            let saved = checkpoint.snapshot().await;
            assert_eq!(saved.settled().is_none(), confirmed, "{case}");
            assert_eq!(
                saved.controller_recoveries(),
                u64::from(confirmed),
                "{case}"
            );
        }
        Ending::Stop => {
            fixture.cancel.cancel();
            fixture
                .record_failure(&Error::conflict("Execution stopped."))
                .await;
            let saved = checkpoint.snapshot().await;
            let settled = saved.settled().unwrap();
            assert_eq!(settled.status, RunStatus::Cancelled, "{case}");
            assert_eq!(
                settled.summary.as_deref()
                    == Some("Run stopped. You can resume this conversation."),
                confirmed,
                "{case}"
            );
        }
        Ending::ProviderError => {
            let retried = service
                .store
                .transaction(move |db| {
                    let mut saved = RunCheckpoint::load_in(db, &id)?.unwrap();
                    let cause = crate::run_retry::Cause {
                        kind: cairn_contracts::FailureKind::Server,
                        message: "The model is overloaded.".into(),
                        startup: false,
                    };
                    saved.provider_failed = Some(true);
                    saved.provider_failure_attempt = saved.runner_id().map(str::to_owned);
                    saved.terminal_code = Some(Some(1));
                    saved.retry_cause = Some(Some(cause.clone()));
                    assert!(saved.confirmed_provider_failure().is_some());
                    let state = db.run_state(&id)?.unwrap();
                    let run = db.run(&id)?.unwrap();
                    crate::worker::retry::schedule_in(db, &id, &mut saved, &state, &run, cause)
                })
                .await
                .unwrap();
            assert_eq!(retried, confirmed, "{case}");
        }
        Ending::Restart | Ending::Shutdown => {
            let shutdown = matches!(ending, Ending::Shutdown);
            if shutdown {
                service.shutdown.cancel();
                let error = Error::conflict("Worker is restarting");
                fixture.record_failure(&error).await;
                assert_eq!(fixture.status().await, RunStatus::Queued, "{case}");
            }
            let restart = |db: &mut crate::store::Db<'_>| crate::worker::restore_after_restart(db);
            service.store.transaction(restart).await.unwrap();
            let saved = RunCheckpoint::load(&service.store, &id)
                .await
                .unwrap()
                .unwrap();
            assert!(saved.held_environment.is_none(), "{case}");
            assert_eq!(saved.native_replay_refused(), !confirmed, "{case}");
            // A later failure must not be read as the end of a hold.
            assert_eq!(
                saved.retired_environment_deadline.is_none(),
                confirmed,
                "{case}"
            );
            // The turn was not background work, and is recovered as any other.
            let chat = id.clone();
            let events = service
                .store
                .read(move |db| db.events_before(&chat, i64::MAX));
            let (events, _) = events.await.unwrap();
            let recovering = "Recovering after worker restart";
            let last = &events.last().unwrap().text;
            assert!(!last.starts_with("Background work"), "{case}: {last}");
            assert_eq!(last == recovering, !shutdown, "{case}: {last}");
            let run = service.store.run_state(&id).await.unwrap();
            assert_eq!(run.status, RunStatus::Queued, "{case}");
            if !shutdown {
                assert_eq!(run.account_wait_reason, Some(format!("{recovering}.")));
            }
        }
        Ending::Maintenance => {
            let run = service.store.run(&id).await.unwrap();
            let mut saved = checkpoint.snapshot().await;
            let turn_id = saved.native_recovery_turn.clone().unwrap();
            saved.record_native_pause(
                &run,
                "execution",
                dispatched,
                crate::background_jobs::controller::TurnReceipt {
                    attempt_id: fixture.attempt.clone(),
                    generation: "generation".into(),
                    turn_id,
                    code: crate::background_jobs::environment::NATIVE_TURN_PAUSED,
                    log_start: 0,
                    log_end: 0,
                },
            );
            assert!(saved.native_turn_paused(), "{case}");
            // Only an uncertain message inherits the deadline of its old hold.
            assert_eq!(saved.native_resume.is_none(), confirmed, "{case}");
        }
    }
    if retries {
        assert_eq!(fixture.next_deadline().await, None, "{case}");
    }
}

/// Claude Code can refuse to start, for example without its required settings.
/// The person can then resume, as after the same refusal in a new environment.
#[tokio::test]
async fn an_engine_that_reports_its_failure_leaves_no_uncertain_delivery() {
    for startup in [false, true] {
        let fixture = fixture(Provider::Claude, WINDOW).await;
        *fixture.controller.turn.lock().unwrap() = Some(TurnReply::Accepted);
        let resumed = fixture.follow_up_when_idle().await;
        assert!(resumed);
        assert!(fixture.checkpoint.snapshot().await.native_replay_refused());
        let mut error = json!({ "message": "Required settings are unavailable." });
        if startup {
            error["code"] = "cairn_startup_timeout".into();
            error["recoveryPhase"] = "startup".into();
        }
        fixture
            .record_event(json!({ "type": "turn.failed", "error": error }))
            .await;
        // An unconfirmed failure to start still waits for its receipt.
        let saved = fixture.checkpoint.snapshot().await;
        assert_eq!(saved.native_replay_refused(), startup);
        assert!(saved.provider_failed());
        assert_eq!(saved.launched_turn.as_deref(), Some("second"));
    }
}

/// Codex can fail before it submits the message. Its retry then starts a new
/// environment, and no rule of the old one applies to it.
#[tokio::test]
async fn an_engine_that_did_not_start_leaves_an_ordinary_retry() {
    // A pause can follow a submission: the same message was launched before.
    for paused_before in [false, true] {
        let fixture = fixture(Provider::Codex, WINDOW).await;
        *fixture.controller.turn.lock().unwrap() = Some(TurnReply::Accepted);
        let resumed = fixture.follow_up_when_idle().await;
        assert!(resumed);
        let (service, id) = (&fixture.service, fixture.id());
        let saved = service
            .store
            .transaction(move |db| {
                let mut saved = RunCheckpoint::load_in(db, &id)?.unwrap();
                assert_eq!(saved.launched_turn_before.as_deref(), Some("first"));
                if paused_before {
                    saved.launched_turn_before = saved.launched_turn.clone();
                }
                let cause = crate::run_retry::Cause {
                    kind: cairn_contracts::FailureKind::Connection,
                    message: "Codex did not start.".into(),
                    startup: true,
                };
                saved.turn_pending = None;
                saved.provider_failed = Some(true);
                saved.provider_failure_attempt = saved.runner_id().map(str::to_owned);
                saved.turn_failure_confirmed = Some(true);
                saved.retry_cause = Some(Some(cause.clone()));
                assert_eq!(saved.confirmed_provider_failure(), Some(&cause));
                let state = db.run_state(&id)?.unwrap();
                let run = db.run(&id)?.unwrap();
                assert!(crate::worker::retry::schedule_in(
                    db, &id, &mut saved, &state, &run, cause,
                )?);
                saved.store_in(db, &id)?;
                Ok(saved)
            })
            .await
            .unwrap();
        let kept = matches!(saved.native_resume, Some(NativeResume::Preparing { .. }));
        assert_eq!(kept, paused_before);
        assert_eq!(saved.native_resume.is_none(), !paused_before);
        let earlier = if paused_before { "second" } else { "first" };
        assert_eq!(saved.launched_turn.as_deref(), Some(earlier));
        assert_eq!(fixture.status().await, RunStatus::Queued);
        // A pause may have used the old environment for longer: its cutoff stays.
        assert_eq!(fixture.next_deadline().await.is_some(), paused_before);
    }
}

/// A restart can fall between accepting a message and sending it. An earlier
/// message that took the environment can have left background work in it.
#[tokio::test]
async fn a_restart_before_dispatch_returns_the_message_that_took_the_environment() {
    for (taken_by, disk) in [
        ("second", Disk::Flushed),
        ("second", Disk::Pending),
        ("first", Disk::Flushed),
    ] {
        let lost_work = taken_by == "first";
        let fixture = fixture(Provider::Codex, WINDOW).await;
        *fixture.controller.disk.lock().unwrap() = disk;
        *fixture.controller.turn.lock().unwrap() = Some(TurnReply::Accepted);
        let resumed = fixture.follow_up_when_idle().await;
        assert!(resumed);
        let (service, id) = (&fixture.service, fixture.id());
        let events = service
            .store
            .transaction(move |db| {
                let mut saved = RunCheckpoint::load_in(db, &id)?.unwrap();
                saved.native_resume = Some(NativeResume::Preparing {
                    deadline: now() + 60_000,
                });
                saved.native_recovery_turn = None;
                saved.launched_turn = Some("first".into());
                saved.turn_pending = Some(true);
                saved.store_in(db, &id)?;
                idle::hand_over(db, &id, taken_by)?;
                assert_eq!(db.run_state(&id)?.unwrap().status, RunStatus::Running);
                crate::worker::restore_after_restart(db)?;
                assert_eq!(db.run_state(&id)?.unwrap().status, RunStatus::Queued);
                db.events_before(&id, i64::MAX)
            })
            .await
            .unwrap();
        let last = &events.0.last().unwrap().text;
        assert_eq!(last.starts_with("Background work was"), lost_work, "{last}");
        assert_eq!(last == "Recovering after worker restart", !lost_work);
        assert_eq!(fixture.marked().await, !lost_work);
        if lost_work {
            continue;
        }

        // The old environment can still be writing files the message needs.
        let queued = service.store.run(&fixture.id()).await.unwrap();
        crate::recovery::fence(service, &queued).await.unwrap();
        let run = service.store.run_state(&fixture.id()).await.unwrap();
        assert_eq!(run.status, RunStatus::Queued, "{disk:?}");
        assert!(run.error.is_none(), "{disk:?}");
        let id = fixture.id();
        let saved = RunCheckpoint::load(&service.store, &id).await;
        let saved = saved.unwrap().unwrap();
        assert!(saved.finalization_error().is_none(), "{disk:?}");
        assert!(saved.settled().is_none() && saved.native_resume.is_none());
        assert_eq!(saved.turn_pending, Some(true));
        assert_eq!(
            saved.pending_native_cleanup().is_some(),
            disk == Disk::Pending
        );
        fixture.assert_no_error().await;
    }
}

/// The agent is saved just before the message is sent. Its new rights refuse
/// this environment, and the ordinary start then decides with those rights.
#[tokio::test]
async fn a_message_whose_preparation_starts_again_and_fails_returns_to_the_queue() {
    let fixture = fixture(Provider::Codex, WINDOW).await;
    let reduced = &fixture.controller.access_reduced;
    reduced.store(true, Ordering::SeqCst);
    let resumed = fixture.follow_up_when_idle().await;
    assert!(resumed);
    assert_eq!(*fixture.controller.turns.lock().unwrap(), 0);
    let saved = fixture.checkpoint.snapshot().await;
    assert!(saved.held_environment.is_none());
    assert_eq!(saved.launched_turn.as_deref(), Some("first"));
    assert_eq!(saved.turn_pending, Some(true));
    assert_eq!(fixture.status().await, RunStatus::Queued);
    fixture.assert_no_error().await;
}

#[tokio::test]
async fn a_message_an_engine_may_have_received_is_never_queued_again() {
    for reply in [TurnReply::Accepted, TurnReply::Lost] {
        let fixture = fixture(Provider::Codex, WINDOW).await;
        *fixture.controller.turn.lock().unwrap() = Some(reply);
        let resumed = fixture.follow_up_when_idle().await;
        assert!(resumed, "{reply:?}");
        assert_eq!(*fixture.controller.turns.lock().unwrap(), 1, "{reply:?}");
        let saved = fixture.checkpoint.snapshot().await;
        assert_eq!(saved.launched_turn.as_deref(), Some("second"), "{reply:?}");
        assert!(!fixture.marked().await, "{reply:?}");
        // A lost answer ends the turn: another start could run it twice.
        let ended = saved.settled().map(|settlement| settlement.status);
        let expected = (reply == TurnReply::Lost).then_some(RunStatus::Failed);
        assert_eq!(ended, expected, "{reply:?}");
    }
}

/// Background work can hold an environment while a message changes the
/// conversation's settings. The next message needs them applied.
#[tokio::test]
async fn an_environment_built_with_other_settings_does_not_rest() {
    let fixture = fixture(Provider::Codex, WINDOW).await;
    let id = fixture.id();
    fixture
        .service
        .store
        .transaction(move |db| {
            let mut run = db.run(&id)?.unwrap();
            run["snapshot"]["agent"]["instructions"] = "Changed while held".into();
            db.change_run(
                &id,
                crate::runs::RunChanges::snapshot(serde_json::from_value(run["snapshot"].clone())?),
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(!fixture.hold(async {}).await);
    fixture.assert_closed_quietly().await;
}

#[tokio::test]
async fn an_unused_environment_closes_at_the_end_of_its_window() {
    let fixture = fixture(Provider::Claude, Duration::from_millis(300)).await;
    let started = std::time::Instant::now();
    assert!(!fixture.hold(fixture.idle()).await);
    assert!(started.elapsed() < Duration::from_secs(10));
    fixture.assert_closed_quietly().await;
}

#[tokio::test]
async fn a_changed_construction_or_right_starts_a_new_environment() {
    for field in ["instructions", "plugins", "access", "skills", "projects"] {
        let fixture = fixture(Provider::Codex, WINDOW).await;
        let resumed = fixture
            .hold(async {
                fixture.idle().await;
                fixture
                    .follow_up(move |snapshot| match field {
                        "instructions" => snapshot["agent"][field] = "Different".into(),
                        "plugins" => snapshot["agent"][field] = json!([crate::config::id()]),
                        "access" => snapshot["agent"][field]["sandbox"] = "read-only".into(),
                        "skills" => {
                            snapshot[field] =
                                json!([{ "name": "new", "path": "new", "content": "New" }]);
                        }
                        _ => {
                            snapshot[field] = json!([{
                                "id": crate::config::id(), "name": "New", "path": "/new",
                                "description": "", "sourceMode": "local", "baseBranch": "main",
                                "origin": "", "source": null, "revision": "one", "createdAt": 1,
                            }]);
                        }
                    })
                    .await;
            })
            .await;
        assert!(!resumed, "{field}");
        fixture.assert_returned_to_queue().await;
    }
}

#[tokio::test]
async fn a_lost_environment_leaves_the_message_for_an_ordinary_start() {
    for failure in [
        (StatusCode::NOT_FOUND, "not_found"),
        (StatusCode::BAD_GATEWAY, protocol::CONTROL_INTERRUPTED),
        (StatusCode::BAD_GATEWAY, protocol::INVALID_CONTROL_FRAME),
    ] {
        let fixture = fixture(Provider::Codex, WINDOW).await;
        let resumed = fixture
            .hold(async {
                fixture.idle().await;
                *fixture.controller.unreachable.lock().unwrap() = Some(failure);
                fixture.follow_up(|_| {}).await;
            })
            .await;
        assert!(!resumed, "{failure:?}");
        fixture.assert_returned_to_queue().await;
    }
}

#[tokio::test]
async fn revoked_access_ends_the_hold_without_failing_the_finished_turn() {
    let fixture = fixture(Provider::Claude, WINDOW).await;
    let resumed = fixture
        .hold(async {
            fixture.idle().await;
            fixture
                .service
                .store
                .transaction(|db| db.set("native-authority", &json!({}), None))
                .await
                .unwrap();
            fixture.follow_up(|_| {}).await;
        })
        .await;
    assert!(!resumed);
    fixture.assert_returned_to_queue().await;
}

#[tokio::test]
async fn a_withdrawn_credential_connection_closes_the_idle_environment() {
    let mut fixture = fixture(Provider::Claude, WINDOW).await;
    let store = &fixture.service.store;
    fixture.credentials = store
        .transaction(|db| {
            let mut connection = crate::plugins::connections::Connection::draft(
                &crate::config::id(),
                "fixture",
                json!({}),
                Vec::new(),
            );
            connection.name = "Fixture".into();
            connection.revision = "first".into();
            connection.enabled = true;
            db.save_plugin_version("fixture", "1", &"0".repeat(64))?;
            db.save_plugin_instance(&connection)?;
            let agent = db.agent(crate::config::MAIN_AGENT_ID)?.unwrap();
            Ok(RunCredentials::supplied_by(
                crate::config::MAIN_AGENT_ID,
                &agent.revision,
                &connection,
            ))
        })
        .await
        .unwrap();
    let resumed = fixture
        .hold(async {
            fixture.idle().await;
            tokio::time::sleep(Duration::from_millis(1500)).await;
            assert!(!fixture.controller.closed.load(Ordering::SeqCst));
            store
                .transaction(|db| {
                    let mut connection = db.plugin_instances()?.remove(0);
                    connection.enabled = false;
                    db.save_plugin_instance(&connection)
                })
                .await
                .unwrap();
        })
        .await;
    assert!(!resumed);
    fixture.assert_closed_quietly().await;
}

#[tokio::test]
async fn work_waiting_for_a_node_takes_the_place_of_its_idle_environment() {
    let fixture = fixture(Provider::Codex, WINDOW).await;
    let worker = &fixture.service.worker;
    let resumed = fixture
        .hold(async {
            fixture.idle().await;
            worker.release_idle_nodes(&[crate::config::id()]).await;
            tokio::time::sleep(Duration::from_millis(1200)).await;
            assert!(!fixture.controller.closed.load(Ordering::SeqCst));
            let node = vec![fixture.node.clone()];
            worker.release_idle_nodes(&node).await;
        })
        .await;
    assert!(!resumed);
    fixture.assert_closed_quietly().await;
}

#[tokio::test]
async fn an_idle_environment_never_uses_the_last_slot_or_a_restricted_node() {
    for restriction in [
        "slot",
        "reserve",
        "drain",
        "maintenance",
        "pressure",
        "revoked",
        "exclusive",
        "runtime",
        "mode",
        "deployment",
    ] {
        let fixture = fixture(Provider::Codex, WINDOW).await;
        let node = fixture.node.clone();
        let resumed = fixture
            .hold(async {
                fixture.idle().await;
                fixture
                    .service
                    .store
                    .transaction(move |db| {
                        let mut current = db.node_boundary(&node)?.unwrap();
                        match restriction {
                            "slot" => {
                                db.put_attempt_fixture(&json!({ "nodeId": node }))?;
                            }
                            // Two slots stay free, but this node keeps three for people.
                            "reserve" => {
                                current["slots"] = 24.into();
                                for _ in 0..21 {
                                    db.put_attempt_fixture(&json!({ "nodeId": node }))?;
                                }
                            }
                            "drain" => current["accepting"] = false.into(),
                            "maintenance" => current["maintenance"] = "update".into(),
                            "pressure" => current["pressure"] = "disk".into(),
                            "revoked" => current["revoked"] = true.into(),
                            "exclusive" => {
                                let reservation = serde_json::from_value(json!({
                                    "id": crate::config::id(), "nodeId": node,
                                    "ownerChatId": crate::config::id(),
                                    "ownerAttemptId": crate::config::id(),
                                    "memberAttemptIds": [], "reason": "Benchmark",
                                    "input": {
                                        "reason": "Benchmark", "durationSeconds": 60,
                                        "waitSeconds": 60,
                                    },
                                    "createdAt": now(), "order": 1,
                                    "waitUntil": now() + 60_000, "state": "queued",
                                }))?;
                                db.save_exclusive_reservation(&reservation)?;
                            }
                            "runtime" => current["runtimeId"] = "newer".into(),
                            "mode" => {
                                let generation = crate::config::id();
                                current["nativeModeRequest"] =
                                    json!({ "mode": "protected", "generation": generation });
                                current["nativeModeObserved"] = json!({
                                    "mode": "protected", "generation": generation,
                                    "status": "applied",
                                });
                            }
                            _ => db.set("deployment-lease", &"owner".into(), None)?,
                        }
                        db.save_node_boundary(&current)?;
                        Ok(())
                    })
                    .await
                    .unwrap();
            })
            .await;
        assert!(!resumed, "{restriction}");
        fixture.assert_closed_quietly().await;
    }
}

#[tokio::test]
async fn a_conversation_that_cannot_continue_directly_keeps_no_environment() {
    for reason in [
        "nothing",
        "timeout",
        "lifetime",
        "microvm",
        "opencode",
        "antigravity",
        "expiring",
        "paused",
        "wakeup",
        "delegated",
    ] {
        let fixture = fixture(Provider::Codex, WINDOW).await;
        let id = fixture.id();
        fixture
            .service
            .store
            .transaction(move |db| {
                let mut chat = db.conversation(&id)?.unwrap();
                match reason {
                    "nothing" => {}
                    "timeout" | "opencode" | "antigravity" => {
                        let mut run = db.run(&id)?.unwrap();
                        if reason == "timeout" {
                            run["snapshot"]["agent"]["timeoutMinutes"] = 30.into();
                        } else {
                            run["snapshot"]["agent"]["provider"] = reason.into();
                        }
                        db.change_run(
                            &id,
                            crate::runs::RunChanges::snapshot(serde_json::from_value(
                                run["snapshot"].clone(),
                            )?),
                        )?;
                    }
                    "lifetime" => {
                        let mut saved = RunCheckpoint::load_in(db, &id)?.unwrap();
                        saved.held_environment.as_mut().unwrap().expires_at =
                            now() + 11 * 60 * 60_000;
                        saved.store_in(db, &id)?;
                    }
                    "microvm" => {
                        let mut saved = RunCheckpoint::load_in(db, &id)?.unwrap();
                        saved.prepared = Some(Some(json!({ "backend": "firecracker" })));
                        saved.store_in(db, &id)?;
                    }
                    "expiring" => {
                        crate::environment_expiration::request_in(
                            db,
                            &id,
                            &Expiration::new(Cause::NodeChange),
                            true,
                        )?;
                        chat = db.conversation(&id)?.unwrap();
                    }
                    "paused" => chat.paused = true,
                    "wakeup" => {
                        chat.wakeup = Some(serde_json::from_value(json!({
                            "id": "wake", "messageId": "first", "reason": "Wait",
                            "seconds": 60, "createdAt": now(), "wakeAt": now() + 60_000,
                        }))?);
                    }
                    _ => {
                        let parent = crate::config::id();
                        db.save_conversation_boundary(
                            &json!({ "id": parent, "agentId": crate::config::MAIN_AGENT_ID }),
                        )?;
                        chat.requested_by = Some(cairn_contracts::ConversationRequester {
                            chat_id: parent,
                            request_id: None,
                        });
                    }
                }
                db.save_conversation(&chat)?;
                let saved = RunCheckpoint::load_in(db, &id)?.unwrap();
                let held = saved.held_environment.unwrap();
                let built = idle::identity(&db.run(&id)?.unwrap());
                assert_eq!(
                    idle::begin(db, &id, &held, &built)?.is_some(),
                    reason == "nothing",
                    "{reason}"
                );
                Ok(())
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn background_work_keeps_the_ordinary_hold() {
    let fixture = fixture(Provider::Claude, WINDOW).await;
    fixture.controller.jobs.store(true, Ordering::SeqCst);
    let node = vec![fixture.node.clone()];
    let resumed = fixture
        .hold(async {
            while *fixture.controller.activity.lock().unwrap() < 2 {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(!fixture.marked().await);
            fixture.service.worker.release_idle_nodes(&node).await;
            fixture.follow_up(|_| {}).await;
        })
        .await;
    assert!(resumed);
}

impl Fixture {
    fn activity(&self) -> usize {
        *self.controller.activity.lock().unwrap()
    }

    async fn activity_after(&self, polls: usize) {
        let until = self.activity() + polls;
        while self.activity() < until {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

/// The message an environment returned for a Docker check that timed out.
const INTERNAL: &str = "An internal error occurred. Check the server logs.";

#[tokio::test]
async fn an_unanswered_container_check_ends_a_finished_turn_hold_quietly() {
    let fixture = fixture(Provider::Claude, WINDOW).await;
    // A container left by the finished turn keeps an ordinary hold.
    fixture.controller.containers.store(true, Ordering::SeqCst);
    let resumed = fixture
        .hold(async {
            fixture.activity_after(2).await;
            assert!(!fixture.marked().await);
            *fixture.controller.activity_refusal.lock().unwrap() = Some(INTERNAL);
            // A second check proves the first refusal was answered by waiting.
            fixture.activity_after(2).await;
            assert!(!fixture.controller.closed.load(Ordering::SeqCst));
        })
        .await;
    assert!(!resumed);
    fixture.assert_closed_quietly().await;
    let id = fixture.id();
    let diagnostics: Vec<String> = fixture
        .service
        .store
        .read(move |db| {
            let mut rows =
                db.0.prepare("SELECT text FROM events WHERE chat_id=? AND type='diagnostic'")?;
            let texts = rows.query_map([id], |row| row.get(0))?;
            Ok(texts.collect::<rusqlite::Result<_>>()?)
        })
        .await
        .unwrap();
    assert_eq!(diagnostics, [DOCKER_UNANSWERED]);
}

#[tokio::test]
async fn a_late_refusal_leaves_the_environment_to_a_queued_message() {
    check_late_refusal(false).await;
}

#[tokio::test]
async fn a_late_refusal_leaves_a_requested_stop_cancelled() {
    check_late_refusal(true).await;
}

/// The last refusal of the grace period can arrive after the conversation moved on.
async fn check_late_refusal(stop: bool) {
    let fixture = fixture(Provider::Codex, WINDOW).await;
    fixture.controller.containers.store(true, Ordering::SeqCst);
    let id = fixture.id();
    let resumed = fixture
        .hold(async {
            fixture.activity_after(1).await;
            *fixture.controller.activity_refusal.lock().unwrap() = Some(INTERNAL);
            fixture.activity_after(2).await;
            let reply = fixture.controller.replies.lock().await;
            fixture.activity_after(1).await;
            // This refusal arrives after the grace period of the first one.
            tokio::time::sleep(Duration::from_secs(3)).await;
            if stop {
                let id = id.clone();
                let request = move |db: &mut crate::store::Db<'_>| {
                    db.change_run(
                        &id,
                        crate::runs::RunChanges {
                            cancel_requested_at: Some(Some(now())),
                            ..Default::default()
                        },
                    )
                };
                fixture.service.store.transaction(request).await.unwrap();
            } else {
                fixture.queue_follow_up(|_| {}).await;
            }
            drop(reply);
        })
        .await;
    assert_eq!(resumed, !stop);
    assert_eq!(fixture.controller.closed.load(Ordering::SeqCst), stop);
    fixture.assert_no_error().await;
    let events = fixture
        .service
        .store
        .read(move |db| db.events_before(&id, i64::MAX));
    let (events, _) = events.await.unwrap();
    assert!(events.iter().all(|event| event.text != DOCKER_UNANSWERED));
    let saved = fixture.checkpoint.snapshot().await;
    if stop {
        assert_eq!(saved.settled().unwrap().status, RunStatus::Cancelled);
    } else {
        assert_eq!(fixture.status().await, RunStatus::Running);
        assert_eq!(saved.held_environment.unwrap().attempt, fixture.attempt);
    }
}

#[tokio::test]
async fn an_unanswered_container_check_leaves_a_pending_wait_in_place() {
    let fixture = fixture(Provider::Codex, WINDOW).await;
    fixture.controller.containers.store(true, Ordering::SeqCst);
    let id = fixture.id();
    fixture
        .service
        .store
        .transaction(move |db| {
            let mut chat = db.conversation(&id)?.unwrap();
            chat.wakeup = Some(serde_json::from_value(json!({
                "id": "wake", "messageId": "first", "reason": "Wait",
                "seconds": 600, "createdAt": now(), "wakeAt": now() + 600_000,
            }))?);
            db.save_conversation(&chat)
        })
        .await
        .unwrap();
    let resumed = fixture
        .hold(async {
            fixture.activity_after(1).await;
            *fixture.controller.activity_refusal.lock().unwrap() = Some(INTERNAL);
        })
        .await;
    assert!(!resumed);
    fixture.assert_closed_quietly().await;
    let id = fixture.id();
    let wakeup = fixture
        .service
        .store
        .read(move |db| Ok(db.conversation(&id)?.unwrap().wakeup))
        .await
        .unwrap();
    assert_eq!(wakeup.unwrap().id, "wake");
}

#[tokio::test]
async fn an_unanswered_container_check_ends_an_idle_rest_at_once() {
    let fixture = fixture(Provider::Codex, WINDOW).await;
    let mut before = 0;
    let resumed = fixture
        .hold(async {
            fixture.idle().await;
            before = fixture.activity();
            *fixture.controller.activity_refusal.lock().unwrap() = Some(INTERNAL);
        })
        .await;
    assert!(!resumed);
    fixture.assert_closed_quietly().await;
    // Waiting out the grace period would take at least four refused checks.
    assert!(fixture.activity() - before <= 2, "the rest closed at once");
    let id = fixture.id();
    let diagnostics: i64 = fixture
        .service
        .store
        .read(move |db| {
            Ok(db.0.query_row(
                "SELECT count(*) FROM events WHERE chat_id=? AND type='diagnostic'",
                [id],
                |row| row.get(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(diagnostics, 0);
}

#[tokio::test]
async fn a_job_without_a_recorded_outcome_keeps_the_hold_through_failed_checks() {
    let fixture = fixture(Provider::Claude, WINDOW).await;
    fixture.controller.containers.store(true, Ordering::SeqCst);
    let (id, attempt) = (fixture.id(), fixture.attempt.clone());
    fixture
        .service
        .store
        .transaction(move |db| {
            // Its start was sent; the environment has not reported it yet.
            db.0.execute(
                "INSERT INTO background_jobs VALUES('request',?,?,NULL,'hash',NULL)",
                rusqlite::params![id, attempt],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let resumed = fixture
        .hold(async {
            fixture.activity_after(1).await;
            *fixture.controller.activity_refusal.lock().unwrap() = Some(INTERNAL);
            // Well past the grace period of the first refusal.
            fixture.activity_after(5).await;
            assert!(!fixture.controller.closed.load(Ordering::SeqCst));
            fixture
                .service
                .store
                .transaction(|db| {
                    db.0.execute("DELETE FROM background_jobs", [])?;
                    Ok(())
                })
                .await
                .unwrap();
            // The period starts again once nothing is pending.
            fixture.activity_after(2).await;
            assert!(!fixture.controller.closed.load(Ordering::SeqCst));
        })
        .await;
    assert!(!resumed);
    fixture.assert_closed_quietly().await;
}

#[tokio::test]
async fn a_container_check_that_answers_again_keeps_the_hold() {
    let fixture = fixture(Provider::Claude, WINDOW).await;
    fixture.controller.containers.store(true, Ordering::SeqCst);
    let resumed = fixture
        .hold(async {
            fixture.activity_after(1).await;
            *fixture.controller.activity_refusal.lock().unwrap() = Some(INTERNAL);
            fixture.activity_after(1).await;
            *fixture.controller.activity_refusal.lock().unwrap() = None;
            // Past the grace period of the first refusal.
            fixture.activity_after(5).await;
            assert!(!fixture.controller.closed.load(Ordering::SeqCst));
            *fixture.controller.activity_refusal.lock().unwrap() = Some(INTERNAL);
            // A second poll proves the first refusal was answered by waiting.
            fixture.activity_after(2).await;
            assert!(!fixture.controller.closed.load(Ordering::SeqCst));
            *fixture.controller.activity_refusal.lock().unwrap() = None;
            fixture.follow_up(|_| {}).await;
        })
        .await;
    assert!(resumed);
}

/// A gateway answers for a node it cannot reach.
const NODE_LOST: (StatusCode, &str) = (StatusCode::GATEWAY_TIMEOUT, "");
const NODE_LOST_ERROR: &str = "Execution environment rejected the request.";

impl Fixture {
    async fn lose_node(&self) {
        // The last answer reported a container and nothing else.
        self.activity_after(2).await;
        *self.controller.unreachable.lock().unwrap() = Some(NODE_LOST);
        // A second request proves the first failure was answered by waiting.
        self.activity_after(2).await;
        assert!(!self.controller.closed.load(Ordering::SeqCst));
    }

    async fn events(&self, kind: &'static str) -> Vec<String> {
        let id = self.id();
        self.service
            .store
            .read(move |db| {
                let mut rows =
                    db.0.prepare("SELECT text FROM events WHERE chat_id=? AND type=?")?;
                let texts = rows.query_map([id.as_str(), kind], |row| row.get(0))?;
                Ok(texts.collect::<rusqlite::Result<_>>()?)
            })
            .await
            .unwrap()
    }

    async fn assert_interrupted(&self, message: &str) {
        let saved = self.checkpoint.snapshot().await;
        let settled = saved.settled().unwrap();
        assert_eq!(settled.status, RunStatus::Failed);
        assert_eq!(settled.error.as_deref(), Some(message));
        assert_eq!(self.events("error").await, [message]);
        assert_eq!(self.events("diagnostic").await, [""; 0]);
        let run = self.service.store.run_state(&self.id()).await.unwrap();
        assert!(run.recovery_pending, "the fence still owes its stop");
    }
}

#[tokio::test]
async fn a_lost_node_ends_a_finished_turn_hold_without_releasing_its_environment() {
    for provider in [Provider::Claude, Provider::Codex] {
        let fixture = fixture(provider, WINDOW).await;
        fixture.controller.containers.store(true, Ordering::SeqCst);
        fixture.controller.fences.store(true, Ordering::SeqCst);
        // The node does not confirm the stop either.
        *fixture.controller.disk.lock().unwrap() = Disk::Refused;
        assert!(!fixture.hold(fixture.lose_node()).await);
        fixture.assert_closed_quietly().await;
        assert_eq!(fixture.events("diagnostic").await, [NODE_UNANSWERED]);
        let run = fixture
            .service
            .store
            .run_state(&fixture.id())
            .await
            .unwrap();
        assert!(run.recovery_pending);
        let attempt = fixture.service.store.attempt(&fixture.attempt).await;
        assert!(!attempt.unwrap().unwrap().released);
    }
}

#[tokio::test]
async fn a_node_that_answers_again_keeps_the_hold() {
    let fixture = fixture(Provider::Codex, WINDOW).await;
    fixture.controller.containers.store(true, Ordering::SeqCst);
    let resumed = fixture
        .hold(async {
            fixture.lose_node().await;
            *fixture.controller.unreachable.lock().unwrap() = None;
            // Past the period of the first failure.
            fixture.activity_after(6).await;
            assert!(!fixture.controller.closed.load(Ordering::SeqCst));
            fixture.follow_up(|_| {}).await;
        })
        .await;
    assert!(resumed);
    fixture.assert_no_error().await;
}

#[tokio::test]
async fn a_node_lost_with_unfinished_work_still_reports_the_interruption() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Work {
        /// Its start was sent; the environment has not reported it yet.
        Job,
        /// The environment reported work the manager has no record of.
        Unrecorded,
        /// The environment was still classifying its full disk.
        Disk,
        Wait,
    }
    for work in [Work::Job, Work::Unrecorded, Work::Disk, Work::Wait] {
        let fixture = fixture(Provider::Codex, WINDOW).await;
        fixture.controller.containers.store(true, Ordering::SeqCst);
        let unrecorded = work == Work::Unrecorded;
        fixture.controller.jobs.store(unrecorded, Ordering::SeqCst);
        let frozen = work == Work::Disk;
        fixture.controller.frozen.store(frozen, Ordering::SeqCst);
        let resumed = fixture
            .hold(async {
                fixture.lose_node().await;
                let (id, attempt) = (fixture.id(), fixture.attempt.clone());
                let begin = move |db: &mut crate::store::Db<'_>| {
                    match work {
                        Work::Job => {
                            db.0.execute(
                                "INSERT INTO background_jobs VALUES('request',?,?,NULL,'hash',NULL)",
                                rusqlite::params![id, attempt],
                            )?;
                        }
                        Work::Unrecorded | Work::Disk => {}
                        Work::Wait => {
                            let mut chat = db.conversation(&id)?.unwrap();
                            chat.wakeup = Some(serde_json::from_value(json!({
                                "id": "wake", "messageId": "first", "reason": "Wait",
                                "seconds": 600, "createdAt": now(), "wakeAt": now() + 600_000,
                            }))?);
                            db.save_conversation(&chat)?;
                        }
                    }
                    Ok(())
                };
                fixture.service.store.transaction(begin).await.unwrap();
            })
            .await;
        assert!(!resumed, "{work:?}");
        fixture.assert_interrupted(NODE_LOST_ERROR).await;
    }
}

#[tokio::test]
async fn a_lost_node_keeps_a_finished_turn_whose_goal_continues() {
    let fixture = fixture(Provider::Codex, WINDOW).await;
    fixture.controller.containers.store(true, Ordering::SeqCst);
    let id = fixture.id();
    let wake = "goal:first";
    assert!(crate::chats::goals::owns(wake));
    let schedule = move |db: &mut crate::store::Db<'_>| {
        let mut chat = db.conversation(&id)?.unwrap();
        chat.wakeup = Some(serde_json::from_value(json!({
            "id": wake, "messageId": "first", "reason": "Goal",
            "seconds": 600, "createdAt": now(), "wakeAt": now() + 600_000,
        }))?);
        db.save_conversation(&chat)
    };
    fixture.service.store.transaction(schedule).await.unwrap();
    assert!(!fixture.hold(fixture.lose_node()).await);
    fixture.assert_closed_quietly().await;
    assert_eq!(fixture.events("diagnostic").await, [NODE_UNANSWERED]);
    let id = fixture.id();
    let read = move |db: &mut crate::store::Db<'_>| Ok(db.conversation(&id)?.unwrap().wakeup);
    let wakeup = fixture.service.store.transaction(read).await.unwrap();
    assert_eq!(wakeup.unwrap().id, wake);
}

#[tokio::test]
async fn a_controller_fault_after_a_lost_node_is_still_reported() {
    let fixture = fixture(Provider::Claude, WINDOW).await;
    fixture.controller.containers.store(true, Ordering::SeqCst);
    let resumed = fixture
        .hold(async {
            fixture.lose_node().await;
            *fixture.controller.unreachable.lock().unwrap() =
                Some((StatusCode::BAD_GATEWAY, protocol::CONTROL_INTERRUPTED));
        })
        .await;
    assert!(!resumed);
    let message = "Execution controller failed to complete the control request.";
    fixture.assert_interrupted(message).await;
}

#[tokio::test]
async fn a_node_lost_after_its_last_job_ended_keeps_the_finished_turn() {
    for refused in [false, true] {
        let fixture = fixture(Provider::Codex, WINDOW).await;
        let controller = &fixture.controller;
        controller.containers.store(true, Ordering::SeqCst);
        controller.jobs.store(true, Ordering::SeqCst);
        let (id, attempt) = (fixture.id(), fixture.attempt.clone());
        let start = move |db: &mut crate::store::Db<'_>| {
            // Only a refusal can say that unrecorded work ended.
            if !refused {
                db.0.execute(
                    "INSERT INTO background_jobs VALUES('request',?,?,NULL,'hash',NULL)",
                    rusqlite::params![id, attempt],
                )?;
            }
            Ok(())
        };
        fixture.service.store.transaction(start).await.unwrap();
        let resumed = fixture
            .hold(async {
                fixture.activity_after(1).await;
                let reply = controller.replies.lock().await;
                fixture.activity_after(1).await;
                // This answer still reports work. The next one is a failure once
                // the job's outcome is recorded, or first a refusal.
                if refused {
                    *controller.activity_refusal.lock().unwrap() = Some(INTERNAL);
                } else {
                    *controller.unreachable.lock().unwrap() = Some(NODE_LOST);
                }
                drop(reply);
                let finish = |db: &mut crate::store::Db<'_>| {
                    let outcome = r#"{"state":"finished"}"#;
                    db.0.execute("UPDATE background_jobs SET outcome=?", [outcome])?;
                    Ok(())
                };
                fixture.service.store.transaction(finish).await.unwrap();
                if refused {
                    fixture.activity_after(1).await;
                    *controller.unreachable.lock().unwrap() = Some(NODE_LOST);
                }
            })
            .await;
        assert!(!resumed);
        fixture.assert_closed_quietly().await;
        assert_eq!(fixture.events("diagnostic").await, [NODE_UNANSWERED]);
    }
}

#[tokio::test]
async fn a_lost_node_leaves_a_queued_message_or_a_requested_stop_in_charge() {
    // A late change commits after the last request of the period was sent.
    for (stop, late) in [(false, false), (true, false), (false, true), (true, true)] {
        let fixture = fixture(Provider::Codex, WINDOW).await;
        fixture.controller.containers.store(true, Ordering::SeqCst);
        let id = fixture.id();
        let resumed = fixture
            .hold(async {
                fixture.lose_node().await;
                let reply = if late {
                    let reply = fixture.controller.replies.lock().await;
                    fixture.activity_after(1).await;
                    Some(reply)
                } else {
                    None
                };
                if stop {
                    let request = move |db: &mut crate::store::Db<'_>| {
                        db.change_run(
                            &id,
                            crate::runs::RunChanges {
                                cancel_requested_at: Some(Some(now())),
                                ..Default::default()
                            },
                        )
                    };
                    fixture.service.store.transaction(request).await.unwrap();
                } else {
                    fixture.queue_follow_up(|_| {}).await;
                }
                if late {
                    // The owner decides without this answer.
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
                drop(reply);
            })
            .await;
        assert_eq!(resumed, !stop);
        fixture.assert_no_error().await;
        assert_eq!(fixture.events("diagnostic").await, [""; 0]);
        let saved = fixture.checkpoint.snapshot().await;
        if stop {
            assert_eq!(saved.settled().unwrap().status, RunStatus::Cancelled);
        } else {
            assert_eq!(fixture.status().await, RunStatus::Running);
            assert_eq!(saved.held_environment.unwrap().attempt, fixture.attempt);
        }
    }
}

#[tokio::test]
async fn work_started_after_the_turn_turns_the_rest_into_an_ordinary_hold() {
    let fixture = fixture(Provider::Codex, WINDOW).await;
    let id = fixture.id();
    let node = vec![fixture.node.clone()];
    let resumed = fixture
        .hold(async {
            fixture.idle().await;
            fixture.controller.jobs.store(true, Ordering::SeqCst);
            tokio::time::timeout(Duration::from_secs(15), async {
                while fixture.marked().await {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .expect("the owner did not observe the new work");
            let stoppable = fixture
                .service
                .store
                .read(move |db| crate::worker::control::executing_background_work(db, &id, true))
                .await
                .unwrap();
            assert!(stoppable);
            fixture.service.worker.release_idle_nodes(&node).await;
            tokio::time::sleep(Duration::from_millis(1200)).await;
            assert!(!fixture.controller.closed.load(Ordering::SeqCst));
            fixture.follow_up(|_| {}).await;
        })
        .await;
    assert!(resumed);
    assert!(!fixture.controller.closed.load(Ordering::SeqCst));
}

#[tokio::test]
async fn work_found_when_the_message_arrives_is_never_closed_for_it() {
    let fixture = fixture(Provider::Claude, WINDOW).await;
    let resumed = fixture
        .hold(async {
            fixture.idle().await;
            fixture.controller.jobs.store(true, Ordering::SeqCst);
            fixture.follow_up(|_| {}).await;
        })
        .await;
    assert!(resumed);
    assert!(!fixture.controller.closed.load(Ordering::SeqCst));
    assert!(!fixture.marked().await);
}

#[tokio::test]
async fn an_environment_frozen_for_its_disk_does_not_take_the_message() {
    let fixture = fixture(Provider::Codex, WINDOW).await;
    let resumed = fixture
        .hold(async {
            fixture.idle().await;
            fixture.controller.frozen.store(true, Ordering::SeqCst);
            fixture.follow_up(|_| {}).await;
        })
        .await;
    assert!(!resumed);
    fixture.assert_returned_to_queue().await;
}

#[tokio::test]
async fn a_message_without_an_available_account_returns_to_the_queue() {
    let fixture = fixture(Provider::Claude, WINDOW).await;
    let started = std::time::Instant::now();
    let resumed = fixture
        .hold(async {
            fixture.idle().await;
            fixture
                .service
                .store
                .transaction(|db| {
                    for mut account in db.coding_accounts()? {
                        account.state = AccountState::Error;
                        db.save_coding_account(&account)?;
                    }
                    Ok(())
                })
                .await
                .unwrap();
            fixture.follow_up(|_| {}).await;
        })
        .await;
    assert!(!resumed);
    assert!(started.elapsed() < Duration::from_secs(10));
    fixture.assert_returned_to_queue().await;
}

#[tokio::test]
async fn a_time_limit_added_while_idle_covers_the_returned_message() {
    let fixture = fixture(Provider::Codex, WINDOW).await;
    let resumed = fixture
        .hold(async {
            fixture.idle().await;
            fixture
                .follow_up(|snapshot| snapshot["agent"]["timeoutMinutes"] = 2.into())
                .await;
        })
        .await;
    assert!(!resumed);
    fixture.assert_returned_to_queue().await;
    // The previous owner still writes its cleanup after returning the message.
    fixture.checkpoint.persist().await.unwrap();
    fixture.checkpoint.decide(|_, _| Ok(())).await.unwrap();
    let id = fixture.id();
    let saved = RunCheckpoint::load(&fixture.service.store, &id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.remaining_ms, Some(Some(120_000)));
}

#[tokio::test]
async fn node_maintenance_closes_an_idle_environment_without_announcing_a_pause() {
    for action in ["drain", "native-mode"] {
        let fixture = fixture(Provider::Codex, WINDOW).await;
        let (service, node) = (&fixture.service, &fixture.node);
        let resumed = fixture
            .hold(async {
                fixture.idle().await;
                if action == "drain" {
                    nodes::maintenance::request(service, node, &json!({ "action": "drain" }))
                        .await
                        .unwrap();
                } else {
                    let preview = json!({ "mode": "protected" });
                    let preview = nodes::native_mode::change(service, node, preview, |_| Ok(()))
                        .await
                        .unwrap();
                    let change = json!({
                        "mode": "protected", "confirm": true, "previewId": preview["previewId"],
                    });
                    nodes::native_mode::change(service, node, change, |_| Ok(()))
                        .await
                        .unwrap();
                }
            })
            .await;
        assert!(!resumed, "{action}");
        while service.node_maintenance_tasks.lock().await.contains(node) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        fixture.assert_closed_quietly().await;
        let id = fixture.id();
        let run = service.store.run(&id).await.unwrap();
        assert!(run["nodeState"].is_null(), "{action}");
        assert!(run["nativeModeInterruption"].is_null(), "{action}");
        let notices: i64 = service
            .store
            .read(move |db| {
                Ok(db.0.query_row(
                    "SELECT count(*) FROM events WHERE chat_id=? AND text LIKE 'Node maintenance%'",
                    [id],
                    |row| row.get(0),
                )?)
            })
            .await
            .unwrap();
        assert_eq!(notices, 0, "{action}");
    }
}

/// Manager shutdown and node revocation cancel the owner itself.
#[tokio::test]
async fn a_cancelled_owner_keeps_the_finished_turn_and_the_next_message() {
    for queued in [false, true] {
        let fixture = fixture(Provider::Claude, WINDOW).await;
        let resumed = fixture
            .hold(async {
                fixture.idle().await;
                if queued {
                    fixture.queue_follow_up(|_| {}).await;
                }
                fixture.service.shutdown.cancel();
                fixture.cancel.cancel();
            })
            .await;
        assert!(!resumed);
        if queued {
            fixture.assert_returned_to_queue().await;
        } else {
            fixture.assert_closed_quietly().await;
        }
    }
}

#[tokio::test]
async fn an_unconfirmed_close_does_not_fail_the_finished_turn() {
    let fixture = fixture(Provider::Codex, Duration::from_millis(300)).await;
    fixture.controller.close_fails.store(true, Ordering::SeqCst);
    assert!(!fixture.hold(fixture.idle()).await);
    fixture.assert_closed_quietly().await;
}

#[tokio::test]
async fn moving_the_conversation_or_revoking_the_node_keeps_the_finished_turn() {
    for (cause, disk) in [
        (Cause::NodeChange, Disk::Flushed),
        (Cause::NodeChange, Disk::Pending),
        (Cause::NodeChange, Disk::Refused),
        (Cause::NodeRevocation, Disk::Refused),
    ] {
        let fixture = fixture(Provider::Codex, WINDOW).await;
        let service = &fixture.service;
        fixture.controller.fences.store(true, Ordering::SeqCst);
        *fixture.controller.disk.lock().unwrap() = disk;
        let id = fixture.id();
        let resumed = fixture
            .hold(async {
                fixture.idle().await;
                if cause == Cause::NodeRevocation {
                    let discard = cairn_contracts::RevokeNodeInput {
                        node_id: cairn_contracts::NodeId(fixture.node.parse().unwrap()),
                        discard_working_files: true,
                        release_placements: false,
                    };
                    nodes::revoke_live(service, discard, Authorization::default())
                        .await
                        .unwrap();
                } else {
                    service
                        .expire_environment(&id, Expiration::new(cause), |_| Ok(()))
                        .await
                        .unwrap();
                }
            })
            .await;
        assert!(!resumed, "{cause:?}");
        fixture.assert_closed_quietly().await;
        crate::worker::schedule::observe_native_cleanup(service)
            .await
            .unwrap();
        service.detach_stopped_environments().await.unwrap();
        let run = service.store.run(&id).await.unwrap();
        assert_eq!(run["status"], "succeeded", "{cause:?} {disk:?}");
        assert!(run["error"].is_null(), "{cause:?} {disk:?}");
        assert!(run["cancelRequestedAt"].is_null(), "{cause:?} {disk:?}");
        fixture.assert_no_error().await;
        let revoked = cause == Cause::NodeRevocation;
        assert_eq!(fixture.cancel.is_cancelled(), revoked);
        let pending = crate::environment_expiration::pending_runs(service)
            .await
            .unwrap();
        assert!(pending.is_empty(), "{cause:?} {disk:?}");
    }
}

#[tokio::test]
async fn stop_keeps_a_finished_turn_and_cancels_a_message_not_yet_started() {
    for queued in [false, true] {
        let fixture = fixture(Provider::Codex, WINDOW).await;
        let id = fixture.id();
        let worker = &fixture.service.worker;
        let resumed = fixture
            .hold(async {
                fixture.idle().await;
                let reply = fixture.controller.replies.lock().await;
                if queued {
                    let before = *fixture.controller.activity.lock().unwrap();
                    fixture.follow_up(|_| {}).await;
                    while *fixture.controller.activity.lock().unwrap() == before {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                }
                worker
                    .stop_chat_live(&fixture.service, &id, Authorization::default())
                    .await
                    .unwrap();
                drop(reply);
            })
            .await;
        assert!(!resumed);
        assert!(fixture.controller.closed.load(Ordering::SeqCst));
        fixture.assert_no_error().await;
        let run = fixture.service.store.run(&id).await.unwrap();
        assert_eq!(run["cancelRequestedAt"].is_number(), queued);
        if queued {
            assert_ne!(run["status"], "succeeded");
            assert_ne!(run["status"], "running");
        } else {
            assert_eq!(run["status"], "succeeded");
        }
    }
}

/// A release must observe the owner's departure before the worker's
/// 15-second fallback can let an unsignalled waiter return.
async fn prompt_release<T>(operation: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(10), operation)
        .await
        .expect("idle release did not observe the owner's departure")
}

#[tokio::test]
async fn compaction_first_closes_the_idle_environment() {
    let compacted = fixture(Provider::Codex, WINDOW).await;
    compacted.controller.fences.store(true, Ordering::SeqCst);
    let id = compacted.id();
    let resumed = compacted
        .hold(async {
            compacted.idle().await;
            let person = compacted.run["nativePrincipals"][0]
                .as_str()
                .unwrap()
                .to_owned();
            let compact = crate::native::policy::CALLER.scope(
                Some(person),
                compacted
                    .service
                    .chat_compact_live(&id, Authorization::default()),
            );
            prompt_release(compact).await.unwrap();
        })
        .await;
    assert!(!resumed);
    assert!(compacted.controller.closed.load(Ordering::SeqCst));
    let run = compacted.service.store.run(&id).await.unwrap();
    assert_eq!(run["status"], "queued");
    assert_eq!(run["chatExecution"]["operation"], "compact");
}

#[tokio::test]
async fn an_agent_merge_first_closes_idle_environments() {
    let merged = fixture(Provider::Codex, WINDOW).await;
    let target = crate::config::id();
    let copy = target.clone();
    merged
        .service
        .store
        .transaction(move |db| {
            let mut agent = db.agent(crate::config::MAIN_AGENT_ID)?.unwrap();
            agent.id = serde_json::from_value(json!(copy))?;
            db.save_agent(&agent)?;
            Ok(())
        })
        .await
        .unwrap();
    let resumed = merged
        .hold(async {
            merged.idle().await;
            // The main agent is refused as a source, once idle environments closed.
            let input = serde_json::from_value(json!({
                "sourceId": crate::config::MAIN_AGENT_ID, "targetId": target,
                "confirm": true,
            }))
            .unwrap();
            // A slow close must not make membership checks wait.
            let authors = merged.service.memberships.authors.lock().await;
            let merge = merged
                .service
                .merge_agents_live(input, Authorization::default(), None);
            let closed = async {
                let run = merged.id();
                while merged.service.worker.active.lock().await.contains_key(&run) {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                drop(authors);
            };
            let (merge, ()) = prompt_release(async { tokio::join!(merge, closed) }).await;
            let error = merge.unwrap_err();
            assert_eq!(
                error.message,
                "The main agent must be the merge destination."
            );
        })
        .await;
    assert!(!resumed);
    merged.assert_closed_quietly().await;
}

#[tokio::test]
async fn an_idle_environment_is_not_work_to_stop_and_closes_on_request() {
    let fixture = fixture(Provider::Codex, WINDOW).await;
    let id = fixture.id();
    let worker = &fixture.service.worker;
    let resumed = fixture
        .hold(async {
            fixture.idle().await;
            let run = id.clone();
            let stoppable = fixture
                .service
                .store
                .read(move |db| crate::worker::control::executing_background_work(db, &run, true))
                .await
                .unwrap();
            assert!(!stoppable);
            prompt_release(worker.release_idle(&id)).await;
            assert!(!worker.active.lock().await.contains_key(&id));
        })
        .await;
    assert!(!resumed);
    fixture.assert_closed_quietly().await;
    let run = fixture.service.store.run(&id).await.unwrap();
    assert_eq!(run["recoveryPending"], true);
    assert_eq!(run["nativeCleanupPending"], false);
}

#[tokio::test]
async fn a_manager_restart_settles_an_idle_environment_as_a_finished_turn() {
    let fixture = fixture(Provider::Claude, WINDOW).await;
    fixture.mark_idle_before_restart().await;
    fixture
        .service
        .worker
        .initialize(&fixture.service)
        .await
        .unwrap();
    let id = fixture.id();
    let run = fixture.service.store.run(&id).await.unwrap();
    assert_eq!(run["status"], "succeeded");
    assert_eq!(run["recoveryPending"], true);
    let events: i64 = fixture
        .service
        .store
        .read(move |db| {
            let saved = RunCheckpoint::load_in(db, &id)?.unwrap();
            assert!(saved.held_environment.is_none());
            assert_eq!(saved.settled().unwrap().status, RunStatus::Succeeded);
            Ok(db.0.query_row(
                "SELECT count(*) FROM events WHERE chat_id=? AND text LIKE 'Background work%'",
                [id],
                |row| row.get(0),
            )?)
        })
        .await
        .unwrap();
    assert_eq!(events, 0);
}

#[tokio::test]
async fn a_manager_restart_keeps_a_message_queued_on_an_idle_environment() {
    for (status, late) in [
        (RunStatus::Queued, false),
        (RunStatus::Running, false),
        (RunStatus::Queued, true),
    ] {
        check_message_after_restart(status, late).await;
    }
}

/// `late` restarts the manager after the deadline of the environment.
async fn check_message_after_restart(status: RunStatus, late: bool) {
    let fixture = fixture(Provider::Claude, WINDOW).await;
    let (store, id) = (&fixture.service.store, fixture.id());
    fixture.mark_idle_before_restart().await;
    fixture
        .queue_follow_up(|snapshot| snapshot["agent"]["timeoutMinutes"] = 2.into())
        .await;
    let current = id.clone();
    store
        .transaction(move |db| {
            let mut saved = RunCheckpoint::load_in(db, &current)?.unwrap();
            if late {
                saved.held_environment.as_mut().unwrap().expires_at = now() - 1;
            }
            saved.store_in(db, &current)?;
            let status = crate::runs::RunChanges {
                status: Some(status),
                ..Default::default()
            };
            db.change_run(&current, status).map(|_| ())
        })
        .await
        .unwrap();
    fixture
        .service
        .worker
        .initialize(&fixture.service)
        .await
        .unwrap();
    let run = store.run_state(&id).await.unwrap();
    assert_eq!(run.status, RunStatus::Queued);
    assert!(run.recovery_pending);
    let saved = RunCheckpoint::load(store, &id).await.unwrap().unwrap();
    assert!(saved.held_environment.is_none());
    assert!(saved.native_resume.is_none());
    assert!(saved.settled().is_none());
    assert_eq!(saved.turn_pending, Some(true));
    assert_eq!(saved.remaining_ms, Some(Some(120_000)));
    fixture.assert_no_error().await;
}

/// The real conversation flow must not vary the identity by itself, or no
/// message would ever reuse an environment.
#[tokio::test]
async fn consecutive_messages_of_one_person_keep_the_same_identity() {
    use crate::native::policy::CALLER;

    let root = tempfile::tempdir().unwrap();
    crate::common::managed_codex_home(&root.path().join("home"));
    let service = Service::new(crate::common::config(root.path()))
        .await
        .unwrap();
    let (person, other, node) = (
        crate::config::id(),
        crate::config::id(),
        crate::config::id(),
    );
    service
        .skills
        .save(
            "checks",
            "---\nname: checks\ndescription: Run the checks\n---\nRun them.",
            None,
        )
        .await
        .unwrap();
    let path = root.path().join("project");
    std::fs::create_dir(&path).unwrap();
    let project = cairn_contracts::Project {
        id: cairn_contracts::ProjectId(uuid::Uuid::new_v4()),
        settings: serde_json::from_value(json!({
            "name": "Fixture", "path": path, "sourceMode": "remote", "baseBranch": "main",
        }))
        .unwrap(),
        origin: "https://example.test/repo.git".into(),
        source: None,
        revision: crate::config::id(),
        created_at: now(),
    };
    let (first, second, node_id) = (person.clone(), other.clone(), node.clone());
    service
        .store
        .transaction(move |db| {
            db.set(
                "native-authority",
                &json!({ "observedAt": now(), "accounts": {
                    (first.as_str()): { "accessId": format!("owner:installation:{first}") },
                    (second.as_str()): { "accessId": format!("owner:installation:{second}") },
                } }),
                None,
            )?;
            db.put_node_fixture(&json!({
                "id": node_id, "nativeEnabled": true, "nativeAccounts": [first, second],
                "accepting": true, "executionReady": true, "slots": 2,
                "capabilities": { "backend": "native", "kvm": false },
                "nativeModeObserved": {
                    "mode": "protected", "generation": null, "status": "applied",
                },
            }))?;
            let mut agent = db.agent(crate::config::MAIN_AGENT_ID)?.unwrap();
            agent.settings.access.backend = serde_json::from_value(json!("native"))?;
            agent.settings.access.nodes = Some(vec![node_id.clone()]);
            db.save_agent(&agent)?;
            db.save_project(&project, None)?;
            Ok(())
        })
        .await
        .unwrap();
    let chat = CALLER
        .scope(
            Some(person.clone()),
            service.chat_create(json!({ "agentId": crate::config::MAIN_AGENT_ID })),
        )
        .await
        .unwrap();
    let id = text(&chat, "id").to_owned();
    let turn = async |caller: &str, message: Value| {
        CALLER
            .scope(Some(caller.to_owned()), service.chat_send(&id, message))
            .await
            .unwrap();
        service
            .chat_tick(&std::collections::HashSet::new())
            .await
            .unwrap();
        let run = service.store.run(&id).await.unwrap();
        assert_eq!(run["status"], "queued");
        let current = id.clone();
        service
            .store
            .transaction(move |db| {
                for mut message in db.conversation_messages(&current)? {
                    message.status = cairn_contracts::MessageStatus::Delivered;
                    db.save_message(&message)?;
                }
                let mut saved = RunCheckpoint::load_in(db, &current)?.unwrap_or_default();
                saved.completed = Some(true);
                saved.turn_pending = None;
                saved.store_in(db, &current)?;
                db.change_run(
                    &current,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Succeeded),
                        session_id: Some(Some("session".into())),
                        recovery_pending: Some(false),
                        ..Default::default()
                    },
                )?;
                Ok(())
            })
            .await
            .unwrap();
        run
    };
    let send = |text: &str| json!({ "id": crate::config::id(), "text": text });
    let initial = turn(&person, send("First")).await;
    assert_eq!(initial["nativePrincipals"], json!([person]));
    assert_eq!(initial["snapshot"]["skills"][0]["name"], "checks");
    assert_eq!(initial["snapshot"]["projects"][0]["name"], "Fixture");
    let next = turn(&person, send("Second")).await;
    assert_ne!(initial["chatExecution"], next["chatExecution"]);
    assert_eq!(idle::identity(&initial), idle::identity(&next));
    let shared = turn(&other, send("Third")).await;
    assert_ne!(idle::identity(&next), idle::identity(&shared));

    // Only a message accepted on an idle environment brings its own time limit.
    for idle in [false, true] {
        let current = id.clone();
        service
            .store
            .transaction(move |db| {
                let mut agent = db.agent(crate::config::MAIN_AGENT_ID)?.unwrap();
                agent.settings.timeout_minutes = serde_json::from_value(json!(2))?;
                db.save_agent(&agent)?;
                let mut saved = RunCheckpoint::load_in(db, &current)?.unwrap();
                saved.runner_id = Some(Some("attempt".into()));
                saved.remaining_ms = Some(None);
                saved.held_environment = Some(HeldEnvironment {
                    attempt: "attempt".into(),
                    generation: "generation".into(),
                    expires_at: crate::microvm::plan::execution_deadline(None, now()),
                });
                saved.store_in(db, &current)?;
                if idle {
                    db.set(
                        &idle::marker(&current),
                        &json!({ "attempt": "attempt" }),
                        None,
                    )?;
                }
                Ok(())
            })
            .await
            .unwrap();
        turn(&other, send("Limited")).await;
        let saved = RunCheckpoint::load(&service.store, &id).await.unwrap();
        let expected = idle.then_some(120_000);
        assert_eq!(saved.unwrap().remaining_ms, Some(expected));
    }
}
