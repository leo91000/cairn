//! The real pipe readers, worker select loop, redaction seam and durable recorder.
use super::*;
use crate::run_fixture::DbRunFixture;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone)]
pub(super) struct OutputProbe {
    refreshes: Arc<AtomicU64>,
    before_canonical: Arc<AtomicU64>,
    history: Option<Arc<credential_history::PrivacyProbe>>,
    rotate: bool,
}

impl OutputProbe {
    pub(super) async fn refresh(&self, sensitive: &History) {
        let n = self.refreshes.fetch_add(1, Ordering::Relaxed) + 1;
        if self.rotate {
            // The sixth refresh models an already-open credential file
            // replaced before its read completes.
            if n == 6 {
                tokio::time::sleep(Duration::from_millis(12)).await;
            }
            sensitive.extend([format!("secret-{n}")]);
            return;
        }
        if self.history.is_some() {
            return;
        }
        // Model repeated sub-threshold account/Store work deterministically.
        tokio::time::sleep(Duration::from_millis(12)).await;
        sensitive.extend(["rotated-test-secret".into()]);
    }

    pub(super) fn before_record(&self, output: &output::Output) -> Result<()> {
        if let Some(history) = &self.history {
            history.before_record(output)?;
        }
        Ok(())
    }

    pub(super) fn recorded(&self, output: &output::Output) {
        if let Some(history) = &self.history {
            history.recorded(output);
        }
    }

    pub(super) fn canonical(&self) {
        let _ = self.before_canonical.compare_exchange(
            u64::MAX,
            self.refreshes.load(Ordering::Relaxed),
            Ordering::Relaxed,
            Ordering::Relaxed,
        );
    }
}

#[tokio::test]
async fn rpc_flood_does_not_hold_canonical_output_behind_redaction_work() {
    rpc_flood_fixture().await;
}

async fn rpc_flood_fixture() {
    let (root, service) = service_fixture().await;
    rpc_flood_on_service(root, service, None).await;
}

async fn service_fixture() -> (tempfile::TempDir, Arc<Service>) {
    service_with_codex("unused").await
}

async fn service_with_codex(codex: &str) -> (tempfile::TempDir, Arc<Service>) {
    service_with_runner(codex, String::new()).await
}

async fn service_with_runner(codex: &str, runner_url: String) -> (tempfile::TempDir, Arc<Service>) {
    let root = tempfile::tempdir().unwrap();
    let service = Service::new(crate::config::Config {
        data_dir: root.path().join("data"),
        home: root.path().join("home"),
        workspace_roots: vec![root.path().into()],
        public_url: if runner_url.is_empty() {
            "http://localhost:4310".into()
        } else {
            runner_url.clone()
        },
        host: "127.0.0.1".into(),
        port: 0,
        codex_bin: codex.into(),
        claude_bin: "unused".into(),
        opencode_bin: "unused".into(),
        opencode_go_usage_url: crate::accounts::opencode::USAGE_URL.into(),
        antigravity_bin: "agy".into(),
        concurrency: 1,
        logger: false,
        worker_enabled: false,
        runner_url,
    })
    .await
    .unwrap();
    (root, service)
}

#[tokio::test]
async fn shutdown_drains_an_antigravity_refusal_before_retiring_the_relay() {
    use axum::{Json, Router, routing::get};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server =
        tokio::spawn(async move {
            let app = Router::new().route("/runs/runner/turn/controller-turn", get(|| async {
            Json(json!({
                "attemptId": "runner", "turnId": "controller-turn", "generation": "generation",
                "code": 1, "logStart": 0, "logEnd": 120,
            }))
        }));
            axum::serve(listener, app).await.unwrap();
        });
    let (root, service) = service_with_runner("unused", url).await;
    let id = crate::config::id();
    let row = json!({ "id": id, "taskId": id, "status": "running" });
    service
        .store
        .transaction(move |db| db.add_run_fixture(&row).map(|_| ()))
        .await
        .unwrap();

    let mut saved = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "native", "isolated": true },
        "runnerId": "runner",
        "antigravityControllerTurn": "controller-turn",
        "remainingMs": null,
    }))
    .unwrap();
    saved.progress = Some(crate::worker::progress::Progress::launched(
        "execution".into(),
        Some("runner".into()),
        None,
        None,
        now(),
    ));
    saved.store(&service.store, &id).await.unwrap();
    let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved);
    let mut run = service.store.run(&id).await.unwrap();
    let mut account = None;
    let cancel = CancellationToken::new();
    let sensitive = History::default();
    let mut execution = Execution {
        s: &service,
        id,
        admission_revision: Value::Null,
        run: &mut run,
        account: &mut account,
        preparation: None,
        cancel: &cancel,
        checkpoint: &checkpoint,
        sensitive: &sensitive,
        observation: None,
        provider: Provider::Antigravity,
        directory: root.path().into(),
        attempt_id: "execution".into(),
        reservation: None,
        retained: false,
        construction: None,
        turn: "controller-turn".into(),
        output_probe: None,
    };
    let (sender, mut events) = mpsc::channel(32);
    service.shutdown.cancel();
    let pending = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(30)).await;
        let frame = "{\"type\":\"turn.failed\",\"error\":{\"code\":\"antigravity_model_capacity\",\"message\":\"Provider busy\",\"automaticRecovery\":true}}\n";
        output::read_output(frame.as_bytes(), false, sender, Vec::new()).await;
    });
    let mut child = Supervised::process_fixture("/bin/sleep", &["30"]);
    let exit = execution
        .wait(
            &mut child,
            &mut events,
            &mut 0,
            output::Attempt {
                antigravity_adapter: true,
                ..output::Attempt::default()
            },
            None,
            RelayControl::default(),
        )
        .await
        .unwrap();
    pending.await.unwrap();
    assert_eq!(exit.code, Some(STOPPED));
    let saved = checkpoint.snapshot().await;
    assert_eq!(
        saved.confirmed_provider_failure().unwrap().message,
        "Provider busy"
    );
    server.abort();
}

async fn rpc_flood_on_service(
    root: tempfile::TempDir,
    service: Arc<Service>,
    report_probe: Option<Arc<output::Probe>>,
) {
    let id = crate::config::id();
    let row = json!({ "id": id, "taskId": id, "status": "running" });
    service
        .store
        .transaction(move |db| db.add_run_fixture(&row).map(|_| ()))
        .await
        .unwrap();
    let checkpoint = Checkpoint::new(
        service.store.clone(),
        id.clone(),
        RunCheckpoint::fresh(None),
    );
    let mut run = service.store.run(&id).await.unwrap();
    let mut account = None;
    let sensitive = History::default();
    let cancel = CancellationToken::new();
    let probe = OutputProbe {
        refreshes: Arc::new(AtomicU64::new(0)),
        before_canonical: Arc::new(AtomicU64::new(u64::MAX)),
        history: None,
        rotate: false,
    };
    let mut execution = Execution {
        s: &service,
        id: id.clone(),
        admission_revision: run["environmentAdmissionRevision"].clone(),
        run: &mut run,
        account: &mut account,
        preparation: None,
        cancel: &cancel,
        checkpoint: &checkpoint,
        sensitive: &sensitive,
        observation: None,
        provider: Provider::Codex,
        directory: root.path().into(),
        attempt_id: "fixture-attempt".into(),
        reservation: None,
        retained: false,
        construction: None,
        turn: String::new(),
        output_probe: Some(probe.clone()),
    };
    let mut stderr = String::new();
    for request in 1..=6090 {
        stderr.push_str(&format!("2026-11-01T00:19:49Z INFO cairn_performance: operation=\"codex_rpc\" method=\"thread/items/list\" request_id={request} event=\"started\" timeout_ms=20000\n"));
        stderr.push_str(&format!("2026-11-01T00:19:49Z INFO cairn_performance: operation=\"codex_rpc\" method=\"thread/items/list\" request_id={request} event=\"completed\" elapsed_ms=1 queue_ms=0 timeout_ms=20000 succeeded=true\n"));
    }
    let stdout = concat!(
        "{\"type\":\"turn.started\"}\n",
        "{\"type\":\"item.completed\",\"item\":{\"id\":\"answer\",\"type\":\"agent_message\",\"text\":\"rotated-test-secret answer\"}}\n",
        "{\"type\":\"turn.completed\",\"usage\":{\"input_tokens\":4,\"output_tokens\":2}}\n",
    );
    let (sender, mut events) = mpsc::channel(32);
    let (telemetry, reports) = match report_probe {
        Some(probe) => output::Publisher::channel_fixture(&id, &crate::config::id(), probe),
        None => output::Publisher::channel(&id, &crate::config::id()),
    };
    let diagnostics_sender = sender.clone();
    let diagnostics = tokio::spawn(async move {
        output::read_agent_diagnostics(stderr.as_bytes(), diagnostics_sender, telemetry).await;
        // A child writing stderr before its first stdout frame must not be held
        // behind manager-side credential work by stderr pipe backpressure.
        output::read_output(stdout.as_bytes(), false, sender, Vec::new()).await;
    });
    // Give the pipe reader a chance to fill the reference queue before draining.
    while events.len() < 32 && !diagnostics.is_finished() {
        tokio::task::yield_now().await;
    }
    tokio::time::pause();
    let started = tokio::time::Instant::now();
    let wall = std::time::Instant::now();
    let exit = execution
        .wait(
            &mut Supervised::exited_fixture(),
            &mut events,
            &mut 0,
            output::Attempt::default(),
            Some(reports),
            RelayControl::default(),
        )
        .await
        .unwrap();
    diagnostics.await.unwrap();
    let controlled_elapsed_ms = started.elapsed().as_millis();
    tokio::time::resume();
    let first = probe.before_canonical.load(Ordering::Relaxed);
    let refreshes = probe.refreshes.load(Ordering::Relaxed);
    println!(
        "stream_fixture records=12180 canonical=3 refreshes={refreshes} first_canonical_refreshes={first} controlled_elapsed_ms={controlled_elapsed_ms} wall_us={}",
        wall.elapsed().as_micros()
    );
    assert_eq!(exit.code, Some(0));
    let stored = service
        .store
        .read(move |db| db.events_fixture(&id, 0, 100))
        .await
        .unwrap();
    let kinds: Vec<_> = stored.iter().map(|event| text(event, "type")).collect();
    assert_eq!(kinds, ["turn.started", "item.completed", "turn.completed"]);
    assert_eq!(
        stored[2]["payload"]["usage"],
        json!({ "input_tokens": 4, "output_tokens": 2 })
    );
    assert!(
        stored[1]["text"]
            .as_str()
            .unwrap()
            .contains("[redacted] answer")
    );
    assert!(
        !serde_json::to_string(&stored)
            .unwrap()
            .contains("rotated-test-secret")
    );
    assert!(checkpoint.read(|saved| saved.completed == Some(true)).await);
    assert!(
        first < 10,
        "routine telemetry performed {first} redaction refreshes before canonical output"
    );
    assert_eq!(refreshes, 3, "only canonical output needs account refresh");
    service.shutdown.cancel();
}

#[tokio::test]
async fn canonical_refresh_preserves_account_rotations_on_retained_output_path() {
    let (root, service) = service_fixture().await;
    let id = crate::config::id();
    let lease = Lease {
        account_id: crate::config::id(),
        run_id: id.clone(),
        provider: Provider::Codex,
        home: root.path().into(),
        model: "fixture".into(),
    };
    let key = format!("codex-account:{}", lease.account_id);
    let mut account = Some(lease);
    let sensitive = History::default();
    let checkpoint = Checkpoint::new(
        service.store.clone(),
        id.clone(),
        RunCheckpoint::fresh(None),
    );
    let cancel = CancellationToken::new();
    let mut run = json!({ "id": id });
    let execution = Execution {
        s: &service,
        id: id.clone(),
        admission_revision: run["environmentAdmissionRevision"].clone(),
        run: &mut run,
        account: &mut account,
        preparation: None,
        cancel: &cancel,
        checkpoint: &checkpoint,
        sensitive: &sensitive,
        observation: None,
        provider: Provider::Codex,
        directory: root.path().into(),
        attempt_id: crate::config::id(),
        reservation: None,
        retained: false,
        construction: None,
        turn: String::new(),
        output_probe: None,
    };
    for value in ["8471", "17381", "19873"] {
        service
            .vault
            .set(&key, &json!({ "tokens": { "access_token": value } }))
            .await
            .unwrap();
        execution.refresh_redactions().await.unwrap();
    }
    let snapshot = execution.sensitive.snapshot();
    let observed: Vec<_> = snapshot.iter().map(String::as_str).collect();
    assert_eq!(observed, ["8471", "17381", "19873"]);
    let retained = run_output::redact("8471 17381 19873", &execution.sensitive.snapshot());
    assert_eq!(retained, "[redacted] [redacted] [redacted]");
    service.shutdown.cancel();
}

#[test]
fn saturated_summary_sink_does_not_hold_canonical_output() {
    crate::test_process::run_ignored("worker::launch::stream_tests::saturated_summary_sink_child");
}

#[tokio::test]
#[ignore = "process-global diagnostic sink saturation, invoked by its wrapper"]
async fn saturated_summary_sink_child() {
    use tracing::instrument::WithSubscriber;
    use tracing_subscriber::{Layer, layer::SubscriberExt};

    #[derive(Default)]
    struct Gate {
        entered: CancellationToken,
        released: std::sync::Mutex<bool>,
        changed: std::sync::Condvar,
    }

    struct Release(Arc<Gate>);
    impl Drop for Release {
        fn drop(&mut self) {
            *self.0.released.lock().unwrap() = true;
            self.0.changed.notify_all();
        }
    }

    struct Operation(bool);
    impl tracing::field::Visit for Operation {
        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            if field.name() == "operation" && value == "agent_rpc_summary" {
                self.0 = true;
            }
        }

        fn record_debug(&mut self, _: &tracing::field::Field, _: &dyn std::fmt::Debug) {}
    }

    struct Sink(Arc<Gate>);
    impl<S: tracing::Subscriber> Layer<S> for Sink {
        fn on_event(
            &self,
            event: &tracing::Event<'_>,
            _: tracing_subscriber::layer::Context<'_, S>,
        ) {
            let mut operation = Operation(false);
            event.record(&mut operation);
            if !operation.0 {
                return;
            }
            self.0.entered.cancel();
            let mut released = self.0.released.lock().unwrap();
            while !*released {
                released = self.0.changed.wait(released).unwrap();
            }
        }
    }

    let _registration = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let gate = Arc::new(Gate::default());
    let release = Release(gate.clone());
    let dispatch = tracing::Dispatch::new(tracing_subscriber::registry().with(Sink(gate.clone())));
    async {
        assert!(crate::performance::try_record(|_| {
            tracing::info!(target: "cairn_performance", operation = "agent_rpc_summary");
        }));
        gate.entered.cancelled().await;
        let mut rejected = 0;
        for _ in 0..32 {
            if !crate::performance::try_record(|_| {}) {
                rejected += 1;
            }
        }
        assert!(rejected > 0);
        // Same real consumer, Store/checkpoint and exact canonical assertions.
        rpc_flood_fixture().await;
    }
    .with_subscriber(dispatch)
    .await;
    drop(release);
    assert!(crate::performance::flush(Duration::from_secs(5)));
}

#[path = "launch_credential_history_tests.rs"]
mod credential_history;

#[tokio::test]
async fn output_reader_failure_and_cancelled_join_leave_no_detached_reader() {
    struct Closed(CancellationToken);
    impl Drop for Closed {
        fn drop(&mut self) {
            self.0.cancel();
        }
    }
    for abort_join in [false, true] {
        let (stdout, stdout_reader) = tokio::io::duplex(128);
        let (stderr, stderr_reader) = tokio::io::duplex(128);
        let (sender, _events) = mpsc::channel(32);
        let out_started = CancellationToken::new();
        let err_started = CancellationToken::new();
        let out_closed = CancellationToken::new();
        let err_closed = CancellationToken::new();
        let start = out_started.clone();
        let closed = out_closed.clone();
        let out_sender = sender.clone();
        let out = AbortOnDropHandle::new(tokio::spawn(async move {
            let _closed = Closed(closed);
            start.cancel();
            output::read_output(
                stdout_reader,
                false,
                out_sender,
                vec!["synthetic-history".into()],
            )
            .await;
        }));
        let start = err_started.clone();
        let closed = err_closed.clone();
        let err = AbortOnDropHandle::new(tokio::spawn(async move {
            let _closed = Closed(closed);
            start.cancel();
            output::read_output(stderr_reader, true, sender, Vec::new()).await;
        }));
        out_started.cancelled().await;
        err_started.cancelled().await;
        if abort_join {
            // Cleanup's caller is cancelled while normal EOF is still pending.
            let join = tokio::spawn(close_output_readers(out, err, false));
            join.abort();
            assert!(join.await.unwrap_err().is_cancelled());
        } else {
            close_output_readers(out, err, true).await;
        }
        out_closed.cancelled().await;
        err_closed.cancelled().await;
        // Both writers are deliberately still open. Reader termination came
        // from ownership cleanup, not a lucky EOF or a timeout.
        drop((stdout, stderr));
    }
}

#[test]
fn v2_worker_reports_final_cumulative_flood_coverage() {
    crate::test_process::run_ignored("worker::launch::stream_tests::v2_worker_reporting_child");
}

#[tokio::test]
#[ignore = "process-global summary capture, invoked by its isolated wrapper"]
async fn v2_worker_reporting_child() {
    use tracing::instrument::WithSubscriber;
    let probe = Arc::new(output::Probe::default());
    let (capture, dispatch) = output::SummaryCapture::with_dispatch(Some(probe.clone()));
    let (root, service) = service_fixture().await;
    rpc_flood_on_service(root, service, Some(probe.clone()))
        .with_subscriber(dispatch)
        .await;
    assert!(
        crate::performance::flush(Duration::from_secs(5)),
        "fixed_reporting_stages={}",
        probe.snapshot()
    );
    let reports = capture.records();
    // Intermediate windows may coalesce. Require the final cumulative result,
    // not an exact global report count or a fortunate scheduling interleave.
    let final_coverage = reports.iter().any(|report| {
        let snapshot = &report["snapshot"];
        snapshot["recognized_records"] == 12180
            && snapshot["items"]["started_records"] == 6090
            && snapshot["items"]["completed_records"] == 6090
            && snapshot["reader_closed"] == true
            && snapshot["eof"] == true
    });
    assert!(
        final_coverage,
        "fixed_reporting_stages={}",
        probe.snapshot()
    );
}

#[tokio::test]
async fn actual_attempt_cleanup_precedes_same_account_refresh_and_real_account_switch() {
    use crate::accounts::broker::tests::{active_codex, add_account, pending_once, seed_codex};
    let mut active = active_codex().await;
    let s = &active.fixture.service;
    let old = &active.fixture.lease;
    let second = add_account(s, Provider::Codex, "Second account").await;
    seed_codex(s, &second, "C", "second-identity").await;
    // Exclude the previous account deterministically even if the fixture's
    // wall-clock reset timestamp advances during the metadata refresh.
    let mut previous = s.accounts.account(s, &old.account_id).await.unwrap();
    previous.enabled = false;
    s.store.save_coding_account(&previous).await.unwrap();
    let id = old.run_id.clone();
    let row = json!({ "id": id, "taskId": id, "status": "running" });
    s.store
        .transaction(move |db| db.add_run_fixture(&row).map(|_| ()))
        .await
        .unwrap();
    let mut run = s.store.run(&old.run_id).await.unwrap();
    run["snapshot"]["agent"]["model"] = "fixture-fast".into();
    let mut account = Some(old.clone());
    let cancel = CancellationToken::new();
    let checkpoint = Checkpoint::new(
        s.store.clone(),
        old.run_id.clone(),
        RunCheckpoint::fresh(None),
    );
    let mut execution = Execution {
        s,
        id: old.run_id.clone(),
        admission_revision: run["environmentAdmissionRevision"].clone(),
        run: &mut run,
        account: &mut account,
        preparation: None,
        cancel: &cancel,
        checkpoint: &checkpoint,
        sensitive: &active.history,
        observation: Some(active.observation),
        provider: Provider::Codex,
        directory: s.config.data_dir.join("fixture-run"),
        attempt_id: crate::config::id(),
        reservation: None,
        retained: false,
        construction: None,
        turn: String::new(),
        output_probe: None,
    };
    let mut cleanup = Box::pin(execution.close_account_output(Some(active.broker)));
    assert!(pending_once(cleanup.as_mut()).await);
    active.stopped.cancelled().await;
    active.refresh_gate.release().await;
    let closing = active.close_gate.event().await;
    assert!(closing["event"] == "terminating" && closing["pid"] == active.pid);
    assert!(
        pending_once(cleanup.as_mut()).await,
        "actual attempt cleanup must wait for actual session close"
    );
    assert_eq!(active.materialize.entries.load(Ordering::Relaxed), 1);
    active.close_gate.release().await;
    cleanup.await;
    assert!(unsafe { libc::kill(active.pid as libc::pid_t, 0) } != 0);
    assert!(execution.observation.is_none());
    assert!(!old.home.join(crate::accounts::broker::SOCKET).exists());
    let workspace = Workspace {
        prepared: json!({ "isolated": false }),
        state_home: old.home.clone(),
        env: Environment::new(),
        mcp: json!({}),
        authorization: crate::plugins::run_credentials::Authorization::new(
            s,
            crate::capabilities::plugin_packages::Authority::default(),
            &crate::plugins::run_credentials::RunCredentials::default(),
        ),
    };
    // The real switch releases the old lease, refreshes its codex-monitor home,
    // acquires another eligible account and runs the actual adapter transition.
    let switched_at = now();
    execution.switch_account(&workspace).await.unwrap();
    // It waits for a slot since the switch, not since it was first queued.
    let id = execution.id.clone();
    let record = s.store.read(move |db| db.run_record(&id)).await;
    let boundary = record.unwrap().unwrap().boundary;
    assert!(boundary["requeuedAt"].as_i64().unwrap() >= switched_at);
    assert!(!active.materialize.overlapped.load(Ordering::Relaxed));
    assert!(active.materialize.entries.load(Ordering::Relaxed) >= 2);
    assert!(
        execution
            .account
            .as_ref()
            .is_some_and(|lease| lease.account_id == second)
    );
    let current = execution.account.as_ref().unwrap().clone();
    let expected = s.accounts.redactions(s, &current).await.unwrap();
    assert!(
        expected
            .iter()
            .all(|value| active.history.snapshot().contains(value))
    );
    drop(execution);
    s.accounts.release(s, &current).await.unwrap();
    assert!(active.request.await.unwrap().is_err());
    s.shutdown.cancel();
}

#[derive(Clone, Copy, PartialEq)]
enum PauseCase {
    Active,
    WrongReceipt,
    FirstTurn,
    BeforeSubmission,
    BeforeResumedSubmission,
    CompletedDuringPause,
    /// The provider had not confirmed the input when the pause was recorded.
    Unacknowledged,
    /// The paused attempt was itself checking an earlier delivery.
    Reconciling,
}

#[tokio::test]
async fn planned_native_maintenance_signals_all_slots_before_waiting_for_one() {
    use crate::{attempt_fixture::DbAttemptFixture, config::id, node_fixture::StoreNodeFixture};
    use axum::{Router, http::StatusCode};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (_root, service) = service_with_runner(
        "unused",
        format!("http://{}", listener.local_addr().unwrap()),
    )
    .await;
    let server = tokio::spawn(async move {
        axum::serve(
            listener,
            Router::new().fallback(|| async { StatusCode::NO_CONTENT }),
        )
        .await
        .unwrap();
    });

    let node = id();
    service
        .store
        .put_node_fixture(json!({
            "id": node, "capabilities": { "backend": "native" },
        }))
        .await
        .unwrap();
    let mut slots = Vec::new();
    for _ in 0..2 {
        let (run, runner, node) = (id(), id(), node.clone());
        slots.push(NativeTurn::register(&service, &runner).await);
        service
            .store
            .transaction(move |db| {
                db.add_run_fixture(&json!({
                    "id": run, "taskId": run, "status": "running", "nodeId": node,
                    "snapshot": { "agent": { "access": { "backend": "native" } } },
                }))?;
                db.save_checkpoint_boundary(&run, &json!({ "nodeId": node, "runnerId": runner }))?;
                db.put_attempt_fixture(&json!({
                    "id": runner, "runId": run, "nodeId": node, "released": false,
                }))
            })
            .await
            .unwrap();
    }

    nodes::maintenance::request(&service, &node, &json!({ "action": "drain" }))
        .await
        .unwrap();
    // Start the assertion window at the first signal. Neither receiver
    // closes before the second signal, and the fallback waits ten seconds.
    let [first, second] = slots.as_mut_slice() else {
        unreachable!()
    };
    let other = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::select! {
            result = first.maintenance.changed() => { result.unwrap(); second }
            result = second.maintenance.changed() => { result.unwrap(); first }
        }
    })
    .await
    .expect("maintenance did not begin");
    tokio::time::timeout(Duration::from_secs(5), other.maintenance.changed())
        .await
        .expect("maintenance waited for one slot before signaling the other")
        .unwrap();
    drop(slots);
    tokio::time::timeout(Duration::from_secs(30), async {
        while service.node_maintenance_tasks.lock().await.contains(&node) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("maintenance did not finish");
    server.abort();
    service.shutdown.cancel();
}

#[tokio::test]
async fn planned_native_shutdown_resumes_claude() {
    planned_pause(Provider::Claude, false, PauseCase::Active).await;
    planned_pause(Provider::Claude, false, PauseCase::Unacknowledged).await;
    planned_pause(Provider::Claude, false, PauseCase::Reconciling).await;
}

#[tokio::test]
async fn planned_native_shutdown_resumes_codex() {
    planned_pause(Provider::Codex, false, PauseCase::Active).await;
}

#[tokio::test]
async fn planned_native_maintenance_resumes_codex() {
    planned_pause(Provider::Codex, true, PauseCase::Active).await;
}

#[tokio::test]
async fn planned_native_maintenance_keeps_a_completed_turn_readable_after_pause_refusal() {
    planned_pause(Provider::Claude, true, PauseCase::CompletedDuringPause).await;
}

#[tokio::test]
async fn planned_native_maintenance_resumes_antigravity() {
    planned_pause(Provider::Antigravity, true, PauseCase::FirstTurn).await;
    planned_pause(Provider::Antigravity, true, PauseCase::Active).await;
    planned_pause(Provider::Antigravity, true, PauseCase::BeforeSubmission).await;
    planned_pause(
        Provider::Antigravity,
        true,
        PauseCase::BeforeResumedSubmission,
    )
    .await;
}

#[tokio::test]
async fn planned_native_shutdown_without_a_matching_receipt_requires_saved_history() {
    planned_pause(Provider::Claude, false, PauseCase::WrongReceipt).await;
}

async fn planned_pause(provider: Provider, maintenance: bool, case: PauseCase) {
    use crate::{attempt_fixture::DbAttemptFixture, config::id, node_fixture::StoreNodeFixture};
    use axum::{Json, Router, extract::Request, http::StatusCode, response::IntoResponse};

    let matching = case != PauseCase::WrongReceipt;
    let in_flight = provider == Provider::Codex && !maintenance && case == PauseCase::Active;
    let retained = case != PauseCase::FirstTurn;
    let unsent = case == PauseCase::BeforeSubmission;
    let repeated = case == PauseCase::BeforeResumedSubmission;
    let completed = case == PauseCase::CompletedDuringPause;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (root, service) = service_with_runner(
        "unused",
        format!("http://{}", listener.local_addr().unwrap()),
    )
    .await;
    let (run_id, node, runner, turn) = (id(), id(), id(), id());
    let agy = provider == Provider::Antigravity;
    let deadline = now() + 120_000;
    service
        .store
        .put_node_fixture(json!({
            "id": node, "capabilities": { "backend": "native" },
        }))
        .await
        .unwrap();
    let row = json!({
        "id": run_id, "taskId": run_id, "status": "running", "isolated": true,
        "nodeId": node, "sessionId": "session",
        "chatExecution": { "messageId": "message", "recovery": true },
        "snapshot": { "agent": { "provider": provider, "access": { "backend": "native" } } },
    });
    let placement = json!({
        "id": runner, "runId": run_id, "nodeId": node, "released": false,
    });
    service
        .store
        .transaction(move |db| {
            db.add_run_fixture(&row)?;
            db.put_attempt_fixture(&placement)
        })
        .await
        .unwrap();
    let mut saved = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "native", "isolated": true },
        "nodeId": node, "runnerId": runner, "remainingMs": null,
        "launched": true, "launchedTurn": "message", "completed": false,
        "antigravityControllerTurn": agy.then_some(&turn),
    }))
    .unwrap();
    if retained {
        saved.launched_turn_before = Some("previous".into());
        if repeated {
            saved.launched_turn_before = Some("message".into());
            saved.antigravity_manual_resume =
                Some(crate::worker::checkpoint::AntigravityManualResume {
                    message_id: "message".into(),
                    attempt_id: Some("execution".into()),
                });
        }
        saved.native_resume = Some(NativeResume::Dispatched {
            deadline: Some(deadline),
        });
        saved.native_recovery_turn = Some(turn.clone());
        saved.native_steering_ready =
            (!in_flight && case != PauseCase::Unacknowledged).then_some(true);
        if case == PauseCase::Reconciling {
            saved.native_history = serde_json::from_value(json!({
                "messageId": "message", "sessionId": "session",
                "provider": provider, "requireSaved": true,
            }))
            .unwrap();
        }
        saved.held_environment = Some(crate::worker::checkpoint::HeldEnvironment {
            attempt: runner.clone(),
            generation: "generation".into(),
            expires_at: deadline,
        });
    }
    saved.progress = Some(crate::worker::progress::Progress::launched(
        "execution".into(),
        Some(runner.clone()),
        None,
        Some("message".into()),
        now(),
    ));
    saved.store(&service.store, &run_id).await.unwrap();
    let checkpoint = Checkpoint::new(service.store.clone(), run_id.clone(), saved);
    let mut run = service.store.run(&run_id).await.unwrap();
    let cancel = CancellationToken::new();
    let mut execution = Execution {
        s: &service,
        id: run_id.clone(),
        run: &mut run,
        account: &mut None,
        admission_revision: Value::Null,
        preparation: None,
        cancel: &cancel,
        checkpoint: &checkpoint,
        sensitive: &History::default(),
        observation: None,
        provider,
        directory: root.path().into(),
        attempt_id: "execution".into(),
        reservation: None,
        retained,
        construction: None,
        turn: turn.clone(),
        output_probe: None,
    };

    // The local relay can exit only when the controller receives PauseTurn or
    // maintenance deletes the attempt. Keep the fixture bounded on test failure.
    let marker = root.path().join("relay-exit");
    let mut child = Supervised::process_fixture(
        "/bin/sh",
        &[
            "-c",
            r#"for i in $(seq 1 1000); do
                if test -s "$1"; then exit "$(cat "$1")"; fi
                sleep 0.01
            done
            exit 1"#,
            "relay",
            marker.to_str().unwrap(),
        ],
    );
    let (sender, mut events) = mpsc::channel(32);
    let delayed_ack = in_flight.then(|| sender.clone());
    let sender = Arc::new(tokio::sync::Mutex::new(
        (agy || completed).then_some(sender),
    ));
    let wire_turn = turn.clone();
    let native = NativeTurn::register(&service, &runner).await;
    let route = format!("/internal/execution/{node}/runs/{runner}");
    let peer = Router::new().fallback(move |request: Request| {
        let route = route.clone();
        let marker = marker.clone();
        let runner = runner.clone();
        let turn = turn.clone();
        let sender = sender.clone();

        async move {
            if request.method() == "POST" && request.uri().path() == format!("{route}/environment")
            {
                let body = axum::body::to_bytes(request.into_body(), 4096)
                    .await
                    .unwrap();
                let request: Value = serde_json::from_slice(&body).unwrap();
                assert_eq!(request["operation"], "pause_turn");
                assert_eq!(request["turnId"], turn);
                if completed {
                    let tx = sender.lock().await.take().unwrap();
                    tokio::spawn(async move {
                        // The sealed receipt precedes the final output packet.
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        output::read_output(
                            b"{\"type\":\"turn.completed\"}\n".as_slice(),
                            false,
                            tx,
                            Vec::new(),
                        )
                        .await;
                        std::fs::write(marker, "0").unwrap();
                    });
                    return Json(json!({
                        "event": "refused",
                        "requestId": request["requestId"],
                        "message": "No active native turn to pause.",
                    }))
                    .into_response();
                }
                if let Some(tx) = sender.lock().await.take() {
                    let frame = json!({
                        "type": "antigravity.stop_disposition",
                        "attemptId": "execution",
                        "messageId": "message",
                        "requiresFreshInput": false,
                        "inputNeverStarted": unsent || repeated,
                    });
                    output::read_output(format!("{frame}\n").as_bytes(), false, tx, Vec::new())
                        .await;
                }
                std::fs::write(marker, "76").unwrap();
                return Json(json!({
                    "event": "accepted",
                    "requestId": request["requestId"],
                }))
                .into_response();
            }

            if request.uri().path() == format!("{route}/turn/{turn}") {
                if std::fs::read_to_string(marker).unwrap_or_default() == "75" {
                    return StatusCode::NOT_FOUND.into_response();
                }
                return Json(json!({
                    "attemptId": runner, "turnId": if matching { &turn } else { "another" },
                    "generation": "generation", "code": if completed { 0 } else { 76 },
                    "logStart": 0, "logEnd": 128,
                }))
                .into_response();
            }

            if request.method() == "DELETE" {
                sender.lock().await.take();
                std::fs::write(marker, "75").unwrap();
                return StatusCode::NO_CONTENT.into_response();
            }
            StatusCode::NOT_FOUND.into_response()
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, peer).await.unwrap() });
    let trigger = async {
        if maintenance {
            nodes::maintenance::request(&service, &node, &json!({ "action": "drain" }))
                .await
                .unwrap();
            while service.node_maintenance_tasks.lock().await.contains(&node) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        } else {
            if let Some(tx) = delayed_ack {
                let drain = service.worker.drain_native_deliveries();
                tokio::pin!(drain);
                assert!(futures_util::poll!(&mut drain).is_pending());
                let frame = json!({ "type": "chat.delivered", "messageId": "message" });
                output::read_output(format!("{frame}\n").as_bytes(), false, tx, Vec::new()).await;
                drain.await;
                assert_eq!(
                    RunCheckpoint::load(&service.store, &run_id)
                        .await
                        .unwrap()
                        .unwrap()
                        .native_steering_ready,
                    Some(true)
                );
            }
            service.shutdown.cancel();
        }
    };
    let delivery = if in_flight {
        Some(
            service
                .worker
                .native_delivery(&service.shutdown)
                .await
                .unwrap(),
        )
    } else {
        None
    };
    let mut total = 0;
    let wait = Box::pin(execution.wait(
        &mut child,
        &mut events,
        &mut total,
        output::Attempt {
            antigravity_adapter: agy,
            previously_launched: retained,
        },
        None,
        RelayControl {
            delivery,
            native: Some(native),
            retained_stop: None,
        },
    ));
    let observe = async {
        let exit = wait.await.unwrap();
        if completed {
            assert_eq!(exit.code, Some(0));
            assert!(exit.native.is_some());
            assert!(checkpoint.read(RunCheckpoint::completed).await);
            assert!(!checkpoint.read(RunCheckpoint::native_turn_paused).await);
            let receipt = crate::worker::held::turn_receipt(&service, &run_id, &wire_turn, false)
                .await
                .unwrap();
            assert_eq!(receipt.code, 0);
        }
        exit.code
    };
    let (exit, ()) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(biased; observe, trigger)
    })
    .await
    .expect("the live turn must drain before maintenance finishes");
    if completed {
        service.shutdown.cancel();
        server.abort();
        return;
    }
    assert_ne!(exit, Some(0));
    crate::worker::execution::record_failure_fixture(
        &service,
        &checkpoint,
        &cancel,
        &Error::unavailable("Controller interrupted execution"),
        &[],
    )
    .await
    .unwrap();
    service
        .store
        .transaction(move |db| {
            if !maintenance {
                crate::worker::restore_after_restart(db)?;
            }
            let saved = RunCheckpoint::load_in(db, &run_id)?.unwrap();
            let resume = crate::worker::schedule::finish_recovery(db, &run_id, Some(&saved))?;
            let state = db.run_state(&run_id)?.unwrap();
            assert!(resume, "{:?} {:?}", state.status, state.error);
            if matching {
                assert_eq!(state.status, RunStatus::Queued);
                let expected = if unsent { "previous" } else { "message" };
                assert_eq!(saved.launched_turn.as_deref(), Some(expected));
                let published = RunCheckpoint::load_in(db, &run_id)?.unwrap();
                assert_eq!(published.controller_recoveries(), 0);
                assert!(published.resumes_paused_native_input(&db.run(&run_id)?.unwrap()));
                assert!(saved.pending_native_start_error.is_none());
                // Claude Code cannot check an input it may not have accepted, so an
                // ordinary turn keeps its continuation. An open question stays open.
                assert_eq!(
                    published.native_history.is_some(),
                    provider == Provider::Codex || case == PauseCase::Reconciling
                );
                if agy {
                    let mut plan =
                        json!({ "execution": { "messageId": "message", "recovery": true } });
                    published.authorize_antigravity_input(&mut plan, true)?;
                    assert_eq!(plan["antigravityManualResume"], true);
                    assert_eq!(plan["antigravityInputNeverStarted"] == true, unsent);
                }
                if retained {
                    assert_eq!(
                        saved.native_resume,
                        Some(NativeResume::Preparing { deadline })
                    );
                }
            } else {
                // Another turn's receipt proves nothing. Only the transcript entry of
                // this exact input can continue it, never an ordinary resume.
                let run = db.run(&run_id)?.unwrap();
                let published = RunCheckpoint::load_in(db, &run_id)?.unwrap();
                assert!(!state.resume_available);
                assert!(published.native_replay_refused());
                assert!(!published.resumes_paused_native_input(&run));
                let mut plan =
                    json!({ "sessionId": run["sessionId"], "execution": run["chatExecution"] });
                published
                    .native_history
                    .unwrap()
                    .configure(&run, &mut plan)?;
                assert_eq!(plan["reconcileNativeInput"], true);
                assert_eq!(plan["requireNativeInput"], true);
            }
            Ok(())
        })
        .await
        .unwrap();
    server.abort();
    service.shutdown.cancel();
}

async fn snapshot_checkpoint(service: &Service) -> Checkpoint {
    let id = crate::config::id();
    let row = json!({ "id": id, "taskId": id, "status": "running" });
    service
        .store
        .transaction(move |db| db.add_run_fixture(&row).map(|_| ()))
        .await
        .unwrap();

    let mut saved = RunCheckpoint::fresh(None);
    saved.progress = Some(crate::worker::progress::Progress::launched(
        "execution".into(),
        None,
        None,
        None,
        now(),
    ));
    saved.store(&service.store, &id).await.unwrap();
    Checkpoint::new(service.store.clone(), id, saved)
}

async fn relay_snapshots(
    service: &Arc<Service>,
    checkpoint: &Checkpoint,
    mut events: mpsc::Receiver<output::Output>,
    probe: Option<OutputProbe>,
) -> Result<()> {
    let id = checkpoint.id.clone();
    let mut run = service.store.run(&id).await?;
    let mut execution = Execution {
        s: service,
        id,
        admission_revision: Value::Null,
        run: &mut run,
        account: &mut None,
        preparation: None,
        cancel: &CancellationToken::new(),
        checkpoint,
        sensitive: &History::default(),
        observation: None,
        provider: Provider::Codex,
        directory: service.config.data_dir.clone(),
        attempt_id: "execution".into(),
        reservation: None,
        retained: false,
        construction: None,
        turn: String::new(),
        output_probe: probe,
    };
    let exit = execution
        .wait(
            &mut Supervised::exited_fixture(),
            &mut events,
            &mut 0,
            output::Attempt::default(),
            None,
            RelayControl::default(),
        )
        .await?;
    assert_eq!(exit.code, Some(0));
    Ok(())
}

fn snapshot_frame(text: &str) -> String {
    let frame = json!({
        "type": "item.updated",
        "item": { "id": "answer", "type": "agent_message", "text": text },
    });
    format!("{frame}\n")
}

#[tokio::test]
async fn queued_text_snapshots() {
    let (_root, service) = service_fixture().await;
    let checkpoint = snapshot_checkpoint(&service).await;
    let (sender, events) = mpsc::channel(32);
    let mut lengths = Vec::new();
    let mut published: usize = 0;
    for len in (4..=24_000).step_by(4) {
        if published == 0 || len - published >= 32.max(published.div_ceil(256)) || len == 24_000 {
            lengths.push(len);
            published = len;
        }
    }
    assert_eq!(lengths.len(), 523);
    let frames: String = lengths
        .iter()
        .map(|&len| snapshot_frame(&"x".repeat(len)))
        .collect();
    let producer = tokio::spawn(async move {
        output::read_output(frames.as_bytes(), false, sender, Vec::new()).await;
    });
    while events.len() < 32 && !producer.is_finished() {
        tokio::task::yield_now().await;
    }
    let before = service.store.revision();
    let start = std::time::Instant::now();
    relay_snapshots(&service, &checkpoint, events, None)
        .await
        .unwrap();
    let commits = service.store.revision() - before;
    println!("burst commits={commits} elapsed={:?}", start.elapsed());
    producer.await.unwrap();
    let id = checkpoint.id.clone();
    let stored = service
        .store
        .read(move |db| db.events_fixture(&id, 0, 600))
        .await
        .unwrap();
    assert_eq!(stored.len(), lengths.len());
    for (event, len) in stored.iter().zip(lengths) {
        assert_eq!(event["payload"]["item"]["text"], "x".repeat(len));
        assert_eq!(event["text"], "x".repeat(len.min(16_000)));
    }
    let saved = checkpoint.snapshot().await;
    assert_eq!(saved.last_message(), "x".repeat(24_000));
    let progress = saved.progress.unwrap();
    assert!(progress.complete && progress.advanced_at.is_some());
    assert!(commits < stored.len() as u64);
}

#[tokio::test]
async fn paced_text_snapshots() {
    let (_root, service) = service_fixture().await;
    let checkpoint = snapshot_checkpoint(&service).await;
    let (sender, events) = mpsc::channel(32);
    let mut changes = service.store.subscribe();
    let before = service.store.revision();
    let start = std::time::Instant::now();
    let produce = async move {
        for n in 1..=100 {
            let frame = snapshot_frame(&"x".repeat(n));
            output::read_output(frame.as_bytes(), false, sender.clone(), Vec::new()).await;
            let tick = tokio::time::sleep(Duration::from_millis(10));
            // No next frame or EOF until this one becomes visible. The guard
            // allows the Store's 30 s busy timeout plus a slow disk sync.
            tokio::time::timeout(Duration::from_secs(60), changes.changed())
                .await
                .expect("worker waited for more input before committing")
                .unwrap();
            tick.await;
        }
        drop(sender);
    };
    let (result, ()) = tokio::join!(
        relay_snapshots(&service, &checkpoint, events, None),
        produce
    );
    result.unwrap();
    let commits = service.store.revision() - before;
    println!("paced commits={commits} elapsed={:?}", start.elapsed());
    assert_eq!(commits, 100);
    assert_eq!(checkpoint.snapshot().await.last_message(), "x".repeat(100));
}

#[tokio::test]
async fn text_snapshots_refresh_secrets_and_stop_at_control_and_terminal_frames() {
    let (_root, service) = service_fixture().await;
    let checkpoint = snapshot_checkpoint(&service).await;
    let (sender, events) = mpsc::channel(32);
    let probe = OutputProbe {
        refreshes: Arc::new(AtomicU64::new(0)),
        before_canonical: Arc::new(AtomicU64::new(u64::MAX)),
        history: None,
        rotate: true,
    };
    let frames = [
        snapshot_frame("first"),
        snapshot_frame("first secret-2"),
        "{\"type\":\"runner.output_interrupted\"}\n".into(),
        snapshot_frame("second secret-2"),
        snapshot_frame("second secret-2 secret-5"),
        snapshot_frame("delayed secret-6"),
        "{\"type\":\"turn.failed\",\"error\":{\"message\":\"failure\"}}\n".into(),
    ]
    .concat();
    output::read_output(frames.as_bytes(), false, sender, Vec::new()).await;
    let before = service.store.revision();
    tokio::time::pause();
    relay_snapshots(&service, &checkpoint, events, Some(probe.clone()))
        .await
        .unwrap();
    tokio::time::resume();

    assert_eq!(service.store.revision() - before, 5);
    assert_eq!(probe.refreshes.load(Ordering::Relaxed), 7);
    let saved = checkpoint.snapshot().await;
    assert_eq!(saved.last_message(), "delayed [redacted]");
    assert!(!saved.progress.as_ref().unwrap().complete);
    assert!(saved.provider_failed());
    assert_eq!(saved.output_interrupted, Some(true));

    let id = checkpoint.id.clone();
    let stored = service
        .store
        .read(move |db| db.events_fixture(&id, 0, 100))
        .await
        .unwrap();
    assert_eq!(stored.len(), 7);
    assert!(!serde_json::to_string(&stored).unwrap().contains("secret-"));
    assert_eq!(stored[1]["text"], "first [redacted]");
    assert_eq!(stored[2]["type"], "status");
    assert_eq!(stored[4]["text"], "second [redacted] [redacted]");
    assert_eq!(stored[5]["text"], saved.last_message());
    assert_eq!(stored[6]["type"], "turn.failed");
}

#[tokio::test]
async fn text_snapshots_roll_back_as_a_group_without_advancing_checkpoint() {
    let (_root, service) = service_fixture().await;
    let checkpoint = snapshot_checkpoint(&service).await;
    service
        .store
        .write(|db| {
            db.0.execute_batch(
                "CREATE TEMP TRIGGER fail_second BEFORE INSERT ON events
            WHEN NEW.text='second' BEGIN SELECT RAISE(ABORT,'fixture failure'); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let frames = [
        snapshot_frame("first"),
        snapshot_frame("second"),
        snapshot_frame("third"),
    ]
    .concat();
    let (sender, events) = mpsc::channel(32);
    output::read_output(frames.as_bytes(), false, sender, Vec::new()).await;
    let before = service.store.revision();
    tokio::time::pause();
    let result = relay_snapshots(&service, &checkpoint, events, None).await;
    tokio::time::resume();

    assert!(result.is_err());
    assert_eq!(service.store.revision(), before);
    let saved = checkpoint.snapshot().await;
    assert!(saved.last_message().is_empty());
    assert!(saved.progress.unwrap().advanced_at.is_none());
    let id = checkpoint.id.clone();
    let stored = service
        .store
        .read(move |db| db.events_fixture(&id, 0, 100))
        .await
        .unwrap();
    assert!(stored.is_empty());
}
