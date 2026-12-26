//! Directories, volumes and trees.
use super::{check, wide};
use std::{
    fs::File,
    io,
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
};
use windows_sys::Win32::{
    Foundation::{GENERIC_READ, GENERIC_WRITE},
    Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, GetDiskFreeSpaceExW, GetDiskFreeSpaceW},
};

/// Opens a directory with the write access that flushing it requires.
fn open_directory(path: impl AsRef<Path>) -> io::Result<File> {
    std::fs::OpenOptions::new()
        .access_mode(GENERIC_WRITE)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
}

/// Makes new and removed names in a directory survive a power loss.
pub(crate) fn sync_directory(path: impl AsRef<Path>) -> io::Result<()> {
    open_directory(path)?.sync_all()
}

pub(crate) async fn sync_directory_async(path: impl AsRef<Path>) -> io::Result<()> {
    let path = path.as_ref().to_owned();
    tokio::task::spawn_blocking(move || sync_directory(path))
        .await
        .map_err(io::Error::other)?
}

/// Flushes every file and directory of a tree. An administrator can flush the
/// whole volume at once, which is much faster than thousands of single files.
pub(crate) fn sync_tree(root: &Path) -> io::Result<()> {
    if sync_volume(root).is_ok() {
        return Ok(());
    }
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        let metadata = std::fs::symlink_metadata(&path)?;
        if metadata.file_type().is_symlink() {
            continue;
        }
        if metadata.is_dir() {
            for entry in std::fs::read_dir(&path)? {
                pending.push(entry?.path());
            }
            sync_directory(&path)?;
        } else if !metadata.permissions().readonly() {
            std::fs::OpenOptions::new()
                .write(true)
                .open(&path)?
                .sync_all()?;
        }
    }
    Ok(())
}

fn sync_volume(path: &Path) -> io::Result<()> {
    use std::path::{Component, Prefix};

    let canonical = path.canonicalize()?;
    let letter = match canonical.components().next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => char::from(letter),
            _ => return Err(io::ErrorKind::Unsupported.into()),
        },
        _ => return Err(io::ErrorKind::Unsupported.into()),
    };
    std::fs::OpenOptions::new()
        .access_mode(GENERIC_READ | GENERIC_WRITE)
        .open(format!(r"\\.\{letter}:"))?
        .sync_all()
}

pub(crate) async fn symlink_async(
    target: impl AsRef<Path>,
    link: impl AsRef<Path>,
) -> io::Result<()> {
    let (target, link) = (target.as_ref().to_owned(), link.as_ref().to_owned());
    tokio::task::spawn_blocking(move || super::os::unix::fs::symlink(target, link))
        .await
        .map_err(io::Error::other)?
}

pub(crate) fn same_volume(a: &Path, b: &Path) -> io::Result<bool> {
    let volume = |path| super::os::path_identity(path).map(|identity| identity.volume);
    Ok(volume(a)? == volume(b)?)
}

/// Number of names of a file. Its metadata does not hold it on Windows.
pub(crate) fn links(path: &Path, _metadata: &std::fs::Metadata) -> io::Result<u64> {
    Ok(super::os::path_identity(path)?.links.into())
}

/// Bytes of a file or directory outside its logical length. Windows charges a
/// new directory to the file table, so there is nothing to credit.
pub(crate) fn blocks(_metadata: &std::fs::Metadata) -> u64 {
    0
}

/// The real location of an open file, after every link in its path.
pub(crate) fn final_path(file: &File) -> io::Result<std::path::PathBuf> {
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;

    let mut name = vec![0_u16; 32_768];
    // SAFETY: the handle is open and the buffer has the given length.
    let length = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            name.as_mut_ptr(),
            name.len() as u32,
            0,
        )
    } as usize;
    if length == 0 || length >= name.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(std::ffi::OsString::from_wide(&name[..length]).into())
}

/// Compares spellings of a path. Names are not case-sensitive, and the system
/// reports final paths with a verbatim prefix.
pub(crate) fn same_path(a: &Path, b: &Path) -> bool {
    let normalized = |path: &Path| {
        let text = path.to_string_lossy().replace('/', "\\").to_lowercase();
        text.strip_prefix(r"\\?\")
            .map_or_else(|| text.clone(), str::to_owned)
    };
    normalized(a) == normalized(b)
}

/// Total bytes of the volume, and the free bytes this account may use.
pub(crate) fn space(path: &Path) -> io::Result<(u64, u64)> {
    let name = wide(path.as_os_str());
    let (mut available, mut total) = (0, 0);
    // SAFETY: the name is NUL-terminated and both outputs are valid.
    check(unsafe {
        GetDiskFreeSpaceExW(
            name.as_ptr(),
            &raw mut available,
            &raw mut total,
            std::ptr::null_mut(),
        )
    })?;
    Ok((total, available))
}

/// Cluster size of the volume that holds `path`.
pub(crate) fn allocation_unit(path: &Path) -> io::Result<u64> {
    // The call accepts only the root of a volume or a mounted folder.
    let canonical = path.canonicalize()?;
    let root = canonical
        .ancestors()
        .last()
        .expect("a canonical path has a root");
    let name = wide(root.as_os_str());
    let (mut sectors, mut bytes, mut free, mut total) = (0, 0, 0, 0);
    // SAFETY: the name is NUL-terminated and every output is valid.
    check(unsafe {
        GetDiskFreeSpaceW(
            name.as_ptr(),
            &raw mut sectors,
            &raw mut bytes,
            &raw mut free,
            &raw mut total,
        )
    })?;
    Ok(u64::from(sectors) * u64::from(bytes))
}

/// Copies a link itself, not what it points to. The copy keeps the kind of the
/// original, whose target can exist before the target of the copy.
pub(crate) async fn copy_link(link: &Path, copy: &Path) -> io::Result<()> {
    use std::os::windows::fs::FileTypeExt;

    let target = tokio::fs::read_link(link).await?;
    let kind = tokio::fs::symlink_metadata(link).await?.file_type();
    if kind.is_symlink_dir() {
        tokio::fs::symlink_dir(target, copy).await
    } else {
        tokio::fs::symlink_file(target, copy).await
    }
}

/// Whether opening this link target would contact another computer. A repository
/// chooses its links, and Windows would authenticate there as this computer.
pub(crate) fn remote(target: &Path) -> bool {
    use std::path::{Component, Prefix};

    match target.components().next() {
        Some(Component::Prefix(prefix)) => {
            !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
        }
        _ => false,
    }
}

/// Whether a link at `link` to `target` leads to a directory of this computer.
/// Each link on the way is read by itself, because Windows would follow a whole
/// chain, also to another computer.
pub(crate) fn leads_to_directory(link: &Path, target: &Path) -> bool {
    use std::path::Component;

    const LINKS: usize = 40;
    let names = |path: &Path| -> Vec<PathBuf> {
        path.components()
            .rev()
            .map(|component| component.as_os_str().into())
            .collect()
    };
    let mut current = link.parent().unwrap_or(Path::new("")).to_owned();
    let mut pending = names(target);
    let mut links = 0;
    if remote(target) {
        return false;
    }
    while let Some(name) = pending.pop() {
        match name.components().next() {
            Some(Component::Normal(_)) => {}
            Some(Component::ParentDir) => {
                current.pop();
                continue;
            }
            Some(Component::CurDir) | None => continue,
            Some(Component::Prefix(_) | Component::RootDir) => {
                current.push(name);
                continue;
            }
        }
        let next = current.join(name);
        let Ok(metadata) = std::fs::symlink_metadata(&next) else {
            return false;
        };
        if !metadata.file_type().is_symlink() {
            current = next;
            continue;
        }
        links += 1;
        match std::fs::read_link(&next) {
            Ok(target) if links <= LINKS && !remote(&target) => pending.extend(names(&target)),
            _ => return false,
        }
    }
    std::fs::symlink_metadata(current).is_ok_and(|metadata| metadata.is_dir())
}

/// Spelling of a link target in archives and on the wire, as Git stores it.
pub(crate) fn portable_target(target: PathBuf) -> PathBuf {
    target.to_string_lossy().replace('\\', "/").into()
}

/// Windows cannot enter a directory through a file link. A link that was created
/// before its target directory is created again, also when it leads there
/// through other links.
pub(crate) fn settle_links(mut links: Vec<PathBuf>) -> io::Result<()> {
    loop {
        let before = links.len();
        let mut pending = Vec::new();
        for link in links {
            let target = std::fs::read_link(&link)?;
            if !leads_to_directory(&link, &target) {
                pending.push(link);
                continue;
            }
            if !std::os::windows::fs::FileTypeExt::is_symlink_dir(
                &std::fs::symlink_metadata(&link)?.file_type(),
            ) {
                std::fs::remove_file(&link)?;
                std::os::windows::fs::symlink_dir(target, &link)?;
            }
        }
        if pending.is_empty() || pending.len() == before {
            return Ok(());
        }
        links = pending;
    }
}

/// Gives a freshly written tree its final name. Security software can hold a file
/// that was just written, and Windows then refuses to rename its directory for a
/// moment.
pub(crate) fn rename_fresh(from: &Path, to: &Path) -> io::Result<()> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        match std::fs::rename(from, to) {
            Err(error)
                if error.kind() == io::ErrorKind::PermissionDenied
                    && std::time::Instant::now() < deadline =>
            {
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
            result => return result,
        }
    }
}

pub(crate) async fn rename_fresh_async(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (from.to_owned(), to.to_owned());
    tokio::task::spawn_blocking(move || rename_fresh(&from, &to))
        .await
        .map_err(io::Error::other)?
}

/// Removes a tree whose files may be read-only, as Git makes its objects.
pub(crate) fn remove_tree(root: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(root) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            make_writable(root)?;
            match std::fs::remove_dir_all(root) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
                result => result,
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

fn make_writable(root: &Path) -> io::Result<()> {
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        let metadata = std::fs::symlink_metadata(&path)?;
        // Following a link would change a file outside the tree.
        if metadata.file_type().is_symlink() {
            continue;
        }
        let mut permissions = metadata.permissions();
        if permissions.readonly() {
            #[expect(
                clippy::permissions_set_readonly_false,
                reason = "Windows has a single read-only flag"
            )]
            permissions.set_readonly(false);
            std::fs::set_permissions(&path, permissions)?;
        }
        if metadata.is_dir() {
            for entry in std::fs::read_dir(&path)? {
                pending.push(entry?.path());
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_with_read_only_files_is_removed() {
        let root = tempfile::tempdir().unwrap();
        let tree = root.path().join("tree");
        std::fs::create_dir_all(tree.join("objects")).unwrap();
        let object = tree.join("objects/object");
        std::fs::write(&object, b"object").unwrap();
        let mut permissions = object.metadata().unwrap().permissions();
        permissions.set_readonly(true);
        std::fs::set_permissions(&object, permissions).unwrap();

        sync_tree(&tree).unwrap();
        remove_tree(&tree).unwrap();
        assert!(!tree.exists());
        remove_tree(&tree).unwrap();
        sync_directory(root.path()).unwrap();
    }

    #[test]
    fn links_created_before_their_directory_lead_to_it() {
        use crate::platform::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let (chain, link) = (root.path().join("chain"), root.path().join("link"));
        let dangling = root.path().join("dangling");
        symlink("link", &chain).unwrap();
        symlink("outer/inner", &link).unwrap();
        symlink("missing", &dangling).unwrap();
        std::fs::create_dir_all(root.path().join("outer/inner")).unwrap();
        std::fs::write(root.path().join("outer/inner/file"), b"content").unwrap();

        settle_links(vec![chain.clone(), link.clone(), dangling.clone()]).unwrap();
        for path in [&chain, &link] {
            assert_eq!(std::fs::read(path.join("file")).unwrap(), b"content");
        }
        assert_eq!(
            portable_target(std::fs::read_link(&link).unwrap()),
            Path::new("outer/inner")
        );
        assert!(std::fs::symlink_metadata(dangling).unwrap().is_symlink());
    }

    #[test]
    fn link_targets_on_other_computers_are_recognized() {
        for target in [
            r"\\host\share",
            r"\\host\share\directory",
            r"\\?\UNC\host\share",
        ] {
            assert!(remote(Path::new(target)), "{target}");
        }
        for target in [
            "directory",
            r"..\directory",
            r"C:\directory",
            r"\\?\C:\directory",
        ] {
            assert!(!remote(Path::new(target)), "{target}");
        }
    }

    #[test]
    fn a_chain_of_links_is_followed_only_on_this_computer() {
        use crate::platform::os::unix::fs::symlink;

        let root = tempfile::tempdir().unwrap();
        let at = |name: &str| root.path().join(name);
        std::fs::create_dir_all(at("outer/inner")).unwrap();
        std::fs::write(at("file"), b"content").unwrap();
        symlink("outer", at("directory")).unwrap();
        symlink(r"\\host\share", at("away")).unwrap();
        symlink("away", at("chain")).unwrap();
        symlink("loop", at("loop")).unwrap();

        let leads = |target: &str| leads_to_directory(&at("link"), Path::new(target));
        for target in [
            "outer",
            r"outer\..\directory\inner",
            "directory",
            at("outer").to_str().unwrap(),
        ] {
            assert!(leads(target), "{target}");
        }
        for target in [
            "file",
            "missing",
            "loop",
            "chain",
            r"chain\directory",
            r"\\host\share",
        ] {
            assert!(!leads(target), "{target}");
        }
    }

    #[test]
    fn volume_sizes_are_plausible() {
        let root = tempfile::tempdir().unwrap();
        let (total, free) = space(root.path()).unwrap();
        assert!(total >= free && free > 0);
        assert!(allocation_unit(root.path()).unwrap().is_power_of_two());
    }
}
