//! Exercise the Store-only rehearsal helper against a private database copy.
#[path = "../examples/browser_fixture/store_migration.rs"]
mod store_migration;

use cairn_installation::store::Store;
use rusqlite::Connection;
use serde_json::json;

fn schema(db: &Connection) -> Vec<(String, String, String)> {
    db.prepare("SELECT type,name,sql FROM sqlite_master WHERE sql IS NOT NULL ORDER BY type,name")
        .unwrap()
        .query_map([], |row| {
            let sql: String = row.get(2)?;
            Ok((
                row.get(0)?,
                row.get(1)?,
                sql.split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .replace(" )", ")")
                    // SQLite inserts a comma after the last column's trailing newline on ALTER.
                    .replace(" ,", ","),
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn read(db: &Connection, sql: &str) -> String {
    db.query_row(sql, [], |row| row.get::<_, String>(0))
        .unwrap_or_else(|error| panic!("query `{sql}` failed: {error}"))
}

/// The v39 fixture, advanced through the shipped steps up to `version`.
fn database_at(version: i64) -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    let mut db = Connection::open(directory.path().join("manager.db")).unwrap();
    db.execute_batch(include_str!("fixtures/v39-schema.sql"))
        .unwrap();
    db.execute_batch(include_str!("fixtures/v39-state.sql"))
        .unwrap();
    db.pragma_update(None, "foreign_keys", false).unwrap();
    let tx = db.transaction().unwrap();
    if version >= 40 {
        tx.execute_batch(include_str!("../src/schema_v40.sql"))
            .unwrap();
    }
    if version >= 41 {
        tx.execute_batch(include_str!("../src/schema_v41.sql"))
            .unwrap();
    }
    if version >= 42 {
        tx.execute_batch(include_str!("../src/schema_v42.sql"))
            .unwrap();
    }
    if version >= 43 {
        tx.execute_batch(include_str!("../src/schema_v43.sql"))
            .unwrap();
        tx.pragma_update(None, "user_version", 43).unwrap();
    }
    if version >= 44 {
        tx.execute_batch(include_str!("../src/schema_v44.sql"))
            .unwrap();
        tx.pragma_update(None, "user_version", 44).unwrap();
    }
    tx.commit().unwrap();
    directory
}

fn fresh_schema() -> Vec<(String, String, String)> {
    let fresh = tempfile::tempdir().unwrap();
    drop(Store::open(fresh.path()).unwrap());
    schema(&Connection::open(fresh.path().join("manager.db")).unwrap())
}

/// Rows rewritten by the v42..v44 steps, whatever the starting version.
const V44_REWRITES: &[(&str, &str)] = &[
    (
        "SELECT group_concat(kind) FROM (SELECT kind FROM records ORDER BY kind)",
        "environment-retirements,environment-retirements,native-capacity-retirement-baselines,node-volumes,node-volumes",
    ),
    (
        "SELECT group_concat(id || '=' || (data ->> '$.storageMode'), ' ') FROM (SELECT id,data FROM records WHERE kind='node-volumes' ORDER BY id)",
        "native-volume=native volume=vm-image",
    ),
    (
        "SELECT disk_capacity FROM nodes",
        r#"{"capturedAt":100,"usedBytes":1,"freeBytes":2,"ownedBytes":{},"retainedBytes":{},"requests":[]}"#,
    ),
    (
        "SELECT data FROM records WHERE kind='native-capacity-retirement-baselines'",
        r#"{"id":"baseline","diskCapacity":{"capturedAt":100}}"#,
    ),
    (
        "SELECT group_concat(slug || ':' || lifecycle) FROM (SELECT slug,lifecycle FROM conversations ORDER BY slug)",
        "scheduled:active,trashed:deleted",
    ),
    (
        "SELECT group_concat(slug || ':' || environment_expired) FROM (SELECT slug,environment_expired FROM conversations ORDER BY slug)",
        "scheduled:1,trashed:0",
    ),
    (
        "SELECT chat_id || ':' || (boundary ->> '$.chatExecution.messageId') || ':' || (boundary ->> '$.environmentExpired') || ':' || (boundary ->> '$.environmentExpirationCause') FROM conversation_executions",
        "00000000-0000-4000-8000-000000000001:turn:1:inactivity",
    ),
];

#[test]
fn rehearsal_upgrades_only_the_copy_and_is_stable_on_reopen() {
    let source = tempfile::tempdir().unwrap();
    let copy = tempfile::tempdir().unwrap();
    let fresh = tempfile::tempdir().unwrap();
    let source_file = source.path().join("manager.db");
    let copy_file = copy.path().join("manager.db");
    let db = Connection::open(&source_file).unwrap();
    db.execute_batch(include_str!("fixtures/v39-schema.sql"))
        .unwrap();
    db.execute_batch(include_str!("fixtures/v39-state.sql"))
        .unwrap();
    db.execute("VACUUM INTO ?1", [copy_file.to_str().unwrap()])
        .unwrap();
    drop(db);
    let original = std::fs::read(&source_file).unwrap();

    let upgraded = store_migration::upgrade_copy(copy.path()).unwrap();
    assert_eq!(
        upgraded,
        json!({
            "versionBefore": 39,
            "versionAfter": 50,
            "quickCheck": "ok",
            "foreignKeyCheck": "ok",
        })
    );
    assert_eq!(std::fs::read(&source_file).unwrap(), original);

    drop(Store::open(fresh.path()).unwrap());
    let fresh = Connection::open(fresh.path().join("manager.db")).unwrap();
    let migrated = Connection::open(&copy_file).unwrap();
    assert_eq!(schema(&migrated), schema(&fresh));
    for (sql, expected) in [
        ("SELECT data FROM kv", "true"),
        (
            "SELECT (data ->> '$.runId') || ':' || (data ->> '$.legacyRunId') || ':' || (data ->> '$.local') || ':' || (data ->> '$.cause') FROM records WHERE kind='environment-retirements' AND id='retirement'",
            "00000000-0000-4000-8000-000000000001:run:1:inactivity",
        ),
        (
            "SELECT status FROM chat_questions WHERE blocking=0",
            "cancelled",
        ),
        ("SELECT comment FROM question_answers", "A comment"),
        ("SELECT option_id FROM question_answer_choices", "selected"),
        (
            "SELECT text FROM question_answer_deliveries WHERE private=1",
            "Original private delivery text",
        ),
        (
            "SELECT kind || ':' || target_chat_id FROM wait_conditions",
            "task_finished:00000000-0000-4000-8000-000000000001",
        ),
        ("SELECT source FROM hook_rule_versions", "app"),
        (
            "SELECT CAST(next_run AS TEXT) FROM hook_rule_schedules",
            "300",
        ),
        (
            "SELECT CAST(environment_expired AS TEXT) FROM conversations WHERE slug='scheduled'",
            "1",
        ),
        (
            "SELECT CAST(count(*) AS TEXT) FROM conversation_executions WHERE placement_node_state IS NOT NULL",
            "0",
        ),
        (
            "SELECT group_concat(chat_id) FROM (SELECT chat_id FROM conversation_executions ORDER BY chat_id)",
            "00000000-0000-4000-8000-000000000001",
        ),
        (
            "SELECT json_object('executions',(SELECT count(*) FROM conversation_executions),'events',(SELECT count(*) FROM pragma_foreign_key_list('events') WHERE \"table\"='conversations'))",
            r#"{"executions":1,"events":1}"#,
        ),
        (
            "SELECT state FROM conversation_checkpoints",
            r#"{"completed":true}"#,
        ),
        (
            "SELECT origin FROM hook_rule_conversations",
            r#"{"hook":"clock","ruleName":"Monitor","schedule":true}"#,
        ),
        (
            "SELECT cursor FROM hook_rule_triggerings WHERE finished_at=125",
            r#"{"frames":[{"path":[],"next":0}],"count":0}"#,
        ),
        (
            "SELECT status FROM hook_rule_triggerings WHERE finished_at=125",
            "completed",
        ),
        (
            "SELECT json_extract(result,'$.summary') FROM hook_rule_steps WHERE kind='startAgent'",
            "Healthy",
        ),
        (
            "SELECT json_extract(result,'$.conversationId') FROM hook_rule_steps",
            "00000000-0000-4000-8000-000000000001",
        ),
        (
            "SELECT document FROM coding_agent_configurations",
            r#"model = "configured""#,
        ),
        (
            "SELECT CAST(count(*) AS TEXT) FROM records WHERE kind IN ('node-backups','node-disk-grants')",
            "0",
        ),
        ("SELECT group_concat(id) FROM placements", "execution"),
        ("SELECT group_concat(id) FROM attempts", "execution"),
    ] {
        assert_eq!(read(&migrated, sql), expected, "{sql}");
    }
    assert_eq!(
        migrated
            .query_row("SELECT count(*) FROM question_answers", [], |row| row
                .get::<_, i64>(0))
            .unwrap(),
        1
    );

    let reopened = store_migration::upgrade_copy(copy.path()).unwrap();
    assert_eq!(reopened["versionBefore"], 50);
    assert_eq!(reopened["versionAfter"], 50);
}

#[test]
fn v46_repairs_only_empty_terminal_cursors() {
    let directory = tempfile::tempdir().unwrap();
    drop(Store::open(directory.path()).unwrap());
    let db = Connection::open(directory.path().join("manager.db")).unwrap();
    db.execute_batch(
        r#"
        PRAGMA user_version=46;
        INSERT INTO hook_rules(id,creator_account_id,creator_owner,revision,version,created_at,updated_at)
        VALUES ('rule','owner',1,'revision',1,1,1);
        INSERT INTO hook_rule_triggerings(
            id,rule_id,version,event_id,event,status,cursor,in_flight,actions,tool_calls,verify,created_at,updated_at
        ) VALUES
            ('a','rule',1,'a','{}','stopped','{}',0,1,0,0,1,2),
            ('b','rule',1,'b','{}','failed','{}',0,1,0,0,1,2),
            ('c','rule',1,'c','{}','waiting','{}',0,1,0,0,1,2),
            ('d','rule',1,'d','{}','completed','{"frames":[],"count":3}',0,1,0,0,1,2);
        "#,
    ).unwrap();

    drop(Store::open(directory.path()).unwrap());
    let cursors = db
        .prepare("SELECT cursor FROM hook_rule_triggerings ORDER BY id")
        .unwrap()
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    let default = r#"{"frames":[{"path":[],"next":0}],"count":0}"#;
    assert_eq!(
        cursors,
        [default, default, "{}", r#"{"frames":[],"count":3}"#]
    );
}

#[test]
fn every_supported_version_upgrades_to_the_fresh_schema() {
    let fresh = fresh_schema();
    for version in [39, 40, 41, 42, 43, 44] {
        let directory = database_at(version);

        let upgraded = store_migration::upgrade_copy(directory.path()).unwrap();
        assert_eq!(upgraded["versionBefore"], version);
        assert_eq!(upgraded["versionAfter"], 50);

        let migrated = Connection::open(directory.path().join("manager.db")).unwrap();
        assert_eq!(schema(&migrated), fresh, "from v{version}");
        for (sql, expected) in [
            (
                "SELECT state FROM conversation_checkpoints",
                r#"{"completed":true}"#,
            ),
            ("SELECT group_concat(id) FROM placements", "execution"),
            ("SELECT CAST(count(*) AS TEXT) FROM records", "5"),
            (
                "SELECT CAST(json_type(data,'$.diskAttempts') IS NULL AS TEXT) FROM records WHERE kind='environment-retirements' AND id='retirement'",
                "1",
            ),
        ]
        .into_iter()
        .chain(V44_REWRITES.iter().copied())
        {
            assert_eq!(read(&migrated, sql), expected, "from v{version}: {sql}");
        }
    }
}

#[test]
fn upgrade_preserves_background_job_receipts_and_recovery_notices() {
    use cairn_installation::background_jobs::{DiskRecovery, Outcome};

    let directory = database_at(41);
    let path = directory.path().join("manager.db");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        r#"
        INSERT INTO background_jobs(request_id,run_id,attempt_id,job_id,payload_hash,outcome)
        VALUES('request','run','attempt','job','hash','{
            "state":"finished",
            "receipt":{"exitCode":28,"signal":null,"elapsedMs":500,"stopped":false,
                       "timedOut":false,"logTail":"No space left on device","logTruncated":false},
            "diskError":true,"diskRecovery":{"state":"unsupported"},"receiptObservedAt":123
        }');
        INSERT INTO events(run_id,created_at,type,text,payload)
        VALUES('run',123,'engine.notice','Disk notice',
               '{"diskRecovery":{"state":"unsupported"},"diskRecoveryId":"notice"}');
        "#,
    )
    .unwrap();
    drop(db);

    store_migration::upgrade_copy(directory.path()).unwrap();
    let db = Connection::open(&path).unwrap();
    let outcome = read(&db, "SELECT outcome FROM background_jobs");
    match serde_json::from_str::<Outcome>(&outcome).unwrap() {
        Outcome::Finished {
            disk_error: Some(true),
            disk_recovery: Some(DiskRecovery::CapacityUnavailable),
            receipt,
        } => {
            assert_eq!(receipt.exit_code, Some(28));
            assert_eq!(receipt.log_tail, "No space left on device");
        }
        other => panic!("unexpected recovered outcome: {other:?}"),
    }
    assert_eq!(
        read(
            &db,
            "SELECT outcome -> '$.receiptObservedAt' FROM background_jobs"
        ),
        "123"
    );
    let notice = read(
        &db,
        "SELECT payload -> '$.diskRecovery' FROM events WHERE type='engine.notice'",
    );
    assert_eq!(
        serde_json::from_str::<DiskRecovery>(&notice).unwrap(),
        DiskRecovery::CapacityUnavailable
    );
}

#[test]
fn the_live_kv_definition_is_rebuilt_to_the_fresh_one() {
    let directory = database_at(41);
    let db = Connection::open(directory.path().join("manager.db")).unwrap();
    // An earlier upgrade appended a named constraint and renamed the table.
    db.execute_batch(
        "CREATE TABLE kv_a16(key TEXT PRIMARY KEY CHECK(key NOT LIKE 'read:%'),data TEXT NOT NULL,expires INTEGER,CONSTRAINT no_a16 CHECK(key NOT GLOB 'artifact:*'));
         INSERT INTO kv_a16 SELECT * FROM kv;
         DROP TABLE kv;
         ALTER TABLE kv_a16 RENAME TO kv;",
    )
    .unwrap();
    assert!(read(&db, "SELECT sql FROM sqlite_schema WHERE name='kv'").contains("no_a16"));
    drop(db);

    store_migration::upgrade_copy(directory.path()).unwrap();
    let migrated = Connection::open(directory.path().join("manager.db")).unwrap();
    assert_eq!(schema(&migrated), fresh_schema());
    assert_eq!(read(&migrated, "SELECT data FROM kv"), "true");
    migrated
        .execute("INSERT INTO kv VALUES('read:account','{}',NULL)", [])
        .unwrap();
}

#[test]
fn upgrade_rolls_back_if_foreign_keys_do_not_validate() {
    let directory = tempfile::tempdir().unwrap();
    let db = Connection::open(directory.path().join("manager.db")).unwrap();
    db.execute_batch(include_str!("fixtures/v39-schema.sql"))
        .unwrap();
    db.execute_batch(include_str!("fixtures/v39-state.sql"))
        .unwrap();
    db.execute_batch("PRAGMA foreign_keys=OFF; INSERT INTO question_answer_choices VALUES ('missing','missing',0,'choice');")
        .unwrap();

    assert!(Store::open(directory.path()).is_err());
    assert_eq!(
        read(
            &db,
            "SELECT CAST(user_version AS TEXT) FROM pragma_user_version"
        ),
        "39"
    );
    assert_eq!(
        read(&db, "SELECT source FROM hook_rule_versions"),
        "migration"
    );
    assert!(
        db.table_exists(None, "question_legacy_answer_items")
            .unwrap()
    );
}

#[test]
fn rehearsal_refuses_missing_or_unsupported_databases_with_private_diagnostics() {
    const MESSAGE: &str = "Store-only migration rehearsal failed; private copy retained.";
    let root = tempfile::tempdir().unwrap();
    let database = root.path().join("manager.db");
    let error = store_migration::upgrade_copy(root.path()).unwrap_err();
    assert_eq!(error.message, MESSAGE);
    assert!(!database.exists());

    let db = Connection::open(&database).unwrap();
    for version in [36, 37, 38, 50] {
        db.pragma_update(None, "user_version", version).unwrap();
        let error = store_migration::upgrade_copy(root.path()).unwrap_err();
        assert_eq!(error.message, MESSAGE);
        assert_eq!(
            db.pragma_query_value::<i64, _>(None, "user_version", |row| row.get(0))
                .unwrap(),
            version
        );
    }
}

#[test]
fn upgrade_to_v45_retires_legacy_environments_and_rewrites_artifact_urls() {
    let directory = database_at(44);
    let path = directory.path().join("manager.db");
    let db = Connection::open(&path).unwrap();
    let chat_id = "00000000-0000-4000-8000-0000000000a1";
    let old_run = "00000000-0000-4000-8000-0000000000b1";
    let artifact_id = "00000000-0000-4000-8000-0000000000c1";
    db.execute_batch(&format!(
        r#"
        INSERT INTO runs(id,chat_id,status,created_at,recovery_pending,resume_available,resume_count,workspace,session_id,boundary,placement_node_id)
        VALUES ('{old_run}','{chat_id}','running',200,0,1,0,'/legacy/workspace','legacy-session',
                '{{"isolated":true,"environmentExpired":false}}','00000000-0000-4000-8000-000000000004');
        INSERT INTO conversations(id,slug,title,agent_id,run_id,paused,lifecycle,created_at,updated_at,revision,
                                  cancelled_by_deletion,environment_expired,persisted_at,native_parent_run_id)
        VALUES ('{chat_id}','legacy-live','Legacy live','agent','{old_run}',0,'active',200,200,'rev',0,0,200,'run');
        INSERT INTO artifacts(run_id,key) VALUES ('{old_run}','report');
        INSERT INTO artifact_versions(id,run_id,key,version,title,name,group_name,kind,media_type,size,created_at,url,preview_status)
        VALUES ('{artifact_id}','{old_run}','report',1,'Report','report.md','','markdown','text/markdown',12,200,
                '/api/runs/{old_run}/artifacts/{artifact_id}','none');
        INSERT INTO events(run_id,created_at,type,text,payload)
        VALUES ('{old_run}',200,'item.completed','See /api/runs/{old_run}/artifacts/{artifact_id}',
                '{{"url":"/api/runs/{old_run}/artifacts/{artifact_id}"}}');
        INSERT INTO chat_messages(id,chat_id,revision,text,provider,model,reasoning,speed,mode,status,created_at)
        VALUES ('msg-legacy','{chat_id}','rev','Check /api/runs/{old_run}/artifacts/{artifact_id}','','','','','queue','delivered',200);
        "#,
    ))
    .unwrap();
    drop(db);

    let upgraded = store_migration::upgrade_copy(directory.path()).unwrap();
    assert_eq!(upgraded["versionBefore"], 44);
    assert_eq!(upgraded["versionAfter"], 50);

    let db = Connection::open(&path).unwrap();
    assert_eq!(schema(&db), fresh_schema());
    assert_eq!(
        read(
            &db,
            &format!("SELECT url FROM artifact_versions WHERE id='{artifact_id}'")
        ),
        format!("/api/chats/{chat_id}/artifacts/{artifact_id}")
    );
    assert_eq!(
        read(
            &db,
            &format!("SELECT text FROM events WHERE chat_id='{chat_id}'")
        ),
        format!("See /api/chats/{chat_id}/artifacts/{artifact_id}")
    );
    assert_eq!(
        read(&db, "SELECT text FROM chat_messages WHERE id='msg-legacy'"),
        format!("Check /api/chats/{chat_id}/artifacts/{artifact_id}")
    );
    assert_eq!(
        read(
            &db,
            &format!("SELECT native_parent_chat_id FROM conversations WHERE id='{chat_id}'")
        ),
        "00000000-0000-4000-8000-000000000001"
    );
    assert_eq!(
        read(
            &db,
            &format!(
                "SELECT CAST(environment_expired AS TEXT) FROM conversations WHERE id='{chat_id}'"
            )
        ),
        "1"
    );
    assert_eq!(
        read(
            &db,
            &format!(
                "SELECT status || ':' || COALESCE(workspace,'null') || ':' || COALESCE(session_id,'null') FROM conversation_executions WHERE chat_id='{chat_id}'"
            )
        ),
        "cancelled:null:null"
    );
    assert_eq!(
        read(
            &db,
            &format!(
                "SELECT CAST(count(*) AS TEXT) FROM records WHERE kind='environment-retirements' AND json_extract(data,'$.runId')='{chat_id}' AND json_extract(data,'$.legacyRunId')='{old_run}' AND json_type(data,'$.fenced')='false' AND json_type(data,'$.local')='false'"
            )
        ),
        "1"
    );
}

#[test]
fn v48_installation_managers_never_inherit_agent_administration() {
    let dir = tempfile::tempdir().unwrap();
    drop(Store::open(dir.path()).unwrap());
    let file = dir.path().join("manager.db");
    let db = Connection::open(&file).unwrap();
    db.execute_batch(
        "ALTER TABLE agent_permissions DROP COLUMN agent_administration;
         INSERT INTO agents VALUES ('00000000-0000-4000-8000-000000000001','Manager','codex','','','','','',0,'v48',1,1,NULL,NULL,NULL,NULL);
         INSERT INTO agent_permissions VALUES ('00000000-0000-4000-8000-000000000001','auto','yolo',1,1,1,1,1,1,1);
         PRAGMA user_version=48;",
    ).unwrap();
    drop(db);
    drop(Store::open(dir.path()).unwrap());
    let db = Connection::open(file).unwrap();
    let (agents, administrators): (i64, i64) = db.query_row(
        "SELECT count(*), coalesce(sum(agent_administration), 0) FROM agent_permissions WHERE installation=1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    ).unwrap();
    assert!(agents > 0);
    assert_eq!(administrators, 0);
    assert_eq!(schema(&db), fresh_schema());
}

#[test]
fn v49_nodes_keep_the_graphics_card_for_browsers() {
    let dir = tempfile::tempdir().unwrap();
    drop(Store::open(dir.path()).unwrap());
    let file = dir.path().join("manager.db");
    let db = Connection::open(&file).unwrap();
    db.execute_batch(
        "ALTER TABLE nodes DROP COLUMN browser_gpu_disabled;
         PRAGMA user_version=49;",
    )
    .unwrap();
    drop(db);
    drop(Store::open(dir.path()).unwrap());

    let db = Connection::open(file).unwrap();
    assert_eq!(schema(&db), fresh_schema());
    assert_eq!(
        read(
            &db,
            "SELECT dflt_value FROM pragma_table_info('nodes') WHERE name='browser_gpu_disabled'"
        ),
        "0"
    );
}
