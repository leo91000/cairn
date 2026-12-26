use super::*;
use crate::{capabilities::plugin_packages::Authority, plugins::run_credentials::RunCredentials};

pub(super) async fn preparation_fixture(root: &Path) -> (Arc<Service>, Value) {
    use crate::run_fixture::DbRunFixture;
    let config = serde_json::from_value(json!({
        "dataDir": root.join("data"),
        "home": root.join("home"),
        "workspaceRoots": [root],
        "publicUrl": "http://localhost:4310",
        "host": "127.0.0.1",
        "port": 0,
        "codexBin": "false",
        "concurrency": 1,
        "logger": false,
        "workerEnabled": false,
        "runnerUrl": "http://runner.invalid",
    }))
    .unwrap();
    let service = Service::new(config).await.unwrap();
    let agent = service
        .agent_snapshot(crate::config::MAIN_AGENT_ID)
        .await
        .unwrap();
    let id = crate::config::id();
    let record = json!({
        "chatId": id, "status": "running",
        "snapshot": { "agent": agent, "task": { "id": id }, "projects": [] },
    });
    let run = service
        .store
        .transaction(move |db| db.add_run_fixture(&record))
        .await
        .unwrap();
    (service, run)
}

#[tokio::test]
async fn disk_wait_survives_remeasurement_and_preparation_until_controller_start() {
    use super::super::schedule::report_capacity_wait;

    let root = tempfile::tempdir().unwrap();
    let (service, initial) = preparation_fixture(root.path()).await;
    let id = text(&initial, "chatId").to_owned();
    service
        .store
        .change_run(
            &id,
            crate::runs::RunChanges::status(crate::run_status::RunStatus::Queued),
        )
        .await
        .unwrap();
    let measuring = "No authorized node can take this work while Titan measures disk space in inactive environments.";
    let full = "No authorized node has a free execution slot and enough shared headroom. Titan needs 2.15 GB more disk space (staging reserve). The existing environment is preserved.";

    let node = crate::config::id();
    for (reason, checking) in [(measuring, true), (full, false), (measuring, false)] {
        let state = service.store.run_state(&id).await.unwrap();
        report_capacity_wait(&service, &state, reason, vec![node.clone()])
            .await
            .unwrap();
        let wait = &service.store.run(&id).await.unwrap()["diskWait"];
        assert_eq!(wait["checking"], checking);
        assert_eq!(wait["nodeName"], "Titan");
    }

    let recovering = |pending| crate::runs::RunChanges {
        recovery_pending: Some(pending),
        placement: Some(Box::new(crate::nodes::run_placement::PlacementChanges {
            node_state: Some(if pending {
                Some("waiting-for-node".into())
            } else {
                None
            }),
            ..Default::default()
        })),
        ..Default::default()
    };
    service
        .store
        .change_run(&id, recovering(true))
        .await
        .unwrap();
    let mut run = service.store.run(&id).await.unwrap();
    assert!(run["diskWait"].is_null());
    service
        .store
        .change_run(&id, recovering(false))
        .await
        .unwrap();
    let directory = service.config.data_dir.join("runs").join(&id);
    let mut previous = RunCheckpoint::fresh(None);
    previous.node_id = Some(Some(node.clone()));
    previous.start_rejected = Some(true);
    previous.native_preparation_refused_at = Some(now() - 31_000);
    previous.capacity_retry_at = Some(now() - 1_000);
    previous.native_resume = Some(NativeResume::Preparing {
        deadline: now() + 60_000,
    });
    previous.last_error = Some(Some("No authorized node can accept this execution right now. The native execution slot is occupied.".into()));
    let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), previous);
    let cancel = CancellationToken::new();
    let sensitive = History::default();
    let mut execution = Execution {
        s: &service,
        id: id.clone(),
        admission_revision: run["environmentAdmissionRevision"].clone(),
        run: &mut run,
        account: &mut None,
        preparation: None,
        cancel: &cancel,
        checkpoint: &checkpoint,
        sensitive: &sensitive,
        observation: None,
        provider: Provider::Codex,
        directory,
        attempt_id: String::new(),
        reservation: None,
        retained: false,
        construction: None,
        turn: String::new(),
        output_probe: None,
    };
    execution.mark_running().await.unwrap();
    assert_eq!(execution.run["diskWait"]["shortfallGb"], "2.15");
    let preparing = service.store.run(&id).await.unwrap();
    assert_eq!(preparing["status"], "running");
    assert_eq!(preparing["diskWait"]["shortfallGb"], "2.15");

    service
        .store
        .transaction(super::super::restore_after_restart)
        .await
        .unwrap();
    let state = service.store.run_state(&id).await.unwrap();
    assert_eq!(state.status, RunStatus::Queued);
    assert_eq!(
        service
            .store
            .run_record(&id)
            .await
            .unwrap()
            .capacity_nodes(),
        std::slice::from_ref(&node)
    );
    let restarted = id.clone();
    service
        .store
        .transaction(move |db| {
            let saved = RunCheckpoint::load_in(db, &restarted)?.unwrap();
            assert!(!super::super::schedule::finish_recovery(
                db,
                &restarted,
                Some(&saved)
            )?);
            Ok(())
        })
        .await
        .unwrap();
    let state = service.store.run_state(&id).await.unwrap();
    assert!(!state.recovery_pending);
    assert_eq!(
        service.store.run(&id).await.unwrap()["diskWait"]["shortfallGb"],
        "2.15"
    );
    report_capacity_wait(&service, &state, measuring, vec![node])
        .await
        .unwrap();
    assert_eq!(
        service.store.run(&id).await.unwrap()["diskWait"]["shortfallGb"],
        "2.15"
    );
    execution.mark_running().await.unwrap();

    let mut interrupted = (*service).clone();
    interrupted.shutdown = CancellationToken::new();
    interrupted.shutdown.cancel();
    super::super::execution::record_failure_fixture(
        &interrupted,
        &checkpoint,
        &cancel,
        &Error::unavailable("Worker stopped."),
        &[],
    )
    .await
    .unwrap();
    let queued = service.store.run(&id).await.unwrap();
    assert_eq!(queued["status"], "queued");
    assert_eq!(queued["diskWait"]["shortfallGb"], "2.15");
    execution.mark_running().await.unwrap();

    let admitted = output::Output {
        kind: output::OutputKind::Stdout,
        raw: r#"{"type":"runner.disk_admitted"}"#.into(),
        received: tokio::time::Instant::now(),
    };
    let mut activity = crate::performance::Activity::new(&id, "fixture", "native", Provider::Codex);
    output::record(
        &service,
        &admitted,
        &checkpoint,
        output::Attempt {
            previously_launched: false,
            antigravity_adapter: false,
        },
        &[],
        &mut 0,
        &mut activity,
    )
    .await
    .unwrap();
    let running = service.store.run(&id).await.unwrap();
    assert!(running["diskWait"].is_null());
    assert!(running["accountWaitReason"].is_null());
}

#[tokio::test]
async fn disk_wait_clears_when_live_access_selects_a_shared_workspace() {
    use crate::agent_fixture::StoreAgentFixture;

    let root = tempfile::tempdir().unwrap();
    let (service, initial) = preparation_fixture(root.path()).await;
    let mut service = (*service).clone();
    service.config.runner_url.clear();
    let service = Arc::new(service);
    let id = text(&initial, "chatId").to_owned();
    let mut snapshot = initial["snapshot"].clone();
    let access = &mut snapshot["agent"]["access"];
    access["sandbox"] = "yolo".into();
    access["projects"] = Value::Null;
    access["skills"] = Value::Null;
    access["mcps"] = Value::Null;
    access["mcpTools"] = json!({});
    access["backend"] = "firecracker".into();
    access["nodes"] = json!([crate::config::id(), nodes::LOCAL_NODE_ID]);

    let mut live = snapshot["agent"].clone();
    live["access"]["nodes"] = json!([nodes::LOCAL_NODE_ID]);
    service.store.put_agent_fixture(live).await.unwrap();
    let reason = "Waiting for capacity. No authorized node can take this work while Titan measures disk space in inactive environments.";
    service
        .store
        .change_run(
            &id,
            crate::runs::RunChanges {
                status: Some(RunStatus::Queued),
                account_wait_reason: Some(Some(reason.into())),
                ..crate::runs::RunChanges::snapshot(serde_json::from_value(snapshot).unwrap())
            },
        )
        .await
        .unwrap();
    let mut run = service.store.run(&id).await.unwrap();
    assert!(execution::uses_vm(&run, &service.config));
    let directory = service.config.data_dir.join("runs").join(&id);
    let checkpoint = Checkpoint::new(
        service.store.clone(),
        id.clone(),
        RunCheckpoint::fresh(None),
    );
    let cancel = CancellationToken::new();
    let sensitive = History::default();
    let mut execution = Execution {
        s: &service,
        id: id.clone(),
        admission_revision: run["environmentAdmissionRevision"].clone(),
        run: &mut run,
        account: &mut None,
        preparation: None,
        cancel: &cancel,
        checkpoint: &checkpoint,
        sensitive: &sensitive,
        observation: None,
        provider: Provider::Codex,
        directory,
        attempt_id: String::new(),
        reservation: None,
        retained: false,
        construction: None,
        turn: String::new(),
        output_probe: None,
    };
    execution.mark_running().await.unwrap();
    assert!(execution.run["diskWait"].is_object());
    let workspace = execution
        .prepare_workspace(false, &mut Operation::new("agent_prepare", &id, "access"))
        .await
        .unwrap();
    assert!(!workspace.isolated());
    let running = service.store.run(&id).await.unwrap();
    assert!(running["diskWait"].is_null());
    assert!(running["accountWaitReason"].is_null());
}

#[tokio::test]
async fn a_seed_prepared_before_placement_can_reopen_on_the_selected_native_backend() {
    use crate::agent_fixture::StoreAgentFixture;

    let root = tempfile::tempdir().unwrap();
    let (service, mut run) = preparation_fixture(root.path()).await;
    let codex_home = service.config.home.join(".codex");
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::write(codex_home.join("cairn-managed-auth"), b"1").unwrap();
    let id = text(&run, "chatId").to_owned();
    let mut agent = service
        .agent_snapshot(crate::config::MAIN_AGENT_ID)
        .await
        .unwrap();
    agent["access"]["backend"] = "auto".into();
    service.store.put_agent_fixture(agent).await.unwrap();
    let mut snapshot = run["snapshot"].clone();
    snapshot["agent"]["access"]["backend"] = "auto".into();
    service
        .store
        .change_run(
            &id,
            crate::runs::RunChanges::snapshot(serde_json::from_value(snapshot.clone()).unwrap()),
        )
        .await
        .unwrap();
    run = service.store.run(&id).await.unwrap();
    let directory = service.config.data_dir.join("runs").join(&id);
    let checkpoint = Checkpoint::new(
        service.store.clone(),
        id.clone(),
        RunCheckpoint::fresh(None),
    );
    let cancel = CancellationToken::new();
    let sensitive = History::default();
    let mut execution = Execution {
        s: &service,
        id: id.clone(),
        admission_revision: run["environmentAdmissionRevision"].clone(),
        run: &mut run,
        account: &mut None,
        preparation: None,
        cancel: &cancel,
        checkpoint: &checkpoint,
        sensitive: &sensitive,
        observation: None,
        provider: Provider::Codex,
        directory,
        attempt_id: String::new(),
        reservation: None,
        retained: false,
        construction: None,
        turn: String::new(),
        output_probe: None,
    };
    let staged = execution.stage_workspace(false, true).await.unwrap();
    let source = Path::new(staged.prepared["projectRoot"].as_str().unwrap());
    let seed = source.join("prepared-before-admission");
    std::fs::write(&seed, b"retained seed").unwrap();
    assert_eq!(
        checkpoint.snapshot().await.prepared().unwrap()[PREPARED_BEFORE_PLACEMENT],
        true
    );
    snapshot["agent"]["access"]["backend"] = "native".into();
    service
        .store
        .change_run(
            &id,
            crate::runs::RunChanges::snapshot(serde_json::from_value(snapshot).unwrap()),
        )
        .await
        .unwrap();
    *execution.run = service.store.run(&id).await.unwrap();
    let resumed = execution.stage_workspace(true, false).await.unwrap();
    assert_eq!(resumed.prepared["backend"], "native");
    assert_eq!(
        resumed.prepared["projectRoot"],
        staged.prepared["projectRoot"]
    );
    assert_eq!(std::fs::read(seed).unwrap(), b"retained seed");
}

#[tokio::test]
async fn an_unplaced_archive_seed_is_expanded_unless_a_remote_native_node_takes_it() {
    use crate::{agent_fixture::StoreAgentFixture, run_fixture::DbRunFixture};

    let root = tempfile::tempdir().unwrap();
    let origin = root.path().join("origin");
    std::fs::create_dir(&origin).unwrap();
    std::fs::write(origin.join("file"), "seed").unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["add", "."],
        &["commit", "-qm", "seed"],
        &["remote", "add", "origin", origin.to_str().unwrap()],
    ] {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(&origin)
            .args(["-c", "user.name=Fixture"])
            .args(["-c", "user.email=fixture@example.invalid"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }
    let project = json!({
        "id": crate::config::id(), "name": "Pinned", "path": origin,
        "sourceMode": "remote", "baseBranch": "main", "description": "",
        "origin": "", "source": null, "revision": "1", "createdAt": 1,
    });

    let (service, fixture) = preparation_fixture(root.path()).await;
    let codex_home = service.config.home.join(".codex");
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::write(codex_home.join("cairn-managed-auth"), b"1").unwrap();
    let mut snapshot = fixture["snapshot"].clone();
    snapshot["projects"] = json!([project]);
    snapshot["task"]["projectId"] = project["id"].clone();
    snapshot["agent"]["access"]["backend"] = "auto".into();
    service
        .store
        .put_agent_fixture(snapshot["agent"].clone())
        .await
        .unwrap();

    let remote = crate::config::id();
    for (backend, node, pinned, expanded) in [
        // The first run finds no archive; its published one serves the others.
        ("native", remote.as_str(), false, true),
        ("firecracker", remote.as_str(), true, true),
        ("native", nodes::LOCAL_NODE_ID, true, true),
        ("native", remote.as_str(), true, false),
    ] {
        let id = crate::config::id();
        let record = json!({ "chatId": id, "status": "running", "snapshot": snapshot });
        let mut run = service
            .store
            .transaction(move |db| db.add_run_fixture(&record))
            .await
            .unwrap();
        let checkpoint = Checkpoint::new(
            service.store.clone(),
            id.clone(),
            RunCheckpoint::fresh(None),
        );
        let cancel = CancellationToken::new();
        let sensitive = History::default();
        let mut execution = Execution {
            s: &service,
            id: id.clone(),
            admission_revision: run["environmentAdmissionRevision"].clone(),
            run: &mut run,
            account: &mut None,
            preparation: None,
            cancel: &cancel,
            checkpoint: &checkpoint,
            sensitive: &sensitive,
            observation: None,
            provider: Provider::Codex,
            directory: service.config.data_dir.join("runs").join(&id),
            attempt_id: String::new(),
            reservation: None,
            retained: false,
            construction: None,
            turn: String::new(),
            output_probe: None,
        };
        let staged = execution.stage_workspace(false, true).await.unwrap();
        let tree = PathBuf::from(text(&staged.prepared, "cwd"));
        assert_eq!(tree.exists(), !pinned);

        // Placement selects the backend, and a restart resumes from here.
        let mut placed = snapshot.clone();
        placed["agent"]["access"]["backend"] = backend.into();
        let placed = serde_json::from_value(placed).unwrap();
        service
            .store
            .change_run(&id, crate::runs::RunChanges::snapshot(placed))
            .await
            .unwrap();
        *execution.run = service.store.run(&id).await.unwrap();
        let staged = execution.stage_workspace(true, false).await.unwrap();
        assert_eq!(staged.prepared["backend"], backend);
        assert_eq!(tree.exists(), !pinned);

        let workspace = Workspace {
            prepared: staged.prepared,
            state_home: staged.state_home,
            env: Environment::new(),
            mcp: Value::Null,
            authorization: staged.authorization,
        };
        // No admitted attempt exists, so a native plan is refused afterwards.
        let _ = execution
            .write_runner_plan(
                &workspace,
                &crate::config::id(),
                &json!({ "nodeId": node }),
                None,
                json!({}),
                &Launch {
                    delivery: None,
                    native: None,
                    binary: String::new(),
                    args: vec![],
                    prompt: String::new(),
                    wait_input: None,
                },
            )
            .await;
        assert_eq!(tree.join("file").exists(), expanded, "{backend} on {node}");

        // The relay itself must start without the project directory. Stopping
        // is only reported once its process exists.
        cancel.cancel();
        let launch = Launch {
            delivery: None,
            native: Some(NativeTurn::register(&service, &crate::config::id()).await),
            binary: "true".into(),
            args: vec![],
            prompt: String::new(),
            wait_input: None,
        };
        let error = execution
            .supervise(
                &workspace,
                launch,
                &mut 0,
                &mut LaunchPhase::Preparing,
                RelayOptions::default(),
            )
            .await
            .err()
            .unwrap();
        assert_eq!(error.message, "Execution stopped before launch.");
        assert_eq!(tree.exists(), expanded);
    }
    service.shutdown.cancel();
}

#[test]
fn first_negotiated_turn_cannot_fall_back_to_automatic_account_replacement() {
    let saved = RunCheckpoint::fresh(None);
    let mut env = Environment::new();
    assert!(!has_live_environment(&saved, false, &env));
    env.insert("CAIRN_PROVIDER_TURN".into(), "first".into());
    assert!(has_live_environment(&saved, false, &env));
}

#[test]
fn explicit_session_restart_and_provider_switch_require_environment_fencing() {
    let mut run = json!({"snapshot":{"agent":{"provider":"codex"}},"sessionId":"session"});
    assert!(can_reuse_environment(Provider::Codex, &run).unwrap());
    run["sessionId"] = Value::Null;
    assert!(!can_reuse_environment(Provider::Codex, &run).unwrap());
    run["sessionId"] = "session".into();
    assert!(!can_reuse_environment(Provider::Claude, &run).unwrap());
}

#[tokio::test]
async fn cancellation_before_the_controller_future_is_polled_keeps_the_request_unsent() {
    use crate::background_jobs::protocol::Request;
    let root = tempfile::tempdir().unwrap();
    let (service, run) = preparation_fixture(root.path()).await;
    let attempt = crate::config::id();
    let mut saved = RunCheckpoint::fresh(None);
    saved.runner_id = Some(Some(attempt.clone()));
    let checkpoint = Checkpoint::new(service.store.clone(), text(&run, "chatId").into(), saved);
    checkpoint.persist().await.unwrap();

    let request = Request::ResumeTurn {
        request_id: "resume".into(),
        turn_id: "resume".into(),
        plan: json!({}),
    };
    let cancel = CancellationToken::new();
    let mut attempted = false;
    let error = super::super::held::request_tracking_dispatch(
        &service,
        &run,
        &attempt,
        &request,
        super::super::held::RequestControl {
            attempted: Some(&mut attempted),
            maintenance: None,
            cancel: Some(&cancel),
            deadline: None,
        },
        async || {
            cancel.cancel();
            Ok(())
        },
    )
    .await
    .unwrap_err();

    assert_eq!(error.status, 409);
    assert!(!attempted);
}

#[tokio::test]
async fn retirement_preserves_a_wait_whose_retained_launch_was_never_sent() {
    assert_retirement_keeps_unstarted_wait(RetiringWaitLaunch::RetainedUnsent).await;
}

#[tokio::test]
async fn retirement_observes_native_startup_refusal_before_resetting_the_checkpoint() {
    assert_retirement_keeps_unstarted_wait(RetiringWaitLaunch::RefusedWhileOwned).await;
}

#[tokio::test]
async fn retirement_after_restart_observes_a_refusal_before_detaching_an_unowned_wait() {
    assert_retirement_keeps_unstarted_wait(RetiringWaitLaunch::RefusedBeforeRestart).await;
}

enum RetiringWaitLaunch {
    RetainedUnsent,
    RefusedWhileOwned,
    RefusedBeforeRestart,
}

async fn assert_retirement_keeps_unstarted_wait(case: RetiringWaitLaunch) {
    use super::super::{checkpoint::NativeResume, held::Observation};
    use crate::{
        attempt_fixture::DbAttemptFixture,
        environment_expiration::{Expiration, request_in},
    };
    use axum::{Json, Router, extract::Path as RoutePath, routing::delete};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let controller_refused_startup = !matches!(case, RetiringWaitLaunch::RetainedUnsent);
    let restarted = matches!(case, RetiringWaitLaunch::RefusedBeforeRestart);
    let root = tempfile::tempdir().unwrap();
    let (service, run) = preparation_fixture(root.path()).await;
    let fence_requests = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route("/runs/{attempt}", delete({
        let fence_requests = fence_requests.clone();
        move |RoutePath(attempt): RoutePath<String>| {
            let fence_requests = fence_requests.clone();
            async move {
                fence_requests.fetch_add(1, Ordering::SeqCst);
                Json(json!({
                    "StatusCode": crate::runner::CONTROLLER_INTERRUPTED,
                    "NativeStartupRefusal": {
                        "attemptId": attempt, "reason": crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY,
                    },
                }))
            }
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut service = (*service).clone();
    service.config.runner_url = format!("http://{address}");
    let run_id = text(&run, "chatId").to_owned();
    let fixture_run = run_id.clone();
    service.store.transaction(move |db| {
        let run = &fixture_run;
        let time = now();
        let (attempt, job, queued, wire_turn) = (
            crate::config::id(), crate::config::id(), crate::config::id(), crate::config::id(),
        );
        db.update_run_boundary(run, &json!({
            "chatExecution": { "messageId": "previous", "text": "Finish the job" },
        }))?;
        let mut wakeup = json!({
            "id": "wake", "messageId": "previous", "reason": "Wait", "seconds": 1,
            "createdAt": time - 2_000, "wakeAt": time - 1_000,
            "condition": { "type": "job_finished", "jobId": job },
        });
        let mut scheduled = db.conversation(run)?.unwrap();
        scheduled.wakeup = Some(serde_json::from_value(wakeup.clone())?);
        db.save_conversation(&scheduled)?;
        let outcome = json!({
            "state": "finished", "receiptObservedAt": time - 1_500, "receipt": {
                "exitCode": 0, "elapsedMs": 1_200, "stopped": false, "timedOut": false,
                "logTail": "job completed", "logTruncated": false,
            },
        });
        db.0.execute(
            "INSERT INTO background_jobs VALUES('fixture',?,?,?,'hash',?)",
            rusqlite::params![run, attempt, job, outcome.to_string()],
        )?;
        let mut chat = db.conversation(run)?.unwrap();
        let previous = db.run(run)?.unwrap();
        crate::chats::continuation::request_takeover(db, &chat, &previous, time)?;
        wakeup["observation"] = serde_json::to_value(
            crate::waits::observation(db, run, &previous, time)?.unwrap(),
        )?;
        db.event(run, &EventKind::ChatWakeup, "", Some(&wakeup))?;
        chat.wakeup = None;
        db.save_conversation(&chat)?;
        db.update_run_boundary(run, &json!({
            "waitInputId": "wake", "chatExecution": { "messageId": "wake", "text": "Resume the wait" },
        }))?;
        db.put_message(&json!({
            "id": queued, "chatId": run, "status": "queued", "mode": "queue",
            "text": "Follow up afterwards", "createdAt": time,
        }))?;
        let current = db.run(run)?.unwrap();
        let held = super::super::checkpoint::HeldEnvironment {
            attempt: attempt.clone(), generation: "held".into(), expires_at: time + 60_000,
        };
        let owner = Observation::for_held(&current, &held);
        let mut saved = RunCheckpoint::fresh(None);
        saved.runner_id = Some(Some(attempt.clone()));
        saved.record_launch(Some("previous".into()));
        saved.record_launch(Some("wake".into()));
        if controller_refused_startup {
            saved.prepared = Some(Some(json!({ "backend": "native", "isolated": true })));
            db.put_attempt_fixture(&json!({ "id": attempt, "runId": run }))?;
        } else {
            saved.held_environment = Some(held);
            saved.native_resume = Some(NativeResume::Dispatched { deadline: Some(time + 30_000) });
            saved.native_recovery_turn = Some(wire_turn.clone());
        }
        saved.store_in(db, run)?;

        if restarted {
            db.change_run(run, crate::runs::RunChanges { status: Some(RunStatus::Queued), recovery_pending: Some(true), ..Default::default() })?;
            return Ok(());
        }
        assert!(request_in(
            db, run, &Expiration::new(cairn_contracts::EnvironmentExpirationCause::NodeRevocation),
            true,
        )?);
        let retirement = db.run(run)?.unwrap();
        let revision = &current["environmentAdmissionRevision"];
        assert_ne!(retirement["environmentAdmissionRevision"], *revision);
        assert!(db.conversation(run)?.unwrap().wakeup.is_none());
        if !controller_refused_startup {
            let mut same_attempt = RunCheckpoint::load_in(db, run)?.unwrap();
            assert!(owner.rollback_unsent_wait_launch(
                db, &mut same_attempt, Some("different-turn"), None,
            ).is_err());
            owner.rollback_unsent_wait_launch(
                db, &mut same_attempt, Some(&wire_turn), None,
            )?;
            same_attempt.store_in(db, run)?;
        }
        db.change_run(run, crate::runs::RunChanges::finished(RunStatus::Cancelled, time))?;
        Ok(())
    }).await.unwrap();
    if restarted {
        service
            .expire_environment(
                &run_id,
                Expiration::new(cairn_contracts::EnvironmentExpirationCause::NodeRevocation),
                |_| Ok(()),
            )
            .await
            .unwrap();
    }
    service.detach_stopped_environments().await.unwrap();
    assert_eq!(
        fence_requests.load(Ordering::SeqCst),
        usize::from(controller_refused_startup)
    );
    let retired = service.chat_detail(&run_id).await.unwrap();
    assert_eq!(retired["waitResume"]["state"], "environment_lost");
    assert_eq!(
        retired["wakeup"]["observation"]["jobResult"]["receipt"]["exitCode"],
        0
    );
    assert_eq!(retired["messages"][0]["status"], "queued");
    server.abort();
}

#[derive(Debug)]
enum RetainedResume {
    StopBeforeDispatch,
    StopAfterDispatch,
    StopDuringNativeRequest,
    MaintenanceBeforeNativeRequest,
    ShutdownDuringNativeRequest,
    MaintenanceDuringNativeRequest,
    StopDuringNativeAntigravityRequest,
    ResumeAfterThaw,
    ResumeAfterQuotaGrowth,
    SaveDuringQuotaWait,
    TimelyStartWithLateAcknowledgement,
    AcknowledgementLostAfterQuotaGrowth,
    AttachmentRefused,
    FirstAcknowledgementLost,
    WakeupAcknowledgementLost,
    ShutdownDuringQuotaWait,
    ShutdownDuringFreeze,
    ShutdownDuringDispatchCommit,
    ShutdownDuringWaitDispatchCommit,
    WaitDispatchCommitAfterDeadline,
    RevokeDuringPause,
    AuthorityUnavailableDuringQuotaWait,
    HoldReplacedDuringQuotaWait,
    ReadinessLostThenRecovered,
    ReadinessLostUntilExpiry,
    ReadinessRefused,
    ReadinessLostDuringQuotaWait,
    ReadinessPendingAtExpiry,
    ReadinessLostBeyondGrace,
    ShutdownDuringReadinessOutage,
    MaintenanceDuringReadinessOutage,
}

#[tokio::test]
async fn retained_resume_fences_cancellation_and_rechecks_authorization_after_storage_refusal() {
    check_retained_resume([
        RetainedResume::StopBeforeDispatch,
        RetainedResume::StopAfterDispatch,
        RetainedResume::StopDuringNativeRequest,
        RetainedResume::MaintenanceBeforeNativeRequest,
        RetainedResume::ShutdownDuringNativeRequest,
        RetainedResume::MaintenanceDuringNativeRequest,
        RetainedResume::StopDuringNativeAntigravityRequest,
        RetainedResume::ResumeAfterThaw,
        RetainedResume::ResumeAfterQuotaGrowth,
        RetainedResume::SaveDuringQuotaWait,
        RetainedResume::TimelyStartWithLateAcknowledgement,
        RetainedResume::AcknowledgementLostAfterQuotaGrowth,
        RetainedResume::AttachmentRefused,
        RetainedResume::FirstAcknowledgementLost,
        RetainedResume::WakeupAcknowledgementLost,
        RetainedResume::ShutdownDuringQuotaWait,
        RetainedResume::ShutdownDuringFreeze,
        RetainedResume::ShutdownDuringDispatchCommit,
        RetainedResume::ShutdownDuringWaitDispatchCommit,
        RetainedResume::WaitDispatchCommitAfterDeadline,
        RetainedResume::RevokeDuringPause,
        RetainedResume::AuthorityUnavailableDuringQuotaWait,
        RetainedResume::HoldReplacedDuringQuotaWait,
    ])
    .await;
}

#[tokio::test]
async fn retained_storage_wait_survives_a_lost_readiness_query_without_a_second_dispatch() {
    check_retained_resume([
        RetainedResume::ReadinessLostThenRecovered,
        RetainedResume::ReadinessRefused,
        RetainedResume::ReadinessLostDuringQuotaWait,
        RetainedResume::MaintenanceDuringReadinessOutage,
        RetainedResume::ShutdownDuringReadinessOutage,
    ])
    .await;
}

#[tokio::test]
async fn retained_storage_wait_ends_with_its_environment_while_readiness_is_unknown() {
    check_retained_resume([
        RetainedResume::ReadinessLostUntilExpiry,
        RetainedResume::ReadinessPendingAtExpiry,
    ])
    .await;
}

#[tokio::test]
async fn retained_storage_wait_gives_up_on_an_unreachable_node_before_its_environment_expires() {
    check_retained_resume([RetainedResume::ReadinessLostBeyondGrace]).await;
}

/// The manager is still running, so only the fence separates a lost wakeup from the
/// check of its saved Codex thread.
async fn assert_wakeup_reconciles(service: &Service, checkpoint: &Checkpoint) {
    let saved = checkpoint.snapshot().await;
    assert!(saved.settled().is_none());
    assert!(saved.held_environment.is_none());
    assert_eq!(saved.controller_recoveries(), 1);

    let id = checkpoint.id.clone();
    service
        .store
        .transaction(move |db| {
            let waiting = db.run_state(&id)?.unwrap();
            assert_eq!(waiting.status, RunStatus::Queued);
            assert!(waiting.recovery_pending);

            let saved = RunCheckpoint::load_in(db, &id)?.unwrap();
            assert!(super::super::schedule::finish_recovery(
                db,
                &id,
                Some(&saved)
            )?);
            let next = RunCheckpoint::load_in(db, &id)?.unwrap();
            assert!(next.preparing_native_history());
            assert_eq!(next.launched_turn.as_deref(), Some("message"));
            Ok(())
        })
        .await
        .unwrap();
}

async fn check_retained_resume(scenarios: impl IntoIterator<Item = RetainedResume>) {
    use RetainedResume as Scenario;

    use super::super::checkpoint::NativeResume;
    use crate::background_jobs::protocol::{
        Event, RESUME_ATTACHMENTS_UNAVAILABLE, RESUME_PAUSED_BY_STORAGE, Request,
    };
    use axum::{
        Json, Router,
        http::StatusCode,
        response::{IntoResponse, Response},
        routing::{get, post},
    };
    use std::os::unix::{ffi::OsStrExt, fs::OpenOptionsExt};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    for scenario in scenarios {
        let hold_preparation = matches!(scenario, Scenario::StopBeforeDispatch);
        let stop_during_native_antigravity =
            matches!(scenario, Scenario::StopDuringNativeAntigravityRequest);
        let before_dispatch = matches!(scenario, Scenario::MaintenanceBeforeNativeRequest);
        let maintenance =
            before_dispatch || matches!(scenario, Scenario::MaintenanceDuringNativeRequest);
        let planned = maintenance || matches!(scenario, Scenario::ShutdownDuringNativeRequest);
        let stop_during_native = planned
            || matches!(scenario, Scenario::StopDuringNativeRequest)
            || stop_during_native_antigravity;
        let native = matches!(
            scenario,
            Scenario::StopDuringNativeRequest
                | Scenario::MaintenanceBeforeNativeRequest
                | Scenario::ShutdownDuringNativeRequest
                | Scenario::MaintenanceDuringNativeRequest
                | Scenario::StopDuringNativeAntigravityRequest
                | Scenario::ResumeAfterThaw
                | Scenario::ResumeAfterQuotaGrowth
                | Scenario::SaveDuringQuotaWait
                | Scenario::TimelyStartWithLateAcknowledgement
                | Scenario::AcknowledgementLostAfterQuotaGrowth
                | Scenario::AttachmentRefused
                | Scenario::FirstAcknowledgementLost
                | Scenario::WakeupAcknowledgementLost
                | Scenario::ShutdownDuringQuotaWait
                | Scenario::ShutdownDuringFreeze
                | Scenario::ShutdownDuringDispatchCommit
                | Scenario::WaitDispatchCommitAfterDeadline
                | Scenario::RevokeDuringPause
                | Scenario::AuthorityUnavailableDuringQuotaWait
                | Scenario::HoldReplacedDuringQuotaWait
                | Scenario::ReadinessLostThenRecovered
                | Scenario::ReadinessLostUntilExpiry
                | Scenario::ReadinessRefused
                | Scenario::ReadinessLostDuringQuotaWait
                | Scenario::ReadinessPendingAtExpiry
                | Scenario::ReadinessLostBeyondGrace
                | Scenario::ShutdownDuringReadinessOutage
                | Scenario::MaintenanceDuringReadinessOutage
        );
        let revoke_after_refusal = matches!(scenario, Scenario::RevokeDuringPause);
        let authority_unavailable =
            matches!(scenario, Scenario::AuthorityUnavailableDuringQuotaWait);
        let hold_replaced = matches!(scenario, Scenario::HoldReplacedDuringQuotaWait);
        let readiness_lost_in_quota_wait =
            matches!(scenario, Scenario::ReadinessLostDuringQuotaWait);
        let readiness_recovers = readiness_lost_in_quota_wait
            || matches!(scenario, Scenario::ReadinessLostThenRecovered);
        let readiness_pending = matches!(scenario, Scenario::ReadinessPendingAtExpiry);
        let lost_beyond_grace = matches!(scenario, Scenario::ReadinessLostBeyondGrace);
        let drain_during_outage = matches!(scenario, Scenario::MaintenanceDuringReadinessOutage);
        let shutdown_during_outage = matches!(scenario, Scenario::ShutdownDuringReadinessOutage);
        let interrupted_outage = drain_during_outage || shutdown_during_outage;
        let readiness_lost = matches!(scenario, Scenario::ReadinessLostUntilExpiry);
        let readiness_refused = matches!(scenario, Scenario::ReadinessRefused);
        let attachment_refused = matches!(scenario, Scenario::AttachmentRefused);
        let wakeup_ack_lost = matches!(scenario, Scenario::WakeupAcknowledgementLost);
        let first_ack_lost =
            wakeup_ack_lost || matches!(scenario, Scenario::FirstAcknowledgementLost);
        let ack_lost =
            first_ack_lost || matches!(scenario, Scenario::AcknowledgementLostAfterQuotaGrowth);
        let quota_shutdown = matches!(scenario, Scenario::ShutdownDuringQuotaWait);
        let shutdown_while_waiting =
            quota_shutdown || matches!(scenario, Scenario::ShutdownDuringFreeze);
        let shutdown_during_wait_commit =
            matches!(scenario, Scenario::ShutdownDuringWaitDispatchCommit);
        let wait_commit_after_deadline =
            matches!(scenario, Scenario::WaitDispatchCommitAfterDeadline);
        let dispatches_wait =
            shutdown_during_wait_commit || wait_commit_after_deadline || wakeup_ack_lost;
        let shutdown_during_commit = shutdown_during_wait_commit
            || matches!(scenario, Scenario::ShutdownDuringDispatchCommit);
        let late_ack = matches!(
            scenario,
            Scenario::TimelyStartWithLateAcknowledgement | Scenario::SaveDuringQuotaWait
        );
        let acknowledgement_delay = late_ack.then_some(Duration::from_millis(2_550));
        let save_during_quota = matches!(scenario, Scenario::SaveDuringQuotaWait);
        let quota_refusal = matches!(
            scenario,
            Scenario::ResumeAfterQuotaGrowth | Scenario::AcknowledgementLostAfterQuotaGrowth
        ) || save_during_quota
            || quota_shutdown
            || authority_unavailable
            || hold_replaced
            || readiness_lost_in_quota_wait
            || late_ack;
        let root = tempfile::tempdir().unwrap();
        let (original, mut run) = preparation_fixture(root.path()).await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requested = CancellationToken::new();
        let revoked = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(AtomicUsize::new(0));
        // The controller can be on a machine whose boot clock differs from this one.
        let node_boot_ms = 25_000u64;
        let quota_cutoff = node_boot_ms + if late_ack { 2_500 } else { 25_000 };
        let node_boot_id = "8dd78a26-714b-4249-a29a-ce8a88995b93";
        let probes = Arc::new(AtomicUsize::new(0));
        let samples = Arc::new(AtomicUsize::new(0));
        let clock_reads = samples.clone();
        let app = Router::new()
            .route(
                "/runs/{attempt}/resume-clock",
                get({
                    let requested = requested.clone();
                    move || {
                        let requested = requested.clone();
                        let clock_reads = clock_reads.clone();
                        async move {
                            if before_dispatch {
                                requested.cancel();
                                std::future::pending::<()>().await;
                            }
                            // The initial response can spend longer in transit than a
                            // later sample. Resampling would extend the node cutoff.
                            let reads = clock_reads.fetch_add(1, Ordering::SeqCst);
                            let boot_ms = if reads == 0 {
                                node_boot_ms
                            } else {
                                node_boot_ms + 2_000
                            };
                            Json(json!({ "bootMs": boot_ms, "bootId": node_boot_id }))
                        }
                    }
                }),
            )
            .route(
                "/runs/{attempt}/resume-readiness",
                post({
                    let probes = probes.clone();
                    let requested = requested.clone();
                    move |Json(request): Json<Request>| async move {
                        let Request::ResumeTurn { request_id, .. } = request else {
                            panic!("expected a continuation readiness query");
                        };
                        let first = probes.fetch_add(1, Ordering::SeqCst) == 0;
                        if interrupted_outage {
                            requested.cancel();
                        }
                        if readiness_pending
                            || (readiness_lost && !first)
                            || (lost_beyond_grace && first)
                        {
                            // The relay can also lose its answer without a trace.
                            return std::future::pending::<Response>().await;
                        }
                        if readiness_refused {
                            return StatusCode::CONFLICT.into_response();
                        }
                        if readiness_lost
                            || interrupted_outage
                            || lost_beyond_grace
                            || (readiness_recovers && first)
                        {
                            // What the manager answers when the node relay
                            // could not reach its controller in time.
                            return (
                                StatusCode::SERVICE_UNAVAILABLE,
                                [(
                                    crate::nodes::transport::NODE_TRANSPORT_UNAVAILABLE_HEADER,
                                    "1",
                                )],
                            )
                                .into_response();
                        }
                        Json(Event::Accepted { request_id }).into_response()
                    }
                }),
            )
            .route(
                "/runs/{attempt}/environment",
                post({
                    let requested = requested.clone();
                    let revoked = revoked.clone();
                    let requests = requests.clone();
                    let store = original.store.clone();
                    let saving = original.clone();
                    let run_id = text(&run, "chatId").to_owned();
                    move |Json(request): Json<Request>| async move {
                        if native {
                            let Request::ResumeTurn {
                                request_id, plan, ..
                            } = request
                            else {
                                panic!("expected a retained turn");
                            };
                            assert_eq!(plan["backend"], "native");
                            assert_eq!(plan["resumeBootId"], node_boot_id);
                            assert!(
                                plan["resumeBeforeBootMs"]
                                    .as_u64()
                                    .is_some_and(|until| until > node_boot_ms
                                        && until < node_boot_ms + 65_000)
                            );
                            assert_eq!(request_id, plan["turnId"].as_str().unwrap());
                            if stop_during_native {
                                requested.cancel();
                                return std::future::pending::<Response>().await;
                            }
                            if requests.fetch_add(1, Ordering::SeqCst) == 0 {
                                if attachment_refused {
                                    return (
                                        StatusCode::BAD_GATEWAY,
                                        Json(json!({ "code": RESUME_ATTACHMENTS_UNAVAILABLE })),
                                    )
                                        .into_response();
                                }
                                if first_ack_lost {
                                    return StatusCode::BAD_GATEWAY.into_response();
                                }
                                if save_during_quota {
                                    use crate::agent_fixture::AgentFixture;
                                    saving
                                        .agent_fixture(
                                            json!({}),
                                            Some(crate::config::MAIN_AGENT_ID),
                                        )
                                        .await
                                        .unwrap();
                                }
                                if hold_replaced {
                                    store
                                        .transaction(move |db| {
                                            let mut saved =
                                                RunCheckpoint::load_in(db, &run_id)?.unwrap();
                                            saved.held_environment.as_mut().unwrap().generation =
                                                "replacement".into();
                                            saved.store_in(db, &run_id)
                                        })
                                        .await
                                        .unwrap();
                                }
                                revoked.store(
                                    revoke_after_refusal || authority_unavailable,
                                    Ordering::SeqCst,
                                );
                                return if quota_refusal {
                                    Json(Event::ResumeQuotaPending {
                                        request_id,
                                        retry_before_boot_ms: quota_cutoff,
                                    })
                                    .into_response()
                                } else {
                                    (
                                        StatusCode::BAD_GATEWAY,
                                        Json(json!({ "code": RESUME_PAUSED_BY_STORAGE })),
                                    )
                                        .into_response()
                                };
                            }
                            assert!(
                                !revoked.load(Ordering::SeqCst),
                                "Must recheck before redispatch"
                            );
                            if quota_refusal {
                                assert!(
                                    plan["resumeBeforeBootMs"].as_u64().unwrap() <= quota_cutoff
                                );
                            }
                            if let Some(delay) = acknowledgement_delay {
                                tokio::time::sleep(delay).await;
                            }
                            if ack_lost {
                                return StatusCode::BAD_GATEWAY.into_response();
                            }
                            return Json(Event::Accepted { request_id }).into_response();
                        }
                        if shutdown_during_wait_commit {
                            requests.fetch_add(1, Ordering::SeqCst);
                            let Request::ResumeTurn { request_id, .. } = request else {
                                panic!("expected a retained wait continuation");
                            };
                            return Json(Event::Accepted { request_id }).into_response();
                        }
                        requested.cancel();
                        std::future::pending::<Response>().await
                    }
                }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut service = (*original).clone();
        service.config.runner_url = format!("http://{address}");
        let service = Arc::new(service);
        let secret_path = service.config.data_dir.join("runner-secret");
        if hold_preparation {
            if secret_path.exists() {
                tokio::fs::remove_file(&secret_path).await.unwrap();
            }
            let pipe = std::ffi::CString::new(secret_path.as_os_str().as_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        }
        let id = text(&run, "chatId").to_owned();
        run["chatExecution"] = json!({ "messageId": "message" });
        if native {
            run = service
                .store
                .update_run_boundary(&id, json!({ "chatExecution": run["chatExecution"] }))
                .await
                .unwrap();
        }
        let wait_input = if dispatches_wait {
            let run_id = id.clone();
            let (current, wait_input) =
                service
                    .store
                    .transaction(move |db| {
                        db.update_run_boundary(&run_id, &json!({
                    "chatExecution": { "messageId": "message", "text": "Resume the wait" },
                    "waitInputId": "message",
                }))?;
                        db.event(
                            &run_id,
                            &EventKind::ChatWakeup,
                            "",
                            Some(&json!({
                                "id": "message", "reason": "Wait", "createdAt": 1,
                                "wakeAt": 1001, "seconds": 1,
                            })),
                        )?;
                        let mut run = db.run(&run_id)?.unwrap();
                        let proof = crate::chats::continuation::append_wait_input(db, &mut run)?;
                        Ok((run, proof))
                    })
                    .await
                    .unwrap();
            run = current;
            assert!(wait_input.is_some());
            wait_input
        } else {
            None
        };
        if ack_lost || shutdown_while_waiting || authority_unavailable || before_dispatch {
            service
                .store
                .change_run(
                    &id,
                    crate::runs::RunChanges {
                        session_id: Some(Some("saved-provider-session".into())),
                        resume_available: Some(true),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            run = service.store.run(&id).await.unwrap();
        }
        let runner = crate::config::id();
        let turn = crate::config::id();
        let mut saved = RunCheckpoint::fresh(None);
        saved.native_resume_quota_required = quota_refusal.then_some(true);
        if ack_lost || shutdown_while_waiting || authority_unavailable || before_dispatch {
            saved.prepared = Some(Some(json!({ "backend": "native", "isolated": true })));
            // Control transport is unknown and supplies no completion evidence.
            saved.terminal_code = Some(None);
        }
        saved.runner_id = Some(Some(runner.clone()));
        saved.record_launch(Some("previous-message".into()));
        let hold_expires = now()
            + if wait_commit_after_deadline {
                2_000
            } else if readiness_lost || readiness_pending {
                // Much shorter than one query and one outage, unlike the 60 s below.
                5_000
            } else {
                60_000
            };
        if before_dispatch {
            saved.native_resume = Some(NativeResume::Preparing {
                deadline: hold_expires,
            });
        }
        saved.held_environment = Some(super::super::checkpoint::HeldEnvironment {
            attempt: runner.clone(),
            generation: "generation".into(),
            expires_at: hold_expires,
        });
        let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved);
        checkpoint.persist().await.unwrap();
        let plans = service.config.data_dir.join("runner-plans");
        tokio::fs::create_dir_all(&plans).await.unwrap();
        let backend = if native { "native" } else { "firecracker" };
        atomic_write(
            &plans.join(format!("{runner}.json")),
            &serde_json::to_vec(&json!({"backend": backend})).unwrap(),
        )
        .await
        .unwrap();
        let cancel = CancellationToken::new();
        let sensitive = History::default();
        let mut execution = Execution {
            s: &service,
            id,
            admission_revision: run["environmentAdmissionRevision"].clone(),
            run: &mut run,
            account: &mut None,
            preparation: None,
            cancel: &cancel,
            checkpoint: &checkpoint,
            sensitive: &sensitive,
            observation: None,
            provider: if (stop_during_native && !stop_during_native_antigravity) || dispatches_wait
            {
                Provider::Claude
            } else {
                Provider::Antigravity
            },
            directory: root.path().into(),
            attempt_id: crate::config::id(),
            reservation: None,
            retained: true,
            construction: None,
            turn: turn.clone(),
            output_probe: None,
        };
        let mut workspace = Workspace {
            prepared: json!({ "isolated": true }),
            state_home: root.path().into(),
            env: Environment::new(),
            mcp: json!({}),
            authorization: crate::plugins::run_credentials::Authorization::new(
                &service,
                Authority::default().with_guard({
                    let revoked = revoked.clone();
                    let shutdown = service.shutdown.clone();
                    let run = checkpoint.id.clone();
                    move |db| {
                        // Only the transactional authorization runs after the
                        // asynchronous preflight and its cancellation check.
                        if shutdown_during_commit && !db.0.is_autocommit() {
                            shutdown.cancel();
                        }
                        if wait_commit_after_deadline && !db.0.is_autocommit() {
                            let remaining = hold_expires.saturating_sub(now()).max(0) as u64;
                            std::thread::sleep(Duration::from_millis(remaining + 100));
                            db.update_run_boundary(
                                &run,
                                &json!({
                                    "environmentAdmissionRevision": "retired-selection",
                                }),
                            )?;
                        }
                        if revoked.load(Ordering::SeqCst) {
                            if authority_unavailable {
                                return Err(Error::unavailable(
                                    "Authority is temporarily unavailable.",
                                ));
                            }
                            return Err(Error::forbidden("Credential supplier was revoked."));
                        }
                        Ok(())
                    }
                }),
                &RunCredentials::default(),
            ),
        };
        if save_during_quota {
            workspace.authorization = crate::plugins::run_credentials::Authorization::new(
                &service,
                Authority::for_run(&service, execution.run).await.unwrap(),
                &RunCredentials::default(),
            );
        }
        let mut launch = Launch {
            delivery: None,
            native: None,
            binary: String::new(),
            args: Vec::new(),
            prompt: String::new(),
            wait_input,
        };
        let stop = async {
            if shutdown_while_waiting {
                loop {
                    if matches!(
                        checkpoint.snapshot().await.native_resume,
                        Some(NativeResume::WaitingForStorage { .. })
                    ) {
                        service.shutdown.cancel();
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                return None;
            }
            if (native && !stop_during_native && !interrupted_outage) || shutdown_during_wait_commit
            {
                return None;
            }
            let writer = if hold_preparation {
                // Pair with the manager's local credential read without returning
                // any bytes until its request future has been cancelled.
                let writer = loop {
                    match std::fs::OpenOptions::new()
                        .write(true)
                        .custom_flags(libc::O_NONBLOCK)
                        .open(&secret_path)
                    {
                        Ok(writer) => break writer,
                        Err(error) if error.raw_os_error() == Some(libc::ENXIO) => {
                            tokio::time::sleep(Duration::from_millis(5)).await;
                        }
                        Err(error) => panic!("could not observe local credential read: {error}"),
                    }
                };
                Some(writer)
            } else {
                requested.cancelled().await;
                None
            };
            if maintenance || drain_during_outage {
                let _pause = service.worker.pause_native_turn(&runner).await.unwrap();
            } else if planned || shutdown_during_outage {
                service.shutdown.cancel();
            } else {
                cancel.cancel();
            }
            writer
        };

        let queries_readiness = readiness_lost
            || readiness_recovers
            || readiness_pending
            || interrupted_outage
            || lost_beyond_grace;
        let test_budget = Duration::from_secs(if queries_readiness {
            40
        } else if wait_commit_after_deadline {
            6
        } else {
            3
        });
        // Keep the mock acknowledgement delay outside the budget for fixture work.
        let watchdog = test_budget + acknowledgement_delay.unwrap_or_default();
        let mut window = ResumeWindow::default();
        let started = now();
        let (result, writer) = tokio::time::timeout(watchdog, async {
            tokio::join!(
                execution.resume_environment(&mut workspace, json!({}), &mut launch, &mut window),
                stop
            )
        })
        .await
        .unwrap_or_else(|_| panic!("{scenario:?} exceeded the {watchdog:?} test watchdog"));
        let ended = now();

        drop(writer);
        let result = if save_during_quota {
            assert!(result.unwrap_err().stale_agent_revision);
            assert_eq!(requests.load(Ordering::SeqCst), 1);
            workspace.authorization = crate::plugins::run_credentials::Authorization::new(
                &service,
                Authority::for_run(&service, execution.run).await.unwrap(),
                &RunCredentials::default(),
            );
            execution.turn = crate::config::id();
            let response = execution
                .resume_environment(&mut workspace, json!({}), &mut launch, &mut window)
                .await;
            assert_eq!(samples.load(Ordering::SeqCst), 1);
            response
        } else {
            result
        };
        let saved = checkpoint.snapshot().await;
        if attachment_refused {
            assert_eq!(requests.load(Ordering::SeqCst), 1);
            let error = result.unwrap_err();
            assert!(error.message.contains("message was not sent"));
            // Background work can depend on this hold, so its owner decides.
            assert!(error.is_conflict());
            assert!(launch.args.is_empty());
            assert_eq!(saved.launched_turn.as_deref(), Some("previous-message"));
            assert_eq!(saved.native_resume, None);
        } else if before_dispatch {
            assert_eq!(requests.load(Ordering::SeqCst), 0);
            let error = result.unwrap_err();
            assert!(launch.args.is_empty());
            assert_eq!(saved.launched_turn.as_deref(), Some("previous-message"));
            assert_eq!(
                saved.native_resume,
                Some(NativeResume::Preparing {
                    deadline: hold_expires
                })
            );
            super::super::execution::record_failure_fixture(
                &service,
                &checkpoint,
                &cancel,
                &error,
                &[],
            )
            .await
            .unwrap();
            let saved = checkpoint.snapshot().await;
            assert!(saved.settled().is_none());
            assert_eq!(saved.controller_recoveries(), 0);
            assert_eq!(
                service
                    .store
                    .run_state(&checkpoint.id)
                    .await
                    .unwrap()
                    .status,
                RunStatus::Queued
            );
        } else if planned || stop_during_native_antigravity {
            result.unwrap();
            if planned {
                assert!(launch.native.is_some());
                assert_eq!(
                    saved.native_recovery_turn.as_deref(),
                    Some(execution.turn.as_str())
                );
            }
            assert_eq!(launch.args, ["runner-client", runner.as_str()]);
            assert!(saved.native_resume_uncertain());
        } else if stop_during_native {
            assert_eq!(
                result.unwrap_err().message,
                "Execution stopped during native continuation."
            );
            assert!(launch.args.is_empty());
            assert!(saved.native_resume_uncertain());
        } else if wait_commit_after_deadline {
            assert_eq!(requests.load(Ordering::SeqCst), 0);
            let durable = RunCheckpoint::load(&service.store, &checkpoint.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(durable.launched_turn.as_deref(), Some("previous-message"));
            assert!(durable.native_resume.is_none());
            assert!(result.unwrap_err().message.contains("deadline"));
        } else if shutdown_during_commit {
            assert_eq!(requests.load(Ordering::SeqCst), 0);
            assert_eq!(
                result.unwrap_err().message,
                "Execution stopped before launch."
            );
            assert!(launch.args.is_empty());
            assert!(saved.native_resume.is_none());
            assert_eq!(saved.launched_turn.as_deref(), Some("previous-message"));
        } else if ack_lost || shutdown_while_waiting {
            let error = result.unwrap_err();
            assert!(launch.args.is_empty());
            if shutdown_while_waiting {
                assert!(
                    matches!(saved.native_resume, Some(NativeResume::WaitingForStorage { deadline }) if deadline > now())
                );
                assert_eq!(requests.load(Ordering::SeqCst), 1);
                assert_eq!(saved.launched_turn.as_deref(), Some("previous-message"));
            } else {
                assert!(super::super::held::observation_transport_failed(&error));
                assert_eq!(
                    requests.load(Ordering::SeqCst),
                    if first_ack_lost { 1 } else { 2 }
                );
                assert!(matches!(
                    saved.native_resume,
                    Some(NativeResume::Dispatched { .. })
                ));
                super::super::execution::record_failure_fixture(
                    &service,
                    &checkpoint,
                    &cancel,
                    &error,
                    &[],
                )
                .await
                .unwrap();
                if wakeup_ack_lost {
                    assert_wakeup_reconciles(&service, &checkpoint).await;
                    server.abort();
                    continue;
                }
                let settled = checkpoint.snapshot().await;
                assert_eq!(settled.controller_recoveries(), 0);
                assert_eq!(settled.settled().unwrap().status, RunStatus::Failed);
            }

            let id = checkpoint.id.clone();
            service
                .store
                .transaction(move |db| {
                    // A lost reply while the hold still owns the attempt
                    // cannot authorize a replacement. Restart recovery first
                    // retires the hold and fences the original controller.
                    saved.store_in(db, &id)?;
                    assert!(!super::super::schedule::finish_recovery(
                        db,
                        &id,
                        Some(&saved)
                    )?);
                    assert_eq!(db.run_state(&id)?.unwrap().status, RunStatus::Failed);
                    let resumed =
                        super::super::control::requeue(db, &id, Some("message"), None, None, None);
                    if shutdown_while_waiting {
                        assert_eq!(resumed?["status"], "queued");
                        assert!(
                            RunCheckpoint::load_in(db, &id)?
                                .unwrap()
                                .native_resume
                                .is_none()
                        );
                    } else {
                        assert!(resumed.unwrap_err().message.contains("send a new message"));
                    }
                    Ok(())
                })
                .await
                .unwrap();
        } else if readiness_lost
            || lost_beyond_grace
            || readiness_refused
            || readiness_pending
            || interrupted_outage
        {
            let error = result.unwrap_err();
            assert_eq!(requests.load(Ordering::SeqCst), 1, "No second dispatch");
            assert!(launch.args.is_empty());
            assert_eq!(saved.launched_turn.as_deref(), Some("previous-message"));
            assert!(matches!(
                saved.native_resume,
                Some(NativeResume::WaitingForStorage { .. })
            ));
            assert!(!saved.native_replay_refused());
            if readiness_refused {
                assert_eq!(probes.load(Ordering::SeqCst), 1);
                assert_eq!(error.message, "Execution environment rejected the request.");
            } else if shutdown_during_outage {
                assert!(error.message.starts_with("Execution stopped"), "{error:?}");
                assert!(ended < started + 10_000, "did not wait for the outage");
            } else if readiness_pending {
                // The wait ended first, so the node is not to blame.
                assert!(ended < hold_expires + 4_000, "cut the pending query");
                assert_eq!(probes.load(Ordering::SeqCst), 1);
                assert_eq!(
                    error.message,
                    "The native workspace stayed paused until this environment expired."
                );
            } else {
                if lost_beyond_grace {
                    assert!(
                        probes.load(Ordering::SeqCst) >= 2,
                        "asked again after a silent query"
                    );
                    assert!(ended < hold_expires - 10_000, "ended by its own limit");
                } else if readiness_lost {
                    assert!(ended < hold_expires + 4_000, "cut the pending query");
                } else {
                    assert!(ended < started + 10_000, "did not wait for the outage");
                }
                assert!(error.message.contains("could not confirm with the node"));
                assert!(error.message.contains("message was not sent"));
            }
        } else if hold_replaced {
            assert_eq!(
                result.unwrap_err().message,
                "The observed environment ended or changed."
            );
            assert_eq!(requests.load(Ordering::SeqCst), 1);
            let durable = RunCheckpoint::load(&service.store, &checkpoint.id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(durable.held_environment.unwrap().generation, "replacement");
        } else if authority_unavailable {
            let error = result.unwrap_err();
            assert_eq!(error.status, 503);
            assert_eq!(requests.load(Ordering::SeqCst), 1);
            assert!(matches!(
                saved.native_resume,
                Some(NativeResume::WaitingForStorage { .. })
            ));
            super::super::execution::record_failure_fixture(
                &service,
                &checkpoint,
                &cancel,
                &error,
                &[],
            )
            .await
            .unwrap();
            let settled = checkpoint.snapshot().await;
            assert_eq!(settled.controller_recoveries(), 0);
            assert_eq!(settled.settled().unwrap().status, RunStatus::Failed);
        } else if revoke_after_refusal {
            let error = result.unwrap_err();
            assert_eq!(error.status, 403);
            assert_eq!(error.message, "Credential supplier was revoked.");
            assert!(revoked.load(Ordering::SeqCst));
            assert_eq!(requests.load(Ordering::SeqCst), 1);
            assert!(launch.args.is_empty());
            assert_eq!(saved.launched_turn.as_deref(), Some("previous-message"));
        } else if hold_preparation {
            assert!(
                result
                    .unwrap_err()
                    .message
                    .contains("stopped before launch")
            );
            assert!(!requested.is_cancelled());
            assert!(launch.args.is_empty());
            assert_eq!(saved.launched_turn.as_deref(), Some("previous-message"));
        } else {
            result.unwrap();
            if native {
                assert_eq!(requests.load(Ordering::SeqCst), 2);
            }
            if readiness_recovers {
                assert_eq!(
                    probes.load(Ordering::SeqCst),
                    2,
                    "asked again before sending"
                );
            }
            assert_eq!(launch.args, ["runner-client", runner.as_str()]);
            assert_eq!(
                workspace.env.get("CAIRN_PROVIDER_TURN"),
                Some(&execution.turn)
            );
            if native {
                assert_ne!(execution.turn, turn);
                // Admission already launched the remote turn. A maintenance
                // request must survive the gap before the observation relay.
                let mut native = launch.native.take().unwrap();
                let pause = service.worker.pause_native_turn(&runner).await.unwrap();
                assert!(native.maintenance.has_changed().unwrap());
                native.maintenance.changed().await.unwrap();
                drop(native);
                pause.closed().await;
            } else {
                assert!(launch.native.is_none());
                assert_eq!(execution.turn, turn);
            }
            assert_eq!(saved.launched_turn.as_deref(), Some("message"));
            assert_eq!(
                saved.launched_turn_before.as_deref(),
                Some("previous-message")
            );
        }
        server.abort();
    }
}

#[tokio::test]
async fn queued_turn_wins_over_an_idle_environment_close() {
    let root = tempfile::tempdir().unwrap();
    let (service, mut run) = preparation_fixture(root.path()).await;
    let id = text(&run, "chatId").to_owned();
    let mut saved = RunCheckpoint::fresh(None);
    saved.runner_id = Some(Some("attempt".into()));
    saved.completed = Some(true);
    saved.held_environment = Some(super::super::checkpoint::HeldEnvironment {
        attempt: "attempt".into(),
        generation: "generation".into(),
        expires_at: now() + 60_000,
    });
    let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved.clone());
    checkpoint.persist().await.unwrap();
    service
        .store
        .transaction(move |db| {
            saved.completed = Some(false);
            saved.turn_pending = Some(true);
            saved.store_in(db, &id)?;
            db.change_run(&id, crate::runs::RunChanges::status(RunStatus::Queued))?;
            Ok(())
        })
        .await
        .unwrap();
    let mut account = None;
    let cancel = CancellationToken::new();
    let sensitive = History::default();
    let execution = Execution {
        s: &service,
        id: text(&run, "chatId").into(),
        admission_revision: run["environmentAdmissionRevision"].clone(),
        run: &mut run,
        account: &mut account,
        preparation: None,
        cancel: &cancel,
        checkpoint: &checkpoint,
        sensitive: &sensitive,
        observation: None,
        provider: Provider::Codex,
        directory: root.path().join("run"),
        attempt_id: String::new(),
        reservation: None,
        retained: false,
        construction: None,
        turn: String::new(),
        output_probe: None,
    };
    assert!(execution.close_idle_environment().await.unwrap().is_none());
    let saved = checkpoint.snapshot().await;
    assert!(!saved.completed());
    assert_eq!(saved.turn_pending, Some(true));
    assert!(saved.held_environment.is_some());
}

#[tokio::test]
async fn failed_native_turn_waits_for_an_existing_recovery_and_keeps_its_notice_for_the_next_turn()
{
    verify_native_foreground_diagnosis(false).await;
}

#[tokio::test]
async fn recovery_fence_keeps_a_settled_foreground_disk_diagnosis() {
    verify_native_foreground_diagnosis(true).await;
}

async fn verify_native_foreground_diagnosis(fencing: bool) {
    use crate::background_jobs::{
        DiskRecovery,
        protocol::{DiskActivity, DiskActivityResult, Event, NATIVE_DISK_RECEIPTS_PATH, Request},
    };
    use axum::{
        Json, Router,
        http::StatusCode,
        response::IntoResponse,
        routing::{delete, post},
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    let root = tempfile::tempdir().unwrap();
    let (original, run) = preparation_fixture(root.path()).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut service = (*original).clone();
    service.config.runner_url = format!("http://{}", listener.local_addr().unwrap());
    let run_id = text(&run, "chatId").to_owned();
    let attempt = crate::config::id();
    let notice = crate::config::id();
    let request_count = Arc::new(AtomicUsize::new(0));
    let calls = request_count.clone();
    let route = format!("/runs/{attempt}/{NATIVE_DISK_RECEIPTS_PATH}");
    let router = Router::new()
        .route(
            &format!("/runs/{attempt}"),
            delete(|| async { StatusCode::NO_CONTENT }),
        )
        .route(
            &route,
            post(move |Json(request): Json<Request>| {
                let calls = calls.clone();
                let notice = notice.clone();
                async move {
                    let Request::Activity { request_id } = request else {
                        panic!("only observation is allowed")
                    };
                    let call = calls.fetch_add(1, Ordering::SeqCst);
                    if !fencing && call == 0 {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    let pending = !fencing && call == 1;
                    let results = if pending {
                        Vec::new()
                    } else {
                        vec![DiskActivityResult {
                            id: notice,
                            recovery: DiskRecovery::QuotaApplied {
                                quota_bytes: 40 << 30,
                            },
                        }]
                    };
                    Json(Event::Activity {
                        request_id,
                        jobs: false,
                        containers: false,
                        disk: Some(DiskActivity { pending, results }),
                    })
                    .into_response()
                }
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let id = run_id.clone();
    let owner = attempt.clone();
    let saved = service
        .store
        .transaction(move |db| {
            let mut saved = RunCheckpoint::from_value(json!({
                "prepared": { "backend": "native", "isolated": true },
                "providerFailed": true,
                "terminalDiskFailureInBudget": true,
            }))?;
            saved.runner_id = Some(Some(owner.clone()));
            saved.store_in(db, &id)?;
            db.event(
                &id,
                &cairn_contracts::EventKind::EngineNotice,
                "Disk failure",
                Some(&json!({"diskFailureAttempt": owner})),
            )?;
            Ok(saved)
        })
        .await
        .unwrap();
    if fencing {
        crate::recovery::fence_attempt(&service, &run, Some(&saved))
            .await
            .unwrap();
    } else {
        super::super::held::settle_failed_native_turn_disk_activity(
            &service,
            &run,
            &attempt,
            &CancellationToken::new(),
            Some(now() + 5_000),
        )
        .await;
    }
    assert_eq!(
        request_count.load(Ordering::SeqCst),
        if fencing { 1 } else { 3 }
    );
    service
        .store
        .transaction(move |db| {
            let diagnostic = super::super::held::foreground_recovery_context(db, &run_id)?;
            assert_eq!(diagnostic.len(), 1);
            assert!(diagnostic[0].contains("40.00 GiB"));
            db.event(
                &run_id,
                &cairn_contracts::EventKind::TurnStarted,
                "Turn started",
                None,
            )?;
            assert!(super::super::held::foreground_recovery_context(db, &run_id)?.is_empty());
            Ok(())
        })
        .await
        .unwrap();
    server.abort();
}

#[tokio::test]
async fn manager_restart_recovers_a_native_job_exit_before_invalidating_the_hold() {
    verify_native_job_receipt(NativeJobReceipt::Startup).await;
}

#[tokio::test]
async fn manager_restart_preserves_a_native_receipt_that_misses_the_startup_read() {
    verify_native_job_receipt(NativeJobReceipt::LateRetirement).await;
}

#[tokio::test]
async fn fencing_preserves_a_completed_resize_after_a_provisional_startup_receipt() {
    verify_native_job_receipt(NativeJobReceipt::PendingAtStartup).await;
}

#[tokio::test]
async fn stopping_a_native_hold_preserves_the_cached_disk_job_exit() {
    verify_native_job_receipt(NativeJobReceipt::CancelHeld).await;
}

#[tokio::test]
async fn legacy_native_controller_cache_reads_do_not_enter_the_guest() {
    verify_native_job_receipt(NativeJobReceipt::OldController).await;
}

enum NativeJobReceipt {
    OldController,
    Startup,
    LateRetirement,
    PendingAtStartup,
    CancelHeld,
}

async fn verify_native_job_receipt(case: NativeJobReceipt) {
    use crate::background_jobs::{
        DiskRecovery, Outcome, Receipt,
        protocol::{Event, NATIVE_DISK_RECEIPTS_PATH, Request},
    };
    use axum::{
        Json, Router,
        http::StatusCode,
        routing::{delete, post},
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    let old_controller = matches!(case, NativeJobReceipt::OldController);
    let late = matches!(case, NativeJobReceipt::LateRetirement);
    let startup_pending = matches!(case, NativeJobReceipt::PendingAtStartup);
    let cancelling = matches!(case, NativeJobReceipt::CancelHeld);
    let root = tempfile::tempdir().unwrap();
    let (original, mut run) = preparation_fixture(root.path()).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut service = (*original).clone();
    service.config.public_url = format!("http://{}", listener.local_addr().unwrap());
    let service = Arc::new(service);
    let run_id = text(&run, "chatId").to_owned();
    run["snapshot"]["agent"]["access"]["backend"] = "native".into();
    let native_snapshot = serde_json::from_value(run["snapshot"].clone()).unwrap();
    let attempt = crate::config::id();
    let job = crate::config::id();
    let node = crate::config::id();

    let guest_read_count = Arc::new(AtomicUsize::new(0));
    let guest_reads = guest_read_count.clone();
    let route = format!("/internal/execution/{node}/runs/{attempt}");
    let router = Router::new()
        .route(&route, delete(|| async { StatusCode::NO_CONTENT }))
        .route(
            &format!("{route}/environment"),
            post(move |Json(request): Json<Request>| {
                let guest_reads = guest_reads.clone();
                async move {
                    if let Request::Close { request_id } = request {
                        assert!(cancelling);
                        return Json(Event::Accepted { request_id });
                    }
                    guest_reads.fetch_add(1, Ordering::Relaxed);
                    std::future::pending::<Json<Event>>().await
                }
            }),
        );
    let router = if old_controller {
        router
    } else {
        let requests = Arc::new(AtomicUsize::new(0));
        router.route(
            &format!("{route}/{NATIVE_DISK_RECEIPTS_PATH}"),
            post(move |Json(request): Json<Request>| {
                let requests = requests.clone();
                async move {
                    let Request::JobStatus { request_id, job_id } = request else {
                        panic!("restart must only query the owned receipt");
                    };
                    let request = requests.fetch_add(1, Ordering::Relaxed);
                    if request < 2 && late {
                        std::future::pending::<()>().await;
                    }
                    let recovery = if !startup_pending {
                        DiskRecovery::PoolFull
                    } else if request == 0 {
                        DiskRecovery::Pending
                    } else {
                        DiskRecovery::QuotaApplied {
                            quota_bytes: 40_u64 << 30,
                        }
                    };
                    Json(Event::JobStatus {
                        request_id,
                        job_id,
                        outcome: Outcome::Finished {
                            receipt: Receipt {
                                exit_code: Some(23),
                                signal: None,
                                elapsed_ms: 12,
                                stopped: false,
                                timed_out: false,
                                log_tail: "PRIVATE JOB OUTPUT".into(),
                                log_truncated: false,
                            },
                            disk_error: None,
                            disk_recovery: Some(recovery),
                        },
                    })
                }
            }),
        )
    };
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let tracked_job = job.clone();
    let retiring_attempt = attempt.clone();
    service
        .store
        .transaction(move |db| {
            db.change_run(
                &run_id,
                crate::runs::RunChanges {
                    snapshot: Some(native_snapshot),
                    status: Some(if cancelling {
                        RunStatus::Succeeded
                    } else {
                        RunStatus::Waiting
                    }),
                    cancel_requested_at: cancelling.then(|| Some(now())),
                    ..Default::default()
                },
            )?;
            let mut saved = RunCheckpoint::from_value(json!({
                "prepared": { "backend": "native", "isolated": true },
                "remainingMs": null
            }))?;
            saved.runner_id = Some(Some(attempt.clone()));
            saved.node_id = Some(Some(node));
            saved.held_environment = Some(super::super::checkpoint::HeldEnvironment {
                attempt: attempt.clone(),
                generation: crate::config::id(),
                expires_at: now() + 60_000,
            });
            saved.store_in(db, &run_id)?;
            db.0.execute(
                "INSERT INTO background_jobs VALUES('request',?,?,?,'hash',NULL)",
                rusqlite::params![run_id, attempt, tracked_job],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    if cancelling {
        let id = text(&run, "chatId").to_owned();
        let mut current = service.store.run(&id).await.unwrap();
        let saved = RunCheckpoint::load(&service.store, &id)
            .await
            .unwrap()
            .unwrap();
        let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved);
        let cancel = CancellationToken::new();
        cancel.cancel();
        let mut workspace = Workspace {
            prepared: json!({ "backend": "native" }),
            state_home: root.path().into(),
            env: Environment::new(),
            mcp: json!({}),
            authorization: crate::plugins::run_credentials::Authorization::new(
                &service,
                Authority::default(),
                &RunCredentials::default(),
            ),
        };
        let mut execution = Execution {
            s: &service,
            id,
            admission_revision: current["environmentAdmissionRevision"].clone(),
            run: &mut current,
            account: &mut None,
            preparation: None,
            cancel: &cancel,
            checkpoint: &checkpoint,
            sensitive: &History::default(),
            observation: None,
            provider: Provider::Codex,
            directory: root.path().to_owned(),
            attempt_id: retiring_attempt,
            reservation: None,
            retained: true,
            construction: None,
            turn: String::new(),
            output_probe: None,
        };
        assert!(
            !execution
                .wait_for_next_turn(&mut workspace, &mut ResumeWindow::default())
                .await
                .unwrap()
        );
    } else {
        service.worker.initialize(&service).await.unwrap();
        if late {
            super::super::jobs::refresh_all(&service).await.unwrap();
            let run = service.store.run(text(&run, "chatId")).await.unwrap();
            super::super::jobs::harvest_retiring_native_jobs(&service, &run, &retiring_attempt)
                .await;
        }
        if startup_pending {
            let id = text(&run, "chatId");
            let current = service.store.run(id).await.unwrap();
            let saved = RunCheckpoint::load(&service.store, id)
                .await
                .unwrap()
                .unwrap();
            let result = service
                .store
                .read({
                    let job = job.clone();
                    let current = current.clone();
                    move |db| super::super::jobs::result(db, &current, &job, false)
                })
                .await
                .unwrap();
            assert!(
                result.is_none(),
                "startup must leave the resize provisional"
            );

            let (earlier_receipt, _) = service.worker.lock_job_receipts(id).await;
            let mut fence = std::pin::pin!(crate::recovery::fence_attempt(
                &service,
                &current,
                Some(&saved)
            ));
            assert!(
                tokio::time::timeout(Duration::from_millis(2200), &mut fence)
                    .await
                    .is_err()
            );
            drop(earlier_receipt);
            fence.await.unwrap();
        }
    }
    assert_eq!(guest_read_count.load(Ordering::Relaxed), 0);
    service
        .store
        .read(move |db| {
            let observed = super::super::jobs::result(db, &run, &job, false)?;
            if old_controller {
                assert!(observed.is_none());
                return Ok(());
            }
            let observed = observed.unwrap();
            assert_eq!(observed.state, "completed");
            let detail = observed.display.unwrap().detail;
            assert!(detail.contains("Exit 23"));
            if startup_pending {
                assert!(detail.contains("40.00 GiB"));
            } else {
                assert!(detail.contains("shared work volume"));
            }
            assert!(!detail.contains("PRIVATE JOB OUTPUT"));
            Ok(())
        })
        .await
        .unwrap();
    server.abort();
}

#[tokio::test]
async fn held_growth_requires_current_job_or_foreground_pressure() {
    let root = tempfile::tempdir().unwrap();
    let (service, run) = preparation_fixture(root.path()).await;
    service
        .store
        .transaction(move |db| {
            use super::super::held::owns_held_work_for_growth;

            let id = text(&run, "chatId");
            let at = now();
            db.change_run(id, crate::runs::RunChanges::status(RunStatus::Succeeded))?;
            let run = db.run(id)?.unwrap();
            let mut saved = RunCheckpoint::fresh(None);
            saved.runner_id = Some(Some("attempt".into()));
            saved.held_environment = Some(super::super::checkpoint::HeldEnvironment {
                attempt: "attempt".into(),
                generation: "generation".into(),
                expires_at: at + 60_000,
            });
            saved.store_in(db, id)?;
            assert!(!owns_held_work_for_growth(db, &run, "attempt", at)?);
            db.0.execute(
                "INSERT INTO background_jobs VALUES('request',?,'attempt','job','hash',NULL)",
                [id],
            )?;
            assert!(owns_held_work_for_growth(db, &run, "attempt", at)?);
            assert!(!owns_held_work_for_growth(db, &run, "older-attempt", at)?);
            assert!(!owns_held_work_for_growth(
                db,
                &run,
                "attempt",
                at + 60_000
            )?);

            saved.closing_held_generation = Some("generation".into());
            saved.store_in(db, id)?;
            assert!(!owns_held_work_for_growth(db, &run, "attempt", at)?);
            saved.closing_held_generation = None;
            saved.store_in(db, id)?;
            db.0.execute(
                "UPDATE background_jobs SET outcome=? WHERE request_id='request'",
                [json!({"state": "unknown", "message": "Job no longer observable"}).to_string()],
            )?;
            assert!(!owns_held_work_for_growth(db, &run, "attempt", at)?);
            db.event_at(
                id,
                &cairn_contracts::EventKind::EngineNotice,
                "Disk failure",
                Some(&json!({"diskFailureAttempt": "attempt"})),
                at,
            )?;
            assert!(owns_held_work_for_growth(db, &run, "attempt", at)?);
            assert!(!owns_held_work_for_growth(db, &run, "older-attempt", at)?);
            assert!(!owns_held_work_for_growth(
                db,
                &run,
                "attempt",
                at + 30_001
            )?);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn ready_job_wakeup_prevents_idle_close_before_scheduler_adoption() {
    let root = tempfile::tempdir().unwrap();
    let (service, mut run) = preparation_fixture(root.path()).await;
    let id = text(&run, "chatId").to_owned();
    service.store.transaction({
        let id = id.clone();
        move |db| {
            db.change_run(&id, crate::runs::RunChanges::status(RunStatus::Succeeded))?;
            db.save_wakeup(&id, Some(&serde_json::from_value(json!({
                "id": "wake",
                "messageId": null,
                "reason": "job",
                "seconds": 60,
                "createdAt": now(),
                "wakeAt": now() + 60_000,
                "condition": {
                    "type": "job_finished",
                    "jobId": "77d595dc-97b7-4c13-923d-e163baf49ea8",
                },
            }))?))?;
            db.0.execute("INSERT INTO background_jobs VALUES('request',?,'attempt','77d595dc-97b7-4c13-923d-e163baf49ea8','hash',?)",
                rusqlite::params![id, serde_json::to_string(&crate::background_jobs::Outcome::Finished { disk_error: None, disk_recovery: None, receipt: crate::background_jobs::Receipt { exit_code:Some(0),signal:None,elapsed_ms:1,stopped:false,timed_out:false,log_tail:"done".into(),log_truncated:false } })?])?;
            Ok(())
        }
    }).await.unwrap();
    run = service.store.run(&id).await.unwrap();
    let mut saved = RunCheckpoint::fresh(None);
    saved.runner_id = Some(Some("attempt".into()));
    saved.completed = Some(true);
    saved.held_environment = Some(super::super::checkpoint::HeldEnvironment {
        attempt: "attempt".into(),
        generation: "generation".into(),
        expires_at: now() + 60_000,
    });
    let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved);
    checkpoint.persist().await.unwrap();
    let mut account = None;
    let cancel = CancellationToken::new();
    let sensitive = History::default();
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
        directory: root.path().join("run"),
        attempt_id: String::new(),
        reservation: None,
        retained: false,
        construction: None,
        turn: String::new(),
        output_probe: None,
    };
    assert!(execution.close_idle_environment().await.unwrap().is_none());
    assert!(checkpoint.snapshot().await.held_environment.is_some());
    service
        .store
        .write(move |db| db.save_wakeup(&id, None))
        .await
        .unwrap();
    checkpoint
        .update(|saved| saved.held_environment.as_mut().unwrap().expires_at = now() - 1)
        .await
        .unwrap();
    assert!(matches!(
        execution.close_idle_environment().await.unwrap(),
        Some(HeldTurn::Expired)
    ));
    assert!(checkpoint.snapshot().await.held_environment.is_some());
    checkpoint
        .update(|saved| saved.held_environment.as_mut().unwrap().expires_at = now() + 60_000)
        .await
        .unwrap();
    assert!(matches!(
        execution.close_idle_environment().await.unwrap(),
        Some(HeldTurn::Close)
    ));

    // A goal's due turn does not keep the environment.
    let id = execution.id.clone();
    service
        .store
        .write(move |db| {
            let mut wakeup = serde_json::from_value::<cairn_contracts::ChatWakeup>(json!({
                "id": "goal:next", "messageId": null, "reason": "Continue the goal",
                "seconds": 1, "createdAt": now(), "wakeAt": now(),
            }))?;
            wakeup.message_id = db.run(&id)?.unwrap()["chatExecution"]["messageId"]
                .as_str()
                .map(str::to_owned);
            db.save_wakeup(&id, Some(&wakeup))?;
            // The close above left its fence pending.
            db.change_run(
                &id,
                crate::runs::RunChanges {
                    recovery_pending: Some(false),
                    ..Default::default()
                },
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let held = super::super::checkpoint::HeldEnvironment {
        attempt: "attempt".into(),
        generation: "generation".into(),
        expires_at: now() + 60_000,
    };
    checkpoint
        .update(|saved| saved.held_environment = Some(held))
        .await
        .unwrap();
    assert!(matches!(
        execution.close_idle_environment().await.unwrap(),
        Some(HeldTurn::Close)
    ));
}

#[tokio::test]
async fn held_deadline_failure_survives_successful_physical_close() {
    for credential_clear_failure in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let (service, mut run) = preparation_fixture(root.path()).await;
        let id = text(&run, "chatId").to_owned();
        let authority = crate::capabilities::plugin_packages::Authority::for_run(&service, &run)
            .await
            .unwrap();
        let mut workspace = Workspace {
            prepared: json!({}),
            state_home: root.path().into(),
            env: Environment::new(),
            mcp: json!({}),
            authorization: crate::plugins::run_credentials::Authorization::new(
                &service,
                authority,
                &RunCredentials::default(),
            ),
        };
        let mut saved = RunCheckpoint::fresh(None);
        saved.completed = Some(true);
        saved.runner_id = Some(Some("attempt".into()));
        saved.held_environment = Some(super::super::checkpoint::HeldEnvironment {
            attempt: "attempt".into(),
            generation: "generation".into(),
            expires_at: now() - 1,
        });
        let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved);
        checkpoint.persist().await.unwrap();
        let mut account = if credential_clear_failure {
            let home = root.path().join("account");
            tokio::fs::create_dir_all(home.join("auth.json"))
                .await
                .unwrap();
            Some(Lease {
                account_id: crate::config::id(),
                provider: Provider::Codex,
                run_id: id.clone(),
                home,
                model: "fixture".into(),
            })
        } else {
            None
        };
        let cancel = CancellationToken::new();
        let sensitive = History::default();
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
            directory: root.path().join("run"),
            attempt_id: String::new(),
            reservation: None,
            retained: false,
            construction: None,
            turn: String::new(),
            output_probe: None,
        };
        assert!(
            !execution
                .wait_for_next_turn(&mut workspace, &mut ResumeWindow::default())
                .await
                .unwrap()
        );
        let pending = service.store.run_state(&id).await.unwrap();
        assert_eq!(pending.status, RunStatus::Queued);
        assert!(pending.recovery_pending);
        checkpoint
            .update(|saved| saved.terminal_code = Some(Some(0)))
            .await
            .unwrap();
        let saved = checkpoint.snapshot().await;
        assert!(saved.held_environment.is_none());
        assert_eq!(saved.settled().unwrap().status, RunStatus::Failed);
        let expected_message = saved.settled().unwrap().error.clone().unwrap();
        assert_eq!(
            expected_message.contains("time limit"),
            !credential_clear_failure
        );
        service
            .store
            .transaction(move |db| {
                assert!(!super::super::schedule::finish_recovery(
                    db,
                    &id,
                    Some(&saved)
                )?);
                let run = db.run_state(&id)?.unwrap();
                assert_eq!(run.status, RunStatus::Failed);
                assert_eq!(run.error.unwrap(), expected_message);
                Ok(())
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn confirmed_turn_keeps_success_when_finish_crosses_the_budget() {
    for timed_out in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let (service, mut run) = preparation_fixture(root.path()).await;
        let id = text(&run, "chatId").to_owned();
        let authority = Authority::for_run(&service, &run).await.unwrap();
        run["chatExecution"] = json!({ "messageId": "turn" });
        let workspace = Workspace {
            prepared: json!({}),
            state_home: root.path().into(),
            env: Environment::new(),
            mcp: json!({}),
            authorization: crate::plugins::run_credentials::Authorization::new(
                &service,
                authority,
                &RunCredentials::default(),
            ),
        };
        let mut saved = RunCheckpoint::fresh(Some(0));
        let finished_at = now() - 1_000;
        saved.runner_id = Some(Some("attempt".into()));
        saved.completed = Some(true);
        saved.last_message = Some("Completed answer".into());
        saved.held_environment = Some(super::super::checkpoint::HeldEnvironment {
            attempt: "attempt".into(),
            generation: "generation".into(),
            expires_at: now() - 1,
        });
        saved.retained_completion = Some(super::super::checkpoint::RetainedCompletion {
            message_id: "turn".into(),
            finished_at,
            output_summary: None,
        });
        let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved.clone());
        assert!(checkpoint.expired());
        let cancel = CancellationToken::new();
        let sensitive = History::default();
        let execution = Execution {
            s: &service,
            id: id.clone(),
            admission_revision: Value::Null,
            run: &mut run,
            account: &mut None,
            preparation: None,
            cancel: &cancel,
            checkpoint: &checkpoint,
            sensitive: &sensitive,
            observation: None,
            provider: Provider::Codex,
            directory: root.path().join("run"),
            attempt_id: "attempt".into(),
            reservation: None,
            retained: true,
            construction: None,
            turn: String::new(),
            output_probe: None,
        };
        let exit = Exit {
            native: None,
            code: Some(if timed_out { STOPPED } else { 0 }),
            timed_out,
            exhausted: false,
        };
        execution
            .finish(&workspace, &exit, &saved, true)
            .await
            .unwrap();
        let state = service.store.run_state(&id).await.unwrap();
        if timed_out {
            assert_eq!(state.status, RunStatus::Failed);
            assert_eq!(state.error.as_deref(), Some("Run exceeded its time limit."));
        } else {
            assert_eq!(state.status, RunStatus::Succeeded);
            assert_eq!(state.finished_at, Some(finished_at));
            assert_eq!(state.summary, "Completed answer");
            assert!(state.error.is_none());
        }
    }
}

#[tokio::test]
async fn ambiguous_native_relay_exit_waits_for_exact_stop_proof_before_settling() {
    for case in [
        NativeFence::Refused,
        NativeFence::WrongAttempt,
        NativeFence::TimedOut,
    ] {
        check_ambiguous_native_relay_exit(case).await;
    }
}

#[tokio::test]
async fn native_stop_proof_after_the_deadline_settles_as_timeout() {
    check_ambiguous_native_relay_exit(NativeFence::DeadlineDuringFence).await;
}

#[tokio::test]
async fn native_stop_with_an_interrupted_body_can_read_the_proof_again() {
    check_ambiguous_native_relay_exit(NativeFence::InterruptedReply).await;
}

#[tokio::test]
async fn native_stop_with_a_lost_reply_can_read_the_proof_after_lease_expiry() {
    check_ambiguous_native_relay_exit(NativeFence::LostReply).await;
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NativeFence {
    Refused,
    WrongAttempt,
    TimedOut,
    DeadlineDuringFence,
    InterruptedReply,
    LostReply,
}

async fn check_ambiguous_native_relay_exit(case: NativeFence) {
    use crate::{attempt_fixture::StoreAttemptFixture, run_fixture::DbRunFixture};
    use axum::{
        Json, Router,
        extract::Path as RoutePath,
        http::StatusCode,
        response::IntoResponse,
        routing::{delete, post},
    };
    use std::sync::atomic::{AtomicBool, Ordering};
    let delete_seen = Arc::new(AtomicBool::new(false));
    let can_read_proof = delete_seen.clone();
    let reread_after_stop = matches!(case, NativeFence::InterruptedReply | NativeFence::LostReply);
    let refusal = |attempt: String| {
        Json(json!({
            "StatusCode": crate::runner::CONTROLLER_INTERRUPTED,
            "NativeStartupRefusal": {
                "attemptId": attempt, "reason": crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY,
            },
        }))
    };
    let app = Router::new()
        .route(
            "/runs/{id}/wait",
            post(move |RoutePath(attempt): RoutePath<String>| async move {
                if reread_after_stop && can_read_proof.load(Ordering::SeqCst) {
                    return refusal(attempt).into_response();
                }
                StatusCode::SERVICE_UNAVAILABLE.into_response()
            }),
        )
        .route(
            "/runs/{id}",
            delete(move |RoutePath(attempt): RoutePath<String>| async move {
                delete_seen.store(true, Ordering::SeqCst);
                match case {
                    NativeFence::InterruptedReply => (StatusCode::OK, "{").into_response(),
                    NativeFence::LostReply => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                    NativeFence::WrongAttempt => refusal(crate::config::id()).into_response(),
                    _ => refusal(attempt).into_response(),
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let timed_out = case == NativeFence::TimedOut;
    let deadline_during_fence = case == NativeFence::DeadlineDuringFence;
    let expects_wait = case == NativeFence::Refused || reread_after_stop;
    let root = tempfile::tempdir().unwrap();
    let (original, mut run) = preparation_fixture(root.path()).await;
    let mut service = (*original).clone();
    service.config.runner_url = url.clone();
    let service = Arc::new(service);
    let id = text(&run, "chatId").to_owned();
    let attempt = crate::config::id();
    if case == NativeFence::LostReply {
        service
            .store
            .put_attempt_fixture(json!({
                "id": attempt, "runId": id, "nodeId": nodes::LOCAL_NODE_ID, "leaseRequired": true,
            }))
            .await
            .unwrap();
        service.node_lease_deadlines.lock().await.insert(
            attempt.clone(),
            tokio::time::Instant::now() - Duration::from_secs(30),
        );
    }
    let prepared = json!({ "backend": "native", "isolated": true });
    let workspace = Workspace {
        prepared: prepared.clone(),
        state_home: root.path().into(),
        env: Environment::new(),
        mcp: json!({}),
        authorization: crate::plugins::run_credentials::Authorization::new(
            &service,
            Authority::for_run(&service, &run).await.unwrap(),
            &RunCredentials::default(),
        ),
    };
    let count = super::super::execution::MAX_CONTROLLER_RECOVERIES;
    let mut saved = RunCheckpoint::from_value(json!({
            "prepared": prepared, "runnerId": attempt, "remainingMs": null, "launched": true,
            "controllerRecoveries": count, "pendingPaidAdmission": { "attempt": attempt, "controller": true },
        })).unwrap();
    if deadline_during_fence {
        let retry = serde_json::from_value(json!({
            "attempt": 2, "limit": 5, "startedAt": now(), "nextAttemptAt": now() + 1_000,
            "deadlineAt": null, "cause": { "kind": "connection", "message": "Provider unavailable", "startup": true },
        })).unwrap();
        service
            .store
            .change_run(&id, crate::runs::RunChanges::retry(Some(retry)))
            .await
            .unwrap();
        saved.provider_retry_reservation = Some(attempt.clone());
    }
    saved.record_relay_exit(Some(STOPPED), false);
    saved.store(&service.store, &id).await.unwrap();
    let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved);
    let cancel = CancellationToken::new();
    let sensitive = History::default();
    super::super::execution::reconcile(&service, &checkpoint, &cancel)
        .await
        .unwrap();
    let execution = Execution {
        s: &service,
        id: id.clone(),
        admission_revision: run["environmentAdmissionRevision"].clone(),
        run: &mut run,
        account: &mut None,
        preparation: None,
        cancel: &cancel,
        checkpoint: &checkpoint,
        sensitive: &sensitive,
        observation: None,
        provider: Provider::Codex,
        directory: root.path().join("run"),
        attempt_id: attempt.clone(),
        reservation: None,
        retained: false,
        construction: None,
        turn: String::new(),
        output_probe: None,
    };
    execution
        .finish(
            &workspace,
            &Exit {
                native: None,
                code: Some(STOPPED),
                timed_out,
                exhausted: false,
            },
            &checkpoint.snapshot().await,
            true,
        )
        .await
        .unwrap();
    // The periodic worker heartbeat may persist the live checkpoint before fencing.
    checkpoint.persist().await.unwrap();
    let checkpoint = if reread_after_stop {
        // Simulate recovery after the manager saved its provisional outcome.
        let saved = RunCheckpoint::load(&service.store, &id)
            .await
            .unwrap()
            .unwrap();
        Checkpoint::new(service.store.clone(), id.clone(), saved)
    } else {
        checkpoint
    };
    checkpoint
        .fence(&service, &service.store.run(&id).await.unwrap())
        .await
        .unwrap();
    let mut current = checkpoint.snapshot().await;
    if deadline_during_fence {
        // The live worker records the remaining budget again after fencing.
        current.remaining_ms = Some(Some(0));
        current.store(&service.store, &id).await.unwrap();
    }
    let updated_id = id.clone();
    service
        .store
        .transaction(move |db| {
            super::super::schedule::finish_recovery(db, &updated_id, Some(&current))
        })
        .await
        .unwrap();
    let run = service.store.run_state(&id).await.unwrap();
    assert!(!run.recovery_pending);
    if expects_wait {
        assert_eq!(run.status, RunStatus::Queued);
        assert!(
            run.account_wait_reason
                .unwrap()
                .starts_with(super::super::schedule::CAPACITY_WAIT_REASON)
        );
        let saved = RunCheckpoint::load(&service.store, &id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(saved.controller_recoveries(), count);
        assert_eq!(
            saved.controller_recovery_reservation.as_deref(),
            Some(attempt.as_str())
        );
    } else {
        assert_eq!(run.status, RunStatus::Failed);
        let error = if timed_out || deadline_during_fence {
            "Run exceeded its time limit."
        } else {
            "Process exited with status 143."
        };
        assert_eq!(run.error.as_deref(), Some(error));
        if deadline_during_fence {
            let retry = run.retry.unwrap();
            assert_eq!(retry.attempt, 2);
            assert!(retry.next_attempt_at.is_none());
            let saved = RunCheckpoint::load(&service.store, &id)
                .await
                .unwrap()
                .unwrap();
            assert!(!saved.has_provider_retry_reservation());
        }
        let failures = service
            .store
            .read(move |db| db.events_fixture(&id, 0, 100))
            .await
            .unwrap()
            .into_iter()
            .filter(|event| event["type"] == "status" && event["text"] == "failed")
            .collect::<Vec<_>>();
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0]["payload"]["error"]["message"], error);
    }
    service.shutdown.cancel();
    server.abort();
}

#[tokio::test]
async fn stopping_a_live_wait_continuation_does_not_expose_a_replay() {
    let root = tempfile::tempdir().unwrap();
    let (service, run) = preparation_fixture(root.path()).await;
    let id = text(&run, "chatId").to_owned();
    service
        .store
        .change_run(
            &id,
            crate::runs::RunChanges {
                session_id: Some(Some("saved-session".into())),
                resume_available: Some(true),
                boundary: Some(json!({
                    "waitInputId": "wake",
                    "chatExecution": { "messageId": "wake", "text": "Continue after the wait" },
                })),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut run = service.store.run(&id).await.unwrap();
    let workspace = Workspace {
        prepared: json!({}),
        state_home: root.path().into(),
        env: Environment::new(),
        mcp: json!({}),
        authorization: crate::plugins::run_credentials::Authorization::new(
            &service,
            Authority::for_run(&service, &run).await.unwrap(),
            &RunCredentials::default(),
        ),
    };
    let saved = RunCheckpoint::from_value(json!({
        "prepared": { "cwd": "/saved" }, "launched": true, "launchedTurn": "wake",
    }))
    .unwrap();
    saved.store(&service.store, &id).await.unwrap();
    let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved.clone());
    let cancel = CancellationToken::new();
    service
        .store
        .change_run(
            &id,
            crate::runs::RunChanges::cancel_requested_at(Some(now())),
        )
        .await
        .unwrap();
    cancel.cancel();
    let execution = Execution {
        s: &service,
        id: id.clone(),
        admission_revision: run["environmentAdmissionRevision"].clone(),
        run: &mut run,
        account: &mut None,
        preparation: None,
        cancel: &cancel,
        checkpoint: &checkpoint,
        sensitive: &History::default(),
        observation: None,
        provider: Provider::Claude,
        directory: root.path().into(),
        attempt_id: crate::config::id(),
        reservation: None,
        retained: false,
        construction: None,
        turn: String::new(),
        output_probe: None,
    };
    execution
        .finish(
            &workspace,
            &Exit {
                native: None,
                code: Some(STOPPED),
                timed_out: false,
                exhausted: false,
            },
            &saved,
            true,
        )
        .await
        .unwrap();
    let stopped = service.store.run_state(&id).await.unwrap();
    assert_eq!(stopped.status, RunStatus::Cancelled);
    assert_eq!(stopped.session_id.as_deref(), Some("saved-session"));
    assert!(!stopped.resume_available);
}

#[tokio::test]
async fn confirmed_native_failure_survives_diagnostic_wait_without_hiding_a_real_timeout() {
    use crate::run_fixture::DbRunFixture;
    for (timed_out, terminal_disk_failure) in [
        (false, None),
        (true, None),
        (false, Some(true)),
        (false, Some(false)),
        (true, Some(true)),
    ] {
        let root = tempfile::tempdir().unwrap();
        let (service, mut run) = preparation_fixture(root.path()).await;
        let id = text(&run, "chatId").to_owned();
        let authority = Authority::for_run(&service, &run).await.unwrap();
        let workspace = Workspace {
            prepared: json!({}),
            state_home: root.path().into(),
            env: Environment::new(),
            mcp: json!({}),
            authorization: crate::plugins::run_credentials::Authorization::new(
                &service,
                authority,
                &RunCredentials::default(),
            ),
        };
        let mut checkpoint_value = json!({
            "prepared": { "backend": "native", "isolated": true },
            "runnerId": "attempt",
            "remainingMs": 0
        });
        if let Some(in_budget) = terminal_disk_failure {
            checkpoint_value["terminalDiskFailureInBudget"] = json!(in_budget);
            checkpoint_value["providerFailed"] = json!(true);
            checkpoint_value["lastError"] = json!("ENOSPC");
        } else {
            checkpoint_value["finalizationFailureAttempt"] = json!("attempt");
            checkpoint_value["lastError"] = json!("Native cleanup: Disk cleanup is pending.");
        }
        let saved = RunCheckpoint::from_value(checkpoint_value).unwrap();
        let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved.clone());
        assert!(checkpoint.expired());
        let cancel = CancellationToken::new();
        let sensitive = History::default();
        let execution = Execution {
            s: &service,
            id: id.clone(),
            admission_revision: run["environmentAdmissionRevision"].clone(),
            run: &mut run,
            account: &mut None,
            preparation: None,
            cancel: &cancel,
            checkpoint: &checkpoint,
            sensitive: &sensitive,
            observation: None,
            provider: Provider::Codex,
            directory: root.path().join("run"),
            attempt_id: "attempt".into(),
            reservation: None,
            retained: false,
            construction: None,
            turn: String::new(),
            output_probe: None,
        };
        let exit = Exit {
            native: None,
            code: Some(crate::runner::CONTROLLER_FAILED),
            timed_out,
            exhausted: false,
        };
        execution
            .finish(&workspace, &exit, &saved, true)
            .await
            .unwrap();

        let expected = match (timed_out, terminal_disk_failure) {
            (true, _) | (false, Some(false)) => "Run exceeded its time limit.",
            (false, Some(true)) => "ENOSPC",
            (false, None) => "Disk cleanup is pending.",
        };
        let state = service.store.run_state(&id).await.unwrap();
        assert_eq!(state.error.as_deref(), Some(expected));
        let events = service
            .store
            .read(move |db| db.events_fixture(&id, 0, 100))
            .await
            .unwrap();
        let status = events
            .iter()
            .find(|event| event["type"] == "status")
            .unwrap();
        assert_eq!(status["payload"]["error"]["message"], expected);
    }
}

#[tokio::test]
async fn unmanaged_account_selection_completes_without_a_lease() {
    let root = tempfile::tempdir().unwrap();
    let (service, mut run) = preparation_fixture(root.path()).await;
    let mut account = None;
    let cancel = CancellationToken::new();
    let checkpoint = Checkpoint::new(
        service.store.clone(),
        text(&run, "chatId").into(),
        RunCheckpoint::fresh(None),
    );
    let sensitive = History::default();
    let mut execution = Execution {
        s: &service,
        id: text(&run, "chatId").into(),
        admission_revision: run["environmentAdmissionRevision"].clone(),
        run: &mut run,
        account: &mut account,
        preparation: None,
        cancel: &cancel,
        checkpoint: &checkpoint,
        sensitive: &sensitive,
        observation: None,
        provider: Provider::Codex,
        directory: root.path().join("run"),
        attempt_id: String::new(),
        reservation: None,
        retained: true,
        construction: None,
        turn: String::new(),
        output_probe: None,
    };
    tokio::time::timeout(Duration::from_secs(2), execution.wait_for_account("", None))
        .await
        .unwrap()
        .unwrap();
    assert!(execution.account.is_none());
    // The environment cap applies even when the provider budget is unlimited.
    assert!(!checkpoint.expired());
    checkpoint
        .update(|saved| {
            saved.held_environment = Some(super::super::checkpoint::HeldEnvironment {
                attempt: "attempt".into(),
                generation: "generation".into(),
                expires_at: now() - 1,
            });
        })
        .await
        .unwrap();
    let slot = NativeTurn::register(&service, "attempt").await;
    let pause = service.worker.pause_native_turn("attempt").await.unwrap();
    execution.wait_for_account("", Some(&slot)).await.unwrap();
    assert!(slot.draining());
    assert!(!pause.is_closed());
    let error = execution.wait_for_account("", None).await.unwrap_err();
    assert_eq!(error.code.as_deref(), Some(HELD_DEADLINE_CODE));
    assert!(error.message.contains("time limit"));
}

#[tokio::test]
async fn expiration_retires_materialized_admission_rejected_before_checkpoint_publication() {
    use crate::{agent_fixture::StoreAgentFixture, node_fixture::StoreNodeFixture};
    use axum::{Router, http::StatusCode, response::IntoResponse};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let root = tempfile::tempdir().unwrap();
    let (original, mut run) = preparation_fixture(root.path()).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let deleted = Arc::new(AtomicUsize::new(0));
    let calls = deleted.clone();
    let router = Router::new().fallback(move |request: axum::extract::Request| {
        let calls = calls.clone();
        async move {
            if request.method() == axum::http::Method::DELETE {
                calls.fetch_add(1, Ordering::SeqCst);
                return StatusCode::NO_CONTENT.into_response();
            }
            StatusCode::NOT_FOUND.into_response()
        }
    });
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut cloned = (*original).clone();
    cloned.config.public_url = format!("http://{address}");
    cloned.config.runner_url = format!("http://{address}");
    let service = Arc::new(cloned);
    let (node, replacement, attempt) = (
        crate::config::id(),
        crate::config::id(),
        crate::config::id(),
    );
    for id in [&node, &replacement] {
        service
            .store
            .put_node_fixture(json!({
                "id": id, "status": "online", "accepting": true, "executionReady": true,
                "runtimeId": nodes::component_runtime(), "lastSeen": now(), "slots": 2,
            }))
            .await
            .unwrap();
    }
    let mut agent = service
        .agent_snapshot(crate::config::MAIN_AGENT_ID)
        .await
        .unwrap();
    agent["access"]["nodes"] = json!([node, replacement]);
    service.store.put_agent_fixture(agent).await.unwrap();
    let mut snapshot = run["snapshot"].clone();
    snapshot["agent"]["access"]["nodes"] = json!([node, replacement]);
    let id = text(&run, "chatId").to_owned();
    service
        .store
        .change_run(
            &id,
            crate::runs::RunChanges::snapshot(serde_json::from_value(snapshot).unwrap()),
        )
        .await
        .unwrap();
    service
        .store
        .update_run_placement(
            &id,
            nodes::run_placement::PlacementChanges {
                pinned_node_id: Some(Some(node.clone())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    run = service.store.run(&id).await.unwrap();
    assert_ne!(run["snapshot"]["agent"]["access"]["backend"], "auto");
    let saved = RunCheckpoint::from_value(json!({ "prepared": { "backend": "firecracker", "isolated": true }, "completed": false, "remainingMs": 60000 })).unwrap();
    saved.store(&service.store, &id).await.unwrap();
    let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved);
    let authority = Authority::for_run(&service, &run).await.unwrap();
    let publication = crate::plugins::run_credentials::Authorization::new(
        &service,
        authority,
        &RunCredentials::default(),
    );
    placement::reserve(&service, &run, &attempt).await.unwrap();
    placement::materialize(&service, &attempt).await.unwrap();
    service
        .worker
        .active
        .lock()
        .await
        .insert(id.clone(), CancellationToken::new());
    service
        .expire_environment(
            &id,
            crate::environment_expiration::Expiration::new(
                cairn_contracts::EnvironmentExpirationCause::NodeChange,
            ),
            |_| Ok(()),
        )
        .await
        .unwrap();
    let state = service.store.run_state(&id).await.unwrap();
    let result = checkpoint
        .update_and_publish(
            |saved| {
                saved.bind_paid_admission(&attempt, &state);
                saved.node_id = Some(Some(node.clone()));
            },
            move |db| publication.authorize_in(db),
        )
        .await;
    assert!(result.is_err());
    assert!(checkpoint.snapshot().await.runner_id().is_none());
    service.worker.active.lock().await.remove(&id);
    service.detach_stopped_environments().await.unwrap();
    let queued = service.store.list("environment-retirements").await.unwrap();
    assert!(
        queued[0]["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|owned| owned["id"] == attempt)
    );
    let mut revoked = service.node_boundary(&node).await.unwrap();
    revoked["revoked"] = true.into();
    service.store.put_node_fixture(revoked).await.unwrap();
    service.retire_environments().await.unwrap();
    assert_eq!(
        deleted.load(Ordering::SeqCst),
        1,
        "the orphan admission was fenced"
    );
    assert!(
        service
            .store
            .attempt(&attempt)
            .await
            .unwrap()
            .unwrap()
            .released
    );
    let next = service.store.run(&id).await.unwrap();
    let admitted = crate::config::id();
    assert_eq!(
        placement::reserve(&service, &next, &admitted)
            .await
            .unwrap()["nodeId"],
        replacement
    );
    placement::release(&service, &admitted).await.unwrap();
    server.abort();
    service.shutdown.cancel();
}

#[tokio::test]
async fn a_stale_preparation_cannot_overwrite_a_new_backend_selection() {
    let root = tempfile::tempdir().unwrap();
    let (service, mut run) = preparation_fixture(root.path()).await;
    let id = text(&run, "chatId").to_owned();
    run["environmentAdmissionRevision"] = "old-selection".into();
    let mut snapshot = run["snapshot"].clone();
    snapshot["agent"]["access"]["backend"] = "native".into();
    service.store.change_run(&id, crate::runs::RunChanges {
        snapshot: Some(serde_json::from_value(snapshot.clone()).unwrap()),
        boundary: Some(json!({ "environmentExpired": true, "environmentAdmissionRevision": "new-selection" })),
        ..Default::default()
    }).await.unwrap();
    let checkpoint = Checkpoint::new(
        service.store.clone(),
        id.clone(),
        RunCheckpoint::fresh(Some(60_000)),
    );
    let cancel = CancellationToken::new();
    let mut account = None;
    let sensitive = History::default();
    let mut execution = Execution {
        s: &service,
        id: id.clone(),
        admission_revision: "old-selection".into(),
        run: &mut run,
        account: &mut account,
        preparation: None,
        cancel: &cancel,
        checkpoint: &checkpoint,
        sensitive: &sensitive,
        observation: None,
        provider: Provider::Codex,
        directory: root.path().into(),
        attempt_id: String::new(),
        reservation: None,
        retained: false,
        construction: None,
        turn: String::new(),
        output_probe: None,
    };
    let error = execution.refresh_access().await.unwrap_err();
    assert!(placement::is_no_capacity(&error), "{error:?}");
    assert_eq!(service.store.run(&id).await.unwrap()["snapshot"], snapshot);
    assert!(service.store.attempts().await.unwrap().is_empty());
    service.shutdown.cancel();
}

#[tokio::test]
async fn initial_preparation_rechecks_revocation_between_remote_lookup_and_clone() {
    check_remote_lookup(Lookup::Cancel).await;
}

#[tokio::test]
async fn stale_preparation_rechecks_failed_git_lookup_after_agent_save() {
    check_remote_lookup(Lookup::Save).await;
    check_remote_lookup(Lookup::Unchanged).await;
}

#[derive(Clone, Copy)]
enum Lookup {
    Cancel,
    Save,
    Unchanged,
}

async fn check_remote_lookup(case: Lookup) {
    use crate::agent_fixture::AgentFixture;
    use axum::{Router, routing::get};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    let root = tempfile::tempdir().unwrap();
    let (service, mut run) = preparation_fixture(root.path()).await;
    let codex_home = service.config.home.join(".codex");
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::write(codex_home.join("cairn-managed-auth"), b"1").unwrap();
    let authority = crate::capabilities::plugin_packages::Authority::for_run(&service, &run)
        .await
        .unwrap();
    let authorization = crate::plugins::run_credentials::Authorization::new(
        &service,
        authority,
        &RunCredentials::default(),
    );
    let home = service
        .config
        .data_dir
        .join("runs")
        .join(text(&run, "chatId"))
        .join("home");
    let overlapped = Arc::new(AtomicBool::new(false));
    let home_seen = overlapped.clone();
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let revoked = service.clone();
    let run_id = text(&run, "chatId").to_owned();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new()
        .route(
            "/repo/info/refs",
            get(move || {
                let (s, id, count) = (revoked.clone(), run_id.clone(), count.clone());
                let (home, home_seen) = (home.clone(), home_seen.clone());
                async move {
                    count.fetch_add(1, Ordering::SeqCst);
                    // The private home does not wait for this answer.
                    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
                    while !home.exists() && tokio::time::Instant::now() < deadline {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    home_seen.store(home.exists(), Ordering::SeqCst);
                    if !matches!(case, Lookup::Cancel) {
                        if matches!(case, Lookup::Save) {
                            s.agent_fixture(json!({}), Some(crate::config::MAIN_AGENT_ID))
                                .await
                                .unwrap();
                        }
                        return (axum::http::StatusCode::FORBIDDEN, "");
                    }
                    s.store
                        .change_run(
                            &id,
                            crate::runs::RunChanges::cancel_requested_at(Some(now())),
                        )
                        .await
                        .unwrap();
                    (
                        axum::http::StatusCode::OK,
                        "0123456789012345678901234567890123456789\trefs/heads/main\n",
                    )
                }
            }),
        )
        .route("/repo/HEAD", get(|| async { "ref: refs/heads/main\n" }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let source = root.path().join("source");
    std::fs::create_dir(&source).unwrap();
    for args in [
        vec!["init".to_owned(), "-q".into()],
        vec![
            "remote".into(),
            "add".into(),
            "origin".into(),
            format!("http://{address}/repo"),
        ],
    ] {
        assert!(
            std::process::Command::new("git")
                .args(args)
                .current_dir(&source)
                .status()
                .unwrap()
                .success()
        );
    }
    let project = crate::config::id();
    run["snapshot"]["task"]["projectId"] = project.clone().into();
    run["snapshot"]["projects"] = json!([{
        "id": project, "name": "Revoked project", "path": source,
        "sourceMode": "remote", "baseBranch": "main",
    }]);
    let error = execution::prepare_authorized(
        &run,
        &service.config,
        &RunCredentials::default(),
        None,
        None,
        &authorization,
        &mut execution::UnpublishedSeed::default(),
    )
    .await
    .unwrap_err();
    match case {
        Lookup::Cancel => assert_eq!(error.status, 403, "{error:?}"),
        Lookup::Save => assert!(error.stale_agent_revision, "{error:?}"),
        Lookup::Unchanged => {
            assert!(!error.stale_agent_revision);
            assert!(error.message.contains("Could not fetch the project branch"));
        }
    }
    assert_eq!(
        requests.load(Ordering::SeqCst),
        1,
        "no clone may contact the remote after ls-remote revokes the run"
    );
    assert!(overlapped.load(Ordering::SeqCst));
    assert!(
        !service
            .config
            .data_dir
            .join("runs")
            .join(text(&run, "chatId"))
            .join("workspace")
            .join(project)
            .exists()
    );
    server.abort();
    service.shutdown.cancel();
}

#[tokio::test]
async fn remote_native_preparation_queues_only_a_proven_staging_capacity_refusal() {
    use axum::{Router, http::StatusCode, routing::post};

    let root = tempfile::tempdir().unwrap();
    let (service, mut run) = preparation_fixture(root.path()).await;
    let authority = Authority::for_run(&service, &run).await.unwrap();
    let authorization = crate::plugins::run_credentials::Authorization::new(
        &service,
        authority,
        &RunCredentials::default(),
    );
    run["snapshot"]["agent"]["access"]["backend"] = "native".into();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new()
        .route(
            "/plain/prepare/attempt",
            post(|| async { (StatusCode::INSUFFICIENT_STORAGE, "") }),
        )
        .route(
            "/prepare/attempt",
            post(|| async {
                (
                    StatusCode::INSUFFICIENT_STORAGE,
                    crate::native::ingress::CAPACITY_REFUSAL,
                )
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let id = text(&run, "chatId").to_owned();
    let mut saved = RunCheckpoint::fresh(Some(60_000));
    saved.runner_id = Some(Some("attempt".into()));
    saved.node_id = Some(Some("remote".into()));
    saved.store(&service.store, &id).await.unwrap();
    let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved);
    let cancel = CancellationToken::new();
    let mut account = None;
    let sensitive = History::default();
    let execution = Execution {
        s: &service,
        id,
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
        attempt_id: String::new(),
        reservation: None,
        retained: false,
        construction: None,
        turn: String::new(),
        output_probe: None,
    };
    let error = execution
        .prepare_remote(
            &format!("http://{address}/plain"),
            "attempt",
            "remote",
            &authorization,
        )
        .await
        .unwrap_err();
    assert_eq!(error.status, 507);
    assert!(
        checkpoint
            .snapshot()
            .await
            .native_preparation_refused_at
            .is_none()
    );
    let error = execution
        .prepare_remote(
            &format!("http://{address}"),
            "attempt",
            "remote",
            &authorization,
        )
        .await
        .unwrap_err();
    assert!(placement::is_no_capacity(&error), "{error:?}");
    assert!(
        error
            .message
            .contains("staging reserve and shared disk budget")
    );
    let saved = checkpoint.snapshot().await;
    assert_eq!(saved.start_rejected, Some(true));
    assert!(saved.native_preparation_refused_at.is_some());
    assert!(!saved.launched());

    // Recovery preserves a previous launch. A staging refusal still names
    // the selected node without proving that the earlier launch never ran.
    checkpoint
        .decide(|saved, _| {
            saved.launched = Some(true);
            saved.start_rejected = None;
            saved.native_preparation_refused_at = None;
            Ok(())
        })
        .await
        .unwrap();
    let error = execution
        .prepare_remote(
            &format!("http://{address}"),
            "attempt",
            "remote",
            &authorization,
        )
        .await
        .unwrap_err();
    assert!(placement::is_no_capacity(&error));
    let recovered = checkpoint.snapshot().await;
    assert!(recovered.launched());
    assert!(recovered.start_rejected.is_none());
    assert!(recovered.native_preparation_refused_at.is_none());
    crate::worker::execution::record_failure_fixture(&service, &checkpoint, &cancel, &error, &[])
        .await
        .unwrap();
    let queued = service.store.run_state(&execution.id).await.unwrap();
    assert_eq!(queued.status, crate::run_status::RunStatus::Queued);
    let notice = queued.account_wait_reason.unwrap();
    assert!(notice.contains("Selected node: remote."), "{notice}");
    server.abort();
    service.shutdown.cancel();
}

#[tokio::test]
async fn planned_native_drain_after_admission_prevents_the_supervisor_start_command() {
    let root = tempfile::tempdir().unwrap();
    let (service, _) = preparation_fixture(root.path()).await;
    let native = NativeTurn::register(&service, "attempt").await;
    let _pause = service.worker.pause_native_turn("attempt").await.unwrap();
    // The fixture's control socket is closed. A write would return an IO
    // error instead of the planned pause, losing the unsent disposition.
    let mut child = Supervised::exited_fixture();
    let error = start_after_admission(
        &service,
        &CancellationToken::new(),
        Some(&native),
        &mut child,
        String::new(),
    )
    .await
    .unwrap_err();
    assert_eq!(
        error.code.as_deref(),
        Some(crate::worker::held::PAUSE_DURING_ADMISSION)
    );
    child.child.wait().await.unwrap();
    service.shutdown.cancel();
}

#[tokio::test]
async fn native_initial_admission_binds_the_wire_turn_without_codex_metadata() {
    use crate::{attempt_fixture::DbAttemptFixture, node_fixture::DbNodeFixture};

    let root = tempfile::tempdir().unwrap();
    let (service, run) = preparation_fixture(root.path()).await;
    let id = text(&run, "chatId").to_owned();
    let owner = id.clone();
    let node = crate::config::id();
    let runner = crate::config::id();
    let saved = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "native", "isolated": true },
        "runnerId": runner, "nodeId": node, "remainingMs": null,
    }))
    .unwrap();
    let native = NativeTurn::register(&service, &runner).await;
    let mut run = service
        .store
        .transaction(move |db| {
            db.put_node_fixture(&json!({
                "id": node, "capabilities": { "backend": "native" },
            }))?;
            db.put_attempt_fixture(&json!({
                "id": runner, "runId": owner, "nodeId": node, "released": false,
            }))?;
            db.update_run_boundary(
                &owner,
                &json!({ "chatExecution": { "messageId": "first" } }),
            )?;
            Ok(db.run(&owner)?.unwrap())
        })
        .await
        .unwrap();
    let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved);
    checkpoint.persist().await.unwrap();
    let workspace = Workspace {
        prepared: json!({ "backend": "native", "isolated": true }),
        state_home: root.path().into(),
        env: Environment::new(),
        mcp: json!({}),
        authorization: crate::plugins::run_credentials::Authorization::new(
            &service,
            Authority::for_run(&service, &run).await.unwrap(),
            &RunCredentials::default(),
        ),
    };
    let mut execution = Execution {
        s: &service,
        id: id.clone(),
        admission_revision: run["environmentAdmissionRevision"].clone(),
        run: &mut run,
        account: &mut None,
        preparation: None,
        cancel: &CancellationToken::new(),
        checkpoint: &checkpoint,
        sensitive: &History::default(),
        observation: None,
        provider: Provider::Claude,
        directory: root.path().into(),
        attempt_id: crate::config::id(),
        reservation: None,
        retained: false,
        construction: None,
        turn: "wire".into(),
        output_probe: None,
    };
    execution
        .publish_launch(
            &workspace,
            None,
            None,
            Some(NativeAdmission {
                runner: native.runner,
                replacement: false,
                recovery_deadline: None,
            }),
            RelayOptions::default(),
        )
        .await
        .unwrap();

    let saved = RunCheckpoint::load(&service.store, &id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.launched_turn.as_deref(), Some("first"));
    assert!(saved.native_codex_turn.is_none());
    assert_eq!(saved.initial_native_input(), Some("wire"));
    // Without this record the environment would always close with its turn.
    let launched = service.store.run(&id).await.unwrap();
    assert_eq!(execution.construction, Some(idle::identity(&launched)));
    service.shutdown.cancel();
}

/// The agent names its backend, so nothing knows the node before placement.
#[tokio::test]
async fn a_native_turn_offers_the_graphics_card_of_the_node_it_was_placed_on() {
    use crate::{
        attempt_fixture::DbAttemptFixture, node_fixture::DbNodeFixture, run_fixture::DbRunFixture,
    };

    let root = tempfile::tempdir().unwrap();
    let (service, fixture) = preparation_fixture(root.path()).await;
    let principal = crate::config::id();
    let authority = json!({
        "observedAt": now(),
        "accounts": { (&principal): { "email": "fixture@example.test", "accessId": "one" } },
    });
    service
        .store
        .set("native-authority", authority, None)
        .await
        .unwrap();

    for (provider, disabled) in Provider::ALL
        .into_iter()
        .flat_map(|provider| [(provider, false), (provider, true)])
    {
        let (id, node, runner) = (
            crate::config::id(),
            crate::config::id(),
            crate::config::id(),
        );
        let mut agent = fixture["snapshot"]["agent"].clone();
        agent["id"] = crate::config::id().into();
        agent["provider"] = serde_json::to_value(provider).unwrap();
        agent["access"]["backend"] = "native".into();
        agent["access"]["browser"] = true.into();
        agent["access"]["nodes"] = json!([node]);
        let machine = json!({
            "id": node, "nativeEnabled": true, "nativeAccounts": [principal],
            "nativeModeObserved": { "mode": "protected", "generation": null, "status": "applied" },
            "capabilities": { "backend": "native" }, "browserGpuDisabled": disabled,
        });
        let switched = {
            let mut machine = machine.clone();
            machine["browserGpuDisabled"] = (!disabled).into();
            machine
        };
        let (owner, attempt, host, person) =
            (id.clone(), runner.clone(), node.clone(), principal.clone());
        let mut run = service
            .store
            .transaction(move |db| {
                let agent = crate::agent_fixture::profile(agent)?;
                db.save_agent(&agent)?;
                db.put_node_fixture(&machine)?;
                db.put_attempt_fixture(&json!({
                    "id": attempt, "runId": owner, "nodeId": host, "released": false,
                    "nativeMode": { "mode": "protected", "generation": null },
                }))?;
                db.add_run_fixture(&json!({
                    "chatId": owner, "status": "running",
                    "snapshot": { "agent": agent, "task": { "id": owner }, "projects": [] },
                    "nativeProvenanceUnknown": false, "nativePrincipals": [person],
                    "nativeAuthorityNodes": [host],
                }))
            })
            .await
            .unwrap();

        let checkpoint = Checkpoint::new(
            service.store.clone(),
            id.clone(),
            RunCheckpoint::fresh(None),
        );
        let mcp = service
            .mcps
            .run_configuration(&service, &run)
            .await
            .unwrap();
        let chat = provider.adapter().chat_mcp(&mcp);
        assert!(!chat.to_string().contains("CAIRN_BROWSER_GPU"));
        let mut workspace = Workspace {
            prepared: json!({ "backend": "native", "isolated": true, "mounts": [] }),
            state_home: root.path().into(),
            env: Environment::new(),
            mcp,
            authorization: crate::plugins::run_credentials::Authorization::new(
                &service,
                Authority::default(),
                &RunCredentials::default(),
            ),
        };
        let mut launch = Launch {
            delivery: None,
            native: None,
            binary: String::new(),
            args: vec![],
            prompt: String::new(),
            wait_input: None,
        };
        let mut execution = Execution {
            s: &service,
            id: id.clone(),
            admission_revision: run["environmentAdmissionRevision"].clone(),
            run: &mut run,
            account: &mut None,
            preparation: None,
            cancel: &CancellationToken::new(),
            checkpoint: &checkpoint,
            sensitive: &History::default(),
            observation: None,
            provider,
            directory: root.path().into(),
            attempt_id: crate::config::id(),
            reservation: None,
            retained: false,
            construction: None,
            turn: crate::config::id(),
            output_probe: None,
        };
        let offered = async || {
            let path = nodes::workspace::runner_plan_path(&service, &runner);
            let plan = nodes::workspace::read_runner_plan(&path).await.unwrap();
            plan["chat"]
                .to_string()
                .contains(r#""CAIRN_BROWSER_GPU":"1""#)
        };

        let placement = json!({
            "nodeId": node, "nativeMode": { "mode": "protected", "generation": null },
        });
        workspace.prepared["backend"] = "firecracker".into();
        execution
            .write_runner_plan(&workspace, &runner, &placement, None, chat.clone(), &launch)
            .await
            .unwrap();
        assert!(!offered().await, "a VM has no graphics card");

        workspace.prepared["backend"] = "native".into();
        execution
            .write_runner_plan(&workspace, &runner, &placement, None, chat.clone(), &launch)
            .await
            .unwrap();
        assert_eq!(offered().await, !disabled, "first turn of {provider:?}");

        // A later turn reuses the environment and follows the switch as it is now.
        service
            .store
            .transaction(move |db| db.put_node_fixture(&switched))
            .await
            .unwrap();
        let held = super::super::checkpoint::HeldEnvironment {
            attempt: runner.clone(),
            generation: "generation".into(),
            expires_at: now() + 1_000,
        };
        checkpoint
            .update(|saved| {
                saved.node_id = Some(Some(node.clone()));
                saved.held_environment = Some(held);
            })
            .await
            .unwrap();
        // The fixture has no controller to answer; the plan is written before.
        execution
            .resume_environment(
                &mut workspace,
                chat,
                &mut launch,
                &mut ResumeWindow::default(),
            )
            .await
            .unwrap_err();
        assert_eq!(offered().await, disabled, "retained turn of {provider:?}");
    }
    service.shutdown.cancel();
}

#[tokio::test]
async fn planned_native_replacement_rechecks_the_placement_before_dispatch() {
    use crate::{attempt_fixture::DbAttemptFixture, node_fixture::DbNodeFixture};
    let root = tempfile::tempdir().unwrap();
    let (service, run) = preparation_fixture(root.path()).await;
    let id = text(&run, "chatId").to_owned();
    for (maintenance, released, ready, first) in [
        (None, false, true, false),
        (Some("draining"), false, false, false),
        (Some("draining"), false, false, true),
        (Some("ready-to-update"), false, false, true),
        (None, true, false, false),
    ] {
        let run = id.clone();
        let node = crate::config::id();
        let runner = crate::config::id();
        let deadline = now() + 60_000;
        service.store.transaction(move |db| {
            db.put_node_fixture(&json!({
                "id": node, "capabilities": { "backend": "native" },
                "maintenance": maintenance,
            }))?;
            db.put_attempt_fixture(&json!({
                "id": runner, "runId": run, "nodeId": node, "released": released,
            }))?;
            let preparing = (!first).then_some(NativeResume::Preparing { deadline });
            let mut saved = RunCheckpoint::from_value(json!({
                "runnerId": runner, "nodeId": node, "nativeResume": preparing,
                "launchedTurn": "original", "nativeResumeQuotaRequired": true,
                "pausedNativeInput": { "messageId": "original", "awaitingDispatch": true },
                "antigravityManualResume": { "messageId": "original", "attemptId": "candidate" },
            }))?;
            saved.progress = Some(crate::worker::progress::Progress::launched(
                "candidate".into(), Some(runner.clone()), None, Some("original".into()), now(),
            ));
            assert_eq!(native_admission_ready(db, &run, &mut saved, &runner)?, ready);
            assert_eq!(saved.native_resume, preparing);
            assert_eq!(saved.native_resume_quota_required, Some(true));
            assert_eq!(saved.turn_pending == Some(true), !ready);
            assert_eq!(saved.manual_antigravity_resume_pending("original"), !ready);
            Ok(())
        }).await.unwrap();
    }
    service.shutdown.cancel();
}

#[tokio::test]
async fn planned_native_staging_stops_on_maintenance_cancel_or_deadline() {
    use axum::{Router, routing::post};
    use tokio::sync::Notify;

    use crate::worker::execution::{MAX_CONTROLLER_RECOVERIES, record_failure_fixture};

    let stage_started = Arc::new(Notify::new());
    let stage = stage_started.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().route(
        "/prepare/attempt",
        post(move || async move {
            stage.notify_one();
            std::future::pending::<axum::Json<Value>>().await
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    for (stop, maintenance, retained, fresh, reconciling) in [
        (true, false, true, false, false),
        (false, false, true, false, false),
        (false, false, true, false, true),
        (false, true, true, false, false),
        (false, true, false, false, false),
        (false, true, false, true, false),
    ] {
        let root = tempfile::tempdir().unwrap();
        let (service, run) = preparation_fixture(root.path()).await;
        let id = text(&run, "chatId").to_owned();
        let mut run = service
            .store
            .update_run_boundary(&id, json!({ "chatExecution": { "messageId": "input" } }))
            .await
            .unwrap();
        let authority = Authority::for_run(&service, &run).await.unwrap();
        let authorization = crate::plugins::run_credentials::Authorization::new(
            &service,
            authority,
            &RunCredentials::default(),
        );
        let native = NativeTurn::register(&service, "attempt").await;
        let preparing = retained.then_some(NativeResume::Preparing {
            deadline: now() + if stop || maintenance { 60_000 } else { 2_000 },
        });
        let saved = RunCheckpoint::from_value(json!({
            "prepared": { "backend": "native", "isolated": true },
            "runnerId": "attempt", "launchedTurn": (!fresh).then_some("input"), "remainingMs": 60_000,
            "controllerRecoveries": MAX_CONTROLLER_RECOVERIES,
            "pausedNativeInput": (!fresh).then(|| json!({ "messageId": "input", "awaitingDispatch": true })),
            "nativeResume": preparing,
            "nativeHistory": reconciling.then(|| json!({
                "messageId": "input", "sessionId": "session",
                "provider": "codex", "requireSaved": true,
            })),
        }))
        .unwrap();
        let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved);
        let cancel = CancellationToken::new();
        let mut account = None;
        let sensitive = History::default();
        let execution = Execution {
            s: &service,
            id,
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
            attempt_id: String::new(),
            reservation: None,
            retained: false,
            construction: None,
            turn: String::new(),
            output_probe: None,
        };
        let preparation = execution.guard_native_preparation(
            Some(&native),
            execution.prepare_remote(&url, "attempt", "remote", &authorization),
        );
        tokio::pin!(preparation);
        tokio::select! {
            result = &mut preparation => panic!("staging ended before the transfer began: {result:?}"),
            () = stage_started.notified() => {}
            () = tokio::time::sleep(Duration::from_secs(30)) => panic!("transfer never began"),
        }
        if stop {
            cancel.cancel();
        } else if maintenance {
            service.worker.pause_native_turn("attempt").await.unwrap();
        }
        let error = tokio::time::timeout(Duration::from_secs(8), preparation)
            .await
            .expect("staging must return promptly")
            .unwrap_err();
        if maintenance {
            assert_eq!(
                error.code.as_deref(),
                Some(crate::worker::held::PAUSE_DURING_ADMISSION)
            );
            record_failure_fixture(&service, &checkpoint, &cancel, &error, &[])
                .await
                .unwrap();
            let id = execution.id.clone();
            service
                .store
                .transaction(move |db| {
                    let saved = RunCheckpoint::load_in(db, &id)?.unwrap();
                    assert_eq!(saved.native_resume, preparing);
                    assert_eq!(saved.launched_turn.as_deref(), (!fresh).then_some("input"));
                    assert_eq!(saved.start_rejected, Some(true));
                    assert_eq!(saved.turn_pending, Some(true));
                    assert_eq!(saved.controller_recoveries(), MAX_CONTROLLER_RECOVERIES);
                    assert_eq!(
                        db.run_state(&id)?.unwrap().status,
                        crate::run_status::RunStatus::Queued
                    );
                    assert!(crate::worker::schedule::finish_recovery(
                        db,
                        &id,
                        Some(&saved)
                    )?);
                    Ok(())
                })
                .await
                .unwrap();
        } else if stop {
            assert_eq!(error.message, "Execution stopped before launch.");
        } else {
            let expected = if reconciling {
                NativeResume::UNCERTAIN_MESSAGE
            } else {
                NativeResume::PREPARATION_EXPIRED
            };
            assert_eq!(error.message, expected);
        }
        service.shutdown.cancel();
    }

    server.abort();
}

#[tokio::test]
async fn remote_preparation_revocation_blocks_publication_and_every_launch() {
    use axum::{Router, routing::post};
    let root = tempfile::tempdir().unwrap();
    let (service, mut run) = preparation_fixture(root.path()).await;
    let authority = crate::capabilities::plugin_packages::Authority::for_run(&service, &run)
        .await
        .unwrap();
    let authorization = crate::plugins::run_credentials::Authorization::new(
        &service,
        authority,
        &RunCredentials::default(),
    );
    let revoked = service.clone();
    let run_id = text(&run, "chatId").to_owned();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let app = Router::new().route(
        "/prepare/attempt",
        post(move || {
            let (s, id) = (revoked.clone(), run_id.clone());
            async move {
                s.store
                    .change_run(
                        &id,
                        crate::runs::RunChanges::cancel_requested_at(Some(now())),
                    )
                    .await
                    .unwrap();
                axum::Json(json!({}))
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let id = text(&run, "chatId").to_owned();
    let checkpoint = Checkpoint::new(
        service.store.clone(),
        id.clone(),
        RunCheckpoint::fresh(Some(60_000)),
    );
    let cancel = CancellationToken::new();
    let mut account = None;
    let sensitive = History::default();
    let mut execution = Execution {
        s: &service,
        id,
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
        attempt_id: String::new(),
        reservation: None,
        retained: false,
        construction: None,
        turn: String::new(),
        output_probe: None,
    };
    let error = execution
        .prepare_remote(
            &format!("http://{address}"),
            "attempt",
            "remote",
            &authorization,
        )
        .await
        .unwrap_err();
    assert_eq!(error.status, 403);
    let workspace = Workspace {
        prepared: json!({ "cwd": root.path() }),
        state_home: root.path().into(),
        env: Environment::new(),
        mcp: json!({}),
        authorization,
    };
    // A separate/retried launch must also recheck, even if a caller already
    // prepared a workspace. The nonexistent binary must never be spawned.
    for _ in 0..2 {
        let launch = Launch {
            delivery: None,
            native: None,
            binary: "/nonexistent-revoked-agent".into(),
            args: vec![],
            prompt: String::new(),
            wait_input: None,
        };
        let error = execution
            .supervise(
                &workspace,
                launch,
                &mut 0,
                &mut LaunchPhase::Preparing,
                RelayOptions::default(),
            )
            .await
            .err()
            .unwrap();
        assert_eq!(error.status, 403);
        assert!(!checkpoint.read(RunCheckpoint::launched).await);
    }
    server.abort();
    service.shutdown.cancel();
}

#[tokio::test]
async fn active_clean_exit_requires_managed_provider_completion() {
    use crate::run_fixture::DbRunFixture;
    let root = tempfile::tempdir().unwrap();
    let service = Service::new(crate::config::Config {
        codex_bin: "codex".into(),
        claude_bin: "claude".into(),
        opencode_bin: "opencode".into(),
        ..crate::config::Config::for_test(root.path())
    })
    .await
    .unwrap();
    for backend in ["native", "firecracker", "shared"] {
        for completed in [false, true] {
            let id = crate::config::id();
            let run_fixture = json!({ "id": id, "taskId": id, "status": "running" });
            service
                .store
                .transaction(move |db| db.add_run_fixture(&run_fixture).map(|_| ()))
                .await
                .unwrap();
            let saved = RunCheckpoint::from_value(json!({
                "prepared": { "backend": backend, "isolated": backend != "shared" },
                "completed": completed, "terminalCode": 0, "remainingMs": null,
            }))
            .unwrap();
            let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved.clone());
            let mut run = service.store.run(&id).await.unwrap();
            let mut account = None;
            let cancel = CancellationToken::new();
            let sensitive = History::default();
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
                attempt_id: String::new(),
                reservation: None,
                retained: false,
                construction: None,
                turn: String::new(),
                output_probe: None,
            };
            let workspace = Workspace {
                prepared: json!({ "output": root.path().join("missing-result").to_string_lossy() }),
                state_home: root.path().into(),
                env: Environment::new(),
                mcp: json!({}),
                authorization: crate::plugins::run_credentials::Authorization::new(
                    &service,
                    Authority::default(),
                    &RunCredentials::default(),
                ),
            };
            execution
                .finish(
                    &workspace,
                    &Exit {
                        code: Some(0),
                        ..Default::default()
                    },
                    &saved,
                    false,
                )
                .await
                .unwrap();
            let state = service.store.run_state(&id).await.unwrap();
            let expected = if completed || backend == "shared" {
                RunStatus::Succeeded
            } else {
                RunStatus::Failed
            };
            assert_eq!(
                state.status, expected,
                "backend={backend}, completed={completed}"
            );
            if expected == RunStatus::Failed {
                assert!(state.error.unwrap().contains("completion was recorded"));
            }
        }
    }
    service.shutdown.cancel();
}

#[test]
fn controller_messages_follow_the_execution_backend() {
    assert_eq!(
        controller_name(&json!({ "snapshot": { "agent": { "access": { "backend": "native" } } } })),
        "Native controller"
    );
    assert_eq!(
        controller_name(
            &json!({ "snapshot": { "agent": { "access": { "backend": "firecracker" } } } })
        ),
        "VM controller"
    );
    assert_eq!(controller_name(&json!({})), "VM controller");
}

#[tokio::test]
async fn antigravity_preparation_preserves_retry_authorization_until_handoff() {
    let root = tempfile::tempdir().unwrap();
    let (service, run) = preparation_fixture(root.path()).await;
    let id = text(&run, "chatId").to_owned();
    let retry = crate::run_retry::Retry::next(
        None,
        crate::run_retry::Cause {
            kind: crate::run_retry::FailureKind::Server,
            message: "The Antigravity model is temporarily unavailable.".into(),
            startup: false,
        },
        now() - 10_000,
    )
    .unwrap();
    service
        .store
        .change_run(
            &id,
            crate::runs::RunChanges {
                session_id: Some(Some("saved-session".into())),
                resume_available: Some(true),
                retry: Some(Some(retry.clone())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut run = service.store.run(&id).await.unwrap();
    let checkpoint = Checkpoint::new(
        service.store.clone(),
        id.clone(),
        RunCheckpoint::fresh(None),
    );
    let cancel = CancellationToken::new();
    let sensitive = History::default();
    let mut execution = Execution {
        s: &service,
        id: id.clone(),
        admission_revision: run["environmentAdmissionRevision"].clone(),
        run: &mut run,
        account: &mut None,
        preparation: None,
        cancel: &cancel,
        checkpoint: &checkpoint,
        sensitive: &sensitive,
        observation: None,
        provider: Provider::Antigravity,
        directory: root.path().join("run"),
        attempt_id: crate::config::id(),
        reservation: None,
        retained: false,
        construction: None,
        turn: String::new(),
        output_probe: None,
    };
    execution.mark_running().await.unwrap();
    assert_eq!(
        service.store.run_state(&id).await.unwrap().retry,
        Some(retry)
    );
    assert!(
        !checkpoint
            .read(|saved| saved.antigravity_replay_refused(Some(&id)))
            .await
    );
    let workspace = Workspace {
        prepared: json!({}),
        state_home: root.path().into(),
        env: Environment::new(),
        mcp: json!({}),
        authorization: crate::plugins::run_credentials::Authorization::new(
            &service,
            Authority::default(),
            &RunCredentials::default(),
        ),
    };
    execution
        .publish_launch(
            &workspace,
            None,
            None,
            None,
            RelayOptions {
                paid_retry: true,
                ..RelayOptions::default()
            },
        )
        .await
        .unwrap();
    let state = service.store.run_state(&id).await.unwrap();
    assert!(state.retry.unwrap().next_attempt_at.is_none());
    assert!(!state.resume_available);
    assert!(
        checkpoint
            .read(|saved| saved.antigravity_replay_refused(Some(&id)))
            .await
    );
    assert!(execution.mark_paid_retry_started().await.is_err());

    // Stop wins while the supervisor is still idle. The automatic retry
    // stays spent, but the owner may resume the saved session manually.
    cancel.cancel();
    execution
        .record_unstarted_relay(
            output::Attempt {
                previously_launched: true,
                antigravity_adapter: true,
            },
            false,
            None,
        )
        .await
        .unwrap();
    let state = service.store.run_state(&id).await.unwrap();
    assert!(state.resume_available);
    assert!(state.retry.unwrap().next_attempt_at.is_none());
    assert!(
        !checkpoint
            .read(|saved| saved.antigravity_replay_refused(Some(&id)))
            .await
    );
    assert!(execution.mark_paid_retry_started().await.is_err());
}

#[tokio::test]
async fn antigravity_recovery_preserves_a_saved_first_session_after_no_send() {
    for saved_after_open in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let (service, mut run) = preparation_fixture(root.path()).await;
        let authority = Authority::for_run(&service, &run).await.unwrap();
        run["snapshot"]["agent"]["provider"] = "antigravity".into();
        let session = crate::config::id();
        run["sessionId"] = json!(saved_after_open.then_some(session.as_str()));
        run["chatExecution"] = json!({ "messageId": "first-turn" });
        let workspace = Workspace {
            prepared: json!({ "cwd": root.path() }),
            state_home: root.path().into(),
            env: Environment::new(),
            mcp: json!({}),
            authorization: crate::plugins::run_credentials::Authorization::new(
                &service,
                authority,
                &RunCredentials::default(),
            ),
        };
        let id = text(&run, "chatId").to_owned();
        let mut saved = RunCheckpoint::fresh(None);
        if saved_after_open {
            saved.launched = Some(false);
            saved.antigravity_manual_resume =
                Some(super::super::checkpoint::AntigravityManualResume {
                    message_id: "first-turn".into(),
                    attempt_id: None,
                });
        } else {
            saved.record_launch(Some("first-turn".into()));
        }
        let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved);
        let cancel = CancellationToken::new();
        let sensitive = History::default();
        let execution = Execution {
            s: &service,
            id,
            admission_revision: run["environmentAdmissionRevision"].clone(),
            run: &mut run,
            account: &mut None,
            preparation: None,
            cancel: &cancel,
            checkpoint: &checkpoint,
            sensitive: &sensitive,
            observation: None,
            provider: Provider::Antigravity,
            directory: root.path().join("run"),
            attempt_id: String::new(),
            reservation: None,
            retained: false,
            construction: None,
            turn: String::new(),
            output_probe: None,
        };
        let result = execution.resume_session(&workspace).await;
        if saved_after_open {
            assert_eq!(result.unwrap().as_deref(), Some(session.as_str()));
            continue;
        }
        let error = result.unwrap_err();
        assert_eq!(
            error.code.as_deref(),
            Some("antigravity_session_unconfirmed")
        );
        let saved = checkpoint.snapshot().await;
        assert!(saved.antigravity_replay_refused(Some("first-turn")));
    }
}

#[tokio::test]
async fn mode_restart_before_first_session_preserves_available_sessions_and_other_recovery_rules() {
    let root = tempfile::tempdir().unwrap();
    let s = Service::new(crate::config::Config {
        data_dir: root.path().join("data"),
        home: root.path().join("home"),
        workspace_roots: vec![root.path().into()],
        public_url: "http://localhost:4310".into(),
        host: "127.0.0.1".into(),
        port: 0,
        codex_bin: Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tests/fixtures/codex.mjs")
            .to_string_lossy()
            .into_owned(),
        claude_bin: "/bin/false".into(),
        opencode_bin: "/bin/false".into(),
        opencode_go_usage_url: crate::accounts::opencode::USAGE_URL.into(),
        antigravity_bin: "agy".into(),
        concurrency: 1,
        logger: false,
        worker_enabled: false,
        runner_url: String::new(),
    })
    .await
    .unwrap();
    for provider in ["codex", "claude", "opencode"] {
        let mut run = json!({
            "isolated": true, "nativeModeInterruption": crate::config::id(),
            "snapshot": { "agent": { "provider": provider, "access": { "backend": "native" } } },
        });
        assert!(
            saved_session(&s, &run, root.path(), root.path(), true)
                .await
                .unwrap()
                .is_none(),
            "{provider}"
        );
        run["sessionId"] = if provider == "opencode" {
            "ses_saved"
        } else {
            "saved-session"
        }
        .into();
        assert_eq!(
            saved_session(&s, &run, root.path(), root.path(), true)
                .await
                .unwrap()
                .as_deref(),
            run["sessionId"].as_str(),
            "{provider}"
        );
        run["sessionId"] = Value::Null;
        run["nativeModeInterruption"] = Value::Null;
        assert!(
            saved_session(&s, &run, root.path(), root.path(), true)
                .await
                .is_err(),
            "{provider}"
        );
        run["nativeModeInterruption"] = crate::config::id().into();
        run["snapshot"]["agent"]["access"]["backend"] = "firecracker".into();
        assert!(
            saved_session(&s, &run, root.path(), root.path(), true)
                .await
                .is_err(),
            "{provider}"
        );
    }
    let run = json!({
        "isolated": true, "nativeModeInterruption": crate::config::id(),
        "snapshot": { "agent": { "provider": "antigravity", "access": { "backend": "native" } } },
    });
    assert!(
        saved_session(&s, &run, root.path(), root.path(), false)
            .await
            .is_err()
    );
}

fn save_during_fetch(
    service: Arc<Service>,
    reduce: bool,
) -> std::cell::Cell<Option<futures_util::future::BoxFuture<'static, ()>>> {
    std::cell::Cell::new(Some(Box::pin(async move {
        let mut profile = service
            .store
            .agent(crate::config::MAIN_AGENT_ID)
            .await
            .unwrap()
            .unwrap();
        if reduce {
            profile.settings.access.sandbox = "read-only".into();
        }
        let saved = service
            .save_profile(
                crate::agents::SaveProfile::Replace(cairn_contracts::ReplaceAgentInput {
                    agent_id: profile.id,
                    revision: profile.revision.clone(),
                    settings: profile.settings,
                    review: cairn_contracts::AgentReview::default(),
                }),
                crate::service::AgentEditor::Owner,
                |_| Ok(()),
            )
            .await
            .unwrap();
        assert_ne!(saved.revision, profile.revision);
    })))
}

#[tokio::test]
async fn agent_save_during_fetch_preserves_held_wait() {
    check_held_wait_after_save(false).await;
    check_held_wait_after_save(true).await;
}

async fn check_held_wait_after_save(shutdown: bool) {
    use crate::background_jobs::protocol::{Event, Request};
    use crate::plugins::run_credentials::AFTER_REVISION;
    use axum::{Json, Router, routing::post};

    let root = tempfile::tempdir().unwrap();
    let (original, mut run) = preparation_fixture(root.path()).await;
    let mut service = (*original).clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    service.config.runner_url = format!("http://{}", listener.local_addr().unwrap());
    let service = Arc::new(service);
    let observed = Arc::new(tokio::sync::Notify::new());
    let signal = observed.clone();
    let router = Router::new().route(
        "/runs/attempt/environment",
        post(move |Json(request): Json<Request>| async move {
            match request {
                Request::JobStatus { request_id, job_id } => {
                    signal.notify_one();
                    Json(Event::JobStatus {
                        request_id,
                        job_id,
                        outcome: crate::background_jobs::Outcome::Running,
                    })
                }
                Request::Close { request_id } => Json(Event::Accepted { request_id }),
                _ => panic!("unexpected observation"),
            }
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let id = text(&run, "chatId").to_owned();
    let fixture_id = id.clone();
    service
        .store
        .transaction(move |db| {
            let id = &fixture_id;
            db.change_run(
                id,
                crate::runs::RunChanges {
                    status: Some(RunStatus::Succeeded),
                    session_id: Some(Some("saved-session".into())),
                    ..Default::default()
                },
            )?;
            let mut chat = db.conversation(id)?.unwrap();
            let job = crate::config::id();
            chat.wakeup = Some(serde_json::from_value(json!({
                "id": "wake",
                "messageId": "previous",
                "reason": "Wait",
                "seconds": 60,
                "createdAt": now(),
                "wakeAt": now() + 60_000,
                "condition": { "type": "job_finished", "jobId": job },
            }))?);
            db.save_conversation(&chat)?;
            db.0.execute(
                "INSERT INTO background_jobs VALUES('request',?,'attempt',?,'hash',NULL)",
                rusqlite::params![id, job],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    service.worker.job_contexts.lock().await.insert(
        id.clone(),
        crate::worker::jobs::JobContext::new(History::default()),
    );
    let mut saved = RunCheckpoint::fresh(None);
    saved.prepared = Some(Some(json!({ "backend": "native", "isolated": true })));
    saved.completed = Some(true);
    saved.runner_id = Some(Some("attempt".into()));
    saved.held_environment = Some(super::super::checkpoint::HeldEnvironment {
        attempt: "attempt".into(),
        generation: "generation".into(),
        expires_at: now() + 60_000,
    });
    let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved);
    checkpoint.persist().await.unwrap();
    let mut workspace = Workspace {
        prepared: json!({ "backend": "native" }),
        state_home: root.path().into(),
        env: Environment::new(),
        mcp: json!({}),
        authorization: crate::plugins::run_credentials::Authorization::new(
            &service,
            Authority::default(),
            &RunCredentials::default(),
        ),
    };
    let mut execution = Execution {
        s: &service,
        id: id.clone(),
        admission_revision: run["environmentAdmissionRevision"].clone(),
        run: &mut run,
        account: &mut None,
        preparation: None,
        cancel: &CancellationToken::new(),
        checkpoint: &checkpoint,
        sensitive: &History::default(),
        observation: None,
        provider: Provider::Codex,
        directory: root.path().join("run"),
        attempt_id: "attempt".into(),
        reservation: None,
        retained: true,
        construction: None,
        turn: String::new(),
        output_probe: None,
    };
    let mut window = ResumeWindow::default();
    let hook = save_during_fetch(service.clone(), false);
    if shutdown {
        let save = hook.take().unwrap();
        let stopping = service.shutdown.clone();
        hook.set(Some(Box::pin(async move {
            save.await;
            stopping.cancel();
        })));
    }
    let wait = AFTER_REVISION.scope(
        hook,
        execution.wait_for_next_turn(&mut workspace, &mut window),
    );
    tokio::select! {
        result = wait => {
            let saved = checkpoint.snapshot().await;
            if shutdown {
                assert!(!result.unwrap());
                assert_eq!(saved.settled().unwrap().status, RunStatus::Succeeded);
            } else {
                let outcome = saved.settled().map(|s| (&s.status, &s.error));
                panic!("lost held wait: {result:?}, outcome: {outcome:?}");
            }
        }
        () = observed.notified() => assert!(!shutdown),
        () = tokio::time::sleep(Duration::from_secs(5)) => panic!("job observation did not resume"),
    }
    server.abort();
    let saved = RunCheckpoint::load(&service.store, &id)
        .await
        .unwrap()
        .unwrap();
    if !shutdown {
        assert_eq!(saved.held_environment.unwrap().generation, "generation");
    } else {
        assert!(saved.held_environment.is_none());
    }
    assert_eq!(
        service.store.run(&id).await.unwrap()["sessionId"],
        "saved-session"
    );
    assert_eq!(
        service
            .store
            .conversation_boundary(&id)
            .await
            .unwrap()
            .unwrap()["wakeup"]["id"],
        "wake"
    );
}

#[tokio::test]
async fn agent_save_during_fetch_rebuilds_launch_authority_and_refuses_reduced_access() {
    use crate::{agent_fixture::AgentFixture, plugins::run_credentials::AFTER_REVISION};
    let root = tempfile::tempdir().unwrap();
    let (service, mut run) = preparation_fixture(root.path()).await;
    let codex_home = service.config.home.join(".codex");
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::write(codex_home.join("cairn-managed-auth"), b"1").unwrap();
    let id = text(&run, "chatId").to_owned();
    let requester = service
        .agent_fixture(
            json!({
                "name": "Requester",
                "access": { "delegation": true },
            }),
            None,
        )
        .await
        .unwrap();
    let requester_id = text(&requester, "id").to_owned();
    let child = id.clone();
    service
        .store
        .transaction(move |db| {
            let parent = crate::config::id();
            db.save_conversation_boundary(&json!({ "id": parent, "agentId": requester_id }))?;
            db.save_lineage(
                &child,
                Some(&cairn_contracts::ConversationRequester {
                    chat_id: parent,
                    request_id: None,
                }),
            )
        })
        .await
        .unwrap();

    let checkpoint = Checkpoint::new(
        service.store.clone(),
        id.clone(),
        RunCheckpoint::fresh(None),
    );
    let mut execution = Execution {
        s: &service,
        id: id.clone(),
        admission_revision: run["environmentAdmissionRevision"].clone(),
        run: &mut run,
        account: &mut None,
        preparation: None,
        cancel: &CancellationToken::new(),
        checkpoint: &checkpoint,
        sensitive: &History::default(),
        observation: None,
        provider: Provider::Codex,
        directory: service.config.data_dir.join("runs").join(&id),
        attempt_id: String::new(),
        reservation: None,
        retained: false,
        construction: None,
        turn: String::new(),
        output_probe: None,
    };
    execution.mark_running().await.unwrap();
    let mut workspace = AFTER_REVISION
        .scope(
            save_during_fetch(service.clone(), false),
            execution.prepare_workspace(false, &mut Operation::new("agent_prepare", &id, "access")),
        )
        .await
        .unwrap();
    workspace.authorization.recheck().await.unwrap();
    let initial = workspace.authorization.clone();

    // A save between the idle supervisor's preflight and its launch claim
    // must roll back publication without spending a provider attempt.
    service
        .agent_fixture(json!({}), Some(crate::config::MAIN_AGENT_ID))
        .await
        .unwrap();
    let error = execution
        .publish_launch(
            &workspace,
            None,
            None,
            None,
            RelayOptions {
                paid_retry: true,
                ..RelayOptions::default()
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(
        execution
            .preparation_failure(LaunchPhase::Preparing, error)
            .await
            .unwrap(),
        Attempt::Reprepare
    ));
    let unstarted = checkpoint.snapshot().await;
    assert!(!unstarted.launched());
    assert!(unstarted.progress.is_none());
    assert!(unstarted.antigravity_paid_turn.is_none());

    checkpoint
        .update(|saved| {
            saved.runner_id = Some(Some("held".into()));
            saved.held_environment = Some(super::super::checkpoint::HeldEnvironment {
                attempt: "held".into(),
                generation: "generation".into(),
                expires_at: now() + 60_000,
            });
        })
        .await
        .unwrap();
    AFTER_REVISION
        .scope(
            save_during_fetch(service.clone(), false),
            execution.prepare_retained_turn(&mut workspace),
        )
        .await
        .unwrap();
    assert!(initial.recheck().await.is_err());
    workspace.authorization.recheck().await.unwrap();

    // A requester save after preparation also invalidates the first
    // pre-dispatch check. The provider must not receive the stale plan.
    execution.retained = true;
    service
        .agent_fixture(json!({}), Some(text(&requester, "id")))
        .await
        .unwrap();
    let attempt = Box::pin(execution.attempt(
        &mut workspace,
        Some("session"),
        &mut 0,
        false,
        &mut ResumeWindow::default(),
    ))
    .await
    .unwrap();
    assert!(matches!(attempt, Attempt::Reprepare));
    let stale = workspace.authorization.recheck().await.unwrap_err();
    assert!(
        execution
            .preparation_failure(LaunchPhase::Submitted, stale)
            .await
            .is_err()
    );
    execution.discard_preparation().await.unwrap();
    execution
        .prepare_retained_workspace(&mut workspace)
        .await
        .unwrap();
    workspace.authorization.recheck().await.unwrap();

    // The local node is still allowed but another held node is not.
    checkpoint
        .update(|saved| saved.node_id = Some(Some(crate::config::id())))
        .await
        .unwrap();
    let error = execution
        .prepare_retained_workspace(&mut workspace)
        .await
        .unwrap_err();
    assert_eq!(
        error.message,
        "This agent cannot use the observed execution node."
    );
    checkpoint
        .update(|saved| saved.node_id = None)
        .await
        .unwrap();

    let error = AFTER_REVISION
        .scope(
            save_during_fetch(service.clone(), true),
            execution.prepare_retained_turn(&mut workspace),
        )
        .await
        .unwrap_err();
    assert!(
        error.message.contains("Agent access was reduced"),
        "{error}"
    );
    assert!(workspace.authorization.recheck().await.is_err());
}

#[tokio::test]
async fn agent_save_during_remote_staging_retires_the_unsubmitted_copy_before_retry() {
    check_stale_admission(false).await;
    check_stale_admission(true).await;
}

async fn check_stale_admission(provider: bool) {
    use crate::agent_fixture::AgentFixture;

    let root = tempfile::tempdir().unwrap();
    let (service, mut run) = preparation_fixture(root.path()).await;
    // A remote copy already belongs to its admission. A new preparation
    // must fence that copy, even though no provider launch was attempted.
    let retired = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let receipt = retired.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let remote = service.clone();
    let runner = crate::config::id();
    let router = axum::Router::new()
        .route(
            &format!("/prepare/{runner}"),
            axum::routing::post(move || async move {
                remote
                    .agent_fixture(json!({}), Some(crate::config::MAIN_AGENT_ID))
                    .await
                    .unwrap();
                axum::http::StatusCode::NO_CONTENT
            }),
        )
        .route(
            &format!("/runs/{runner}"),
            axum::routing::delete(move || async move {
                receipt.store(true, std::sync::atomic::Ordering::SeqCst);
                axum::http::StatusCode::NO_CONTENT
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut local = (*service).clone();
    local.config.runner_url = url.clone();
    let service = Arc::new(local);
    let id = text(&run, "chatId").to_owned();
    let checkpoint = Checkpoint::new(
        service.store.clone(),
        id.clone(),
        RunCheckpoint::fresh(None),
    );
    let execution = Execution {
        s: &service,
        id: id.clone(),
        admission_revision: run["environmentAdmissionRevision"].clone(),
        run: &mut run,
        account: &mut None,
        preparation: None,
        cancel: &CancellationToken::new(),
        checkpoint: &checkpoint,
        sensitive: &History::default(),
        observation: None,
        provider: Provider::Codex,
        directory: service.config.data_dir.join("runs").join(&id),
        attempt_id: String::new(),
        reservation: None,
        retained: false,
        construction: None,
        turn: String::new(),
        output_probe: None,
    };

    let authority = Authority::for_run(&service, execution.run).await.unwrap();
    let initial = crate::plugins::run_credentials::Authorization::new(
        &service,
        authority,
        &RunCredentials::default(),
    );
    let mut state = service.store.run_state(&id).await.unwrap();
    let cause = crate::run_retry::Cause::classify(
        &json!({ "code": "server_overloaded", "message": "busy" }),
    )
    .unwrap();
    if provider {
        state.retry = Some(crate::run_retry::Retry::next(None, cause.clone(), now()).unwrap());
        service
            .store
            .change_run(
                &id,
                crate::runs::RunChanges {
                    retry: Some(state.retry.clone()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }
    checkpoint
        .update(|saved| {
            saved.runner_id = Some(Some("previous".into()));
            if provider {
                saved.retry_cause = Some(Some(cause));
                saved.provider_retry_reservation = Some("previous".into());
            } else {
                saved.controller_recoveries =
                    Some(super::super::execution::MAX_CONTROLLER_RECOVERIES);
                saved.controller_recovery_reservation = Some("previous".into());
            }
            saved.bind_paid_admission(&runner, &state);
            assert!(saved.pending_paid_admission.is_some());
            saved.prepared = Some(Some(json!({ "backend": "firecracker", "isolated": true })));
        })
        .await
        .unwrap();
    let plans = service.config.data_dir.join("runner-plans");
    std::fs::create_dir_all(&plans).unwrap();
    let plan = plans.join(format!("{runner}.json"));
    let other = plans.join(format!("{}.json", crate::config::id()));
    std::fs::write(&plan, b"{}").unwrap();
    std::fs::write(&other, b"{}").unwrap();
    let error = execution
        .prepare_remote(&url, &runner, "remote", &initial)
        .await
        .unwrap_err();
    assert!(matches!(
        execution
            .preparation_failure(LaunchPhase::Admitted, error)
            .await
            .unwrap(),
        Attempt::Reprepare
    ));
    assert!(retired.load(std::sync::atomic::Ordering::SeqCst));
    assert!(!plan.exists());
    assert!(other.exists());
    server.abort();

    let mut saved = checkpoint.snapshot().await;
    saved.bind_paid_admission("replacement", &state);
    saved.start_rejected = Some(true);
    let restored = saved.restore_capacity_rejection(&state);
    assert_eq!(saved.has_controller_recovery_reservation(), !provider);
    assert_eq!(saved.has_provider_retry_reservation(), provider);
    assert_eq!(restored.is_some(), provider);
}

#[tokio::test]
async fn stale_preparation_detaches_only_its_unpublished_worktree() {
    let root = tempfile::tempdir().unwrap();
    let (service, mut run) = preparation_fixture(root.path()).await;
    let mut service = (*service).clone();
    service.config.runner_url.clear();
    let source = root.path().join("source");
    std::fs::create_dir(&source).unwrap();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .current_dir(&source)
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success());
        String::from_utf8(output.stdout).unwrap()
    };
    git(&["init", "-q", "-b", "main"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.invalid",
        "commit",
        "--allow-empty",
        "-m",
        "seed",
    ]);
    let before = git(&["worktree", "list", "--porcelain"]);
    let id = crate::config::id();
    run["snapshot"]["projects"] = json!([{
        "id": id,
        "name": "Local project",
        "path": source,
        "sourceMode": "local",
        "baseBranch": "main",
    }]);
    let directory = service
        .config
        .data_dir
        .join("runs")
        .join(text(&run, "chatId"));
    let pending = directory.join("workspace");
    let target = pending.clone();
    let authority = Authority::default().with_guard(move |_| {
        if target.join(".git").is_file() {
            return Err(Error::forbidden("Stale after checkout").with_stale_agent_revision());
        }
        Ok(())
    });
    let credentials = RunCredentials::default();
    let authorization =
        crate::plugins::run_credentials::Authorization::new(&service, authority, &credentials);
    let mut seed = execution::UnpublishedSeed::default();
    let error = execution::prepare_authorized(
        &run,
        &service.config,
        &credentials,
        None,
        None,
        &authorization,
        &mut seed,
    )
    .await
    .unwrap_err();
    assert!(error.stale_agent_revision, "{error}");
    assert_ne!(git(&["worktree", "list", "--porcelain"]), before);

    seed.discard(&service, &run).await.unwrap();
    assert!(!pending.exists());
    assert_eq!(git(&["worktree", "list", "--porcelain"]), before);
}

#[tokio::test]
async fn agent_save_during_resume_acknowledgement_only_reauthorizes_the_relay() {
    check_accepted_relay("firecracker").await;
    check_accepted_relay("native").await;
}

async fn check_accepted_relay(backend: &str) {
    use crate::{
        agent_fixture::AgentFixture,
        background_jobs::protocol::{Event, Request},
        config::MAIN_AGENT_ID,
    };
    use axum::{
        Json, Router,
        routing::{get, post},
    };
    use std::sync::atomic::{AtomicUsize, Ordering};

    let root = tempfile::tempdir().unwrap();
    let (original, mut run) = preparation_fixture(root.path()).await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut service = (*original).clone();
    service.config.runner_url = format!("http://{}", listener.local_addr().unwrap());
    let service = Arc::new(service);
    let id = text(&run, "chatId").to_owned();
    let runner = crate::config::id();
    let turn = crate::config::id();
    let submissions = Arc::new(AtomicUsize::new(0));
    let count = submissions.clone();
    let router = Router::new()
        .route(
            &format!("/runs/{runner}/resume-clock"),
            get(|| async {
                Json(json!({
                    "bootMs": 25_000,
                    "bootId": "8dd78a26-714b-4249-a29a-ce8a88995b93",
                }))
            }),
        )
        .route(
            &format!("/runs/{runner}/environment"),
            post(move |Json(request): Json<Request>| async move {
                let Request::ResumeTurn { request_id, .. } = request else {
                    panic!("expected one retained continuation");
                };
                count.fetch_add(1, Ordering::SeqCst);
                original
                    .agent_fixture(json!({}), Some(MAIN_AGENT_ID))
                    .await
                    .unwrap();
                Json(Event::Accepted { request_id })
            }),
        );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let mut saved = RunCheckpoint::fresh(None);
    saved.runner_id = Some(Some(runner.clone()));
    saved.held_environment = Some(super::super::checkpoint::HeldEnvironment {
        attempt: runner.clone(),
        generation: "held".into(),
        expires_at: now() + 60_000,
    });
    let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved);
    checkpoint.persist().await.unwrap();
    let prepared = json!({ "backend": backend, "isolated": true });
    let plans = service.config.data_dir.join("runner-plans");
    std::fs::create_dir_all(&plans).unwrap();
    std::fs::write(plans.join(format!("{runner}.json")), prepared.to_string()).unwrap();
    let mut workspace = Workspace {
        prepared,
        state_home: root.path().into(),
        env: Environment::new(),
        mcp: json!({}),
        authorization: crate::plugins::run_credentials::Authorization::new(
            &service,
            Authority::default(),
            &RunCredentials::default(),
        ),
    };
    let mut execution = Execution {
        s: &service,
        id: id.clone(),
        admission_revision: run["environmentAdmissionRevision"].clone(),
        run: &mut run,
        account: &mut None,
        preparation: None,
        cancel: &CancellationToken::new(),
        checkpoint: &checkpoint,
        sensitive: &History::default(),
        observation: None,
        provider: Provider::Codex,
        directory: service.config.data_dir.join("runs").join(&id),
        attempt_id: crate::config::id(),
        reservation: None,
        retained: true,
        construction: None,
        turn: turn.clone(),
        output_probe: None,
    };
    execution
        .prepare_retained_turn(&mut workspace)
        .await
        .unwrap();
    let mut launch = Launch {
        delivery: None,
        native: None,
        binary: String::new(),
        args: vec![],
        prompt: String::new(),
        wait_input: None,
    };
    execution
        .resume_environment(
            &mut workspace,
            json!({}),
            &mut launch,
            &mut ResumeWindow::default(),
        )
        .await
        .unwrap();
    assert!(
        workspace
            .authorization
            .recheck()
            .await
            .unwrap_err()
            .stale_agent_revision
    );
    execution
        .authorize_relay(&workspace, LaunchPhase::Submitted)
        .await
        .unwrap();
    assert_eq!(launch.args, ["runner-client", &runner]);
    assert_eq!(workspace.env["CAIRN_PROVIDER_TURN"], turn);

    // Native maintenance must be able to attach a read-only relay for
    // this same accepted turn even when shutdown overlaps the save.
    if backend == "native" {
        service.shutdown.cancel();
        execution
            .authorize_relay(&workspace, LaunchPhase::Submitted)
            .await
            .unwrap();
    }

    service
        .agent_fixture(
            json!({ "access": { "sandbox": "read-only" } }),
            Some(MAIN_AGENT_ID),
        )
        .await
        .unwrap();
    let denied = execution
        .authorize_relay(&workspace, LaunchPhase::Submitted)
        .await
        .unwrap_err();
    assert!(
        denied.message.contains("Agent access was reduced"),
        "{denied}"
    );
    assert_eq!(submissions.load(Ordering::SeqCst), 1);
    assert!(plans.join(format!("{runner}.json")).is_file());
    server.abort();
}

#[tokio::test]
async fn agent_save_during_oauth_rotation_does_not_repeat_the_exchange() {
    check_rotated_credential(AfterRotation::Retry).await;
    check_rotated_credential(AfterRotation::NewSignIn).await;
    check_rotated_credential(AfterRotation::Disconnect).await;
    check_rotated_credential(AfterRotation::ReduceThenDisconnect).await;
}

enum AfterRotation {
    Retry,
    NewSignIn,
    Disconnect,
    ReduceThenDisconnect,
}

async fn check_rotated_credential(next: AfterRotation) {
    use crate::{
        agent_fixture::AgentFixture,
        plugins::{connections, management, oauth, registry},
    };
    use axum::{Json, Router, routing::post};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let root = tempfile::tempdir().unwrap();
    let (service, run) = preparation_fixture(root.path()).await;
    let package = registry::active(&service, "gmail").await.unwrap();
    let mut connection = connections::Connection::draft(
        &crate::config::id(),
        "gmail",
        json!({ "clientId": "fixture" }),
        Vec::new(),
    );
    connection.enabled = true;
    connection.name = "Fixture".into();
    connection.revision = crate::config::id();
    let saved = connection.clone();
    service
        .store
        .transaction(move |db| db.save_plugin_instance(&saved))
        .await
        .unwrap();
    let key = connections::credential_key(&connection.id);
    let expired = json!({
        "token": "expired",
        "oauth": {
            "tokenUrl": "https://oauth2.googleapis.com/token",
            "clientId": "fixture",
            "refreshToken": "first-use-only",
            "expiresAt": 0,
        },
    });
    service.vault.set(&key, &expired).await.unwrap();
    let requests = Arc::new(AtomicUsize::new(0));
    let count = requests.clone();
    let saving = service.clone();
    let reduced = matches!(next, AfterRotation::ReduceThenDisconnect);
    let (origin, server) = crate::common::serve_locally(
        Router::new()
            .route(
                "/token",
                post(move || async move {
                    if count.fetch_add(1, Ordering::SeqCst) != 0 {
                        return Json(json!({ "error": "invalid_grant" }));
                    }
                    let edit = if reduced {
                        json!({ "access": { "sandbox": "read-only" } })
                    } else {
                        json!({})
                    };
                    saving
                        .agent_fixture(edit, Some(crate::config::MAIN_AGENT_ID))
                        .await
                        .unwrap();
                    Json(json!({
                        "token_type": "Bearer",
                        "access_token": "fixture-access",
                        "refresh_token": "replacement",
                        "expires_in": 3600,
                    }))
                }),
            )
            .route(
                "/revoke",
                post(|body: String| async move {
                    if body == "token=replacement" {
                        axum::http::StatusCode::OK
                    } else {
                        axum::http::StatusCode::BAD_REQUEST
                    }
                }),
            ),
    )
    .await;
    service.plugins.route_http_to(Some(origin));
    let authority = async || {
        management::Authority::host_fetch(
            Authority::for_run(&service, &run).await.unwrap(),
            connection.clone(),
            &package,
        )
    };
    let stale = authority().await;
    let error = oauth::access_token_managed(&service, &connection, Some(&stale))
        .await
        .unwrap_err();
    assert_eq!(error.stale_agent_revision, !reduced, "{error}");
    assert_eq!(error.status, 403);
    assert!(service.vault.get(&key).await.unwrap().as_ref() == Some(&expired));

    // A caller with only stale proof may neither consume nor publish the rotation.
    let error = oauth::access_token_managed(&service, &connection, Some(&stale))
        .await
        .unwrap_err();
    assert_eq!(error.stale_agent_revision, !reduced);
    assert_eq!(error.status, 403);
    assert!(service.vault.get(&key).await.unwrap().as_ref() == Some(&expired));

    if matches!(
        next,
        AfterRotation::Disconnect | AfterRotation::ReduceThenDisconnect
    ) {
        let result = oauth::disconnect(&service, "gmail", &connection.id, |_| Ok(()), None)
            .await
            .unwrap();
        assert_eq!(result["revoked"], true);
        assert!(service.vault.get(&key).await.unwrap().is_none());
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        server.abort();
        return;
    }

    if matches!(next, AfterRotation::NewSignIn) {
        // Even a new sign-in with identical metadata owns a different vault entry.
        service.vault.set(&key, &expired).await.unwrap();
        let current = authority().await;
        let error = oauth::access_token_managed(&service, &connection, Some(&current))
            .await
            .unwrap_err();
        assert!(error.is_unauthorized());
        assert_eq!(requests.load(Ordering::SeqCst), 2);
        assert!(service.vault.get(&key).await.unwrap().as_ref() == Some(&expired));
        server.abort();
        return;
    }

    let current = authority().await;
    let token = oauth::access_token_managed(&service, &connection, Some(&current))
        .await
        .unwrap();
    assert!(token.as_deref() == Some("fixture-access"));
    let saved = service.vault.get(&key).await.unwrap().unwrap();
    assert!(saved["oauth"]["refreshToken"] == "replacement");
    assert_eq!(requests.load(Ordering::SeqCst), 1);
    server.abort();
}

#[tokio::test]
async fn native_initial_stop_and_run_timeout_restore_unsent_input_without_retry() {
    use crate::{background_jobs::protocol::NativeRecoveryRefusal, run_fixture::DbRunFixture};

    for stopped in [true, false] {
        let root = tempfile::tempdir().unwrap();
        let (service, mut run) = preparation_fixture(root.path()).await;
        let id = text(&run, "chatId").to_owned();
        let owner = id.clone();
        let saved = service
            .store
            .transaction(move |db| {
                db.put_message(&json!({
                    "id": "first",
                    "chatId": owner,
                    "text": "Question",
                    "status": "sending",
                    "createdAt": 1,
                }))?;
                let original = db.conversation_message(&owner, "first")?.unwrap();
                db.update_run_boundary(
                    &owner,
                    &json!({
                        "chatMessageDigest": crate::conversation_writers::entry_digest(&original)?,
                        "chatExecution": {
                            "messageId": "first",
                            "text": "Question",
                            "attachments": [],
                            "recovery": true,
                        },
                    }),
                )?;
                if stopped {
                    db.change_run(
                        &owner,
                        crate::runs::RunChanges {
                            cancel_requested_at: Some(Some(now())),
                            ..Default::default()
                        },
                    )?;
                }
                let mut saved = RunCheckpoint::from_value(json!({
                    "runnerId": "attempt",
                    "launched": true,
                    "launchedBefore": false,
                    "launchedTurn": "first",
                    "nativeInitialTurn": "turn",
                    "antigravityControllerTurn": stopped.then_some("turn"),
                    "remainingMs": null,
                    "prepared": { "backend": "native", "isolated": true },
                }))?;
                saved.progress = Some(crate::worker::progress::Progress::launched(
                    "execution".into(),
                    Some("attempt".into()),
                    None,
                    Some("first".into()),
                    now(),
                ));
                saved.store_in(db, &owner)?;
                Ok(saved)
            })
            .await
            .unwrap();
        let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved.clone());
        let cancel = CancellationToken::new();
        if stopped {
            cancel.cancel();
        }
        let execution = Execution {
            s: &service,
            id: id.clone(),
            admission_revision: run["environmentAdmissionRevision"].clone(),
            run: &mut run,
            account: &mut None,
            preparation: None,
            cancel: &cancel,
            checkpoint: &checkpoint,
            sensitive: &History::default(),
            observation: None,
            provider: if stopped {
                Provider::Antigravity
            } else {
                Provider::Codex
            },
            directory: root.path().into(),
            attempt_id: String::new(),
            reservation: None,
            retained: false,
            construction: None,
            turn: "turn".into(),
            output_probe: None,
        };
        let workspace = Workspace {
            prepared: json!({ "backend": "native" }),
            state_home: root.path().into(),
            env: Environment::new(),
            mcp: json!({}),
            authorization: crate::plugins::run_credentials::Authorization::new(
                &service,
                Authority::default(),
                &RunCredentials::default(),
            ),
        };
        let exit = Exit {
            timed_out: !stopped,
            code: Some(143),
            ..Default::default()
        };
        execution
            .finish(&workspace, &exit, &saved, false)
            .await
            .unwrap();
        service
            .store
            .transaction(move |db| {
                let mut saved = RunCheckpoint::load_in(db, &id)?.unwrap();
                // An early queue resume must not consume the provisional Stop.
                crate::chats::pause_in(db, &id, false)?;
                let pending = db.conversation_message(&id, "first")?.unwrap();
                assert_eq!(pending.status, cairn_contracts::MessageStatus::Sending);
                assert!(db.run_state(&id)?.unwrap().recovery_pending);
                let receipt = NativeRecoveryRefusal {
                    attempt_id: "attempt".into(),
                    turn_id: "turn".into(),
                    message: "Unsent".into(),
                    capacity: false,
                };
                assert!(saved.settle_native_recovery_refusal_in(db, &id, &receipt)?);
                assert!(!saved.launched());
                assert!(!saved.antigravity_replay_refused(Some("first")));
                saved.store_in(db, &id)?;
                assert!(!super::super::schedule::finish_recovery(
                    db,
                    &id,
                    Some(&saved)
                )?);
                let state = db.run_state(&id)?.unwrap();
                assert!(!state.recovery_pending);
                assert_eq!(
                    state.status,
                    if stopped {
                        RunStatus::Cancelled
                    } else {
                        RunStatus::Failed
                    }
                );
                assert!(state.retry.is_none());
                let events = db.events_fixture(&id, 0, 100)?;
                let terminal = events.iter().filter(|event| {
                    event["type"] == "status" && event["text"] == state.status.as_str()
                });
                assert_eq!(terminal.count(), 1);

                let mut message = db.conversation_message(&id, "first")?.unwrap();
                message.status = cairn_contracts::MessageStatus::Queued;
                message.text = "Edited".into();
                db.save_message(&message)?;
                let resume =
                    || super::super::control::requeue(db, &id, Some("first"), None, None, None);
                assert!(resume().unwrap_err().message.contains("Resume the queue"));
                message.status = cairn_contracts::MessageStatus::Cancelled;
                message.text = "Question".into();
                db.save_message(&message)?;
                assert!(resume().unwrap_err().message.contains("Resume the queue"));
                message.status = cairn_contracts::MessageStatus::Queued;
                db.save_message(&message)?;
                // Legacy Codex receipts can prove a refusal, but do not
                // attest to the content of a later editable message.
                let digest = crate::conversation_writers::entry_digest(&message)?;
                db.update_run_boundary(&id, &json!({ "chatMessageDigest": null }))?;
                assert!(resume().unwrap_err().message.contains("Resume the queue"));
                db.update_run_boundary(&id, &json!({ "chatMessageDigest": digest }))?;
                let resumed = resume()?;
                assert_eq!(
                    db.conversation_message(&id, "first")?.unwrap().status,
                    cairn_contracts::MessageStatus::Sending,
                );
                assert_eq!(resumed["status"], "queued");
                assert_eq!(resumed["chatExecution"]["recovery"], false);
                Ok(())
            })
            .await
            .unwrap();

        let inbox = execution.directory.join("chat-input/messages.json");
        std::fs::create_dir_all(inbox.parent().unwrap()).unwrap();
        std::fs::create_dir(&inbox).unwrap();
        let saved = RunCheckpoint::load(&service.store, &execution.id)
            .await
            .unwrap()
            .unwrap();
        let retry = Checkpoint::new(service.store.clone(), execution.id.clone(), saved);
        let mut queued = service.store.run(&execution.id).await.unwrap();
        let mut retry = Execution {
            run: &mut queued,
            checkpoint: &retry,
            cancel: &CancellationToken::new(),
            ..execution
        };
        // Failure is local to this launch, before any provider may see stale steering.
        assert!(retry.mark_running().await.is_err());
        assert_eq!(
            service.store.run_state(&retry.id).await.unwrap().status,
            RunStatus::Queued
        );
        std::fs::remove_dir(&inbox).unwrap();
        let steering = json!([{
            "id": "stale",
            "inboxTurn": "first",
            "text": "Returned steering",
        }]);
        std::fs::write(&inbox, steering.to_string()).unwrap();
        retry.mark_running().await.unwrap();
        assert!(!inbox.exists());
    }
}
