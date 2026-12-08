//! Publish guest projects only after their filesystem policy is effective.
use crate::{
    error::{Error, Result},
    skills::atomic_write,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::CString,
    fs::File,
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::MetadataExt,
    },
    path::{Path, PathBuf},
    time::SystemTime,
};

const RECORDS: &str = "/var/lib/cairn/projects";

/// Persisted mount of a published project, replayed after every guest boot.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    path: PathBuf,
    /// Private backing data for a project published read-only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    direct_identity: Option<DirectoryIdentity>,
    /// Where a direct publication can resume if interrupted before the data rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    staging: Option<PathBuf>,
    read_only: bool,
}

/// Both fields persist with the retained filesystem across guest boots.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct DirectoryIdentity {
    inode: u64,
    created: SystemTime,
}

impl DirectoryIdentity {
    fn of(directory: &File) -> io::Result<Self> {
        let metadata = directory.metadata()?;
        Ok(Self {
            inode: metadata.ino(),
            created: metadata.created()?,
        })
    }
}

/// Keep each mount operation bound to a verified directory. In particular, a
/// symlink anywhere in the path must not redirect a privileged remount.
fn pin(path: &Path) -> io::Result<File> {
    let path = CString::new(path.as_os_str().as_encoded_bytes())?;
    let mut how: libc::open_how = unsafe { std::mem::zeroed() };
    how.flags = (libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC) as u64;
    how.resolve = libc::RESOLVE_NO_SYMLINKS;
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            libc::AT_FDCWD,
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

fn attach(source: &File, target: &File, read_only: bool) -> Result<File> {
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
    set_read_only(&tree, read_only)?;
    // The view already has its final policy when it becomes visible.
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
    Ok(tree)
}

fn direct_directory(record: &Record, path: &Path) -> Result<Option<File>> {
    let Some(directory) = lookup(path)? else {
        return Ok(None);
    };
    let Some(parent) = lookup(path.parent().ok_or_else(unavailable)?)? else {
        return Ok(None);
    };
    if directory.metadata()?.dev() != parent.metadata()?.dev() {
        return Ok(None);
    }

    match DirectoryIdentity::of(&directory) {
        Ok(identity) if record.direct_identity.as_ref() == Some(&identity) => Ok(Some(directory)),
        Ok(_) => Ok(None),
        Err(error) if error.kind() == io::ErrorKind::Unsupported => Ok(None),
        Err(error) => Err(error.into()),
    }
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

struct StagedDirectory {
    parent: File,
    directory: File,
    name: CString,
}

impl StagedDirectory {
    fn open(path: &Path) -> Result<Option<Self>> {
        let Some(parent) = lookup(path.parent().ok_or_else(unavailable)?)? else {
            return Ok(None);
        };
        let metadata = parent.metadata()?;
        if metadata.uid() != 0 || metadata.mode() & 0o777 != 0o700 {
            return Ok(None);
        }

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
        let directory = unsafe { File::from_raw_fd(fd) };
        Ok(Some(Self {
            parent,
            directory,
            name,
        }))
    }

    fn publish(&self, target: &Path) -> Result<()> {
        let target_parent = pin(target.parent().ok_or_else(unavailable)?)?;
        let target_name = name(target)?;
        check_syscall(unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                self.parent.as_raw_fd(),
                self.name.as_ptr(),
                target_parent.as_raw_fd(),
                target_name.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        })?;
        Ok(())
    }
}

/// `source` is complete data inside a root-owned 0700 parent. The guest cannot
/// reach it while extraction, ownership changes or mount preparation happen.
pub async fn publish(source: &Path, target: &Path, restricted: bool) -> Result<()> {
    validate_target(target)?;
    pin(target.parent().ok_or_else(unavailable)?)?;
    match tokio::fs::symlink_metadata(target).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
        Ok(_) => return Err(unavailable()),
    }
    let staging = StagedDirectory::open(source)?.ok_or_else(unavailable)?;
    tokio::fs::create_dir_all(RECORDS).await?;

    let mut record = Record {
        path: target.to_owned(),
        source: None,
        direct_identity: None,
        staging: None,
        read_only: restricted,
    };
    if restricted {
        record.source = Some(source.to_owned());
        save(&record).await?;
        return apply_private(&record).await;
    }

    record.direct_identity = Some(DirectoryIdentity::of(&staging.directory)?);
    record.staging = Some(source.to_owned());
    // A failed policy write must leave the complete data in private staging.
    save(&record).await?;
    staging.publish(target)
}

async fn reopen_staged(record: &mut Record, restricted: bool) -> Result<()> {
    // A path that exists but cannot be opened is a conflict, not an interrupted
    // publication. In particular, symlinks are never replaced during recovery.
    let Err(error) = tokio::fs::symlink_metadata(&record.path).await else {
        return Err(unavailable());
    };
    if error.kind() != io::ErrorKind::NotFound || record.read_only {
        return Err(unavailable());
    }
    let staging_path = record.staging.as_ref().ok_or_else(unavailable)?;
    let staging = StagedDirectory::open(staging_path)?.ok_or_else(unavailable)?;
    if record.direct_identity.as_ref() != Some(&DirectoryIdentity::of(&staging.directory)?) {
        return Err(unavailable());
    }

    if restricted {
        record.source = record.staging.take();
        record.direct_identity = None;
        record.read_only = true;
        save(record).await?;
        apply_private(record).await?;
    } else {
        sync_records().await?;
        staging.publish(&record.path)?;
        for parent in [staging_path.parent(), record.path.parent()] {
            tokio::fs::File::open(parent.ok_or_else(unavailable)?)
                .await?
                .sync_all()
                .await?;
        }
    }
    Ok(())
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
    verify_mount(&record.path, mount)?;
    record.read_only = false;
    write_record(record).await?;

    if let Err(error) = verify_mount(&record.path, mount).and_then(|()| set_read_only(mount, false))
    {
        record.read_only = true;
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

    if record.source.is_none() && record.direct_identity.is_none() {
        // An older writable publication can be reused without any mount change.
        if restricted || record.read_only || lookup(target)?.is_none() {
            return Err(unavailable());
        }
        return Ok(true);
    }

    let view = if record.source.is_some() {
        private_view(&record).await?.ok_or_else(unavailable)?
    } else if let Some(directory) = direct_directory(&record, target)? {
        View::new(directory, None)?
    } else {
        reopen_staged(&mut record, restricted).await?;
        return Ok(true);
    };

    if restricted {
        view.apply(true)?;
        restrict(&mut record).await?;
    } else if record.read_only || view.requires_writable_mount()? {
        let mount = view.apply(true)?;
        widen(&mut record, &mount).await?;
    } else {
        sync_records().await?;
    }
    Ok(true)
}

pub async fn restore() -> Result<()> {
    let mut entries = match tokio::fs::read_dir(RECORDS).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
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
        if record.source.is_some() {
            if let Some(view) = private_view(&record).await?
                && (record.read_only || !view.mounted)
            {
                view.apply(record.read_only)?;
            }
        } else if record.read_only {
            if record.direct_identity.is_none() {
                return Err(unavailable());
            }
            // An absent or changed directory is refused on reopen. Continue
            // restoring other projects without operating on the replacement.
            if let Some(directory) = direct_directory(&record, &record.path)? {
                View::new(directory, None)?.apply(true)?;
            }
        }
    }
    Ok(())
}

struct View {
    target: File,
    source: Option<File>,
    mounted: bool,
}

impl View {
    fn new(target: File, source: Option<File>) -> Result<Self> {
        let (mounted, _) = mount_status(&target)?;
        Ok(Self {
            target,
            source,
            mounted,
        })
    }

    fn requires_writable_mount(&self) -> Result<bool> {
        if !self.mounted {
            return Ok(self.source.is_some());
        }
        let mut stats = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        check_syscall(unsafe {
            libc::fstatvfs(self.target.as_raw_fd(), stats.as_mut_ptr()).into()
        })?;
        Ok(unsafe { stats.assume_init() }.f_flag & libc::ST_RDONLY != 0)
    }

    fn apply(self, read_only: bool) -> Result<File> {
        if self.mounted {
            set_read_only(&self.target, read_only)?;
            Ok(self.target)
        } else {
            let source = self.source.as_ref().unwrap_or(&self.target);
            attach(source, &self.target, read_only)
        }
    }
}

async fn private_view(record: &Record) -> Result<Option<View>> {
    let Some(staging) = StagedDirectory::open(record.source.as_ref().ok_or_else(unavailable)?)?
    else {
        return Ok(None);
    };

    match tokio::fs::symlink_metadata(&record.path).await {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let Some(parent) = lookup(record.path.parent().ok_or_else(unavailable)?)? else {
                return Ok(None);
            };
            let name = name(&record.path)?;
            check_syscall(unsafe {
                libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o555).into()
            })?;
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
    let view = View::new(target, Some(staging.directory))?;
    let matching = if view.mounted {
        matches_directory(&view.target, view.source.as_ref().unwrap())?
    } else {
        let metadata = view.target.metadata()?;
        // A mount may cover only the empty placeholder opened by Cairn.
        metadata.uid() == 0
            && metadata.mode() & 0o777 == 0o555
            && std::fs::read_dir(format!("/proc/self/fd/{}", view.target.as_raw_fd()))?
                .next()
                .is_none()
    };
    Ok(matching.then_some(view))
}

async fn apply_private(record: &Record) -> Result<()> {
    private_view(record)
        .await?
        .ok_or_else(unavailable)?
        .apply(record.read_only)?;
    Ok(())
}
