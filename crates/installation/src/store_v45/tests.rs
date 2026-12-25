use super::*;
use crate::{config::MAIN_AGENT_ID, environment_expiration, nodes::placement, service::Service};
use rusqlite::Connection;

const ACTIVE: &str = "00000000-0000-4000-8000-000000000011";
const RETAINED: &str = "00000000-0000-4000-8000-000000000012";
const ACTIVE_RUN: &str = "00000000-0000-4000-8000-000000000021";
const RETAINED_RUN: &str = "00000000-0000-4000-8000-000000000022";
const ATTEMPT: &str = "00000000-0000-4000-8000-000000000041";
const NODE: &str = "00000000-0000-4000-8000-000000000031";

fn legacy_database(config: &crate::config::Config) -> Connection {
    std::fs::create_dir_all(&config.data_dir).unwrap();
    let db = Connection::open(config.data_dir.join("manager.db")).unwrap();
    db.execute_batch("PRAGMA foreign_keys=OFF; BEGIN").unwrap();
    db.execute_batch(include_str!("../../tests/fixtures/v39-schema.sql"))
        .unwrap();
    for step in [
        include_str!("../schema_v40.sql"),
        include_str!("../schema_v41.sql"),
        include_str!("../schema_v42.sql"),
        include_str!("../schema_v43.sql"),
        include_str!("../schema_v44.sql"),
    ] {
        db.execute_batch(step).unwrap();
    }
    db.pragma_update(None, "user_version", 44).unwrap();
    for (chat, run, status) in [
        (ACTIVE, ACTIVE_RUN, "running"),
        (RETAINED, RETAINED_RUN, "succeeded"),
    ] {
        db.execute(
            "INSERT INTO runs(id,chat_id,status,created_at,recovery_pending,resume_available,resume_count,snapshot,boundary)
             VALUES (?1,?2,?3,1,0,0,0,?4,'{}')",
            params![run,chat,status,json!({"agent":{"id":MAIN_AGENT_ID,"provider":"codex"}}).to_string()],
        ).unwrap();
        db.execute(
            "INSERT INTO conversations(id,slug,title,agent_id,run_id,paused,lifecycle,created_at,updated_at,revision,cancelled_by_deletion,environment_expired,persisted_at)
             VALUES (?1,?1,'Chat',?2,?3,0,'active',1,1,'r1',0,0,1)",
            params![chat, MAIN_AGENT_ID, run],
        ).unwrap();
        let root = config.data_dir.join("runs").join(run);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("old"), "old files").unwrap();
    }
    Db(&db)
        .put(
            "node-volumes",
            &json!({
                "id": format!("{RETAINED_RUN}:{NODE}"),
                "runId": RETAINED_RUN,
                "nodeId": NODE,
                "materialized": true,
                "diskMiB": 256,
            }),
        )
        .unwrap();
    for prefix in ["wait-takeover:", "chat-title-pending:"] {
        Db(&db)
            .set(
                &format!("{prefix}{ACTIVE}"),
                &json!({
                    "runId":ACTIVE_RUN, "revision":"original", "observation":{"ready":true},
                }),
                None,
            )
            .unwrap();
    }
    db.execute_batch("COMMIT").unwrap();
    db
}

/// Writes a node with the current code into a database that keeps its v44 or v45 columns.
fn save_legacy_node(db: &Connection, node: Value) {
    db.execute_batch(
        "ALTER TABLE nodes ADD COLUMN browser_gpu_disabled INTEGER NOT NULL DEFAULT 0 CHECK(browser_gpu_disabled IN (0,1))",
    )
    .unwrap();
    Db(db)
        .save_node(&crate::node_fixture::node(node).unwrap())
        .unwrap();
    db.execute_batch("ALTER TABLE nodes DROP COLUMN browser_gpu_disabled")
        .unwrap();
}

async fn check_chat_requests(store: &crate::store::Store) {
    for prefix in ["wait-takeover:", "chat-title-pending:"] {
        let request = store
            .kv(&format!("{prefix}{ACTIVE}"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            request,
            json!({
                "runId":ACTIVE, "revision":"original", "observation":{"ready":true},
            })
        );
    }
}

fn controller() -> axum::Router {
    let delete = axum::routing::post(|axum::Json(body): axum::Json<Value>| async move {
        axum::Json(json!({"deleted": true, "retirementId": body["retirementId"]}))
    });
    axum::Router::new()
        .route(
            &format!("/internal/execution/{NODE}/runs/{ATTEMPT}"),
            axum::routing::delete(|| async { axum::http::StatusCode::NO_CONTENT }),
        )
        .route(
            &format!("/internal/execution/{NODE}/disks/{ACTIVE_RUN}/delete"),
            delete.clone(),
        )
        .route(
            &format!("/internal/execution/{NODE}/disks/{RETAINED_RUN}/delete"),
            delete,
        )
}

#[tokio::test]
async fn migrated_environments_detach_clean_up_and_admit_again() {
    let root = tempfile::tempdir().unwrap();
    let mut config = crate::common::config(root.path());
    {
        let db = legacy_database(&config);
        save_legacy_node(&db, json!({"id": NODE}));
        db.execute(
            "INSERT INTO placements(id,run_id,node_id,cpu,memory_mi_b,disk_mi_b,runtime_id,created_at)
             VALUES (?1,?2,?3,1,128,256,'runtime',1)",
            params![ATTEMPT,ACTIVE_RUN,NODE],
        ).unwrap();
        db.execute(
            "INSERT INTO attempts(id,released,additional_disk_mi_b,disk_materialized,lease_required)
             VALUES (?1,0,256,1,1)", [ATTEMPT],
        ).unwrap();
        db.execute(
            "INSERT INTO background_jobs(request_id,run_id,attempt_id,job_id,payload_hash,outcome)
             VALUES ('request',?1,?2,?3,'payload',NULL)",
            params![ACTIVE_RUN, ATTEMPT, id()],
        )
        .unwrap();
        db.execute(
            "INSERT INTO run_checkpoints VALUES (?1,?2)",
            params![
                ACTIVE_RUN,
                json!({
                    "nodeId": NODE, "runnerId": ATTEMPT, "prepared": {"isolated":true},
                })
                .to_string()
            ],
        )
        .unwrap();
    }
    let (origin, server) = crate::common::serve_locally(controller()).await;
    config.public_url = origin;
    let service = Service::new(config).await.unwrap();
    check_chat_requests(&service.store).await;
    service
        .store
        .read(|db| {
            assert!(environment_expiration::admission_blocked(db, ACTIVE)?);
            assert!(environment_expiration::admission_blocked(db, RETAINED)?);
            assert_eq!(db.run(ACTIVE)?.unwrap()["status"], "cancelled");
            assert_eq!(db.attempt(ATTEMPT)?.unwrap().run_id, ACTIVE);
            assert!(crate::worker::jobs::has_pending_job(
                db,
                ACTIVE,
                Some(ATTEMPT)
            )?);
            assert_eq!(
                db.get("node-volumes", &format!("{RETAINED}:{NODE}"))?
                    .unwrap()["runId"],
                RETAINED
            );
            Ok(())
        })
        .await
        .unwrap();

    service.detach_retired_environments().await.unwrap();
    service.store.read(|db| {
        assert!(!crate::worker::jobs::has_pending_job(db, ACTIVE, None)?);
        let state: String = db.0.query_row(
            "SELECT json_extract(outcome,'$.state') FROM background_jobs WHERE request_id='request'",
            [], |row| row.get(0),
        )?;
        assert_eq!(state, "unknown");
        Ok(())
    }).await.unwrap();
    assert!(
        service
            .store
            .attempt(ATTEMPT)
            .await
            .unwrap()
            .unwrap()
            .released
    );
    service.cleanup_retired_environments().await.unwrap();
    let remaining = service.store.list("environment-retirements").await.unwrap();
    assert!(remaining.is_empty(), "{remaining:?}");
    assert!(service.store.list("node-volumes").await.unwrap().is_empty());
    for (chat, old) in [(ACTIVE, ACTIVE_RUN), (RETAINED, RETAINED_RUN)] {
        assert!(
            !service
                .config
                .data_dir
                .join("runs")
                .join(old)
                .join("old")
                .exists()
        );
        assert!(
            !service
                .store
                .read(move |db| environment_expiration::admission_blocked(db, chat))
                .await
                .unwrap()
        );
        let run = service.store.run(chat).await.unwrap();
        let attempt = id();
        placement::reserve(&service, &run, &attempt).await.unwrap();
        assert_eq!(
            service
                .store
                .attempt(&attempt)
                .await
                .unwrap()
                .unwrap()
                .run_id,
            chat
        );
    }
    server.abort();
}

#[tokio::test]
async fn already_migrated_retirements_are_repaired_once_before_workers_start() {
    let root = tempfile::tempdir().unwrap();
    let mut config = crate::common::config(root.path());
    let active_id = id();
    let retained_id = id();
    let replacement = json!({
        "id": format!("{RETAINED}:{NODE}"),
        "runId": RETAINED,
        "nodeId": NODE,
        "materialized": true,
        "diskMiB": 512,
    });
    {
        let conn = legacy_database(&config);
        let db = Db(&conn);
        conn.execute_batch("BEGIN").unwrap();
        // Reproduce the shipped v45 records independently of the corrected writer.
        for (run, retirement) in [(ACTIVE_RUN, &active_id), (RETAINED_RUN, &retained_id)] {
            conn.execute(
                "UPDATE runs SET status='cancelled',boundary=json_object(
                 'environmentExpired',json('true'),'environmentRetirementId',?2) WHERE id=?1",
                params![run, retirement],
            )
            .unwrap();
            let mut record = json!({
                "id": retirement, "runId":run, "expiredAt": 10, "nodes": [NODE],
                "isolated": true, "workspaces": [], "projects": [],
            });
            if run == ACTIVE_RUN {
                record["nodes"] = json!([]);
                db.put(
                    "native-capacity-purge-releases",
                    &json!({
                        "id":format!("native-capacity-purge-releases:{run}:{NODE}"),
                        "runId":run, "nodeId": NODE,
                    }),
                )
                .unwrap();
                record["fenced"] = json!(true);
                record["local"] = json!(false);
            }
            db.put("environment-retirements", &record).unwrap();
        }
        conn.execute_batch(include_str!("../schema_v45.sql"))
            .unwrap();
        // The stale run ID failed to gate a replacement on this node.
        conn.execute(
            "UPDATE conversation_executions SET boundary=json_set(boundary,
             '$.environmentExpired',json('false'),'$.storage.mode','native') WHERE chat_id=?1",
            [RETAINED],
        )
        .unwrap();
        db.put("node-volumes", &replacement).unwrap();
        // Another replacement crashed after reserving but before recording a runner.
        conn.execute(
            "UPDATE conversation_executions SET boundary=json_set(boundary,
             '$.environmentExpiredAt',10) WHERE chat_id=?1",
            [ACTIVE],
        )
        .unwrap();
        db.save_attempt(
            &crate::attempt_fixture::attempt(&json!({
                "id": ATTEMPT, "runId": ACTIVE, "released": false,
                "leaseRequired": false, "diskMaterialized": false,
            }))
            .unwrap(),
        )
        .unwrap();
        conn.execute_batch("COMMIT").unwrap();
    }
    let store = crate::store::Store::open(&config.data_dir).unwrap();
    check_chat_requests(&store).await;
    let repaired = store.list("environment-retirements").await.unwrap();
    let active: Retirement = store
        .get_as("environment-retirements", &active_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(active.run_id, ACTIVE);
    assert_eq!(active.nodes, [NODE]);
    assert!(active.fenced && !active.local);
    let retained: Retirement = store
        .get_as("environment-retirements", &retained_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retained.run_id, RETAINED);
    assert!(!retained.fenced && !retained.local);
    drop(store);

    let (origin, server) = crate::common::serve_locally(controller()).await;
    config.public_url = origin;
    let service = Service::new(config).await.unwrap();
    assert_eq!(
        service.store.list("environment-retirements").await.unwrap(),
        repaired
    );
    service.worker.initialize(&service).await.unwrap();
    assert!(
        service
            .store
            .attempt(ATTEMPT)
            .await
            .unwrap()
            .unwrap()
            .released
    );
    service.retire_environments().await.unwrap();
    assert!(
        service
            .store
            .list("environment-retirements")
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        service.store.list("node-volumes").await.unwrap(),
        [replacement]
    );
    assert_eq!(
        service.store.run(RETAINED).await.unwrap()["storage"]["mode"],
        "native"
    );
    let run = service.store.run(ACTIVE).await.unwrap();
    placement::reserve(&service, &run, &id()).await.unwrap();
    server.abort();
}

#[tokio::test]
async fn capacity_records_follow_conversations_without_crediting_a_new_disk() {
    let root = tempfile::tempdir().unwrap();
    let config = crate::common::config(root.path());
    let deletion = "native-capacity-disk-deletions";
    let purge = "native-capacity-purge-releases";
    let reclaim = "native-capacity-reclaims";
    {
        let conn = legacy_database(&config);
        let db = Db(&conn);
        save_legacy_node(&conn, json!({"id": NODE}));
        let capacity = json!({
            "capturedAt": 1, "usedBytes": 100, "freeBytes": 200, "requests": [],
            "ownedBytes": {(ATTEMPT): 32}, "retainedBytes": {(RETAINED_RUN): 64, "other": 4},
        });
        conn.execute(
            "UPDATE nodes SET disk_capacity=?1, retained_runs=json_array(?2,'other')",
            params![capacity.to_string(), RETAINED_RUN],
        )
        .unwrap();
        db.put(
            reclaim,
            &json!({
                "id":format!("{reclaim}:{NODE}"), "victim":RETAINED_RUN, "requestingRun":ACTIVE_RUN,
                "requestingExecution": ATTEMPT,
            }),
        )
        .unwrap();
        db.put(
            deletion,
            &json!({
                "id":format!("{deletion}:{NODE}:{RETAINED_RUN}:purge"), "nodeId":NODE,
            }),
        )
        .unwrap();
        db.put(
            purge,
            &json!({
                "id":format!("{purge}:{RETAINED_RUN}:{NODE}"), "runId":RETAINED_RUN,"nodeId":NODE,
            }),
        )
        .unwrap();
        db.set(&format!("turn-speed:{ACTIVE_RUN}"), &json!(42), None)
            .unwrap();
    }
    let store = crate::store::Store::open(&config.data_dir).unwrap();
    store
        .read(move |db| {
            let claim = db.get(reclaim, &format!("{reclaim}:{NODE}"))?.unwrap();
            assert_eq!(claim["victim"], RETAINED);
            assert_eq!(claim["requestingRun"], ACTIVE);
            assert_eq!(claim["requestingExecution"], ATTEMPT);
            let key = format!("{deletion}:{NODE}:{RETAINED}:purge");
            assert_eq!(db.get(deletion, &key)?.unwrap()["id"], key);
            assert_eq!(
                crate::nodes::capacity_release::pending_purge_nodes(db, RETAINED)?,
                [NODE]
            );
            assert_eq!(
                db.get(purge, &format!("{purge}:{RETAINED}:{NODE}"))?
                    .unwrap()["runId"],
                RETAINED
            );
            let node = db.node_boundary(NODE)?.unwrap();
            assert_eq!(node["retainedRuns"], json!(["other"]));
            let capacity = &node["diskCapacity"];
            assert_eq!(capacity["ownedBytes"], json!({ (ATTEMPT):32 }));
            assert_eq!(capacity["retainedBytes"], json!({"other":4}));
            assert_eq!(db.kv(&format!("turn-speed:{ACTIVE}"))?, Some(json!(42)));
            assert!(db.kv(&format!("turn-speed:{ACTIVE_RUN}"))?.is_none());
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn orphan_cleanup_does_not_require_a_surviving_execution() {
    for (version, purge_only) in [(44, false), (45, false), (45, true)] {
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::common::config(root.path());
        {
            let conn = legacy_database(&config);
            conn.execute("DELETE FROM conversations WHERE id=?1", [RETAINED])
                .unwrap();
            let purge = "native-capacity-purge-releases";
            let deletion = "native-capacity-disk-deletions";
            Db(&conn)
                .put(
                    purge,
                    &json!({
                        "id":format!("{purge}:{RETAINED_RUN}:{NODE}"),
                        "runId":RETAINED_RUN, "nodeId":NODE,
                    }),
                )
                .unwrap();
            Db(&conn)
                .put(
                    deletion,
                    &json!({
                        "id":format!("{deletion}:{NODE}:{RETAINED_RUN}:purge"), "nodeId":NODE,
                    }),
                )
                .unwrap();
            if purge_only {
                conn.execute("DELETE FROM records WHERE kind='node-volumes'", [])
                    .unwrap();
            } else if version == 45 {
                Db(&conn)
                    .put(
                        "environment-retirements",
                        &json!({
                            "id": id(), "runId": RETAINED_RUN, "expiredAt": 1, "nodes": [NODE],
                            "isolated": true, "workspaces": [], "projects": [],
                        }),
                    )
                    .unwrap();
            }
            if version == 45 {
                conn.execute_batch(include_str!("../schema_v45.sql"))
                    .unwrap();
            }
        }
        let (origin, server) = crate::common::serve_locally(controller()).await;
        config.public_url = origin;
        let service = Service::new(config).await.unwrap();
        service.retire_environments().await.unwrap();
        assert!(
            service
                .store
                .list("environment-retirements")
                .await
                .unwrap()
                .is_empty()
        );
        assert!(service.store.list("node-volumes").await.unwrap().is_empty());
        for kind in [
            "native-capacity-disk-deletions",
            "native-capacity-purge-releases",
        ] {
            assert!(service.store.list(kind).await.unwrap().is_empty());
        }
        assert!(
            !service
                .config
                .data_dir
                .join("runs")
                .join(RETAINED_RUN)
                .exists()
        );
        server.abort();
    }
}

#[tokio::test]
async fn only_the_surviving_execution_contributes_turn_markers() {
    let root = tempfile::tempdir().unwrap();
    let config = crate::common::config(root.path());
    {
        let conn = legacy_database(&config);
        conn.execute(
            "INSERT INTO runs(id,chat_id,status,created_at,recovery_pending,resume_available,resume_count,boundary)
             VALUES ('earlier',?1,'failed',0,0,0,0,'{}')", [ACTIVE],
        ).unwrap();
        let db = Db(&conn);
        db.set("turn-returned:earlier", &json!(true), None).unwrap();
        db.set("turn-settled:earlier", &json!(1), None).unwrap();
        db.set(&format!("turn-settled:{ACTIVE_RUN}"), &json!(2), None)
            .unwrap();
    }
    let store = crate::store::Store::open(&config.data_dir).unwrap();
    store
        .read(|db| {
            assert!(db.kv("turn-returned:earlier")?.is_none());
            assert!(db.kv(&format!("turn-returned:{ACTIVE}"))?.is_none());
            assert_eq!(db.kv(&format!("turn-settled:{ACTIVE}"))?, Some(json!(2)));
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn a_background_retirement_remains_the_only_owner_while_a_native_start_is_pending() {
    for version in [44, 45] {
        let root = tempfile::tempdir().unwrap();
        let config = crate::common::config(root.path());
        let original = id();
        {
            let conn = legacy_database(&config);
            let db = Db(&conn);
            db.put(
                "environment-retirements",
                &serde_json::to_value(Retirement {
                    id: original.clone(),
                    run_id: RETAINED_RUN.into(),
                    background: true,
                    nodes: vec![NODE.into()],
                    isolated: true,
                    ..Default::default()
                })
                .unwrap(),
            )
            .unwrap();
            conn.execute(
                "UPDATE records SET data=json_set(data,'$.cause','storage-migration') WHERE id=?1",
                [&original],
            )
            .unwrap();
            let current = if version == 45 {
                let duplicate = id();
                db.put(
                    "environment-retirements",
                    &json!({
                        "id":duplicate, "runId":RETAINED_RUN, "nodes":[NODE],
                        "isolated":false, "expiredAt": 5, "workspaces":[], "projects":[],
                    }),
                )
                .unwrap();
                duplicate
            } else {
                original.clone()
            };
            conn.execute(
                "UPDATE runs SET boundary=json_object('environmentExpired',json('true'),
                 'environmentRetirementId',?2) WHERE id=?1",
                params![RETAINED_RUN, current],
            )
            .unwrap();
            if version == 45 {
                conn.execute_batch(include_str!("../schema_v45.sql"))
                    .unwrap();
            }
        }
        let store = crate::store::Store::open(&config.data_dir).unwrap();
        store
            .transaction(move |db| {
                let node = crate::node_fixture::node(
                    json!({"id":NODE,"capabilities":{"backend":"native"}}),
                )?;
                db.save_node(&node)?;
                db.save_attempt(&crate::attempt_fixture::attempt(
                    &json!({"nodeId":NODE,"runId":ACTIVE}),
                )?)?;
                let current = db.run(RETAINED)?.unwrap();
                assert_eq!(current["environmentRetirementId"], original);
                let prior: Retirement = db.get_as("environment-retirements", &original)?.unwrap();
                assert_eq!(prior.cause, Some(EnvironmentExpirationCause::Inactivity));
                assert!(prior.background && !prior.fenced && !prior.local);
                assert_eq!(
                    environment_expiration::retiring_nodes(db, RETAINED)?,
                    [NODE]
                );
                let deferred = crate::nodes::capacity_release::begin_disk_deletion(
                    db,
                    RETAINED,
                    NODE,
                    Some(&original),
                )
                .unwrap_err();
                assert_eq!(deferred.code.as_deref(), Some("native_start_pending"));
                Ok(())
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn separate_deletions_keep_their_own_acknowledgements_and_new_preparation() {
    for version in [44, 45] {
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::common::config(root.path());
        let deletions = "native-capacity-disk-deletions";
        {
            let conn = legacy_database(&config);
            let db = Db(&conn);
            let plans = config.data_dir.join("runner-plans");
            std::fs::create_dir_all(&plans).unwrap();
            std::fs::write(plans.join(format!("{ATTEMPT}.json")), "{}").unwrap();
            conn.execute(
                "INSERT INTO placements(id,run_id,node_id,cpu,memory_mi_b,disk_mi_b,runtime_id,created_at)
                 VALUES (?1,?2,?3,1,128,256,'runtime',1)",
                params![ATTEMPT, RETAINED_RUN, crate::nodes::LOCAL_NODE_ID],
            ).unwrap();
            conn.execute(
                "INSERT INTO attempts(id,released,additional_disk_mi_b,disk_materialized,lease_required)
                 VALUES (?1,1,0,1,0)", [ATTEMPT],
            ).unwrap();
            for _ in 0..2 {
                let receipt = id();
                db.put(
                    "environment-retirements",
                    &serde_json::to_value(Retirement {
                        id: receipt.clone(),
                        run_id: RETAINED_RUN.into(),
                        nodes: vec![NODE.into()],
                        isolated: true,
                        local: true,
                        fenced: true,
                        cleaned: true,
                        manager_plans: vec![ATTEMPT.into()],
                        retry_after: Some(i64::MAX),
                        ..Default::default()
                    })
                    .unwrap(),
                )
                .unwrap();
                db.put(
                    deletions,
                    &json!({
                        "id":format!("{deletions}:{NODE}:{RETAINED_RUN}:{receipt}"),
                        "nodeId":NODE,
                    }),
                )
                .unwrap();
                conn.execute(
                    "UPDATE runs SET workspace='new',boundary=json_object(
                     'environmentExpired',json('true'),'environmentRetirementId',?2)
                     WHERE id=?1",
                    params![RETAINED_RUN, receipt],
                )
                .unwrap();
            }
            if version == 45 {
                let extra = id();
                db.put(
                    "environment-retirements",
                    &json!({
                        "id": extra, "runId": RETAINED_RUN, "expiredAt": 1, "nodes": [NODE],
                        "isolated": false, "workspaces": [], "projects": [], "managerPlans": [ATTEMPT],
                    }),
                )
                .unwrap();
                conn.execute(
                    "UPDATE runs SET workspace=NULL,boundary=json_set(boundary,
                    '$.environmentRetirementId',?2) WHERE id=?1",
                    params![RETAINED_RUN, extra],
                )
                .unwrap();
                conn.execute_batch(include_str!("../schema_v45.sql"))
                    .unwrap();
            }
        }
        let (origin, server) = crate::common::serve_locally(controller()).await;
        config.public_url = origin;
        let service = Service::new(config).await.unwrap();
        service
            .store
            .read(|db| {
                assert!(environment_expiration::admission_blocked(db, RETAINED)?);
                assert_eq!(
                    environment_expiration::retiring_nodes(db, RETAINED)?,
                    [NODE, NODE]
                );
                Ok(())
            })
            .await
            .unwrap();
        let plan = service
            .config
            .data_dir
            .join("runner-plans")
            .join(format!("{ATTEMPT}.json"));
        service.retire_environments().await.unwrap();
        assert!(plan.exists());
        assert_eq!(service.store.list(deletions).await.unwrap().len(), 2);
        service
            .store
            .transaction(|db| {
                db.0.execute(
                    "UPDATE records SET data=json_remove(data,'$.retryAfter')
                          WHERE kind='environment-retirements'",
                    [],
                )?;
                Ok(())
            })
            .await
            .unwrap();
        service.cleanup_retired_environments().await.unwrap();
        assert!(!plan.exists());
        assert!(service.store.list(deletions).await.unwrap().is_empty());
        assert!(
            !service
                .config
                .data_dir
                .join("runs")
                .join(RETAINED_RUN)
                .exists()
        );
        server.abort();
    }
}

#[tokio::test]
async fn replacement_expiration_never_claims_a_legacy_disk() {
    let root = tempfile::tempdir().unwrap();
    let config = crate::common::config(root.path());
    drop(legacy_database(&config));
    let service = Service::new(config).await.unwrap();
    service.detach_retired_environments().await.unwrap();
    service
        .store
        .transaction(|db| {
            db.update_run_boundary(RETAINED, &json!({"environmentExpired": false}))?;
            let expiration =
                environment_expiration::Expiration::new(EnvironmentExpirationCause::Inactivity);
            environment_expiration::request_in(db, RETAINED, &expiration, false)?;
            let current = db.run(RETAINED)?.unwrap();
            let latest = current["environmentRetirementId"].as_str().unwrap();
            let retirement: Retirement = db.get_as("environment-retirements", latest)?.unwrap();
            assert!(retirement.nodes.is_empty());
            assert_eq!(
                environment_expiration::retiring_nodes(db, RETAINED)?,
                [NODE]
            );
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn superseded_v45_pointer_settles_only_the_captured_attempts_jobs() {
    let receipt = id();
    let root = tempfile::tempdir().unwrap();
    let config = crate::common::config(root.path());
    {
        let conn = legacy_database(&config);
        Db(&conn)
            .put(
                "environment-retirements",
                &json!({
                    "id": receipt, "runId": ACTIVE_RUN, "expiredAt": 1, "nodes": [], "local": true,
                    "isolated": false, "workspaces": [], "projects": [],
                    "managerPlans": [ATTEMPT],
                }),
            )
            .unwrap();
        conn.execute(
            "INSERT INTO background_jobs(request_id,run_id,attempt_id,job_id,payload_hash,outcome)
             VALUES ('old',?1,?2,?3,'payload',NULL), ('replacement',?1,'next',?4,'payload',NULL)",
            params![ACTIVE_RUN, ATTEMPT, id(), id()],
        )
        .unwrap();
        conn.execute_batch(include_str!("../schema_v45.sql"))
            .unwrap();
    }
    let service = Service::new(config.clone()).await.unwrap();
    service
        .store
        .transaction(|db| {
            db.0.execute_batch(
                "CREATE TRIGGER interrupt_settlement BEFORE UPDATE ON background_jobs
             BEGIN SELECT RAISE(FAIL,'interrupted job settlement'); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    service.retire_environments().await.unwrap();
    service
        .store
        .transaction(move |db| {
            let mut pending = db.get("environment-retirements", &receipt)?.unwrap();
            assert_eq!(pending["local"], true);
            assert_eq!(pending["fenced"], false);
            assert!(crate::worker::jobs::has_pending_job(
                db,
                ACTIVE,
                Some(ATTEMPT)
            )?);
            db.0.execute_batch("DROP TRIGGER interrupt_settlement")?;
            pending["retryAfter"] = Value::Null;
            db.put("environment-retirements", &pending)?;
            Ok(())
        })
        .await
        .unwrap();
    drop(service);

    let service = Service::new(config).await.unwrap();
    service.retire_environments().await.unwrap();
    assert!(
        service
            .store
            .list("environment-retirements")
            .await
            .unwrap()
            .is_empty()
    );
    service
        .store
        .read(|db| {
            assert!(!crate::worker::jobs::has_pending_job(
                db,
                ACTIVE,
                Some(ATTEMPT)
            )?);
            assert!(crate::worker::jobs::has_pending_job(
                db,
                ACTIVE,
                Some("next")
            )?);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn v45_chat_requests_keep_their_owner_without_a_retirement_pointer() {
    let root = tempfile::tempdir().unwrap();
    let config = crate::common::config(root.path());
    {
        let conn = legacy_database(&config);
        conn.execute(
            "UPDATE runs SET status='succeeded',boundary=json_object(
             'environmentExpired',json('true')) WHERE id=?1",
            [ACTIVE_RUN],
        )
        .unwrap();
        conn.execute_batch(include_str!("../schema_v45.sql"))
            .unwrap();
    }
    let store = crate::store::Store::open(&config.data_dir).unwrap();
    check_chat_requests(&store).await;
    assert!(
        store
            .list("environment-retirements")
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn manager_preparation_and_unpublished_reservation_need_no_local_controller() {
    let root = tempfile::tempdir().unwrap();
    let config = crate::common::config(root.path());
    let local = crate::nodes::LOCAL_NODE_ID;
    {
        let conn = legacy_database(&config);
        conn.execute(
            "UPDATE runs SET boundary=json_object('environmentExpired',json('true'),'workspaces',json('[]'))
             WHERE id=?1", [ACTIVE_RUN],
        ).unwrap();
        conn.execute(
            "INSERT INTO run_checkpoints VALUES (?1,?2)",
            params![
                ACTIVE_RUN,
                json!({
                    "prepared": {
                        "isolated": true,
                        "backend": "native",
                        "preparedBeforePlacement": true,
                        "workspaces": [{
                            "kind": "worktree",
                            "path": config.data_dir.join("runs").join(ACTIVE_RUN).join("project"),
                        }],
                    },
                })
                .to_string()
            ],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO placements(id,run_id,node_id,cpu,memory_mi_b,disk_mi_b,runtime_id,created_at)
             VALUES (?1,?2,?3,1,128,256,'local',1)",
            params![ATTEMPT, RETAINED_RUN, local],
        ).unwrap();
        conn.execute(
            "INSERT INTO attempts(id,released,additional_disk_mi_b,disk_materialized,lease_required)
             VALUES (?1,0,256,0,0)", [ATTEMPT],
        ).unwrap();
        let db = Db(&conn);
        db.remove("node-volumes", &format!("{RETAINED_RUN}:{NODE}"))
            .unwrap();
        db.put(
            "node-volumes",
            &json!({
                "id": format!("{RETAINED_RUN}:{local}"),
                "nodeId": local,
                "runId": RETAINED_RUN,
                "materialized": false,
                "diskMiB": 256,
                "automaticAdmissionAttempt": ATTEMPT,
            }),
        )
        .unwrap();
    }

    let service = Service::new(config).await.unwrap();
    let run = service.store.run(ACTIVE).await.unwrap();
    let key = run["environmentRetirementId"].as_str().unwrap();
    let staged: Retirement = service
        .store
        .get_as("environment-retirements", key)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(staged.workspaces.len(), 1);
    service.worker.initialize(&service).await.unwrap();
    assert!(
        service
            .store
            .attempt(ATTEMPT)
            .await
            .unwrap()
            .unwrap()
            .released
    );
    assert!(service.store.list("node-volumes").await.unwrap().is_empty());
    service.retire_environments().await.unwrap();
    assert!(
        service
            .store
            .list("environment-retirements")
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        !service
            .config
            .data_dir
            .join("runs")
            .join(ACTIVE_RUN)
            .exists()
    );
    for chat in [ACTIVE, RETAINED] {
        placement::reserve(&service, &service.store.run(chat).await.unwrap(), &id())
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn orphan_disk_acknowledgement_protects_a_plan_across_chat_cleanup_and_purge() {
    let root = tempfile::tempdir().unwrap();
    let mut config = crate::common::config(root.path());
    let plans = config.data_dir.join("runner-plans");
    std::fs::create_dir_all(&plans).unwrap();
    let plan = plans.join(format!("{ATTEMPT}.json"));
    std::fs::write(&plan, "{}").unwrap();
    let orphan = id();
    {
        let conn = legacy_database(&config);
        conn.execute_batch(include_str!("../schema_v45.sql"))
            .unwrap();
        for (run, nodes, retry_after) in [
            (RETAINED_RUN, vec![NODE.to_owned()], Some(i64::MAX)),
            (RETAINED, vec![], None),
        ] {
            let receipt = Retirement {
                id: if run == RETAINED_RUN {
                    orphan.clone()
                } else {
                    id()
                },
                run_id: run.into(),
                nodes,
                local: true,
                fenced: true,
                cleaned: true,
                manager_plans: vec![ATTEMPT.into()],
                retry_after,
                ..Default::default()
            };
            Db(&conn)
                .put(
                    "environment-retirements",
                    &serde_json::to_value(receipt).unwrap(),
                )
                .unwrap();
        }
    }

    let (origin, server) = crate::common::serve_locally(controller()).await;
    config.public_url = origin;
    let service = Service::new(config).await.unwrap();
    service.purge_retired_resources(RETAINED).await.unwrap();
    assert!(plan.exists());
    service.cleanup_retired_environments().await.unwrap();
    assert!(plan.exists());
    service
        .store
        .transaction(move |db| {
            let mut pending = db.get("environment-retirements", &orphan)?.unwrap();
            pending["retryAfter"] = Value::Null;
            db.put("environment-retirements", &pending)?;
            Ok(())
        })
        .await
        .unwrap();
    service.cleanup_retired_environments().await.unwrap();
    assert!(!plan.exists());
    server.abort();
}

#[tokio::test]
async fn provisional_first_admission_only_restores_a_matching_automatic_backend() {
    for (version, claimed, automatic, changed, released) in [
        (44, false, true, false, false),
        (44, true, true, false, false),
        (45, true, true, false, false),
        (45, true, true, true, false),
        (44, true, false, false, false),
        (44, false, false, false, false),
        (45, true, false, false, false),
        (45, false, false, false, true),
    ] {
        let backend = if automatic { "native" } else { "firecracker" };
        let runner = claimed.then_some(ATTEMPT);
        let root = tempfile::tempdir().unwrap();
        let config = crate::common::config(root.path());
        let local = crate::nodes::LOCAL_NODE_ID;
        {
            let conn = legacy_database(&config);
            let db = Db(&conn);
            db.remove("node-volumes", &format!("{RETAINED_RUN}:{NODE}"))
                .unwrap();
            let receipt = id();
            conn.execute(
                "UPDATE runs SET placement_execution_backend=?3,
                 snapshot=json_set(snapshot,'$.agent.access.backend',?3),
                 boundary=json_object('environmentAdmissionRevision',?2) WHERE id=?1",
                params![
                    ACTIVE_RUN,
                    if changed { "new" } else { "original" },
                    backend
                ],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO placements(id,run_id,node_id,cpu,memory_mi_b,disk_mi_b,runtime_id,created_at)
                 VALUES (?1,?2,?3,1,128,256,'local',1)",
                params![ATTEMPT, ACTIVE_RUN, local],
            ).unwrap();
            conn.execute(
                "INSERT INTO attempts(id,released,additional_disk_mi_b,disk_materialized,lease_required)
                 VALUES (?1,0,256,0,0)", [ATTEMPT],
            ).unwrap();
            let mut volume = json!({
                "id": format!("{ACTIVE_RUN}:{local}"),
                "nodeId": local,
                "runId": ACTIVE_RUN,
                "materialized": false,
                "diskMiB": 256,
            });
            if automatic {
                volume["automaticAdmissionAttempt"] = json!(ATTEMPT);
                volume["automaticAdmissionRevision"] = json!("original");
            }
            db.put("node-volumes", &volume).unwrap();
            if version == 45 {
                conn.execute(
                    "UPDATE runs SET status='cancelled', boundary=json_set(boundary,
                     '$.environmentExpired',json('true'),'$.environmentRetirementId',?2) WHERE id=?1",
                    params![ACTIVE_RUN, receipt],
                ).unwrap();
                db.put(
                    "environment-retirements",
                    &json!({
                        "id": receipt, "runId": ACTIVE_RUN, "expiredAt": 1, "nodes": [local],
                        "isolated": true, "workspaces": [], "projects": [],
                        "attempt": runner, "attemptNode": local,
                        "attempts": [{"id": ATTEMPT, "nodeId": local}],
                    }),
                )
                .unwrap();
                conn.execute_batch(include_str!("../schema_v45.sql"))
                    .unwrap();
                if released {
                    conn.execute("UPDATE attempts SET released=1 WHERE id=?1", [ATTEMPT])
                        .unwrap();
                }
            } else {
                conn.execute(
                    "INSERT INTO run_checkpoints VALUES (?1,?2)",
                    params![
                        ACTIVE_RUN,
                        json!({
                            "runnerId": runner, "nodeId": claimed.then_some(local),
                            "prepared": {"isolated":true, "backend":backend},
                        })
                        .to_string(),
                    ],
                )
                .unwrap();
            }
        }
        let service = Service::new(config).await.unwrap();
        service.retire_environments().await.unwrap();
        service
            .store
            .read(move |db| {
                assert!(db.attempt(ATTEMPT)?.unwrap().released);
                assert!(!environment_expiration::admission_blocked(db, ACTIVE)?);
                assert!(environment_expiration::retiring_nodes(db, ACTIVE)?.is_empty());
                let run = db.run(ACTIVE)?.unwrap();
                assert!(db.list("node-volumes")?.is_empty());
                let restore = automatic && !changed;
                assert_eq!(run["executionBackend"].is_null(), restore);
                let backend = if restore { "auto" } else { backend };
                assert_eq!(run["snapshot"]["agent"]["access"]["backend"], backend);
                Ok(())
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn v45_manager_seed_repair_preserves_a_real_offline_disk() {
    let root = tempfile::tempdir().unwrap();
    let config = crate::common::config(root.path());
    let local = crate::nodes::LOCAL_NODE_ID;
    {
        let conn = legacy_database(&config);
        save_legacy_node(
            &conn,
            json!({
                "id":crate::nodes::LOCAL_NODE_ID, "local":true, "retainedRuns":["unrelated"],
            }),
        );
        let db = Db(&conn);
        db.remove("node-volumes", &format!("{RETAINED_RUN}:{NODE}"))
            .unwrap();
        db.put(
            "node-volumes",
            &json!({
                "id":format!("{RETAINED_RUN}:{local}"), "runId":RETAINED_RUN, "nodeId":local,
                "materialized":true, "diskMiB":256,
            }),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO placements(id,run_id,node_id,cpu,memory_mi_b,disk_mi_b,runtime_id,created_at)
             VALUES (?1,?2,?3,1,128,256,'local',1)",
            params![ATTEMPT, ACTIVE_RUN, local],
        ).unwrap();
        conn.execute(
            "INSERT INTO attempts(id,released,additional_disk_mi_b,disk_materialized,lease_required)
             VALUES (?1,1,256,0,0)", [ATTEMPT],
        ).unwrap();
        for run in [ACTIVE_RUN, RETAINED_RUN] {
            let receipt = id();
            conn.execute(
                "UPDATE runs SET status='cancelled', boundary=json_object('environmentExpired',json('true'),
                 'environmentRetirementId',?2) WHERE id=?1",
                params![run,receipt],
            ).unwrap();
            db.put("environment-retirements",&json!({
                "id":receipt, "runId":run, "expiredAt":1, "attemptNode":local, "nodes":[local],
                "isolated":true, "workspaces":[], "projects":[], "attempts":[], "managerPlans": if run == ACTIVE_RUN { vec![ATTEMPT] } else { vec![] },
            })).unwrap();
        }
        conn.execute_batch(include_str!("../schema_v45.sql"))
            .unwrap();
    }
    let service = Service::new(config).await.unwrap();
    service.retire_environments().await.unwrap();
    let remaining = service.store.list("environment-retirements").await.unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0]["runId"], RETAINED);
    assert_eq!(remaining[0]["nodes"], json!([local]));
    assert!(
        !service
            .config
            .data_dir
            .join("runs")
            .join(ACTIVE_RUN)
            .exists()
    );
}

#[tokio::test]
async fn v44_fixed_backend_seed_before_placement_has_no_synthetic_local_disk() {
    let root = tempfile::tempdir().unwrap();
    let config = crate::common::config(root.path());
    {
        let conn = legacy_database(&config);
        save_legacy_node(
            &conn,
            json!({
                "id":crate::nodes::LOCAL_NODE_ID, "local":true, "retainedRuns":["unrelated"],
            }),
        );
        Db(&conn)
            .remove("node-volumes", &format!("{RETAINED_RUN}:{NODE}"))
            .unwrap();
        conn.execute(
            "INSERT INTO run_checkpoints VALUES (?1,?2)",
            params![
                ACTIVE_RUN,
                json!({
                    "prepared": { "backend": "firecracker", "isolated": true },
                })
                .to_string()
            ],
        )
        .unwrap();
    }
    let service = Service::new(config).await.unwrap();
    service.retire_environments().await.unwrap();
    assert!(
        service
            .store
            .list("environment-retirements")
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        !service
            .config
            .data_dir
            .join("runs")
            .join(ACTIVE_RUN)
            .exists()
    );
}

#[tokio::test]
async fn a_remote_reservation_does_not_imply_a_local_disk_on_either_upgrade_path() {
    for version in [44, 45] {
        let root = tempfile::tempdir().unwrap();
        let config = crate::common::config(root.path());
        let local = crate::nodes::LOCAL_NODE_ID;
        {
            let conn = legacy_database(&config);
            let db = Db(&conn);
            db.remove("node-volumes", &format!("{RETAINED_RUN}:{NODE}"))
                .unwrap();
            save_legacy_node(&conn, json!({"id": NODE}));
            conn.execute(
                "INSERT INTO placements(id,run_id,node_id,cpu,memory_mi_b,disk_mi_b,runtime_id,created_at)
                 VALUES (?1,?2,?3,1,128,256,'remote',1)",
                params![ATTEMPT, ACTIVE_RUN, NODE],
            ).unwrap();
            conn.execute(
                "INSERT INTO attempts(id,released,additional_disk_mi_b,disk_materialized,lease_required)
                 VALUES (?1,0,256,0,0)", [ATTEMPT],
            ).unwrap();
            db.put(
                "node-volumes",
                &json!({
                    "id":format!("{ACTIVE_RUN}:{NODE}"), "runId":ACTIVE_RUN,
                    "nodeId":NODE, "materialized":false,"diskMiB":256,
                }),
            )
            .unwrap();
            if version == 44 {
                conn.execute(
                    "INSERT INTO run_checkpoints VALUES (?1,?2)",
                    params![
                        ACTIVE_RUN,
                        json!({"prepared":{"backend":"firecracker","isolated":true}}).to_string(),
                    ],
                )
                .unwrap();
            } else {
                let receipt = id();
                conn.execute(
                    "UPDATE runs SET status='cancelled', boundary=json_object(
                     'environmentExpired',json('true'),'environmentRetirementId',?2) WHERE id=?1",
                    params![ACTIVE_RUN, receipt],
                )
                .unwrap();
                db.put(
                    "environment-retirements",
                    &json!({
                        "id":receipt, "runId":ACTIVE_RUN, "expiredAt":1, "nodes":[NODE,local],
                        "attemptNode":local, "isolated":true, "workspaces":[], "projects":[],
                        "managerPlans":[ATTEMPT], "attempts":[{"id":ATTEMPT,"nodeId":NODE}],
                    }),
                )
                .unwrap();
                conn.execute_batch(include_str!("../schema_v45.sql"))
                    .unwrap();
            }
        }
        let service = Service::new(config).await.unwrap();
        service.retire_environments().await.unwrap();
        assert!(
            service
                .store
                .attempt(ATTEMPT)
                .await
                .unwrap()
                .unwrap()
                .released
        );
        assert!(
            service
                .store
                .list("environment-retirements")
                .await
                .unwrap()
                .is_empty()
        );
        assert!(service.store.list("node-volumes").await.unwrap().is_empty());
    }
}
