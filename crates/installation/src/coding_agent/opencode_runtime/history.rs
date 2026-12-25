//! Import V1 conversations. V2 migrates its database in place, so give the
//! importer a consistent copy (including committed WAL pages) and keep the
//! original V1 rows.
use crate::error::{Error, Result};
use rusqlite::{Connection, OpenFlags, OptionalExtension};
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

    // Releases up to v0.99.0 also wrote V2 turns to this file for rollback. A
    // crash before the first one could leave it empty beside a V2 session.
    if db.query_row(
        "SELECT NOT EXISTS(SELECT 1 FROM sqlite_schema)",
        [],
        |row| row.get::<_, bool>(0),
    )? {
        return Ok(DATABASE.to_string());
    }

    // Those copied rows are listed in cairn_projection and need no import. A V1
    // turn added after a rollback starts a new import generation. Keep the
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

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_original_v1_rows_select_an_import() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("data/opencode");
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(prepare(home.path()).await.unwrap(), DATABASE);

        let db = open(&dir.join("opencode.db")).unwrap();
        assert_eq!(prepare(home.path()).await.unwrap(), DATABASE);

        // A V2 conversation copied by an earlier Cairn release.
        db.execute_batch(
            "CREATE TABLE session(id TEXT PRIMARY KEY);
             CREATE TABLE message(id TEXT PRIMARY KEY);
             CREATE TABLE cairn_projection(id TEXT PRIMARY KEY);
             INSERT INTO session VALUES('ses_copied');
             INSERT INTO message VALUES('msg_copied');
             INSERT INTO cairn_projection VALUES('ses_copied'),('msg_copied');",
        )
        .unwrap();
        assert_eq!(prepare(home.path()).await.unwrap(), DATABASE);
        assert!(!dir.join("cairn-original-v1.db").exists());

        // A V1 turn added to it by a rollback.
        db.execute_batch("INSERT INTO message VALUES('msg_later');")
            .unwrap();
        for _ in 0..2 {
            assert_eq!(prepare(home.path()).await.unwrap(), "cairn-v2-msg_later.db");
        }
        let imported = open(&dir.join("cairn-v2-msg_later.db")).unwrap();
        let messages: i64 = imported
            .query_row("SELECT count(*) FROM message", [], |row| row.get(0))
            .unwrap();
        assert_eq!(messages, 2);
        assert!(dir.join("cairn-original-v1.db").is_file());
    }

    #[tokio::test]
    async fn a_v1_conversation_keeps_its_original_database() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("data/opencode");
        std::fs::create_dir_all(&dir).unwrap();
        let db = open(&dir.join("opencode.db")).unwrap();
        db.execute_batch(
            "CREATE TABLE session(id TEXT PRIMARY KEY);
             CREATE TABLE message(id TEXT PRIMARY KEY);
             INSERT INTO session VALUES('ses_old');
             INSERT INTO message VALUES('msg_old');",
        )
        .unwrap();

        let name = prepare(home.path()).await.unwrap();
        assert_eq!(name, "cairn-v2-ses_old-msg_old.db");
        assert_eq!(prepare(home.path()).await.unwrap(), name);
        assert!(dir.join(name).is_file());
        assert!(dir.join("cairn-original-v1.db").is_file());
    }
}
