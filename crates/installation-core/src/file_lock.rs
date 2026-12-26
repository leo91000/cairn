//! Process-scoped locks release ownership even if a concurrent fork inherited the descriptor.
use crate::error::{Error, Result};
use std::{fs::TryLockError, path::Path};

#[cfg(windows)]
mod directory;

pub struct Guard(std::fs::File);

impl Drop for Guard {
    fn drop(&mut self) {
        // CLOEXEC closes inherited descriptors only after exec; explicit unlock
        // releases this operation even while a child is still preparing to exec.
        let _ = self.0.unlock();
    }
}

pub fn exclusive(path: &Path, busy: &str) -> Result<Guard> {
    let file = open(path)?;
    let locked = file.try_lock();
    acquired(file, locked, busy)
}

pub fn shared(path: &Path, busy: &str) -> Result<Guard> {
    let file = open(path)?;
    let locked = file.try_lock_shared();
    acquired(file, locked, busy)
}

fn open(path: &Path) -> Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    // Files inherit the access list of their private directory on Windows.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    Ok(options.open(path)?)
}

fn acquired(
    file: std::fs::File,
    locked: std::result::Result<(), TryLockError>,
    busy: &str,
) -> Result<Guard> {
    match locked {
        Ok(()) => Ok(Guard(file)),
        Err(TryLockError::WouldBlock) => Err(Error::conflict(busy)),
        Err(TryLockError::Error(error)) => Err(error.into()),
    }
}

/// Wait only for real flock contention. Ownership and filesystem errors remain
/// distinct, and cancellation/deadline never leave a detached lock acquirer.
pub async fn exclusive_after_release(
    path: &Path,
    busy: &str,
    stop: &tokio_util::sync::CancellationToken,
    maximum_wait: std::time::Duration,
) -> Result<Guard> {
    let file = open(path)?;
    let deadline = tokio::time::Instant::now() + maximum_wait;
    loop {
        if stop.is_cancelled() {
            return Err(Error::unavailable("Storage lock acquisition stopped."));
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(Error::unavailable(busy));
        }
        match file.try_lock() {
            Ok(()) => return Ok(Guard(file)),
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(error)) => return Err(error.into()),
        }
        tokio::select! {
            () = stop.cancelled() => {
                return Err(Error::unavailable("Storage lock acquisition stopped."));
            },
            () = tokio::time::sleep_until(deadline.min(tokio::time::Instant::now() + std::time::Duration::from_millis(10))) => {}
        }
    }
}

#[cfg(windows)]
pub type DirectoryGuard = directory::Owner;

#[cfg(not(windows))]
pub type DirectoryGuard = Guard;

/// Locks a directory itself. No entry is created in it, so a lock attempt
/// cannot race with removal of the directory and leave it non-empty.
#[cfg(not(windows))]
pub fn exclusive_directory(path: &Path, busy: &str) -> Result<DirectoryGuard> {
    let directory = std::fs::File::open(path)?;

    match directory.try_lock() {
        Ok(()) => Ok(Guard(directory)),
        Err(_) => Err(Error::conflict(busy)),
    }
}

#[cfg(windows)]
pub fn exclusive_directory(path: &Path, busy: &str) -> Result<DirectoryGuard> {
    directory::try_own(path)?.ok_or_else(|| Error::conflict(busy))
}

/// Waits for the current owner instead of failing. Use only where every owner
/// holds the lock for a bounded time.
#[cfg(not(windows))]
pub async fn exclusive_directory_after_release(path: &Path) -> Result<DirectoryGuard> {
    let directory = std::fs::File::open(path)?;

    tokio::task::spawn_blocking(move || {
        directory.lock()?;
        Ok(Guard(directory))
    })
    .await
    .map_err(Error::internal)?
}

#[cfg(windows)]
pub async fn exclusive_directory_after_release(path: &Path) -> Result<DirectoryGuard> {
    loop {
        if let Some(owner) = directory::try_own(path)? {
            return Ok(owner);
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn releasing_an_operation_unlocks_even_while_a_child_holds_the_open_description() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("lock");
        let owner = exclusive(&path, "busy").unwrap();
        assert!(exclusive(&path, "busy").is_err());
        // dup and fork both retain the same open file description and flock.
        let inherited = owner.0.try_clone().unwrap();
        drop(owner);
        let next = exclusive(&path, "busy").expect("finished operation must release ownership");
        drop(inherited);
        assert!(
            exclusive(&path, "busy").is_err(),
            "closing the old child must not unlock the new owner"
        );
        drop(next);
        assert!(exclusive(&path, "busy").is_ok());
    }

    #[tokio::test]
    async fn waiting_file_acquisition_settles_contention_cancellation_and_deadline() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("admission.lock");
        let held = exclusive(&path, "busy").unwrap();
        let stop = tokio_util::sync::CancellationToken::new();
        let mut waiting = tokio::spawn({
            let path = path.clone();
            let stop = stop.clone();
            async move { exclusive_after_release(&path, "busy", &stop, Duration::from_secs(2)).await }
        });
        assert!(
            tokio::time::timeout(Duration::from_millis(30), &mut waiting)
                .await
                .is_err()
        );
        drop(held);
        let acquired = waiting.await.unwrap().unwrap();
        assert!(exclusive(&path, "busy").is_err());
        stop.cancel();
        assert_eq!(
            exclusive_after_release(&path, "busy", &stop, Duration::from_secs(2))
                .await
                .err()
                .unwrap()
                .message,
            "Storage lock acquisition stopped."
        );
        let uncancelled = tokio_util::sync::CancellationToken::new();
        assert_eq!(
            exclusive_after_release(&path, "still busy", &uncancelled, Duration::from_millis(30))
                .await
                .err()
                .unwrap()
                .message,
            "still busy"
        );
        drop(acquired);
        assert!(exclusive(&path, "busy").is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn a_released_lock_is_not_acquired_after_its_wait_deadline() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("admission.lock");
        let held = exclusive(&path, "busy").unwrap();
        let waiting = tokio::spawn({
            let path = path.clone();
            async move {
                exclusive_after_release(
                    &path,
                    "deadline expired",
                    &tokio_util::sync::CancellationToken::new(),
                    Duration::from_secs(30),
                )
                .await
            }
        });
        tokio::task::yield_now().await;
        drop(held);
        tokio::time::advance(Duration::from_secs(31)).await;
        assert_eq!(
            waiting.await.unwrap().err().unwrap().message,
            "deadline expired"
        );
        assert!(exclusive(&path, "busy").is_ok());
    }

    #[tokio::test]
    async fn a_waiting_directory_owner_proceeds_once_the_current_owner_releases() {
        let root = tempfile::tempdir().unwrap();
        let current = exclusive_directory(root.path(), "busy").unwrap();
        let waiting = tokio::spawn({
            let path = root.path().to_owned();
            async move { exclusive_directory_after_release(&path).await }
        });

        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(!waiting.is_finished());

        drop(current);
        let next = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("released ownership must be acquired")
            .unwrap()
            .unwrap();
        assert!(exclusive_directory(root.path(), "busy").is_err());
        drop(next);
        assert!(exclusive_directory(root.path(), "busy").is_ok());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 0);
    }
}
