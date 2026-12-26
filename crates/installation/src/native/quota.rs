//! Kernel project quotas for native directories, including their managed tmp and Docker data.
#[cfg(not(target_os = "linux"))]
use crate::linux_abi as libc;
use crate::{
    error::{Error, Result},
    nodes::disk_capacity::{WorkQuotaGeometry, XfsStartBudget},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::File,
    os::{
        fd::{AsRawFd, RawFd},
        unix::fs::{FileExt, FileTypeExt, MetadataExt, OpenOptionsExt},
    },
    path::Path,
    sync::{Mutex, OnceLock},
};

pub(super) mod migration;

// A retained turn needs space for launch files and the provider's first local writes.
pub(super) const RESUME_HEADROOM_BYTES: u64 = super::disk::MIB;
pub(super) const RESUME_HEADROOM_INODES: u64 = 4;

/// A read-only bind of an empty directory lets the workload see unrestricted
/// filesystem capacity without gaining access to any other workspace.
pub(super) fn prepare_startup_pool_view(path: &Path) -> Result<()> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    match std::fs::create_dir(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let directory = open(path)?;
    let metadata = directory.metadata()?;
    if !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.dev()
            != path
                .parent()
                .ok_or_else(|| Error::bad("Missing pool directory."))?
                .metadata()?
                .dev()
        || project_io(&directory)? != 0
        || std::fs::read_dir(path)?.next().is_some()
    {
        return Err(Error::unavailable(
            "Native capacity view is not an empty unrestricted pool directory.",
        ));
    }
    directory.set_permissions(std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// A project-inheriting directory reports its quota-limited capacity on ext4
/// and XFS. The forked provider child can recheck it without allocating.
pub(crate) fn starting_headroom(fd: RawFd, reserve: u64, minimum: u64) -> Option<bool> {
    let mut status = std::mem::MaybeUninit::<libc::statfs>::uninit();
    if unsafe { libc::fstatfs(fd, status.as_mut_ptr()) } != 0 {
        return None;
    }
    let status = unsafe { status.assume_init() };
    let unit = if status.f_frsize > 0 {
        status.f_frsize
    } else {
        status.f_bsize
    };
    let available = status
        .f_bavail
        .saturating_mul(u64::try_from(unit).unwrap_or(0));
    Some(
        available.saturating_sub(reserve) >= RESUME_HEADROOM_BYTES.max(minimum)
            && status.f_ffree >= RESUME_HEADROOM_INODES,
    )
}

#[repr(C)]
#[derive(Default)]
struct Attributes {
    flags: u32,
    extent_size: u32,
    extents: u32,
    project: u32,
    cow_extent_size: u32,
    padding: [u8; 8],
}

#[repr(C)]
#[derive(Default)]
struct Quota {
    block_hard: u64,
    block_soft: u64,
    space: u64,
    inode_hard: u64,
    inode_soft: u64,
    inodes: u64,
    block_time: u64,
    inode_time: u64,
    valid: u32,
    id: u32,
}

impl Quota {
    fn exhausted(&self, allocation_unit: u64, minimum_free_inodes: u64, now: u64) -> bool {
        let blocks_reached = |limit: u64| {
            let remaining = limit.saturating_mul(1024).saturating_sub(self.space);
            limit > 0 && (remaining == 0 || remaining < allocation_unit)
        };
        let inodes_reached =
            |limit: u64| limit > 0 && limit.saturating_sub(self.inodes) < minimum_free_inodes;
        let expired = |deadline| deadline > 0 && deadline <= now;
        blocks_reached(self.block_hard)
            || inodes_reached(self.inode_hard)
            || (expired(self.block_time) && blocks_reached(self.block_soft))
            || (expired(self.inode_time) && inodes_reached(self.inode_soft))
    }
}

#[repr(C)]
#[derive(Default)]
struct Information {
    block_grace: u64,
    inode_grace: u64,
    flags: u32,
    valid: u32,
}

fn filesystem(file: &File) -> Result<libc::statfs> {
    let mut status = std::mem::MaybeUninit::<libc::statfs>::zeroed();
    if unsafe { libc::fstatfs(file.as_raw_fd(), status.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(unsafe { status.assume_init() })
}

fn filesystem_identity(file: &File) -> Result<Vec<u8>> {
    crate::storage::policy::filesystem_id(file).map_err(Into::into)
}

const EXT4_MAGIC: i64 = 0xef53;
const XFS_MAGIC: i64 = 0x5846_5342;
// XFS_IOC_FSGEOMETRY_V1 and Q_XGETQSTATV.
const XFS_GEOMETRY: libc::c_ulong = 0x8070_5864;
const QUOTA_STATE: u32 = 0x5808;
const XFS_PROJECT_ID_32: u32 = 1 << 11;
const XFS_REFLINK: u32 = 1 << 20;
const PROJECT_ACCOUNTING: u16 = 0x10;
const PROJECT_ENFORCEMENT: u16 = 0x20;

/// The two filesystems whose project quotas the controller enforces.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pool {
    Ext4,
    Xfs,
}

impl Pool {
    fn of(file: &File) -> Result<Option<Self>> {
        Ok(match filesystem(file)?.f_type as i64 {
            EXT4_MAGIC => Some(Self::Ext4),
            XFS_MAGIC => Some(Self::Xfs),
            _ => None,
        })
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Ext4 => "ext4",
            Self::Xfs => "xfs",
        }
    }
}

#[repr(C)]
#[derive(Default)]
struct XfsGeometry {
    block_size: u32,
    realtime_extent_size: u32,
    group_blocks: u32,
    group_count: u32,
    log_blocks: u32,
    sector_size: u32,
    inode_size: u32,
    inode_max_percent: u32,
    data_blocks: u64,
    realtime_blocks: u64,
    realtime_extents: u64,
    log_start: u64,
    uuid: [u8; 16],
    stripe_unit: u32,
    stripe_width: u32,
    version: i32,
    flags: u32,
    log_sector_size: u32,
    realtime_sector_size: u32,
    directory_block_size: u32,
}

fn xfs_geometry(file: &File) -> Result<XfsGeometry> {
    let mut geometry = XfsGeometry::default();
    if unsafe { libc::ioctl(file.as_raw_fd(), XFS_GEOMETRY, &mut geometry) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(geometry)
}

#[repr(C)]
#[derive(Default)]
struct QuotaFile {
    inode: u64,
    blocks_512: u64,
    extents: u32,
    pad: u32,
}

#[repr(C)]
struct QuotaState {
    version: i8,
    padding: u8,
    flags: u16,
    cached: u32,
    files: [QuotaFile; 3],
    remainder: [u8; 80],
}

/// Accounting alone is not enough: XFS can account project usage without
/// enforcing it (`pqnoenforce`), which ext4 mounts never report as enforced.
fn quota_state(file: &File) -> Option<QuotaState> {
    let mut state = QuotaState {
        version: 1,
        padding: 0,
        flags: 0,
        cached: 0,
        files: Default::default(),
        remainder: [0; 80],
    };
    let queried = unsafe {
        libc::syscall(
            libc::SYS_quotactl_fd,
            file.as_raw_fd(),
            (QUOTA_STATE << 8) | 2,
            0,
            &mut state,
        )
    } == 0;
    (queried
        && state.flags & (PROJECT_ACCOUNTING | PROJECT_ENFORCEMENT)
            == PROJECT_ACCOUNTING | PROJECT_ENFORCEMENT)
        .then_some(state)
}

fn project_enforced(file: &File) -> bool {
    quota_state(file).is_some()
}

/// XFS reports its block device number as `f_fsid`, which a loop or device
/// mapper device can change across reboots. Bind its records to the UUID
/// instead; ext4 derives `f_fsid` from its UUID, so its records are unchanged.
pub(in crate::native) fn pool_identity(file: &File) -> Result<Vec<u8>> {
    if Pool::of(file)? != Some(Pool::Xfs) {
        return filesystem_identity(file);
    }
    let uuid = xfs_geometry(file)?.uuid;
    if uuid == [0; 16] {
        return Err(Error::unavailable(
            "Native data pool has no stable filesystem UUID.",
        ));
    }
    Ok(uuid.to_vec())
}

/// Whether the pool shares blocks between clones. ext4 always copies.
pub(super) fn reflink(file: &File) -> Result<bool> {
    Ok(Pool::of(file)? == Some(Pool::Xfs) && xfs_geometry(file)?.flags & XFS_REFLINK != 0)
}

/// Inodes the pool can hold for workloads. ext4 fixes this at mkfs time. XFS
/// allocates inodes dynamically and shrinks `f_files` as data fills the pool,
/// so use its static ceiling: a grant's inode limit must not drop as the pool
/// fills, or a later resize would reject an environment's existing inodes.
fn inode_capacity(pool: &File, status: &libc::statfs) -> Result<u64> {
    if Pool::of(pool)? != Some(Pool::Xfs) {
        return Ok(status.f_files);
    }
    let geometry = xfs_geometry(pool)?;
    Ok(xfs_inode_capacity(&geometry).max(status.f_files))
}

fn ext4_superblock_allocation_unit(
    superblock: &[u8; 1024],
    block_size: u64,
    filesystem_id: &[u8],
) -> Option<u64> {
    const BIGALLOC: u32 = 0x200;
    let read_u32 = |offset| u32::from_le_bytes(superblock[offset..offset + 4].try_into().unwrap());
    let unit_at = |offset| 1u64.checked_shl(10u32.checked_add(read_u32(offset))?);
    let magic = u16::from_le_bytes(superblock[0x38..0x3a].try_into().unwrap());
    let unit = unit_at(0x1c)?;
    let uuid_left = u64::from_le_bytes(superblock[0x68..0x70].try_into().unwrap());
    let uuid_right = u64::from_le_bytes(superblock[0x70..0x78].try_into().unwrap());
    // The kernel folds the ext4 UUID to two native-endian words in f_fsid.
    let folded = uuid_left ^ uuid_right;
    let mut expected_id = [0; 8];
    expected_id[..4].copy_from_slice(&(folded as u32).to_ne_bytes());
    expected_id[4..].copy_from_slice(&((folded >> 32) as u32).to_ne_bytes());
    if i64::from(magic) != EXT4_MAGIC
        || filesystem_id != expected_id
        || unit_at(0x18)? != block_size
        || unit < block_size
        || unit >= 1 << 31
        || (read_u32(0x64) & BIGALLOC == 0 && unit != block_size)
    {
        return None;
    }
    let clusters = u64::from(read_u32(0x24));
    (clusters > 0 && clusters * (unit / block_size) == u64::from(read_u32(0x20))).then_some(unit)
}

fn read_allocation_unit(directory: &File, device: u64, filesystem_id: &[u8]) -> Option<u64> {
    match Pool::of(directory).ok()?? {
        Pool::Ext4 => {
            // Resolve only the mounted filesystem's kernel device number and
            // read its verified primary superblock without allocating locally.
            let major = libc::major(device);
            let minor = libc::minor(device);
            let event =
                std::fs::read_to_string(format!("/sys/dev/block/{major}:{minor}/uevent")).ok()?;
            let name = Path::new(
                event
                    .lines()
                    .find_map(|line| line.strip_prefix("DEVNAME="))?,
            );
            if name.as_os_str().is_empty()
                || !name
                    .components()
                    .all(|component| matches!(component, std::path::Component::Normal(_)))
            {
                return None;
            }
            let block = open(&Path::new("/dev").join(name)).ok()?;
            let metadata = block.metadata().ok()?;
            if !metadata.file_type().is_block_device() || metadata.rdev() != device {
                return None;
            }
            let mut superblock = [0; 1024];
            block.read_exact_at(&mut superblock, 1024).ok()?;
            let block_size = u64::try_from(filesystem(directory).ok()?.f_bsize).ok()?;
            ext4_superblock_allocation_unit(&superblock, block_size, filesystem_id)
        }
        Pool::Xfs => {
            const RTINHERIT: u32 = 0x100;
            const EXTSZINHERIT: u32 = 0x1000;
            let geometry = xfs_geometry(directory).ok()?;
            let attrs = attributes(directory).ok()?;
            let block_size = u64::from(geometry.block_size);
            let unit = if attrs.flags & RTINHERIT != 0 {
                block_size.checked_mul(u64::from(geometry.realtime_extent_size))?
            } else {
                block_size
            };
            if unit == 0 {
                return None;
            }
            if attrs.flags & EXTSZINHERIT == 0 {
                return Some(unit);
            }
            let hint = u64::from(attrs.extent_size);
            (hint >= unit && hint.is_multiple_of(unit)).then_some(hint)
        }
    }
}

fn probe_allocation_unit(path: &Path, device: u64) -> Option<u64> {
    let probe = tempfile::tempfile_in(path).ok()?;
    if probe.metadata().ok()?.dev() != device
        || unsafe { libc::fallocate(probe.as_raw_fd(), 0, 0, 1) } != 0
    {
        return None;
    }
    let unit = probe.metadata().ok()?.blocks().saturating_mul(512);
    (unit > 0).then_some(unit)
}

/// A private archive directory can have its own inherited XFS extent
/// hint. Do not retain one cache entry per short-lived staging inode.
pub(super) fn staging_allocation_unit(path: &Path) -> Option<u64> {
    let directory = open(path).ok()?;
    let device = directory.metadata().ok()?.dev();
    probe_allocation_unit(path, device)
        .or_else(|| read_allocation_unit(&directory, device, &pool_identity(&directory).ok()?))
}

/// Ordinary block size can understate an allocation cluster. Measure an extent
/// when possible and recover geometry from the actual mount when it cannot allocate.
pub(super) fn observed_allocation_unit(path: &Path) -> Option<u64> {
    type MountUnits = Mutex<HashMap<(u64, Vec<u8>, u64), u64>>;
    static UNITS: OnceLock<MountUnits> = OnceLock::new();

    let directory = open(path).ok()?;
    let mut status = std::mem::MaybeUninit::<libc::statx>::zeroed();
    if unsafe {
        libc::statx(
            directory.as_raw_fd(),
            c"".as_ptr(),
            libc::AT_EMPTY_PATH | libc::AT_STATX_DONT_SYNC,
            libc::STATX_MNT_ID,
            status.as_mut_ptr(),
        )
    } != 0
    {
        return None;
    }
    let status = unsafe { status.assume_init() };
    if status.stx_mask & libc::STATX_MNT_ID == 0 {
        return None;
    }
    let metadata = directory.metadata().ok()?;
    // XFS allocation hints may differ between directories on the same mount.
    let mount = (
        status.stx_mnt_id,
        pool_identity(&directory).ok()?,
        metadata.ino(),
    );
    let mut units = UNITS.get_or_init(MountUnits::default).lock().ok()?;
    if let Some(&unit) = units.get(&mount) {
        return Some(unit);
    }
    let unit = probe_allocation_unit(path, metadata.dev())
        .or_else(|| read_allocation_unit(&directory, metadata.dev(), &mount.1))?;
    units.insert(mount, unit);
    Some(unit)
}

pub(super) fn project_quota_geometry(path: &Path) -> Result<WorkQuotaGeometry> {
    let pool = open(path)?;
    let status = filesystem(&pool)?;
    let total_bytes = status.f_blocks.saturating_mul(status.f_bsize as u64).max(1);
    let inodes = inode_capacity(&pool, &status)?;
    Ok(WorkQuotaGeometry {
        total_bytes,
        workload_inodes: inodes.saturating_sub((inodes / 100).max(64)),
        allocation_unit: observed_allocation_unit(path).unwrap_or(0),
    })
}

fn xfs_inode_capacity(geometry: &XfsGeometry) -> u64 {
    // mkfs.xfs maxpct=0 allows all data blocks to hold inodes.
    let percentage = match geometry.inode_max_percent {
        0 => 100,
        limit => limit,
    };
    let ceiling =
        u128::from(geometry.data_blocks) * u128::from(geometry.block_size) * u128::from(percentage)
            / 100
            / u128::from(geometry.inode_size.max(1));
    u64::try_from(ceiling).unwrap_or(u64::MAX)
}

pub(super) fn describe(state: &Path) -> Result<serde_json::Value> {
    let pool = open(&super::workspace::data_root(state))?;
    let kind = Pool::of(&pool)?
        .ok_or_else(|| Error::unavailable("Unsupported native data pool filesystem."))?;
    Ok(serde_json::json!({
        "filesystem": kind.name(),
        "reflink": reflink(&pool)?,
        "projectQuotaEnforced": project_enforced(&pool),
    }))
}

/// This node owns project IDs on its dedicated state filesystem. No automatic
/// remount, quota activation or filesystem conversion is performed here.
pub(super) fn require(state: &Path) -> Result<File> {
    let pool = super::workspace::data_root(state);
    let file = open(&pool)?;
    let metadata = file.metadata()?;
    if metadata.uid() != 0 || metadata.mode() & 0o022 != 0 {
        return Err(Error::unavailable(
            "Native data pool must be root-owned and not writable by other accounts.",
        ));
    }
    if metadata.dev() == open(state)?.metadata()?.dev() {
        return Err(Error::unavailable(
            "Native data and controller state require separate filesystems so exhausted data inodes cannot block recovery.",
        ));
    }
    let Some(kind) = Pool::of(&file)? else {
        return Err(Error::unavailable(
            "Native directories require a dedicated XFS or ext4 native-data filesystem with enforced project quotas.",
        ));
    };
    if kind == Pool::Xfs && xfs_geometry(&file)?.flags & XFS_PROJECT_ID_32 == 0 {
        return Err(Error::unavailable(
            "The XFS native-data filesystem must support 32-bit project IDs (mkfs.xfs -i projid32bit=1).",
        ));
    }
    // Both filesystems list `prjquota` among their super options only when
    // project quotas are enforced; XFS shows `pqnoenforce` for accounting only.
    let mounted = std::fs::read_to_string("/proc/self/mountinfo")?
        .lines()
        .any(|line| {
            let Some((mount, filesystem)) = line.split_once(" - ") else {
                return false;
            };
            let fields: Vec<_> = mount.split_whitespace().collect();
            fields.get(4).is_some_and(|path| Path::new(path) == pool)
                && filesystem
                    .split_whitespace()
                    .nth(2)
                    .is_some_and(|options| options.split(',').any(|value| value == "prjquota"))
        });
    let mut information = Information::default();
    let enabled = unsafe {
        libc::syscall(
            libc::SYS_quotactl_fd,
            file.as_raw_fd(),
            (0x800005_u32 << 8) | 2,
            0,
            &mut information,
        )
    } == 0;
    if !mounted || !enabled || !project_enforced(&file) {
        return Err(Error::unavailable(
            "Mount the native-data filesystem with enforced project quotas (-o prjquota) before starting this node; see docs/NATIVE-NODES.md.",
        ));
    }
    Ok(file)
}

fn open(path: &Path) -> Result<File> {
    Ok(std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?)
}

fn attributes_io(file: &File) -> std::io::Result<Attributes> {
    let mut attributes = Attributes::default();
    if unsafe { libc::ioctl(file.as_raw_fd(), 0x801c581f, &mut attributes) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(attributes)
}

fn attributes(file: &File) -> Result<Attributes> {
    attributes_io(file).map_err(Into::into)
}

pub(in crate::native) fn project_io(file: &File) -> std::io::Result<u32> {
    Ok(attributes_io(file)?.project)
}

pub(in crate::native) fn owned_project(root: &Path, file: &File) -> Result<u32> {
    Ok(quota_owner(root, file)?.project)
}

fn quota_owner(root: &Path, file: &File) -> Result<Ownership> {
    let parent = super::workspace::control_for_workload(root)?;
    let owner: Ownership =
        serde_json::from_slice(&std::fs::read(parent.join("quota-owner.json"))?)?;
    owner.validate(&parent, file)?;
    if project_io(file)? != owner.project {
        return Err(Error::conflict("Native workload quota ownership changed."));
    }
    Ok(owner)
}

fn set_project(file: &File, project: u32) -> Result<()> {
    let mut attributes = attributes(file)?;
    attributes.project = project;
    if file.metadata()?.is_dir() {
        attributes.flags |= 0x200; // FS_XFLAG_PROJINHERIT
    }
    if unsafe { libc::ioctl(file.as_raw_fd(), 0x401c5820, &attributes) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    file.sync_all()?;
    Ok(())
}

fn control(file: &File, command: u32, project: u32, quota: &mut Quota) -> std::io::Result<()> {
    // quotactl_fd binds the operation to the already-open filesystem, never a
    // device number that another mount could have reused after a restart.
    let result = unsafe {
        libc::syscall(
            libc::SYS_quotactl_fd,
            file.as_raw_fd(),
            (command << 8) | 2,
            project,
            quota,
        )
    };
    if result != 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

fn operation(file: &File, command: u32, project: u32, quota: &mut Quota) -> Result<()> {
    control(file, command, project, quota).map_err(|error| {
        Error::unavailable(format!("Native project quota operation failed: {error}"))
    })
}

/// XFS frees a project's quota record once it has no usage and no limits,
/// where ext4 keeps an empty one. Both mean nothing is charged or limited.
fn current(file: &File, project: u32) -> Result<Quota> {
    let mut quota = Quota::default();
    match control(file, 0x800007, project, &mut quota) {
        Ok(()) => Ok(quota),
        Err(error) if matches!(error.raw_os_error(), Some(libc::ENOENT | libc::ESRCH)) => {
            Ok(Quota::default())
        }
        Err(error) => Err(Error::unavailable(format!(
            "Native project quota operation failed: {error}"
        ))),
    }
}

/// Even empty files require inode chunks outside the project block quota.
/// Bound all possible grants together, including starts not in the sample.
/// For G bytes of grants and r inode bytes per granted byte, the pool must
/// fit G + r*G as well as existing chunks and exceptional migrated limits.
/// Thus at most r/(1+r) of the remaining pool can be spent on new chunks.
/// Do not assume that currently allocated chunks can be reused.
fn inode_reserve(
    work: WorkQuotaGeometry,
    inode_size: u64,
    allocated: u64,
    exceptional: u64,
) -> u64 {
    let fixed = allocated
        .saturating_add(exceptional)
        .saturating_mul(inode_size);
    let remaining = work.total_bytes.saturating_sub(fixed);
    let maximum = u128::from(work.workload_inodes.saturating_mul(inode_size));
    let growth = (u128::from(remaining) * maximum).div_ceil(u128::from(work.total_bytes) + maximum);
    fixed.saturating_add(growth as u64)
}

/// Project quotas omit the inode chunks, allocation group indexes and
/// internal quota files. Never infer those costs by subtracting quota totals
/// from statvfs on XFS: shared extents can hide the entire difference.
fn xfs_overhead(
    pool: &File,
    quotas: &QuotaState,
    attributed: u64,
    work: WorkQuotaGeometry,
    exceptional: u64,
) -> Result<Option<(u64, XfsStartBudget)>> {
    const XFS_IOC_FSCOUNTS: libc::c_ulong = 0x8020_5871;
    let geometry = xfs_geometry(pool)?;
    let block = u64::from(geometry.block_size);
    let mut counts = [0u64; 4];
    if block < 4096
        || geometry.realtime_blocks != 0
        || unsafe { libc::ioctl(pool.as_raw_fd(), XFS_IOC_FSCOUNTS, &mut counts) } != 0
    {
        return Ok(None);
    }

    let quota_files = quotas.files.iter().fold(0u64, |total, file| {
        total.saturating_add(file.blocks_512.saturating_mul(512))
    });
    let (reserved, mut start) =
        xfs_metadata_reserve(&geometry, work, counts[3], exceptional, attributed);
    start.fixed_bytes = start.fixed_bytes.saturating_add(quota_files);
    Ok(Some((reserved.saturating_add(quota_files), start)))
}

fn xfs_metadata_reserve(
    geometry: &XfsGeometry,
    work: WorkQuotaGeometry,
    allocated: u64,
    exceptional: u64,
    attributed: u64,
) -> (u64, XfsStartBudget) {
    let block = u64::from(geometry.block_size);
    let inode_size = u64::from(geometry.inode_size);
    // Keep the pool-wide bound for growth, copies and older observations.
    let inodes = inode_reserve(work, inode_size, allocated, exceptional);
    let groups = u64::from(geometry.group_count).saturating_mul(super::disk::MIB);
    // Reverse mappings can overlap on reflink. Charge every logical block.
    let common = groups.saturating_add(attributed.div_ceil(block).saturating_mul(128));
    let reserved = common
        .saturating_add(inodes)
        .saturating_add(geometry.data_blocks.saturating_mul(128));

    // A physical block cannot be both free (two 8-byte records) and
    // refcounted (one 12-byte record). Keep 96 bytes per block for those
    // trees including splits, internal nodes and alignment. The separate
    // reverse mapping allowance above still includes all shared copies.
    // Charge all allocated chunks, including free inodes, plus exceptional
    // migrated limits. Add ordinary future chunks once the grants are known.
    let fixed_bytes = common
        .saturating_add(geometry.data_blocks.saturating_mul(96))
        .saturating_add(
            allocated
                .saturating_add(exceptional)
                .saturating_mul(inode_size),
        );
    (
        reserved,
        XfsStartBudget {
            fixed_bytes,
            pool_bytes: work.total_bytes,
            inode_bytes: work.workload_inodes.saturating_mul(inode_size),
        },
    )
}

/// Inventory every other project, including project zero, independently of
/// mutable active counters. XFS charges shared blocks to each referencing
/// project, so this bounds the cost even after every active clone diverges.
pub(super) fn exclusive_usage(
    state: &Path,
    active: impl Iterator<Item = (String, String)>,
    sampled_pool_bytes: u64,
    observe_active: impl FnMut(&str, u64),
) -> Result<Option<crate::nodes::disk_capacity::ExclusivePoolUsage>> {
    let _guard = super::disk::try_storage_lock(
        state,
        "native_storage_distinct_quota_sample",
        "",
        "Native storage is busy.",
    )?;
    exclusive_usage_with_storage(state, active, sampled_pool_bytes, observe_active)
}

/// The caller holds the storage gate throughout this sample.
pub(super) fn exclusive_usage_with_storage(
    state: &Path,
    active: impl Iterator<Item = (String, String)>,
    sampled_pool_bytes: u64,
    mut observe_active: impl FnMut(&str, u64),
) -> Result<Option<crate::nodes::disk_capacity::ExclusivePoolUsage>> {
    use crate::nodes::disk_capacity::ExclusivePoolUsage;
    use std::collections::{HashMap, HashSet};

    let path = super::workspace::data_root(state);
    let pool = open(&path)?;
    let (Some(kind), Some(quotas)) = (Pool::of(&pool)?, quota_state(&pool)) else {
        return Ok(None);
    };
    let pool_device = pool.metadata()?.dev();
    let mut owners = HashMap::new();
    for (attempt, run) in active {
        let marker = super::workspace::directory(state, &run)?.join("attempt");
        if !std::fs::read_to_string(marker).is_ok_and(|owner| owner == attempt) {
            continue;
        }
        let workload = super::workspace::workload(state, &run)?;
        let Ok(file) = open(&workload) else {
            continue;
        };
        if file.metadata()?.dev() != pool_device {
            continue;
        }
        if let Ok(project) = owned_project(&workload, &file)
            && project != 0
            && owners.insert(project, attempt).is_some()
        {
            return Ok(None);
        }
    }
    if owners.is_empty() {
        return Ok(None);
    }
    let work = (kind == Pool::Xfs)
        .then(|| project_quota_geometry(&path))
        .transpose()?;
    let mut exceptional = 0u64;
    let mut requested = 0;
    let mut attributed = 0u64;
    let mut unowned = 0u64;
    let mut shared = 0u64;
    let shared_spares = super::spares::shared_projects(state)?;
    let mut matched = HashSet::new();
    loop {
        let mut quota = Quota::default();
        match control(&pool, 0x800009, requested, &mut quota) {
            Err(error) if error.raw_os_error() == Some(libc::ENOENT) => break,
            Err(error) => return Err(error.into()),
            Ok(()) if quota.id < requested => return Ok(None),
            Ok(()) => {}
        }
        attributed = attributed.saturating_add(quota.space);
        if let Some(work) = work {
            // Migrated projects can retain a higher inode limit at the same
            // byte grant, including projects not yet resumed in this sample.
            let ordinary = work.inode_limit(quota.block_hard.saturating_mul(1024));
            exceptional = exceptional.saturating_add(quota.inode_hard.saturating_sub(ordinary));
        }
        if let Some(attempt) = owners.remove(&quota.id) {
            observe_active(&attempt, quota.space);
            matched.insert(attempt);
        } else {
            // An unclaimed spare never diverges, and its base already pays for
            // these blocks. Charging them again would hide backed allowances.
            let duplicate = shared_spares.get(&quota.id).copied().unwrap_or(0);
            let duplicate = duplicate.min(quota.space);
            shared = shared.saturating_add(duplicate);
            unowned = unowned.saturating_add(quota.space - duplicate);
        }
        let Some(next) = quota.id.checked_add(1) else {
            break;
        };
        requested = next;
    }
    let mut xfs_start = None;
    let unattributed = match kind {
        Pool::Ext4 => {
            let Some(extra) = sampled_pool_bytes
                .checked_sub(attributed)
                .filter(|bytes| *bytes <= super::disk::METADATA_RESERVE)
            else {
                return Ok(None);
            };
            extra
        }
        Pool::Xfs => {
            if !reflink(&pool)? {
                return Ok(None);
            }
            let Some(work) = work else {
                return Ok(None);
            };
            let Some((overhead, mut start)) =
                xfs_overhead(&pool, &quotas, attributed, work, exceptional)?
            else {
                return Ok(None);
            };
            let unknown = sampled_pool_bytes.saturating_sub(attributed - shared);
            start.fixed_bytes = unowned.saturating_add(start.fixed_bytes.max(unknown));
            xfs_start = Some(start);
            overhead.max(unknown)
        }
    };
    if matched.is_empty() || !owners.is_empty() {
        return Ok(None);
    }
    let physical = super::workspace::filesystem(&path)?;
    let usable = physical
        .f_blocks
        .saturating_sub(physical.f_bfree.saturating_sub(physical.f_bavail))
        .saturating_mul(physical.f_frsize)
        .saturating_sub(super::disk::METADATA_RESERVE);
    Ok(Some(ExclusivePoolUsage {
        unowned_pool_bytes: unowned.saturating_add(unattributed),
        usable_pool_bytes: usable,
        matched_attempts: matched,
        xfs_start,
        outside_pool_bytes: 0,
    }))
}

fn unused_project(file: &File, mut candidate: u32) -> Result<u32> {
    loop {
        if candidate == 0 {
            return Err(Error::conflict("Invalid native project quota counter."));
        }
        let mut quota = Quota::default();
        match control(file, 0x800009, candidate, &mut quota) {
            Err(error) if error.raw_os_error() == Some(libc::ENOENT) => return Ok(candidate),
            Err(error) => return Err(error.into()),
            Ok(()) if quota.id > candidate => return Ok(candidate),
            Ok(()) => {
                candidate = quota
                    .id
                    .checked_add(1)
                    .ok_or_else(|| Error::unavailable("Native project quota IDs exhausted."))?;
            }
        }
    }
}

pub(super) fn limit(root_path: &Path, bytes: u64) -> Result<()> {
    let root = open(root_path)?;
    let owner = quota_owner(root_path, &root)?;
    let project = owner.project;
    if project == 0 || bytes < 1024 {
        return Err(Error::conflict("Native directory has no project quota."));
    }
    let current = current(&root, project)?;
    let blocks = bytes / 1024;
    let (block_soft, inode_hard, inode_soft) = match owner.migrated_limits {
        Some(limits) if limits.block_hard == blocks => (
            limits.block_soft,
            limits.inode_limit().for_grant(bytes, current.inodes, 0),
            limits.inode_soft,
        ),
        migrated => {
            // Project statfs can report its restricted geometry. Calculate new
            // allocations from the unrestricted data pool's inode capacity.
            let pool = root_path
                .parent()
                .ok_or_else(|| Error::bad("Missing native data pool."))?;
            let calculated = project_quota_geometry(pool)?.inode_limit(bytes);
            let inode_limit = migrated.map_or(calculated, |limits| {
                // A byte grant change can use the new pool's geometry, without
                // stranding either migrated or subsequently admitted files.
                limits
                    .inode_limit()
                    .for_grant(bytes, current.inodes, calculated)
            });
            if current.inodes > inode_limit {
                return Err(Error::conflict(
                    "Native inode use exceeds the granted quota; retained data must be reconciled.",
                ));
            }
            (blocks, inode_limit, inode_limit)
        }
    };
    if (
        current.block_hard,
        current.block_soft,
        current.inode_hard,
        current.inode_soft,
    ) == (blocks, block_soft, inode_hard, inode_soft)
    {
        return Ok(());
    }
    let limits = Quota {
        block_hard: blocks,
        block_soft,
        inode_hard,
        inode_soft,
        ..Default::default()
    };
    set_limits(&root, project, &limits)
}

/// Replaces both limits of a project, and no other field.
fn set_limits(pool: &std::fs::File, project: u32, limits: &Quota) -> Result<()> {
    let mut quota = Quota {
        block_hard: limits.block_hard,
        block_soft: limits.block_soft,
        inode_hard: limits.inode_hard,
        inode_soft: limits.inode_soft,
        valid: 1 | 4,
        ..Default::default()
    };
    operation(pool, 0x800008, project, &mut quota)
}

pub(super) fn usage(root_path: &Path) -> Result<u64> {
    usage_with_inodes(root_path).map(|(bytes, _)| bytes)
}

pub(super) fn usage_with_inodes(root_path: &Path) -> Result<(u64, u64)> {
    let quota = workload_quota(root_path)?;
    Ok((quota.space, quota.inodes))
}

pub(super) fn monitored_usage(root_path: &Path) -> Result<(u64, bool)> {
    let quota = workload_quota(root_path)?;
    let pressure =
        quota.inode_hard > 0 && quota.inodes >= quota.inode_hard.saturating_mul(3).div_ceil(4);
    Ok((quota.space, pressure))
}

fn workload_quota(root_path: &Path) -> Result<Quota> {
    let root = open(root_path)?;
    let project = owned_project(root_path, &root)?;
    if project == 0 {
        return Err(Error::conflict("Native directory has no project quota."));
    }
    current(&root, project)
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

    // Stat the pool root, outside the project's quota-restricted view.
    let pool = super::workspace::filesystem(&super::workspace::data_root(state))?;
    let pool_free = pool.f_bavail.saturating_mul(pool.f_frsize);
    if pool_free == 0
        || pool_free < minimum_free_bytes
        || (pool.f_files > 0 && pool.f_favail < minimum_free_inodes)
    {
        return Ok((Pressure::PoolFull, None));
    }

    let path = super::workspace::workload(state, run)?;
    let root = open(&path)?;
    let project = owned_project(&path, &root)?;
    if project == 0 {
        return Ok((Pressure::Unconfirmed, None));
    }
    let quota = current(&root, project)?;
    let limit = quota.block_hard.saturating_mul(1024);
    // Use the mounted filesystem's geometry without allocating a probe in the
    // possibly full workspace. An ext4 cluster can exceed the statfs fragment.
    let allocation_unit = root
        .metadata()
        .ok()
        .zip(pool_identity(&root).ok())
        .and_then(|(metadata, identity)| read_allocation_unit(&root, metadata.dev(), &identity))
        .unwrap_or(pool.f_frsize);
    let minimum_bytes = allocation_unit.max(minimum_free_bytes);
    let at = crate::config::now().max(0) as u64 / 1000;
    let active_grace = |soft: u64, hard: u64, deadline: u64| {
        soft > 0 && (hard == 0 || soft < hard) && (deadline == 0 || deadline > at)
    };
    Ok((
        Pressure::Available {
            quota_reached: quota.exhausted(minimum_bytes, minimum_free_inodes, at),
        },
        (limit > 0).then_some(RecoveryQuota {
            limit_bytes: limit,
            minimum_bytes,
            soft_quota_may_mask_headroom: active_grace(
                quota.block_soft,
                quota.block_hard,
                quota.block_time,
            ) || active_grace(
                quota.inode_soft,
                quota.inode_hard,
                quota.inode_time,
            ),
        }),
    ))
}

pub(super) fn retained_usage(
    root_path: &Path,
) -> Result<(
    u64,
    u64,
    Option<crate::nodes::disk_capacity::MigratedInodeLimit>,
)> {
    let root = open(root_path)?;
    let owner = quota_owner(root_path, &root)?;
    if owner.project == 0 {
        return Err(Error::conflict("Native directory has no project quota."));
    }
    let usage = current(&root, owner.project)?;
    Ok((
        usage.space,
        usage.inodes,
        owner.migrated_limits.map(MigratedLimits::inode_limit),
    ))
}

async fn allocator_lock(state: &Path) -> Result<crate::file_lock::Guard> {
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            match crate::file_lock::exclusive(
                &state.join("native-project-allocation.lock"),
                "Native project allocation is busy.",
            ) {
                Ok(owner) => return Ok(owner),
                Err(error) if error.is_conflict() => {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
                Err(error) => return Err(error),
            }
        }
    })
    .await
    .map_err(|_| Error::unavailable("Native project allocation timed out; ownership retained."))?
}

pub(super) async fn prepare(state: &Path, root: &Path, bytes: u64) -> Result<()> {
    let counter = state.join("native-project-next");
    // Mount workers do not hold the global storage gate. Serialize identity
    // allocation here across runtimes/processes, including durable publication.
    let _allocator = allocator_lock(state).await?;
    // Consumed IDs are never reused, including after interrupted creation.
    let file = open(root)?;
    if Pool::of(&file)?.is_none() {
        return Err(Error::unavailable(
            "Native directories require a dedicated XFS or ext4 filesystem with project quota enforcement.",
        ));
    }
    let parent = super::workspace::control_for_workload(root)?;
    if parent.join("quota-retirement.json").exists() {
        return Err(Error::conflict(
            "Native quota retirement must finish before admission.",
        ));
    }
    if file.metadata()?.dev() != open(&super::workspace::data_root(state))?.metadata()?.dev()
        || file.metadata()?.dev() == open(state)?.metadata()?.dev()
    {
        return Err(Error::conflict(
            "Native workload must belong to the separate native data filesystem.",
        ));
    }
    if !file.metadata()?.is_dir() {
        return Err(Error::conflict("Native workload must be a directory."));
    }
    tokio::fs::File::open(root.parent().unwrap())
        .await?
        .sync_all()
        .await?;
    let marker = parent.join("quota-owner.json");
    let owner: Ownership = match tokio::fs::read(&marker).await {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if attributes(&file)?.project != 0 || std::fs::read_dir(root)?.next().is_some() {
                return Err(Error::conflict(
                    "Unrecognized native quota tree; retained files were preserved.",
                ));
            }
            let candidate = match tokio::fs::read_to_string(&counter).await {
                Ok(value) => value.parse::<u32>().map_err(Error::internal)?,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => 1,
                Err(error) => return Err(error.into()),
            };
            let project = unused_project(&file, candidate)?;
            let next = project
                .checked_add(1)
                .ok_or_else(|| Error::unavailable("Native project quota IDs exhausted."))?;
            crate::skills::atomic_write(&counter, next.to_string().as_bytes()).await?;
            tokio::fs::File::open(state).await?.sync_all().await?;
            let owner = Ownership::bind(&parent, &file, project)?;
            super::atomic_write(&marker, &serde_json::to_vec(&owner)?).await?;
            owner
        }
        Err(error) => return Err(error.into()),
    };
    owner.validate(&parent, &file)?;
    let run = root
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| Error::bad("Invalid native workload."))?;
    let published = crate::storage::environment::directory(state, run)?
        .join("directory.json")
        .exists();
    match attributes(&file)?.project {
        0 if published => {
            return Err(Error::conflict(
                "Retained native quota identity is missing; recover it before resuming.",
            ));
        }
        0 => set_project(&file, owner.project)?,
        project if project == owner.project => {}
        _ => return Err(Error::conflict("Native workload project was replaced.")),
    }
    limit(root, bytes)
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct Ownership {
    project: u32,
    filesystem: Vec<u8>,
    control_device: u64,
    control_inode: u64,
    control_filesystem: Vec<u8>,
    workload_device: u64,
    workload_inode: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    migrated_limits: Option<MigratedLimits>,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct MigratedLimits {
    block_hard: u64,
    block_soft: u64,
    inode_hard: u64,
    inode_soft: u64,
}

impl MigratedLimits {
    fn inode_limit(self) -> crate::nodes::disk_capacity::MigratedInodeLimit {
        crate::nodes::disk_capacity::MigratedInodeLimit {
            block_hard: self.block_hard,
            inode_hard: self.inode_hard,
        }
    }
}

impl Ownership {
    fn bind(parent: &Path, workload: &File, project: u32) -> Result<Self> {
        let control_file = open(parent)?;
        let control = control_file.metadata()?;
        let data = workload.metadata()?;
        Ok(Self {
            project,
            filesystem: pool_identity(workload)?,
            control_device: control.dev(),
            control_inode: control.ino(),
            control_filesystem: filesystem_identity(&control_file)?,
            workload_device: data.dev(),
            workload_inode: data.ino(),
            migrated_limits: None,
        })
    }

    fn validate(&self, parent: &Path, workload: &File) -> Result<()> {
        let control_file = open(parent)?;
        let control = control_file.metadata()?;
        let metadata = workload.metadata()?;
        if self.project == 0
            || !metadata.is_dir()
            || !control.is_dir()
            || control.ino() != self.control_inode
            || filesystem_identity(&control_file)? != self.control_filesystem
            || metadata.ino() != self.workload_inode
            || pool_identity(workload)? != self.filesystem
        {
            return Err(Error::conflict(
                "Native quota identity belongs to a replaced environment.",
            ));
        }
        Ok(())
    }
}

/// Transfer the record after an anonymous workload root is renamed. The
/// directory, project and limits stay attached to the original inode.
pub(super) async fn adopt_prepared(source: &Path, target: &Path, workload: &Path) -> Result<()> {
    let file = open(workload)?;
    let marker = target.join("quota-owner.json");
    let project = project_io(&file)?;
    if let Ok(bytes) = tokio::fs::read(&marker).await {
        let owner: Ownership = serde_json::from_slice(&bytes)?;
        owner.validate(target, &file)?;
        if owner.project == project {
            return Ok(());
        }
        return Err(Error::conflict("Claimed native quota project changed."));
    }
    let original: Ownership =
        serde_json::from_slice(&tokio::fs::read(source.join("quota-owner.json")).await?)?;
    original.validate(source, &file)?;
    if original.project != project {
        return Err(Error::conflict("Prepared native quota project changed."));
    }
    let owner = Ownership::bind(target, &file, project)?;
    super::atomic_write(&marker, &serde_json::to_vec(&owner)?).await
}

/// Caller owns the conversation and environment locks and has fenced all
/// consumers. The control receipt survives every unlink and a controller crash.
pub(super) async fn retire(control_root: &Path) -> Result<()> {
    let marker = control_root.join("quota-retirement.json");
    let workload = super::workspace::workload_for_control(control_root)?;
    super::workspace::require_no_mounts(&workload)?;
    if !control_root.join("quota-owner.json").exists()
        && !marker.exists()
        && !tokio::fs::try_exists(&workload).await?
    {
        return Ok(());
    }
    let pool = open(workload.parent().unwrap())?;
    let control = open(control_root)?;
    let metadata = control.metadata()?;
    let retirement: Ownership = match tokio::fs::read(&marker).await {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let present = match tokio::fs::symlink_metadata(&workload).await {
                Ok(metadata) if !metadata.is_dir() || metadata.file_type().is_symlink() => {
                    return Err(Error::conflict(
                        "Native workload is not an owned directory.",
                    ));
                }
                Ok(_) => true,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                Err(error) => return Err(error.into()),
            };
            if !present {
                let owner: Ownership = serde_json::from_slice(
                    &tokio::fs::read(control_root.join("quota-owner.json")).await?,
                )?;
                super::atomic_write(&marker, &serde_json::to_vec(&owner)?).await?;
                owner
            } else {
                let file = open(&workload)?;
                let retirement: Ownership =
                    match tokio::fs::read(control_root.join("quota-owner.json")).await {
                        Ok(bytes) => serde_json::from_slice(&bytes)?,
                        Err(error)
                            if error.kind() == std::io::ErrorKind::NotFound
                                && attributes(&file)?.project == 0 =>
                        {
                            // A failed, unassigned preparation has no kernel quota to
                            // release. Never alter the filesystem's project-zero quota.
                            tokio::fs::remove_dir_all(&workload).await?;
                            control.sync_all()?;
                            return Ok(());
                        }
                        Err(error) => return Err(error.into()),
                    };
                retirement.validate(control_root, &file)?;
                super::atomic_write(&marker, &serde_json::to_vec(&retirement)?).await?;
                retirement
            }
        }
        Err(error) => return Err(error.into()),
    };
    match tokio::fs::read(control_root.join("quota-owner.json")).await {
        Ok(bytes) if serde_json::from_slice::<Ownership>(&bytes)? != retirement => {
            return Err(Error::conflict(
                "An old quota retirement cannot remove a replacement environment's ownership.",
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    if metadata.ino() != retirement.control_inode
        || filesystem_identity(&control)? != retirement.control_filesystem
        || pool_identity(&pool)? != retirement.filesystem
    {
        return Err(Error::conflict(
            "Native quota retirement no longer belongs to this environment.",
        ));
    }
    if tokio::fs::try_exists(&workload).await? {
        let file = open(&workload)?;
        let metadata = file.metadata()?;
        if metadata.dev() != pool.metadata()?.dev() || metadata.ino() != retirement.workload_inode {
            return Err(Error::conflict(
                "A replacement native workload cannot be retired by an old quota receipt.",
            ));
        }
        let project = attributes(&file)?.project;
        if project != retirement.project && project != 0 {
            return Err(Error::conflict(
                "Native workload project changed during retirement.",
            ));
        }
        let mut entries = tokio::fs::read_dir(&workload).await?;
        while let Some(entry) = entries.next_entry().await? {
            if entry.file_type().await?.is_dir() {
                tokio::fs::remove_dir_all(entry.path()).await?;
            } else {
                tokio::fs::remove_file(entry.path()).await?;
            }
        }
        set_project(&file, 0)?;
    }
    let mut usage = current(&pool, retirement.project)?;
    if (usage.space != 0 || usage.inodes != 0) && Pool::of(&pool)? == Some(Pool::Xfs) {
        // XFS releases unlinked inodes through its asynchronous inode GC.
        // A sync submits pending work. The affected project may report the
        // old counters for a short time after the syscall returns.
        if unsafe { libc::syncfs(pool.as_raw_fd()) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            usage = current(&pool, retirement.project)?;
            if (usage.space == 0 && usage.inodes == 0) || tokio::time::Instant::now() >= deadline {
                break;
            }
            // An open-unlinked consumer can retain quota indefinitely. Leave
            // its durable retirement receipt in place if it remains charged.
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
    if usage.space != 0 || usage.inodes != 0 {
        return Err(Error::conflict(
            "Native quota still has open or retained consumers; retirement will retry.",
        ));
    }
    set_limits(&pool, retirement.project, &Quota::default())?;
    match tokio::fs::remove_dir(&workload).await {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    // Persist removal on the data filesystem before discarding the recovery
    // intent on the separate control filesystem.
    pool.sync_all()?;
    match tokio::fs::remove_file(control_root.join("quota-owner.json")).await {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    tokio::fs::remove_file(marker).await?;
    control.sync_all()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titan_has_room_for_the_new_grant_even_with_xfs_metadata() {
        let gib = 1024 * super::super::disk::MIB;
        let gb = 1_000_000_000;
        let geometry = XfsGeometry {
            block_size: 4096,
            inode_size: 512,
            group_count: 4,
            inode_max_percent: 25,
            data_blocks: 512 * gib / 4096,
            ..XfsGeometry::default()
        };
        let maximum = xfs_inode_capacity(&geometry);
        let work = WorkQuotaGeometry {
            total_bytes: 512 * gib,
            workload_inodes: maximum - maximum / 100,
            allocation_unit: 4096,
        };
        // Assume a million allocated inodes, 100 GB of other projects,
        // 2 GB outside, and another 100 MB for internal quota files.
        let (overhead, _) = xfs_metadata_reserve(&geometry, work, 1_000_000, 0, 291 * gb);
        let reserved = 100 * gb + 100_000_000 + overhead;
        assert!(reserved + 2 * gb + (248 + 32) * gib <= 512 * gib);
        assert!(291 * gb - reserved >= 44 * gb);
    }

    #[test]
    fn titan_start_accounts_for_all_chunks_and_grants_on_both_pool_reads() {
        use crate::nodes::disk_capacity::ExclusivePoolUsage;
        let gib = 1024 * super::super::disk::MIB;
        let geometry = XfsGeometry {
            block_size: 4096,
            inode_size: 512,
            group_count: 4,
            data_blocks: 700 * gib / 4096,
            ..XfsGeometry::default()
        };
        let work = WorkQuotaGeometry {
            total_bytes: 751_350_841_344,
            workload_inodes: 363_331_584,
            allocation_unit: 4096,
        };
        // Replay the observed aggregate with a combined ten million allocated
        // and exceptional inodes. The old heartbeat did not split those terms.
        let (old, mut start) =
            xfs_metadata_reserve(&geometry, work, 9_000_000, 1_000_000, 630 * gib);
        let unowned_pool_bytes = 745_300_083_000;
        start.fixed_bytes += unowned_pool_bytes - old;
        let basis = ExclusivePoolUsage {
            matched_attempts: ["one".into()].into(),
            unowned_pool_bytes,
            outside_pool_bytes: 2_916_741_607,
            usable_pool_bytes: 751_349_792_768,
            xfs_start: Some(start),
        };

        let used = 637_628_596_711;
        let free = 116_637_937_664;
        let grants = (96 + 32) * gib;
        let credit = basis.start_backing(used, free, grants);
        assert_eq!(basis.backed_bytes(used, free), 0);
        assert!(credit > 4_430_000_000);
        assert!(credit < 81_200_324_608);
        assert_eq!(basis.start_backing(used - gib, free, grants), credit - gib);
        assert_eq!(basis.start_backing(used, free + gib, grants), credit - gib);
        assert_eq!(basis.start_backing(used, free, work.total_bytes), 0);
        let (_, without_exception) = xfs_metadata_reserve(&geometry, work, 9_000_000, 0, 630 * gib);
        assert_eq!(
            start.fixed_bytes - (unowned_pool_bytes - old) - without_exception.fixed_bytes,
            512_000_000
        );
    }

    #[test]
    fn xfs_reserves_future_inode_chunks_even_at_zero_current_usage() {
        let gib = 1024 * super::super::disk::MIB;
        let work = WorkQuotaGeometry {
            total_bytes: 128 * gib,
            workload_inodes: 32 * gib / 512,
            allocation_unit: 4096,
        };
        let reserve = inode_reserve(work, 512, 0, 0);
        // Two 32 GiB projects can each allocate 8 GiB of inode chunks.
        assert!(reserve >= 16 * gib);
        assert!(reserve >= work.inode_limit(work.total_bytes - reserve) * 512);
        let migrated = inode_reserve(work, 512, gib / 512, 2 * gib / 512);
        assert!(migrated >= 3 * gib + work.inode_limit(work.total_bytes - migrated) * 512);
    }

    #[test]
    fn expired_soft_grace_can_exhaust_a_migrated_project_below_the_hard_limit() {
        let mut quota = Quota {
            block_hard: 4096,
            block_soft: 2048,
            space: 2048 * 1024,
            block_time: 10,
            inode_hard: 500,
            inode_soft: 100,
            ..Default::default()
        };
        assert!(!quota.exhausted(4096, 1, 9));
        assert!(quota.exhausted(4096, 1, 10));
        quota.space -= 32 << 10;
        assert!(!quota.exhausted(4096, 1, 10));
        assert!(!quota.exhausted(32 << 10, 1, 10));
        assert!(quota.exhausted(64 << 10, 1, 10));
        quota.space = 1 << 20;
        quota.inodes = 100;
        assert!(!quota.exhausted(4096, 1, 10));
        quota.inode_time = 9;
        assert!(quota.exhausted(4096, 1, 10));
        quota.inodes = 99;
        assert!(!quota.exhausted(4096, 1, 10));
        assert!(quota.exhausted(4096, RESUME_HEADROOM_INODES, 10));
    }

    use std::{fs::OpenOptions, io::Write};
    use tokio::io::{AsyncBufReadExt, BufReader};

    #[test]
    fn ext4_readonly_geometry_requires_the_mounted_volume_identity() {
        let mut sb = [0; 1024];
        sb[0x38..0x3a].copy_from_slice(&(EXT4_MAGIC as u16).to_le_bytes());
        sb[0x18..0x1c].copy_from_slice(&2u32.to_le_bytes());
        sb[0x1c..0x20].copy_from_slice(&6u32.to_le_bytes());
        sb[0x20..0x24].copy_from_slice(&32_768u32.to_le_bytes());
        sb[0x24..0x28].copy_from_slice(&2_048u32.to_le_bytes());
        sb[0x64..0x68].copy_from_slice(&0x200u32.to_le_bytes());
        sb[0x68..0x70].copy_from_slice(&123u64.to_le_bytes());
        let mut identity = [0; 8];
        identity[..4].copy_from_slice(&123u32.to_ne_bytes());
        assert_eq!(
            ext4_superblock_allocation_unit(&sb, 4096, &identity),
            Some(65_536)
        );
        assert_eq!(ext4_superblock_allocation_unit(&sb, 4096, &[0; 8]), None);
        assert_eq!(ext4_superblock_allocation_unit(&sb, 1024, &identity), None);
        sb[0x64..0x68].fill(0);
        assert_eq!(ext4_superblock_allocation_unit(&sb, 4096, &identity), None);
        sb[0x1c..0x20].copy_from_slice(&2u32.to_le_bytes());
        sb[0x24..0x28].copy_from_slice(&32_768u32.to_le_bytes());
        assert_eq!(
            ext4_superblock_allocation_unit(&sb, 4096, &identity),
            Some(4096)
        );
    }

    #[test]
    fn xfs_zero_maxpct_uses_geometry_instead_of_current_free_space() {
        let mut geometry = XfsGeometry {
            data_blocks: 8_192,
            block_size: 4_096,
            inode_size: 512,
            ..XfsGeometry::default()
        };
        assert_eq!(xfs_inode_capacity(&geometry), 65_536);
        geometry.inode_max_percent = 25;
        assert_eq!(xfs_inode_capacity(&geometry), 16_384);
    }

    #[tokio::test]
    async fn project_allocator_is_exclusive_across_independent_waiters() {
        let state = tempfile::tempdir().unwrap();
        let held = allocator_lock(state.path()).await.unwrap();
        let waiting = allocator_lock(state.path());
        tokio::pin!(waiting);
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(20), &mut waiting)
                .await
                .is_err()
        );
        drop(held);
        let _next = tokio::time::timeout(std::time::Duration::from_secs(1), waiting)
            .await
            .unwrap()
            .unwrap();
    }

    #[test]
    fn filesystem_identity_survives_device_renumbering_but_rejects_a_replaced_tree() {
        let root = tempfile::tempdir().unwrap();
        let control_path = root.path().join("control");
        let data_path = root.path().join("data");
        std::fs::create_dir(&control_path).unwrap();
        std::fs::create_dir(&data_path).unwrap();
        let control = open(&control_path).unwrap();
        let data = open(&data_path).unwrap();
        let mut owner = Ownership {
            project: 1,
            filesystem: pool_identity(&data).unwrap(),
            control_device: u64::MAX,
            control_inode: control.metadata().unwrap().ino(),
            control_filesystem: filesystem_identity(&control).unwrap(),
            workload_device: u64::MAX,
            workload_inode: data.metadata().unwrap().ino(),
            migrated_limits: None,
        };
        owner.validate(&control_path, &data).unwrap();
        owner.filesystem[0] ^= 0xff;
        assert!(owner.validate(&control_path, &data).is_err());
    }

    #[test]
    #[ignore = "owned subprocess helper, invoked only by kernel_quota_lifecycle_qualification"]
    fn directory_consumer_child() {
        assert_eq!(
            std::env::var("CAIRN_NATIVE_DISPOSABLE_HOST").as_deref(),
            Ok("1")
        );
        let root = std::path::PathBuf::from(
            std::env::var_os("CAIRN_QUOTA_CONSUMER_ROOT").expect("owned fixture root"),
        );
        match std::env::var("CAIRN_QUOTA_CONSUMER_MODE").unwrap().as_str() {
            "cwd" => std::env::set_current_dir(root).unwrap(),
            "mmap" => {
                let file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(root.join("mapped"))
                    .unwrap();
                let memory = unsafe {
                    libc::mmap(
                        std::ptr::null_mut(),
                        4096,
                        libc::PROT_READ | libc::PROT_WRITE,
                        libc::MAP_SHARED,
                        file.as_raw_fd(),
                        0,
                    )
                };
                assert_ne!(memory, libc::MAP_FAILED);
                drop(file);
            }
            _ => panic!("unsupported fixture consumer"),
        }
        println!("fixture-consumer-ready");
        std::io::stdout().flush().unwrap();
        loop {
            std::thread::park();
        }
    }

    async fn consumer(root: &Path, mode: &str) -> tokio::process::Child {
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "native::quota::tests::directory_consumer_child",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("CAIRN_QUOTA_CONSUMER_ROOT", root)
            .env("CAIRN_QUOTA_CONSUMER_MODE", mode)
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let stdout = child.stdout.take().unwrap();
        let mut reader = BufReader::new(stdout);
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).await.unwrap() > 0);
                if line.contains("fixture-consumer-ready") {
                    break;
                }
            }
        })
        .await
        .unwrap();
        child
    }

    #[test]
    #[ignore = "requires a fresh process and a filled disposable native data mount"]
    fn cold_full_pool_reads_allocation_geometry() {
        assert_eq!(
            std::env::var("CAIRN_NATIVE_DISPOSABLE_HOST").as_deref(),
            Ok("1")
        );
        let state = std::path::PathBuf::from(
            std::env::var_os("CAIRN_NATIVE_QUOTA_TEST_STATE").expect("dedicated fixture state"),
        );
        let pool = super::super::workspace::data_root(&state);
        let directory = open(&pool).unwrap();
        assert!(probe_allocation_unit(&pool, directory.metadata().unwrap().dev()).is_none());
        let unit = observed_allocation_unit(&pool).expect("geometry on a full cold native pool");
        println!("Cold full native allocation unit: {unit} bytes");
    }

    #[tokio::test]
    #[ignore = "requires the dedicated disposable ext4 quota fixture; scripts/ci/qualify-native-quota.mjs"]
    async fn kernel_quota_lifecycle_qualification() {
        use super::super::disk_recovery::{
            Allowance, JobStatus, Observation, Pressure, Recovery, failed_receipt,
        };
        use crate::background_jobs::DiskRecovery;
        use std::io::{Seek, SeekFrom};
        use std::time::Instant;

        assert_eq!(
            std::env::var("CAIRN_NATIVE_DISPOSABLE_HOST").as_deref(),
            Ok("1")
        );
        assert_eq!(unsafe { libc::geteuid() }, 0);
        let state = std::path::PathBuf::from(
            std::env::var_os("CAIRN_NATIVE_QUOTA_TEST_STATE").expect("dedicated fixture state"),
        );
        require(&state).unwrap();
        {
            use super::super::disk;
            let pool = super::super::workspace::data_root(&state);
            let geometry = project_quota_geometry(&pool).unwrap();
            let directory = open(&pool).unwrap();
            let stats = filesystem(&directory).unwrap();
            assert!(geometry.allocation_unit >= stats.f_bsize as u64);
            let device = directory.metadata().unwrap().dev();
            let identity = pool_identity(&directory).unwrap();
            assert_eq!(
                read_allocation_unit(&directory, device, &identity),
                Some(geometry.allocation_unit)
            );
            println!("Native allocation unit: {} bytes", geometry.allocation_unit);
            let separate = tempfile::tempdir_in(&state).unwrap();
            let control = tempfile::tempdir_in(&pool).unwrap();
            let runs = control.path().join("runs");
            std::fs::create_dir(&runs).unwrap();
            let stage = tempfile::Builder::new()
                .prefix(disk::SEED_TEMP_PREFIX)
                .tempdir_in(&runs)
                .unwrap();
            let mut output = std::fs::File::create(stage.path().join("materialized")).unwrap();
            output.write_all(&vec![17u8; disk::MIB as usize]).unwrap();
            output.sync_all().unwrap();
            let on_pool = disk::actual_usage_parts(control.path(), &state).unwrap();
            let separate = disk::actual_usage_parts(separate.path(), &state).unwrap();
            assert_eq!(on_pool.dedicated_pool, separate.dedicated_pool);
            assert_eq!(on_pool.total, separate.total);

            let receipt = disk::Preparation::reserve_staging(
                &state,
                &crate::config::id(),
                2 * disk::MIB,
                control.path(),
                stage.path(),
                None,
            )
            .await
            .unwrap();
            receipt.progress().unwrap().credit(disk::MIB).unwrap();
            assert_eq!(
                disk::usage_sync(control.path(), &state).unwrap(),
                on_pool.total + disk::MIB,
            );
            assert_eq!(
                disk::usage_except(control.path(), &state, &receipt.progress().unwrap().path)
                    .unwrap(),
                on_pool.total,
            );
        }
        let mut concurrent = Vec::new();
        for _ in 0..8 {
            let state = state.clone();
            concurrent.push(tokio::spawn(async move {
                let control = state.join("native").join(crate::config::id());
                crate::skills::private_dir(&control).await.unwrap();
                let workload = super::super::workspace::workload_for_control(&control).unwrap();
                crate::skills::private_dir(&workload).await.unwrap();
                prepare(&state, &workload, 4 * 1024 * 1024).await.unwrap();
                let project = attributes(&open(&workload).unwrap()).unwrap().project;
                (control, project)
            }));
        }
        let mut allocated = std::collections::HashSet::new();
        let mut controls = Vec::new();
        for task in concurrent {
            let (control, project) = task.await.unwrap();
            assert!(
                allocated.insert(project),
                "Concurrent environments shared a project quota"
            );
            controls.push(control);
        }
        for control in controls {
            retire(&control).await.unwrap();
        }
        let root = state.join("native").join(crate::config::id());
        crate::skills::private_dir(&root).await.unwrap();
        let foreign = state.join("native").join(crate::config::id());
        crate::skills::private_dir(&foreign).await.unwrap();
        std::fs::write(foreign.join("retained"), b"another environment").unwrap();
        let foreign_data = super::super::workspace::workload_for_control(&foreign).unwrap();
        crate::skills::private_dir(&foreign_data).await.unwrap();
        prepare(&state, &foreign_data, 4 * 1024 * 1024)
            .await
            .unwrap();
        std::fs::write(
            foreign_data.join("retained"),
            b"another environment on the same data filesystem",
        )
        .unwrap();
        let mut peer = consumer(&foreign_data, "cwd").await;
        let mut projects = Vec::new();
        let mut peak = 0;
        for cycle in 0..5 {
            let workload = super::super::workspace::workload_for_control(&root).unwrap();
            crate::skills::private_dir(&workload).await.unwrap();
            prepare(&state, &workload, 4 * 1024 * 1024).await.unwrap();
            let project = attributes(&open(&workload).unwrap()).unwrap().project;
            assert!(projects.last().is_none_or(|old| project > *old));
            projects.push(project);
            let run = root.file_name().unwrap().to_str().unwrap();
            if cycle == 0 {
                let preallocation = workload.join("preallocate");
                let file = std::fs::File::create(&preallocation).unwrap();
                let result = unsafe { libc::fallocate(file.as_raw_fd(), 0, 0, 8 * 1024 * 1024) };
                assert_eq!(
                    result, -1,
                    "an allocation larger than the project quota must fail"
                );
                assert!(matches!(
                    std::io::Error::last_os_error().raw_os_error(),
                    Some(libc::EDQUOT | libc::ENOSPC)
                ));
                // Some filesystems commit partial extents even on failure.
                // Start the sequential-write case with its own empty file.
                drop(file);
                std::fs::remove_file(preallocation).unwrap();
            }
            let mut file = std::fs::File::create(workload.join("build-output")).unwrap();
            let pool = super::super::workspace::data_root(&state);
            let fragment = super::super::workspace::filesystem(&pool).unwrap().f_frsize;
            let buffer = vec![42; usize::try_from(fragment).unwrap()];
            let failure = loop {
                match file.write_all(&buffer) {
                    Ok(()) => {}
                    Err(error) => break error,
                }
                assert!(file.metadata().unwrap().len() <= 4 * 1024 * 1024);
            };
            assert!(
                matches!(failure.raw_os_error(), Some(libc::EDQUOT | libc::ENOSPC)),
                "{failure}"
            );
            let observe = || {
                let (pressure, quota) = recovery_pressure(&state, run, 0, 1).unwrap();
                Observation {
                    pressure,
                    quota_bytes: quota.map(|quota| quota.limit_bytes),
                    sampled_at: Instant::now(),
                }
            };
            let full = observe();
            let pool_view = pool.join(".cairn-provider-capacity");
            prepare_startup_pool_view(&pool_view).unwrap();
            let unrestricted = open(&pool_view).unwrap();
            assert_eq!(
                starting_headroom(unrestricted.as_raw_fd(), 0, 0),
                Some(true)
            );
            let (free, _) = super::super::directory::work_pool_headroom(&state).unwrap();
            let reserve = free.saturating_sub(RESUME_HEADROOM_BYTES / 2);
            assert_eq!(
                starting_headroom(unrestricted.as_raw_fd(), reserve, 0),
                Some(false)
            );
            let (_, stock_limit) =
                recovery_pressure(&state, run, RESUME_HEADROOM_BYTES, RESUME_HEADROOM_INODES)
                    .unwrap();
            assert!(!stock_limit.unwrap().soft_quota_may_mask_headroom);
            let project_directory = open(&workload).unwrap();
            assert_eq!(
                starting_headroom(project_directory.as_raw_fd(), 0, 0),
                Some(false)
            );
            assert!(matches!(
                (full.pressure, full.quota_bytes),
                (
                    Pressure::Available {
                        quota_reached: true
                    },
                    Some(4_194_304)
                )
            ));
            if cycle == 0 {
                let full_len = file.metadata().unwrap().len();
                file.set_len(full_len - (RESUME_HEADROOM_BYTES / 2))
                    .unwrap();
                assert!(matches!(
                    observe().pressure,
                    Pressure::Available {
                        quota_reached: false
                    }
                ));
                assert!(matches!(
                    recovery_pressure(&state, run, RESUME_HEADROOM_BYTES, RESUME_HEADROOM_INODES)
                        .unwrap()
                        .0,
                    Pressure::Available {
                        quota_reached: true
                    }
                ));
                // Restore the allocation before checking disk-failure recovery.
                file.seek(SeekFrom::End(0)).unwrap();
                file.write_all(&vec![42; (RESUME_HEADROOM_BYTES / 2) as usize])
                    .unwrap();
                assert!(matches!(
                    observe().pressure,
                    Pressure::Available {
                        quota_reached: true
                    }
                ));
            }
            let mut denied = Recovery::default();
            denied.record(Some(("denied", &failed_receipt())), full.quota_bytes);
            let at_limit = Allowance {
                bytes: 4_194_304,
                max: 4_194_304,
                configured: true,
                deferred_grant: false,
                ordinary_request: false,
                process_exited: false,
            };
            assert!(!denied.observe(observe(), at_limit).0);
            assert!(matches!(
                denied.job_status("denied"),
                Some(JobStatus::Finished(DiskRecovery::TaskLimit))
            ));
            // Controller metadata remains writable at byte/inode exhaustion.
            super::super::atomic_write(&root.join("attempt"), cycle.to_string().as_bytes())
                .await
                .unwrap();
            drop(file);
            let mut recovery = Recovery::default();
            recovery.record(Some(("build", &failed_receipt())), full.quota_bytes);
            let granted = Allowance {
                bytes: 8_388_608,
                max: 8_388_608,
                ..at_limit
            };
            assert!(!recovery.observe(observe(), granted).0);
            assert!(matches!(
                recovery.job_status("build"),
                Some(JobStatus::Pending(_))
            ));
            prepare(&state, &workload, 8 * 1024 * 1024).await.unwrap();
            let grown = observe();
            assert_eq!(
                starting_headroom(project_directory.as_raw_fd(), 0, 0),
                Some(true)
            );
            assert!(matches!(
                (grown.pressure, grown.quota_bytes),
                (
                    Pressure::Available {
                        quota_reached: false
                    },
                    Some(8_388_608)
                )
            ));
            assert!(matches!(
                recovery_pressure(&state, run, RESUME_HEADROOM_BYTES, RESUME_HEADROOM_INODES)
                    .unwrap()
                    .0,
                Pressure::Available {
                    quota_reached: false
                }
            ));
            assert!(!recovery.observe(grown, granted).0);
            assert!(matches!(
                recovery.job_status("build"),
                Some(JobStatus::Finished(DiskRecovery::QuotaApplied {
                    quota_bytes: 8_388_608
                }))
            ));
            let mut file = std::fs::OpenOptions::new()
                .append(true)
                .open(workload.join("build-output"))
                .unwrap();
            file.write_all(&buffer).unwrap();
            file.sync_all().unwrap();
            peak = peak.max(usage(&workload).unwrap());
            if cycle == 0 {
                let attempt = crate::config::id();
                super::super::atomic_write(&root.join("attempt"), attempt.as_bytes())
                    .await
                    .unwrap();
                let data = state.join("unused-manager");
                let usage = super::super::disk::actual_usage_parts(&data, &state).unwrap();
                let run = root.file_name().unwrap().to_str().unwrap().to_owned();
                let basis = exclusive_usage(
                    &state,
                    std::iter::once((attempt.clone(), run)),
                    usage.dedicated_pool.unwrap(),
                    |id, bytes| {
                        assert_eq!(id, attempt);
                        assert!(bytes >= buffer.len() as u64);
                    },
                )
                .unwrap()
                .expect("exclusive project quota accounts for this quiescent pool");
                assert!(basis.matched_attempts.contains(&attempt));
                assert!(basis.unowned_pool_bytes >= self::usage(&foreign_data).unwrap());
            }
            // An unlinked but open file retains quota. Persisted retirement
            // cannot acknowledge success until that last consumer is gone.
            assert!(retire(&root).await.is_err());
            assert!(root.join("quota-retirement.json").exists());
            assert!(!workload.join("build-output").exists());
            drop(file);
            retire(&root).await.unwrap();
            retire(&root).await.unwrap();
            assert!(!workload.exists());
            assert!(!root.join("quota-retirement.json").exists());
            let mut released = Quota::default();
            match control(
                &open(&super::super::workspace::data_root(&state)).unwrap(),
                0x800007,
                project,
                &mut released,
            ) {
                Ok(()) => assert_eq!(
                    (
                        released.space,
                        released.inodes,
                        released.block_hard,
                        released.inode_hard
                    ),
                    (0, 0, 0, 0)
                ),
                Err(error) => assert!(matches!(
                    error.raw_os_error(),
                    Some(libc::ENOENT | libc::ESRCH)
                )),
            }
            assert_eq!(
                std::fs::read(foreign.join("retained")).unwrap(),
                b"another environment"
            );
        }
        let workload = super::super::workspace::workload_for_control(&root).unwrap();
        crate::skills::private_dir(&workload).await.unwrap();
        prepare(&state, &workload, 4 * 1024 * 1024).await.unwrap();
        let pool = super::super::workspace::data_root(&state);
        let initial_inodes = super::super::workspace::filesystem(&pool).unwrap().f_favail;
        let mut inode_error = None;
        for index in 0..initial_inodes + 1 {
            match std::fs::File::create(workload.join(format!("inode-{index}"))) {
                Ok(file) => drop(file),
                Err(error) => {
                    inode_error = Some(error);
                    break;
                }
            }
        }
        assert!(matches!(
            inode_error.and_then(|error| error.raw_os_error()),
            Some(libc::EDQUOT | libc::ENOSPC)
        ));
        assert!(
            super::super::workspace::filesystem(&pool).unwrap().f_favail > 0,
            "per-environment inode quota must leave pool headroom"
        );
        super::super::atomic_write(&root.join("attempt"), b"inode-exhaustion-recovery")
            .await
            .unwrap();
        retire(&root).await.unwrap();
        crate::skills::private_dir(&workload).await.unwrap();
        prepare(&state, &workload, 4 * 1024 * 1024).await.unwrap();
        std::fs::write(workload.join("mapped"), vec![0; 4096]).unwrap();
        for mode in ["cwd", "mmap"] {
            let mut child = consumer(&workload, mode).await;
            assert!(
                super::super::systemd::directory_consumers::stop(&workload)
                    .await
                    .is_err(),
                "missed external {mode} consumer"
            );
            child.kill().await.unwrap();
            child.wait().await.unwrap();
            super::super::systemd::directory_consumers::stop(&workload)
                .await
                .unwrap();
            assert!(
                peer.try_wait().unwrap().is_none(),
                "another conversation's consumer was stopped"
            );
        }
        let mut held = std::fs::File::create(workload.join("held")).unwrap();
        held.write_all(b"old open data").unwrap();
        held.sync_all().unwrap();
        assert!(retire(&root).await.is_err());
        let stale = tokio::fs::read(root.join("quota-retirement.json"))
            .await
            .unwrap();
        drop(held);
        retire(&root).await.unwrap();
        assert_eq!(
            std::fs::read(foreign_data.join("retained")).unwrap(),
            b"another environment on the same data filesystem"
        );
        peer.kill().await.unwrap();
        peer.wait().await.unwrap();
        retire(&foreign).await.unwrap();
        crate::skills::private_dir(&workload).await.unwrap();
        prepare(&state, &workload, 4 * 1024 * 1024).await.unwrap();
        std::fs::write(workload.join("new-environment"), b"must survive").unwrap();
        super::super::atomic_write(&root.join("quota-retirement.json"), &stale)
            .await
            .unwrap();
        assert!(retire(&root).await.is_err());
        assert_eq!(
            std::fs::read(workload.join("new-environment")).unwrap(),
            b"must survive"
        );
        tokio::fs::remove_file(root.join("quota-retirement.json"))
            .await
            .unwrap();
        retire(&root).await.unwrap();
        assert_eq!(
            std::fs::read_dir(&root).unwrap().count(),
            1,
            "only the retained control record remains"
        );
        println!(
            "{}",
            serde_json::json!({ "cycles": 5, "peakAllocatedBytes": peak, "remainingWorkloads": 0, "remainingRetirementIntents": 0, "retained": ["fixture control record", "node project counter", "unrelated environment"] })
        );
    }
}
