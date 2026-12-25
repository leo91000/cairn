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
            "versionBefore": 50,
            "versionAfter": 50,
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
    for version in [49, 50, 51] {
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
