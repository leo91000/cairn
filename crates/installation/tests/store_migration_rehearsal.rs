//! Exercise the Store-only rehearsal helper against a private database copy.
#[path = "../examples/browser_fixture/store_migration.rs"]
mod store_migration;

use cairn_installation::store::Store;
use rusqlite::Connection;
use serde_json::json;

#[test]
fn rehearsal_reports_a_current_copy() {
    let copy = tempfile::tempdir().unwrap();
    drop(Store::open(copy.path()).unwrap());

    assert_eq!(
        store_migration::upgrade_copy(copy.path()).unwrap(),
        json!({
            "versionBefore": 53,
            "versionAfter": 53,
            "quickCheck": "ok",
            "foreignKeyCheck": "ok",
        })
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
    for version in [49, 50, 51, 52, 53, 54] {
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

/// Every schema object, by name.
fn schema(db: &Connection) -> Vec<(String, String, Option<String>)> {
    db.prepare("SELECT type,name,sql FROM sqlite_schema ORDER BY type,name")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[tokio::test]
async fn older_copies_gain_the_missing_tables_and_keep_their_data() {
    for (version, missing) in [
        (
            50,
            "DROP TABLE conversation_goals; DROP TABLE plugin_hook_samples;",
        ),
        (51, "DROP TABLE plugin_hook_samples;"),
        (52, ""),
    ] {
        let copy = tempfile::tempdir().unwrap();
        let store = Store::open(copy.path()).unwrap();
        store.set("kept", json!(1), None).await.unwrap();
        drop(store);

        let file = copy.path().join("manager.db");
        let db = Connection::open(&file).unwrap();
        let fresh = schema(&db);
        db.execute_batch(missing).unwrap();
        db.execute_batch("DROP TABLE acp_models;").unwrap();
        // Recreate the previous release's exact provider checks on this disposable copy.
        db.execute_batch("PRAGMA writable_schema=ON;").unwrap();
        db.execute(
            "UPDATE sqlite_schema SET sql=replace(sql, ?1, ?2) WHERE type='table'",
            ["'antigravity','acp')", "'antigravity')"],
        )
        .unwrap();
        db.execute_batch("PRAGMA writable_schema=RESET;").unwrap();
        db.pragma_update(None, "user_version", version).unwrap();
        assert_ne!(schema(&db), fresh);
        drop(db);

        assert_eq!(
            store_migration::upgrade_copy(copy.path()).unwrap(),
            json!({
                "versionBefore": version,
                "versionAfter": 53,
                "quickCheck": "ok",
                "foreignKeyCheck": "ok",
            })
        );
        assert_eq!(schema(&Connection::open(&file).unwrap()), fresh);

        let store = Store::open(copy.path()).unwrap();
        assert_eq!(store.kv("kept").await.unwrap(), Some(json!(1)));
    }
}
