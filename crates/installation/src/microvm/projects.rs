//! Publish guest projects only after their filesystem policy is effective.
use crate::{
    error::{Error, Result},
    skills::atomic_write,
};
use serde::{Deserialize, Serialize};
use std::{
    ffi::CString,
    fs::File,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::fs::{DirBuilderExt, MetadataExt},
    },
    path::{Path, PathBuf},
    time::SystemTime,
};
use tokio::process::Command;

const RECORDS: &str = "/var/lib/cairn/projects";

/// Persisted mount of a published project, replayed after every guest boot.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    path: PathBuf,
    /// Private data directory behind a restricted project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    source: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    direct_identity: Option<DirectoryIdentity>,
    read_only: bool,
}

/// Inode identity persists with the retained filesystem across guest boots.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
struct DirectoryIdentity {
    inode: u64,
    created: SystemTime,
}

impl DirectoryIdentity {
    fn of(directory: &File) -> std::io::Result<Self> {
        let metadata = directory.metadata()?;
        Ok(Self {
            inode: metadata.ino(),
            created: metadata.created()?,
        })
    }
}

/// Open an actual directory without resolving an alias in any path component.
fn pin_directory(path: &Path) -> std::io::Result<File> {
    let path = CString::new(path.as_os_str().as_encoded_bytes())?;
    // SAFETY: open_how is a C structure of integer fields.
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
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: a successful openat2 transfers ownership of a new descriptor.
    Ok(unsafe { File::from_raw_fd(fd as i32) })
}

fn record_file(target: &Path) -> PathBuf {
    Path::new(RECORDS).join(crate::auth::hex_digest(&target.to_string_lossy()))
}

async fn save(record: &Record) -> Result<()> {
    let path = record_file(&record.path);
    let parent = path.parent().unwrap();
    tokio::fs::create_dir_all(parent).await?;
    atomic_write(&path, &serde_json::to_vec(record)?).await?;
    tokio::fs::File::open(parent).await?.sync_all().await?;
    Ok(())
}

/// `source` is complete data inside a root-owned 0700 parent. The guest cannot
/// reach it while extraction, ownership changes or mount preparation happen.
pub async fn publish(source: &Path, target: &Path, restricted: bool) -> Result<()> {
    if !restricted {
        let direct_identity = DirectoryIdentity::of(&pin_directory(source)?)?;
        tokio::fs::rename(source, target).await?;
        let record = Record {
            path: target.to_owned(),
            source: None,
            direct_identity: Some(direct_identity),
            read_only: false,
        };
        return save(&record).await;
    }
    let record = Record {
        path: target.to_owned(),
        source: Some(source.to_owned()),
        direct_identity: None,
        read_only: true,
    };
    // A reboot at any subsequent point can reconstruct the published mount.
    save(&record).await?;
    apply(&record).await
}

pub async fn reopen(target: &Path, restricted: bool) -> Result<bool> {
    let mut record = match tokio::fs::read(record_file(target)).await {
        Ok(bytes) => serde_json::from_slice::<Record>(&bytes)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if target.try_exists()? {
                return Err(Error::conflict(
                    "Retained project has no publication record.",
                ));
            }
            return Ok(false);
        }
        Err(error) => return Err(error.into()),
    };
    if record.source.is_none() {
        let policy_changes = record.read_only != restricted;
        record.read_only = restricted;
        if policy_changes && !restricted {
            // Keep the verified mount read-only until write access is recorded.
            let directory = pin_retained_directory(&record)?;
            let mounted = directory_is_mounted(&directory).await?;
            save(&record).await?;
            if mounted {
                set_direct_read_only(&directory, false)?;
            }
            return Ok(true);
        }
        if policy_changes || restricted || record.direct_identity.is_some() {
            apply_direct_policy(&record).await?;
        } else {
            // An older writable publication has no saved directory identity.
            // Reuse it as writable only while there is a real directory at its path.
            pin_directory(target)
                .map_err(|_| Error::conflict("Retained project directory is unavailable."))?;
        }
        if policy_changes && restricted {
            // A failed restriction must leave the prior record replayable.
            save(&record).await?;
        }
    } else {
        record.read_only = restricted;
        save(&record).await?;
        apply(&record).await?;
    }
    Ok(true)
}

pub async fn restore() -> Result<()> {
    let directory = Path::new(RECORDS);
    if !directory.exists() {
        return Ok(());
    }
    let mut entries = tokio::fs::read_dir(directory).await?;
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let name = name.as_encoded_bytes();
        // Atomic writes that failed before publication can leave temporary files.
        if name.len() != 64 || !name.iter().all(u8::is_ascii_hexdigit) {
            continue;
        }
        let record: Record = serde_json::from_slice(&tokio::fs::read(entry.path()).await?)?;
        apply(&record).await?;
    }
    Ok(())
}

async fn mounted(target: &Path) -> Result<bool> {
    let status = Command::new("mountpoint")
        .arg("-q")
        .arg(target)
        .status()
        .await?;
    match status.code() {
        Some(0) => Ok(true),
        Some(32) => Ok(false),
        _ => Err(Error::unavailable(
            "Could not verify the guest project mount.",
        )),
    }
}

async fn policy(target: &Path, restricted: bool) -> Result<()> {
    let options = if restricted {
        "remount,bind,ro"
    } else {
        "remount,bind,rw"
    };
    if !Command::new("mount")
        .args(["-o", options])
        .arg(target)
        .status()
        .await?
        .success()
    {
        return Err(Error::bad("Could not apply project filesystem policy."));
    }
    Ok(())
}

async fn bind(source: &Path, target: &Path) -> Result<()> {
    if !Command::new("mount")
        .arg("--bind")
        .arg(source)
        .arg(target)
        .status()
        .await?
        .success()
    {
        return Err(Error::bad("Could not bind guest project."));
    }
    Ok(())
}

fn pin_retained_directory(record: &Record) -> Result<File> {
    let Some(identity) = &record.direct_identity else {
        return Err(Error::conflict(
            "Restricted project needs a verified directory.",
        ));
    };
    let directory = pin_directory(&record.path)
        .map_err(|_| Error::conflict("Retained project directory is unavailable."))?;
    if &DirectoryIdentity::of(&directory)? != identity {
        return Err(Error::conflict("Retained project directory has changed."));
    }
    Ok(directory)
}

async fn directory_is_mounted(directory: &File) -> Result<bool> {
    let path = format!("/proc/{}/fd/{}", std::process::id(), directory.as_raw_fd());
    mounted(Path::new(&path)).await
}

fn bind_direct_directory(directory: &File) -> Result<()> {
    // Resolve the pinned descriptor directly in mount(2), bypassing path
    // canonicalization by the mount command.
    let path = CString::new(format!("/proc/self/fd/{}", directory.as_raw_fd()))
        .map_err(Error::internal)?;
    if unsafe {
        libc::mount(
            path.as_ptr(),
            path.as_ptr(),
            std::ptr::null(),
            libc::MS_BIND,
            std::ptr::null(),
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

fn set_direct_read_only(directory: &File, read_only: bool) -> Result<()> {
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
    if unsafe {
        libc::syscall(
            libc::SYS_mount_setattr,
            directory.as_raw_fd(),
            c"".as_ptr(),
            libc::AT_EMPTY_PATH,
            &raw const attributes,
            std::mem::size_of::<MountAttributes>(),
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

async fn apply_direct_policy(record: &Record) -> Result<()> {
    let directory = pin_retained_directory(record)?;
    set_project_mount_policy(record, directory).await
}

async fn set_project_mount_policy(record: &Record, mut directory: File) -> Result<()> {
    if !directory_is_mounted(&directory).await? {
        if !record.read_only {
            return Ok(());
        }
        bind_direct_directory(&directory)?;
        // Open the new bind mount. The backing directory must still match.
        directory = pin_retained_directory(record)?;
        if !directory_is_mounted(&directory).await? {
            return Err(Error::conflict("Retained project mount has changed."));
        }
    }
    set_direct_read_only(&directory, record.read_only)
}

async fn apply(record: &Record) -> Result<()> {
    let target = record.path.as_path();
    let restricted = record.read_only;
    if let Some(source) = &record.source {
        if !source.is_dir() {
            return Err(Error::bad("Retained project data is unavailable."));
        }
        if !target.exists() {
            std::fs::DirBuilder::new().mode(0o555).create(target)?;
        }
        if mounted(target).await? {
            return policy(target, restricted).await;
        }
        let view = source.with_file_name("view");
        if !view.exists() {
            std::fs::DirBuilder::new().mode(0o700).create(&view)?;
        }
        if !mounted(&view).await? {
            bind(source, &view).await?;
        }
        policy(&view, restricted).await?;
        // The private mount is already read-only before any guest can see data.
        if !Command::new("mount")
            .arg("--move")
            .arg(&view)
            .arg(target)
            .status()
            .await?
            .success()
        {
            return Err(Error::bad("Could not publish guest project."));
        }
    } else if restricted {
        apply_direct_policy(record).await?;
    } else if let Ok(directory) = pin_retained_directory(record) {
        // Reconcile an existing mount after a recorded widening. A missing
        // writable directory needs no mount on boot; reopening it still checks.
        set_project_mount_policy(record, directory).await?;
    }
    Ok(())
}
