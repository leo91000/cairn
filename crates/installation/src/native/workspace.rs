//! Native workspace ownership, file copying and disk accounting.
#[cfg(not(target_os = "linux"))]
use crate::linux_abi as libc;
use crate::{
    error::{Error, Result},
    nodes::files,
    skills::private_dir,
};
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
};
use tokio::io::BufReader;

pub fn directory(state: &Path, run: &str) -> Result<PathBuf> {
    crate::validation::uuid(run)?;
    let path = state.join("native").join(run);
    require_real_directory(&path)?;
    Ok(path)
}

/// The directory of all workloads. A Linux node mounts its data pool here. A
/// Mac has no bind mounts, so this links to the path that workloads see.
pub(super) fn data_root(state: &Path) -> PathBuf {
    let pool = state.join("native-data");
    if cfg!(target_os = "macos")
        && let Ok(target) = std::fs::read_link(&pool)
    {
        return target;
    }
    pool
}

pub(super) fn workload(state: &Path, run: &str) -> Result<PathBuf> {
    crate::validation::uuid(run)?;
    let path = data_root(state).join(run);
    require_real_directory(&path)?;
    Ok(path)
}

fn require_real_directory(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(Error::conflict(
            "Native environment directory cannot be an alias.",
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn control_for_workload(workload: &Path) -> Result<PathBuf> {
    let pool = workload
        .parent()
        .ok_or_else(|| Error::bad("Missing native data pool."))?;
    if cfg!(target_os = "macos") {
        let state = super::state_dir();
        if data_root(&state) == pool {
            let run = workload.file_name().and_then(|name| name.to_str());
            return directory(&state, run.unwrap_or(""));
        }
    }
    if pool.file_name().is_none_or(|name| name != "native-data") {
        return Err(Error::bad("Native workload is outside its data pool."));
    }
    let state = pool
        .parent()
        .ok_or_else(|| Error::bad("Missing native state."))?;
    directory(
        state,
        workload
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(""),
    )
}

pub(super) fn workload_for_control(control: &Path) -> Result<PathBuf> {
    let native = control
        .parent()
        .ok_or_else(|| Error::bad("Missing native control namespace."))?;
    if native.file_name().is_none_or(|name| name != "native") {
        return Err(Error::bad("Invalid native control namespace."));
    }
    workload(
        native
            .parent()
            .ok_or_else(|| Error::bad("Missing native state."))?,
        control
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(""),
    )
}

pub(super) fn mount_path(path: &str) -> std::io::Result<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let mut bytes = Vec::new();
    let input = path.as_bytes();
    let mut offset = 0;
    while offset < input.len() {
        if input[offset] != b'\\' {
            bytes.push(input[offset]);
            offset += 1;
            continue;
        }
        let code = input
            .get(offset + 1..offset + 4)
            .ok_or_else(|| std::io::Error::other("Invalid mount path"))?;
        let byte = match code {
            b"040" => b' ',
            b"011" => b'\t',
            b"012" => b'\n',
            b"134" => b'\\',
            _ => return Err(std::io::Error::other("Invalid mount escape")),
        };
        bytes.push(byte);
        offset += 4;
    }
    Ok(std::ffi::OsString::from_vec(bytes).into())
}

fn parse_mount_points(mounts: &str) -> std::io::Result<Vec<PathBuf>> {
    mounts
        .lines()
        .map(|line| {
            let path = line
                .split_whitespace()
                .nth(4)
                .ok_or_else(|| std::io::Error::other("Invalid mount inventory"))?;
            mount_path(path)
        })
        .collect()
}

#[cfg(target_os = "macos")]
pub(super) fn mount_points() -> Result<Vec<PathBuf>> {
    crate::host::mount_points().map_err(Into::into)
}

#[cfg(not(target_os = "macos"))]
pub(super) fn mount_points() -> Result<Vec<PathBuf>> {
    Ok(parse_mount_points(&std::fs::read_to_string(
        "/proc/self/mountinfo",
    )?)?)
}

pub(super) fn contains_mount(root: &Path, mounts: &[PathBuf]) -> bool {
    mounts.iter().any(|mount| mount.starts_with(root))
}

/// An ordinary retained tree must contain no controller-visible submounts.
/// Never recursively erase data supplied by an unrecognized bind or filesystem.
pub(super) fn require_no_mounts(root: &Path) -> Result<()> {
    if contains_mount(root, &mount_points()?) {
        return Err(Error::conflict(
            "Native directory contains an unrecognized mount; ownership is retained without removing its contents.",
        ));
    }
    Ok(())
}

pub async fn execution_ownership(state: &Path, run: &str) -> Result<crate::file_lock::Guard> {
    super::cleanup::check(state, run)?;
    let root = directory(state, run)?;
    private_dir(&root).await?;
    crate::file_lock::exclusive(
        &root.join("owner.lock"),
        crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY_MESSAGE,
    )
    .map_err(|error| {
        if error.is_conflict() {
            return Error::coded(
                503,
                crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY,
                error.message,
            );
        }
        error
    })
}

#[cfg(test)]
pub async fn copy(source: &Path, target: &Path, budget: u64) -> Result<()> {
    copy_admitted(source, target, budget, CopyDurability::Synced, &mut |_| {
        Ok(())
    })
    .await
}

/// Who makes a copied tree durable before it is published.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum CopyDurability {
    /// Every file and directory is synced before the copy returns.
    Synced,
    /// The caller opened the target filesystem before the copy, and syncs that
    /// descriptor before anything relies on the tree.
    CallerBarrier,
}

pub(super) async fn copy_admitted(
    source: &Path,
    target: &Path,
    budget: u64,
    durability: CopyDurability,
    admit: &mut (impl FnMut(u64) -> Result<()> + Send),
) -> Result<()> {
    let (mut writer, reader) = tokio::io::duplex(131072);
    let source = source.to_owned();
    let send = tokio::spawn(async move { files::send(&source, &mut writer).await });
    // Both production callers run inside ingress::write. Its isolated runtime
    // owns the quota-limited blocking pool and outlives the receive and drain.
    let mut syncs = files::FileSyncs::default();
    let result = files::receive_admitted(
        &mut BufReader::new(reader),
        target,
        budget,
        budget,
        |_| std::future::ready(Ok(0)),
        match durability {
            CopyDurability::Synced => files::Durability::Pipelined(&mut syncs),
            CopyDurability::CallerBarrier => files::Durability::StagedTree,
        },
        admit,
    )
    .await;
    let result = syncs.finish(result).await;
    if result.is_err() {
        send.abort();
        let _ = send.await;
        return result;
    }
    send.await.map_err(Error::internal)??;
    match durability {
        CopyDurability::Synced => sync_directories(target).await,
        CopyDurability::CallerBarrier => Ok(()),
    }
}

/// Files received through nodes::files are already synced; sync each directory
/// from leaves upward before publishing the prepared tree.
async fn sync_directories(root: &Path) -> Result<()> {
    let mut pending = vec![root.to_owned()];
    let mut directories = Vec::new();
    while let Some(path) = pending.pop() {
        let metadata = tokio::fs::symlink_metadata(&path).await?;
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            continue;
        }
        let mut entries = tokio::fs::read_dir(&path).await?;
        while let Some(entry) = entries.next_entry().await? {
            if entry.file_type().await?.is_dir() {
                pending.push(entry.path());
            }
        }
        directories.push(path);
    }
    for directory in directories.into_iter().rev() {
        tokio::fs::File::open(directory).await?.sync_all().await?;
    }
    Ok(())
}

/// Call only while holding the conversation's physical lock and after its cgroup is empty.
/// Run on the owning ingress or base-warming worker. Keep the walk on that
/// thread so no ownership changes can outlive its locks or cancellation.
pub fn own_tree(root: &Path, uid: u32, gid: u32) -> Result<()> {
    let stop = tokio_util::sync::CancellationToken::new();
    own_tree_with_stop(root, uid, gid, &stop, &crate::parallel::Foreground)
}

pub(crate) fn own_tree_with_stop(
    root: &Path,
    uid: u32,
    gid: u32,
    stop: &tokio_util::sync::CancellationToken,
    pace: &dyn crate::parallel::Pace,
) -> Result<()> {
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        if stop.is_cancelled() {
            return Err(Error::unavailable("Native base ownership stopped."));
        }
        pace.advance();
        let metadata = std::fs::symlink_metadata(&path)?;
        std::os::unix::fs::lchown(&path, Some(uid), Some(gid))?;
        if metadata.is_dir() && !metadata.file_type().is_symlink() {
            for entry in std::fs::read_dir(&path)? {
                if stop.is_cancelled() {
                    return Err(Error::unavailable("Native base ownership stopped."));
                }
                pending.push(entry?.path());
            }
            std::fs::set_permissions(
                &path,
                std::fs::Permissions::from_mode(metadata.permissions().mode() | 0o700),
            )?;
        }
    }
    Ok(())
}

pub async fn bytes(root: &Path) -> Result<u64> {
    let root = root.to_owned();
    tokio::task::spawn_blocking(move || measure(&root, false))
        .await
        .map_err(Error::internal)?
}

/// Descriptor-relative traversal is shared by synchronous block admission and
/// asynchronous status sampling. It never follows workload links or opens FIFOs.
#[derive(Clone, Copy)]
enum Measurement {
    Logical,
    Allocated,
    ExclusiveCredit,
    Reclaimable,
}

pub(crate) fn measure(root: &Path, physical: bool) -> Result<u64> {
    let basis = if physical {
        Measurement::Allocated
    } else {
        Measurement::Logical
    };
    measure_with_seen(root, basis, None, None, &|| Ok(()))
}

pub(crate) fn measure_unique(
    root: &Path,
    physical: bool,
    seen: &mut std::collections::HashSet<(u64, u64)>,
    excluded_device: Option<u64>,
) -> Result<u64> {
    let basis = if physical {
        Measurement::Allocated
    } else {
        Measurement::Logical
    };
    measure_with_seen(root, basis, Some(seen), excluded_device, &|| Ok(()))
}

/// Future-space credit uses pinned ancestry, unique inodes and allocated bytes
/// capped by logical tmp usage. Unknown paths never create a reservation credit.
pub(super) fn credit_bytes(root: &Path) -> Result<u64> {
    let mut seen = std::collections::HashSet::new();
    measure_with_seen(
        root,
        Measurement::ExclusiveCredit,
        Some(&mut seen),
        None,
        &|| Ok(()),
    )
}

/// Conservative physical bytes exclusively held by this workload on its pool.
pub(super) fn reclaimable_bytes(root: &Path) -> Result<u64> {
    reclaimable_bytes_checked(root, &|| Ok(()))
}

fn reclaimable_bytes_checked(root: &Path, check: &impl Fn() -> Result<()>) -> Result<u64> {
    let mut seen = std::collections::HashSet::new();
    measure_with_seen(root, Measurement::Reclaimable, Some(&mut seen), None, check)
}

/// Reclamation must be possible under the same mount fence used by erasure.
pub(super) fn reclaimable_workload_bytes(
    root: &Path,
    check: impl Fn() -> Result<()>,
) -> Result<u64> {
    check()?;
    require_no_mounts(root)?;
    let bytes = reclaimable_bytes_checked(root, &check)?;
    check()?;
    require_no_mounts(root)?;
    check()?;
    Ok(bytes)
}

pub(super) struct ExtentUsage {
    pub exclusive: u64,
    pub shared: u64,
    pub fully_written: bool,
}

pub(super) fn extent_usage(
    file: &std::fs::File,
    range: std::ops::Range<u64>,
    check: &impl Fn() -> Result<()>,
) -> Result<ExtentUsage> {
    use std::os::fd::AsRawFd;

    const FS_IOC_FIEMAP: libc::c_ulong = 0xc020_660b;
    const EXTENTS: usize = 32;
    const LAST: u32 = 0x01;
    const UNWRITTEN: u32 = 0x800;
    const SHARED: u32 = 0x2000;
    #[derive(Clone, Copy, Default)]
    #[repr(C)]
    struct Extent {
        logical: u64,
        physical: u64,
        len: u64,
        reserved64: [u64; 2],
        flags: u32,
        reserved: [u32; 3],
    }
    #[repr(C)]
    struct Map {
        start: u64,
        length: u64,
        flags: u32,
        mapped: u32,
        count: u32,
        reserved: u32,
        extents: [Extent; EXTENTS],
    }

    // Open the pinned regular inode, never the mutable path supplied by the agent.
    let data = std::fs::File::open(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
    let mut start = range.start;
    let mut written_end = start;
    let mut total = 0u64;
    let mut shared = 0u64;
    while start < range.end {
        check()?;
        let mut map = Map {
            start,
            length: range.end - start,
            flags: 0,
            mapped: 0,
            count: EXTENTS as u32,
            reserved: 0,
            extents: [Extent::default(); EXTENTS],
        };
        if unsafe { libc::ioctl(data.as_raw_fd(), FS_IOC_FIEMAP, &mut map) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let extents = map
            .extents
            .get(..map.mapped as usize)
            .ok_or_else(|| Error::unavailable("Native filesystem returned invalid extent data."))?;
        let Some(last) = extents.last() else {
            break;
        };
        for extent in extents {
            if extent.physical == 0 {
                continue;
            }
            let end = extent.logical.saturating_add(extent.len).min(range.end);
            // Sharing requires contiguous, written data on both inodes.
            if extent.logical <= written_end && extent.flags & !(LAST | SHARED) == 0 {
                written_end = written_end.max(end);
            }
            // Reclaimable allocation can include unwritten private blocks.
            let bytes = end.saturating_sub(extent.logical.max(start));
            if extent.flags & !(LAST | UNWRITTEN) == 0 {
                total = total.saturating_add(bytes);
            } else if extent.flags & !LAST == SHARED {
                shared = shared.saturating_add(bytes);
            }
        }
        let end = last.logical.saturating_add(last.len);
        if last.flags & LAST != 0 || end <= start || end == u64::MAX {
            break;
        }
        start = end;
    }
    Ok(ExtentUsage {
        exclusive: total,
        shared,
        fully_written: written_end == range.end,
    })
}

/// Removes a tree that a fenced workload may have restricted.
#[cfg(not(target_os = "macos"))]
pub(super) async fn remove_tree(path: &Path) -> std::io::Result<()> {
    tokio::fs::remove_dir_all(path).await
}

/// The controller on a Mac is not root: read-only directories, such as those of
/// Go's module cache, need write access first. Files of other accounts need sudo.
#[cfg(target_os = "macos")]
pub(super) async fn remove_tree(path: &Path) -> std::io::Result<()> {
    let denied = |error: &std::io::Error| error.kind() == std::io::ErrorKind::PermissionDenied;
    match tokio::fs::remove_dir_all(path).await {
        Err(error) if denied(&error) => {}
        result => return result,
    }

    let owned = path.to_owned();
    tokio::task::spawn_blocking(move || make_removable(&owned))
        .await
        .map_err(std::io::Error::other)?;
    let error = match tokio::fs::remove_dir_all(path).await {
        Err(error) if denied(&error) => error,
        result => return result,
    };

    let removed = tokio::process::Command::new("/usr/bin/sudo")
        .args(["-n", "--", "/bin/rm", "-rf", "--"])
        .arg(path)
        .env_clear()
        .current_dir("/")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .status()
        .await?;
    if removed.success() {
        Ok(())
    } else {
        Err(error)
    }
}

/// Never follows a link. What stays restricted makes the next removal fail.
#[cfg(target_os = "macos")]
fn make_removable(root: &Path) {
    use std::os::unix::fs::PermissionsExt;

    let mut pending = vec![root.to_owned()];
    while let Some(directory) = pending.pop() {
        let _ = std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700));
        let Ok(entries) = std::fs::read_dir(&directory) else {
            continue;
        };
        pending.extend(
            entries
                .flatten()
                .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                .map(|entry| entry.path()),
        );
    }
}

/// Darwin has no path to an open directory's entries. This walk never follows a
/// link, but the workload can move a directory while the walk reads it.
#[cfg(target_os = "macos")]
fn measure_with_seen(
    root: &Path,
    basis: Measurement,
    mut seen: Option<&mut std::collections::HashSet<(u64, u64)>>,
    excluded_device: Option<u64>,
    check: &impl Fn() -> Result<()>,
) -> Result<u64> {
    use std::os::unix::fs::MetadataExt;

    check()?;
    let reclaimable = matches!(basis, Measurement::Reclaimable);
    let device = match std::fs::symlink_metadata(root) {
        Ok(metadata) if metadata.is_dir() => metadata.dev(),
        Ok(_) => {
            return Err(Error::conflict(
                "Native environment directory cannot be an alias.",
            ));
        }
        Err(error)
            if (seen.is_some() || matches!(basis, Measurement::ExclusiveCredit))
                && !reclaimable
                && error.kind() == std::io::ErrorKind::NotFound =>
        {
            return Ok(0);
        }
        Err(error) => return Err(error.into()),
    };
    // Unlike the Linux controller, this one is not root. A directory that the
    // workload restricts must not end its execution.
    let vanished = |error: &std::io::Error| {
        !reclaimable
            && matches!(
                error.kind(),
                std::io::ErrorKind::NotFound
                    | std::io::ErrorKind::PermissionDenied
                    | std::io::ErrorKind::NotADirectory
            )
    };
    let mut pending = vec![root.to_owned()];
    let mut total = 0u64;
    while let Some(directory) = pending.pop() {
        check()?;
        let entries = match std::fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if vanished(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            check()?;
            let entry = entry?;
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(error) if vanished(&error) => continue,
                Err(error) => return Err(error.into()),
            };
            if reclaimable && metadata.dev() != device {
                continue;
            }
            let inode = (metadata.dev(), metadata.ino());
            if metadata.is_dir() {
                let skipped = match basis {
                    Measurement::Logical => seen.as_ref().is_some_and(|seen| seen.contains(&inode)),
                    Measurement::Allocated => false,
                    Measurement::ExclusiveCredit | Measurement::Reclaimable => {
                        seen.as_mut().is_some_and(|seen| !seen.insert(inode))
                    }
                };
                if !skipped {
                    pending.push(entry.path());
                }
                continue;
            }
            if !metadata.is_file()
                || Some(metadata.dev()) == excluded_device
                || seen.as_mut().is_some_and(|seen| !seen.insert(inode))
            {
                continue;
            }
            let allocated = metadata.blocks().saturating_mul(512);
            total = total.saturating_add(match basis {
                Measurement::Logical => metadata.len(),
                Measurement::Allocated => allocated,
                Measurement::ExclusiveCredit if metadata.nlink() == 1 => {
                    metadata.len().min(allocated)
                }
                // A clone can share these blocks. Never promise to free them.
                Measurement::ExclusiveCredit | Measurement::Reclaimable => 0,
            });
        }
    }
    Ok(total)
}

#[cfg(not(target_os = "macos"))]
fn measure_with_seen(
    root: &Path,
    basis: Measurement,
    mut seen: Option<&mut std::collections::HashSet<(u64, u64)>>,
    excluded_device: Option<u64>,
    check: &impl Fn() -> Result<()>,
) -> Result<u64> {
    use std::{
        ffi::CString,
        os::{
            fd::{AsRawFd, FromRawFd},
            unix::{
                ffi::OsStrExt,
                fs::{MetadataExt, OpenOptionsExt},
            },
        },
    };
    check()?;
    let directory = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(root);
    let directory = match directory {
        Ok(directory) => directory,
        Err(error)
            if (seen.is_some() || matches!(basis, Measurement::ExclusiveCredit))
                && !matches!(basis, Measurement::Reclaimable)
                && error.kind() == std::io::ErrorKind::NotFound =>
        {
            return Ok(0);
        }
        Err(error) => return Err(error.into()),
    };
    let device = directory.metadata()?.dev();
    let entries = std::fs::read_dir(format!("/proc/self/fd/{}", directory.as_raw_fd()))?;
    let mut stack = vec![(directory, entries)];
    let mut total = 0u64;
    while let Some((directory, entries)) = stack.last_mut() {
        check()?;
        let Some(entry) = entries.next() else {
            stack.pop();
            continue;
        };
        let entry = match entry {
            Ok(entry) => entry,
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && !matches!(basis, Measurement::Reclaimable) =>
            {
                continue;
            }
            Err(error) => return Err(Error::from(error)),
        };
        let name = CString::new(entry.file_name().as_bytes()).map_err(Error::internal)?;
        // O_PATH never opens a device or FIFO. Each directory descriptor pins
        // its ancestry, so renames and symlink swaps cannot escape this tree.
        let fd = unsafe {
            libc::openat(
                directory.as_raw_fd(),
                name.as_ptr(),
                libc::O_PATH | libc::O_CLOEXEC | libc::O_NOFOLLOW,
            )
        };
        if fd < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == std::io::ErrorKind::NotFound
                && !matches!(basis, Measurement::Reclaimable)
            {
                continue;
            }
            return Err(error.into());
        }
        let file = unsafe { std::fs::File::from_raw_fd(fd) };
        let metadata = file.metadata()?;
        if matches!(basis, Measurement::Reclaimable) && metadata.dev() != device {
            continue;
        }
        if metadata.is_dir() {
            // A bounded staging root already measured under its receipt
            // may now have additional children or its published name.
            if matches!(basis, Measurement::Logical)
                && seen
                    .as_ref()
                    .is_some_and(|seen| seen.contains(&(metadata.dev(), metadata.ino())))
            {
                continue;
            }
            if matches!(
                basis,
                Measurement::ExclusiveCredit | Measurement::Reclaimable
            ) && seen
                .as_mut()
                .is_some_and(|seen| !seen.insert((metadata.dev(), metadata.ino())))
            {
                continue;
            }
            let entries = std::fs::read_dir(format!("/proc/self/fd/{}", file.as_raw_fd()))?;
            stack.push((file, entries));
        } else if metadata.is_file() && Some(metadata.dev()) != excluded_device {
            if seen
                .as_mut()
                .is_some_and(|seen| !seen.insert((metadata.dev(), metadata.ino())))
            {
                continue;
            }
            let allocated = metadata.blocks().saturating_mul(512);
            let size = match basis {
                Measurement::Logical => metadata.len(),
                Measurement::Allocated => allocated,
                Measurement::ExclusiveCredit if metadata.nlink() == 1 => {
                    metadata.len().min(allocated)
                }
                Measurement::Reclaimable if metadata.nlink() == 1 && allocated > 0 => {
                    extent_usage(&file, 0..u64::MAX, check)?
                        .exclusive
                        .min(allocated)
                }
                Measurement::ExclusiveCredit | Measurement::Reclaimable => 0,
            };
            total = total.saturating_add(size);
        }
    }
    Ok(total)
}

/// Host extraction and sparse images use this filesystem's allocation unit.
pub(crate) fn filesystem(path: &Path) -> Result<libc::statvfs> {
    let path =
        std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).map_err(Error::internal)?;
    let mut capacity = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    if unsafe { libc::statvfs(path.as_ptr(), capacity.as_mut_ptr()) } != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(unsafe { capacity.assume_init() })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn native_import_preserves_modes_and_links_across_sync_batches() {
        use std::{fs, os::unix::fs::MetadataExt};

        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let target = root.path().join("target");
        let outside = root.path().join("outside");
        fs::create_dir(&outside).unwrap();
        fs::set_permissions(&outside, fs::Permissions::from_mode(0o500)).unwrap();
        let nested = source.join("nested");
        fs::create_dir_all(&nested).unwrap();
        for index in 0..35 {
            let file = nested.join(index.to_string());
            fs::write(&file, [index; 8]).unwrap();
            fs::set_permissions(file, fs::Permissions::from_mode(0o751)).unwrap();
        }
        std::os::unix::fs::symlink(&outside, nested.join("link")).unwrap();
        fs::set_permissions(&nested, fs::Permissions::from_mode(0o550)).unwrap();

        copy(&source, &target, 35 * 8).await.unwrap();
        let imported = target.join("nested");
        let mode = |path: &Path| fs::metadata(path).unwrap().mode() & 0o777;
        assert_eq!(mode(&imported), 0o550);
        let owner = fs::metadata(&target).unwrap();
        let stop = tokio_util::sync::CancellationToken::new();
        stop.cancel();
        assert!(
            own_tree_with_stop(
                &target,
                owner.uid(),
                owner.gid(),
                &stop,
                &crate::parallel::Foreground
            )
            .is_err()
        );
        assert_eq!(mode(&imported), 0o550);

        own_tree(&target, owner.uid(), owner.gid()).unwrap();
        assert_eq!(mode(&imported), 0o750);
        assert_eq!(mode(&outside), 0o500);
        assert_eq!(fs::read_link(imported.join("link")).unwrap(), outside);
        for index in 0..35 {
            let file = imported.join(index.to_string());
            assert_eq!(mode(&file), 0o751);
            assert_eq!(fs::read(file).unwrap(), [index; 8]);
        }
        fs::set_permissions(nested, fs::Permissions::from_mode(0o700)).unwrap();
    }

    #[tokio::test]
    async fn restricted_directories_are_measured_and_removed() {
        use std::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let tree = root.path().join("tree");
        std::fs::create_dir_all(tree.join("module/nested")).unwrap();
        std::fs::create_dir(tree.join("closed")).unwrap();
        std::fs::write(tree.join("module/nested/file"), vec![7; 64 * 1024]).unwrap();
        let restrict = |path: &str, mode| {
            std::fs::set_permissions(tree.join(path), std::fs::Permissions::from_mode(mode))
                .unwrap();
        };
        restrict("module/nested", 0o555);
        restrict("module", 0o555);

        // The Linux controller is root, so nothing is closed to it.
        if cfg!(target_os = "macos") {
            restrict("closed", 0);
        }
        assert!(measure(&tree, true).unwrap() >= 64 * 1024);

        if cfg!(target_os = "macos") || unsafe { libc::geteuid() } == 0 {
            remove_tree(&tree).await.unwrap();
            assert!(!tree.exists());
        } else {
            restrict("module", 0o755);
            restrict("module/nested", 0o755);
        }
    }

    #[test]
    fn reclaimable_space_excludes_hard_links_and_reflink_shared_extents() {
        use std::os::fd::AsRawFd;

        let data = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let path = data.path().join("retained");
        let shared = data.path().join("shared");
        std::fs::write(&path, vec![42u8; 32 * 1024]).unwrap();
        let original = std::fs::File::open(&path).unwrap();
        original.sync_all().unwrap();
        let owned = reclaimable_bytes(data.path()).unwrap();
        assert!(owned > 0);
        std::fs::hard_link(&path, &shared).unwrap();
        assert_eq!(reclaimable_bytes(data.path()).unwrap(), 0);
        std::fs::remove_file(&shared).unwrap();

        let clone = std::fs::File::create(&shared).unwrap();
        if unsafe { libc::ioctl(clone.as_raw_fd(), libc::FICLONE, original.as_raw_fd()) } == 0 {
            clone.sync_all().unwrap();
            assert_eq!(reclaimable_bytes(data.path()).unwrap(), 0);
        }
    }

    #[test]
    fn cancelled_reclamation_traversal_does_not_return_partial_credit() {
        let root = tempfile::tempdir().unwrap();
        for index in 0..8 {
            std::fs::create_dir(root.path().join(index.to_string())).unwrap();
        }
        let checks = std::cell::Cell::new(0);
        let measured = reclaimable_workload_bytes(root.path(), || {
            checks.set(checks.get() + 1);
            if checks.get() >= 6 {
                return Err(Error::timeout("Fixture cancelled the scan."));
            }
            Ok(())
        });
        assert_eq!(measured.unwrap_err().status, 408);
        assert_eq!(checks.get(), 6);
    }

    #[test]
    fn cleanup_refuses_submounts_without_confusing_sibling_paths() {
        let line = |path: &str| format!("1 0 8:1 / {path} rw - ext4 /dev/test rw\n");
        let root = Path::new("/native/our work");
        let has_mount = |path| contains_mount(root, &parse_mount_points(&line(path)).unwrap());
        assert!(has_mount("/native/our\\040work/data/foreign"));
        assert!(has_mount("/native/our\\040work"));
        assert!(!has_mount("/native/our\\040work-other/data"));
        assert!(!has_mount("/native"));
        assert!(
            reclaimable_workload_bytes(Path::new("/proc"), || Ok(()))
                .unwrap_err()
                .is_conflict()
        );
    }

    #[test]
    fn missing_temporary_directory_has_no_reservation_credit() {
        let root = tempfile::tempdir().unwrap();
        let temporary = root.path().join("tmp");

        assert_eq!(credit_bytes(&temporary).unwrap(), 0);
    }

    #[test]
    fn temporary_credit_still_rejects_a_symlink_root() {
        let root = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let temporary = root.path().join("tmp");
        std::os::unix::fs::symlink(target.path(), &temporary).unwrap();

        assert!(credit_bytes(&temporary).is_err());
        assert!(measure(&root.path().join("missing"), false).is_err());
    }

    #[test]
    fn temporary_credit_counts_a_concurrently_renamed_inode_at_most_once() {
        use std::{
            os::unix::fs::MetadataExt,
            sync::{
                Arc, Barrier,
                atomic::{AtomicBool, Ordering},
            },
        };
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let (first, last) = (root.path().join("first"), root.path().join("last"));
        std::fs::create_dir(&first).unwrap();
        std::fs::create_dir(&last).unwrap();
        let original = first.join("payload");
        std::fs::write(&original, vec![1; 4 * 1024 * 1024]).unwrap();
        std::fs::File::open(&original).unwrap().sync_all().unwrap();
        let metadata = std::fs::metadata(&original).unwrap();
        let backing = metadata.len().min(metadata.blocks() * 512);
        std::fs::write(outside.path().join("unrelated"), vec![1; 8 * 1024 * 1024]).unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("escape")).unwrap();
        let running = Arc::new(AtomicBool::new(true));
        let barrier = Arc::new(Barrier::new(2));
        let thread = std::thread::spawn({
            let (running, barrier) = (running.clone(), barrier.clone());
            move || {
                barrier.wait();
                while running.load(Ordering::Relaxed) {
                    std::fs::rename(first.join("payload"), last.join("payload")).unwrap();
                    std::fs::rename(last.join("payload"), first.join("payload")).unwrap();
                }
            }
        });
        barrier.wait();
        let mut maximum = 0;
        for _ in 0..512 {
            maximum = maximum.max(credit_bytes(root.path()).unwrap_or(u64::MAX));
        }
        running.store(false, Ordering::Relaxed);
        thread.join().unwrap();
        assert!(
            maximum <= backing,
            "credited {maximum} bytes for {backing} allocated bytes"
        );
    }

    #[tokio::test]
    async fn native_disk_accounting_ignores_links_and_never_opens_fifos() {
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        tokio::fs::write(outside.path().join("secret"), vec![0; 4096])
            .await
            .unwrap();
        tokio::fs::write(root.path().join("owned"), b"12345")
            .await
            .unwrap();
        std::os::unix::fs::symlink(outside.path(), root.path().join("escape")).unwrap();
        let pipe = std::ffi::CString::new(root.path().join("pipe").as_os_str().as_encoded_bytes())
            .unwrap();
        assert_eq!(unsafe { libc::mkfifo(pipe.as_ptr(), 0o600) }, 0);
        let count = tokio::time::timeout(std::time::Duration::from_secs(2), bytes(root.path()))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(count, 5);
    }
}
