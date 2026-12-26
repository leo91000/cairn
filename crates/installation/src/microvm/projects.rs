//! Publish guest projects only after their filesystem policy is effective.
#[cfg(not(target_os = "linux"))]
use crate::linux_abi as libc;
use crate::{
    error::{Error, Result},
    skills::atomic_write,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::{CStr, CString},
    fs::File,
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{DirBuilderExt, MetadataExt},
    },
    path::{Path, PathBuf},
};

const RECORDS: &str = "/var/lib/cairn/projects";
const STAGING: &str = "/var/lib/cairn/project-staging";
const SOURCE_ID: &CStr = c"trusted.cairn.project-id";

/// Persisted mount of a published project, replayed after every guest boot.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    path: PathBuf,
    /// Private backing data. Older writable publications have no source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source_id: Option<uuid::Uuid>,
    read_only: bool,
}

/// Keep each mount operation bound to a verified directory. In particular, a
/// symlink anywhere in the path must not redirect a privileged remount.
fn pin(path: &Path) -> io::Result<File> {
    pin_at(libc::AT_FDCWD, path, 0)
}

fn pin_at(base: libc::c_int, path: &Path, resolve: u64) -> io::Result<File> {
    let path = CString::new(path.as_os_str().as_encoded_bytes())?;
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC) as u64;
    how.resolve = libc::RESOLVE_NO_SYMLINKS | resolve;
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            base,
            path.as_ptr(),
            &raw const how,
            std::mem::size_of::<libc::open_how>(),
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_fd(fd as i32) })
}

fn lookup(path: &Path) -> io::Result<Option<File>> {
    match pin(path) {
        Ok(directory) => Ok(Some(directory)),
        Err(error)
            if matches!(
                error.raw_os_error(),
                Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP)
            ) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

fn record_file(target: &Path) -> PathBuf {
    Path::new(RECORDS).join(crate::auth::hex_digest(&target.to_string_lossy()))
}

async fn sync_records() -> Result<()> {
    for directory in [RECORDS, "/var/lib/cairn", "/var/lib"] {
        tokio::fs::File::open(directory).await?.sync_all().await?;
    }
    Ok(())
}

async fn write_record(record: &Record) -> Result<()> {
    atomic_write(&record_file(&record.path), &serde_json::to_vec(record)?).await
}

async fn save(record: &Record) -> Result<()> {
    write_record(record).await?;
    sync_records().await
}

fn unavailable() -> Error {
    Error::conflict("Retained project directory is unavailable or has changed.")
}

fn matches_directory(directory: &File, expected: &File) -> io::Result<bool> {
    let actual = directory.metadata()?;
    let expected = expected.metadata()?;
    Ok(actual.dev() == expected.dev() && actual.ino() == expected.ino())
}

fn mount_status(directory: &File) -> Result<(bool, u64)> {
    let mask = libc::STATX_BASIC_STATS | libc::STATX_MNT_ID;
    let mut metadata = std::mem::MaybeUninit::<libc::statx>::zeroed();
    check_syscall(unsafe {
        libc::statx(
            directory.as_raw_fd(),
            c"".as_ptr(),
            libc::AT_EMPTY_PATH,
            mask,
            metadata.as_mut_ptr(),
        )
        .into()
    })?;
    let metadata = unsafe { metadata.assume_init() };
    let mount_root = libc::STATX_ATTR_MOUNT_ROOT as u64;
    if metadata.stx_attributes_mask & mount_root == 0 || metadata.stx_mask & libc::STATX_MNT_ID == 0
    {
        return Err(Error::unavailable(
            "Could not verify the guest project mount.",
        ));
    }
    Ok((
        metadata.stx_attributes & mount_root != 0,
        metadata.stx_mnt_id,
    ))
}

fn is_read_only(directory: &File) -> Result<bool> {
    let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    check_syscall(unsafe { libc::fstatvfs(directory.as_raw_fd(), stats.as_mut_ptr()).into() })?;
    Ok(unsafe { stats.assume_init() }.f_flag & libc::ST_RDONLY != 0)
}

fn has_read_only_parent(path: &Path) -> Result<bool> {
    for parent in path.ancestors().skip(1) {
        if let Some(directory) = lookup(parent)?
            && is_read_only(&directory)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn verify_mount(target: &Path, mount: &File) -> Result<()> {
    let visible = lookup(target)?.ok_or_else(unavailable)?;
    let (mounted, id) = mount_status(mount)?;
    if !mounted || mount_status(&visible)? != (true, id) || !matches_directory(&visible, mount)? {
        return Err(unavailable());
    }
    Ok(())
}

fn check_syscall(result: libc::c_long) -> io::Result<()> {
    if result < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn set_read_only(mount: &File, read_only: bool) -> Result<()> {
    const MOUNT_ATTR_RDONLY: u64 = 1;
    #[repr(C)]
    struct MountAttributes {
        set: u64,
        clear: u64,
        propagation: u64,
        user_namespace: u64,
    }
    let attributes = MountAttributes {
        set: if read_only { MOUNT_ATTR_RDONLY } else { 0 },
        clear: if read_only { 0 } else { MOUNT_ATTR_RDONLY },
        propagation: 0,
        user_namespace: 0,
    };
    check_syscall(unsafe {
        libc::syscall(
            libc::SYS_mount_setattr,
            mount.as_raw_fd(),
            c"".as_ptr(),
            libc::AT_EMPTY_PATH,
            &raw const attributes,
            std::mem::size_of::<MountAttributes>(),
        )
    })?;
    Ok(())
}

fn require_read_only_children(mount: &File) -> Result<()> {
    let (_, root_id) = mount_status(mount)?;
    let mut children = std::collections::HashMap::<u64, Vec<(u64, bool)>>::new();
    let invalid = || Error::unavailable("Could not verify nested guest mounts.");
    for line in std::fs::read_to_string("/proc/self/mountinfo")?.lines() {
        let mut fields = line.split_ascii_whitespace();
        let id = fields
            .next()
            .and_then(|id| id.parse().ok())
            .ok_or_else(invalid)?;
        let parent = fields
            .next()
            .and_then(|id| id.parse().ok())
            .ok_or_else(invalid)?;
        let options = fields.nth(3).ok_or_else(invalid)?;
        let read_only = options.split(',').any(|option| option == "ro");
        if id != parent {
            children.entry(parent).or_default().push((id, read_only));
        }
    }

    // Use kernel parent IDs so an alias or pathname escape cannot hide a child.
    let mut pending = vec![root_id];
    while let Some(parent) = pending.pop() {
        for (id, read_only) in children.remove(&parent).into_iter().flatten() {
            if !read_only {
                return Err(Error::conflict("A nested project mount is writable."));
            }
            pending.push(id);
        }
    }
    Ok(())
}

fn apply_verified_policy(path: &Path, mount: &File, read_only: bool) -> Result<()> {
    verify_mount(path, mount)?;
    if read_only {
        require_read_only_children(mount)?;
    }
    set_read_only(mount, read_only)?;
    if let Err(error) = verify_mount(path, mount) {
        if !read_only {
            set_read_only(mount, true)?;
        }
        return Err(error);
    }
    Ok(())
}

fn detach_mount(mount: &File) -> Result<()> {
    let path =
        CString::new(format!("/proc/self/fd/{}", mount.as_raw_fd())).map_err(Error::internal)?;
    check_syscall(unsafe { libc::umount2(path.as_ptr(), libc::MNT_DETACH).into() })?;
    Ok(())
}

fn attach(path: &Path, source: &File, target: &File) -> Result<File> {
    const OPEN_TREE_CLONE: i32 = 1;
    const MOVE_MOUNT_F_EMPTY_PATH: u32 = 0x04;
    const MOVE_MOUNT_T_EMPTY_PATH: u32 = 0x40;
    let fd = unsafe {
        libc::syscall(
            libc::SYS_open_tree,
            source.as_raw_fd(),
            c"".as_ptr(),
            OPEN_TREE_CLONE | libc::O_CLOEXEC | libc::AT_EMPTY_PATH,
        )
    };
    check_syscall(fd)?;
    let tree = unsafe { File::from_raw_fd(fd as i32) };
    set_read_only(&tree, true)?;
    // Do not expose a writable view until the recorded pathname is verified.
    check_syscall(unsafe {
        libc::syscall(
            libc::SYS_move_mount,
            tree.as_raw_fd(),
            c"".as_ptr(),
            target.as_raw_fd(),
            c"".as_ptr(),
            MOVE_MOUNT_F_EMPTY_PATH | MOVE_MOUNT_T_EMPTY_PATH,
        )
    })?;
    if let Err(error) = verify_mount(path, &tree) {
        detach_mount(&tree)?;
        return Err(error);
    }
    Ok(tree)
}

fn name(path: &Path) -> Result<CString> {
    CString::new(path.file_name().ok_or_else(unavailable)?.as_encoded_bytes())
        .map_err(Error::internal)
}

fn validate_target(path: &Path) -> Result<()> {
    if !path.is_absolute()
        || path.file_name().is_none()
        || path
            .components()
            .any(|part| part == std::path::Component::ParentDir)
    {
        return Err(unavailable());
    }
    Ok(())
}

/// Keep project backing data under a root-owned namespace. A workspace user
/// must not be able to move the private staging entry to another pathname.
pub(super) fn staging_path(target: &Path) -> Result<PathBuf> {
    validate_target(target)?;
    std::fs::create_dir_all(Path::new(STAGING).parent().unwrap())?;
    match std::fs::DirBuilder::new().mode(0o700).create(STAGING) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    open_private_directory(Path::new(STAGING))?.ok_or_else(unavailable)?;
    Ok(Path::new(STAGING).join(crate::auth::hex_digest(&target.to_string_lossy())))
}

fn open_private_directory(path: &Path) -> Result<Option<File>> {
    let Some(directory) = lookup(path)? else {
        return Ok(None);
    };
    let metadata = directory.metadata()?;
    Ok((metadata.uid() == 0 && metadata.mode() & 0o777 == 0o700).then_some(directory))
}

fn source_directory(path: &Path) -> Result<Option<File>> {
    let Some(parent) = open_private_directory(path.parent().ok_or_else(unavailable)?)? else {
        return Ok(None);
    };
    let name = name(path)?;
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_DIRECTORY | libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP) => Ok(None),
            _ => Err(error.into()),
        };
    }
    Ok(Some(unsafe { File::from_raw_fd(fd) }))
}

fn source_id(directory: &File) -> Result<Option<uuid::Uuid>> {
    let path = CString::new(format!("/proc/self/fd/{}", directory.as_raw_fd()))
        .map_err(Error::internal)?;
    let mut bytes = [0; 16];
    let length = unsafe {
        libc::getxattr(
            path.as_ptr(),
            SOURCE_ID.as_ptr(),
            bytes.as_mut_ptr().cast(),
            bytes.len(),
        )
    };
    if length < 0 {
        let error = io::Error::last_os_error();
        return match error.raw_os_error() {
            Some(libc::ENODATA | libc::ERANGE) => Ok(None),
            _ => Err(error.into()),
        };
    }
    Ok((length as usize == bytes.len()).then(|| uuid::Uuid::from_bytes(bytes)))
}

async fn establish_source_id(directory: &File) -> Result<uuid::Uuid> {
    // With separate lower and upper devices, OverlayFS inode numbers can
    // change across boots. The trusted attribute persists on the actual
    // backing directory and only guest root can set it, even on a writable view.
    let id = uuid::Uuid::new_v4();
    let path = CString::new(format!("/proc/self/fd/{}", directory.as_raw_fd()))
        .map_err(Error::internal)?;
    check_syscall(unsafe {
        libc::setxattr(
            path.as_ptr(),
            SOURCE_ID.as_ptr(),
            id.as_bytes().as_ptr().cast(),
            id.as_bytes().len(),
            0,
        )
        .into()
    })?;
    sync_source(directory.try_clone()?).await?;
    Ok(id)
}

/// Flush the complete extracted tree before publishing a record that can be
/// replayed after reboot. Directory fsync alone does not flush its children.
async fn sync_source(directory: File) -> Result<()> {
    tokio::task::spawn_blocking(move || {
        let directory = File::open(format!("/proc/self/fd/{}", directory.as_raw_fd()))?;
        check_syscall(unsafe { libc::syncfs(directory.as_raw_fd()).into() })
    })
    .await
    .map_err(Error::internal)??;
    Ok(())
}

/// Publish both access modes from private backing storage. The existing
/// source-backed record also lets an older bridge replay read-only policy.
pub async fn publish(source: &Path, target: &Path, restricted: bool) -> Result<()> {
    validate_target(target)?;
    pin(target.parent().ok_or_else(unavailable)?)?;
    let restricted = restricted || has_read_only_parent(target)?;
    match tokio::fs::symlink_metadata(target).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
        Ok(_) => return Err(unavailable()),
    }
    let directory = source_directory(source)?.ok_or_else(unavailable)?;
    let id = establish_source_id(&directory).await?;
    tokio::fs::create_dir_all(RECORDS).await?;

    let record = Record {
        path: target.to_owned(),
        source: Some(source.to_owned()),
        source_id: Some(id),
        read_only: restricted,
    };
    save(&record).await?;
    apply_private(&record).await
}

async fn restrict(record: &mut Record) -> Result<()> {
    if record.read_only {
        // A previous attempt can see the rename even when directory fsync
        // failed. Recheck durability before acknowledging the same policy.
        return sync_records().await;
    }

    record.read_only = true;
    save(record).await
}

async fn widen(record: &mut Record, mount: &File) -> Result<()> {
    // A durable restrictive record is the fallback if the grant rename is lost.
    restrict(record).await?;
    apply_verified_policy(&record.path, mount, false)?;

    record.read_only = false;
    let committed = save(record)
        .await
        .and_then(|()| verify_mount(&record.path, mount));
    if let Err(error) = committed {
        record.read_only = true;
        set_read_only(mount, true)?;
        save(record).await?;
        return Err(error);
    }
    Ok(())
}

fn check_missing_target(target: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(target) {
        Ok(_) => return Err(unavailable()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    for parent in target.ancestors().skip(1) {
        match pin(parent) {
            Ok(_) => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        }
    }
    Err(unavailable())
}

pub async fn reopen(target: &Path, restricted: bool) -> Result<bool> {
    validate_target(target)?;
    let mut record = match tokio::fs::read(record_file(target)).await {
        Ok(bytes) => serde_json::from_slice::<Record>(&bytes)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return check_missing_target(target);
        }
        Err(error) => return Err(error.into()),
    };
    if record.path != target {
        return Err(unavailable());
    }
    let restricted = restricted || has_read_only_parent(target)?;

    if record.source.is_none() {
        // Older direct publications have no trusted backing data to remount.
        verify_direct_project(&record, restricted)?;
        return Ok(true);
    }

    let already_mounted = match lookup(target)? {
        Some(directory) => mount_status(&directory)?.0,
        None => false,
    };
    if !already_mounted {
        // A visible initial record can still have failed its directory sync.
        // Confirm it before publishing a view for the first time.
        sync_records().await?;
    }
    let view = private_view(&record).await?.ok_or_else(unavailable)?;
    authenticate_legacy_source(&mut record, &view).await?;
    if restricted {
        view.apply(target, true)?;
        restrict(&mut record).await?;
    } else if record.read_only || view.requires_writable_mount()? {
        let mount = view.apply(target, true)?;
        widen(&mut record, &mount).await?;
    } else {
        verify_mount(target, &view.target)?;
        sync_records().await?;
    }
    Ok(true)
}

fn verify_direct_project(record: &Record, restricted: bool) -> Result<()> {
    let directory = lookup(&record.path)?.ok_or_else(unavailable)?;
    if mount_status(&directory)?.0 {
        return Err(unavailable());
    }
    if restricted || record.read_only {
        if !is_read_only(&directory)? {
            return Err(unavailable());
        }
        require_read_only_children(&directory)?;
    }
    Ok(())
}

async fn authenticate_legacy_source(record: &mut Record, view: &View) -> Result<()> {
    if record.source_id.is_none() {
        // The live bind is the only available proof for an older publication.
        verify_mount(&record.path, &view.target)?;
        record.source_id = Some(establish_source_id(&view.source).await?);
        save(record).await?;
    }
    Ok(())
}

pub async fn restore() -> Result<()> {
    restore_for_plan(&[], false).await
}

async fn read_records() -> Result<Vec<Record>> {
    let mut entries = match tokio::fs::read_dir(RECORDS).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    // This also runs between attempts on a retained guest. A visible
    // initial record may belong to a publication whose sync failed.
    sync_records().await?;
    let mut records = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let name = name.as_encoded_bytes();
        // Atomic writes that failed before publication can leave temporary files.
        if name.len() != 64 || !name.iter().all(u8::is_ascii_hexdigit) {
            continue;
        }
        let record: Record = serde_json::from_slice(&tokio::fs::read(entry.path()).await?)?;
        validate_target(&record.path)?;
        if entry.path() != record_file(&record.path) {
            return Err(unavailable());
        }
        records.push(record);
    }
    records.sort_by_key(|record| record.path.components().count());
    Ok(records)
}

/// Reapply project policy without binding a generic mount over a saved
/// placeholder. The caller serializes this with lazy project publication.
pub async fn restore_for_plan(imports: &[(&Path, bool)], read_only: bool) -> Result<()> {
    let mut records = read_records().await?;
    // A verified, live child must narrow before its parent can narrow.
    // Missing mounts follow the opposite order so their paths are visible.
    for record in records.iter_mut().rev() {
        if record.source.is_some()
            && (record.read_only || restricts_path(&record.path, imports, read_only)?)
            && let Some(target) = lookup(&record.path)?
            && mount_status(&target)?.0
        {
            restore_record(record, imports, read_only).await?;
        }
    }
    let mut static_paths: Vec<_> = imports
        .iter()
        .filter_map(|(path, restricted)| restricted.then_some(*path))
        .filter(|path| records.iter().all(|record| record.path != *path))
        .collect();
    static_paths.sort_unstable_by_key(|path| (path.components().count(), *path));
    static_paths.dedup();

    let mut pending = records.as_mut_slice();
    for path in static_paths {
        // A static target can be inside a published project. Replay shallower
        // records first so that the path is visible before binding it.
        let depth = path.components().count();
        let boundary = pending.partition_point(|record| record.path.components().count() < depth);
        let (ready, remaining) = pending.split_at_mut(boundary);
        for record in ready {
            restore_record(record, imports, read_only).await?;
        }
        pending = remaining;

        let target = pin(path)?;
        prepare_static_children(pending, path).await?;
        attach(path, &target, &target)?;
    }

    for record in pending {
        restore_record(record, imports, read_only).await?;
    }
    Ok(())
}

async fn prepare_static_children(records: &mut [Record], path: &Path) -> Result<()> {
    // A read-only bind hides existing submounts. Verify the visible children
    // and prepare their placeholders while the ancestor is still writable.
    let mut hidden_parents: Vec<PathBuf> = Vec::new();
    for record in records
        .iter_mut()
        .filter(|record| record.path.starts_with(path))
    {
        if hidden_parents
            .iter()
            .any(|parent| record.path.starts_with(parent))
        {
            // This child lives inside its parent's backing, which replay
            // has yet to mount. Its outer placeholder must stay empty.
            continue;
        }
        if record.source.is_none() {
            if let Some(directory) = lookup(&record.path)?
                && mount_status(&directory)?.0
            {
                return Err(unavailable());
            }
        } else if let Some(view) = private_view(record).await? {
            if view.mounted {
                authenticate_legacy_source(record, &view).await?;
            } else {
                hidden_parents.push(record.path.clone());
            }
        } else if unexposed(&record.path)? {
            hidden_parents.push(record.path.clone());
        } else {
            // Binding the ancestor must not hide an unverified child mount.
            return Err(unavailable());
        }
    }
    Ok(())
}

fn restricts_path(path: &Path, imports: &[(&Path, bool)], read_only: bool) -> Result<bool> {
    Ok(read_only
        || imports
            .iter()
            .any(|(target, restricted)| *restricted && path.starts_with(target))
        || has_read_only_parent(path)?)
}

async fn restore_record(
    record: &mut Record,
    imports: &[(&Path, bool)],
    read_only: bool,
) -> Result<()> {
    // Project publication can finish in the guest before the controller
    // adopts it into a plan. The sandbox also covers unlisted projects.
    let required = imports.iter().any(|(path, _)| record.path == *path);
    let restrict_view = restricts_path(&record.path, imports, read_only)?;
    if record.source.is_none() {
        if required || (restrict_view || record.read_only) && !unexposed(&record.path)? {
            verify_direct_project(record, restrict_view)?;
        }
        return Ok(());
    }

    let Some(view) = private_view(record).await? else {
        if required || (restrict_view || record.read_only) && !unexposed(&record.path)? {
            return Err(unavailable());
        }
        return Ok(());
    };

    authenticate_legacy_source(record, &view).await?;
    let restricted = restrict_view || record.read_only;
    if restricted || !view.mounted {
        view.apply(&record.path, restricted)?;
    }
    if restrict_view && !record.read_only {
        restrict(record).await?;
    }
    Ok(())
}

struct View {
    target: File,
    source: File,
    mounted: bool,
}

impl View {
    fn new(target: File, source: File) -> Result<Self> {
        let (mounted, _) = mount_status(&target)?;
        Ok(Self {
            target,
            source,
            mounted,
        })
    }

    fn requires_writable_mount(&self) -> Result<bool> {
        Ok(!self.mounted || is_read_only(&self.target)?)
    }

    fn apply(self, path: &Path, read_only: bool) -> Result<File> {
        if self.mounted {
            apply_verified_policy(path, &self.target, read_only)?;
            return Ok(self.target);
        }

        let mount = attach(path, &self.source, &self.target)?;
        if !read_only && let Err(error) = apply_verified_policy(path, &mount, false) {
            detach_mount(&mount)?;
            return Err(error);
        }
        Ok(mount)
    }
}

async fn writable_backing_parent(parent: &Path, visible: &File) -> Result<Option<File>> {
    for ancestor in parent.ancestors() {
        let bytes = match tokio::fs::read(record_file(ancestor)).await {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        let record: Record = serde_json::from_slice(&bytes)?;
        if record.path != ancestor {
            return Err(unavailable());
        }
        let (Some(source), Some(id)) = (record.source.as_ref(), record.source_id) else {
            continue;
        };
        let Some(backing) = source_directory(source)? else {
            continue;
        };
        let Some(target) = lookup(ancestor)? else {
            continue;
        };
        if source_id(&backing)? != Some(id)
            || !mount_status(&target)?.0
            || !matches_directory(&target, &backing)?
        {
            continue;
        }

        // The parent view can be read-only even though its private backing
        // is writable. Do not follow a symlink or cross into another view.
        let relative = parent.strip_prefix(ancestor).map_err(Error::internal)?;
        let directory = if relative.as_os_str().is_empty() {
            backing
        } else {
            pin_at(
                backing.as_raw_fd(),
                relative,
                libc::RESOLVE_BENEATH | libc::RESOLVE_NO_XDEV,
            )?
        };
        if !matches_directory(visible, &directory)? {
            return Err(unavailable());
        }
        return Ok(Some(directory));
    }
    Ok(None)
}

async fn create_placeholder(path: &Path) -> Result<bool> {
    let parent = path.parent().ok_or_else(unavailable)?;
    let Some(visible) = lookup(parent)? else {
        return Ok(false);
    };
    let name = name(path)?;
    let create = |directory: &File| {
        check_syscall(unsafe { libc::mkdirat(directory.as_raw_fd(), name.as_ptr(), 0o555).into() })
    };
    if let Err(error) = create(&visible) {
        if error.raw_os_error() != Some(libc::EROFS) {
            return Err(error.into());
        }
        let directory = writable_backing_parent(parent, &visible)
            .await?
            .ok_or(error)?;
        create(&directory)?;
    }
    Ok(true)
}

async fn private_view(record: &Record) -> Result<Option<View>> {
    let path = record.source.as_ref().ok_or_else(unavailable)?;
    let Some(source) = source_directory(path)? else {
        return Ok(None);
    };
    if let Some(expected) = record.source_id {
        if source_id(&source)? != Some(expected) {
            return Ok(None);
        }
    } else {
        // Older source-backed records used one deterministic sibling staging
        // directory. Preserve that existing policy only at its recorded path.
        let legacy = record.path.with_file_name(format!(
            ".cairn-import-{}",
            crate::auth::hex_digest(&record.path.to_string_lossy())
        ));
        if path != &legacy.join("content") {
            return Ok(None);
        }
    }

    match tokio::fs::symlink_metadata(&record.path).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound && record.source_id.is_none() => {
            return Ok(None);
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if !create_placeholder(&record.path).await? {
                return Ok(None);
            }
        }
        Err(error) if matches!(error.raw_os_error(), Some(libc::ENOTDIR | libc::ELOOP)) => {
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
        Ok(_) => {}
    }
    let Some(target) = lookup(&record.path)? else {
        return Ok(None);
    };
    let view = View::new(target, source)?;
    let matching = if view.mounted {
        matches_directory(&view.target, &view.source)?
    } else if record.source_id.is_none() {
        // The legacy staging name did not establish its backing identity.
        false
    } else {
        empty_placeholder(&view.target)?
    };
    Ok(matching.then_some(view))
}

fn empty_placeholder(directory: &File) -> io::Result<bool> {
    let metadata = directory.metadata()?;
    // A default ACL or a restrictive umask can remove access from the
    // requested placeholder mode. The directory must remain non-writable.
    Ok(metadata.uid() == 0
        && metadata.mode() & 0o222 == 0
        && std::fs::read_dir(format!("/proc/self/fd/{}", directory.as_raw_fd()))?
            .next()
            .is_none())
}

fn unexposed(path: &Path) -> Result<bool> {
    match pin(path) {
        Ok(directory) => Ok(!mount_status(&directory)?.0 && empty_placeholder(&directory)?),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(error) => Err(error.into()),
    }
}

async fn apply_private(record: &Record) -> Result<()> {
    private_view(record)
        .await?
        .ok_or_else(unavailable)?
        .apply(&record.path, record.read_only)?;
    Ok(())
}
