//! Credential-free benchmark of the node inventory used by HTTP, MCP and agents.
//! Run through scripts/dev/test-backend.mjs with --ignored --nocapture --test-threads=1.
use crate::common;

use cairn_installation::{config::now, nodes, service::Service};
use common::{
    attempt_fixture::DbAttemptFixture, node_fixture::DbNodeFixture, run_fixture::DbRunFixture,
};
use serde_json::json;
use std::time::Instant;

const NODE: &str = "00000000-0000-4000-8000-000000000004";

#[tokio::test]
async fn inventory_reports_disks_whose_conversation_runs_elsewhere() {
    let root = tempfile::tempdir().unwrap();
    common::managed_codex_home(&root.path().join("home"));
    let service = Service::new(common::config(root.path())).await.unwrap();
    service
        .store
        .transaction(|db| {
            db.put_node_fixture(&json!({ "id": NODE }))?;
            for name in ["moved", "current", "executing", "unmaterialized", "unknown"] {
                db.add_run_fixture(&json!({
                    "id": name, "taskId": name, "status": "succeeded",
                    "snapshot": { "agent": { "instructions": "private frozen instructions" } },
                }))?;
                let checkpoint = match name {
                    "current" => json!(NODE),
                    "unknown" => json!(null),
                    _ => json!(nodes::LOCAL_NODE_ID),
                };
                db.save_checkpoint_boundary(name, &json!({ "nodeId": checkpoint }))?;
            }
            for name in [
                "moved",
                "current",
                "executing",
                "unmaterialized",
                "unknown",
                "missing",
            ] {
                db.put(
                    "node-volumes",
                    &json!({
                        "id": format!("volume-{name}"), "runId": name, "nodeId": NODE,
                        "materialized": name != "unmaterialized",
                        "diskMiB": if name == "moved" { 300 } else { 100 },
                    }),
                )?;
            }
            // An execution on another node must not hide the stale source disk.
            for (run, node) in [("executing", NODE), ("moved", nodes::LOCAL_NODE_ID)] {
                db.put_attempt_fixture(&json!({
                    "id": format!("attempt-{run}"), "runId": run,
                    "nodeId": node, "released": false,
                }))?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let inventory = nodes::typed_inventory(&service).await.unwrap();
    let node = inventory
        .iter()
        .find(|node| node.id.to_string() == NODE)
        .unwrap();
    // Only the disk of a conversation now running elsewhere and the disk of a
    // deleted conversation are stale; current, executing and unplaced disks stay.
    assert_eq!(node.stale_disks.count, 2);
    assert_eq!(node.stale_disks.disk_mi_b, 400);
    assert_eq!(node.occupied_slots, 1);
    // The slot is told by its conversation: neither one running elsewhere nor a kept disk takes it.
    assert_eq!(node.occupied_by, Some(vec!["executing".to_owned()]));
    service.shutdown.cancel();
}

#[tokio::test]
#[ignore = "explicit node inventory read benchmark"]
async fn inventory_by_saved_execution_size() {
    for kib in [0, 128, 512] {
        let root = tempfile::tempdir().unwrap();
        common::managed_codex_home(&root.path().join("home"));
        let service = Service::new(common::config(root.path())).await.unwrap();
        service.store.transaction(move |db| {
            let instructions = "x".repeat(kib * 1024);
            for index in 0..300 {
                let run = format!("run-{index}");
                db.add_run_fixture(&json!({
                    "id": run, "taskId": run, "status": "succeeded",
                    "nodeId": NODE,
                    "snapshot": { "agent": { "instructions": instructions } },
                }))?;
                db.save_checkpoint_boundary(&run, &json!({
                    "nodeId": if index % 5 == 0 { nodes::LOCAL_NODE_ID } else { NODE },
                    "prepared": { "instructions": instructions },
                }))?;
                db.put("node-volumes", &json!({
                    "id": format!("volume-{index}"), "runId": run, "nodeId": NODE,
                    "materialized": true, "diskMiB": 1024,
                }))?;
            }
            db.put_node_fixture(&json!({
                "id": NODE, "name": "Benchmark node", "capabilities": { "backend": "native" },
                "executionReady": true, "diskCapacity": {
                    "capturedAt": now(), "usedBytes": 0,
                    "freeBytes": 1_000_000_000, "ownedBytes": {}, "retainedBytes": {}, "requests": [],
                },
            }))?;
            Ok(())
        }).await.unwrap();
        let mut samples = Vec::new();
        let mut response_bytes = 0;
        for _ in 0..6 {
            let started = Instant::now();
            let inventory = nodes::typed_inventory(&service).await.unwrap();
            samples.push(started.elapsed().as_micros());
            let node = inventory
                .iter()
                .find(|node| node.id.to_string() == NODE)
                .unwrap();
            assert_eq!(node.stale_disks.count, 60);
            assert_eq!(node.stale_disks.disk_mi_b, 60 * 1024);
            assert!(node.disk_accounting.is_some());
            response_bytes = serde_json::to_vec(&inventory).unwrap().len();
        }
        println!(
            "{}",
            json!({
                "benchmark": "node_inventory", "runs": 300, "snapshotKiB": kib,
                "checkpointKiB": kib, "elapsedMicros": samples, "responseBytes": response_bytes,
            })
        );
        service.shutdown.cancel();
    }
}
