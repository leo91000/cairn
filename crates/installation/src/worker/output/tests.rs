use super::*;
use crate::run_fixture::DbRunFixture;
use crate::{
    config::{Config, MAIN_AGENT_ID},
    performance::Activity,
    provider::Provider,
    worker::checkpoint::RunCheckpoint,
};
use serde_json::json;
use std::sync::Arc;
use tempfile::TempDir;
use tokio::io::AsyncWriteExt;

#[tokio::test]
async fn background_work_is_observed_before_the_adapter_reports_a_turn_result() {
    let mut f = Fixture::new().await;
    f.bind_progress().await;
    f.service
        .store
        .change_run(
            &f.id,
            crate::runs::RunChanges::status(cairn_contracts::RunStatus::Running),
        )
        .await
        .unwrap();
    let mut chat = f.service.conversation_boundary(&f.id).await.unwrap();
    let time = crate::config::now();
    chat["wakeup"] = json!({
        "id": "wait", "messageId": "progress-turn", "reason": "Wait", "seconds": 1,
        "createdAt": time - 2_000, "wakeAt": time - 1_000,
    });
    f.service
        .store
        .save_conversation_boundary(chat)
        .await
        .unwrap();

    f.event(json!({ "type": "chat.background_tasks", "active": true }))
        .await;
    let id = f.id.clone();
    f.service
        .store
        .read(move |db| {
            let run = db.run(&id)?.unwrap();
            let chat = db.conversation(&id)?.unwrap();
            let state = |age| -> Result<_> {
                Ok(
                    crate::chats::continuation::resume_state(db, &chat, Some(&run), time + age)?
                        .unwrap()
                        .state,
                )
            };
            assert_eq!(
                state(11 * 60_000)?,
                cairn_contracts::ChatWaitResumeState::WaitingForTurn
            );
            assert_eq!(
                state(61 * 60_000)?,
                cairn_contracts::ChatWaitResumeState::Blocked
            );
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn masked_terminal_frames_keep_a_local_turn_finalizing_after_its_process_exits() {
    for kind in ["turn.completed", "turn.failed", "runner.failed"] {
        let mut f = Fixture::new().await;
        f.bind_progress().await;
        f.checkpoint
            .update(|saved| {
                let process = crate::recovery::ProcessIdentity {
                    pid: 321,
                    start: "fixture-start".into(),
                    boot: "fixture-boot".into(),
                };
                saved.runner_id = Some(None);
                saved.process = Some(Some(process.clone()));
                let progress = saved.progress.as_mut().unwrap();
                progress.runner_id = None;
                progress.process = Some(process);
            })
            .await
            .unwrap();
        f.service
            .store
            .change_run(
                &f.id,
                crate::runs::RunChanges::status(cairn_contracts::RunStatus::Running),
            )
            .await
            .unwrap();
        let time = crate::config::now();
        let mut chat = f.service.conversation_boundary(&f.id).await.unwrap();
        chat["wakeup"] = json!({
            "id": "wait", "messageId": "progress-turn", "reason": "Wait", "seconds": 1,
            "createdAt": time - 11 * 60_000, "wakeAt": time - 10 * 60_000,
        });
        f.service
            .store
            .save_conversation_boundary(chat)
            .await
            .unwrap();
        f.record_event(
            json!({
                "type": kind,
                "error": { "message": "Fixture terminal frame" },
            }),
            Attempt::default(),
            &[kind.into()],
        )
        .await;
        let progress = f.checkpoint.snapshot().await.progress.unwrap();
        assert_eq!(
            progress.phase,
            crate::worker::progress::Phase::Finalizing,
            "{kind}"
        );
        let events = f.raw_events(1000).await;
        let terminal = events
            .iter()
            .find(|event| event["payload"]["error"]["message"] == "Fixture terminal frame")
            .expect("the terminal frame must be stored");
        assert_eq!(terminal["payload"]["type"], "[redacted]", "{kind}");
        assert!(!events.iter().any(|event| event.to_string().contains(kind)));
        f.checkpoint
            .update(|saved| saved.process = Some(None))
            .await
            .unwrap();
        let run_id = f.id.clone();
        f.service
            .store
            .transaction(move |db| {
                assert!(!progress.bound_in(db, &run_id)?);
                let run = db.run(&run_id)?.unwrap();
                let chat = db.conversation(&run_id)?.unwrap();
                let state = crate::chats::continuation::resume_state(db, &chat, Some(&run), time)?
                    .unwrap()
                    .state;
                assert_eq!(
                    state,
                    cairn_contracts::ChatWaitResumeState::WaitingForTurn,
                    "{kind}"
                );
                let error = super::super::control::resume_chat_wait_in(
                    db,
                    &run_id,
                    "wait",
                    &std::collections::HashSet::from([run_id.clone()]),
                )
                .unwrap_err();
                assert_eq!(error.status, 409);
                Ok(())
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn redacting_a_tool_type_does_not_make_its_turn_safe_to_stop() {
    let mut f = Fixture::new().await;
    f.bind_progress().await;
    f.service
        .store
        .change_run(
            &f.id,
            crate::runs::RunChanges::status(cairn_contracts::RunStatus::Running),
        )
        .await
        .unwrap();

    f.record_event(
        json!({
            "type": "item.started",
            "item": { "id": "tool", "type": "mcp_tool_call", "status": "in_progress" },
        }),
        Attempt::default(),
        &["mcp_tool_call".into()],
    )
    .await;
    let events = f.events().await;
    assert!(
        events
            .iter()
            .any(|event| event["payload"]["waitToolStructureLost"] == true)
    );
    assert!(
        !events
            .iter()
            .any(|event| event.to_string().contains("mcp_tool_call"))
    );

    // The redacted tool was already open when the turn scheduled its wait.
    // Its structural uncertainty survives seeding from the journal.
    let mut chat = f.service.conversation_boundary(&f.id).await.unwrap();
    let time = crate::config::now();
    chat["wakeup"] = json!({
        "id": "wait", "messageId": "progress-turn", "reason": "Wait", "seconds": 1,
        "createdAt": time - 2_000, "wakeAt": time - 1_000,
    });
    f.service
        .store
        .save_conversation_boundary(chat)
        .await
        .unwrap();
    let id = f.id.clone();
    let state =
        f.service
            .store
            .read(move |db| {
                let run = db.run(&id)?.unwrap();
                let chat = db.conversation(&id)?.unwrap();
                Ok(crate::chats::continuation::resume_state(
                    db,
                    &chat,
                    Some(&run),
                    time + 11 * 60_000,
                )?
                .unwrap()
                .state)
            })
            .await
            .unwrap();
    assert_eq!(state, cairn_contracts::ChatWaitResumeState::WaitingForTurn);
}

#[tokio::test]
async fn antigravity_probe_retry_only_survives_a_proven_capacity_rejection() {
    for capacity_rejection in [false, true] {
        check_antigravity_probe_rejection(capacity_rejection, false).await;
    }
    check_antigravity_probe_rejection(true, true).await;
}

#[tokio::test]
async fn an_unconfirmed_antigravity_stop_disables_resume_for_the_current_attempt() {
    let mut f = Fixture::new().await;
    f.bind_progress().await;
    f.checkpoint
        .update(|saved| saved.record_launch(Some("progress-turn".into())))
        .await
        .unwrap();
    f.service
        .store
        .change_run(
            &f.id,
            crate::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Running),
                session_id: Some(Some("saved-session".into())),
                resume_available: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    for (provider, execution, message, blocked) in [
        (false, "progress-execution", "progress-turn", false),
        (true, "old-execution", "progress-turn", false),
        (true, "progress-execution", "old-input", false),
        (true, "progress-execution", "progress-turn", true),
    ] {
        f.record_event(
            json!({
                "type": "antigravity.stop_disposition",
                "attemptId": execution,
                "messageId": message,
                "requiresFreshInput": true,
            }),
            Attempt {
                antigravity_adapter: provider,
                ..Attempt::default()
            },
            &[],
        )
        .await;
        let saved = f.checkpoint.snapshot().await;
        assert_eq!(
            saved.antigravity_replay_refused(Some("progress-turn")),
            blocked
        );
        assert!(!saved.provider_failed());
    }

    let cancel = tokio_util::sync::CancellationToken::new();
    cancel.cancel();
    crate::worker::execution::record_failure_fixture(
        &f.service,
        &f.checkpoint,
        &cancel,
        &crate::error::Error::unavailable("Execution stopped."),
        &[],
    )
    .await
    .unwrap();
    let run = f.service.store.run(&f.id).await.unwrap();
    assert_eq!(run["status"], "cancelled");
    assert_eq!(run["resumeAvailable"], false);
    let error = f
        .service
        .worker
        .resume(&f.service, &f.id)
        .await
        .unwrap_err();
    assert_eq!(error.message, crate::antigravity::FRESH_INPUT_MESSAGE);
}

#[tokio::test]
async fn controller_unstarted_proof_only_restores_the_matching_turn() {
    let mut f = Fixture::new().await;
    f.bind_progress().await;
    f.service
        .store
        .change_run(
            &f.id,
            crate::runs::RunChanges {
                session_id: Some(Some("saved-session".into())),
                resume_available: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    f.checkpoint
        .update(|saved| {
            saved.record_launch(Some("previous-turn".into()));
            saved.record_launch(Some("progress-turn".into()));
            saved.antigravity_controller_turn = Some("controller-turn".into());
            saved.antigravity_paid_turn = Some("progress-turn".into());
            saved.native_resume = Some(crate::worker::checkpoint::NativeResume::Dispatched {
                deadline: Some(now() + 30_000),
            });
        })
        .await
        .unwrap();

    for (runner, turn, restored) in [
        ("previous-attempt", "controller-turn", false),
        ("progress-attempt", "old-controller-turn", false),
        ("progress-attempt", "controller-turn", true),
    ] {
        f.record_event(
            json!({
                "type": "antigravity.controller_unstarted",
                "runnerId": runner,
                "turnId": turn,
            }),
            Attempt {
                antigravity_adapter: true,
                previously_launched: true,
            },
            &[],
        )
        .await;

        let saved = f.checkpoint.snapshot().await;
        assert_eq!(saved.start_rejected == Some(true), restored);
        assert_eq!(saved.antigravity_paid_turn.is_none(), restored);
        assert_eq!(saved.native_resume_uncertain(), !restored);
        let run = f.service.store.run_state(&f.id).await.unwrap();
        assert_eq!(run.resume_available, restored);
        assert!(run.retry.is_none());
        assert_eq!(
            saved.launched_turn.as_deref(),
            Some(if restored {
                "previous-turn"
            } else {
                "progress-turn"
            })
        );
    }
}

#[tokio::test]
async fn antigravity_stop_before_dispatch_restores_the_prior_launch_state() {
    for previous in [None, Some("previous-turn"), Some("progress-turn")] {
        let mut f = Fixture::new().await;
        f.bind_progress().await;
        f.checkpoint
            .update(|saved| {
                if let Some(previous) = previous {
                    saved.record_launch(Some(previous.into()));
                }
                saved.record_launch(Some("progress-turn".into()));
            })
            .await
            .unwrap();

        for execution in ["stale-execution", "progress-execution"] {
            f.record_event(
                json!({
                    "type": "antigravity.stop_disposition",
                    "attemptId": execution,
                    "messageId": "progress-turn",
                    "requiresFreshInput": false,
                    "inputNeverStarted": true,
                }),
                Attempt {
                    previously_launched: previous.is_some(),
                    antigravity_adapter: true,
                },
                &[],
            )
            .await;

            let saved = f.checkpoint.snapshot().await;
            if execution == "stale-execution" {
                assert_eq!(saved.launched_turn.as_deref(), Some("progress-turn"));
                assert_ne!(saved.start_rejected, Some(true));
            } else {
                assert_eq!(saved.launched_turn.as_deref(), previous);
                assert_eq!(saved.launched(), previous.is_some());
                assert_eq!(saved.start_rejected, Some(true));
            }
        }
    }
}

#[tokio::test]
async fn managed_antigravity_stop_requires_disposition_before_resume() {
    for (observed, never_launched) in [(false, false), (true, false), (false, true)] {
        let mut f = Fixture::new().await;
        f.bind_progress().await;
        f.checkpoint
            .update(|saved| {
                saved.record_launch(Some("progress-turn".into()));
                saved.antigravity_controller_turn = Some("controller-turn".into());
                if never_launched {
                    assert!(!saved.reject_unstarted_antigravity_launch("old-execution", false));
                    assert!(saved.reject_unstarted_antigravity_launch("progress-execution", false));
                }
            })
            .await
            .unwrap();
        f.service
            .store
            .change_run(
                &f.id,
                crate::runs::RunChanges {
                    status: Some(cairn_contracts::RunStatus::Running),
                    session_id: Some(Some("saved-session".into())),
                    resume_available: Some(true),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        if observed {
            f.record_event(
                json!({
                    "type": "antigravity.stop_disposition",
                    "attemptId": "progress-execution",
                    "messageId": "progress-turn",
                    "requiresFreshInput": false,
                }),
                Attempt {
                    antigravity_adapter: true,
                    ..Attempt::default()
                },
                &[],
            )
            .await;
        }

        let cancel = tokio_util::sync::CancellationToken::new();
        cancel.cancel();
        crate::worker::execution::record_failure_fixture(
            &f.service,
            &f.checkpoint,
            &cancel,
            &crate::error::Error::unavailable("Execution stopped."),
            &[],
        )
        .await
        .unwrap();

        let run = f.service.store.run(&f.id).await.unwrap();
        assert_eq!(run["status"], "cancelled");
        let can_resume = observed || never_launched;
        assert_eq!(run["resumeAvailable"], can_resume);
        let saved = f.checkpoint.snapshot().await;
        assert_eq!(
            saved.antigravity_replay_refused(Some("progress-turn")),
            !can_resume
        );
    }
}

#[tokio::test]
async fn admission_refusal_during_retirement_releases_only_the_current_wait_launch() {
    use crate::environment_expiration::{Expiration, request_in};

    for (prior, backend, refusal) in [
        ("earlier-input", "native", "capacity"),
        ("wake", "native", "capacity"),
        ("earlier-input", "native", "lease"),
        ("wake", "native", "lease"),
        ("earlier-input", "firecracker", "capacity"),
        ("earlier-input", "firecracker", "revoked"),
        ("wake", "firecracker", "revoked"),
        ("earlier-input", "native", "revoked"),
        ("earlier-input", "native", "ambiguous"),
    ] {
        let proved_unsent = refusal != "ambiguous";
        let mut f = Fixture::new().await;
        let run_id = f.id.clone();
        f.service.store.transaction(move |db| {
            let time = crate::config::now();
            db.change_run(&run_id, crate::runs::RunChanges {
                status: Some(cairn_contracts::RunStatus::Running),
                session_id: Some(Some("saved-session".into())),
                boundary: Some(json!({
                    "chatExecution": { "messageId": "earlier-input", "text": "Finish the job" },
                })),
                ..Default::default()
            })?;
            let previous = db.run(&run_id)?.unwrap();
            let mut chat = db.conversation(&run_id)?.unwrap();
            chat.wakeup = Some(serde_json::from_value(json!({
                "id": "wake", "messageId": "earlier-input", "reason": "Wait", "seconds": 1,
                "createdAt": time - 2_000, "wakeAt": time - 1_000,
            }))?);
            chat = db.save_conversation(&chat)?;
            crate::chats::continuation::request_takeover(db, &chat, &previous, time)?;

            let mut scheduled = serde_json::to_value(chat.wakeup.take().unwrap())?;
            scheduled["observation"] = json!({ "state": "completed", "type": "time" });
            db.save_conversation(&chat)?;
            db.update_run_boundary(&run_id, &json!({
                "waitInputId": "wake", "chatExecution": { "messageId": "wake", "text": "Resume the wait" },
            }))?;
            db.event(&run_id, &cairn_contracts::EventKind::ChatWakeup, "", Some(&scheduled))?;
            Ok(())
        }).await.unwrap();
        f.checkpoint
            .update(|saved| {
                saved.runner_id = Some(Some("capacity-attempt".into()));
                saved.prepared = Some(Some(json!({ "backend": backend, "isolated": true })));
                saved.record_launch(Some(prior.into()));
                saved.record_launch(Some("wake".into()));
            })
            .await
            .unwrap();
        let run_id = f.id.clone();
        f.service
            .store
            .transaction(move |db| {
                assert!(request_in(
                    db,
                    &run_id,
                    &Expiration::new(cairn_contracts::EnvironmentExpirationCause::NodeChange),
                    true,
                )?);
                Ok(())
            })
            .await
            .unwrap();

        for _ in 0..2 {
            f.record_event(
                json!({
                    "type": "runner.start_rejected",
                    "message": match refusal {
                        "lease" => "Execution lease is missing or expired.",
                        "revoked" => "Node revoked.",
                        "ambiguous" => "Execution already stopped.",
                        _ if backend == "native" => crate::nodes::disk_capacity::NATIVE_SLOT_OCCUPIED,
                        _ => "All VM slots are occupied.",
                    },
                    "capacityRejection": refusal == "capacity",
                    "nativePreparationRefusal": refusal == "capacity" && backend == "native",
                    "inputNotDispatched": proved_unsent,
                }),
                Attempt {
                    previously_launched: true,
                    antigravity_adapter: false,
                },
                &[],
            )
            .await;
            let saved = f.checkpoint.snapshot().await;
            assert_eq!(saved.start_rejected, Some(proved_unsent));
            let expected = if proved_unsent { prior } else { "wake" };
            assert_eq!(
                saved.launched_turn.as_deref(),
                Some(expected),
                "{backend} {refusal}"
            );
        }
        if !proved_unsent {
            continue;
        }
        f.service.detach_stopped_environments().await.unwrap();
        let retired = f.service.chat_detail(&f.id).await.unwrap();
        if prior == "wake" {
            assert!(retired["wakeup"].is_null());
        } else {
            assert_eq!(retired["wakeup"]["id"], "wake");
            assert_eq!(retired["waitResume"]["state"], "environment_lost");
        }
    }
}

async fn review_project(f: &Fixture) -> Result<String> {
    let id = f.id.clone();
    f.service
        .store
        .transaction(move |db| {
            let project = db.save_project(
                &serde_json::from_value(json!({
                    "id": crate::config::id(),
                    "name": "Fixture",
                    "path": "/checkout",
                    "origin": "",
                    "createdAt": 1,
                    "revision": crate::config::id(),
                }))?,
                None,
            )?;
            db.update_run_boundary_fixture(
                &id,
                &json!({
                    "snapshot": { "availableProjects": [project] },
                    "workspaces": [{ "projectId": project.id }],
                }),
            )?;
            Ok(project.id.to_string())
        })
        .await
}

#[tokio::test]
async fn branch_discovery_only_receives_verified_final_review_frames() -> Result<()> {
    let mut f = Fixture::new().await;
    f.bind_progress().await;
    let project = review_project(&f).await?;
    let mut frame = json!({
        "@review": true,
        "status": "partial",
        "projectId": project,
        "turnId": "progress-turn",
        "capture": {
            "branchFingerprint": "c".repeat(64),
            "head": "a".repeat(40),
            "base": "b".repeat(40),
            "warnings": [],
            "files": [{
                "path": "example.txt", "kind": "modified",
                "added": 1, "removed": 0, "binary": false, "truncated": false,
                "fingerprint": "f".repeat(64), "lines": [],
            }],
        },
    });
    f.event(frame.clone()).await;
    frame["status"] = "completed".into();
    frame["turnId"] = "earlier-turn".into();
    f.event(frame.clone()).await;
    assert!(f.checkpoint.take_branches().is_empty());

    frame["turnId"] = "progress-turn".into();
    f.event(frame).await;
    let branches = f.checkpoint.take_branches();
    assert_eq!(branches.len(), 1);
    assert_eq!(branches[0].project, project);
    assert_eq!(branches[0].head, "a".repeat(40));
    assert_eq!(branches[0].fingerprint, "c".repeat(64));
    assert!(f.checkpoint.take_branches().is_empty());
    Ok(())
}

#[tokio::test]
async fn only_a_proven_unsent_attempt_can_reopen_review_capture_on_retry() -> Result<()> {
    use crate::runner::{ControllerResult, TerminalReason};

    for case in [
        "relay",
        "controller",
        "native",
        "uncertain",
        "earlier",
        "verified",
    ] {
        let mut f = Fixture::new().await;
        f.bind_progress().await;
        let project = review_project(&f).await?;
        let mut plan = json!({
            "execution": { "messageId": "progress-turn" },
            "reviewProjects": [{ "projectId": project }],
        });
        crate::review::prepare(&f.service, &f.id, &mut plan).await?;
        let key = plan["reviewProjects"][0]["baseline"]["key"].clone();
        assert!(key.is_string());
        let id = f.id.clone();
        f.checkpoint
            .decide(move |saved, db| {
                let backend = if case == "native" {
                    "native"
                } else {
                    "firecracker"
                };
                saved.prepared = Some(Some(json!({ "backend": backend, "isolated": true })));
                if case == "native" {
                    saved.record_native_dispatch(Some("progress-turn".into()), "wire".into(), None);
                } else {
                    saved.record_launch(Some("progress-turn".into()));
                }
                let claim = if case == "earlier" {
                    "earlier-execution"
                } else {
                    "progress-execution"
                };
                crate::review::claimed(db, &id, claim)
            })
            .await?;

        let digest = "a".repeat(64);
        let sample = json!({
            "@review": true,
            "status": "baseline",
            "projectId": project,
            "turnId": "progress-turn",
            "key": key,
            "digest": digest,
        });
        if case == "verified" {
            f.event(sample.clone()).await;
        }

        if matches!(case, "controller" | "native") {
            let id = f.id.clone();
            f.service
                .store
                .transaction(move |db| {
                    let mut saved = RunCheckpoint::load_in(db, &id)?.unwrap();
                    if case == "native" {
                        let refusal = crate::background_jobs::protocol::NativeRecoveryRefusal {
                            attempt_id: "progress-attempt".into(),
                            turn_id: "wire".into(),
                            message: "Node busy".into(),
                            capacity: true,
                        };
                        assert!(saved.settle_native_recovery_refusal_in(db, &id, &refusal)?);
                    } else {
                        saved.record_controller_result(
                            db,
                            &id,
                            "progress-attempt",
                            Some(ControllerResult {
                                code: crate::runner::CONTROLLER_INTERRUPTED,
                                finalization_failed: false,
                                physical_finalized: false,
                                terminal_reason: Some(TerminalReason::VmDiskRefused),
                                native_cleanup: None,
                            }),
                        )?;
                    }
                    saved.store_in(db, &id)
                })
                .await?;
        } else {
            f.event(json!({
                "type": "runner.start_rejected",
                "message": crate::runner::vm_disk_wait_error().message,
                "capacityRejection": true,
                "inputNotDispatched": case != "uncertain",
            }))
            .await;
        }

        crate::review::prepare(&f.service, &f.id, &mut plan).await?;
        let baseline = &plan["reviewProjects"][0]["baseline"];
        assert_eq!(baseline["key"], key, "{case}");
        if matches!(case, "uncertain" | "earlier") {
            assert_eq!(baseline["digest"], "", "{case}");
            continue;
        }
        if case == "verified" {
            assert_eq!(baseline["digest"], digest);
            continue;
        }
        assert!(baseline["digest"].is_null(), "{case}");

        let id = f.id.clone();
        f.service
            .store
            .transaction(move |db| crate::review::claimed(db, &id, "retry"))
            .await?;
        f.event(sample).await;
        crate::review::prepare(&f.service, &f.id, &mut plan).await?;
        assert_eq!(
            plan["reviewProjects"][0]["baseline"]["digest"], digest,
            "{case}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn workspace_refusal_restores_the_prior_launch_once() {
    use crate::{
        background_jobs::protocol::NativeRecoveryRefusal,
        runner::{ControllerResult, TerminalReason},
        worker::checkpoint::NativeResume,
    };
    let message = "current-input";
    let attempt = "workspace-replacement";
    for (prior, relay, recovered) in [
        ("earlier-input", false, false),
        ("earlier-input", true, false),
        (message, true, false),
        ("earlier-input", true, true),
        (message, true, true),
    ] {
        let mut f = Fixture::new().await;
        f.service
            .store
            .change_run(
                &f.id,
                crate::runs::RunChanges {
                    session_id: Some(Some("saved-session".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        f.service.store.update_run_boundary(&f.id, json!({
            "chatExecution": { "messageId": message, "text": "Keep this input.", "recovery": true },
        })).await.unwrap();
        let deadline = crate::config::now() + 60_000;
        f.checkpoint
            .update(|saved| {
                saved.runner_id = Some(Some(attempt.into()));
                saved.prepared = Some(Some(json!({ "backend": "native", "isolated": true })));
                saved.record_launch(Some(prior.into()));
                saved.record_launch(Some(message.into()));
                if recovered {
                    saved.antigravity_controller_turn = Some("recovered-turn".into());
                    saved.native_recovery_turn = Some("recovered-turn".into());
                    saved.native_resume = Some(NativeResume::Dispatched {
                        deadline: Some(deadline),
                    });
                }
            })
            .await
            .unwrap();
        if relay {
            f.record_event(
                json!({
                    "type": "runner.start_rejected",
                    "message": crate::worker::held::native_workspace_wait_error().message,
                    "capacityRejection": true,
                    "nativePreparationRefusal": true,
                    "nativeWorkspaceRefusal": true,
                }),
                Attempt {
                    previously_launched: true,
                    antigravity_adapter: recovered,
                },
                &[],
            )
            .await;
        }
        let id = f.id.clone();
        f.checkpoint
            .decide(move |saved, db| {
                if recovered {
                    saved.record_native_recovery_refusal(&NativeRecoveryRefusal {
                        attempt_id: attempt.into(),
                        turn_id: "recovered-turn".into(),
                        message: crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY_MESSAGE.into(),
                        capacity: true,
                    });
                }
                saved.record_controller_result(
                    db,
                    &id,
                    attempt,
                    Some(ControllerResult {
                        code: crate::runner::CONTROLLER_INTERRUPTED,
                        finalization_failed: false,
                        physical_finalized: false,
                        terminal_reason: Some(TerminalReason::NativeWorkspaceBusy),
                        native_cleanup: None,
                    }),
                )
            })
            .await
            .unwrap();
        let saved = f.checkpoint.snapshot().await;
        assert_eq!(
            saved.launched_turn.as_deref(),
            Some(prior),
            "relay={relay}, recovered={recovered}"
        );
        if recovered {
            assert_eq!(
                saved.native_resume,
                Some(NativeResume::Preparing { deadline })
            );
            assert_eq!(
                saved.antigravity_turn_never_started(message),
                prior != message
            );
        }
    }
}

#[tokio::test]
async fn only_canonical_antigravity_start_rejection_can_restore_unsent_input() {
    let message = "current-input";
    for (prior, canonical) in [
        (None, false),
        (None, true),
        (Some("earlier-input"), true),
        (Some(message), true),
    ] {
        let mut f = Fixture::new().await;
        f.service
            .store
            .change_run(
                &f.id,
                crate::runs::RunChanges {
                    status: Some(cairn_contracts::RunStatus::Running),
                    session_id: Some(prior.map(|_| "saved-session".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        f.service.store.update_run_boundary(&f.id, json!({
            "chatExecution": { "messageId": message, "text": "Keep this input.", "recovery": true },
        })).await.unwrap();
        f.checkpoint
            .update(|saved| {
                saved.runner_id = Some(Some("candidate-attempt".into()));
                saved.prepared = Some(Some(json!({ "backend": "firecracker", "isolated": true })));
                if let Some(prior) = prior {
                    saved.record_launch(Some(prior.into()));
                }
                saved.record_launch(Some(message.into()));
            })
            .await
            .unwrap();

        f.record_event(
            json!({
                "type": "runner.start_rejected",
                "message": "The controller could not return a startup response.",
                "capacityRejection": canonical,
            }),
            Attempt {
                previously_launched: prior.is_some(),
                antigravity_adapter: true,
            },
            &[],
        )
        .await;

        if canonical {
            let error = crate::error::Error::unavailable(format!(
                "{} has no capacity",
                crate::nodes::placement::NO_CAPACITY
            ));
            crate::worker::execution::record_failure_fixture(
                &f.service,
                &f.checkpoint,
                &tokio_util::sync::CancellationToken::new(),
                &error,
                &[],
            )
            .await
            .unwrap();
        }
        let durable = RunCheckpoint::load(&f.service.store, &f.id)
            .await
            .unwrap()
            .unwrap();
        let run = f.service.store.run(&f.id).await.unwrap();
        assert_eq!(durable.start_rejected, Some(canonical));
        assert_eq!(
            durable.launched_turn.as_deref(),
            if canonical { prior } else { Some(message) }
        );
        if canonical {
            assert_eq!(run["status"], "queued");
        }
        let mut next_plan = json!({ "execution": run["chatExecution"] });
        durable
            .authorize_antigravity_input(&mut next_plan, prior.is_some())
            .unwrap();
        let can_send = next_plan["execution"]["recovery"] == false
            || next_plan["antigravityInputNeverStarted"] == true;
        assert_eq!(can_send, canonical && prior != Some(message));
        assert_eq!(next_plan["execution"]["text"], "Keep this input.");
    }
}

async fn check_antigravity_probe_rejection(capacity_rejection: bool, controller_receipt: bool) {
    let mut f = Fixture::new().await;
    let message = "probe-turn";
    f.service
        .store
        .update_run_boundary(
            &f.id,
            json!({ "chatExecution": { "messageId": message, "recovery": true } }),
        )
        .await
        .unwrap();
    f.checkpoint
        .update(|saved| {
            saved.runner_id = Some(Some("candidate-attempt".into()));
            saved.prepared = Some(Some(json!({ "backend": "native" })));
            saved.antigravity_controller_turn = Some("wire-turn".into());
            saved.launched = Some(true);
            saved.launched_turn = Some(message.into());
            saved.antigravity_probe_retry =
                Some(crate::worker::checkpoint::AntigravityProbeRetry {
                    message_id: message.into(),
                    started: false,
                });
            saved.record_launch(Some(message.into()));
        })
        .await
        .unwrap();
    let started = f.checkpoint.snapshot().await;
    assert!(!started.retries_antigravity_without_session(Some(message)));

    if controller_receipt {
        let id = f.id.clone();
        f.checkpoint.decide(move |saved, db| {
            let attempt = "candidate-attempt";
            let receipt = crate::runner::start_refusal(&json!({
                "StatusCode": crate::runner::CONTROLLER_INTERRUPTED,
                "NativeStartupRefusal": {
                    "attemptId": attempt, "reason": crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY,
                },
            }), attempt).unwrap();
            saved.record_controller_result(db, &id, attempt, Some(receipt))
        }).await.unwrap();
    } else {
        f.record_event(
            json!({
                "type": "runner.start_rejected",
                "message": "No authorized node can accept this execution right now.",
                "capacityRejection": capacity_rejection,
            }),
            Attempt {
                previously_launched: true,
                antigravity_adapter: true,
            },
            &[],
        )
        .await;
    }

    let durable = RunCheckpoint::load(&f.service.store, &f.id)
        .await
        .unwrap()
        .unwrap();
    assert!(durable.launched());
    assert_eq!(durable.start_rejected, Some(capacity_rejection));
    assert_eq!(
        durable.retries_antigravity_without_session(Some(message)),
        capacity_rejection
    );
    let run = f.service.store.run(&f.id).await.unwrap();
    assert_eq!(run["chatExecution"]["recovery"], !capacity_rejection);
}

#[tokio::test]
async fn only_a_canonical_rejection_of_the_current_paid_attempt_clears_the_fence() {
    for (canonical, attempt_id, known) in [
        (true, "current", true),
        (false, "current", false),
        (true, "older", false),
    ] {
        let mut f = Fixture::new().await;
        f.service
            .store
            .change_run(
                &f.id,
                crate::runs::RunChanges {
                    session_id: Some(Some("saved-session".into())),
                    resume_available: Some(false),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        f.checkpoint
            .update(|saved| {
                saved.runner_id = Some(Some("current".into()));
                saved.launched_turn = Some("retry-turn".into());
                saved.antigravity_paid_turn = Some("retry-turn".into());
                saved.pending_paid_admission = Some(super::super::checkpoint::PaidAdmission {
                    attempt: attempt_id.into(),
                    controller: false,
                    capacity_refused: false,
                    provider_cause: Some(crate::run_retry::Cause {
                        kind: crate::run_retry::FailureKind::Server,
                        message: "The Antigravity model is temporarily unavailable.".into(),
                        startup: false,
                    }),
                });
            })
            .await
            .unwrap();
        f.record_event(
            json!({
                "type": "runner.start_rejected",
                "message": "The controller refused admission.",
                "capacityRejection": canonical,
            }),
            Attempt {
                previously_launched: true,
                antigravity_adapter: true,
            },
            &[],
        )
        .await;
        let saved = f.checkpoint.snapshot().await;
        assert_eq!(saved.antigravity_replay_refused(Some("retry-turn")), !known);
        assert_eq!(
            f.service.store.run(&f.id).await.unwrap()["resumeAvailable"],
            known
        );
    }
}

struct Fixture {
    _root: TempDir,
    service: Arc<Service>,
    id: String,
    checkpoint: Checkpoint,
    activity: Activity,
    log_total: usize,
}

impl Fixture {
    async fn new() -> Self {
        let root = TempDir::new().unwrap();
        std::fs::create_dir(root.path().join("home")).unwrap();
        let service = Service::new(Config {
            opencode_bin: "opencode".into(),
            ..Config::for_test(root.path())
        })
        .await
        .unwrap();
        let chat = service
            .chat_create(json!({ "agentId": MAIN_AGENT_ID }))
            .await
            .unwrap();
        let id = text(&chat, "id").to_owned();
        let record = json!({
            "chatId": id,
            "status": "queued",
            "snapshot": { "task": { "id": id, "prompt": "Fixture only" } },
        });
        service
            .store
            .transaction(move |db| db.add_run_fixture(&record).map(|_| ()))
            .await
            .unwrap();
        let checkpoint = Checkpoint::new(
            service.store.clone(),
            id.clone(),
            RunCheckpoint::fresh(None),
        );
        let activity = Activity::new(&id, "fixture", "host", Provider::Codex);
        Self {
            _root: root,
            service,
            id,
            checkpoint,
            activity,
            log_total: 0,
        }
    }

    async fn bind_progress(&self) {
        self.service
            .store
            .update_run_boundary(
                &self.id,
                json!({
                    "chatExecution": {
                        "messageId": "progress-turn",
                        "text": "Fixture only",
                        "attachments": [],
                        "recovery": false,
                    },
                }),
            )
            .await
            .unwrap();
        self.checkpoint
            .update(|saved| {
                saved.runner_id = Some(Some("progress-attempt".into()));
                saved.progress = Some(crate::worker::progress::Progress::launched(
                    "progress-execution".into(),
                    Some("progress-attempt".into()),
                    None,
                    Some("progress-turn".into()),
                    1,
                ));
            })
            .await
            .unwrap();
    }

    async fn record_output(&mut self, output: Output, attempt: Attempt, secrets: &[String]) {
        record(
            &self.service,
            &output,
            &self.checkpoint,
            attempt,
            secrets,
            &mut self.log_total,
            &mut self.activity,
        )
        .await
        .unwrap();
    }

    async fn record_event(&mut self, event: Value, attempt: Attempt, secrets: &[String]) {
        self.record_output(Output::new(false, event.to_string()), attempt, secrets)
            .await;
    }

    async fn output(&mut self, output: Output) {
        self.record_output(
            output,
            Attempt::default(),
            &["sensitive-tool-credential".into()],
        )
        .await;
    }

    async fn event(&mut self, event: Value) {
        self.output(Output::new(false, event.to_string())).await;
    }

    async fn raw_events(&self, limit: i64) -> Vec<Value> {
        let id = self.id.clone();
        self.service
            .store
            .read(move |db| db.events_fixture(&id, 0, limit))
            .await
            .unwrap()
    }

    async fn events(&self) -> Vec<Value> {
        self.raw_events(1000)
            .await
            .into_iter()
            .filter(|event| event["payload"]["item"].is_object() || event["type"] == "diagnostic")
            .collect()
    }

    async fn diagnostics(&self) -> String {
        self.events()
            .await
            .iter()
            .filter(|event| event["type"] == "diagnostic")
            .map(|event| event["text"].as_str().unwrap())
            .collect()
    }
}

#[tokio::test]
async fn side_compaction_controls_update_transient_state_without_entering_history() {
    let mut fixture = Fixture::new().await;
    let before = fixture.raw_events(1000).await;
    fixture
        .event(json!({ "type": "chat.side.available" }))
        .await;
    for compacting in [true, false] {
        fixture
            .event(json!({ "type": "chat.side.compacting", "compacting": compacting }))
            .await;
        let run = fixture.service.store.run(&fixture.id).await.unwrap();
        assert_eq!(run["sideQuestions"], true);
        assert_eq!(run["sideQuestionsCompacting"], compacting);
    }
    fixture
        .event(json!({ "type": "chat.side.compacting", "compacting": true }))
        .await;
    fixture
        .event(json!({ "type": "chat.side.unavailable" }))
        .await;
    let run = fixture.service.store.run(&fixture.id).await.unwrap();
    assert_eq!(run["sideQuestions"], false);
    assert_eq!(run["sideQuestionsCompacting"], false);
    let after = fixture.raw_events(1000).await;
    assert_eq!(after, before);
}

#[tokio::test]
async fn runtime_disk_notice_preserves_storage_status_and_redacts_all_payloads() {
    let mut fixture = Fixture::new().await;
    let storage = json!({ "mode": "vm-image", "localBytes": 123 });
    fixture
        .service
        .store
        .update_run_boundary(&fixture.id, json!({ "storage": storage }))
        .await
        .unwrap();
    fixture
        .event(
            json!({ "type": "runtime.disk_notice", "text": "Pressure sensitive-tool-credential",
        "capacity": { "allowanceBytes": 34359738368u64, "note": "sensitive-tool-credential" } }),
        )
        .await;
    let run = fixture.service.store.run(&fixture.id).await.unwrap();
    let expected = json!({ "allowanceBytes": 34359738368u64, "note": "[redacted]" });
    assert_eq!(run["storage"], storage);
    assert_eq!(run["diskCapacity"], expected);
    // Ordinary storage polling replaces its own authoritative document.
    fixture
        .service
        .store
        .update_run_boundary(
            &fixture.id,
            json!({ "storage": { "mode": "vm-image", "localBytes": 0 } }),
        )
        .await
        .unwrap();
    assert_eq!(
        fixture.service.store.run(&fixture.id).await.unwrap()["diskCapacity"],
        expected
    );
    let events = fixture.raw_events(100).await;
    assert!(events.iter().any(|event| event["type"] == "status"));
    assert!(
        !serde_json::to_string(&events)
            .unwrap()
            .contains("sensitive-tool-credential")
    );
}

#[tokio::test]
async fn speed_checks_before_a_turn_become_conversation_notices() {
    let mut fixture = Fixture::new().await;
    let standard = json!({ "requested": "priority", "applied": "standard" });
    let fast = json!({ "requested": "priority", "confirmed": true });
    let unconfirmed = json!({ "requested": "priority", "unconfirmed": true });
    // Every outcome is stated once per message: a retry repeating it adds nothing, a later
    // attempt getting the speed after all says so, and another message starts over.
    for (message, speed) in [
        ("first", &fast),
        ("second", &standard),
        ("second", &standard),
        ("second", &fast),
        ("third", &unconfirmed),
    ] {
        fixture
            .event(json!({ "type": "turn.speed", "messageId": message, "speed": speed }))
            .await;
    }
    let events = fixture.raw_events(100).await;
    let notices = events
        .iter()
        .filter(|event| event["type"] == "status" && event["payload"]["speed"].is_object())
        .map(|event| {
            (
                event["payload"]["messageId"].clone(),
                event["text"].as_str().unwrap().to_owned(),
            )
        })
        .collect::<Vec<_>>();
    assert_eq!(notices.len(), 4, "{events:#?}");
    assert_eq!(notices[0].0, "first");
    assert!(notices[0].1.contains("Codex lists the selected speed"));
    assert!(notices[0].1.contains("asks for it"));
    assert_eq!(notices[1].0, "second");
    assert!(notices[1].1.contains("runs at Standard speed"));
    assert_eq!(notices[2].0, "second");
    assert!(notices[2].1.contains("now lists the selected speed"));
    assert_eq!(notices[3].0, "third");
    assert!(notices[3].1.contains("may run at Standard speed"));
}

#[tokio::test]
async fn partial_guest_stdout_cannot_hide_controller_failure_after_exhausted_logs() {
    let mut fixture = Fixture::new().await;
    fixture.log_total = LOG_BUDGET;
    let mut stdout = b"{\"type\":\"item.completed\",\"item\":".to_vec();
    stdout.extend(run_output::controller_failure_line(
        "Guest output exceeded the run limit. sensitive-tool-credential",
    ));
    let (sender, mut receiver) = mpsc::channel(32);
    read_output(
        stdout.as_slice(),
        false,
        sender,
        vec!["sensitive-tool-credential".into()],
    )
    .await;
    while let Some(output) = receiver.recv().await {
        fixture.output(output).await;
    }
    let saved = fixture.checkpoint.snapshot().await;
    assert_eq!(
        saved.last_error(),
        "Guest output exceeded the run limit. [redacted]"
    );
    let events = fixture.raw_events(1000).await;
    let failures = events
        .iter()
        .filter(|event| event["type"] == "runner.failed")
        .collect::<Vec<_>>();
    assert_eq!(failures.len(), 1);
    assert!(
        !failures[0]
            .to_string()
            .contains("sensitive-tool-credential")
    );
}

#[tokio::test]
async fn interrupted_output_after_completion_records_one_safe_diagnostic() {
    let mut fixture = Fixture::new().await;
    fixture
        .event(json!({ "type": "turn.completed", "usage": {} }))
        .await;
    fixture
        .event(
            json!({ "type": "runner.output_interrupted", "message": "sensitive-tool-credential" }),
        )
        .await;
    fixture
        .event(json!({ "type": "runner.output_interrupted" }))
        .await;
    let saved = fixture.checkpoint.snapshot().await;
    assert!(saved.completed());
    assert_eq!(saved.output_interrupted, Some(true));
    let events = fixture.raw_events(1000).await;
    let notices = events
        .iter()
        .filter(|event| text(event, "text").contains("Execution output was interrupted"))
        .collect::<Vec<_>>();
    assert_eq!(notices.len(), 1);
    assert!(!notices[0].to_string().contains("sensitive-tool-credential"));
}

#[tokio::test]
async fn controller_cleanup_does_not_replace_a_provider_failure_or_its_retry() {
    let mut fixture = Fixture::new().await;
    fixture
        .checkpoint
        .update(|saved| saved.prepared = Some(Some(json!({"backend":"native","isolated":true}))))
        .await
        .unwrap();
    fixture
        .event(json!({
            "type": "turn.failed",
            "error": { "message": "Provider unavailable", "code": "server_error" },
        }))
        .await;
    fixture
        .event(json!({
            "type": "runner.failed",
            "error": { "message": "Controller cleanup failed" },
        }))
        .await;
    fixture
        .event(json!({"type":"runner.output_interrupted"}))
        .await;
    let saved = fixture.checkpoint.snapshot().await;
    assert!(
        saved.output_error().is_none(),
        "confirmed provider failure retains its separate retry policy"
    );
    assert_eq!(saved.last_error(), "Provider unavailable");
    assert_eq!(
        saved.retry_cause.unwrap().unwrap().kind,
        crate::run_retry::FailureKind::Server
    );
}

#[tokio::test]
async fn terminal_native_disk_failure_clears_a_previous_provider_retry() {
    let mut fixture = Fixture::new().await;
    fixture
        .event(json!({
            "type": "turn.failed",
            "error": { "message": "Provider unavailable", "code": "server_error" },
        }))
        .await;
    assert!(
        fixture
            .checkpoint
            .snapshot()
            .await
            .retry_cause
            .flatten()
            .is_some()
    );

    let bytes = run_output::event_line(&json!({
        "type": "turn.failed",
        "runtimeDiskFailure": true,
        "error": { "message": "ENOSPC", "requiresFreshInput": true, "details": "x".repeat(LINE_LIMIT + 1) },
    }));
    assert!(bytes.len() < ITEM_DETAIL_LIMIT);
    fixture
        .service
        .store
        .change_run(
            &fixture.id,
            crate::runs::RunChanges {
                resume_available: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    record(
        &fixture.service,
        &Output::line(&bytes, &[]),
        &fixture.checkpoint,
        Attempt {
            antigravity_adapter: true,
            ..Attempt::default()
        },
        &[],
        &mut fixture.log_total,
        &mut fixture.activity,
    )
    .await
    .unwrap();
    let saved = fixture.checkpoint.snapshot().await;
    assert!(saved.provider_failed());
    assert_eq!(saved.last_error(), "ENOSPC");
    assert!(saved.retry_cause.flatten().is_none());
    assert_eq!(saved.terminal_disk_failure_in_budget, Some(true));
    assert_eq!(
        fixture.service.store.run(&fixture.id).await.unwrap()["resumeAvailable"],
        false
    );
}

#[tokio::test]
async fn controller_failures_survive_exhausted_logs_without_provider_retry() {
    let mut fixture = Fixture::new().await;
    fixture.log_total = LOG_BUDGET;
    fixture
        .event(json!({
            "type": "runner.failed",
            "error": {
                "message": "Guest output exceeded the run limit. sensitive-tool-credential",
                "httpStatusCode": 500,
            },
        }))
        .await;

    let saved = fixture.checkpoint.snapshot().await;
    assert_eq!(
        saved.last_error(),
        "Guest output exceeded the run limit. [redacted]"
    );
    assert!(saved.retry_cause.as_ref().is_none_or(Option::is_none));
    assert!(!saved.completed());
    let events = fixture.raw_events(1000).await;
    let failures = events
        .iter()
        .filter(|event| event["type"] == "runner.failed")
        .collect::<Vec<_>>();
    assert_eq!(failures.len(), 1);
    assert!(
        !failures[0]
            .to_string()
            .contains("sensitive-tool-credential")
    );
}

#[tokio::test]
async fn native_retry_notices_survive_log_budget_without_claiming_the_final_failure() {
    let mut fixture = Fixture::new().await;
    fixture.log_total = LOG_BUDGET;
    fixture
        .event(json!({
            "type": "error",
            "willRetry": true,
            "error": {
                "message": "Reconnecting... 2/5 sensitive-tool-credential",
                "codexErrorInfo": "other",
            },
        }))
        .await;
    let saved = fixture.checkpoint.snapshot().await;
    assert!(saved.last_error().is_empty());
    assert!(saved.retry_cause.is_none());

    let events = fixture.raw_events(1000).await;
    let notice = events
        .iter()
        .find(|event| event["type"] == "error")
        .unwrap();
    assert_eq!(notice["payload"]["willRetry"], true);
    assert!(
        notice["text"]
            .as_str()
            .unwrap()
            .contains("Reconnecting... 2/5")
    );
    assert!(!notice.to_string().contains("sensitive-tool-credential"));

    fixture
        .event(json!({
            "type": "turn.failed",
            "error": {
                "message": "workspace routing discovery timed out",
                "codexErrorInfo": "other",
            },
        }))
        .await;
    let saved = fixture.checkpoint.snapshot().await;
    assert_eq!(saved.last_error(), "workspace routing discovery timed out");
    assert_eq!(
        saved.retry_cause.unwrap().unwrap().kind,
        crate::run_retry::FailureKind::Timeout,
    );
}

#[tokio::test]
async fn engine_reports_survive_log_budget_redacted_and_only_a_reported_limit_exhausts() {
    let mut fixture = Fixture::new().await;
    fixture.log_total = LOG_BUDGET;
    for event in [
        json!({ "type": "engine.retry", "attempt": 1, "maxRetries": 10, "delayMs": 500, "reason": "overloaded" }),
        json!({ "type": "provider.limit", "status": "rejected", "window": "five_hour", "blocked": true }),
        json!({ "type": "engine.notice", "level": "warning", "message": "Hook printed sensitive-tool-credential" }),
        // A long notice is cut once redacted: a secret across the cut leaves no part behind.
        json!({
            "type": "engine.notice",
            "level": "warning",
            "message": format!("{}sensitive-tool-credential", "x".repeat(3_995)),
        }),
        // Notices the conversation does not show stay within the run log's budget.
        json!({ "type": "engine.notice", "level": "info", "message": "Tool Bash running for 30s" }),
    ] {
        fixture.event(event).await;
    }
    // None of them fails the attempt: the engine retries, and the turn reports the limit.
    let saved = fixture.checkpoint.snapshot().await;
    assert!(saved.last_error().is_empty());
    assert!(saved.retry_cause.is_none());

    let events = fixture.raw_events(1000).await;
    // The run's own queued status precedes them.
    let events: Vec<_> = events
        .into_iter()
        .filter(|event| event["type"] != "status")
        .collect();
    let kinds: Vec<_> = events.iter().map(|event| text(event, "type")).collect();
    assert_eq!(
        kinds,
        [
            "engine.retry",
            "provider.limit",
            "engine.notice",
            "engine.notice"
        ]
    );
    assert_eq!(events[0]["payload"]["attempt"], 1);
    assert!(!events[2].to_string().contains("sensitive-tool-credential"));
    assert_eq!(events[2]["payload"]["message"], "Hook printed [redacted]");
    let long = text(&events[3]["payload"], "message");
    // It is cut before the marker it would split, and says it was cut.
    assert!(long.chars().count() <= 4_000);
    assert!(long.ends_with("x…"), "{}", &long[3_980..]);
    assert!(!events[3].to_string().contains("sensitive"));

    let limit = json!({
        "type": "turn.failed",
        "error": { "message": "Your allowance is used up.", "code": "usage_limit_reached" },
    });
    assert!(crate::run_output::exhausted(&limit));
    assert!(
        crate::run_retry::Cause::classify(&limit["error"]).is_none(),
        "a usage limit waits for an account, not a retry"
    );
}

#[tokio::test]
async fn tool_calls_remain_recorded_after_diagnostic_budget() {
    let mut fixture = Fixture::new().await;
    fixture.event(json!({
        "type": "item.started",
        "item": { "id": "command", "type": "command_execution", "command": "pnpm check", "status": "in_progress" },
    })).await;
    while fixture.log_total < LOG_BUDGET {
        let remaining = LOG_BUDGET - fixture.log_total;
        fixture
            .output(Output::new(true, "x".repeat(remaining.min(8192))))
            .await;
    }
    assert_eq!(fixture.log_total, LOG_BUDGET);
    for id in ["command", "later"] {
        fixture.event(json!({
            "type": "item.completed",
            "item": { "id": id, "type": "command_execution", "command": "pnpm check", "status": "completed", "exit_code": 2, "duration_ms": 123, "aggregated_output": "Checks failed: invalid configuration." },
        })).await;
    }
    fixture
        .event(json!({
            "type": "item.completed",
            "item": { "id": "message", "type": "agent_message", "text": "Checks failed." },
        }))
        .await;
    let events = fixture.events().await;
    let tools: Vec<_> = events
        .iter()
        .filter(|e| e["payload"]["item"]["type"] == "command_execution")
        .collect();
    assert_eq!(
        tools.len(),
        3,
        "Both the completion and later calls must survive the budget"
    );
    for tool in &tools[1..] {
        assert_eq!(tool["payload"]["item"]["status"], "completed");
        assert_eq!(tool["payload"]["item"]["exit_code"], 2);
        assert_eq!(tool["payload"]["item"]["duration_ms"], 123);
        assert!(tool["payload"]["item"]["details_truncated"].is_null());
        assert_eq!(
            tool["payload"]["item"]["aggregated_output"],
            "Checks failed: invalid configuration."
        );
    }
    assert_eq!(events.last().unwrap()["text"], "Checks failed.");
    assert_eq!(
        events
            .iter()
            .filter(|e| e["type"] == "diagnostic")
            .map(|e| e["text"].as_str().unwrap().len())
            .sum::<usize>(),
        LOG_BUDGET
    );
}

#[tokio::test]
async fn many_small_tool_results_keep_all_details_without_a_cumulative_budget() {
    let mut fixture = Fixture::new().await;
    let output = "x".repeat(8192);
    for index in 0..80 {
        fixture
            .event(json!({
                "type": "item.completed",
                "item": {
                    "id": format!("command-{index}"),
                    "type": "command_execution",
                    "command": "pnpm check",
                    "status": "completed",
                    "exit_code": 0,
                    "aggregated_output": output,
                },
            }))
            .await;
    }
    let events = fixture.events().await;
    assert_eq!(events.len(), 80);
    for (index, event) in events.iter().enumerate() {
        let item = &event["payload"]["item"];
        assert_eq!(item["id"], format!("command-{index}"));
        assert_eq!(item["aggregated_output"], output);
        assert!(item["details_truncated"].is_null());
    }
    assert!(
        events
            .iter()
            .map(|event| serde_json::to_string(&event["payload"]).unwrap().len())
            .sum::<usize>()
            > LOG_BUDGET
    );
    assert_eq!(
        fixture.log_total, 0,
        "Tool calls must not consume the technical log budget"
    );
}

#[tokio::test]
async fn large_mcp_results_keep_their_success_or_error_and_small_results_keep_details() {
    let mut fixture = Fixture::new().await;
    for failed in [false, true] {
        fixture.event(json!({
            "type": "item.completed",
            "item": {
                "id": format!("mcp-{failed}"), "type": "mcp_tool_call", "tool": "get_run", "server": "cairn", "status": "completed",
                "arguments": { "access_token": "sensitive-tool-credential" },
                "result": { "isError": failed, "structuredContent": { "rows": "😀".repeat(100_000) }, "content": [{ "type": "text", "text": "sensitive-tool-credential" }] },
            },
        })).await;
    }
    let small = json!({
        "type": "item.completed",
        "item": { "id": "small", "type": "mcp_tool_call", "tool": "echo", "arguments": { "access_token": "private" }, "result": { "content": [{ "type": "text", "text": "OK" }] } },
    });
    fixture.event(small.clone()).await;
    let events = fixture.events().await;
    for (event, failed) in events[..2].iter().zip([false, true]) {
        let item = &event["payload"]["item"];
        assert_eq!(item["tool"], "get_run");
        assert_eq!(item["result"]["isError"], failed);
        assert_eq!(item["details_truncated"], true);
        assert!(serde_json::to_string(event).unwrap().len() < ITEM_DETAIL_LIMIT);
        assert!(
            !serde_json::to_string(event)
                .unwrap()
                .contains("sensitive-tool-credential")
        );
    }
    let mut expected = small;
    expected["item"]["arguments"]["access_token"] = "[redacted]".into();
    assert_eq!(events[2]["payload"], expected);
    assert!(
        fixture.log_total == 0,
        "Tool calls must not consume the technical log budget"
    );
}

#[tokio::test]
async fn transport_previews_do_not_cut_secrets_before_manager_redaction() {
    let mut fixture = Fixture::new().await;
    let boundary = |limit: usize| {
        format!(
            "{}sensitive-tool-credential{}",
            "x".repeat(limit - 9),
            "😀".repeat(10_000)
        )
    };
    for item in [
        json!({
            "id": "command",
            "type": "command_execution",
            "status": "completed",
            "command": boundary(1024),
            "cwd": boundary(256),
            "error": { "message": boundary(512) },
        }),
        json!({
            "id": "files",
            "type": "file_change",
            "changes": [{ "path": boundary(256), "kind": "update", "diff": "large" }],
        }),
        json!({
            "id": "subagent",
            "type": "subagent",
            "status": "completed",
            "prompt": boundary(4096),
            "result": boundary(4096),
            "activity": boundary(1024),
        }),
    ] {
        let event = json!({ "type": "item.completed", "item": item });
        let transported = serde_json::from_slice(&run_output::event_line(&event)).unwrap();
        fixture.event(transported).await;
    }
    let events = fixture.events().await;
    assert_eq!(events.len(), 3);
    for event in events {
        assert!(
            !event.to_string().contains("sensitive"),
            "Secret fragment in transport preview"
        );
        assert_eq!(event["payload"]["item"]["details_truncated"], true);
    }
}

#[tokio::test]
async fn proposals_over_the_activity_limit_keep_their_redacted_text() {
    let mut fixture = Fixture::new().await;
    let steps: String = (0..1500)
        .map(|step| format!("{step}. Update module {step} and its tests.\n"))
        .collect();
    let text = format!("{steps}Use sensitive-tool-credential for the deploy.");
    assert!(text.len() > 2 * ITEM_DETAIL_LIMIT);
    let event = json!({
        "type": "item.completed",
        "item": { "id": "plan", "type": "proposed_plan", "text": text },
    });
    // Through the guest transport, then the manager's own storage classification.
    let transported: Value = serde_json::from_slice(&run_output::event_line(&event)).unwrap();
    assert_eq!(transported, event);
    fixture.event(transported).await;
    let events = fixture.events().await;
    let item = &events[0]["payload"]["item"];
    assert_eq!(item["type"], "proposed_plan");
    assert!(item["details_truncated"].is_null());
    assert_eq!(
        item["text"],
        text.replace("sensitive-tool-credential", "[redacted]")
    );
    assert_eq!(fixture.log_total, 0);
}

#[tokio::test]
async fn completed_plan_frames_above_the_line_limit_reach_storage_intact_and_redacted() {
    let mut fixture = Fixture::new().await;
    let plan = format!(
        "{}sensitive-tool-credential{}",
        "x".repeat(LINE_LIMIT + 4096),
        "😀".repeat(100)
    );
    let redacted = plan.replace("sensitive-tool-credential", "[redacted]");
    let items = [
        json!({
            "id": "root-plan",
            "type": "proposed_plan",
            "text": plan,
            "status": "completed",
        }),
        json!({
            "id": "child-plan",
            "parent_id": "delegated-actor",
            "type": "proposed_plan",
            "text": plan,
            "status": "completed",
        }),
        json!({
            "id": "following",
            "type": "agent_message",
            "text": "After the proposals",
        }),
    ];
    let (reader, mut writer) = tokio::io::duplex(8192);
    let (sender, mut receiver) = mpsc::channel(32);
    // The manager may learn the redaction after the pipe reader starts.
    let reading = tokio::spawn(read_output(reader, false, sender, Vec::new()));
    let writing = tokio::spawn(async move {
        for item in items {
            let event = json!({ "type": "item.completed", "item": item });
            writer
                .write_all(&run_output::event_line(&event))
                .await
                .unwrap();
        }
    });
    while let Some(output) = receiver.recv().await {
        fixture.output(output).await;
    }
    writing.await.unwrap();
    reading.await.unwrap();

    let events = fixture.events().await;
    assert_eq!(events.len(), 3);
    for (event, id) in events[..2].iter().zip(["root-plan", "child-plan"]) {
        let item = &event["payload"]["item"];
        assert_eq!(item["type"], "proposed_plan");
        assert_eq!(item["id"], id);
        assert_eq!(item["text"], redacted);
        assert!(item["details_truncated"].is_null());
        assert!(!event.to_string().contains("sensitive-tool-credential"));
    }
    assert_eq!(events[1]["payload"]["item"]["parent_id"], "delegated-actor");
    assert_eq!(events[2]["payload"]["item"]["text"], "After the proposals");
    assert_eq!(fixture.log_total, 0);
}

#[tokio::test]
async fn command_previews_redact_secrets_before_cutting_and_file_changes_stay_bounded() {
    let mut fixture = Fixture::new().await;
    fixture.event(json!({
        "type": "item.completed",
        "item": {
            "id": "long-command", "type": "command_execution", "exit_code": 0,
            "command": format!("{}sensitive-tool-credential{}", "x".repeat(1015), "😀".repeat(10_000)),
            "aggregated_output": "sensitive-tool-credential",
        },
    })).await;
    let changes: Vec<_> = (0..100)
        .map(|index| {
            json!({
                "path": format!("src/{index}.rs"), "kind": "update", "diff": "x".repeat(1000),
            })
        })
        .collect();
    fixture.event(json!({ "type": "item.completed", "item": { "id": "files", "type": "file_change", "changes": changes } })).await;
    let events = fixture.events().await;
    let command = events[0]["payload"]["item"]["command"].as_str().unwrap();
    assert!(command.len() < 1030);
    assert!(!command.contains("sensitive"));
    assert_eq!(events[0]["payload"]["item"]["exit_code"], 0);
    let files = &events[1]["payload"]["item"];
    assert_eq!(files["changes"].as_array().unwrap().len(), 16);
    assert_eq!(files["changes"][0]["path"], "src/0.rs");
    assert_eq!(files["details_truncated"], true);
    assert!(serde_json::to_string(files).unwrap().len() < ITEM_DETAIL_LIMIT);
}

#[tokio::test]
async fn stdout_preserves_empty_lines_split_utf8_and_unterminated_tails() {
    for fail in [false, true] {
        let chunks = [
            Ok(bytes::Bytes::from_static(b"\n\nx\r\n\xf0\x9f")),
            Ok(bytes::Bytes::from_static(b"\x8c\xb1\n{\xff\nend")),
            if fail {
                Err(std::io::Error::other("pipe failed"))
            } else {
                Ok(bytes::Bytes::new())
            },
        ];
        let reader = tokio_util::io::StreamReader::new(futures_util::stream::iter(chunks));
        let (sender, mut receiver) = mpsc::channel(1);
        let reading = tokio::spawn(read_output(reader, false, sender, Vec::new()));

        for expected in ["", "", "x\r", "🌱", "{�", "end"] {
            let frame = receiver.recv().await.unwrap();
            assert_eq!(frame.kind, OutputKind::Stdout);
            assert_eq!(frame.raw, expected);
        }
        reading.await.unwrap();
        assert!(receiver.recv().await.is_none());
    }
}

#[tokio::test]
async fn stdout_stops_reading_at_a_blocked_send_when_receiver_closes() {
    let mut input = vec![b'\n'; 8193];
    input[8192] = b'x';
    let mut reader = input.as_slice();
    let (sender, receiver) = mpsc::channel(1);
    {
        let mut reading = std::pin::pin!(read_output(&mut reader, false, sender, Vec::new()));
        assert!(futures_util::poll!(&mut reading).is_pending());
        assert_eq!(receiver.len(), 1);
        drop(receiver);
        reading.await;
    }
    assert_eq!(reader, b"x");
}

#[tokio::test]
async fn stdout_can_classify_an_object_after_truncating_leading_whitespace() {
    let item = json!({
        "type": "item.updated",
        "item": { "id": "reply", "type": "agent_message", "text": "tail" },
    });
    let spaces = " ".repeat(LINE_LIMIT);
    let input = format!("{spaces}\t  {item}\n{}🌱\n\n", "a".repeat(LINE_LIMIT - 1));
    let (sender, mut receiver) = mpsc::channel(4);
    read_output(input.as_bytes(), false, sender, Vec::new()).await;

    let first = receiver.recv().await.unwrap();
    assert_eq!(
        first.raw.strip_prefix(&spaces),
        Some(item.to_string().as_str())
    );
    assert_eq!(
        receiver.recv().await.unwrap().raw,
        "a".repeat(LINE_LIMIT - 1)
    );
    assert_eq!(receiver.recv().await.unwrap().raw, "");
    assert!(receiver.recv().await.is_none());
}

#[test]
fn stdout_only_the_first_non_whitespace_byte_selects_the_bound() {
    for (first, bound) in [
        (b'{', TOOL_FRAME_LIMIT),
        (b'[', LINE_LIMIT),
        (0xff, LINE_LIMIT),
    ] {
        let mut line = Vec::new();
        let mut limit = None;
        append_fragment(&mut line, &mut limit, b" \t\r");
        append_fragment(&mut line, &mut limit, &[b' ', first]);
        append_fragment(&mut line, &mut limit, b"{x");
        assert_eq!(limit, Some(bound));
        assert_eq!(line, [b' ', b'\t', b'\r', b' ', first, b'{', b'x']);

        // Exercise the same cap without allocating a 100 MB frame.
        append_bounded(&mut line, b"abc", 9);
        append_bounded(&mut line, b"def", 9);
        assert_eq!(&line[7..], b"ab");
    }
}

#[tokio::test]
async fn oversized_tool_frames_are_recorded_without_losing_the_following_event() {
    let mut fixture = Fixture::new().await;
    let large = json!({
        "type": "item.completed",
        "item": {
            "id": "large-frame", "type": "mcp_tool_call", "tool": "get_run", "status": "completed",
            "result": { "isError": true, "content": [{ "type": "text", "text": "x".repeat(LINE_LIMIT + 4096) }] },
        },
    });
    let following = json!({
        "type": "item.completed",
        "item": { "id": "following", "type": "command_execution", "command": "pnpm check", "exit_code": 0 },
    });
    let large_command = json!({
        "type": "item.completed",
        "item": {
            "id": "large-command", "type": "command_execution", "exit_code": 42,
            "command": format!("{}sensitive-tool-credential{}", "x".repeat(1015), "😀".repeat(10_000)),
            "aggregated_output": "x".repeat(LINE_LIMIT + 4096),
        },
    });
    let (reader, mut writer) = tokio::io::duplex(8192);
    let (sender, mut receiver) = mpsc::channel(32);
    let reading = tokio::spawn(read_output(
        reader,
        false,
        sender,
        vec!["sensitive-tool-credential".into()],
    ));
    let writing = tokio::spawn(async move {
        writer
            .write_all(large.to_string().as_bytes())
            .await
            .unwrap();
        writer.write_all(b"\n").await.unwrap();
        writer
            .write_all(large_command.to_string().as_bytes())
            .await
            .unwrap();
        writer.write_all(b"\n").await.unwrap();
        writer
            .write_all(following.to_string().as_bytes())
            .await
            .unwrap();
    });
    while let Some(output) = receiver.recv().await {
        fixture.output(output).await;
    }
    writing.await.unwrap();
    reading.await.unwrap();
    let events = fixture.events().await;
    assert_eq!(
        events.len(),
        3,
        "An oversized JSON frame must remain a tool call"
    );
    assert_eq!(events[0]["payload"]["item"]["id"], "large-frame");
    assert_eq!(events[0]["payload"]["item"]["result"]["isError"], true);
    assert_eq!(events[0]["payload"]["item"]["details_truncated"], true);
    assert_eq!(events[1]["payload"]["item"]["id"], "large-command");
    assert_eq!(events[1]["payload"]["item"]["exit_code"], 42);
    assert!(
        !events[1]["payload"]["item"]["command"]
            .as_str()
            .unwrap()
            .contains("sensitive")
    );
    assert_eq!(events[2]["payload"]["item"]["id"], "following");
    assert_eq!(fixture.log_total, 0);
}

fn question_event(id: &str, blocking: bool) -> Value {
    json!({
        "type": "chat.question",
        "question": {
            "id": id,
            "blocking": blocking,
            "fields": [{ "id": "scope", "title": "Which scope?" }],
        },
    })
}

#[tokio::test]
async fn native_completion_closes_side_admission_before_worker_finalization() {
    for terminal in [
        "chat.side.closed",
        "turn.completed",
        "turn.failed",
        "runner.failed",
    ] {
        let mut fixture = Fixture::new().await;
        let chat = fixture.id.clone();
        let run = fixture.id.clone();
        fixture
            .service
            .store
            .write(move |db| {
                db.update_run_boundary_fixture(
                    &run,
                    &json!({
                        "status": "running",
                        "snapshot": { "agent": { "provider": "claude" } },
                        "chatExecution": { "messageId": "native-turn", "operation": "message" },
                        "sideQuestions": true,
                    }),
                )?;
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(
            fixture.service.chat_detail(&chat).await.unwrap()["canAskSideQuestion"],
            true
        );
        let input: cairn_contracts::SideQuestionInput = serde_json::from_value(json!({
            "id": "a1b2c3d4-0000-4000-8000-000000000001",
            "text": "Why?",
        }))
        .unwrap();
        let retained = fixture
            .service
            .side_question_ask_live(
                &chat,
                input.clone(),
                crate::authorization::Authorization::default(),
            )
            .await
            .unwrap();
        fixture
            .event(json!({
                "type": terminal,
                "error": { "message": "Native failure" },
            }))
            .await;
        assert_eq!(
            fixture.checkpoint.snapshot().await.completed(),
            terminal == "turn.completed"
        );
        // Finalization is deliberately not called: the manager still owns a running
        // execution while the native completion has already crossed its recorder.
        assert_eq!(
            fixture.service.store.run(&fixture.id).await.unwrap()["status"],
            "running"
        );
        let detail = fixture.service.chat_detail(&chat).await.unwrap();
        assert_eq!(detail["canAskSideQuestion"], false);
        assert_eq!(detail["sideQuestionUnavailable"], "between-replies");
        let listed = fixture
            .service
            .chat_list()
            .await
            .unwrap()
            .into_iter()
            .find(|value| value["id"] == chat)
            .unwrap();
        assert_eq!(listed["canAskSideQuestion"], false);
        assert_eq!(
            listed["sideQuestionUnavailable"],
            detail["sideQuestionUnavailable"]
        );
        let retried = fixture
            .service
            .side_question_ask_live(
                &chat,
                input.clone(),
                crate::authorization::Authorization::default(),
            )
            .await
            .unwrap();
        assert_eq!(retried["id"], retained["id"]);
        let mut fresh = input.clone();
        fresh.id = "a1b2c3d4-0000-4000-8000-000000000002".into();
        let error = fixture
            .service
            .side_question_ask_live(&chat, fresh, crate::authorization::Authorization::default())
            .await
            .unwrap_err();
        assert_eq!(error.status, 409);
        // A late announcement on the old native attempt cannot reopen admission.
        fixture
            .event(json!({ "type": "chat.side.available" }))
            .await;
        assert_eq!(
            fixture.service.chat_detail(&chat).await.unwrap()["canAskSideQuestion"],
            false
        );
        // Pending work expires even though controller finalization is deliberately held.
        let expiring_chat = chat.clone();
        fixture
            .service
            .store
            .transaction(move |db| crate::chats::side_questions::expire(db, &expiring_chat))
            .await
            .unwrap();
        let retried = fixture
            .service
            .side_question_ask_live(&chat, input, crate::authorization::Authorization::default())
            .await
            .unwrap();
        assert_eq!(retried["status"], "failed");
        // Only an explicit new-attempt reset permits the next announcement.
        crate::chats::side_questions::withdraw_announcement(
            &fixture.service.store,
            &fixture.id,
            &fixture
                .service
                .config
                .data_dir
                .join("runs")
                .join(&fixture.id),
        )
        .await
        .unwrap();
        fixture
            .event(json!({ "type": "chat.side.available" }))
            .await;
        assert_eq!(
            fixture.service.chat_detail(&chat).await.unwrap()["canAskSideQuestion"],
            true
        );
    }
}

#[tokio::test]
async fn side_answers_are_stored_redacted() {
    for collision in ["unrelated-secret", "answered", "a1b2c3d4"] {
        let mut fixture = Fixture::new().await;
        let chat = &fixture.id;
        let key = format!("chat-side-question:{chat}:");
        let (answered, failed) = (
            "a1b2c3d4-0000-4000-8000-000000000001",
            "a1b2c3d4-0000-4000-8000-000000000002",
        );
        for id in [answered, failed] {
            let question = json!({
                "id": id,
                "chatId": chat,
                "runId": chat,
                "text": "What was printed?",
                "status": "pending",
                "createdAt": 1,
            });
            // Asked during the run's current turn, which is still running.
            let open = json!({ "runId": chat, "turn": "", "status": "pending" });
            let (key, open_key) = (
                format!("{key}{id}"),
                format!("chat-side-question-open:{chat}:{id}"),
            );
            fixture
                .service
                .store
                .transaction(move |db| {
                    db.set(&key, &question, None)?;
                    db.set(&open_key, &open, None)
                })
                .await
                .unwrap();
        }
        fixture
            .service
            .store
            .change_run(
                chat,
                crate::runs::RunChanges::status(cairn_contracts::RunStatus::Running),
            )
            .await
            .unwrap();
        let events = [
            json!({
                "type": "chat.side.answered",
                "sideQuestionId": answered,
                "text": format!("It printed sensitive-tool-credential near {collision}."),
            }),
            json!({
                "type": "chat.side.failed",
                "sideQuestionId": failed,
                "error": format!("Failed near sensitive-tool-credential and {collision}"),
            }),
        ];
        for event in events {
            fixture
                .record_event(
                    event,
                    Attempt::default(),
                    &["sensitive-tool-credential".into(), collision.into()],
                )
                .await;
        }

        let stored = fixture
            .service
            .store
            .read(move |db| db.keys(&key))
            .await
            .unwrap();
        let answer = stored
            .iter()
            .map(|(_, question)| question)
            .find(|question| question["id"] == answered)
            .unwrap();
        assert_eq!(answer["status"], "answered", "collision: {collision}");
        assert_eq!(answer["answer"], "It printed [redacted] near [redacted].");
        let failure = stored
            .iter()
            .map(|(_, question)| question)
            .find(|question| question["id"] == failed)
            .unwrap();
        assert_eq!(failure["status"], "failed", "collision: {collision}");
        assert_eq!(failure["error"], "Failed near [redacted] and [redacted]");
    }
}

#[tokio::test]
async fn common_questions_survive_native_closures_without_becoming_answers() {
    for blocking in [false, true] {
        let mut fixture = Fixture::new().await;
        let chat = fixture.id.clone();
        let question = "a".repeat(64);
        fixture.event(question_event(&question, blocking)).await;
        assert_eq!(
            fixture.service.chat_detail(&chat).await.unwrap()["pendingQuestions"],
            0
        );
        fixture
            .service
            .question_receive(
                &fixture.id,
                question_event(&question, false)["question"].clone(),
            )
            .await
            .unwrap();
        assert_eq!(
            fixture.service.chat_detail(&chat).await.unwrap()["pendingQuestions"],
            1
        );
        fixture
            .event(json!({ "type": "chat.question.closed", "questionId": question }))
            .await;
        // Native events cannot replace or retire a common questionnaire.
        fixture.event(question_event(&question, blocking)).await;
        let detail = fixture.service.chat_detail(&chat).await.unwrap();
        assert_eq!(detail["pendingQuestions"], 1);
        assert_eq!(detail["questions"][0]["status"], "pending");
        assert_eq!(detail["questions"][0]["blocking"], false);
        assert_eq!(detail["messages"], json!([]));
        fixture
            .service
            .question_cancel(&chat, &question)
            .await
            .unwrap();
        assert!(
            fixture
                .service
                .question_answer(
                    &chat,
                    &question,
                    json!({
                        "id": crate::config::id(),
                        "answers": {
                            "scope": { "selected": [], "comment": "Everything" },
                        },
                    })
                )
                .await
                .is_err()
        );
    }
}

#[tokio::test]
async fn a_completed_outcome_retires_questions_but_blocked_and_old_reports_do_not() {
    for (status, message, pending) in [
        ("completed", "current", 0),
        ("blocked", "current", 1),
        ("completed", "previous", 1),
    ] {
        let mut fixture = Fixture::new().await;
        let chat = fixture.id.clone();
        fixture
            .service
            .store
            .update_run_boundary(
                &fixture.id,
                json!({
                    "chatExecution": { "messageId": "current" },
                    "outcome": { "status": status, "messageId": message },
                }),
            )
            .await
            .unwrap();
        fixture
            .service
            .question_receive(
                &fixture.id,
                question_event(&"a".repeat(64), false)["question"].clone(),
            )
            .await
            .unwrap();
        fixture.event(json!({ "type": "turn.completed" })).await;
        assert_eq!(
            fixture.service.chat_detail(&chat).await.unwrap()["pendingQuestions"],
            pending
        );
    }
}

#[tokio::test]
async fn an_implicit_completion_retires_only_questions_from_earlier_turns() {
    let none = Value::Null;
    let blocked = json!({ "status": "blocked", "messageId": "current" });
    // (outcome, plan turn, a relaunch kept the earlier questions, scheduled wait, compaction,
    // pending afterwards)
    for (outcome, plan, kept, wait, compaction, pending) in [
        (&none, false, false, false, false, 1),
        (&blocked, false, false, false, false, 2),
        (&none, true, false, false, false, 2),
        (&none, false, true, false, false, 2),
        (&none, false, false, true, false, 2),
        (&none, false, false, false, true, 2),
    ] {
        let mut fixture = Fixture::new().await;
        let chat = fixture.id.clone();
        let earlier = "a".repeat(64);
        let current = "b".repeat(64);
        fixture
            .service
            .question_receive(
                &fixture.id,
                question_event(&earlier, false)["question"].clone(),
            )
            .await
            .unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;

        // The turn start, not a queued message's time, separates the turns.
        fixture
            .service
            .store
            .update_run_boundary(
                &fixture.id,
                json!({
                    "chatExecution": {
                        "messageId": "current",
                        "plan": plan,
                        "operation": compaction.then_some(crate::chats::COMPACT),
                    },
                    "turnStartedAt": crate::config::now(),
                    "earlierQuestionsKept": kept,
                    "outcome": outcome,
                }),
            )
            .await
            .unwrap();
        fixture
            .service
            .question_receive(
                &fixture.id,
                question_event(&current, false)["question"].clone(),
            )
            .await
            .unwrap();
        if wait {
            let owner = chat.clone();
            fixture
                .service
                .store
                .write(move |db| {
                    db.save_wakeup(
                        &owner,
                        Some(&serde_json::from_value(json!({
                            "id": "wake",
                            "messageId": "current",
                            "reason": "CI",
                            "seconds": 60,
                            "createdAt": crate::config::now(),
                            "wakeAt": crate::config::now() + 60_000,
                            "condition": {
                                "type": "job_finished",
                                "jobId": "77d595dc-97b7-4c13-923d-e163baf49ea8",
                            },
                        }))?),
                    )
                })
                .await
                .unwrap();
        }
        fixture.event(json!({ "type": "turn.completed" })).await;

        let detail = fixture.service.chat_detail(&chat).await.unwrap();
        assert_eq!(detail["pendingQuestions"], pending);
        let status = |id: &str| {
            detail["questions"]
                .as_array()
                .unwrap()
                .iter()
                .find(|question| question["id"] == id)
                .unwrap()["status"]
                .clone()
        };
        assert_eq!(status(&current), "pending");
        assert_eq!(
            status(&earlier),
            if pending == 1 { "cancelled" } else { "pending" }
        );
    }
}

#[tokio::test]
async fn releasing_a_session_preserves_common_questions_and_answers_in_delivery() {
    let mut fixture = Fixture::new().await;
    let chat = fixture.id.clone();
    let pending = "a".repeat(64);
    let answering = "b".repeat(64);
    fixture
        .service
        .chat_send(&chat, json!({ "id": crate::config::id(), "text": "Start" }))
        .await
        .unwrap();
    for question in [&pending, &answering] {
        fixture
            .service
            .question_receive(
                &fixture.id,
                question_event(question, false)["question"].clone(),
            )
            .await
            .unwrap();
    }
    let answer = crate::config::id();
    fixture
        .service
        .question_answer(
            &chat,
            &answering,
            json!({
                "id": answer,
                "answers": {
                    "scope": { "selected": [], "comment": "Keep this answer" },
                },
            }),
        )
        .await
        .unwrap();
    assert!(
        fixture
            .service
            .question_cancel(&chat, &answering)
            .await
            .is_err()
    );
    fixture
        .event(json!({ "type": "chat.question.closed" }))
        .await;
    let detail = fixture.service.chat_detail(&chat).await.unwrap();
    assert_eq!(detail["pendingQuestions"], 1);
    let questions = detail["questions"].as_array().unwrap();
    assert_eq!(
        questions.iter().find(|q| q["id"] == pending).unwrap()["status"],
        "pending"
    );
    assert_eq!(
        questions.iter().find(|q| q["id"] == answering).unwrap()["status"],
        "answering"
    );
    fixture
        .service
        .chat_acknowledge(&fixture.id, &answer)
        .await
        .unwrap();
    let detail = fixture.service.chat_detail(&chat).await.unwrap();
    assert_eq!(
        detail["questions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|q| q["id"] == answering)
            .unwrap()["status"],
        "answered"
    );
}

#[tokio::test]
async fn diagnostics_are_plain_text_without_agent_performance_records() {
    let mut fixture = Fixture::new().await;
    let performance = "\x1b[2m2026-10-22T12:08:49.998434Z\x1b[0m \x1b[32m INFO\x1b[0m \x1b[1magent_attempt\x1b[0m\x1b[1m{\x1b[0m\x1b[3mrun_id\x1b[0m\x1b[2m=\x1b[0m\"run\"\x1b[1m}\x1b[0m\x1b[2m:\x1b[0m \x1b[2mcairn_performance\x1b[0m\x1b[2m:\x1b[0m \x1b[3moperation\x1b[0m\x1b[2m=\x1b[0m\"agent_activity\"\n";
    let (reader, mut writer) = tokio::io::duplex(64);
    let (sender, mut receiver) = mpsc::channel(32);
    let reading = tokio::spawn(read_output(reader, true, sender, Vec::new()));
    let writing = tokio::spawn(async move {
        writer.write_all(performance.as_bytes()).await.unwrap();
        writer
            .write_all(b"\x1b[33m WARN\x1b[0m Reconnecting... 2/5\n")
            .await
            .unwrap();
        writer.write_all(performance.as_bytes()).await.unwrap();
        writer.write_all(b"Agent exited").await.unwrap();
    });
    while let Some(output) = receiver.recv().await {
        fixture.output(output).await;
    }
    writing.await.unwrap();
    reading.await.unwrap();

    let diagnostics = fixture.diagnostics().await;
    assert_eq!(diagnostics, " WARN Reconnecting... 2/5\nAgent exited");
}

#[tokio::test]
async fn carriage_return_diagnostics_survive_adjacent_performance_records() {
    let performance = "2026-10-22T12:08:49Z INFO cairn_performance: operation=agent_activity";
    for (input, expected) in [
        (format!("disk full\r{performance}\n"), "disk full\r"),
        (format!("{performance}\rdisk full\r"), "disk full\r"),
        (format!("{performance}\r\ndisk full\r"), "disk full\r"),
        (format!("{performance}\r\n"), ""),
    ] {
        let mut fixture = Fixture::new().await;
        let (reader, mut writer) = tokio::io::duplex(1);
        let (sender, mut receiver) = mpsc::channel(32);
        let reading = tokio::spawn(read_output(reader, true, sender, Vec::new()));
        let streamed = input.clone();
        let writing = tokio::spawn(async move {
            writer.write_all(streamed.as_bytes()).await.unwrap();
        });
        while let Some(output) = receiver.recv().await {
            fixture.output(output).await;
        }
        writing.await.unwrap();
        reading.await.unwrap();

        let diagnostics = fixture.diagnostics().await;
        assert_eq!(diagnostics, expected, "input: {input:?}");
    }
}

#[tokio::test]
async fn performance_names_inside_diagnostics_are_retained_and_manager_logs_are_redacted() {
    use tracing::instrument::WithSubscriber;

    // Keep scoped tracing capture independent of other tests' callsite registration.
    let _callsite_registration =
        tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let mut fixture = Fixture::new().await;
    let log_path = fixture._root.path().join("manager.log");
    let log_file = std::fs::File::create(&log_path).unwrap();
    let subscriber = tracing::Dispatch::new(
        tracing_subscriber::fmt()
            .with_ansi(false)
            .without_time()
            .with_writer(Arc::new(log_file))
            .finish(),
    );
    let input = concat!(
        "WARN native: invalid record cairn_performance: sensitive-tool-credential\n",
        "2026-10-22T12:08:49Z WARN native: invalid record cairn_performance: sensitive-tool-credential\n",
        "2026-10-22T12:08:49Z INFO cairn_performance: operation=agent_activity id=sensitive-tool-credential\n",
    );
    let (sender, mut receiver) = mpsc::channel(32);
    // Match production: the stderr reader has no secrets; the consumer supplies
    // current configured/account redactions, including credentials renewed later.
    read_output(input.as_bytes(), true, sender, Vec::new()).await;
    while let Some(output) = receiver.recv().await {
        let performance = output.kind == OutputKind::Performance;
        let previous_budget = fixture.log_total;
        if performance {
            fixture.log_total = LOG_BUDGET;
        }
        fixture
            .output(output)
            .with_subscriber(subscriber.clone())
            .await;
        if performance {
            assert_eq!(fixture.log_total, LOG_BUDGET);
            fixture.log_total = previous_budget;
        }
    }

    let events = fixture.events().await;
    assert_eq!(events.len(), 1);
    assert_eq!(
        events[0]["text"],
        concat!(
            "WARN native: invalid record cairn_performance: [redacted]\n",
            "2026-10-22T12:08:49Z WARN native: invalid record cairn_performance: [redacted]\n",
        )
    );
    let logs = std::fs::read_to_string(log_path).unwrap();
    assert!(logs.contains("source=\"agent_process\""), "{logs}");
    assert!(
        logs.contains("operation=agent_activity id=[redacted]"),
        "{logs}"
    );
    assert!(!logs.contains("sensitive-tool-credential"), "{logs}");
    assert!(!logs.contains("invalid record"), "{logs}");
}

#[test]
fn observed_reader_keeps_unknown_performance_on_the_current_redacted_path() {
    crate::test_process::run_ignored("worker::output::tests::observed_reader_redaction_child");
}

#[tokio::test]
#[ignore = "process-global diagnostic capture, invoked by its wrapper"]
async fn observed_reader_redaction_child() {
    use tracing::instrument::WithSubscriber;

    let _registration = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());
    let mut fixture = Fixture::new().await;
    let log_path = fixture._root.path().join("manager.log");
    let file = std::fs::File::create(&log_path).unwrap();
    let dispatch = tracing::Dispatch::new(
        tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(Arc::new(file))
            .finish(),
    );
    let publisher = Publisher::new(&fixture.id, &crate::config::id());
    let input = concat!(
        "2026-11-01T00:19:49Z INFO cairn_performance: operation=\"codex_rpc\" method=\"thread/items/list\" request_id=1 event=\"started\" timeout_ms=20000\r\n",
        "2026-11-01T00:19:49Z INFO cairn_performance: operation=\"codex_rpc\" method=\"sensitive-tool-credential\" request_id=1 event=\"started\" timeout_ms=20000\n",
        "2026-11-01T00:19:49Z INFO cairn_performance: operation=\"codex_rpc\" method=\"thread/items/list\" request_id=1 event=\"started\" timeout_ms=20000 secret=sensitive-tool-credential\n",
        "WARN native: cairn_performance: sensitive-tool-credential\r\n",
        "2026-11-01T00:19:49Z INFO cairn_performance: operation=\"codex_rpc\" method=\"thread/items/list\" request_id=1 event=\"started\" timeout_ms=20000",
    );
    let (sender, mut events) = mpsc::channel(32);
    read_diagnostics(input.as_bytes(), sender, Some(publisher)).await;
    let mut count = 0;
    while let Some(output) = events.recv().await {
        count += 1;
        fixture
            .output(output)
            .with_subscriber(dispatch.clone())
            .await;
    }
    assert_eq!(count, 4);
    let logs = std::fs::read_to_string(&log_path).unwrap();
    assert!(!logs.contains("sensitive-tool-credential"));
    assert!(logs.contains("method=\\\"[redacted]\\\"") || logs.contains("method=\"[redacted]\""));
    assert!(logs.contains("secret=[redacted]"));
    let stored = fixture.events().await;
    assert_eq!(stored.len(), 1);
    assert_eq!(
        stored[0]["text"],
        "WARN native: cairn_performance: [redacted]\r\n"
    );
}

#[tokio::test]
async fn terminal_styling_and_utf8_survive_long_diagnostic_fragments() {
    let prefix = "x".repeat(8190);
    let link = "https://example.com/".repeat(1000);
    for (input, expected) in [
        (
            format!("{prefix}\x1b[33mWARN\x1b[0m disk full\n"),
            format!("{prefix}WARN disk full\n"),
        ),
        (
            format!("{prefix}\x1b]8;;{link}\x1b\\WARN\x1b]8;;\x1b\\ disk full\n"),
            format!("{prefix}WARN disk full\n"),
        ),
        (
            format!("{prefix}xéWARN disk full\n"),
            format!("{prefix}xéWARN disk full\n"),
        ),
    ] {
        let mut fixture = Fixture::new().await;
        let (sender, mut receiver) = mpsc::channel(32);
        // Slice reads fill the reader's 8192-byte buffer, splitting the CSI,
        // a long OSC body, or a UTF-8 character at that exact boundary.
        read_output(input.as_bytes(), true, sender, Vec::new()).await;
        while let Some(output) = receiver.recv().await {
            fixture.output(output).await;
        }
        let diagnostics = fixture.diagnostics().await;
        assert_eq!(diagnostics, expected);
    }
}

#[tokio::test]
async fn context_usage_survives_log_budget_and_keeps_the_latest_snapshot_on_the_run() {
    let mut fixture = Fixture::new().await;
    fixture.log_total = LOG_BUDGET;
    for (tokens, estimated) in [(42_202, false), (6_200, true)] {
        fixture
            .event(json!({
                "type": "context.usage",
                "usage": {
                    "contextTokens": tokens,
                    "contextWindow": 200_000,
                    "cachedTokens": null,
                    "estimated": estimated,
                },
            }))
            .await;
    }

    let events = fixture.raw_events(1000).await;
    let usage = events
        .iter()
        .filter(|event| event["type"] == "context.usage")
        .map(|event| event["payload"]["usage"]["contextTokens"].clone())
        .collect::<Vec<_>>();
    assert_eq!(usage, [json!(42_202), json!(6_200)]);

    let run = fixture.service.store.run(&fixture.id).await.unwrap();
    assert_eq!(run["contextUsage"]["contextTokens"], 6_200);
    assert_eq!(run["contextUsage"]["contextWindow"], 200_000);
    assert_eq!(run["contextUsage"]["estimated"], true);

    // A malformed report never replaces the last known occupancy.
    fixture
        .event(json!({ "type": "context.usage", "usage": { "contextTokens": "many" } }))
        .await;
    let run = fixture.service.store.run(&fixture.id).await.unwrap();
    assert_eq!(run["contextUsage"]["contextTokens"], 6_200);
}

#[tokio::test]
async fn antigravity_completion_replaces_the_observed_compaction_session() {
    let mut f = Fixture::new().await;
    let session = crate::config::id();
    for advertised in [Some(&session), None] {
        let mut event = json!({ "type": "turn.completed" });
        if let Some(id) = advertised {
            event["antigravityCompactSession"] = json!(id);
        }
        f.record_event(
            event,
            Attempt {
                antigravity_adapter: true,
                ..Attempt::default()
            },
            &[],
        )
        .await;
        let run = f.service.store.run(&f.id).await.unwrap();
        assert_eq!(run["antigravityCompactSession"], json!(advertised));
    }
}

#[tokio::test]
async fn antigravity_recovery_honors_the_provider_delay() {
    let mut f = Fixture::new().await;
    let service = &f.service;
    for (code, allowed) in [
        ("antigravity_request_refused", false),
        ("antigravity_model_capacity", true),
    ] {
        f.checkpoint
            .update(|saved| {
                saved.provider_failed = None;
                saved.last_error = None;
            })
            .await
            .unwrap();
        let at = crate::config::now();
        let event = Output::new(
            false,
            json!({
                "type": "turn.failed",
                "error": {
                    "code": code,
                    "message": "Provider temporarily unavailable",
                    "retryable": true,
                    "automaticRecovery": true,
                    "retryAfterMs": 42_000,
                },
            })
            .to_string(),
        );
        assert!(
            !record(
                service,
                &event,
                &f.checkpoint,
                Attempt {
                    antigravity_adapter: true,
                    ..Attempt::default()
                },
                &[],
                &mut f.log_total,
                &mut f.activity,
            )
            .await
            .unwrap()
        );
        let durable = RunCheckpoint::load(&service.store, &f.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            durable.retry_cause.as_ref().is_some_and(Option::is_some),
            allowed
        );
        if let Some(cause) = durable.retry_cause.clone().flatten() {
            let id = f.id.clone();
            service
                .store
                .transaction(move |db| {
                    let run = db.run_record(&id)?.unwrap();
                    let mut durable = durable;
                    assert!(super::super::retry::schedule_in(
                        db,
                        &id,
                        &mut durable,
                        &run.state,
                        &run.boundary,
                        cause,
                    )?);
                    assert!(
                        db.run_state(&id)?
                            .unwrap()
                            .retry
                            .unwrap()
                            .next_attempt_at
                            .unwrap()
                            >= at + 42_000
                    );
                    Ok(())
                })
                .await
                .unwrap();
        }
    }
}

#[tokio::test]
async fn native_codex_quota_parks_the_lease_and_requires_a_confirmed_turn_and_clean_close() {
    let mut f = Fixture::new().await;
    f.bind_progress().await;
    f.checkpoint
        .update(|saved| {
            saved.prepared = Some(Some(json!({ "backend": "native", "isolated": true })));
            saved.native_codex_turn = Some("native-turn".into());
        })
        .await
        .unwrap();
    let account_id =
        crate::accounts::broker::tests::add_account(&f.service, Provider::Codex, "Codex").await;
    let lease = crate::accounts::Lease {
        account_id: account_id.clone(),
        provider: Provider::Codex,
        run_id: f.id.clone(),
        model: "fixture-model".into(),
        home: f.service.config.home.join("quota-fixture"),
    };
    f.service
        .store
        .transaction(move |db| db.reserve_account_lease(&lease))
        .await
        .unwrap();
    let stale = f
        .service
        .accounts
        .account(&f.service, &account_id)
        .await
        .unwrap();
    f.event(json!({
        "type": "turn.failed",
        "error": {
            "codexErrorInfo": "usageLimitExceeded",
            "message": "Your workspace is out of credits. Ask your workspace owner to refill in order to continue.",
        },
    })).await;

    // A concurrent refresh that started before the failure cannot clear it.
    f.service.store.save_coding_account(&stale).await.unwrap();
    let account = f
        .service
        .accounts
        .account(&f.service, &account_id)
        .await
        .unwrap();
    assert_eq!(account.exhausted.unwrap().model, "fixture-model");
    let mut saved = RunCheckpoint::load(&f.service.store, &f.id)
        .await
        .unwrap()
        .unwrap();
    assert!(saved.needs_codex_close_recovery());
    assert_eq!(saved.provider_receipt_to_observe(), Some("native-turn"));
    assert!(!saved.confirmed_codex_quota());
    let mut receipt = crate::background_jobs::controller::TurnReceipt {
        attempt_id: "progress-attempt".into(),
        generation: "generation".into(),
        turn_id: "stale-turn".into(),
        code: 1,
        log_start: 0,
        log_end: 1,
    };
    assert!(!saved.record_provider_retry_receipt(&receipt));
    receipt.turn_id = "native-turn".into();
    assert!(saved.record_provider_retry_receipt(&receipt));
    assert_eq!(
        saved.codex_failure_close_attempt(),
        Some("progress-attempt")
    );
    assert!(!saved.confirmed_codex_quota());
    saved.terminal_code = Some(Some(1));
    assert!(!saved.confirmed_codex_quota());
    saved.terminal_code = Some(Some(0));
    assert!(saved.confirmed_codex_quota());
    saved.native_resume = Some(crate::worker::checkpoint::NativeResume::Dispatched {
        deadline: Some(crate::config::now() + 60_000),
    });
    saved.native_recovery_turn = Some("previous-turn".into());
    assert!(!saved.confirmed_codex_quota());
    saved.native_recovery_turn = Some("native-turn".into());
    assert!(saved.confirmed_codex_quota());
}

#[tokio::test]
async fn managed_quota_frame_can_publish_while_account_refresh_holds_its_lock() {
    use crate::accounts::usage::Usage;

    let mut f = Fixture::new().await;
    let s = &f.service;
    let account_id =
        crate::accounts::broker::tests::add_account(s, Provider::Antigravity, "Quota").await;
    let mut account = s.accounts.account(s, &account_id).await.unwrap();
    account.usage = Some(Usage::from_value(&json!({
        "allowed": true, "windows": [{ "id": "primary", "usedPercent": 99 }],
    })));
    s.store.save_coding_account(&account).await.unwrap();
    let lease = crate::accounts::Lease {
        account_id: account_id.clone(),
        provider: Provider::Antigravity,
        run_id: f.id.clone(),
        model: "fixture-model".into(),
        home: s.config.home.join("quota-fixture"),
    };
    s.store
        .transaction(move |db| {
            db.reserve_account_lease(&lease)?;
            db.change_run(
                &lease.run_id,
                crate::runs::RunChanges {
                    status: Some(crate::run_status::RunStatus::Running),
                    // The quota frame was still in transit when Stop was accepted.
                    cancel_requested_at: Some(Some(crate::config::now())),
                    ..Default::default()
                },
            )
        })
        .await
        .unwrap();

    let _refresh = s.accounts.lock(&account_id).await;
    let mut stale = s.accounts.account(s, &account_id).await.unwrap();
    let frame = json!({
        "type": "turn.failed",
        "error": {
            "code": "antigravity_request_refused",
            "message": "Antigravity refused the request (429). Send a new message to continue.",
            "accountQuotaExhausted": true,
            "automaticRecovery": false,
            "requiresFreshInput": true,
            "refusalId": "841aa0bc-0c03-4d5a-9ca0-75d3372c4931",
        }
    });
    let event = Output::new(false, frame.to_string());
    let exhausted = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        record(
            s,
            &event,
            &f.checkpoint,
            Attempt {
                antigravity_adapter: true,
                ..Attempt::default()
            },
            &[],
            &mut f.log_total,
            &mut f.activity,
        ),
    )
    .await
    .expect("the quota frame waited for the account lock")
    .unwrap();
    assert!(
        !exhausted,
        "quota must not cause account rotation after a steer"
    );
    assert!(f.checkpoint.snapshot().await.provider_failed());
    assert_eq!(s.store.run(&f.id).await.unwrap()["resumeAvailable"], false);
    stale.usage = Some(Usage::from_value(&json!({
        "allowed": true, "windows": [{ "id": "primary", "usedPercent": 100 }],
    })));
    s.store.save_coding_account(&stale).await.unwrap();
    let account = s.accounts.account(s, &account_id).await.unwrap();
    assert_eq!(account.usage().remaining("fixture-model"), Some(0.));
    let exhaustion = account.exhausted.unwrap();
    assert_eq!(exhaustion.model, "fixture-model");
    assert_eq!(
        exhaustion.usage.unwrap().remaining("fixture-model"),
        Some(1.)
    );
    // Reprocessing the same terminal frame must not extend the cooldown.
    f.checkpoint
        .update(|saved| {
            saved.provider_failed = None;
            saved.last_error = None;
        })
        .await
        .unwrap();
    record(
        s,
        &event,
        &f.checkpoint,
        Attempt {
            antigravity_adapter: true,
            ..Attempt::default()
        },
        &[],
        &mut f.log_total,
        &mut f.activity,
    )
    .await
    .unwrap();
    let account = s.accounts.account(s, &account_id).await.unwrap();
    assert_eq!(account.exhausted.unwrap().at, exhaustion.at);
    let mut next = s.accounts.lease(s, &f.id).await.unwrap().unwrap();
    next.run_id = crate::config::id();
    let admission = s
        .store
        .transaction(move |db| db.reserve_account_lease(&next))
        .await
        .unwrap_err();
    assert!(admission.is_conflict());
}

#[tokio::test]
async fn a_paid_antigravity_outcome_requires_evidence_from_the_active_turn() {
    for (event, still_unresolved, can_resume) in [
        (
            json!({ "type": "thread.started", "thread_id": "saved-session" }),
            true,
            false,
        ),
        (
            json!({ "type": "turn.failed", "error": { "message": "Connection was lost." }}),
            true,
            false,
        ),
        (
            json!({ "type": "turn.failed", "error": {
                "code": "antigravity_model_capacity",
                "message": "The Antigravity model is temporarily unavailable.",
                "providerOutcomeConfirmed": true,
            }}),
            false,
            true,
        ),
        (
            json!({ "type": "turn.failed", "error": {
                "code": crate::antigravity::CLI_UNAVAILABLE_CODE,
                "message": crate::antigravity::CLI_UNAVAILABLE,
            }}),
            false,
            true,
        ),
        (
            json!({ "type": "turn.failed", "error": {
                "code": crate::antigravity::PREFLIGHT_FAILED_CODE,
                "message": "Unable to start the Antigravity CLI.",
            }}),
            false,
            true,
        ),
        (json!({ "type": "turn.completed" }), false, false),
    ] {
        let mut f = Fixture::new().await;
        f.service
            .store
            .change_run(
                &f.id,
                crate::runs::RunChanges {
                    session_id: Some(Some("saved-session".into())),
                    resume_available: Some(false),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        f.checkpoint
            .update(|saved| {
                saved.launched_turn = Some("paid-turn".into());
                saved.antigravity_paid_turn = Some("paid-turn".into());
            })
            .await
            .unwrap();
        f.record_event(
            event,
            Attempt {
                antigravity_adapter: true,
                ..Attempt::default()
            },
            &[],
        )
        .await;
        let saved = f.checkpoint.snapshot().await;
        assert_eq!(
            saved.antigravity_replay_refused(Some("paid-turn")),
            still_unresolved
        );
        assert!(!saved.antigravity_replay_refused(Some("another-turn")));
        let run = f.service.store.run(&f.id).await.unwrap();
        assert_eq!(run["sessionId"], "saved-session");
        assert_eq!(run["resumeAvailable"], can_resume);
    }
}

#[tokio::test]
async fn a_missing_antigravity_session_is_cleared_before_fresh_input() {
    let mut f = Fixture::new().await;
    f.service
        .store
        .change_run(
            &f.id,
            crate::runs::RunChanges {
                session_id: Some(Some("old-session".into())),
                resume_available: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    f.checkpoint
        .update(|saved| {
            saved.launched_turn = Some("old-input".into());
            saved.antigravity_paid_turn = Some("old-input".into());
        })
        .await
        .unwrap();
    f.record_event(
        json!({
            "type": "turn.failed",
            "error": {
                "code": crate::antigravity::SESSION_UNAVAILABLE_CODE,
                "message": "The saved Antigravity conversation is unavailable.",
            },
        }),
        Attempt {
            previously_launched: true,
            antigravity_adapter: true,
        },
        &[],
    )
    .await;
    let run = f.service.store.run(&f.id).await.unwrap();
    let saved = f.checkpoint.snapshot().await;
    assert!(run["sessionId"].is_null());
    assert_eq!(run["resumeAvailable"], false);
    assert!(saved.antigravity_paid_turn.is_none());
    assert!(saved.antigravity_replay_refused(Some("old-input")));
}

#[tokio::test]
async fn interrupted_antigravity_retry_durably_requires_a_new_message() {
    let mut f = Fixture::new().await;
    f.checkpoint
        .update(|saved| {
            saved.launched_turn = Some("old-message".into());
        })
        .await
        .unwrap();
    let failure = Output::new(false, json!({
        "type": "turn.failed",
        "error": {
            "code": "antigravity_retry_unconfirmed",
            "message": "Antigravity was interrupted during an automatic retry. Send a new message to continue.",
            "requiresFreshInput": true,
        },
    }).to_string());
    record(
        &f.service,
        &failure,
        &f.checkpoint,
        Attempt {
            antigravity_adapter: true,
            ..Attempt::default()
        },
        &[],
        &mut f.log_total,
        &mut f.activity,
    )
    .await
    .unwrap();
    let saved = RunCheckpoint::load(&f.service.store, &f.id)
        .await
        .unwrap()
        .unwrap();
    assert!(saved.antigravity_replay_refused(Some("old-message")));
    assert!(!saved.antigravity_replay_refused(Some("new-message")));
    assert_eq!(
        f.service.store.run(&f.id).await.unwrap()["resumeAvailable"],
        false
    );
}

#[tokio::test]
async fn failed_event_publication_rolls_back_the_checkpoint_and_does_not_notify() {
    let mut fixture = Fixture::new().await;
    let before = fixture.service.store.revision();
    fixture.service.store.write(|db| {
        db.0.execute_batch("CREATE TRIGGER reject_event BEFORE INSERT ON events BEGIN SELECT RAISE(ABORT,'fixture publication failure'); END;")?;
        Ok(())
    }).await.unwrap();
    let output = Output::new(
        false,
        json!({"type":"turn.completed","usage":{"input_tokens":42}}).to_string(),
    );
    let result = record(
        &fixture.service,
        &output,
        &fixture.checkpoint,
        Attempt::default(),
        &[],
        &mut fixture.log_total,
        &mut fixture.activity,
    )
    .await;
    assert!(result.is_err());
    assert_eq!(fixture.service.store.revision(), before);
    assert!(!fixture.checkpoint.snapshot().await.completed());
    assert!(
        RunCheckpoint::load(&fixture.service.store, &fixture.id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(fixture.service.store.run(&fixture.id).await.unwrap()["usage"].is_null());
    fixture
        .service
        .store
        .write(|db| {
            db.0.execute_batch("DROP TRIGGER reject_event")?;
            Ok(())
        })
        .await
        .unwrap();
    fixture.output(output).await;
    assert!(fixture.checkpoint.snapshot().await.completed());
    assert!(
        RunCheckpoint::load(&fixture.service.store, &fixture.id)
            .await
            .unwrap()
            .unwrap()
            .completed()
    );
    assert_eq!(
        fixture.service.store.run(&fixture.id).await.unwrap()["usage"]["input_tokens"],
        42
    );
}

#[tokio::test]
async fn unknown_engine_events_remain_redacted_data_without_changing_checkpoint_state() {
    let mut fixture = Fixture::new().await;
    fixture
        .event(json!({"type":"engine.future","payload":{"token":"sensitive-tool-credential"}}))
        .await;
    let id = fixture.id.clone();
    let events = fixture
        .service
        .store
        .read(move |db| db.event_page(&id, 0, 100))
        .await
        .unwrap();
    let event = events
        .iter()
        .find(|event| matches!(&event.kind, EventKind::External(kind) if kind == "engine.future"))
        .unwrap();
    let encoded = serde_json::to_string(event).unwrap();
    assert!(!encoded.contains("sensitive-tool-credential"));
    assert!(encoded.contains("[redacted]"));
    assert!(!fixture.checkpoint.snapshot().await.completed());
}

#[tokio::test]
async fn display_redaction_cannot_change_engine_lifecycle_or_session_identity() {
    let mut fixture = Fixture::new().await;
    let frames = [
        json!({"type":"thread.started","thread_id":"session-original"}),
        json!({"type":"context.usage","usage":{"contextTokens":400,"contextWindow":200000}}),
        json!({"type":"item.completed","item":{"id":"reply","type":"agent_message","text":"session private text"}}),
        json!({"type":"turn.completed","usage":{"input_tokens":42}}),
    ];
    for frame in frames {
        fixture
            .record_event(
                frame,
                Attempt::default(),
                &["completed".into(), "text".into(), "session".into()],
            )
            .await;
    }
    let run = fixture.service.store.run(&fixture.id).await.unwrap();
    assert_eq!(run["sessionId"], "session-original");
    assert_eq!(run["contextUsage"]["contextTokens"], 400);
    assert_eq!(run["usage"]["input_tokens"], 42);
    let saved = RunCheckpoint::load(&fixture.service.store, &fixture.id)
        .await
        .unwrap()
        .unwrap();
    assert!(saved.completed());
    assert_eq!(saved.last_message(), "[redacted] private [redacted]");
    let events = fixture.raw_events(100).await;
    let session = events
        .iter()
        .find(|event| event["payload"]["thread_id"].is_string())
        .unwrap();
    assert_eq!(session["payload"]["thread_id"], "[redacted]-original");
    assert!(
        events
            .iter()
            .any(|event| event["payload"]["type"] == "turn.[redacted]")
    );
}

#[tokio::test]
async fn durable_progress_is_atomic_bound_and_survives_restart_without_a_fresh_clock() {
    use crate::worker::progress::Phase;

    let mut fixture = Fixture::new().await;
    fixture.bind_progress().await;
    fixture
        .output(Output::new(true, "diagnostic only".into()))
        .await;
    let saved = RunCheckpoint::load(&fixture.service.store, &fixture.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.progress.unwrap().advanced_at, None);
    fixture.service.store.write(|db| {
        db.0.execute_batch("CREATE TRIGGER reject_progress_event BEFORE INSERT ON events BEGIN SELECT RAISE(ABORT,'fixture'); END;")?;
        Ok(())
    }).await.unwrap();
    let result = record(
        &fixture.service,
        &Output::new(false, json!({"type":"turn.started"}).to_string()),
        &fixture.checkpoint,
        Attempt::default(),
        &[],
        &mut fixture.log_total,
        &mut fixture.activity,
    )
    .await;
    assert!(result.is_err());
    assert_eq!(
        fixture
            .checkpoint
            .snapshot()
            .await
            .progress
            .unwrap()
            .advanced_at,
        None
    );
    assert_eq!(
        RunCheckpoint::load(&fixture.service.store, &fixture.id)
            .await
            .unwrap()
            .unwrap()
            .progress
            .unwrap()
            .advanced_at,
        None
    );
    fixture
        .service
        .store
        .write(|db| {
            db.0.execute_batch("DROP TRIGGER reject_progress_event;")?;
            Ok(())
        })
        .await
        .unwrap();
    fixture.event(json!({"type":"turn.started"})).await;
    let item = json!({"type":"item.updated","item":{"id":"stable","type":"mcp_tool_call","status":"completed","result":"stable-private"}});
    fixture.event(item.clone()).await;
    fixture
        .checkpoint
        .update(|saved| saved.progress.as_mut().unwrap().advanced_at = Some(2))
        .await
        .unwrap();
    fixture
        .record_event(item, Attempt::default(), &["stable-private".into()])
        .await;
    let coverage = fixture.checkpoint.snapshot().await.progress.unwrap();
    assert!(
        !coverage.complete,
        "redaction-only changes cannot certify new work"
    );
    assert_eq!(coverage.advanced_at, Some(2));
    fixture.event(json!({"type":"turn.completed"})).await;
    let saved = RunCheckpoint::load(&fixture.service.store, &fixture.id)
        .await
        .unwrap()
        .unwrap();
    let phase_at = saved.progress.as_ref().unwrap().phase_at;
    assert_eq!(saved.progress.as_ref().unwrap().phase, Phase::Finalizing);
    let restarted = Checkpoint::new(fixture.service.store.clone(), fixture.id.clone(), saved);
    restarted
        .update(|saved| saved.completed = Some(false))
        .await
        .unwrap();
    record(&fixture.service, &Output::new(false, json!({"type":"item.updated","item":{"id":"late","type":"agent_message","text":"late snapshot"}}).to_string()), &restarted, Attempt::default(), &[], &mut fixture.log_total, &mut fixture.activity).await.unwrap();
    restarted.persist().await.unwrap();
    record(
        &fixture.service,
        &Output::new(
            false,
            json!({"type":"runner.finalized","attemptId":"wrong-attempt","physicalFinalized":true})
                .to_string(),
        ),
        &restarted,
        Attempt::default(),
        &[],
        &mut fixture.log_total,
        &mut fixture.activity,
    )
    .await
    .unwrap();
    assert!(
        restarted
            .snapshot()
            .await
            .progress
            .unwrap()
            .finalized_at
            .is_none()
    );
    record(&fixture.service, &Output::new(false, json!({"type":"runner.finalized","attemptId":"progress-attempt","physicalFinalized":true}).to_string()), &restarted, Attempt::default(), &[], &mut fixture.log_total, &mut fixture.activity).await.unwrap();
    let mut saved = RunCheckpoint::load(&fixture.service.store, &fixture.id)
        .await
        .unwrap()
        .unwrap();
    assert!(saved.progress.as_ref().unwrap().finalized_at.is_some());
    assert_eq!(saved.progress.as_ref().unwrap().phase, Phase::Finalizing);
    assert_eq!(saved.progress.as_ref().unwrap().phase_at, phase_at);
    saved.runner_id = Some(Some("replacement".into()));
    saved
        .store(&fixture.service.store, &fixture.id)
        .await
        .unwrap();
    let stale = record(
        &fixture.service,
        &Output::new(false, json!({"type":"turn.started"}).to_string()),
        &restarted,
        Attempt::default(),
        &[],
        &mut fixture.log_total,
        &mut fixture.activity,
    )
    .await;
    assert!(
        stale.is_err(),
        "old execution output must not advance replacement progress"
    );
}

#[tokio::test]
async fn malformed_or_truncated_stdout_retains_monitoring_gap_without_changing_control_policy() {
    let malformed = "{malformed".to_owned();
    let oversized = json!({
        // Conversation frames are retained intact; this unknown technical frame
        // still exercises the raw line budget and an incomplete JSON record.
        "type": "unknown.diagnostic",
        "item": {
            "id": "message",
            "type": "agent_message",
            "text": "x".repeat(LINE_LIMIT),
        },
    })
    .to_string();
    for raw in [malformed, oversized] {
        let mut fixture = Fixture::new().await;
        fixture.bind_progress().await;
        fixture.output(Output::new(false, " \t ".into())).await;
        fixture
            .output(Output::new(true, "diagnostic only".into()))
            .await;
        assert!(
            fixture
                .checkpoint
                .snapshot()
                .await
                .progress
                .as_ref()
                .unwrap()
                .complete
        );
        assert_ne!(
            fixture.checkpoint.snapshot().await.output_interrupted,
            Some(true)
        );

        fixture.output(Output::line(raw.as_bytes(), &[])).await;
        assert!(
            !fixture
                .checkpoint
                .snapshot()
                .await
                .progress
                .as_ref()
                .unwrap()
                .complete
        );
        let saved = RunCheckpoint::load(&fixture.service.store, &fixture.id)
            .await
            .unwrap()
            .unwrap();
        assert!(!saved.progress.as_ref().unwrap().complete);
        assert_ne!(saved.output_interrupted, Some(true));

        // Only an explicit trusted relay marker changes the existing control flag.
        fixture
            .event(json!({ "type": "runner.output_interrupted" }))
            .await;
        fixture
            .event(json!({ "type": "runner.output_interrupted" }))
            .await;
        assert_eq!(
            fixture.checkpoint.snapshot().await.output_interrupted,
            Some(true)
        );
        let id = fixture.id.clone();
        let gaps = fixture
            .service
            .store
            .read(move |db| {
                Ok(db
                    .events_fixture(&id, 0, 100)?
                    .iter()
                    .filter(|event| {
                        event["text"]
                            == "Execution output was interrupted; some activity may be missing."
                    })
                    .count())
            })
            .await
            .unwrap();
        assert_eq!(gaps, 1);
    }
}

#[tokio::test]
async fn unsupported_json_degrades_coverage_even_after_log_budget_is_spent() {
    for event in [
        json!({}),
        json!({ "type": "item.started" }),
        json!({ "type": "item.updated", "item": null }),
        json!({ "type": "item.completed", "item": [] }),
        json!({ "type":"item.updated", "item":{"id":"stable","type":"agent_message","text":{"duration_ms":2}} }),
        json!({ "type":"item.updated", "item":{"id":"stable","type":"agent_message","text":"stable","status":{"duration_ms":2}} }),
        json!({ "type":"item.updated", "item":{"id":"stable","type":"agent_message","text":"stable","parent_id":{"duration_ms":2}} }),
        json!({ "type":"item.updated", "item":{"id":"web","type":"web_search","action":{"type":"search","query":{"duration_ms":2}}} }),
        json!({ "type":"item.updated", "item":{"id":"web","type":"web_search","action":{"type":"open_page","url":{"duration_ms":2}}} }),
        json!({ "type":"item.updated", "item":{"id":"web","type":"web_search","action":{"type":"find_in_page","url":"https://example.test","pattern":{"duration_ms":2}}} }),
        json!({ "type":"item.updated", "item":{"id":"web","type":"web_search","action":{"type":"search","query":"unchanged"},"results":[{"duration_ms":2}]} }),
        json!({ "type": "future.provider_wait" }),
        json!({ "type": "item.delta", "item": { "id": "future", "type": "agent_message" } }),
    ] {
        let mut fixture = Fixture::new().await;
        fixture.bind_progress().await;
        fixture.event(json!({ "type": "turn.started" })).await;
        let advanced_at = fixture
            .checkpoint
            .snapshot()
            .await
            .progress
            .as_ref()
            .unwrap()
            .advanced_at;
        fixture.log_total = LOG_BUDGET;
        fixture.event(event).await;
        let saved = RunCheckpoint::load(&fixture.service.store, &fixture.id)
            .await
            .unwrap()
            .unwrap();
        assert!(!saved.progress.as_ref().unwrap().complete);
        assert_eq!(saved.progress.as_ref().unwrap().advanced_at, advanced_at);
        assert_ne!(saved.output_interrupted, Some(true));
    }
}

#[tokio::test]
async fn normal_native_certificate_framing_does_not_report_lost_output() {
    let mut fixture = Fixture::new().await;
    fixture.bind_progress().await;
    let stream = concat!(
        "{\"type\":\"turn.completed\"}\n",
        "\n{\"type\":\"runner.finalized\",\"attemptId\":\"progress-attempt\",\"physicalFinalized\":true}\n"
    );
    let (send, mut receive) = mpsc::channel(8);
    read_output(stream.as_bytes(), false, send, Vec::new()).await;
    while let Some(output) = receive.recv().await {
        fixture.output(output).await;
    }
    let saved = RunCheckpoint::load(&fixture.service.store, &fixture.id)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(saved.output_interrupted, Some(true));
    assert!(saved.progress.as_ref().unwrap().complete);
    assert!(saved.progress.as_ref().unwrap().finalized_at.is_some());
}

#[tokio::test]
async fn codex_receipt_hint_requires_the_exact_durable_delivery_set() {
    let mut fixture = Fixture::new().await;
    let chat = fixture.id.clone();
    let ids = ["first", "steered"];
    let digest = blake3::hash(&serde_json::to_vec(&ids).unwrap())
        .to_hex()
        .to_string();
    let hint = json!({
        "type": "chat.codex.receipts",
        "receipts": {
            "threadId": "thread",
            "turnsDigest": "turns",
            "revision": "revision",
            "digest": digest,
        },
    });
    for (status, large, usable) in [
        ("sending", false, false),
        ("delivered", true, false),
        ("delivered", false, true),
    ] {
        fixture.event(hint.clone()).await;
        let id = chat.clone();
        fixture
            .service
            .store
            .transaction(move |db| {
                for message in ids {
                    db.put_message(&json!({
                        "id": message,
                        "chatId": id,
                        "text": "test",
                        "status": if message == "first" { "delivered" } else { status },
                        "createdAt": 1,
                    }))?;
                }
                Ok(())
            })
            .await
            .unwrap();
        let mut plan = json!({
            "chat": {
                "provider": "codex",
                "sessionId": "thread",
                "execution": { "recovery": false },
            },
        });
        if large {
            plan["prompt"] = "x".repeat(1_985_000).into();
        }
        let service = &fixture.service;
        let receipts = service
            .worker
            .take_codex_receipts(&service.store, &chat, &plan["chat"], &plan)
            .await;
        assert_eq!(receipts.is_some(), usable);
        assert!(
            !service
                .worker
                .codex_receipts
                .lock()
                .await
                .contains_key(&chat)
        );
        if usable {
            assert_eq!(receipts.unwrap()["ids"], json!(ids));
        }
    }
}

#[tokio::test]
async fn comparison_records_speed_fallback_and_uncertainty_after_delivery() {
    let mut fixture = Fixture::new().await;
    let key = crate::delegation::comparison::trial_key(&fixture.id);
    fixture
        .service
        .store
        .set(
            &key,
            json!({
                "provider": "codex",
                "delivery": "selected",
            }),
            None,
        )
        .await
        .unwrap();
    for (message, speed, expected) in [
        ("selected", json!({"applied":"standard"}), "standard"),
        ("selected", json!({"unconfirmed":true}), "unconfirmed"),
        ("selected", json!({"confirmed":true}), "priority"),
        ("earlier", json!({"applied":"standard"}), "priority"),
    ] {
        let mut speed = speed;
        speed["requested"] = "priority".into();
        fixture
            .event(json!({
                "type": "turn.speed",
                "messageId": message,
                "speed": speed,
            }))
            .await;
        assert_eq!(
            fixture.service.store.kv(&key).await.unwrap().unwrap()["speed"],
            expected
        );
    }
}
