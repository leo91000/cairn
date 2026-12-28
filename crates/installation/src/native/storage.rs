//! Locks and limits that the connector shares with the native controller.
use crate::error::{Error, Result};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub(crate) const CAPACITY_REFUSAL: &str = "native_ingress_capacity";

pub(crate) fn capacity_refusal() -> Error {
    Error::coded(
        507,
        CAPACITY_REFUSAL,
        "Native ingress exceeds the available physical space or shared allocated budget.",
    )
}

/// Spares are a convenience: together they may take this share of the room
/// left beyond every active grant, and they are the first thing to go.
pub(crate) const ROOM_SHARE: u64 = 4;
pub(crate) const MIB: u64 = 1_048_576;
pub(crate) const SEED_TEMP_PREFIX: &str = ".cairn-seed-";

/// Staging and retirement share the run's lock across the connector and the
/// controller. Acquisition is nonblocking under the node-wide storage gate.
pub(crate) async fn lock_staging(state: &Path, run: &str) -> Result<crate::file_lock::Guard> {
    let path = staging_lock_path(state, run).await?;
    crate::file_lock::exclusive(&path, "Native workspace staging is busy.")
}

/// Connector writers wait before acquiring the node-wide storage gate.
pub(crate) async fn lock_staging_after_release(
    state: &Path,
    run: &str,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<crate::file_lock::Guard> {
    let path = staging_lock_path(state, run).await?;
    crate::file_lock::exclusive_after_release(
        &path,
        "Native staging ownership did not finish before its deadline.",
        stop,
        Duration::from_secs(300),
    )
    .await
}

async fn staging_lock_path(state: &Path, run: &str) -> Result<PathBuf> {
    crate::validation::uuid(run)?;
    let locks = state.join("native-staging-locks");
    crate::skills::private_dir(&locks).await?;
    Ok(locks.join(run))
}

pub(crate) const METADATA_RESERVE: u64 = MIB;

pub(crate) fn available(limit: u64, used: u64) -> u64 {
    limit.saturating_sub(used).saturating_sub(METADATA_RESERVE)
}

/// Controller ownership is already exclusive at startup. Only this process's
/// abandoned artifact copies can be removed; unrelated entries are preserved.
pub(crate) async fn recover_exports(state: &Path) -> Result<()> {
    let exports = state.join("exports");
    crate::skills::private_dir(&exports).await?;
    let mut entries = tokio::fs::read_dir(exports).await?;
    while let Some(entry) = entries.next_entry().await? {
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with("native-artifact-")
            && entry.file_type().await?.is_file()
        {
            tokio::fs::remove_file(entry.path()).await?;
        }
    }
    Ok(())
}

pub(crate) struct StorageGuard {
    _storage: crate::file_lock::Guard,
    _priority: crate::file_lock::Guard,
    _observation: Option<StorageObservation>,
}

pub(crate) struct StorageOwnership {
    _lock: crate::file_lock::Guard,
    _observation: Option<StorageObservation>,
}

struct StorageObservation {
    operation: &'static str,
    id: String,
    acquired: Instant,
    acquired_at_ms: i64,
    wait_ms: u64,
}

impl StorageObservation {
    fn new(operation: &'static str, id: &str, started: Instant) -> Option<Self> {
        if !tracing::level_enabled!(tracing::Level::INFO) {
            return None;
        }

        let acquired = Instant::now();
        let safe_id = if id.len() == 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            id
        } else {
            crate::performance::identity(id)
        };
        Some(Self {
            operation,
            id: safe_id.to_owned(),
            acquired,
            acquired_at_ms: crate::config::now(),
            wait_ms: acquired.duration_since(started).as_millis() as u64,
        })
    }
}

impl Drop for StorageObservation {
    fn drop(&mut self) {
        let operation = self.operation;
        let id = std::mem::take(&mut self.id);
        let acquired_at_ms = self.acquired_at_ms;
        let wait_ms = self.wait_ms;
        let held_ms = self.acquired.elapsed().as_millis() as u64;
        crate::performance::try_record_detached(move |delivery| {
            tracing::info!(
                target: "cairn_performance",
                operation = "native_storage_lock",
                owner = operation,
                id,
                acquired_at_ms,
                wait_ms,
                held_ms,
                dropped_reports_total = delivery.dropped_reports_total,
                "Native storage ownership released"
            );
        });
    }
}

pub(crate) fn try_storage_lock(
    state: &Path,
    operation: &'static str,
    id: &str,
    busy: &'static str,
) -> Result<StorageOwnership> {
    let started = Instant::now();
    let lock = crate::file_lock::exclusive(&state.join("storage.lock"), busy)?;
    Ok(StorageOwnership {
        _lock: lock,
        _observation: StorageObservation::new(operation, id, started),
    })
}

#[cfg(test)]
pub(crate) async fn lock(state: &Path) -> Result<StorageGuard> {
    observed_lock(state, "native_storage_test", "").await
}

pub(crate) async fn observed_lock(
    state: &Path,
    operation: &'static str,
    id: &str,
) -> Result<StorageGuard> {
    let started = Instant::now();
    tokio::time::timeout(Duration::from_secs(300), async {
        // Every foreground waiter holds shared intent, across processes. The
        // warmer probes this lock and cancels its network transfer promptly.
        let priority = loop {
            match crate::file_lock::shared(
                &state.join("storage-foreground.lock"),
                "Storage priority probe in progress.",
            ) {
                Ok(guard) => break guard,
                Err(error) if error.status == 409 => {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                Err(error) => return Err(error),
            }
        };
        loop {
            match crate::file_lock::exclusive(
                &state.join("storage.lock"),
                "Another native storage operation is in progress.",
            ) {
                Ok(owner) => {
                    return Ok(StorageGuard {
                        _storage: owner,
                        _priority: priority,
                        _observation: StorageObservation::new(operation, id, started),
                    });
                }
                Err(error) if error.status == 409 => {
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Err(error) => return Err(error),
            }
        }
    })
    .await
    .map_err(|_| {
        Error::unavailable("Native storage operation did not finish before its deadline.")
    })?
}

#[derive(Clone, Copy, Default, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StagingSample {
    pub available_bytes: u64,
    pub used_bytes: Option<u64>,
    /// By how much the node already exceeds its budget. It has to be freed before
    /// any space becomes available. A controller of an earlier version omits it.
    #[serde(default)]
    pub overrun_bytes: u64,
    /// What the archives may count on beside the pool and the growth that running work
    /// waits for. Their own disk, if it is another one, has no free-space target to keep.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub budget_bytes: Option<u64>,
}

impl StagingSample {
    pub(crate) fn of(available_bytes: u64) -> Self {
        Self {
            available_bytes,
            ..Self::default()
        }
    }

    /// As if `bytes` that the caller already occupies were free.
    pub(crate) fn beside(mut self, bytes: u64) -> Self {
        self.available_bytes = self.available_bytes.saturating_add(bytes);
        self.budget_bytes = self.budget_bytes.map(|budget| budget.saturating_add(bytes));
        self
    }

    /// What the archive cache may count on.
    pub(crate) fn usable(&self) -> crate::project_archives::Usable {
        crate::project_archives::Usable {
            disk: self.available_bytes,
            budget: Some(self.budget_bytes.unwrap_or(self.available_bytes)),
        }
    }

    /// What must be freed before `needed` bytes fit.
    pub(crate) fn lacks(&self, needed: u64) -> u64 {
        match needed.saturating_sub(self.available_bytes) {
            0 => 0,
            missing => missing.saturating_add(self.overrun_bytes),
        }
    }
}

/// Called with the storage lock held, before receiving a temporary seed. A
/// missing or incompatible controller cannot authorize unbounded staging. When
/// `needed` bytes do not fit, background preparation gives its space back first.
pub(crate) async fn staging_sample(needed: u64) -> Result<StagingSample> {
    staging_sample_from(&crate::nodes::local_client()?, "http://localhost", needed).await
}

#[cfg(test)]
pub(crate) async fn staging_budget_from(client: &reqwest::Client, origin: &str) -> Result<u64> {
    Ok(staging_sample_from(client, origin, 0)
        .await?
        .available_bytes)
}

async fn staging_sample_from(
    client: &reqwest::Client,
    origin: &str,
    needed: u64,
) -> Result<StagingSample> {
    let started = std::time::Instant::now();
    let response = client
        .get(format!("{origin}/staging-budget?needed={needed}"))
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|error| {
            tracing::warn!(
                target: "cairn_performance",
                operation = "native_staging_budget",
                elapsed_ms = started.elapsed().as_millis() as u64,
                timeout = error.is_timeout(),
                connect = error.is_connect(),
                "Native staging budget request failed"
            );
            Error::internal(error)
        })?;
    if !response.status().is_success() {
        tracing::warn!(
            target: "cairn_performance",
            operation = "native_staging_budget",
            elapsed_ms = started.elapsed().as_millis() as u64,
            status = response.status().as_u16(),
            "Native staging budget request rejected"
        );
        return Err(Error::unavailable("Native disk budget is unavailable."));
    }
    response.json().await.map_err(Error::internal)
}

const INDEPENDENT_WRITES: &str = "native-independent-storage.lock";
const INDEPENDENT_GENERATION: &str = "native-independent-storage-generation";

/// These writers can consume shared blocks without a manager-side allowance.
/// The guard covers the entire write, including publication of its cache entry.
pub(crate) async fn begin_independent_storage_write(
    state: &Path,
) -> Result<crate::file_lock::Guard> {
    let guard = lock_independent_storage_write(state).await?;
    super::atomic_write(
        &state.join(INDEPENDENT_GENERATION),
        crate::config::id().as_bytes(),
    )
    .await?;
    Ok(guard)
}

pub(crate) async fn lock_independent_storage_write(
    state: &Path,
) -> Result<crate::file_lock::Guard> {
    let path = state.join(INDEPENDENT_WRITES);
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match crate::file_lock::shared(&path, "Native independent storage is being observed.") {
                Err(error) if error.is_conflict() => {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                result => break result,
            }
        }
    })
    .await
    .map_err(|_| Error::unavailable("Native independent storage observation did not finish."))?
}

pub(crate) fn independent_storage_generation(state: &Path) -> Option<String> {
    let _guard = crate::file_lock::exclusive(
        &state.join(INDEPENDENT_WRITES),
        "Native independent storage is busy.",
    )
    .ok()?;
    match std::fs::read_to_string(state.join(INDEPENDENT_GENERATION)) {
        Ok(generation) => crate::validation::uuid(&generation)
            .is_ok()
            .then_some(generation),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(String::new()),
        Err(_) => None,
    }
}
