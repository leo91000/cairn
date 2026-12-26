use crate::account_fixture::AccountFixtures;

use super::*;
use crate::agent_fixture::AgentFixture;
use std::{future::Future, task::Poll};

fn background(run: Value, state: ExecutionState) -> QueuedRun {
    let turn = crate::admission_priority::Claims::background().turn;
    QueuedRun { state, run, turn }
}

#[test]
fn waiting_native_cleanup_gets_the_next_available_observer() {
    let mut observers = DeferredCleanupObservers::default();
    let eligible = || {
        (0..=MAX_DEFERRED_CLEANUP_OBSERVERS)
            .map(|index| {
                (
                    CleanupObservation {
                        run_id: index.to_string(),
                        attempt: format!("attempt-{index}"),
                    },
                    RunCheckpoint::default(),
                )
            })
            .collect()
    };
    let first = observers.admit(eligible());
    assert_eq!(first.len(), MAX_DEFERRED_CLEANUP_OBSERVERS);
    assert!(observers.admit(eligible()).is_empty());

    // The first run became inconclusive, but it has already had a probe.
    observers.in_flight.remove(&first[0].0);
    let next = observers.admit(eligible());
    assert_eq!(next.len(), 1);
    assert_eq!(next[0].0.run_id, MAX_DEFERRED_CLEANUP_OBSERVERS.to_string());

    observers.in_flight.remove(&next[0].0);
    let retried = observers.admit(eligible());
    assert_eq!(retried.len(), 1);
    assert_eq!(retried[0].0, first[0].0);
}

#[test]
fn a_replacement_attempt_can_observe_while_the_old_attempt_is_in_flight() {
    let mut observers = DeferredCleanupObservers::default();
    let old = CleanupObservation {
        run_id: "same-run".into(),
        attempt: "old-attempt".into(),
    };
    let new = CleanupObservation {
        attempt: "new-attempt".into(),
        ..old.clone()
    };
    assert_eq!(
        observers.admit(vec![(old.clone(), RunCheckpoint::default())])[0].0,
        old
    );
    assert_eq!(
        observers.admit(vec![(new.clone(), RunCheckpoint::default())])[0].0,
        new
    );
    assert_eq!(observers.in_flight.len(), 2);
}

async fn fixture() -> (
    tempfile::TempDir,
    Arc<Service>,
    String,
    String,
    std::path::PathBuf,
) {
    fixture_with_runner(String::new()).await
}

async fn fixture_with_runner(
    runner_url: String,
) -> (
    tempfile::TempDir,
    Arc<Service>,
    String,
    String,
    std::path::PathBuf,
) {
    fixture_with_urls("http://localhost:4310".into(), runner_url).await
}

async fn fixture_with_urls(
    public_url: String,
    runner_url: String,
) -> (
    tempfile::TempDir,
    Arc<Service>,
    String,
    String,
    std::path::PathBuf,
) {
    let root = tempfile::tempdir().unwrap();
    let service = Service::new(crate::config::Config {
        public_url,
        runner_url,
        ..crate::config::Config::for_test(root.path())
    })
    .await
    .unwrap();
    let chat = service.chat_create(json!({})).await.unwrap();
    let chat_id = text(&chat, "id").to_owned();
    let run_id = chat_id.clone();
    service.store.transaction({
        let run_id = run_id.clone();
        move |db| {
            let run = json!({
                "chatId": run_id,
                "status": RunStatus::Queued,
                "snapshot": { "agent": { "id": crate::config::MAIN_AGENT_ID, "provider": "codex" } },
            });
            db.add_run_fixture(&run)?;
            Ok(())
        }
    }).await.unwrap();
    let workspace = service.config.data_dir.join("runs").join(&run_id);
    tokio::fs::create_dir_all(&workspace).await.unwrap();
    tokio::fs::write(workspace.join("work.txt"), "Private work")
        .await
        .unwrap();

    (root, service, chat_id, run_id, workspace)
}

#[tokio::test]
async fn disk_wait_keeps_a_measurement_through_candidate_checks_and_native_recovery() {
    use super::super::checkpoint::NativeResume;
    use crate::node_fixture::DbNodeFixture;
    use crate::nodes::disk_capacity::NATIVE_DISK_RETIRING_MESSAGE;

    let (_root, service, id, _, _) = fixture().await;
    let prefix = "No authorized node has a free execution slot and enough shared headroom.";
    let measured = format!(
        "{prefix} Titan needs 2.15 GB more disk space (staging reserve); Vega is measuring disk capacity"
    );
    let checking =
        format!("{prefix}\nVega is measuring disk capacity;\nTitan is measuring disk capacity");
    let decorated = "No authorized node can take this work while Titan measures disk space in inactive environments. Selected node: Titan.";
    let pending = format!(
        "{prefix}\nTitan is awaiting a fresh capacity measurement after refusing preparation. The existing environment is preserved."
    );
    for detail in [measured.as_str(), &checking, decorated, &pending] {
        let state = service.store.run_state(&id).await.unwrap();
        report_capacity_wait(&service, &state, detail, Vec::new())
            .await
            .unwrap();
        let wait = &service.store.run(&id).await.unwrap()["diskWait"];
        assert_eq!(wait["nodeName"], "Titan");
        assert_eq!(wait["shortfallGb"], "2.15");
    }

    service.store.transaction(move |db| {
        let node = crate::config::id();
        db.put_node_fixture(&json!({ "id": node, "name": "Titan" }))?;
        db.change_run(&id, crate::runs::RunChanges {
            recovery_pending: Some(true),
            ..Default::default()
        })?;
        let mut saved = RunCheckpoint::fresh(None);
        saved.node_id = Some(Some(node.clone()));
        saved.start_rejected = Some(true);
        saved.native_preparation_refused_at = Some(now());
        saved.native_resume = Some(NativeResume::Preparing { deadline: now() + 60_000 });
        saved.last_error = Some(Some(format!("No authorized node can accept this execution right now. {NATIVE_DISK_RETIRING_MESSAGE}")));
        saved.store_in(db, &id)?;
        assert!(!finish_recovery(db, &id, Some(&saved))?);
        let run = db.run(&id)?.unwrap();
        assert_eq!(run["recoveryPending"], false);
        assert_eq!(run["diskWait"]["shortfallGb"], "2.15");

        // A later refusal before binding the replacement still has the old
        // controller error, but its new placement report is already durable.
        saved.capacity_retry_at = Some(now() + 30_000);
        saved.last_error = Some(Some("No authorized node can accept this execution right now. The native execution slot is occupied.".into()));
        db.change_run(&id, crate::runs::RunChanges {
            recovery_pending: Some(true),
            ..Default::default()
        })?;
        let detail = format!("{prefix}\nTitan needs 1.25 GB more disk space (staging reserve). The existing environment is preserved.");
        report_capacity_wait_in(db, &id, &detail, vec![node])?;
        assert!(!finish_recovery(db, &id, Some(&saved))?);
        assert_eq!(db.run(&id)?.unwrap()["diskWait"]["shortfallGb"], "1.25");
        Ok(())
    }).await.unwrap();
}

#[test]
fn disk_wait_preserves_an_unquantified_shortage_until_a_new_measurement() {
    use super::super::disk_wait::{capacity_update, disk_wait};
    use crate::nodes::disk_capacity::NATIVE_PREPARATION_HEADROOM;

    let ids = vec![crate::config::id()];
    let prefix = "No authorized node has a free execution slot and enough shared headroom.";
    let mut previous = format!(
        "{CAPACITY_WAIT_REASON} No authorized node can accept this execution right now. {NATIVE_PREPARATION_HEADROOM} Selected node: Titan."
    );
    for stage in [
        "is awaiting a fresh capacity measurement after refusing preparation",
        "is measuring disk capacity",
    ] {
        let detail = format!("{prefix}\nTitan {stage}. The existing environment is preserved.");
        let (reason, _) = capacity_update(Some(&previous), &ids, &detail, ids.clone());
        let wait = disk_wait(&reason).unwrap();
        assert!(!wait.checking);
        assert!(wait.shortfall_gb.is_none());
        previous = reason;
    }
    let measured = format!(
        "{prefix}\nTitan needs 2.15 GB more disk space (pool quota). The existing environment is preserved."
    );
    let (reason, _) = capacity_update(Some(&previous), &ids, &measured, ids.clone());
    assert_eq!(
        disk_wait(&reason).unwrap().shortfall_gb.as_deref(),
        Some("2.15")
    );
}

#[test]
fn disk_wait_retains_the_same_nodes_shortfall_after_an_unquantified_507() {
    use super::super::disk_wait::{capacity_update, disk_wait};
    use crate::nodes::disk_capacity::NATIVE_PREPARATION_HEADROOM;

    let ids = vec![crate::config::id()];
    let measured = "Waiting for capacity. No authorized node has a free execution slot and enough shared headroom.\nTitan needs 2.15 GB more disk space (staging reserve). The existing environment is preserved.";
    let refusal = format!(
        "No authorized node can accept this execution right now. Execution controller rejected startup (HTTP 507 Insufficient Storage). {NATIVE_PREPARATION_HEADROOM} Selected node: Titan."
    );
    let pending = "No authorized node has a free execution slot and enough shared headroom.\nTitan is awaiting a fresh capacity measurement after refusing preparation. The existing environment is preserved.";

    let mut previous = measured.to_owned();
    for detail in [refusal.as_str(), pending] {
        let (reason, current) = capacity_update(Some(&previous), &ids, detail, ids.clone());
        let wait = disk_wait(&reason).unwrap();
        assert_eq!(current, ids);
        assert_eq!(wait.shortfall_gb.as_deref(), Some("2.15"));
        assert!(!wait.checking);
        previous = reason;
    }

    let (other, _) = capacity_update(Some(measured), &ids, &refusal, vec![crate::config::id()]);
    assert!(disk_wait(&other).unwrap().shortfall_gb.is_none());
}

#[test]
fn disk_wait_does_not_read_a_slot_refusals_node_name_as_a_diagnosis() {
    let slot = format!(
        "{CAPACITY_WAIT_REASON} No authorized node has a free execution slot and enough shared headroom.\nTitan needs 2.15 GB more disk space has 0 free slots. The existing environment is preserved."
    );
    let controller = format!(
        "{CAPACITY_WAIT_REASON} No authorized node can accept this execution right now. The native execution slot is occupied. Selected node: {}.",
        crate::nodes::disk_capacity::NATIVE_PREPARATION_HEADROOM
    );
    for reason in [slot, controller] {
        assert!(super::super::disk_wait(&reason).is_none());
    }
}

#[tokio::test]
async fn disk_wait_follows_identity_through_renames_and_duplicate_names() {
    let (_root, service, id, _, _) = fixture().await;
    let a = crate::config::id();
    let b = crate::config::id();
    let prefix = "No authorized node has a free execution slot and enough shared headroom.";
    let report = |nodes: &str| format!("{prefix}\n{nodes}. The existing environment is preserved.");
    for (detail, ids, expected_name, expected_gb) in [
        (
            report("Titan needs 2.15 GB more disk space (staging reserve)"),
            vec![a.clone()],
            "Titan",
            Some("2.15"),
        ),
        (
            report("Atlas is measuring disk capacity"),
            vec![a.clone()],
            "Atlas",
            Some("2.15"),
        ),
        (
            report(
                "Atlas needs 1.50 GB more disk space (pool quota);\nAtlas is measuring disk capacity",
            ),
            vec![b.clone(), a.clone()],
            "Atlas",
            Some("2.15"),
        ),
        (
            report("Atlas is measuring disk capacity"),
            vec![b.clone()],
            "Atlas",
            Some("1.50"),
        ),
        (
            report("Atlas is measuring disk capacity"),
            vec![a.clone()],
            "Atlas",
            None,
        ),
    ] {
        let state = service.store.run_state(&id).await.unwrap();
        report_capacity_wait(&service, &state, &detail, ids)
            .await
            .unwrap();
        let run = service.store.run(&id).await.unwrap();
        assert!(run.get("capacityNodes").is_none());
        assert!(!run.to_string().contains(&a) && !run.to_string().contains(&b));
        assert_eq!(run["diskWait"]["nodeName"], expected_name);
        assert_eq!(run["diskWait"]["shortfallGb"].as_str(), expected_gb);
    }
    let waits = async |node: &str| {
        let node = node.to_owned();
        let wait = service
            .store
            .transaction(move |db| db.start_waits_for_disk(&node));
        wait.await.unwrap()
    };
    assert!(waits(&a).await && !waits(&crate::config::id()).await);
    service
        .store
        .change_run(
            &id,
            crate::runs::RunChanges {
                account_wait_reason: Some(None),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(
        service
            .store
            .run_record(&id)
            .await
            .unwrap()
            .capacity_nodes()
            .is_empty()
    );
    assert!(!waits(&a).await);
}

#[test]
fn disk_wait_keeps_the_same_candidate_across_heartbeat_reordering() {
    use super::super::disk_wait::{capacity_reason, disk_wait};
    let report = |first: &str, second: &str| {
        format!(
            "No authorized node has a free execution slot and enough shared headroom.\n{first};\n{second}. The existing environment is preserved."
        )
    };
    let a = "Titan needs 2.15 GB more disk space (staging reserve)";
    let b = "Vega needs 1.50 GB more disk space (pool quota)";
    let initial = capacity_reason(None, &report(a, b));
    let reordered = capacity_reason(Some(&initial), &report(b, a));
    assert_eq!(initial, reordered);
    let checking = report("Titan is measuring disk capacity", "Vega has 0 free slots");
    let partial = capacity_reason(
        Some(&reordered),
        &report("Titan is measuring disk capacity", b),
    );
    let rechecked = capacity_reason(Some(&partial), &checking);
    assert_eq!(
        disk_wait(&rechecked).unwrap().shortfall_gb.as_deref(),
        Some("2.15")
    );
    assert!(rechecked.contains("Vega has 0 free slots"));
    assert!(!rechecked.contains("1.50 GB"));
    let other = capacity_reason(
        Some(&partial),
        &report("Titan has 0 free slots", "Vega is measuring disk capacity"),
    );
    assert_eq!(
        disk_wait(&other).unwrap().shortfall_gb.as_deref(),
        Some("1.50")
    );
    assert!(!other.contains("2.15 GB"));

    let updated = report(b, "Titan needs 1.25 GB more disk space (staging reserve)");
    let reason = capacity_reason(Some(&initial), &updated);
    let current = disk_wait(&reason).unwrap();
    assert_eq!(current.node_name.as_deref(), Some("Titan"));
    assert_eq!(current.shortfall_gb.as_deref(), Some("1.25"));

    let replaced = capacity_reason(Some(&reason), &report(b, "Titan has 0 free slots"));
    assert_eq!(
        disk_wait(&replaced).unwrap().node_name.as_deref(),
        Some("Vega")
    );
}

#[test]
fn disk_wait_keeps_the_refusing_node_while_other_candidates_are_busy() {
    use super::super::disk_wait::capacity_reason;
    use crate::nodes::disk_capacity::{
        NATIVE_DISK_RETIRING_MESSAGE, NATIVE_SLOT_OCCUPIED, NATIVE_WORKSPACE_BUSY_MESSAGE,
    };

    let pending = "Titan is awaiting a fresh capacity measurement after refusing preparation";
    let busy = "Vega has 0 free slots";
    let prefix = "No authorized node has a free execution slot and enough shared headroom.";
    for cause in [
        NATIVE_DISK_RETIRING_MESSAGE,
        NATIVE_SLOT_OCCUPIED,
        NATIVE_WORKSPACE_BUSY_MESSAGE,
    ] {
        let previous = format!(
            "{CAPACITY_WAIT_REASON} No authorized node can accept this execution right now. {cause} Selected node: Titan."
        );
        for nodes in [[pending, busy], [busy, pending]] {
            let detail = format!(
                "{prefix}\n{}. The existing environment is preserved.",
                nodes.join(";\n")
            );
            let reason = capacity_reason(Some(&previous), &detail);
            let wait = super::super::disk_wait(&reason);
            if cause == NATIVE_DISK_RETIRING_MESSAGE {
                let wait = wait.unwrap();
                assert_eq!(wait.node_name.as_deref(), Some("Titan"));
                assert!(wait.checking);
                assert!(wait.shortfall_gb.is_none());
                assert!(reason.contains(busy));
            } else {
                assert_eq!(reason, previous);
                assert!(wait.is_none());
            }
        }
        let measured = format!(
            "{prefix}\n{pending};\nVega needs 1.50 GB more disk space (pool quota). The existing environment is preserved."
        );
        let updated = capacity_reason(Some(&previous), &measured);
        assert_eq!(
            super::super::disk_wait(&updated)
                .unwrap()
                .node_name
                .as_deref(),
            Some("Vega")
        );
    }
}

#[test]
fn disk_wait_does_not_replace_a_slot_or_workspace_refusal_with_a_disk_check() {
    use crate::nodes::disk_capacity::{NATIVE_SLOT_OCCUPIED, NATIVE_WORKSPACE_BUSY_MESSAGE};
    let pending = "No authorized node has a free execution slot and enough shared headroom.\nTitan is awaiting a fresh capacity measurement after refusing preparation. The existing environment is preserved.";
    for cause in [NATIVE_SLOT_OCCUPIED, NATIVE_WORKSPACE_BUSY_MESSAGE] {
        let previous = format!(
            "{CAPACITY_WAIT_REASON} No authorized node can accept this execution right now. {cause} Selected node: Titan."
        );
        let reason = super::super::disk_wait::capacity_reason(Some(&previous), pending);
        assert_eq!(reason, previous);
        assert!(super::super::disk_wait(&reason).is_none());
    }
}

#[tokio::test]
async fn vm_refusal_identifies_the_node_and_rechecks_after_a_heartbeat() {
    use crate::node_fixture::DbNodeFixture;

    let (_root, service, id, _, _) = fixture().await;
    service
        .store
        .transaction(move |db| {
            let node = crate::config::id();
            let refused = now() - 1000;
            let mut saved = RunCheckpoint::fresh(None);
            saved.node_id = Some(Some(node.clone()));
            saved.capacity_retry_at =
                Some(refused + super::super::execution::CONTROLLER_CAPACITY_RETRY_MS);
            saved.store_in(db, &id)?;
            for seen in [refused, refused + 1] {
                db.put_node_fixture(&json!({"id": node, "name": "VM", "lastSeen": seen}))?;
                let detail = controller_wait_detail(
                    db,
                    &saved,
                    &crate::runner::vm_disk_wait_error().message,
                )?;
                report_capacity_wait_in(db, &id, &detail, vec![node.clone()])?;
                let run = db.run(&id)?.unwrap();
                assert_eq!(run["diskWait"]["nodeName"], "VM");
                assert_eq!(run["diskWait"]["checking"], false);
                assert_eq!(eligible_run(db, &id)?, seen > refused);
            }
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn disk_wait_rechecks_on_a_new_report_only_after_a_disk_refusal() {
    use crate::node_fixture::DbNodeFixture;

    let (_root, service, id, _, _) = fixture().await;
    service.store.transaction(move |db| {
        let node = crate::config::id();
        let refused = now() - 1000;
        let mut saved = RunCheckpoint::fresh(None);
        saved.node_id = Some(Some(node.clone()));
        saved.native_preparation_refused_at = Some(refused);
        saved.capacity_retry_at = Some(refused + super::super::execution::CONTROLLER_CAPACITY_RETRY_MS);
        saved.store_in(db, &id)?;
        let reason = format!("{CAPACITY_WAIT_REASON} No authorized node can take this work while Titan measures disk space in inactive environments.");
        db.change_run(&id, crate::runs::RunChanges {
            account_wait_reason: Some(Some(reason)),
            ..Default::default()
        })?;

        for captured in [refused, refused + 1] {
            db.put_node_fixture(&json!({
                "id": node,
                "capabilities": { "backend": "native" },
                "diskCapacity": {
                    "capturedAt": captured,
                    "freeBytes": 1024,
                    "usedBytes": 2048,
                    "ownedBytes": {},
                    "retainedBytes": {},
                    "requests": []
                }
            }))?;
            assert_eq!(eligible_run(db, &id)?, captured > refused);
        }

        // An incomplete observation after staging retains a checking-only
        // placement report. A healthy report can still wake the same node.
        let checking = "No authorized node has a free execution slot and enough shared headroom.\nTitan is measuring its staging reserve. The existing environment is preserved.";
        report_capacity_wait_in(db, &id, checking, vec![node.clone()])?;
        assert!(eligible_run(db, &id)?);

        // The first measured seed can be rejected before any runner binds.
        saved.node_id = None;
        saved.native_preparation_refused_at = None;
        saved.store_in(db, &id)?;
        let busy = crate::config::id();
        let report = "No authorized node has a free execution slot and enough shared headroom.\nOther has 0 free slots;\nTitan needs 2.15 GB more disk space (pool quota). The existing environment is preserved.";
        report_capacity_wait_in(db, &id, report, vec![node.clone(), busy.clone()])?;
        assert!(!eligible_run(db, &id)?);
        report_capacity_wait_in(db, &id, report, vec![busy, node.clone()])?;
        assert!(eligible_run(db, &id)?);

        let first = saved.capacity_retry_at;
        for delay in [super::super::execution::CONTROLLER_CAPACITY_RETRY_MS, super::super::execution::MEASUREMENT_RETRY_MS] {
            saved.capacity_retry_at = Some(now() + delay);
            saved.store_in(db, &id)?;
            assert!(!eligible_run(db, &id)?);
        }
        saved.capacity_retry_at = first;
        saved.store_in(db, &id)?;

        db.change_run(&id, crate::runs::RunChanges {
            account_wait_reason: Some(Some("Waiting for capacity. All slots occupied.".into())),
            ..Default::default()
        })?;
        assert!(!eligible_run(db, &id)?);
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn delegated_resume_replaces_a_stale_disk_wait_when_siblings_take_the_slots() {
    let (_root, service, queued, _, _) = fixture().await;
    let parent = text(&service.chat_create(json!({})).await.unwrap(), "id").to_owned();
    let mut siblings = Vec::new();
    for _ in 0..crate::delegation::MAX_ACTIVE {
        let chat = service.chat_create(json!({})).await.unwrap();
        siblings.push(text(&chat, "id").to_owned());
    }
    let mut tasks = siblings.clone();
    tasks.push(queued.clone());
    service
        .store
        .transaction(move |db| {
            for id in tasks {
                db.save_lineage(
                    &id,
                    Some(&cairn_contracts::ConversationRequester {
                        chat_id: parent.clone(),
                        request_id: None,
                    }),
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();

    let worker = &service.worker;
    let state = service.store.run_state(&queued).await.unwrap();
    report_capacity_wait(
        &service,
        &state,
        "Native node is measuring disk capacity.",
        Vec::new(),
    )
    .await
    .unwrap();
    for id in &siblings {
        worker
            .active
            .lock()
            .await
            .insert(id.clone(), CancellationToken::new());
    }
    let run = service.store.run(&queued).await.unwrap();
    let state = service.store.run_state(&queued).await.unwrap();
    worker
        .try_launch(&service, background(run, state), &mut Pass::default())
        .await
        .unwrap();

    let waiting = service.store.run_state(&queued).await.unwrap();
    assert_eq!(waiting.status, RunStatus::Queued);
    assert_eq!(
        waiting.account_wait_reason.as_deref(),
        Some(
            "Waiting for capacity. The concurrent task limit for this delegation tree has been reached."
        )
    );
    assert!(!worker.active.lock().await.contains_key(&queued));
    worker.active.lock().await.remove(&siblings[0]);
    let active = worker.active.lock().await.keys().cloned().collect();
    assert!(
        worker
            .has_capacity(&service, &queued, active)
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn retained_and_fresh_turns_share_a_tree_slot_even_across_a_parked_parent() {
    let (_root, service, root, _, _) = fixture().await;
    let child = text(&service.chat_create(json!({})).await.unwrap(), "id").to_owned();
    let leaf = text(&service.chat_create(json!({})).await.unwrap(), "id").to_owned();
    let ids = [root.clone(), child.clone(), leaf.clone()];
    service
        .store
        .transaction(move |db| {
            db.set(
                &crate::delegation::tree::key(&ids[0]),
                &json!({"limit":1}),
                None,
            )?;
            for pair in ids.windows(2) {
                db.save_lineage(
                    &pair[1],
                    Some(&cairn_contracts::ConversationRequester {
                        chat_id: pair[0].clone(),
                        request_id: None,
                    }),
                )?;
            }
            let busy = HashSet::from([ids[0].clone(), ids[1].clone()]);
            assert!(!crate::delegation::tree::can_launch(db, &ids[2], &busy)?);
            assert!(crate::delegation::tree::can_launch(db, &ids[0], &busy)?);

            // The manager restarted while a remote parent was running. No
            // worker is registered locally until its attempt is recovered.
            db.add_run_fixture(&json!({
                "chatId": ids[1],
                "status": RunStatus::Queued,
                "snapshot": { "agent": { "id": crate::config::MAIN_AGENT_ID, "provider": "codex" } },
            }))?;
            db.change_run(&ids[1], crate::runs::RunChanges {
                recovery_pending: Some(true),
                ..Default::default()
            })?;
            db.save_checkpoint_boundary(&ids[1], &json!({"launched": true}))?;
            assert!(!crate::delegation::tree::can_launch(db, &ids[2], &HashSet::new())?);
            db.save_checkpoint_boundary(&ids[1], &json!({"launched": true, "completed": true}))?;
            assert!(crate::delegation::tree::can_launch(db, &ids[2], &HashSet::new())?);
            Ok(())
        })
        .await
        .unwrap();
    let worker = &service.worker;
    for id in [&child, &leaf] {
        worker
            .active
            .lock()
            .await
            .insert(id.clone(), CancellationToken::new());
        worker.held.lock().await.insert(id.clone(), Arc::default());
    }
    let (a, b) = tokio::join!(
        worker.reserve_resume(&service, &child),
        worker.reserve_resume(&service, &leaf)
    );
    assert_ne!(a.unwrap(), b.unwrap());
}

#[tokio::test]
async fn a_queued_message_wakes_the_owner_of_its_environment() {
    let (_root, service, queued, _, _) = fixture().await;
    let worker = &service.worker;
    let hold = Arc::<super::super::idle::Hold>::default();
    worker
        .active
        .lock()
        .await
        .insert(queued.clone(), CancellationToken::new());
    worker
        .held
        .lock()
        .await
        .insert(queued.clone(), hold.clone());
    let run = service.store.run(&queued).await.unwrap();
    let state = service.store.run_state(&queued).await.unwrap();
    worker
        .try_launch(&service, background(run, state), &mut Pass::default())
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(1), hold.wake.notified())
        .await
        .expect("the owner kept waiting for its next poll");
}

#[tokio::test]
async fn work_refused_for_capacity_closes_idle_environments_on_that_node_only() {
    use crate::{attempt_fixture::DbAttemptFixture, node_fixture::DbNodeFixture};

    let (_root, service, queued, _, _) = fixture().await;
    let worker = &service.worker;
    let (full, other) = (crate::config::id(), crate::config::id());
    let hold_on = async |node: &str| {
        let hold = Arc::<super::super::idle::Hold>::default();
        hold.set_idle(Some(node.to_owned()));
        worker
            .held
            .lock()
            .await
            .insert(crate::config::id(), hold.clone());
        hold
    };
    let refused = hold_on(&full).await;
    let kept = hold_on(&other).await;
    let (id, node) = (queued.clone(), full.clone());
    service
        .store
        .transaction(move |db| {
            db.put_node_fixture(&json!({
                "id": node, "accepting": true, "executionReady": true, "slots": 1,
                "runtimeId": crate::nodes::component_runtime(), "lastSeen": now(),
                "capabilities": { "backend": "firecracker", "kvm": true },
            }))?;
            db.put_attempt_fixture(&json!({ "nodeId": node }))?;
            let mut agent = db.agent(crate::config::MAIN_AGENT_ID)?.unwrap();
            agent.settings.access.backend = serde_json::from_value(json!("firecracker"))?;
            agent.settings.access.nodes = Some(vec![node]);
            db.save_agent(&agent)?;
            let mut run = db.run(&id)?.unwrap();
            run["snapshot"]["agent"] = db.agent_snapshot(crate::config::MAIN_AGENT_ID)?.unwrap();
            db.change_run(
                &id,
                crate::runs::RunChanges::snapshot(serde_json::from_value(run["snapshot"].clone())?),
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let launch = async || {
        let run = service.store.run(&queued).await.unwrap();
        let state = service.store.run_state(&queued).await.unwrap();
        worker
            .try_launch(&service, background(run, state), &mut Pass::default())
            .await
            .unwrap();
    };
    launch().await;
    let waiting = service.store.run_state(&queued).await.unwrap();
    let reason = waiting.account_wait_reason.unwrap();
    assert!(reason.contains("0 free slots"), "{reason}");
    assert!(refused.release.is_cancelled());
    assert!(!kept.release.is_cancelled());

    // An offline node is no candidate, so closing environments cannot help.
    let node = full.clone();
    service
        .store
        .transaction(move |db| {
            let mut current = db.node_boundary(&node)?.unwrap();
            current["lastSeen"] = 1.into();
            db.save_node_boundary(&current)?;
            Ok(())
        })
        .await
        .unwrap();
    let elsewhere = hold_on(&full).await;
    launch().await;
    assert!(!elsewhere.release.is_cancelled());
    assert!(!kept.release.is_cancelled());

    // A refused preparation without a list still names the node it selected.
    let mut saved = RunCheckpoint::fresh(None);
    saved.node_id = Some(Some(full.clone()));
    let (id, stored) = (queued.clone(), saved.clone());
    service
        .store
        .transaction(move |db| stored.store_in(db, &id))
        .await
        .unwrap();
    super::super::execution::record_failure_fixture(
        &service,
        &super::super::checkpoint::Checkpoint::new(service.store.clone(), queued.clone(), saved),
        &CancellationToken::new(),
        &Error::unavailable(format!("{}.", crate::nodes::placement::NO_CAPACITY)),
        &[],
    )
    .await
    .unwrap();
    assert!(elsewhere.release.is_cancelled());
    assert!(!kept.release.is_cancelled());
}

#[tokio::test]
async fn broken_lineage_fails_authorization_without_aborting_capacity_checks() {
    let (_root, service, child, _, _) = fixture().await;
    service
        .store
        .transaction(move |db| {
            db.set(
                &crate::delegation::tree::key(&child),
                &json!({"task":"fingerprint"}),
                None,
            )?;
            let run = db.run(&child)?.unwrap();
            for edge in [None, Some(crate::config::id()), Some(child.clone())] {
                let parent = edge.map(|chat_id| cairn_contracts::ConversationRequester {
                    chat_id,
                    request_id: None,
                });
                db.save_lineage(&child, parent.as_ref())?;
                assert!(crate::delegation::tree::can_launch(
                    db,
                    &child,
                    &HashSet::new()
                )?);
                assert_eq!(
                    crate::delegation::authorize_run(db, &run)
                        .unwrap_err()
                        .status,
                    403
                );
            }
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn restart_restores_a_staged_wait_after_vm_disk_refusal() {
    check_busy_workspace_recovery(BusyWorkspaceRecovery::VmDiskWait).await;
    check_busy_workspace_recovery(BusyWorkspaceRecovery::VmDiskDelete).await;
    check_busy_workspace_recovery(BusyWorkspaceRecovery::VmExpiredLease).await;
}

#[tokio::test]
async fn restart_refunds_the_last_paid_attempt_for_a_busy_native_workspace() {
    for case in [
        BusyWorkspaceRecovery::RestartWait,
        BusyWorkspaceRecovery::RestartDelete,
    ] {
        check_busy_workspace_recovery(case).await;
    }
}

#[tokio::test]
async fn late_workspace_refusal_releases_only_the_provisional_recovery_charge() {
    for paid in [true, false] {
        check_busy_workspace_recovery(BusyWorkspaceRecovery::LiveDelete { paid }).await;
    }
}

#[tokio::test]
async fn late_workspace_refusal_restores_resume_after_stop() {
    for earlier_launch_of_same_input in [false, true] {
        check_busy_workspace_recovery(BusyWorkspaceRecovery::Stop {
            earlier_launch_of_same_input,
        })
        .await;
    }
}

#[derive(Clone, Copy)]
enum BusyWorkspaceRecovery {
    RestartWait,
    VmDiskWait,
    VmDiskDelete,
    VmExpiredLease,
    RestartDelete,
    LiveDelete { paid: bool },
    Stop { earlier_launch_of_same_input: bool },
}

async fn check_busy_workspace_recovery(case: BusyWorkspaceRecovery) {
    use crate::run_fixture::DbRunFixture;
    use crate::worker::checkpoint::Checkpoint;
    use axum::{
        Json, Router,
        extract::Path,
        http::StatusCode,
        response::IntoResponse,
        routing::{delete, post},
    };

    let expired = matches!(case, BusyWorkspaceRecovery::VmExpiredLease);
    let vm = expired
        || matches!(
            case,
            BusyWorkspaceRecovery::VmDiskWait | BusyWorkspaceRecovery::VmDiskDelete
        );
    let receipt_from_wait = expired
        || matches!(
            case,
            BusyWorkspaceRecovery::RestartWait | BusyWorkspaceRecovery::VmDiskWait
        );
    let recovery_budget = matches!(
        case,
        BusyWorkspaceRecovery::RestartWait | BusyWorkspaceRecovery::RestartDelete
    )
    .then_some(60_000);
    let receipt = move |attempt: String, includes_proof: bool| {
        let mut receipt = json!({ "StatusCode": crate::runner::CONTROLLER_INTERRUPTED });
        if includes_proof && vm {
            receipt["VmDiskRefused"] = attempt.into();
        } else if includes_proof {
            receipt["NativeStartupRefusal"] = json!({
                "attemptId": attempt, "reason": crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY,
            });
        }
        Json(receipt)
    };
    let app = Router::new()
        .route(
            "/runs/{attempt}",
            delete(move |Path(attempt): Path<String>| async move {
                if expired {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                receipt(attempt, !receipt_from_wait).into_response()
            }),
        )
        .route(
            "/runs/{attempt}/wait",
            post(move |Path(attempt): Path<String>| async move {
                if matches!(case, BusyWorkspaceRecovery::LiveDelete { .. }) {
                    return StatusCode::SERVICE_UNAVAILABLE.into_response();
                }
                receipt(attempt, receipt_from_wait).into_response()
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _, run, workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    let attempt = crate::config::id();
    if expired {
        use crate::attempt_fixture::StoreAttemptFixture;
        service
            .store
            .put_attempt_fixture(json!({
                "id": attempt, "runId": run, "leaseRequired": true,
            }))
            .await
            .unwrap();
        service.node_lease_deadlines.lock().await.insert(
            attempt.clone(),
            tokio::time::Instant::now() - Duration::from_secs(30),
        );
    }
    let count = match case {
        BusyWorkspaceRecovery::LiveDelete { paid } => u64::from(paid),
        _ => super::super::execution::MAX_CONTROLLER_RECOVERIES,
    };
    let stopped = matches!(case, BusyWorkspaceRecovery::Stop { .. });
    let prior_input = if matches!(
        case,
        BusyWorkspaceRecovery::Stop {
            earlier_launch_of_same_input: true
        }
    ) {
        "next-input"
    } else {
        "earlier-input"
    };
    let id = run.clone();
    let saved_attempt = attempt.clone();
    service
        .store
        .transaction(move |db| {
            crate::run_fixture::change_run_fixture(
                db,
                &id,
                &json!({
                    "isolated": true, "sessionId": "saved-session", "recoveryPending": true,
                    "chatExecution": { "messageId": "next-input", "recovery": true },
                    "waitInputId": vm.then_some("next-input"),
                }),
            )?;
            let mut saved = RunCheckpoint::from_value(json!({
                "runnerId": saved_attempt, "prepared": { "backend": if vm { "firecracker" } else { "native" }, "isolated": true },
                "launched": true, "remainingMs": recovery_budget, "controllerRecoveries": count,
                "launchedTurn": "next-input", "launchedTurnBefore": prior_input,
                "antigravityControllerTurn": "wire-turn",
                "pendingPaidAdmission": (count > 0).then(|| json!({ "attempt": saved_attempt, "controller": true })),
            }))?;
            if vm {
                saved.node_id = Some(Some(crate::nodes::LOCAL_NODE_ID.into()));
            }
            if expired {
                // Initial observation missed the proof. Only the post-fence
                // wait can recover it when DELETE fails after lease expiry.
                saved.terminal_code = Some(Some(crate::runner::CONTROLLER_INTERRUPTED));
            }
            if stopped {
                assert!(saved.fence_unobserved_antigravity_stop(Some("next-input")));
                crate::run_fixture::change_run_fixture(db, &id, &json!({
                    "status": RunStatus::Cancelled, "cancelRequestedAt": 42, "resumeAvailable": false,
                    "error": "Run stopped. Send a new message to continue.",
                }))?;
            }
            saved.store_in(db, &id)?;
            Ok(())
        })
        .await
        .unwrap();

    if matches!(case, BusyWorkspaceRecovery::LiveDelete { .. }) {
        let saved = RunCheckpoint::load(&service.store, &run)
            .await
            .unwrap()
            .unwrap();
        let checkpoint = Checkpoint::new(service.store.clone(), run.clone(), saved);
        super::super::execution::record_failure_fixture(
            &service,
            &checkpoint,
            &CancellationToken::new(),
            &Error::unavailable("Lost the controller startup response."),
            &[],
        )
        .await
        .unwrap();
        assert_eq!(
            checkpoint.snapshot().await.controller_recoveries(),
            count + 1
        );
    }

    recover(&service, &service.store.run(&run).await.unwrap())
        .await
        .unwrap();
    let state = service.store.run_state(&run).await.unwrap();
    assert_eq!(state.session_id.as_deref(), Some("saved-session"));
    let saved = RunCheckpoint::load(&service.store, &run)
        .await
        .unwrap()
        .unwrap();
    if matches!(case, BusyWorkspaceRecovery::LiveDelete { .. }) {
        let run_id = run.clone();
        let events = service
            .store
            .read(move |db| db.events_fixture(&run_id, 0, 100))
            .await
            .unwrap();
        assert!(!events.iter().any(|event| event["type"] == "error"
            && event["text"] == "Lost the controller startup response."));
    }
    if stopped {
        assert_eq!(state.status, RunStatus::Cancelled);
        assert!(state.resume_available);
        assert!(state.error.is_none());
        assert!(!saved.antigravity_replay_refused(Some("next-input")));
        assert_eq!(saved.launched_turn.as_deref(), Some(prior_input));
        let mut plan =
            json!({ "execution": service.store.run(&run).await.unwrap()["chatExecution"] });
        saved.authorize_antigravity_input(&mut plan, true).unwrap();
        assert_eq!(
            plan["antigravityInputNeverStarted"] == true,
            prior_input == "earlier-input"
        );
        service.shutdown.cancel();
        server.abort();
        return;
    }

    assert_eq!(state.status, RunStatus::Queued);
    assert!(
        state
            .account_wait_reason
            .unwrap()
            .starts_with(CAPACITY_WAIT_REASON)
    );
    assert_eq!(saved.controller_recoveries(), count);
    assert_eq!(
        saved.controller_recovery_reservation.as_deref(),
        (count > 0).then_some(attempt.as_str())
    );
    assert!(saved.capacity_retry_at.is_some_and(|retry| retry > now()));
    if let Some(budget) = recovery_budget {
        let remaining = saved.remaining_ms.flatten().unwrap();
        assert!((1..=budget).contains(&remaining));
        let after_capacity_delay = saved.capacity_retry_at.unwrap() + 60_000;
        // A restart beginning after the capacity wait gets only the remaining
        // budget. The preceding attempt's deadline has already been settled.
        assert_eq!(
            saved.recovery_deadline_at(after_capacity_delay),
            Some(after_capacity_delay + remaining)
        );
    }
    assert_eq!(saved.launched_turn.as_deref(), Some("earlier-input"));
    let mut plan = json!({ "execution": service.store.run(&run).await.unwrap()["chatExecution"] });
    saved.authorize_antigravity_input(&mut plan, true).unwrap();
    assert_eq!(plan["antigravityInputNeverStarted"], true);
    assert!(workspace.join("work.txt").is_file());
    assert!(!saved.startup_capacity_rejected());
    if vm {
        assert!(saved.last_error().contains("disk space"));
        let restored = service.store.run(&run).await.unwrap();
        assert_eq!(restored["diskWait"]["checking"], false);
        assert!(restored["diskWait"]["nodeName"].is_string());
        assert!(!saved.wait_launch_claimed(&service.store.run(&run).await.unwrap()));
        service.shutdown.cancel();
        server.abort();
        return;
    }
    if matches!(case, BusyWorkspaceRecovery::RestartWait) {
        // The live worker may still be releasing resources after this capacity
        // wait was published. It will no longer write the run before yielding.
        let token = CancellationToken::new();
        service
            .worker
            .active
            .lock()
            .await
            .insert(run.clone(), token.clone());
        service.worker.cancel(&service, &run).await.unwrap();
        assert!(token.is_cancelled());
        service.worker.active.lock().await.remove(&run);
        service
            .worker
            .try_launch(
                &service,
                background(
                    service.store.run(&run).await.unwrap(),
                    service.store.run_state(&run).await.unwrap(),
                ),
                &mut Pass::default(),
            )
            .await
            .unwrap();
        let state = service.store.run_state(&run).await.unwrap();
        assert_eq!(state.status, RunStatus::Cancelled);
        assert!(!state.recovery_pending);
        service.shutdown.cancel();
        server.abort();
        return;
    }
    let id = run.clone();
    let candidate = attempt.clone();
    let saved = service.store.transaction(move |db| {
        let mut saved = RunCheckpoint::load_in(db, &id)?.unwrap();
        let repeated = crate::runner::start_refusal(&json!({
            "StatusCode": crate::runner::CONTROLLER_INTERRUPTED,
            "NativeStartupRefusal": {
                "attemptId": candidate, "reason": crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY,
            },
        }), &candidate);
        saved.record_controller_result(db, &id, &candidate, repeated)?;
        saved.store_in(db, &id)?;
        Ok(saved)
    }).await.unwrap();
    let checkpoint = Checkpoint::new(service.store.clone(), run.clone(), saved);
    super::super::execution::record_failure_fixture(
        &service,
        &checkpoint,
        &CancellationToken::new(),
        &Error::forbidden("Access to the project was revoked."),
        &[],
    )
    .await
    .unwrap();
    recover(&service, &service.store.run(&run).await.unwrap())
        .await
        .unwrap();
    let state = service.store.run_state(&run).await.unwrap();
    assert_eq!(state.status, RunStatus::Failed);
    assert_eq!(
        state.error.as_deref(),
        Some("Access to the project was revoked.")
    );
    service.shutdown.cancel();
    server.abort();
}

#[tokio::test]
async fn fresh_input_waits_for_reuse_after_interrupted_native_cleanup() {
    for status in [
        RunStatus::Failed,
        RunStatus::Cancelled,
        RunStatus::Interrupted,
    ] {
        check_interrupted_cleanup_retry(status, false).await;
    }
}

#[tokio::test]
async fn explicit_resume_waits_for_reuse_after_interrupted_native_cleanup() {
    check_interrupted_cleanup_retry(RunStatus::Failed, true).await;
}

async fn check_interrupted_cleanup_retry(status: RunStatus, resume: bool) {
    use axum::{Json, Router, routing::get};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let attempt = crate::config::id();
    let reusable = Arc::new(AtomicBool::new(false));
    let stops = Arc::new(AtomicUsize::new(0));
    let receipt = json!({
        "NativeCleanup": {
            "attemptId": attempt,
            "workloadFenced": true,
            "message": "Native cleanup pending.",
        },
    });
    let app = Router::new()
        .route(
            "/runs/{attempt}",
            axum::routing::delete({
                let stops = stops.clone();
                move || async move {
                    stops.fetch_add(1, Ordering::Relaxed);
                    Json(receipt)
                }
            }),
        )
        .route(
            "/runs/{attempt}/cleanup-status",
            get({
                let reusable = reusable.clone();
                let attempt = attempt.clone();
                move || async move {
                    Json(json!({
                        "attemptId": attempt,
                        "flushed": false,
                        "reusable": reusable.load(Ordering::Acquire),
                    }))
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let (_root, service, chat, run, workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    tokio::fs::create_dir_all(&service.config.home)
        .await
        .unwrap();
    service
        .store
        .transaction({
            let id = run.clone();
            let workspace = workspace.to_string_lossy().into_owned();
            move |db| {
                let agent = db.agent_snapshot(crate::config::MAIN_AGENT_ID)?.unwrap();
                crate::run_fixture::change_run_fixture(
                    db,
                    &id,
                    &json!({
                        "status": status,
                        "cancelRequestedAt": (status == RunStatus::Cancelled).then_some(41),
                        "sessionId": "saved-session",
                        "workspace": workspace,
                        "resumeAvailable": true,
                        "finishedAt": 42,
                        "snapshot": { "agent": agent },
                        "chatExecution": { "messageId": "interrupted-message" },
                    }),
                )?;
                RunCheckpoint::from_value(json!({
                    "runnerId": attempt,
                    "launched": true,
                    "launchedTurn": "interrupted-message",
                    "prepared": { "backend": "native", "isolated": true },
                    "finalizationFailureAttempt": attempt,
                    "terminalCode": crate::runner::CONTROLLER_FAILED,
                    "lastError": "Native cleanup: Native cleanup pending.",
                }))?
                .store_in(db, &id)
            }
        })
        .await
        .unwrap();
    if resume {
        service.worker.resume(&service, &run).await.unwrap();
        let queued = service.store.run(&run).await.unwrap();
        assert_eq!(RunStatus::of(&queued), Some(RunStatus::Queued));
        assert!(!recover(&service, &queued).await.unwrap());
    } else {
        for text in ["Withdraw", "Next turn"] {
            service
                .chat_send(&chat, json!({ "id": crate::config::id(), "text": text }))
                .await
                .unwrap();
        }
        for _ in 0..2 {
            service.chat_tick(&HashSet::new()).await.unwrap();
        }
    }

    let waiting = service.store.run(&run).await.unwrap();
    let saved = RunCheckpoint::load(&service.store, &run)
        .await
        .unwrap()
        .unwrap();
    assert!(
        saved
            .pending_native_cleanup()
            .unwrap()
            .awaiting_retirement()
    );
    crate::recovery::observe_pending_native_cleanup(&service, &run, saved.clone())
        .await
        .unwrap();
    if resume {
        assert_eq!(RunStatus::of(&waiting), Some(RunStatus::Queued));
        assert_eq!(waiting["recoveryPending"], true);
        assert!(recover(&service, &waiting).await.is_err());
    } else {
        assert_eq!(RunStatus::of(&waiting), Some(status));
        let messages = service
            .store
            .read({
                let chat = chat.clone();
                move |db| db.messages(&chat)
            })
            .await
            .unwrap();
        assert_eq!(messages[0]["status"], "queued");
        assert_eq!(messages[1]["status"], "queued");
        service
            .chat_edit(&chat, text(&messages[0], "id"), None)
            .await
            .unwrap();
        service
            .chat_edit(
                &chat,
                text(&messages[1], "id"),
                Some(json!({ "text": "Updated" })),
            )
            .await
            .unwrap();
    }

    reusable.store(true, Ordering::Release);
    crate::recovery::observe_pending_native_cleanup(&service, &run, saved)
        .await
        .unwrap();
    if !resume {
        service.chat_tick(&HashSet::new()).await.unwrap();
    }
    let queued = service.store.run(&run).await.unwrap();
    assert_eq!(RunStatus::of(&queued), Some(RunStatus::Queued));
    if !resume {
        assert_eq!(queued["chatExecution"]["text"], "Updated");
    }
    assert!(recover(&service, &queued).await.unwrap());
    let ready = service.store.run(&run).await.unwrap();
    assert_eq!(ready["recoveryPending"], false);
    assert_eq!(ready["sessionId"], "saved-session");
    assert_eq!(ready["workspace"], workspace.to_string_lossy().as_ref());
    assert_eq!(stops.load(Ordering::Relaxed), usize::from(resume));
    server.abort();
}

/// Nothing reported the state of that disk before the message was accepted.
#[tokio::test]
async fn a_message_returned_by_an_idle_environment_waits_for_its_disk() {
    use axum::{Json, Router, routing::get};
    use std::sync::Mutex;

    for flushed in [true, false] {
        let attempt = crate::config::id();
        let disk = Arc::new(Mutex::new((false, false)));
        let receipt = json!({
            "NativeCleanup": {
                "attemptId": attempt, "workloadFenced": true, "message": "Disk pending.",
            },
        });
        let app = Router::new()
            .route(
                "/runs/{attempt}",
                axum::routing::delete(move || async move { Json(receipt) }),
            )
            .route(
                "/runs/{attempt}/cleanup-status",
                get({
                    let (disk, attempt) = (disk.clone(), attempt.clone());
                    move || async move {
                        let (flushed, reusable) = *disk.lock().unwrap();
                        Json(json!({
                            "attemptId": attempt, "flushed": flushed, "reusable": reusable,
                        }))
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (_root, service, _chat, run, workspace) =
            fixture_with_runner(format!("http://{address}")).await;
        tokio::fs::create_dir_all(&service.config.home)
            .await
            .unwrap();
        service
            .store
            .transaction({
                let id = run.clone();
                let workspace = workspace.to_string_lossy().into_owned();
                move |db| {
                    let agent = db.agent_snapshot(crate::config::MAIN_AGENT_ID)?.unwrap();
                    crate::run_fixture::change_run_fixture(
                        db,
                        &id,
                        &json!({
                            "status": RunStatus::Queued, "sessionId": "saved-session",
                            "workspace": workspace, "resumeAvailable": true,
                            "recoveryPending": true, "snapshot": { "agent": agent },
                            "chatExecution": { "messageId": "next-message", "text": "Next" },
                        }),
                    )?;
                    db.set(
                        &format!("idle-environment:{id}"),
                        &json!({ "attempt": attempt }),
                        None,
                    )?;
                    RunCheckpoint::from_value(json!({
                        "runnerId": attempt, "launched": true, "turnPending": true,
                        "prepared": { "backend": "native", "isolated": true },
                    }))?
                    .store_in(db, &id)
                }
            })
            .await
            .unwrap();

        // The owner of the idle environment fences it after returning the message.
        let queued = service.store.run(&run).await.unwrap();
        recovery::fence(&service, &queued).await.unwrap();
        let waiting = service.store.run(&run).await.unwrap();
        assert_eq!(RunStatus::of(&waiting), Some(RunStatus::Queued));
        assert_eq!(waiting["recoveryPending"], true);
        assert!(recover(&service, &waiting).await.is_err());

        let observe = async || {
            observe_native_cleanup(&service).await.unwrap();
            while service
                .worker
                .deferred_cleanup_observers
                .lock()
                .await
                .is_observing()
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        observe().await;
        assert!(recover(&service, &waiting).await.is_err());

        *disk.lock().unwrap() = (flushed, true);
        observe().await;
        let ready = service.store.run(&run).await.unwrap();
        assert_eq!(recover(&service, &ready).await.unwrap(), flushed);
        let settled = service.store.run_state(&run).await.unwrap();
        assert!(!settled.recovery_pending);
        if flushed {
            assert_eq!(settled.status, RunStatus::Queued);
            assert!(settled.error.is_none());
        } else {
            assert_eq!(settled.status, RunStatus::Failed);
            assert!(settled.error.unwrap().contains("could not be flushed"));
        }
        server.abort();
        service.shutdown.cancel();
    }
}

#[tokio::test]
async fn the_next_chat_turn_waits_for_old_native_cleanup_after_the_deadline() {
    use axum::{Json, Router, routing::get};
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let attempt = crate::config::id();
    let cleared = Arc::new(AtomicBool::new(false));
    let probes = Arc::new(AtomicUsize::new(0));
    let response_attempt = attempt.clone();
    let app = Router::new().route(
        "/runs/{attempt}/cleanup-status",
        get({
            let cleared = cleared.clone();
            let probes = probes.clone();
            move || async move {
                probes.fetch_add(1, Ordering::Relaxed);
                Json(json!({
                    "attemptId": response_attempt,
                    "flushed": false,
                    "reusable": cleared.load(Ordering::Acquire),
                }))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let (_root, service, chat, run, _) = fixture_with_runner(format!("http://{address}")).await;
    tokio::fs::create_dir_all(&service.config.home)
        .await
        .unwrap();
    let id = run.clone();
    service
        .store
        .transaction(move |db| {
            let agent = db.agent_snapshot(crate::config::MAIN_AGENT_ID)?.unwrap();
            crate::run_fixture::change_run_fixture(
                db,
                &id,
                &json!({
                    "status": RunStatus::Succeeded, "sessionId": "saved-session",
                    "resumeAvailable": true, "finishedAt": 42, "recoveryPending": true,
                    "snapshot": { "agent": agent },
                    "chatExecution": { "messageId": "completed-message" },
                }),
            )?;
            let saved = RunCheckpoint::from_value(json!({
                "runnerId": attempt, "launched": true, "launchedTurn": "completed-message",
                "prepared": { "backend": "native", "isolated": true },
                "settled": { "status": "succeeded", "finishedAt": 42 },
                "pendingNativeCleanup": {
                    "attempt": attempt, "state": "unconfirmed", "until": 0,
                    "message": "Disk cleanup pending"
                },
            }))?;
            saved.store_in(db, &id)?;
            finish_recovery(db, &id, Some(&saved))?;
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(
        service.store.run_state(&run).await.unwrap().status,
        RunStatus::Failed
    );
    service
        .chat_send(
            &chat,
            json!({ "id": crate::config::id(), "text": "Next turn" }),
        )
        .await
        .unwrap();
    for _ in 0..2 {
        service.chat_tick(&HashSet::new()).await.unwrap();
    }
    observe_native_cleanup(&service).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while service
            .worker
            .deferred_cleanup_observers
            .lock()
            .await
            .is_observing()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let blocked = service.store.run_state(&run).await.unwrap();
    assert_eq!(blocked.status, RunStatus::Failed);
    assert!(!blocked.recovery_pending);
    assert_eq!(probes.load(Ordering::Relaxed), 1);
    let chat_for_read = chat.clone();
    service
        .store
        .read(move |db| {
            let message = &db.messages(&chat_for_read)?[0];
            assert_eq!(message["status"], "queued");
            assert!(message["returnedTo"].is_null());
            Ok(())
        })
        .await
        .unwrap();

    cleared.store(true, Ordering::Release);
    observe_native_cleanup(&service).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        while service
            .worker
            .deferred_cleanup_observers
            .lock()
            .await
            .is_observing()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    service.chat_tick(&HashSet::new()).await.unwrap();
    let queued = service.store.run(&run).await.unwrap();
    assert_eq!(RunStatus::of(&queued), Some(RunStatus::Queued));
    assert!(recover(&service, &queued).await.unwrap());
    assert_eq!(probes.load(Ordering::Relaxed), 2);
    let ready = service.store.run_state(&run).await.unwrap();
    assert_eq!(ready.status, RunStatus::Queued);
    assert!(!ready.recovery_pending);
    assert_eq!(ready.session_id.as_deref(), Some("saved-session"));
    server.abort();
}

#[tokio::test]
async fn stopping_a_queued_native_resume_keeps_observing_the_old_disk() {
    let (_root, service, chat_id, run, _) = fixture().await;
    let id = run.clone();
    service
        .store
        .transaction(move |db| {
            crate::run_fixture::change_run_fixture(
                db,
                &id,
                &json!({
                    "status": RunStatus::Queued,                     "recoveryPending": true, "sessionId": "saved-session",
                }),
            )?;
            let attempt = crate::config::id();
            RunCheckpoint::from_value(json!({
                "runnerId": attempt, "turnPending": true,
                "prepared": { "backend": "native", "isolated": true },
                "pendingNativeCleanup": {
                    "attempt": attempt, "state": "awaitingRetirement", "until": 0,
                    "message": "Disk cleanup pending",
                },
            }))?
            .store_in(db, &id)
        })
        .await
        .unwrap();

    service
        .worker
        .stop_chat_authorized(&service, &chat_id, |_| Ok(()))
        .await
        .unwrap();
    let queued = service.store.run(&run).await.unwrap();
    assert_eq!(RunStatus::of(&queued), Some(RunStatus::Queued));
    assert!(queued["cancelRequestedAt"].is_number());
    assert!(!recover(&service, &queued).await.unwrap());

    let cancelled = service.store.run_state(&run).await.unwrap();
    assert_eq!(cancelled.status, RunStatus::Cancelled);
    assert!(!cancelled.recovery_pending);
    let saved = RunCheckpoint::load(&service.store, &run)
        .await
        .unwrap()
        .unwrap();
    assert!(
        saved
            .pending_native_cleanup()
            .unwrap()
            .awaiting_retirement()
    );
}

#[tokio::test]
async fn stop_and_run_cancellation_settle_a_deferred_reply_without_returning_later_messages() {
    for stop_chat in [true, false] {
        let (_root, service, chat, run, _) = fixture().await;
        let id = run.clone();
        let account = crate::config::id();
        let other_run = crate::config::id();
        let account_for_fixture = account.clone();
        let other_for_fixture = other_run.clone();
        service
            .store
            .transaction(move |db| {
                let attempt = crate::config::id();
                crate::run_fixture::change_run_fixture(
                    db,
                    &id,
                    &json!({
                        "status": RunStatus::Succeeded,                         "createdAt": 1, "finishedAt": 42, "recoveryPending": true,
                    }),
                )?;
                RunCheckpoint::from_value(json!({
                    "runnerId": attempt,
                    "prepared": { "backend": "native", "isolated": true },
                    "settled": { "status": "succeeded", "finishedAt": 42 },
                    "pendingNativeCleanup": {
                        "attempt": attempt, "state": "observing", "until": now() + 60_000,
                        "message": "Disk cleanup pending"
                    },
                }))?
                .store_in(db, &id)?;
                let other_attempt = crate::config::id();
                db.add_run_fixture(
                    &json!({
                        "id": other_for_fixture, "taskId": other_for_fixture,
                        "status": "succeeded", "accountId": account_for_fixture,
                        "createdAt": 0, "finishedAt": 42, "recoveryPending": true,
                    }),
                )?;
                RunCheckpoint::from_value(json!({
                    "runnerId": other_attempt,
                    "prepared": { "backend": "native", "isolated": true },
                    "settled": { "status": "succeeded", "finishedAt": 42 },
                    "pendingNativeCleanup": {
                        "attempt": other_attempt, "state": "retired", "until": 0,
                        "message": "Disk cleanup pending"
                    },
                }))?
                .store_in(db, &other_for_fixture)
            })
            .await
            .unwrap();

        let message = crate::config::id();
        service
            .chat_send(&chat, json!({ "id": message, "text": "Later message" }))
            .await
            .unwrap();
        let chat_for_write = chat.clone();
        service
            .store
            .transaction(move |db| {
                crate::conversation_writers::record_message(
                    db,
                    &chat_for_write,
                    &message,
                    &crate::conversation_writers::EntryWriter::Person("person".into()),
                )
            })
            .await
            .unwrap();
        if stop_chat {
            service
                .worker
                .stop_chat_authorized(&service, &chat, |_| Ok(()))
                .await
                .unwrap();
        } else {
            service.worker.cancel(&service, &run).await.unwrap();
        }
        let stopping = service.store.run_state(&run).await.unwrap();
        assert!(stopping.cancel_requested_at.is_some_and(|time| time > 42));
        let account_guard = service.accounts.lock(&account).await;
        tokio::time::timeout(Duration::from_secs(5), async {
            observe_native_cleanup(&service).await.unwrap();
            let preparation = service.worker.run_preparation_lock(&run).await;
            drop(preparation.lock().await);
        })
        .await
        .unwrap();
        assert!(
            !service
                .store
                .run_state(&other_run)
                .await
                .unwrap()
                .recovery_pending
        );
        drop(account_guard);
        let stopped = service.store.run_state(&run).await.unwrap();
        assert_eq!(stopped.status, RunStatus::Cancelled);
        assert_eq!(stopped.finished_at, Some(42));
        assert!(!stopped.recovery_pending);
        service.chat_tick(&HashSet::new()).await.unwrap();
        service
            .store
            .read(move |db| {
                let message = &db.messages(&chat)?[0];
                assert_eq!(message["status"], "queued");
                assert!(message["returnedTo"].is_null());
                assert!(db.conversation(&chat)?.unwrap().paused);
                Ok(())
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn manual_resume_resets_the_budget_but_still_fences_the_old_attempt() {
    use axum::{Router, http::StatusCode, routing::delete};
    use std::sync::atomic::{AtomicBool, Ordering};

    let fail = Arc::new(AtomicBool::new(true));
    let app = Router::new().route(
        "/runs/old-attempt",
        delete({
            let fail = fail.clone();
            move || async move {
                if fail.swap(false, Ordering::SeqCst) {
                    StatusCode::SERVICE_UNAVAILABLE
                } else {
                    StatusCode::NO_CONTENT
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    for (minutes, budget) in [(0, None), (10, Some(600_000))] {
        fail.store(true, Ordering::SeqCst);
        let (_root, service, _chat, run, workspace) =
            fixture_with_runner(format!("http://{address}")).await;
        service
            .store
            .transaction({
                let run = run.clone();
                move |db| {
                    crate::run_fixture::change_run_fixture(
                        db,
                        &run,
                        &json!({
                            "status": RunStatus::Failed,
                            "sessionId": "saved-session",
                            "resumeAvailable": true,
                            "snapshot": {
                                "agent": {
                                    "id": crate::config::MAIN_AGENT_ID,
                                    "provider": "codex",
                                    "timeoutMinutes": minutes,
                                }
                            },
                            "chatExecution": { "messageId": "original-message" },
                        }),
                    )?;
                    let checkpoint = RunCheckpoint::from_value(json!({
                        "launched": true,
                        "prepared": { "backend": "native", "isolated": true },
                        "runnerId": "old-attempt",
                        "remainingMs": 0,
                        "heldEnvironment": {
                            "attempt": "old-attempt",
                            "generation": "old-generation",
                            "expiresAt": now() - 1,
                        },
                    }))?;
                    checkpoint.store_in(db, &run)?;
                    db.0.execute(
                        "INSERT INTO background_jobs(request_id,chat_id,attempt_id,payload_hash,outcome) VALUES
                        ('pending',?1,'old-attempt','hash',NULL),
                        ('running',?1,'old-attempt','hash',json_object('state','running')),
                        ('finished',?1,'old-attempt','hash',json_object('state','finished')),
                        ('unrelated',?1,'another-attempt','hash',json_object('state','running'))",
                        [&run],
                    )?;
                    Ok(())
                }
            })
            .await
            .unwrap();

        let resumed = service.worker.resume(&service, &run).await.unwrap();
        assert!(recover(&service, &resumed).await.is_err());
        let blocked = RunCheckpoint::load(&service.store, &run)
            .await
            .unwrap()
            .unwrap();
        assert!(blocked.held_environment.is_none());
        assert_eq!(blocked.runner_id(), Some("old-attempt"));
        assert_eq!(blocked.remaining_ms, Some(budget));
        assert!(
            service
                .store
                .run_state(&run)
                .await
                .unwrap()
                .recovery_pending
        );

        assert!(recover(&service, &resumed).await.unwrap());
        let saved = RunCheckpoint::load(&service.store, &run)
            .await
            .unwrap()
            .unwrap();
        assert!(saved.held_environment.is_none());
        assert_eq!(saved.remaining_ms, Some(budget));
        assert_eq!(saved.runner_id(), Some("old-attempt"));
        let checkpoint =
            super::super::checkpoint::Checkpoint::new(service.store.clone(), run.clone(), saved);
        assert!(!checkpoint.expired());
        let outcomes = service
            .store
            .read({
                let run = run.clone();
                move |db| {
                    Ok(db
                        .0
                        .prepare(
                            "SELECT json_extract(outcome,'$.state') FROM background_jobs
                     WHERE chat_id=? ORDER BY request_id",
                        )?
                        .query_map([run], |row| row.get::<_, String>(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()?)
                }
            })
            .await
            .unwrap();
        assert_eq!(outcomes, ["finished", "unknown", "unknown", "running"]);
        let state = service.store.run_state(&run).await.unwrap();
        assert_eq!(state.session_id.as_deref(), Some("saved-session"));
        assert!(!state.recovery_pending);
        assert_eq!(
            tokio::fs::read_to_string(workspace.join("work.txt"))
                .await
                .unwrap(),
            "Private work"
        );
        service.shutdown.cancel();
    }
    server.abort();
}

#[tokio::test]
async fn shutdown_during_active_observation_keeps_pending_checkpoint() {
    use axum::{Router, routing::any};
    let entered = Arc::new(tokio::sync::Notify::new());
    let seen = entered.clone();
    let app = Router::new().fallback(any(move || {
        let seen = seen.clone();
        async move {
            seen.notify_one();
            std::future::pending::<axum::http::StatusCode>().await
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    let saved = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "native", "isolated": true },
        "runnerId": "old-attempt", "completed": true, "controllerRecoveries": 3,
        "remainingMs": null,
    }))
    .unwrap();
    saved.store(&service.store, &run).await.unwrap();
    let checkpoint = Arc::new(super::super::checkpoint::Checkpoint::new(
        service.store.clone(),
        run.clone(),
        saved,
    ));
    let (s, cp) = (service.clone(), checkpoint.clone());
    let task = tokio::spawn(async move {
        super::super::execution::reconcile(&s, &cp, &CancellationToken::new()).await
    });
    entered.notified().await;
    service.shutdown.cancel();
    task.await.unwrap().unwrap();
    let saved = RunCheckpoint::load(&service.store, &run)
        .await
        .unwrap()
        .unwrap();
    assert!(saved.terminal_code.is_none());
    let observation = saved.controller_observation.unwrap();
    assert_eq!(observation.requests, 1);
    assert!(!observation.in_flight);
    server.abort();
}

#[tokio::test]
async fn active_observation_cannot_overwrite_replacement() {
    use axum::{Router, routing::any};
    let entered = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Semaphore::new(0));
    let app = Router::new().fallback(any({
        let (entered, gate) = (entered.clone(), gate.clone());
        move || {
            let (entered, gate) = (entered.clone(), gate.clone());
            async move {
                entered.notify_one();
                gate.acquire().await.unwrap().forget();
                axum::Json(json!({ "StatusCode": 0 }))
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    let original = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "native", "isolated": true },
        "runnerId": "old-attempt", "remainingMs": null,
    }))
    .unwrap();
    original.store(&service.store, &run).await.unwrap();
    let checkpoint = Arc::new(super::super::checkpoint::Checkpoint::new(
        service.store.clone(),
        run.clone(),
        original.clone(),
    ));
    let (s, cp) = (service.clone(), checkpoint.clone());
    let task = tokio::spawn(async move {
        super::super::execution::reconcile(&s, &cp, &CancellationToken::new()).await
    });
    entered.notified().await;
    let mut replacement = original;
    replacement.runner_id = Some(Some("new-attempt".into()));
    replacement.controller_observation = None;
    replacement.store(&service.store, &run).await.unwrap();
    gate.add_permits(1);
    assert!(task.await.unwrap().is_err());
    let current = RunCheckpoint::load(&service.store, &run)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(current.runner_id(), Some("new-attempt"));
    assert!(current.terminal_code.is_none());
    assert!(current.controller_observation.is_none());
    service.shutdown.cancel();
    server.abort();
}

#[tokio::test]
async fn restart_provider_failure_reserves_each_retry_once_and_keeps_its_ceiling() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    service
        .store
        .change_run(
            &run,
            crate::runs::RunChanges {
                session_id: Some(Some("session".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let cause = crate::run_retry::Cause::classify(
        &json!({"code":"server_error","message":"Provider unavailable"}),
    )
    .unwrap();
    for attempt in 1..=crate::run_retry::MAX_ATTEMPTS + 1 {
        let id = run.clone();
        let cause = cause.clone();
        service
            .store
            .transaction(move |db| {
                let mut previous = db.run_state(&id)?.unwrap().retry;
                if let Some(retry) = &mut previous {
                    retry.next_attempt_at = None;
                }
                db.change_run(
                    &id,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Queued),
                        retry: Some(previous),
                        ..Default::default()
                    },
                )?;
                let saved = RunCheckpoint::from_value(json!({
                    "prepared": {"backend":"native","isolated":true},
                    "runnerId":format!("attempt-{attempt}"), "remainingMs":null,
                    "terminalCode":1, "providerFailed":true,
                    "providerFailureAttempt":format!("attempt-{attempt}"),
                    "lastError":"Provider unavailable", "retryCause":cause
                }))?;
                saved.store_in(db, &id)?;
                assert!(!finish_recovery(db, &id, Some(&saved))?);
                let current = db.run_state(&id)?.unwrap();
                assert_eq!(
                    RunCheckpoint::load_in(db, &id)?
                        .unwrap()
                        .controller_recoveries(),
                    0
                );
                if attempt <= crate::run_retry::MAX_ATTEMPTS {
                    assert_eq!(current.retry.unwrap().attempt, attempt);
                    assert!(finish_recovery(db, &id, Some(&saved))?);
                    assert_eq!(
                        db.run_state(&id)?.unwrap().retry.unwrap().attempt,
                        attempt,
                        "repeat settlement must not reserve twice"
                    );
                } else {
                    assert_eq!(current.status, RunStatus::Failed);
                }
                Ok(())
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn antigravity_reserves_the_same_delayed_retry_after_local_or_managed_restart() {
    use axum::{Json, Router, routing::get};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server =
        tokio::spawn(async move {
            let app = Router::new().route("/runs/runner/turn/controller-turn", get(|| async {
            Json(json!({
                "attemptId": "runner", "turnId": "controller-turn", "generation": "generation",
                "code": 1, "logStart": 10, "logEnd": 20,
            }))
        }));
            axum::serve(listener, app).await.unwrap();
        });
    let (_root, service, _chat, run, _workspace) = fixture_with_runner(url).await;
    for managed in [false, true] {
        let not_before = now() + 42_000;
        let runner = managed.then(|| "runner".to_owned());
        let cause = crate::antigravity::retry_cause(&json!({
            "code":"antigravity_model_capacity", "message":"Provider busy", "automaticRecovery":true,
        })).unwrap();
        let mut saved = RunCheckpoint::from_value(json!({
            "prepared": {"backend": if managed { "native" } else { "shared" }, "isolated": managed},
            "runnerId":runner, "providerFailureAttempt":runner,
            "antigravityControllerTurn":managed.then_some("controller-turn"),
            "remainingMs":null, "providerFailed":true, "lastError":"Provider busy",
            "antigravityRetryExecution":"execution", "retryCause":cause,
            "providerRetryNotBefore": not_before,
        }))
        .unwrap();
        saved.progress = Some(super::super::progress::Progress::launched(
            "execution".into(),
            runner,
            None,
            None,
            now(),
        ));
        saved.store(&service.store, &run).await.unwrap();
        assert_eq!(saved.confirmed_provider_failure().is_some(), !managed);
        if managed {
            let receipt = super::super::execution::read_provider_failure_receipt(
                &service,
                &run,
                &saved,
                Some(now() + 1_000),
            )
            .await
            .unwrap();
            let wrong = crate::background_jobs::controller::TurnReceipt {
                turn_id: "other-turn".to_owned(),
                ..receipt.clone()
            };
            assert!(!saved.record_provider_retry_receipt(&wrong));
            let live = super::super::checkpoint::Checkpoint::new(
                service.store.clone(),
                run.clone(),
                saved.clone(),
            );
            service.shutdown.cancel();
            super::super::execution::confirm_provider_failure(
                &service,
                &live,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
            saved = live.snapshot().await;
        }
        assert_eq!(saved.confirmed_provider_failure(), Some(&cause));
        let id = run.clone();
        service
            .store
            .transaction(move |db| {
                db.change_run(
                    &id,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Queued),
                        session_id: Some(Some("session".into())),
                        retry: Some(None),
                        ..Default::default()
                    },
                )?;
                saved.store_in(db, &id)?;
                assert!(!finish_recovery(db, &id, Some(&saved))?);
                let retry = db.run_state(&id)?.unwrap().retry.unwrap();
                assert_eq!(retry.attempt, 1);
                assert!(retry.next_attempt_at.unwrap() >= not_before);
                assert!(finish_recovery(db, &id, Some(&saved))?);
                assert_eq!(db.run_state(&id)?.unwrap().retry.unwrap().attempt, 1);
                Ok(())
            })
            .await
            .unwrap();
    }
    server.abort();
}

#[tokio::test]
async fn shutdown_preserves_an_in_flight_antigravity_retry_receipt() {
    use axum::{
        Json, Router,
        routing::{delete, get},
    };

    let requested = Arc::new(tokio::sync::Notify::new());
    let release = CancellationToken::new();
    let receipt_started = requested.clone();
    let release_receipt = release.clone();
    let app = Router::new()
        .route(
            "/runs/runner/turn/controller-turn",
            get(move || async move {
                receipt_started.notify_one();
                release_receipt.cancelled().await;
                Json(json!({
                    "attemptId": "runner", "turnId": "controller-turn", "generation": "generation",
                    "code": 1, "logStart": 10, "logEnd": 20,
                }))
            }),
        )
        .route("/runs/runner", delete(|| async { Json(json!({})) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) = fixture_with_runner(url).await;
    service
        .store
        .change_run(
            &run,
            crate::runs::RunChanges {
                recovery_pending: Some(true),
                session_id: Some(Some("saved-session".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let cause = crate::antigravity::retry_cause(&json!({
        "code": "antigravity_model_capacity", "message": "Provider busy", "automaticRecovery": true,
    }))
    .unwrap();
    let mut saved = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "native", "isolated": true },
        "runnerId": "runner", "providerFailureAttempt": "runner",
        "antigravityControllerTurn": "controller-turn", "antigravityRetryExecution": "execution",
        "remainingMs": null, "providerFailed": true, "terminalCode": null, "retryCause": cause,
    }))
    .unwrap();
    saved.progress = Some(super::super::progress::Progress::launched(
        "execution".into(),
        Some("runner".into()),
        None,
        None,
        now(),
    ));
    saved.store(&service.store, &run).await.unwrap();
    let queued = service.store.run(&run).await.unwrap();
    let recovery = tokio::spawn({
        let service = service.clone();
        async move { recover(&service, &queued).await }
    });
    tokio::time::timeout(Duration::from_secs(2), requested.notified())
        .await
        .unwrap();
    service.shutdown.cancel();
    release.cancel();
    let ready = tokio::time::timeout(Duration::from_secs(2), recovery)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(!ready);
    let state = service.store.run_state(&run).await.unwrap();
    assert_eq!(state.retry.unwrap().attempt, 1);
    assert_eq!(state.session_id.as_deref(), Some("saved-session"));
    server.abort();
}

#[tokio::test]
async fn manager_codex_initialization_timeout_can_retry_after_a_previous_guest_turn() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    service
        .store
        .change_run(&run, crate::runs::RunChanges::status(RunStatus::Running))
        .await
        .unwrap();
    let mut saved = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "firecracker", "isolated": true },
        "runnerId": "old-attempt", "controllerTurnId": "old-turn",
        "providerFailureAttempt": "old-attempt", "turnFailureConfirmed": true,
        "remainingMs": null,
    }))
    .unwrap();
    let error = Error::gateway_timeout("Codex initialize request timed out.");
    let failure = crate::run_retry::startup_failure(&error).unwrap();
    let cause = crate::run_retry::Cause::classify(&failure["error"]).unwrap();
    saved.record_manager_startup_failure(&error, Some(cause.clone()));
    saved.store(&service.store, &run).await.unwrap();
    let live = super::super::checkpoint::Checkpoint::new(service.store.clone(), run.clone(), saved);
    super::super::execution::record_failure_fixture(
        &service,
        &live,
        &CancellationToken::new(),
        &error,
        &[],
    )
    .await
    .unwrap();
    let saved = live.snapshot().await;
    assert!(saved.controller_turn_id.is_none());
    assert!(!saved.needs_codex_close_recovery());
    let state = service.store.run_state(&run).await.unwrap();
    assert!(state.session_id.is_none());
    let retry = state.retry.unwrap();
    assert_eq!(retry.attempt, 1);
    assert_eq!(retry.cause, cause);
}

#[tokio::test]
async fn codex_routing_timeout_recovers_from_an_exact_turn_receipt() {
    use axum::{
        Json, Router,
        extract::Path,
        http::{StatusCode, Uri},
        routing::{get, post},
    };
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let closed = Arc::new(AtomicBool::new(false));
    let wait_reads = Arc::new(AtomicUsize::new(0));
    let receipt_reads = Arc::new(AtomicUsize::new(0));
    let slow_exit = Arc::new(std::sync::OnceLock::new());
    let observe_close = closed.clone();
    let request_close = closed.clone();
    let observed_reads = wait_reads.clone();
    let observed_receipts = receipt_reads.clone();
    let app = Router::new()
        .route(
            "/runs/{attempt}/turn/{turn}",
            get(move |uri: Uri, Path((attempt, turn)): Path<(String, String)>| {
                let reads = observed_receipts.clone();
                async move {
                    assert_eq!(uri.query(), Some(crate::runner::CODEX_RECEIPT_QUERY));
                    if reads.fetch_add(1, Ordering::SeqCst) == 0 {
                        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({})));
                    }
                    (StatusCode::OK, Json(json!({
                        "attemptId": attempt, "turnId": if turn == "stale-turn" { "old-turn" } else { &turn },
                        "generation": "generation", "code": 1, "logStart": 10, "logEnd": 20,
                    })))
                }
            }),
        )
        .route(
            "/runs/{attempt}/environment",
            post(move |Json(body): Json<Value>| {
                let closed = request_close.clone();
                async move {
                    assert_eq!(body["operation"], "close");
                    closed.store(true, Ordering::SeqCst);
                    Json(json!({ "event": "accepted", "requestId": body["requestId"] }))
                }
            }),
        )
        .route(
            "/runs/{attempt}/wait",
            post(move |Path(attempt): Path<String>| {
                let closed = observe_close.clone();
                let reads = observed_reads.clone();
                let slow_exit = slow_exit.clone();
                async move {
                    if !matches!(attempt.as_str(), "runner-ready" | "runner-startup-ready") {
                        return (StatusCode::OK, Json(json!({ "StatusCode": 143 })));
                    }
                    if attempt == "runner-ready" && reads.fetch_add(1, Ordering::SeqCst) == 0 {
                        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({})));
                    }
                    assert!(closed.load(Ordering::SeqCst), "Close must be sent before polling");
                    // Outlast both the default HTTP timeout and the previous grace.
                    if attempt == "runner-ready"
                        && slow_exit.get_or_init(tokio::time::Instant::now).elapsed() < Duration::from_secs(55)
                    {
                        return (StatusCode::ACCEPTED, Json(json!({})));
                    }
                    (StatusCode::OK, Json(json!({ "StatusCode": 0 })))
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) = fixture_with_runner(url).await;

    for (attempt, turn, startup, expected_retry) in [
        ("runner-ready", "current-turn", false, Some(1)),
        ("runner-stale", "stale-turn", false, None),
        ("runner-startup-unclean", "startup-turn", true, None),
        ("runner-startup-ready", "startup-ready", true, Some(1)),
    ] {
        closed.store(false, Ordering::SeqCst);
        service
            .store
            .change_run(
                &run,
                crate::runs::RunChanges {
                    status: Some(RunStatus::Running),
                    session_id: Some((!startup).then(|| "saved-session".into())),
                    retry: Some(None),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let error = if startup {
            json!({
                "code": "cairn_startup_timeout", "recoveryPhase": "startup",
                "message": "Codex thread/resume request timed out.",
            })
        } else {
            json!({
                "codexErrorInfo": "other", "message": "workspace routing discovery timed out",
            })
        };
        let cause = crate::run_retry::Cause::classify(&error).unwrap();
        let message = cause.message.clone();
        let saved = RunCheckpoint::from_value(json!({
            "prepared": { "backend": "firecracker", "isolated": true },
            "runnerId": attempt, "providerFailureAttempt": attempt,
            "controllerTurnId": turn,
            "remainingMs": null, "providerFailed": true,
            "lastError": message, "retryCause": cause,
        }))
        .unwrap();
        saved.store(&service.store, &run).await.unwrap();
        let live =
            super::super::checkpoint::Checkpoint::new(service.store.clone(), run.clone(), saved);

        super::super::execution::record_failure_fixture(
            &service,
            &live,
            &CancellationToken::new(),
            &Error::conflict(message),
            &[],
        )
        .await
        .unwrap();

        let state = service.store.run_state(&run).await.unwrap();
        assert_eq!(
            state.retry.map(|retry| retry.attempt),
            expected_retry,
            "receipt requested for {turn}"
        );
        let saved = live.snapshot().await;
        assert_eq!(
            saved.settled().map(|settled| settled.status),
            expected_retry.is_none().then_some(RunStatus::Failed),
        );
        assert_eq!(
            state.session_id.as_deref(),
            (!startup).then_some("saved-session")
        );
        if attempt != "runner-startup-unclean" {
            assert_eq!(closed.load(Ordering::SeqCst), expected_retry.is_some());
        }
    }
    assert!(wait_reads.load(Ordering::SeqCst) > 1);
    assert_eq!(receipt_reads.load(Ordering::SeqCst), 5);
    server.abort();
}

#[tokio::test]
async fn a_recovering_codex_close_leaves_the_scheduler_and_cancellation_responsive() {
    for receipt_pending in [false, true] {
        verify_codex_recovery_cancellation(receipt_pending).await;
    }
}

#[tokio::test]
async fn rejected_codex_close_recovery_fences_wait_for_the_next_scheduler_tick() {
    use crate::attempt_fixture::StoreAttemptFixture;
    use axum::{
        Json, Router,
        http::StatusCode,
        routing::{delete, post},
    };
    use futures_util::FutureExt;
    use std::sync::atomic::AtomicUsize;

    let fences = Arc::new(AtomicUsize::new(0));
    let seen = fences.clone();
    let app = Router::new()
        .route(
            "/runs/runner",
            delete(move || async move {
                seen.fetch_add(1, Ordering::SeqCst);
                StatusCode::CONFLICT
            }),
        )
        .route(
            "/runs/runner/wait",
            post(|| async { Json(json!({ "StatusCode": 143 })) }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) = fixture_with_runner(url).await;
    service
        .store
        .change_run(
            &run,
            crate::runs::RunChanges {
                recovery_pending: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    service
        .store
        .put_attempt_fixture(json!({
            "id": "runner", "runId": run, "leaseRequired": true,
        }))
        .await
        .unwrap();
    let saved = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "firecracker", "isolated": true },
        "runnerId": "runner",
        "providerFailureAttempt": "runner",
        "controllerTurnId": "turn",
        "providerFailed": true,
        "turnFailureConfirmed": true,
        "terminalCode": null,
        "remainingMs": null,
        "codexCloseLeaseUntil": now() - 1,
        "retryCause": crate::run_retry::Cause::classify(&json!({
            "codexErrorInfo": "other", "message": "workspace routing discovery timed out",
        })).unwrap(),
    }))
    .unwrap();
    saved.store(&service.store, &run).await.unwrap();
    let _ = service.worker.wake.notified().now_or_never();
    service.worker.tasks.close();

    for expected in 1..=2 {
        service.worker.tick(&service).await.unwrap();
        tokio::time::timeout(Duration::from_secs(2), service.worker.tasks.wait())
            .await
            .unwrap();
        assert_eq!(fences.load(Ordering::SeqCst), expected);
        let state = service.store.run_state(&run).await.unwrap();
        assert!(state.recovery_pending);
        assert_eq!(
            state.account_wait_reason.as_deref(),
            Some(RECOVERY_WAIT_REASON)
        );
        assert!(service.worker.wake.notified().now_or_never().is_none());
    }
    server.abort();
}

#[tokio::test]
async fn restart_reads_the_codex_exit_after_the_close_lease_expires() {
    use axum::{
        Json, Router,
        http::{StatusCode, Uri},
        routing::{delete, get, post},
    };
    use std::sync::{
        OnceLock,
        atomic::{AtomicBool, AtomicUsize},
    };

    let receipt_started = Arc::new(OnceLock::new());
    let close_started = Arc::new(tokio::sync::Notify::new());
    let close_calls = Arc::new(AtomicUsize::new(0));
    let terminal_ready = Arc::new(AtomicBool::new(false));
    let deleted = Arc::new(AtomicBool::new(false));
    let close = close_started.clone();
    let requests = close_calls.clone();
    let ready = terminal_ready.clone();
    let fenced = deleted.clone();
    let app = Router::new()
        .route(
            "/runs/runner/turn/turn",
            get(move || {
                let started = receipt_started.clone();
                async move {
                    if started.set(tokio::time::Instant::now()).is_ok() {
                        return std::future::pending().await;
                    }
                    if started.get().unwrap().elapsed() < Duration::from_secs(6) {
                        return (StatusCode::SERVICE_UNAVAILABLE, Json(json!({})));
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "attemptId": "runner", "turnId": "turn", "generation": "generation",
                            "code": 1, "logStart": 0, "logEnd": 1,
                        })),
                    )
                }
            }),
        )
        .route(
            "/runs/runner/environment",
            post(move |Json(body): Json<Value>| async move {
                assert_eq!(body["operation"], "close");
                requests.fetch_add(1, Ordering::SeqCst);
                close.notify_one();
                Json(json!({ "event": "accepted", "requestId": body["requestId"] }))
            }),
        )
        .route(
            "/runs/runner/administrative-pause",
            get(|| async { Json(json!({ "administrativePausedMs": 30_000 })) }),
        )
        .route(
            "/runs/runner/wait",
            post(move |uri: Uri| async move {
                assert_eq!(uri.query(), Some(crate::runner::CODEX_CLOSE_WAIT_QUERY));
                if ready.load(Ordering::SeqCst) {
                    return Json(json!({ "StatusCode": 0 }));
                }
                std::future::pending().await
            }),
        )
        .route(
            "/runs/runner",
            delete(move || async move {
                fenced.store(true, Ordering::SeqCst);
                Json(json!({}))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) = fixture_with_runner(url).await;
    service
        .store
        .change_run(
            &run,
            crate::runs::RunChanges {
                recovery_pending: Some(true),
                session_id: Some(Some("saved-session".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let saved = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "firecracker", "isolated": true },
        "runnerId": "runner",
        "providerFailureAttempt": "runner",
        "controllerTurnId": "turn",
        "providerFailed": true,
        "terminalCode": null,
        "remainingMs": 0,
        "recoveryDeadlineMs": now() - 1_000,
        "retryCause": crate::run_retry::Cause::classify(&json!({
            "codexErrorInfo": "other", "message": "workspace routing discovery timed out",
        })).unwrap(),
    }))
    .unwrap();
    saved.store(&service.store, &run).await.unwrap();
    service.worker.tasks.close();
    service.worker.tick(&service).await.unwrap();
    tokio::time::timeout(Duration::from_secs(12), close_started.notified())
        .await
        .unwrap();
    service.shutdown.cancel();
    tokio::time::timeout(Duration::from_secs(2), service.worker.tasks.wait())
        .await
        .unwrap();

    let state = service.store.run_state(&run).await.unwrap();
    assert!(state.recovery_pending);
    assert_eq!(state.session_id.as_deref(), Some("saved-session"));
    assert!(!deleted.load(Ordering::SeqCst));
    let mut saved = RunCheckpoint::load(&service.store, &run)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.turn_failure_confirmed, Some(true));
    assert_eq!(saved.terminal_code, Some(None));
    let run_deadline = saved.recovery_deadline_ms.unwrap();
    assert!(run_deadline > now());
    assert!(saved.codex_close_lease_until.unwrap() > run_deadline);

    // Close finished while the manager was offline. The old guest can no
    // longer renew its lease, but the runner still has its exit receipt.
    saved.codex_close_lease_until = Some(now() - 1);
    saved.store(&service.store, &run).await.unwrap();
    terminal_ready.store(true, Ordering::SeqCst);
    let restarted = Service::new(service.config.clone()).await.unwrap();
    let queued = restarted.store.run(&run).await.unwrap();
    recover_codex_close(&restarted, &queued).await.unwrap();

    let state = restarted.store.run_state(&run).await.unwrap();
    assert_eq!(state.retry.map(|retry| retry.attempt), Some(1));
    assert_eq!(state.session_id.as_deref(), Some("saved-session"));
    assert_eq!(close_calls.load(Ordering::SeqCst), 1);
    assert!(deleted.load(Ordering::SeqCst));
    server.abort();
}

#[tokio::test]
async fn an_unacknowledged_shorter_grant_preserves_the_previous_managers_lease() {
    use crate::attempt_fixture::StoreAttemptFixture;

    let (_root, service, _chat, run, _workspace) = fixture().await;
    service
        .store
        .put_attempt_fixture(json!({
            "id": "runner", "runId": run, "leaseRequired": true, "leaseDurationMs": 300_000,
        }))
        .await
        .unwrap();

    let restarted = Service::new(service.config.clone()).await.unwrap();
    // The manager records its grant before the response reaches the node.
    crate::nodes::record_lease(&restarted, "runner", 100_000)
        .await
        .unwrap();
    let fence_bound = restarted.node_lease_deadlines.lock().await["runner"];
    assert_eq!(fence_bound, restarted.started + Duration::from_secs(303));
}

async fn verify_codex_recovery_cancellation(receipt_pending: bool) {
    use axum::{
        Json, Router,
        routing::{delete, get, post},
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    let observation_started = Arc::new(tokio::sync::Notify::new());
    let release_receipt = Arc::new(tokio::sync::Notify::new());
    let close_sent = Arc::new(AtomicBool::new(false));
    let close = observation_started.clone();
    let receipt_requested = observation_started.clone();
    let pending_receipt = release_receipt.clone();
    let observed_close = close_sent.clone();
    let app = Router::new()
        .route(
            "/runs/runner/turn/turn",
            get(move || {
                let requested = receipt_requested.clone();
                let pending = pending_receipt.clone();
                async move {
                    requested.notify_one();
                    pending.notified().await;
                    Json(json!({
                        "attemptId": "runner", "turnId": "turn", "generation": "generation",
                        "code": 1, "logStart": 0, "logEnd": 1,
                    }))
                }
            }),
        )
        .route(
            "/runs/runner/environment",
            post(move |Json(body): Json<Value>| {
                let close = close.clone();
                let sent = observed_close.clone();
                async move {
                    sent.store(true, Ordering::SeqCst);
                    close.notify_one();
                    Json(json!({ "event": "accepted", "requestId": body["requestId"] }))
                }
            }),
        )
        .route(
            "/runs/runner/wait",
            post(std::future::pending::<Json<Value>>),
        )
        .route("/runs/runner", delete(|| async { Json(json!({})) }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) = fixture_with_runner(url).await;
    service
        .store
        .change_run(
            &run,
            crate::runs::RunChanges {
                status: Some(RunStatus::Queued),
                session_id: Some(Some("saved-session".into())),
                recovery_pending: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let saved = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "firecracker", "isolated": true },
        "runnerId": "runner",
        "providerFailureAttempt": "runner",
        "controllerTurnId": "turn",
        "providerFailed": true,
        "turnFailureConfirmed": (!receipt_pending).then_some(true),
        "remainingMs": null,
        "retryCause": crate::run_retry::Cause::classify(&json!({
            "codexErrorInfo": "other",
            "message": "workspace routing discovery timed out",
        })).unwrap(),
    }))
    .unwrap();
    saved.store(&service.store, &run).await.unwrap();

    tokio::time::timeout(Duration::from_secs(2), service.worker.tick(&service))
        .await
        .unwrap()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), observation_started.notified())
        .await
        .unwrap();
    let recovery_run = run.clone();
    service
        .store
        .read(move |db| {
            let run = db.run(&recovery_run)?.unwrap();
            let lease = super::super::held::execution_lease(db, &run, "runner", 300_000, now())?;
            assert!((1..=100_000).contains(&lease.remaining_ms));
            assert_eq!(
                super::super::held::execution_lease(db, &run, "replaced", 300_000, now())?
                    .remaining_ms,
                0
            );
            Ok(())
        })
        .await
        .unwrap();
    service
        .worker
        .cancel_live(
            &service,
            &run,
            crate::authorization::Authorization::default(),
        )
        .await
        .unwrap();
    release_receipt.notify_one();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let state = service.store.run_state(&run).await.unwrap();
            if state.status == RunStatus::Cancelled {
                assert!(state.retry.is_none());
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let cancelled_run = run.clone();
    service
        .store
        .read(move |db| {
            let run = db.run(&cancelled_run)?.unwrap();
            assert_eq!(
                super::super::held::execution_lease(db, &run, "runner", 300_000, now())?
                    .remaining_ms,
                0
            );
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(close_sent.load(Ordering::SeqCst), !receipt_pending);
    if receipt_pending {
        let saved = RunCheckpoint::load(&service.store, &run).await.unwrap();
        assert!(saved.is_none_or(|saved| saved.turn_failure_confirmed.is_none()));
    }
    service.shutdown.cancel();
    server.abort();
}

#[tokio::test]
async fn restart_after_an_antigravity_follow_up_refusal_cannot_reopen_resume() {
    let (_root, service, chat, run, _workspace) = fixture().await;
    service
        .store
        .transaction(move |db| {
            for (cancel, budget, status) in [
                (None, None, RunStatus::Failed),
                (None, Some(0), RunStatus::Failed),
                (Some(1), None, RunStatus::Cancelled),
            ] {
                db.change_run(
                    &run,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Queued),
                        session_id: Some(Some("session".into())),
                        resume_available: Some(true),
                        cancel_requested_at: Some(cancel),
                        boundary: Some(json!({"chatExecution":{"messageId":"initial"}})),
                        ..Default::default()
                    },
                )?;
                let saved = RunCheckpoint::from_value(json!({
                    "prepared": {"backend":"native","isolated":true},
                    "runnerId":"antigravity-attempt",
                    "remainingMs":budget,
                    "terminalCode":1,
                    "providerFailed":true,
                    "lastError":"The provider failed.",
                    "antigravityFreshInputFor":"initial",
                }))?;
                saved.store_in(db, &run)?;
                assert!(!finish_recovery(db, &run, Some(&saved))?);
                let current = db.run_state(&run)?.unwrap();
                assert_eq!(current.status, status);
                assert!(!current.resume_available);
                assert!(
                    crate::chats::skips_replay(db, &chat, &db.run(&run)?.unwrap())?,
                    "unpausing the queue must not resubmit the refused turn"
                );
                assert_eq!(
                    super::super::control::requeue(db, &run, None, None, None, None)
                        .unwrap_err()
                        .message,
                    crate::antigravity::FRESH_INPUT_MESSAGE
                );
            }
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn expired_provider_retry_during_settlement_keeps_the_expiry_outcome() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    service
        .store
        .transaction(move |db| {
            let cause = crate::run_retry::Cause::classify(
                &json!({"code": "server_error", "message": "Provider unavailable"}),
            )
            .unwrap();
            let retry = crate::run_retry::Retry::next(
                None,
                cause.clone(),
                now() - crate::run_retry::MAX_RECOVERY_MS - 1,
            )
            .unwrap();
            db.change_run(
                &run,
                crate::runs::RunChanges {
                    status: Some(RunStatus::Queued),
                    session_id: Some(Some("session".into())),
                    retry: Some(Some(retry)),
                    ..Default::default()
                },
            )?;
            let saved = RunCheckpoint::from_value(json!({
                "prepared": {"backend": "native", "isolated": true},
                "runnerId": "fenced-attempt",
                "remainingMs": null,
                "providerFailed": true,
                "lastError": "Provider unavailable",
                "retryCause": cause,
            }))?;
            saved.store_in(db, &run)?;
            assert!(!finish_recovery(db, &run, Some(&saved))?);
            let current = db.run_state(&run)?.unwrap();
            assert_eq!(current.status, RunStatus::Failed);
            assert!(current.error.unwrap().contains("10-minute limit"));
            assert!(current.retry.unwrap().next_attempt_at.is_none());
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn an_unresolved_antigravity_retry_that_expires_requests_fresh_input() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    service.store.transaction(move |db| {
        let run_wire = db.run(&run)?.unwrap();
        let turn = crate::waits::execution_id(&run_wire).as_str().unwrap_or(&run);
        let saved = RunCheckpoint {
            antigravity_paid_turn: Some(turn.into()),
            ..Default::default()
        };
        saved.store_in(db, &run)?;
        let cause = crate::run_retry::Cause::classify(
            &json!({"code": "server_error", "message": "The Antigravity model is temporarily unavailable."}),
        ).unwrap();
        let mut retry = crate::run_retry::Retry::next(
            None, cause, now() - crate::run_retry::MAX_RECOVERY_MS - 1,
        ).unwrap();
        retry.next_attempt_at = None;
        db.change_run(&run, crate::runs::RunChanges {
            status: Some(RunStatus::Queued),
            retry: Some(Some(retry)),
            resume_available: Some(true),
            ..Default::default()
        })?;
        assert!(super::super::retry::expire_in(db, &run)?);
        let current = db.run_state(&run)?.unwrap();
        assert_eq!(current.status, RunStatus::Failed);
        assert_eq!(current.error.as_deref(), Some(crate::antigravity::RETRY_UNCONFIRMED_MESSAGE));
        assert!(!current.resume_available);
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn a_reconciliation_past_the_retry_window_stays_uncertain() {
    for reconciling in [false, true] {
        let (_root, service, _chat, id, _workspace) = fixture().await;
        service
            .store
            .transaction(move |db| {
                let cause = crate::run_retry::Cause::classify(&json!({
                    "code": "server_error", "message": "Provider unavailable",
                }))
                .unwrap();
                let retry = crate::run_retry::Retry::next(
                    None,
                    cause,
                    now() - crate::run_retry::MAX_RECOVERY_MS - 1,
                );
                db.change_run(
                    &id,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Queued),
                        session_id: Some(Some("session".into())),
                        retry: Some(retry),
                        resume_available: Some(true),
                        ..Default::default()
                    },
                )?;
                let history = reconciling.then(|| {
                    json!({
                        "messageId": "input", "sessionId": "session",
                        "provider": "claude", "requireSaved": true,
                    })
                });
                let saved = RunCheckpoint::from_value(json!({
                    "prepared": { "backend": "native", "isolated": true },
                    "launched": true, "launchedTurn": "input",
                    "nativeResume": { "state": "preparing", "deadline": now() + 60_000 },
                    "nativeHistory": history,
                }))?;
                saved.store_in(db, &id)?;
                assert!(super::super::retry::expire_in(db, &id)?);
                let state = db.run_state(&id)?.unwrap();
                assert_eq!(state.status, RunStatus::Failed);
                assert_eq!(
                    state.error.as_deref(),
                    Some(if reconciling {
                        crate::worker::checkpoint::NativeResume::UNCERTAIN_MESSAGE
                    } else {
                        crate::run_retry::CHAT_RECOVERY_EXPIRED
                    })
                );
                assert_eq!(state.resume_available, !reconciling);
                Ok(())
            })
            .await
            .unwrap();
        service.shutdown.cancel();
    }
}

#[tokio::test]
async fn native_quota_rotation_survives_restart_before_replacement_placement() {
    let (_root, service, _chat, id, _workspace) = fixture().await;
    service
        .store
        .transaction(move |db| {
            let deadline = now() + 120_000;
            let cause = crate::run_retry::Cause::classify(&json!({
                "code": "server_error", "message": "Provider unavailable",
            }))
            .unwrap();
            let mut retry = crate::run_retry::Retry::next(
                None,
                cause,
                now() - crate::run_retry::MAX_RECOVERY_MS - 1,
            )
            .unwrap();
            retry.next_attempt_at = None;
            db.change_run(
                &id,
                crate::runs::RunChanges {
                    session_id: Some(Some("saved-session".into())),
                    retry: Some(Some(retry.clone())),
                    recovery_pending: Some(true),
                    ..Default::default()
                },
            )?;
            let saved = RunCheckpoint::from_value(json!({
                "prepared": { "backend": "native", "isolated": true },
                "runnerId": "attempt",
                "providerFailureAttempt": "attempt",
                "controllerTurnId": "turn",
                "providerFailed": true,
                "codexQuota": true,
                "turnFailureConfirmed": true,
                "terminalCode": 0,
                "remainingMs": 120_000,
                "recoveryDeadlineMs": deadline,
                "nativeResume": { "state": "dispatched", "deadline": deadline },
                "nativeRecoveryTurn": "turn",
            }))?;
            saved.store_in(db, &id)?;
            assert!(finish_recovery(db, &id, Some(&saved))?);

            // A restart while the replacement is still preparing its placement
            // must not interpret the previous Close as a missing completion.
            let next = RunCheckpoint::load_in(db, &id)?.unwrap();
            assert_eq!(next.account_wait_deadline(), Some(deadline));
            assert!(next.terminal_code().is_none());
            assert!(!super::super::retry::expire_in(db, &id)?);
            assert_eq!(db.run_state(&id)?.unwrap().retry, Some(retry));
            assert!(!next.native_replay_refused());
            assert!(finish_recovery(db, &id, Some(&next))?);
            assert_eq!(db.run_state(&id)?.unwrap().status, RunStatus::Queued);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn confirmed_terminal_provider_failure_never_becomes_success_from_controller_zero() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    for code in [None, Some(0)] {
        let id = run.clone();
        service
            .store
            .transaction(move |db| {
                db.change_run(&id, crate::runs::RunChanges::status(RunStatus::Queued))?;
                let saved = RunCheckpoint::from_value(json!({
                    "prepared":{"backend":"native","isolated":true},"runnerId":"same-attempt",
                    "remainingMs":null,"terminalCode":code,"providerFailed":true,
                    "lastError":"Permission denied","retryCause":null
                }))?;
                saved.store_in(db, &id)?;
                assert!(!finish_recovery(db, &id, Some(&saved))?);
                assert_eq!(db.run_state(&id)?.unwrap().status, RunStatus::Failed);
                assert_eq!(
                    RunCheckpoint::load_in(db, &id)?
                        .unwrap()
                        .controller_recoveries(),
                    0
                );
                Ok(())
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn interrupted_observations_keep_a_durable_per_attempt_limit() {
    use axum::{Router, extract::Request, response::IntoResponse, routing::any};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let entered = Arc::new(tokio::sync::Notify::new());
    let reads = Arc::new(AtomicUsize::new(0));
    let (seen, count) = (entered.clone(), reads.clone());
    let app = Router::new().fallback(any(move |request: Request| {
        let (seen, count) = (seen.clone(), count.clone());
        async move {
            if request.method() == "DELETE" {
                return axum::http::StatusCode::NO_CONTENT.into_response();
            }
            count.fetch_add(1, Ordering::SeqCst);
            seen.notify_one();
            std::future::pending::<axum::response::Response>().await
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    let saved = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "native", "isolated": true },
        "runnerId": "old-attempt", "completed": true, "controllerRecoveries": 3,
        "remainingMs": null,
    }))
    .unwrap();
    saved.store(&service.store, &run).await.unwrap();
    let (s, id) = (service.clone(), run.clone());
    let task = tokio::spawn(async move { recover(&s, &s.store.run(&id).await.unwrap()).await });
    entered.notified().await;
    task.abort();
    let _ = task.await;
    let saved = RunCheckpoint::load(&service.store, &run)
        .await
        .unwrap()
        .unwrap();
    assert!(saved.terminal_code.is_none());
    let observation = saved.controller_observation.unwrap();
    assert_eq!(observation.requests, 1);
    assert!(observation.in_flight);
    assert!(
        !recover(&service, &service.store.run(&run).await.unwrap())
            .await
            .unwrap()
    );
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert_eq!(
        service.store.run_state(&run).await.unwrap().status,
        RunStatus::Failed
    );
    service.shutdown.cancel();
    server.abort();
}

#[tokio::test]
async fn recovery_deadline_stops_further_controller_observations() {
    use axum::{Router, extract::Request, response::IntoResponse, routing::any};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let reads = Arc::new(AtomicUsize::new(0));
    let count = reads.clone();
    let app = Router::new().fallback(any(move |request: Request| {
        let count = count.clone();
        async move {
            if request.method() == "DELETE" {
                return axum::http::StatusCode::NO_CONTENT.into_response();
            }
            if request.uri().path().ends_with("/administrative-pause") {
                return axum::http::StatusCode::NOT_FOUND.into_response();
            }
            count.fetch_add(1, Ordering::SeqCst);
            std::future::pending::<axum::response::Response>().await
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    let saved = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "native", "isolated": true }, "runnerId": "old-attempt",
        "completed": false, "remainingMs": 200,
    }))
    .unwrap();
    saved.store(&service.store, &run).await.unwrap();
    assert!(
        !recover(&service, &service.store.run(&run).await.unwrap())
            .await
            .unwrap()
    );
    // The deadline can expire before the first request is sent; either way
    // it must prevent a second observation.
    assert!(reads.load(Ordering::SeqCst) <= 1);
    let state = service.store.run_state(&run).await.unwrap();
    assert_eq!(state.status, RunStatus::Failed);
    assert_eq!(state.error.as_deref(), Some("Run exceeded its time limit."));
    service.shutdown.cancel();
    server.abort();
}

#[tokio::test]
async fn expired_recovery_deadline_never_observes_controller() {
    use axum::{Router, extract::Request, response::IntoResponse, routing::any};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let reads = Arc::new(AtomicUsize::new(0));
    let pause_reads = Arc::new(AtomicUsize::new(0));
    let count = reads.clone();
    let pause_count = pause_reads.clone();
    let app = Router::new().fallback(any(move |request: Request| {
        let count = count.clone();
        let pause_count = pause_count.clone();
        async move {
            if request.method() == "DELETE" {
                return axum::http::StatusCode::NO_CONTENT.into_response();
            }
            if request.method() == "GET"
                && request.uri().path() == "/runs/old-attempt/administrative-pause"
            {
                pause_count.fetch_add(1, Ordering::SeqCst);
                return axum::http::StatusCode::NOT_FOUND.into_response();
            }
            count.fetch_add(1, Ordering::SeqCst);
            std::future::pending::<axum::response::Response>().await
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for (in_budget, expected) in [(false, "Run exceeded its time limit."), (true, "ENOSPC")] {
        let (_root, service, _chat, run, _workspace) =
            fixture_with_runner(format!("http://{address}")).await;
        let mut checkpoint_value = json!({
            "prepared": { "backend": "native", "isolated": true }, "runnerId": "old-attempt",
            "completed": false, "remainingMs": 200,
        });
        if in_budget {
            checkpoint_value["terminalDiskFailureInBudget"] = json!(true);
            checkpoint_value["providerFailed"] = json!(true);
            checkpoint_value["lastError"] = json!("ENOSPC");
        }
        let mut saved = RunCheckpoint::from_value(checkpoint_value).unwrap();
        saved.recovery_deadline_ms = Some(now() - 1);
        saved.store(&service.store, &run).await.unwrap();
        assert!(
            !recover(&service, &service.store.run(&run).await.unwrap())
                .await
                .unwrap()
        );
        assert!(pause_reads.load(Ordering::SeqCst) > 0);
        assert_eq!(reads.load(Ordering::SeqCst), 0);
        let state = service.store.run_state(&run).await.unwrap();
        assert_eq!(state.status, RunStatus::Failed);
        assert_eq!(state.error.as_deref(), Some(expected));
        assert!(state.retry.is_none());
        service.shutdown.cancel();
    }
    server.abort();
}

#[tokio::test]
async fn recovery_pause_counter_is_durable_monotone_and_attempt_scoped() {
    use axum::{Router, response::IntoResponse, routing::any};
    use std::sync::atomic::{AtomicU64, Ordering};
    let counter = Arc::new(AtomicU64::new(100));
    let value = counter.clone();
    let app = Router::new().fallback(any(move || {
        let value = value.clone();
        async move {
            let total = value.load(Ordering::SeqCst);
            if total == u64::MAX {
                return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            axum::Json(json!({ "administrativePausedMs": total })).into_response()
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    let deadline = now() + 10_000;
    let mut saved = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "native", "isolated": true },
        "runnerId": "old-attempt", "remainingMs": 10000,
        "recoveryDeadlineMs": deadline,
        "administrativePauseObservation": { "attempt": "old-attempt", "totalMs": 40 }
    }))
    .unwrap();
    saved.store(&service.store, &run).await.unwrap();
    for (total, expected) in [
        (100, deadline + 60),
        (100, deadline + 60),
        (50, deadline + 60),
        (u64::MAX, deadline + 60),
        (130, deadline + 90),
    ] {
        counter.store(total, Ordering::SeqCst);
        assert_eq!(
            refresh_recovery_pause(&service, &run, Some(&saved))
                .await
                .unwrap(),
            Some(expected)
        );
        saved = RunCheckpoint::load(&service.store, &run)
            .await
            .unwrap()
            .unwrap();
    }
    let stale = saved.clone();
    saved.runner_id = Some(Some("new-attempt".into()));
    saved.store(&service.store, &run).await.unwrap();
    counter.store(20, Ordering::SeqCst);
    assert_eq!(
        refresh_recovery_pause(&service, &run, Some(&stale))
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        refresh_recovery_pause(&service, &run, Some(&saved))
            .await
            .unwrap(),
        Some(deadline + 110)
    );
    let reloaded = RunCheckpoint::load(&service.store, &run)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        refresh_recovery_pause(&service, &run, Some(&reloaded))
            .await
            .unwrap(),
        Some(deadline + 110)
    );
    service.shutdown.cancel();
    server.abort();
}

#[tokio::test]
async fn admin_pause_during_recovery_does_not_spend_budget() {
    use axum::{Router, extract::Request, response::IntoResponse, routing::any};
    let started = std::time::Instant::now();
    let app = Router::new().fallback(any(move |request: Request| async move {
        if request.uri().path().ends_with("/administrative-pause") {
            let paused_ms = started.elapsed().as_millis() as u64;
            return axum::Json(json!({ "administrativePausedMs": paused_ms })).into_response();
        }
        if request.uri().path().ends_with("/wait") {
            return std::future::pending::<axum::response::Response>().await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        axum::http::StatusCode::NO_CONTENT.into_response()
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    let saved = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "native", "isolated": true }, "runnerId": "old-attempt",
        "completed": false, "remainingMs": 200,
        "administrativePauseObservation": { "attempt": "old-attempt", "totalMs": 0 },
    }))
    .unwrap();
    saved.store(&service.store, &run).await.unwrap();
    service
        .store
        .change_run(
            &run,
            crate::runs::RunChanges {
                session_id: Some(Some("saved-session".into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let ready = recover(&service, &service.store.run(&run).await.unwrap())
        .await
        .unwrap();
    let state = service.store.run_state(&run).await.unwrap();
    let final_checkpoint = RunCheckpoint::load(&service.store, &run).await.unwrap();
    assert!(ready, "state={state:?} checkpoint={final_checkpoint:?}");
    assert_eq!(state.status, RunStatus::Queued);
    service.shutdown.cancel();
    server.abort();
}

#[tokio::test]
async fn failed_fences_spend_the_same_durable_deadline() {
    use axum::{Router, routing::any};
    use std::sync::atomic::{AtomicBool, Ordering};
    let allow = Arc::new(AtomicBool::new(false));
    let enabled = allow.clone();
    let app = Router::new().fallback(any(move || {
        let enabled = enabled.clone();
        async move {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if enabled.load(Ordering::SeqCst) {
                axum::http::StatusCode::NO_CONTENT
            } else {
                axum::http::StatusCode::SERVICE_UNAVAILABLE
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    let saved = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "native", "isolated": true },
        "runnerId": "old-attempt", "completed": true, "terminalCode": 0,
        "controllerRecoveryReservation": "old-attempt", "controllerRecoveries": 1,
        "remainingMs": 350,
    }))
    .unwrap();
    saved.store(&service.store, &run).await.unwrap();
    service
        .store
        .change_run(
            &run,
            crate::runs::RunChanges {
                account_wait_reason: Some(Some(RETRY_AFTER_STOP.into())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut previous = 350;
    for index in 0..2 {
        assert!(
            !recover_or_wait(&service, &service.store.run(&run).await.unwrap())
                .await
                .unwrap()
        );
        let saved = RunCheckpoint::load(&service.store, &run)
            .await
            .unwrap()
            .unwrap();
        let remaining = saved.remaining_ms.flatten().unwrap();
        assert!(remaining <= previous && (index != 0 || remaining < previous));
        assert!(saved.recovery_deadline_ms.is_some());
        assert_eq!(
            service.store.run_state(&run).await.unwrap().status,
            RunStatus::Queued
        );
        previous = remaining;
    }
    assert_eq!(previous, 0);
    assert_eq!(
        service
            .store
            .run_state(&run)
            .await
            .unwrap()
            .account_wait_reason
            .as_deref(),
        Some(EXPIRED_RECOVERY_WAIT)
    );
    allow.store(true, Ordering::SeqCst);
    assert!(
        !recover(&service, &service.store.run(&run).await.unwrap())
            .await
            .unwrap()
    );
    let state = service.store.run_state(&run).await.unwrap();
    assert_eq!(state.status, RunStatus::Failed);
    assert_eq!(state.error.as_deref(), Some("Run exceeded its time limit."));
    service.shutdown.cancel();
    server.abort();
}

async fn record_refused_native_preparation(
    service: &Service,
    run: &str,
    process: Option<recovery::ProcessIdentity>,
) -> (String, RunCheckpoint) {
    use crate::node_fixture::DbNodeFixture;
    let node = crate::config::id();
    let attempt = crate::config::id();
    let mut saved = RunCheckpoint::fresh(None);
    saved.prepared = Some(Some(json!({"backend":"native","isolated":true})));
    saved.runner_id = Some(Some(attempt.clone()));
    saved.node_id = Some(Some(node.clone()));
    saved.process = process.map(Some);
    saved.start_rejected = Some(true);
    saved.native_preparation_refused_at = Some(now());
    saved.store(&service.store, run).await.unwrap();
    let run_id = run.to_owned();
    let testing_attempt = attempt.clone();
    service
        .store
        .transaction(move |db| {
            db.put_node_fixture(&json!({
                "id": node, "executionReady": false, "capabilities": {"backend":"native"},
            }))?;
            db.put_attempt_fixture(&json!({
                "id": testing_attempt, "runId": run_id, "nodeId": node, "released": false,
                "diskMaterialized": true,
            }))?;
            db.change_run(
                &run_id,
                crate::runs::RunChanges {
                    recovery_pending: Some(true),
                    ..Default::default()
                },
            )?;
            Ok(())
        })
        .await
        .unwrap();
    (attempt, saved)
}

#[tokio::test]
async fn released_native_preparation_recovers_after_the_old_node_goes_offline() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    let (attempt, saved) = record_refused_native_preparation(&service, &run, None).await;
    // Recovery must get as far as fencing when the node drops out before
    // the first DELETE, but readiness alone does not grant a new attempt.
    let queued_run = service.store.run(&run).await.unwrap();
    assert!(
        crate::nodes::moves::node_ready_for_attempt(&service, &queued_run, Some(&saved))
            .await
            .unwrap()
    );
    assert!(
        !service
            .store
            .attempt(&attempt)
            .await
            .unwrap()
            .unwrap()
            .released
    );
    crate::nodes::placement::release(&service, &attempt)
        .await
        .unwrap();
    assert!(
        !service
            .store
            .attempt(&attempt)
            .await
            .unwrap()
            .unwrap()
            .disk_materialized
    );
    service.worker.tick(&service).await.unwrap();
    let state = service.store.run_state(&run).await.unwrap();
    assert_eq!(state.status, RunStatus::Queued);
    assert!(!state.recovery_pending);
    service.shutdown.cancel();
}

#[tokio::test]
async fn refused_native_preparation_fences_its_saved_process_and_offline_lease() {
    use axum::{Router, http::StatusCode, routing::delete};

    let relay = Router::new().route(
        "/internal/execution/{node}/runs/{attempt}",
        delete(|| async { StatusCode::SERVICE_UNAVAILABLE }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, relay).await.unwrap() });
    let (_root, service, _chat, run, _workspace) =
        fixture_with_urls(format!("http://{address}"), String::new()).await;
    let mut client = tokio::process::Command::new("sleep")
        .arg("60")
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let process = recovery::process_identity(client.id().unwrap())
        .await
        .unwrap()
        .unwrap();
    let (attempt, _) = record_refused_native_preparation(&service, &run, Some(process)).await;

    let queued = service.store.run(&run).await.unwrap();
    let error = recover(&service, &queued).await.unwrap_err();
    assert!(error.message.contains("previous VM execution lease"));
    assert!(client.try_wait().unwrap().is_some());
    assert!(
        !service
            .store
            .attempt(&attempt)
            .await
            .unwrap()
            .unwrap()
            .released
    );

    service.node_lease_deadlines.lock().await.insert(
        attempt.clone(),
        tokio::time::Instant::now() - Duration::from_secs(30),
    );
    assert!(recover(&service, &queued).await.unwrap());
    let released = service.store.attempt(&attempt).await.unwrap().unwrap();
    assert!(released.released);
    assert!(!released.disk_materialized);
    let state = service.store.run_state(&run).await.unwrap();
    assert_eq!(state.status, RunStatus::Queued);
    assert!(!state.recovery_pending);
    service.shutdown.cancel();
    server.abort();
}

#[tokio::test]
async fn restart_recovers_manager_seed_before_native_placement_without_a_local_runner() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    assert!(service.config.runner_url.is_empty());
    let saved = RunCheckpoint::from_value(json!({
        "prepared": {"backend": "native", "isolated": true, "preparedBeforePlacement": true},
    }))
    .unwrap();
    saved.store(&service.store, &run).await.unwrap();
    service
        .store
        .change_run(&run, crate::runs::RunChanges::status(RunStatus::Running))
        .await
        .unwrap();
    service
        .store
        .transaction(super::super::restore_after_restart)
        .await
        .unwrap();

    let interrupted = service.store.run(&run).await.unwrap();
    assert_eq!(interrupted["recoveryPending"], true);
    assert!(super::recover(&service, &interrupted).await.unwrap());
    let state = service.store.run_state(&run).await.unwrap();
    assert_eq!(state.status, RunStatus::Queued);
    assert!(!state.recovery_pending);
    service.shutdown.cancel();
}

#[tokio::test]
async fn capacity_wait_before_reservation_does_not_recover_a_local_runner() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    let mut saved = RunCheckpoint::fresh(None);
    saved.prepared = Some(Some(json!({"backend":"native","isolated":true})));
    let checkpoint =
        super::super::checkpoint::Checkpoint::new(service.store.clone(), run.clone(), saved);
    let cancel = CancellationToken::new();
    let error = Error::unavailable(format!(
        "{} has room to stage this workspace.",
        crate::nodes::placement::NO_CAPACITY
    ));
    crate::worker::execution::record_failure_fixture(&service, &checkpoint, &cancel, &error, &[])
        .await
        .unwrap();
    let state = service.store.run_state(&run).await.unwrap();
    assert_eq!(state.status, RunStatus::Queued);
    assert!(!state.recovery_pending);
    assert!(
        RunCheckpoint::load(&service.store, &run)
            .await
            .unwrap()
            .unwrap()
            .runner_id()
            .is_none()
    );
    service.worker.tick(&service).await.unwrap();
    assert!(
        !service
            .store
            .run_state(&run)
            .await
            .unwrap()
            .recovery_pending
    );
    service.shutdown.cancel();
}

#[tokio::test]
async fn recovery_fences_completed_failed_turn() {
    use axum::{Router, routing::any};
    let app = Router::new().fallback(any(|| async { axum::http::StatusCode::NO_CONTENT }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    for (terminal_code, cancelled) in [(70, false), (0, false), (70, true), (0, true)] {
        let saved = RunCheckpoint::from_value(json!({
            "prepared": { "backend": "native", "isolated": true },
            "runnerId": "old-attempt", "completed": true, "terminalCode": terminal_code,
            "controllerRecoveries": 3, "remainingMs": null,
        }))
        .unwrap();
        saved.store(&service.store, &run).await.unwrap();
        service
            .store
            .change_run(
                &run,
                crate::runs::RunChanges {
                    status: Some(RunStatus::Queued),
                    cancel_requested_at: Some(cancelled.then(now)),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(
            !recover(&service, &service.store.run(&run).await.unwrap())
                .await
                .unwrap()
        );
        let state = service.store.run_state(&run).await.unwrap();
        assert_eq!(
            state.status,
            if cancelled {
                RunStatus::Cancelled
            } else if terminal_code == 0 {
                RunStatus::Succeeded
            } else {
                RunStatus::Failed
            }
        );
        let current = RunCheckpoint::load(&service.store, &run)
            .await
            .unwrap()
            .unwrap();
        assert!(current.completed());
        assert_eq!(current.terminal_code(), Some(terminal_code));
    }
    service.shutdown.cancel();
    server.abort();
}

#[tokio::test]
async fn failed_observation_commit_does_not_repeat_network_reads() {
    use axum::{Router, extract::Request, response::IntoResponse, routing::any};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let reads = Arc::new(AtomicUsize::new(0));
    let seen = reads.clone();
    let app = Router::new().fallback(any(move |request: Request| {
        let seen = seen.clone();
        async move {
            if request.method() == "DELETE" {
                return axum::http::StatusCode::NO_CONTENT.into_response();
            }
            seen.fetch_add(1, Ordering::SeqCst);
            axum::Json(json!({ "StatusCode": 0 })).into_response()
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    let saved = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "native", "isolated": true },
        "runnerId": "old-attempt", "completed": true, "controllerRecoveries": 3,
        "remainingMs": null,
    }))
    .unwrap();
    saved.store(&service.store, &run).await.unwrap();
    service.store.write(|db| {
        db.0.execute_batch("CREATE TRIGGER refuse_checkpoint BEFORE UPDATE ON conversation_checkpoints WHEN json_extract(OLD.state, '$.controllerObservation.requests') >= 1 BEGIN SELECT RAISE(ABORT, 'fixture write refused'); END")?;
        Ok(())
    }).await.unwrap();
    for _ in 0..2 {
        let _ = recover(&service, &service.store.run(&run).await.unwrap()).await;
    }
    service
        .store
        .write(|db| {
            db.0.execute_batch("DROP TRIGGER refuse_checkpoint")?;
            Ok(())
        })
        .await
        .unwrap();
    assert!(
        !recover(&service, &service.store.run(&run).await.unwrap())
            .await
            .unwrap()
    );
    assert_eq!(
        reads.load(Ordering::SeqCst),
        1,
        "a refused write must stop further observations"
    );
    service.shutdown.cancel();
    server.abort();
}

#[tokio::test]
async fn shutdown_during_recovery_observation_preserves_pending_result() {
    use axum::{Router, routing::any};
    let entered = Arc::new(tokio::sync::Notify::new());
    let seen = entered.clone();
    let app = Router::new().fallback(any(move || {
        let seen = seen.clone();
        async move {
            seen.notify_one();
            std::future::pending::<()>().await;
            axum::http::StatusCode::OK
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    let saved = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "native", "isolated": true },
        "runnerId": "old-attempt", "completed": true, "controllerRecoveries": 3,
        "remainingMs": null,
    }))
    .unwrap();
    saved.store(&service.store, &run).await.unwrap();
    let (s, id) = (service.clone(), run.clone());
    let task = tokio::spawn(async move { recover(&s, &s.store.run(&id).await.unwrap()).await });
    entered.notified().await;
    service.shutdown.cancel();
    let _ = task.await.unwrap();
    let saved = RunCheckpoint::load(&service.store, &run)
        .await
        .unwrap()
        .unwrap();
    assert!(
        saved.terminal_code.is_none(),
        "shutdown must leave observation pending"
    );
    let observation = saved.controller_observation.unwrap();
    assert_eq!(observation.attempt, "old-attempt");
    assert_eq!(observation.requests, 1);
    assert!(!observation.in_flight);
    server.abort();
}

#[tokio::test]
async fn scheduled_provider_retries_do_not_spend_controller_recovery_reservations() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    service.store.transaction(move |db| {
        let cause = crate::run_retry::Cause::classify(&json!({"code":"request_timeout","message":"fixture provider timeout"})).unwrap();
        let mut retry = None;
        for attempt in 1..=crate::run_retry::MAX_ATTEMPTS {
            retry = crate::run_retry::Retry::next(retry.as_ref(), cause.clone(), now());
            assert_eq!(retry.as_ref().unwrap().attempt, attempt);
            db.change_run(&run, crate::runs::RunChanges::retry(retry.clone()))?;
            let saved = RunCheckpoint::from_value(json!({
                "prepared": {"backend":"native","isolated":true}, "runnerId":format!("attempt-{attempt}"),
                "remainingMs":null,"completed":false,"terminalCode":1,"controllerRecoveries":3,
                "providerFailureAttempt":format!("attempt-{attempt}"),
                "providerRetryReservation":format!("attempt-{attempt}"),
                "retryCause":cause,
            }))?;
            saved.store_in(db, &run)?;
            assert!(finish_recovery(db, &run, Some(&saved))?);
            let saved = RunCheckpoint::load_in(db, &run)?.unwrap();
            assert_eq!(saved.controller_recoveries(), 3);
            assert!(!saved.has_controller_recovery_reservation());
        }
        Ok(())
    }).await.unwrap();
}

#[test]
fn recovery_observation_is_capped_by_the_remaining_execution_deadline() {
    assert_eq!(recovery_observation_limit(None), Duration::from_secs(5));
    assert_eq!(recovery_observation_limit(Some(now() - 1)), Duration::ZERO);
    assert!(recovery_observation_limit(Some(now() + 100)) <= Duration::from_millis(100));
}

#[tokio::test]
async fn cancellation_interrupts_a_pending_scheduler_observation() {
    use axum::{Router, routing::any};
    let entered = Arc::new(tokio::sync::Notify::new());
    let app = Router::new().fallback(any({
        let entered = entered.clone();
        move || {
            let entered = entered.clone();
            async move {
                entered.notify_one();
                std::future::pending::<axum::http::StatusCode>().await
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    RunCheckpoint::from_value(json!({
        "prepared":{"backend":"native","isolated":true},"runnerId":"old-attempt","remainingMs":null
    }))
    .unwrap()
    .store(&service.store, &run)
    .await
    .unwrap();
    let (s, id) = (service.clone(), run.clone());
    let task = tokio::spawn(async move { recover(&s, &s.store.run(&id).await.unwrap()).await });
    tokio::time::timeout(Duration::from_secs(3), entered.notified())
        .await
        .unwrap();
    service
        .store
        .change_run(
            &run,
            crate::runs::RunChanges::cancel_requested_at(Some(now())),
        )
        .await
        .unwrap();
    // Fencing may fail against this deliberately silent fake controller. We
    // assert the pending observation itself was released promptly.
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let saved = RunCheckpoint::load(&service.store, &run)
                .await
                .unwrap()
                .unwrap();
            if saved
                .controller_observation
                .as_ref()
                .is_some_and(|observation| !observation.in_flight)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("cancellation must interrupt the read before its five-second deadline");
    task.abort();
    let _ = task.await;
    server.abort();
}

#[tokio::test]
async fn delayed_native_interruption_reports_progress_only_for_reserved_recovery() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    service
        .store
        .transaction(move |db| {
            for (reserved, remaining, retry) in [
                (true, None, true),
                (true, Some(0), false),
                (false, None, false),
            ] {
                db.change_run(
                    &run,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Queued),
                        recovery_pending: Some(true),
                        ..Default::default()
                    },
                )?;
                let saved = RunCheckpoint::from_value(json!({
                    "prepared": { "backend": "native", "isolated": true },
                    "runnerId": "attempt", "terminalCode": 75, "controllerRecoveries": 3,
                    "controllerRecoveryReservation": reserved.then_some("attempt"),
                    "pendingNativeStartError": "Connection interrupted", "remainingMs": remaining,
                }))?;
                saved.store_in(db, &run)?;
                assert_eq!(finish_recovery(db, &run, Some(&saved))?, retry);
                let events = db.events_fixture(&run, 0, 100)?;
                let event = events
                    .iter()
                    .rev()
                    .find(|e| e["text"] == "Connection interrupted")
                    .unwrap();
                assert_eq!(event["type"], if retry { "status" } else { "error" });
            }
            Ok(())
        })
        .await
        .unwrap();
    service.shutdown.cancel();
}

#[tokio::test]
async fn recovered_interruption_respects_controller_recovery_ceiling() {
    let (_root, service, chat, run, _workspace) = fixture().await;
    for recoveries in [2, 3] {
        for code in [75, 143] {
            for (cancel, remaining) in [(false, None), (true, None), (false, Some(0))] {
                let id = run.clone();
                let chat = chat.clone();
                service
                    .store
                    .transaction(move |db| {
                        db.change_run(
                            &id,
                            crate::runs::RunChanges {
                                status: Some(RunStatus::Queued),
                                cancel_requested_at: Some(cancel.then(now)),
                                ..Default::default()
                            },
                        )?;
                        seed_recovery_wait(db, &chat)?;
                        if cancel {
                            // A real Stop clears the chat-owned wait before the
                            // controller settles the requested cancellation.
                            crate::chats::continuation::cancel_for_run(db, &id)?;
                        }
                        let saved = RunCheckpoint::from_value(json!({
                            "prepared": { "backend": "native", "isolated": true },
                            "runnerId": "old-attempt", "completed": false,
                            "terminalCode": code, "controllerRecoveries": recoveries,
                            "remainingMs": remaining,
                        }))?;
                        saved.store_in(db, &id)?;
                        let may_launch = finish_recovery(db, &id, Some(&saved))?;
                        let persisted = RunCheckpoint::load_in(db, &id)?.unwrap();
                        if cancel || remaining == Some(0) || recoveries == 3 {
                            assert_eq!(persisted.controller_recoveries(), recoveries);
                            assert!(!persisted.has_controller_recovery_reservation());
                        } else {
                            assert_eq!(persisted.controller_recoveries(), recoveries + 1);
                            assert!(persisted.has_controller_recovery_reservation());
                        }
                        assert_eq!(
                            may_launch,
                            recoveries < 3 && !cancel && remaining.is_none(),
                            "code {code}, recoveries {recoveries}"
                        );
                        let current = db.run_state(&id)?.unwrap();
                        if cancel {
                            assert_eq!(current.status, RunStatus::Cancelled);
                        } else if remaining == Some(0) {
                            assert_eq!(current.status, RunStatus::Failed);
                            assert_eq!(
                                current.error.as_deref(),
                                Some("Run exceeded its time limit.")
                            );
                        }
                        assert_eq!(db.wakeup(&chat)?.is_some(), !cancel);
                        Ok(())
                    })
                    .await
                    .unwrap();
            }
        }
    }
    service.shutdown.cancel();
}

#[tokio::test]
async fn clean_controller_exit_without_provider_completion_fails_on_restart() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    for backend in ["native", "firecracker", "shared"] {
        for completed in [false, true] {
            let id = run.clone();
            service
                .store
                .transaction(move |db| {
                    db.change_run(
                        &id,
                        crate::runs::RunChanges {
                            status: Some(RunStatus::Queued),
                            cancel_requested_at: Some(None),
                            ..Default::default()
                        },
                    )?;
                    let saved = RunCheckpoint::from_value(json!({
                        "prepared": { "backend": backend, "isolated": true },
                        "runnerId": "attempt", "completed": completed,
                        "terminalCode": 0, "remainingMs": null,
                    }))?;
                    assert!(!finish_recovery(db, &id, Some(&saved))?);
                    let state = db.run_state(&id)?.unwrap();
                    assert_eq!(
                        state.status,
                        if completed || backend == "shared" {
                            RunStatus::Succeeded
                        } else {
                            RunStatus::Failed
                        }
                    );
                    if !completed && backend != "shared" {
                        assert!(state.error.unwrap().contains("completion was recorded"));
                    }
                    Ok(())
                })
                .await
                .unwrap();
        }
    }
    service.shutdown.cancel();
}

#[tokio::test]
async fn provider_retry_authorization_is_bound_to_attempt_and_confirmed_cause() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    let cause = crate::run_retry::Cause::classify(&json!({
        "code": "server_overloaded", "message": "Provider busy"
    }))
    .unwrap();
    for (same_attempt, same_cause, pending_turn, cancelled, expired) in [
        (true, true, false, false, false),
        (false, true, false, false, false),
        (true, false, false, false, false),
        (true, true, true, false, false),
        (true, true, false, true, false),
        (true, true, false, false, true),
    ] {
        let (id, cause) = (run.clone(), cause.clone());
        service
            .store
            .transaction(move |db| {
                let retry = crate::run_retry::Retry::next(None, cause.clone(), now()).unwrap();
                db.change_run(
                    &id,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Queued),
                        retry: Some(Some(retry)),
                        cancel_requested_at: Some(cancelled.then(now)),
                        placement: Some(Box::new(crate::nodes::run_placement::PlacementChanges {
                            native_mode_interruption: Some(None),
                            ..Default::default()
                        })),
                        ..Default::default()
                    },
                )?;
                let mut saved = RunCheckpoint::from_value(json!({
                    "prepared": { "backend": "firecracker", "isolated": true },
                    "runnerId": if same_attempt { "old" } else { "replacement" },
                    "completed": false, "terminalCode": 1,
                    "remainingMs": if expired { Some(0) } else { None },
                    "controllerRecoveries": 3, "providerRetryReservation": "old",
                    "turnPending": pending_turn,
                }))?;
                saved.retry_cause = Some(if same_cause { Some(cause) } else { None });
                saved.store_in(db, &id)?;
                let may_launch = finish_recovery(db, &id, Some(&saved))?;
                assert_eq!(
                    may_launch,
                    same_attempt && same_cause && !pending_turn && !cancelled && !expired
                );
                if expired {
                    let current = db.run_state(&id)?.unwrap();
                    assert_eq!(current.status, RunStatus::Failed);
                    assert!(current.retry.unwrap().next_attempt_at.is_none());
                }
                if may_launch {
                    let durable = RunCheckpoint::load_in(db, &id)?.unwrap();
                    assert_eq!(durable.controller_recoveries(), 3);
                    assert!(durable.has_provider_retry_reservation());
                    assert!(finish_recovery(db, &id, Some(&durable))?);
                    assert_eq!(
                        RunCheckpoint::load_in(db, &id)?
                            .unwrap()
                            .controller_recoveries(),
                        3
                    );
                }
                Ok(())
            })
            .await
            .unwrap();
    }
    service.shutdown.cancel();
}

#[tokio::test]
async fn paid_native_mode_recovery_can_settle_at_and_above_controller_ceiling() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    for count in [3, 4, 5] {
        for (mode, cancelled, expired) in [
            (true, false, false),
            (false, false, false),
            (true, true, false),
            (true, false, true),
        ] {
            let id = run.clone();
            service
                .store
                .transaction(move |db| {
                    db.change_run(
                        &id,
                        crate::runs::RunChanges {
                            status: Some(RunStatus::Queued),
                            session_id: Some(None),
                            cancel_requested_at: Some(cancelled.then(now)),
                            placement: Some(Box::new(
                                crate::nodes::run_placement::PlacementChanges {
                                    native_mode_interruption: Some(mode.then(crate::config::id)),
                                    ..Default::default()
                                },
                            )),
                            ..Default::default()
                        },
                    )?;

                    let saved = RunCheckpoint::from_value(json!({
                        "prepared": {
                            "backend": "native",
                            "isolated": true,
                        },
                        "runnerId": "attempt",
                        "completed": false,
                        "terminalCode": 75,
                        "remainingMs": if expired { Some(0) } else { None },
                        "controllerRecoveries": count,
                        "controllerRecoveryReservation": "attempt",
                    }))?;
                    saved.store_in(db, &id)?;

                    let admitted = finish_recovery(db, &id, Some(&saved))?;
                    let should_admit = (mode || count == 3) && !cancelled && !expired;
                    assert_eq!(
                        admitted, should_admit,
                        "count={count}, mode={mode}, cancelled={cancelled}, expired={expired}"
                    );

                    let current = db.run_state(&id)?.unwrap();
                    if cancelled {
                        assert_eq!(current.status, RunStatus::Cancelled);
                    }
                    if expired && !cancelled {
                        assert_eq!(current.status, RunStatus::Failed);
                    }
                    if admitted {
                        assert!(
                            RunCheckpoint::load_in(db, &id)?
                                .unwrap()
                                .has_controller_recovery_reservation()
                        );
                    }
                    Ok(())
                })
                .await
                .unwrap();
        }
    }
    service.shutdown.cancel();
}

#[tokio::test]
async fn planned_native_replacement_interrupted_before_dispatch_preserves_retry_budget() {
    use crate::worker::{checkpoint::NativeResume, progress::Progress};

    let (_root, service, _chat, id, _workspace) = fixture().await;
    service
        .store
        .transaction(move |db| {
            let run = json!({
                "sessionId": "session",
                "chatExecution": { "messageId": "input" },
            });
            db.update_run_boundary(&id, &json!({ "chatExecution": run["chatExecution"] }))?;
            for count in [0, super::super::execution::MAX_CONTROLLER_RECOVERIES] {
                for maintenance in [false, true] {
                    db.change_run(
                        &id,
                        crate::runs::RunChanges {
                            status: Some(RunStatus::Queued),
                            recovery_pending: Some(true),
                            session_id: Some(Some("session".into())),
                            error: Some(None),
                            ..Default::default()
                        },
                    )?;
                    let mut saved = RunCheckpoint::from_value(json!({
                        "prepared": { "backend": "native", "isolated": true },
                        "runnerId": "original", "launchedTurn": "input",
                        "controllerRecoveries": count, "remainingMs": null,
                    }))?;
                    saved.progress = Some(Progress::launched(
                        "execution".into(),
                        Some("original".into()),
                        None,
                        Some("input".into()),
                        now(),
                    ));
                    saved.record_native_pause(
                        &run,
                        "execution",
                        None,
                        crate::background_jobs::controller::TurnReceipt {
                            attempt_id: "original".into(),
                            generation: "generation".into(),
                            turn_id: "turn".into(),
                            code: crate::background_jobs::environment::NATIVE_TURN_PAUSED,
                            log_start: 0,
                            log_end: 1,
                        },
                    );
                    assert!(saved.native_turn_paused());

                    // mark_running consumed the old receipt. The supervisor is
                    // still idle, or maintenance has just refused the placement.
                    saved.paused_native_turn = None;
                    saved.runner_id = Some(Some("replacement".into()));
                    saved.start_rejected = Some(maintenance);
                    saved.turn_pending = maintenance.then_some(true);
                    saved.store_in(db, &id)?;
                    let mut recovered = RunCheckpoint::load_in(db, &id)?.unwrap();
                    assert!(finish_recovery(db, &id, Some(&recovered))?);
                    assert_eq!(
                        RunCheckpoint::load_in(db, &id)?
                            .unwrap()
                            .controller_recoveries(),
                        count
                    );

                    // A new dispatch without a receipt must still refuse replay.
                    recovered.start_rejected = Some(false);
                    recovered.turn_pending = None;
                    recovered.record_native_dispatch(
                        Some("input".into()),
                        "replacement-turn".into(),
                        None,
                    );
                    recovered.store_in(db, &id)?;
                    assert!(!finish_recovery(db, &id, Some(&recovered))?);
                    assert_eq!(
                        db.run_state(&id)?.unwrap().error.as_deref(),
                        Some(NativeResume::UNCERTAIN_MESSAGE)
                    );
                }
            }
            Ok(())
        })
        .await
        .unwrap();
    service.shutdown.cancel();
}

#[tokio::test]
async fn recovery_reservation_is_paid_once_and_bound_to_attempt() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    for count in 0..=3 {
        let id = run.clone();
        service
            .store
            .transaction(move |db| {
                db.change_run(
                    &id,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Queued),
                        cancel_requested_at: Some(None),
                        ..Default::default()
                    },
                )?;
                let saved = RunCheckpoint::from_value(json!({
                    "prepared": { "backend": "native", "isolated": true },
                    "runnerId": "attempt", "completed": false,
                    "terminalCode": 75, "remainingMs": null,
                    "controllerRecoveries": count,
                }))?;
                saved.store_in(db, &id)?;
                let allowed = finish_recovery(db, &id, Some(&saved))?;
                assert_eq!(allowed, count < 3);
                if allowed {
                    let paid = RunCheckpoint::load_in(db, &id)?.unwrap();
                    assert_eq!(paid.controller_recoveries(), count + 1);
                    assert!(paid.has_controller_recovery_reservation());
                    assert!(finish_recovery(db, &id, Some(&paid))?);
                    let paid_again = RunCheckpoint::load_in(db, &id)?.unwrap();
                    assert_eq!(paid_again.controller_recoveries(), count + 1);
                    let mut replacement = paid_again;
                    replacement.runner_id = Some(Some("replacement".into()));
                    assert!(!replacement.has_controller_recovery_reservation());
                    if count == 2 {
                        assert!(!finish_recovery(db, &id, Some(&replacement))?);
                    }
                }
                Ok(())
            })
            .await
            .unwrap();
    }
    service.shutdown.cancel();
}

#[tokio::test]
async fn failed_flush_recovery_is_terminal_only_for_its_attempt() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    for (same, completed, cancelled) in [
        (true, false, false),
        (true, true, false),
        (false, false, false),
        (true, false, true),
    ] {
        let id = run.clone();
        service
            .store
            .transaction(move |db| {
                db.change_run(
                    &id,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Queued),
                        cancel_requested_at: Some(cancelled.then(now)),
                        retry: Some(None),
                        ..Default::default()
                    },
                )?;
                let saved = RunCheckpoint::from_value(json!({
                    "prepared": { "backend": "native", "isolated": true }, "runnerId": "current",
                    "finalizationFailureAttempt": if same { "current" } else { "old" },
                    "completed": completed, "terminalCode": 70, "remainingMs": null,
                    "controllerRecoveries": 0,
                }))?;
                saved.store_in(db, &id)?;
                let admitted = finish_recovery(db, &id, Some(&saved))?;
                assert_eq!(admitted, !same && !completed && !cancelled);
                let state = db.run_state(&id)?.unwrap();
                if same {
                    assert_eq!(
                        state.status,
                        if cancelled {
                            RunStatus::Cancelled
                        } else {
                            RunStatus::Failed
                        }
                    );
                }
                Ok(())
            })
            .await
            .unwrap();
    }
    service.shutdown.cancel();
}

#[tokio::test]
async fn deferred_native_flush_cannot_erase_a_process_failure() {
    verify_native_cleanup_with_process_failure(false).await;
}

#[tokio::test]
async fn queued_turn_preserves_disk_fence_despite_previous_process_failure() {
    verify_native_cleanup_with_process_failure(true).await;
}

async fn verify_native_cleanup_with_process_failure(queued: bool) {
    use axum::{
        Json, Router,
        routing::{delete, get},
    };

    let app = Router::new()
        .route(
            "/runs/attempt",
            delete(|| async {
                Json(json!({
                    "NativeCleanup": {
                        "attemptId": "attempt",
                        "workloadFenced": true,
                        "message": "disk pending",
                    },
                    "TerminalReason": { "unstopped_process": 113 },
                }))
            }),
        )
        .route(
            "/runs/attempt/cleanup-status",
            get(|| async {
                Json(json!({
                    "attemptId": "attempt",
                    "flushed": true,
                    "reusable": true,
                }))
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    let id = run.clone();
    let saved = service
        .store
        .transaction(move |db| {
            db.change_run(
                &id,
                crate::runs::RunChanges {
                    status: Some(if queued {
                        RunStatus::Queued
                    } else {
                        RunStatus::Succeeded
                    }),
                    recovery_pending: Some(true),
                    finished_at: Some(Some(42)),
                    ..Default::default()
                },
            )?;
            let saved = RunCheckpoint::from_value(json!({
                "runnerId": "attempt",
                "completed": !queued,
                "turnPending": queued,
                "prepared": { "backend": "native", "isolated": true },
                "settled": (!queued).then(|| json!({ "status": "succeeded", "finishedAt": 42 })),
            }))?;
            saved.store_in(db, &id)?;
            Ok(saved)
        })
        .await
        .unwrap();
    let current = service.store.run(&run).await.unwrap();
    let disposition = recovery::fence_attempt(&service, &current, Some(&saved))
        .await
        .unwrap();
    if queued {
        assert!(matches!(disposition, recovery::FenceDisposition::Fenced));
        let saved = RunCheckpoint::load(&service.store, &run)
            .await
            .unwrap()
            .unwrap();
        assert!(saved.native_cleanup_failure());
        assert!(saved.finalization_error().unwrap().contains("disk pending"));
        server.abort();
        service.shutdown.cancel();
        return;
    }
    assert!(matches!(
        disposition,
        recovery::FenceDisposition::DeferredNativeCleanup
    ));
    let saved = RunCheckpoint::load(&service.store, &run)
        .await
        .unwrap()
        .unwrap();
    recovery::observe_pending_native_cleanup(&service, &run, saved)
        .await
        .unwrap();
    service
        .store
        .transaction(move |db| {
            let saved = RunCheckpoint::load_in(db, &run)?.unwrap();
            assert_eq!(
                saved.pending_native_cleanup().unwrap().state,
                recovery::DeferredCleanupState::Retired
            );
            assert!(!finish_recovery(db, &run, Some(&saved))?);
            let state = db.run_state(&run)?.unwrap();
            assert_eq!(state.status, RunStatus::Failed);
            assert!(state.error.unwrap().contains("UID 113"));
            Ok(())
        })
        .await
        .unwrap();
    server.abort();
    service.shutdown.cancel();
}

#[tokio::test]
async fn vm_fence_reports_an_unstopped_process_before_turn_settlement() {
    use axum::{Json, Router, routing::delete};

    let app = Router::new().route(
        "/runs/attempt",
        delete(|| async {
            Json(json!({
                "StatusCode": 75,
                "TerminalReason": { "unstopped_process": 113 },
            }))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    for (completed, pending) in [(false, false), (true, false), (false, true)] {
        let id = run.clone();
        let checkpoint = service
            .store
            .transaction(move |db| {
                db.change_run(
                    &id,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Queued),
                        recovery_pending: Some(true),
                        error: Some(None),
                        ..Default::default()
                    },
                )?;
                let saved = RunCheckpoint::from_value(json!({
                    "runnerId": "attempt",
                    "completed": completed,
                    "turnPending": pending,
                    "prepared": { "backend": "firecracker", "isolated": true },
                }))?;
                saved.store_in(db, &id)?;
                Ok(saved)
            })
            .await
            .unwrap();
        let current = service.store.run(&run).await.unwrap();
        recovery::fence_attempt(&service, &current, Some(&checkpoint))
            .await
            .unwrap();
        let id = run.clone();
        service
            .store
            .transaction(move |db| {
                let saved = RunCheckpoint::load_in(db, &id)?.unwrap();
                assert_eq!(finish_recovery(db, &id, Some(&saved))?, pending);
                if !pending {
                    let state = db.run_state(&id)?.unwrap();
                    assert_eq!(state.status, RunStatus::Failed);
                    assert!(state.error.unwrap().contains("UID 113"));
                }
                Ok(())
            })
            .await
            .unwrap();
    }
    server.abort();
    service.shutdown.cancel();
}

#[tokio::test]
async fn a_queued_fresh_turn_cannot_hide_the_old_controller_flush_failure() {
    use axum::{Json, Router, routing::delete};

    let app = Router::new().route(
        "/runs/old-attempt",
        delete(|| async { Json(json!({ "StatusCode": 70, "FinalizationFailed": true })) }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    let checkpoint = service
        .store
        .transaction({
            let run = run.clone();
            move |db| {
                db.change_run(
                    &run,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Queued),
                        recovery_pending: Some(true),
                        ..Default::default()
                    },
                )?;
                let checkpoint = RunCheckpoint::from_value(json!({
                    "runnerId": "old-attempt", "turnPending": true,
                    "prepared": {"backend": "firecracker", "isolated": true}
                }))?;
                checkpoint.store_in(db, &run)?;
                Ok(checkpoint)
            }
        })
        .await
        .unwrap();
    let current = service.store.run(&run).await.unwrap();
    recovery::fence_attempt(&service, &current, Some(&checkpoint))
        .await
        .unwrap();
    let acknowledged = service
        .store
        .transaction({
            let run = run.clone();
            move |db| {
                let mut saved = RunCheckpoint::load_in(db, &run)?.unwrap();
                assert_eq!(
                    saved.finalization_failure_attempt.as_deref(),
                    Some("old-attempt")
                );
                assert!(!finish_recovery(db, &run, Some(&saved))?);
                assert_eq!(db.run_state(&run)?.unwrap().status, RunStatus::Failed);
                saved.acknowledge_finalization_observation();
                saved.terminal_code = Some(None);
                saved.store_in(db, &run)?;
                db.change_run(
                    &run,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Queued),
                        recovery_pending: Some(true),
                        error: Some(None),
                        ..Default::default()
                    },
                )?;
                Ok(saved)
            }
        })
        .await
        .unwrap();
    let current = service.store.run(&run).await.unwrap();
    recovery::fence_attempt(&service, &current, Some(&acknowledged))
        .await
        .unwrap();
    service
        .store
        .transaction(move |db| {
            let saved = RunCheckpoint::load_in(db, &run)?.unwrap();
            assert!(saved.finalization_failure_attempt.is_none());
            assert!(finish_recovery(db, &run, Some(&saved))?);
            assert_eq!(db.run_state(&run)?.unwrap().status, RunStatus::Queued);
            Ok(())
        })
        .await
        .unwrap();
    server.abort();
}

#[tokio::test]
async fn expiry_keeps_a_control_fault_received_only_by_the_background_observer() {
    use axum::{Json, Router, http::StatusCode, routing::post};

    let app = Router::new().route(
        "/runs/attempt/environment",
        post(|| async {
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({ "code": "environment_invalid_control_frame" })),
            )
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    let deadline = now() - 1;
    service.store.transaction({
        let run = run.clone();
        move |db| {
            db.change_run(&run, crate::runs::RunChanges::status(RunStatus::Succeeded))?;
            let saved = RunCheckpoint::from_value(json!({
                "runnerId": "attempt", "completed": true,
                "heldEnvironment": {"attempt": "attempt", "generation": "generation", "expiresAt": deadline}
            }))?;
            saved.store_in(db, &run)?;
            db.0.execute("INSERT INTO background_jobs(request_id,chat_id,attempt_id,payload_hash) VALUES('job',?,'attempt','hash')", [&run])?;
            Ok(())
        }
    }).await.unwrap();
    super::super::jobs::refresh_all(&service).await.unwrap();
    server.abort();
    service
        .store
        .transaction(move |db| {
            let mut saved = RunCheckpoint::load_in(db, &run)?.unwrap();
            assert!(saved.held_environment.take().is_some());
            super::super::held::settle_retirement(
                db,
                &run,
                &mut saved,
                super::super::held::Retirement::Deadline,
                deadline,
                Some(deadline),
            )?;
            assert_eq!(saved.settled().unwrap().status, RunStatus::Failed);
            assert_eq!(
                saved.settled().unwrap().error.as_deref(),
                Some("Execution controller failed to complete the control request.")
            );
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn expiry_keeps_a_control_fault_delivered_late_only_while_its_turn_is_current() {
    use crate::background_jobs::{
        Outcome,
        protocol::{Event, Request},
    };
    use axum::{Json, Router, response::IntoResponse, routing::post};

    for replacement_queued in [false, true] {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = CancellationToken::new();
        let app = Router::new().route(
            "/runs/attempt/environment",
            post({
                let (entered, release) = (entered.clone(), release.clone());
                move |Json(request): Json<Request>| {
                    let (entered, release) = (entered.clone(), release.clone());
                    async move {
                        let Request::JobStatus { request_id, job_id } = request else {
                            panic!("unexpected request");
                        };
                        entered.notify_one();
                        release.cancelled().await;
                        Json(Event::JobStatus {
                            request_id,
                            job_id,
                            outcome: Outcome::Unknown {
                                message: "Fixture confidential detail".into(),
                            },
                        })
                        .into_response()
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (_root, service, _chat, run, _workspace) =
            fixture_with_runner(format!("http://{address}")).await;
        let deadline = now() - 1;
        service.store.transaction({
            let run = run.clone();
            move |db| {
                db.change_run(&run, crate::runs::RunChanges::status(RunStatus::Succeeded))?;
                RunCheckpoint::from_value(json!({
                    "runnerId": "attempt", "completed": true,
                    "heldEnvironment": {"attempt": "attempt", "generation": "generation", "expiresAt": deadline}
                }))?.store_in(db, &run)
            }
        }).await.unwrap();
        let observed_run = service.store.run(&run).await.unwrap();
        let observer = tokio::spawn({
            let service = service.clone();
            async move {
                super::super::held::observe(
                    &service,
                    &observed_run,
                    "attempt",
                    super::super::held::ObservationRequest::JobStatus("job"),
                    None,
                )
                .await
                .unwrap()
            }
        });
        tokio::time::timeout(Duration::from_secs(5), entered.notified())
            .await
            .unwrap();
        service
            .store
            .transaction({
                let run = run.clone();
                move |db| {
                    let mut saved = RunCheckpoint::load_in(db, &run)?.unwrap();
                    assert!(saved.held_environment.take().is_some());
                    super::super::held::settle_retirement(
                        db,
                        &run,
                        &mut saved,
                        super::super::held::Retirement::Deadline,
                        deadline,
                        Some(deadline),
                    )?;
                    saved.store_in(db, &run)?;
                    finish_recovery(db, &run, Some(&saved))?;
                    let settled = db.run_state(&run)?.unwrap();
                    assert_eq!(settled.status, RunStatus::Succeeded);
                    assert!(!settled.recovery_pending);
                    if replacement_queued {
                        // Chat preparation can queue the next turn before it gets a new runner.
                        saved.settled = None;
                        saved.retired_environment_deadline = None;
                        saved.turn_pending = Some(true);
                        saved.store_in(db, &run)?;
                        db.change_run(&run, crate::runs::RunChanges::status(RunStatus::Queued))?;
                    }
                    Ok(())
                }
            })
            .await
            .unwrap();
        release.cancel();
        assert!(matches!(observer.await.unwrap(), Event::JobStatus { .. }));
        let current = service.store.run_state(&run).await.unwrap();
        if replacement_queued {
            assert_eq!(current.status, RunStatus::Queued);
            assert!(current.error.is_none());
        } else {
            assert_eq!(current.status, RunStatus::Failed);
            assert_eq!(
                current.error.as_deref(),
                Some("Workload ownership is unknown; environment fencing is required.")
            );
        }
        server.abort();
    }
}

#[tokio::test]
async fn recovered_provider_failure_is_paid_once_and_attempt_scoped() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    for (interrupted, same, code, cancelled, expired, flush) in [
        (true, true, 1, false, false, false),
        (false, true, 1, false, false, false),
        (false, false, 1, false, false, false),
        (false, true, 70, false, false, false),
        (false, true, 1, true, false, false),
        (false, true, 1, false, true, false),
        (false, true, 1, false, false, true),
    ] {
        let id = run.clone();
        service.store.transaction(move |db| {
            db.change_run(&id, crate::runs::RunChanges {
                status: Some(RunStatus::Queued), session_id: Some(Some("session".into())),
                cancel_requested_at: Some(cancelled.then(now)), retry: Some(None),
                ..Default::default()
            })?;
            let cause = crate::run_retry::Cause::classify(&json!({ "code": "server_overloaded", "message": "Provider busy" })).unwrap();
            let mut saved = RunCheckpoint::from_value(json!({
                "prepared": { "backend": "firecracker", "isolated": true },
                "runnerId": "attempt", "providerFailureAttempt": if same { "attempt" } else { "old" },
                "completed": false, "terminalCode": code, "outputInterrupted": interrupted,
                "finalizationFailureAttempt": if flush { Some("attempt") } else { None },
                "remainingMs": if expired { Some(0) } else { None }, "controllerRecoveries": 3,
            }))?;
            saved.retry_cause = Some(Some(cause));
            saved.store_in(db, &id)?;
            assert!(!finish_recovery(db, &id, Some(&saved))?);
            let state = db.run_state(&id)?.unwrap();
            if same && code == 1 && !cancelled && !expired && !flush {
                assert_eq!(state.status, RunStatus::Queued);
                assert_eq!(state.retry.as_ref().unwrap().attempt, 1);
                let paid = RunCheckpoint::load_in(db, &id)?.unwrap();
                assert!(paid.has_provider_retry_reservation());
                assert_eq!(paid.controller_recoveries(), 3);
                assert!(finish_recovery(db, &id, Some(&paid))?);
                assert_eq!(db.run_state(&id)?.unwrap().retry.unwrap().attempt, 1);
            } else {
                assert_eq!(state.status, if cancelled { RunStatus::Cancelled } else { RunStatus::Failed });
                assert!(state.retry.is_none());
            }
            Ok(())
        }).await.unwrap();
    }
    service.shutdown.cancel();
}

#[tokio::test]
async fn intact_provider_failure_is_paid_after_restart_without_controller_charge() {
    use axum::{Json, Router, http::StatusCode, response::IntoResponse, routing::any};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let waits = Arc::new(AtomicUsize::new(0));
    let fences = Arc::new(AtomicUsize::new(0));
    let app = Router::new().fallback(any({
        let (waits, fences) = (waits.clone(), fences.clone());
        move |request: axum::http::Request<axum::body::Body>| {
            let (waits, fences) = (waits.clone(), fences.clone());
            async move {
                if request.uri().path().ends_with("/wait") {
                    waits.fetch_add(1, Ordering::SeqCst);
                    return Json(json!({ "StatusCode": 1 })).into_response();
                }
                if request.method() == axum::http::Method::DELETE {
                    fences.fetch_add(1, Ordering::SeqCst);
                }
                StatusCode::NO_CONTENT.into_response()
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for count in [0, 3] {
        let (_root, service, _chat, run, _workspace) =
            fixture_with_runner(format!("http://{address}")).await;
        service
            .store
            .change_run(
                &run,
                crate::runs::RunChanges {
                    session_id: Some(Some("provider-session".into())),
                    recovery_pending: Some(true),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let saved = RunCheckpoint::from_value(json!({
            "prepared": { "backend": "firecracker", "isolated": true },
            "runnerId": "attempt", "completed": false, "remainingMs": null,
            "controllerRecoveries": count,
        }))
        .unwrap();
        saved.store(&service.store, &run).await.unwrap();
        let checkpoint =
            super::super::checkpoint::Checkpoint::new(service.store.clone(), run.clone(), saved);
        let cause = crate::run_retry::Cause::classify(
            &json!({ "code": "server_overloaded", "message": "Provider busy" }),
        )
        .unwrap();
        checkpoint
            .record_event(
                cairn_contracts::EventKind::TurnFailed,
                "Provider busy".into(),
                json!({ "type": "turn.failed" }),
                super::super::checkpoint::EventChanges {
                    run: None,
                    failure: Some(("Provider busy".into(), Some(cause), true)),
                    quota_failure: false,
                    antigravity_quota_refusal: false,
                    antigravity_retry: None,
                    antigravity_requires_fresh_input: false,
                    antigravity_paid_outcome: false,
                    antigravity_probe_failed: false,
                    completed: false,
                    finalizing: true,
                    progress_complete: true,
                    last_message: None,
                },
            )
            .await
            .unwrap();
        let before = RunCheckpoint::load(&service.store, &run)
            .await
            .unwrap()
            .unwrap();
        assert!(before.terminal_code.is_none());
        assert!(before.output_interrupted.is_none());
        assert!(before.provider_retry_reservation.is_none());
        assert!(
            !recover(&service, &service.store.run(&run).await.unwrap())
                .await
                .unwrap()
        );
        let waiting = service.store.run_state(&run).await.unwrap();
        assert_eq!(waiting.status, RunStatus::Queued, "count={count}");
        let retry = waiting.retry.unwrap();
        assert_eq!(retry.attempt, 1);
        assert!(retry.next_attempt_at.is_some_and(|at| at > now()));
        let paid = RunCheckpoint::load(&service.store, &run)
            .await
            .unwrap()
            .unwrap();
        assert!(paid.has_provider_retry_reservation());
        assert_eq!(paid.controller_recoveries(), count);
        assert!(
            recover(&service, &service.store.run(&run).await.unwrap())
                .await
                .unwrap()
        );
        let again = service.store.run_state(&run).await.unwrap().retry.unwrap();
        assert_eq!(again.attempt, 1);
        assert_eq!(again.next_attempt_at, retry.next_attempt_at);
        assert_eq!(
            RunCheckpoint::load(&service.store, &run)
                .await
                .unwrap()
                .unwrap()
                .controller_recoveries(),
            count
        );
        service.shutdown.cancel();
    }
    assert_eq!(waits.load(Ordering::SeqCst), 2);
    assert!(fences.load(Ordering::SeqCst) >= 2);
    server.abort();
}

#[tokio::test]
async fn recovered_output_loss_fails_only_when_completion_is_missing() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    for completed in [false, true] {
        let id = run.clone();
        service
            .store
            .transaction(move |db| {
                db.change_run(
                    &id,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Queued),
                        cancel_requested_at: Some(None),
                        ..Default::default()
                    },
                )?;
                let saved = RunCheckpoint::from_value(json!({
                    "prepared": { "backend": "native", "isolated": true },
                    "runnerId": "attempt", "completed": completed,
                    "outputInterrupted": true, "terminalCode": 0, "remainingMs": null,
                }))?;
                assert!(!finish_recovery(db, &id, Some(&saved))?);
                let state = db.run_state(&id)?.unwrap();
                assert_eq!(
                    state.status,
                    if completed {
                        RunStatus::Succeeded
                    } else {
                        RunStatus::Failed
                    }
                );
                if !completed {
                    assert!(state.error.unwrap().contains("output was interrupted"));
                }
                Ok(())
            })
            .await
            .unwrap();
    }
    service.shutdown.cancel();
}

#[tokio::test]
async fn recovery_may_spend_a_reservation_already_charged_to_the_attempt() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    service
        .store
        .transaction(move |db| {
            let mut saved = RunCheckpoint::from_value(json!({
                "prepared": { "backend": "native", "isolated": true },
                "runnerId": "old-attempt", "completed": false, "terminalCode": 143,
                "controllerRecoveries": 3, "controllerRecoveryReservation": "old-attempt",
                "remainingMs": null,
            }))?;
            assert!(finish_recovery(db, &run, Some(&saved))?);
            saved.runner_id = Some(Some("replacement".into()));
            assert!(!finish_recovery(db, &run, Some(&saved))?);
            assert_eq!(db.run_state(&run)?.unwrap().status, RunStatus::Failed);
            Ok(())
        })
        .await
        .unwrap();
    service.shutdown.cancel();
}

fn seed_recovery_wait(db: &Db<'_>, chat: &str) -> Result<()> {
    let wakeup = serde_json::from_value(json!({
        "id": "wake",
        "messageId": null,
        "reason": "Waiting",
        "seconds": 3600,
        "createdAt": now(),
        "wakeAt": now() + 3_600_000,
    }))?;

    db.save_wakeup(chat, Some(&wakeup))?;
    Ok(())
}

#[tokio::test]
async fn managed_completed_recovery_requires_healthy_finalization_and_cancellation_wins() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    for backend in ["native", "firecracker"] {
        for code in [None, Some(0), Some(70), Some(75)] {
            for cancel in [false, true] {
                let run = run.clone();
                service.store.transaction(move |db| {
                    let saved = RunCheckpoint::from_value(json!({
                        "prepared": { "backend": backend, "isolated": true },
                        "completed": true, "terminalCode": code,
                        "lastError": if code == Some(70) { "Finalization failed: EIO/EROFS" } else { "" },
                        "controllerRecoveries": 3,
                    }))?;
                    db.change_run(&run, crate::runs::RunChanges { status: Some(RunStatus::Queued), cancel_requested_at: Some(cancel.then(now)), ..Default::default() })?;
                    assert!(!finish_recovery(db, &run, Some(&saved))?);
                    let current = db.run_state(&run)?.unwrap();
                    let expected = if cancel { RunStatus::Cancelled }
                        else if code == Some(0) { RunStatus::Succeeded } else { RunStatus::Failed };
                    assert_eq!(current.status, expected, "{backend} {code:?}");
                    assert_eq!(saved.controller_recoveries(), 3);
                    Ok(())
                }).await.unwrap();
            }
        }
    }
    service.shutdown.cancel();
}

#[test]
fn native_dispatch_disallows_replay_after_failure_or_completion() {
    let attempted = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "native", "isolated": true },
        "runnerId": "attempt", "completed": false, "providerFailed": true,
        "providerFailureAttempt": "attempt", "terminalCode": 1,
        "nativeResume": { "state": "dispatched", "deadline": now() + 10_000 },
        "retryCause": { "kind": "connection", "message": "The response stream disconnected.", "startup": false },
    })).unwrap();
    assert!(attempted.confirmed_provider_failure().is_some());
    assert!(attempted.native_replay_refused());
    let mut completed = attempted.clone();
    completed.completed = Some(true);
    assert!(!completed.native_resume_uncertain());
    assert!(completed.native_replay_refused());
    let mut unsent = attempted;
    unsent
        .retry_cause
        .as_mut()
        .unwrap()
        .as_mut()
        .unwrap()
        .startup = true;
    assert!(!unsent.native_replay_refused());
}

#[tokio::test]
async fn confirmed_native_startup_retry_keeps_quota_gate_and_cutoff() {
    use crate::{run_fixture::DbRunFixture, worker::checkpoint::NativeResume};

    let root = tempfile::tempdir().unwrap();
    let store = crate::store::Store::open(root.path()).unwrap();
    store.transaction(|db| {
        let run = db.add_run_fixture(
            &json!({
                "id": "run", "taskId": "chat", "status": "running",
                "sessionId": "saved-session",
                "waitInputId": "current",
                "chatExecution": { "messageId": "current" },
            }),
        )?;
        let state = db.run_state(text(&run, "chatId"))?.unwrap();
        let deadline = now() + 120_000;
        let mut saved = RunCheckpoint::from_value(json!({
            "prepared": { "backend": "native", "isolated": true },
            "runnerId": "attempt", "launched": true, "launchedTurn": "current",
            "launchedTurnBefore": "previous", "completed": false, "providerFailed": true,
            "providerFailureAttempt": "attempt",
            "nativeResume": { "state": "dispatched", "deadline": deadline },
            "nativeResumeQuotaRequired": true,
            "nativeRecoveryTurn": "controller-turn",
            "retryCause": { "kind": "connection", "message": "Startup disconnected.", "startup": true },
        }))?;
        assert!(saved.confirmed_provider_failure().is_none());
        let mut receipt = crate::background_jobs::controller::TurnReceipt {
            attempt_id: "attempt".into(),
            generation: "generation".into(),
            turn_id: "other-turn".into(),
            code: 1,
            log_start: 0,
            log_end: 0,
        };
        assert!(!saved.record_provider_retry_receipt(&receipt));
        receipt.turn_id = "controller-turn".into();
        assert!(saved.record_provider_retry_receipt(&receipt));
        let cause = saved.confirmed_provider_failure().unwrap().clone();
        let mut previously_dispatched = saved.clone();
        previously_dispatched.launched_turn_before = saved.launched_turn.clone();
        assert!(!super::super::retry::schedule_in(
            db, "run", &mut previously_dispatched, &state, &run, cause.clone()
        )?);
        let mut history = previously_dispatched.clone();
        let mut bound = run.clone();
        bound["snapshot"]["agent"]["provider"] = "codex".into();
        history.provider_failed = None;
        history.native_history = history.native_history_for(&bound);
        history.provider_failed = Some(true);
        assert!(history.native_history.is_some());
        assert!(super::super::retry::schedule_in(
            db, "run", &mut history, &state, &bound, cause.clone()
        )?);
        assert!(history.preparing_native_history());
        assert!(history.native_replay_refused());
        assert!(history.wait_launch_claimed(&bound));
        assert_eq!(history.native_resume, Some(NativeResume::Preparing { deadline }));
        assert_eq!(history.native_resume_quota_required, Some(true));

        assert!(super::super::retry::schedule_in(db, "run", &mut saved, &state, &run, cause)?);
        assert_eq!(saved.native_resume, Some(NativeResume::Preparing { deadline }));
        assert_eq!(saved.native_resume_quota_required, Some(true));
        assert!(saved.native_recovery_turn.is_none());
        assert_eq!(saved.launched_turn.as_deref(), Some("previous"));
        assert_eq!(db.run_state("run")?.unwrap().status, RunStatus::Queued);
        Ok(())
    }).await.unwrap();
}

#[test]
fn authenticated_capacity_refusal_restores_original_native_preparation() {
    use crate::{
        background_jobs::protocol::NativeRecoveryRefusal, worker::checkpoint::NativeResume,
    };
    let deadline = now() + 15_000;
    let mut dispatched = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "native", "isolated": true },
        "runnerId": "attempt", "completed": false,
        "launched": true, "launchedTurn": "current-input", "launchedTurnBefore": "previous-input",
        "nativeResume": { "state": "dispatched", "deadline": deadline },
        "nativeRecoveryTurn": "controller-turn",
    }))
    .unwrap();
    let mut receipt = NativeRecoveryRefusal {
        attempt_id: "wrong-attempt".into(),
        turn_id: "controller-turn".into(),
        message: crate::nodes::disk_capacity::NATIVE_SLOT_OCCUPIED.into(),
        capacity: true,
    };
    assert!(!dispatched.record_native_recovery_refusal(&receipt));
    receipt.attempt_id = "attempt".into();
    assert!(dispatched.record_native_recovery_refusal(&receipt));
    assert_eq!(
        dispatched.native_resume,
        Some(NativeResume::Preparing { deadline })
    );
    assert_eq!(dispatched.launched_turn.as_deref(), Some("previous-input"));
    assert!(dispatched.settled().is_none());
    assert!(dispatched.start_rejected == Some(true));
}

#[test]
fn a_refused_reconciliation_stays_uncertain() {
    use crate::{
        background_jobs::protocol::NativeRecoveryRefusal, worker::checkpoint::NativeResume,
    };
    for reconciling in [false, true] {
        let history = reconciling.then(|| {
            json!({
                "messageId": "input", "sessionId": "session",
                "provider": "claude", "requireSaved": true,
            })
        });
        let mut saved = RunCheckpoint::from_value(json!({
            "prepared": { "backend": "native", "isolated": true },
            "runnerId": "attempt", "completed": false,
            "launched": true, "launchedTurn": "input", "launchedTurnBefore": "input",
            "nativeResume": { "state": "dispatched", "deadline": now() + 15_000 },
            "nativeRecoveryTurn": "controller-turn", "nativeHistory": history,
        }))
        .unwrap();
        let refusal = NativeRecoveryRefusal {
            attempt_id: "attempt".into(),
            turn_id: "controller-turn".into(),
            message: "The deadline expired before dispatch.".into(),
            capacity: false,
        };
        assert!(saved.record_native_recovery_refusal(&refusal));
        let settled = saved.settled().unwrap();
        assert_eq!(settled.status, RunStatus::Failed);
        let expected = if reconciling {
            NativeResume::UNCERTAIN_MESSAGE
        } else {
            refusal.message.as_str()
        };
        assert_eq!(settled.error.as_deref(), Some(expected));
        assert_eq!(saved.last_error(), refusal.message);
        assert_eq!(saved.native_replay_refused(), reconciling);
    }
}

#[tokio::test]
async fn restarted_native_replacement_preserves_paid_retry_and_restores_provisional_stop() {
    use crate::worker::checkpoint::NativeResume;
    use axum::{Router, extract::Request, http::StatusCode, response::IntoResponse, routing::any};
    use std::sync::atomic::{AtomicBool, Ordering};
    for (stopped, ordinary_receipt, antigravity, prior_stop) in [
        (false, false, true, false),
        (true, false, true, false),
        (false, true, true, false),
        (true, true, true, false),
        (true, false, false, false),
        (true, true, false, false),
        (true, false, true, true),
        (true, true, true, true),
    ] {
        let fenced = Arc::new(AtomicBool::new(false));
        let app = Router::new().fallback(any(move |request: Request| {
            let fenced = fenced.clone();
            async move {
                match (request.method().as_str(), request.uri().path()) {
                    ("DELETE", "/runs/old-attempt") => {
                        fenced.store(true, Ordering::SeqCst);
                        if ordinary_receipt {
                            return axum::Json(json!({
                                "StatusCode": crate::runner::CONTROLLER_INTERRUPTED,
                                "NativeStartupRefusal": {
                                    "attemptId": "old-attempt", "reason": crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY,
                                },
                            })).into_response();
                        }
                        StatusCode::NO_CONTENT.into_response()
                    }
                    ("GET", "/runs/old-attempt/turn/controller-turn/native-recovery-refusal")
                        if !ordinary_receipt && fenced.load(Ordering::SeqCst) =>
                    {
                        axum::Json(json!({
                            "attemptId": "old-attempt", "turnId": "controller-turn",
                            "message": crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY_MESSAGE,
                            "capacity": true,
                        }))
                        .into_response()
                    }
                    _ => StatusCode::NOT_FOUND.into_response(),
                }
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (_root, service, _, run, _) = fixture_with_runner(url).await;
        let id = run.clone();
        let deadline = now() + 60_000;
        let count = super::super::execution::MAX_CONTROLLER_RECOVERIES;
        service.store.transaction(move |db| {
            let cause = json!({ "kind": "connection", "message": "Startup disconnected.", "startup": true });
            let retry = (!stopped).then(|| json!({
                "attempt": 2, "limit": 5, "startedAt": now(), "nextAttemptAt": null,
                "deadlineAt": deadline, "cause": cause,
            }));
            crate::run_fixture::change_run_fixture(db, &id, &json!({
                "isolated": true, "status": if stopped { "cancelled" } else { "queued" },
                "cancelRequestedAt": stopped.then(now), "sessionId": "saved-session",
                "resumeAvailable": false, "recoveryPending": true, "retry": retry,
                "error": stopped.then_some("Run stopped. Send a new message to continue."),
                "chatExecution": { "messageId": "next-input", "recovery": true },
            }))?;
            let mut saved = RunCheckpoint::from_value(json!({
                "prepared": { "backend": "native", "isolated": true },
                "runnerId": "old-attempt", "remainingMs": null, "launched": true,
                "launchedTurn": "next-input", "launchedTurnBefore": "earlier-input",
                "controllerRecoveries": count, "nativeResume": { "state": "dispatched", "deadline": deadline },
                "nativeRecoveryTurn": "controller-turn", "antigravityControllerTurn": antigravity.then_some("controller-turn"),
                "pendingPaidAdmission": (!stopped).then(|| json!({ "attempt": "old-attempt", "controller": false, "providerCause": cause })),
            }))?;
            if prior_stop {
                saved.antigravity_fresh_input_for = Some("next-input".into());
            } else if stopped && antigravity {
                assert!(saved.fence_unobserved_antigravity_stop(Some("next-input")));
            }
            saved.store_in(db, &id)
        }).await.unwrap();
        recover(&service, &service.store.run(&run).await.unwrap())
            .await
            .unwrap();
        let state = service.store.run_state(&run).await.unwrap();
        let saved = RunCheckpoint::load(&service.store, &run)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            saved.native_resume,
            Some(NativeResume::Preparing { deadline })
        );
        assert_eq!(saved.launched_turn.as_deref(), Some("earlier-input"));
        if stopped {
            assert_eq!(state.status, RunStatus::Cancelled);
            assert_eq!(
                state.resume_available, !prior_stop,
                "ordinary_receipt={ordinary_receipt}, antigravity={antigravity}"
            );
            assert_eq!(state.error.is_some(), prior_stop);
            assert_eq!(
                saved.antigravity_replay_refused(Some("next-input")),
                prior_stop
            );
        } else {
            assert_eq!(state.status, RunStatus::Queued);
            assert!(
                state
                    .account_wait_reason
                    .unwrap()
                    .starts_with(CAPACITY_WAIT_REASON)
            );
            let retry = state.retry.unwrap();
            assert_eq!(retry.attempt, 2);
            assert!(retry.next_attempt_at.is_some());
            assert!(saved.has_provider_retry_reservation());
            assert_eq!(saved.controller_recoveries(), count);
        }
        service.shutdown.cancel();
        server.abort();
    }
}

#[tokio::test]
async fn restarted_replacement_settles_a_quota_refusal_published_during_fencing() {
    use axum::{Router, extract::Request, response::IntoResponse, routing::any};
    use std::sync::atomic::{AtomicBool, Ordering};
    let fenced = Arc::new(AtomicBool::new(false));
    let message = "The retained native workspace still has insufficient project quota.";
    let app = Router::new().fallback(any({
        let fenced = fenced.clone();
        move |request: Request| {
            let fenced = fenced.clone();
            async move {
                match (request.method().as_str(), request.uri().path()) {
                    ("DELETE", "/runs/old-attempt") => {
                        fenced.store(true, Ordering::SeqCst);
                        axum::http::StatusCode::NO_CONTENT.into_response()
                    }
                    ("GET", "/runs/old-attempt/turn/controller-turn/native-recovery-refusal")
                        if fenced.load(Ordering::SeqCst) =>
                    {
                        axum::Json(json!({
                            "attemptId": "old-attempt", "turnId": "controller-turn", "message": message,
                        })).into_response()
                    }
                    _ => axum::http::StatusCode::NOT_FOUND.into_response(),
                }
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    service
        .store
        .change_run(
            &run,
            crate::runs::RunChanges {
                session_id: Some(Some("saved-session".into())),
                resume_available: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let saved = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "native", "isolated": true },
        "runnerId": "old-attempt", "completed": false, "terminalCode": 1,
        "launched": true, "launchedTurn": "current-input", "launchedTurnBefore": "previous-input",
        "nativeResume": { "state": "dispatched", "deadline": now() + 10_000 },
        "nativeRecoveryTurn": "controller-turn",
    }))
    .unwrap();
    saved.store(&service.store, &run).await.unwrap();

    let current = service.store.run(&run).await.unwrap();
    assert!(!recover(&service, &current).await.unwrap());
    assert!(fenced.load(Ordering::SeqCst));
    let saved = RunCheckpoint::load(&service.store, &run)
        .await
        .unwrap()
        .unwrap();
    assert!(!saved.native_resume_uncertain());
    assert_eq!(saved.launched_turn.as_deref(), Some("previous-input"));
    service
        .store
        .read(move |db| {
            let current = db.run(&run)?.unwrap();
            assert_eq!(current["error"], message);
            assert!(super::super::control::has_saved_work_resume(
                db,
                &current,
                &db.run_state(&run)?.unwrap(),
            )?);
            Ok(())
        })
        .await
        .unwrap();
    service.shutdown.cancel();
    server.abort();
}

#[tokio::test]
async fn fencing_rejects_replacement_before_and_during_delete() {
    use axum::{Router, extract::Request, response::IntoResponse, routing::any};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let deletes = Arc::new(AtomicUsize::new(0));
    let app = Router::new().fallback(any({
        let (entered, release, deletes) = (entered.clone(), release.clone(), deletes.clone());
        move |request: Request| {
            let (entered, release, deletes) = (entered.clone(), release.clone(), deletes.clone());
            async move {
                assert_eq!(request.uri().path(), "/runs/old-attempt");
                deletes.fetch_add(1, Ordering::SeqCst);
                entered.notify_one();
                release.acquire().await.unwrap().forget();
                axum::http::StatusCode::NO_CONTENT.into_response()
            }
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    let original = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "native", "isolated": true }, "runnerId": "old-attempt",
        "completed": true, "terminalCode": 0, "remainingMs": null,
    }))
    .unwrap();
    let mut replacement = original.clone();
    replacement.runner_id = Some(Some("new-attempt".into()));
    replacement.process = Some(Some(crate::recovery::ProcessIdentity {
        pid: 99,
        start: "new".into(),
        boot: "new".into(),
    }));
    replacement.store(&service.store, &run).await.unwrap();
    let run_value = service.store.run(&run).await.unwrap();
    assert!(
        recovery::fence_attempt(&service, &run_value, Some(&original))
            .await
            .is_err()
    );
    assert_eq!(deletes.load(Ordering::SeqCst), 0);
    let mut changed_process = replacement.clone();
    changed_process.runner_id = original.runner_id.clone();
    changed_process.store(&service.store, &run).await.unwrap();
    assert!(
        recovery::fence_attempt(&service, &run_value, Some(&original))
            .await
            .is_err()
    );
    assert_eq!(deletes.load(Ordering::SeqCst), 0);
    original.store(&service.store, &run).await.unwrap();
    let s = service.clone();
    let task = tokio::spawn(async move { recover(&s, &run_value).await });
    entered.notified().await;
    replacement.store(&service.store, &run).await.unwrap();
    release.add_permits(1);
    assert!(task.await.unwrap().is_err());
    let current = RunCheckpoint::load(&service.store, &run)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(current.runner_id(), Some("new-attempt"));
    assert_eq!(current.process(), replacement.process());
    assert_eq!(deletes.load(Ordering::SeqCst), 1);
    service.shutdown.cancel();
    server.abort();
}

#[tokio::test]
async fn restart_reconciliation_cannot_fence_a_replacement_and_honors_concurrent_cancel() {
    use axum::{Router, extract::Request, response::IntoResponse, routing::any};
    use std::sync::atomic::{AtomicUsize, Ordering};
    for replace in [true, false] {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let deletes = Arc::new(AtomicUsize::new(0));
        let (read, reply, stops) = (entered.clone(), release.clone(), deletes.clone());
        let app = Router::new().fallback(any(move |request: Request| {
            let (read, reply, stops) = (read.clone(), reply.clone(), stops.clone());
            async move {
                assert!(request.uri().path().starts_with("/runs/old-attempt"));
                if request.method() == "DELETE" {
                    stops.fetch_add(1, Ordering::SeqCst);
                    return axum::http::StatusCode::NO_CONTENT.into_response();
                }
                assert_eq!(request.uri().path(), "/runs/old-attempt/wait");
                read.notify_one();
                reply.notified().await;
                axum::Json(json!({ "StatusCode": 0 })).into_response()
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let (_root, service, _chat, run, _workspace) =
            fixture_with_runner(format!("http://{address}")).await;
        let saved = RunCheckpoint::from_value(json!({
            "prepared": { "backend": "native", "isolated": true },
            "runnerId": "old-attempt", "completed": true, "controllerRecoveries": 3,
        }))
        .unwrap();
        saved.store(&service.store, &run).await.unwrap();
        let (s, id) = (service.clone(), run.clone());
        let recovering =
            tokio::spawn(async move { recover(&s, &s.store.run(&id).await.unwrap()).await });
        entered.notified().await;
        if replace {
            let mut replacement = saved.clone();
            replacement.runner_id = Some(Some("new-attempt".into()));
            replacement.completed = Some(false);
            replacement.store(&service.store, &run).await.unwrap();
        } else {
            service
                .store
                .change_run(
                    &run,
                    crate::runs::RunChanges::cancel_requested_at(Some(now())),
                )
                .await
                .unwrap();
        }
        release.notify_one();
        assert!(!recovering.await.unwrap().unwrap());
        if replace {
            let current = RunCheckpoint::load(&service.store, &run)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(current.runner_id(), Some("new-attempt"));
            assert_eq!(current.terminal_code(), None);
            assert_eq!(deletes.load(Ordering::SeqCst), 0);
        } else {
            assert_eq!(
                service.store.run_state(&run).await.unwrap().status,
                RunStatus::Cancelled
            );
            assert_eq!(deletes.load(Ordering::SeqCst), 1);
        }
        server.abort();
        service.shutdown.cancel();
    }
}

#[tokio::test]
async fn a_new_turn_cannot_reuse_the_previous_attempts_healthy_exit() {
    use axum::{Router, extract::Request, response::IntoResponse, routing::any};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let waits = Arc::new(AtomicUsize::new(0));
    let count = waits.clone();
    let app = Router::new().fallback(any(move |request: Request| {
        let count = count.clone();
        async move {
            if request.method() == "DELETE" {
                return axum::http::StatusCode::NO_CONTENT.into_response();
            }
            count.fetch_add(1, Ordering::SeqCst);
            axum::Json(json!({ "StatusCode": 0 })).into_response()
        }
    }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let (_root, service, _chat, run, _workspace) =
        fixture_with_runner(format!("http://{address}")).await;
    let saved = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "native", "isolated": true },
        "runnerId": "old-attempt", "completed": false, "terminalCode": null,
    }))
    .unwrap();
    saved.store(&service.store, &run).await.unwrap();
    assert!(
        recover(&service, &service.store.run(&run).await.unwrap())
            .await
            .unwrap()
    );
    assert_eq!(waits.load(Ordering::SeqCst), 0);
    assert_eq!(
        service.store.run_state(&run).await.unwrap().status,
        RunStatus::Queued
    );
    server.abort();
    service.shutdown.cancel();
}

#[tokio::test]
async fn conversation_wait_releases_attempt_on_restart_even_when_cancelled() {
    for (cancel, remote, queued) in [
        (false, false, false),
        (true, false, false),
        (false, true, false),
        (true, true, false),
        (false, false, true),
        (true, false, true),
        (false, true, true),
        (true, true, true),
    ] {
        let (_root, original, chat_id, run_id, _workspace) = fixture().await;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let observed = requests.clone();
        let remote_observed = requests.clone();
        let app = axum::Router::new()
            .route(
                "/runs/{attempt}",
                axum::routing::delete(move || async move {
                    observed.fetch_add(1, Ordering::Relaxed);
                    axum::http::StatusCode::NO_CONTENT
                }),
            )
            .route(
                "/internal/execution/{node}/runs/{attempt}",
                axum::routing::delete(move || async move {
                    remote_observed.fetch_add(1, Ordering::Relaxed);
                    axum::http::StatusCode::SERVICE_UNAVAILABLE
                }),
            );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let mut config = original.config.clone();
        config.runner_url = format!("http://{address}");
        config.public_url = config.runner_url.clone();
        let node = if remote {
            "00000000-0000-4000-8000-0000000000ef"
        } else {
            crate::nodes::LOCAL_NODE_ID
        };
        drop(original);
        let service = Service::new(config).await.unwrap();
        let wakeup = json!({
            "id": "wake",
            "messageId": null,
            "reason": "Waiting",
            "seconds": 3600,
            "createdAt": now(),
            "wakeAt": now() + 3_600_000,
        });
        service
            .store
            .change_run(
                &run_id,
                crate::runs::RunChanges {
                    status: Some(if queued {
                        RunStatus::Queued
                    } else {
                        RunStatus::Succeeded
                    }),
                    finished_at: Some((!queued).then(now)),
                    recovery_pending: Some(queued),
                    session_id: Some(Some("saved".into())),
                    boundary: Some(json!({"isolated": true})),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let mut chat = service
            .store
            .conversation_boundary(&chat_id)
            .await
            .unwrap()
            .unwrap();
        chat["wakeup"] = wakeup.clone();
        service
            .store
            .save_conversation_boundary(chat)
            .await
            .unwrap();
        let checkpoint = RunCheckpoint::from_value(json!({
            "completed": true,
            "terminalCode": 0,
            "launched": true,
            "runnerId": "old-attempt",
            "nodeId": node,
            "prepared": { "isolated": true, "backend": "native" },
            "heldEnvironment": {
                "attempt": "old-attempt",
                "generation": "retained-generation",
                "expiresAt": now() + 60_000,
            },
        }))
        .unwrap();
        checkpoint.store(&service.store, &run_id).await.unwrap();
        if remote {
            use crate::node_fixture::StoreNodeFixture;

            service
                .store
                .put_node_fixture(json!({
                    "id": node, "accepting": false, "lastSeen": 0,
                    "capabilities": { "backend": "native", "kvm": false },
                }))
                .await
                .unwrap();
        }
        service
            .store
            .put_attempt_fixture(json!({
                "id": "old-attempt", "runId": run_id,
                "nodeId": node, "released": false,
            }))
            .await
            .unwrap();

        if remote {
            // The previous remote execution lease has expired; its node
            // cannot serve requests and has no available placement record.
            service.node_lease_deadlines.lock().await.insert(
                "old-attempt".into(),
                tokio::time::Instant::now() - Duration::from_secs(30),
            );
        }
        service.worker.initialize(&service).await.unwrap();
        if cancel {
            service.worker.cancel(&service, &run_id).await.unwrap();
        }
        service.worker.tick(&service).await.unwrap();
        recover_completed_environments(&service).await.unwrap();

        assert_eq!(requests.load(Ordering::Relaxed), 1);
        let attempt = service
            .store
            .attempt_fixture("old-attempt")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(attempt["released"], true);
        let current = service.store.run(&run_id).await.unwrap();
        assert_eq!(current["recoveryPending"], false);
        assert_eq!(
            current["status"],
            if cancel { "cancelled" } else { "succeeded" },
            "cancel={cancel}, remote={remote}, queued={queued}"
        );
        let chat = service.chat_detail(&chat_id).await.unwrap();
        if cancel {
            assert!(chat["wakeup"].is_null());
        } else {
            assert_eq!(chat["wakeup"]["id"], wakeup["id"]);
            assert_eq!(chat["wakeup"]["wakeAt"], wakeup["wakeAt"]);
        }
        assert!(service.worker.active.lock().await.is_empty());
        server.abort();
    }
}

#[tokio::test]
async fn recovered_antigravity_stop_requires_matching_admission_evidence() {
    for (observed, never_launched, manual_resume, requires_fresh_input) in [
        (None, false, None, true),
        (Some("previous"), false, None, true),
        (Some("execution"), false, None, false),
        (None, true, None, false),
        (None, false, Some(("message", None, true, None)), false),
        (None, false, Some(("other-message", None, true, None)), true),
        (
            None,
            false,
            Some(("message", Some("execution"), true, None)),
            true,
        ),
        (None, false, Some(("message", None, false, None)), false),
        (
            None,
            false,
            Some(("message", None, false, Some("new-runner"))),
            false,
        ),
        (
            None,
            false,
            Some(("other-message", None, false, Some("new-runner"))),
            true,
        ),
        (
            None,
            false,
            Some(("message", Some("execution"), false, Some("new-runner"))),
            true,
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(move |db| {
                db.add_run_fixture(&json!({
                    "id": "run", "taskId": "chat", "status": "queued",
                    "recoveryPending": true, "sessionId": "saved", "resumeAvailable": true,
                    "cancelRequestedAt": 10,
                    "chatExecution": { "messageId": "message" },
                }))?;
                let mut saved = RunCheckpoint::from_value(json!({
                    "runnerId": "runner", "launched": true, "launchedTurn": "message",
                    "antigravityControllerTurn": "controller-turn",
                    "antigravityStopObservedFor": observed,
                    "startRejected": never_launched,
                }))?;
                if let Some((message, attempt, pending, runner)) = manual_resume {
                    saved.turn_pending = Some(pending);
                    if let Some(runner) = runner {
                        saved.runner_id = Some(Some(runner.into()));
                    }
                    saved.antigravity_manual_resume =
                        Some(super::super::checkpoint::AntigravityManualResume {
                            message_id: message.into(),
                            attempt_id: attempt.map(str::to_owned),
                        });
                }
                saved.progress = Some(super::super::progress::Progress::launched(
                    "execution".into(),
                    Some("runner".into()),
                    None,
                    Some("message".into()),
                    0,
                ));
                saved.store_in(db, "run")?;

                assert!(!finish_recovery(db, "run", Some(&saved))?);

                let run = db.run_state("run")?.unwrap();
                assert_eq!(run.status, RunStatus::Cancelled);
                assert_eq!(run.resume_available, !requires_fresh_input);
                assert_eq!(
                    run.summary.contains("Send a new message"),
                    requires_fresh_input
                );
                let saved = RunCheckpoint::load_in(db, "run")?.unwrap();
                assert_eq!(
                    saved.antigravity_replay_refused(Some("message")),
                    requires_fresh_input
                );
                Ok(())
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn completed_conversation_recovery_preserves_outcome_and_respects_cancellation() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let record = json!({
                "id": "run", "taskId": "chat", "status": "queued", "createdAt": 0,
                "recoveryPending": true, "sessionId": "saved", "resumeAvailable": false,
                "outcome": { "status": "completed" },
            });
            db.add_run_fixture(&record)?;
            let checkpoint = RunCheckpoint::from_value(json!({ "completed": true }))?;
            assert!(!finish_recovery(db, "run", Some(&checkpoint))?);
            let finished = db.run("run")?.unwrap();
            assert_eq!(finished["status"], "succeeded");
            assert_eq!(finished["resumeAvailable"], false);
            assert!(finished["finishedAt"].is_number());
            assert_eq!(finished["outcome"]["status"], "completed");
            for settled in [false, true] {
                // A stale recovery snapshot preceded this cancellation. Completion
                // must read it in the same transaction that writes the next state.
                db.change_run(
                    "run",
                    crate::runs::RunChanges {
                        status: Some(cairn_contracts::RunStatus::Queued),
                        recovery_pending: Some(true),
                        cancel_requested_at: Some(Some(now())),
                        ..Default::default()
                    },
                )?;
                let mut checkpoint = checkpoint.clone();
                if settled {
                    checkpoint.settled =
                        Some(Some(Settled::from_state(&db.run_state("run")?.unwrap())));
                }
                assert!(!finish_recovery(db, "run", Some(&checkpoint))?);
                let cancelled = db.run("run")?.unwrap();
                assert_eq!(cancelled["status"], "cancelled");
                assert!(cancelled["wakeup"].is_null());
                assert_eq!(cancelled["recoveryPending"], false);
                assert!(db.active()?.is_empty());
            }
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn compaction_completed_before_restart_keeps_the_last_reply_and_outcome() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let outcome = json!({ "status": "completed", "messageId": "first" });
            let record = json!({
                "id": "chat-run",
                "taskId": "chat",
                "status": "queued",
                "createdAt": 0,
                "recoveryPending": true,
                "sessionId": "saved",
                "summary": "Last reply",
                "finishedAt": 500,
                // Resuming the interrupted compaction cleared the run's outcome.
                "outcome": null,
                "chatExecution": {
                    "messageId": "compact:fixture",
                    "text": "",
                    "attachments": [],
                    "recovery": false,
                    "operation": "compact",
                    "previous": { "summary": "Last reply", "finishedAt": 500, "outcome": outcome },
                },
            });
            db.add_run_fixture(&record)?;

            // The compaction's `turn.completed` was saved; the manager stopped before
            // settling the run, and a compaction leaves no reply in the checkpoint.
            let checkpoint = RunCheckpoint::from_value(json!({ "completed": true }))?;
            assert_eq!(checkpoint.last_message(), "");
            assert!(!finish_recovery(db, "chat-run", Some(&checkpoint))?);

            let recovered = db.run("chat-run")?.unwrap();
            assert_eq!(recovered["status"], "succeeded");
            assert_eq!(recovered["recoveryPending"], false);
            assert_eq!(recovered["summary"], "Last reply");
            assert_eq!(recovered["finishedAt"], 500);
            assert_eq!(recovered["outcome"], outcome);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn recovery_commits_the_fenced_failure_before_requesting_optional_retirement() {
    check_cleanup_observation(false, false).await;
    check_cleanup_observation(true, false).await;
}

#[tokio::test]
async fn graceful_shutdown_during_cleanup_probe_keeps_the_receipt_for_restart() {
    check_cleanup_observation(false, true).await;
}

async fn check_cleanup_observation(restart_before_publication: bool, shutdown_during_probe: bool) {
    use crate::run_fixture::DbRunFixture;
    use axum::{
        Json, Router,
        http::Uri,
        routing::{delete, post},
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    let attempt = crate::config::id();
    let evidence = Arc::new(tokio::sync::OnceCell::<(Arc<Service>, String)>::new());
    let probed = Arc::new(AtomicBool::new(false));
    let stopped = json!({
        "StatusCode": 70,
        "FinalizationFailed": true,
        "NativeCleanup": {
            "attemptId": attempt,
            "workloadFenced": true,
            "message": "Legacy stop still reports conversation cleanup pending."
        }
    });
    let app = Router::new()
        .route(
            "/runs/{attempt}",
            delete(move || async move { Json(stopped) }),
        )
        .route(
            "/runs/{attempt}/wait",
            post({
                let (attempt, evidence, probed) =
                    (attempt.clone(), evidence.clone(), probed.clone());
                move |uri: Uri| {
                    let (attempt, evidence, probed) =
                        (attempt.clone(), evidence.clone(), probed.clone());
                    async move {
                        let mut receipt = json!({
                            "StatusCode": 70,
                            "FinalizationFailed": true,
                            "NativeCleanup": {
                                "attemptId": attempt,
                                "workloadFenced": true,
                                "message": "Native cleanup was pending."
                            }
                        });
                        if uri.query() == Some(crate::runner::NATIVE_CLEANUP_RETIREMENT_QUERY) {
                            let (service, run) = evidence.get().unwrap();
                            let store = &service.store;
                            let saved = RunCheckpoint::load(store, run).await.unwrap().unwrap();
                            assert_eq!(
                                saved.finalization_failure_attempt.as_deref(),
                                Some(attempt.as_str())
                            );
                            assert_eq!(
                                saved.finalization_error(),
                                Some("Native cleanup was pending.")
                            );
                            let run = run.clone();
                            let events = store
                                .read(move |db| db.events_fixture(&run, 0, 100))
                                .await
                                .unwrap();
                            assert!(events.iter().all(|event| event["type"] != "error"));
                            probed.store(true, Ordering::Release);
                            if shutdown_during_probe {
                                service.shutdown.cancel();
                            }
                            receipt["NativeCleanup"]["retired"] = true.into();
                        }
                        Json(receipt)
                    }
                }
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (_root, service, _chat, run, _workspace) = fixture_with_runner(url).await;
    assert!(evidence.set((service.clone(), run.clone())).is_ok());
    let mut saved = RunCheckpoint::from_value(json!({
        "prepared": { "backend": "native", "isolated": true },
        "runnerId": attempt,
        "remainingMs": restart_before_publication.then_some(0)
    }))
    .unwrap();
    if restart_before_publication {
        let id = run.clone();
        service
            .store
            .transaction(move |db| {
                saved.record_controller_observation(
                    db,
                    &id,
                    &attempt,
                    Some(crate::runner::ControllerResult {
                        code: crate::runner::CONTROLLER_FAILED,
                        finalization_failed: true,
                        physical_finalized: false,
                        terminal_reason: None,
                        native_cleanup: Some("Native cleanup was pending.".into()),
                    }),
                )?;
                assert!(saved.cleanup_observation_pending());
                saved.store_in(db, &id)
            })
            .await
            .unwrap();
    } else {
        saved.store(&service.store, &run).await.unwrap();
    }

    let snapshot = service.store.run(&run).await.unwrap();
    let recovered = recover(&service, &snapshot).await;
    assert!(probed.load(Ordering::Acquire));
    if shutdown_during_probe {
        assert_eq!(recovered.unwrap_err().message, "Worker is restarting.");
        let saved = RunCheckpoint::load(&service.store, &run)
            .await
            .unwrap()
            .unwrap();
        assert!(saved.cleanup_observation_pending());
        assert_eq!(
            saved.finalization_error(),
            Some("Native cleanup was pending.")
        );
        let events = service
            .store
            .read(move |db| db.events_fixture(&run, 0, 100))
            .await
            .unwrap();
        assert!(events.iter().all(|event| event["type"] != "error"));
        server.abort();
        return;
    }
    assert!(!recovered.unwrap());
    assert_eq!(service.store.run(&run).await.unwrap()["status"], "failed");
    let saved = RunCheckpoint::load(&service.store, &run)
        .await
        .unwrap()
        .unwrap();
    assert!(!saved.cleanup_observation_pending());
    assert!(
        saved
            .finalization_error()
            .unwrap()
            .contains("Native disk cleanup completed")
    );
    let events = service
        .store
        .read(move |db| db.events_fixture(&run, 0, 100))
        .await
        .unwrap();
    let errors = events
        .iter()
        .filter(|event| event["type"] == "error")
        .collect::<Vec<_>>();
    assert_eq!(errors.len(), 1);
    assert!(
        errors[0]["text"]
            .as_str()
            .unwrap()
            .contains("Native disk cleanup completed")
    );
    server.abort();
}

#[tokio::test]
async fn settled_success_never_requires_readmission_before_retirement() {
    let (_root, service, _chat, run, _workspace) = fixture().await;
    service
        .store
        .transaction(move |db| {
            let state = db.run_state(&run)?.unwrap();
            let record = db.run(&run)?.unwrap();
            let mut saved = RunCheckpoint::fresh(None);
            saved.settled = Some(Some(Settled::from_state(
                &cairn_contracts::ExecutionState {
                    status: RunStatus::Succeeded,
                    ..state.clone()
                },
            )));
            assert!(recovery_cannot_replay(Some(&saved), None, &state, &record));
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn recovery_fences_a_claimed_wait_without_replaying_it() {
    let (_root, service, _, _, workspace) = fixture().await;
    service
        .store
        .transaction(move |db| {
            for backend in ["native", "firecracker"] {
                for (dispatched, completed) in [(true, false), (false, false), (true, true)] {
                    let id = crate::config::id();
                    let wakeup = crate::config::id();
                    db.add_run_fixture(&json!({
                        "id": id, "taskId": id, "status": "running", "sessionId": "saved-session",
                        "workspace": workspace, "recoveryPending": true, "resumeAvailable": true,
                        "waitInputId": wakeup, "chatExecution": { "messageId": wakeup },
                    }))?;
                    let saved = RunCheckpoint::from_value(json!({
                        "prepared": { "backend": backend, "isolated": true },
                        "runnerId": "attempt", "launched": true,
                        "launchedTurn": if dispatched { &wakeup } else { "previous" },
                        "completed": completed, "remainingMs": null,
                        "terminalCode": completed.then_some(0),
                    }))?;
                    saved.store_in(db, &id)?;
                    let state = db.run_state(&id)?.unwrap();
                    let run = db.run(&id)?.unwrap();
                    // This is the decision after fencing the previous attempt. A verified
                    // refusal restores the earlier claim, so that case can still readmit.
                    assert_eq!(
                        finish_recovery(db, &id, Some(&saved))?,
                        !dispatched,
                        "{backend}"
                    );
                    assert_eq!(
                        recovery_cannot_replay(Some(&saved), None, &state, &run),
                        dispatched,
                        "{backend}"
                    );
                    let state = db.run_state(&id)?.unwrap();
                    assert_eq!(state.session_id.as_deref(), Some("saved-session"));
                    assert_eq!(state.workspace.as_deref(), workspace.to_str());
                    assert!(!state.recovery_pending);
                    if completed {
                        assert_eq!(state.status, RunStatus::Succeeded);
                    } else if dispatched {
                        assert_eq!(state.status, RunStatus::Interrupted);
                        assert!(!state.resume_available);
                    }
                }
            }
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn first_wait_after_native_cleanup_retirement_cannot_replay_an_incomplete_turn() {
    let (_root, service, _chat_id, run_id, _workspace) = fixture().await;
    let attempt = crate::config::id();
    let result = crate::native::retired_cleanup_completion(&attempt).await;
    assert_eq!(result.code, crate::runner::CONTROLLER_FAILED);
    assert!(result.physical_finalized);
    assert!(!result.finalization_failed);
    let message = result.native_cleanup.clone().unwrap();
    assert!(message.contains("Native disk cleanup completed"));
    service
        .store
        .transaction(move |db| {
            let mut saved = RunCheckpoint::from_value(json!({
                "prepared": { "backend": "native", "isolated": true },
                "runnerId": attempt,
                "remainingMs": null
            }))?;
            assert!(!saved.completed());
            saved.record_controller_result(db, &run_id, &attempt, Some(result))?;
            saved.store_in(db, &run_id)?;

            let saved = RunCheckpoint::load_in(db, &run_id)?.unwrap();
            let state = db.run_state(&run_id)?.unwrap();
            let run = db.run(&run_id)?.unwrap();
            assert_eq!(saved.finalization_error(), Some(message.as_str()));
            assert!(recovery_cannot_replay(Some(&saved), None, &state, &run));
            assert!(!finish_recovery(db, &run_id, Some(&saved))?);
            assert_eq!(db.run(&run_id)?.unwrap()["status"], "failed");
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn completed_turn_with_late_controller_failure_settles_without_relaunch() {
    let (_root, service, _chat_id, run_id, _workspace) = fixture().await;
    let checkpoint = super::super::checkpoint::Checkpoint::new(
        service.store.clone(),
        run_id.clone(),
        RunCheckpoint::fresh(None),
    );
    let mut activity =
        crate::performance::Activity::new(&run_id, "fixture", "host", Provider::Codex);
    let mut log_total = 500_000;
    for event in [
        json!({ "type": "turn.completed" }),
        json!({ "type": "runner.failed", "error": { "message": "Workspace sealing failed" } }),
    ] {
        super::super::output::record(
            &service,
            &super::super::output::Output {
                kind: super::super::output::OutputKind::Stdout,
                raw: event.to_string(),
                received: tokio::time::Instant::now(),
            },
            &checkpoint,
            super::super::output::Attempt::default(),
            &[],
            &mut log_total,
            &mut activity,
        )
        .await
        .unwrap();
    }
    let saved = RunCheckpoint::load(&service.store, &run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.last_error(), "Workspace sealing failed");
    let run = service.store.run(&run_id).await.unwrap();
    assert!(!recover(&service, &run).await.unwrap());
    assert_eq!(
        service.store.run(&run_id).await.unwrap()["status"],
        "succeeded"
    );
}

#[tokio::test]
async fn deletion_during_account_preparation_leaves_no_orphan_files() {
    let (_root, service, chat_id, run_id, workspace) = fixture().await;
    service.accounts.initialize(&service).await.unwrap();
    let mut account = serde_json::to_value(
        service
            .accounts
            .create(&service, Provider::Codex, "Ready")
            .await
            .unwrap(),
    )
    .unwrap();
    account["state"] = "ready".into();
    account["usage"] = json!({
        "allowed": true,
        "checkedAt": now(),
        "windows": [{ "id": "w", "usedPercent": 20, "models": [] }],
        "resets": null
    });
    service
        .store
        .save_account_fixture(account.clone())
        .await
        .unwrap();
    let account_guard = service.accounts.lock(text(&account, "id")).await;
    let run = service.store.run(&run_id).await.unwrap();
    let mut pass = Pass::default();
    let state = service.store.run_state(&run_id).await.unwrap();
    let admission = service
        .worker
        .try_launch(&service, background(run, state), &mut pass);
    tokio::pin!(admission);
    let account_mutex = tokio::sync::OwnedMutexGuard::mutex(&account_guard);
    let owners = Arc::strong_count(account_mutex);
    tokio::time::timeout(
        Duration::from_secs(2),
        std::future::poll_fn(|cx| {
            assert!(admission.as_mut().poll(cx).is_pending());
            if Arc::strong_count(account_mutex) > owners {
                Poll::Ready(())
            } else {
                Poll::Pending
            }
        }),
    )
    .await
    .unwrap();

    service.chat_delete(&chat_id, true).await.unwrap();
    let other = service.chat_create(json!({})).await.unwrap();
    let other_id = text(&other, "id");
    service.chat_delete(other_id, true).await.unwrap();
    service.cleanup_conversations().await.unwrap();
    service.cleanup_conversations().await.unwrap();
    assert!(
        service
            .store
            .conversation_boundary(other_id)
            .await
            .unwrap()
            .is_none(),
        "Blocked preparation must not stall unrelated deletion"
    );

    drop(account_guard);
    admission.await.unwrap();
    assert!(service.worker.active.lock().await.is_empty());
    assert!(
        service
            .accounts
            .lease(&service, &run_id)
            .await
            .unwrap()
            .is_none()
    );
    service.cleanup_conversations().await.unwrap();
    assert!(
        service
            .store
            .conversation_boundary(&chat_id)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(service.store.run(&run_id).await.unwrap_err().status, 404);
    assert!(
        service
            .store
            .checkpoint_boundary(&run_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        !workspace.exists(),
        "Account preparation must not recreate a purged run directory"
    );
}

#[tokio::test]
async fn a_retry_that_expires_during_preparation_cannot_register() {
    let (_root, service, _chat_id, run_id, workspace) = fixture().await;
    let _prepared = service
        .store
        .change_run(
            &run_id,
            crate::runs::RunChanges {
                retry: Some(Some(
                    serde_json::from_value(json!({
                        "attempt": 1,
                        "limit": 5,
                        "nextAttemptAt": now() - 1,
                        "deadlineAt": now() + 60_000,
                        "cause": {"kind":"timeout","message":"temporary"},
                    }))
                    .unwrap(),
                )),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let prepared = service.store.run(&run_id).await.unwrap();
    // Admission captured an eligible run, then waits behind asynchronous work.
    let active = service.worker.active.lock().await;
    let registration = service
        .worker
        .register(&service, &prepared, CancellationToken::new());
    tokio::pin!(registration);
    std::future::poll_fn(|cx| {
        assert!(registration.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    service
        .store
        .change_run(
            &run_id,
            crate::runs::RunChanges {
                retry: Some({
                    let mut retry = service.store.run_state(&run_id).await.unwrap().retry;
                    retry.as_mut().unwrap().deadline_at = Some(now() - 1);
                    retry
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    drop(active);
    assert!(!registration.await.unwrap());
    let stopped = service.store.run(&run_id).await.unwrap();
    assert_eq!(stopped["status"], RunStatus::Failed);
    assert!(stopped["retry"]["nextAttemptAt"].is_null());
    assert!(service.worker.active.lock().await.is_empty());
    assert_eq!(
        tokio::fs::read_to_string(workspace.join("work.txt"))
            .await
            .unwrap(),
        "Private work"
    );
}

#[tokio::test]
async fn deletion_committed_before_registration_prevents_stale_admission() {
    let (_root, service, chat_id, run_id, workspace) = fixture().await;
    let prepared = service.store.run(&run_id).await.unwrap();

    assert!(
        service
            .worker
            .register(&service, &prepared, CancellationToken::new())
            .await
            .unwrap()
    );
    assert!(
        !service
            .worker
            .register(&service, &prepared, CancellationToken::new())
            .await
            .unwrap()
    );
    service.worker.active.lock().await.remove(&run_id);

    let active = service.worker.active.lock().await;
    let registration = service
        .worker
        .register(&service, &prepared, CancellationToken::new());
    tokio::pin!(registration);
    std::future::poll_fn(|cx| {
        assert!(registration.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    // The local delete path now fences registration through settlement. Commit
    // just the durable deletion here to exercise a stale queued admission even
    // before an owner has received the cancellation or settled the run.
    let deleting_id = chat_id.clone();
    service
        .store
        .transaction(move |db| {
            let (deleted, _) = crate::conversation_lifecycle::delete(db, &deleting_id, true)?;
            assert_eq!(deleted["lifecycle"], "deleted");
            Ok(())
        })
        .await
        .unwrap();
    let run = service.store.run(&run_id).await.unwrap();
    assert!(!run["cancelRequestedAt"].is_null());
    assert_eq!(run["status"], RunStatus::Queued);
    drop(active);

    assert!(
        !registration.await.unwrap(),
        "A deleted conversation must not gain an execution"
    );
    service.worker.cancel(&service, &run_id).await.unwrap();
    assert!(service.worker.active.lock().await.is_empty());
    service.cleanup_conversations().await.unwrap();
    assert!(
        service
            .store
            .conversation_boundary(&chat_id)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(service.store.run(&run_id).await.unwrap_err().status, 404);
    assert!(
        service
            .store
            .checkpoint_boundary(&run_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(!workspace.exists());
    assert!(
        !service
            .worker
            .register(&service, &prepared, CancellationToken::new())
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn an_admission_prepared_before_merge_cannot_register_after_resume() {
    let (_root, service, chat_id, run_id, _workspace) = fixture().await;
    let source = service
        .agent_fixture(json!({ "name": "Source" }), None)
        .await
        .unwrap();
    let run_id_copy = run_id.clone();
    let source_copy = source.clone();
    let prepared = service
        .store
        .transaction(move |db| {
            crate::run_fixture::change_run_fixture(
                db,
                &run_id_copy,
                &json!({
                    "snapshot": { "agent": source_copy },
                    "chatExecution": { "messageId": "original-message" },
                }),
            )
        })
        .await
        .unwrap();
    service
        .store
        .change_run(
            &run_id,
            crate::runs::RunChanges::status(RunStatus::Cancelled),
        )
        .await
        .unwrap();
    service
        .store
        .transaction({
            let chat_id = chat_id.clone();
            let source = source.clone();
            move |db| {
                let mut chat = db.conversation_boundary(&chat_id)?.unwrap();
                chat["agentId"] = source["id"].clone();
                db.save_conversation_boundary(&chat)?;
                Ok(())
            }
        })
        .await
        .unwrap();
    service
        .merge_agents(
            serde_json::from_value(json!({
                "sourceId": source["id"], "targetId": crate::config::MAIN_AGENT_ID, "confirm": true,
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let resumed = service.worker.resume(&service, &run_id).await.unwrap();
    assert!(
        !service
            .worker
            .register(&service, &prepared, CancellationToken::new())
            .await
            .unwrap()
    );
    assert!(service.worker.active.lock().await.is_empty());
    assert!(
        service
            .worker
            .register(&service, &resumed, CancellationToken::new())
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn restarted_native_dispatch_reaches_history_reconciliation_after_fencing() {
    for provider in ["codex", "claude"] {
        let (_root, service, _, id, _) = fixture().await;
        let run_id = id.clone();
        service
            .store
            .transaction(move |db| {
                db.update_run_boundary_fixture(
                    &id,
                    &json!({ "snapshot": { "agent": { "provider": provider } } }),
                )?;
                let deadline = now() + 120_000;
                db.change_run(
                    &id,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Running),
                        resume_available: Some(true),
                        session_id: Some(Some("saved-session".into())),
                        boundary: Some(json!({
                            "chatExecution": { "messageId": "input", "recovery": true },
                        })),
                        ..Default::default()
                    },
                )?;
                let saved = RunCheckpoint::from_value(json!({
                    "prepared": { "backend": "native", "isolated": true },
                    "runnerId": "attempt", "launched": true, "launchedTurn": "input",
                    "nativeResume": { "state": "dispatched", "deadline": deadline },
                    "nativeRecoveryTurn": "wire-turn", "remainingMs": null,
                    "heldEnvironment": {
                        "attempt": "attempt", "generation": "generation", "expiresAt": deadline,
                    },
                }))?;
                saved.store_in(db, &id)?;
                super::super::restore_after_restart(db)?;
                assert!(db.run_state(&id)?.unwrap().recovery_pending);
                let saved = RunCheckpoint::load_in(db, &id)?.unwrap();
                assert!(saved.held_environment.is_none());
                let ready = finish_recovery(db, &id, Some(&saved))?;
                let state = db.run_state(&id)?.unwrap();
                assert!(ready, "{:?}", state.error);
                assert_eq!(state.status, RunStatus::Queued);
                assert!(!state.recovery_pending);
                assert!(!state.resume_available);
                let next = RunCheckpoint::load_in(db, &id)?.unwrap();
                assert!(next.native_replay_refused());
                assert_eq!(next.controller_recoveries(), 1);
                assert_eq!(
                    next.native_resume,
                    Some(crate::worker::checkpoint::NativeResume::Preparing { deadline })
                );
                let history = next.native_history.as_ref().unwrap();
                let run = db.run(&id)?.unwrap();
                let mut plan =
                    json!({ "sessionId": "saved-session", "execution": run["chatExecution"] });
                history.configure(&run, &mut plan)?;
                assert_eq!(plan["reconcileNativeInput"], true);
                assert_eq!(plan["execution"]["recovery"], true);
                // Codex can still deliver an input its history lacks. Claude Code only continues.
                assert_eq!(plan["requireNativeInput"] == true, provider == "claude");
                plan["sessionId"] = "other".into();
                assert!(history.configure(&run, &mut plan).is_err());
                crate::chats::pause_in(db, &id, true)?;
                assert!(!eligible_run(db, &id)?);
                crate::chats::pause_in(db, &id, false)?;
                assert!(eligible_run(db, &id)?);
                Ok(())
            })
            .await
            .unwrap();
        service.worker.cancel(&service, &run_id).await.unwrap();
        let stopped = service.store.run_state(&run_id).await.unwrap();
        assert_eq!(stopped.status, RunStatus::Cancelled);
        assert!(!stopped.resume_available);
        assert_eq!(
            stopped.summary,
            "Run stopped. Send a new message to continue."
        );
        service.shutdown.cancel();
    }
}

#[tokio::test]
async fn a_live_lost_wakeup_recovers_or_ends_at_its_deadline_when_its_node_is_gone() {
    use super::super::checkpoint::{Checkpoint, NativeResume};
    use crate::node_fixture::DbNodeFixture;
    use axum::{Router, http::StatusCode, routing::any};

    for node_gone in [false, true] {
        let app = Router::new().fallback(any(move |request: axum::extract::Request| async move {
            if node_gone {
                StatusCode::SERVICE_UNAVAILABLE
            } else if request.method() == "DELETE" {
                StatusCode::NO_CONTENT
            } else {
                StatusCode::NOT_FOUND
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let (_root, service, _, id, _) = fixture_with_urls(address.clone(), address).await;
        let attempt = crate::config::id();
        let node = node_gone.then(crate::config::id);
        let (run_id, runner) = (id.clone(), attempt.clone());
        let deadline = now() + 120_000;
        let saved = service
            .store
            .transaction(move |db| {
                if let Some(node) = &node {
                    db.put_node_fixture(&json!({
                        "id": node,
                        "lastSeen": 0,
                        "executionReady": false,
                        "capabilities": { "backend": "native" },
                    }))?;
                    db.put_attempt_fixture(&json!({
                        "id": runner,
                        "runId": run_id,
                        "nodeId": node,
                        "released": false,
                    }))?;
                }
                db.change_run(
                    &run_id,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Running),
                        session_id: Some(Some("saved-session".into())),
                        boundary: Some(json!({
                            "chatExecution": { "messageId": "wake", "recovery": false },
                            "waitInputId": "wake",
                        })),
                        ..Default::default()
                    },
                )?;
                let saved = RunCheckpoint::from_value(json!({
                    "prepared": { "backend": "native", "isolated": true },
                    "nodeId": node,
                    "runnerId": runner,
                    "launched": true,
                    "launchedTurn": "wake",
                    "launchedTurnBefore": "previous",
                    "turnPending": true,
                    "nativeResume": { "state": "dispatched", "deadline": deadline },
                    "nativeRecoveryTurn": "wire-turn",
                    "remainingMs": null,
                    "heldEnvironment": {
                        "attempt": runner,
                        "generation": "generation",
                        "expiresAt": deadline,
                    },
                }))?;
                saved.store_in(db, &run_id)?;
                Ok(saved)
            })
            .await
            .unwrap();
        let checkpoint = Checkpoint::new(service.store.clone(), id.clone(), saved);
        let lost = Error::unavailable("Environment request outcome is unknown.");
        super::super::execution::record_failure_fixture(
            &service,
            &checkpoint,
            &CancellationToken::new(),
            &lost,
            &[],
        )
        .await
        .unwrap();

        let queued = service.store.run(&id).await.unwrap();
        assert_eq!(recover(&service, &queued).await.unwrap(), !node_gone);
        let run_id = id.clone();
        if !node_gone {
            service
                .store
                .read(move |db| {
                    let next = RunCheckpoint::load_in(db, &run_id)?.unwrap();
                    assert!(next.preparing_native_history());
                    assert_eq!(next.controller_recoveries(), 1);

                    let run = db.run(&run_id)?.unwrap();
                    let mut plan = json!({
                        "sessionId": "saved-session",
                        "execution": run["chatExecution"],
                    });
                    next.native_history.unwrap().configure(&run, &mut plan)?;
                    assert_eq!(plan["reconcileNativeInput"], true);
                    assert_eq!(plan["execution"]["messageId"], "wake");
                    Ok(())
                })
                .await
                .unwrap();
            service.shutdown.cancel();
            server.abort();
            continue;
        }

        // The node can still return in time, so nothing is settled yet.
        let waiting = service.store.run_state(&id).await.unwrap();
        assert_eq!(waiting.status, RunStatus::Queued);
        assert!(waiting.recovery_pending);

        service
            .store
            .transaction(move |db| {
                let mut saved = RunCheckpoint::load_in(db, &run_id)?.unwrap();
                saved.native_resume = Some(NativeResume::Dispatched {
                    deadline: Some(now() - 1),
                });
                saved.store_in(db, &run_id)
            })
            .await
            .unwrap();
        service.node_lease_deadlines.lock().await.insert(
            attempt,
            tokio::time::Instant::now() - Duration::from_secs(30),
        );
        let queued = service.store.run(&id).await.unwrap();
        assert!(!recover(&service, &queued).await.unwrap());
        let ended = service.store.run_state(&id).await.unwrap();
        assert_eq!(ended.status, RunStatus::Failed);
        assert_eq!(
            ended.error.as_deref(),
            Some(NativeResume::UNCERTAIN_MESSAGE)
        );
        assert!(!ended.resume_available);
        service.shutdown.cancel();
        server.abort();
    }
}

#[tokio::test]
async fn only_an_expired_codex_wakeup_stops_waiting_for_its_history_check() {
    let (_root, service, _, id, _) = fixture().await;
    let state = service.store.run_state(&id).await.unwrap();
    for (provider, wake, expired, stops) in [
        ("codex", true, true, true),
        ("codex", true, false, false),
        ("codex", false, true, false),
        ("claude", true, true, false),
        ("opencode", true, true, false),
    ] {
        let run = json!({
            "sessionId": "saved-session",
            "snapshot": { "agent": { "provider": provider, "access": { "backend": "native" } } },
            "chatExecution": { "messageId": "input", "recovery": true },
            "waitInputId": wake.then_some("input"),
        });
        let saved = RunCheckpoint::from_value(json!({
            "prepared": { "backend": "native", "isolated": true },
            "runnerId": "attempt",
            "launched": true,
            "launchedTurn": "input",
            "nativeResume": {
                "state": "dispatched",
                "deadline": now() + if expired { -1 } else { 60_000 },
            },
            "nativeRecoveryTurn": "wire-turn",
            "remainingMs": null,
        }))
        .unwrap();
        assert!(saved.native_history_for(&run).is_some(), "{provider}");
        assert_eq!(
            recovery_cannot_replay(Some(&saved), None, &state, &run),
            stops,
            "{provider}, wakeup {wake}, expired {expired}"
        );
    }
    service.shutdown.cancel();
}

#[tokio::test]
async fn an_expired_native_dispatch_stays_uncertain() {
    // The deadline passes before recovery, or while the reconciliation is queued.
    for (provider, queued) in [("codex", false), ("claude", false), ("claude", true)] {
        let (_root, service, _, id, _) = fixture().await;
        service
            .store
            .transaction(move |db| {
                db.update_run_boundary_fixture(
                    &id,
                    &json!({ "snapshot": { "agent": { "provider": provider } } }),
                )?;
                db.change_run(
                    &id,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Running),
                        resume_available: Some(true),
                        session_id: Some(Some("saved-session".into())),
                        boundary: Some(json!({
                            "chatExecution": { "messageId": "input", "recovery": true },
                        })),
                        ..Default::default()
                    },
                )?;
                let deadline = now() + if queued { 120_000 } else { -1 };
                let saved = RunCheckpoint::from_value(json!({
                    "prepared": { "backend": "native", "isolated": true },
                    "runnerId": "attempt", "launched": true, "launchedTurn": "input",
                    "nativeResume": { "state": "dispatched", "deadline": deadline },
                    "nativeRecoveryTurn": "wire-turn", "remainingMs": null,
                }))?;
                saved.store_in(db, &id)?;
                super::super::restore_after_restart(db)?;
                let saved = RunCheckpoint::load_in(db, &id)?.unwrap();
                assert_eq!(finish_recovery(db, &id, Some(&saved))?, queued);
                if queued {
                    let mut next = RunCheckpoint::load_in(db, &id)?.unwrap();
                    next.native_resume = Some(crate::worker::checkpoint::NativeResume::Preparing {
                        deadline: now() - 1,
                    });
                    next.store_in(db, &id)?;
                    expire_native_preparation(db, &id)?;
                }
                let state = db.run_state(&id)?.unwrap();
                assert_eq!(state.status, RunStatus::Failed);
                assert_eq!(
                    state.error.as_deref(),
                    Some(crate::worker::checkpoint::NativeResume::UNCERTAIN_MESSAGE)
                );
                assert!(!state.resume_available);
                assert!(RunCheckpoint::native_replay_refused_in(db, &id)?);
                Ok(())
            })
            .await
            .unwrap();
        service.shutdown.cancel();
    }
}

#[tokio::test]
async fn a_dispatch_without_recoveries_left_stays_uncertain() {
    // Without a dispatch, nothing was delivered and the exhausted budget is the whole story.
    for dispatched in [false, true] {
        let (_root, service, _, id, _) = fixture().await;
        service
            .store
            .transaction(move |db| {
                db.update_run_boundary_fixture(
                    &id,
                    &json!({ "snapshot": { "agent": { "provider": "claude" } } }),
                )?;
                db.change_run(
                    &id,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Queued),
                        recovery_pending: Some(true),
                        session_id: Some(Some("saved-session".into())),
                        boundary: Some(json!({
                            "chatExecution": { "messageId": "input", "recovery": true },
                        })),
                        ..Default::default()
                    },
                )?;
                let resume = json!({
                    "state": if dispatched { "dispatched" } else { "preparing" },
                    "deadline": now() + 60_000,
                });
                let saved = RunCheckpoint::from_value(json!({
                    "prepared": { "backend": "native", "isolated": true },
                    "runnerId": "attempt", "launched": true, "launchedTurn": "input",
                    "nativeResume": resume, "remainingMs": 60_000,
                    "nativeRecoveryTurn": dispatched.then_some("wire-turn"),
                    "controllerRecoveries":
                        crate::worker::execution::MAX_CONTROLLER_RECOVERIES,
                }))?;
                saved.store_in(db, &id)?;
                assert!(!finish_recovery(db, &id, Some(&saved))?);
                let state = db.run_state(&id)?.unwrap();
                assert_eq!(state.status, RunStatus::Failed);
                assert_eq!(
                    state.error.as_deref(),
                    Some(if dispatched {
                        crate::worker::checkpoint::NativeResume::UNCERTAIN_MESSAGE
                    } else {
                        "Execution recovery budget exhausted. Working files were preserved."
                    })
                );
                assert_eq!(
                    RunCheckpoint::native_replay_refused_in(db, &id)?,
                    dispatched
                );
                Ok(())
            })
            .await
            .unwrap();
        service.shutdown.cancel();
    }
}

#[tokio::test]
async fn dispatched_wakeup_preserves_the_claim_and_stop_wins_before_history() {
    for (provider, stop) in [
        ("codex", true),
        ("codex", false),
        ("claude", true),
        ("claude", false),
    ] {
        let (_root, service, _, id, _) = fixture().await;
        service
            .store
            .transaction(move |db| {
                db.update_run_boundary_fixture(
                    &id,
                    &json!({ "snapshot": { "agent": { "provider": provider } } }),
                )?;
                let time = now();
                db.change_run(
                    &id,
                    crate::runs::RunChanges {
                        status: Some(RunStatus::Queued),
                        recovery_pending: Some(true),
                        cancel_requested_at: stop.then_some(Some(time)),
                        session_id: Some(Some("saved-session".into())),
                        boundary: Some(json!({
                            "chatExecution": { "messageId": "wake", "recovery": false },
                            "waitInputId": "wake",
                        })),
                        ..Default::default()
                    },
                )?;
                let saved = RunCheckpoint::from_value(json!({
                    "prepared": { "backend": "native", "isolated": true },
                    "runnerId": "attempt", "launched": true, "launchedTurn": "wake",
                    "nativeResume": { "state": "dispatched", "deadline": time + 60_000 },
                    "nativeRecoveryTurn": "wire-turn", "remainingMs": null,
                    "nativeSteeringReady": true, "nativeResumeQuotaRequired": true,
                }))?;
                saved.store_in(db, &id)?;
                let run = db.run(&id)?.unwrap();
                assert!(saved.wait_launch_claimed(&run));
                assert_eq!(finish_recovery(db, &id, Some(&saved))?, !stop);
                let mut next = RunCheckpoint::load_in(db, &id)?.unwrap();
                assert!(next.wait_launch_claimed(&run));
                assert!(next.native_replay_refused());
                if stop {
                    assert!(next.native_history.is_none());
                    assert_eq!(db.run_state(&id)?.unwrap().status, RunStatus::Cancelled);
                } else {
                    assert_eq!(next.native_resume_quota_required, Some(true));
                    next.record_native_dispatch(
                        Some("wake".into()),
                        "replacement".into(),
                        Some(time + 60_000),
                    );
                    assert!(next.prepare_native_history(&run));
                    let mut plan =
                        json!({ "sessionId": "saved-session", "execution": run["chatExecution"] });
                    next.native_history.unwrap().configure(&run, &mut plan)?;
                    assert_eq!(plan["requireNativeInput"], true);
                    assert_eq!(plan["execution"]["recovery"], true);
                }
                Ok(())
            })
            .await
            .unwrap();
        service.shutdown.cancel();
    }
}

#[tokio::test]
async fn history_recovery_keeps_quota_rotation_bound_to_the_original_input() {
    for (wake, paused_first) in [(false, false), (true, false), (false, true)] {
        let (_root, service, _, id, _) = fixture().await;
        service
            .store
            .transaction(move |db| {
                let deadline = (!paused_first).then(|| now() + 120_000);
                db.change_run(
                    &id,
                    crate::runs::RunChanges {
                        session_id: Some(Some("saved-session".into())),
                        recovery_pending: Some(true),
                        boundary: Some(json!({
                            "chatExecution": { "messageId": "input", "recovery": true },
                            "waitInputId": wake.then_some("input"),
                        })),
                        ..Default::default()
                    },
                )?;
                let mut saved = RunCheckpoint::from_value(json!({
                    "prepared": { "backend": "native", "isolated": true },
                    "runnerId": "attempt", "launched": true, "launchedTurn": "input",
                    "remainingMs": 120_000, "nativeResumeQuotaRequired": wake,
                    "nativeResume": { "state": "dispatched", "deadline": deadline },
                    "nativeRecoveryTurn": "first",
                    "pausedNativeInput": paused_first.then(|| json!({
                        "messageId": "input", "awaitingDispatch": false,
                    })),
                }))?;
                let run = db.run(&id)?.unwrap();
                assert!(saved.prepare_native_history(&run));
                saved.store_in(db, &id)?;
                assert!(RunCheckpoint::held_steering_blocked_in(
                    db,
                    &id,
                    Some("input"),
                    now()
                )?);
                saved.record_native_dispatch(Some("input".into()), "turn".into(), deadline);
                saved.acknowledge_native_input();
                saved.store_in(db, &id)?;
                assert!(!RunCheckpoint::held_steering_blocked_in(
                    db,
                    &id,
                    Some("input"),
                    now()
                )?);
                saved.provider_failure_attempt = Some("attempt".into());
                saved.controller_turn_id = Some("turn".into());
                saved.provider_failed = Some(true);
                saved.codex_quota = Some(true);
                saved.turn_failure_confirmed = Some(true);
                saved.terminal_code = Some(Some(0));
                saved.store_in(db, &id)?;
                assert!(saved.confirmed_codex_quota());
                assert_eq!(finish_recovery(db, &id, Some(&saved))?, !wake);

                let next = RunCheckpoint::load_in(db, &id)?.unwrap();
                assert!(next.native_replay_refused());
                if wake {
                    assert!(next.wait_launch_claimed(&run));
                    assert_eq!(db.run_state(&id)?.unwrap().status, RunStatus::Interrupted);
                } else {
                    assert_eq!(
                        next.native_resume,
                        deadline.map(|deadline| {
                            crate::worker::checkpoint::NativeResume::Preparing { deadline }
                        })
                    );
                    assert!(RunCheckpoint::held_steering_blocked_in(
                        db,
                        &id,
                        Some("input"),
                        now()
                    )?);
                    let mut plan =
                        json!({ "sessionId": "saved-session", "execution": run["chatExecution"] });
                    next.native_history.unwrap().configure(&run, &mut plan)?;
                    assert_eq!(plan["requireNativeInput"], true);
                }
                Ok(())
            })
            .await
            .unwrap();
        service.shutdown.cancel();
    }
}

#[tokio::test]
async fn host_capacity_tracks_reservations_and_replaced_snapshots_within_one_tick() {
    let (_root, service, local, _, _) = fixture().await;
    let mut capacity = HostCapacity::default();
    let managed = text(&service.chat_create(json!({})).await.unwrap(), "id").to_owned();
    let id = managed.clone();
    service
        .store
        .transaction(move |db| {
            db.add_run_fixture(&json!({
                "chatId": id,
                "status": RunStatus::Queued,
                "snapshot": { "agent": { "access": { "backend": "native" } } }
            }))?;
            Ok(())
        })
        .await
        .unwrap();

    // Pin these observations to one reader so a connection change cannot
    // disguise a stale cache hit.
    let reader = rusqlite::Connection::open(service.config.data_dir.join("manager.db")).unwrap();
    let mut count = |id: &str| {
        Db(&reader)
            .snapshot(|db| capacity.count(db, &service, HashSet::from([id.to_owned()])))
            .unwrap()
    };
    assert_eq!(count(&local), 1);
    assert_eq!(count(&managed), 0);
    assert_eq!(count(&managed), 0);

    let id = managed.clone();
    service
        .store
        .transaction(move |db| {
            db.update_run_boundary_fixture(
                &id,
                &json!({
                    "snapshot": { "agent": { "access": { "backend": "firecracker" } } }
                }),
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(count(&managed), 1);
}

#[tokio::test]
async fn tick_keeps_project_locks_but_rechecks_host_slots_after_a_managed_candidate() {
    let root = tempfile::tempdir().unwrap();
    let service = Service::new(crate::config::Config::for_test(root.path()))
        .await
        .unwrap();
    let worker = &service.worker;
    worker.initialize(&service).await.unwrap();
    let ids = (0..5)
        .map(|_| uuid::Uuid::new_v4().to_string())
        .collect::<Vec<_>>();
    let runs = ids.clone();
    service
        .store
        .transaction(move |db| {
            for (index, chat) in runs.iter().enumerate() {
                let backend = if index == 2 { "native" } else { "firecracker" };
                let projects = if matches!(index, 0 | 2 | 3) {
                    json!([{ "id": "shared" }])
                } else {
                    json!([])
                };

                db.add_run_fixture(&json!({
                    "chatId": chat,
                    "createdAt": index,
                    "status": if index == 0 { "running" } else { "queued" },
                    "snapshot": {
                        "agent": { "access": { "backend": backend } },
                        "projects": projects
                    }
                }))?;
            }
            Ok(())
        })
        .await
        .unwrap();

    worker
        .active
        .lock()
        .await
        .insert(ids[0].clone(), CancellationToken::new());
    let _busy_node = worker.preparation.lock().await;
    let _first_host = worker
        .run_preparation_lock(&ids[1])
        .await
        .lock_owned()
        .await;
    let managed = worker
        .run_preparation_lock(&ids[2])
        .await
        .lock_owned()
        .await;
    let _shared = worker
        .run_preparation_lock(&ids[3])
        .await
        .lock_owned()
        .await;
    let last = worker
        .run_preparation_lock(&ids[4])
        .await
        .lock_owned()
        .await;
    let mut tick = std::pin::pin!(worker.tick(&service));

    // The host is full. Only the managed run can prepare. Free the host
    // while it prepares. The shared checkout stays locked for the whole tick,
    // so the last host should be next in line.
    for gate in [managed, last] {
        let mutex = tokio::sync::OwnedMutexGuard::mutex(&gate);
        tokio::time::timeout(
            Duration::from_secs(5),
            std::future::poll_fn(|cx| {
                assert!(tick.as_mut().poll(cx).is_pending());
                if Arc::strong_count(mutex) > 1 {
                    Poll::Ready(())
                } else {
                    Poll::Pending
                }
            }),
        )
        .await
        .unwrap();
        worker.active.lock().await.remove(&ids[0]);
    }
}

/// A node of `slots` slots with queued turns: one of background work, then people's.
async fn background_and_people<const N: usize>(
    root: &std::path::Path,
    slots: u64,
) -> (Arc<Service>, [String; N]) {
    let service = Service::new(crate::config::Config::for_test(root))
        .await
        .unwrap();
    service.worker.initialize(&service).await.unwrap();
    let ids = std::array::from_fn(|_| crate::config::id());
    let runs = ids.clone();
    let agent = service
        .agent_snapshot(crate::config::MAIN_AGENT_ID)
        .await
        .unwrap();
    let node = crate::config::id();
    service
        .store
        .transaction(move |db| {
            use crate::conversation_writers::{EntryWriter, record_message};
            use crate::node_fixture::DbNodeFixture;
            db.put_node_fixture(&json!({
                "id": node, "name": "Titan", "accepting": true, "executionReady": true,
                "runtimeId": crate::nodes::component_runtime(), "lastSeen": now(),
                "slots": slots,
                "capabilities": { "kvm": true, "diskMiB": 8_388_608, "diskTotalMiB": 8_388_608 },
                "limits": { "cpu": 16, "memoryMiB": 65536, "diskMiB": 8_388_608 },
            }))?;
            let mut profile = agent.clone();
            profile["access"]["nodes"] = json!([node]);
            profile["provider"] = "claude".into();
            profile["model"] = "sonnet".into();
            db.save_agent(&serde_json::from_value(profile.clone())?)?;
            for (index, chat) in runs.iter().enumerate() {
                let message = format!("message-{index}");
                db.save_conversation_boundary(&json!({
                    "id": chat, "agentId": crate::config::MAIN_AGENT_ID,
                    "nativeProvenanceUnknown": false,
                }))?;
                db.add_run_fixture(&json!({
                    "chatId": chat, "createdAt": now() + index as i64, "status": "queued",
                    "chatExecution": { "messageId": message, "text": "Go", "attachments": [], "recovery": false },
                    "snapshot": { "agent": profile, "projects": [] },
                }))?;
                db.put_message(&json!({
                    "id": message, "chatId": chat, "text": "Go", "status": "sending", "createdAt": index,
                }))?;
                let writer = if index == 0 {
                    EntryWriter::Agent
                } else {
                    EntryWriter::Person("alice".into())
                };
                record_message(db, chat, &message, &writer)?;
            }
            Ok(())
        })
        .await
        .unwrap();
    (service, ids)
}

/// Fills `slots` slots of the node with the active attempts of other runs.
async fn occupy(service: &Arc<Service>, slots: usize) -> Vec<String> {
    use crate::attempt_fixture::DbAttemptFixture;
    service
        .store
        .transaction(move |db| {
            let nodes = db.nodes_boundary()?;
            let titan = &nodes.iter().find(|node| node["name"] == "Titan").unwrap()["id"];
            (0..slots)
                .map(|_| {
                    let id = crate::config::id();
                    db.put_attempt_fixture(&json!({ "id": id, "nodeId": titan }))?;
                    Ok(id)
                })
                .collect()
        })
        .await
        .unwrap()
}

async fn release(service: &Arc<Service>, attempts: Vec<String>) {
    service
        .store
        .transaction(move |db| {
            for id in attempts {
                db.0.execute("UPDATE attempts SET released=1 WHERE id=?", [id])?;
            }
            Ok(())
        })
        .await
        .unwrap();
}

/// Without a signed-in account, an admitted turn stops at the account it needs.
async fn reached_account(service: &Service, run: &str) -> bool {
    let state = service.store.run_state(run).await.unwrap();
    assert_eq!(state.status, RunStatus::Queued);
    state
        .account_wait_reason
        .is_some_and(|reason| !reason.starts_with(CAPACITY_WAIT_REASON))
}

/// Holds the lane of `run` while it prepares, as its launch does.
async fn prepare(
    service: &Arc<Service>,
    run: &str,
    person: bool,
) -> tokio::sync::OwnedMutexGuard<()> {
    let worker = &service.worker;
    let lane = if person {
        &worker.person_preparation
    } else {
        &worker.preparation
    };
    worker.preparing.lock().unwrap()[usize::from(person)] = run.to_owned();
    let mut active = worker.active.lock().await;
    active.insert(run.to_owned(), CancellationToken::new());
    lane.clone().lock_owned().await
}

/// The preparation of `run` ends before it holds a slot.
async fn give_up(service: &Arc<Service>, run: &str, lane: tokio::sync::OwnedMutexGuard<()>) {
    drop(lane);
    service.worker.active.lock().await.remove(run);
}

#[tokio::test]
async fn a_person_does_not_wait_for_a_background_run_to_prepare() {
    let root = tempfile::tempdir().unwrap();
    let (service, [background, person]) = background_and_people(root.path(), 8).await;
    // Only the slot kept for people is left.
    let slots = occupy(&service, 7).await;
    let lane = prepare(&service, &background, false).await;
    service.worker.tick(&service).await.unwrap();
    assert!(reached_account(&service, &person).await);
    give_up(&service, &background, lane).await;
    release(&service, slots).await;
    service.worker.tick(&service).await.unwrap();
    assert!(reached_account(&service, &background).await);
    // Each launch records who prepares in its lane.
    assert_eq!(
        *service.worker.preparing.lock().unwrap(),
        [background, person]
    );
}

#[tokio::test]
async fn two_preparations_never_count_on_the_same_last_slot() {
    let root = tempfile::tempdir().unwrap();
    let (service, [background, person, other]) = background_and_people(root.path(), 1).await;
    let lane = prepare(&service, &background, false).await;
    service.worker.tick(&service).await.unwrap();
    assert!(!reached_account(&service, &person).await);
    give_up(&service, &background, lane).await;

    // That preparation can also end during a pass: its slot goes to the person first.
    background_too(&service, &other).await;
    let lane = prepare(&service, &background, false).await;
    let mut pass = Pass::default();
    step(&service, &person, &mut pass).await;
    give_up(&service, &background, lane).await;
    step(&service, &other, &mut pass).await;
    assert!(!reached_account(&service, &other).await);

    let lane = prepare(&service, &person, true).await;
    service.worker.tick(&service).await.unwrap();
    assert!(!reached_account(&service, &background).await);
    give_up(&service, &person, lane).await;
    service.worker.tick(&service).await.unwrap();
    assert!(reached_account(&service, &person).await);
}

/// A preparation for another node does not cost overdue work its turn on this one.
#[tokio::test]
async fn overdue_work_keeps_its_turn_while_its_lane_is_busy() {
    for overdue in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let (service, [task, person, elsewhere]) = background_and_people(root.path(), 1).await;
        background_too(&service, &elsewhere).await;
        let [waiting, pinned] = [&task, &elsewhere].map(Clone::clone);
        service
            .store
            .transaction(move |db| {
                db.update_run_placement(
                    &pinned,
                    crate::nodes::run_placement::PlacementChanges {
                        pinned_node_id: Some(Some(crate::config::id())),
                        ..Default::default()
                    },
                )?;
                let waited = if overdue { 11 * 60_000 } else { 0 };
                db.update_run_boundary(&waiting, &json!({ "queuedAt": now() - waited }))
            })
            .await
            .unwrap();
        let lane = prepare(&service, &elsewhere, false).await;
        service.worker.tick(&service).await.unwrap();
        assert_eq!(reached_account(&service, &person).await, !overdue);
        give_up(&service, &elsewhere, lane).await;
        service.worker.tick(&service).await.unwrap();
        assert!(reached_account(&service, &task).await);
        assert!(reached_account(&service, &person).await);
    }
}

/// One step of a scheduling pass.
async fn step(service: &Arc<Service>, run: &str, pass: &mut Pass) {
    let id = run.to_owned();
    let queued = service
        .store
        .read(move |db| {
            let mut queue = db.queued_run_candidates()?.into_iter();
            Ok(queue.find(|queued| queued.state.chat_id == id).unwrap())
        })
        .await
        .unwrap();
    service
        .worker
        .try_launch(service, queued, pass)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_slot_freed_during_a_pass_goes_to_the_person_it_was_refused() {
    let root = tempfile::tempdir().unwrap();
    let (service, [task, person, other]) = background_and_people(root.path(), 1).await;
    background_too(&service, &other).await;
    let slot = occupy(&service, 1).await;
    let mut pass = Pass::default();
    step(&service, &person, &mut pass).await;
    assert!(!reached_account(&service, &person).await);
    release(&service, slot).await;
    for task in [&task, &other] {
        step(&service, task, &mut pass).await;
        assert!(!reached_account(&service, task).await);
    }

    // The next pass starts with the person.
    let mut pass = Pass::default();
    step(&service, &person, &mut pass).await;
    assert!(reached_account(&service, &person).await);
    step(&service, &task, &mut pass).await;
    assert!(reached_account(&service, &task).await);
}

/// An agent rewrote the message of `run`.
async fn background_too(service: &Arc<Service>, run: &str) {
    use crate::conversation_writers::{EntryWriter, record_message};
    let chat = run.to_owned();
    service
        .store
        .transaction(move |db| {
            let run = db.run_record(&chat)?.unwrap();
            let message = text(&run.boundary["chatExecution"], "messageId").to_owned();
            record_message(db, &chat, &message, &EntryWriter::Agent)
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn background_work_leaves_a_slot_to_each_person_who_prepares_next() {
    let root = tempfile::tempdir().unwrap();
    // Five slots, one of which background work never takes.
    let (service, [task, first, second, third]) = background_and_people(root.path(), 5).await;
    let slot = occupy(&service, 1).await;
    let lane = prepare(&service, &first, true).await;
    service.worker.tick(&service).await.unwrap();
    for run in [&second, &third, &task] {
        assert!(!reached_account(&service, run).await);
    }
    let waiting = service.store.run_state(&task).await.unwrap();
    let reason = waiting.account_wait_reason.unwrap_or_default();
    assert!(
        reason.contains("Titan keeps 4 free slots for messages from people"),
        "{reason}"
    );
    // With one more, the task starts beside them.
    release(&service, slot).await;
    service.worker.tick(&service).await.unwrap();
    assert!(!reached_account(&service, &second).await);
    assert!(reached_account(&service, &task).await);
    give_up(&service, &first, lane).await;
    service.worker.tick(&service).await.unwrap();
    assert!(reached_account(&service, &second).await);
}

#[tokio::test]
async fn a_pass_puts_people_first_until_background_work_is_owed_its_share() {
    use crate::conversation_writers::{EntryWriter, record_message};
    use crate::{attempt_fixture::DbAttemptFixture, node_fixture::DbNodeFixture};
    let root = tempfile::tempdir().unwrap();
    let (service, [background, person]) = background_and_people(root.path(), 8).await;
    let s = service.clone();
    service
        .store
        .transaction(move |db| {
            let order = |db: &Db<'_>| -> Result<Vec<String>> {
                let mut queue = db.queued_run_candidates()?;
                order_queue(db, &s, &mut queue, &HashSet::new())?;
                Ok(queue.into_iter().map(|run| run.state.chat_id).collect())
            };
            let (people, owed) = (
                vec![person.clone(), background.clone()],
                vec![background.clone(), person.clone()],
            );
            assert_eq!(order(db)?, people);
            let eleven_minutes_ago = now() - 11 * 60_000;
            db.update_run_boundary(&background, &json!({ "queuedAt": eleven_minutes_ago }))?;
            assert_eq!(order(db)?, owed);

            // It takes turns with people, up to its share: two of eight slots.
            let nodes = db.nodes_boundary()?;
            let node = &nodes.iter().find(|node| node["name"] == "Titan").unwrap()["id"];
            let last = now();
            for (at, run, expected) in [
                (last - 4, "task", &people),
                (last - 3, person.as_str(), &owed),
                (last - 2, "another task", &people),
                (last - 1, person.as_str(), &people),
            ] {
                db.put_attempt_fixture(&json!({
                    "nodeId": node, "runId": run, "createdAt": at, "released": run == person,
                }))?;
                assert_eq!(order(db)?, *expected, "{run}");
            }

            // Room on a node its agent may not use does not concern it.
            db.put_node_fixture(&json!({
                "id": crate::config::id(), "name": "Atlas", "accepting": true,
                "executionReady": true, "runtimeId": crate::nodes::component_runtime(),
                "lastSeen": now(), "slots": 8, "capabilities": { "kvm": true },
            }))?;
            assert_eq!(order(db)?, people);

            // On a single slot, each of them waits for one turn of the other at most.
            let mut titan = nodes
                .iter()
                .find(|node| node["name"] == "Titan")
                .unwrap()
                .clone();
            titan["slots"] = 1.into();
            db.put_node_fixture(&titan)?;
            db.0.execute("UPDATE attempts SET released=1", [])?;
            assert_eq!(order(db)?, owed);
            db.put_attempt_fixture(&json!({
                "nodeId": node, "runId": "task", "createdAt": now(), "released": true,
            }))?;
            assert_eq!(order(db)?, people);

            // The conversation of that background turn waits again, now for a person. It
            // still started last.
            db.0.execute("DELETE FROM attempts", [])?;
            let started = |db: &Db<'_>, writer: &EntryWriter| -> Result<()> {
                record_message(db, &person, "message-1", writer)
            };
            started(db, &EntryWriter::Agent)?;
            let id = crate::config::id();
            db.put_attempt_fixture(&json!({
                "id": id, "nodeId": node, "runId": person, "createdAt": now(), "released": true,
            }))?;
            let attempt = db.attempt(&id)?.unwrap();
            crate::admission_priority::record_start(db, &attempt)?;
            started(db, &EntryWriter::Person("alice".into()))?;
            assert_eq!(order(db)?, people);
            // Without its record, as after an update, the current class decides.
            db.delete(&format!("node-last-start:{}", attempt.node_id))?;
            assert_eq!(order(db)?, owed);
            db.put_attempt_fixture(&json!({
                "nodeId": node, "runId": "task", "createdAt": now() + 1, "released": true,
            }))?;
            assert_eq!(order(db)?, people);

            // An idle node of the same agent is owed a background turn, but this one would
            // still start on Titan, the agent's first choice, ahead of the person there.
            let boreas = crate::config::id();
            let mut idle = titan.clone();
            (idle["id"], idle["name"]) = (json!(boreas), "Boreas".into());
            db.put_node_fixture(&idle)?;
            let mut agent = db.agent_snapshot(crate::config::MAIN_AGENT_ID)?.unwrap();
            agent["access"]["nodes"] = json!([node, boreas]);
            let mut prefer = |first: &Value, second: &Value| -> Result<()> {
                agent["nodePriorities"] = json!([first, second]);
                db.save_agent(&serde_json::from_value(agent.clone())?)?;
                Ok(())
            };
            prefer(node, &json!(boreas))?;
            assert_eq!(order(db)?, people);
            prefer(&json!(boreas), node)?;
            assert_eq!(order(db)?, owed);
            Ok(())
        })
        .await
        .unwrap();
}

/// Overdue turns that start together as processes of the host stay within one share.
#[tokio::test]
async fn overdue_host_processes_pass_ahead_within_their_share() {
    let root = tempfile::tempdir().unwrap();
    let (service, [first, person, second]) = background_and_people(root.path(), 8).await;
    background_too(&service, &second).await;
    let order = |concurrency: usize, active: Vec<String>| {
        let overdue = [first.clone(), second.clone()];
        let store = service.store.clone();
        async move {
            store
                .transaction(move |db| {
                    let ago = now() - 11 * 60_000;
                    for (at, run) in overdue.iter().enumerate() {
                        db.update_run_boundary(run, &json!({ "queuedAt": ago + at as i64 }))?;
                    }
                    let mut queue = db.queued_run_candidates()?;
                    crate::admission_priority::order(
                        &mut queue,
                        |queued| queued.turn,
                        || Owed::load(db, &active, concurrency, false),
                        |owed, queued| owed.covers(db, &queued.state.chat_id, true),
                    )?;
                    Ok(queue
                        .into_iter()
                        .map(|run| run.state.chat_id)
                        .collect::<Vec<_>>())
                })
                .await
                .unwrap()
        }
    };
    let [first, second, person] = [&first, &second, &person].map(Clone::clone);
    let ahead = |runs: &[&String]| runs.iter().map(|run| (*run).clone()).collect::<Vec<_>>();
    // One of four places, two of eight, and none when there is a single one.
    assert_eq!(order(4, vec![]).await, ahead(&[&first, &person, &second]));
    assert_eq!(order(8, vec![]).await, ahead(&[&first, &second, &person]));
    assert_eq!(order(1, vec![]).await, ahead(&[&person, &first, &second]));
    // The share counts what already runs.
    let running = vec![first.clone()];
    assert_eq!(order(4, running).await, ahead(&[&person, &first, &second]));
}
