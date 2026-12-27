//! Measured allowances for a node whose filesystem has no directory quotas.
//!
//! APFS cannot limit one directory. The controller therefore measures each
//! environment, and its supervisor stops an execution that exceeds the
//! allowance. A burst can pass the limit between two measurements.
use crate::{
    error::{Error, Result},
    nodes::disk_capacity::WorkQuotaGeometry,
};
use std::{
    collections::HashMap,
    fs::File,
    os::{
        fd::{AsRawFd, RawFd},
        unix::fs::{MetadataExt, OpenOptionsExt},
    },
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
    time::{Duration, Instant},
};

pub(super) const RESUME_HEADROOM_BYTES: u64 = super::disk::MIB;
pub(super) const RESUME_HEADROOM_INODES: u64 = 4;

const LIMIT: &str = "disk-allowance";
/// A large tree can take seconds to walk. Spend at most 5% of a core on it.
const SAMPLE_COST_RATIO: u32 = 20;
const SAMPLE_AGE: Duration = Duration::from_secs(5);

pub(super) mod migration {
    use crate::error::{Error, Result};
    use std::path::Path;

    pub async fn command(_: &[String]) -> Result<()> {
        Err(Error::bad(
            "Data pool migration only applies to Linux native nodes.",
        ))
    }

    pub(in crate::native) async fn require_settled(_: &Path) -> Result<()> {
        Ok(())
    }
}

#[derive(Clone, Copy, Default)]
struct Usage {
    bytes: u64,
    entries: u64,
}

struct Sample {
    usage: Usage,
    at: Instant,
    cost: Duration,
}

fn samples() -> &'static Mutex<HashMap<PathBuf, Sample>> {
    static SAMPLES: OnceLock<Mutex<HashMap<PathBuf, Sample>>> = OnceLock::new();
    SAMPLES.get_or_init(Mutex::default)
}

fn measure(root: &Path) -> Result<Usage> {
    let mut usage = Usage::default();
    let mut linked = std::collections::HashSet::new();
    let mut pending = vec![root.to_owned()];
    let mut first = true;
    while let Some(directory) = pending.pop() {
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            // The workload can remove or restrict a directory during the walk.
            Err(error) if error.kind() == std::io::ErrorKind::PermissionDenied => continue,
            Err(error)
                if !first
                    && matches!(
                        error.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ) =>
            {
                continue;
            }
            Err(error) => return Err(error.into()),
        };
        first = false;
        for entry in entries {
            let Ok(entry) = entry else { continue };
            // This never follows a link.
            let Ok(metadata) = entry.metadata() else {
                continue;
            };
            usage.entries += 1;
            if metadata.nlink() < 2 || metadata.is_dir() || linked.insert(metadata.ino()) {
                usage.bytes = usage
                    .bytes
                    .saturating_add(metadata.blocks().saturating_mul(512));
            }
            if metadata.is_dir() {
                pending.push(entry.path());
            }
        }
    }
    Ok(usage)
}

fn sampled(root: &Path) -> Result<Usage> {
    if let Some(sample) = samples().lock().map_err(Error::internal)?.get(root)
        && sample.at.elapsed() < SAMPLE_AGE.max(sample.cost * SAMPLE_COST_RATIO)
    {
        return Ok(sample.usage);
    }
    fresh(root)
}

fn fresh(root: &Path) -> Result<Usage> {
    let started = Instant::now();
    let usage = measure(root)?;
    let sample = Sample {
        usage,
        at: Instant::now(),
        cost: started.elapsed(),
    };
    samples()
        .lock()
        .map_err(Error::internal)?
        .insert(root.to_owned(), sample);
    Ok(usage)
}

fn open(path: &Path) -> Result<File> {
    Ok(std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?)
}

pub(super) fn prepare_startup_pool_view(path: &Path) -> Result<()> {
    match std::fs::create_dir(path) {
        Err(error) if error.kind() != std::io::ErrorKind::AlreadyExists => Err(error.into()),
        _ => Ok(()),
    }
}

/// Safe in a forked child: this only reads the open directory's volume.
pub(crate) fn starting_headroom(fd: RawFd, reserve: u64, minimum: u64) -> Option<bool> {
    let mut status = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::fstatvfs(fd, status.as_mut_ptr()) } != 0 {
        return None;
    }
    let status = unsafe { status.assume_init() };
    let available = u64::from(status.f_bavail).saturating_mul(status.f_frsize);
    Some(
        available.saturating_sub(reserve) >= RESUME_HEADROOM_BYTES.max(minimum)
            && u64::from(status.f_favail) >= RESUME_HEADROOM_INODES,
    )
}

pub(in crate::native) fn pool_identity(file: &File) -> Result<Vec<u8>> {
    crate::storage::policy::filesystem_id(file).map_err(Into::into)
}

/// Prepared bases need clone accounting that this backend does not provide.
pub(super) fn reflink(_: &File) -> Result<bool> {
    Ok(false)
}

pub(super) fn staging_allocation_unit(path: &Path) -> Option<u64> {
    let volume = super::workspace::filesystem(path).ok()?;
    (volume.f_frsize > 0).then_some(volume.f_frsize)
}

pub(super) fn observed_allocation_unit(path: &Path) -> Option<u64> {
    staging_allocation_unit(path)
}

pub(super) fn project_quota_geometry(path: &Path) -> Result<WorkQuotaGeometry> {
    let volume = super::workspace::filesystem(path)?;
    Ok(WorkQuotaGeometry {
        total_bytes: volume.f_blocks.saturating_mul(volume.f_frsize).max(1),
        workload_inodes: volume.f_files,
        allocation_unit: volume.f_frsize,
    })
}

pub(super) fn describe(state: &Path) -> Result<serde_json::Value> {
    require(state)?;
    Ok(serde_json::json!({
        "filesystem": "apfs",
        "reflink": false,
        "projectQuotaEnforced": false,
    }))
}

/// Refuses a pool on the controller's own volume: its used bytes would then
/// include the whole Mac.
pub(super) fn require(state: &Path) -> Result<File> {
    let pool = super::workspace::data_root(state);
    let file = open(&pool)?;
    let metadata = file.metadata()?;
    let mut status = std::mem::MaybeUninit::<libc::statfs>::uninit();
    if unsafe { libc::fstatfs(file.as_raw_fd(), status.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let status = unsafe { status.assume_init() };
    let kind = unsafe { std::ffi::CStr::from_ptr(status.f_fstypename.as_ptr()) };
    if metadata.dev() == open(state)?.metadata()?.dev() || kind != c"apfs" {
        return Err(Error::unavailable(
            "The native data volume must be a separate APFS volume; run the node installer again.",
        ));
    }
    if status.f_flags & libc::MNT_IGNORE_OWNERSHIP as u32 != 0 {
        return Err(Error::unavailable(
            "The native data volume ignores file ownership; run the node installer again.",
        ));
    }
    if metadata.uid() != unsafe { libc::geteuid() } || metadata.mode() & 0o022 != 0 {
        return Err(Error::unavailable(
            "The native data volume must belong to the node account and must not be writable by other accounts.",
        ));
    }
    Ok(file)
}

/// Bytes that this volume uses. Its container is shared with the system, so
/// the difference between total and free space would describe the whole disk.
pub(super) fn volume_used(path: &Path) -> Result<u64> {
    #[repr(C, packed(4))]
    #[derive(Clone, Copy, Default)]
    struct Reply {
        length: u32,
        used: i64,
    }
    const ATTR_VOL_INFO: u32 = 0x8000_0000;
    const ATTR_VOL_SPACEUSED: u32 = 0x0080_0000;
    let mut request = libc::attrlist {
        bitmapcount: libc::ATTR_BIT_MAP_COUNT,
        reserved: 0,
        commonattr: 0,
        volattr: ATTR_VOL_INFO | ATTR_VOL_SPACEUSED,
        dirattr: 0,
        fileattr: 0,
        forkattr: 0,
    };
    let mut volume = std::mem::MaybeUninit::<libc::statfs>::uninit();
    let name =
        std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).map_err(Error::internal)?;
    if unsafe { libc::statfs(name.as_ptr(), volume.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let volume = unsafe { volume.assume_init() };
    let mut reply = Reply::default();
    // Volume attributes are only available from its mount point.
    let status = unsafe {
        libc::getattrlist(
            volume.f_mntonname.as_ptr(),
            (&raw mut request).cast(),
            (&raw mut reply).cast(),
            size_of::<Reply>(),
            0,
        )
    };
    if status != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    let used = reply.used;
    u64::try_from(used).map_err(Error::internal)
}

pub(in crate::native) fn project_io(_: &File) -> std::io::Result<u32> {
    Ok(0)
}

pub(in crate::native) fn owned_project(_: &Path, _: &File) -> Result<u32> {
    Err(Error::unavailable(
        "This node measures environments without project quotas.",
    ))
}

pub(super) fn exclusive_usage(
    _: &Path,
    _: impl Iterator<Item = (String, String)>,
    _: u64,
    _: impl FnMut(&str, u64),
) -> Result<Option<crate::nodes::disk_capacity::ExclusivePoolUsage>> {
    Ok(None)
}

pub(super) fn exclusive_usage_with_storage(
    state: &Path,
    active: impl Iterator<Item = (String, String)>,
    sampled_pool_bytes: u64,
    observe_active: impl FnMut(&str, u64),
) -> Result<Option<crate::nodes::disk_capacity::ExclusivePoolUsage>> {
    exclusive_usage(state, active, sampled_pool_bytes, observe_active)
}

fn allowance(root: &Path) -> Result<Option<u64>> {
    let path = super::workspace::control_for_workload(root)?.join(LIMIT);
    match std::fs::read_to_string(path) {
        Ok(value) => Ok(Some(value.parse().map_err(Error::internal)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn limit(root: &Path, bytes: u64) -> Result<()> {
    if allowance(root)? == Some(bytes) {
        return Ok(());
    }
    let control = super::workspace::control_for_workload(root)?;
    let mut file = tempfile::NamedTempFile::new_in(&control)?;
    std::io::Write::write_all(&mut file, bytes.to_string().as_bytes())?;
    file.persist(control.join(LIMIT))
        .map_err(|error| Error::from(error.error))?;
    Ok(())
}

pub(super) fn usage(root: &Path) -> Result<u64> {
    sampled(root).map(|usage| usage.bytes)
}

pub(super) fn monitored_usage(root: &Path) -> Result<(u64, bool)> {
    Ok((usage(root)?, false))
}

pub(super) struct RecoveryQuota {
    pub limit_bytes: u64,
    pub minimum_bytes: u64,
    pub soft_quota_may_mask_headroom: bool,
}

pub(super) fn recovery_pressure(
    state: &Path,
    run: &str,
    minimum_free_bytes: u64,
    minimum_free_inodes: u64,
) -> Result<(super::disk_recovery::Pressure, Option<RecoveryQuota>)> {
    use super::disk_recovery::Pressure;

    let pool = super::workspace::filesystem(&super::workspace::data_root(state))?;
    let free = pool.f_bavail.saturating_mul(pool.f_frsize);
    if free == 0 || free < minimum_free_bytes || pool.f_favail < minimum_free_inodes {
        return Ok((Pressure::PoolFull, None));
    }
    let root = super::workspace::workload(state, run)?;
    let Some(limit_bytes) = allowance(&root)? else {
        return Ok((Pressure::Unconfirmed, None));
    };
    let minimum_bytes = pool.f_frsize.max(minimum_free_bytes);
    let remaining = limit_bytes.saturating_sub(usage(&root)?);
    Ok((
        Pressure::Available {
            quota_reached: remaining < minimum_bytes,
        },
        Some(RecoveryQuota {
            limit_bytes,
            minimum_bytes,
            soft_quota_may_mask_headroom: false,
        }),
    ))
}

pub(super) fn retained_usage(
    root: &Path,
) -> Result<(
    u64,
    u64,
    Option<crate::nodes::disk_capacity::MigratedInodeLimit>,
)> {
    let usage = sampled(root)?;
    Ok((usage.bytes, usage.entries, None))
}

pub(super) async fn prepare(state: &Path, root: &Path, bytes: u64) -> Result<()> {
    let metadata = open(root)?.metadata()?;
    if !metadata.is_dir() {
        return Err(Error::conflict("Native workload must be a directory."));
    }
    if metadata.dev() != open(&super::workspace::data_root(state))?.metadata()?.dev() {
        return Err(Error::conflict(
            "Native workload must belong to the native data volume.",
        ));
    }
    limit(root, bytes)
}

pub(super) async fn adopt_prepared(_: &Path, _: &Path, _: &Path) -> Result<()> {
    Err(Error::unavailable(
        "Prepared environments require a Linux data pool.",
    ))
}

/// The caller owns the conversation and has fenced its workload.
pub(super) async fn retire(control: &Path) -> Result<()> {
    let workload = super::workspace::workload_for_control(control)?;
    super::workspace::require_no_mounts(&workload)?;
    match super::workspace::remove_tree(&workload).await {
        Ok(()) => {
            if let Some(pool) = workload.parent() {
                tokio::fs::File::open(pool).await?.sync_all().await?;
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    samples().lock().map_err(Error::internal)?.remove(&workload);
    match tokio::fs::remove_file(control.join(LIMIT)).await {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn measured_usage_counts_each_inode_once_and_never_follows_links() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("large"), vec![1; 1 << 20]).unwrap();
        let tree = root.path().join("tree");
        std::fs::create_dir_all(tree.join("nested")).unwrap();
        std::fs::write(tree.join("nested/file"), vec![7; 64 * 1024]).unwrap();
        std::fs::hard_link(tree.join("nested/file"), tree.join("again")).unwrap();
        std::os::unix::fs::symlink(outside.path(), tree.join("link")).unwrap();

        let usage = fresh(&tree).unwrap();
        assert!((64 * 1024..512 * 1024).contains(&usage.bytes));
        assert_eq!(usage.entries, 4);
    }
}
