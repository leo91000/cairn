use super::*;
use crate::run_fixture::DbRunFixture;
use serde_json::json;
use std::sync::{Arc, Mutex};

#[tokio::test]
async fn native_cleanup_reads_only_eligible_checkpoints_in_recovery_scan() -> Result<()> {
    let root = tempfile::tempdir()?;
    let store = Store::open(root.path())?;

    store
        .transaction(|db| {
            let retiring = "awaitingRetirement";
            for (created, id, status, recovery, cancelled, cleanup) in [
                (9, "expired", "succeeded", true, false, "observing"),
                (3, "stopped", "succeeded", true, true, "retired"),
                (1, "resume", "queued", true, false, retiring),
                (8, "failure", "failed", false, false, retiring),
                (4, "cancel", "cancelled", false, true, retiring),
                (6, "interrupt", "interrupted", true, false, retiring),
                (2, "settled", "succeeded", false, false, retiring),
                (5, "new", "queued", false, false, retiring),
                (7, "stopping", "queued", true, true, retiring),
                (10, "active", "running", true, false, retiring),
                (11, "wait", "waiting", true, false, retiring),
                (12, "finished", "failed", true, false, "retired"),
                (13, "observed", "queued", true, false, "observing"),
            ] {
                db.add_run_fixture(&json!({
                    "chatId": id,
                    "status": status,
                    "createdAt": created,
                    "recoveryPending": recovery,
                    "cancelRequestedAt": cancelled.then_some(42),
                }))?;

                db.save_checkpoint_boundary(
                    id,
                    &json!({
                        "runnerId": id,
                        "pendingNativeCleanup": {
                            "attempt": id,
                            "state": cleanup,
                            "until": 0,
                            "message": "Cleanup pending",
                        },
                    }),
                )?;
            }

            db.put(
                crate::environment_expiration::PENDING,
                &json!({ "id": "expired" }),
            )?;

            for id in ["missing", "ordinary"] {
                db.add_run_fixture(&json!({
                    "chatId": id,
                    "status": "succeeded",
                    "createdAt": 0,
                    "recoveryPending": true,
                }))?;
            }
            db.save_checkpoint_boundary("ordinary", &json!({ "launched": true }))?;
            Ok(())
        })
        .await?;

    let expected = [
        "resume",
        "stopped",
        "cancel",
        "interrupt",
        "failure",
        "expired",
    ];
    assert_eq!(
        store.read(|db| db.native_cleanup_recovery_ids()).await?,
        expected
    );

    // Probe state access separately so the work bound doesn't depend on timings or plan text.
    let connection = rusqlite::Connection::open(root.path().join("manager.db"))?;
    let reads = Arc::new(Mutex::new(Vec::new()));
    let probe = reads.clone();
    connection.create_scalar_function(
        "read_checkpoint",
        2,
        rusqlite::functions::FunctionFlags::SQLITE_UTF8,
        move |ctx| {
            probe.lock().unwrap().push(ctx.get::<String>(0)?);
            ctx.get::<String>(1)
        },
    )?;
    connection.execute_batch(
        "CREATE TEMP VIEW conversation_checkpoints AS
         SELECT chat_id, read_checkpoint(chat_id, state) AS state FROM main.conversation_checkpoints",
    )?;
    assert_eq!(Db(&connection).native_cleanup_recovery_ids()?, expected);

    let mut eligible = expected.to_vec();
    eligible.extend(["finished", "observed", "ordinary"]);
    eligible.sort_unstable();

    let mut reads = reads.lock().unwrap();
    reads.sort_unstable();
    assert_eq!(*reads, eligible);
    Ok(())
}
