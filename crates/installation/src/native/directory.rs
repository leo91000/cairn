//! Retained native directories.
use super::{atomic_write, quota, workspace};
#[cfg(not(target_os = "linux"))]
use crate::linux_abi as libc;
use crate::{
    error::{Error, Result},
    skills::private_dir,
    storage::{
        self, environment,
        status::{DiskStatus, StorageMode},
    },
    validation::text,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
};
use tokio_util::sync::CancellationToken;

/// Where a native conversation keeps its retained files: one data directory,
/// on the workload's filesystem, holding its home, workspaces and output.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct View {
    pub data: PathBuf,
    pub home: PathBuf,
    pub workspace: PathBuf,
    pub output: PathBuf,
}

/// Bind mounts give a Linux workload its own paths. On a Mac the same files are
/// at the path that the workload sees, so their names follow that path.
#[cfg(not(target_os = "macos"))]
const WORKSPACES: &str = "workspaces";
#[cfg(target_os = "macos")]
const WORKSPACES: &str = "workspace";

fn data_directory(workload: &Path) -> PathBuf {
    if cfg!(target_os = "macos") {
        return workload.to_owned();
    }
    workload.join("data")
}

impl View {
    pub(super) fn at(data: &Path) -> Self {
        Self {
            data: data.to_owned(),
            home: data.join("home"),
            workspace: data.join(WORKSPACES),
            output: data.join("output"),
        }
    }

    /// Each privilege mode keeps its own Docker store.
    pub(super) fn docker_data(&self, administrator: bool) -> PathBuf {
        self.data.join(if administrator {
            "docker-administrator"
        } else {
            "docker"
        })
    }
}

/// Earlier nodes also recorded this layout in `view.json`, which is never read.
pub(crate) fn view(state: &Path, run: &str) -> Result<View> {
    Ok(View::at(&data_directory(&workspace::workload(state, run)?)))
}

pub(crate) const DISK_BUSY: &str = "Native disk is active.";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Completion {
    Flushed,
    Aborted,
    FailedFlush,
}

impl Completion {
    pub fn exit_code(self, previous: i32) -> i32 {
        if self == Self::FailedFlush {
            return crate::runner::CONTROLLER_FAILED;
        }
        previous
    }
}

pub async fn sync(path: &Path) -> Result<()> {
    sync_io(path).await.map_err(Into::into)
}

pub(super) async fn sync_io(path: &Path) -> std::io::Result<()> {
    let directory = tokio::fs::File::open(path).await?.into_std().await;
    sync_opened(directory).await
}

/// syncfs reports a filesystem writeback error recorded after the descriptor's
/// last check, but a descriptor opened late starts past any error another
/// syncfs caller has already seen. Open the directory before writing a tree so
/// concurrent syncfs callers on the same filesystem cannot hide its errors.
pub(crate) async fn sync_opened(directory: std::fs::File) -> std::io::Result<()> {
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        use std::os::fd::AsRawFd;
        require_writable(&directory)?;
        if unsafe { libc::syncfs(directory.as_raw_fd()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        // An error can shut down ext4 or make it emergency read-only during
        // this very flush, while syncfs still returns success and statvfs may
        // not report read-only. ext4 refuses fsync in both states, and it costs
        // little once syncfs has committed the journal.
        directory.sync_all()?;
        require_writable(&directory)
    })
    .await
    .map_err(std::io::Error::other)?
}

pub(super) fn require_writable(directory: &std::fs::File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;

    // Native workspaces are mounted writable. ext4 can return success from
    // syncfs after shutdown, so a read-only mount is also a terminal failure.
    let mut status = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::fstatvfs(directory.as_raw_fd(), status.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    if unsafe { status.assume_init() }.f_flag & libc::ST_RDONLY != 0 {
        return Err(std::io::Error::from_raw_os_error(libc::EROFS));
    }
    Ok(())
}

#[cfg(test)]
pub async fn initialize(state: &Path, run: &str, plan: &Value, budget: u64) -> Result<()> {
    initialize_admitted(
        state,
        run,
        plan,
        budget,
        None,
        std::sync::Arc::new(std::sync::Mutex::new(|_| Ok(()))),
    )
    .await
}

pub(super) struct SeedOwner<'a> {
    pub identity: &'a super::identity::Identity,
    pub trace: &'a super::bootstrap::Trace,
    pub stop: &'a CancellationToken,
}

pub(super) async fn initialize_admitted<F>(
    state: &Path,
    run: &str,
    plan: &Value,
    budget: u64,
    owner: Option<SeedOwner<'_>>,
    admit: std::sync::Arc<std::sync::Mutex<F>>,
) -> Result<()>
where
    F: FnMut(u64) -> Result<()> + Send + 'static,
{
    let root = workspace::directory(state, run)?;
    let data = view(state, run)?.data;
    if root.join("block-initialized").exists() {
        return Ok(());
    }
    if !data.join(".cairn-seed-complete").exists() {
        // Staging relied on a retained disk and brought no project files. Its
        // import directories are empty and must never become the workspace.
        if plan["workspaceSeeded"] == false && !plan["nativeProjectArchives"].is_array() {
            return Err(Error::conflict(
                "Resuming requires an initialized native disk; source files are preserved.",
            ));
        }
        // No writer has been admitted while block-seeding is present. Build the
        // initial contents off to one side and install only a complete copy.
        // Observe writeback errors from the first extracted byte, including
        // errors already observed by another pool user during preparation.
        let writeback = tokio::fs::File::open(&data).await?.into_std().await;
        let staged = data.join(".cairn-initial-seed");
        if staged.exists() {
            tokio::fs::remove_dir_all(&staged).await?;
        }
        admit.lock().map_err(Error::internal)?(5120)?;
        private_dir(&staged).await?;
        let workspace_target = data.join(WORKSPACES);
        let prepared = async {
            let seed = crate::microvm::plan::Plan::new(plan.clone());
            let source = seed
                .imports()
                .find(|import| import.target == text(plan, "projectRoot"))
                .ok_or_else(|| Error::bad("Missing native workspace seed."))?;
            if !crate::project_archives::initialize_admitted(
                plan,
                source.source,
                &staged.join(WORKSPACES),
                budget,
                admit.clone(),
            )
            .await?
            {
                workspace::copy_admitted(
                    source.source,
                    &staged.join(WORKSPACES),
                    budget,
                    // `writeback` is synced before the completion marker.
                    workspace::CopyDurability::CallerBarrier,
                    &mut |bytes| admit.lock().map_err(Error::internal)?(bytes),
                )
                .await?;
            }
            if let Some(owner) = &owner {
                owner.trace.phase(super::bootstrap::Phase::SeedOwnership);
                super::identity::assign_seed(
                    &staged.join(WORKSPACES),
                    owner.identity,
                    owner.trace,
                    owner.stop,
                )?;
                owner
                    .trace
                    .phase(super::bootstrap::Phase::FilesystemInitialize);
            }
            for name in ["home", "output"] {
                admit.lock().map_err(Error::internal)?(5120)?;
                private_dir(&data.join(name)).await?;
            }
            if workspace_target.try_exists()? {
                tokio::fs::remove_dir_all(&workspace_target).await?;
            }
            tokio::fs::rename(staged.join(WORKSPACES), &workspace_target).await?;
            Ok::<_, Error>(())
        }
        .await;
        if let Err(error) = prepared {
            // Admission counts retained quota before it can enter this
            // function again. Release only this unpublished seed now.
            tokio::fs::remove_dir_all(&staged).await?;
            return Err(error);
        }
        let marker = data.join(".cairn-seed-complete");
        let publication = async {
            if let Some(owner) = &owner {
                owner.trace.phase(super::bootstrap::Phase::SeedWriteback);
            }
            admit.lock().map_err(Error::internal)?(5120)?;
            // Only a durable seed may suppress extraction after a crash. This one
            // barrier covers every file and directory: syncing them separately
            // first would queue thousands of flushes behind a busy disk.
            sync_opened(writeback).await?;
            atomic_write(&marker, run.as_bytes()).await
        }
        .await;
        if let Err(error) = publication {
            // A parent sync may fail after the marker became visible. Never
            // remove its workspace in that case, or when visibility is unknown.
            if !marker.try_exists()? {
                tokio::fs::remove_dir_all(&workspace_target).await?;
                tokio::fs::remove_dir_all(&staged).await?;
            }
            return Err(error);
        }
        tokio::fs::remove_dir_all(staged).await?;
    }
    atomic_write(&root.join("block-initialized"), b"1").await?;
    atomic_write(&root.join("initialized"), b"1").await?;
    // The native host supervisor keeps the release this names installed.
    atomic_write(
        &root.join("runtime.json"),
        &serde_json::to_vec(&format(plan))?,
    )
    .await?;
    tokio::fs::remove_file(root.join("block-seeding")).await?;
    // Pins protect an archive only until the private disk is durably complete.
    // Retaining them for every conversation would prevent cache reclamation.
    if plan["nativeProjectArchives"].is_array() {
        let seed = crate::microvm::plan::Plan::new(plan.clone());
        if let Some(source) = seed
            .imports()
            .find(|import| import.target == text(plan, "projectRoot"))
            && let Some(parent) = source.source.parent()
        {
            match tokio::fs::remove_dir_all(parent.join("project-archives")).await {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
    Ok(())
}

pub fn free_bytes(path: &Path) -> Result<u64> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(Error::internal)?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let stat = unsafe { stat.assume_init() };
    Ok(stat.f_bavail.saturating_mul(stat.f_frsize))
}

pub(crate) const STORAGE: &str = "local-directory-v1";

pub struct Volume {
    root: PathBuf,
    state: PathBuf,
    pub stop: CancellationToken,
    paused: AtomicBool,
    pause_pending: AtomicBool,
    pressure: AtomicU8,
    observed: AtomicU64,
}

impl Volume {
    pub fn set_paused(&self, value: bool) {
        self.paused.store(value, Ordering::Release);
    }

    pub fn cpu_pause_reason(&self) -> Result<Option<&'static str>> {
        if crate::nodes::boot_ms().saturating_sub(self.observed.load(Ordering::Acquire)) > 15_000 {
            return Ok(Some("storage-observation"));
        }
        Ok(match self.pressure.load(Ordering::Acquire) {
            0 => None,
            1 => Some("disk-space"),
            _ => Some("storage-observation"),
        })
    }

    pub fn paused(&self) -> bool {
        self.paused.load(Ordering::Acquire)
    }

    pub(super) fn set_pause_pending(&self, pending: bool) {
        self.pause_pending.store(pending, Ordering::Release);
    }

    pub(super) fn blocks_control(&self) -> bool {
        self.pause_pending.load(Ordering::Acquire)
            || self.paused()
            || matches!(self.cpu_pause_reason(), Ok(Some(_)))
    }

    pub fn limit_backing(&self, bytes: u64) -> Result<()> {
        quota::limit(&self.root, bytes)
    }
}

pub struct Handle {
    pub volume: Arc<Volume>,
    pub filesystem: Arc<AtomicU64>,
    pub mount: tokio::sync::Mutex<Mounted>,
    pub(super) ingress: Arc<tokio::sync::Mutex<()>>,
}

impl Handle {
    pub fn new(mount: Mounted) -> Self {
        observe(Arc::downgrade(&mount.volume));
        Self {
            volume: mount.volume.clone(),
            filesystem: mount.filesystem.clone(),
            mount: tokio::sync::Mutex::new(mount),
            ingress: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    pub async fn fence_consumers(&self) -> Result<()> {
        super::systemd::directory_consumers::stop(&self.volume.root).await
    }

    pub async fn abort_io(&self) -> Result<()> {
        self.volume.stop.cancel();
        self.mount.lock().await.aborted = true;
        Ok(())
    }
}

pub struct Mounted {
    volume: Arc<Volume>,
    filesystem: Arc<AtomicU64>,
    owner: environment::OwnerLease,
    _physical: crate::file_lock::Guard,
    aborted: bool,
}

impl Mounted {
    pub async fn grow(&mut self, bytes: u64) -> Result<()> {
        if self.aborted || self.volume.stop.is_cancelled() {
            return Err(Error::unavailable("Native directory is closing."));
        }
        if bytes < self.filesystem.load(Ordering::Acquire) {
            return Err(Error::conflict(
                "Native quota cannot shrink retained capacity.",
            ));
        }
        quota::limit(&self.volume.root, bytes)?;
        atomic_write(
            &self.owner.directory.join("directory-limit"),
            bytes.to_string().as_bytes(),
        )
        .await?;
        self.filesystem.store(bytes, Ordering::Release);
        Ok(())
    }

    pub async fn close(&mut self) -> Result<Completion> {
        super::systemd::directory_consumers::stop(&self.volume.root).await?;
        let completion = if self.aborted {
            Completion::Aborted
        } else {
            match sync_io(&self.volume.root).await {
                Ok(()) => Completion::Flushed,
                Err(error) if matches!(error.raw_os_error(), Some(libc::EROFS | libc::EIO)) => {
                    tracing::error!(%error, "Fenced native directory flush failed; retaining the filesystem crash prefix");
                    Completion::FailedFlush
                }
                Err(error) => return Err(error.into()),
            }
        };
        if completion != Completion::FailedFlush {
            retire_temporary(
                &self.volume.root,
                &workspace::control_for_workload(&self.volume.root)?,
            )
            .await?;
        }
        let record = async {
            let control = workspace::control_for_workload(&self.volume.root)?;
            let attempt = tokio::fs::read_to_string(control.join("attempt")).await?;
            super::capacity::record_retained(
                &self.owner.directory,
                &attempt,
                quota::usage(&self.volume.root)?,
            )
            .await
        }
        .await;
        if let Err(error) = record {
            tracing::warn!(message = %error.message, "Native retained capacity credit unavailable");
        }
        self.volume.stop.cancel();
        Ok(completion)
    }
}

pub async fn exists(state: &Path, run: &str) -> Result<bool> {
    let directory = environment::directory(state, run)?;
    Ok(directory.join("directory.json").exists())
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ArchiveSeed {
    New,
    Extract,
    Retained,
}

/// Whether the conversation's private filesystem finished its initialization.
/// Project seeds are never read again after that.
pub(crate) fn initialized(state: &Path, run: &str) -> Result<bool> {
    let marker = workspace::directory(state, run)?.join("block-initialized");
    Ok(marker.try_exists()?)
}

/// Directory publication can precede extraction on the cold path, or follow
/// a complete private base clone. Only a new directory can claim a base.
pub(crate) async fn archive_seed(state: &Path, run: &str) -> Result<ArchiveSeed> {
    if initialized(state, run)? {
        return Ok(ArchiveSeed::Retained);
    }
    if !exists(state, run).await? {
        return Ok(ArchiveSeed::New);
    }
    if view(state, run)?
        .data
        .join(".cairn-seed-complete")
        .try_exists()?
    {
        return Ok(ArchiveSeed::Retained);
    }
    Ok(ArchiveSeed::Extract)
}

pub async fn mount(
    state: &Path,
    run: &str,
    plan: &Value,
    stop: &CancellationToken,
) -> Result<Mounted> {
    super::cleanup::check(state, run)?;
    if stop.is_cancelled() {
        return Err(Error::unavailable("Native preparation stopped."));
    }
    let root = workspace::directory(state, run)?;
    private_dir(&root).await?;
    let bytes = plan["resources"]["diskMiB"]
        .as_u64()
        .and_then(|size| size.checked_mul(super::disk::MIB))
        .ok_or_else(|| Error::bad("Missing native directory allowance."))?;
    let workload = workspace::workload(state, run)?;
    workspace::require_no_mounts(&workload)?;
    let saved = environment::directory(state, run)?;
    if saved.join("directory.json").exists() && root.join("block-initialized").exists() {
        require_retained_tree(&workload)?;
    }
    let owner = environment::ownership(state, run, DISK_BUSY).await?;
    let physical = crate::file_lock::exclusive(&owner.directory.join("lock"), DISK_BUSY)?;
    if root.join("block-initialized").exists() && !owner.directory.join("directory.json").exists() {
        return Err(Error::conflict(
            "Native directory metadata is missing; recover or expire the environment explicitly before starting a new one.",
        ));
    }
    let runtime = format(plan);
    let marker = owner.directory.join("directory.json");
    if marker.exists() {
        let previous: Value = serde_json::from_slice(&tokio::fs::read(&marker).await?)?;
        if ["backend", "storage", "os", "arch"]
            .iter()
            .any(|key| previous[*key] != runtime[*key])
        {
            return Err(Error::conflict("Native directory platform changed."));
        }
    }
    let policy: storage::policy::Policy =
        serde_json::from_value(plan["storage"]["policy"].clone())?;
    policy.validate().map_err(Error::bad)?;
    if !owner.directory.join("directory.json").exists() {
        // Acquire both ownership fences before classifying retained bytes. An
        // active/preparing owner must keep the existing busy/stop semantics.
        require_fresh(&owner.directory, &root, &workload)?;
    }
    private_dir(&workload).await?;
    let saved_limit = owner.directory.join("directory-limit");
    if let Ok(value) = tokio::fs::read_to_string(&saved_limit).await
        && value.parse::<u64>().map_err(Error::internal)? > bytes
    {
        return Err(Error::conflict(
            "Native reservation is smaller than its retained allowance; reconcile the grant before resuming.",
        ));
    }
    quota::prepare(state, &workload, bytes).await?;
    private_dir(&data_directory(&workload)).await?;
    publish_format(&owner.directory, &root, plan, bytes).await?;
    if !root.join("block-initialized").exists() {
        atomic_write(&root.join("block-seeding"), b"1").await?;
    }
    Ok(Mounted {
        volume: Arc::new(Volume {
            root: workload,
            state: state.to_owned(),
            stop: CancellationToken::new(),
            paused: AtomicBool::new(false),
            pause_pending: AtomicBool::new(false),
            pressure: AtomicU8::new(2),
            observed: AtomicU64::new(crate::nodes::boot_ms()),
        }),
        filesystem: Arc::new(AtomicU64::new(bytes)),
        owner,
        _physical: physical,
        aborted: false,
    })
}

pub(super) fn format(plan: &Value) -> Value {
    json!({
        "backend": "native",
        "storage": STORAGE,
        "os": crate::host::OS,
        "arch": crate::host::ARCH,
        "runtimeId": plan["runtimeId"]
    })
}

/// Caller owns the environment lease, and data publication is already durable.
/// The format marker, which every reader finds in the environment directory,
/// is synced before the allowance it records, so an interrupted publication
/// is recognized as this format and can record the allowance again.
pub(super) async fn publish_format(
    directory: &Path,
    root: &Path,
    plan: &Value,
    bytes: u64,
) -> Result<()> {
    tokio::fs::File::open(root).await?.sync_all().await?;
    tokio::fs::File::open(root.parent().unwrap())
        .await?
        .sync_all()
        .await?;
    atomic_write(
        &directory.join("directory.json"),
        &serde_json::to_vec(&format(plan))?,
    )
    .await?;
    tokio::fs::File::open(directory).await?.sync_all().await?;
    tokio::fs::File::open(directory.parent().unwrap())
        .await?
        .sync_all()
        .await?;
    atomic_write(
        &directory.join("directory-limit"),
        bytes.to_string().as_bytes(),
    )
    .await?;
    tokio::fs::File::open(directory).await?.sync_all().await?;
    Ok(())
}

pub(super) struct CopyCapacity {
    state: PathBuf,
    workload: PathBuf,
    required: u64,
    fallback: storage::policy::Policy,
    reserved: u64,
    shared_blocks: bool,
    progress: Option<(super::disk::PreparationProgress, u64)>,
}

impl CopyCapacity {
    pub(super) fn new(
        state: &Path,
        workload: &Path,
        required: u64,
        fallback: storage::policy::Policy,
    ) -> Self {
        Self {
            state: state.to_owned(),
            workload: workload.to_owned(),
            required,
            fallback,
            reserved: 0,
            shared_blocks: false,
            progress: None,
        }
    }

    pub(super) fn with_reservation(
        mut self,
        reservation: Option<&super::disk::Preparation>,
    ) -> Result<Self> {
        if let Some(reservation) = reservation {
            self.reserved = reservation.bytes;
            let allocated = quota::usage(&self.workload)?;
            self.progress = Some((reservation.progress()?, allocated));
        }
        Ok(self)
    }

    pub(super) fn with_shared_blocks(mut self, shared_blocks: bool) -> Self {
        self.shared_blocks = shared_blocks;
        self
    }

    pub(super) async fn check(&self) -> Result<()> {
        self.check_pressure(true).await
    }

    async fn check_pressure(&self, before_copy: bool) -> Result<()> {
        let workload = self.workload.clone();
        let allocated = tokio::task::spawn_blocking(move || quota::usage(&workload))
            .await
            .map_err(Error::internal)??;
        let remaining = if self.shared_blocks {
            // XFS charges shared data to the project, so a gain in that
            // counter does not prove this copy used its physical reservation.
            // The initial check covers the estimate. Once writes begin, space
            // already spent is visible in statvfs. Adding the whole estimate
            // to that sample would require headroom for the same work twice.
            if before_copy { self.required } else { 0 }
        } else {
            if let Some((progress, initial_bytes)) = &self.progress {
                progress.credit(allocated.saturating_sub(*initial_bytes).min(self.required))?;
            }
            self.required.saturating_sub(allocated)
        };
        let own = self
            .progress
            .as_ref()
            .map(|(progress, _)| progress.path.as_path());
        check_copy_headroom(&self.state, remaining, &self.fallback, self.reserved, own).await
    }

    pub(super) fn finish_copy(&self) -> Result<()> {
        if let Some((progress, _)) = &self.progress {
            progress.credit(self.required)?;
        }
        Ok(())
    }
}

async fn check_copy_headroom(
    state: &Path,
    remaining: u64,
    fallback: &storage::policy::Policy,
    reserved: u64,
    own: Option<&Path>,
) -> Result<()> {
    let state = state.to_owned();
    let fallback = fallback.clone();
    let own = own.map(Path::to_owned);
    let sample = tokio::task::spawn_blocking(move || -> Result<()> {
        let physical = super::disk::data_pool_headroom(&state, &fallback, own.as_deref())?;
        let shared = match std::fs::read(state.join(crate::microvm::budget::FILE)) {
            Ok(bytes) => {
                let budget = super::native_budget(&serde_json::from_slice(&bytes)?)?;
                crate::microvm::budget::invalidate_disk_usage(&state)?;
                let used =
                    crate::microvm::budget::committed_disk_bytes(&state)?.saturating_sub(reserved);
                (budget.limits.disk_mi_b * super::disk::MIB).saturating_sub(used)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => u64::MAX,
            Err(error) => return Err(error.into()),
        };
        if remaining.saturating_add(super::disk::MIB) > physical.min(shared) {
            return Err(Error::new(
                507,
                "Native conversion needs replacement headroom within the shared budget and data-pool reserve; source retained.",
            ));
        }
        Ok(())
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), sample)
        .await
        .map_err(|_| {
            Error::unavailable(
                "Native conversion capacity observations are stale; source retained.",
            )
        })?
        .map_err(Error::internal)?
}

/// XFS also exposes POSIX ACLs to root as these trusted attributes. ACLs are
/// copied and compared as `system.posix_acl_*`; the mirrors would otherwise make
/// an ext4 source differ from its XFS copy, or be written verbatim onto ext4.
pub(super) const XFS_ACL_MIRRORS: [&str; 2] = [
    "--filter=-x trusted.SGI_ACL_FILE",
    "--filter=-x trusted.SGI_ACL_DEFAULT",
];

/// `reflink` selects a block-sharing clone; the caller probed that the source
/// and target pool supports it. Otherwise every byte is copied and checksummed.
pub(super) async fn copy_verified(
    source: &Path,
    target: &Path,
    stop: &CancellationToken,
    capacity: &CopyCapacity,
    reflink: bool,
) -> Result<()> {
    copy_verified_with_capacity(source, target, stop, Some(capacity), reflink).await
}

#[cfg(test)]
pub(super) async fn copy_unbudgeted(
    source: &Path,
    target: &Path,
    stop: &CancellationToken,
    reflink: bool,
) -> Result<()> {
    copy_verified_with_capacity(source, target, stop, None, reflink).await
}

async fn copy_verified_with_capacity(
    source: &Path,
    target: &Path,
    stop: &CancellationToken,
    capacity: Option<&CopyCapacity>,
    reflink: bool,
) -> Result<()> {
    let mut copy = if reflink {
        // Copies the contents of `source` into the existing `target`, like the
        // rsync `source/` form. `mode` carries ACLs; `links` keeps hard links;
        // shared extents keep holes, so no sparse handling is needed.
        let mut copy = tokio::process::Command::new("cp");
        copy.args([
            "--reflink=always",
            "--no-dereference",
            "--recursive",
            "--preserve=mode,ownership,timestamps,links,xattr",
            "--no-target-directory",
            "--",
        ])
        .arg(source)
        .arg(target);
        copy
    } else {
        let mut copy = tokio::process::Command::new("rsync");
        copy.args(["-aHAX", "--numeric-ids", "--sparse"])
            .args(XFS_ACL_MIRRORS)
            .arg("--")
            .arg(format!("{}/", source.display()))
            .arg(target);
        copy
    };
    // The exec child retains ownership/xattr privileges but cannot bypass quotas.
    unsafe {
        copy.pre_exec(|| {
            if libc::geteuid() == 0
                && (libc::prctl(libc::PR_CAPBSET_DROP, 24, 0, 0, 0) != 0
                    || libc::prctl(libc::PR_CAP_AMBIENT, libc::PR_CAP_AMBIENT_LOWER, 24, 0, 0) != 0)
            {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    // No per-file fsync: on a loop-backed pool each one costs a host journal
    // commit. One syncfs barrier flushes the copy, and every caller publishes
    // it only after this returns. The descriptor is opened before the copy so
    // writeback errors during it reach this barrier.
    let barrier = tokio::fs::File::open(target).await?.into_std().await;
    copy_status(copy, stop, capacity, true).await?;
    // A reflinked file's data extents are the source's by construction: verify
    // names, types, sizes, times, modes, owners, links, ACLs and xattrs only.
    // The copy's final capacity check has just run; the verifier allocates
    // nothing, and is still monitored and checked when it finishes.
    verify_copy_with_capacity(source, target, stop, capacity, !reflink, false).await?;
    sync_opened(barrier).await.map_err(Into::into)
}

pub(super) async fn verify_copy(
    source: &Path,
    target: &Path,
    stop: &CancellationToken,
    capacity: &CopyCapacity,
) -> Result<()> {
    verify_copy_with_capacity(source, target, stop, Some(capacity), true, true).await
}

async fn verify_copy_with_capacity(
    source: &Path,
    target: &Path,
    stop: &CancellationToken,
    capacity: Option<&CopyCapacity>,
    checksum: bool,
    check_first: bool,
) -> Result<()> {
    let mut verify = tokio::process::Command::new("rsync");
    verify
        .args([
            if checksum { "-aHAXnc" } else { "-aHAXn" },
            "--numeric-ids",
            "--delete",
            "--itemize-changes",
        ])
        .args(XFS_ACL_MIRRORS)
        .arg("--")
        .arg(format!("{}/", source.display()))
        .arg(target);
    copy_status(verify, stop, capacity, check_first).await
}

/// rsync and cp are local trusted programs; every command is quiet on success.
/// Keep its leader unreaped until stdout closes, so cancellation can signal
/// only its original process group while that leader's PID cannot be recycled.
/// `check_first` may be false only right after another monitored command's
/// final capacity check.
async fn copy_status(
    mut command: tokio::process::Command,
    stop: &CancellationToken,
    capacity: Option<&CopyCapacity>,
    check_first: bool,
) -> Result<()> {
    use tokio::io::AsyncReadExt;
    if check_first && let Some(capacity) = capacity {
        capacity.check().await?;
    }
    if stop.is_cancelled() {
        return Err(Error::unavailable("Native copy stopped; source retained."));
    }
    let mut child = command
        .process_group(0)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()?;
    let mut output = child
        .stdout
        .take()
        .ok_or_else(|| Error::unavailable("Native copy output was not acquired."))?;
    let mut one = [0_u8; 1];
    let mut closed = false;
    let mut interval = tokio::time::interval(std::time::Duration::from_millis(250));
    let result = loop {
        tokio::select! {
            () = stop.cancelled() => {
                break Err(Error::unavailable("Native copy stopped; source retained."));
            },
            result = output.read(&mut one), if !closed => {
                match result {
                    Ok(0) => closed = true,
                    Ok(_) => {
                        break Err(Error::conflict("Native copy verification reported differences; source retained."));
                    },
                    Err(error) => break Err(error.into()),
                }
            },
            status = child.wait(), if closed => {
                break status.map_err(Into::into);
            },
            _ = interval.tick(), if capacity.is_some() => {
                if let Some(capacity) = capacity
                    && let Err(error) = capacity.check_pressure(false).await
                {
                    break Err(error);
                }
            }
        }
    };
    let status = match result {
        Ok(status) => status,
        Err(error) => {
            // Child has not been reaped on these branches. Its numeric PID
            // still pins the process-group identity established before exec.
            if let Some(pid) = child.id()
                && unsafe { libc::kill(-(pid as i32), libc::SIGKILL) } != 0
                && std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
            {
                tracing::warn!(
                    "Native copy group signalling failed; ownership retained while waiting"
                );
            }
            // Keep the leader unreaped while its group identity is needed to
            // inventory children, including a receiver blocked in filesystem IO.
            if let Some(pid) = child.id() {
                let mut warning = tokio::time::Instant::now();
                loop {
                    let observation = copy_group_remaining(pid);
                    if matches!(&observation, Ok(0)) {
                        break;
                    }
                    if tokio::time::Instant::now() >= warning {
                        match observation {
                            Ok(remaining) => tracing::warn!(
                                remaining,
                                "Native copy descendants remain unsettled; ownership retained"
                            ),
                            Err(error) => {
                                tracing::warn!(%error, "Native copy descendant inventory is uncertain; ownership retained");
                            }
                        }
                        warning = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                }
            }
            loop {
                match tokio::time::timeout(std::time::Duration::from_secs(5), child.wait()).await {
                    Ok(result) => {
                        result?;
                        break;
                    }
                    Err(_) => tracing::warn!(
                        "Native copy retirement is pending; source and ownership retained"
                    ),
                }
            }
            return Err(error);
        }
    };
    if !status.success() {
        return Err(Error::unavailable(format!(
            "Native copy failed ({status}); source retained."
        )));
    }
    if let Some(capacity) = capacity {
        capacity.check_pressure(false).await?;
    }
    Ok(())
}

fn copy_group_remaining(leader: u32) -> std::io::Result<usize> {
    let mut remaining = 0;
    for entry in std::fs::read_dir("/proc")? {
        let entry = entry?;
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|value| value.parse::<u32>().ok())
        else {
            continue;
        };
        if pid == leader {
            continue;
        }
        let group = unsafe { libc::getpgid(pid as i32) };
        if group < 0 {
            let error = std::io::Error::last_os_error();
            if error.raw_os_error() == Some(libc::ESRCH) {
                continue;
            }
            return Err(error);
        }
        if group != leader as i32 {
            continue;
        }
        let stat = match std::fs::read_to_string(entry.path().join("stat")) {
            Ok(value) => value,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        let tail = stat
            .rsplit_once(") ")
            .ok_or_else(|| std::io::Error::other("Invalid copy process inventory"))?
            .1;
        let mut fields = tail.split_whitespace();
        let state = fields.next();
        let _parent = fields.next();
        let group = fields.next().and_then(|value| value.parse::<u32>().ok());
        if group == Some(leader) && !matches!(state, Some("Z" | "X")) {
            remaining += 1;
        }
    }
    Ok(remaining)
}

pub async fn status(state: &Path, run: &str) -> Result<DiskStatus> {
    if !exists(state, run).await? {
        return Ok(DiskStatus::missing_native_directory());
    }
    let root = workspace::directory(state, run)?;
    let workload = workspace::workload(state, run)?;
    if root.join("block-initialized").exists() && require_retained_tree(&workload).is_err() {
        return Ok(DiskStatus::missing_native_directory());
    }
    Ok(DiskStatus::available(
        StorageMode::Native,
        quota::usage(&workload)?,
    ))
}

/// Recovery has fenced the interrupted unit and its directory consumers.
/// Reclaim a disposable first seed before admission charges quota for its
/// replacement. Never infer that a retained workspace is disposable from
/// the absence of a success marker alone.
async fn recover_unpublished_seed(state: &Path, run: &str) -> Result<()> {
    let control = workspace::directory(state, run)?;
    let seeding = control.join("block-seeding");
    if !seeding.try_exists()? {
        return Ok(());
    }

    let _lease = environment::lock(state, run, DISK_BUSY).await?;
    if !seeding.symlink_metadata()?.is_file()
        || std::fs::read(seeding)? != b"1"
        || control.join("block-initialized").try_exists()?
        || control.join("initialized").try_exists()?
    {
        return Ok(());
    }

    let data = view(state, run)?.data;
    workspace::require_no_mounts(&workspace::workload(state, run)?)?;
    if !data.symlink_metadata()?.is_dir() {
        return Err(Error::conflict("Invalid native seed directory."));
    }
    let staged = data.join(".cairn-initial-seed");
    if !staged.try_exists()? || !staged.symlink_metadata()?.is_dir() {
        return Ok(());
    }
    match data.join(".cairn-seed-complete").symlink_metadata() {
        Ok(_) => return Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }

    // The staging directory survives the rename until after publication.
    // Keep it as evidence until cleanup of the renamed copy is durable.
    let directory = tokio::fs::File::open(&data).await?;
    remove_temporary(&data.join(WORKSPACES)).await?;
    directory.sync_all().await?;
    remove_temporary(&staged).await?;
    directory.sync_all().await?;
    Ok(())
}

pub async fn recover_completed(state: &Path, run: &str, attempt: &str) -> Result<()> {
    if environment::directory(state, run)?
        .join("directory.json")
        .exists()
    {
        let root = workspace::directory(state, run)?;
        let workload = workspace::workload(state, run)?;
        if workload.exists() && !root.join("quota-retirement.json").exists() {
            super::systemd::directory_consumers::stop(&workload).await?;
            recover_unpublished_seed(state, run).await?;
        }
        if workload.exists() {
            sync(&workload).await?;
        }
        // Recovery must settle the same temporary resources as normal close
        // before startup acknowledges this execution and removes its retry flag.
        retire_temporary(&workload, &root).await?;
        atomic_write(&root.join("attempt"), attempt.as_bytes()).await?;
        tokio::fs::File::open(&root).await?.sync_all().await?;
        return Ok(());
    }
    Ok(())
}

pub async fn delete(state: &Path, run: &str) -> Result<()> {
    super::cleanup::check(state, run)?;
    let lease = environment::lock(state, run, DISK_BUSY).await?;
    let root = workspace::directory(state, run)?;
    let workload = workspace::workload(state, run)?;
    if workload.exists()
        && root.join("quota-owner.json").exists()
        && !root.join("quota-retirement.json").exists()
    {
        super::systemd::directory_consumers::stop(&workload).await?;
    }
    super::spares::settle_for_retirement(state, run).await?;
    quota::retire(&root).await?;
    let mut entries = tokio::fs::read_dir(&lease.directory).await?;
    while let Some(entry) = entries.next_entry().await? {
        if !environment::retained(&entry.file_name()) {
            remove_temporary(&entry.path()).await?;
        }
    }
    tokio::fs::File::open(&lease.directory)
        .await?
        .sync_all()
        .await?;
    Ok(())
}

pub async fn usage(state: &Path, run: &str) -> Result<(u64, u64, bool)> {
    let workload = workspace::workload(state, run)?;
    tokio::task::spawn_blocking(move || -> Result<_> {
        let temporary = workload.join("tmp");
        let temporary = if temporary.exists() {
            workspace::measure(&temporary, true)?
        } else {
            0
        };
        let (total, inode_pressure) = quota::monitored_usage(&workload)?;
        Ok((total.saturating_sub(temporary), temporary, inode_pressure))
    })
    .await
    .map_err(Error::internal)?
}

/// Managed temporary files share the workload's quota.
pub fn temporary(state: &Path, run: &str) -> Result<PathBuf> {
    Ok(workspace::workload(state, run)?.join("tmp"))
}

async fn retire_temporary(workload: &Path, control: &Path) -> Result<()> {
    remove_temporary(&workload.join("tmp")).await?;
    // Make the data-filesystem retirement durable before a control-filesystem
    // exit record can suppress subsequent recovery after another crash.
    if workload.exists() {
        tokio::fs::File::open(workload).await?.sync_all().await?;
    }
    remove_temporary(&control.join("docker-runtime")).await?;
    tokio::fs::File::open(control).await?.sync_all().await?;
    Ok(())
}

async fn remove_temporary(path: &Path) -> Result<()> {
    workspace::require_no_mounts(path)?;
    match tokio::fs::symlink_metadata(path).await {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {
            tokio::fs::remove_dir_all(path).await?;
        }
        Ok(_) => tokio::fs::remove_file(path).await?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

pub(super) fn require_fresh(saved: &Path, control: &Path, workload: &Path) -> Result<()> {
    let entries = match std::fs::read_dir(saved) {
        Ok(entries) => Some(entries),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    for entry in entries.into_iter().flatten() {
        let entry = entry?;
        let name = entry.file_name();
        let temporary = name
            .to_str()
            .and_then(|name| name.strip_prefix('.'))
            .and_then(|name| name.strip_suffix(".tmp"))
            .is_some_and(|name| crate::validation::uuid(name).is_ok())
            && entry.file_type()?.is_file();
        if !environment::retained(&name) && !temporary {
            return Err(Error::conflict(
                "Unrecognized retained native storage; recover its source before creating a directory environment.",
            ));
        }
    }
    for name in [
        "data",
        "runtime.json",
        "initialized",
        "block-initialized",
        "block-seeding",
    ] {
        match control.join(name).symlink_metadata() {
            Ok(_) => {
                return Err(Error::conflict(
                    "Native retained data has no recognized source format; recover or expire it explicitly.",
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    // A crash before the first format marker can leave an assigned quota and
    // the newly created empty data directory. It cannot have admitted a writer.
    let present = match std::fs::symlink_metadata(workload) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => true,
        Ok(_) => {
            return Err(Error::conflict(
                "Native workload is not an owned directory.",
            ));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    if present {
        for entry in std::fs::read_dir(workload)? {
            let entry = entry?;
            if entry.file_name() != "data"
                || !entry.file_type()?.is_dir()
                || std::fs::read_dir(entry.path())?.next().is_some()
            {
                return Err(Error::conflict(
                    "Unrecognized native directory contents; retained files were preserved.",
                ));
            }
        }
    }
    Ok(())
}

pub(super) fn require_retained_tree(workload: &Path) -> Result<()> {
    let view = View::at(&data_directory(workload));
    for path in [
        workload,
        &view.data,
        &view.home,
        &view.workspace,
        &view.output,
    ] {
        match std::fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
            Ok(_) => {
                return Err(Error::conflict(
                    "Retained native data was replaced by an unsupported file or alias; recover it before resuming.",
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::conflict(
                    "Retained native data is missing; recover it or explicitly expire the environment.",
                ));
            }
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

pub(super) fn work_pool_protected(state: &Path) -> Result<bool> {
    let (free, reserve) = work_pool_headroom(state)?;
    Ok(free <= reserve)
}

pub(super) fn work_pool_headroom(state: &Path) -> Result<(u64, u64)> {
    // Project statfs can report a virtual quota. Observe the whole
    // pool here; the independent capacity monitor handles task limits.
    let pool = workspace::data_root(state);
    if super::disk::active_allowances_only(state) {
        let (_, free) = storage::policy::physical_space(&pool)?;
        return Ok((free, super::disk::METADATA_RESERVE));
    }
    let (total, free) = storage::policy::space(&pool)?;
    let policy = storage::policy::read_saved(state)?.unwrap_or_default();
    let reserve = super::disk::physical_reserve(state, &pool, &policy, total);
    Ok((free, reserve.max(super::disk::MIB)))
}

fn observe(volume: std::sync::Weak<Volume>) {
    tokio::spawn(async move {
        loop {
            let Some(current) = volume.upgrade() else {
                return;
            };
            let state = current.state.clone();
            let stop = current.stop.clone();
            drop(current);
            let sample = tokio::task::spawn_blocking(move || work_pool_protected(&state));
            let result = tokio::select! {
                () = stop.cancelled() => return,
                result = sample => result,
            };
            if stop.is_cancelled() {
                return;
            }
            if let Some(current) = volume.upgrade() {
                let value = match result {
                    Ok(Ok(false)) => 0,
                    Ok(Ok(true)) => 1,
                    _ => 2,
                };
                current.pressure.store(value, Ordering::Release);
                current
                    .observed
                    .store(crate::nodes::boot_ms(), Ordering::Release);
            }
            tokio::select! {
                () = stop.cancelled() => return,
                () = tokio::time::sleep(std::time::Duration::from_secs(1)) => {}
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn interrupted_seed_recovery_frees_the_replacement_allowance_only_before_publication() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path();
        for (renamed, committed) in [(false, false), (true, false), (true, true)] {
            let run = crate::config::id();
            let root = workspace::directory(state, &run).unwrap();
            let data = view(state, &run).unwrap().data;
            let staged = data.join(".cairn-initial-seed");
            private_dir(&root).await.unwrap();
            private_dir(&staged).await.unwrap();
            let files = if renamed {
                data.join("workspaces")
            } else {
                staged.join("workspaces")
            };
            private_dir(&files).await.unwrap();
            let incoming = 600 * 1024;
            let allowance = 1024 * 1024;
            std::fs::write(files.join("project"), vec![1; incoming as usize]).unwrap();
            std::fs::write(root.join("block-seeding"), b"1").unwrap();
            if committed {
                std::fs::write(data.join(".cairn-seed-complete"), &run).unwrap();
            }
            assert!(workspace::bytes(&data).await.unwrap() + incoming > allowance);
            let owner = environment::lock(state, &run, DISK_BUSY).await.unwrap();
            assert!(recover_unpublished_seed(state, &run).await.is_err());
            assert!(files.join("project").exists());
            drop(owner);
            recover_unpublished_seed(state, &run).await.unwrap();
            recover_unpublished_seed(state, &run).await.unwrap();
            assert_eq!(files.join("project").exists(), committed);
            if !committed {
                assert!(workspace::bytes(&data).await.unwrap() + incoming <= allowance);
            }
        }
    }

    #[test]
    fn control_waits_for_confirmed_thaw_after_the_pressure_signal_clears() {
        let volume = Volume {
            root: PathBuf::new(),
            state: PathBuf::new(),
            stop: CancellationToken::new(),
            paused: AtomicBool::new(false),
            pause_pending: AtomicBool::new(false),
            pressure: AtomicU8::new(0),
            observed: AtomicU64::new(crate::nodes::boot_ms()),
        };
        assert!(!volume.blocks_control());
        volume.set_pause_pending(true);
        assert!(volume.blocks_control());
        volume.set_paused(true);
        volume.set_pause_pending(false);
        assert!(volume.blocks_control());
        volume.pressure.store(2, Ordering::Release);
        volume.set_paused(false);
        assert!(volume.blocks_control());
        volume.pressure.store(0, Ordering::Release);
        assert!(!volume.blocks_control());
    }

    #[tokio::test]
    async fn shared_copy_headroom_honors_a_peer_reservation_before_bytes_arrive() {
        let state = tempfile::tempdir().unwrap();
        let pool = workspace::data_root(state.path());
        std::fs::create_dir(&pool).unwrap();
        let policy = storage::policy::Policy::default();
        let incoming = 1024 * 1024;
        check_copy_headroom(state.path(), incoming, &policy, 0, None)
            .await
            .unwrap();
        let (_, free) = storage::policy::physical_space(&pool).unwrap();
        let peer = super::super::disk::Preparation::reserve_on(
            state.path(),
            &crate::config::id(),
            free,
            &pool,
        )
        .await
        .unwrap();
        let error = check_copy_headroom(state.path(), incoming, &policy, 0, None)
            .await
            .unwrap_err();
        assert_eq!(error.status, 507);
        drop(peer);
        check_copy_headroom(state.path(), incoming, &policy, 0, None)
            .await
            .unwrap();
    }

    use std::io::Read;

    async fn copy_budget(state: &Path, disk_mib: u64) {
        atomic_write(
            &state.join(crate::microvm::budget::FILE),
            &serde_json::to_vec(&json!({
                "nativeModeProtocol": 1,
                "slots": 1,
                "limits": {
                    "cpu": 1,
                    "memoryMiB": 128,
                    "diskMiB": disk_mib
                }
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    }

    fn copy_space_fixture(state: &Path, data: &Path) -> storage::policy::Policy {
        use std::io::Write;
        std::fs::create_dir_all(workspace::data_root(state)).unwrap();
        std::fs::write(
            state.join("native-accounting.json"),
            serde_json::to_vec(&json!({ "data": data })).unwrap(),
        )
        .unwrap();
        let policy =
            storage::policy::for_node(&json!({ "reserveMiB": 64, "reservePercent": 1 })).unwrap();
        std::fs::write(
            state.join("storage-policy.json"),
            serde_json::to_vec(&policy).unwrap(),
        )
        .unwrap();
        let mut source = std::fs::File::create(data.join("retained-source")).unwrap();
        source.write_all(b"retained source canary").unwrap();
        source.set_len(96 * super::super::disk::MIB).unwrap();
        std::fs::File::create(data.join("other-work"))
            .unwrap()
            .set_len(24 * super::super::disk::MIB)
            .unwrap();
        policy
    }

    #[tokio::test]
    async fn replacement_admission_charges_retained_work_and_uses_physical_pool_space() {
        const CHILD: &str = "CAIRN_TEST_NATIVE_COPY_HEADROOM";
        if std::env::var_os(CHILD).is_none() {
            let status = tokio::process::Command::new(std::env::current_exe().unwrap())
                .env_clear().env(CHILD, "1").env("TMPDIR", std::env::temp_dir())
                .args(["--exact", "native::directory::tests::replacement_admission_charges_retained_work_and_uses_physical_pool_space", "--nocapture"])
                .status().await.unwrap();
            assert!(status.success());
            return;
        }
        let state = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let policy = copy_space_fixture(state.path(), data.path());
        let required = 96 * super::super::disk::MIB;
        copy_budget(state.path(), 128).await;
        assert_eq!(
            check_copy_headroom(state.path(), required, &policy, 0, None)
                .await
                .unwrap_err()
                .status,
            507
        );
        copy_budget(state.path(), 256).await;
        check_copy_headroom(state.path(), required, &policy, 0, None)
            .await
            .unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(data.path().join("other-work"))
            .unwrap()
            .set_len(128 * super::super::disk::MIB)
            .unwrap();
        assert!(
            check_copy_headroom(state.path(), required, &policy, 0, None)
                .await
                .is_err()
        );
        std::fs::OpenOptions::new()
            .write(true)
            .open(data.path().join("other-work"))
            .unwrap()
            .set_len(24 * super::super::disk::MIB)
            .unwrap();
        let (total, _) =
            storage::policy::physical_space(&workspace::data_root(state.path())).unwrap();
        let mut reserve = policy.clone();
        reserve.reserve_mi_b = total / super::super::disk::MIB + 1;
        std::fs::write(
            state.path().join("storage-policy.json"),
            serde_json::to_vec(&reserve).unwrap(),
        )
        .unwrap();
        assert_eq!(
            check_copy_headroom(state.path(), 0, &policy, 0, None)
                .await
                .unwrap_err()
                .status,
            507
        );
        super::super::disk::use_active_allowances(state.path())
            .await
            .unwrap();
        check_copy_headroom(state.path(), required, &policy, 0, None)
            .await
            .unwrap();
        assert_eq!(
            std::fs::metadata(data.path().join("retained-source"))
                .unwrap()
                .len(),
            required
        );
        let mut source = std::fs::File::open(data.path().join("retained-source")).unwrap();
        let mut canary = [0; 22];
        source.read_exact(&mut canary).unwrap();
        assert_eq!(&canary, b"retained source canary");
    }

    fn sleeping_copy(marker: &Path) -> tokio::process::Command {
        let mut command = tokio::process::Command::new("/bin/sh");
        command
            .args([
                "-c",
                r#"sleep 30 & printf '%s %s' "$$" "$!" > "$1.partial"; mv "$1.partial" "$1"; wait"#,
                "native-copy-test",
            ])
            .arg(marker);
        command
    }

    async fn copy_process_handles(marker: &Path) -> Vec<std::fs::File> {
        use std::os::fd::FromRawFd;
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                if let Ok(value) = tokio::fs::read_to_string(marker).await {
                    let pids: Vec<u32> = value
                        .split_whitespace()
                        .map(|value| value.parse().unwrap())
                        .collect();
                    if pids.len() == 2 {
                        return pids
                            .into_iter()
                            .map(|pid| {
                                let fd =
                                    unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as i32;
                                assert!(fd >= 0);
                                unsafe { std::fs::File::from_raw_fd(fd) }
                            })
                            .collect();
                    }
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap()
    }

    fn copy_processes_exited(handles: &[std::fs::File]) {
        use std::os::fd::AsRawFd;
        for file in handles {
            let mut poll = libc::pollfd {
                fd: file.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            assert_eq!(unsafe { libc::poll(&mut poll, 1, 2000) }, 1);
        }
    }

    fn copy_fixture(root: &Path) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let source = root.join("source");
        std::fs::create_dir_all(source.join("workspaces/project/nested")).unwrap();
        std::fs::write(source.join("workspaces/project/file"), b"base contents").unwrap();
        std::fs::hard_link(
            source.join("workspaces/project/file"),
            source.join("workspaces/project/hard"),
        )
        .unwrap();
        std::os::unix::fs::symlink("../file", source.join("workspaces/project/nested/link"))
            .unwrap();
        std::fs::File::create(source.join("workspaces/project/sparse"))
            .unwrap()
            .set_len(8 * 1024 * 1024)
            .unwrap();
        std::fs::set_permissions(&source, std::fs::Permissions::from_mode(0o700)).unwrap();
        source
    }

    #[tokio::test]
    async fn base_copy_uses_reflink_only_where_the_pool_supports_it() {
        use std::os::unix::fs::MetadataExt;
        let fixture = tempfile::tempdir().unwrap();
        let source = copy_fixture(fixture.path());
        let supported = super::super::bases::reflink_supported(fixture.path());
        assert_eq!(
            super::super::bases::reflink_supported(fixture.path()),
            supported,
            "the probe result is cached for the controller process"
        );
        assert!(
            std::fs::read_dir(fixture.path())
                .unwrap()
                .all(|entry| !entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(".probe-")),
            "the probe leaves no files behind"
        );
        let later = fixture.path().join("later");
        assert!(!super::super::bases::reflink_supported(&later));
        std::fs::create_dir(&later).unwrap();
        assert_eq!(
            super::super::bases::reflink_supported(&later),
            supported,
            "a probe that could not run is repeated"
        );
        std::fs::remove_dir(&later).unwrap();
        if Path::new("/dev/shm").is_dir() {
            let memory = tempfile::tempdir_in("/dev/shm").unwrap();
            assert!(
                !super::super::bases::reflink_supported(memory.path()),
                "tmpfs cannot share extents and must use the copying path"
            );
        }

        for reflink in [false, true] {
            let target = fixture.path().join(format!("target-{reflink}"));
            std::fs::create_dir(&target).unwrap();
            let copied =
                copy_unbudgeted(&source, &target, &CancellationToken::new(), reflink).await;
            if reflink && !supported {
                // A block-sharing clone is never silently degraded: callers
                // choose the copying path from the probe instead.
                assert!(copied.is_err());
                continue;
            }
            copied.unwrap();
            let file = target.join("workspaces/project/file");
            assert_eq!(std::fs::read(&file).unwrap(), b"base contents");
            assert_eq!(
                std::fs::metadata(&file).unwrap().ino(),
                std::fs::metadata(target.join("workspaces/project/hard"))
                    .unwrap()
                    .ino()
            );
            assert_ne!(
                std::fs::metadata(&file).unwrap().ino(),
                std::fs::metadata(source.join("workspaces/project/file"))
                    .unwrap()
                    .ino()
            );
            assert_eq!(
                std::fs::read_link(target.join("workspaces/project/nested/link")).unwrap(),
                Path::new("../file")
            );
            assert_eq!(std::fs::metadata(&target).unwrap().mode() & 0o777, 0o700);
            assert_eq!(
                std::fs::metadata(target.join("workspaces/project/sparse"))
                    .unwrap()
                    .blocks(),
                0
            );
        }
    }

    #[tokio::test]
    async fn structural_verification_rejects_a_changed_reflink_copy() {
        let fixture = tempfile::tempdir().unwrap();
        let source = copy_fixture(fixture.path());
        let target = fixture.path().join("target");
        std::fs::create_dir(&target).unwrap();
        copy_unbudgeted(&source, &target, &CancellationToken::new(), false)
            .await
            .unwrap();
        std::fs::write(target.join("workspaces/project/extra"), b"unexpected").unwrap();
        let verified = verify_copy_with_capacity(
            &source,
            &target,
            &CancellationToken::new(),
            None,
            false,
            true,
        )
        .await;
        assert!(verified.unwrap_err().is_conflict());
    }

    #[tokio::test]
    async fn cancellation_settles_only_the_owned_copy_process_group() {
        let fixture = tempfile::tempdir().unwrap();
        let marker = fixture.path().join("copy-processes");
        let stop = CancellationToken::new();
        let operation = tokio::spawn({
            let stop = stop.clone();
            let command = sleeping_copy(&marker);
            async move { copy_status(command, &stop, None, true).await }
        });
        let handles = copy_process_handles(&marker).await;
        stop.cancel();
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(5), operation)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
        copy_processes_exited(&handles);
    }

    #[tokio::test]
    #[ignore = "requires scripts/ci/qualify-native-quota.mjs on its dedicated disposable filesystem"]
    async fn kernel_migration_copy_headroom() {
        assert_eq!(
            std::env::var("CAIRN_NATIVE_DISPOSABLE_HOST").as_deref(),
            Ok("1")
        );
        let state = PathBuf::from(std::env::var_os("CAIRN_NATIVE_QUOTA_TEST_STATE").unwrap());
        quota::require(&state).unwrap();
        let names = [
            crate::microvm::budget::FILE,
            "native-accounting.json",
            "storage-policy.json",
        ];
        let previous: Vec<_> = names
            .iter()
            .map(|name| std::fs::read(state.join(name)).ok())
            .collect();
        let data = tempfile::tempdir().unwrap();
        let policy = copy_space_fixture(&state, data.path());
        copy_budget(&state, 512).await;
        let run = crate::config::id();
        let root = workspace::directory(&state, &run).unwrap();
        private_dir(&root).await.unwrap();
        let workload = workspace::workload(&state, &run).unwrap();
        private_dir(&workload).await.unwrap();
        quota::prepare(&state, &workload, 128 * super::super::disk::MIB)
            .await
            .unwrap();
        let capacity = CopyCapacity::new(&state, &workload, 96 * super::super::disk::MIB, policy);
        capacity.check().await.unwrap();
        let marker = data.path().join("copy-processes");
        let operation = tokio::spawn({
            let command = sleeping_copy(&marker);
            async move { copy_status(command, &CancellationToken::new(), Some(&capacity), true).await }
        });
        let handles = copy_process_handles(&marker).await;
        copy_budget(&state, 128).await;
        assert_eq!(
            tokio::time::timeout(std::time::Duration::from_secs(5), operation)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err()
                .status,
            507
        );
        copy_processes_exited(&handles);
        assert!(data.path().join("retained-source").is_file());
        quota::retire(&root).await.unwrap();
        for (name, value) in names.into_iter().zip(previous) {
            if let Some(bytes) = value {
                std::fs::write(state.join(name), bytes).unwrap();
            } else {
                std::fs::remove_file(state.join(name)).unwrap();
            }
        }
        crate::microvm::budget::invalidate_disk_usage(&state).unwrap();
    }

    #[tokio::test]
    async fn unsupported_native_sources_without_initialization_hints_are_preserved() {
        for name in ["lazy/payload-1", "lazy/journal-v1.sqlite", "runtime.json"] {
            let state = tempfile::tempdir().unwrap();
            let run = crate::config::id();
            let saved = environment::directory(state.path(), &run).unwrap();
            let source = saved.join(name);
            private_dir(source.parent().unwrap()).await.unwrap();
            tokio::fs::write(&source, b"retained work from an unsupported format")
                .await
                .unwrap();
            let plan = json!({ "runtimeId": "fixture", "resources": { "diskMiB": 64 },
                "storage": { "owner": run, "policy": { "reserveMiB": 64, "reservePercent": 1 } } });
            for _ in 0..2 {
                assert!(
                    mount(state.path(), &run, &plan, &CancellationToken::new())
                        .await
                        .is_err()
                );
                assert_eq!(
                    tokio::fs::read(&source).await.unwrap(),
                    b"retained work from an unsupported format"
                );
                assert!(!saved.join("directory.json").exists());
                assert!(!workspace::workload(state.path(), &run).unwrap().exists());
            }
        }
    }

    #[test]
    fn unrecognized_workload_contents_and_aliases_are_not_fresh() {
        let state = tempfile::tempdir().unwrap();
        let run = crate::config::id();
        let saved = environment::directory(state.path(), &run).unwrap();
        let control = workspace::directory(state.path(), &run).unwrap();
        let workload = workspace::workload(state.path(), &run).unwrap();
        std::fs::create_dir_all(workload.join("data/workspaces")).unwrap();
        std::fs::write(workload.join("data/workspaces/saved"), b"retained work").unwrap();
        assert!(require_fresh(&saved, &control, &workload).is_err());
        assert_eq!(
            std::fs::read(workload.join("data/workspaces/saved")).unwrap(),
            b"retained work"
        );
        let alias = workload.with_file_name(crate::config::id());
        std::os::unix::fs::symlink(&workload, &alias).unwrap();
        assert!(require_fresh(&saved, &control, &alias).is_err());
    }

    #[tokio::test]
    async fn missing_retained_data_reports_unavailable_without_recreating_files() {
        let state = tempfile::tempdir().unwrap();
        let run = crate::config::id();
        let root = workspace::directory(state.path(), &run).unwrap();
        private_dir(&root).await.unwrap();
        atomic_write(&root.join("block-initialized"), b"1")
            .await
            .unwrap();
        let owner = environment::ownership(state.path(), &run, "busy")
            .await
            .unwrap();
        atomic_write(&owner.directory.join("directory.json"), b"{}")
            .await
            .unwrap();
        drop(owner);
        let status = status(state.path(), &run).await.unwrap();
        assert_eq!(status, DiskStatus::missing_native_directory());
        assert!(!workspace::workload(state.path(), &run).unwrap().exists());
    }

    #[test]
    fn missing_or_aliased_retained_tree_is_refused_without_recreation() {
        let root = tempfile::tempdir().unwrap();
        let workload = root.path().join("workload");
        std::fs::create_dir_all(workload.join("data/home")).unwrap();
        std::fs::create_dir_all(workload.join("data/workspaces")).unwrap();
        assert!(require_retained_tree(&workload).is_err());
        assert!(!workload.join("data/output").exists());
        std::os::unix::fs::symlink(workload.join("data/home"), workload.join("data/output"))
            .unwrap();
        assert!(require_retained_tree(&workload).is_err());
        std::fs::remove_file(workload.join("data/output")).unwrap();
        std::fs::create_dir(workload.join("data/output")).unwrap();
        require_retained_tree(&workload).unwrap();
    }
}
