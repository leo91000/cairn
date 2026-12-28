//! One node-wide disk budget covers retained conversations, archives and
//! transfers. Windows cannot limit one directory, so the budget is checked
//! before Cairn writes and an agent that exceeds it is observed, not blocked.
pub(crate) use super::super::storage::*;
use crate::{
    error::{Error, Result},
    platform,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};

const RECEIPTS: &str = "native-preparations";
/// Walking every retained file is expensive on NTFS.
const USAGE_AGE: Duration = Duration::from_secs(30);

/// Per-conversation allowances need a quota that Windows does not have.
pub(crate) fn active_allowances_only(_state: &Path) -> bool {
    false
}

pub(crate) fn archive_allocation_unit(directory: &Path) -> Result<u64> {
    platform::fs::allocation_unit(directory).map_err(|_| super::ingress::capacity_refusal())
}

/// Bytes of a tree, rounded up to whole clusters. Links are not followed. A file
/// with several hard links counts once per name, which never understates usage.
pub(crate) fn tree_bytes(root: &Path) -> Result<u64> {
    let unit = platform::fs::allocation_unit(root).unwrap_or(4096);
    let mut total = 0_u64;
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        let metadata = match std::fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if missing(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        if metadata.is_file() {
            total = total.saturating_add(metadata.len().next_multiple_of(unit));
        }
        if !metadata.is_dir() || metadata.file_type().is_symlink() {
            continue;
        }
        let entries = match std::fs::read_dir(&path) {
            Ok(entries) => entries,
            Err(error) if missing(&error) => continue,
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            pending.push(entry?.path());
        }
    }
    Ok(total)
}

/// A file in use elsewhere can refuse even a metadata read while it is deleted.
fn missing(error: &std::io::Error) -> bool {
    matches!(
        error.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
    )
}

static USAGE: LazyLock<Mutex<HashMap<PathBuf, (Instant, u64)>>> = LazyLock::new(Mutex::default);

/// Bytes already on disk, from a sample that is at most half a minute old.
pub(crate) fn actual_usage(data: &Path, state: &Path) -> Result<u64> {
    if let Some((sampled, bytes)) = USAGE.lock().map_err(Error::internal)?.get(state)
        && sampled.elapsed() < USAGE_AGE
    {
        return Ok(*bytes);
    }
    let mut bytes = tree_bytes(data)?;
    if !state.starts_with(data) {
        bytes = bytes.saturating_add(tree_bytes(state)?);
    }
    USAGE
        .lock()
        .map_err(Error::internal)?
        .insert(state.to_owned(), (Instant::now(), bytes));
    Ok(bytes)
}

/// Publishes a sample that another walk has just taken.
pub(crate) fn record_usage(state: &Path, bytes: u64) {
    if let Ok(mut usage) = USAGE.lock() {
        usage.insert(state.to_owned(), (Instant::now(), bytes));
    }
}

pub(crate) fn forget_usage(state: &Path) {
    if let Ok(mut usage) = USAGE.lock() {
        usage.remove(state);
    }
}

/// Bytes on disk and bytes promised to running transfers.
pub(crate) fn usage_sync(data: &Path, state: &Path) -> Result<u64> {
    Ok(actual_usage(data, state)?.saturating_add(reserved(state, None)?))
}

/// What transfers other than `except` were promised and have not written yet.
pub(crate) fn reserved(state: &Path, except: Option<&Path>) -> Result<u64> {
    Ok(receipts(state)?
        .into_iter()
        .filter(|(path, _)| Some(path.as_path()) != except)
        .fold(0, |total, (_, receipt)| {
            total.saturating_add(receipt.remaining)
        }))
}

#[derive(Deserialize, Serialize)]
struct Receipt {
    bytes: u64,
    remaining: u64,
    staging: PathBuf,
}

fn receipts(state: &Path) -> Result<Vec<(PathBuf, Receipt)>> {
    let entries = match std::fs::read_dir(state.join(RECEIPTS)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut receipts = Vec::new();
    for entry in entries {
        let path = entry?.path();
        if !is_receipt(&path) {
            continue;
        }
        match std::fs::read(&path) {
            Ok(bytes) => receipts.push((path, serde_json::from_slice(&bytes)?)),
            Err(error) if missing(&error) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(receipts)
}

fn is_receipt(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| crate::validation::uuid(name).is_ok())
}

/// Space promised to one transfer, and ownership of its private directory.
pub(crate) struct Preparation {
    pub(super) path: PathBuf,
    lease: PathBuf,
    owner: Option<crate::file_lock::Guard>,
    staging: PathBuf,
    pub bytes: u64,
}

impl Preparation {
    pub(crate) async fn reserve_staging(
        state: &Path,
        attempt: &str,
        bytes: u64,
        data: &Path,
        staging: &Path,
        workload_attempt: Option<&str>,
    ) -> Result<Self> {
        Self::reserve_staging_with_credit(state, attempt, bytes, data, staging, workload_attempt, 0)
            .await
    }

    pub(crate) async fn reserve_staging_with_credit(
        state: &Path,
        attempt: &str,
        bytes: u64,
        data: &Path,
        staging: &Path,
        _workload_attempt: Option<&str>,
        directory_credit: u64,
    ) -> Result<Self> {
        crate::validation::uuid(attempt)?;
        validate_staging(data, staging)?;
        let root = state.join(RECEIPTS);
        crate::skills::private_dir(&root).await?;
        let path = root.join(attempt);
        let lease = root.join(format!("{attempt}.lease"));
        let owner = crate::file_lock::exclusive(&lease, "Native preparation is already reserved.")?;
        if path.try_exists()? {
            return Err(Error::conflict("Native preparation is already reserved."));
        }
        let receipt = Receipt {
            bytes,
            remaining: bytes
                .checked_sub(directory_credit)
                .ok_or_else(|| Error::bad("Invalid native staging credit."))?,
            staging: staging.to_owned(),
        };
        super::super::atomic_write(&path, &serde_json::to_vec(&receipt)?).await?;
        Ok(Self {
            path,
            lease,
            owner: Some(owner),
            staging: receipt.staging,
            bytes,
        })
    }

    /// Usage counts each name of a file, so publication needs no inventory lock.
    #[expect(clippy::unnecessary_wraps, reason = "Linux can fail here")]
    pub(crate) fn publishing_links(&mut self) -> Result<()> {
        Ok(())
    }

    /// A scan that misses a renamed file is corrected by the next one.
    #[expect(clippy::unused_self, reason = "Linux takes the inventory lock")]
    pub(crate) fn moving_into_staging<T>(&self, renames: impl FnOnce() -> Result<T>) -> Result<T> {
        renames()
    }

    pub(crate) fn credit_completed(&self, bytes: u64) -> Result<()> {
        credit(&self.path, bytes)
    }
}

/// Lowers a promise to what is still unwritten. It never rises again.
pub(super) fn credit(path: &Path, written: u64) -> Result<()> {
    let mut receipt: Receipt = serde_json::from_slice(&std::fs::read(path)?)?;
    let remaining = receipt.bytes.saturating_sub(written);
    if remaining >= receipt.remaining {
        return Ok(());
    }
    receipt.remaining = remaining;
    let parent = path.parent().expect("receipt directory");
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    std::io::Write::write_all(&mut file, &serde_json::to_vec(&receipt)?)?;
    file.persist(path).map_err(|error| error.error)?;
    Ok(())
}

impl Drop for Preparation {
    fn drop(&mut self) {
        // Usage must see the published files before the promise disappears.
        if let Some(state) = self.path.parent().and_then(Path::parent) {
            forget_usage(state);
        }
        if let Err(error) = remove_tree(&self.staging) {
            tracing::error!(%error, "Native staging cleanup deferred with its reservation");
            return;
        }
        if let Err(error) = std::fs::remove_file(&self.path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            tracing::error!(%error, "Native preparation reservation remains retained");
        }
        // Windows refuses to delete a file that is still open.
        drop(self.owner.take());
        let _ = std::fs::remove_file(&self.lease);
    }
}

fn validate_staging(data: &Path, staging: &Path) -> Result<()> {
    let named = staging
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(SEED_TEMP_PREFIX));
    if !named || staging.parent() != Some(&data.join("runs")) {
        return Err(Error::conflict("Invalid native staging reservation path."));
    }
    Ok(())
}

/// Removes a tree that may hold read-only files, such as Git objects.
pub(crate) fn remove_tree(root: &Path) -> std::io::Result<()> {
    platform::fs::remove_tree(root)
}

/// Startup removes what transfers of an earlier process left behind.
pub(crate) fn recover_preparations(data: &Path, state: &Path) -> Result<()> {
    let root = state.join(RECEIPTS);
    for (path, receipt) in receipts(state)? {
        let lease = path.with_extension("lease");
        let owner = match crate::file_lock::exclusive(&lease, "Native preparation is active.") {
            Ok(owner) => owner,
            Err(error) if error.is_conflict() => continue,
            Err(error) => return Err(error),
        };
        validate_staging(data, &receipt.staging)?;
        remove_tree(&receipt.staging)?;
        std::fs::remove_file(&path)?;
        drop(owner);
        let _ = std::fs::remove_file(&lease);
    }
    if root.try_exists()? {
        platform::fs::sync_directory(&root)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_dropped_transfer_returns_its_promise_and_its_private_tree() {
        let root = tempfile::tempdir().unwrap();
        let (data, state) = (root.path().join("data"), root.path().join("state"));
        let staging = data.join("runs").join(format!("{SEED_TEMP_PREFIX}one"));
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(staging.join("file"), b"content").unwrap();

        let id = crate::config::id();
        let held = Preparation::reserve_staging(&state, &id, 9000, &data, &staging, None)
            .await
            .unwrap();
        assert_eq!(reserved(&state, None).unwrap(), 9000);
        assert_eq!(reserved(&state, Some(&held.path)).unwrap(), 0);
        held.credit_completed(4000).unwrap();
        held.credit_completed(1000).unwrap();
        assert_eq!(reserved(&state, None).unwrap(), 5000);

        drop(held);
        assert_eq!(reserved(&state, None).unwrap(), 0);
        assert!(!staging.exists());
    }

    #[tokio::test]
    async fn staging_outside_the_runs_directory_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let outside = root.path().join(format!("{SEED_TEMP_PREFIX}one"));
        std::fs::create_dir_all(&outside).unwrap();
        let id = crate::config::id();
        let refused =
            Preparation::reserve_staging(root.path(), &id, 1, root.path(), &outside, None).await;
        assert!(refused.is_err());
        assert!(outside.exists());
    }
}
