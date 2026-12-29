//! Immutable, disposable project seeds shared across conversations. Only project
//! files are cached; homes, credentials and conversation changes remain private.
mod archive;
mod catalog;
mod delta;
mod incremental;
mod manager;
mod node;
mod requests;
mod retention;
mod seed;
#[cfg(test)]
mod tests;

pub(crate) use archive::MAX_ENTRIES as MAX_ARCHIVE_ENTRIES;
pub(crate) use manager::{
    Checkout, Offer, archiveable_workspaces, catalog, checkout, maintain, offer, run_archives,
    serve_cached, serve_run,
};
#[cfg(test)]
pub(crate) use node::foreground_waiter;
pub(crate) use node::{Seed, abandon_stage, prefetch, stage, stop_prefetch};
pub(crate) use requests::Requests;
pub(crate) use seed::{is_pin, is_pinned_path, materialize, materialize_all, pinned_payload};

use crate::error::{Error, Result};
pub(crate) use retention::Usable;
use retention::{Budget, Inventory, Space};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::OnceLock,
};

/// Largest archive, and largest set of archives offered to one run. The space for
/// all cached archives is `retention::Budget`.
pub(crate) const MAX_ARCHIVE_BYTES: u64 = u32::MAX as u64;
pub(crate) const LEGACY_ARCHIVE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub(crate) const LARGE_ARCHIVES: &str = "largeArchives";
const LOGICAL_BYTES: u64 = 32 * 1024 * 1024 * 1024;
/// Where a response starts in the archive, when a node asked to continue a transfer.
const ARCHIVE_OFFSET: &str = "x-cairn-archive-offset";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Archive {
    pub project_id: String,
    pub revision: String,
    #[serde(default)]
    pub origin_hash: Option<String>,
    pub key: String,
    pub hash: String,
    pub bytes: u64,
    pub logical_bytes: u64,
}

/// A current archive as the manager offers it to its nodes. Nodes ignore the
/// extra field when they do not know it.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CatalogueEntry {
    #[serde(flatten)]
    pub archive: Archive,
    /// When a start last used the project, in milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<u64>,
}

impl CatalogueEntry {
    fn last_use(&self) -> Option<std::time::SystemTime> {
        let elapsed = std::time::Duration::from_millis(self.last_used_at?);
        std::time::SystemTime::UNIX_EPOCH.checked_add(elapsed)
    }
}

impl Archive {
    pub(crate) fn validate(&self) -> Result<()> {
        crate::validation::uuid(&self.project_id)?;
        for (value, length) in [(&self.key, 64), (&self.hash, 64), (&self.revision, 40)] {
            if value.len() != length || !value.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(Error::bad("Invalid project archive identity."));
            }
        }
        if self.bytes > MAX_ARCHIVE_BYTES || self.logical_bytes > LOGICAL_BYTES {
            return Err(Error::too_large("Project archive exceeds cache limits."));
        }
        Ok(())
    }

    pub(crate) fn path(&self, root: &Path) -> PathBuf {
        root.join("project-archives")
            .join(format!("{}.zip", self.hash))
    }
}

fn key(project: &Value) -> String {
    let identity = serde_json::json!({
        "id": project["id"], "path": project["path"], "origin": project["origin"],
        "branch": project["baseBranch"], "source": project["source"], "format": 1,
    });
    blake3::hash(identity.to_string().as_bytes())
        .to_hex()
        .to_string()
}

pub(crate) fn lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(tokio::sync::Mutex::default)
}

async fn cached(root: &Path, descriptor: &Archive) -> Result<Option<std::fs::File>> {
    descriptor.validate()?;
    match tokio::fs::File::open(descriptor.path(root)).await {
        Ok(file) if file.metadata().await?.len() == descriptor.bytes => {
            Ok(Some(file.into_std().await))
        }
        Ok(_) => Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(crate) async fn available(root: &Path, archives: &[Archive]) -> Result<bool> {
    for archive in archives {
        if cached(root, archive).await?.is_none() {
            return Ok(false);
        }
    }
    Ok(true)
}

fn read_fingerprint(
    mut file: &std::fs::File,
    before_read: impl Fn() -> Result<()>,
) -> Result<(blake3::Hash, u64)> {
    use std::io::Read;

    let mut hash = blake3::Hasher::new();
    let mut buffer = vec![0; 1024 * 1024];
    let mut bytes = 0;
    loop {
        before_read()?;
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hash.update(&buffer[..read]);
        bytes += read as u64;
    }
    Ok((hash.finalize(), bytes))
}

async fn fingerprint(file: std::fs::File) -> Result<(String, u64)> {
    let (hash, bytes) = tokio::task::spawn_blocking(move || read_fingerprint(&file, || Ok(())))
        .await
        .map_err(Error::internal)??;
    Ok((hash.to_hex().to_string(), bytes))
}

async fn extract(file: std::fs::File, target: &Path, budget: u64) -> Result<u64> {
    let target = target.to_owned();
    tokio::task::spawn_blocking(move || archive::extract(&file, &target, budget))
        .await
        .map_err(Error::internal)?
}

async fn extract_verified(
    file: std::fs::File,
    descriptor: &Archive,
    target: &Path,
    budget: u64,
) -> Result<u64> {
    let (hash, bytes) = fingerprint(file.try_clone()?).await?;
    if hash != descriptor.hash || bytes != descriptor.bytes {
        return Err(Error::bad("Project archive checksum mismatch."));
    }
    extract(file, target, budget).await
}

/// A metadata-only preflight bounds expanded allocation before warming. The
/// mutation lock keeps this cache entry stable; extraction independently checks
/// the complete checksum before writing, so corrupt metadata cannot underreserve.
pub(crate) async fn cached_allocation(
    root: &Path,
    descriptor: &Archive,
    unit: u64,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<u64> {
    let file = cached(root, descriptor)
        .await?
        .ok_or_else(|| Error::not_found("Project archive is not cached."))?;
    let (logical, stop) = (descriptor.logical_bytes, stop.clone());
    tokio::task::spawn_blocking(move || archive::allocation_budget(file, logical, unit, &stop))
        .await
        .map_err(Error::internal)?
}

/// Native base preparation holds the shared storage lock throughout extraction.
#[cfg(test)]
pub(crate) async fn extract_cached(
    root: &Path,
    descriptor: &Archive,
    target: &Path,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<()> {
    extract_cached_checked(
        root,
        descriptor,
        target,
        stop,
        4096,
        |_| Ok(()),
        std::sync::Arc::new(crate::parallel::Foreground),
    )
    .await
}

pub(crate) async fn extract_cached_checked(
    root: &Path,
    descriptor: &Archive,
    target: &Path,
    stop: &tokio_util::sync::CancellationToken,
    allocation_unit: u64,
    admit: impl Fn(u64) -> Result<()> + Send + Sync + 'static,
    pace: std::sync::Arc<dyn crate::parallel::Pace>,
) -> Result<()> {
    let file = cached(root, descriptor)
        .await?
        .ok_or_else(|| Error::not_found("Project archive is not cached."))?;
    let (file, target, descriptor, stop) =
        (file, target.to_owned(), descriptor.clone(), stop.clone());
    tokio::task::spawn_blocking(move || -> Result<()> {
        let (hash, bytes) = read_fingerprint(&file, || {
            if stop.is_cancelled() {
                return Err(Error::unavailable("Native base preparation stopped."));
            }
            pace.advance();
            Ok(())
        })?;
        if bytes != descriptor.bytes || hash.to_hex().as_str() != descriptor.hash {
            return Err(Error::bad("Project archive checksum mismatch."));
        }
        archive::extract_checked(
            &file,
            &target,
            &archive::Extraction {
                budget: descriptor.logical_bytes,
                allocation_unit,
                stop: &stop,
                admit: &admit,
                pace: &*pace,
            },
        )?;
        Ok(())
    })
    .await
    .map_err(Error::internal)?
}

/// Called only with cache mutation serialized and before creating a new temp
/// file. Killed downloads/builds must not leave immortal budget charges. Parts of
/// interrupted transfers stay, as entries that the cache can evict.
async fn clean_interrupted_downloads(root: &Path) -> Result<u64> {
    let directory = root.join("project-archives");
    crate::skills::private_dir(&directory).await?;
    let mut entries = tokio::fs::read_dir(directory).await?;
    let mut freed = 0u64;
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(".tmp")
            && node::partial::hash_of(&name).is_none()
            && entry.file_type().await?.is_file()
        {
            let bytes = entry.metadata().await?.len();
            tokio::fs::remove_file(entry.path()).await?;
            freed = freed.saturating_add(bytes);
        }
    }
    Ok(freed)
}

/// Sent with a catalogue request by nodes that size their cache themselves.
pub(crate) const ADAPTIVE_CACHE: &str = "adaptiveCache";

/// Earlier nodes keep 2 GiB and evict the oldest archive for each preload, current
/// or not. Offered more, they would download it all again on every request.
pub(crate) fn limit_to_fixed_cache(offers: &mut Vec<CatalogueEntry>) {
    let mut room = LEGACY_ARCHIVE_BYTES;
    offers.retain(|offer| {
        let fits = offer.archive.bytes <= room;
        if fits {
            room -= offer.archive.bytes;
        }
        fits
    });
}

/// What `reclaim_archives` could take from the archive cache. Archives pinned by
/// a run and conversation files are never touched.
pub(crate) async fn reclaimable(root: &Path) -> Result<u64> {
    Ok(Inventory::read(root).await?.evictable_bytes())
}

/// Free interrupted downloads, then unpinned archives.
pub(crate) async fn reclaim_archives(root: &Path, needed: u64, keep: &[String]) -> Result<u64> {
    let _guard = lock().lock().await;
    let freed = clean_interrupted_downloads(root).await?;
    let removed = Inventory::read(root)
        .await?
        .reclaim(needed.saturating_sub(freed), keep)
        .await?;
    Ok(freed.saturating_add(removed))
}

/// As `reclaim_archives`, taking archives only when that covers all of `needed`
/// beside the `other` bytes the caller can free.
pub(crate) async fn reclaim_covering(
    root: &Path,
    state: &Path,
    needed: u64,
    other: u64,
) -> Result<u64> {
    if needed == 0 {
        return Ok(0);
    }
    let _guard = lock().lock().await;
    let freed = clean_interrupted_downloads(root).await?;
    let removed = Inventory::read(root)
        .await?
        .reclaim_covering(needed.saturating_sub(freed), other)
        .await?;
    if removed > 0 {
        retention::record_pressure(state);
    }
    Ok(freed.saturating_add(removed))
}

/// Below this much free space on a native node, idle environments expire. Zero when
/// nothing keeps it free.
pub(crate) fn free_space_target(db: &crate::store::Db<'_>) -> Result<u64> {
    let target = db.conversation_retention()?.native_reserve_gi_b;
    Ok(u64::from(target.unwrap_or_default()) * 1024 * 1024 * 1024)
}

/// Record that target for every process that uses the cache under `root`.
pub(crate) async fn follow_free_space_target(root: &Path, target: u64) -> Result<()> {
    let directory = root.join("project-archives");
    crate::skills::private_dir(&directory).await?;
    retention::follow_free_space_target(&directory, target).await
}

/// What the cache under `root` currently leaves of the node's budget.
pub(crate) fn kept_free(root: &Path) -> u64 {
    retention::free_space_target(&root.join("project-archives"))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Trim {
    /// The cache fits the disk.
    Settled,
    Freed,
    /// It does not, and other work holds the storage gate.
    Blocked,
}

/// Bring the cache of a node back within what the `usable` space allows.
pub(crate) async fn trim(root: &Path, state: &Path, usable: Usable) -> Result<Trim> {
    let inventory = Inventory::read(root).await?;
    if !inventory.holds_more_than_floor() || !inventory.needs_trim(usable) {
        return Ok(Trim::Settled);
    }
    let Some(_guards) = node::background_guards(state, "")? else {
        return Ok(Trim::Blocked);
    };
    Ok(match Inventory::read(root).await?.trim(usable).await? {
        0 => Trim::Settled,
        _ => {
            // Space reserved by active work comes back when it ends. Preloads would
            // then fetch the same archives again for the next work to remove.
            retention::record_pressure(state);
            Trim::Freed
        }
    })
}

/// Whether `shrink` could remove anything.
pub(crate) async fn exceeds_floor(root: &Path) -> Result<bool> {
    Ok(Inventory::read(root).await?.holds_more_than_floor())
}

/// Keep preloads within the floor while a start waits for space.
pub(crate) fn pause_preloads(state: &Path) {
    retention::record_pressure(state);
}

/// Return what the cache holds beyond its floor while a start waits for space.
/// The caller owns the storage gate.
pub(crate) async fn shrink(root: &Path, state: &Path) -> Result<u64> {
    let _guard = lock().lock().await;
    let inventory = Inventory::read(root).await?;
    retention::record_pressure(state);
    inventory.shrink().await
}

/// As `reclaim_archives`, then unused native bases.
pub(crate) async fn reclaim_for_foreground(
    root: &Path,
    needed: u64,
    keep: &[String],
) -> Result<u64> {
    let freed = reclaim_archives(root, needed, keep).await?;
    // Windows nodes never build a base.
    #[cfg(unix)]
    if crate::native::enabled() && freed < needed {
        let bases = crate::native::bases::Bases {
            data: root.to_owned(),
            state: crate::native::state_dir(),
            identity: (0, 0),
            #[cfg(test)]
            build_fixture: crate::native::bases::BuildFixture::Real,
        };
        let removed = bases.trim_covering(needed - freed, None, |_| 0).await?;
        return Ok(freed.saturating_add(removed));
    }
    Ok(freed)
}

#[cfg(test)]
async fn initialize(plan: &Value, source: &Path, target: &Path, budget: u64) -> Result<bool> {
    initialize_admitted(
        plan,
        source,
        target,
        budget,
        std::sync::Arc::new(std::sync::Mutex::new(|_| Ok(()))),
    )
    .await
}

pub(crate) async fn initialize_admitted<F>(
    plan: &Value,
    source: &Path,
    target: &Path,
    budget: u64,
    admit: std::sync::Arc<std::sync::Mutex<F>>,
) -> Result<bool>
where
    F: FnMut(u64) -> Result<()> + Send + 'static,
{
    let Some(archives) = plan["nativeProjectArchives"].as_array() else {
        return Ok(false);
    };
    let mut remaining = budget;
    admit.lock().map_err(Error::internal)?(5120)?;
    crate::skills::private_dir(target).await?;
    for value in archives {
        let descriptor: Archive = serde_json::from_value(value.clone())?;
        descriptor.validate()?;
        // This path is generated by the privileged connector, never by a repo.
        let path = source
            .parent()
            .ok_or_else(|| Error::bad("Missing project seed root."))?
            .join("project-archives")
            .join(format!("{}.zip", descriptor.project_id));
        let file = tokio::fs::File::open(path).await?.into_std().await;
        let target = target.join(&descriptor.project_id);
        let check = admit.clone();
        let used = tokio::task::spawn_blocking(move || {
            archive::extract_checked(
                &file,
                &target,
                &archive::Extraction {
                    budget: remaining,
                    allocation_unit: 4096,
                    stop: &tokio_util::sync::CancellationToken::new(),
                    admit: &|bytes| check.lock().map_err(Error::internal)?(bytes),
                    pace: &crate::parallel::Foreground,
                },
            )
        })
        .await
        .map_err(Error::internal)??;
        remaining = remaining.saturating_sub(used);
    }
    Ok(true)
}
