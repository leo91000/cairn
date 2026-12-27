use super::*;
use crate::{
    agent_fixture, attempt_fixture::DbAttemptFixture, node_fixture::DbNodeFixture,
    run_fixture::DbRunFixture, store::Store,
};

#[tokio::test]
async fn remote_heartbeats_refresh_detected_tags_without_changing_operator_tags() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let node = id();
            db.put_node_fixture(&json!({
                "id": node,
                "tags": ["lab"],
                "systemTags": ["linux", "x86_64", "kvm"],
            }))?;
            let key = "node-token:fixture";
            db.set(key, &json!(node), None)?;
            let body = json!({ "runtimeId": component_runtime() });
            let expected = Expectations {
                data_root: String::new(),
                image: None,
                lease_ms: 60_000,
                catalog_generation: 0,
            };

            for kvm in [false, true] {
                let mut capabilities = db.node(&node)?.unwrap().capabilities;
                capabilities.kvm = kvm;
                let tags = capabilities.tags();
                record_heartbeat(db, key, &body, Some(capabilities), &expected, None)??;
                let saved = db.node(&node)?.unwrap();
                assert_eq!(saved.capabilities.kvm, kvm);
                assert_eq!(saved.system_tags, tags);
                assert_eq!(saved.tags, ["lab"]);
            }
            Ok(())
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
            }))?;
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
                "capabilities": { "backend": "native", "kvm": false },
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
            let body = json!({ "runtimeId": component_runtime() });
            let expected = Expectations {
                data_root: String::new(),
                image: None,
                lease_ms: 60_000,
                catalog_generation: 0,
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

#[tokio::test]
async fn refused_disk_growth_closes_idle_environments_on_that_node() {
    let root = tempfile::tempdir().unwrap();
    let service = crate::service::Service::new(crate::common::config(root.path()))
        .await
        .unwrap();
    let (node, attempt, resting) = (id(), id(), id());
    let token = "t".repeat(43);
    let (node_id, attempt_id, idle, key) = (
        node.clone(),
        attempt.clone(),
        resting.clone(),
        format!("node-token:{}", digest(&token)),
    );
    service
        .store
        .transaction(move |db| {
            let (account, run) = (id(), id());
            db.set(&key, &json!(node_id), None)?;
            db.set(
                "native-authority",
                &json!({
                    "observedAt": now(), "accounts": { (account.as_str()): { "accessId": "one" } },
                }),
                None,
            )?;
            db.put_node_fixture(&json!({
                "id": node_id, "accepting": true, "nativeEnabled": true,
                "nativeAccounts": [account], "slots": 4,
                "limits": { "cpu": 4, "memoryMiB": 8192, "diskMiB": 48 * 1024 },
                "capabilities": { "backend": "native", "kvm": false },
            }))?;
            let agent = agent_fixture::profile(json!({
                "id": id(), "access": { "backend": "native", "nodes": [node_id] },
            }))?;
            db.save_agent(&agent)?;
            db.add_run_fixture(&json!({
                "id": run, "taskId": id(), "status": "running", "snapshot": { "agent": agent },
                "nativePrincipals": [account], "nativeAuthorityNodes": [node_id],
            }))?;
            db.save_checkpoint_boundary(
                &run,
                &json!({ "runnerId": attempt_id, "nodeId": node_id }),
            )?;
            for (attempt, run, disk) in [(&attempt_id, &run, 16), (&id(), &idle, 32)] {
                db.put_attempt_fixture(&json!({
                    "id": attempt, "runId": run, "nodeId": node_id,
                    "leaseExpiresAt": now() + 60_000,
                    "resources": { "cpu": 1, "memoryMiB": 1024, "diskMiB": disk * 1024 },
                }))?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let (closed, mut closing) = tokio::sync::watch::channel(false);
    service
        .worker
        .hold_idle_fixture(&resting, &node, async move {
            closed.send(true).unwrap();
        })
        .await;
    let gib = 1024 * disk_capacity::MIB;
    let mut boot_ms = 0;
    let mut report = async |requests: Value| {
        boot_ms += 1;
        let input = Input {
            method: "POST".into(),
            path: String::new(),
            query: std::collections::HashMap::default(),
            identity: None,
            headers: HeaderMap::from_iter([(
                axum::http::header::AUTHORIZATION,
                format!("Bearer {token}").parse().unwrap(),
            )]),
            body: json!({
                "runtimeId": component_runtime(), "backend": "native", "executionReady": true,
                "dataRoot": "/data", "nativeMode": { "mode": "protected", "status": "applied" },
                "budget": {
                    "slots": 4, "limits": { "cpu": 4, "memoryMiB": 8192, "diskMiB": 48 * 1024 },
                },
                "diskGrowth": {
                    "capturedAt": now(), "usedBytes": gib, "freeBytes": 100 * gib,
                    "ownedBytes": {}, "requests": requests,
                    "stamp": { "bootId": "node", "bootMs": boot_ms },
                    "independentStorageGeneration": "",
                },
            }),
        };
        heartbeat(&service, &input, &node).await.unwrap()["diskGrowth"]["grants"].clone()
    };
    assert_eq!(report(json!([])).await, json!([]));
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!*closing.borrow());
    let grants = report(json!([{ "attemptId": attempt, "currentMiB": 16 * 1024 }])).await;
    assert_eq!(grants[0]["reason"], "shared-capacity");
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        closing.wait_for(|closed| *closed),
    )
    .await
    .expect("the idle environment was not asked to close")
    .unwrap();
}

#[tokio::test]
async fn a_native_node_learns_the_free_space_target_with_each_heartbeat() {
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    store
        .transaction(|db| {
            let node = id();
            let reply = with_disk_needs(db, &node, json!({}))?;
            assert_eq!(reply, json!({ FREE_SPACE_TARGET: 64u64 << 30 }));
            let mut policy = db.conversation_retention()?;
            policy.native_reserve_gi_b = Some(200);
            db.save_conversation_retention(&policy)?;
            let reply = with_disk_needs(db, &node, json!({ "grants": [] }))?;
            assert_eq!(
                reply,
                json!({ "grants": [], FREE_SPACE_TARGET: 200u64 << 30 })
            );
            // Other backends have no native disk.
            assert!(with_disk_needs(db, &node, Value::Null)?.is_null());
            Ok(())
        })
        .await
        .unwrap();
}
