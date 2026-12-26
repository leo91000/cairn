//! Verified local directory templates. Each environment receives private files;
//! a durable initialization pin retains the source through crash recovery.
//!
//! Contents live on the data pool under `native-data/.cairn-bases/<key>`, so a
//! clone shares the pool's filesystem and full usage scans count them through
//! its `statvfs`. Control records (`pin`, `contents.digest`, `ready.json`) stay
//! in `native-bases/<key>` on the controller filesystem: pins remain hard links
//! beside attempt staging and environment intents.
use super::{atomic_write, bases_flight::Urgency, disk, workspace};
#[cfg(not(target_os = "linux"))]
use crate::linux_abi as libc;
use crate::{
    error::{Error, Result},
    parallel::{Foreground, Pace},
    project_archives::Archive,
    skills::private_dir,
    storage::{self, environment},
    validation::text,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};
use tokio_util::sync::CancellationToken;

const CLONE_RESERVE: u64 = 16 * disk::MIB;
const MAX_BASE_BYTES: u64 = 64 * 1024 * disk::MIB;
const FORMAT: u8 = 3;
/// The catalogue prepares every project once, at this size. Larger and smaller
/// grants reuse that base when its full copy fits them.
pub(super) const CATALOGUE_MIB: u64 = 32768;
const MIN_ELASTIC_MIB: u64 = 4096;

/// Root-only directory on the data pool. Nothing below it is ever bound into
/// a workload: environments receive private clones under their own run.
pub(crate) const POOL_DIRECTORY: &str = ".cairn-bases";
const BUILD_PREFIX: &str = ".build-";
const PROBE_PREFIX: &str = ".probe-";

pub(crate) fn cache_limit(limit: u64) -> u64 {
    (limit / 8).min(MAX_BASE_BYTES)
}

#[derive(Clone)]
pub(crate) struct Bases {
    pub data: PathBuf,
    pub state: PathBuf,
    pub identity: (u32, u32),
    #[cfg(test)]
    pub build_fixture: BuildFixture,
}

#[cfg(test)]
#[derive(Clone)]
pub(crate) enum BuildFixture {
    Real,
    DirectorySync,
    WaitForCancellation(std::sync::Arc<tokio::sync::Notify>),
    /// Notify the first and wait for the second before extraction.
    HoldExtraction([std::sync::Arc<tokio::sync::Notify>; 2]),
    /// The same, once the base is complete and only its publication remains.
    HoldPublication([std::sync::Arc<tokio::sync::Notify>; 2]),
    /// The pool reports that it lost data.
    FailFlush,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
struct Inputs {
    format: u8,
    projects: Vec<(String, String)>,
    disk_mib: u64,
    uid: u32,
    gid: u32,
}

impl Inputs {
    fn new(archives: &[Archive], disk_mib: u64, identity: (u32, u32)) -> Result<Self> {
        if archives.is_empty() || archives.len() > 64 || !(128..=1_048_576).contains(&disk_mib) {
            return Err(Error::bad("Invalid native base inputs."));
        }
        let mut projects = Vec::new();
        for archive in archives {
            archive.validate()?;
            projects.push((archive.project_id.clone(), archive.hash.clone()));
        }
        projects.sort();
        if projects.windows(2).any(|pair| pair[0].0 == pair[1].0) {
            return Err(Error::bad("Duplicate native base project."));
        }
        Ok(Self {
            format: FORMAT,
            projects,
            disk_mib,
            uid: identity.0,
            gid: identity.1,
        })
    }

    fn key(&self) -> Result<String> {
        Ok(blake3::hash(&serde_json::to_vec(self)?)
            .to_hex()
            .to_string())
    }
}

/// Sizes that can serve a grant, best first: only the catalogue size keeps a
/// prepared environment.
pub(super) fn base_sizes(disk_mib: u64) -> impl Iterator<Item = u64> {
    let catalogue =
        (disk_mib >= MIN_ELASTIC_MIB && disk_mib != CATALOGUE_MIB).then_some(CATALOGUE_MIB);
    catalogue.into_iter().chain([disk_mib])
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Ready {
    pub key: String,
    pub metadata_bytes: u64,
    /// Physical space for a same-pool clone, excluding shared data extents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reflink_bytes: Option<u64>,
    /// Physical allocation of the contents, measured once at publication.
    /// Cache budgets and trimming use it instead of walking the tree.
    pub allocated_bytes: u64,
    /// Binds this record to the published contents directory on the pool.
    contents_inode: u64,
    inputs: Inputs,
}

/// A private build. Its reservation covers the extraction once the storage
/// gate is released; nothing refers to its contents before publication.
pub(super) struct Build {
    control: PathBuf,
    contents: PathBuf,
    reservation: disk::Preparation,
    key: String,
    inputs: Inputs,
    limit: u64,
    /// What this base may add to the cache at most.
    pub(super) required: u64,
    pub(super) urgency: Arc<Urgency>,
    _writing: crate::file_lock::Guard,
}

/// What a new build may use, sampled under the storage gate.
pub(super) struct Space {
    /// The node's disk budget, which bounds the cache.
    pub(super) limit: u64,
    pub(super) room: u64,
    /// What other builds, already admitted, will add to the cache.
    pub(super) building: u64,
}

pub(super) enum BuildAdmission {
    Admitted(Box<Build>),
    /// Unpublished entries to delete before asking again.
    Evicted(Evicted),
    Refused,
}

/// Nothing can select these any more, so they are deleted without the gate.
#[derive(Default)]
pub(super) struct Evicted {
    contents: Vec<PathBuf>,
    pub(super) spares: Vec<super::spares::Withdrawn>,
}

impl Evicted {
    pub(super) fn is_empty(&self) -> bool {
        self.contents.is_empty() && self.spares.is_empty()
    }
}

/// Why a cached base may make way for another one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Eviction {
    /// No current project uses it.
    Obsolete,
    /// Its projects started longer ago; the lowest order leaves first.
    LessUsed(u64),
}

/// The entries to remove, obsolete ones first and then those of the least used
/// projects. Entries arrive least recently used first, which settles ties.
/// The cache budget counts recorded sizes, so eviction always restores it. A
/// deleted base frees less space than recorded while clones share its blocks:
/// only an obsolete one, which costs nothing to lose, goes for `missing` bytes.
fn select_evictions(
    mut candidates: Vec<(Eviction, CacheEntry)>,
    excess: u64,
    missing: u64,
) -> Option<Vec<String>> {
    candidates.sort_by_key(|(eviction, _)| *eviction);
    let mut needed = if missing > 0 { missing } else { excess };
    let mut evicted = Vec::new();
    for (eviction, entry) in candidates {
        if needed == 0 || (missing > 0 && eviction != Eviction::Obsolete) {
            break;
        }
        needed = needed.saturating_sub(if missing > 0 {
            entry.reclaimable
        } else {
            entry.bytes
        });
        evicted.push(entry.name);
    }
    (needed == 0).then_some(evicted)
}

struct CacheEntry {
    name: String,
    ready: Option<Ready>,
    bytes: u64,
    reclaimable: u64,
}

impl Ready {
    pub(super) fn projects(&self) -> &[(String, String)] {
        &self.inputs.projects
    }

    pub(super) fn disk_mib(&self) -> u64 {
        self.inputs.disk_mib
    }

    pub(super) fn allocated_for_clone(&self, reflink: bool) -> u64 {
        if reflink {
            self.reflink_bytes.unwrap_or(self.metadata_bytes)
        } else {
            self.metadata_bytes
        }
    }
}

fn valid_key(name: &str) -> bool {
    name.len() == 64
        && name
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
}

/// Contents verified by this controller process, by key and directory identity.
/// Publication counts as verification; a controller restart hashes again.
fn verified() -> &'static Mutex<HashSet<(String, u64, u64)>> {
    static VERIFIED: OnceLock<Mutex<HashSet<(String, u64, u64)>>> = OnceLock::new();
    VERIFIED.get_or_init(Default::default)
}

fn remember_verified(key: &str, contents: &std::fs::Metadata) {
    verified()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert((key.to_owned(), contents.dev(), contents.ino()));
}

fn forget_verified(key: &str) {
    verified()
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .retain(|(verified, _, _)| verified != key);
}

/// Record the digest that a controller without `contents_digest` published.
#[cfg(test)]
pub(super) fn record_earlier_digest(bases: &Bases, key: &str) {
    let digest = base_signature(&bases.contents(key)).unwrap();
    std::fs::write(bases.root().join(key).join("contents.digest"), digest).unwrap();
}

#[cfg(test)]
pub(crate) fn forget_verification(key: &str) {
    forget_verified(key);
}

/// Probe once per pool and controller process. A probe that could not run is
/// never fatal, since copying is always correct, and is repeated next time.
pub(crate) fn reflink_supported(pool: &Path) -> bool {
    let probed = probed_pools();
    if let Some(supported) = probed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get(pool)
    {
        return *supported;
    }

    let Ok(supported) = probe_reflink(pool) else {
        return false;
    };
    probed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(pool.to_owned(), supported);
    supported
}

/// Take the paths of a pool with shared blocks on any filesystem. Fixtures that
/// never clone use it, so that no test silently depends on its directory.
#[cfg(test)]
pub(super) async fn assume_reflink(bases: &Bases) {
    let pool = bases.pool();
    private_dir(&pool).await.unwrap();
    probed_pools().lock().unwrap().insert(pool, true);
}

fn probed_pools() -> &'static Mutex<HashMap<PathBuf, bool>> {
    static PROBED: OnceLock<Mutex<HashMap<PathBuf, bool>>> = OnceLock::new();
    PROBED.get_or_init(Default::default)
}

fn probe_reflink(pool: &Path) -> std::io::Result<bool> {
    use std::{io::Write, os::fd::AsRawFd};
    let name = format!("{PROBE_PREFIX}{}", crate::config::id());
    let (source, target) = (
        pool.join(format!("{name}.source")),
        pool.join(format!("{name}.target")),
    );
    let result = (|| {
        // FICLONE needs a readable source and a writable target.
        let mut original = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&source)?;
        original.write_all(&[0x5a; 4096])?;
        let clone = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&target)?;
        Ok(unsafe { libc::ioctl(clone.as_raw_fd(), libc::FICLONE, original.as_raw_fd()) } == 0)
    })();
    for path in [&source, &target] {
        if let Err(error) = std::fs::remove_file(path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(error);
        }
    }
    result
}

impl Bases {
    pub fn eligible(archives: &[Archive], disk_mib: u64) -> bool {
        !archives.is_empty() && archives.len() <= 64 && (128..=1_048_576).contains(&disk_mib)
    }

    pub fn key(&self, archives: &[Archive], disk_mib: u64) -> Result<String> {
        Inputs::new(archives, disk_mib, self.identity)?.key()
    }

    fn root(&self) -> PathBuf {
        self.state.join("native-bases")
    }

    fn pool(&self) -> PathBuf {
        workspace::data_root(&self.state).join(POOL_DIRECTORY)
    }

    pub(crate) fn contents(&self, key: &str) -> PathBuf {
        self.pool().join(key)
    }

    pub(super) fn pin(&self, key: &str) -> PathBuf {
        self.root().join(key).join("pin")
    }

    pub(super) async fn reflink_enabled(&self) -> Result<bool> {
        // The first start of a node asks before any base was built.
        let pool = self.pool();
        private_dir(&pool).await?;
        tokio::task::spawn_blocking(move || reflink_supported(&pool))
            .await
            .map_err(Error::internal)
    }

    /// `pinned` is a base this plan already selected; a replay must keep it.
    async fn stored(
        &self,
        archives: &[Archive],
        disk_mib: u64,
        pinned: Option<&str>,
    ) -> Result<Option<(PathBuf, std::fs::Metadata, Ready)>> {
        for size in base_sizes(disk_mib) {
            let stored = self.stored_exact(archives, size).await?;

            // After any spare claim quota::prepare applies the actual byte and
            // inode grant, so only the full copy has to fit.
            let usable = stored.filter(|(_, _, ready)| {
                (size == disk_mib || ready.metadata_bytes <= disk_mib * disk::MIB)
                    && pinned.is_none_or(|key| key == ready.key)
            });
            if usable.is_some() {
                return Ok(usable);
            }
        }
        Ok(None)
    }

    async fn stored_exact(
        &self,
        archives: &[Archive],
        disk_mib: u64,
    ) -> Result<Option<(PathBuf, std::fs::Metadata, Ready)>> {
        if !Self::eligible(archives, disk_mib) {
            return Ok(None);
        }
        let inputs = Inputs::new(archives, disk_mib, self.identity)?;
        let key = inputs.key()?;
        let root = self.root().join(&key);
        let bytes = match tokio::fs::read(root.join("ready.json")).await {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let Ok(ready) = serde_json::from_slice::<Ready>(&bytes) else {
            return Ok(None);
        };
        // A published record and its contents are separate renames. Either
        // half alone, or contents from another build, is never a base.
        let contents = match tokio::fs::symlink_metadata(self.contents(&key)).await {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => metadata,
            Ok(_) => return Ok(None),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if ready.key != key
            || ready.inputs != inputs
            || ready.metadata_bytes < CLONE_RESERVE
            || ready.metadata_bytes > MAX_BASE_BYTES
            || ready
                .reflink_bytes
                .is_some_and(|bytes| !(CLONE_RESERVE..=MAX_BASE_BYTES).contains(&bytes))
            || ready.contents_inode != contents.ino()
            || !root.join("pin").is_file()
            || !root.join("contents.digest").is_file()
        {
            return Ok(None);
        }
        Ok(Some((root, contents, ready)))
    }

    /// Hashes a base once per controller process. Later lookups trust the
    /// sealed root-only tree after checking its records and directory identity.
    pub(super) fn claimable_spare(&self, run: &str, key: &str) -> Result<bool> {
        let format = storage::environment::directory(&self.state, run)?;
        if let Some(pending) = initializing_base(&format)? {
            if pending.key != key {
                return Ok(false);
            }
            self.verify_initializing_pin(&format, &pending, key)?;
        } else if workspace::workload(&self.state, run)?.try_exists()? {
            return Ok(false);
        }
        super::spares::claimable(&self.state, run, key)
    }

    fn verify_initializing_pin(
        &self,
        directory: &Path,
        pending: &InitializingBase,
        key: &str,
    ) -> Result<()> {
        if pending.key != key {
            return Err(Error::conflict(
                "Prepared native base initialization inputs changed.",
            ));
        }
        let original = std::fs::metadata(self.root().join(key).join("pin"))?;
        let held = std::fs::symlink_metadata(directory.join(&pending.name))?;
        if !held.is_file()
            || held.file_type().is_symlink()
            || (original.dev(), original.ino()) != (held.dev(), held.ino())
        {
            return Err(Error::conflict(
                "Prepared native base initialization pin changed.",
            ));
        }
        Ok(())
    }

    pub async fn lookup(&self, archives: &[Archive], disk_mib: u64) -> Result<Option<Ready>> {
        self.lookup_pinned(archives, disk_mib, None).await
    }

    pub(super) async fn lookup_pinned(
        &self,
        archives: &[Archive],
        disk_mib: u64,
        pinned: Option<&str>,
    ) -> Result<Option<Ready>> {
        let Some((root, contents, ready)) = self.stored(archives, disk_mib, pinned).await? else {
            return Ok(None);
        };
        let identity = (ready.key.clone(), contents.dev(), contents.ino());
        if verified()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains(&identity)
        {
            return Ok(Some(ready));
        }

        let (record, source) = (root.clone(), self.contents(&ready.key));
        let verified = tokio::task::spawn_blocking(move || verify_cached_base(&record, &source))
            .await
            .map_err(Error::internal)?;
        match verified {
            Ok(()) => remember_verified(&ready.key, &contents),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => return Ok(None),
            Err(_) => {
                let _ = tokio::fs::remove_file(root.join("ready.json")).await;
                return Ok(None);
            }
        }
        Ok(Some(ready))
    }

    fn recorded(&self, name: &str, control: &Path) -> Option<Ready> {
        std::fs::read(control.join("ready.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Ready>(&bytes).ok())
            .filter(|ready| ready.inputs.format == FORMAT && ready.key == name)
    }

    /// Use the recorded allocation for sealed entries and measure incomplete builds.
    fn entry_bytes(&self, name: &str, control: &Path) -> Result<(u64, u64)> {
        if let Some(ready) = self.recorded(name, control) {
            return Ok((ready.allocated_bytes, ready.allocated_bytes));
        }

        let mut total = workspace::measure(control, true)?;
        let mut reclaimable = reclaimable_bytes(control)?;
        let contents = self.contents(name);
        if valid_key(name) && contents.is_dir() {
            total = total.saturating_add(workspace::measure(&contents, true)?);
            reclaimable = reclaimable.saturating_add(reclaimable_bytes(&contents)?);
        }
        Ok((total, reclaimable))
    }

    /// Sum of recorded cache allocations; it never walks published contents.
    fn cached_bytes(&self) -> Result<u64> {
        let entries = match std::fs::read_dir(self.root()) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
            Err(error) => return Err(error.into()),
        };
        let mut total = 0u64;
        for entry in entries {
            let entry = entry?;
            if !entry.file_type()?.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            total = total.saturating_add(self.entry_bytes(&name, &entry.path())?.0);
        }
        Ok(total)
    }

    async fn remove_entry(&self, name: &str) -> Result<()> {
        if valid_key(name) {
            let spares = super::spares::withdraw_for_base(&self.state, name)?;
            super::spares::delete(&self.state, spares).await?;
        }
        if let Some(contents) = self.unpublish(name).await? {
            remove_tree(&contents).await?;
        }
        Ok(())
    }

    /// Unpublish the control record first: a crash then leaves orphan pool
    /// contents for startup cleanup, never a record naming partial contents.
    async fn unpublish(&self, name: &str) -> Result<Option<PathBuf>> {
        forget_verified(name);
        remove_tree(&self.root().join(name)).await?;
        tokio::fs::File::open(self.root()).await?.sync_all().await?;
        if !valid_key(name) {
            return Ok(None);
        }

        // A private name lets a replacement publish while this tree is deleted.
        let discarded = self
            .pool()
            .join(format!("{BUILD_PREFIX}{}", crate::config::id()));
        match tokio::fs::rename(self.contents(name), &discarded).await {
            Ok(()) => Ok(Some(discarded)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// The cache total and its unpinned entries, least recently used first.
    async fn unpinned_entries(&self) -> Result<(u64, Vec<CacheEntry>)> {
        private_dir(&self.root()).await?;
        let mut entries = tokio::fs::read_dir(self.root()).await?;
        let mut candidates = Vec::new();
        let mut total = 0u64;
        while let Some(entry) = entries.next_entry().await? {
            if !entry.file_type().await?.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let (bytes, reclaimable) = self.entry_bytes(&name, &entry.path())?;
            total = total.saturating_add(bytes);
            let pin = tokio::fs::metadata(entry.path().join("pin")).await;
            if pin.as_ref().is_ok_and(|metadata| metadata.nlink() > 1) {
                continue;
            }
            let recency = pin.ok().and_then(|metadata| metadata.modified().ok());
            candidates.push((
                recency,
                CacheEntry {
                    ready: self.recorded(&name, &entry.path()),
                    name,
                    bytes,
                    reclaimable,
                },
            ));
        }
        candidates.sort_by(|(left, one), (right, other)| {
            left.cmp(right).then_with(|| one.name.cmp(&other.name))
        });
        Ok((
            total,
            candidates.into_iter().map(|(_, entry)| entry).collect(),
        ))
    }

    /// Caller owns storage.lock. Pinned staging attempts make cache admission
    /// and execution atomic with respect to eviction, including across processes.
    pub async fn trim(&self, maximum: u64, needed: u64, keep: Option<&str>) -> Result<u64> {
        let (mut total, candidates) = self.unpinned_entries().await?;
        let mut freed = 0u64;
        for entry in candidates {
            if keep == Some(entry.name.as_str()) {
                continue;
            }
            if freed >= needed && total <= maximum {
                break;
            }
            self.remove_entry(&entry.name).await?;
            total = total.saturating_sub(entry.bytes);
            // Reflinked clones may still share these extents; callers sample
            // the pool again before relying on the space.
            freed = freed.saturating_add(entry.reclaimable);
        }
        Ok(freed)
    }

    /// Caller owns storage.lock. Remove unused bases, and their spares, only when
    /// they can cover all of `needed`. Losing them for an operation that stays
    /// refused would only slow later starts.
    pub(crate) async fn trim_covering(
        &self,
        needed: u64,
        keep: Option<&str>,
        order: impl Fn(&[(String, String)]) -> u64,
    ) -> Result<u64> {
        let mut freed = 0u64;
        for (name, bytes) in self.covering(needed, keep, order).await? {
            self.remove_entry(&name).await?;
            // Clones may still share these extents; callers measure again.
            freed = freed.saturating_add(bytes);
        }
        Ok(freed)
    }

    /// What evicting every unused base except `keep` could free.
    pub(super) async fn unused_bytes(&self, keep: Option<&str>) -> Result<u64> {
        let (_, unused) = self.unpinned_entries().await?;
        Ok(unused
            .iter()
            .filter(|entry| keep != Some(entry.name.as_str()))
            .fold(0, |total, entry| total.saturating_add(entry.reclaimable)))
    }

    /// Unused bases, first in `order` of their projects and then least recently
    /// used, that together record `needed` bytes, or none.
    async fn covering(
        &self,
        needed: u64,
        keep: Option<&str>,
        order: impl Fn(&[(String, String)]) -> u64,
    ) -> Result<Vec<(String, u64)>> {
        let (_, mut unused) = self.unpinned_entries().await?;
        unused.sort_by_key(|entry| {
            let ready = entry.ready.as_ref();
            ready.map_or(0, |ready| order(ready.projects()))
        });
        let mut freed = 0u64;
        let mut selected = Vec::new();
        for entry in unused {
            if freed >= needed {
                break;
            }
            if keep != Some(entry.name.as_str()) {
                freed = freed.saturating_add(entry.reclaimable);
                selected.push((entry.name, entry.reclaimable));
            }
        }
        if freed < needed {
            selected.clear();
        }
        Ok(selected)
    }

    /// Caller owns the storage gate and deletes the result without it.
    pub(super) async fn evict_covering(
        &self,
        needed: u64,
        order: impl Fn(&[(String, String)]) -> u64,
    ) -> Result<Evicted> {
        let selected = self.covering(needed, None, order).await?;
        self.evict(selected.into_iter().map(|(name, _)| name).collect())
            .await
    }

    async fn evict(&self, names: Vec<String>) -> Result<Evicted> {
        let mut evicted = Evicted::default();
        for name in names {
            if valid_key(&name) {
                let spares = super::spares::withdraw_for_base(&self.state, &name)?;
                evicted.spares.extend(spares);
            }
            evicted.contents.extend(self.unpublish(&name).await?);
        }
        Ok(evicted)
    }

    pub(super) async fn can_warm(&self, archives: &[Archive], disk_mib: u64) -> Result<bool> {
        if self.stored(archives, disk_mib, None).await?.is_some() {
            return Ok(true);
        }
        crate::project_archives::available(&self.data, archives).await
    }

    pub(super) async fn begin_build_write(&self) -> Result<crate::file_lock::Guard> {
        #[cfg(test)]
        if matches!(self.build_fixture, BuildFixture::WaitForCancellation(_)) {
            // This fixture checks cancellation and ownership during cleanup.
            // Hold the writer guard without a durable generation update.
            return disk::lock_independent_storage_write(&self.state).await;
        }
        disk::begin_independent_storage_write(&self.state).await
    }

    /// Allocated bytes needed to extract these archives, or none when one was
    /// evicted, the pool lacks inodes, or preparation stopped.
    pub(super) async fn expansion(
        &self,
        archives: &[Archive],
        stop: &CancellationToken,
    ) -> Result<Option<u64>> {
        // Contents are extracted on the data pool they will be cloned within;
        // its geometry, inodes and physical reserve bound the build.
        let pool = self.pool();
        private_dir(&pool).await?;
        let filesystem = workspace::filesystem(&pool)?;
        let unit = filesystem.f_frsize.max(filesystem.f_bsize).max(4096);
        let mut expanded = 0u64;
        for archive in archives {
            if stop.is_cancelled() {
                return Ok(None);
            }
            match crate::project_archives::cached_allocation(&self.data, archive, unit, stop).await
            {
                Ok(bytes) => expanded = expanded.saturating_add(bytes),
                // A cold archive can be evicted after the worker's readiness check.
                Err(error) if error.is_not_found() => return Ok(None),
                Err(error) => return Err(error),
            }
        }

        // Shared extracted caches may not exhaust the data pool's inodes.
        // Allocation rounded per entry is a conservative upper bound on
        // required inodes, including zero-length archive entries.
        let enough_inodes = expanded.div_ceil(unit) < filesystem.f_favail.saturating_sub(1024);
        Ok(enough_inodes.then_some(expanded))
    }

    /// Whether a base of this expanded size fits a grant once copied in full.
    pub(super) fn serves(&self, expanded: u64, disk_mib: u64) -> bool {
        expanded.saturating_add(CLONE_RESERVE) <= disk_mib.saturating_mul(disk::MIB)
    }

    /// Caller owns the storage gate and sampled `space` under it. Only bases
    /// accepted by `evictable` make way for this one.
    pub(super) async fn admit_build(
        &self,
        archives: &[Archive],
        disk_mib: u64,
        expanded: u64,
        space: Space,
        evictable: impl Fn(&Ready) -> Option<Eviction>,
    ) -> Result<BuildAdmission> {
        let inputs = Inputs::new(archives, disk_mib, self.identity)?;
        let key = inputs.key()?;
        if tokio::fs::metadata(self.root().join(&key).join("pin"))
            .await
            .is_ok_and(|pin| pin.nlink() > 1)
        {
            return Ok(BuildAdmission::Refused);
        }

        // Archive inputs and extracted directory templates coexist while building.
        // Include per-entry allocation, not only sum(st_size).
        let required = expanded.saturating_add(CLONE_RESERVE);
        let budget = cache_limit(space.limit);
        if required > budget {
            return Ok(BuildAdmission::Refused);
        }

        let (total, candidates) = self.unpinned_entries().await?;
        let committed = total.saturating_add(space.building);
        let excess = committed.saturating_add(required).saturating_sub(budget);
        let missing = required.saturating_sub(space.room);
        if excess > 0 || missing > 0 {
            let candidates = candidates.into_iter().filter_map(|entry| {
                let eviction = match &entry.ready {
                    Some(ready) if entry.name != key => evictable(ready)?,
                    _ => Eviction::Obsolete,
                };
                Some((eviction, entry))
            });
            let Some(evicted) = select_evictions(candidates.collect(), excess, missing) else {
                return Ok(BuildAdmission::Refused);
            };
            return self.evict(evicted).await.map(BuildAdmission::Evicted);
        }

        // Interrupted, unclaimed control records use the existing environment
        // recovery namespace; build contents use a private pool prefix that
        // startup removes. Both contain only disposable cache material.
        let pool = self.pool();
        private_dir(&pool).await?;
        private_dir(&self.state.join("environments")).await?;
        let id = crate::config::id();
        let writing = self.begin_build_write().await?;
        let reservation = disk::Preparation::reserve_on(&self.state, &id, required, &pool).await?;
        Ok(BuildAdmission::Admitted(Box::new(Build {
            control: self.state.join("environments").join(&id),
            contents: pool.join(format!("{BUILD_PREFIX}{id}")),
            reservation,
            key,
            inputs,
            limit: space.limit,
            required,
            urgency: Arc::default(),
            _writing: writing,
        })))
    }

    /// Extract, hash and seal without the storage gate. The caller settles the build
    /// with `publish_build` or `abandon_build`, including after an error.
    pub(super) async fn fill_build(
        &self,
        build: &Build,
        archives: &[Archive],
        policy: &storage::policy::Policy,
        stop: &CancellationToken,
    ) -> Result<Option<Ready>> {
        private_dir(&build.control).await?;
        private_dir(&build.contents).await?;
        let digest = self.build(build, archives, policy, stop).await?;
        if stop.is_cancelled() {
            return Ok(None);
        }
        let measured = build.contents.clone();
        let reflink = self.reflink_enabled().await?;
        let urgency = build.urgency.clone();
        let (allocated_bytes, footprint, reflink_bytes) = tokio::task::spawn_blocking(move || {
            urgency.advance();
            // Each walks the finished tree; none depends on another.
            std::thread::scope(|scope| {
                let allocated = scope.spawn(|| workspace::measure(&measured, true));
                let footprint = scope.spawn(|| clone_footprint(&measured));
                let shared = scope.spawn(|| {
                    reflink
                        .then(|| reflink_footprint(&measured).ok())
                        .flatten()
                        .filter(|bytes| *bytes <= MAX_BASE_BYTES)
                });
                Ok::<_, Error>((joined(allocated)??, joined(footprint)??, joined(shared)?))
            })
        })
        .await
        .map_err(Error::internal)??;
        let metadata_bytes = footprint.saturating_add(CLONE_RESERVE);
        if metadata_bytes > cache_limit(build.limit) {
            return Ok(None);
        }

        let ready = Ready {
            key: build.key.clone(),
            metadata_bytes,
            reflink_bytes,
            allocated_bytes,
            contents_inode: tokio::fs::symlink_metadata(&build.contents).await?.ino(),
            inputs: build.inputs.clone(),
        };
        self.seal(&build.control, &ready, &digest).await?;

        #[cfg(test)]
        if let BuildFixture::HoldPublication([entered, proceed]) = &self.build_fixture {
            entered.notify_one();
            proceed.notified().await;
        }
        Ok(Some(ready))
    }

    /// Caller owns the storage gate again. The cache may have changed since
    /// admission, so its budget and the node's usage are checked once more.
    pub(super) async fn publish_build(&self, build: &Build, ready: &Ready) -> Result<bool> {
        let used = disk::actual_used(&self.data, &self.state).await?;
        if self.cached_bytes()?.saturating_add(ready.allocated_bytes) > cache_limit(build.limit)
            || used > build.limit
        {
            return Ok(false);
        }
        self.expose(&build.control, &build.contents, ready).await?;
        Ok(true)
    }

    /// Remove whatever publication did not move, then release the reservation.
    /// Startup deletes what cannot be removed now; its blocks count as used.
    pub(super) async fn abandon_build(&self, build: Box<Build>) -> Result<()> {
        let control = remove_tree(&build.control).await;
        let contents = remove_tree(&build.contents).await;
        drop(build);
        control.and(contents)
    }

    pub(super) async fn delete_evicted(&self, evicted: Evicted) -> Result<()> {
        let mut deleted = super::spares::delete(&self.state, evicted.spares).await;
        for tree in evicted.contents {
            let removed = remove_tree(&tree).await;
            deleted = deleted.and(removed);
        }
        deleted
    }

    /// One complete preparation, without the background queue around it.
    #[cfg(test)]
    pub async fn warm(
        &self,
        archives: &[Archive],
        disk_mib: u64,
        limit: u64,
        policy: &storage::policy::Policy,
        stop: &CancellationToken,
    ) -> Result<()> {
        if self.stored_exact(archives, disk_mib).await?.is_some() {
            return Ok(());
        }
        let Some(expanded) = self.expansion(archives, stop).await? else {
            return Ok(());
        };
        loop {
            let used = disk::used(&self.data, &self.state).await?;
            let room = disk::available(limit, used).min(disk::data_pool_headroom(
                &self.state,
                policy,
                None,
            )?);
            let build = match self
                .admit_build(
                    archives,
                    disk_mib,
                    expanded,
                    Space {
                        limit,
                        room,
                        building: 0,
                    },
                    |_| Some(Eviction::Obsolete),
                )
                .await?
            {
                BuildAdmission::Admitted(build) => build,
                BuildAdmission::Evicted(evicted) => {
                    self.delete_evicted(evicted).await?;
                    continue;
                }
                BuildAdmission::Refused => return Ok(()),
            };
            let result = match self.fill_build(&build, archives, policy, stop).await {
                Ok(Some(ready)) => self.publish_build(&build, &ready).await.map(|_| ()),
                Ok(None) => Ok(()),
                Err(error) => Err(error),
            };
            self.abandon_build(build).await?;
            return result;
        }
    }

    /// Seal every lookup input while still private. A lookup may run without
    /// storage.lock and must never invalidate a half-published candidate.
    async fn seal(&self, control: &Path, ready: &Ready, digest: &str) -> Result<()> {
        atomic_write(&control.join("pin"), b"").await?;
        atomic_write(&control.join("contents.digest"), digest.as_bytes()).await?;
        atomic_write(&control.join("ready.json"), &serde_json::to_vec(ready)?).await
    }

    async fn expose(&self, control: &Path, contents: &Path, ready: &Ready) -> Result<()> {
        private_dir(&self.root()).await?;
        if self.root().join(&ready.key).exists() || self.contents(&ready.key).exists() {
            self.remove_entry(&ready.key).await?;
        }

        // Contents first: until the record is renamed they are an orphan that
        // startup removes. The record then publishes both in one rename.
        let target = self.contents(&ready.key);
        tokio::fs::rename(contents, &target).await?;
        tokio::fs::File::open(self.pool()).await?.sync_all().await?;
        if let Err(error) = tokio::fs::rename(control, self.root().join(&ready.key)).await {
            remove_tree(&target).await?;
            return Err(error.into());
        }
        tokio::fs::File::open(self.root()).await?.sync_all().await?;
        remember_verified(&ready.key, &tokio::fs::symlink_metadata(&target).await?);
        Ok(())
    }

    async fn build(
        &self,
        build: &Build,
        archives: &[Archive],
        policy: &storage::policy::Policy,
        stop: &CancellationToken,
    ) -> Result<String> {
        #[cfg(test)]
        if let BuildFixture::WaitForCancellation(entered) = &self.build_fixture {
            entered.notify_one();
            stop.cancelled().await;
            return Err(Error::unavailable("Native base preparation stopped."));
        }
        #[cfg(test)]
        if let BuildFixture::HoldExtraction([entered, proceed]) = &self.build_fixture {
            entered.notify_one();
            tokio::select! {
                () = stop.cancelled() => {}
                () = proceed.notified() => {}
            }
        }
        let contents = build.contents.as_path();
        let pool = workspace::data_root(&self.state);
        let writeback = tokio::fs::File::open(contents).await?.into_std().await;
        let filesystem = workspace::filesystem(&pool)?;
        let unit = filesystem.f_frsize.max(filesystem.f_bsize).max(4096);
        let admission = std::sync::Arc::new(super::ingress::SharedAdmission::new(
            &self.data,
            &self.state,
            contents,
            &pool,
            build.limit,
            policy,
            &build.reservation,
        )?);
        admission.admit(unit.saturating_add(1024))?;
        for name in ["home", "output", "workspaces"] {
            admission.admit(unit.saturating_add(1024))?;
            private_dir(&contents.join(name)).await?;
        }
        for archive in archives {
            let admission = admission.clone();
            crate::project_archives::extract_cached_checked(
                &self.data,
                archive,
                &contents.join("workspaces").join(&archive.project_id),
                stop,
                unit,
                move |bytes| admission.admit(bytes),
                build.urgency.clone(),
            )
            .await?;
        }
        admission.admit(unit.saturating_add(1024))?;
        atomic_write(&contents.join(".cairn-seed-complete"), b"native-base-v1").await?;
        let (uid, gid) = (build.inputs.uid, build.inputs.gid);
        workspace::own_tree_with_stop(contents, uid, gid, stop, &*build.urgency)?;
        admission.admit(0)?;

        // The tree is final. Hash it while the pool writes it out.
        let (sealed, urgency) = (contents.to_owned(), build.urgency.clone());
        let hashing = stop.clone();
        let digest =
            tokio::task::spawn_blocking(move || contents_digest(&sealed, &*urgency, &hashing));
        let (synced, digest) = tokio::join!(self.flush_build(writeback), digest);
        synced?;
        Ok(digest.map_err(Error::internal)??)
    }

    async fn flush_build(&self, writeback: std::fs::File) -> Result<()> {
        #[cfg(test)]
        if !matches!(self.build_fixture, BuildFixture::Real) {
            // Queue tests exercise publication without flushing unrelated
            // writers on the filesystem shared by all test directories.
            tokio::fs::File::from_std(writeback).sync_all().await?;
            if matches!(self.build_fixture, BuildFixture::FailFlush) {
                return Err(std::io::Error::from_raw_os_error(libc::EIO).into());
            }
            return Ok(());
        }
        super::directory::sync_opened(writeback).await?;

        Ok(())
    }

    #[cfg(test)]
    pub async fn initialize(&self, plan: &Value, stop: &CancellationToken) -> Result<bool> {
        self.initialize_reserved(plan, stop, None, None, false)
            .await
    }

    pub async fn initialize_reserved(
        &self,
        plan: &Value,
        stop: &CancellationToken,
        reservation: Option<&disk::Preparation>,
        pool_owner: Option<disk::StorageGuard>,
        require_spare: bool,
    ) -> Result<bool> {
        let run = text(plan, "runId");
        let directory = environment::directory(&self.state, run)?;
        let root = workspace::directory(&self.state, run)?;
        let pending = initializing_base(&directory)?;
        if directory.join("directory.json").exists() {
            if let Some(pending) = pending {
                let lease =
                    environment::lock(&self.state, run, super::directory::DISK_BUSY).await?;
                let record: Value = serde_json::from_slice(
                    &tokio::fs::read(lease.directory.join("directory.json")).await?,
                )?;
                let expected = super::directory::format(plan);
                if ["backend", "storage", "os", "arch"]
                    .iter()
                    .any(|key| record[*key] != expected[*key])
                {
                    return Err(Error::conflict(
                        "Prepared native directory platform changed.",
                    ));
                }
                super::directory::require_retained_tree(&workspace::workload(&self.state, run)?)?;
                super::spares::finish(&root).await?;
                finish_initializing_base(
                    &lease.directory,
                    &self.data.join("runs").join(run),
                    &pending,
                )
                .await?;
                release_pin(&self.data.join("runs").join(run), text(plan, "id")).await?;
            }
            return Ok(false);
        }
        if root.join("initialized").exists() || root.join("data").exists() {
            if pending.is_some() {
                return Err(Error::conflict(
                    "Prepared native initialization conflicts with retained storage.",
                ));
            }
            return Ok(false);
        }
        let Some(values) = plan["nativeProjectArchives"].as_array() else {
            if pending.is_some() {
                return Err(Error::conflict(
                    "Prepared native base initialization needs its original inputs.",
                ));
            }
            return Ok(false);
        };
        let archives: Vec<Archive> = values
            .iter()
            .cloned()
            .map(serde_json::from_value)
            .collect::<std::result::Result<_, _>>()?;
        let size = plan["resources"]["diskMiB"]
            .as_u64()
            .ok_or_else(|| Error::bad("Missing native disk size."))?;
        let selected = plan["nativeProjectBase"]
            .as_str()
            .or_else(|| pending.as_ref().map(|pending| pending.key.as_str()));
        let Some(ready) = self.lookup_pinned(&archives, size, selected).await? else {
            if plan.get("nativeProjectBase").is_some() || pending.is_some() {
                return Err(Error::conflict("Pinned native base is unavailable."));
            }
            return Ok(false);
        };
        if stop.is_cancelled() {
            return Err(Error::unavailable("Native base clone stopped."));
        }
        let lease = environment::lock(&self.state, run, super::directory::DISK_BUSY).await?;
        private_dir(&root).await?;
        let workload = workspace::workload(&self.state, run)?;
        let pending = if let Some(pending) = pending {
            for entry in std::fs::read_dir(&lease.directory)? {
                let entry = entry?;
                let name = entry.file_name();
                let atomic = name
                    .to_str()
                    .and_then(|name| name.strip_prefix('.'))
                    .and_then(|name| name.strip_suffix(".tmp"))
                    .is_some_and(|name| crate::validation::uuid(name).is_ok())
                    && entry.file_type()?.is_file();
                if !environment::retained(&name) && name != pending.name.as_str() && !atomic {
                    return Err(Error::conflict(
                        "Unrecognized retained storage beside a prepared native initialization.",
                    ));
                }
            }
            self.verify_initializing_pin(&lease.directory, &pending, &ready.key)?;
            pending
        } else {
            super::directory::require_fresh(&lease.directory, &root, &workload)?;
            let attempt = text(plan, "id");
            crate::validation::uuid(attempt)?;
            let name = format!("{INITIALIZING_BASE}{}.{}.pin", ready.key, attempt);
            // One hard link is both the durable intent and a cache pin. Startup
            // cleanup of attempt staging cannot release this environment's source.
            tokio::fs::hard_link(
                self.root().join(&ready.key).join("pin"),
                lease.directory.join(&name),
            )
            .await?;
            tokio::fs::File::open(&lease.directory)
                .await?
                .sync_all()
                .await?;
            InitializingBase {
                name,
                key: ready.key.clone(),
                attempt: attempt.into(),
            }
        };
        let claimed = super::spares::claim(&self.state, run, &ready.key).await?;
        if require_spare && !claimed {
            return Err(Error::conflict(
                "Reserved native spare is unavailable; retry admission.",
            ));
        }
        // Cache eviction is serialized with publishing the durable hard-link
        // pin. From here on, the pin keeps the source alive and the environment
        // lease and byte reservation cover the clone and its capacity checks.
        drop(pool_owner);
        private_dir(&workload).await?;
        workspace::require_no_mounts(&workload)?;
        super::quota::prepare(&self.state, &workload, size * disk::MIB).await?;
        let data = workload.join("data");
        let staging = workload.join("base.partial");
        let source = self.contents(&ready.key);
        let reflink = self.reflink_enabled().await?;
        let capacity = super::directory::CopyCapacity::new(
            &self.state,
            &workload,
            ready.allocated_for_clone(reflink),
            crate::storage::policy::for_node(&plan["storage"]["policy"])?,
        );
        let capacity = capacity.with_reservation(reservation)?;
        let existing_data = match tokio::fs::symlink_metadata(&data).await {
            Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => true,
            Ok(_) => {
                return Err(Error::conflict(
                    "Prepared native data directory was replaced by an alias.",
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };
        if claimed {
            if !existing_data || !data.join(".cairn-seed-complete").is_file() {
                return Err(Error::conflict(
                    "Claimed native spare is missing its verified seed.",
                ));
            }
        } else if existing_data && std::fs::read_dir(&data)?.next().is_some() {
            // Rename may have completed before the format marker. Verify only;
            // never overwrite retained files while replaying initialization.
            super::directory::verify_copy(&source, &data, stop, &capacity).await?;
            capacity.finish_copy()?;
        } else {
            if staging.exists() {
                tokio::fs::remove_dir_all(&staging).await?;
            }
            private_dir(&staging).await?;
            let capacity = capacity.with_shared_blocks(reflink);
            if let Err(error) =
                super::directory::copy_verified(&source, &staging, stop, &capacity, reflink).await
            {
                // The source pin and initialization intent remain replayable;
                // a settled, failed private copy need not consume scarce space.
                workspace::require_no_mounts(&staging)?;
                tokio::fs::remove_dir_all(&staging).await?;
                tokio::fs::File::open(&workload).await?.sync_all().await?;
                return Err(error);
            }
            tokio::fs::rename(&staging, &data).await?;
            capacity.finish_copy()?;
        }
        tokio::fs::File::open(&workload).await?.sync_all().await?;
        atomic_write(
            &root.join("file-owner.json"),
            &serde_json::to_vec(&json!({
                "uid": ready.inputs.uid, "gid": ready.inputs.gid
            }))?,
        )
        .await?;
        super::directory::publish_format(&lease.directory, &root, plan, size * disk::MIB).await?;
        super::spares::finish(&root).await?;
        finish_initializing_base(
            &lease.directory,
            &self.data.join("runs").join(run),
            &pending,
        )
        .await?;
        release_pin(&self.data.join("runs").join(run), text(plan, "id")).await?;
        Ok(true)
    }
}

fn reflink_footprint(root: &Path) -> std::io::Result<u64> {
    use std::os::{fd::AsRawFd, unix::fs::OpenOptionsExt};

    const FS_IOC_FIEMAP: libc::c_ulong = 0xc020_660b;

    // Asking FIEMAP for zero records returns the extent count without reading
    // file data. Files are already synced and the template is unpublished.
    #[repr(C)]
    struct Fiemap {
        start: u64,
        length: u64,
        flags: u32,
        mapped: u32,
        count: u32,
        reserved: u32,
    }

    let mut pending = vec![root.to_owned()];
    let mut estimate = CLONE_RESERVE;
    while let Some(path) = pending.pop() {
        let metadata = std::fs::symlink_metadata(&path)?;
        // Inode, directory entry and project allocation metadata. Account
        // separately for refcount and extent-btree work in regular files.
        estimate = estimate.saturating_add(4096);
        if metadata.is_dir() {
            for entry in std::fs::read_dir(path)? {
                pending.push(entry?.path());
            }
        } else if metadata.is_file() && metadata.len() > 0 {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(path)?;
            let mut map = Fiemap {
                start: 0,
                length: u64::MAX,
                flags: 0,
                mapped: 0,
                count: 0,
                reserved: 0,
            };
            if unsafe { libc::ioctl(file.as_raw_fd(), FS_IOC_FIEMAP, &mut map) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            estimate = estimate.saturating_add(u64::from(map.mapped).saturating_mul(4096));
        }
    }
    Ok(estimate)
}

const INITIALIZING_BASE: &str = "native-base-initializing-v1.";

struct InitializingBase {
    name: String,
    key: String,
    attempt: String,
}

fn initializing_base(directory: &Path) -> Result<Option<InitializingBase>> {
    let entries = match std::fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut pending = None;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(value) = name.strip_prefix(INITIALIZING_BASE) else {
            continue;
        };
        let Some((key, attempt)) = value
            .strip_suffix(".pin")
            .and_then(|value| value.split_once('.'))
        else {
            return Err(Error::conflict(
                "Invalid prepared native initialization intent.",
            ));
        };
        if key.len() != 64
            || !key
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
            || crate::validation::uuid(attempt).is_err()
            || !entry.file_type()?.is_file()
            || pending.is_some()
        {
            return Err(Error::conflict(
                "Ambiguous prepared native initialization intent.",
            ));
        }
        pending = Some(InitializingBase {
            key: key.into(),
            attempt: attempt.into(),
            name,
        });
    }
    Ok(pending)
}

pub(in crate::native) fn has_initializing_base(directory: &Path) -> Result<bool> {
    Ok(initializing_base(directory)?.is_some())
}

async fn finish_initializing_base(
    directory: &Path,
    stage: &Path,
    pending: &InitializingBase,
) -> Result<()> {
    // Keep the durable intent until the old staging pin has been settled too.
    // A failed cleanup must retain its retry identity after format publication.
    release_pin(stage, &pending.attempt).await?;
    match tokio::fs::File::open(stage).await {
        Ok(stage) => stage.sync_all().await?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    tokio::fs::remove_file(directory.join(&pending.name)).await?;
    tokio::fs::File::open(directory).await?.sync_all().await?;
    Ok(())
}

/// Admission concerns a private copy on ext4, not compressed blocks in the
/// controller filesystem. Keep a conservative per-entry/logical allocation bound.
pub(super) fn clone_footprint(root: &Path) -> std::io::Result<u64> {
    let mut pending = vec![root.to_owned()];
    let mut bytes = 0_u64;
    while let Some(path) = pending.pop() {
        let metadata = std::fs::symlink_metadata(&path)?;
        let required = if metadata.is_file() {
            metadata.len().div_ceil(4096).saturating_mul(4096).max(4096)
        } else {
            4096
        };
        bytes = bytes.saturating_add(required.max(metadata.blocks().saturating_mul(512)));
        if metadata.is_dir() {
            for entry in std::fs::read_dir(path)? {
                pending.push(entry?.path());
            }
        }
    }
    Ok(bytes)
}

fn joined<T>(thread: std::thread::ScopedJoinHandle<'_, T>) -> Result<T> {
    thread
        .join()
        .map_err(|_| Error::internal("Native base measurement panicked."))
}

const DIGEST_VERSION: &str = "v2:";
const DIGEST_STEP: u64 = 4 * 1024 * 1024;

/// One hash per file, so that several threads can read a large base, combined
/// with every name and attribute in path order.
pub(super) fn contents_digest(
    root: &Path,
    pace: &dyn Pace,
    stop: &CancellationToken,
) -> std::io::Result<String> {
    use std::os::unix::fs::OpenOptionsExt;

    let mut entries = Vec::new();
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        let metadata = std::fs::symlink_metadata(&path)?;
        if metadata.is_dir() {
            pace.advance();
            for entry in std::fs::read_dir(&path)? {
                pending.push(entry?.path());
            }
        }
        entries.push((path, metadata));
    }
    entries.sort_by(|(left, _), (right, _)| left.cmp(right));

    // Large files first, so that none starts last and is read alone.
    let mut files: Vec<_> = (0..entries.len())
        .filter(|index| entries[*index].1.is_file())
        .collect();
    files.sort_by_key(|index| std::cmp::Reverse(entries[*index].1.len()));
    let hashes: Vec<OnceLock<blake3::Hash>> = entries.iter().map(|_| OnceLock::new()).collect();
    crate::parallel::for_each(
        files.len(),
        pace,
        || (),
        |(), position| {
            let index = files[position];
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(&entries[index].0)?;
            let mut hash = blake3::Hasher::new();
            loop {
                if stop.is_cancelled() {
                    return Err(std::io::Error::other("Native base digest stopped."));
                }
                let hashed = hash.count();
                hash.update_reader((&file).take(DIGEST_STEP))?;
                if hash.count() - hashed < DIGEST_STEP {
                    break;
                }
                pace.advance();
            }
            let _ = hashes[index].set(hash.finalize());
            Ok::<_, std::io::Error>(())
        },
    )?;

    let mut digest = blake3::Hasher::new();
    let mut field = |bytes: &[u8]| {
        digest.update(&(bytes.len() as u64).to_le_bytes());
        digest.update(bytes);
    };
    for ((path, metadata), hash) in entries.iter().zip(&hashes) {
        let relative = path.strip_prefix(root).map_err(std::io::Error::other)?;
        field(relative.as_os_str().as_encoded_bytes());
        for value in [metadata.mode(), metadata.uid(), metadata.gid()] {
            field(&value.to_le_bytes());
        }
        if let Some(hash) = hash.get() {
            field(hash.as_bytes());
        } else if metadata.file_type().is_symlink() {
            field(std::fs::read_link(path)?.as_os_str().as_encoded_bytes());
        } else if !metadata.is_dir() {
            return Err(std::io::Error::other("Unsupported native base entry."));
        }
    }
    Ok(format!("{DIGEST_VERSION}{}", digest.finalize().to_hex()))
}

/// Digest of bases that an earlier controller published.
fn base_signature(root: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut pending = vec![root.to_owned()];
    let mut hash = blake3::Hasher::new();
    while let Some(path) = pending.pop() {
        let metadata = std::fs::symlink_metadata(&path)?;
        let relative = path.strip_prefix(root).map_err(std::io::Error::other)?;
        hash.update(relative.as_os_str().as_encoded_bytes());
        for value in [
            metadata.mode() as u64,
            metadata.uid() as u64,
            metadata.gid() as u64,
        ] {
            hash.update(&value.to_le_bytes());
        }
        if metadata.is_dir() {
            let mut entries = std::fs::read_dir(&path)?
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<std::io::Result<Vec<_>>>()?;
            entries.sort();
            pending.extend(entries.into_iter().rev());
        } else if metadata.is_file() {
            let mut file = std::fs::File::open(&path)?;
            let mut buffer = vec![0; 131072];
            loop {
                let length = file.read(&mut buffer)?;
                if length == 0 {
                    break;
                }
                hash.update(&buffer[..length]);
            }
        } else if metadata.file_type().is_symlink() {
            hash.update(std::fs::read_link(&path)?.as_os_str().as_encoded_bytes());
        } else {
            return Err(std::io::Error::other("Unsupported native base entry."));
        }
    }
    Ok(hash.finalize().to_hex().to_string())
}

fn verify_cached_base(control: &Path, contents: &Path) -> std::io::Result<()> {
    let recorded = std::fs::read_to_string(control.join("contents.digest"))?;
    let current = if recorded.starts_with(DIGEST_VERSION) {
        contents_digest(contents, &Foreground, &CancellationToken::new())?
    } else {
        base_signature(contents)?
    };
    if recorded != current {
        return Err(std::io::Error::other("Native base contents changed."));
    }
    Ok(())
}

async fn remove_tree(path: &Path) -> Result<()> {
    match tokio::fs::remove_dir_all(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Startup calls this after `recover_pins`, before admitting any plan, so a
/// pin's link count reflects only durable environment intents. No connector
/// can pin a base it has not looked up from this controller, and the warmer is
/// not running yet.
pub(crate) async fn recover_cache(state: &Path) -> Result<()> {
    let bases = Bases {
        data: PathBuf::new(),
        state: state.to_owned(),
        identity: (0, 0),
        #[cfg(test)]
        build_fixture: BuildFixture::Real,
    };
    let mut records = HashSet::new();
    let mut entries = match tokio::fs::read_dir(bases.root()).await {
        Ok(entries) => Some(entries),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    while let Some(entry) = match &mut entries {
        Some(entries) => entries.next_entry().await?,
        None => None,
    } {
        if !entry.file_type().await?.is_dir() {
            continue;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let control = entry.path();
        let pinned = tokio::fs::metadata(control.join("pin"))
            .await
            .is_ok_and(|metadata| metadata.nlink() > 1);
        if pinned {
            records.insert(name);
            continue;
        }
        let ready = tokio::fs::read(control.join("ready.json"))
            .await
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Ready>(&bytes).ok());
        let contents = tokio::fs::symlink_metadata(bases.contents(&name))
            .await
            .ok();
        if let Some(ready) = ready {
            if ready.inputs.format != FORMAT {
                continue;
            }
            if valid_key(&name)
                && ready.key == name
                && contents.as_ref().is_some_and(|contents| {
                    contents.is_dir()
                        && !contents.file_type().is_symlink()
                        && contents.ino() == ready.contents_inode
                })
            {
                records.insert(name);
                continue;
            }
        }
        bases.remove_entry(&name).await?;
    }

    let mut entries = match tokio::fs::read_dir(bases.pool()).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let mut removed = false;
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name().to_string_lossy().into_owned();
        let interrupted = name.starts_with(BUILD_PREFIX) || name.starts_with(PROBE_PREFIX);
        let orphan = valid_key(&name) && !records.contains(&name);
        if !interrupted && !orphan {
            continue;
        }
        if entry.file_type().await?.is_dir() {
            tokio::fs::remove_dir_all(entry.path()).await?;
        } else {
            tokio::fs::remove_file(entry.path()).await?;
        }
        removed = true;
    }
    if removed {
        tokio::fs::File::open(bases.pool())
            .await?
            .sync_all()
            .await?;
    }
    Ok(())
}

pub(super) fn reclaimable_bytes(root: &Path) -> Result<u64> {
    let mut pending = vec![root.to_owned()];
    let mut total = 0u64;
    let mut seen = std::collections::HashSet::new();
    while let Some(path) = pending.pop() {
        let metadata = std::fs::symlink_metadata(&path)?;
        if metadata.is_dir() {
            for entry in std::fs::read_dir(path)? {
                pending.push(entry?.path());
            }
        } else if metadata.is_file()
            && metadata.nlink() == 1
            && seen.insert((metadata.dev(), metadata.ino()))
        {
            total = total.saturating_add(metadata.blocks().saturating_mul(512));
        }
    }
    Ok(total)
}

pub(crate) fn touch_pin(path: &Path) {
    if let Ok(file) = std::fs::File::open(path) {
        let _ = file.set_modified(std::time::SystemTime::now());
    }
}

pub(crate) fn pin_path(root: &Path, attempt: &str) -> Result<PathBuf> {
    crate::validation::uuid(attempt)?;
    Ok(root.join(format!("native-base-{attempt}.pin")))
}

pub(crate) struct PendingPin {
    path: PathBuf,
    keep: bool,
}

impl PendingPin {
    pub fn new(root: &Path, attempt: &str) -> Result<Self> {
        Ok(Self {
            path: pin_path(root, attempt)?,
            keep: false,
        })
    }

    pub fn keep(&mut self) {
        self.keep = true;
    }
}

impl Drop for PendingPin {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

pub(crate) async fn release_pin(root: &Path, attempt: &str) -> Result<()> {
    match tokio::fs::remove_file(pin_path(root, attempt)?).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Startup calls this after fencing old attempts and before admitting any new
/// plans. The next connector preparation regenerates the required attempt pin.
pub(crate) async fn recover_pins(data: &Path) -> Result<()> {
    let mut runs = match tokio::fs::read_dir(data.join("runs")).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    while let Some(run) = runs.next_entry().await? {
        if !run.file_type().await?.is_dir() {
            continue;
        }
        let mut files = tokio::fs::read_dir(run.path()).await?;
        while let Some(file) = files.next_entry().await? {
            let name = file.file_name().to_string_lossy().into_owned();
            if let Some(attempt) = name
                .strip_prefix("native-base-")
                .and_then(|name| name.strip_suffix(".pin"))
                && crate::validation::uuid(attempt).is_ok()
            {
                tokio::fs::remove_file(file.path()).await?;
            }
        }
    }
    Ok(())
}

pub(crate) async fn release_attempt(data: &Path, attempt: &str) -> Result<()> {
    crate::validation::uuid(attempt)?;
    let file = data.join("runner-plans").join(format!("{attempt}.json"));
    let plan: Value = match tokio::fs::read(file).await {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let run = text(&plan, "runId");
    crate::validation::uuid(run)?;
    release_pin(&data.join("runs").join(run), attempt).await
}

pub(crate) async fn request(operation: &str, value: &Value) -> Result<Value> {
    let response = crate::nodes::local_client()?
        .post(format!("http://localhost/native-bases/{operation}"))
        .bearer_auth(
            crate::execution::secret(&crate::nodes::node_data_dir(), "runner-secret").await?,
        )
        .timeout(std::time::Duration::from_secs(5))
        .json(value)
        .send()
        .await
        .map_err(Error::internal)?;
    if !response.status().is_success() {
        return Err(Error::unavailable("Native base cache is unavailable."));
    }
    response.json().await.map_err(Error::internal)
}

#[cfg(test)]
mod payload_size_tests {
    use super::*;

    #[test]
    fn the_base_of_the_least_used_project_leaves_the_cache_first() {
        let entry = |name: &str| CacheEntry {
            name: name.into(),
            ready: None,
            bytes: 10,
            reclaimable: 10,
        };
        // Least recently written first, which says nothing about use.
        let candidates = || {
            vec![
                (Eviction::LessUsed(9), entry("used")),
                (Eviction::LessUsed(1), entry("unused")),
                (Eviction::Obsolete, entry("obsolete")),
            ]
        };
        assert_eq!(
            select_evictions(candidates(), 20, 0).unwrap(),
            ["obsolete", "unused"]
        );
        // Only an obsolete base goes for lack of free space.
        assert_eq!(select_evictions(candidates(), 0, 10).unwrap(), ["obsolete"]);
        assert!(select_evictions(candidates(), 0, 20).is_none());
    }

    #[tokio::test]
    #[ignore = "requires an explicitly disposable XFS project-quota pool"]
    async fn kernel_reflink_admission_excludes_shared_extents_from_physical_reserve() {
        use std::io::Write;

        assert_eq!(
            std::env::var("CAIRN_NATIVE_DISPOSABLE_HOST").as_deref(),
            Ok("1")
        );
        let state = PathBuf::from(std::env::var("CAIRN_NATIVE_QUOTA_TEST_STATE").unwrap());
        let pool = workspace::data_root(&state);
        assert!(super::super::quota::reflink(&std::fs::File::open(&pool).unwrap()).unwrap());
        let source = tempfile::tempdir_in(&pool).unwrap();
        let mut asset = std::fs::File::create(source.path().join("asset")).unwrap();
        let bytes = vec![0x5a; disk::MIB as usize];
        for _ in 0..64 {
            asset.write_all(&bytes).unwrap();
        }
        asset.sync_all().unwrap();
        drop(asset);

        let run = crate::config::id();
        let control = workspace::directory(&state, &run).unwrap();
        let workload = workspace::workload(&state, &run).unwrap();
        private_dir(&control).await.unwrap();
        private_dir(&workload).await.unwrap();
        super::super::quota::prepare(&state, &workload, 128 * disk::MIB)
            .await
            .unwrap();
        let target = workload.join("data");
        private_dir(&target).await.unwrap();
        let (_, free) = storage::policy::physical_space(&pool).unwrap();
        let policy = storage::policy::Policy {
            reserve_mi_b: free.saturating_sub(36 * disk::MIB) / disk::MIB,
            ..Default::default()
        };
        let copied = clone_footprint(source.path())
            .unwrap()
            .saturating_add(CLONE_RESERVE);
        let reflinked = reflink_footprint(source.path()).unwrap();
        assert!(reflinked < 36 * disk::MIB && copied > 36 * disk::MIB);
        let copy =
            super::super::directory::CopyCapacity::new(&state, &workload, copied, policy.clone());
        assert_eq!(copy.check().await.unwrap_err().status, 507);
        let clone =
            super::super::directory::CopyCapacity::new(&state, &workload, reflinked, policy)
                .with_shared_blocks(true);
        super::super::directory::copy_verified(
            source.path(),
            &target,
            &CancellationToken::new(),
            &clone,
            true,
        )
        .await
        .unwrap();
        assert_eq!(
            std::fs::metadata(target.join("asset")).unwrap().len(),
            64 * disk::MIB
        );
        assert!(super::super::quota::usage(&workload).unwrap() >= 64 * disk::MIB);
        super::super::quota::retire(&control).await.unwrap();
    }

    #[tokio::test]
    async fn cache_publication_exposes_only_fully_sealed_contents() {
        let fixture = tempfile::tempdir().unwrap();
        let bases = Bases {
            data: fixture.path().join("data"),
            state: fixture.path().join("state"),
            identity: (unsafe { libc::geteuid() }, unsafe { libc::getegid() }),
            build_fixture: BuildFixture::Real,
        };
        let archive = Archive {
            project_id: crate::config::id(),
            revision: "a".repeat(40),
            origin_hash: None,
            key: "b".repeat(64),
            hash: "c".repeat(64),
            bytes: 1,
            logical_bytes: 5,
        };
        let inputs = Inputs::new(std::slice::from_ref(&archive), 128, bases.identity).unwrap();
        let id = crate::config::id();
        let control = bases.state.join("environments").join(&id);
        let contents = bases.pool().join(format!("{BUILD_PREFIX}{id}"));
        private_dir(&control).await.unwrap();
        private_dir(&contents).await.unwrap();
        let ready = Ready {
            key: inputs.key().unwrap(),
            metadata_bytes: CLONE_RESERVE + 16384,
            reflink_bytes: None,
            allocated_bytes: 16384,
            contents_inode: std::fs::metadata(&contents).unwrap().ino(),
            inputs,
        };
        let fifo =
            std::ffi::CString::new(contents.join("unsupported").as_os_str().as_encoded_bytes())
                .unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        assert!(base_signature(&contents).is_err());
        let stop = CancellationToken::new();
        assert!(contents_digest(&contents, &Foreground, &stop).is_err());
        assert!(
            !bases.root().join(&ready.key).exists() && !bases.contents(&ready.key).exists(),
            "An unsealed candidate must never become visible"
        );
        assert!(
            bases
                .lookup(std::slice::from_ref(&archive), 128)
                .await
                .unwrap()
                .is_none()
        );
        std::fs::remove_file(contents.join("unsupported")).unwrap();
        for name in ["home", "workspaces", "output"] {
            private_dir(&contents.join(name)).await.unwrap();
        }
        std::fs::write(contents.join("workspaces/file"), b"hello").unwrap();
        let digest = contents_digest(&contents, &Foreground, &stop).unwrap();
        bases.seal(&control, &ready, &digest).await.unwrap();
        bases.expose(&control, &contents, &ready).await.unwrap();
        assert!(!control.exists() && !contents.exists());
        let source = bases.root().join(&ready.key);
        for _ in 0..3 {
            assert!(source.join("contents.digest").is_file());
            assert!(!source.join("contents").exists());
            assert_eq!(
                std::fs::read(bases.contents(&ready.key).join("workspaces/file")).unwrap(),
                b"hello"
            );
            let found = bases
                .lookup(std::slice::from_ref(&archive), 128)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(found.allocated_bytes, 16384);
            assert!(
                source.join("ready.json").is_file(),
                "Lookup must not invalidate a complete publication"
            );
        }

        // A record without its contents, or with contents from another
        // build, is never a base.
        let published = bases.contents(&ready.key);
        let moved = bases.pool().join("moved");
        std::fs::rename(&published, &moved).unwrap();
        assert!(
            bases
                .lookup(std::slice::from_ref(&archive), 128)
                .await
                .unwrap()
                .is_none()
        );
        private_dir(&published).await.unwrap();
        assert!(
            bases
                .lookup(std::slice::from_ref(&archive), 128)
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn large_verified_directory_payloads_remain_discoverable_and_do_not_rebuild() {
        let fixture = tempfile::tempdir().unwrap();
        let bases = Bases {
            data: fixture.path().join("data"),
            state: fixture.path().join("state"),
            identity: (unsafe { libc::geteuid() }, unsafe { libc::getegid() }),
            build_fixture: BuildFixture::Real,
        };
        let archive = Archive {
            project_id: crate::config::id(),
            revision: "a".repeat(40),
            origin_hash: None,
            key: "b".repeat(64),
            hash: "c".repeat(64),
            bytes: 1,
            logical_bytes: 300 * disk::MIB,
        };
        let inputs = Inputs::new(std::slice::from_ref(&archive), 512, bases.identity).unwrap();
        let key = inputs.key().unwrap();
        let root = bases.root().join(&key);
        let contents = bases.contents(&key);
        private_dir(&root).await.unwrap();
        for name in ["home", "workspaces", "output"] {
            private_dir(&contents.join(name)).await.unwrap();
        }
        let file = contents.join("workspaces/large-file");
        let data = std::fs::File::create(&file).unwrap();
        data.set_len(300 * disk::MIB).unwrap();
        let inode = data.metadata().unwrap().ino();
        drop(data);
        atomic_write(&root.join("pin"), b"").await.unwrap();
        atomic_write(
            &root.join("contents.digest"),
            base_signature(&contents).unwrap().as_bytes(),
        )
        .await
        .unwrap();
        let metadata_bytes = clone_footprint(&contents).unwrap() + CLONE_RESERVE;
        assert!(metadata_bytes > 256 * disk::MIB);
        assert!(metadata_bytes > workspace::measure(&contents, true).unwrap());
        let ready = Ready {
            key: key.clone(),
            metadata_bytes,
            reflink_bytes: None,
            allocated_bytes: workspace::measure(&contents, true).unwrap(),
            contents_inode: std::fs::metadata(&contents).unwrap().ino(),
            inputs,
        };
        atomic_write(
            &root.join("ready.json"),
            &serde_json::to_vec(&ready).unwrap(),
        )
        .await
        .unwrap();
        let found = bases
            .lookup(std::slice::from_ref(&archive), 512)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(found.metadata_bytes, metadata_bytes);
        // No archive exists: warming an already supported verified base must
        // return without attempting another extraction/build.
        bases
            .warm(
                std::slice::from_ref(&archive),
                512,
                16 * 1024 * disk::MIB,
                &storage::policy::Policy::default(),
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(std::fs::metadata(file).unwrap().ino(), inode);
    }
}
