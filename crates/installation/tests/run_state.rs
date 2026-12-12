//! Lifecycle writes keep admission constraints and partial failures atomic.
use cairn_contracts::{ExecutionState, RunStatus};
use cairn_installation::{nodes::run_placement::PlacementChanges, runs::RunChanges, store::Store};
use serde_json::json;

fn state(chat_id: &str) -> ExecutionState {
    serde_json::from_value(json!({
        "chatId": chat_id,
        "status": "queued",
        "createdAt": 1,
    }))
    .unwrap()
}

#[tokio::test]
async fn unchanged_lifecycle_assignments_do_not_wake_subscribers() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let expected = state("chat");
    store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({ "id": "chat" }))?;
            db.admit_run(&state("chat"), None, &json!({}))?;
            Ok(())
        })
        .await
        .unwrap();
    let changes = store.subscribe();
    let revision = store.revision();
    for change in [
        RunChanges::default(),
        RunChanges {
            summary: Some(String::new()),
            ..Default::default()
        },
        RunChanges {
            status: Some(RunStatus::Queued),
            ..Default::default()
        },
        RunChanges {
            resume_count: Some(0),
            ..Default::default()
        },
        RunChanges {
            placement: Some(Box::new(PlacementChanges::default())),
            ..Default::default()
        },
        RunChanges {
            placement: Some(Box::new(PlacementChanges {
                node_state: Some(None),
                required_tags: Some(None),
                ..Default::default()
            })),
            ..Default::default()
        },
    ] {
        assert_eq!(store.change_run("chat", change).await.unwrap(), expected);
        assert_eq!(store.revision(), revision);
        assert!(!changes.has_changed().unwrap());
    }
}

#[tokio::test]
async fn unchanged_boundary_patches_preserve_null_presence_without_notifications() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({ "id": "chat" }))?;
            db.admit_run(
                &state("chat"),
                None,
                &json!({ "storage": { "mode": "vm-image", "localBytes": 0 } }),
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let mut changes = store.subscribe();
    let revision = store.revision();
    for patch in [
        json!({}),
        json!({ "storage": { "mode": "vm-image", "localBytes": 0 } }),
    ] {
        let result = store.update_run_boundary("chat", patch).await.unwrap();
        assert_eq!(result["storage"]["localBytes"], 0);
        assert_eq!(result["environmentExpired"], false);
        assert_eq!(store.revision(), revision);
        assert!(!changes.has_changed().unwrap());
    }

    let result = store
        .update_run_boundary("chat", json!({ "backup": null }))
        .await
        .unwrap();
    assert!(result.as_object().unwrap().contains_key("backup"));
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    let revision = store.revision();
    let repeated = store
        .update_run_boundary("chat", json!({ "backup": null }))
        .await
        .unwrap();
    assert_eq!(repeated, result);
    assert_eq!(store.revision(), revision);
    assert!(!changes.has_changed().unwrap());

    // Boundary patches replace whole root fields, including nested objects.
    let replaced = store
        .update_run_boundary("chat", json!({ "storage": { "localBytes": 0 } }))
        .await
        .unwrap();
    assert!(replaced["storage"].get("mode").is_none());
    assert_eq!(replaced["storage"]["localBytes"], 0);
    assert!(changes.has_changed().unwrap());
}

#[tokio::test]
async fn domain_changes_still_commit_when_lifecycle_fields_are_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({ "id": "chat" }))?;
            db.admit_run(&state("chat"), None, &json!({}))?;
            Ok(())
        })
        .await
        .unwrap();
    let mut changes = store.subscribe();
    let lifecycle = store
        .change_run(
            "chat",
            RunChanges {
                boundary: Some(json!({ "storage": { "mode": "vm-image", "localBytes": 0 } })),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(lifecycle, state("chat"));
    assert_eq!(store.run("chat").await.unwrap()["storage"]["localBytes"], 0);
    assert!(changes.has_changed().unwrap());

    changes.borrow_and_update();
    let placement = PlacementChanges {
        node_state: Some(Some("updating".into())),
        ..Default::default()
    };
    let placed = store
        .update_run_placement("chat", placement.clone())
        .await
        .unwrap();
    assert_eq!(placed["nodeState"], "updating");
    assert!(changes.has_changed().unwrap());
    changes.borrow_and_update();
    let revision = store.revision();

    store
        .change_run(
            "chat",
            RunChanges {
                placement: Some(Box::new(placement.clone())),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    store.update_run_placement("chat", placement).await.unwrap();
    assert_eq!(store.revision(), revision);
    assert!(!changes.has_changed().unwrap());
}

#[tokio::test]
async fn admission_uniqueness_enforces_one_execution_per_conversation() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({ "id": "chat" }))?;
            db.admit_run(&state("chat"), None, &json!({}))?;
            assert!(db.admit_run(&state("chat"), None, &json!({})).is_err());
            db.change_run(
                "chat",
                RunChanges {
                    status: Some(RunStatus::Succeeded),
                    finished_at: Some(Some(2)),
                    ..Default::default()
                },
            )?;
            assert!(db.admit_run(&state("chat"), None, &json!({})).is_err());
            assert_eq!(db.run_state("chat")?.unwrap().status, RunStatus::Succeeded);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_caught_transition_error_cannot_commit_partial_writes() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({ "id": "chat" }))?;
            db.admit_run(&state("chat"), None, &json!({"nodeId": "before"}))?;
            let error = db
                .change_run(
                    "chat",
                    RunChanges {
                        status: Some(RunStatus::Cancelled),
                        cancel_requested_at: Some(Some(2)),
                        placement: Some(Box::new(
                            cairn_installation::nodes::run_placement::PlacementChanges {
                                node_id: Some(
                                    serde_json::from_value(serde_json::json!("after")).unwrap(),
                                ),
                                ..Default::default()
                            },
                        )),
                        boundary: Some(serde_json::json!({"status": "running"})),
                        ..Default::default()
                    },
                )
                .unwrap_err();
            assert!(error.message.contains("typed execution transitions"));
            // Deliberately commit the enclosing transaction after handling the error.
            Ok(())
        })
        .await
        .unwrap();
    let run = store.run("chat").await.unwrap();
    assert_eq!(run["status"], "queued");
    assert!(run["cancelRequestedAt"].is_null());
    assert_eq!(run["nodeId"], "before");
}

#[tokio::test]
async fn independent_admissions_serialize_on_the_conversation_constraint() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({ "id": "chat" }))?;
            Ok(())
        })
        .await
        .unwrap();
    let left = store.transaction(|db| db.admit_run(&state("chat"), None, &json!({})));
    let right = store.transaction(|db| db.admit_run(&state("chat"), None, &json!({})));
    let (left, right) = tokio::join!(left, right);
    assert_ne!(left.is_ok(), right.is_ok());
    assert_eq!(
        store
            .read(|db| Ok(db.active_run_states()?.len()))
            .await
            .unwrap(),
        1
    );
}

#[tokio::test]
async fn snapshots_keep_frozen_names_and_accept_executions_without_a_snapshot() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            db.save_conversation_boundary(&json!({ "id": "without" }))?;
            db.save_conversation_boundary(&json!({ "id": "with" }))?;
            db.admit_run(&state("without"), None, &json!({}))?;
            let mut snapshot: cairn_contracts::ConversationSnapshot =
                serde_json::from_value(json!({
                    "task": {
                        "id": "00000000-0000-4000-8000-000000000003",
                        "agentId": "00000000-0000-4000-8000-000000000001",
                        "name": "Frozen conversation",
                        "prompt": "Inspect",
                    },
                    "agent": {
                        "id": "00000000-0000-4000-8000-000000000001",
                        "name": "Frozen agent",
                        "revision": "fixture",
                        "createdAt": 0,
                        "access": cairn_contracts::AccessPolicy::default(),
                        "exclusiveNodes": [],
                        "plugins": [],
                    },
                    "project": null,
                }))?;
            db.admit_run(&state("with"), Some(&snapshot), &json!({}))?;
            assert!(db.run("without")?.is_some());
            let detail = db.run("with")?.unwrap();
            assert_eq!(detail["snapshot"]["task"]["name"], "Frozen conversation");
            assert_eq!(detail["snapshot"]["agent"]["name"], "Frozen agent");
            snapshot.agent.settings.name = "Replacement snapshot".into();
            db.change_run(
                "with",
                RunChanges {
                    snapshot: Some(snapshot),
                    ..Default::default()
                },
            )?;
            let updated = db.run("with")?.unwrap();
            assert_eq!(updated["snapshot"]["agent"]["name"], "Replacement snapshot");
            Ok(())
        })
        .await
        .unwrap();
}
