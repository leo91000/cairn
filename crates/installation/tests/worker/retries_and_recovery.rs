use super::*;

#[tokio::test]
async fn failed_provider_startup_can_retry_without_replaying_an_uncertain_launch() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    for (provider, rejected, deferred_fence) in [
        ("claude", true, true),
        ("claude", true, false),
        ("claude", false, false),
        ("codex", true, false),
    ] {
        let mut fixture = Fixture::new().await;
        fixture.stop(false).await;
        let controller = Arc::new(Controller::new(&fixture));
        let failing = Arc::new(AtomicBool::new(false));
        let failures = failing.clone();
        let fence_failures = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .fallback(any(move |state: State<Arc<Controller>>, request: Request| {
                let failing = failures.clone();
                let fence_failures = fence_failures.clone();
                async move {
                    let path = request.uri().path();
                    let starting = request.method() == "POST"
                        && path.starts_with("/runs/")
                        && path.trim_matches('/').split('/').count() == 2;
                    let reject_start = rejected && starting;
                    let lose_output = !rejected && path.ends_with("/logs");
                    let fence_failed = request.method() == "DELETE"
                        && fence_failures
                            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                                remaining.checked_sub(1)
                            })
                            .is_ok();
                    if fence_failed {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    if failing.load(Ordering::SeqCst) && (reject_start || lose_output) {
                        if deferred_fence && reject_start {
                            // Client cleanup and the first worker fence fail;
                            // execution cleanup must settle the rejection later.
                            fence_failures.store(2, Ordering::SeqCst);
                        }
                        return (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({
                                "error": "Temporary admission failure (Bearer fixture-private-token).",
                            })),
                        ).into_response();
                    }
                    serve_controller(state, request).await
                }
            }))
            .with_state(controller.clone());
        let server = fixture.serve_runner(app).await;
        let s = fixture.service.clone();
        claude_account(&s, 4).await;
        fixture.seed_codex_home().await;
        fixture.start().await;

        let original = message("Keep the existing workspace and decisions.");
        let chat_id = fixture.start_chat(original).await;
        let run_id = fixture.chat_run(&chat_id).await;
        let first = fixture
            .until(&run_id, |run| run["status"] == RunStatus::Succeeded)
            .await;
        let marker = Path::new(text(&first, "workspace")).join("preserved.txt");
        std::fs::write(&marker, "completed work").unwrap();

        failing.store(true, Ordering::SeqCst);
        let mut next = message("Continue the same work.");
        next["provider"] = provider.into();
        s.chat_send(&chat_id, next.clone()).await.unwrap();
        let failed = fixture
            .until(&run_id, |run| run["status"] == RunStatus::Failed)
            .await;
        let new_session = provider == "claude";
        assert_eq!(failed["sessionId"].is_null(), new_session);
        assert_eq!(
            fixture.checkpoint(&run_id).await["launched"],
            !new_session || !rejected
        );
        assert_eq!(failed["workspace"], first["workspace"]);
        assert_eq!(std::fs::read_to_string(&marker).unwrap(), "completed work");
        if rejected {
            let events = fixture.events(&run_id, 500).await;
            assert!(events.iter().any(|event| {
                text(event, "text").contains("HTTP 503")
                    && text(event, "text").contains("Temporary admission failure")
            }));
            assert!(
                !events
                    .iter()
                    .any(|event| text(event, "text").contains("fixture-private-token"))
            );
        }
        fixture
            .until_chat(&chat_id, async |chat| {
                chat["paused"] == true && chat["messages"][1]["status"] == "queued"
            })
            .await;

        failing.store(false, Ordering::SeqCst);
        let router = common::relay_fixture::router(s.clone()).await.unwrap();
        let session = common::RelayContext::new(&common::relay_fixture::context(&s).await);
        let request = session
            .authorize(common::request(
                "POST",
                &format!("/api/chats/{chat_id}/pause"),
            ))
            .header("content-type", "application/json")
            .body(Body::from(json!({ "paused": false }).to_string()))
            .unwrap();
        let response = common::send(&router, request).await;
        if new_session && !rejected {
            assert_eq!(response.status(), StatusCode::CONFLICT);
            assert_eq!(s.chat_detail(&chat_id).await.unwrap()["paused"], true);
        } else {
            assert_eq!(
                response.status(),
                StatusCode::OK,
                "{}",
                common::read_json(response).await
            );
            let completed = fixture
                .until(&run_id, |run| {
                    run["status"] == RunStatus::Succeeded
                        && run["chatExecution"]["messageId"] == next["id"]
                })
                .await;
            assert_eq!(completed["workspace"], first["workspace"]);
            assert_eq!(std::fs::read_to_string(&marker).unwrap(), "completed work");

            let chat = s.chat_detail(&chat_id).await.unwrap();
            assert_eq!(chat["messages"].as_array().unwrap().len(), 2);
            assert_eq!(chat["messages"][1]["id"], next["id"]);
            assert_eq!(chat["messages"][1]["status"], "delivered");

            let plans = controller.plans.lock().await;
            let accepted_attempts = plans
                .iter()
                .filter(|plan| plan["chat"]["execution"]["messageId"] == next["id"])
                .count();
            assert_eq!(
                accepted_attempts, 1,
                "The interrupted message must be accepted exactly once",
            );
            let retried = plans.last().unwrap();
            assert_eq!(retried["chat"]["sessionId"].is_null(), new_session);
            assert_eq!(retried["chat"]["execution"]["recovery"], !new_session);
            if new_session {
                assert!(
                    retried["chat"]["execution"]["context"]
                        .as_str()
                        .unwrap()
                        .contains("Keep the existing workspace")
                );
            }
        }
        fixture.stop(false).await;
        server.abort();
    }
}

#[tokio::test]
async fn controller_interruptions_resume_saved_threads_and_stop_after_three_recoveries() {
    for failures in [1, usize::MAX] {
        let mut fixture = Fixture::new().await;
        fixture.stop(false).await;
        let controller = Arc::new(Controller {
            failures,
            ..Controller::new(&fixture)
        });
        let app = Router::new()
            .fallback(any(serve_controller))
            .with_state(controller.clone());
        let server = fixture.serve_runner(app).await;
        fixture.seed_codex_home().await;
        fixture.start().await;
        let run = fixture.enqueue("Inspect the VM fixture").await;
        let run_id = text(&run, "chatId");
        let completed = fixture.until_finished(run_id).await;
        let (expected, attempts) = if failures == 1 {
            (RunStatus::Succeeded, 2)
        } else {
            (RunStatus::Failed, 4)
        };
        assert_eq!(completed["status"], expected, "{completed}");
        assert_eq!(completed["sessionId"], "fixture-session");
        let plans = controller.plans.lock().await;
        assert_eq!(plans.len(), attempts);
        for plan in plans.iter().skip(1) {
            assert_eq!(plan["chat"]["sessionId"], "fixture-session", "{plan}");
            assert_eq!(plan["runId"], run_id);
            assert_eq!(plan["cwd"], plans[0]["cwd"]);
        }
        drop(plans);
        fixture.stop(false).await;
        server.abort();
    }
}

fn turn_receipt_path(path: &str) -> Option<(&str, &str)> {
    let (attempt, turn) = path.strip_prefix("/runs/")?.split_once("/turn/")?;
    (!turn.ends_with("/start")).then_some((attempt, turn))
}

/// Exercises the real manager -> runner client -> disposable HTTP controller.
/// Even at the replay ceiling a read of the same attempt is permitted.
#[tokio::test]
async fn controller_evidence_is_reconciled_before_replay_or_terminal_failure() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    for (completed, terminal, expected) in [
        (true, 0, RunStatus::Succeeded),
        (true, 70, RunStatus::Failed),
        (false, 75, RunStatus::Failed),
    ] {
        let mut fixture = Fixture::new().await;
        fixture.stop(false).await;
        let controller = Arc::new(Controller {
            failures: if completed { 0 } else { usize::MAX },
            ..Controller::new(&fixture)
        });
        let waits = Arc::new(AtomicUsize::new(0));
        let count = waits.clone();
        let app = Router::new()
            .fallback(any(
                move |state: State<Arc<Controller>>, request: Request| {
                    let count = count.clone();
                    async move {
                        if let Some((attempt, turn)) = turn_receipt_path(request.uri().path()) {
                            return fixture_turn_receipt(attempt, turn, 75, 1);
                        }
                        if request.uri().path().ends_with("/wait") {
                            count.fetch_add(1, Ordering::SeqCst);
                            return Json(json!({
                                "StatusCode": terminal,
                                "PhysicalFinalized": terminal == 0,
                                "FinalizationFailed": terminal == 70,
                            }))
                            .into_response();
                        }
                        serve_controller(state, request).await
                    }
                },
            ))
            .with_state(controller.clone());
        let server = fixture.serve_runner(app).await;
        fixture.seed_codex_home().await;
        let run = fixture
            .enqueue("Reconcile only this disposable controller attempt")
            .await;
        let run_id = text(&run, "chatId");
        common::set_checkpoint(
            &fixture.service.store,
            run_id,
            json!({ "controllerRecoveries": 3, "remainingMs": null }),
        )
        .await;
        fixture.start().await;
        let result = fixture.until_finished(run_id).await;
        assert_eq!(result["status"], expected, "{result}");
        assert_eq!(
            controller.plans.lock().await.len(),
            1,
            "A read must never submit another attempt"
        );
        assert_eq!(fixture.checkpoint(run_id).await["controllerRecoveries"], 3);
        assert!(waits.load(Ordering::SeqCst) >= 1);
        if completed && terminal != 0 {
            assert!(
                text(&result, "error").contains("could not be flushed"),
                "{result}"
            );
        }
        fixture.stop(false).await;
        server.abort();
    }
}

#[test]
fn controller_log_fixture_distinguishes_initial_and_reconnected_cursors() {
    for offset in [0, 1] {
        let path = format!("/runs/attempt/logs?cursor=1&offset={offset}");
        let request = common::request("GET", &path).body(Body::empty()).unwrap();
        assert_eq!(fixture_log_offset(&request), offset);
    }
}

/// The real runner client and manager must retain a broken output stream even
/// when the controller reports a healthy physical completion.
#[tokio::test]
async fn interrupted_controller_output_after_healthy_exit_never_replays_the_turn() {
    use std::sync::atomic::{AtomicBool, Ordering};

    for (completed, truncated, clean_eof) in [
        (false, true, false),
        (true, true, false),
        (false, false, false),
        (true, false, false),
        (false, false, true),
        (true, false, true),
    ] {
        let mut fixture = Fixture::new().await;
        fixture.stop(false).await;
        let controller = Arc::new(Controller::new(&fixture));
        fixture.seed_codex_home().await;
        let run = fixture.enqueue("Test interrupted controller output").await;
        let run_id = text(&run, "chatId").to_owned();
        let delivery =
            json!({ "type": "chat.delivered", "messageId": run["chatExecution"]["messageId"] });
        let wait_returned = Arc::new(AtomicBool::new(false));
        let app = Router::new()
            .fallback(any({
                let store = fixture.service.store.clone();
                let id = run_id.clone();
                let wait_returned = wait_returned.clone();
                move |state: State<Arc<Controller>>, request: Request| {
                    let store = store.clone();
                    let id = id.clone();
                    let wait_returned = wait_returned.clone();
                    let delivery = delivery.clone();
                    async move {
                        if let Some((attempt, turn)) = turn_receipt_path(request.uri().path()) {
                            wait_returned.store(true, Ordering::SeqCst);
                            return fixture_turn_receipt(
                                attempt,
                                turn,
                                0,
                                if clean_eof { 1 } else { 2 },
                            );
                        }
                        if request.uri().path().ends_with("/wait") {
                            wait_returned.store(true, Ordering::SeqCst);
                            return Json(json!({ "StatusCode": 0 })).into_response();
                        }
                        if request.uri().path().ends_with("/logs") {
                            let mut output = format!(
                                "{}\n{delivery}\n",
                                json!({
                                    "type": "thread.started",
                                    "thread_id": "fixture-session",
                                })
                            );
                            if completed {
                                output.push_str(&format!(
                                    "{}\n{}\n",
                                    json!({
                                        "type": "item.completed",
                                        "item": {
                                            "id": "reply",
                                            "type": "agent_message",
                                            "text": "committed answer",
                                        },
                                    }),
                                    json!({ "type": "turn.completed", "usage": {} })
                                ));
                            }
                            let frame = format!("{}\n", fixture_log_packet(output));
                            let stage = u8::from(fixture_log_offset(&request) == 1);
                            let stream = futures_util::stream::unfold(
                                (stage, store, id, wait_returned, frame),
                                move |(stage, store, id, wait_returned, frame)| async move {
                                    if stage == 0 {
                                        let bytes = axum::body::Bytes::from(frame.clone());
                                        return Some((
                                            Ok::<_, std::io::Error>(bytes),
                                            (1, store, id, wait_returned, frame),
                                        ));
                                    }
                                    if stage == 1 && clean_eof {
                                        return None;
                                    }
                                    if stage == 1 && truncated {
                                        loop {
                                            let completion_committed = !completed
                                                || store
                                                    .checkpoint_boundary(&id)
                                                    .await
                                                    .unwrap()
                                                    .is_some_and(|saved| {
                                                        saved["completed"] == true
                                                    });
                                            if wait_returned.load(Ordering::SeqCst)
                                                && completion_committed
                                            {
                                                break;
                                            }
                                            tokio::time::sleep(Duration::from_millis(10)).await;
                                        }
                                        // Let the immediate /wait response reach the client
                                        // before cutting the next output frame.
                                        tokio::time::sleep(Duration::from_millis(250)).await;
                                        return Some((
                                            Ok(axum::body::Bytes::from_static(b"{\"type\":")),
                                            (2, store, id, wait_returned, frame),
                                        ));
                                    }
                                    if stage == 1 {
                                        return std::future::pending().await;
                                    }
                                    None
                                },
                            );
                            return fixture_log_response(Body::from_stream(stream));
                        }
                        serve_controller(state, request).await
                    }
                }
            }))
            .with_state(controller.clone());
        let server = fixture.serve_runner(app).await;
        fixture.start().await;
        let result = fixture.until_finished(&run_id).await;
        assert_eq!(
            result["status"],
            if completed || clean_eof {
                RunStatus::Succeeded
            } else {
                RunStatus::Failed
            },
            "completed={completed}, truncated={truncated}: {result}"
        );
        let saved = fixture.checkpoint(&run_id).await;
        if clean_eof {
            assert!(saved["outputInterrupted"].is_null());
        } else {
            assert_eq!(saved["terminalCode"], 0);
            assert_eq!(saved["outputInterrupted"], true);
            assert_eq!(saved["completed"], completed);
        }
        if completed && !clean_eof {
            let events = fixture.events(&run_id, 1000).await;
            let notices = events
                .iter()
                .filter(|event| text(event, "text").contains("Execution output was interrupted"))
                .count();
            assert_eq!(notices, 1, "{events:?}");
            assert!(
                text(&result, "summary").contains("committed answer"),
                "{result}"
            );
        }
        if !completed && !clean_eof {
            assert!(
                text(&result, "error").contains("output was interrupted"),
                "{result}"
            );
        }
        assert_eq!(
            controller.plans.lock().await.len(),
            1,
            "must not replay the turn"
        );
        fixture.stop(false).await;
        server.abort();
    }
}

/// Hold the SQLite writer after the manager reserves an observation and before
/// its healthy response can be committed. The live deadline must still win.
/// The worker clock stands still until then, so a slow host cannot spend the
/// budget before the observation starts. The controller takes the writer as
/// soon as the reserved request arrives and answers at once, well inside the
/// manager's own monotonic observation bound.
#[tokio::test]
async fn active_observation_expiring_during_result_persistence_fails_without_replay() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let mut fixture = Fixture::new().await;
    fixture.stop(false).await;
    let controller = Arc::new(Controller::new(&fixture));
    let waits = Arc::new(AtomicUsize::new(0));
    let response_sent = Arc::new(tokio::sync::Notify::new());
    let held_writer = Arc::new(std::sync::Mutex::new(None));
    let app = Router::new()
        .fallback(any({
            let waits = waits.clone();
            let sent = response_sent.clone();
            let held = held_writer.clone();
            let store = fixture.service.store.clone();
            move |state: State<Arc<Controller>>, request: Request| {
                let waits = waits.clone();
                let sent = sent.clone();
                let held = held.clone();
                let store = store.clone();
                async move {
                    if let Some((attempt, turn)) = turn_receipt_path(request.uri().path()) {
                        return fixture_turn_receipt(attempt, turn, 75, 1);
                    }
                    if request.uri().path().ends_with("/wait") {
                        if waits.fetch_add(1, Ordering::SeqCst) > 0 {
                            return std::future::pending::<Response>().await;
                        }
                        let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
                        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
                        let blocker = tokio::spawn(async move {
                            store
                                .transaction(move |_| {
                                    let _ = entered_tx.send(());
                                    release_rx.recv().unwrap();
                                    Ok(())
                                })
                                .await
                                .unwrap();
                        });
                        entered_rx.await.unwrap();
                        *held.lock().unwrap() = Some((release_tx, blocker));
                        let result = json!({ "StatusCode": 0, "PhysicalFinalized": true });
                        // Report when the whole healthy result has left the controller.
                        let body = futures_util::stream::unfold(Some(result), move |result| {
                            let sent = sent.clone();
                            async move {
                                let Some(result) = result else {
                                    sent.notify_one();
                                    return None;
                                };
                                let bytes = axum::body::Bytes::from(result.to_string());
                                Some((Ok::<_, std::io::Error>(bytes), None))
                            }
                        });
                        return (
                            [("content-type", "application/json")],
                            Body::from_stream(body),
                        )
                            .into_response();
                    }
                    serve_controller(state, request).await
                }
            }
        }))
        .with_state(controller.clone());
    let server = fixture.serve_runner(app).await;
    fixture.seed_codex_home().await;
    fixture.clock = Some(FixtureClock::new(fixture.root.path()));
    let run = fixture
        .enqueue("Test expiry during controller result persistence")
        .await;
    let run_id = text(&run, "chatId").to_owned();
    common::set_checkpoint(
        &fixture.service.store,
        &run_id,
        json!({ "remainingMs": 15000 }),
    )
    .await;
    fixture.start().await;
    tokio::time::timeout(WORKER_FIXTURE_TIMEOUT, response_sent.notified())
        .await
        .expect("the controller sent its healthy result");
    // Readers still see the reservation that preceded the held write.
    let saved = fixture.checkpoint(&run_id).await;
    assert_eq!(saved["completed"], true, "{saved}");
    assert_eq!(saved["controllerObservation"]["inFlight"], true, "{saved}");
    let remaining = saved["remainingMs"].as_i64().unwrap();
    assert_eq!(remaining, 15000, "{saved}");
    // Give the manager time to read the result and queue its write behind the
    // held one. If it is slower, the write still follows the deadline below.
    tokio::time::sleep(Duration::from_millis(250)).await;
    let clock = fixture.clock.as_mut().unwrap();
    clock.advance(remaining + 250);
    let (release, blocker) = held_writer.lock().unwrap().take().unwrap();
    release.send(()).unwrap();
    blocker.await.unwrap();
    let result = fixture.until_finished(&run_id).await;
    assert_eq!(result["status"], RunStatus::Failed, "{result}");
    assert!(text(&result, "error").contains("time limit"), "{result}");
    let saved = fixture.checkpoint(&run_id).await;
    assert_eq!(saved["terminalCode"], 0, "{saved}");
    assert_eq!(saved["remainingMs"], 0, "{saved}");
    assert_eq!(
        controller.plans.lock().await.len(),
        1,
        "must not replay the turn"
    );
    fixture.stop(false).await;
    server.abort();
}

/// Manager SIGTERM is a local stop, not a controller completion observation.
/// A recorded turn must retain the original attempt for reconciliation on restart.
#[tokio::test]
async fn manager_shutdown_between_turn_completion_and_wait_preserves_same_attempt_evidence() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    for interruption in ["shutdown", "cancel", "signal", "client-error", "timeout"] {
        let cancel = interruption == "cancel";
        let stops_manager = matches!(interruption, "shutdown" | "cancel");
        let mut fixture = Fixture::new().await;
        fixture.stop(false).await;
        let controller = Arc::new(Controller::new(&fixture));
        let waits = Arc::new(AtomicUsize::new(0));
        let count = waits.clone();
        // For the manager stop cases, expose terminal evidence only to the
        // restarted process, even if the first process gets time to probe again.
        let evidence_available = Arc::new(AtomicBool::new(!stops_manager));
        let evidence = evidence_available.clone();
        let app = Router::new()
            .fallback(any(
                move |state: State<Arc<Controller>>, request: Request| {
                    let count = count.clone();
                    let evidence = evidence.clone();
                    async move {
                        let path = request.uri().path();
                        if path.contains("/turn/") && !path.ends_with("/start") {
                            count.fetch_add(1, Ordering::SeqCst);
                            if interruption == "client-error" {
                                return Json(json!({})).into_response();
                            }
                            return std::future::pending::<Response>().await;
                        }
                        if path.ends_with("/wait") {
                            count.fetch_add(1, Ordering::SeqCst);
                            if !evidence.load(Ordering::SeqCst) {
                                return std::future::pending::<Response>().await;
                            }
                            return Json(json!({ "StatusCode": 0, "PhysicalFinalized": true }))
                                .into_response();
                        }
                        serve_controller(state, request).await
                    }
                },
            ))
            .with_state(controller.clone());
        let server = fixture.serve_runner(app).await;
        fixture.seed_codex_home().await;
        let run = fixture
            .enqueue("Stop only this disposable manager after turn.completed")
            .await;
        let run_id = text(&run, "chatId");
        common::set_checkpoint(
            &fixture.service.store,
            run_id,
            json!({
                "controllerRecoveries": 3,
                "remainingMs": if interruption == "timeout" { json!(4000) } else { Value::Null },
            }),
        )
        .await;
        fixture.start().await;
        eventually(
            WORKER_FIXTURE_TIMEOUT,
            Duration::from_millis(10),
            async || {
                let saved = fixture
                    .service
                    .store
                    .checkpoint_boundary(run_id)
                    .await
                    .unwrap()?;
                (saved["completed"] == true && waits.load(Ordering::SeqCst) >= 1).then_some(())
            },
        )
        .await;
        if cancel {
            // Persisted user cancellation takes precedence even when shutdown
            // interrupts the client before the controller's healthy exit arrives.
            fixture
                .service
                .store
                .change_run(
                    run_id,
                    cairn_installation::runs::RunChanges::cancel_requested_at(Some(now())),
                )
                .await
                .unwrap();
        }
        if interruption == "signal" {
            let saved = fixture.checkpoint(run_id).await;
            kill_fixture_runner_child(&saved).await;
        }
        let mut waits_before_restart = 1;
        if stops_manager {
            fixture.stop(false).await;
            waits_before_restart = waits.load(Ordering::SeqCst);
            let stopped = fixture.service.store.run(run_id).await.unwrap();
            let checkpoint = fixture.checkpoint(run_id).await;
            assert_eq!(checkpoint["completed"], true);
            assert!(
                checkpoint["terminalCode"].is_null(),
                "Local stop must not fabricate terminal proof: {checkpoint}"
            );
            if !cancel {
                assert_eq!(stopped["status"], RunStatus::Queued, "{stopped}");
                assert!(checkpoint["settled"].is_null(), "{checkpoint}");
            }
            evidence_available.store(true, Ordering::SeqCst);
            fixture.start().await;
        }
        if cancel {
            let result = fixture
                .until(run_id, |run| run["status"] == "cancelled")
                .await;
            assert_eq!(result["status"], RunStatus::Cancelled);
            assert_eq!(waits.load(Ordering::SeqCst), waits_before_restart);
        } else if interruption == "timeout" {
            let result = fixture.until_finished(run_id).await;
            assert_eq!(result["status"], RunStatus::Failed, "{result}");
            assert!(text(&result, "error").contains("time limit"), "{result}");
            assert!(fixture.checkpoint(run_id).await["terminalCode"].is_null());
            assert_eq!(waits.load(Ordering::SeqCst), 1);
        } else {
            let result = fixture.until_finished(run_id).await;
            assert_eq!(
                result["status"],
                RunStatus::Succeeded,
                "{interruption}: {result}"
            );
            assert_eq!(fixture.checkpoint(run_id).await["terminalCode"], 0);
            assert_eq!(waits.load(Ordering::SeqCst), waits_before_restart + 1);
        }
        assert_eq!(
            controller.plans.lock().await.len(),
            1,
            "Reconciliation must never launch another agent"
        );
        assert_eq!(fixture.checkpoint(run_id).await["controllerRecoveries"], 3);
        fixture.stop(false).await;
        server.abort();
    }
}

#[tokio::test]
async fn managed_provider_retries_do_not_spend_controller_recoveries() {
    for ending in ["exhausted", "changed", "cancel"] {
        let mut fixture = Fixture::new().await;
        fixture.stop(false).await;
        let controller = Arc::new(Controller {
            failures: usize::MAX,
            ..Controller::new(&fixture)
        });
        let app = Router::new().fallback(any(move |state: State<Arc<Controller>>, request: Request| async move {
            let path = request.uri().path();
            if path.ends_with("/logs") {
                let attempt = path.split('/').nth(2).unwrap();
                let index = state.attempt_index(attempt).await;
                let error = if ending == "changed" && index >= 1 {
                    json!({ "code": "authentication_error", "message": "Reconnect account" })
                } else {
                    json!({ "code": "server_overloaded", "message": "Provider busy" })
                };
                let output = format!("{}\n{}\n", json!({ "type": "thread.started", "thread_id": "fixture-session" }),
                                     json!({ "type": "turn.failed", "error": error }));
                return fixture_log_response(Body::from(format!("{}\n", fixture_log_packet(output))));
            }
            if let Some((attempt, turn)) = turn_receipt_path(path) {
                return fixture_turn_receipt(attempt, turn, 1, 1);
            }
            if path.ends_with("/wait") {
                return Json(json!({ "StatusCode": 0, "PhysicalFinalized": true })).into_response();
            }
            serve_controller(state, request).await
        })).with_state(controller.clone());
        let server = fixture.serve_runner(app).await;
        fixture.seed_codex_home().await;
        fixture.start().await;
        let chat = fixture
            .start_chat(message("Exercise a confirmed provider retry"))
            .await;
        let run_id = fixture.chat_run(&chat).await;
        let attempts = if ending == "exhausted" { 5 } else { 1 };
        for retry_number in 1..=attempts {
            let waiting = fixture
                .until(&run_id, |run| {
                    (run["status"] == RunStatus::Queued && run["retry"]["attempt"] == retry_number)
                        || finished(run)
                })
                .await;
            assert_eq!(waiting["status"], RunStatus::Queued, "{waiting}");
            let saved = fixture.checkpoint(&run_id).await;
            assert_eq!(saved["prepared"]["backend"], "firecracker");
            assert_eq!(
                saved["controllerRecoveries"].as_u64().unwrap_or(0),
                0,
                "{saved}"
            );
            if ending == "cancel" {
                fixture
                    .service
                    .worker
                    .cancel(&fixture.service, &run_id)
                    .await
                    .unwrap();
                fixture
                    .until(&run_id, |run| run["status"] == RunStatus::Cancelled)
                    .await;
                break;
            }
            let mut retry = waiting["retry"].clone();
            retry["nextAttemptAt"] = now().into();
            fixture.set_retry(&run_id, &retry).await;
        }
        if ending != "cancel" {
            let failed = fixture.until_finished(&run_id).await;
            assert_eq!(failed["status"], RunStatus::Failed, "{failed}");
            assert_eq!(failed["retry"]["attempt"], attempts);
            assert_eq!(
                failed["summary"],
                if ending == "changed" {
                    "Reconnect account"
                } else {
                    "Provider busy"
                }
            );
        }
        assert_eq!(
            controller.plans.lock().await.len(),
            if ending == "exhausted" {
                6
            } else if ending == "changed" {
                2
            } else {
                1
            }
        );
        fixture.stop(false).await;
        server.abort();
    }
}

#[tokio::test]
async fn confirmed_provider_failure_survives_truncation_early_log_end_and_restart() {
    use std::sync::atomic::{AtomicBool, Ordering};

    let resumed = Arc::new(AtomicBool::new(false));
    let mut fixture = Fixture::new().await;
    fixture.stop(false).await;
    let controller = Arc::new(Controller::new(&fixture));
    let app = Router::new()
        .fallback(any(
            |state: State<Arc<Controller>>,
             axum::Extension(resumed): axum::Extension<Arc<AtomicBool>>,
             request: Request| async move {
                let path = request.uri().path();
                if let Some((attempt, turn)) = turn_receipt_path(path) {
                    return fixture_turn_receipt(attempt, turn, 1, 2);
                }
                if path.ends_with("/wait") {
                    return Json(json!({ "StatusCode": 0, "PhysicalFinalized": true }))
                        .into_response();
                }
                if path.ends_with("/logs") {
                    if fixture_log_offset(&request) == 1 {
                        // The receipt promises a second record, but the resumed stream ends early.
                        resumed.store(true, Ordering::SeqCst);
                        let end = json!({ "type": "end", "offset": 1 });
                        return fixture_log_response(Body::from(format!("{end}\n")));
                    }
                    let output = format!(
                        "{}\n{}\n",
                        json!({ "type": "thread.started", "thread_id": "fixture-session" }),
                        json!({
                            "type": "turn.failed",
                            "error": { "code": "server_overloaded", "message": "Provider busy" },
                        }),
                    );
                    let packet = fixture_log_packet(output);
                    return fixture_log_response(Body::from(format!("{packet}\n{{\"type\":")));
                }
                serve_controller(state, request).await
            },
        ))
        .layer(axum::Extension(resumed.clone()))
        .with_state(controller.clone());
    let server = fixture.serve_runner(app).await;
    fixture.seed_codex_home().await;
    fixture.start().await;
    let chat = fixture
        .start_chat(message("Keep the provider failure after losing output"))
        .await;
    let run_id = fixture.chat_run(&chat).await;
    let failed = fixture.until_finished(&run_id).await;
    assert!(resumed.load(Ordering::SeqCst));
    assert_eq!(failed["status"], RunStatus::Failed, "{failed}");
    assert_eq!(failed["error"], "Provider busy");
    assert!(failed["retry"].is_null());
    let saved = fixture.checkpoint(&run_id).await;
    assert_eq!(saved["outputInterrupted"], true);
    assert_eq!(saved["controllerRecoveries"].as_u64().unwrap_or(0), 0);

    fixture.stop(false).await;
    fixture.start().await;
    fixture.until_worker_quiescent().await;
    let saved_run = fixture.service.store.run(&run_id).await.unwrap();
    assert_eq!(saved_run["status"], RunStatus::Failed, "{saved_run}");
    assert_eq!(saved_run["error"], "Provider busy");
    assert_eq!(controller.plans.lock().await.len(), 1);
    fixture.stop(false).await;
    server.abort();
}

#[tokio::test]
async fn native_failed_flush_after_provider_failure_never_replays_with_intact_logs() {
    let mut fixture = Fixture::new().await;
    fixture.stop(false).await;
    let controller = Arc::new(Controller::new(&fixture));
    let app = Router::new().fallback(any(move |state: State<Arc<Controller>>, request: Request| async move {
        let path = request.uri().path();
        if path.ends_with("/wait") { return Json(json!({ "StatusCode": 70, "FinalizationFailed": true })).into_response(); }
        if path.ends_with("/logs") {
            let output = format!("{}\n{}\n", json!({ "type": "thread.started", "thread_id": "fixture-session" }), json!({ "type": "turn.failed", "error": { "code": "server_overloaded", "message": "Provider busy" } }));
            return fixture_log_response(Body::from(format!("{}\n", fixture_log_packet(output))));
        }
        serve_controller(state, request).await
    })).with_state(controller.clone());
    let server = fixture.serve_runner(app).await;
    fixture.seed_codex_home().await;
    fixture.start().await;
    let chat = fixture
        .start_chat(message("Do not replay a failed flush"))
        .await;
    let id = fixture.chat_run(&chat).await;
    let result = fixture
        .until(&id, |run| {
            finished(run)
                || controller
                    .plans
                    .try_lock()
                    .is_ok_and(|plans| plans.len() > 1)
        })
        .await;
    assert_eq!(result["status"], RunStatus::Failed, "{result}");
    assert_eq!(controller.plans.lock().await.len(), 1);
    assert!(text(&result, "error").contains("flush"), "{result}");
    let saved = fixture.checkpoint(&id).await;
    assert!(saved["outputInterrupted"].is_null());
    assert_eq!(saved["finalizationFailureAttempt"], saved["runnerId"]);
    let events = fixture.events(&id, 1000).await;
    assert_eq!(
        events
            .iter()
            .filter(|event| text(event, "text").contains("filesystem could not be flushed"))
            .count(),
        1
    );
    fixture.stop(false).await;
    server.abort();
}

#[tokio::test]
async fn vm_chat_protocol_runs_receive_one_frame_with_plugin_instructions() {
    let mut fixture = Fixture::new().await;
    fixture.stop(false).await;
    let controller = Arc::new(Controller::new(&fixture));
    let app = Router::new()
        .fallback(any(serve_controller))
        .with_state(controller.clone());
    let server = fixture.serve_runner(app).await;
    let s = fixture.service.clone();
    claude_account(&s, 4).await;
    let agent = s
        .agent_fixture(json!({ "name": "Claude", "provider": "claude" }), None)
        .await
        .unwrap();
    common::save_plugin(
        &s,
        "onepassword",
        &json!({
            "name": "Production", "enabled": true,
            "secrets": { "token": "ops_fixture" }, "agentIds": [agent["id"]],
        }),
        None,
    )
    .await
    .unwrap();
    let plugin = "cairn plugin onepassword read --account ACCOUNT_ID";
    fixture.start().await;

    // Chat turns stay interactive and receive plugin instructions in one frame.
    let chat = s
        .chat_create(json!({ "agentId": agent["id"] }))
        .await
        .unwrap();
    let chat_id = text(&chat, "id").to_owned();
    s.chat_send(&chat_id, message("Hello")).await.unwrap();
    let chat_run = fixture.chat_run(&chat_id).await;
    fixture
        .until(&chat_run, |run| run["status"] == RunStatus::Succeeded)
        .await;
    let plan = controller.plans.lock().await.last().unwrap()["chat"].clone();
    let instructions = text(&plan, "instructions");
    assert!(instructions.contains(plugin), "{instructions}");
    assert!(instructions.contains("This is an interactive chat"));
    assert!(!instructions.contains("This unattended task"));
    assert_eq!(plan["execution"]["text"], "Hello");
    assert_eq!(plan["execution"]["recovery"], false);
    fixture.stop(false).await;
    server.abort();
}

#[tokio::test]
async fn claude_conversations_run_together_and_lowering_limit_does_not_cancel_them() {
    let mut fixture = Fixture::new().await;
    let s = fixture.service.clone();
    let account = claude_account(&s, 2).await;
    let mut chats = Vec::new();
    let mut runs = Vec::new();
    for prompt in [
        "fixture:batch",
        "fixture:batch",
        "Complete third conversation",
    ] {
        let mut sent = message(prompt);
        sent["provider"] = "claude".into();
        sent["model"] = "sonnet".into();
        let chat_id = fixture.start_chat(sent).await;
        runs.push(fixture.chat_run(&chat_id).await);
        chats.push(chat_id);
    }
    for run in &runs[..2] {
        fixture
            .until(run, |r| {
                r["status"] == RunStatus::Running && r["sessionId"].is_string()
            })
            .await;
    }
    // Both real fixture subprocesses hold independent turns.
    for run in &runs[..2] {
        let credentials = std::fs::read_to_string(
            fixture
                .run_directory(run)
                .join("home/.claude/.credentials.json"),
        )
        .unwrap();
        assert!(!credentials.contains("refresh"));
        assert!(credentials.contains("fixture-access"));
    }
    common::account_fixture::update_account_fixture(
        &s,
        &account,
        &json!({ "maxConcurrentRuns": 1 }),
    )
    .await
    .unwrap();
    for run in &runs[..2] {
        assert_eq!(
            s.store.run(run).await.unwrap()["status"],
            RunStatus::Running
        );
    }
    let answer = async |chat: &str| {
        let mut sent = message("fixture:batch Finish the independent work");
        sent["mode"] = "steer".into();
        s.chat_send(chat, sent).await.unwrap();
    };
    answer(&chats[0]).await;
    fixture
        .until(&runs[0], |r| r["status"] == RunStatus::Succeeded)
        .await;
    fixture
        .until(&runs[2], |r| {
            text(r, "accountWaitReason").contains("free Claude Code account slot")
        })
        .await;
    assert_eq!(
        s.store.run(&runs[1]).await.unwrap()["status"],
        RunStatus::Running
    );
    answer(&chats[1]).await;
    for run in &runs[1..] {
        fixture
            .until(run, |r| r["status"] == RunStatus::Succeeded)
            .await;
    }
    fixture.stop(false).await;
}

#[tokio::test]
async fn manual_resume_cancels_a_staged_switch_during_worker_fencing() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[derive(Default)]
    struct Fence {
        block_next: AtomicBool,
        attempt: std::sync::Mutex<Option<String>>,
        blocked_delete_count: AtomicUsize,
        entered: tokio::sync::Notify,
        release: tokio::sync::Notify,
    }

    let mut fixture = Fixture::new().await;
    fixture.stop(false).await;
    let controller = Arc::new(Controller {
        hold: AtomicBool::new(true),
        ..Controller::new(&fixture)
    });
    let fence = Arc::new(Fence::default());
    let app = Router::new()
        .fallback(any({
            let fence = fence.clone();
            move |state: State<Arc<Controller>>, request: Request| {
                let fence = fence.clone();
                async move {
                    let attempt_to_fence = fence.attempt.lock().unwrap().clone();
                    let is_target_attempt =
                        request.uri().path().strip_prefix("/runs/").is_some_and(
                            |request_attempt| attempt_to_fence.as_deref() == Some(request_attempt),
                        );
                    if request.method() == axum::http::Method::DELETE
                        && is_target_attempt
                        && fence.block_next.swap(false, Ordering::SeqCst)
                    {
                        fence.blocked_delete_count.fetch_add(1, Ordering::SeqCst);
                        fence.entered.notify_one();
                        fence.release.notified().await;
                    }
                    serve_controller(state, request).await
                }
            }
        }))
        .with_state(controller.clone());
    let server = fixture.serve_runner(app).await;
    let s = fixture.service.clone();
    let phase = |name: &'static str| {
        eprintln!(
            "CAIRN_RESUME_TEST_PHASE test=manual_resume_cancels_a_staged_switch_during_worker_fencing phase={name} blockedDeleteCount={}",
            fence.blocked_delete_count.load(Ordering::SeqCst).min(16)
        );
    };
    fixture.seed_codex_home().await;
    cairn_installation::nodes::refresh_local(&s).await.unwrap();
    fixture.seed_codex_models(false).await;

    let chat = s.chat_create(json!({})).await.unwrap();
    let chat_id = text(&chat, "id").to_owned();
    let mut sent = message("fixture:chat-hang");
    sent["provider"] = "codex".into();
    sent["model"] = "gpt-6-sol".into();
    sent["reasoning"] = "high".into();
    sent["speed"] = "priority".into();
    let turn_id = text(&sent, "id").to_owned();
    s.chat_send(&chat_id, sent).await.unwrap();
    fixture.start().await;
    phase("chat_run_lookup_before");
    let run_id = fixture.chat_run(&chat_id).await;
    phase("chat_run_lookup_after");
    phase("initial_run_wait_before");
    let active = fixture
        .until(&run_id, |run| {
            run["status"] == RunStatus::Running && run["sessionId"].is_string()
        })
        .await;
    phase("initial_run_wait_after");
    phase("initial_controller_plan_wait_before");
    eventually(
        Duration::from_secs(20),
        Duration::from_millis(30),
        async || {
            controller
                .plans
                .lock()
                .await
                .iter()
                .any(|plan| plan["runId"] == run_id)
                .then_some(())
        },
    )
    .await;
    phase("initial_controller_plan_wait_after");
    let initial_attempt = controller
        .plans
        .lock()
        .await
        .iter()
        .find(|plan| plan["runId"] == run_id)
        .and_then(|plan| plan["id"].as_str())
        .expect("the initial run must have a controller attempt")
        .to_owned();
    *fence.attempt.lock().unwrap() = Some(initial_attempt);
    let relay = common::relay_fixture::context(&s).await;
    let relay_token = text(&relay, "value");
    let client = reqwest::Client::new();
    fixture.stop_chat(&client, &chat_id, relay_token).await;
    phase("stopped_run_wait_before");
    let terminal = fixture.until_resumable_cancelled(&run_id).await;
    phase("stopped_run_wait_after");
    assert_eq!(terminal["sessionId"], active["sessionId"]);
    fixture.stop(false).await;
    fixture.seed_quota_switch(&run_id).await;

    let api = common::relay_fixture::router(s.clone()).await.unwrap();
    let switch_id = id();
    let switch = json!({
        "turnId": turn_id,
        "requestId": switch_id,
        "provider": "claude",
    });
    let (stage_status, stage_response) = api_post(
        &api,
        relay_token,
        &format!("/api/chats/{chat_id}/coding-agent"),
        switch,
    )
    .await;
    assert_eq!(stage_status, StatusCode::OK, "{stage_response}");
    assert!(fixture.engine_switch(&chat_id).await.pending);

    fence.block_next.store(true, Ordering::SeqCst);
    controller
        .hold
        .store(false, std::sync::atomic::Ordering::Relaxed);
    fixture.start().await;
    phase("first_fence_wait_before");
    tokio::time::timeout(Duration::from_secs(10), fence.entered.notified())
        .await
        .expect("the production switch worker should reach runner fencing");
    phase("first_fence_wait_after");

    fixture.stop_chat(&client, &chat_id, relay_token).await;
    assert!(!fixture.engine_switch(&chat_id).await.pending);

    fence.release.notify_one();
    let resumed = client
        .post(format!("{}/api/chats/{chat_id}/resume", fixture.url))
        .header("x-test-relay-token", relay_token)
        .json(&json!({
            "turnId": turn_id,
            "selection": {
                "model": "gpt-6-luna",
                "reasoning": "xhigh",
                "speed": "",
            },
        }))
        .send()
        .await
        .unwrap();
    assert!(resumed.status().is_success());
    phase("resumed_execution_wait_before");
    let completed = fixture.until_finished(&run_id).await;
    phase("resumed_execution_wait_after");
    assert_eq!(fence.blocked_delete_count.load(Ordering::SeqCst), 1);
    assert_eq!(completed["status"], RunStatus::Succeeded, "{completed}");
    assert_eq!(completed["snapshot"]["agent"]["provider"], "codex");
    assert_eq!(completed["snapshot"]["agent"]["speed"], "priority");
    assert_eq!(completed["chatExecution"]["messageId"], turn_id);
    assert_eq!(completed["sessionId"], terminal["sessionId"]);
    let resumed_plan = controller
        .plans
        .lock()
        .await
        .iter()
        .find(|plan| {
            plan["runId"] == run_id
                && plan["chat"]["execution"]["messageId"] == turn_id
                && plan["chat"]["model"] == "gpt-6-luna"
        })
        .cloned()
        .expect("the selected resume must launch after the stale switch is fenced");
    assert_eq!(resumed_plan["chat"]["provider"], "codex");
    assert_eq!(resumed_plan["chat"]["serviceTier"], "priority");
    assert!(controller.plans.lock().await.iter().all(|plan| {
        plan["runId"] != run_id
            || plan["chat"]["execution"]["messageId"] != turn_id
            || plan["chat"]["provider"] != "claude"
    }));
    let receipt = fixture.engine_switch(&chat_id).await;
    assert_eq!(receipt.request_id, switch_id);
    assert!(!receipt.pending);

    fixture.stop(false).await;
    server.abort();
}
