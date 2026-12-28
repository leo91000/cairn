//! What a start received of an archive before its transfer was interrupted.
//!
//! A start has a fixed time to prepare. A large archive on a slow link can need
//! longer, and starts waiting for the same archive take turns. Each one continues
//! where the previous one stopped, so that together they finish.
//!
//! A part holds unverified bytes under a name that no reader of the cache opens.
//! Only the checksum of the complete archive makes it a cache entry.
use super::*;
use crate::platform::os::unix::fs::OpenOptionsExt as _;
use std::io::Seek as _;

/// Runtimes that do not know parts remove `.tmp` files before they stage an archive.
const PREFIX: &str = ".tmp.partial-";
/// How long an interrupted transfer waits for the storage gate to keep its part.
/// The end of its attempt waits for this.
const GATE_WAIT: Duration = Duration::from_secs(2);

/// The archive that a cache file holds a part of.
pub(in crate::project_archives) fn hash_of(name: &str) -> Option<&str> {
    name.strip_prefix(PREFIX)
}

fn path(root: &Path, hash: &str) -> PathBuf {
    root.join("project-archives")
        .join(format!("{PREFIX}{hash}"))
}

/// Bytes kept of `archive`. Caller owns the cache lock.
fn kept(root: &Path, archive: &Archive) -> Result<u64> {
    match std::fs::symlink_metadata(path(root, &archive.hash)) {
        Ok(part) if part.is_file() && part.len() <= archive.bytes => Ok(part.len()),
        Ok(_) => Ok(0),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error.into()),
    }
}

/// Bytes kept of all `archives`, which already count as used.
pub(super) fn total(root: &Path, archives: &[&Archive]) -> Result<u64> {
    let mut total = 0;
    for archive in archives {
        total = add_bytes(total, kept(root, archive)?)?;
    }
    Ok(total)
}

/// Give up the parts of `archives` to make room.
pub(super) fn discard(root: &Path, archives: &[&Archive]) -> Result<()> {
    for archive in archives {
        remove(&path(root, &archive.hash))?;
    }
    Ok(())
}

fn remove(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// Move the part of `archive` into the private `staging` directory, where the
/// reservation of the transfer covers it. Returns its size. Caller owns the storage
/// and cache locks.
pub(super) fn claim(root: &Path, archive: &Archive, staging: &Path) -> Result<u64> {
    let bytes = kept(root, archive)?;
    let part = path(root, &archive.hash);
    if bytes == 0 {
        remove(&part)?;
        return Ok(0);
    }
    std::fs::rename(part, staging.join(&archive.hash))?;
    Ok(bytes)
}

/// Hash what `file` already holds, so that the transfer can continue after it.
pub(super) async fn hash(
    file: &Path,
    bytes: u64,
    stop: &CancellationToken,
) -> Result<blake3::Hasher> {
    use std::io::Read as _;

    let file = std::fs::File::open(file)?;
    let stop = stop.clone();
    tokio::task::spawn_blocking(move || {
        let mut hash = blake3::Hasher::new();
        let mut buffer = vec![0; 1024 * 1024];
        let mut part = file.take(bytes);
        let mut hashed = 0;
        loop {
            check_preparing(&stop)?;
            let read = part.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hash.update(&buffer[..read]);
            hashed += read as u64;
        }
        if hashed != bytes {
            return Err(Error::bad("Project archive length changed."));
        }
        Ok(hash)
    })
    .await
    .map_err(Error::internal)?
}

/// Open the staged file to write from `offset`.
pub(super) fn open(file: &Path, offset: u64) -> Result<tokio::fs::File> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(file)?;
    file.seek(std::io::SeekFrom::Start(offset))?;
    Ok(tokio::fs::File::from_std(file))
}

/// Whether the bytes received before `error` are still good.
pub(super) fn survives(error: &Error) -> bool {
    matches!(error.status, 503 | 504)
}

/// Keep what `staging` holds of `archives` for the next start. Best effort: without
/// the storage gate, the next start begins again.
pub(super) async fn keep(
    root: &Path,
    archives: &[&Archive],
    staging: &Path,
    reservation: &mut Preparation,
) {
    match try_keep(root, archives, staging, reservation).await {
        Ok(bytes) => tracing::info!(
            target: "cairn_performance",
            operation = "project_archive_part",
            outcome = "kept",
            bytes,
            "Interrupted project archive transfer kept"
        ),
        Err(error) => tracing::warn!(
            status = error.status,
            error = %error,
            "Interrupted project archive transfer discarded"
        ),
    }
}

async fn try_keep(
    root: &Path,
    archives: &[&Archive],
    staging: &Path,
    reservation: &mut Preparation,
) -> Result<u64> {
    // A crash must not leave a part whose length promises more than the disk holds.
    let files = archives
        .iter()
        .map(|archive| staging.join(&archive.hash))
        .collect::<Vec<_>>();
    tokio::task::spawn_blocking(move || {
        for file in files {
            std::fs::OpenOptions::new()
                .write(true)
                .open(file)?
                .sync_all()?;
        }
        Ok::<_, Error>(())
    })
    .await
    .map_err(Error::internal)??;

    let state = crate::native::state_dir();
    let deadline = tokio::time::Instant::now() + GATE_WAIT;
    let _guards = loop {
        if let Some(guards) = background_guards(&state, "")? {
            break guards;
        }
        if tokio::time::Instant::now() > deadline {
            return Err(Error::conflict("Native storage busy."));
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };

    reservation.publishing_links()?;
    let mut bytes = 0;
    for archive in archives {
        let staged = staging.join(&archive.hash);
        let received = staged.metadata()?.len();
        if received == 0 {
            continue;
        }
        let part = path(root, &archive.hash);
        remove(&part)?;
        std::fs::hard_link(staged, part)?;
        bytes = add_bytes(bytes, received)?;
    }
    Ok(bytes)
}
