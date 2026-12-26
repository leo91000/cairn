//! One logical disk pool includes retained conversations, archives and transfer
//! staging. Controller and connector mutations share the same process-safe lock.
#[cfg(not(target_os = "linux"))]
use crate::linux_abi as libc;
use crate::{
    error::{Error, Result},
    nodes::disk_capacity::StagingCommitment,
};
use std::{
    collections::HashMap,
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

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

pub(crate) fn archive_allocation_unit(directory: &Path) -> Result<u64> {
    super::quota::staging_allocation_unit(directory).ok_or_else(super::ingress::capacity_refusal)
}

pub(crate) const METADATA_RESERVE: u64 = MIB;

pub(crate) fn available(limit: u64, used: u64) -> u64 {
    limit.saturating_sub(used).saturating_sub(METADATA_RESERVE)
}

pub(super) fn data_pool_headroom(
    state: &Path,
    fallback: &crate::storage::policy::Policy,
    own_reservation: Option<&Path>,
) -> Result<u64> {
    physical_headroom(
        state,
        &super::workspace::data_root(state),
        fallback,
        own_reservation,
    )
}

pub(super) fn physical_headroom(
    state: &Path,
    filesystem: &Path,
    fallback: &crate::storage::policy::Policy,
    own_reservation: Option<&Path>,
) -> Result<u64> {
    let peers = physical_preparations(state, filesystem, own_reservation)?;
    physical_headroom_after_preparations(state, filesystem, fallback, peers)
}

pub(super) fn physical_headroom_after_preparations(
    state: &Path,
    filesystem: &Path,
    fallback: &crate::storage::policy::Policy,
    peers: u64,
) -> Result<u64> {
    Ok(physical_headroom_and_deficit(state, filesystem, fallback, peers)?.0)
}

pub(super) fn physical_headroom_and_deficit(
    state: &Path,
    filesystem: &Path,
    fallback: &crate::storage::policy::Policy,
    peers: u64,
) -> Result<(u64, u64, u64)> {
    let policy = crate::storage::policy::read_saved(state)?.unwrap_or_else(|| fallback.clone());
    physical_headroom_for_policy(state, filesystem, &policy, peers)
}

pub(super) fn physical_headroom_for_policy(
    state: &Path,
    filesystem: &Path,
    policy: &crate::storage::policy::Policy,
    peers: u64,
) -> Result<(u64, u64, u64)> {
    policy.validate().map_err(Error::bad)?;
    let (total, free) = crate::storage::policy::physical_space(filesystem)?;
    let reserve = physical_reserve(state, filesystem, policy, total);
    let committed = reserve.saturating_add(peers);
    Ok((
        free.saturating_sub(committed),
        committed.saturating_sub(free),
        reserve,
    ))
}

const ACTIVE_ALLOWANCES: &str = "native-active-allowances-only";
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

pub(super) async fn lock_independent_storage_write(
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

pub(super) async fn use_active_allowances(state: &Path) -> Result<()> {
    let runtime = crate::nodes::component_runtime();
    let marker = state.join(ACTIVE_ALLOWANCES);
    if !tokio::fs::read_to_string(&marker)
        .await
        .is_ok_and(|saved| saved == runtime)
    {
        super::atomic_write(&marker, runtime.as_bytes()).await?;
    }
    Ok(())
}

/// Controller staging on the host still uses its configured operating reserve.
pub(super) fn physical_reserve(
    state: &Path,
    filesystem: &Path,
    policy: &crate::storage::policy::Policy,
    total: u64,
) -> u64 {
    if filesystem == super::workspace::data_root(state) && active_allowances_only(state) {
        0
    } else {
        policy.reserve(total)
    }
}

pub(crate) fn active_allowances_only(state: &Path) -> bool {
    // An APFS volume takes its free space from the disk that macOS itself uses.
    // Keep the operating reserve there instead of spending it on allowances.
    if cfg!(target_os = "macos") {
        return false;
    }
    std::fs::read_to_string(state.join(ACTIVE_ALLOWANCES))
        .is_ok_and(|saved| saved == crate::nodes::component_runtime())
}

pub(crate) async fn bytes_if_present(path: &Path) -> Result<u64> {
    if !tokio::fs::try_exists(path).await? {
        return Ok(0);
    }
    super::workspace::bytes(path).await
}

pub(crate) async fn used(data: &Path, state: &Path) -> Result<u64> {
    Ok(committed_usage_async(data, state, None).await?.total)
}

pub(super) async fn committed_usage_async(
    data: &Path,
    state: &Path,
    active: Option<std::sync::Arc<super::capacity::Capacity>>,
) -> Result<Usage> {
    let (data, state) = (data.to_owned(), state.to_owned());
    tokio::task::spawn_blocking(move || committed_usage(&data, &state, active.as_deref()))
        .await
        .map_err(Error::internal)?
}

pub(crate) async fn actual_used(data: &Path, state: &Path) -> Result<u64> {
    let (data, state) = (data.to_owned(), state.to_owned());
    tokio::task::spawn_blocking(move || actual_usage_sync(&data, &state))
        .await
        .map_err(Error::internal)?
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Usage {
    pub total: u64,
    pub dedicated_pool: Option<u64>,
    covered_preparation_bytes: u64,
    pub uncovered_pool_preparations: u64,
}

impl Usage {
    pub(super) fn used_with_uncovered_preparations(self) -> u64 {
        self.total.saturating_sub(self.covered_preparation_bytes)
    }
}

impl From<u64> for Usage {
    fn from(total: u64) -> Self {
        Self {
            total,
            ..Self::default()
        }
    }
}

#[cfg(target_os = "macos")]
pub(super) fn pool_usage(path: &Path) -> Result<u64> {
    super::quota::volume_used(path)
}

#[cfg(not(target_os = "macos"))]
pub(super) fn pool_usage(path: &Path) -> Result<u64> {
    let filesystem = super::workspace::filesystem(path)?;
    Ok(filesystem
        .f_blocks
        .saturating_sub(filesystem.f_bfree)
        .saturating_mul(filesystem.f_frsize))
}

pub(super) fn actual_usage_parts(data: &Path, state: &Path) -> Result<Usage> {
    measure_usage(data, state, false, None, None)
}

pub(super) fn actual_usage_sync(data: &Path, state: &Path) -> Result<u64> {
    actual_usage_parts(data, state).map(|usage| usage.total)
}

/// Admission includes reserved incoming bytes; supervision uses only bytes
/// already materialized, so a copy cannot be charged twice and stop a peer.
pub(crate) fn usage_sync(data: &Path, state: &Path) -> Result<u64> {
    committed_usage(data, state, None).map(|usage| usage.total)
}

pub(super) fn committed_usage(
    data: &Path,
    state: &Path,
    active: Option<&super::capacity::Capacity>,
) -> Result<Usage> {
    measure_usage(data, state, true, None, active)
}

pub(super) fn usage_except(data: &Path, state: &Path, preparation: &Path) -> Result<u64> {
    measure_usage(data, state, true, Some(preparation), None).map(|usage| usage.total)
}

static USAGE_SCANS: AtomicU64 = AtomicU64::new(0);

/// Full usage scans performed by this process, for bootstrap observations.
pub(crate) fn usage_scans() -> u64 {
    USAGE_SCANS.load(Ordering::Relaxed)
}

/// Tests share one process: count scans per controller state as well.
#[cfg(test)]
fn scans_by_state() -> &'static std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, u64>>
{
    static SCANS: std::sync::OnceLock<
        std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, u64>>,
    > = std::sync::OnceLock::new();
    SCANS.get_or_init(Default::default)
}

#[cfg(test)]
pub(crate) fn usage_scans_of(state: &Path) -> u64 {
    scans_by_state()
        .lock()
        .unwrap()
        .get(state)
        .copied()
        .unwrap_or(0)
}

// A receipt and its staged inodes must be inventoried together. After a
// hard-link publication, deleting the tree before the receipt could charge
// both the promise and the cache object. This leaf lock is synchronous on
// both sides. Never hold it across an await or acquire storage underneath it.
struct ReceiptInventory(std::fs::File);

impl ReceiptInventory {
    fn read(state: &Path) -> Result<Option<Self>> {
        let directory = match std::fs::File::open(state.join("native-preparations")) {
            Ok(directory) => directory,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        directory.lock_shared()?;
        Ok(Some(Self(directory)))
    }
}

impl Drop for ReceiptInventory {
    fn drop(&mut self) {
        // Release ownership even if a concurrent fork inherited the descriptor.
        let _ = self.0.unlock();
    }
}

/// Count file-backed staging conservatively and charge retained files
/// by allocated bytes. Mounted views refer to those same blocks and add no charge.
/// Base contents live on the data pool and are counted there; `native-bases`
/// holds only their small control records.
fn measure_usage(
    data: &Path,
    state: &Path,
    include_reservations: bool,
    except: Option<&Path>,
    active: Option<&super::capacity::Capacity>,
) -> Result<Usage> {
    fn size_outside_pool(
        path: &Path,
        physical: bool,
        seen: &mut std::collections::HashSet<(u64, u64)>,
        dedicated_device: Option<u64>,
    ) -> Result<u64> {
        use std::os::unix::fs::MetadataExt;
        match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() => {
                super::workspace::measure_unique(path, physical, seen, dedicated_device)
            }
            Ok(metadata)
                if metadata.is_file()
                    && Some(metadata.dev()) != dedicated_device
                    && seen.insert((metadata.dev(), metadata.ino())) =>
            {
                Ok(if physical {
                    metadata.blocks().saturating_mul(512)
                } else {
                    metadata.len()
                })
            }
            Ok(_) => Ok(0),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
            Err(error) => Err(error.into()),
        }
    }
    use std::os::unix::fs::MetadataExt;
    USAGE_SCANS.fetch_add(1, Ordering::Relaxed);
    #[cfg(test)]
    {
        *scans_by_state()
            .lock()
            .unwrap()
            .entry(state.to_owned())
            .or_default() += 1;
    }
    let pool = work_filesystem(state)?;
    let pool_device = std::fs::metadata(&pool)?.dev();
    let dedicated_device = (pool_device != std::fs::metadata(state)?.dev()).then_some(pool_device);
    let size = |path: &Path, physical, seen: &mut _| {
        size_outside_pool(path, physical, seen, dedicated_device)
    };
    let mut seen = std::collections::HashSet::new();
    let mut used = 0u64;
    let mut dedicated_pool = None;
    let mut commitments = AllowanceCommitments::default();
    // Heartbeats sample unspent claims before actual usage. Once a ZIP
    // earns physical credit it must stay visible somewhere throughout that
    // walk too, even though the walk does not add the reservations.
    let inventory = ReceiptInventory::read(state)?;
    let mut staged_roots = Vec::new();
    if include_reservations && inventory.is_some() {
        for (path, reservation) in preparations(state)? {
            let mut unspent_pool_staging = None;
            let materialized = match &reservation.staging {
                Some(staging) => {
                    staging.validate_location(&data.join("runs"))?;
                    unspent_pool_staging = reservation
                        .physical
                        .as_ref()
                        .filter(|claim| Some(claim.device) == dedicated_device)
                        .map(|claim| claim.remaining);
                    if unspent_pool_staging.is_some() {
                        // On this device the later statvfs includes written
                        // blocks, including non-pathname allocations.
                        0
                    } else if reservation.bytes != 0
                        && let Some(root) = staging.inventory_root()?
                    {
                        // A bounded tree may gain files or move into place
                        // between passes. Count its maximum once and retain
                        // the inode so it cannot be reused under the scan.
                        let pinned = crate::host::open_directory_path(&root)?;
                        let bytes = size(&pinned, false, &mut seen)?;
                        seen.insert((root.metadata()?.dev(), staging.inode));
                        staged_roots.push(root);
                        bytes
                    } else {
                        size(&staging.path, false, &mut seen)?
                    }
                }
                None => 0,
            };
            // Sample commitments before allocated bytes, with the same inode
            // visited at most once by the off-pool inventory.
            let outstanding = if except == Some(path.as_path()) {
                0
            } else {
                unspent_pool_staging
                    .unwrap_or_else(|| reservation.bytes.saturating_sub(materialized))
            };
            if active.is_some() {
                commitments.record(&path, &reservation, outstanding, pool_device);
            }
            used = used
                .saturating_add(materialized)
                .saturating_add(outstanding);
        }
    }
    used = used.saturating_add(size(data, false, &mut seen)?);
    drop(staged_roots);
    drop(inventory);
    for entry in std::fs::read_dir(state)? {
        let entry = entry?;
        let name = entry.file_name();
        if name == "native-data" && dedicated_device.is_some() {
            // The dedicated data filesystem accounts directories, deleted-open
            // inodes and all project payloads without rescanning every file.
            let pool_used = pool_usage(&entry.path())?;
            dedicated_pool = Some(pool_used);
            used = used.saturating_add(pool_used);
        } else if name == "roots" {
            for plan in std::fs::read_dir(entry.path())? {
                let plan = plan?;
                if plan.file_type()?.is_file() {
                    used = used.saturating_add(size(&plan.path(), false, &mut seen)?);
                }
            }
        } else if name == "native" {
            for conversation in std::fs::read_dir(entry.path())? {
                let conversation = conversation?;
                if !conversation.file_type()?.is_dir() {
                    continue;
                }
                // Charge allocated blocks for the control files. The retained
                // working directory is accounted for in the native data pool.
                used = used.saturating_add(size(&conversation.path(), true, &mut seen)?);
            }
        } else if name == "native-preparations" {
            continue;
        } else {
            let physical = name == "native-bases"
                || name == "native-data"
                || super::super::storage::environment::ROOTS
                    .iter()
                    .any(|root| name == *root);
            used = used.saturating_add(size(&entry.path(), physical, &mut seen)?);
        }
    }
    let (covered, pending_pool) = commitments.reconcile(active);
    Ok(Usage {
        total: used,
        dedicated_pool,
        covered_preparation_bytes: covered,
        uncovered_pool_preparations: pending_pool,
    })
}

pub(super) fn work_filesystem(state: &Path) -> Result<PathBuf> {
    let pool = super::workspace::data_root(state);
    if pool.try_exists()? {
        Ok(pool)
    } else {
        Ok(state.to_owned())
    }
}

/// Classify logical and physical receipt amounts in the same inventory used
/// to charge them. A copy can complete and drop its receipt during the scan.
#[derive(Default)]
struct AllowanceCommitments {
    pool: u64,
    owned: std::collections::HashMap<String, (u64, u64)>,
}

impl AllowanceCommitments {
    fn record(&mut self, path: &Path, record: &PreparationRecord, outstanding: u64, device: u64) {
        let Some(claim) = record
            .physical
            .as_ref()
            .filter(|claim| claim.device == device)
        else {
            return;
        };
        self.pool = self.pool.saturating_add(claim.remaining);
        if record.staging.is_some() {
            return;
        }
        let Some(attempt) = record
            .workload_attempt
            .as_deref()
            .or_else(|| path.file_name().and_then(|name| name.to_str()))
        else {
            return;
        };
        let (logical, physical) = self.owned.entry(attempt.to_owned()).or_default();
        *logical = logical.saturating_add(outstanding);
        *physical = physical.saturating_add(claim.remaining);
    }

    fn reconcile(self, active: Option<&super::capacity::Capacity>) -> (u64, u64) {
        let mut covered = 0u64;
        let mut pending_pool = self.pool;
        if let Some(active) = active {
            for (attempt, (logical, physical)) in self.owned {
                if let Some(grant) = active.attempts.get(&attempt) {
                    covered = covered.saturating_add(logical.min(grant.bytes));
                    pending_pool = pending_pool.saturating_sub(physical.min(grant.bytes));
                }
            }
        }
        (covered, pending_pool)
    }
}

/// Incoming bytes remain charged while the copy's physical worker is alive.
pub(crate) struct Preparation {
    path: PathBuf,
    lease: PathBuf,
    _owner: crate::file_lock::Guard,
    linked_publication: Option<ReceiptInventory>,
    pub bytes: u64,
    staging: Option<StagingReceipt>,
}

#[derive(serde::Deserialize, serde::Serialize)]
struct PreparationRecord {
    bytes: u64,
    physical: Option<PhysicalClaim>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    staging: Option<StagingReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    workload_attempt: Option<String>,
}

#[derive(serde::Deserialize, serde::Serialize)]
struct StagingReceipt {
    path: PathBuf,
    filesystem: Vec<u8>,
    inode: u64,
}

impl PreparationRecord {
    /// A matching receipt covers the outstanding commitment and, only while
    /// it identifies the staged tree, the blocks already charged as usage.
    fn staging_coverage(&self, claim: &PhysicalClaim, stage: &StagingReceipt) -> u64 {
        if claim.remaining < self.bytes && stage.owns_path().unwrap_or(false) {
            self.bytes
        } else {
            claim.remaining
        }
    }
}

impl StagingReceipt {
    fn open(&self) -> std::io::Result<std::fs::File> {
        std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(&self.path)
    }

    fn owns(&self, file: &std::fs::File) -> Result<bool> {
        Ok(file.metadata()?.ino() == self.inode
            && super::quota::pool_identity(file)? == self.filesystem)
    }

    fn owns_path(&self) -> Result<bool> {
        match self.open() {
            Ok(file) => self.owns(&file),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error.into()),
        }
    }

    // Initial seed publication renames the tree before syncing the parent.
    // Reconcile that window by the recorded identity, never by name alone.
    fn inventory_root(&self) -> Result<Option<std::fs::File>> {
        use std::os::unix::fs::DirEntryExt;
        match self.open() {
            Ok(root) => return Ok(self.owns(&root)?.then_some(root)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let entries = match std::fs::read_dir(self.path.parent().expect("validated staging parent"))
        {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            let entry = entry?;
            if entry.ino() != self.inode
                || !entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| crate::validation::uuid(name).is_ok())
            {
                continue;
            }
            match std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(entry.path())
            {
                Ok(root) if self.owns(&root)? => return Ok(Some(root)),
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(None)
    }

    fn validate_location(&self, parent: &Path) -> Result<()> {
        if self.path.parent() != Some(parent)
            || !self
                .path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(SEED_TEMP_PREFIX))
        {
            return Err(Error::conflict("Invalid native staging reservation path."));
        }
        Ok(())
    }

    fn remove(&self, parent: &Path) -> Result<()> {
        self.validate_location(parent)?;
        let file = match self.open() {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        if !self.owns(&file)? || std::fs::canonicalize(parent)? != parent {
            return Err(Error::conflict(
                "The native staging tree no longer belongs to its reservation.",
            ));
        }
        super::workspace::require_no_mounts(&self.path)?;
        std::fs::remove_dir_all(&self.path)?;
        std::fs::File::open(parent)?.sync_all()?;
        Ok(())
    }
}

#[derive(serde::Deserialize, serde::Serialize)]
struct PhysicalClaim {
    device: u64,
    remaining: u64,
}

fn read_preparation(text: &str) -> Result<PreparationRecord> {
    if let Ok(bytes) = text.parse::<u64>() {
        return Ok(PreparationRecord {
            bytes,
            physical: None,
            staging: None,
            workload_attempt: None,
        });
    }
    Ok(serde_json::from_str(text)?)
}

pub(super) struct PreparationProgress {
    pub(super) path: PathBuf,
    initial: u64,
}

impl PreparationProgress {
    pub(super) fn credit(&self, consumed: u64) -> Result<()> {
        let mut record = read_preparation(&std::fs::read_to_string(&self.path)?)?;
        let Some(claim) = &mut record.physical else {
            return Ok(());
        };
        let remaining = self.initial.saturating_sub(consumed);
        if remaining >= claim.remaining {
            return Ok(());
        }
        claim.remaining = remaining;
        let mut file = tempfile::NamedTempFile::new_in(self.path.parent().unwrap())?;
        file.write_all(&serde_json::to_vec(&record)?)?;
        // Recovery can use either progress value, but both versions must
        // contain a readable staging identity before the rename can persist.
        if record.staging.is_some() {
            file.as_file().sync_all()?;
        }
        file.persist(&self.path).map_err(|error| error.error)?;
        Ok(())
    }
}

impl Preparation {
    #[cfg(test)]
    pub async fn reserve(state: &Path, attempt: &str, bytes: u64) -> Result<Self> {
        Self::publish(
            state,
            attempt,
            PreparationRecord {
                bytes,
                physical: None,
                staging: None,
                workload_attempt: None,
            },
        )
        .await
    }

    /// Caller serializes reservation publication with the storage pool gate.
    pub(crate) async fn reserve_on(
        state: &Path,
        attempt: &str,
        bytes: u64,
        filesystem: &Path,
    ) -> Result<Self> {
        Self::reserve_target(state, attempt, bytes, filesystem, None, None).await
    }

    /// A work copy takes space inside an already granted project's quota.
    pub(super) async fn reserve_work_copy(
        state: &Path,
        attempt: &str,
        bytes: u64,
        filesystem: &Path,
    ) -> Result<Self> {
        crate::validation::uuid(attempt)?;
        Self::reserve_target(
            state,
            &crate::config::id(),
            bytes,
            filesystem,
            None,
            Some(attempt.to_owned()),
        )
        .await
    }

    pub(crate) async fn reserve_staging(
        state: &Path,
        attempt: &str,
        bytes: u64,
        data: &Path,
        staging: &Path,
        workload_attempt: Option<&str>,
    ) -> Result<Self> {
        Self::reserve_staging_with_credit(state, attempt, bytes, data, staging, workload_attempt, 0)
            .await
    }

    /// The caller has already measured this private directory's allocated
    /// blocks. Keep the logical commitment intact while charging only the
    /// unwritten portion physically from the very first durable receipt.
    pub(crate) async fn reserve_staging_with_credit(
        state: &Path,
        attempt: &str,
        bytes: u64,
        data: &Path,
        staging: &Path,
        workload_attempt: Option<&str>,
        directory_credit: u64,
    ) -> Result<Self> {
        if let Some(attempt) = workload_attempt {
            crate::validation::uuid(attempt)?;
        }
        let file = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(staging)?;
        let receipt = StagingReceipt {
            path: staging.to_owned(),
            filesystem: super::quota::pool_identity(&file)?,
            inode: file.metadata()?.ino(),
        };
        receipt.validate_location(&data.join("runs"))?;
        Self::reserve_target(
            state,
            attempt,
            bytes,
            data,
            Some((receipt, directory_credit)),
            workload_attempt.map(str::to_owned),
        )
        .await
    }

    async fn reserve_target(
        state: &Path,
        attempt: &str,
        bytes: u64,
        filesystem: &Path,
        staging: Option<(StagingReceipt, u64)>,
        workload_attempt: Option<String>,
    ) -> Result<Self> {
        let device = std::fs::metadata(filesystem)?.dev();
        let (staging, remaining) = match staging {
            Some((receipt, credit)) => (
                Some(receipt),
                bytes
                    .checked_sub(credit)
                    .ok_or_else(|| Error::bad("Invalid native staging credit."))?,
            ),
            None => (None, bytes),
        };
        Self::publish(
            state,
            attempt,
            PreparationRecord {
                bytes,
                physical: Some(PhysicalClaim { device, remaining }),
                staging,
                workload_attempt,
            },
        )
        .await
    }

    async fn publish(state: &Path, attempt: &str, record: PreparationRecord) -> Result<Self> {
        crate::validation::uuid(attempt)?;
        let root = state.join("native-preparations");
        crate::skills::private_dir(&root).await?;
        let path = root.join(attempt);
        let lease = root.join(format!("{attempt}.lease"));
        let owner = crate::file_lock::exclusive(&lease, "Native preparation is already reserved.")?;
        if path.try_exists()? {
            return Err(Error::conflict("Native preparation is already reserved."));
        }
        super::atomic_write(&path, &serde_json::to_vec(&record)?).await?;
        Ok(Self {
            path,
            lease,
            _owner: owner,
            linked_publication: None,
            bytes: record.bytes,
            staging: record.staging,
        })
    }

    /// Arm retirement before creating any public links, including when a
    /// subsequent pin or durability barrier fails. Drain scans that may
    /// have started before all private inodes existed. New scans see the
    /// complete staged set and deduplicate any public hard links by inode.
    pub(crate) fn publishing_links(&mut self) -> Result<()> {
        let receipts = self.path.parent().expect("preparation directory");
        let directory = std::fs::File::open(receipts)?;
        directory.lock()?;
        directory.unlock()?;
        self.linked_publication = Some(ReceiptInventory(directory));
        Ok(())
    }

    /// Credit a cumulative, durably published portion of a multi-file copy.
    pub(crate) fn credit_completed(&self, bytes: u64) -> Result<()> {
        PreparationProgress {
            path: self.path.clone(),
            initial: self.bytes,
        }
        .credit(bytes)
    }

    pub(super) fn progress(&self) -> Result<PreparationProgress> {
        let record = read_preparation(&std::fs::read_to_string(&self.path)?)?;
        Ok(PreparationProgress {
            path: self.path.clone(),
            initial: record.physical.map_or(0, |claim| claim.remaining),
        })
    }
}

impl Drop for Preparation {
    fn drop(&mut self) {
        if let Some(inventory) = &self.linked_publication
            && let Err(error) = inventory.0.lock()
        {
            tracing::error!(%error, "Native linked staging cleanup deferred with its reservation");
            return;
        }

        if let Some(staging) = &self.staging
            && let Err(error) = staging.remove(staging.path.parent().expect("owned staging parent"))
        {
            tracing::error!(%error, "Native staging cleanup deferred with its reservation");
            return;
        }
        if let Err(error) = std::fs::remove_file(&self.path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::error!(%error, "Native preparation reservation remains retained");
        }
        if let Err(error) = std::fs::remove_file(&self.lease)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::error!(%error, "Native preparation reservation lease remains retained");
        }
    }
}

pub(super) fn physical_preparations(
    state: &Path,
    filesystem: &Path,
    except: Option<&Path>,
) -> Result<u64> {
    let device = std::fs::metadata(filesystem)?.dev();
    sum_preparations(state, except, |record| {
        record
            .physical
            .filter(|claim| claim.device == device)
            .map_or(0, |claim| claim.remaining)
    })
}

/// Read matching seed receipts from the same inventory used to bound control
/// headroom. The later work-pool observation has its own receipt sample.
pub(super) fn control_preparations(
    state: &Path,
    filesystem: &Path,
) -> Result<(u64, HashMap<String, u64>)> {
    let device = std::fs::metadata(filesystem)?.dev();
    let mut seeds = HashMap::<String, u64>::new();
    let total = sum_preparations(state, None, |record| {
        let Some(claim) = record
            .physical
            .as_ref()
            .filter(|claim| claim.device == device)
        else {
            return 0;
        };
        if let Some(stage) = &record.staging
            && let Some(attempt) = &record.workload_attempt
        {
            let bytes = seeds.entry(attempt.clone()).or_default();
            *bytes = bytes.saturating_add(record.staging_coverage(claim, stage));
        }
        claim.remaining
    })?;
    Ok((total, seeds))
}

#[derive(Default)]
pub(super) struct PreparationClaims {
    pub workloads: HashMap<String, u64>,
    pub staging_attempts: HashMap<String, StagingCommitment>,
    pub pool_staging_bytes: u64,
    pub other_preparation_bytes: u64,
}

pub(super) fn preparation_claims(state: &Path, filesystem: &Path) -> Result<PreparationClaims> {
    let device = std::fs::metadata(filesystem)?.dev();
    let mut totals = PreparationClaims::default();
    for (path, record) in preparations(state)? {
        match &record.physical {
            Some(claim) if let Some(stage) = &record.staging => {
                let shares_pool = claim.device == device;
                let total = if shares_pool {
                    &mut totals.pool_staging_bytes
                } else {
                    &mut totals.other_preparation_bytes
                };
                *total = total.saturating_add(claim.remaining);
                if let Some(attempt) = &record.workload_attempt {
                    totals
                        .staging_attempts
                        .entry(attempt.clone())
                        .or_default()
                        .add(shares_pool, record.staging_coverage(claim, stage));
                }
            }
            Some(claim) if claim.device == device => {
                let attempt = record
                    .workload_attempt
                    .as_deref()
                    .or_else(|| path.file_name().and_then(|name| name.to_str()));
                if let Some(attempt) = attempt {
                    let bytes = totals.workloads.entry(attempt.to_owned()).or_default();
                    *bytes = bytes.saturating_add(claim.remaining);
                }
            }
            Some(claim) => {
                totals.other_preparation_bytes = totals
                    .other_preparation_bytes
                    .saturating_add(claim.remaining);
            }
            None => {
                totals.other_preparation_bytes =
                    totals.other_preparation_bytes.saturating_add(record.bytes);
            }
        }
    }
    Ok(totals)
}

/// A bounded seed may have materialized data since its last receipt update.
/// Use only exclusive, already allocated bytes from the recorded inode.
pub(super) fn reconciled_physical_preparations(
    state: &Path,
    filesystem: &Path,
    except: Option<&Path>,
) -> Result<u64> {
    let device = std::fs::metadata(filesystem)?.dev();
    let mut bytes = 0_u64;
    for (path, record) in preparations(state)? {
        if except == Some(path.as_path()) {
            continue;
        }
        let Some(claim) = record.physical.filter(|claim| claim.device == device) else {
            continue;
        };
        let remaining = if let Some(staged) = record.staging
            && staged.owns_path()?
        {
            claim.remaining.min(
                record
                    .bytes
                    .saturating_sub(super::workspace::credit_bytes(&staged.path)?),
            )
        } else {
            claim.remaining
        };
        bytes = bytes.saturating_add(remaining);
    }
    Ok(bytes)
}

#[cfg(test)]
fn preparation_bytes(state: &Path) -> Result<u64> {
    sum_preparations(state, None, |record| record.bytes)
}

fn sum_preparations(
    state: &Path,
    except: Option<&Path>,
    mut bytes_for: impl FnMut(PreparationRecord) -> u64,
) -> Result<u64> {
    Ok(preparations(state)?
        .into_iter()
        .filter(|(path, _)| except != Some(path.as_path()))
        .fold(0u64, |bytes, (_, record)| {
            bytes.saturating_add(bytes_for(record))
        }))
}

fn preparations(state: &Path) -> Result<Vec<(PathBuf, PreparationRecord)>> {
    let entries = match std::fs::read_dir(state.join("native-preparations")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut records = Vec::new();
    for entry in entries {
        let entry = entry?;
        if !entry
            .file_name()
            .to_str()
            .is_some_and(|name| crate::validation::uuid(name).is_ok())
        {
            continue;
        }
        match entry.file_type() {
            Ok(kind) if kind.is_file() => {}
            Ok(_) => return Err(Error::conflict("Invalid native preparation reservation.")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        }
        let path = entry.path();
        match std::fs::read_to_string(&path) {
            Ok(amount) => records.push((path, read_preparation(&amount)?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(records)
}

pub(super) fn recover_preparations(
    data: &Path,
    state: &Path,
    pending: &std::collections::HashMap<String, String>,
) -> Result<()> {
    let root = state.join("native-preparations");
    let entries = match std::fs::read_dir(&root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(attempt) = name.to_str() else {
            continue;
        };
        let attempt = attempt.strip_suffix(".lease").unwrap_or(attempt);
        if crate::validation::uuid(attempt).is_err() {
            continue;
        }
        if pending.values().any(|id| id == attempt) {
            continue;
        }
        let lease = root.join(format!("{attempt}.lease"));
        let _owner = match crate::file_lock::exclusive(&lease, "Native preparation is active.") {
            Ok(owner) => owner,
            Err(error) if error.is_conflict() => continue,
            Err(error) => return Err(error),
        };
        let receipt = root.join(attempt);
        match std::fs::read_to_string(&receipt) {
            Ok(bytes) => {
                if let Some(staging) = read_preparation(&bytes)?.staging {
                    let parent = data.join("runs");
                    staging.remove(&parent)?;
                    match std::fs::File::open(&parent) {
                        Ok(directory) => directory.sync_all()?,
                        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                        Err(error) => return Err(error.into()),
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        for path in [receipt, lease] {
            match std::fs::remove_file(path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    std::fs::File::open(root)?.sync_all()?;
    Ok(())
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
pub(super) async fn staging_budget_from(client: &reqwest::Client, origin: &str) -> Result<u64> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_control_files_are_charged_by_allocated_blocks() {
        use std::os::unix::fs::MetadataExt;

        let root = tempfile::tempdir().unwrap();
        let state = root.path();
        let control = state.join("native").join(crate::config::id());
        std::fs::create_dir_all(&control).unwrap();
        let marker = control.join("block-initialized");
        std::fs::write(&marker, b"1").unwrap();

        let allocated = std::fs::metadata(marker).unwrap().blocks() * 512;
        assert_eq!(
            actual_usage_sync(&state.join("manager-data"), state).unwrap(),
            allocated
        );
    }

    #[tokio::test]
    async fn independent_storage_observation_requires_a_quiescent_generation() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path();
        let initial = independent_storage_generation(state).unwrap();
        let writing = begin_independent_storage_write(state).await.unwrap();
        assert!(independent_storage_generation(state).is_none());
        let another_writer = begin_independent_storage_write(state).await.unwrap();
        drop(writing);
        assert!(independent_storage_generation(state).is_none());
        drop(another_writer);
        let first = independent_storage_generation(state).unwrap();
        assert_ne!(first, initial);
        assert_eq!(
            independent_storage_generation(state).as_deref(),
            Some(first.as_str())
        );
        drop(begin_independent_storage_write(state).await.unwrap());
        assert_ne!(
            independent_storage_generation(state).as_deref(),
            Some(first.as_str())
        );
    }

    #[tokio::test]
    async fn project_ingress_is_attributed_to_the_workload_instead_of_its_receipt_id() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path();
        let attempt = crate::config::id();
        let unrelated = crate::config::id();
        let _startup = Preparation::reserve_on(state, &attempt, MIB, state)
            .await
            .unwrap();
        let _copy = Preparation::reserve_work_copy(state, &attempt, 5 * MIB, state)
            .await
            .unwrap();
        let _independent = Preparation::reserve_on(state, &unrelated, 3 * MIB, state)
            .await
            .unwrap();
        let staging = state.join("runs/.cairn-seed-owned");
        std::fs::create_dir_all(&staging).unwrap();
        let seed = Preparation::reserve_staging(
            state,
            &crate::config::id(),
            4 * MIB,
            state,
            &staging,
            Some(&attempt),
        )
        .await
        .unwrap();
        let totals = preparation_claims(state, state).unwrap();
        assert_eq!(totals.workloads.len(), 2);
        assert_eq!(totals.workloads[&attempt], 6 * MIB);
        assert_eq!(totals.workloads[&unrelated], 3 * MIB);
        assert_eq!(
            (totals.pool_staging_bytes, totals.other_preparation_bytes),
            (4 * MIB, 0)
        );
        assert_eq!(totals.staging_attempts[&attempt].pool_bytes, 4 * MIB);
        let (physical, seeds) = control_preparations(state, state).unwrap();
        assert_eq!(physical, 13 * MIB);
        assert_eq!(seeds[&attempt], 4 * MIB);

        let mut materialized = std::fs::File::create(staging.join("written")).unwrap();
        materialized
            .write_all(&vec![12u8; 2 * MIB as usize])
            .unwrap();
        materialized.sync_all().unwrap();
        seed.progress().unwrap().credit(2 * MIB).unwrap();
        let totals = preparation_claims(state, state).unwrap();
        assert_eq!(totals.pool_staging_bytes, 2 * MIB);
        assert_eq!(totals.staging_attempts[&attempt].pool_bytes, 4 * MIB);
        let (physical, seeds) = control_preparations(state, state).unwrap();
        assert_eq!(physical, 11 * MIB);
        assert_eq!(seeds[&attempt], 4 * MIB);

        let prior = staging.with_extension("moved");
        std::fs::rename(&staging, &prior).unwrap();
        std::fs::create_dir(&staging).unwrap();
        let (_, seeds) = control_preparations(state, state).unwrap();
        assert_eq!(seeds[&attempt], 2 * MIB);
        std::fs::remove_dir(&staging).unwrap();
        std::fs::rename(prior, staging).unwrap();
    }

    #[tokio::test]
    async fn archive_download_batch_reserves_its_unwritten_bytes() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path();
        let id = crate::config::id();
        let reservation = Preparation::reserve_on(state, &id, 10 * MIB, state)
            .await
            .unwrap();
        assert_eq!(
            preparation_claims(state, state).unwrap().workloads[&id],
            10 * MIB
        );
        reservation.credit_completed(6 * MIB).unwrap();
        assert_eq!(
            preparation_claims(state, state).unwrap().workloads[&id],
            4 * MIB
        );
        let (physical, matching_seeds) = control_preparations(state, state).unwrap();
        assert_eq!(physical, 4 * MIB);
        assert!(
            matching_seeds.is_empty(),
            "an archive does not cover a staged seed"
        );
        drop(reservation);
        assert!(
            preparation_claims(state, state)
                .unwrap()
                .workloads
                .is_empty()
        );
    }

    #[tokio::test]
    async fn bounded_stage_is_counted_once_across_growth_and_seed_rename() -> Result<()> {
        let root = tempfile::tempdir()?;
        let data = root.path().join("data");
        let state = root.path().join("state");
        let stage = data.join("runs/.cairn-seed-private");
        std::fs::create_dir_all(&stage)?;
        std::fs::create_dir(&state)?;
        let seed =
            Preparation::reserve_staging(&state, &crate::config::id(), MIB, &data, &stage, None)
                .await?;
        let peer = Preparation::reserve_on(&state, &crate::config::id(), MIB, &data).await?;
        let receipt = seed.staging.as_ref().unwrap();
        let tree = receipt.inventory_root()?.unwrap();
        let mut seen = std::collections::HashSet::from([(tree.metadata()?.dev(), receipt.inode)]);
        std::fs::write(stage.join("late"), b"new file after receipt scan")?;
        std::fs::write(data.join("unrelated"), b"peer")?;
        assert_eq!(
            super::super::workspace::measure_unique(&data, false, &mut seen, None)?,
            4
        );

        let published = data.join("runs").join(crate::config::id());
        std::fs::rename(&stage, &published)?;
        assert_eq!(usage_except(&data, &state, &peer.path)?, MIB + 4);
        std::fs::File::create(published.join("larger"))?.set_len(2 * MIB)?;
        assert!(usage_except(&data, &state, &peer.path)? > 2 * MIB);
        Ok(())
    }

    #[tokio::test]
    async fn archive_progress_replacements_retain_the_recovery_identity() -> Result<()> {
        let root = tempfile::tempdir()?;
        let data = root.path().join("data");
        let state = root.path().join("state");
        let stage = data.join("runs/.cairn-seed-private");
        std::fs::create_dir_all(&stage)?;
        std::fs::create_dir(&state)?;
        let claim = Preparation::reserve_staging_with_credit(
            &state,
            &crate::config::id(),
            12288,
            &data,
            &stage,
            None,
            4096,
        )
        .await?;
        assert_eq!(physical_preparations(&state, &data, None)?, 8192);
        std::fs::write(stage.join("object"), [1; 2048])?;
        claim.credit_completed(4096 + 2048)?;
        let updated = read_preparation(&std::fs::read_to_string(&claim.path)?)?;
        assert_eq!(updated.bytes, 12288);
        assert_eq!(updated.physical.unwrap().remaining, 6144);
        assert!(updated.staging.unwrap().owns_path()?);
        Ok(())
    }

    #[tokio::test]
    async fn linked_archive_retirement_cannot_double_charge_a_peer_refresh() -> Result<()> {
        let root = tempfile::tempdir()?;
        let data = root.path().join("data");
        let state = root.path().join("state");
        let stage = data.join("runs/.cairn-seed-archive");
        std::fs::create_dir_all(&stage)?;
        std::fs::create_dir(&state)?;
        let mut archive =
            Preparation::reserve_staging(&state, &crate::config::id(), MIB, &data, &stage, None)
                .await?;
        let peer = Preparation::reserve_on(&state, &crate::config::id(), MIB, &data).await?;
        std::fs::write(stage.join("object"), b"zip")?;
        archive.publishing_links()?;
        std::fs::hard_link(stage.join("object"), data.join("cache"))?;
        assert_eq!(usage_except(&data, &state, &peer.path)?, MIB);

        let inventory = ReceiptInventory::read(&state)?.unwrap();
        let (started, waiting) = std::sync::mpsc::channel();
        let (done, retired) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            started.send(()).unwrap();
            drop(archive);
            done.send(()).unwrap();
        });
        waiting.recv().unwrap();
        let blocked = retired.recv_timeout(Duration::from_millis(100)).is_err();
        let present = stage.join("object").exists();
        drop(inventory);
        thread.join().unwrap();
        assert!(blocked && present);
        assert_eq!(usage_except(&data, &state, &peer.path)?, 3);
        Ok(())
    }

    #[test]
    fn actual_usage_waits_for_linked_archive_retirement() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let state = root.path().join("state");
        let receipts = state.join("native-preparations");
        std::fs::create_dir_all(&receipts).unwrap();
        std::fs::create_dir(&data).unwrap();
        let private = data.join("partial");
        std::fs::write(&private, b"zip").unwrap();
        std::fs::hard_link(&private, data.join("cache")).unwrap();
        let exclusive = std::fs::File::open(receipts).unwrap();
        exclusive.lock().unwrap();
        let (started, waiting) = std::sync::mpsc::channel();
        let (done, measured) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            started.send(()).unwrap();
            done.send(actual_usage_sync(&data, &state).unwrap())
                .unwrap();
        });
        waiting.recv().unwrap();
        let blocked = measured.recv_timeout(Duration::from_millis(100)).is_err();
        std::fs::remove_file(private).unwrap();
        exclusive.unlock().unwrap();
        thread.join().unwrap();
        assert!(blocked);
        assert_eq!(measured.recv().unwrap(), 3);
    }

    #[tokio::test]
    async fn recovery_removes_only_the_recorded_unpublished_seed_inode() {
        let data = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let runs = data.path().join("runs");
        let receipts = state.path().join("native-preparations");
        std::fs::create_dir(&runs).unwrap();
        std::fs::create_dir(&receipts).unwrap();
        let cache = data.path().join("archive.zip");
        let mut published = None;
        for (bytes, should_publish) in [(0, false), (0, true), (MIB, false), (MIB, true)] {
            let temp = tempfile::Builder::new()
                .prefix(SEED_TEMP_PREFIX)
                .tempdir_in(&runs)
                .unwrap()
                .keep();
            std::fs::write(temp.join("seed"), b"staging data").unwrap();
            let metadata = temp.metadata().unwrap();
            let record = PreparationRecord {
                bytes,
                physical: None,
                staging: Some(StagingReceipt {
                    path: temp.clone(),
                    filesystem: crate::native::quota::pool_identity(
                        &std::fs::File::open(&temp).unwrap(),
                    )
                    .unwrap(),
                    inode: metadata.ino(),
                }),
                workload_attempt: None,
            };
            std::fs::write(
                receipts.join(crate::config::id()),
                serde_json::to_vec(&record).unwrap(),
            )
            .unwrap();
            if bytes > 0 && !should_publish {
                // A crash after linking a verified archive must only retire
                // the private name. The published inode remains available.
                std::fs::hard_link(temp.join("seed"), &cache).unwrap();
            }
            if should_publish {
                let target = runs.join(crate::config::id());
                std::fs::rename(&temp, &target).unwrap();
                published = Some(target);
            }
            recover_preparations(data.path(), state.path(), &std::collections::HashMap::new())
                .unwrap();
            assert!(!temp.exists());
            assert_eq!(std::fs::read_dir(&receipts).unwrap().count(), 0);
        }
        assert_eq!(std::fs::read(cache).unwrap(), b"staging data");
        assert_eq!(
            std::fs::read(published.unwrap().join("seed")).unwrap(),
            b"staging data"
        );
    }

    #[tokio::test]
    async fn physical_claims_charge_only_unspent_capacity_on_the_same_filesystem() {
        let state = tempfile::tempdir().unwrap();
        let path = state.path();
        let first = Preparation::reserve_on(path, &crate::config::id(), 40 * MIB, path)
            .await
            .unwrap();
        let second = Preparation::reserve_on(path, &crate::config::id(), 40 * MIB, path)
            .await
            .unwrap();
        let foreign = Preparation::publish(
            path,
            &crate::config::id(),
            PreparationRecord {
                bytes: 40 * MIB,
                physical: Some(PhysicalClaim {
                    device: std::fs::metadata(path).unwrap().dev().wrapping_add(1),
                    remaining: 40 * MIB,
                }),
                staging: None,
                workload_attempt: None,
            },
        )
        .await
        .unwrap();

        let writer = first.progress().unwrap();
        assert_eq!(
            physical_preparations(path, path, Some(&writer.path)).unwrap(),
            40 * MIB
        );
        second.progress().unwrap().credit(25 * MIB).unwrap();
        writer.credit(25 * MIB).unwrap();
        assert_eq!(
            physical_preparations(path, path, Some(&writer.path)).unwrap(),
            15 * MIB
        );
        assert_eq!(physical_preparations(path, path, None).unwrap(), 30 * MIB);
        assert_eq!(preparation_bytes(path).unwrap(), 120 * MIB);
        drop((first, second, foreign));
    }

    #[tokio::test]
    async fn recovery_keeps_another_process_staging_reservation_until_its_lease_settles() {
        let state = tempfile::tempdir().unwrap();
        let attempt = crate::config::id();
        let protected = Preparation::reserve(state.path(), &attempt, 42)
            .await
            .unwrap();
        let stale = crate::config::id();
        std::fs::write(state.path().join("native-preparations").join(&stale), b"10").unwrap();

        recover_preparations(
            state.path(),
            state.path(),
            &std::collections::HashMap::new(),
        )
        .unwrap();
        assert_eq!(preparation_bytes(state.path()).unwrap(), 42);
        drop(protected);
        assert_eq!(preparation_bytes(state.path()).unwrap(), 0);
    }

    #[test]
    fn sparse_temporary_holes_never_reduce_future_host_space_promises() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("sparse");
        let file = std::fs::File::create(&path).unwrap();
        file.set_len(16 * MIB).unwrap();
        file.sync_all().unwrap();
        assert_eq!(
            super::super::workspace::credit_bytes(root.path()).unwrap(),
            0
        );
        std::fs::write(&path, vec![1; MIB as usize]).unwrap();
        std::fs::File::open(&path).unwrap().sync_all().unwrap();
        assert!(super::super::workspace::credit_bytes(root.path()).unwrap() > 0);
        std::fs::hard_link(&path, root.path().join("shared")).unwrap();
        assert_eq!(
            super::super::workspace::credit_bytes(root.path()).unwrap(),
            0
        );
    }

    #[test]
    fn archive_cache_and_conversation_pins_are_charged_once_per_inode() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let state = root.path().join("state");
        std::fs::create_dir_all(data.join("project-archives")).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        let archive = data.join("project-archives/seed.zip");
        std::fs::write(&archive, vec![1; 4096]).unwrap();
        for index in 0..4 {
            let run = data
                .join("runs")
                .join(index.to_string())
                .join("project-archives");
            std::fs::create_dir_all(&run).unwrap();
            std::fs::hard_link(&archive, run.join("seed.zip")).unwrap();
        }
        assert_eq!(usage_sync(&data, &state).unwrap(), 4096);
        std::fs::remove_file(archive).unwrap();
        assert_eq!(usage_sync(&data, &state).unwrap(), 4096);
    }

    #[tokio::test]
    async fn releasing_reservations_does_not_fail_unrelated_usage_inventory() {
        let state = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let (started, wait) = std::sync::mpsc::channel();
        let path = state.path().to_owned();
        let worker = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            runtime.block_on(async move {
                let _ = started.send(());
                for _ in 0..500 {
                    let reservation = Preparation::reserve(&path, &crate::config::id(), 4096)
                        .await
                        .unwrap();
                    drop(reservation);
                }
            });
        });
        wait.recv().unwrap();
        for _ in 0..500 {
            usage_sync(data.path(), state.path()).unwrap();
        }
        worker.join().unwrap();
    }

    #[tokio::test]
    async fn materialized_copy_is_not_charged_against_its_incoming_reservation() {
        let state = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let baseline = std::fs::File::create(data.path().join("existing")).unwrap();
        baseline.set_len(700 * MIB).unwrap();
        let reservation = Preparation::reserve(state.path(), &crate::config::id(), 323 * MIB)
            .await
            .unwrap();
        let copied = std::fs::File::create(data.path().join("copied")).unwrap();
        copied.set_len(10 * MIB).unwrap();
        assert_eq!(
            actual_used(data.path(), state.path()).await.unwrap(),
            710 * MIB
        );
        assert!(used(data.path(), state.path()).await.unwrap() > 1024 * MIB);
        assert_eq!(
            available(1024 * MIB, used(data.path(), state.path()).await.unwrap()),
            0
        );
        drop(reservation);
        assert_eq!(used(data.path(), state.path()).await.unwrap(), 710 * MIB);
    }

    #[tokio::test]
    async fn simultaneous_preparations_charge_incoming_bytes_until_their_copy_finishes() {
        let state = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let first = Preparation::reserve(state.path(), &crate::config::id(), 700 * MIB)
            .await
            .unwrap();
        let charged = used(data.path(), state.path()).await.unwrap();
        assert!(charged >= 700 * MIB);
        assert!(available(1024 * MIB, charged) < 700 * MIB);
        drop(first);
        assert!(used(data.path(), state.path()).await.unwrap() < MIB);
    }

    #[tokio::test]
    async fn concurrent_conversation_transfers_share_one_retained_disk_pool() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let state = root.path().join("state");
        let source = root.path().join("remote-source");
        for directory in [&data, &state, &source] {
            crate::skills::private_dir(directory).await.unwrap();
        }
        tokio::fs::File::create(source.join("model"))
            .await
            .unwrap()
            .set_len(20 * MIB)
            .await
            .unwrap();
        let mut transfers = Vec::new();
        for index in 0..2 {
            let (data, state, source) = (data.clone(), state.clone(), source.clone());
            transfers.push(tokio::spawn(async move {
                let _owner = lock(&state).await.unwrap();
                let remaining = available(32 * MIB, used(&data, &state).await.unwrap());
                let receiving = tempfile::tempdir_in(&data).unwrap();
                let copied =
                    crate::native::workspace::copy(&source, receiving.path(), remaining).await;
                if copied.is_ok() {
                    tokio::fs::rename(receiving.path(), data.join(format!("conversation-{index}")))
                        .await
                        .unwrap();
                }
                copied
            }));
        }
        let mut completed = 0;
        for transfer in transfers {
            completed += usize::from(transfer.await.unwrap().is_ok());
        }
        assert_eq!(completed, 1);
        assert_eq!(used(&data, &state).await.unwrap(), 20 * MIB);
    }

    #[tokio::test]
    async fn export_recovery_removes_only_owned_abandoned_copies() {
        let state = tempfile::tempdir().unwrap();
        let exports = state.path().join("exports");
        crate::skills::private_dir(&exports).await.unwrap();
        tokio::fs::write(exports.join("native-artifact-abandoned"), b"temporary copy")
            .await
            .unwrap();
        tokio::fs::write(exports.join("keep"), b"unrelated owner file")
            .await
            .unwrap();
        let outside = tempfile::tempdir().unwrap();
        tokio::fs::write(outside.path().join("keep"), b"owner data")
            .await
            .unwrap();
        std::os::unix::fs::symlink(outside.path(), exports.join("native-artifact-link")).unwrap();
        recover_exports(state.path()).await.unwrap();
        assert!(!exports.join("native-artifact-abandoned").exists());
        assert!(
            exports
                .join("native-artifact-link")
                .symlink_metadata()
                .unwrap()
                .is_symlink()
        );
        assert_eq!(
            tokio::fs::read(exports.join("keep")).await.unwrap(),
            b"unrelated owner file"
        );
        assert_eq!(
            tokio::fs::read(outside.path().join("keep")).await.unwrap(),
            b"owner data"
        );
    }
}
