use super::*;
use crate::{
    agent_fixture, attempt_fixture::DbAttemptFixture, node_fixture::DbNodeFixture,
    run_fixture::DbRunFixture, store::Store,
};

#[tokio::test]
async fn incompatible_node_heartbeat_invalidates_retained_inventory() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let node_id = id();
            let retained_run = id();
            let empty_run = id();
            let attempt = id();
            let finished_at = now() - 120_000;
            db.put_node_fixture(&json!({
                "id": node_id, "runtimeId": component_runtime(), "executionReady": true,
                "capabilities": {"backend": "native"},
            }))?;
            for run in [&retained_run, &empty_run] {
                db.add_run_fixture(
                    &json!({
                        "id": run, "taskId": id(), "status": "failed", "finishedAt": finished_at,
                        "executionBackend": "native", "nodeId": node_id,
                    }),
                    None,
                )?;
            }
            db.put_attempt_fixture(&json!({
                "id": attempt, "runId": retained_run, "nodeId": node_id,
                "createdAt": finished_at - 10, "releasedAt": finished_at,
                "released": true, "diskMaterialized": true,
            }))?;
            let key = "node-token:inventory-fixture";
            db.set(key, &json!(node_id), None)?;
            let expected = Expectations {
                data_root: String::new(),
                image: None,
                lease_ms: 60_000,
            };
            let mut matching = json!({
                "runtimeId": component_runtime(), "nodeProtocol": 2, "nativeCapacityReport": true,
                "diskGrowth": {
                    "protocol": 1, "capturedAt": now(),
                    "usedBytes": 4096, "freeBytes": 8192, "ownedBytes": {}, "requests": [],
                },
                "nativeDiskCapacity": {
                    "stamp": {"bootId": "fixture", "bootMs": 1},
                    "retainedWorkspaceAttempts": { (&retained_run): attempt },
                },
            });
            let verify_inventory = |available: bool| -> Result<()> {
                let node = db.node_boundary(&node_id)?.unwrap();
                let retained = db.run(&retained_run)?.unwrap();
                let empty = db.run(&empty_run)?.unwrap();
                let owner = disk_capacity::retained_workspace_attempt(db, &node, &retained)?;
                let absent =
                    disk_capacity::retained_inventory_resolution(db, &node, &empty)?.is_some();
                assert_eq!(
                    (owner, absent),
                    (available.then(|| attempt.clone()), available)
                );
                Ok(())
            };
            record_heartbeat(db, key, &matching, None, &expected, None)??;
            verify_inventory(true)?;

            // After a manager upgrade this stored report precedes the first heartbeat.
            let mut old_node = db.node_boundary(&node_id)?.unwrap();
            old_node["runtimeId"] = "preceding-controller-version".into();
            assert!(
                disk_capacity::retained_workspace_attempt(
                    db,
                    &old_node,
                    &db.run(&retained_run)?.unwrap(),
                )?
                .is_none()
            );

            let incompatible = json!({"runtimeId": "incompatible-controller", "nodeProtocol": 2});
            assert!(matches!(
                record_heartbeat(db, "node-token:wrong", &incompatible, None, &expected, None),
                Err(error) if error.status == 401,
            ));
            verify_inventory(true)?;
            assert!(matches!(
                record_heartbeat(db, key, &incompatible, None, &expected, None)?,
                Err(error) if error.status == 409,
            ));
            assert!(!db.node(&node_id)?.unwrap().execution_ready);
            verify_inventory(false)?;

            let matching_without_inventory = json!({
                "runtimeId": component_runtime(), "nodeProtocol": 2, "nativeCapacityReport": true,
            });
            record_heartbeat(db, key, &matching_without_inventory, None, &expected, None)??;
            verify_inventory(false)?;
            matching["diskGrowth"]["capturedAt"] = json!(now());
            matching["nativeDiskCapacity"]["stamp"]["bootMs"] = 2.into();
            record_heartbeat(db, key, &matching, None, &expected, None)??;
            verify_inventory(true)
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn remote_codex_close_recovery_caps_the_lease_even_with_a_held_generation() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let node = id();
            let run = id();
            let attempt = id();
            db.put_node_fixture(&json!({
                "id": node, "capabilities": { "backend": "firecracker" },
            }))?;
            let agent = agent_fixture::profile(json!({
                "id": id(), "access": { "backend": "firecracker", "nodes": [node] },
            }))?;
            db.save_agent(&agent)?;
            db.add_run_fixture(&json!({
                "id": run, "status": "queued", "recoveryPending": true, "taskId": id(),
                "snapshot": { "agent": agent },
            }), None)?;
            db.put_attempt_fixture(&json!({ "id": attempt, "runId": run, "nodeId": node }))?;
            let mut checkpoint = json!({
                "runnerId": attempt, "nodeId": node,
                "prepared": { "backend": "firecracker", "isolated": true },
                "controllerTurnId": id(), "providerFailureAttempt": attempt, "providerFailed": true,
                "retryCause": crate::run_retry::Cause::classify(&json!({
                    "codexErrorInfo": "other", "message": "workspace routing discovery timed out",
                })).unwrap(),
                "heldEnvironment": { "attempt": attempt, "generation": id(), "expiresAt": now() + 300_000 },
            });
            db.save_checkpoint_boundary(&run, &checkpoint)?;
            assert!(renew_leases(db, &node, 60_000, None)?.is_empty());

            let mut owner = db.attempt(&attempt)?.unwrap();
            let old_expiry = now() + 40_000;
            owner.lease_expires_at = Some(old_expiry);
            owner.lease_duration_ms = Some(60_000);
            db.save_attempt(&owner)?;
            let deadline = now() + 15_000;
            checkpoint["codexCloseLeaseUntil"] = json!(deadline);
            checkpoint["recoveryDeadlineMs"] = json!(now() + 1_000);
            db.save_checkpoint_boundary(&run, &checkpoint)?;
            let leases = renew_leases(db, &node, 60_000, None)?;
            assert_eq!(leases.len(), 1);
            assert_eq!(leases[0].id, attempt);
            assert!((1..=1_000).contains(&leases[0].grant.remaining_ms));
            assert!(leases[0].grant.preserve_existing);
            assert_eq!(serde_json::to_value(&leases[0])?["preserveExisting"], true);
            let expiry = db.attempt(&attempt)?.unwrap().lease_expires_at.unwrap();
            assert_eq!(expiry, old_expiry);
            checkpoint["recoveryDeadlineMs"] = json!(now() + 30_000);
            db.save_checkpoint_boundary(&run, &checkpoint)?;
            let leases = renew_leases(db, &node, 60_000, None)?;
            assert!((1_001..=15_000).contains(&leases[0].grant.remaining_ms));

            checkpoint["codexCloseLeaseUntil"] = json!(now() - 1);
            db.save_checkpoint_boundary(&run, &checkpoint)?;
            assert!(renew_leases(db, &node, 60_000, None)?.is_empty());
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn native_lease_uses_the_proof_captured_before_refresh_published() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let account = id();
            let node_id = id();
            db.put_node_fixture(&json!({
                "id": node_id,
                "nativeEnabled": true,
                "nativeAccounts": [account],
                "capabilities": { "backend": "native", "kvm": false, "nativeModeProtocol": 1 },
                "nativeModeObserved": { "mode": "protected", "status": "applied" },
            }))?;
            let agent = agent_fixture::profile(json!({
                "id": id(),
                "access": { "backend": "native", "nodes": [node_id] },
            }))?;
            db.save_agent(&agent)?;

            let run_id = id();
            db.add_run_fixture(
                &json!({
                    "id": run_id,
                    "taskId": id(),
                    "status": "running",
                    "snapshot": { "agent": agent },
                    "nativePrincipals": [account],
                    "nativeAuthorityNodes": [node_id],
                }),
                None,
            )?;
            let attempt = id();
            db.save_checkpoint_boundary(
                &run_id,
                &json!({ "runnerId": attempt, "nodeId": node_id }),
            )?;
            db.put_attempt_fixture(&json!({ "id": attempt, "runId": run_id, "nodeId": node_id }))?;

            let observed_at = now() - 30_000;
            db.set(
                "native-authority",
                &json!({
                    "observedAt": observed_at, "accounts": { (account.as_str()): { "accessId": "one" } },
                }),
                None,
            )?;
            let previous = native_policy::AuthorityProof::load(db)?;
            // The background refresh publishes before the heartbeat's lease decision.
            db.set(
                "native-authority",
                &json!({ "observedAt": now(), "accounts": {} }),
                None,
            )?;

            let key = "node-token:fixture";
            db.set(key, &json!(node_id), None)?;
            let body = json!({ "runtimeId": component_runtime(), "nodeProtocol": 2 });
            let expected = Expectations {
                data_root: String::new(),
                image: None,
                lease_ms: 60_000,
            };

            let first = record_heartbeat(db, key, &body, None, &expected, Some(&previous))??;
            assert_eq!(first.leases.len(), 1);
            assert_eq!(first.leases[0].id, attempt);
            assert!((1..=30_000).contains(&first.leases[0].grant.remaining_ms));
            assert!(!first.leases[0].grant.preserve_existing);
            assert_eq!(
                db.attempt(&attempt)?.unwrap().lease_expires_at,
                Some(observed_at + 60_000),
            );

            let current = native_policy::AuthorityProof::load(db)?;
            let second = record_heartbeat(db, key, &body, None, &expected, Some(&current))??;
            assert!(second.leases.is_empty());

            let renewed_at = now();
            db.set(
                "native-authority",
                &json!({
                    "observedAt": renewed_at,
                    "accounts": { (account.as_str()): { "accessId": "one" } },
                }),
                None,
            )?;
            let current = native_policy::AuthorityProof::load(db)?;
            let newer = record_heartbeat(db, key, &body, None, &expected, Some(&current))??;
            assert_eq!(newer.leases.len(), 1);

            let delayed = record_heartbeat(db, key, &body, None, &expected, Some(&previous))??;
            assert!(delayed.leases.is_empty());
            assert_eq!(
                db.attempt(&attempt)?.unwrap().lease_expires_at,
                Some(renewed_at + 60_000),
            );
            Ok(())
        })
        .await
        .unwrap();
}
