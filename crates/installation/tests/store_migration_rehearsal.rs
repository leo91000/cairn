//! Exercise the Store-only rehearsal helper against a private database copy.
#[path = "../examples/browser_fixture/store_migration.rs"]
mod store_migration;

use cairn_installation::store::Store;
use rusqlite::{Connection, types::Value};
use serde_json::json;

#[test]
fn rehearsal_reports_a_current_copy() {
    let copy = tempfile::tempdir().unwrap();
    drop(Store::open(copy.path()).unwrap());

    assert_eq!(
        store_migration::upgrade_copy(copy.path()).unwrap(),
        json!({
            "versionBefore": 55,
            "versionAfter": 55,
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
    for version in [49, 50, 51, 52, 53, 54, 55, 56] {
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

fn populate_previous_release(db: &Connection) {
    // The live agent and message attachment also exercise references from
    // tables outside the migration. Cascades could leave foreign_key_check clean.
    db.execute_batch(
        r#"PRAGMA foreign_keys=ON;
        INSERT INTO agents(rowid,id,name,provider,description,model,reasoning,speed,
                           instructions,timeout_minutes,revision,created_at,updated_at)
        VALUES(7,'agent','Assistant','antigravity','Test agent','gemini','','',
               'Keep existing work',30,'agent-rev',10,11);
        INSERT INTO coding_agent_accounts(rowid,id,provider,name,enabled,identity,state,
                                          error,priority,revision,updated_at)
        VALUES(13,'account','antigravity','Personal',1,'identity','ready','',2,'account-rev',12);
        INSERT INTO conversations(id,slug,title,agent_id,live_agent_id,paused,lifecycle,
                                  created_at,updated_at,revision,cancelled_by_deletion,
                                  environment_expired,persisted_at)
        VALUES('chat','thread','Existing conversation','agent','agent',0,'active',
               13,20,'chat-rev',0,0,20);
        INSERT INTO account_leases(rowid,chat_id,account_id,provider,model,home)
        VALUES(19,'chat','account','antigravity','gemini','/private/agent');
        INSERT INTO conversation_executions(rowid,chat_id,status,created_at,started_at,
                                            session_id,recovery_pending,resume_available,
                                            resume_count,account_id,account_name,
                                            account_required,provider,boundary)
        VALUES(23,'chat','running',14,15,'native-session',0,0,2,'account','Personal',
               'antigravity','antigravity','{"chatExecution":{"messageId":"z"}}');
        INSERT INTO chat_messages(rowid,id,chat_id,revision,text,provider,model,reasoning,
                                  speed,mode,status,created_at)
        VALUES(41,'z','chat','rev-1','First','antigravity','gemini','','','queue','delivered',20),
              (89,'a','chat','rev-2','Second','antigravity','gemini','','','queue','queued',20);
        INSERT INTO message_attachments(message_id,position,attachment_id,chat_id,name,
                                        size,media_type,kind,digest,created_at)
        VALUES('a',0,'attachment','chat','notes.txt',12,'text/plain','file','digest',20);"#,
    )
    .unwrap();
}

fn populate_review(db: &Connection) {
    db.execute_batch(
        r#"INSERT INTO projects(id,name,path,source_mode,base_branch,description,origin,revision,created_at,updated_at)
           VALUES('project','Example','/example','local','main','','','p1',10,20);
           INSERT INTO review_revisions VALUES('r1','chat','project','p1','turn','{"turn":"z"}');
           INSERT INTO review_files VALUES('r1','main.rs','fp','patch','{}','[{"text":"new"}]');
           INSERT INTO review_marks VALUES('chat','project','reader','fp','patch');
           INSERT INTO review_batches VALUES('chat','project','p1','turn','reader','v1',NULL,'[{"body":"Clarify"}]','[]');
           INSERT INTO review_baselines VALUES('chat','project','p1','z','snapshot','digest');"#,
    )
    .unwrap();
}

fn review_data(db: &Connection) -> Vec<Value> {
    db.query_row(
        "SELECT r.*,f.*,m.*,b.*,s.*
         FROM review_revisions r
         JOIN review_files f USING(revision)
         JOIN review_marks m USING(chat,project,fingerprint)
         JOIN review_batches b USING(chat,project,project_revision,kind,account)
         JOIN review_baselines s USING(chat,project,project_revision)",
        [],
        |row| {
            (0..row.as_ref().column_count())
                .map(|i| row.get(i))
                .collect()
        },
    )
    .unwrap()
}

/// Compare every stored field, including nullable columns and hidden rowids.
/// Use the conversation reader's ordering for messages with tied timestamps.
fn linked_messages(db: &Connection) -> Vec<Vec<Value>> {
    let mut statement = db.prepare(
        "SELECT m.rowid,m.*,a.rowid,a.*,c.*,e.rowid,e.*,l.rowid,l.*,account.rowid,account.*,file.*
         FROM chat_messages m
         JOIN conversations c ON c.id=m.chat_id
         JOIN agents a ON a.id=c.live_agent_id
         JOIN conversation_executions e ON e.chat_id=c.id
         JOIN account_leases l ON l.chat_id=c.id AND l.account_id=e.account_id
         JOIN coding_agent_accounts account ON account.id=l.account_id
         LEFT JOIN message_attachments file ON file.message_id=m.id
         ORDER BY m.created_at,m.rowid",
    ).unwrap();
    let columns = statement.column_count();
    statement
        .query_map([], |row| (0..columns).map(|index| row.get(index)).collect())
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
        (53, ""),
        (54, ""),
    ] {
        let copy = tempfile::tempdir().unwrap();
        let store = Store::open(copy.path()).unwrap();
        store.set("kept", json!(1), None).await.unwrap();
        drop(store);

        let file = copy.path().join("manager.db");
        let db = Connection::open(&file).unwrap();
        let fresh = schema(&db);
        db.execute_batch(
            "DROP TABLE conversation_group_members;
             DROP TABLE conversation_groups;
             DROP INDEX events_search_plans;
             DROP INDEX account_snoozes_wait;
             ALTER TABLE account_snoozes DROP COLUMN wake_on;",
        )
        .unwrap();
        if version < 54 {
            db.execute_batch(
                "DROP TABLE review_baselines; DROP TABLE review_files; DROP TABLE review_batches;
                 DROP TABLE review_marks; DROP TABLE review_revisions;",
            )
            .unwrap();
        }
        db.execute_batch(missing).unwrap();
        db.execute(
            "INSERT INTO account_snoozes VALUES('reader',?1,10,20)",
            ["00000000-0000-4000-8000-000000000001"],
        )
        .unwrap();
        if version < 53 {
            // Recreate the pre-ACP provider checks on this disposable copy.
            db.execute_batch("PRAGMA writable_schema=ON;").unwrap();
            db.execute(
                "UPDATE sqlite_schema SET sql=replace(sql, ?1, ?2) WHERE type='table'",
                ["'antigravity','acp')", "'antigravity')"],
            )
            .unwrap();
            db.execute_batch("PRAGMA writable_schema=RESET;").unwrap();
        }
        db.pragma_update(None, "user_version", version).unwrap();
        assert_ne!(schema(&db), fresh);
        populate_previous_release(&db);
        if version >= 53 {
            db.execute_batch(
                "UPDATE agents SET provider='acp';
                 UPDATE coding_agent_accounts SET provider='acp';
                 UPDATE account_leases SET provider='acp';
                 UPDATE conversation_executions SET provider='acp',account_required='acp';
                 UPDATE chat_messages SET provider='acp';",
            )
            .unwrap();
        }
        let review = (version == 54).then(|| {
            populate_review(&db);
            review_data(&db)
        });
        let before = linked_messages(&db);
        assert_eq!(before.len(), 2);
        drop(db);

        assert_eq!(
            store_migration::upgrade_copy(copy.path()).unwrap(),
            json!({
                "versionBefore": version,
                "versionAfter": 55,
                "quickCheck": "ok",
                "foreignKeyCheck": "ok",
            })
        );
        let db = Connection::open(&file).unwrap();
        assert_eq!(schema(&db), fresh);
        assert!(
            db.prepare(
                "SELECT 1 FROM account_snoozes WHERE account_id='reader'
                  AND finished_at=10 AND snoozed_until=20 AND wake_on IS NULL"
            )
            .unwrap()
            .exists([])
            .unwrap()
        );
        if let Some(review) = review {
            assert_eq!(review_data(&db), review);
        }
        let after = linked_messages(&db);
        assert_eq!(after, before, "upgrading schema {version}");
        assert_eq!(
            &after[0][..2],
            &[Value::Integer(41), Value::Text("z".into())]
        );
        assert_eq!(
            &after[1][..2],
            &[Value::Integer(89), Value::Text("a".into())]
        );
        drop(db);

        let store = Store::open(copy.path()).unwrap();
        assert_eq!(store.kv("kept").await.unwrap(), Some(json!(1)));
    }
}
