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
                    .replace(" )", ")"),
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

fn read(db: &Connection, sql: &str) -> String {
    db.query_row(sql, [], |row| row.get::<_, String>(0))
        .unwrap()
}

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
            "versionAfter": 41,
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
        ("SELECT data FROM records WHERE kind='node-volumes'", "{}"),
        (
            "SELECT data FROM records WHERE kind='environment-retirements'",
            r#"{"id":"retirement","runId":"run","nodes":[]}"#,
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
        ("SELECT kind FROM wait_conditions", "run_finished"),
        ("SELECT source FROM hook_rule_versions", "app"),
        (
            "SELECT CAST(next_run AS TEXT) FROM hook_rule_schedules",
            "300",
        ),
        ("SELECT environment_state FROM conversations", "expired"),
        (
            "SELECT boundary FROM runs WHERE id='run'",
            r#"{"chatExecution":{"messageId":"turn"},"environmentExpiredAt":130,"environmentExpirationCause":"inactivity"}"#,
        ),
        (
            "SELECT snapshot FROM runs WHERE id='mission-run'",
            r#"{"task":{"id":"mission","name":"Mission"},"agent":{"id":"agent","name":"Agent","provider":"codex"}}"#,
        ),
        (
            "SELECT task_name || '/' || agent_name || '/' || provider FROM runs WHERE id='mission-run'",
            "Mission/Agent/codex",
        ),
        (
            "SELECT CAST(count(*) AS TEXT) FROM runs WHERE placement_node_state IS NOT NULL",
            "0",
        ),
        (
            "SELECT group_concat(id) FROM (SELECT id FROM runs ORDER BY id)",
            "mission-run,run",
        ),
        (
            "SELECT json_object('runs',(SELECT count(*) FROM run_views),'events',(SELECT count(*) FROM pragma_foreign_key_list('events') WHERE \"table\"='runs'))",
            r#"{"runs":2,"events":1}"#,
        ),
        (
            "SELECT state FROM run_checkpoints",
            r#"{"remainingMs":100}"#,
        ),
        (
            "SELECT origin FROM hook_rule_conversations",
            r#"{"hook":"clock","ruleName":"Monitor","schedule":true}"#,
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
    assert_eq!(reopened["versionBefore"], 41);
    assert_eq!(reopened["versionAfter"], 41);
}

#[test]
fn a_database_that_already_ran_the_v40_step_upgrades_to_the_fresh_schema() {
    let directory = tempfile::tempdir().unwrap();
    let fresh = tempfile::tempdir().unwrap();
    let mut db = Connection::open(directory.path().join("manager.db")).unwrap();
    db.execute_batch(include_str!("fixtures/v39-schema.sql"))
        .unwrap();
    db.execute_batch(include_str!("fixtures/v39-state.sql"))
        .unwrap();
    db.pragma_update(None, "foreign_keys", false).unwrap();
    let tx = db.transaction().unwrap();
    tx.execute_batch(include_str!("../src/schema_v40.sql"))
        .unwrap();
    tx.commit().unwrap();
    drop(db);

    let upgraded = store_migration::upgrade_copy(directory.path()).unwrap();
    assert_eq!(upgraded["versionBefore"], 40);
    assert_eq!(upgraded["versionAfter"], 41);

    drop(Store::open(fresh.path()).unwrap());
    let fresh = Connection::open(fresh.path().join("manager.db")).unwrap();
    let migrated = Connection::open(directory.path().join("manager.db")).unwrap();
    assert_eq!(schema(&migrated), schema(&fresh));
    for (sql, expected) in [
        (
            "SELECT state FROM run_checkpoints",
            r#"{"remainingMs":100}"#,
        ),
        ("SELECT group_concat(id) FROM placements", "execution"),
        ("SELECT CAST(count(*) AS TEXT) FROM records", "2"),
        (
            "SELECT CAST(json_type(data,'$.diskAttempts') IS NULL AS TEXT) FROM records WHERE kind='environment-retirements'",
            "1",
        ),
    ] {
        assert_eq!(read(&migrated, sql), expected, "{sql}");
    }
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
    for version in [36, 37, 38, 42] {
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
