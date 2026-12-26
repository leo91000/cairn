//! Admission for a single owned preparation tree. Call before allocating, not
//! after extraction: workload suspension does not stop controller writers.
use super::{disk, workspace};
#[cfg(all(test, not(target_os = "linux")))]
use crate::linux_abi as libc;
use crate::{
    error::{Error, Result},
    storage,
};
use std::{
    future::Future,
    path::{Path, PathBuf},
    sync::Mutex,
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

/// An isolated runtime makes its blocking filesystem workers inherit the same
/// quota boundary. Never drop capabilities on a reusable controller thread.
/// The future must own its storage/access guards; dropping the receiver cannot
/// release them while this runtime still has filesystem work to drain.
pub(super) async fn write<T: Send + 'static, G: Send + 'static>(
    owner: G,
    operation: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    let (send, receive) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("native-ingress".into())
        .spawn(move || {
            let owner = owner;
            let result = (|| {
                enforce_quota()?;
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()?;
                let result = runtime.block_on(operation);
                // Runtime drop waits for blocking filesystem operations before
                // acknowledging completion to the controller.
                drop(runtime);
                result
            })();
            drop(owner);
            let _ = send.send(result);
        })?;
    receive.await.map_err(Error::internal)?
}

/// macOS has neither directory quotas nor a capability that bypasses them. There
/// `Admission` alone bounds what a controller writes.
#[cfg(not(target_os = "linux"))]
fn enforce_quota() -> Result<()> {
    Ok(())
}

#[cfg(target_os = "linux")]
fn enforce_quota() -> Result<()> {
    #[repr(C)]
    struct Header {
        version: u32,
        pid: i32,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Capabilities {
        effective: u32,
        permitted: u32,
        inheritable: u32,
    }
    const SYS_RESOURCE: u32 = 1 << 24;
    let header = Header {
        version: 0x2008_0522,
        pid: 0,
    };
    let mut caps = [Capabilities::default(); 2];
    if unsafe { libc::syscall(libc::SYS_capget, &header, caps.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    if caps[0].permitted & (1 << 8) != 0
        && unsafe { libc::prctl(libc::PR_CAPBSET_DROP, 24, 0, 0, 0) } != 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    caps[0].effective &= !SYS_RESOURCE;
    caps[0].permitted &= !SYS_RESOURCE;
    caps[0].inheritable &= !SYS_RESOURCE;
    if unsafe { libc::syscall(libc::SYS_capset, &header, caps.as_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

pub(crate) struct Admission {
    data: PathBuf,
    state: PathBuf,
    target: AllocationTarget,
    filesystem: PathBuf,
    policy: storage::policy::Policy,
    limit: u64,
    initial_target: u64,
    sampled: u64,
    reservation: u64,
    progress: Option<disk::PreparationProgress>,
    credit_progress: bool,
    staging_reservation: bool,
    archive_budget: Option<std::fs::File>,
    negotiated_archive: bool,
    submitted: u64,
    observation: Observation,
    saved_policy: Option<(Vec<u8>, storage::policy::Policy)>,
    saved_limit: Option<(Vec<u8>, u64)>,
}

enum AllocationTarget {
    Tree(PathBuf),
    Project(PathBuf),
}

impl AllocationTarget {
    fn allocated(&self) -> Result<u64> {
        match self {
            Self::Tree(path) => allocated(path),
            Self::Project(path) => super::quota::usage(path),
        }
    }
}

/// How long writers may rely on one sample of the node's usage.
const SAMPLE_INTERVAL: Duration = Duration::from_millis(250);

/// The node's current policy and budget, read again for every debit.
struct Rules {
    policy: storage::policy::Policy,
    limit: u64,
}

struct Observation {
    at: Instant,
    used: u64,
    submitted: u64,
    outstanding: u64,
    peer_reservations: u64,
}

// Admission runs for every entry and payload chunk. Always reopen the current
// record, including after an atomic replacement. Only decoding can be reused,
// and only for byte-identical input decoded by this writer.
fn current_limit<T: Clone>(
    path: &Path,
    cached: &mut Option<(Vec<u8>, T)>,
    fallback: &T,
    decode: impl FnOnce(&[u8]) -> Result<T>,
) -> Result<T> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(fallback.clone()),
        Err(error) => return Err(error.into()),
    };

    if let Some((previous, value)) = cached
        && *previous == bytes
    {
        return Ok(value.clone());
    }

    let value = decode(&bytes)?;
    *cached = Some((bytes, value.clone()));
    Ok(value)
}

impl Admission {
    /// Connector staging lives on the control filesystem, not the quota pool.
    /// Require persisted controller authority rather than inventing a fallback.
    pub(crate) fn staging(data: &Path, state: &Path, target: &Path) -> Result<Self> {
        Self::staging_with_sample(data, state, target, None)
    }

    /// Caller holds storage and has obtained the controller's staging budget.
    /// A negotiated download must reserve its full bound before unlocking.
    /// That promise already accounts for active grants. Recheck actual bytes
    /// without also charging the startup receipts backing those grants.
    pub(crate) fn archive_staging(
        data: &Path,
        state: &Path,
        target: &Path,
        negotiated: bool,
    ) -> Result<Self> {
        let sample = if negotiated {
            let at = Instant::now();
            Some((disk::actual_usage_sync(data, state)?, at))
        } else {
            None
        };
        let mut admission = Self::staging_with_sample(data, state, target, sample)?;
        // The first growth reply can activate allowances mid-transfer.
        // Pin the generation even while still using legacy accounting.
        admission.archive_budget = Some(std::fs::File::open(
            state.join(crate::microvm::budget::FILE),
        )?);
        admission.negotiated_archive = negotiated;
        Ok(admission)
    }

    pub(crate) fn staging_with_sample(
        data: &Path,
        state: &Path,
        target: &Path,
        sample: Option<(u64, Instant)>,
    ) -> Result<Self> {
        let policy =
            crate::storage::policy::saved(&std::fs::read(state.join("storage-policy.json"))?)?;
        policy.validate().map_err(Error::bad)?;
        let budget =
            serde_json::from_slice(&std::fs::read(state.join(crate::microvm::budget::FILE))?)?;
        let limit = super::native_budget(&budget)?.limits.disk_mi_b * disk::MIB;
        Self::measure_target(
            data,
            state,
            AllocationTarget::Tree(target.to_owned()),
            data,
            limit,
            &policy,
            sample,
        )
    }

    /// `target` is the exclusive operation's own tree, not an agent-controlled
    /// path inferred from a request. `filesystem` must be the unrestricted pool
    /// or controller filesystem: project statvfs can report a virtual quota.
    pub fn new(
        data: &Path,
        state: &Path,
        target: &Path,
        filesystem: &Path,
        limit: u64,
        policy: &storage::policy::Policy,
    ) -> Result<Self> {
        Self::measure_target(
            data,
            state,
            AllocationTarget::Tree(target.to_owned()),
            filesystem,
            limit,
            policy,
            None,
        )
    }

    /// The prepare worker may update several directories of one quota-owned
    /// workload. Use the kernel's project counter throughout these writes.
    pub(super) fn project(
        data: &Path,
        state: &Path,
        workload: PathBuf,
        limit: u64,
        policy: &storage::policy::Policy,
        sample: Option<(u64, Instant)>,
    ) -> Result<Self> {
        Self::measure_target(
            data,
            state,
            AllocationTarget::Project(workload),
            &workspace::data_root(state),
            limit,
            policy,
            sample,
        )
    }

    fn measure_target(
        data: &Path,
        state: &Path,
        target: AllocationTarget,
        filesystem: &Path,
        limit: u64,
        policy: &storage::policy::Policy,
        sample: Option<(u64, Instant)>,
    ) -> Result<Self> {
        let initial_target = target.allocated()?;
        let (used, measured) = match sample {
            Some(sample) => sample,
            None => (disk::usage_sync(data, state)?, Instant::now()),
        };
        let peer_reservations = disk::physical_preparations(state, filesystem, None)?;
        Ok(Self {
            data: data.to_owned(),
            state: state.to_owned(),
            target,
            filesystem: filesystem.to_owned(),
            policy: policy.clone(),
            limit,
            initial_target,
            sampled: used,
            reservation: 0,
            progress: None,
            credit_progress: false,
            staging_reservation: false,
            archive_budget: None,
            negotiated_archive: false,
            submitted: 0,
            saved_policy: None,
            saved_limit: None,
            observation: Observation {
                at: measured,
                used,
                submitted: 0,
                outstanding: 0,
                peer_reservations,
            },
        })
    }

    /// The full usage sample taken at creation, including reservations.
    pub fn sampled_usage(&self) -> u64 {
        self.sampled
    }

    pub(crate) fn reserve_staging(&self, bytes: u64) -> Result<bool> {
        let peers = self.peer_reservations()?;
        let (total, free) = storage::policy::physical_space(&self.filesystem)?;
        let available = free
            .saturating_sub(disk::physical_reserve(
                &self.state,
                &self.filesystem,
                &self.policy,
                total,
            ))
            .saturating_sub(peers);
        Ok(bytes.saturating_add(disk::MIB) <= available)
    }

    pub(crate) fn with_reservation(
        mut self,
        reservation: &disk::Preparation,
        credit_progress: bool,
    ) -> Result<Self> {
        let progress = reservation.progress()?;
        self.reservation = reservation.bytes;
        self.observation.used = self.observation.used.saturating_sub(reservation.bytes);
        self.observation.peer_reservations =
            disk::physical_preparations(&self.state, &self.filesystem, Some(&progress.path))?;
        self.progress = Some(progress);
        self.credit_progress = credit_progress;
        Ok(self)
    }

    pub(crate) fn with_new_reservation(mut self, reservation: &disk::Preparation) -> Result<Self> {
        // This sample was taken under the storage lock before publication.
        // Later samples include the reservation and subtract it in admit.
        self.reservation = reservation.bytes;
        self.progress = Some(reservation.progress()?);
        self.credit_progress = true;
        self.staging_reservation = true;
        Ok(self)
    }

    /// Re-sample a completed, synced staging tree under the storage lock.
    /// Legacy controllers require a fresh check of the full expansion.
    /// Physical free space already reflects our blocks, so only peer claims
    /// can still consume it before we retire the receipt.
    pub(crate) fn check_archive_commit(self, target: &Path, expansion: u64) -> Result<()> {
        let mut current = self.for_staging_commit(target)?;
        current.admit(0)?;
        if expansion > disk::available(current.limit, current.observation.used) {
            return Err(capacity_refusal());
        }
        Ok(())
    }

    fn for_staging_commit(self, target: &Path) -> Result<Self> {
        let mut current = if self.negotiated_archive {
            Self::archive_staging(&self.data, &self.state, target, true)?
        } else {
            // Pool statvfs already charges the rounded allocation. Exclude
            // this receipt's unused padding while preserving all peer claims.
            let progress = self.progress.as_ref().expect("reserved archive");
            let at = Instant::now();
            let used = disk::usage_except(&self.data, &self.state, &progress.path)?;
            Self::staging_with_sample(&self.data, &self.state, target, Some((used, at)))?
        };
        current.staging_reservation = true;
        self.check_archive_limit(current.limit)?;
        current.progress = self.progress;
        current.observation.peer_reservations = current.peer_reservations()?;
        Ok(current)
    }

    pub(crate) fn retarget_staging(&mut self, target: &Path) -> Result<()> {
        self.initial_target = allocated(target)?;
        self.target = AllocationTarget::Tree(target.to_owned());
        Ok(())
    }

    // The negotiated controller's original headroom included outstanding
    // workload grants. Raw usage cannot re-prove that bound after a cut.
    fn check_archive_limit(&self, limit: u64) -> Result<()> {
        use std::os::unix::fs::MetadataExt;

        if let Some(budget) = &self.archive_budget {
            // The controller atomically replaces its record. Pin the old
            // inode so a raise, another grant and a return to the original
            // limit cannot make the old proof look current again.
            let admitted = budget.metadata()?;
            let current = std::fs::metadata(self.state.join(crate::microvm::budget::FILE))?;
            if limit < self.limit
                || admitted.dev() != current.dev()
                || admitted.ino() != current.ino()
            {
                return Err(capacity_refusal());
            }
        }
        Ok(())
    }

    pub(crate) fn admit_archive(&mut self, allocation: u64) -> Result<()> {
        if allocation > self.reservation.saturating_sub(self.submitted) {
            return Err(capacity_refusal());
        }
        self.admit(allocation)
    }

    pub fn admit(&mut self, allocation: u64) -> Result<()> {
        let rules = self.rules()?;
        if self.sample_due() {
            let started = Instant::now();
            // The tree first: what other threads write between both samples then
            // counts twice. In the other order it would not count at all.
            let allocated = self.target.allocated()?;
            #[cfg(test)]
            between_samples();
            let used = self.current_usage()?;
            self.observe(started, used, allocated)?;
        }
        self.debit(allocation, &rules)
    }

    fn rules(&mut self) -> Result<Rules> {
        let policy = current_limit(
            &self.state.join("storage-policy.json"),
            &mut self.saved_policy,
            &self.policy,
            |bytes| Ok(crate::storage::policy::saved(bytes)?),
        )?;
        policy.validate().map_err(Error::bad)?;

        let limit = current_limit(
            &self.state.join(crate::microvm::budget::FILE),
            &mut self.saved_limit,
            &self.limit,
            |bytes| {
                let value = serde_json::from_slice(bytes)?;
                Ok(super::native_budget(&value)?.limits.disk_mi_b * disk::MIB)
            },
        )?;
        self.check_archive_limit(limit)?;
        Ok(Rules { policy, limit })
    }

    /// As a writer that was admitted just before the next sample.
    #[cfg(test)]
    fn debit_for_test(&mut self, allocation: u64) {
        let rules = self.rules().unwrap();
        self.debit(allocation, &rules).unwrap();
    }

    fn sample_due(&self) -> bool {
        self.observation.at.elapsed() >= SAMPLE_INTERVAL
    }

    fn current_usage(&self) -> Result<u64> {
        if self.negotiated_archive {
            disk::actual_usage_sync(&self.data, &self.state)
        } else if self.staging_reservation {
            let progress = self
                .progress
                .as_ref()
                .expect("staging reservation progress");
            disk::usage_except(&self.data, &self.state, &progress.path)
        } else {
            Ok(disk::usage_sync(&self.data, &self.state)?.saturating_sub(self.reservation))
        }
    }

    fn observe(&mut self, started: Instant, used: u64, allocated: u64) -> Result<()> {
        let growth = allocated.saturating_sub(self.initial_target);
        if self.credit_progress
            && let Some(progress) = &self.progress
        {
            // Archive metadata is prepaid for the entire batch. Extents
            // beyond EOF can disappear on close and must never consume
            // the allocation allowance of a later ZIP.
            let materialized = if self.archive_budget.is_some()
                && let AllocationTarget::Tree(path) = &self.target
            {
                workspace::credit_bytes(path)?
            } else {
                growth
            };
            progress.credit(materialized.min(self.submitted))?;
        }
        let peer_reservations = self.peer_reservations()?;
        // Delayed allocation and small-file overhead must not erase a
        // debit merely because a new usage sample does not show it yet.
        let outstanding = self.submitted.saturating_sub(growth);
        if started.elapsed() > Duration::from_secs(5) {
            return Err(Error::unavailable(
                "Native ingress capacity observation is stale.",
            ));
        }

        self.observation = Observation {
            at: Instant::now(),
            used: used.saturating_add(outstanding),
            submitted: self.submitted,
            outstanding,
            peer_reservations,
        };
        Ok(())
    }

    fn debit(&mut self, allocation: u64, rules: &Rules) -> Result<()> {
        let since = self.submitted.saturating_sub(self.observation.submitted);
        let projected = self
            .observation
            .used
            .saturating_add(since)
            .saturating_add(allocation);
        let (total, free) = storage::policy::physical_space(&self.filesystem)?;
        let physical = free
            .saturating_sub(disk::physical_reserve(
                &self.state,
                &self.filesystem,
                &rules.policy,
                total,
            ))
            // Even a serialized fallback can overlap peers that released
            // storage.lock after reserving a bounded transfer.
            .saturating_sub(self.observation.peer_reservations)
            .saturating_sub(self.observation.outstanding)
            .saturating_sub(since);
        let required = allocation.saturating_add(disk::MIB);
        let enough_physical = required <= physical
            || required
                <= self.reconciled_headroom(&rules.policy, || {
                    storage::policy::physical_space(&self.filesystem).map_err(Error::from)
                })?;
        if !enough_physical || projected > rules.limit.saturating_sub(disk::MIB) {
            return Err(capacity_refusal());
        }
        self.submitted = self.submitted.saturating_add(allocation);
        Ok(())
    }

    fn reconciled_headroom(
        &self,
        policy: &storage::policy::Policy,
        sample: impl FnOnce() -> Result<(u64, u64)>,
    ) -> Result<u64> {
        let own = self
            .progress
            .as_ref()
            .map(|progress| progress.path.as_path());
        // Free space last: other threads of this operation, and peers, may still
        // write what they were admitted. Those bytes then count twice. In the
        // other order they would not count at all.
        let peers = disk::reconciled_physical_preparations(&self.state, &self.filesystem, own)?;
        let growth = self.target.allocated()?.saturating_sub(self.initial_target);
        let (total, free) = sample()?;
        Ok(free
            .saturating_sub(disk::physical_reserve(
                &self.state,
                &self.filesystem,
                policy,
                total,
            ))
            .saturating_sub(peers)
            .saturating_sub(self.submitted.saturating_sub(growth)))
    }

    fn peer_reservations(&self) -> Result<u64> {
        disk::physical_preparations(
            &self.state,
            &self.filesystem,
            self.progress
                .as_ref()
                .map(|progress| progress.path.as_path()),
        )
    }
}

#[cfg(test)]
thread_local! {
    static BETWEEN_SAMPLES: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Stands for another thread that writes while this one takes its samples.
#[cfg(test)]
fn between_samples() {
    if let Some(write) = BETWEEN_SAMPLES.take() {
        write();
    }
}

/// Admission for several writers of one tree. Walking a large tree takes longer
/// than the sample interval, so one writer takes each sample while the others
/// continue against the previous one, with everything they submitted since.
pub(super) struct SharedAdmission {
    data: PathBuf,
    state: PathBuf,
    target: PathBuf,
    reservation: u64,
    sampling: Mutex<()>,
    admission: Mutex<Admission>,
}

impl SharedAdmission {
    /// For the tree of a build that owns `reservation`.
    pub fn new(
        data: &Path,
        state: &Path,
        target: &Path,
        filesystem: &Path,
        limit: u64,
        policy: &storage::policy::Policy,
        reservation: &disk::Preparation,
    ) -> Result<Self> {
        let admission = Admission::new(data, state, target, filesystem, limit, policy)?
            .with_reservation(reservation, true)?;
        Ok(Self {
            data: data.to_owned(),
            state: state.to_owned(),
            target: target.to_owned(),
            reservation: reservation.bytes,
            sampling: Mutex::new(()),
            admission: Mutex::new(admission),
        })
    }

    pub fn admit(&self, allocation: u64) -> Result<()> {
        let due = self.lock()?.sample_due();
        let turn = if due {
            self.sampling.try_lock().ok()
        } else {
            None
        };
        // Another writer may have finished this sample since the first look.
        if turn.is_some() && self.lock()?.sample_due() {
            let started = Instant::now();
            // In this order for the same reason as in `Admission::admit`.
            let allocated = allocated(&self.target)?;
            #[cfg(test)]
            between_samples();
            let used = disk::usage_sync(&self.data, &self.state)?.saturating_sub(self.reservation);
            self.lock()?.observe(started, used, allocated)?;
        }

        let mut admission = self.lock()?;
        let rules = admission.rules()?;
        admission.debit(allocation, &rules)
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Admission>> {
        self.admission.lock().map_err(Error::internal)
    }
}

fn allocated(path: &Path) -> Result<u64> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            workspace::measure(path, true)
        }
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {
            use std::os::unix::fs::MetadataExt;
            Ok(metadata.blocks().saturating_mul(512))
        }
        Ok(_) => Err(Error::conflict("Native ingress target changed type.")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_bounded_writer_returns_its_result_after_releasing_its_owner() {
        let owner = std::sync::Arc::new(());
        let written = write(owner.clone(), async { Ok(42) }).await.unwrap();
        assert_eq!(written, 42);
        assert_eq!(std::sync::Arc::strong_count(&owner), 1);
    }

    #[test]
    fn admission_observes_replacements_removal_and_invalid_limits_on_the_next_debit() {
        let temp = tempfile::tempdir().unwrap();
        let data = temp.path().join("data");
        let state = temp.path().join("state");
        std::fs::create_dir(&data).unwrap();
        std::fs::create_dir(&state).unwrap();
        let policy = storage::policy::for_node(&serde_json::json!({
            "reserveMiB": 64,
            "reservePercent": 1
        }))
        .unwrap();
        let mut writer = Admission::new(&data, &state, &data, &data, u64::MAX, &policy).unwrap();
        let policy_path = state.join("storage-policy.json");
        let budget_path = state.join(crate::microvm::budget::FILE);
        let budget = |disk_mib| {
            serde_json::json!({
                "nativeModeProtocol": 1,
                "slots": 1,
                "limits": {
                    "cpu": 1,
                    "memoryMiB": 128,
                    "diskMiB": disk_mib
                }
            })
            .to_string()
        };

        std::fs::write(&policy_path, serde_json::to_vec(&policy).unwrap()).unwrap();
        std::fs::write(&budget_path, budget(512)).unwrap();
        writer.admit(4096).unwrap();
        writer.admit(4096).unwrap();

        // Same length, different grant. No interval or metadata change is needed.
        let replacement = state.join("new");
        std::fs::write(&replacement, budget(128)).unwrap();
        std::fs::rename(&replacement, &budget_path).unwrap();
        assert_eq!(writer.admit(128 * disk::MIB).unwrap_err().status, 507);
        std::fs::write(&budget_path, b"{").unwrap();
        assert!(writer.admit(4096).is_err());
        std::fs::remove_file(&budget_path).unwrap();
        writer.admit(128 * disk::MIB).unwrap();

        let mut invalid = policy.clone();
        invalid.reserve_percent = 0;
        std::fs::write(&policy_path, serde_json::to_vec(&invalid).unwrap()).unwrap();
        assert!(writer.admit(4096).is_err());
        assert!(writer.admit(4096).is_err());
        std::fs::remove_file(policy_path).unwrap();
        writer.admit(4096).unwrap();
    }

    #[tokio::test]
    async fn writers_continue_during_a_sample_and_every_debit_stays_counted() {
        let temp = tempfile::tempdir().unwrap();
        let (data, state) = (temp.path().join("data"), temp.path().join("state"));
        let target = data.join("build");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::create_dir(&state).unwrap();
        let policy = storage::policy::for_node(&serde_json::json!({
            "reserveMiB": 64,
            "reservePercent": 1
        }))
        .unwrap();
        let reservation =
            disk::Preparation::reserve_on(&state, &crate::config::id(), 8 * disk::MIB, &data)
                .await
                .unwrap();
        let limit = 16 * disk::MIB;
        let writers =
            SharedAdmission::new(&data, &state, &target, &data, limit, &policy, &reservation)
                .unwrap();
        let expire = || {
            let mut admission = writers.lock().unwrap();
            admission.observation.at = Instant::now().checked_sub(SAMPLE_INTERVAL).unwrap();
        };

        // Another writer walks the tree. This one neither waits nor escapes the limit.
        expire();
        let walking = writers.sampling.lock().unwrap();
        writers.admit(4 * disk::MIB).unwrap();
        assert!(writers.lock().unwrap().sample_due());
        assert_eq!(writers.admit(12 * disk::MIB).unwrap_err().status, 507);
        drop(walking);

        // A sample that does not show the admitted bytes yet keeps their debit.
        writers.admit(disk::MIB).unwrap();
        {
            let admission = writers.lock().unwrap();
            assert_eq!(admission.observation.outstanding, 4 * disk::MIB);
            assert_eq!(admission.submitted, 5 * disk::MIB);
        }
        assert_eq!(writers.admit(11 * disk::MIB).unwrap_err().status, 507);

        // Written bytes move from the debit to the measured usage.
        std::fs::write(target.join("file"), vec![1; 5 * disk::MIB as usize]).unwrap();
        std::fs::File::open(target.join("file"))
            .unwrap()
            .sync_all()
            .unwrap();
        expire();
        writers.admit(0).unwrap();
        let admission = writers.lock().unwrap();
        assert_eq!(admission.observation.outstanding, 0);
        // Its own reservation covers these bytes and is not charged beside them.
        let used = admission.observation.used;
        assert!((5 * disk::MIB..6 * disk::MIB).contains(&used), "{used}");
    }

    #[tokio::test]
    async fn bytes_written_between_both_samples_stay_counted() {
        const WRITTEN: u64 = 4 * disk::MIB;

        for shared in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let (data, state) = (temp.path().join("data"), temp.path().join("state"));
            let target = data.join("build");
            std::fs::create_dir_all(&target).unwrap();
            std::fs::create_dir(&state).unwrap();
            let policy = storage::policy::for_node(&serde_json::json!({
                "reserveMiB": 64,
                "reservePercent": 1
            }))
            .unwrap();
            let written = target.join("file");
            BETWEEN_SAMPLES.set(Some(Box::new(move || {
                std::fs::write(&written, vec![1; WRITTEN as usize]).unwrap();
                std::fs::File::open(&written).unwrap().sync_all().unwrap();
            })));
            let expired = Instant::now().checked_sub(SAMPLE_INTERVAL).unwrap();
            let counted = |admission: &Admission| {
                assert_eq!(admission.submitted, WRITTEN);
                admission.observation.used + admission.observation.outstanding
            };

            let counted = if shared {
                let id = crate::config::id();
                let reservation = disk::Preparation::reserve_on(&state, &id, WRITTEN, &data)
                    .await
                    .unwrap();
                let (limit, target) = (64 * disk::MIB, &target);
                let writers = SharedAdmission::new(
                    &data,
                    &state,
                    target,
                    &data,
                    limit,
                    &policy,
                    &reservation,
                )
                .unwrap();
                writers.lock().unwrap().debit_for_test(WRITTEN);
                writers.lock().unwrap().observation.at = expired;
                writers.admit(0).unwrap();
                let admission = writers.lock().unwrap();
                counted(&admission)
            } else {
                let limit = 64 * disk::MIB;
                let mut admission =
                    Admission::new(&data, &state, &target, &data, limit, &policy).unwrap();
                admission.debit_for_test(WRITTEN);
                admission.observation.at = expired;
                admission.admit(0).unwrap();
                counted(&admission)
            };
            assert!(BETWEEN_SAMPLES.take().is_none(), "no sample was taken");
            assert!(counted >= WRITTEN, "shared: {shared}, counted: {counted}");
        }
    }

    #[tokio::test]
    async fn reserved_archive_does_not_charge_a_materializing_grant_twice() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let data = temp.path().join("data");
        let state = temp.path().join("state");
        let target = data.join("runs/.cairn-seed-archive");
        std::fs::create_dir_all(&target)?;
        std::fs::create_dir(&state)?;
        std::fs::write(
            state.join("storage-policy.json"),
            br#"{"reserveMiB":64,"reservePercent":1}"#,
        )?;
        std::fs::write(
            state.join("node-budget.json"),
            br#"{"slots":4,"limits":{"cpu":2,"diskMiB":128,"memoryMiB":1024},"nativeModeProtocol":1}"#,
        )?;
        let mut admission = Admission::archive_staging(&data, &state, &target, true)?;
        let archive = disk::Preparation::reserve_staging(
            &state,
            &crate::config::id(),
            disk::MIB,
            &data,
            &target,
            None,
        )
        .await?;
        admission = admission.with_new_reservation(&archive)?;

        // A 96 MiB grant covers this 80 MiB incoming copy. Materializing
        // 64 MiB leaves the two independent promises well below 128 MiB.
        let _startup =
            disk::Preparation::reserve_on(&state, &crate::config::id(), 80 * disk::MIB, &data)
                .await?;
        std::fs::File::create(data.join("peer"))?.set_len(64 * disk::MIB)?;
        assert!(disk::usage_sync(&data, &state)? > 128 * disk::MIB);
        admission.observation.at = Instant::now() - Duration::from_secs(1);
        admission.admit_archive(disk::MIB)?;
        assert_eq!(admission.admit_archive(1).unwrap_err().status, 507);
        admission.check_archive_commit(&target, 0)?;
        Ok(())
    }

    #[tokio::test]
    async fn restored_limit_does_not_restore_archive_admission() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let data = temp.path().join("data");
        let state = temp.path().join("state");
        let target = data.join("runs/.cairn-seed-archive");
        std::fs::create_dir_all(&target)?;
        std::fs::create_dir(&state)?;
        std::fs::write(
            state.join("storage-policy.json"),
            br#"{"reserveMiB":64,"reservePercent":1}"#,
        )?;
        let budget = state.join(crate::microvm::budget::FILE);
        let original = br#"{"slots":4,"limits":{"cpu":2,"diskMiB":128,"memoryMiB":1024},"nativeModeProtocol":1}"#;
        std::fs::write(&budget, original)?;
        let admission = Admission::archive_staging(&data, &state, &target, true)?;
        let legacy = Admission::archive_staging(&data, &state, &target, false)?;
        let archive = disk::Preparation::reserve_staging(
            &state,
            &crate::config::id(),
            disk::MIB,
            &data,
            &target,
            None,
        )
        .await?;
        let mut admission = admission.with_new_reservation(&archive)?;
        let mut upgrading = legacy.with_new_reservation(&archive)?;
        disk::use_active_allowances(&state).await?;

        crate::native::atomic_write(
            &budget,
            br#"{"slots":4,"limits":{"cpu":2,"diskMiB":256,"memoryMiB":1024},"nativeModeProtocol":1}"#,
        ).await?;
        let _peer =
            disk::Preparation::reserve_on(&state, &crate::config::id(), 128 * disk::MIB, &data)
                .await?;
        crate::native::atomic_write(&budget, original).await?;
        assert_eq!(admission.admit_archive(1).unwrap_err().status, 507);
        assert_eq!(upgrading.admit_archive(1).unwrap_err().status, 507);
        assert!(matches!(admission.for_staging_commit(&target), Err(error) if error.status == 507));
        assert!(matches!(upgrading.for_staging_commit(&target), Err(error) if error.status == 507));
        Ok(())
    }

    #[tokio::test]
    async fn speculative_archive_extents_cannot_spend_later_entry_allowances() -> Result<()> {
        use std::os::fd::AsRawFd;

        let temp = tempfile::tempdir()?;
        let data = temp.path().join("data");
        let state = temp.path().join("state");
        let target = data.join("runs/.cairn-seed-archive");
        std::fs::create_dir_all(&target)?;
        std::fs::create_dir(&state)?;
        std::fs::write(
            state.join("storage-policy.json"),
            br#"{"reserveMiB":64,"reservePercent":1}"#,
        )?;
        std::fs::write(
            state.join("node-budget.json"),
            br#"{"slots":4,"limits":{"cpu":2,"diskMiB":128,"memoryMiB":1024},"nativeModeProtocol":1}"#,
        )?;
        let admission = Admission::archive_staging(&data, &state, &target, true)?;
        let archive = disk::Preparation::reserve_staging(
            &state,
            &crate::config::id(),
            disk::MIB,
            &data,
            &target,
            None,
        )
        .await?;
        let mut admission = admission.with_new_reservation(&archive)?;
        admission.admit_archive(2 * 10240)?;
        admission.admit_archive(4095)?;
        let file = std::fs::File::create(target.join("first"))?;
        file.set_len(4095)?;
        let rc = unsafe { libc::fallocate(file.as_raw_fd(), libc::FALLOC_FL_KEEP_SIZE, 0, 65536) };
        assert_eq!(rc, 0, "{}", std::io::Error::last_os_error());
        assert_eq!(file.metadata()?.len(), 4095);
        assert!(allocated(&target)? >= 65536);
        admission.observation.at = Instant::now() - Duration::from_secs(1);
        admission.admit_archive(1)?;
        assert_eq!(
            disk::physical_preparations(&state, &data, None)?,
            disk::MIB - 4095
        );
        Ok(())
    }

    #[tokio::test]
    async fn archive_commit_counts_only_peer_physical_claims() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let state = temp.path().join("state");
        let data = temp.path().join("data");
        let target = data.join("runs/.cairn-seed-archive");
        std::fs::create_dir_all(&target)?;
        std::fs::create_dir(&state)?;
        std::fs::write(
            state.join("storage-policy.json"),
            br#"{"reserveMiB":64,"reservePercent":1}"#,
        )?;
        std::fs::write(
            state.join("node-budget.json"),
            br#"{"slots":4,"limits":{"cpu":2,"diskMiB":1024,"memoryMiB":1024},"nativeModeProtocol":1}"#,
        )?;

        let admission = Admission::staging(&data, &state, &target)?;
        let own = disk::Preparation::reserve_staging(
            &state,
            &crate::config::id(),
            11 * 1024,
            &data,
            &target,
            None,
        )
        .await?;
        let admission = admission.with_new_reservation(&own)?;
        let _peer =
            disk::Preparation::reserve_on(&state, &crate::config::id(), disk::MIB, &data).await?;
        std::fs::write(target.join("archive"), [1; 1024])?;
        own.credit_completed(1024)?;

        let commit = admission.for_staging_commit(&target)?;
        assert_eq!(commit.observation.peer_reservations, disk::MIB);
        assert_eq!(
            commit.sampled_usage(),
            disk::usage_except(&data, &state, &own.progress()?.path)?
        );
        assert_eq!(
            disk::usage_sync(&data, &state)? - commit.sampled_usage(),
            10 * 1024
        );
        let total = 1024 * disk::MIB;
        // A 1 KiB ZIP consumed a 4 KiB block out of 12 KiB available.
        let free = commit.policy.reserve(total) + 2 * disk::MIB + 8192;
        assert_eq!(
            commit.reconciled_headroom(&commit.policy, || Ok((total, free)))?,
            disk::MIB + 8192
        );
        Ok(())
    }

    #[tokio::test]
    async fn fallback_staging_cannot_consume_a_reserved_peer_streams_physical_headroom() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let data = temp.path().join("data");
        std::fs::create_dir(&state).unwrap();
        std::fs::create_dir(&data).unwrap();
        let policy = storage::policy::Policy::default();
        let (_, free) = storage::policy::physical_space(&data).unwrap();
        let peer = disk::Preparation::reserve_on(&state, &crate::config::id(), free, &data)
            .await
            .unwrap();
        let mut fallback = Admission::new(&data, &state, &data, &data, u64::MAX, &policy).unwrap();
        assert_eq!(fallback.admit(4096).unwrap_err().status, 507);
        drop(peer);
        let mut available = Admission::new(&data, &state, &data, &data, u64::MAX, &policy).unwrap();
        available.admit(4096).unwrap();
    }

    #[tokio::test]
    #[ignore = "executed by its isolated parent"]
    async fn paused_peer_allocation_reconciles_physical_headroom_child() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let data = temp.path().join("data");
        let first = data.join("runs/.cairn-seed-first");
        let second = data.join("runs/.cairn-seed-second");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        std::fs::create_dir(&state).unwrap();
        let policy = storage::policy::Policy::default();
        let reserve = 12 * disk::MIB;
        let _first_reservation = disk::Preparation::reserve_staging(
            &state,
            &crate::config::id(),
            reserve,
            &data,
            &first,
            None,
        )
        .await
        .unwrap();
        let admission = Admission::new(&data, &state, &second, &data, u64::MAX, &policy).unwrap();
        let second_reservation = disk::Preparation::reserve_staging(
            &state,
            &crate::config::id(),
            reserve,
            &data,
            &second,
            None,
        )
        .await
        .unwrap();
        let admission = admission.with_new_reservation(&second_reservation).unwrap();

        // The first writer is paused after its data write and before crediting
        // the receipt. There is still room for both full 12 MiB commitments.
        std::fs::write(first.join("payload"), vec![7; (10 * disk::MIB) as usize]).unwrap();
        let total = 1024 * disk::MIB;
        let free = policy.reserve(total) + 16 * disk::MIB;
        assert_eq!(admission.observation.peer_reservations, reserve);
        assert!(free - policy.reserve(total) - reserve < reserve + disk::MIB);
        assert_eq!(
            admission
                .reconciled_headroom(&policy, || Ok((total, free)))
                .unwrap(),
            14 * disk::MIB
        );
    }

    #[tokio::test]
    async fn writes_during_a_reconciliation_neither_refuse_nor_free_any_space() {
        let temp = tempfile::tempdir().unwrap();
        let (data, state) = (temp.path().join("data"), temp.path().join("state"));
        let target = data.join("project");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::create_dir(&state).unwrap();
        let policy = storage::policy::Policy::default();
        let mut admission =
            Admission::new(&data, &state, &target, &data, u64::MAX, &policy).unwrap();
        admission.submitted = 8 * disk::MIB;
        let peer = data.join("runs/.cairn-seed-peer");
        std::fs::create_dir_all(&peer).unwrap();
        let id = crate::config::id();
        let promised = 4 * disk::MIB;
        let _reservation =
            disk::Preparation::reserve_staging(&state, &id, promised, &data, &peer, None)
                .await
                .unwrap();

        // Another thread writes one more admitted file right after each sample,
        // and a peer does so just before.
        let write = |directory: &Path, name: usize| {
            let contents = vec![1; disk::MIB as usize];
            std::fs::write(directory.join(name.to_string()), contents).unwrap();
        };
        write(&target, 0);
        let total = 1024 * disk::MIB;
        let mut samples = 0;
        let headroom = admission
            .reconciled_headroom(&policy, || {
                write(&peer, samples);
                let written = allocated(&target)? - admission.initial_target + disk::MIB;
                samples += 1;
                write(&target, samples);
                Ok((total, policy.reserve(total) + 20 * disk::MIB - written))
            })
            .unwrap();
        // Neither the written megabyte of the peer nor its promise is missed.
        assert_eq!(headroom, 7 * disk::MIB);
    }

    #[test]
    fn paused_peer_allocation_reconciles_physical_headroom() {
        crate::test_process::run_ignored(
            "native::ingress::tests::paused_peer_allocation_reconciles_physical_headroom_child",
        );
    }

    #[tokio::test]
    async fn bounded_seed_streams_count_materialized_peer_bytes_once() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let data = temp.path().join("data");
        let first = data.join("runs/.cairn-seed-first");
        let second = data.join("runs/.cairn-seed-second");
        std::fs::create_dir_all(&first).unwrap();
        std::fs::create_dir_all(&second).unwrap();
        std::fs::create_dir(&state).unwrap();
        let policy = storage::policy::Policy::default();
        let limit = 30 * disk::MIB;
        let promised = 12 * disk::MIB;
        let chunk = 10 * disk::MIB;

        let first_admission = Admission::new(&data, &state, &first, &data, limit, &policy).unwrap();
        let first_reservation = disk::Preparation::reserve_staging(
            &state,
            &crate::config::id(),
            promised,
            &data,
            &first,
            None,
        )
        .await
        .unwrap();
        let mut first_admission = first_admission
            .with_new_reservation(&first_reservation)
            .unwrap();
        let second_admission =
            Admission::new(&data, &state, &second, &data, limit, &policy).unwrap();
        let second_reservation = disk::Preparation::reserve_staging(
            &state,
            &crate::config::id(),
            promised,
            &data,
            &second,
            None,
        )
        .await
        .unwrap();
        let mut second_admission = second_admission
            .with_new_reservation(&second_reservation)
            .unwrap();

        let bytes = vec![7; chunk as usize];
        for (admission, target) in [
            (&mut first_admission, &first),
            (&mut second_admission, &second),
        ] {
            admission.admit(chunk).unwrap();
            std::fs::write(target.join("payload"), &bytes).unwrap();
            admission.observation.at = Instant::now() - Duration::from_secs(1);
        }

        assert_eq!(disk::usage_sync(&data, &state).unwrap(), 2 * promised);
        first_admission.admit(promised - chunk).unwrap();
        second_admission.admit(promised - chunk).unwrap();
    }

    #[tokio::test]
    #[ignore = "requires the disposable ext4 quota pool with a privileged parent"]
    async fn kernel_privileged_parent_cannot_bypass_writer_quotas() {
        assert_eq!(
            std::env::var("CAIRN_NATIVE_DISPOSABLE_HOST").as_deref(),
            Ok("1")
        );
        assert_eq!(unsafe { libc::geteuid() }, 0);
        let status = std::fs::read_to_string("/proc/thread-self/status").unwrap();
        let caps = status
            .lines()
            .find_map(|line| line.strip_prefix("CapEff:\t"))
            .unwrap();
        assert_ne!(
            u64::from_str_radix(caps, 16).unwrap() & (1 << 24),
            0,
            "fixture masked the parent capability"
        );
        let state = PathBuf::from(std::env::var_os("CAIRN_NATIVE_QUOTA_TEST_STATE").unwrap());
        super::super::quota::require(&state).unwrap();
        for inodes in [false, true] {
            let run = crate::config::id();
            let control = state.join("native").join(&run);
            crate::skills::private_dir(&control).await.unwrap();
            let workload = super::super::workspace::workload(&state, &run).unwrap();
            crate::skills::private_dir(&workload).await.unwrap();
            super::super::quota::prepare(&state, &workload, 4 * disk::MIB)
                .await
                .unwrap();
            let target = workload.clone();
            write((), async move {
                let refused = |error: std::io::Error| {
                    assert!(matches!(
                        error.raw_os_error(),
                        Some(libc::EDQUOT | libc::ENOSPC)
                    ));
                };
                let payload: &[u8] = if inodes { &[] } else { &[42; 65536] };
                // Threads started here inherit the boundary. The calling thread
                // writes nothing, so only they can reach it.
                let caller = std::thread::current().id();
                let written = crate::parallel::for_each(
                    10_000,
                    &crate::parallel::Foreground,
                    || (),
                    |(), index| {
                        if std::thread::current().id() == caller {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                            return Ok(());
                        }
                        std::fs::write(target.join(format!("thread-{index}")), payload)
                    },
                );
                refused(written.expect_err("a writer thread bypassed the quota"));

                for entry in std::fs::read_dir(&target)? {
                    std::fs::remove_file(entry?.path())?;
                }
                let written = (0..10_000).try_for_each(|index| {
                    std::fs::write(target.join(format!("entry-{index}")), payload)
                });
                refused(written.expect_err("the writer bypassed the quota"));
                Ok(())
            })
            .await
            .unwrap();
            super::super::quota::retire(&control).await.unwrap();
            assert!(!workload.exists());
        }
    }

    #[tokio::test]
    async fn owned_writer_runtime_drains_work_before_releasing_ownership() {
        struct Owner(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for Owner {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let released = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let checked = released.clone();
        write(Owner(released.clone()), async move {
            tokio::task::spawn_blocking(move || {
                assert!(!checked.load(std::sync::atomic::Ordering::SeqCst));
                let status = std::fs::read_to_string("/proc/thread-self/status").unwrap();
                let capabilities = status
                    .lines()
                    .find_map(|line| line.strip_prefix("CapEff:\t"))
                    .unwrap();
                assert_eq!(
                    u64::from_str_radix(capabilities, 16).unwrap() & (1 << 24),
                    0
                );
            })
            .await
            .unwrap();
            Ok(())
        })
        .await
        .unwrap();
        assert!(released.load(std::sync::atomic::Ordering::SeqCst));
    }

    // Admission subtracts process-wide pending cache writes. A concurrent
    // storage write in another test would consume these exact margins.
    #[test]
    fn own_reservation_is_not_charged_twice_while_foreign_reservations_remain() {
        crate::test_process::run_ignored(
            "native::ingress::tests::own_reservation_is_not_charged_twice_while_foreign_reservations_remain_child",
        );
    }

    #[tokio::test]
    #[ignore = "executed by its isolated parent"]
    async fn own_reservation_is_not_charged_twice_while_foreign_reservations_remain_child() {
        let state = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let own = super::super::disk::Preparation::reserve(
            state.path(),
            &crate::config::id(),
            3 * disk::MIB,
        )
        .await
        .unwrap();
        let foreign = super::super::disk::Preparation::reserve(
            state.path(),
            &crate::config::id(),
            2 * disk::MIB,
        )
        .await
        .unwrap();
        let used = disk::usage_sync(data.path(), state.path()).unwrap();
        let policy =
            storage::policy::for_node(&serde_json::json!({"reserveMiB": 64, "reservePercent": 1}))
                .unwrap();
        let target = state.path().join("incoming");
        let mut admission = Admission::new(
            data.path(),
            state.path(),
            &target,
            state.path(),
            used + disk::MIB,
            &policy,
        )
        .unwrap()
        .with_reservation(&own, true)
        .unwrap();
        admission.admit(own.bytes).unwrap();
        assert_eq!(admission.admit(1).unwrap_err().status, 507);
        drop((own, foreign));
    }

    #[test]
    fn preparation_debits_are_enforced_before_allocating_and_reserve_changes_are_immediate() {
        crate::test_process::run_ignored(
            "native::ingress::tests::preparation_debits_are_enforced_before_allocating_and_reserve_changes_are_immediate_child",
        );
    }

    #[test]
    #[ignore = "executed by its isolated parent"]
    fn preparation_debits_are_enforced_before_allocating_and_reserve_changes_are_immediate_child() {
        let state = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let target = state.path().join("environments").join("private-build");
        let policy = storage::policy::for_node(&serde_json::json!({
            "reserveMiB": 64,
            "reservePercent": 1,
        }))
        .unwrap();
        let used = disk::usage_sync(data.path(), state.path()).unwrap();
        let mut admission = Admission::new(
            data.path(),
            state.path(),
            &target,
            state.path(),
            used + 3 * disk::MIB,
            &policy,
        )
        .unwrap();
        admission.admit(disk::MIB).unwrap();
        admission.admit(disk::MIB).unwrap();
        assert_eq!(admission.admit(1).unwrap_err().status, 507);
        assert!(!target.exists(), "admission wrote a partial before refusal");
        admission.observation.at = Instant::now() - Duration::from_secs(1);
        assert_eq!(admission.admit(1).unwrap_err().status, 507);
        assert_eq!(admission.observation.outstanding, 2 * disk::MIB);

        let (total, _) = storage::policy::physical_space(state.path()).unwrap();
        let mut reserve = policy.clone();
        reserve.reserve_mi_b = total / disk::MIB + 1;
        std::fs::write(
            state.path().join("storage-policy.json"),
            serde_json::to_vec(&reserve).unwrap(),
        )
        .unwrap();
        assert_eq!(admission.admit(0).unwrap_err().status, 507);
    }
}
