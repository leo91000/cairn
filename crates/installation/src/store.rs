use crate::{
    config::now,
    error::{Error, Result, required},
};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::sync::{mpsc, oneshot, watch};

pub(crate) mod columns;

mod performance;

type Job = Box<dyn FnOnce(&mut Connection) -> performance::Completed + Send>;

use cairn_contracts::EventKind;
pub use cairn_contracts::RunEvent as Event;

#[derive(Clone)]
pub struct Store(Arc<Pool>);

struct Pool {
    writer: mpsc::Sender<Job>,
    readers: mpsc::Sender<Job>,
    changes: watch::Sender<u64>,
    discarded_changes: Arc<AtomicU64>,
}

/// Read connections. WAL readers do not block each other or the writer; a few
/// cover the live streams of several open tabs without queueing behind one page.
const READERS: usize = 4;

pub(crate) const DATABASE_VERSION: i64 = 44;

/// Connections that take their next job from one queue. A slow read occupies
/// only its own connection: the next job goes to whichever is free.
fn actors(connections: Vec<Connection>, lane: &'static str) -> mpsc::Sender<Job> {
    let (tx, rx) = mpsc::channel::<Job>(256);
    let rx = Arc::new(Mutex::new(rx));
    for (index, mut db) in connections.into_iter().enumerate() {
        let rx = rx.clone();
        std::thread::Builder::new()
            .name("cairn-sqlite".into())
            .spawn(move || {
                let mut metrics = performance::Metrics::new(lane, index, &db);
                loop {
                    // The guard is released before the job runs.
                    let job = rx.lock().ok().and_then(|mut rx| rx.blocking_recv());
                    let Some(job) = job else {
                        break;
                    };
                    let completed = job(&mut db);
                    metrics.record(&completed, &db);
                }
            })
            .expect("database thread");
    }
    tx
}

fn enable_wal(connection: &Connection, timeout: Duration) -> rusqlite::Result<()> {
    let started = Instant::now();
    let mut retries = 0;
    let result = loop {
        connection.busy_timeout(timeout.saturating_sub(started.elapsed()))?;
        match connection.execute_batch("PRAGMA journal_mode=WAL;") {
            Err(error)
                if error.sqlite_error_code() == Some(rusqlite::ErrorCode::DatabaseBusy)
                    && started.elapsed() < timeout =>
            {
                // Changing from a rollback journal to WAL can return BUSY
                // without invoking SQLite's busy handler. Retry the statement
                // after it releases its read lock, within the original budget.
                retries += 1;
                let remaining = timeout.saturating_sub(started.elapsed());
                std::thread::sleep(Duration::from_millis(10).min(remaining));
            }
            result => break result,
        }
    };
    if retries > 0 {
        tracing::info!(
            target: "cairn_performance",
            operation = "store_startup",
            phase = "wal",
            retries,
            elapsed_ms = started.elapsed().as_millis() as u64,
            outcome = if result.is_ok() { "success" } else { "failed" },
            "database startup contention"
        );
    }
    result?;
    connection.busy_timeout(timeout)
}

impl Store {
    pub fn open(directory: &Path) -> Result<Self> {
        std::fs::create_dir_all(directory)?;
        let file = directory.join("manager.db");
        let fresh = !file.exists();
        let mut writer = Connection::open(&file)?;
        let version: i64 = writer.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if !matches!(version, 39..=DATABASE_VERSION) && !(fresh && version == 0) {
            return Err(Error::bad("Unsupported installation database version."));
        }
        writer.set_prepared_statement_cache_capacity(128);
        enable_wal(&writer, Duration::from_secs(5))?;
        // Allow durable writes on a slow disk to finish under contention.
        writer.busy_timeout(Duration::from_secs(30))?;
        if version != DATABASE_VERSION {
            // Rebuilding tables requires foreign keys to be off on this connection.
            // Check the resulting database before committing the upgrade.
            writer.pragma_update(None, "foreign_keys", !matches!(version, 39..=41))?;
            let tx = writer.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
            let empty = fresh
                && version == 0
                && !tx
                    .prepare("SELECT 1 FROM sqlite_schema WHERE name NOT LIKE 'sqlite_%'")?
                    .exists([])?;
            if empty {
                tx.execute_batch(
                "CREATE TABLE IF NOT EXISTS records(id TEXT PRIMARY KEY,kind TEXT NOT NULL,data TEXT NOT NULL,updated_at INTEGER NOT NULL);
CREATE INDEX IF NOT EXISTS records_kind ON records(kind,updated_at DESC);
CREATE TABLE IF NOT EXISTS events(id INTEGER PRIMARY KEY AUTOINCREMENT,run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,created_at INTEGER NOT NULL CHECK(created_at BETWEEN 0 AND 9007199254740991),type TEXT NOT NULL CHECK(length(type)>0),text TEXT NOT NULL,payload TEXT CHECK(payload IS NULL OR json_valid(payload)));
CREATE TABLE run_checkpoints(run_id TEXT PRIMARY KEY NOT NULL REFERENCES runs(id) ON DELETE CASCADE,state TEXT NOT NULL CHECK(json_valid(state) AND json_type(state)='object'));
CREATE INDEX IF NOT EXISTS events_run ON events(run_id,id);
CREATE TABLE IF NOT EXISTS kv(key TEXT PRIMARY KEY,data TEXT NOT NULL,expires INTEGER);
CREATE TABLE IF NOT EXISTS audit(id INTEGER PRIMARY KEY AUTOINCREMENT,created_at INTEGER NOT NULL,action TEXT NOT NULL,detail TEXT NOT NULL);",
            )?;
                tx.pragma_update(None, "user_version", DATABASE_VERSION)?;
                // Backwards history excludes superseded text snapshots. These small keys
                // bound both the next-turn lookup and the same-message revision lookup.
                tx.execute_batch("CREATE INDEX IF NOT EXISTS events_turns ON events(run_id,id) WHERE type='turn.started';
CREATE INDEX IF NOT EXISTS events_turn_boundaries ON events(run_id,id) WHERE (type IN ('turn.started','turn.completed','turn.failed') OR (type='status' AND json_type(payload,'$.attempt')='true'));
CREATE INDEX IF NOT EXISTS events_user_input ON events(run_id,id) WHERE type='chat.user';
CREATE INDEX IF NOT EXISTS events_messages ON events(run_id,json_extract(payload,'$.item.id'),id) WHERE json_extract(payload,'$.item.type')='agent_message';")?;
                tx.execute_batch(include_str!("schema_v44.sql"))?;
                tx.execute_batch(crate::runs::SCHEMA)?;
                tx.execute_batch(crate::worker::progress::SCHEMA)?;
                tx.execute_batch(crate::accounts::sql::SCHEMA)?;
                tx.execute_batch(crate::projects::SCHEMA)?;
                tx.execute_batch(crate::nodes::inventory::SCHEMA)?;
                tx.execute_batch(crate::nodes::attempts::SCHEMA)?;
                tx.execute_batch(crate::nodes::exclusive_state::SCHEMA)?;
                tx.execute_batch(crate::agents::SCHEMA)?;
                tx.execute_batch(crate::agent_access::SCHEMA)?;
                tx.execute_batch(crate::coding_agent_configuration::SCHEMA)?;
                tx.execute_batch(crate::mcps::sql::SCHEMA)?;
                tx.execute_batch(crate::plugins::instances::SCHEMA)?;
                tx.execute_batch(crate::plugins::state::SCHEMA)?;
                tx.execute_batch(crate::plugins::queues::SCHEMA)?;
                tx.execute_batch(crate::plugins::hooks::SCHEMA)?;
                crate::plugins::registry::initialize(&Db(&tx))?;
                tx.execute_batch(crate::agent_grants::SCHEMA)?;
                tx.execute_batch(crate::plugins::grants::SCHEMA)?;
                tx.execute_batch(crate::rules::SCHEMA)?;
                tx.execute_batch(crate::rules::engine::SCHEMA)?;
                tx.execute_batch(crate::conversation_writers::SCHEMA)?;
                tx.execute_batch(crate::chats::storage::SCHEMA)?;
                tx.execute_batch(crate::chats::question_storage::SCHEMA)?;
                tx.execute_batch(crate::rules::engine::conversations::SCHEMA)?;
                tx.execute_batch(crate::attachments::sql::SCHEMA)?;
                tx.execute_batch(crate::reads::sql::SCHEMA)?;
                tx.execute_batch(crate::artifacts::sql::SCHEMA)?;
                tx.execute_batch(crate::skills::sql::SCHEMA)?;
                tx.execute_batch(crate::waits::sql::SCHEMA)?;
                tx.execute_batch(crate::worker::jobs::SCHEMA)?;
                tx.execute_batch(crate::chats::engine_switch::SCHEMA)?;
                tx.execute_batch(crate::timeline::SCHEMA)?;
                tx.execute_batch(include_str!("schema_v43.sql"))?;
            } else if matches!(version, 39..=43) {
                if version == 39 {
                    tx.execute_batch(include_str!("schema_v40.sql"))?;
                }
                if version <= 40 {
                    tx.execute_batch(include_str!("schema_v41.sql"))?;
                }
                if version <= 41 {
                    tx.execute_batch(include_str!("schema_v42.sql"))?;
                }
                if version <= 42 {
                    tx.execute_batch(include_str!("schema_v43.sql"))?;
                    crate::chats::wait_activity::backfill(&Db(&tx))?;
                }
                tx.execute_batch(include_str!("schema_v44.sql"))?;
                if tx.prepare("PRAGMA foreign_key_check")?.exists([])? {
                    return Err(Error::bad(
                        "Installation database upgrade failed its foreign key check.",
                    ));
                }
                tx.pragma_update(None, "user_version", DATABASE_VERSION)?;
            } else if version != DATABASE_VERSION {
                return Err(Error::bad("Unsupported installation database version."));
            }
            tx.execute_batch(include_str!("wait_history_authority.sql"))?;
            tx.commit()?;
        }
        writer.pragma_update(None, "foreign_keys", true)?;

        // total_changes also counts rows undone by a transition savepoint. Keep
        // their count on this writer connection so committed work alone wakes readers.
        let discarded_changes = Arc::new(AtomicU64::new(0));
        let discarded = discarded_changes.clone();
        writer.create_scalar_function(
            "cairn_discarded_changes",
            1,
            rusqlite::functions::FunctionFlags::SQLITE_UTF8,
            move |context| {
                let rows = context.get::<i64>(0)?;
                let total = discarded.fetch_add(rows as u64, Ordering::Relaxed) + rows as u64;
                Ok(i64::try_from(total).unwrap_or(i64::MAX))
            },
        )?;
        let mut readers = Vec::new();
        for _ in 0..READERS {
            let connection = Connection::open(&file)?;
            connection.busy_timeout(std::time::Duration::from_secs(5))?;
            connection.execute_batch("PRAGMA query_only=ON; PRAGMA foreign_keys=ON;")?;
            connection.set_prepared_statement_cache_capacity(128);
            readers.push(connection);
        }
        Ok(Self(Arc::new(Pool {
            writer: actors(vec![writer], "write"),
            readers: actors(readers, "read"),
            changes: watch::channel(0).0,
            discarded_changes,
        })))
    }

    async fn call<T: Send + 'static>(
        &self,
        tx: &mpsc::Sender<Job>,
        caller: &'static str,
        f: impl FnOnce(&mut Db<'_>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let queued_at = std::time::Instant::now();
        let (reply, rx) = oneshot::channel();
        tx.send(Box::new(move |connection| {
            let cpu = performance::CpuTime::start();
            let started = std::time::Instant::now();
            let result = f(&mut Db(connection));
            let execution = started.elapsed();
            let cpu = cpu.elapsed();
            let failed = result.is_err();
            let abandoned_reply = reply.send(result).is_err();
            performance::Completed {
                caller,
                queue: started.duration_since(queued_at),
                execution,
                cpu,
                failed,
                abandoned_reply,
            }
        }))
        .await
        .map_err(|_| Error::unavailable("Database is closing."))?;
        rx.await
            .map_err(|_| Error::unavailable("Database operation stopped."))?
    }

    pub async fn read<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Db<'_>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.call(&self.0.readers, performance::caller(&f), f).await
    }

    pub(crate) async fn read_snapshot<T: Send + 'static>(
        &self,
        read: impl FnOnce(&Db<'_>) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        self.call(&self.0.readers, performance::caller(&read), move |db| {
            db.snapshot(read)
        })
        .await
    }

    pub fn write<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Db<'_>) -> Result<T> + Send + 'static,
    ) -> impl Future<Output = Result<T>> + Send {
        self.submit_write(f, false)
    }

    pub fn transaction<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Db<'_>) -> Result<T> + Send + 'static,
    ) -> impl Future<Output = Result<T>> + Send {
        self.submit_write(f, true)
    }

    async fn submit_write<T: Send + 'static>(
        &self,
        f: impl FnOnce(&mut Db<'_>) -> Result<T> + Send + 'static,
        transactional: bool,
    ) -> Result<T> {
        let changes = self.0.changes.clone();
        let discarded = self.0.discarded_changes.clone();
        let preparation = crate::plugins::operations::publication_cancellation();
        let caller = performance::caller(&f);

        self.call(&self.0.writer, caller, move |db| {
            if preparation.is_some_and(|token| token.is_cancelled()) {
                return Err(Error::conflict("Preparation was cancelled."));
            }
            let before = db.0.total_changes();
            let discarded_before = discarded.load(Ordering::Relaxed);
            // A failed transaction rolls back. A plain write can fail after a
            // successful commit and must still wake readers in that case.
            let result = if transactional {
                let tx = rusqlite::Transaction::new_unchecked(
                    db.0,
                    rusqlite::TransactionBehavior::Immediate,
                )?;
                let value = f(&mut Db(&tx))?;
                crate::waits::record_changed_dependencies(&Db(&tx))?;
                tx.commit()?;
                Ok(value)
            } else {
                f(db)
            };

            // Notify on the database actor even if the caller was cancelled.
            let rolled_back = discarded
                .load(Ordering::Relaxed)
                .wrapping_sub(discarded_before);
            if db.0.total_changes() - before > rolled_back {
                changes.send_modify(|revision| *revision = revision.wrapping_add(1));
            }
            result
        })
        .await
    }

    pub fn subscribe(&self) -> watch::Receiver<u64> {
        self.0.changes.subscribe()
    }

    /// Counts the commits that changed something, as notified to subscribers.
    pub fn revision(&self) -> u64 {
        *self.0.changes.borrow()
    }

    pub async fn get(&self, kind: &str, id: &str) -> Result<Option<Value>> {
        self.get_as(kind, id).await
    }

    /// Typed variant of [`Store::get`].
    pub async fn get_as<T: DeserializeOwned + Send + 'static>(
        &self,
        kind: &str,
        id: &str,
    ) -> Result<Option<T>> {
        let (kind, id) = (kind.to_owned(), id.to_owned());
        self.read(move |db| db.get_as(&kind, &id)).await
    }

    pub async fn list(&self, kind: &str) -> Result<Vec<Value>> {
        let kind = kind.to_owned();
        self.read(move |db| db.list(&kind)).await
    }

    pub async fn kv(&self, key: &str) -> Result<Option<Value>> {
        self.kv_as(key).await
    }

    /// Typed variant of [`Store::kv`].
    pub async fn kv_as<T: DeserializeOwned + Send + 'static>(
        &self,
        key: &str,
    ) -> Result<Option<T>> {
        let key = key.to_owned();
        self.read(move |db| db.kv_as(&key)).await
    }

    pub async fn set(&self, key: &str, value: Value, expires: Option<i64>) -> Result<()> {
        self.set_as(key, value, expires).await
    }

    /// Typed variant of [`Store::set`].
    pub async fn set_as<T: Serialize + Send + 'static>(
        &self,
        key: &str,
        value: T,
        expires: Option<i64>,
    ) -> Result<()> {
        let key = key.to_owned();
        self.write(move |db| db.set_as(&key, &value, expires)).await
    }

    /// Typed variant of [`Store::keys`].
    pub async fn keys_as<T: DeserializeOwned + Send + 'static>(
        &self,
        prefix: &str,
    ) -> Result<Vec<(String, T)>> {
        let prefix = prefix.to_owned();
        self.read(move |db| db.keys_as(&prefix)).await
    }

    pub async fn delete(&self, key: &str) -> Result<()> {
        let key = key.to_owned();
        self.write(move |db| db.delete(&key)).await
    }

    pub async fn put(&self, kind: &str, value: Value) -> Result<Value> {
        let kind = kind.to_owned();
        self.write(move |db| db.put(&kind, &value)).await
    }

    pub async fn save(&self, kind: &str, value: Value, action: &str) -> Result<Value> {
        let (kind, action) = (kind.to_owned(), action.to_owned());
        self.transaction(move |db| {
            let result = db.put(&kind, &value)?;
            db.audit(&action, &json!({"id": result["id"]}))?;
            Ok(result)
        })
        .await
    }

    pub async fn run(&self, id: &str) -> Result<Value> {
        let id = id.to_owned();
        self.read(move |db| required(db.run(&id)?, "Run not found"))
            .await
    }

    pub async fn event(
        &self,
        id: &str,
        kind: &EventKind,
        text: &str,
        payload: Option<Value>,
    ) -> Result<()> {
        let (id, kind, text) = (id.to_owned(), kind.to_owned(), text.to_owned());
        self.write(move |db| db.event(&id, &kind, &text, payload.as_ref()))
            .await
    }

    pub async fn keys(&self, prefix: &str) -> Result<Vec<(String, Value)>> {
        let prefix = prefix.to_owned();
        self.read(move |db| db.keys(&prefix)).await
    }

    pub async fn audit(&self, action: &str, detail: Value) -> Result<()> {
        let action = action.to_owned();
        self.write(move |db| db.audit(&action, &detail)).await
    }
}

/// Run list projection: drops the heavy snapshot and summary, keeps display names and the
/// explicit coding agent saved in the snapshot.
pub const RUN_SUMMARY: &str = "summary_data";

// Database transactions and statement caches stay on their owning database thread.
pub struct Db<'a>(pub &'a Connection);

impl Db<'_> {
    /// Reuse an outer transaction. Standalone reads on the reader pool drop
    /// the snapshot without committing, just like Store::read_snapshot.
    pub(crate) fn snapshot<T>(&self, read: impl FnOnce(&Db<'_>) -> Result<T>) -> Result<T> {
        if !self.0.is_autocommit() {
            return read(self);
        }
        let tx =
            rusqlite::Transaction::new_unchecked(self.0, rusqlite::TransactionBehavior::Deferred)?;
        read(&Db(&tx))
    }

    pub(crate) fn read_consistent<T>(&self, read: impl FnOnce(&Db<'_>) -> Result<T>) -> Result<T> {
        self.in_transaction(rusqlite::TransactionBehavior::Deferred, read)
    }

    pub(crate) fn write_atomic<T>(&self, write: impl FnOnce(&Db<'_>) -> Result<T>) -> Result<T> {
        self.in_transaction(rusqlite::TransactionBehavior::Immediate, write)
    }

    /// The outer writer publishes wait dependencies once, immediately before commit.
    pub(crate) fn write_tracked<T>(&self, write: impl FnOnce(&Db<'_>) -> Result<T>) -> Result<T> {
        if !self.0.is_autocommit() {
            return write(self);
        }
        self.write_atomic(|db| {
            let value = write(db)?;
            crate::waits::record_changed_dependencies(db)?;
            Ok(value)
        })
    }

    fn in_transaction<T>(
        &self,
        behavior: rusqlite::TransactionBehavior,
        operation: impl FnOnce(&Db<'_>) -> Result<T>,
    ) -> Result<T> {
        if !self.0.is_autocommit() {
            return operation(self);
        }
        let tx = rusqlite::Transaction::new_unchecked(self.0, behavior)?;
        let result = operation(&Db(&tx))?;
        tx.commit()?;
        Ok(result)
    }

    /// SQLite resolves RELEASE and ROLLBACK TO against the innermost matching
    /// savepoint. Reusing the name lets nested commands unwind independently.
    pub(crate) fn savepoint<T>(&self, write: impl FnOnce() -> Result<T>) -> Result<T> {
        let before = self.0.total_changes();
        let discarded_before = self.discarded_changes(0)?;
        self.0.execute_batch("SAVEPOINT cairn_write")?;
        match write() {
            Ok(value) => {
                self.0.execute_batch("RELEASE cairn_write")?;
                Ok(value)
            }
            Err(error) => {
                self.0
                    .execute_batch("ROLLBACK TO cairn_write; RELEASE cairn_write")?;
                // total_changes includes undone writes. An inner rollback may
                // already have accounted for a subset of these rows.
                let nested = self.discarded_changes(0)?.saturating_sub(discarded_before);
                let undone = (self.0.total_changes() - before).saturating_sub(nested);
                if undone > 0 {
                    self.discarded_changes(undone)?;
                }
                Err(error)
            }
        }
    }

    fn discarded_changes(&self, rows: u64) -> Result<u64> {
        // Only the writer actor registers the counter. Standalone connections
        // used by migrations and fixtures have no subscribers.
        let mut statement = match self.0.prepare_cached("SELECT cairn_discarded_changes(?)") {
            Ok(statement) => statement,
            Err(error) => {
                let registered: bool = self.0.query_row(
                    "SELECT EXISTS(SELECT 1 FROM pragma_function_list WHERE name='cairn_discarded_changes')",
                    [],
                    |row| row.get(0),
                )?;
                return if registered { Err(error.into()) } else { Ok(0) };
            }
        };
        let count = statement.query_row([i64::try_from(rows).unwrap_or(i64::MAX)], |row| {
            row.get::<_, i64>(0)
        })?;
        Ok(count as u64)
    }

    /// First column of at most one row, decoded from its JSON text.
    fn json_row<T: DeserializeOwned>(
        &self,
        sql: &str,
        parameters: impl rusqlite::Params,
    ) -> Result<Option<T>> {
        self.0
            .prepare_cached(sql)?
            .query_row(parameters, |row| row.get::<_, String>(0))
            .optional()?
            .map(|data| Ok(serde_json::from_str(&data)?))
            .transpose()
    }

    pub fn json_rows(&self, sql: &str, parameters: impl rusqlite::Params) -> Result<Vec<Value>> {
        self.json_rows_as(sql, parameters)
    }

    /// Typed variant of [`Db::json_rows`].
    pub fn json_rows_as<T: DeserializeOwned>(
        &self,
        sql: &str,
        parameters: impl rusqlite::Params,
    ) -> Result<Vec<T>> {
        let mut stmt = self.0.prepare_cached(sql)?;
        let rows = stmt.query_map(parameters, |row| row.get::<_, String>(0))?;
        rows.map(|r| Ok(serde_json::from_str(&r?)?)).collect()
    }

    pub fn list(&self, kind: &str) -> Result<Vec<Value>> {
        let values = self.json_rows(
            "SELECT data FROM records WHERE kind=? ORDER BY updated_at DESC",
            [kind],
        )?;
        Ok(values)
    }

    pub fn get(&self, kind: &str, id: &str) -> Result<Option<Value>> {
        self.get_as(kind, id)
    }

    /// Typed variant of [`Db::get`].
    pub fn get_as<T: DeserializeOwned>(&self, kind: &str, id: &str) -> Result<Option<T>> {
        self.json_row(
            "SELECT data FROM records WHERE kind=? AND id=?",
            params![kind, id],
        )
    }

    pub fn put(&self, kind: &str, value: &Value) -> Result<Value> {
        if matches!(
            kind,
            "agentAccounts"
                | "chats"
                | "node-attempts"
                | "node-exclusive-requests"
                | "nodes"
                | "projects"
                | "agents"
                | "mcps"
                | "plugin-connections"
                | "plugin-packages"
                | "plugin-requests"
                | "plugin-activity"
                | "plugin-timers"
                | "plugin-events"
                | "plugin-deliveries"
                | "plugin-storage"
                | "plugin-http-receipts"
        ) {
            return Err(Error::bad("Use typed domain commands."));
        }
        self.0
            .prepare_cached(
                "INSERT INTO records VALUES(?,?,?,?)
                 ON CONFLICT(id) DO UPDATE SET data=excluded.data,updated_at=excluded.updated_at",
            )?
            .execute(params![
                value["id"].as_str(),
                kind,
                value.to_string(),
                now()
            ])?;
        Ok(value.clone())
    }

    pub fn remove(&self, kind: &str, id: &str) -> Result<()> {
        self.0
            .prepare_cached("DELETE FROM records WHERE kind=? AND id=?")?
            .execute(params![kind, id])?;
        Ok(())
    }

    pub fn kv(&self, key: &str) -> Result<Option<Value>> {
        self.kv_as(key)
    }

    /// Typed variant of [`Db::kv`].
    pub fn kv_as<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        self.kv_as_at(key, now())
    }

    pub(crate) fn kv_as_at<T: DeserializeOwned>(&self, key: &str, time: i64) -> Result<Option<T>> {
        self.json_row(
            "SELECT data FROM kv WHERE key=? AND (expires IS NULL OR expires>?)",
            params![key, time],
        )
    }

    pub fn set(&self, key: &str, value: &Value, expires: Option<i64>) -> Result<()> {
        self.set_as(key, value, expires)
    }

    /// Typed variant of [`Db::set`].
    pub fn set_as<T: Serialize + ?Sized>(
        &self,
        key: &str,
        value: &T,
        expires: Option<i64>,
    ) -> Result<()> {
        self.0
            .prepare_cached(
                "INSERT INTO kv VALUES(?,?,?)
                 ON CONFLICT(key) DO UPDATE SET data=excluded.data,expires=excluded.expires",
            )?
            .execute(params![key, serde_json::to_string(value)?, expires])?;
        Ok(())
    }

    pub fn delete(&self, key: &str) -> Result<()> {
        self.0
            .prepare_cached("DELETE FROM kv WHERE key=?")?
            .execute([key])?;
        Ok(())
    }

    pub fn keys(&self, prefix: &str) -> Result<Vec<(String, Value)>> {
        self.keys_as(prefix)
    }

    /// Typed variant of [`Db::keys`].
    pub fn keys_as<T: DeserializeOwned>(&self, prefix: &str) -> Result<Vec<(String, T)>> {
        let mut stmt = self.0.prepare_cached(
            "SELECT key,data FROM kv WHERE key>=?1 AND key<?2 AND (expires IS NULL OR expires>?3)",
        )?;
        let rows = stmt.query_map(params![prefix, format!("{prefix}\u{10ffff}"), now()], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        rows.map(|r| {
            let (k, v) = r?;
            Ok((k, serde_json::from_str(&v)?))
        })
        .collect()
    }

    pub fn run(&self, id: &str) -> Result<Option<Value>> {
        self.run_record(id)?
            .map(crate::runs::RunRecord::wire)
            .transpose()
    }

    pub(crate) fn hydrate_run_wakeups(&self, rows: &mut [Value]) -> Result<()> {
        let mut wakeups = self.wakeups(false, None)?;
        for row in rows {
            row["wakeup"] =
                serde_json::to_value(wakeups.remove(crate::validation::text(row, "id")))?;
        }
        Ok(())
    }

    pub fn active(&self) -> Result<Vec<Value>> {
        self.read_consistent(|db| {
            let mut rows = db.json_rows(
                "SELECT data FROM run_views AS runs WHERE status IN ('queued','running','waiting') ORDER BY created_at",
                [],
            )?;
            db.hydrate_run_wakeups(&mut rows)?;
            Ok(rows)
        })
    }

    pub fn runs(
        &self,
        status: Option<&str>,
        task: Option<&str>,
        limit: i64,
        offset: i64,
        full: bool,
    ) -> Result<Vec<Value>> {
        self.read_consistent(|db| {
            let (query, values) = Self::run_query(status, task, limit, offset, full);
            let mut rows = db.json_rows(&query, rusqlite::params_from_iter(values))?;
            db.hydrate_run_wakeups(&mut rows)?;
            Ok(rows)
        })
    }

    pub fn run_page(
        &self,
        status: Option<&str>,
        task: Option<&str>,
        limit: i64,
        offset: i64,
    ) -> Result<Vec<Box<serde_json::value::RawValue>>> {
        self.read_consistent(|db| {
            let (query, values) = Self::run_query(status, task, limit, offset, false);
            let query = query.replacen(
                "SELECT ",
                "SELECT runs.id, json_type(runs.boundary,'$.environmentExpired') IS 'true',",
                1,
            );
            let mut wakeups = db.wakeups(false, None)?;
            let mut statement = db.0.prepare_cached(&query)?;
            statement
                .query_map(rusqlite::params_from_iter(values), |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, bool>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                })?
                .map(|row| {
                    let (id, expired, mut data) = row?;
                    let wakeup = wakeups.remove(&id);
                    if wakeup
                        .as_ref()
                        .is_some_and(|wait| expired || wait.condition.is_some())
                    {
                        let mut run: Value = serde_json::from_str(&data)?;
                        run["wakeup"] = serde_json::to_value(wakeup)?;
                        crate::chats::continuation::project_run_wait(
                            db,
                            &mut run,
                            crate::chats::continuation::RetiredWaitRead::Summary,
                        )?;
                        return Ok(serde_json::value::to_raw_value(&run)?);
                    }
                    // The SQL projection is an object. Append its typed continuation
                    // without decoding/re-encoding the unrelated run boundary.
                    data.pop();
                    data.push_str(",\"wakeup\":");
                    data.push_str(&serde_json::to_string(&wakeup)?);
                    data.push('}');
                    Ok(serde_json::value::RawValue::from_string(data)?)
                })
                .collect()
        })
    }

    fn run_query(
        status: Option<&str>,
        task: Option<&str>,
        limit: i64,
        offset: i64,
        full: bool,
    ) -> (String, Vec<rusqlite::types::Value>) {
        let fields = if full { "data" } else { RUN_SUMMARY };
        let mut filters = vec![
            "NOT EXISTS (
               SELECT 1 FROM conversations c WHERE c.run_id=runs.id AND c.lifecycle<>'active'
             )",
        ];
        let mut values: Vec<rusqlite::types::Value> = Vec::new();
        if let Some(status) = status {
            filters.push("status=?");
            values.push(status.to_owned().into());
        }
        if let Some(task) = task {
            filters.push("chat_id=?");
            values.push(task.to_owned().into());
        }
        values.push(limit.into());
        values.push(offset.into());
        let clause = filters.join(" AND ");
        // Pagination values are already i64. An explicit integer expression
        // prevents SQLite from reparsing the projection for each LIMIT binding.
        (
            format!(
                "SELECT {fields} FROM run_views AS runs WHERE {clause} ORDER BY created_at DESC,id DESC LIMIT CAST(? AS INTEGER) OFFSET CAST(? AS INTEGER)"
            ),
            values,
        )
    }

    pub fn event(
        &self,
        run: &str,
        kind: &EventKind,
        text: &str,
        payload: Option<&Value>,
    ) -> Result<()> {
        self.event_at(run, kind, text, payload, now())
    }

    /// Records an event and applies it to the run's timeline in one savepoint:
    /// a caller that catches a failure never commits half of the event.
    pub(crate) fn event_at(
        &self,
        run: &str,
        kind: &EventKind,
        text: &str,
        payload: Option<&Value>,
        created_at: i64,
    ) -> Result<()> {
        let text = text.chars().take(16000).collect::<String>();
        self.savepoint(|| {
            let provider_end = matches!(kind, EventKind::TurnCompleted | EventKind::TurnFailed);
            let cancelled = *kind == EventKind::Status && text == "cancelled";
            let stopped = if provider_end || cancelled {
                self.run_record(run)?
                    .filter(|record| record.state.cancel_requested_at.is_some())
            } else {
                None
            };
            let stopped_turn = stopped
                .as_ref()
                .filter(|_| cancelled)
                .and_then(|record| record.boundary["chatExecution"]["messageId"].as_str());
            let stop_payload = stopped.as_ref().filter(|_| provider_end).map(|_| {
                let mut payload = payload.cloned().unwrap_or_else(|| json!({}));
                if payload.is_object() {
                    payload["afterStop"] = true.into();
                }
                payload
            });
            let payload = stop_payload.as_ref().or(payload);
            self.0
                .prepare_cached(
                    "INSERT INTO events(run_id,created_at,type,text,payload) VALUES(?,?,?,?,?)",
                )?
                .execute(params![
                    run,
                    created_at,
                    kind.as_str(),
                    text,
                    payload.map(Value::to_string)
                ])?;
            let id = self.0.last_insert_rowid();
            if let Some(turn) = stopped_turn {
                self.0
                    .prepare_cached(
                        "INSERT INTO stopped_turn_events(event_id,turn_id) VALUES(?,?)",
                    )?
                    .execute(params![id, turn])?;
            }
            crate::timeline::record(
                self,
                run,
                crate::timeline::reducer::Event {
                    id,
                    created_at,
                    kind,
                    text: &text,
                    payload,
                },
            )?;
            crate::chats::wait_activity::record(self, run, kind, payload, created_at, id)?;
            Ok(())
        })
    }

    /// Repair completed chats whose answer survived only in the run summary.
    /// Match within the latest user turn so repeated answers in later turns survive.
    pub(crate) fn restore_chat_summaries(&self, run: Option<&str>) -> Result<()> {
        #[derive(serde::Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Summary {
            id: String,
            summary: String,
            finished_at: Option<i64>,
        }
        let mut query = self.0.prepare_cached(
            "SELECT r.id,r.summary,r.finished_at FROM runs r
             WHERE r.status='succeeded'
               AND (?1 IS NULL OR r.id=?1)
               AND NOT EXISTS (
                 SELECT 1 FROM conversations c WHERE c.run_id=r.id AND c.lifecycle!='active'
               )
               AND length(trim(COALESCE(r.summary,''),char(9)||char(10)||char(13)||' '))>0
               AND NOT EXISTS (
                 SELECT 1 FROM events e WHERE e.run_id=r.id
                   AND e.id>COALESCE((SELECT MAX(u.id) FROM events u WHERE u.run_id=r.id AND u.type='chat.user'),0)
                   AND (json_extract(e.payload,'$.item.type')='agent_message'
                     OR (e.type='item.completed' AND json_extract(e.payload,'$.item.type') IS NULL))
                   AND trim(substr(COALESCE(json_extract(e.payload,'$.item.text'),e.text),1,100000),char(9)||char(10)||char(13)||' ')
                     =trim(r.summary,char(9)||char(10)||char(13)||' ')
               )",
        )?;
        let summaries = query
            .query_map([run], |row| {
                Ok(Summary {
                    id: row.get(0)?,
                    summary: row.get(1)?,
                    finished_at: row.get(2)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for Summary {
            id,
            summary,
            finished_at,
        } in summaries
        {
            let finished = finished_at.unwrap_or_else(now);
            let payload = json!({
                "type": "item.completed",
                "item": {
                    "id": format!("recovered-summary:{id}:{finished}"),
                    "type": "agent_message",
                    "phase": "final",
                    "text": summary,
                    "recovered": true,
                },
            });
            self.event_at(
                &id,
                &EventKind::ItemCompleted,
                &summary,
                Some(&payload),
                finished,
            )?;
        }
        Ok(())
    }

    // Stored payloads are already JSON. Validate their bytes without allocating
    // thousands of intermediate object nodes just to serialize them again.
    pub fn event_page(&self, run: &str, after: i64, limit: i64) -> Result<Vec<Event>> {
        self.event_batch(run, after, limit, usize::MAX)
    }

    pub fn event_batch(
        &self,
        run: &str,
        after: i64,
        limit: i64,
        max_bytes: usize,
    ) -> Result<Vec<Event>> {
        // Read the event and all of its current source grants in one snapshot.
        self.snapshot(|db| {
            let sql = "SELECT id,run_id,created_at,type,text,payload,NULL,NULL,NULL FROM events WHERE run_id=? \
            AND id>? ORDER BY id LIMIT ?";
            let mut stmt = db.0.prepare_cached(sql)?;
            let rows = stmt.query_map(params![run, after, limit], event_row)?;
            let mut events =
                within_budget(rows, limit, EventBudget::Raw(max_bytes), false, Reader::RAW)?.0;
            crate::waits::revalidate_wait_events(db, run, &mut events)?;
            Ok(events)
        })
    }

    /// A conversation reader's next live page, with calls summarized. Subagent steps
    /// read here do not count toward the limit; the page keeps each one's latest.
    pub fn ui_event_batch(
        &self,
        run: &str,
        after: i64,
        limit: i64,
        max_bytes: usize,
    ) -> Result<Vec<Event>> {
        let sql = "SELECT id,run_id,created_at,type,text,payload,NULL,json_extract(payload,'$.item.parent_id'),json_extract(payload,'$.item.type') \
            FROM events WHERE run_id=? AND id>? ORDER BY id LIMIT ?";
        let mut stmt = self.0.prepare_cached(sql)?;
        let rows = stmt.query_map(params![run, after, limit * READ_FACTOR], event_row)?;
        let reader = Reader {
            summarize: true,
            user_turns: None,
        };
        let mut events = within_budget(rows, limit, EventBudget::Raw(max_bytes), false, reader)?.0;
        crate::waits::revalidate_wait_events(self, run, &mut events)?;
        Ok(events)
    }

    /// Activity a reader opens: the steps of subagents, or the agent's own events
    /// strictly between two IDs, summarized and in order. Returns the last event
    /// read, which may be a skipped one, and whether more remain.
    pub fn activity_events(
        &self,
        run: &str,
        after: i64,
        before: i64,
        parents: &[String],
    ) -> Result<(Vec<Event>, i64, bool)> {
        let mut parents: Vec<&str> = parents.iter().map(String::as_str).collect();
        parents.sort_unstable();
        parents.dedup();
        let sql = activity_sql(parents.len());
        let mut stmt = self.0.prepare_cached(&sql)?;
        let mut values: Vec<&dyn rusqlite::ToSql> = vec![&run, &after, &before];
        let limit = ACTIVITY_EVENTS + 1;
        values.push(&limit);
        for parent in &parents {
            values.push(parent);
        }
        let mut last = after;
        let mut rows = stmt
            .query_map(values.as_slice(), event_row)?
            .inspect(|row| {
                if let Ok(row) = row {
                    last = row.0;
                }
            });
        let reader = Reader {
            summarize: true,
            user_turns: None,
        };
        let (events, trimmed) = within_budget(
            &mut rows,
            ACTIVITY_EVENTS,
            EventBudget::Raw(HISTORY_PAGE_BYTES),
            false,
            reader,
        )?;
        let next = rows.next().transpose()?;
        drop(rows);
        let more = trimmed || next.is_some();
        // The cursor continues after the last delivered event.
        let last = if more {
            events.last().map_or(after, |event| event.id)
        } else {
            last.max(after)
        };
        let mut events = events;
        crate::waits::revalidate_wait_events(self, run, &mut events)?;
        Ok((events, last, more))
    }

    /// When each of the agent's own calls first appeared in the turn of `first`, up to
    /// `upto`: an opened folded run, whose pages may split a call's snapshots. Item IDs are
    /// unique within a turn.
    pub fn call_starts(
        &self,
        run: &str,
        first: i64,
        upto: i64,
    ) -> Result<std::collections::HashMap<String, i64>> {
        let mut stmt = self.0.prepare_cached(
            "SELECT json_extract(payload,'$.item.id'),MIN(created_at) FROM events
             WHERE run_id=?1 AND id<=?3 AND type IN ('item.started','item.updated')
               AND id>COALESCE((SELECT MAX(t.id) FROM events t WHERE t.run_id=?1 AND t.id<?2
                 AND (t.type IN ('turn.started','turn.completed','turn.failed')
                   OR (t.type='status' AND json_type(t.payload,'$.attempt')='true'))),0)
               AND COALESCE(json_extract(payload,'$.item.parent_id'),'')=''
               AND json_extract(payload,'$.item.id') IS NOT NULL
             GROUP BY 1",
        )?;
        let starts = stmt
            .query_map(params![run, first, upto], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(starts)
    }

    pub fn events_before(&self, run: &str, before: i64) -> Result<(Vec<Event>, bool)> {
        self.events_between(run, 0, before)
    }

    /// The newest page of events between two IDs (both exclusive), in order, without
    /// text snapshots a later snapshot of the same message replaced within its turn.
    /// Also reports whether earlier such events remain above `after`.
    pub fn events_between(&self, run: &str, after: i64, before: i64) -> Result<(Vec<Event>, bool)> {
        let window = self.history_events(
            run,
            after,
            before,
            HISTORY_PAGE_EVENTS,
            EventBudget::Gzip(HISTORY_PAGE_BYTES),
            Reader::RAW,
        )?;
        Ok((window.events, window.more))
    }

    /// A conversation reader's older page, with calls summarized.
    pub fn ui_events_before(&self, run: &str, before: i64) -> Result<SummarizedWindow> {
        let reader = Reader {
            summarize: true,
            user_turns: None,
        };
        self.history_events(
            run,
            0,
            before,
            HISTORY_PAGE_EVENTS,
            EventBudget::Gzip(HISTORY_PAGE_BYTES),
            reader,
        )
    }

    /// SSE is intentionally uncompressed; preserve its small replay window.
    pub fn live_events_between(
        &self,
        run: &str,
        after: i64,
        before: i64,
    ) -> Result<SummarizedWindow> {
        let reader = Reader {
            summarize: true,
            user_turns: None,
        };
        self.history_events(
            run,
            after,
            before,
            100,
            EventBudget::Raw(HISTORY_PAGE_BYTES),
            reader,
        )
    }

    /// The opening window before summarized activity: the newest 100 events whole.
    #[cfg(test)]
    pub(crate) fn raw_live_window(&self, run: &str) -> Result<(Vec<Event>, bool)> {
        let window = self.history_events(
            run,
            0,
            i64::MAX,
            100,
            EventBudget::Raw(HISTORY_PAGE_BYTES),
            Reader::RAW,
        )?;
        Ok((window.events, window.more))
    }

    /// The window a conversation opens on: its latest user turns, within the
    /// uncompressed SSE budget. Summarized calls let it reach further back.
    pub fn live_window(&self, run: &str) -> Result<SummarizedWindow> {
        let reader = Reader {
            summarize: true,
            user_turns: Some(OPENING_USER_TURNS),
        };
        self.history_events(
            run,
            0,
            i64::MAX,
            OPENING_EVENTS,
            EventBudget::Raw(HISTORY_PAGE_BYTES),
            reader,
        )
    }

    fn history_events(
        &self,
        run: &str,
        after: i64,
        before: i64,
        limit: i64,
        budget: EventBudget,
        reader: Reader,
    ) -> Result<SummarizedWindow> {
        self.snapshot(|db| {
            let sql = "SELECT e.id,e.run_id,e.created_at,e.type,e.text,e.payload,
CASE WHEN json_extract(e.payload,'$.item.type')='agent_message'
 AND COALESCE(json_extract(e.payload,'$.item.id'),'')!='' THEN (
 SELECT MIN(a.id) FROM events a WHERE a.run_id=e.run_id AND a.id<=e.id
  AND a.id>COALESCE((SELECT MAX(t.id) FROM events t WHERE t.run_id=e.run_id AND (t.type IN ('turn.started','turn.completed','turn.failed') OR (t.type='status' AND json_type(t.payload,'$.attempt')='true')) AND t.id<e.id),0)
  AND json_extract(a.payload,'$.item.type')='agent_message'
  AND json_extract(a.payload,'$.item.id')=json_extract(e.payload,'$.item.id')
) ELSE NULL END,CASE WHEN ? THEN json_extract(e.payload,'$.item.parent_id') END,
CASE WHEN ? THEN json_extract(e.payload,'$.item.type') END FROM events e
WHERE e.run_id=? AND e.id>? AND e.id<? AND (
 json_extract(e.payload,'$.item.type') IS NOT 'agent_message'
 OR COALESCE(json_extract(e.payload,'$.item.id'),'')=''
 OR NOT EXISTS (
  SELECT 1 FROM events n WHERE n.run_id=e.run_id
   AND json_extract(n.payload,'$.item.type')='agent_message'
   AND json_extract(n.payload,'$.item.id')=json_extract(e.payload,'$.item.id')
   AND n.id>e.id AND n.id<COALESCE((SELECT t.id FROM events t WHERE t.run_id=e.run_id AND (t.type IN ('turn.started','turn.completed','turn.failed') OR (t.type='status' AND json_type(t.payload,'$.attempt')='true')) AND t.id>e.id ORDER BY t.id LIMIT 1),9223372036854775807)
 )) ORDER BY e.id DESC LIMIT ?";
            let mut stmt = db.0.prepare_cached(sql)?;
            let rows_limit = if reader.summarize {
                limit * READ_FACTOR
            } else {
                limit
            };
            let mut rows = stmt.query_map(
                params![
                    reader.summarize,
                    reader.summarize,
                    run,
                    after,
                    before,
                    rows_limit + 1
                ],
                event_row,
            )?;
            let mut read = 0_i64;
            let mut oldest = before;
            let mut counted = (&mut rows).take(rows_limit as usize).inspect(|row| {
                read += 1;
                if let Ok(row) = row {
                    oldest = row.0;
                }
            });
            let (mut events, trimmed) = within_budget(&mut counted, limit, budget, true, reader)?;
            drop(counted);
            // A page cut to its budget continues at its oldest delivered event; only skipped
            // subagent steps let the boundary go below it.
            if trimmed {
                oldest = events.last().map_or(before, |event| event.id);
            }
            // Rows of skipped subagent steps may exhaust the read before the page fills.
            let more = trimmed
                || (reader.summarize && read >= rows_limit)
                || rows.next().transpose()?.is_some();
            events.reverse();
            crate::waits::revalidate_wait_events(db, run, &mut events)?;
            Ok(SummarizedWindow {
                events,
                more,
                oldest,
            })
        })
    }

    pub fn has_run(&self, id: &str) -> Result<bool> {
        Ok(self
            .0
            .prepare_cached("SELECT 1 FROM runs WHERE id=?")?
            .exists([id])?)
    }

    pub fn require_run(&self, id: &str) -> Result<()> {
        if !self.has_run(id)? {
            return Err(Error::not_found("Run not found."));
        }
        Ok(())
    }

    pub fn audit(&self, action: &str, detail: &Value) -> Result<()> {
        self.0
            .prepare_cached("INSERT INTO audit(created_at,action,detail) VALUES(?,?,?)")?
            .execute(params![now(), action, detail.to_string()])?;
        Ok(())
    }
}

/// A backwards page and where its read stopped. Skipped subagent steps leave
/// `oldest` below the page's first event: the next page continues from there.
pub struct SummarizedWindow {
    pub events: Vec<Event>,
    pub more: bool,
    /// The oldest row read, or the upper bound when none was.
    pub oldest: i64,
}

/// The read of opened activity. A subagent's steps are found one parent at a time by the
/// `events_steps` index, which SQLite does not use for an `IN` over the parents and might not
/// choose with table statistics; only their IDs are merged, so a page reads no more rows than
/// it returns.
pub(crate) fn activity_sql(parents: usize) -> String {
    const COLUMNS: &str = "id,run_id,created_at,type,text,payload,NULL,NULL,NULL";
    if parents == 0 {
        return format!(
            "SELECT {COLUMNS} FROM events WHERE run_id=?1 AND id>?2 AND id<?3
               AND COALESCE(json_extract(payload,'$.item.parent_id'),'')=''
             ORDER BY id LIMIT ?4"
        );
    }
    let branches: Vec<String> = (0..parents)
        .map(|index| {
            format!(
                "SELECT * FROM (SELECT id FROM events INDEXED BY events_steps WHERE run_id=?1
                   AND json_extract(payload,'$.item.parent_id')=?{} AND id>?2 AND id<?3
                 ORDER BY id LIMIT ?4)",
                index + 5
            )
        })
        .collect();
    format!(
        "SELECT {COLUMNS} FROM events WHERE id IN ({} ORDER BY 1 LIMIT ?4) ORDER BY id",
        branches.join(" UNION ALL ")
    )
}

/// How a reader receives events. A conversation reader gets calls summarized and,
/// reading backwards, only the latest step of each subagent.
#[derive(Clone, Copy)]
struct Reader {
    summarize: bool,
    /// Stop after this many of the person's messages, reading backwards.
    user_turns: Option<usize>,
}

impl Reader {
    const RAW: Self = Self {
        summarize: false,
        user_turns: None,
    };
}

/// Skipped subagent steps do not count toward a summarized page's limit; at most
/// this many rows per counted event are read.
const READ_FACTOR: i64 = 4;
/// The window a conversation opens on.
const OPENING_EVENTS: i64 = 300;
const OPENING_USER_TURNS: usize = 5;
/// A page of activity a reader opens.
const ACTIVITY_EVENTS: i64 = 500;

/// Gzip-budgeted history windows, with a separate decoded memory ceiling.
const HISTORY_PAGE_EVENTS: i64 = 1000;
const HISTORY_PAGE_BYTES: usize = 256 * 1024;
const HISTORY_PAGE_DECODED_BYTES: usize = 4 * 1024 * 1024;

type EventRow = (
    i64,
    String,
    i64,
    String,
    String,
    Option<String>,
    Option<i64>,
    Option<String>,
    Option<String>,
);

#[derive(Clone, Copy)]
enum EventBudget {
    Raw(usize),
    Gzip(usize),
}

fn event_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<EventRow> {
    Ok((
        r.get(0)?,
        r.get(1)?,
        r.get(2)?,
        r.get(3)?,
        r.get(4)?,
        r.get(5)?,
        r.get(6)?,
        r.get(7)?,
        r.get(8)?,
    ))
}

/// Serialize each candidate once and probe geometrically increasing byte batches.
/// Large/noisy rows stop early instead of reading and compressing 1,000 rows.
/// Backwards reads measure chronological order, as delivered to the clients.
/// Keep one oversized event whole so every cursor can make progress.
fn within_budget(
    rows: impl Iterator<Item = rusqlite::Result<EventRow>>,
    limit: i64,
    budget: EventBudget,
    backwards: bool,
    reader: Reader,
) -> Result<(Vec<Event>, bool)> {
    // Subagents whose latest step or message a backwards page already holds.
    let mut steps = std::collections::HashSet::new();
    let mut counted = 0_i64;
    let mut user_turns = 0_usize;
    let mut events = Vec::new();
    let (max_bytes, compressed) = match budget {
        EventBudget::Raw(bytes) => (bytes, false),
        EventBudget::Gzip(bytes) => (bytes, true),
    };
    let mut bytes = if compressed { 2 } else { 0 };
    let mut trimmed = false;
    let mut encoded = Vec::new();
    let mut next_bytes = max_bytes.saturating_mul(2);
    let mut compressed_bytes = None;
    for row in rows {
        let (id, run, created, kind, text, payload, display_id, parent, item_type) = row?;
        let step = parent.filter(|parent| !parent.is_empty());
        if let Some(parent) = &step
            && backwards
            && reader.summarize
        {
            let message = item_type.as_deref() == Some("subagent_message");
            if !steps.insert((parent.clone(), message)) {
                continue;
            }
        }
        let mut event = Event {
            id,
            run_id: run,
            created_at: created,
            kind: EventKind::from_adapter(&kind),
            text,
            display_id: display_id.filter(|first| *first != id),
            timeline: false,
            payload: payload
                .map(serde_json::value::RawValue::from_string)
                .transpose()?,
        };
        if reader.summarize {
            crate::live::wire::summarize(&mut event);
        }
        if !compressed {
            bytes += event.text.len() + event.payload.as_ref().map_or(0, |p| p.get().len()) + 256;
        }
        if compressed {
            let json = serde_json::to_vec(&event)?;
            let encoded_bytes = json.len() + usize::from(!events.is_empty());
            if !events.is_empty() && bytes + encoded_bytes > HISTORY_PAGE_DECODED_BYTES {
                trimmed = true;
                break;
            }
            bytes += encoded_bytes;
            encoded.push(json);
        }
        let user = event.kind == EventKind::ChatUser;
        events.push(event);
        compressed_bytes = None;
        if step.is_none() || !reader.summarize {
            counted += 1;
        }
        if user {
            user_turns += 1;
        }
        if counted >= limit
            || !compressed && bytes >= max_bytes
            || reader
                .user_turns
                .is_some_and(|turns| backwards && user_turns >= turns)
        {
            break;
        }
        if compressed && bytes >= next_bytes {
            let size = compressed_event_bytes(&encoded, backwards)?;
            compressed_bytes = Some(size);
            if size >= max_bytes {
                break;
            }

            // At least double the input between probes: at most four probes for
            // the 4 MiB ceiling, even if compression ratios vary across rows.
            next_bytes = bytes
                .saturating_mul(max_bytes)
                .div_ceil(size.max(1))
                .max(bytes.saturating_mul(2));
        }
    }

    if compressed && events.len() > 1 {
        let mut size = match compressed_bytes {
            Some(size) => size,
            None => compressed_event_bytes(&encoded, backwards)?,
        };
        // Try two proportional cuts with headroom. Heterogeneous rows need not
        // have proportional sizes, so fall back to one whole event if neither
        // fits. This bounds compression work independently of the event count.
        for _ in 0..2 {
            if size <= max_bytes || events.len() <= 1 {
                break;
            }

            let estimated = events.len().saturating_mul(max_bytes) / size;
            let count = (estimated.saturating_mul(95) / 100).clamp(1, events.len() - 1);
            events.truncate(count);
            encoded.truncate(count);
            trimmed = true;
            size = compressed_event_bytes(&encoded, backwards)?;
        }
        if size > max_bytes && events.len() > 1 {
            events.truncate(1);
            trimmed = true;
        }
    }
    Ok((events, trimmed))
}

#[derive(Default)]
struct CountBytes(usize);

impl std::io::Write for CountBytes {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn compressed_event_bytes(events: &[Vec<u8>], backwards: bool) -> Result<usize> {
    use std::io::Write;

    // Bulk writes avoid invoking the compressor for every JSON token. The
    // serialized candidates are reused by probes and cuts, without re-encoding.
    let mut json = Vec::with_capacity(2 + events.iter().map(|e| e.len() + 1).sum::<usize>());
    json.push(b'[');
    for index in 0..events.len() {
        if index != 0 {
            json.push(b',');
        }
        let event = if backwards {
            &events[events.len() - index - 1]
        } else {
            &events[index]
        };
        json.extend_from_slice(event);
    }
    json.push(b']');

    let mut gzip =
        flate2::write::GzEncoder::new(CountBytes::default(), flate2::Compression::fast());
    gzip.write_all(&json)?;
    Ok(gzip.finish()?.0)
}

/// Shallow merge: every top-level key of `patch` replaces the key in `value`
/// (a `null` is written, nested objects are replaced whole); other keys stay.
pub fn merge(value: &mut Value, patch: &Value) {
    if let (Some(target), Some(patch)) = (value.as_object_mut(), patch.as_object()) {
        target.extend(patch.clone());
    }
}

#[cfg(test)]
mod schema_tests {
    use super::*;
    use crate::agent_fixture::StoreAgentFixture;

    #[tokio::test]
    async fn nested_rollbacks_count_each_row_once_and_preserve_the_outer_commit() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let revision = store.revision();

        store
            .transaction(|db| {
                db.set("kept", &json!(1), None)?;
                let outer = db.savepoint(|| {
                    db.set("outer", &json!(2), None)?;
                    db.savepoint(|| {
                        db.set("inner", &json!(3), None)?;
                        Err::<(), _>(Error::bad("abort inner"))
                    })
                });
                assert!(outer.is_err());
                assert_eq!(db.discarded_changes(0)?, 2);
                assert_eq!(db.kv("kept")?, Some(json!(1)));
                assert_eq!(db.kv("outer")?, None);
                assert_eq!(db.kv("inner")?, None);
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(store.revision(), revision + 1);
    }

    #[tokio::test]
    async fn committed_changes_notify_even_if_a_later_statement_fails() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let revision = store.revision();
        let fail = |db: &mut Db<'_>| {
            db.set("changed", &json!(true), None)?;
            Err::<(), _>(Error::bad("later failure"))
        };

        assert!(store.transaction(fail).await.is_err());
        assert_eq!(store.revision(), revision);
        assert!(store.write(fail).await.is_err());
        assert_eq!(store.revision(), revision + 1);
    }

    #[test]
    fn wal_contention_has_one_timeout_budget_and_can_be_retried_after_release() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("manager.db");
        let mut owner = Connection::open(&file).unwrap();
        owner
            .execute_batch("CREATE TABLE retained(value TEXT); INSERT INTO retained VALUES('original'); PRAGMA user_version=18;")
            .unwrap();
        let transaction = owner
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .unwrap();
        let waiting = Connection::open(&file).unwrap();
        let timeout = Duration::from_millis(50);
        let started = Instant::now();
        let error = enable_wal(&waiting, timeout).unwrap_err();
        assert_eq!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseBusy)
        );
        assert!(started.elapsed() >= timeout);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(
            waiting
                .pragma_query_value::<String, _>(None, "journal_mode", |row| row.get(0))
                .unwrap(),
            "delete"
        );
        assert_eq!(
            waiting
                .pragma_query_value::<i64, _>(None, "user_version", |row| row.get(0))
                .unwrap(),
            18
        );
        assert_eq!(
            waiting
                .query_row("SELECT value FROM retained", [], |row| row
                    .get::<_, String>(0))
                .unwrap(),
            "original"
        );
        transaction.commit().unwrap();
        enable_wal(&waiting, timeout).unwrap();
        assert_eq!(
            waiting
                .pragma_query_value::<String, _>(None, "journal_mode", |row| row.get(0))
                .unwrap(),
            "wal"
        );
        assert_eq!(
            waiting
                .pragma_query_value::<i64, _>(None, "busy_timeout", |row| row.get(0))
                .unwrap(),
            50
        );
    }

    #[test]
    fn wal_initialization_returns_non_busy_errors_without_waiting() {
        let root = tempfile::tempdir().unwrap();
        let mut connection = Connection::open(root.path().join("manager.db")).unwrap();
        connection
            .execute_batch("CREATE TABLE retained(value TEXT);")
            .unwrap();
        let transaction = connection.transaction().unwrap();
        let started = Instant::now();
        let error = enable_wal(&transaction, Duration::from_secs(5)).unwrap_err();
        assert_ne!(
            error.sqlite_error_code(),
            Some(rusqlite::ErrorCode::DatabaseBusy)
        );
        assert!(started.elapsed() < Duration::from_secs(2));
        transaction.rollback().unwrap();
        enable_wal(&connection, Duration::from_secs(5)).unwrap();
    }

    #[tokio::test]
    async fn fresh_node_schema_reopens_without_a_records_mirror() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let node = crate::node_fixture::node(
            json!({ "id": "00000000-0000-4000-8000-000000000099", "name": "Saved VM" }),
        )
        .unwrap();
        store
            .transaction(move |db| db.save_node(&node))
            .await
            .unwrap();
        drop(store);
        let store = Store::open(root.path()).unwrap();
        assert_eq!(store.nodes().await.unwrap()[0].name, "Saved VM");
        assert!(store.list("nodes").await.unwrap().is_empty());
        let connection = Connection::open(root.path().join("manager.db")).unwrap();
        assert_eq!(
            connection
                .query_row("PRAGMA integrity_check", [], |row| row.get::<_, String>(0))
                .unwrap(),
            "ok"
        );
        assert!(
            !connection
                .prepare("PRAGMA foreign_key_check")
                .unwrap()
                .exists([])
                .unwrap()
        );
    }

    #[tokio::test]
    async fn initial_schema_reopens_with_events_and_records_intact() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .put_agent_fixture(
                json!({ "id": "00000000-0000-4000-8000-000000000099", "name": "Agent" }),
            )
            .await
            .unwrap();
        let reopened = Store::open(root.path()).unwrap();
        assert_eq!(
            reopened
                .agent_snapshot("00000000-0000-4000-8000-000000000099")
                .await
                .unwrap()
                .unwrap()["name"],
            "Agent"
        );
        let db = Connection::open(root.path().join("manager.db")).unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
                .unwrap(),
            DATABASE_VERSION
        );
        db.prepare("SELECT payload FROM events").unwrap();
        assert!(!db.table_exists(None, "shared_publications").unwrap());
    }

    #[test]
    fn fresh_databases_index_all_history_turn_boundaries() {
        let root = tempfile::tempdir().unwrap();
        drop(Store::open(root.path()).unwrap());
        let db = Connection::open(root.path().join("manager.db")).unwrap();
        assert_eq!(
            db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
                .unwrap(),
            DATABASE_VERSION
        );
        for direction in ["id>? ORDER BY id", "id<? ORDER BY id DESC"] {
            let sql = format!(
                "EXPLAIN QUERY PLAN SELECT id FROM events WHERE run_id=? AND (type IN ('turn.started','turn.completed','turn.failed') OR (type='status' AND json_type(payload,'$.attempt')='true')) AND {direction} LIMIT 1"
            );
            let plan: String = db
                .query_row(&sql, params!["run", 10], |row| row.get(3))
                .unwrap();
            assert!(plan.contains("events_turn_boundaries"), "{plan}");
        }
    }

    #[tokio::test]
    async fn v42_upgrade_preserves_waits_and_indexes_their_open_tools() {
        use crate::run_fixture::DbRunFixture;
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                db.add_run_fixture(&json!({
                    "id": "run", "taskId": "chat", "status": "running",
                    "chatExecution": { "messageId": "turn", "text": "Finish" },
                }))?;
                db.event(
                    "run",
                    &EventKind::ItemStarted,
                    "",
                    Some(&json!({ "item": { "id": "tool", "type": "command_execution" } })),
                )?;
                db.save_conversation_boundary(&json!({
                    "id": "chat", "runId": "run",
                    "wakeup": {
                        "id": "wait", "messageId": "turn", "reason": "Wait", "seconds": 1,
                        "createdAt": 1, "wakeAt": 1001,
                    },
                }))?;
                db.add_run_fixture(&json!({
                    "id": "masked-run", "taskId": "masked-chat", "status": "running",
                    "chatExecution": { "messageId": "turn", "text": "Finish" },
                }))?;
                db.event(
                    "masked-run",
                    &EventKind::ItemStarted,
                    "",
                    Some(&json!({ "item": { "id": "tool", "type": "[redacted]" } })),
                )?;
                db.save_conversation_boundary(&json!({
                    "id": "masked-chat", "runId": "masked-run",
                    "wakeup": {
                        "id": "masked-wait", "messageId": "turn", "reason": "Wait", "seconds": 1,
                        "createdAt": 1, "wakeAt": 1001,
                    },
                }))?;
                Ok(())
            })
            .await
            .unwrap();
        drop(store);

        let old = Connection::open(root.path().join("manager.db")).unwrap();
        let history_triggers = old
            .prepare("SELECT name FROM sqlite_schema WHERE type='trigger' AND name GLOB 'wait_history_*'")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        for trigger in history_triggers {
            old.execute_batch(&format!("DROP TRIGGER \"{trigger}\""))
                .unwrap();
        }
        old.execute_batch(
            "DROP TABLE wait_turn_items; DROP TABLE wait_turn_activity;
             DROP TABLE wait_observation_sources; DROP TABLE wait_dependency_changes;
             DROP TABLE stopped_turn_events;
             DROP INDEX wait_conditions_target_run; DROP INDEX wait_conditions_target_chat;
             DROP INDEX events_wait_history;
             PRAGMA user_version=42;",
        )
        .unwrap();
        drop(old);
        let upgraded = Store::open(root.path()).unwrap();
        upgraded
            .read(|db| {
                assert_eq!(db.wakeup(true, "chat")?.unwrap().id, "wait");
                assert!(db.0.prepare(
                    "SELECT 1 FROM wait_turn_items WHERE run_id='run' AND item_id='tool' AND open=1",
                )?.exists([])?);
                assert!(db.0.prepare(
                    "SELECT 1 FROM wait_turn_activity WHERE run_id='masked-run' AND tool_structure_lost=1",
                )?.exists([])?);
                assert!(db.0.prepare(
                    "SELECT 1 FROM sqlite_schema WHERE type='table' AND name='wait_dependency_changes'",
                )?.exists([])?);
                assert!(db.0.prepare(
                    "SELECT 1 FROM sqlite_schema WHERE type='trigger' AND name='wait_history_plugin_instances_update'",
                )?.exists([])?);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[test]
    fn run_pagination_reuses_its_plan_and_preserves_integer_boundaries() {
        let root = tempfile::tempdir().unwrap();
        drop(Store::open(root.path()).unwrap());
        let connection = Connection::open(root.path().join("manager.db")).unwrap();
        let db = Db(&connection);
        for (id, created_at) in [("run-a", 1), ("run-b", 2), ("run-c", 3)] {
            let state = serde_json::from_value(json!({
                "id": id, "taskId": "task", "status": "succeeded", "createdAt": created_at,
            }))
            .unwrap();
            db.admit_run(&state, None, &json!({})).unwrap();
        }
        for full in [false, true] {
            for (status, task) in [
                (None, None),
                (Some("succeeded"), None),
                (None, Some("task")),
            ] {
                for (limit, offset, expected) in [
                    (10, 0, "run-c,run-b,run-a"),
                    (-1, 0, "run-c,run-b,run-a"),
                    (0, 0, ""),
                    (1, 1, "run-b"),
                    (i64::MAX, 2, "run-a"),
                    (2, -1, "run-c,run-b"),
                ] {
                    let (query, values) = Db::run_query(status, task, limit, offset, full);
                    let mut statement = connection.prepare_cached(&query).unwrap();
                    let ids = statement
                        .query_map(rusqlite::params_from_iter(values), |row| {
                            row.get::<_, String>(0)
                        })
                        .unwrap()
                        .map(|row| {
                            let row: Value = serde_json::from_str(&row.unwrap()).unwrap();
                            row["id"].as_str().unwrap().to_owned()
                        })
                        .collect::<Vec<_>>();
                    assert_eq!(ids.join(","), expected);
                    assert_eq!(
                        statement.reset_status(rusqlite::StatementStatus::RePrepare),
                        0,
                        "Integer pagination must not recompile the wire projection"
                    );
                }
            }
        }
    }

    #[test]
    fn existing_other_versions_fail_without_changing_the_database() {
        let unsupported_versions = (0..39).chain([DATABASE_VERSION + 1, 99]);
        for version in unsupported_versions {
            let root = tempfile::tempdir().unwrap();
            let db = Connection::open(root.path().join("manager.db")).unwrap();
            db.pragma_update(None, "user_version", version).unwrap();
            let error = Store::open(root.path()).err().unwrap();
            assert_eq!(error.message, "Unsupported installation database version.");
            assert_eq!(
                db.pragma_query_value(None, "user_version", |row| row.get::<_, i64>(0))
                    .unwrap(),
                version
            );
            assert!(!db.table_exists(None, "records").unwrap());
        }
    }

    #[tokio::test]
    async fn a_read_snapshot_cannot_combine_grants_across_a_writer_commit() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                db.set("fixture-first-grant", &json!(true), None)?;
                db.set("fixture-second-grant", &json!(false), None)
            })
            .await
            .unwrap();

        let (first_seen, first_checked) = tokio::sync::oneshot::channel();
        let (writer_finished, resume_read) = std::sync::mpsc::channel();
        let reading_store = store.clone();
        let reading = tokio::spawn(async move {
            reading_store
                .read_snapshot(move |db| {
                    let first = db.kv("fixture-first-grant")?;
                    first_seen.send(()).unwrap();
                    resume_read
                        .recv_timeout(std::time::Duration::from_secs(15))
                        .unwrap();
                    let second = db.kv("fixture-second-grant")?;
                    Ok((first, second))
                })
                .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(15), first_checked)
            .await
            .unwrap()
            .unwrap();
        store
            .transaction(|db| {
                db.set("fixture-first-grant", &json!(false), None)?;
                db.set("fixture-second-grant", &json!(true), None)
            })
            .await
            .unwrap();
        writer_finished.send(()).unwrap();

        assert_eq!(
            reading.await.unwrap().unwrap(),
            (Some(json!(true)), Some(json!(false)))
        );
    }
}

#[cfg(test)]
mod activity_plan_tests {
    use super::*;

    /// Opened subagent steps are found by the index rather than by scanning the run.
    #[test]
    fn subagent_steps_are_read_by_their_index() {
        let root = tempfile::tempdir().unwrap();
        drop(Store::open(root.path()).unwrap());
        let db = Connection::open(root.path().join("manager.db")).unwrap();
        for parents in 1..=3 {
            let plan: Vec<String> = db
                .prepare(&format!("EXPLAIN QUERY PLAN {}", activity_sql(parents)))
                .unwrap()
                .query_map(
                    rusqlite::params_from_iter(
                        ["run", "0", "9", "100"]
                            .into_iter()
                            .chain(std::iter::repeat_n("agent", parents)),
                    ),
                    |row| row.get::<_, String>(3),
                )
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            // Each parent's IDs come from the index; rows are then read by ID only.
            let steps = plan
                .iter()
                .filter(|step| step.contains("events_steps"))
                .count();
            assert_eq!(steps, parents, "{plan:?}");
            assert!(
                plan.iter()
                    .filter(|step| step.contains("SCAN") || step.contains("SEARCH"))
                    .all(|step| step.contains("events_steps")
                        || step.contains("INTEGER PRIMARY KEY")
                        || !step.contains("events")),
                "{plan:?}"
            );
        }
    }

    /// Steps of several parents come back merged in event order, page after page.
    #[test]
    fn steps_of_several_parents_page_in_event_order() {
        let root = tempfile::tempdir().unwrap();
        drop(Store::open(root.path()).unwrap());
        let db = Connection::open(root.path().join("manager.db")).unwrap();
        let state =
            serde_json::from_value(json!({"id": "run", "taskId": "chat", "status": "running"}))
                .unwrap();
        Db(&db).admit_run(&state, None, &json!({})).unwrap();
        for step in 0..1_200 {
            let parent = ["a", "b", "other"][step % 3];
            let event = json!({"type": "item.completed", "item": {
                "id": format!("s{step}"), "parent_id": parent, "type": "command_execution",
            }});
            Db(&db)
                .event("run", &EventKind::ItemCompleted, "", Some(&event))
                .unwrap();
        }
        let parents = ["b".to_owned(), "a".to_owned(), "a".to_owned()];
        let mut after = 0;
        let mut read = Vec::new();
        loop {
            let (events, next, more) = Db(&db)
                .activity_events("run", after, i64::MAX, &parents)
                .unwrap();
            read.extend(events.iter().map(|event| event.id));
            if !more {
                break;
            }
            assert!(next > after);
            after = next;
        }
        assert_eq!(read.len(), 800);
        assert!(read.windows(2).all(|pair| pair[0] < pair[1]));
    }
}
