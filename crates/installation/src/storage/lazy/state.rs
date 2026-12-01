//! Durable connection context and accounting independent of the mounted view.
use super::*;
use rusqlite::OptionalExtension;

pub(super) fn encode_context(value: &Value) -> io::Result<String> {
    let encoded = value.to_string();
    if encoded.len() > 16384 {
        return Err(failure("Disk connection context too large"));
    }
    Ok(encoded)
}

fn read_only(directory: &Path, timeout: std::time::Duration) -> io::Result<Connection> {
    let path = directory.join("journal-v2.sqlite");
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .map_err(failure)?;
    db.busy_timeout(timeout).map_err(failure)?;
    Ok(db)
}

fn stored_manifest(db: &Connection) -> io::Result<Value> {
    let encoded: String = db
        .query_row("SELECT manifest FROM state WHERE id=1", [], |row| {
            row.get(0)
        })
        .map_err(failure)?;
    let manifest: Value = serde_json::from_str(&encoded).map_err(failure)?;
    validate(&manifest)?;
    Ok(manifest)
}

impl LazyDisk {
    /// Bootstrap only needs geometry when no resize/recovery is pending. The
    /// subsequent mounted Volume validates the journal headers during recovery
    /// and authenticates each payload when it is read.
    pub(crate) fn geometry(directory: &Path) -> io::Result<u64> {
        let db = read_only(directory, std::time::Duration::from_secs(5))?;
        let manifest = stored_manifest(&db)?;
        Ok(manifest["size"].as_u64().unwrap())
    }

    /// Observe the manifest and presence of its local backing without repairing
    /// the journal or waiting for an active SQLite writer.
    pub(crate) fn retained_geometry(directory: &Path, owner: &str) -> io::Result<u64> {
        if !std::fs::symlink_metadata(directory)?.is_dir()
            || std::fs::symlink_metadata(directory.join("cache"))
                .is_ok_and(|metadata| !metadata.is_dir())
        {
            return Err(failure("A retained journal directory is an alias"));
        }
        let db = read_only(directory, std::time::Duration::ZERO)?;
        db.execute_batch("BEGIN").map_err(failure)?;
        let context: Option<String> = db
            .query_row(
                "SELECT value FROM settings WHERE key='context'",
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(failure)?;
        if let Some(context) = context {
            let context: Value = serde_json::from_str(&context).map_err(failure)?;
            if context["owner"]
                .as_str()
                .is_some_and(|stored| stored != owner)
            {
                return Err(failure("A retained journal belongs to another workspace"));
            }
        }
        let manifest = stored_manifest(&db)?;
        check_base_blocks(directory, &manifest)?;
        let mut statement = db
            .prepare("SELECT name,generation,first_sequence FROM segments")
            .map_err(failure)?;
        let segments = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })
            .map_err(failure)?;
        for segment in segments {
            let (name, generation, first) = segment.map_err(failure)?;
            if generation < 1
                || first < 1
                || name != format!("payload-{generation}-{first}.segment")
                || !std::fs::symlink_metadata(directory.join(name))?.is_file()
            {
                return Err(failure("A retained journal segment is unavailable"));
            }
        }
        Ok(manifest["size"].as_u64().unwrap())
    }

    /// Conservative local backing: only exclusively allocated base block files
    /// referenced by the current base. Journal frames and SQLite are
    /// deliberately withheld; old append frames are not current backing.
    pub(crate) fn cached_backing_bytes(directory: &Path) -> io::Result<u64> {
        use std::os::unix::fs::MetadataExt;
        let cache = directory.join("cache");
        let metadata = match std::fs::symlink_metadata(&cache) {
            Ok(metadata) if metadata.is_dir() => metadata,
            _ => return Ok(0),
        };
        if metadata.file_type().is_symlink() {
            return Ok(0);
        }
        // Withhold uncertain credit rather than delaying a lease heartbeat.
        let db = read_only(directory, std::time::Duration::ZERO)?;
        let manifest = stored_manifest(&db)?;
        let mut referenced = manifest["blocks"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|block| {
                block["hash"]
                    .as_str()
                    .map(|hash| (hash, block["size"].as_u64().unwrap()))
            })
            .collect::<std::collections::HashMap<_, _>>();
        let mut bytes = 0u64;
        for entry in std::fs::read_dir(cache)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(size) = name.to_str().and_then(|name| referenced.remove(name)) else {
                continue;
            };
            let Ok(metadata) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if metadata.is_file() && metadata.nlink() == 1 && metadata.len() == size {
                bytes = bytes.saturating_add(metadata.blocks().saturating_mul(512).min(size));
            }
        }
        Ok(bytes)
    }

    pub fn performance(&self) -> Value {
        let mut status = self.metrics.snapshot();
        if let Ok(cache) = self.blocks.bytes.lock() {
            status["blockCache"] = cache.status();
        }
        if let Ok(cache) = self.records.lock() {
            status["journalCache"] = cache.status();
        }
        status
    }

    /// Private controller context, never included in exported recovery manifests.
    pub fn set_context(&self, value: &Value) -> io::Result<()> {
        let policy = crate::storage::policy::for_node(&value["policy"]).map_err(failure)?;
        self.memory_budget(policy.memory_cache_mi_b as usize * 1024 * 1024)?;
        let encoded = encode_context(value)?;
        self.db
            .lock()
            .map_err(failure)?
            .execute(
                "INSERT INTO settings(key,value) VALUES ('context',?1) ON CONFLICT(key) DO \
            UPDATE SET value=excluded.value",
                [encoded],
            )
            .map_err(failure)?;
        Ok(())
    }

    pub fn context(directory: &Path) -> io::Result<Value> {
        let db = Connection::open_with_flags(
            directory.join("journal-v2.sqlite"),
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .map_err(failure)?;
        let encoded: String = db
            .query_row("SELECT value FROM settings WHERE key='context'", [], |r| {
                r.get(0)
            })
            .map_err(failure)?;
        if encoded.len() > 16384 {
            return Err(failure("Disk connection context too large"));
        }
        serde_json::from_str(&encoded).map_err(failure)
    }

    pub fn accounting(&self) -> io::Result<Value> {
        Ok(self.accounting.lock().map_err(failure)?.clone())
    }

    pub(super) fn update_accounting(&self, journal: &journal::Journal) -> io::Result<()> {
        let mut accounting = self.accounting.lock().map_err(failure)?;
        let published = accounting["published"].take();
        *accounting = journal.stats();
        self.journal_bytes.store(
            accounting["journalBytes"].as_u64().unwrap_or(0),
            Ordering::Release,
        );
        accounting["published"] = published;
        Ok(())
    }
}

pub(super) fn now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(i64::MAX as u128) as i64
}
