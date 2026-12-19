//! V2 migrates its database in place and never writes new turns to V1 tables.
//! Give the importer a consistent copy (including committed WAL pages). Keep
//! the original V1 rows and append a text projection for older Cairn images.
use crate::{
    error::{Error, Result},
    validation::text,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::{Value, json};
use std::path::Path;

pub const DATABASE: &str = "cairn-v2.db";

fn open(path: &Path) -> Result<Connection> {
    let db =
        Connection::open_with_flags(path, OpenFlags::default() | OpenFlags::SQLITE_OPEN_NOFOLLOW)?;
    db.pragma_update(None, "trusted_schema", false)?;
    Ok(db)
}

fn snapshot(db: &Connection, target: &Path) -> Result<()> {
    let partial = target.with_extension(format!("{}.tmp", crate::config::id()));
    let result = db.execute("VACUUM INTO ?1", [partial.to_string_lossy().as_ref()]);
    if let Err(error) = result {
        let _ = std::fs::remove_file(partial);
        return Err(error.into());
    }
    std::fs::rename(partial, target)?;
    Ok(())
}

pub async fn prepare(home: &Path) -> Result<String> {
    let dir = home.join("data/opencode");
    tokio::task::spawn_blocking(move || prepare_database(&dir))
        .await
        .map_err(Error::internal)?
}

fn prepare_database(dir: &Path) -> Result<String> {
    let legacy = dir.join("opencode.db");
    if !legacy.try_exists()? {
        return Ok(DATABASE.to_string());
    }
    let db = open(&legacy)?;

    // A crash before the first projection commits can leave an empty
    // SQLite file alongside an intact V2 session.
    if db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema)",
        [],
        |row| row.get::<_, bool>(0),
    )? {
        return Ok(DATABASE.to_string());
    }

    // A V1 turn after rollback starts a new import generation. Keep the
    // earlier V2 database (including its tools and media) intact.
    let mirrored: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='cairn_projection')",
        [],
        |row| row.get(0),
    )?;
    // A v1 session can be registered before its first prompt. Track both
    // cursors independently, including after an earlier rollback and import.
    let filter = if mirrored {
        "WHERE id NOT IN (SELECT id FROM cairn_projection)"
    } else {
        ""
    };
    let mut generation = String::new();
    for (table, prefix) in [("session", "ses_"), ("message", "msg_")] {
        let sql = format!("SELECT id FROM {table} {filter} ORDER BY rowid DESC LIMIT 1");
        let latest: Option<String> = db.query_row(&sql, [], |row| row.get(0)).optional()?;
        if let Some(id) = latest {
            if id.len() > 100 || !super::turn::valid_id(&id, prefix) {
                return Err(Error::conflict("Invalid saved OpenCode history ID."));
            }
            generation.push('-');
            generation.push_str(&id);
        }
    }
    if generation.is_empty() {
        return Ok(DATABASE.to_owned());
    }
    let name = format!("cairn-v2{generation}.db");
    let target = dir.join(&name);
    if !target.try_exists()? {
        let original = dir.join("cairn-original-v1.db");
        if !original.try_exists()? {
            snapshot(&db, &original)?;
        }
        snapshot(&db, &target)?;
    }
    Ok(name)
}

pub async fn project(home: &Path, session: &str, plan: &Value, messages: Vec<Value>) -> Result<()> {
    let dir = home.join("data/opencode");
    let session = session.to_owned();
    let cwd = text(plan, "cwd").to_owned();
    let (provider, model) = super::model_id(text(plan, "model"))?;
    let selection = json!({ "providerID": provider, "modelID": model });
    tokio::task::spawn_blocking(move || project_turn(&dir, &session, &cwd, &selection, &messages))
        .await
        .map_err(Error::internal)?
}

fn project_turn(
    dir: &Path,
    session: &str,
    cwd: &str,
    selection: &Value,
    messages: &[Value],
) -> Result<()> {
    let legacy = dir.join("opencode.db");
    let mut db = open(&legacy)?;
    let tx = db.transaction()?;
    let initialized: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='session')",
        [],
        |row| row.get(0),
    )?;
    if !initialized {
        tx.execute_batch(include_str!("v1-schema.sql"))?;
    }

    let now = crate::config::now();
    tx.execute_batch("CREATE TABLE IF NOT EXISTS cairn_projection(id TEXT PRIMARY KEY)")?;
    tx.execute(
        "INSERT OR IGNORE INTO project(id, worktree, time_created, time_updated, sandboxes)
            VALUES('global', '/', ?1, ?1, '[]')",
        [now],
    )?;
    let created_session = tx.execute(
        "INSERT INTO session(id, project_id, slug, directory, title, version, time_created, time_updated)
            VALUES(?1, 'global', ?1, ?2, 'Cairn', '1.19.6', ?3, ?3) ON CONFLICT(id) DO NOTHING",
        params![session, cwd, now],
    )?;
    if created_session != 0 {
        tx.execute("INSERT INTO cairn_projection(id) VALUES(?1)", [session])?;
    }

    let mut parent = None;
    let mut fragments = String::new();
    for row in messages.iter().rev() {
        let id = text(row, "id");
        let created = row["time"]["created"].as_i64().unwrap_or(now);
        let (body, data) = match text(row, "type") {
            "user" => {
                fragments.clear();
                parent = Some(id);
                (
                    text(row, "text").to_owned(),
                    json!({
                        "role": "user",
                        "agent": "build",
                        "model": selection,
                        "time": { "created": created },
                    }),
                )
            }
            "assistant" if parent.is_some() && super::turn::answer_fragment(row) => {
                fragments.push_str(&super::turn::content_text(row));
                if row["finish"] == "length" {
                    continue;
                }
                let data = json!({
                    "role": "assistant",
                    "parentID": parent,
                    "agent": "build",
                    "mode": "build",
                    "providerID": selection["providerID"],
                    "modelID": selection["modelID"],
                    "path": { "cwd": cwd, "root": "/" },
                    "cost": 0,
                    "tokens": { "input": 0, "output": 0, "reasoning": 0, "cache": { "read": 0, "write": 0 } },
                    "finish": "stop",
                    "time": { "created": created, "completed": row["time"]["completed"] },
                });
                (std::mem::take(&mut fragments), data)
            }
            _ => continue,
        };

        let inserted = tx.execute(
            "INSERT INTO message(id, session_id, time_created, time_updated, data)
                VALUES(?1, ?2, ?3, ?3, ?4) ON CONFLICT(id) DO NOTHING",
            params![id, session, created, data],
        )?;
        if inserted != 0 {
            let part = json!({ "type": "text", "text": body });
            tx.execute(
                "INSERT INTO part(id, message_id, session_id, time_created, time_updated, data)
                    VALUES(?1, ?2, ?3, ?4, ?4, ?5)",
                params![id.replacen("msg_", "prt_", 1), id, session, created, part],
            )?;
            tx.execute("INSERT INTO cairn_projection(id) VALUES(?1)", [id])?;
        }
    }

    tx.commit()?;
    Ok(())
}

#[tokio::test]
async fn interrupted_first_projection_and_replayed_turn_keep_one_rollback_copy() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("data/opencode");
    std::fs::create_dir_all(&dir).unwrap();
    let legacy = dir.join("opencode.db");
    drop(open(&legacy).unwrap());
    assert_eq!(prepare(home.path()).await.unwrap(), DATABASE);

    let plan = json!({ "model": "fixture/one", "cwd": "/workspace" });
    let messages = vec![
        json!({
            "type": "assistant",
            "id": "msg_two",
            "finish": "stop",
            "content": [{ "type": "text", "text": "answer" }],
            "time": { "created": 2, "completed": 3 },
        }),
        json!({ "type": "user", "id": "msg_one", "text": "prompt" }),
    ];
    for _ in 0..2 {
        project(home.path(), "ses_one", &plan, messages.clone())
            .await
            .unwrap();
        assert_eq!(prepare(home.path()).await.unwrap(), DATABASE);
    }
    let db = open(&legacy).unwrap();
    let parts: i64 = db
        .query_row("SELECT count(*) FROM part", [], |row| row.get(0))
        .unwrap();
    assert_eq!(parts, 2);
}
