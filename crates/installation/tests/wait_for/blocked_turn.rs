//! A turn that registered wait_for(job_finished) but never ended blocks its continuation:
//! Cairn reports it after a bounded delay without progress and resumes it only on request.
use super::*;
use axum::{body::Body, http::StatusCode};
use cairn_contracts::EventKind;
use cairn_installation::auth::{InstallationIdentity, InstallationRole};

const IDLE_MS: i64 = 11 * 60_000;

impl Fixture {
    async fn pending_job(&self) -> String {
        let (run, job) = (self.run.clone(), id());
        let finished = job.clone();
        self.s
            .store
            .transaction(move |db| {
                db.0.execute(
                    "INSERT INTO background_jobs VALUES('request',?,'attempt',?,'fixture',NULL)",
                    [run, finished],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        job
    }

    async fn finish_job_with_receipt(&self, job: &str, observed: i64) {
        let finished = job.to_owned();
        self.s
            .store
            .transaction(move |db| {
                let outcome = json!({ "state": "finished", "receiptObservedAt": observed, "receipt": {
                    "exitCode": 0, "elapsedMs": 1_860_000, "stopped": false, "timedOut": false,
                    "logTail": "backend: 3152 tests passed", "logTruncated": false,
                }});
                db.0.execute(
                    "UPDATE background_jobs SET outcome=? WHERE job_id=?",
                    [outcome.to_string(), finished],
                )?;
                Ok(())
            })
            .await
            .unwrap();
    }

    /// A managed job of the current run, finished with a receipt observed before the deadline.
    async fn finished_job(&self) -> String {
        let job = self.pending_job().await;
        self.schedule(json!({ "type": "job_finished", "jobId": job }))
            .await;
        // Observed before the deadline that `due` later moves into the past.
        self.finish_job_with_receipt(&job, now() - 5_000).await;
        // The session the turn saved before it went silent.
        self.s
            .store
            .change_run(
                &self.run,
                cairn_installation::runs::RunChanges {
                    session_id: Some(Some("saved-session".into())),
                    workspace: Some(Some("/saved/workspace".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        job
    }

    /// The wait was registered `IDLE_MS` ago, and the turn showed nothing since.
    async fn age_wait(&self) {
        self.age_wait_by(IDLE_MS).await;
    }

    async fn age_wait_by(&self, age: i64) {
        let mut chat = self.s.conversation_boundary(&self.chat).await.unwrap();
        chat["wakeup"]["createdAt"] = (now() - age).into();
        self.s.store.save_conversation_boundary(chat).await.unwrap();
    }

    async fn record(&self, kind: EventKind, payload: Value) {
        let run = self.run.clone();
        self.s
            .store
            .transaction(move |db| db.event(&run, &kind, "", Some(&payload)))
            .await
            .unwrap();
    }

    /// Everything the run recorded happened `IDLE_MS` ago.
    async fn age_events(&self) {
        self.age_events_by(IDLE_MS).await;
    }

    async fn age_events_by(&self, age: i64) {
        let run = self.run.clone();
        self.s
            .store
            .transaction(move |db| {
                db.0.execute(
                    "UPDATE events SET created_at=? WHERE run_id=?",
                    rusqlite::params![now() - age, &run],
                )?;
                db.0.execute(
                    "UPDATE wait_turn_activity SET advanced_at=min(advanced_at,?1), marker_at=min(marker_at,?1)
                     WHERE run_id=?2",
                    rusqlite::params![now() - age, &run],
                )?;
                Ok(())
            })
            .await
            .unwrap();
    }

    /// The worker's progress record of the current turn.
    async fn progress(&self, phase: &str, complete: bool) {
        self.progress_by(phase, complete, IDLE_MS).await;
    }

    async fn progress_by(&self, phase: &str, complete: bool, age: i64) {
        let (run, turn) = (
            self.run.clone(),
            self.tick().await["wakeup"]["messageId"].clone(),
        );
        let (old, phase) = (now() - age, phase.to_owned());
        self.s
            .store
            .transaction(move |db| {
                let progress = json!({
                    "version": 1, "executionId": "execution", "runnerId": null, "process": null,
                    "turnId": turn, "startedAt": old, "advancedAt": old, "finalizedAt": null,
                    "phase": phase, "phaseAt": old, "complete": complete, "items": {},
                    "providerStarted": true, "persistedAt": old,
                });
                db.0.execute(
                    "INSERT INTO run_progress(run_id,state) VALUES(?,?) ON CONFLICT(run_id) DO UPDATE SET state=excluded.state",
                    [run, progress.to_string()],
                )?;
                Ok(())
            })
            .await
            .unwrap();
    }

    /// The status events announcing that the turn blocks a wait.
    async fn blocked_announcements(&self) -> Vec<Value> {
        let run = self.run.clone();
        self.s
            .store
            .read(move |db| {
                let mut statement = db.0.prepare(
                    "SELECT payload FROM events WHERE run_id=? AND type='status' AND json_type(payload,'$.waitBlocked')='object'",
                )?;
                let rows = statement
                    .query_map([run], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows.iter().map(|row| serde_json::from_str(row).unwrap()).collect())
            })
            .await
            .unwrap()
    }

    async fn resume_wait(&self, wakeup: &Value) -> (StatusCode, Value) {
        self.post(
            &format!("/api/chats/{}/wait/resume", self.chat),
            json!({ "wakeupId": wakeup }),
        )
        .await
    }

    /// An owner's request through the HTTP routes the apps use.
    async fn post(&self, path: &str, body: Value) -> (StatusCode, Value) {
        let app = cairn_installation::http::router(self.s.clone())
            .await
            .unwrap();
        let request = common::request("POST", path)
            .extension(InstallationIdentity::trusted(
                InstallationRole::Owner,
                "fixture-owner",
            ))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = common::send(&app, request).await;
        (response.status(), common::read_json(response).await)
    }
}

#[tokio::test]
async fn a_silent_turn_blocking_a_finished_job_wait_resumes_on_request_with_its_receipt() {
    let f = Fixture::new().await;
    f.s.chat_send(
        &f.chat,
        json!({ "id": id(), "text": "Afterwards, tidy up", "mode": "queue" }),
    )
    .await
    .unwrap();
    let job = f.finished_job().await;
    let detail = f.tick().await;
    let wakeup = detail["wakeup"]["id"].clone();
    assert_eq!(detail["run"]["status"], "running");
    // A turn seen recently is not blocking: the wait is ready but the turn may still end.
    assert_eq!(
        detail["waitResume"]["state"], "waiting_for_turn",
        "{detail}"
    );
    assert_eq!(detail["waitResume"]["wakeupId"], wakeup);
    let (status, refused) = f.resume_wait(&wakeup).await;
    assert_eq!(status, StatusCode::CONFLICT, "{refused}");

    // The incident: the turn never reports an end, only heartbeats and its own logs,
    // well after wakeAt. Without the fix the wait survives indefinitely.
    f.age_wait().await;
    f.due().await;
    f.record(EventKind::Status, json!({ "heartbeat": true }))
        .await;
    f.record(EventKind::Diagnostic, json!({})).await;
    let blocked = f.tick().await;
    assert_eq!(blocked["run"]["status"], "running");
    assert_eq!(
        blocked["wakeup"]["id"], wakeup,
        "The wait and its receipt are kept"
    );
    assert_eq!(blocked["waitResume"]["state"], "blocked", "{blocked}");
    assert!(blocked["waitResume"]["idleSince"].as_i64().unwrap() <= now() - IDLE_MS + 1000);
    // Announced once, with identities and times only.
    f.tick().await;
    let announced = f.blocked_announcements().await;
    assert_eq!(announced.len(), 1, "{announced:?}");
    assert_eq!(announced[0]["waitBlocked"]["wakeupId"], wakeup);
    assert_eq!(announced[0]["waitBlocked"].as_object().unwrap().len(), 2);

    let (status, stale) = f.resume_wait(&json!(id())).await;
    assert_eq!(status, StatusCode::CONFLICT, "{stale}");

    let (status, stopping) = f.resume_wait(&wakeup).await;
    assert_eq!(status, StatusCode::OK, "{stopping}");
    assert_eq!(
        stopping["paused"], false,
        "A takeover does not pause the queue"
    );
    assert_eq!(stopping["waitResume"]["state"], "stopping");
    assert_eq!(stopping["wakeup"]["id"], wakeup);
    // Repeating the request neither fails nor stops anything else.
    let (status, again) = f.resume_wait(&wakeup).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    let stopped = f.s.store.run(&f.run).await.unwrap();
    assert!(stopped["cancelRequestedAt"].is_number());
    assert!(
        !stopped["status"]
            .as_str()
            .is_some_and(|status| status == "running")
    );

    let resumed = f.tick().await;
    assert_eq!(resumed["run"]["status"], "queued", "{resumed}");
    assert_eq!(resumed["run"]["sessionId"], "saved-session");
    assert_eq!(resumed["run"]["workspace"], "/saved/workspace");
    assert!(resumed["wakeup"].is_null());
    assert!(resumed["waitResume"].is_null());
    assert_eq!(resumed["run"]["chatExecution"]["messageId"], wakeup);
    let prompt = text(&resumed["run"]["chatExecution"], "text");
    let observation = f.resumed_observation().await;
    assert!(observation.contains(&job), "{observation}");
    assert!(observation.contains("3152 tests passed"), "{observation}");
    assert!(!prompt.contains("3152 tests passed"), "{prompt}");
    assert!(
        prompt.contains("Cairn stopped it on an explicit request"),
        "{prompt}"
    );
    let messages = resumed["messages"].as_array().unwrap();
    let follow_up = messages
        .iter()
        .find(|message| message["text"] == "Afterwards, tidy up")
        .unwrap();
    assert_eq!(
        follow_up["status"], "queued",
        "The follow-up waits for the continuation"
    );

    // The continuation consumed the wakeup: an old request cannot start another turn.
    let (status, late) = f.resume_wait(&wakeup).await;
    assert_eq!(status, StatusCode::CONFLICT, "{late}");
}

#[tokio::test]
async fn a_turn_that_ends_normally_resumes_with_its_receipt_without_a_request() {
    let f = Fixture::new().await;
    let job = f.finished_job().await;
    f.age_wait().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
    f.finish().await;
    let resumed = f.tick().await;
    assert_eq!(resumed["run"]["status"], "queued");
    assert!(f.resumed_observation().await.contains(&job));
    assert!(!text(&resumed["run"]["chatExecution"], "text").contains("Cairn stopped it"));
}

#[tokio::test]
async fn a_request_after_natural_completion_only_succeeds_when_the_wait_is_ready() {
    let f = Fixture::new().await;
    let scheduled = wait_for::schedule(
        &f.s,
        &f.token,
        &json!({
            "conditions": [{ "type": "delay", "seconds": 600 }],
            "reason": "Wait for the scheduled time",
        }),
    )
    .await
    .unwrap();
    let wakeup = scheduled["wakeup"]["id"].clone();
    f.finish().await;
    let (status, error) = f.resume_wait(&wakeup).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert_eq!(f.tick().await["wakeup"]["id"], wakeup);

    f.due().await;
    let (status, response) = f.resume_wait(&wakeup).await;
    assert_eq!(status, StatusCode::OK, "{response}");
    let finished = f.s.store.run(&f.run).await.unwrap();
    assert_eq!(finished["status"], "succeeded");
    assert!(finished["cancelRequestedAt"].is_null());
    assert_eq!(f.tick().await["run"]["chatExecution"]["messageId"], wakeup);
}

#[tokio::test]
async fn recent_progress_restarts_the_delay() {
    // Substantive progress after the wait restarts the delay.
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    f.record(
        EventKind::ItemCompleted,
        json!({ "item": { "id": "message", "type": "agent_message", "text": "Done" } }),
    )
    .await;
    let detail = f.tick().await;
    assert_eq!(detail["waitResume"]["state"], "waiting_for_turn");
    let (status, _) = f.resume_wait(&detail["wakeup"]["id"]).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn a_codex_reconnect_counts_as_progress_for_a_live_or_seeded_wait() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    let error = EventKind::from_adapter("error");
    f.record(error.clone(), json!({ "willRetry": false })).await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");

    f.record(error, json!({ "willRetry": true })).await;
    let waiting = f.tick().await;
    assert_eq!(waiting["waitResume"]["state"], "waiting_for_turn");
    assert_eq!(
        f.resume_wait(&waiting["wakeup"]["id"]).await.0,
        StatusCode::CONFLICT
    );

    let mut chat = f.s.conversation_boundary(&f.chat).await.unwrap();
    chat["wakeup"]["id"] = id().into();
    f.s.store.save_conversation_boundary(chat).await.unwrap();
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");
}

#[tokio::test]
async fn replayed_item_snapshots_do_not_reset_the_worker_progress_clock() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    let item = json!({
        "item": { "id": "build", "type": "command_execution", "status": "completed", "exit_code": 0 },
    });
    f.record(EventKind::ItemCompleted, item.clone()).await;
    f.age_events().await;
    f.progress("provider", true).await;

    // The adapter replayed the same snapshot. The worker did not record progress.
    f.record(EventKind::ItemUpdated, item).await;
    let detail = f.tick().await;
    assert_eq!(detail["waitResume"]["state"], "blocked", "{detail}");
}

#[tokio::test]
async fn replayed_items_do_not_reset_an_incomplete_progress_clock() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    f.progress("provider", false).await;
    let mut snapshot = json!({
        "item": { "id": "build", "type": "command_execution", "status": "completed", "exit_code": 0 },
    });
    f.record(EventKind::ItemCompleted, snapshot.clone()).await;
    f.age_events().await;

    snapshot["item"]["duration_ms"] = 100_000.into();
    f.record(EventKind::ItemUpdated, snapshot).await;
    let detail = f.tick().await;
    assert_eq!(detail["waitResume"]["state"], "blocked", "{detail}");
}

#[tokio::test]
async fn shortened_reasoning_snapshots_count_only_when_the_stream_grows() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    f.progress("provider", false).await;
    let reasoning = |size, duration| {
        cairn_installation::run_output::compact_activity(
            &json!({
                "type": "item.updated",
                "item": {
                    "id": "thinking", "type": "reasoning", "text": "x".repeat(size),
                    "duration_ms": duration,
                },
            }),
            &[],
        )
    };
    f.record(EventKind::ItemUpdated, reasoning(20_000, 10))
        .await;
    f.age_events().await;
    f.record(EventKind::ItemUpdated, reasoning(20_000, 50))
        .await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");

    f.record(EventKind::ItemUpdated, reasoning(20_001, 100))
        .await;
    let active = f.tick().await;
    assert_eq!(
        active["waitResume"]["state"], "waiting_for_turn",
        "{active}"
    );
    assert_eq!(
        f.resume_wait(&active["wakeup"]["id"]).await.0,
        StatusCode::CONFLICT
    );

    f.age_events().await;
    f.record(EventKind::ItemUpdated, reasoning(20_000, 500))
        .await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
}

#[tokio::test]
async fn repeated_snapshots_do_not_move_the_clock_past_history_limits() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    f.progress("provider", false).await;
    let unchanged = json!({
        "item": { "id": "build", "type": "command_execution", "status": "completed", "exit_code": 0 },
    });
    f.record(EventKind::ItemCompleted, unchanged.clone()).await;
    f.age_events().await;
    for _ in 0..40 {
        f.record(EventKind::ItemUpdated, unchanged.clone()).await;
    }
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
}

#[tokio::test]
async fn an_open_tool_keeps_the_turn_active() {
    // An open tool call is real activity, however long it lasts.
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    f.progress("tool", true).await;
    f.record(
        EventKind::ItemStarted,
        json!({ "item": { "id": "tool", "type": "command_execution" } }),
    )
    .await;
    f.age_events().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");
}

#[tokio::test]
async fn a_running_file_change_keeps_the_wait_from_stopping_its_turn() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    let change = |status| {
        json!({
            "item": {
                "id": "patch",
                "type": "file_change",
                "status": status,
                "changes": [{ "path": "app.rs", "kind": "update", "diff": "+change" }],
            },
        })
    };
    f.record(EventKind::ItemUpdated, change("in_progress"))
        .await;
    f.age_events().await;
    let waiting = f.tick().await;
    assert_eq!(waiting["waitResume"]["state"], "waiting_for_turn");
    assert_eq!(
        f.resume_wait(&waiting["wakeup"]["id"]).await.0,
        StatusCode::CONFLICT
    );

    f.record(EventKind::ItemCompleted, change("completed"))
        .await;
    f.age_events().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
}

#[tokio::test]
async fn a_fresh_attempt_gets_its_own_silence_window() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    f.progress("provider", true).await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");

    // The launcher marks the retry running before the relay has a progress record.
    f.record(EventKind::Status, json!({ "attempt": true }))
        .await;
    let preparing = f.tick().await;
    assert_eq!(
        preparing["waitResume"]["state"], "waiting_for_turn",
        "{preparing}"
    );
    assert_eq!(
        f.resume_wait(&preparing["wakeup"]["id"]).await.0,
        StatusCode::CONFLICT
    );
}

#[tokio::test]
async fn a_retired_attempt_cannot_keep_a_replacement_busy() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    f.progress("finalizing", true).await;
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");
    f.s.store
        .save_checkpoint_boundary(
            &f.run,
            json!({ "runnerId": "replacement", "launched": true }),
        )
        .await
        .unwrap();

    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
}

#[tokio::test]
async fn replayed_reasoning_prefixes_do_not_extend_the_silence_window() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    let reasoning =
        |text| json!({ "item": { "id": "thinking", "type": "reasoning", "text": text } });
    f.record(EventKind::ItemUpdated, reasoning("a")).await;
    f.record(EventKind::ItemUpdated, reasoning("ab")).await;
    f.age_events().await;
    // The health clock considers changed snapshots. The wait's projection
    // recognizes snapshots already recorded for the turn.
    f.progress("provider", true).await;
    let run = f.run.clone();
    f.s.store
        .transaction(move |db| {
            db.0.execute(
                "UPDATE run_progress SET state=json_set(state,'$.advancedAt',?1) WHERE run_id=?2",
                rusqlite::params![now(), run],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    f.record(EventKind::ItemUpdated, reasoning("a")).await;
    f.record(EventKind::ItemUpdated, reasoning("ab")).await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
}

#[tokio::test]
async fn a_full_reasoning_revision_disables_resume_even_at_the_same_length() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    let reasoning =
        |text| json!({ "item": { "id": "thinking", "type": "reasoning", "text": text } });
    f.record(EventKind::ItemUpdated, reasoning("first plan"))
        .await;
    f.age_events().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");

    f.record(EventKind::ItemUpdated, reasoning("other plan"))
        .await;
    let detail = f.tick().await;
    assert_eq!(detail["waitResume"]["state"], "waiting_for_turn");
    assert_eq!(
        f.resume_wait(&detail["wakeup"]["id"]).await.0,
        StatusCode::CONFLICT
    );

    f.age_events().await;
    f.record(EventKind::ItemUpdated, reasoning("first plan"))
        .await;
    f.record(EventKind::ItemUpdated, reasoning("other plan"))
        .await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");

    f.record(EventKind::ItemUpdated, reasoning("new plan"))
        .await;
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");
}

#[tokio::test]
async fn a_stopped_child_releases_its_nested_tools() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    let subagent =
        |status| json!({ "item": { "id": "helper", "type": "subagent", "status": status } });
    f.record(EventKind::ItemStarted, subagent("in_progress"))
        .await;
    f.record(
        EventKind::ItemStarted,
        json!({ "item": { "id": "build", "type": "command_execution", "parent_id": "helper" } }),
    )
    .await;
    let child = |status, started| {
        json!({
            "item": { "id": "nested-child", "type": "subagent", "parent_id": "helper",
                "status": status, "run_started": started },
        })
    };
    f.record(EventKind::ItemStarted, child("in_progress", true))
        .await;
    f.age_events().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");
    f.record(EventKind::ItemUpdated, subagent("stopped")).await;
    f.age_events().await;
    f.progress("tool", true).await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
    f.record(
        EventKind::ItemStarted,
        json!({ "item": { "id": "late-command", "type": "command_execution", "parent_id": "helper" } }),
    )
    .await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
    f.record(EventKind::ItemUpdated, child("in_progress", false))
        .await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
    f.record(EventKind::ItemUpdated, child("in_progress", true))
        .await;
    f.age_events().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");
    f.record(EventKind::ItemCompleted, child("completed", false))
        .await;
    f.age_events().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
}

#[tokio::test]
async fn the_http_wait_resume_checks_the_body_and_path() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    let wakeup = f.tick().await["wakeup"]["id"].clone();
    let path = format!("/api/chats/{}/wait/resume", f.chat);
    let (status, _) = f
        .post(&path, json!({ "chatId": id(), "wakeupId": wakeup }))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = f
        .post(&path, json!({ "wakeupId": wakeup, "unexpected": true }))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(f.s.store.run(&f.run).await.unwrap()["status"], "running");
}

#[tokio::test]
async fn an_accepted_resume_keeps_the_observation_when_the_target_restarts_and_rechecks_access() {
    let f = Fixture::new().await;
    let target = f.target().await;
    let target = text(&target, "id");
    f.github_state("completed", Some("success"), 0);
    let wait = wait_for::schedule(
        &f.s,
        &f.token,
        &json!({
            "conditions": [f.github_condition(), { "type": "run_finished", "runId": target }],
            "mode": "all",
            "timeoutSeconds": 420,
            "reason": "Wait for results",
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        wait["wakeup"]["members"][0]["observation"]["pluginResult"]["conclusion"],
        "success"
    );
    f.age_wait().await;
    f.s.store
        .change_run(
            target,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Succeeded),
                finished_at: Some(Some(now())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let wakeup = f.tick().await["wakeup"]["id"].clone();
    f.s.worker
        .active
        .lock()
        .await
        .insert(f.run.clone(), tokio_util::sync::CancellationToken::new());
    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::OK);

    connections::set_enabled(
        &f.s,
        "github",
        &f.instance,
        &cairn_contracts::PluginEnabledInput { enabled: false },
    )
    .await
    .unwrap();
    f.s.store
        .change_run(
            target,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Running),
                finished_at: Some(None),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    f.s.worker.active.lock().await.remove(&f.run);
    f.s.store
        .change_run(
            &f.run,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Cancelled),
                finished_at: Some(Some(now())),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let resumed = f.tick().await;
    assert_eq!(
        resumed["run"]["chatExecution"]["messageId"], wakeup,
        "{resumed}"
    );
    let prompt = f.resumed_observation().await;
    assert!(prompt.contains(target));
    assert!(prompt.contains("\"status\":\"succeeded\""), "{prompt}");
    assert!(prompt.contains(r#""state":"unavailable""#), "{prompt}");
    assert!(!prompt.contains(r#""conclusion":"success""#), "{prompt}");
}

#[tokio::test]
async fn unpausing_after_retirement_starts_unclaimed_queued_work_without_replaying() {
    let f = Fixture::new().await;
    let next = id();
    f.s.chat_send(
        &f.chat,
        json!({ "id": next, "text": "Check the logs", "mode": "queue" }),
    )
    .await
    .unwrap();
    f.finished_job().await;
    f.s.chat_pause(&f.chat, true).await.unwrap();
    let stopped = f.s.store.run(&f.run).await.unwrap();
    f.s.store
        .change_run(
            &f.run,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Cancelled),
                finished_at: Some(Some(now())),
                session_id: Some(None),
                workspace: Some(None),
                boundary: Some(json!({
                    "environmentExpired": true,
                    "retiredWait": { "messageId": stopped["chatExecution"]["messageId"] },
                })),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    assert_eq!(f.tick().await["waitResume"]["state"], "environment_lost");
    f.s.chat_send(
        &f.chat,
        json!({ "id": id(), "text": "Continue from the saved result", "mode": "queue" }),
    )
    .await
    .unwrap();
    assert!(f.tick().await["wakeup"].is_null());
    let (status, unpaused) = f
        .post(
            &format!("/api/chats/{}/pause", f.chat),
            json!({ "paused": false }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{unpaused}");
    let resumed = f.tick().await;
    assert_eq!(resumed["paused"], false);
    assert_eq!(
        resumed["run"]["chatExecution"]["messageId"], next,
        "{resumed}"
    );
    assert_eq!(resumed["run"]["chatExecution"]["recovery"], false);
}

#[tokio::test]
async fn an_accepted_resume_stays_pending_if_the_saved_environment_is_lost() {
    verify_receipt_after_retirement(false, true).await;
}

#[tokio::test]
async fn retirement_preserves_a_job_receipt_recorded_after_the_accepted_wait_timed_out() {
    verify_receipt_after_retirement(true, true).await;
}

#[tokio::test]
async fn retirement_preserves_a_late_job_receipt_before_any_takeover_request() {
    verify_receipt_after_retirement(true, false).await;
}

async fn verify_receipt_after_retirement(late: bool, accepted: bool) {
    let f = Fixture::new().await;
    let job = f.finished_job().await;
    f.age_wait().await;
    if late {
        let mut chat = f.s.conversation_boundary(&f.chat).await.unwrap();
        chat["wakeup"]["wakeAt"] = (now() - 30_000).into();
        f.s.store.save_conversation_boundary(chat).await.unwrap();
    }
    let blocked = f.tick().await;
    let wakeup = blocked["wakeup"]["id"].clone();
    if accepted {
        assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::OK);
    }
    f.s.store
        .change_run(
            &f.run,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Cancelled),
                session_id: Some(None),
                workspace: Some(None),
                workspace_cleaned_at: Some(None),
                boundary: Some(json!({
                    "environmentExpired": true,
                    "retiredWait": { "messageId": blocked["wakeup"]["messageId"] },
                })),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let detail = f.tick().await;
    assert_eq!(detail["run"]["status"], "cancelled");
    assert_eq!(detail["wakeup"]["id"], wakeup);
    assert_eq!(detail["waitResume"]["state"], "environment_lost");
    if late {
        assert_eq!(detail["wakeup"]["observation"]["state"], "timed_out");
    }
    let receipt = &detail["wakeup"]["observation"]["jobResult"]["receipt"];
    assert_eq!(receipt["exitCode"], 0);
    assert!(receipt.get("logTail").is_none());
    let log_tail: String =
        f.s.store
            .read(move |db| {
                Ok(db.0.query_row(
            "SELECT json_extract(outcome,'$.receipt.logTail') FROM background_jobs WHERE job_id=?",
            [job],
            |row| row.get(0),
        )?)
            })
            .await
            .unwrap();
    assert_eq!(log_tail, "backend: 3152 tests passed");
    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::CONFLICT);

    let token = common::relay_fixture::grant(&f.s, &["read"]).await;
    let app = common::relay_fixture::router(f.s.clone()).await.unwrap();
    let read = async |args| {
        let request = common::request("POST", "/mcp")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": common::mcp_arguments("read_run_content", &args),
                })
                .to_string(),
            ))
            .unwrap();
        let response = common::send(&app, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let response = common::read_json(response).await;
        assert_ne!(response["result"]["isError"], true, "{response}");
        let chunk = &response["result"]["structuredContent"]["result"];
        serde_json::from_str::<Value>(text(chunk, "data")).unwrap()
    };
    let metadata = read(json!({ "runId": f.run, "offset": 0 })).await;
    if late {
        assert_eq!(metadata["wakeup"]["observation"]["state"], "timed_out");
    }
    assert_eq!(
        metadata["wakeup"]["observation"]["jobResult"]["receipt"]["logTail"],
        "backend: 3152 tests passed"
    );
    f.s.chat_send(
        &f.chat,
        json!({ "id": id(), "text": "Continue from the saved result", "mode": "queue" }),
    )
    .await
    .unwrap();
    assert!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"].is_null());
    let (run, original_wait) = (f.run.clone(), wakeup.as_str().unwrap().to_owned());
    let event_id = f.s.store.read(move |db| {
        Ok(db.0.query_row(
            "SELECT id FROM events WHERE run_id=? AND json_extract(payload,'$.retiredWaitReceipts.wakeupId')=?",
            [run, original_wait],
            |row| row.get::<_, i64>(0),
        )?)
    }).await.unwrap();
    let archived = read(json!({ "runId": f.run, "eventId": event_id, "offset": 0 })).await;
    assert_eq!(
        archived["payload"]["retiredWaitReceipts"]["results"][0]["jobResult"]["receipt"]["logTail"],
        "backend: 3152 tests passed"
    );
}

#[tokio::test]
async fn a_takeover_keeps_the_group_timeout_when_its_timer_and_dependency_finish_late() {
    let f = Fixture::new().await;
    let target = f.target().await;
    let scheduled = wait_for::schedule(
        &f.s,
        &f.token,
        &json!({
            "conditions": [
                { "type": "delay", "seconds": 120 },
                { "type": "run_finished", "runId": target["id"] },
            ],
            "mode": "any",
            "timeoutSeconds": 60,
            "reason": "Wait for the timer or the other run",
        }),
    )
    .await
    .unwrap();
    assert_eq!(scheduled["deferred"], true);
    let wakeup = scheduled["wakeup"]["id"].clone();
    f.age_wait().await;
    let mut chat = f.s.conversation_boundary(&f.chat).await.unwrap();
    chat["wakeup"]["wakeAt"] = (chat["wakeup"]["createdAt"].as_i64().unwrap() + 60_000).into();
    f.s.store.save_conversation_boundary(chat).await.unwrap();
    f.s.store
        .change_run(
            text(&target, "id"),
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Succeeded),
                finished_at: Some(Some(now())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::OK);
    assert_eq!(f.tick().await["run"]["chatExecution"]["messageId"], wakeup);
    let received: Value = serde_json::from_str(&f.resumed_observation().await).unwrap();
    assert_eq!(received["state"], "timed_out");
    assert!(received["members"][0]["result"].is_null());
    assert!(received["members"][1]["result"].is_null());
}

#[tokio::test]
async fn stopping_a_dependency_wait_after_the_deadline_does_not_complete_the_group() {
    verify_dependency_stopped_after_deadline(true).await;
}

#[tokio::test]
async fn stopping_a_single_dependency_after_the_deadline_does_not_complete_the_wait() {
    verify_dependency_stopped_after_deadline(false).await;
}

async fn verify_dependency_stopped_after_deadline(grouped: bool) {
    let f = Fixture::new().await;
    let target = f.target().await;
    let target_id = text(&target, "id");
    let target_chat_id = text(&target, "taskId");
    f.s.store
        .change_run(
            target_id,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Succeeded),
                finished_at: Some(Some(now() - 60_000)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut target_chat = f.s.conversation_boundary(target_chat_id).await.unwrap();
    target_chat["wakeup"] = json!({
        "id": id(), "messageId": target["chatExecution"]["messageId"],
        "reason": "Wait before continuing", "seconds": 600,
        "createdAt": now() - 60_000, "wakeAt": now() + 540_000,
    });
    f.s.store
        .save_conversation_boundary(target_chat)
        .await
        .unwrap();
    let dependency = json!({ "type": "run_finished", "runId": target_id });
    let scheduled = if grouped {
        let completed = f.target().await;
        f.s.store
            .change_run(
                text(&completed, "id"),
                cairn_installation::runs::RunChanges {
                    status: Some(cairn_contracts::RunStatus::Succeeded),
                    finished_at: Some(Some(now() - 60_000)),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        wait_for::schedule(
            &f.s,
            &f.token,
            &json!({
                "conditions": [dependency, { "type": "run_finished", "runId": completed["id"] }],
                "mode": "all", "timeoutSeconds": 60,
                "reason": "Wait for the other conversation",
            }),
        )
        .await
        .unwrap()
    } else {
        f.schedule(dependency).await
    };
    assert_eq!(scheduled["deferred"], true);
    let wakeup = scheduled["wakeup"]["id"].clone();
    f.age_wait().await;
    let mut chat = f.s.conversation_boundary(&f.chat).await.unwrap();
    chat["wakeup"]["wakeAt"] = (now() - 30_000).into();
    f.s.store.save_conversation_boundary(chat).await.unwrap();

    let (status, stopped) = f
        .post(&format!("/api/chats/{target_chat_id}/stop"), json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{stopped}");
    assert!(stopped["wakeup"].is_null());
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::OK);
    assert_eq!(f.tick().await["run"]["chatExecution"]["messageId"], wakeup);
    let received: Value = serde_json::from_str(&f.resumed_observation().await).unwrap();
    assert_eq!(received["state"], "timed_out");
    if grouped {
        assert!(received["members"][0]["result"].is_null());
        assert_eq!(received["members"][1]["result"]["state"], "completed");
    }
}

#[tokio::test]
async fn an_observed_group_dependency_survives_the_deadline_while_the_turn_stays_silent() {
    let f = Fixture::new().await;
    let (first, second) = (f.target().await, f.target().await);
    let scheduled = wait_for::schedule(
        &f.s,
        &f.token,
        &json!({
            "conditions": [
                { "type": "run_finished", "runId": first["id"] },
                { "type": "run_finished", "runId": second["id"] },
            ],
            "mode": "any", "timeoutSeconds": 420,
            "reason": "Wait for either conversation",
        }),
    )
    .await
    .unwrap();
    let wakeup = scheduled["wakeup"]["id"].clone();
    f.age_wait().await;
    f.s.store
        .change_run(
            text(&first, "id"),
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Succeeded),
                finished_at: Some(Some(now())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
    assert_eq!(f.blocked_announcements().await.len(), 1);
    let ready = f.ready_events().await;
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0]["wakeupId"], wakeup);
    let mut chat = f.s.conversation_boundary(&f.chat).await.unwrap();
    chat["wakeup"]["wakeAt"] = now().into();
    f.s.store.save_conversation_boundary(chat).await.unwrap();

    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::OK);
    assert_eq!(f.tick().await["run"]["chatExecution"]["messageId"], wakeup);
    let received: Value = serde_json::from_str(&f.resumed_observation().await).unwrap();
    assert_eq!(received["state"], "completed");
    assert_eq!(received["members"][0]["result"]["runId"], first["id"]);
    assert!(received["members"][1]["result"].is_null());
    assert_eq!(f.ready_events().await, ready);
}

#[tokio::test]
async fn a_running_turn_retains_a_partial_group_result_when_its_dependency_restarts() {
    let f = Fixture::new().await;
    let (first, second) = (f.target().await, f.target().await);
    let scheduled = f
        .group(
            "all",
            vec![
                json!({ "type": "run_finished", "runId": first["id"] }),
                json!({ "type": "run_finished", "runId": second["id"] }),
            ],
        )
        .await
        .unwrap();
    let wakeup = &scheduled["wakeup"]["id"];
    f.age_wait().await;

    f.set_status(&first, "succeeded").await;
    let waiting = f.tick().await;
    assert!(waiting["waitResume"].is_null());
    assert_eq!(
        waiting["wakeup"]["members"][0]["observation"]["runId"],
        first["id"]
    );
    assert!(f.ready_events().await.is_empty());

    f.set_status(&first, "running").await;
    f.due().await;
    assert_eq!(f.resume_wait(wakeup).await.0, StatusCode::OK);
    f.tick().await;
    let observed: Value = serde_json::from_str(&f.resumed_observation().await).unwrap();
    assert_eq!(observed["state"], "timed_out");
    assert_eq!(observed["members"][0]["result"]["runId"], first["id"]);
    assert!(observed["members"][1]["result"].is_null());
}

#[tokio::test]
async fn taking_over_a_ready_group_before_the_scheduler_records_its_result_once() {
    let f = Fixture::new().await;
    let job = f.pending_job().await;
    let scheduled = f
        .group(
            "any",
            vec![
                json!({ "type": "job_finished", "jobId": job }),
                json!({ "type": "delay", "seconds": 2_400 }),
            ],
        )
        .await
        .unwrap();
    let wakeup = &scheduled["wakeup"]["id"];
    f.age_wait().await;
    f.finish_job_with_receipt(&job, now()).await;

    assert!(f.ready_events().await.is_empty());
    assert_eq!(f.resume_wait(wakeup).await.0, StatusCode::OK);
    let ready = f.ready_events().await;
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0]["wakeupId"], *wakeup);
    assert_eq!(ready[0]["members"][0]["result"]["jobId"], job);

    f.tick().await;
    assert_eq!(f.ready_events().await, ready);
}

#[tokio::test]
async fn a_timer_winner_keeps_its_observation_when_the_running_job_finishes_later() {
    let f = Fixture::new().await;
    let job = f.pending_job().await;
    let scheduled = f
        .group(
            "any",
            vec![
                json!({ "type": "delay", "seconds": 60 }),
                json!({ "type": "job_finished", "jobId": job }),
            ],
        )
        .await
        .unwrap();
    let wakeup = &scheduled["wakeup"]["id"];
    f.age_wait().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");
    let ready = f.ready_events().await;
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0]["members"][0]["result"]["type"], "time");
    assert!(ready[0]["members"][1]["result"].is_null());

    f.finish_job_with_receipt(&job, now()).await;
    assert_eq!(f.resume_wait(wakeup).await.0, StatusCode::OK);
    f.tick().await;
    let observed: Value = serde_json::from_str(&f.resumed_observation().await).unwrap();
    assert_eq!(observed["state"], "completed");
    assert_eq!(observed["members"][0]["result"]["type"], "time");
    assert!(observed["members"][1]["result"].is_null());
    assert_eq!(f.ready_events().await, ready);
}

#[tokio::test]
async fn a_native_winner_freezes_its_group_before_other_targets_finish() {
    let f = Fixture::new().await;
    let (first, second) = (f.target().await, f.target().await);
    let scheduled = f
        .group(
            "any",
            vec![
                json!({ "type": "run_finished", "runId": first["id"] }),
                json!({ "type": "run_finished", "runId": second["id"] }),
            ],
        )
        .await
        .unwrap();
    let wakeup = &scheduled["wakeup"]["id"];
    f.age_wait().await;
    f.set_status(&first, "succeeded").await;
    let ready = f.ready_events().await;
    assert_eq!(ready.len(), 1);
    assert_eq!(ready[0]["members"][0]["result"]["runId"], first["id"]);
    assert!(ready[0]["members"][1]["result"].is_null());

    f.set_status(&second, "succeeded").await;
    assert_eq!(f.resume_wait(wakeup).await.0, StatusCode::OK);
    f.tick().await;
    let observed: Value = serde_json::from_str(&f.resumed_observation().await).unwrap();
    assert_eq!(observed["state"], "completed");
    assert_eq!(observed["members"][0]["result"]["runId"], first["id"]);
    assert!(observed["members"][1]["result"].is_null());
    assert_eq!(f.ready_events().await, ready);
}

#[tokio::test]
async fn a_run_dependency_keeps_its_on_time_result_after_new_work() {
    let f = Fixture::new().await;
    let target = f.target().await;
    let target_chat = text(&target, "taskId");
    f.schedule(json!({ "type": "run_finished", "runId": target["id"] }))
        .await;
    f.finish().await;
    f.s.chat_pause(&f.chat, true).await.unwrap();
    f.set_status(&target, "succeeded").await;

    let mut paused = f.s.conversation_boundary(&f.chat).await.unwrap();
    paused["wakeup"]["wakeAt"] = now().into();
    f.s.store.save_conversation_boundary(paused).await.unwrap();
    let queued =
        f.s.chat_send(
            target_chat,
            json!({ "id": id(), "text": "Start different work" }),
        )
        .await
        .unwrap();
    assert_eq!(queued["status"], "queued");
    let next = f.s.chat_detail(target_chat).await.unwrap();
    assert_eq!(next["run"]["id"], target["id"]);

    f.s.chat_pause(&f.chat, false).await.unwrap();
    assert_eq!(f.tick().await["run"]["status"], "queued");
    let observation: Value = serde_json::from_str(&f.resumed_observation().await).unwrap();
    assert_eq!(observation["state"], "completed");
    assert_eq!(observation["status"], "succeeded");
}

#[tokio::test]
async fn run_wait_records_recovery_failure_instead_of_the_provisional_success() {
    verify_run_dependency_after_recovery(cairn_contracts::RunStatus::Failed).await;
}

#[tokio::test]
async fn run_wait_records_success_when_recovery_releases_unchanged_status() {
    verify_run_dependency_after_recovery(cairn_contracts::RunStatus::Succeeded).await;
}

async fn verify_run_dependency_after_recovery(status: cairn_contracts::RunStatus) {
    let f = Fixture::new().await;
    let target = f.target().await;
    let target_id = text(&target, "id");
    f.schedule(json!({ "type": "run_finished", "runId": target_id }))
        .await;
    f.finish().await;
    f.s.chat_pause(&f.chat, true).await.unwrap();

    f.s.store
        .change_run(
            target_id,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Succeeded),
                finished_at: Some(Some(now())),
                recovery_pending: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(f.s.conversation_boundary(&f.chat).await.unwrap()["wakeup"]["observation"].is_null());

    f.s.store
        .change_run(
            target_id,
            cairn_installation::runs::RunChanges {
                status: Some(status),
                recovery_pending: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut paused = f.s.conversation_boundary(&f.chat).await.unwrap();
    paused["wakeup"]["wakeAt"] = now().into();
    f.s.store.save_conversation_boundary(paused).await.unwrap();
    f.s.chat_pause(&f.chat, false).await.unwrap();
    assert_eq!(f.tick().await["run"]["status"], "queued");
    let observation: Value = serde_json::from_str(&f.resumed_observation().await).unwrap();
    assert_eq!(observation["state"], "completed");
    assert_eq!(observation["status"], status.as_str());
}

#[tokio::test]
async fn replacing_a_target_wakeup_with_a_message_does_not_finish_the_dependency() {
    let f = Fixture::new().await;
    let target = f.target().await;
    let target_chat = text(&target, "taskId");
    let mut waiting = f.s.conversation_boundary(target_chat).await.unwrap();
    waiting["wakeup"] = json!({
        "id": id(), "messageId": target["chatExecution"]["messageId"],
        "reason": "Wait before continuing", "seconds": 600,
        "createdAt": now(), "wakeAt": now() + 600_000,
    });
    f.s.store.save_conversation_boundary(waiting).await.unwrap();
    f.set_status(&target, "succeeded").await;
    f.schedule(json!({ "type": "run_finished", "runId": target["id"] }))
        .await;
    f.finish().await;
    f.s.chat_pause(&f.chat, true).await.unwrap();

    f.s.chat_send(
        target_chat,
        json!({ "id": id(), "text": "Replace the target wait" }),
    )
    .await
    .unwrap();
    let mut paused = f.s.conversation_boundary(&f.chat).await.unwrap();
    assert!(paused["wakeup"]["observation"].is_null());
    paused["wakeup"]["wakeAt"] = now().into();
    f.s.store.save_conversation_boundary(paused).await.unwrap();

    f.s.chat_pause(&f.chat, false).await.unwrap();
    assert_eq!(f.tick().await["run"]["status"], "queued");
    let observation: Value = serde_json::from_str(&f.resumed_observation().await).unwrap();
    assert_eq!(observation["state"], "timed_out");
}

#[tokio::test]
async fn retirement_preserves_a_late_job_receipt_outside_the_frozen_group_result() {
    verify_retired_group_receipt(true).await;
}

#[tokio::test]
async fn retirement_preserves_the_group_deadline_before_any_takeover_request() {
    verify_retired_group_receipt(false).await;
}

async fn verify_retired_group_receipt(accepted: bool) {
    let f = Fixture::new().await;
    let job = id();
    let (run, pending_job) = (f.run.clone(), job.clone());
    f.s.store
        .transaction(move |db| {
            db.0.execute(
                "INSERT INTO background_jobs VALUES('request',?,'attempt',?,'fixture',NULL)",
                [run, pending_job],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let target = f.target().await;
    f.s.store
        .change_run(
            text(&target, "id"),
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Succeeded),
                finished_at: Some(Some(now() - 5_000)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let scheduled = wait_for::schedule(
        &f.s,
        &f.token,
        &json!({
            "conditions": [
                { "type": "job_finished", "jobId": job },
                { "type": "run_finished", "runId": target["id"] },
            ],
            "mode": "all",
            "timeoutSeconds": 420,
            "reason": "Wait for the background job and the other run",
        }),
    )
    .await
    .unwrap();
    assert_eq!(scheduled["deferred"], true);
    let wakeup = scheduled["wakeup"]["id"].clone();
    f.age_wait().await;
    f.due().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");
    if accepted {
        assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::CONFLICT);
    }

    f.s.store
        .transaction(move |db| {
            let outcome = json!({
                "state": "finished", "receiptObservedAt": now(),
                "receipt": {
                    "exitCode": 0, "elapsedMs": 5_000, "stopped": false, "timedOut": false,
                    "logTail": "measurement output", "logTruncated": false,
                },
            });
            db.0.execute(
                "UPDATE background_jobs SET outcome=? WHERE job_id=?",
                [outcome.to_string(), job],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let blocked = f.tick().await;
    assert_eq!(blocked["waitResume"]["state"], "blocked");
    if accepted {
        assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::OK);
    }
    f.s.store
        .change_run(
            &f.run,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Cancelled),
                boundary: Some(json!({
                    "environmentExpired": true,
                    "retiredWait": { "messageId": blocked["wakeup"]["messageId"] },
                })),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let detail = f.tick().await;
    assert_eq!(detail["waitResume"]["state"], "environment_lost");
    let retained = &detail["wakeup"];
    assert_eq!(retained["observation"]["state"], "timed_out");
    assert!(retained["observation"]["members"][0]["result"].is_null());
    assert_eq!(
        retained["observation"]["members"][1]["result"]["status"],
        "succeeded"
    );
    let job = &retained["members"][0]["observation"];
    assert_eq!(job["state"], "timed_out");
    let receipt = &job["jobResult"]["receipt"];
    assert_eq!(receipt["exitCode"], 0);
    assert!(receipt.get("logTail").is_none());
}

#[tokio::test]
async fn retirement_displays_the_frozen_group_result_with_current_access() {
    let f = Fixture::new().await;
    let target = f.target().await;
    let target = text(&target, "id");
    f.github_state("completed", Some("success"), 0);
    wait_for::schedule(
        &f.s,
        &f.token,
        &json!({
            "conditions": [f.github_condition(), { "type": "run_finished", "runId": target }],
            "mode": "all",
            "timeoutSeconds": 420,
            "reason": "Wait for results",
        }),
    )
    .await
    .unwrap();
    f.age_wait().await;
    f.s.store
        .change_run(
            target,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Succeeded),
                finished_at: Some(Some(now())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let wakeup = f.tick().await["wakeup"]["id"].clone();
    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::OK);

    f.s.store
        .change_run(
            target,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Running),
                finished_at: Some(None),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    f.s.store
        .change_run(
            &f.run,
            cairn_installation::runs::RunChanges {
                session_id: Some(None),
                workspace: Some(None),
                boundary: Some(json!({ "environmentExpired": true })),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    connections::set_enabled(
        &f.s,
        "github",
        &f.instance,
        &cairn_contracts::PluginEnabledInput { enabled: false },
    )
    .await
    .unwrap();

    let detail = f.tick().await;
    assert_eq!(detail["waitResume"]["state"], "environment_lost");
    let result = &detail["wakeup"]["observation"];
    assert_eq!(result["members"][0]["result"]["state"], "unavailable");
    assert!(result["members"][0]["result"]["pluginResult"].is_null());
    assert_eq!(result["members"][1]["result"]["runId"], target);
    assert_eq!(result["members"][1]["result"]["status"], "succeeded");
    assert_eq!(
        detail["wakeup"]["members"][1]["observation"],
        result["members"][1]["result"]
    );
    assert_eq!(detail["run"]["wakeup"]["observation"], *result);
    let listed =
        f.s.chat_list()
            .await
            .unwrap()
            .into_iter()
            .find(|chat| chat["id"] == f.chat)
            .unwrap();
    assert_eq!(listed["wakeup"]["observation"], *result);

    let active = f.s.store.run(target).await.unwrap();
    let config = f.s.mcps.run_configuration(&f.s, &active).await.unwrap();
    let agent_token = text(&config["env"], "CAIRN_MCP_RUN_TOKEN");
    let public_token = common::relay_fixture::grant(&f.s, &["read"]).await;
    let app = common::relay_fixture::router(f.s.clone()).await.unwrap();
    for (endpoint, token) in [
        ("/mcp", public_token.as_str()),
        ("/mcp-installation", agent_token),
    ] {
        for (command, args) in [
            ("get_chat", json!({ "chatId": f.chat })),
            ("get_run", json!({ "runId": f.run })),
        ] {
            let request = common::request("POST", endpoint)
                .header("authorization", format!("Bearer {token}"))
                .header("content-type", "application/json")
                .body(Body::from(
                    json!({
                        "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                        "params": common::mcp_arguments(command, &args),
                    })
                    .to_string(),
                ))
                .unwrap();
            let response = common::send(&app, request).await;
            assert_eq!(response.status(), StatusCode::OK);
            let response = common::read_json(response).await;
            assert_ne!(response["result"]["isError"], true, "{response}");
            let output = &response["result"]["structuredContent"]["result"];
            if command == "get_chat" {
                let wakeup = &output["chat"]["wakeup"];
                assert_eq!(wakeup["observation"]["state"], result["state"]);
                assert!(wakeup["observation"]["members"].is_null());
                for index in 0..2 {
                    assert_eq!(
                        wakeup["members"][index]["observation"], result["members"][index]["result"],
                        "{endpoint} {command}: {response}"
                    );
                }
            } else {
                assert_eq!(
                    output["run"]["run"]["wakeup"]["observation"], *result,
                    "{endpoint} {command}: {response}"
                );
            }
        }
    }
}

#[tokio::test]
async fn a_revoked_node_preserves_the_accepted_wait_queued_before_admission() {
    revoke_node_before_accepted_resume_starts(RevokedWaitStage::Queued).await;
}

#[tokio::test]
async fn a_revoked_node_preserves_the_accepted_wait_during_preparation() {
    revoke_node_before_accepted_resume_starts(RevokedWaitStage::Preparing).await;
}

#[tokio::test]
async fn remote_node_revocation_keeps_a_wait_when_startup_proof_cannot_be_read() {
    revoke_node_before_accepted_resume_starts(RevokedWaitStage::UnconfirmedStartup("native")).await;
}

#[tokio::test]
async fn remote_vm_revocation_keeps_a_wait_when_startup_proof_cannot_be_read() {
    revoke_node_before_accepted_resume_starts(RevokedWaitStage::UnconfirmedStartup("firecracker"))
        .await;
}

enum RevokedWaitStage {
    Queued,
    Preparing,
    UnconfirmedStartup(&'static str),
}

async fn revoke_node_before_accepted_resume_starts(stage: RevokedWaitStage) {
    use common::attempt_fixture::StoreAttemptFixture;
    use common::node_fixture::StoreNodeFixture;

    let mut f = Fixture::new().await;
    let unconfirmed = matches!(stage, RevokedWaitStage::UnconfirmedStartup(_));
    let manager = if unconfirmed {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        Arc::make_mut(&mut f.s).config.public_url =
            format!("http://{}", listener.local_addr().unwrap());
        let router = cairn_installation::http::router(f.s.clone()).await.unwrap();
        Some(common::serve(listener, router))
    } else {
        None
    };
    let node = id();
    f.s.store
        .put_node_fixture(json!({ "id": node, "local": false }))
        .await
        .unwrap();
    let followup = id();
    f.s.chat_send(
        &f.chat,
        json!({ "id": followup, "text": "Check the logs afterwards", "mode": "queue" }),
    )
    .await
    .unwrap();
    let job = f.finished_job().await;
    f.age_wait().await;
    let wait = f.tick().await;
    let wakeup = &wait["wakeup"]["id"];
    let (status, accepted) = f.resume_wait(wakeup).await;
    assert_eq!(status, StatusCode::OK, "{accepted}");
    let queued = f.tick().await;
    assert_eq!(queued["run"]["status"], "queued");
    assert_eq!(queued["run"]["chatExecution"]["messageId"], *wakeup);
    assert!(queued["wakeup"].is_null());

    f.s.store
        .change_run(
            &f.run,
            cairn_installation::runs::RunChanges {
                status: matches!(stage, RevokedWaitStage::Preparing)
                    .then_some(cairn_contracts::RunStatus::Running),
                recovery_pending: unconfirmed.then_some(true),
                placement: Some(Box::new(
                    cairn_installation::nodes::run_placement::PlacementChanges {
                        node_id: Some(Some(node.clone())),
                        ..Default::default()
                    },
                )),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    if let RevokedWaitStage::UnconfirmedStartup(backend) = stage {
        let attempt = id();
        f.s.store
            .put_attempt_fixture(json!({
                "id": attempt, "nodeId": node, "runId": f.run, "leaseRequired": true,
            }))
            .await
            .unwrap();
        f.s.store
            .save_checkpoint_boundary(
                &f.run,
                json!({
                    "nodeId": node, "runnerId": attempt, "launched": true, "launchedTurn": wakeup,
                    "prepared": { "backend": backend, "isolated": true },
                }),
            )
            .await
            .unwrap();
        f.s.node_lease_deadlines.lock().await.insert(
            attempt,
            tokio::time::Instant::now() - Duration::from_secs(60),
        );
    }
    let (status, revoked) = f
        .post(
            &format!("/api/nodes/{node}/revoke"),
            json!({
                "discardWorkingFiles": true,
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{revoked}");

    if unconfirmed {
        // The real proxy denies the revoked node's fence request. The expired
        // lease is sufficient to detach, but cannot prove provider delivery.
        f.s.detach_stopped_environments().await.unwrap();
    }
    let expired = f.tick().await;
    assert_eq!(expired["waitResume"]["state"], "environment_lost");
    assert_eq!(
        expired["waitResume"]["requestedAt"],
        accepted["waitResume"]["requestedAt"]
    );
    assert_eq!(expired["wakeup"]["id"], *wakeup);
    assert_eq!(expired["wakeup"]["observation"]["jobId"], job);
    assert!(
        expired["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| { message["id"] == followup && message["status"] == "queued" })
    );
    if let Some(manager) = manager {
        assert_eq!(expired["run"]["status"], "cancelled");
        assert_eq!(f.resume_wait(wakeup).await.0, StatusCode::CONFLICT);
        manager.abort();
    }
}

#[tokio::test]
async fn retirement_keeps_an_accepted_timer_in_run_detail_and_list() {
    let f = Fixture::new().await;
    let wakeup = id();
    let created = now() - 11 * 60_000;
    let mut chat = f.s.conversation_boundary(&f.chat).await.unwrap();
    let run = f.s.store.run(&f.run).await.unwrap();
    chat["wakeup"] = json!({
        "id": wakeup, "messageId": run["chatExecution"]["messageId"],
        "reason": "Wait for the delay", "seconds": 60,
        "createdAt": created, "wakeAt": created + 60_000,
    });
    f.s.store.save_conversation_boundary(chat).await.unwrap();
    assert_eq!(f.resume_wait(&json!(wakeup)).await.0, StatusCode::OK);
    f.s.store
        .change_run(
            &f.run,
            cairn_installation::runs::RunChanges {
                session_id: Some(None),
                workspace: Some(None),
                boundary: Some(json!({ "environmentExpired": true })),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let detail = f.tick().await;
    assert_eq!(detail["waitResume"]["state"], "environment_lost");
    let observed = &detail["wakeup"]["observation"];
    assert_eq!(observed["state"], "completed");
    assert_eq!(observed["type"], "time");

    let app = cairn_installation::http::router(f.s.clone()).await.unwrap();
    for path in [format!("/api/runs/{}", f.run), "/api/runs".into()] {
        let request = common::request("GET", &path)
            .extension(InstallationIdentity::trusted(
                InstallationRole::Owner,
                "fixture-owner",
            ))
            .body(Body::empty())
            .unwrap();
        let response = common::send(&app, request).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let response = common::read_json(response).await;
        let entry = if let Some(runs) = response.as_array() {
            runs.iter().find(|run| run["id"] == f.run).unwrap()
        } else {
            &response
        };
        assert_eq!(entry["wakeup"]["observation"], *observed, "{path}");
    }
}

#[tokio::test]
async fn retirement_rechecks_recorded_results_even_without_an_accepted_resume() {
    let f = Fixture::new().await;
    let job = id();
    let (run, pending_job) = (f.run.clone(), job.clone());
    f.s.store
        .transaction(move |db| {
            db.0.execute(
                "INSERT INTO background_jobs VALUES('request',?,'attempt',?,'fixture',NULL)",
                [run, pending_job],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    f.github_state("completed", Some("success"), 0);
    let wait = wait_for::schedule(
        &f.s,
        &f.token,
        &json!({
            "conditions": [f.github_condition(), { "type": "job_finished", "jobId": job }],
            "mode": "all",
            "timeoutSeconds": 420,
            "reason": "Wait for results",
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        wait["wakeup"]["members"][0]["observation"]["pluginResult"]["conclusion"],
        "success"
    );
    let token = common::relay_fixture::grant(&f.s, &["read"]).await;
    let mcp = common::relay_fixture::router(f.s.clone()).await.unwrap();
    let call = async |command: &str, args: Value| {
        let request = common::request("POST", "/mcp")
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "application/json")
            .body(Body::from(
                json!({
                    "jsonrpc": "2.0", "id": 1, "method": "tools/call",
                    "params": common::mcp_arguments(command, &args),
                })
                .to_string(),
            ))
            .unwrap();
        let response = common::send(&mcp, request).await;
        assert_eq!(response.status(), StatusCode::OK);
        let response = common::read_json(response).await;
        assert_ne!(response["result"]["isError"], true, "{response}");
        response["result"]["structuredContent"]["result"].clone()
    };
    let wait_event = |output: &Value| {
        output["events"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| &entry["event"])
            .find(|event| {
                event["type"] == "chat.wait" && event["payload"]["id"] == wait["wakeup"]["id"]
            })
            .unwrap_or_else(|| panic!("Wait event missing: {output}"))
            .clone()
    };
    let authorized = call("get_run", json!({ "runId": f.run })).await;
    let event = wait_event(&authorized);
    let event_id = event["id"].as_i64().unwrap();
    assert_eq!(
        event["payload"]["members"][0]["observation"]["pluginResult"]["conclusion"],
        "success"
    );

    let stored_job = job.clone();
    f.s.store
        .transaction(move |db| {
            let outcome = json!({
                "state": "finished", "receiptObservedAt": now(),
                "receipt": {
                    "exitCode": 0, "elapsedMs": 5_000, "stopped": false, "timedOut": false,
                    "logTail": "measurement output", "logTruncated": false,
                },
            });
            db.0.execute(
                "UPDATE background_jobs SET outcome=? WHERE job_id=?",
                [outcome.to_string(), stored_job],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    connections::set_enabled(
        &f.s,
        "github",
        &f.instance,
        &cairn_contracts::PluginEnabledInput { enabled: false },
    )
    .await
    .unwrap();
    let pending = f.s.chat_detail(&f.chat).await.unwrap();
    let listed = call("get_run", json!({ "runId": f.run })).await;
    let app = cairn_installation::http::router(f.s.clone()).await.unwrap();
    let chat_list_request = common::request("GET", "/api/chats")
        .extension(InstallationIdentity::trusted(
            InstallationRole::Owner,
            "fixture-owner",
        ))
        .body(Body::empty())
        .unwrap();
    let chat_list_response = common::send(&app, chat_list_request).await;
    assert_eq!(chat_list_response.status(), StatusCode::OK);
    let chat_list = common::read_json(chat_list_response).await;
    let listed_chat = chat_list
        .as_array()
        .unwrap()
        .iter()
        .find(|chat| chat["id"] == f.chat)
        .unwrap();
    let list_request = common::request("GET", "/api/runs")
        .extension(InstallationIdentity::trusted(
            InstallationRole::Owner,
            "fixture-owner",
        ))
        .body(Body::empty())
        .unwrap();
    let list_response = common::send(&app, list_request).await;
    assert_eq!(list_response.status(), StatusCode::OK);
    let list_data = common::read_json(list_response).await;
    let entry = list_data
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["id"] == f.run)
        .unwrap();
    for wakeup in [
        &pending["wakeup"],
        &pending["run"]["wakeup"],
        &listed_chat["wakeup"],
        &listed["run"]["run"]["wakeup"],
        &entry["wakeup"],
    ] {
        assert_eq!(
            wakeup["members"][0]["observation"]["state"], "unavailable",
            "{wakeup}"
        );
        assert!(wakeup["members"][0]["observation"]["pluginResult"].is_null());
    }
    let run = f.s.store.run(&f.run).await.unwrap();
    f.s.store
        .change_run(
            &f.run,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Cancelled),
                finished_at: Some(Some(now())),
                boundary: Some(json!({
                    "environmentExpired": true,
                    "retiredWait": { "messageId": run["chatExecution"]["messageId"] },
                })),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let detail = f.tick().await;
    assert_eq!(detail["waitResume"]["state"], "environment_lost");
    assert!(detail["waitResume"]["requestedAt"].is_null());
    let members = &detail["wakeup"]["members"];
    assert_eq!(members[0]["observation"]["state"], "unavailable");
    assert!(members[0]["observation"]["pluginResult"].is_null());
    assert!(members[0]["display"].is_null());
    assert_eq!(members[1]["observation"]["jobId"], job);
    let receipt = &members[1]["observation"]["jobResult"]["receipt"];
    assert_eq!(receipt["exitCode"], 0);
    assert!(receipt.get("logTail").is_none());
    let listed =
        f.s.chat_list()
            .await
            .unwrap()
            .into_iter()
            .find(|chat| chat["id"] == f.chat)
            .unwrap();
    assert_eq!(listed["wakeup"]["members"], *members);
    let remaining = call("get_run", json!({ "runId": f.run })).await;
    let historical = call(
        "read_run_history",
        json!({ "runId": f.run, "before": event_id + 1, "history": remaining["history"] }),
    )
    .await;
    let content = call(
        "read_run_content",
        json!({ "runId": f.run, "eventId": event_id }),
    )
    .await;
    let chunk: Value = serde_json::from_str(content["data"].as_str().unwrap()).unwrap();
    for event in [wait_event(&remaining), wait_event(&historical), chunk] {
        let member = &event["payload"]["members"][0];
        assert_eq!(member["observation"]["state"], "unavailable", "{event}");
        assert!(member["observation"]["pluginResult"].is_null(), "{event}");
        assert!(member["display"].is_null(), "{event}");
        assert_eq!(event["payload"]["members"].as_array().unwrap().len(), 2);
    }
    for path in [format!("/api/runs/{}", f.run), "/api/runs".into()] {
        let request = common::request("GET", &path)
            .extension(InstallationIdentity::trusted(
                InstallationRole::Owner,
                "fixture-owner",
            ))
            .body(Body::empty())
            .unwrap();
        let response = common::send(&app, request).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
        let response = common::read_json(response).await;
        let visible = if let Some(runs) = response.as_array() {
            runs.iter().find(|run| run["id"] == f.run).unwrap()
        } else {
            &response
        };
        assert_eq!(visible["wakeup"]["members"], *members, "{path}");
    }
}

#[tokio::test]
async fn live_display_can_be_observed_again_without_changing_historys_source() {
    let f = Fixture::new().await;
    let target = f.target().await;
    let target = text(&target, "id");
    let wait = wait_for::schedule(
        &f.s,
        &f.token,
        &json!({
            "conditions": [f.github_condition(), { "type": "run_finished", "runId": target }],
            "mode": "any", "timeoutSeconds": 420, "reason": "Wait for either result",
        }),
    )
    .await
    .unwrap();
    let display = &wait["wakeup"]["members"][0]["display"];
    assert!(display.is_object());
    f.finish().await;
    github::instance(&f.s, "Backup", "fixture-backup-token", &[MAIN_AGENT_ID]).await;
    connections::set_enabled(
        &f.s,
        "github",
        &f.instance,
        &cairn_contracts::PluginEnabledInput { enabled: false },
    )
    .await
    .unwrap();
    assert!(f.s.chat_detail(&f.chat).await.unwrap()["wakeup"]["members"][0]["display"].is_null());
    let mut chat = f.s.conversation_boundary(&f.chat).await.unwrap();
    chat["wakeup"]["members"][0]["nextCheckAt"] = 0.into();
    f.s.store.save_conversation_boundary(chat).await.unwrap();
    conditions::poll_once(&f.s).await.unwrap();
    assert_eq!(
        f.s.chat_detail(&f.chat).await.unwrap()["wakeup"]["members"][0]["display"],
        *display
    );

    f.s.store
        .change_run(
            target,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Succeeded),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(f.tick().await["run"]["status"], "queued");
    let run = f.run.clone();
    let (registered, resumed) =
        f.s.store
            .read(move |db| {
                let events = db.event_page(&run, 0, 100)?;
                let payload = |kind| {
                    let event = events.iter().find(|event| event.kind == kind).unwrap();
                    serde_json::from_str::<Value>(event.payload.as_ref().unwrap().get())
                };
                Ok((
                    payload(EventKind::ChatWait)?,
                    payload(EventKind::ChatWakeup)?,
                ))
            })
            .await
            .unwrap();
    assert!(
        registered["members"][0]["display"].is_null(),
        "{registered}"
    );
    assert_eq!(resumed["members"][0]["display"], *display, "{resumed}");
}

#[tokio::test]
async fn history_rechecks_immediate_plugin_results_without_a_pending_wait() {
    let f = Fixture::new().await;
    f.github_state("completed", Some("success"), 0);
    let result = f.schedule(f.github_condition()).await;
    assert_eq!(result["deferred"], false);
    let read = async || {
        let run = f.run.clone();
        f.s.store
            .read(move |db| {
                let event = db
                    .event_page(&run, 0, 100)?
                    .into_iter()
                    .find(|event| event.kind == EventKind::ChatWaitReady)
                    .unwrap();
                Ok(serde_json::from_str::<Value>(event.payload.unwrap().get())?)
            })
            .await
            .unwrap()
    };
    let ready = read().await;
    assert_eq!(ready["pluginResult"]["conclusion"], "success");
    assert!(ready["waitCondition"].is_null());

    connections::set_enabled(
        &f.s,
        "github",
        &f.instance,
        &cairn_contracts::PluginEnabledInput { enabled: false },
    )
    .await
    .unwrap();
    let ready = read().await;
    assert_eq!(ready["state"], "unavailable", "{ready}");
    assert!(ready["pluginResult"].is_null());
    assert_eq!(ready["immediate"], true);
    assert_eq!(ready["reason"], "Wait for result");
}

#[tokio::test]
async fn history_rechecks_wait_results_after_the_resume_was_launched() {
    let f = Fixture::new().await;
    let target = f.target().await;
    let target = text(&target, "id");
    f.github_state("completed", Some("success"), 0);
    let wait = wait_for::schedule(
        &f.s,
        &f.token,
        &json!({
            "conditions": [f.github_condition(), { "type": "run_finished", "runId": target }],
            "mode": "all",
            "timeoutSeconds": 420,
            "reason": "Wait for results",
        }),
    )
    .await
    .unwrap();
    f.age_wait().await;
    f.s.store
        .change_run(
            target,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Succeeded),
                finished_at: Some(Some(now())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let wakeup = &wait["wakeup"]["id"];
    assert_eq!(f.resume_wait(wakeup).await.0, StatusCode::OK);
    let detail = f.tick().await;
    assert_eq!(detail["run"]["chatExecution"]["messageId"], *wakeup);
    for prompt in [
        &detail["run"]["chatExecution"]["text"],
        &detail["run"]["snapshot"]["task"]["prompt"],
    ] {
        assert!(prompt.is_string());
        assert!(
            !prompt.as_str().unwrap().contains("pluginResult"),
            "{prompt}"
        );
    }
    let read = async || {
        let run = f.run.clone();
        f.s.store
            .read(move |db| {
                let event = db
                    .event_page(&run, 0, 100)?
                    .into_iter()
                    .find(|event| event.kind == EventKind::ChatWakeup)
                    .unwrap();
                Ok(serde_json::from_str::<Value>(event.payload.unwrap().get())?)
            })
            .await
            .unwrap()
    };
    let published = read().await;
    assert_eq!(
        published["observation"]["members"][0]["result"]["pluginResult"]["conclusion"],
        "success"
    );
    // Another granted instance cannot stand in for the producer of these bytes.
    github::instance(&f.s, "Backup", "fixture-backup-token", &[MAIN_AGENT_ID]).await;
    connections::set_enabled(
        &f.s,
        "github",
        &f.instance,
        &cairn_contracts::PluginEnabledInput { enabled: false },
    )
    .await
    .unwrap();
    let published = read().await;
    let result = &published["observation"]["members"][0]["result"];
    assert_eq!(result["state"], "unavailable", "{published}");
    assert!(result["pluginResult"].is_null());
    assert_eq!(
        published["observation"]["members"][1]["result"]["runId"],
        target
    );
}

#[tokio::test]
async fn history_uses_the_project_origin_observed_before_a_later_run_snapshot() {
    let f = Fixture::new().await;
    f.github_state("completed", Some("success"), 0);
    assert_eq!(f.schedule(f.github_condition()).await["deferred"], false);
    let read = async || {
        let run = f.run.clone();
        f.s.store
            .read(move |db| {
                let event = db
                    .event_page(&run, 0, 100)?
                    .into_iter()
                    .find(|event| event.kind == EventKind::ChatWaitReady)
                    .unwrap();
                Ok(serde_json::from_str::<Value>(event.payload.unwrap().get())?)
            })
            .await
            .unwrap()
    };
    assert_eq!(read().await["pluginResult"]["repository"], "fixture/repo");

    let mut project = f.s.get_project(&f.project).await.unwrap();
    project.origin = "https://github.com/other/repository.git".into();
    f.s.store
        .transaction(move |db| db.save_project(&project, Some(&project.revision)))
        .await
        .unwrap();
    let current = f.s.store.run(&f.run).await.unwrap();
    let refreshed =
        f.s.snapshot(current["snapshot"]["task"].clone())
            .await
            .unwrap();
    f.s.store
        .change_run(
            &f.run,
            cairn_installation::runs::RunChanges {
                snapshot: Some(serde_json::from_value(refreshed["snapshot"].clone()).unwrap()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let updated = f.s.store.run(&f.run).await.unwrap();
    let project = cairn_installation::project_workspaces::catalog(&updated)
        .into_iter()
        .find(|project| project["id"] == f.project)
        .unwrap();
    assert_eq!(project["origin"], "https://github.com/other/repository.git");
    let ready = read().await;
    assert_eq!(ready["state"], "unavailable", "{ready}");
    assert!(ready["pluginResult"].is_null());
}

#[tokio::test]
async fn resume_does_not_publish_revoked_member_results_in_the_response_or_event() {
    let f = Fixture::new().await;
    let target = f.target().await;
    let target = text(&target, "id");
    f.github_state("completed", Some("success"), 0);
    let wait = wait_for::schedule(
        &f.s,
        &f.token,
        &json!({
            "conditions": [f.github_condition(), { "type": "run_finished", "runId": target }],
            "mode": "all",
            "timeoutSeconds": 420,
            "reason": "Wait for results",
        }),
    )
    .await
    .unwrap();
    assert_eq!(
        wait["wakeup"]["members"][0]["observation"]["pluginResult"]["conclusion"],
        "success"
    );
    f.age_wait().await;
    f.s.store
        .change_run(
            target,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Succeeded),
                finished_at: Some(Some(now())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    connections::set_enabled(
        &f.s,
        "github",
        &f.instance,
        &cairn_contracts::PluginEnabledInput { enabled: false },
    )
    .await
    .unwrap();

    let wakeup = f.tick().await["wakeup"]["id"].clone();
    let token = common::relay_fixture::grant(&f.s, &["run"]).await;
    let app = common::relay_fixture::router(f.s.clone()).await.unwrap();
    let request = common::request("POST", "/mcp")
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json")
        .body(Body::from(json!({
            "jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": common::mcp_arguments("resume_chat_wait", &json!({ "chatId": f.chat, "wakeupId": wakeup })),
        }).to_string()))
        .unwrap();
    let response = common::send(&app, request).await;
    assert_eq!(response.status(), StatusCode::OK);
    let response = common::read_json(response).await;
    assert_ne!(response["result"]["isError"], true, "{response}");
    let accepted = &response["result"]["structuredContent"]["result"];
    assert_eq!(accepted["waitResume"]["state"], "stopping");
    assert_eq!(accepted["wakeup"]["id"], wakeup);
    assert!(accepted["wakeup"]["members"].is_null());

    assert_eq!(f.tick().await["run"]["chatExecution"]["messageId"], wakeup);
    let run = f.run.clone();
    let published: Value = f.s.store.read(move |db| {
        let payload: String = db.0.query_row(
            "SELECT payload FROM events WHERE run_id=? AND type='chat.wakeup' ORDER BY id DESC LIMIT 1",
            [run],
            |row| row.get(0),
        )?;
        Ok(serde_json::from_str(&payload)?)
    }).await.unwrap();
    assert_eq!(
        published["members"][0]["observation"]["state"],
        "unavailable"
    );
    assert!(published["members"][0]["observation"]["pluginResult"].is_null());
    assert_eq!(
        published["observation"]["members"][1]["result"]["status"],
        "succeeded"
    );
}

#[tokio::test]
async fn confirmed_context_compaction_keeps_the_turn_active() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    f.progress("provider", false).await;
    let compaction = |status| json!({ "item": { "id": "compaction", "type": "context_compaction", "status": status } });
    f.s.store
        .update_run_boundary(&f.run, json!({ "sideQuestionsCompacting": true }))
        .await
        .unwrap();
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");

    f.record(EventKind::ItemStarted, compaction("in_progress"))
        .await;
    f.age_events().await;
    f.s.store
        .update_run_boundary(&f.run, json!({ "sideQuestionsCompacting": false }))
        .await
        .unwrap();
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");

    f.record(EventKind::ItemCompleted, compaction("completed"))
        .await;
    f.age_events().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
}

#[tokio::test]
async fn recorded_items_show_an_open_tool_without_complete_coverage() {
    // Without complete coverage, the recorded items still show the open tool.
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    f.progress("provider", false).await;
    let tool = |status: &str| json!({ "item": { "id": "build", "type": "command_execution", "status": status } });
    f.record(EventKind::ItemStarted, tool("in_progress")).await;
    f.age_events().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");
    f.record(EventKind::ItemCompleted, tool("completed")).await;
    f.age_events().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
}

#[tokio::test]
async fn announced_background_tasks_get_a_longer_bounded_delay() {
    // The engine says it waits for its own background tasks: a longer, still bounded delay.
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    f.record(
        EventKind::TurnWaiting,
        json!({ "tasks": [{ "id": "task", "description": "Test suite" }] }),
    )
    .await;
    f.age_events().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");
    f.age_wait_by(61 * 60_000).await;
    f.age_events_by(61 * 60_000).await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
    f.record(EventKind::TurnWaiting, json!({ "tasks": [] }))
        .await;
    f.age_events().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
}

#[tokio::test]
async fn repeated_background_wait_snapshots_do_not_extend_the_delay() {
    let f = Fixture::new().await;
    f.finished_job().await;
    let unchanged = json!({ "tasks": [{ "id": "build", "description": "Build" }] });
    f.record(EventKind::TurnWaiting, unchanged.clone()).await;
    f.age_wait_by(61 * 60_000).await;
    f.age_events_by(61 * 60_000).await;
    f.record(EventKind::TurnWaiting, unchanged).await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");

    f.record(
        EventKind::TurnWaiting,
        json!({ "tasks": [{ "id": "test", "description": "Tests" }] }),
    )
    .await;
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");
}

#[tokio::test]
async fn the_provider_reports_finished_background_work_even_without_an_empty_wait_frame() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait_by(2 * IDLE_MS).await;
    f.record(
        EventKind::TurnWaiting,
        json!({ "tasks": [{ "id": "test", "description": "Test suite" }] }),
    )
    .await;
    f.age_events_by(2 * IDLE_MS).await;
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");
    f.s.store
        .update_run_boundary(
            &f.run,
            json!({ "providerBackgroundTasks": { "active": false, "changedAt": now() } }),
        )
        .await
        .unwrap();
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");
    f.s.store
        .update_run_boundary(
            &f.run,
            json!({ "providerBackgroundTasks": { "active": false, "changedAt": now() - IDLE_MS } }),
        )
        .await
        .unwrap();
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
}

#[tokio::test]
async fn a_background_control_update_allows_a_second_blocked_announcement() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait_by(2 * IDLE_MS).await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
    f.tick().await;
    assert_eq!(f.blocked_announcements().await.len(), 1);

    let update = |at| json!({ "providerBackgroundTasks": { "active": false, "changedAt": at } });
    f.s.store
        .update_run_boundary(&f.run, update(now()))
        .await
        .unwrap();
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");
    f.s.store
        .update_run_boundary(&f.run, update(now() - IDLE_MS))
        .await
        .unwrap();
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
    assert_eq!(f.blocked_announcements().await.len(), 2);
}

#[tokio::test]
async fn a_background_subagent_stays_open_until_its_final_status() {
    // A background subagent's progress after the engine's announcement keeps that patience,
    // and its completion frame without a final status does not close it.
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    f.progress("provider", false).await;
    let subagent =
        |status: &str| json!({ "item": { "id": "helper", "type": "subagent", "status": status } });
    f.record(EventKind::ItemStarted, subagent("in_progress"))
        .await;
    f.record(
        EventKind::TurnWaiting,
        json!({ "tasks": [{ "id": "task", "description": "Helper" }] }),
    )
    .await;
    f.record(EventKind::ItemCompleted, subagent("in_progress"))
        .await;
    f.age_events().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");
    f.age_wait_by(61 * 60_000).await;
    f.age_events_by(61 * 60_000).await;
    f.progress_by("provider", false, 61 * 60_000).await;
    assert_eq!(
        f.tick().await["waitResume"]["state"],
        "waiting_for_turn",
        "The background subagent is still open"
    );
    f.record(EventKind::ItemCompleted, subagent("completed"))
        .await;
    f.age_events_by(61 * 60_000).await;
    f.progress_by("provider", false, 61 * 60_000).await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
}

#[tokio::test]
async fn a_resumed_subagent_stays_open_until_its_new_run_ends() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    f.progress("provider", false).await;
    let subagent = |status: &str, run: &str, resumed: bool| {
        json!({
            "item": {
                "id": "helper", "parent_id": "parent", "type": "subagent", "status": status,
                "run_id": run, "resumed": resumed, "run_started": resumed && status == "in_progress",
            },
        })
    };
    f.record(
        EventKind::ItemStarted,
        subagent("in_progress", "001", false),
    )
    .await;
    f.record(
        EventKind::ItemCompleted,
        subagent("completed", "001", false),
    )
    .await;
    let mut restarted = subagent("in_progress", "002", true);
    restarted["type"] = "item.updated".into();
    restarted["item"]["prompt"] = "child prompt".repeat(4_000).into();
    let wire = cairn_installation::run_output::event_line(&restarted);
    let transmitted: Value = serde_json::from_slice(&wire).unwrap();
    assert_eq!(transmitted["item"]["details_truncated"], true);
    assert_eq!(transmitted["item"]["run_started"], true);
    f.record(EventKind::ItemUpdated, transmitted).await;
    f.age_events().await;
    let detail = f.tick().await;
    assert_eq!(
        detail["waitResume"]["state"], "waiting_for_turn",
        "{detail}"
    );
    assert_eq!(
        f.resume_wait(&detail["wakeup"]["id"]).await.0,
        StatusCode::CONFLICT
    );

    f.record(EventKind::ItemUpdated, subagent("completed", "002", true))
        .await;
    f.age_events().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
}

#[tokio::test]
async fn codex_spawn_and_restart_frames_keep_an_active_child_open() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    f.progress("provider", false).await;
    let child = |status| json!({ "item": { "id": "child", "parent_id": "parent", "type": "subagent", "status": status } });
    // The spawn call completed while its nested child was still running.
    f.record(EventKind::ItemCompleted, child("in_progress"))
        .await;
    f.age_events().await;
    let waiting = f.tick().await;
    assert_eq!(waiting["waitResume"]["state"], "waiting_for_turn");
    assert_eq!(
        f.resume_wait(&waiting["wakeup"]["id"]).await.0,
        StatusCode::CONFLICT
    );

    f.record(EventKind::ItemUpdated, child("completed")).await;
    f.age_events().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");

    // Codex identifies the restart from the new child turn.
    let mut restarted = child("in_progress");
    restarted["item"]["run_started"] = true.into();
    f.record(EventKind::ItemUpdated, restarted).await;
    f.age_events().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");
    f.record(EventKind::ItemUpdated, child("completed")).await;
    f.age_events().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
}

#[tokio::test]
async fn a_replaced_provisional_subagent_row_is_closed() {
    // A provisional subagent row ends when the engine replaces it with the final row.
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    f.progress("provider", false).await;
    f.record(
        EventKind::ItemStarted,
        json!({ "item": { "id": "provisional", "type": "subagent", "status": "in_progress" } }),
    )
    .await;
    f.record(
        EventKind::ItemStarted,
        json!({ "item": { "id": "nested", "parent_id": "provisional", "type": "command_execution" } }),
    )
    .await;
    f.record(
        EventKind::ItemStarted,
        json!({ "item": { "id": "final", "replaces_id": "provisional", "type": "subagent", "status": "in_progress" } }),
    )
    .await;
    f.age_events().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");
    f.record(
        EventKind::ItemCompleted,
        json!({ "item": { "id": "nested", "parent_id": "final", "type": "command_execution" } }),
    )
    .await;
    f.record(
        EventKind::ItemCompleted,
        json!({ "item": { "id": "final", "type": "subagent", "status": "completed" } }),
    )
    .await;
    f.age_events().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
}

#[tokio::test]
async fn a_running_managed_job_is_never_stopped_by_a_takeover() {
    // A wait that timed out while another managed job still runs: stopping the turn would
    // stop that job too, so no takeover is offered.
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    let (run, running) = (f.run.clone(), id());
    f.s.store
        .transaction(move |db| {
            db.0.execute(
                "INSERT INTO background_jobs VALUES('other',?,'attempt',?,'fixture',NULL)",
                [run, running],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let detail = f.tick().await;
    assert_eq!(detail["waitResume"]["state"], "waiting_for_turn");
    let (status, _) = f.resume_wait(&detail["wakeup"]["id"]).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn an_unfinished_job_is_not_a_ready_wait() {
    // A job still running is not a ready wait, whatever the turn does.
    let f = Fixture::new().await;
    let (run, job) = (f.run.clone(), id());
    let running = job.clone();
    f.s.store
        .transaction(move |db| {
            db.0.execute(
                "INSERT INTO background_jobs VALUES('request',?,'attempt',?,'fixture',NULL)",
                [run, running],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let wait = f
        .schedule(json!({ "type": "job_finished", "jobId": job }))
        .await;
    f.age_wait().await;
    let detail = f.tick().await;
    assert!(detail["waitResume"].is_null(), "{detail}");
    let (status, _) = f.resume_wait(&wait["wakeup"]["id"]).await;
    assert_eq!(status, StatusCode::CONFLICT);
}

#[tokio::test]
async fn pause_stop_and_new_input_keep_their_meaning_for_a_blocked_wait() {
    // A paused conversation holds the wait; its takeover is refused until resumed.
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    f.s.chat_pause(&f.chat, true).await.unwrap();
    let paused = f.tick().await;
    assert!(paused["waitResume"].is_null());
    let (status, _) = f.resume_wait(&paused["wakeup"]["id"]).await;
    assert_eq!(status, StatusCode::CONFLICT);
    f.s.chat_pause(&f.chat, false).await.unwrap();
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");

    // Stop during a takeover still cancels the wait and pauses the conversation.
    let wakeup = f.tick().await["wakeup"]["id"].clone();
    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::OK);
    let app = cairn_installation::http::router(f.s.clone()).await.unwrap();
    let stop = common::request("POST", &format!("/api/chats/{}/stop", f.chat))
        .extension(InstallationIdentity::trusted(
            InstallationRole::Owner,
            "fixture-owner",
        ))
        .header("content-type", "application/json")
        .body(Body::from("{}"))
        .unwrap();
    assert_eq!(common::send(&app, stop).await.status(), StatusCode::OK);
    let stopped = f.tick().await;
    assert!(stopped["wakeup"].is_null());
    assert_eq!(stopped["paused"], true);
    assert_ne!(stopped["run"]["status"], "queued");

    // A new message replaces the wait, as before: the takeover cannot revive it.
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    let wakeup = f.tick().await["wakeup"]["id"].clone();
    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::OK);
    let message = id();
    f.s.chat_send(
        &f.chat,
        json!({ "id": message, "text": "Here is the receipt" }),
    )
    .await
    .unwrap();
    f.tick().await;
    let next = f.tick().await;
    assert!(next["wakeup"].is_null());
    assert_eq!(next["run"]["chatExecution"]["messageId"], message, "{next}");
}

#[tokio::test]
async fn an_executing_turn_is_stopped_through_its_worker_before_the_wait_resumes() {
    let f = Fixture::new().await;
    let job = f.finished_job().await;
    f.age_wait().await;
    let wakeup = f.tick().await["wakeup"]["id"].clone();
    let token = tokio_util::sync::CancellationToken::new();
    f.s.worker
        .active
        .lock()
        .await
        .insert(f.run.clone(), token.clone());
    let executing = HashSet::from([f.run.clone()]);

    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::OK);
    assert!(
        token.is_cancelled(),
        "The worker's cancellation is the Stop fencing"
    );
    let stopping = f.s.store.run(&f.run).await.unwrap();
    assert_eq!(stopping["status"], "running");
    assert!(stopping["cancelRequestedAt"].is_number());
    let retry_token = tokio_util::sync::CancellationToken::new();
    f.s.worker
        .active
        .lock()
        .await
        .insert(f.run.clone(), retry_token.clone());
    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::OK);
    assert!(
        retry_token.is_cancelled(),
        "A retry re-signals the same fenced turn"
    );
    let retried = f.s.store.run(&f.run).await.unwrap();
    assert_eq!(retried["cancelRequestedAt"], stopping["cancelRequestedAt"]);
    // While the worker still owns the run, nothing starts beside it.
    f.s.chat_tick(&executing).await.unwrap();
    let held = f.s.chat_detail(&f.chat).await.unwrap();
    assert_eq!(held["run"]["status"], "running");
    assert_eq!(held["waitResume"]["state"], "stopping");
    assert_eq!(held["wakeup"]["id"], wakeup);
    assert_eq!(held["paused"], false);

    // The worker settles the stop and releases the run.
    f.s.worker.active.lock().await.remove(&f.run);
    f.s.store
        .change_run(
            &f.run,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Cancelled),
                finished_at: Some(Some(now())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let resumed = f.tick().await;
    assert_eq!(resumed["run"]["status"], "queued", "{resumed}");
    assert_eq!(resumed["run"]["chatExecution"]["messageId"], wakeup);
    assert!(f.resumed_observation().await.contains(&job));
    assert_eq!(resumed["paused"], false);
}

#[tokio::test]
async fn input_the_stopped_turn_claimed_keeps_an_ordinary_stop() {
    let f = Fixture::new().await;
    let follow_up = id();
    f.s.chat_send(
        &f.chat,
        json!({ "id": follow_up, "text": "Afterwards, tidy up", "mode": "queue" }),
    )
    .await
    .unwrap();
    f.finished_job().await;
    f.age_wait().await;
    let wakeup = f.tick().await["wakeup"]["id"].clone();
    let claim = |status: &'static str| {
        let (chat, message) = (f.chat.clone(), follow_up.clone());
        let store = f.s.store.clone();
        async move {
            store
                .transaction(move |db| {
                    db.0.execute(
                        "UPDATE chat_messages SET status=? WHERE chat_id=? AND id=?",
                        [status, &chat, &message],
                    )?;
                    Ok(())
                })
                .await
                .unwrap();
        }
    };
    // While the turn holds claimed input, a resume would only be an ordinary Stop: not offered.
    claim("sending").await;
    let holding = f.tick().await;
    assert_eq!(
        holding["waitResume"]["state"], "waiting_for_turn",
        "{holding}"
    );
    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::CONFLICT);
    claim("queued").await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::OK);
    // Input claimed while the turn stops is never replayed implicitly either: the wait
    // gives way to the ordinary Stop handling, which holds it behind a pause.
    claim("sending").await;
    f.tick().await;
    let stopped = f.tick().await;
    assert!(stopped["wakeup"].is_null(), "{stopped}");
    assert_eq!(stopped["paused"], true);
    assert_ne!(stopped["run"]["status"], "queued");
}

#[tokio::test]
async fn a_new_silence_after_progress_is_announced_again() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    f.tick().await;
    assert_eq!(f.blocked_announcements().await.len(), 1);
    f.record(
        EventKind::ItemCompleted,
        json!({ "item": { "id": "late", "type": "agent_message", "text": "Still here" } }),
    )
    .await;
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");
    // The tick trusts that evaluation until the run records something or time passes;
    // here the silence is simulated by aging the records, so a fresh service looks again.
    f.age_events().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
    assert_eq!(f.blocked_announcements().await.len(), 1);
    let restarted = f.restart().await;
    restarted.chat_tick(&HashSet::new()).await.unwrap();
    restarted.chat_tick(&HashSet::new()).await.unwrap();
    assert_eq!(f.blocked_announcements().await.len(), 2);
}

#[tokio::test]
async fn steering_a_queued_follow_up_replaces_the_wait_like_a_new_message() {
    let f = Fixture::new().await;
    let follow_up = id();
    f.s.chat_send(
        &f.chat,
        json!({ "id": follow_up, "text": "Afterwards, tidy up", "mode": "queue" }),
    )
    .await
    .unwrap();
    f.finished_job().await;
    f.age_wait().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
    // "Now" on the queued follow-up: new input to the running turn, which replaces the wait
    // instead of leaving it held by input the silent turn may never acknowledge.
    f.s.chat_edit(
        &f.chat,
        &follow_up,
        Some(json!({ "text": "Afterwards, tidy up", "mode": "steer" })),
    )
    .await
    .unwrap();
    let steered = f.tick().await;
    assert!(steered["wakeup"].is_null(), "{steered}");
    assert!(steered["waitResume"].is_null());
}

#[tokio::test]
async fn steering_an_edit_during_the_stop_keeps_the_unclaimed_queue() {
    let f = Fixture::new().await;
    let follow_up = id();
    f.s.chat_send(
        &f.chat,
        json!({ "id": follow_up, "text": "Also check the logs", "mode": "queue" }),
    )
    .await
    .unwrap();
    f.finished_job().await;
    f.age_wait().await;
    let wakeup = f.tick().await["wakeup"]["id"].clone();
    f.s.worker
        .active
        .lock()
        .await
        .insert(f.run.clone(), tokio_util::sync::CancellationToken::new());
    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::OK);

    f.s.chat_edit(
        &f.chat,
        &follow_up,
        Some(json!({ "text": "Check the edited logs", "mode": "steer" })),
    )
    .await
    .unwrap();
    let held = f.s.chat_detail(&f.chat).await.unwrap();
    assert!(held["wakeup"].is_null());

    f.s.worker.active.lock().await.remove(&f.run);
    f.s.store
        .change_run(
            &f.run,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Cancelled),
                finished_at: Some(Some(now())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    f.tick().await;
    let next = f.tick().await;
    assert_eq!(next["paused"], false, "{next}");
    assert_eq!(
        next["run"]["chatExecution"]["messageId"], follow_up,
        "{next}"
    );
    assert_eq!(
        next["run"]["chatExecution"]["text"],
        "Check the edited logs"
    );
    assert_eq!(next["run"]["chatExecution"]["recovery"], false);
}

#[tokio::test]
async fn an_accepted_resume_survives_a_long_pause() {
    let f = Fixture::new().await;
    let question = "a".repeat(64);
    f.s.question_receive(
        &f.run,
        json!({
            "id": question,
            "blocking": false,
            "fields": [{
                "id": "scope", "title": "Plan scope?", "secret": false,
                "options": [
                    { "id": "web", "label": "Web", "description": "" },
                    { "id": "both", "label": "Both", "description": "" },
                ],
            }],
        }),
    )
    .await
    .unwrap();
    let (chat, plan_question) = (f.chat.clone(), question.clone());
    f.s.store
        .transaction(move |db| {
            // The outstanding question belongs to an earlier plan turn.
            db.0.execute(
                "UPDATE chat_questions SET plan=1 WHERE chat_id=? AND id=?",
                [chat, plan_question],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let answer = id();
    f.s.question_answer(
        &f.chat,
        &question,
        json!({
            "id": answer, "answers": { "scope": { "selected": ["web"] } },
        }),
    )
    .await
    .unwrap();
    let job = f.finished_job().await;
    f.age_wait().await;
    let wakeup = f.tick().await["wakeup"]["id"].clone();
    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::OK);
    f.s.chat_pause(&f.chat, true).await.unwrap();
    let key = format!("wait-takeover:{}", f.chat);
    f.s.store
        .transaction(move |db| {
            let elapsed = 8 * 24 * 60 * 60_000_i64;
            db.0.execute(
                "UPDATE kv SET data=json_set(data,'$.requestedAt',?1), expires=expires-?2 WHERE key=?3",
                rusqlite::params![now() - elapsed, elapsed, key],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let paused = f.tick().await;
    assert_eq!(paused["waitResume"]["state"], "stopping");
    assert_eq!(paused["wakeup"]["id"], wakeup);
    let (status, unpaused) = f
        .post(
            &format!("/api/chats/{}/pause", f.chat),
            json!({ "paused": false }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{unpaused}");
    let resumed = f.tick().await;
    assert_eq!(resumed["run"]["chatExecution"]["messageId"], wakeup);
    assert!(f.resumed_observation().await.contains(&job));
    assert!(
        resumed["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| { message["id"] == answer && message["status"] == "queued" })
    );
}

#[tokio::test]
async fn a_run_stopped_to_resume_its_wait_is_not_finished_for_its_observers() {
    let f = Fixture::new().await;
    // Another conversation's silent turn: its wait was due long ago.
    let target = f.target().await;
    let (target_run, target_chat) = (
        text(&target, "id").to_owned(),
        text(&target, "taskId").to_owned(),
    );
    f.s.store
        .change_run(
            &target_run,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Running),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let wakeup = id();
    let mut chat = f.s.conversation_boundary(&target_chat).await.unwrap();
    chat["wakeup"] = json!(crate::common::run_fixture::complete_wakeup_fixture(
        &json!({
            "id": wakeup, "messageId": target["chatExecution"]["messageId"],
            "createdAt": now() - IDLE_MS, "wakeAt": now() - IDLE_MS + 60_000,
        })
    ));
    f.s.store.save_conversation_boundary(chat).await.unwrap();
    // This conversation waits for that run to finish.
    f.schedule(json!({ "type": "run_finished", "runId": target_run }))
        .await;
    f.finish().await;
    assert_eq!(
        f.s.chat_detail(&target_chat).await.unwrap()["waitResume"]["state"],
        "blocked"
    );

    let (status, stopping) = f
        .post(
            &format!("/api/chats/{target_chat}/wait/resume"),
            json!({ "wakeupId": wakeup }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{stopping}");
    // A pause holds the stopped run before its continuation: it is still not finished.
    f.s.chat_pause(&target_chat, true).await.unwrap();
    let observer = f.tick().await;
    assert_eq!(
        f.s.store.run(&target_run).await.unwrap()["status"],
        "cancelled"
    );
    assert_eq!(observer["run"]["status"], "succeeded", "{observer}");
    assert!(observer["wakeup"].is_object(), "The observer keeps waiting");

    // Resuming the queue through the apps' route continues the wait, never the stopped turn.
    let (status, resumed) = f
        .post(
            &format!("/api/chats/{target_chat}/pause"),
            json!({ "paused": false }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    f.tick().await;
    let continued = f.s.chat_detail(&target_chat).await.unwrap();
    assert_eq!(continued["run"]["status"], "queued", "{continued}");
    assert_eq!(continued["run"]["chatExecution"]["messageId"], wakeup);
    assert!(
        f.tick().await["wakeup"].is_object(),
        "The observer still waits"
    );
}

#[tokio::test]
async fn resuming_before_worker_restoration_keeps_the_old_attempt_pending() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    f.s.store
        .save_checkpoint_boundary(
            &f.run,
            json!({
                "runnerId": "surviving-attempt",
                "launched": true,
                "prepared": { "backend": "firecracker", "isolated": true },
            }),
        )
        .await
        .unwrap();
    assert!(!f.s.worker.active.lock().await.contains_key(&f.run));
    let wakeup = f.tick().await["wakeup"]["id"].clone();
    let (status, stopping) = f.resume_wait(&wakeup).await;
    assert_eq!(status, StatusCode::OK, "{stopping}");
    assert_eq!(stopping["waitResume"]["state"], "stopping");
    let run = f.s.store.run(&f.run).await.unwrap();
    assert_eq!(run["status"], "queued");
    assert_eq!(run["recoveryPending"], true);
    assert!(run["cancelRequestedAt"].is_number());

    // Pausing the conversation does not remove the worker's stop obligation.
    f.s.chat_pause(&f.chat, true).await.unwrap();
    let held = f.tick().await;
    assert_eq!(held["wakeup"]["id"], wakeup);
    assert_eq!(held["run"]["recoveryPending"], true);
    let run = f.run.clone();
    let premature_terminal_event = f.s.store.read(move |db| {
        Ok(db.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM events WHERE run_id=? AND type='status' AND text='cancelled')",
            [run],
            |row| row.get::<_, bool>(0),
        )?)
    }).await.unwrap();
    assert!(!premature_terminal_event);
}

#[tokio::test]
async fn a_restart_while_the_turn_stops_still_resumes_the_wait() {
    let f = Fixture::new().await;
    let job = f.finished_job().await;
    f.age_wait().await;
    let wakeup = f.tick().await["wakeup"]["id"].clone();
    // The worker owns the turn when the takeover is requested, then the installation restarts.
    f.s.worker
        .active
        .lock()
        .await
        .insert(f.run.clone(), tokio_util::sync::CancellationToken::new());
    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::OK);
    let restarted = f.restart().await;
    restarted.worker.tick(&restarted).await.unwrap();
    let run = f.run.clone();
    common::eventually(
        Duration::from_secs(10),
        Duration::from_millis(20),
        async || {
            let state = restarted.store.run(&run).await.unwrap();
            (state["status"] == "cancelled" && state["recoveryPending"] != true).then_some(())
        },
    )
    .await;
    restarted.chat_tick(&HashSet::new()).await.unwrap();
    let resumed = restarted.chat_detail(&f.chat).await.unwrap();
    assert_eq!(resumed["run"]["status"], "queued", "{resumed}");
    assert_eq!(resumed["run"]["chatExecution"]["messageId"], wakeup);
    assert!(f.resumed_observation().await.contains(&job));
    assert_eq!(resumed["paused"], false);
    // Observers which poll only after the continuation still see the stop boundary.
    let run = f.run.clone();
    let stopped_before_resume = restarted.store.read(move |db| {
        Ok(db.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM events stop JOIN events wake ON wake.run_id=stop.run_id
             WHERE stop.run_id=? AND stop.type='status' AND stop.text='cancelled'
             AND wake.type='chat.wakeup' AND stop.id<wake.id
             AND json_extract(stop.payload,'$.waitTakeoverWakeupId')=json_extract(wake.payload,'$.id'))",
            [run],
            |row| row.get::<_, bool>(0),
        )?)
    }).await.unwrap();
    assert!(stopped_before_resume);
}

#[tokio::test]
async fn restart_after_a_wait_dispatch_preserves_the_receipt_without_resubmitting() {
    let f = Fixture::new().await;
    let followup = id();
    f.s.chat_send(
        &f.chat,
        json!({ "id": followup, "text": "Next requested turn", "mode": "queue" }),
    )
    .await
    .unwrap();
    let job = f.finished_job().await;
    f.age_wait().await;
    let wakeup = f.tick().await["wakeup"]["id"].clone();
    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::OK);
    let queued = f.tick().await;
    assert_eq!(queued["run"]["chatExecution"]["messageId"], wakeup);
    f.s.store
        .save_checkpoint_boundary(
            &f.run,
            json!({ "launched": true, "launchedTurn": wakeup, "completed": false }),
        )
        .await
        .unwrap();
    f.s.store
        .change_run(
            &f.run,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Running),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let restarted = f.restart().await;
    restarted.worker.tick(&restarted).await.unwrap();
    common::eventually(
        Duration::from_secs(10),
        Duration::from_millis(20),
        async || {
            let run = restarted.store.run(&f.run).await.unwrap();
            (run["status"] == "interrupted" && run["recoveryPending"] == false).then_some(())
        },
    )
    .await;
    let detail = restarted.chat_detail(&f.chat).await.unwrap();
    assert_eq!(detail["run"]["status"], "interrupted");
    assert_eq!(detail["run"]["sessionId"], "saved-session");
    assert_eq!(detail["run"]["workspace"], "/saved/workspace");
    assert_eq!(detail["run"]["resumeAvailable"], false);
    assert_eq!(
        detail["run"]["error"],
        "The wait continuation was interrupted before completion was confirmed. Check its effects before repeating any work."
    );
    assert!(f.resumed_observation().await.contains(&job));
    assert!(
        detail["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| { message["id"] == followup && message["status"] == "queued" })
    );

    restarted.chat_tick(&HashSet::new()).await.unwrap();
    let next = restarted.chat_detail(&f.chat).await.unwrap();
    assert_eq!(next["run"]["chatExecution"]["messageId"], followup);
}

#[tokio::test]
async fn ordinary_resume_cannot_resubmit_a_stopped_wait_continuation() {
    let f = Fixture::new().await;
    let followup = id();
    f.s.chat_send(
        &f.chat,
        json!({ "id": followup, "text": "Next requested turn", "mode": "queue" }),
    )
    .await
    .unwrap();
    let job = f.finished_job().await;
    f.age_wait().await;
    let wakeup = f.tick().await["wakeup"]["id"].clone();
    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::OK);
    assert_eq!(f.tick().await["run"]["chatExecution"]["messageId"], wakeup);

    f.s.store
        .save_checkpoint_boundary(
            &f.run,
            json!({
                "launched": true, "launchedTurn": wakeup, "completed": false,
                "prepared": { "cwd": "/saved/workspace" },
            }),
        )
        .await
        .unwrap();
    f.s.store
        .change_run(
            &f.run,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Running),
                resume_available: Some(true),
                recovery_pending: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        f.post(&format!("/api/chats/{}/stop", f.chat), json!({}))
            .await
            .0,
        StatusCode::OK
    );
    let (status, error) = f
        .post(&format!("/api/runs/{}/resume", f.run), json!({}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    let stopped = f.tick().await;
    assert_eq!(stopped["run"]["status"], "cancelled");
    assert_eq!(stopped["run"]["resumeAvailable"], false);
    assert_eq!(stopped["run"]["sessionId"], "saved-session");
    assert!(f.resumed_observation().await.contains(&job));
    assert!(
        stopped["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|message| { message["id"] == followup && message["status"] == "queued" })
    );

    let (status, resumed) = f
        .post(
            &format!("/api/chats/{}/pause", f.chat),
            json!({ "paused": false }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{resumed}");
    assert_eq!(
        f.tick().await["run"]["chatExecution"]["messageId"],
        followup
    );
}

#[tokio::test]
async fn reduced_workspace_access_prevents_stopping_the_waits_turn() {
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    let blocked = f.tick().await;
    assert_eq!(blocked["waitResume"]["state"], "blocked");
    let wakeup = blocked["wakeup"]["id"].clone();

    f.s.agent_fixture(
        json!({ "access": { "sandbox": "read-only" } }),
        Some(MAIN_AGENT_ID),
    )
    .await
    .unwrap();
    let (status, error) = f.resume_wait(&wakeup).await;
    assert_eq!(status, StatusCode::CONFLICT, "{error}");
    assert!(
        error.to_string().contains("Agent access was reduced"),
        "{error}"
    );

    let detail = f.tick().await;
    assert_eq!(detail["wakeup"]["id"], wakeup);
    assert_eq!(detail["run"]["status"], "running");
    assert!(detail["run"]["cancelRequestedAt"].is_null());
    assert_eq!(detail["paused"], false);
}

#[tokio::test]
async fn a_turn_cairn_suspended_never_blocks_its_wait() {
    use cairn_installation::nodes::run_placement::PlacementChanges;
    let f = Fixture::new().await;
    f.finished_job().await;
    f.age_wait().await;
    assert_eq!(f.tick().await["waitResume"]["state"], "blocked");
    let wakeup = f.tick().await["wakeup"]["id"].clone();
    let place = async |changes| {
        f.s.store
            .update_run_placement(&f.run, changes)
            .await
            .unwrap()
    };
    // Another conversation's exclusive reservation paused this turn's environment.
    let reservation = json!({
        "id": id(), "nodeId": "node", "ownerRunId": id(), "reason": "Benchmark",
        "state": "acquired", "expiresAt": null, "error": null,
    });
    place(PlacementChanges {
        suspended_by_exclusive: Some(Some(serde_json::from_value(reservation).unwrap())),
        ..Default::default()
    })
    .await;
    let suspended = f.s.chat_detail(&f.chat).await.unwrap();
    assert!(suspended["waitResume"].is_null(), "{suspended}");
    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::CONFLICT);
    place(PlacementChanges {
        suspended_by_exclusive: Some(None),
        ..Default::default()
    })
    .await;
    // The scheduler did not tick during the reservation.
    let released = f.s.chat_detail(&f.chat).await.unwrap();
    assert_eq!(released["waitResume"]["state"], "waiting_for_turn");
    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::CONFLICT);
    // The node running it is being updated.
    place(PlacementChanges {
        node_state: Some(Some("updating".into())),
        ..Default::default()
    })
    .await;
    assert!(f.tick().await["waitResume"].is_null());
    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::CONFLICT);
    place(PlacementChanges {
        node_state: Some(None),
        ..Default::default()
    })
    .await;
    // The suspension was not the turn's silence: its delay starts again from there.
    assert_eq!(f.tick().await["waitResume"]["state"], "waiting_for_turn");
}

#[tokio::test]
async fn a_message_sent_while_the_turn_stops_starts_the_next_turn_without_replay() {
    let f = Fixture::new().await;
    let follow_up = id();
    f.s.chat_send(
        &f.chat,
        json!({ "id": follow_up, "text": "Also check the logs", "mode": "queue" }),
    )
    .await
    .unwrap();
    f.finished_job().await;
    f.age_wait().await;
    let wakeup = f.tick().await["wakeup"]["id"].clone();
    f.s.worker
        .active
        .lock()
        .await
        .insert(f.run.clone(), tokio_util::sync::CancellationToken::new());
    let executing = HashSet::from([f.run.clone()]);
    assert_eq!(f.resume_wait(&wakeup).await.0, StatusCode::OK);
    // A person writes while the worker still stops the turn: the message replaces the wait,
    // and the dying turn never receives it.
    let message = id();
    f.s.chat_send(
        &f.chat,
        json!({ "id": message, "text": "Here is the receipt", "mode": "steer" }),
    )
    .await
    .unwrap();
    f.s.chat_tick(&executing).await.unwrap();
    let held = f.s.chat_detail(&f.chat).await.unwrap();
    let sent = held["messages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == message)
        .unwrap()
        .clone();
    assert_eq!(sent["status"], "queued", "{held}");
    assert!(held["wakeup"].is_null());

    f.s.worker.active.lock().await.remove(&f.run);
    f.s.store
        .change_run(
            &f.run,
            cairn_installation::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Cancelled),
                finished_at: Some(Some(now())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    f.tick().await;
    let next = f.tick().await;
    assert_eq!(next["paused"], false, "{next}");
    assert_eq!(next["run"]["status"], "queued");
    assert_eq!(next["run"]["chatExecution"]["messageId"], follow_up);
    assert_eq!(next["run"]["chatExecution"]["recovery"], false);
    assert!(
        next["messages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|entry| { entry["id"] == message && entry["status"] == "queued" })
    );
}
