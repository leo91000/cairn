//! How much disk the archive cache may use, and which archives it gives up.
//!
//! The budget follows the space that is really free. Background work fills it
//! and never evicts a current archive; only a start does, least recently used
//! first. An archive that a run still links occupies its blocks whatever the
//! cache does, so it is neither charged to a start nor evicted.
use super::{
    Archive, LEGACY_ARCHIVE_BYTES, MAX_ARCHIVE_BYTES,
    catalog::Catalog,
    node::{SUPERSEDED_GRACE, partial},
};
use crate::error::{Error, Result};
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::{Mutex, PoisonError},
    time::{Duration, SystemTime},
};

/// Keep the same floor on small disks. Larger ZIPs require actual headroom.
const FLOOR: u64 = LEGACY_ARCHIVE_BYTES / 8 * 9;
const CEILING: u64 = 8 * FLOOR;
/// One part in this many of the budget is out of reach of large archives.
const SMALL_SHARE: u64 = 9;
const SMALL_BYTES: u64 = 128 * 1024 * 1024;
/// An archive used this recently belongs to an active project.
pub(super) const ACTIVE: Duration = Duration::from_secs(24 * 60 * 60);
/// How long a project keeps its place while its new revision is being built.
const REBUILD: Duration = Duration::from_secs(60 * 60);
/// How long background downloads keep to the floor after other work lacked space.
const PRESSURE_PAUSE: Duration = Duration::from_secs(10 * 60);
const PRESSURE: &str = "archive-pressure";
/// Space of a node's budget that the cache never uses beyond its floor: the default
/// free-space target, or the configured one when it is larger. Below that target the
/// manager expires idle environments, and a cache must not be what causes it.
const KEEP_FREE: u64 = 64 * 1024 * 1024 * 1024;
const FREE_SPACE_TARGET: &str = "free-space-target";

/// Space that the cache could still take.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Usable {
    /// On the disk that holds the archives.
    pub disk: u64,
    /// In the node's storage budget, to which the free-space target applies. The
    /// manager has none, and the native pool is never on its disk.
    pub budget: Option<u64>,
}

impl Usable {
    pub(super) fn of_manager(disk: u64) -> Self {
        Self { disk, budget: None }
    }

    /// On a node whose archives share the disk of the pool.
    #[cfg(test)]
    pub(super) fn of_node(bytes: u64) -> Self {
        Self {
            disk: bytes,
            budget: Some(bytes),
        }
    }

    pub(super) fn with(self, freed: u64) -> Self {
        Self {
            disk: self.disk.saturating_add(freed),
            budget: self.budget.map(|bytes| bytes.saturating_add(freed)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Budget(u64);

impl Budget {
    /// `room` is the free space the cache could use plus what it already holds,
    /// so evicting an archive does not change the budget by itself. Below the
    /// reserve it does: idle archives then go until the disk has recovered.
    fn for_room(room: u64, keep_free: u64) -> Self {
        let spare = room.saturating_sub(keep_free);
        Self((spare / 4).max(FLOOR.min(room / 2)).min(CEILING))
    }

    pub(super) fn floor() -> Self {
        Self(FLOOR)
    }

    #[cfg(test)]
    pub(super) fn fixed(bytes: u64) -> Self {
        Self(bytes)
    }

    pub(super) fn at_least(self, other: Self) -> Self {
        Self(self.0.max(other.0))
    }

    fn at_most(self, other: Self) -> Self {
        Self(self.0.min(other.0))
    }

    /// Exceeded only when free space has dropped well below what the budget was
    /// filled with. Until then nothing is trimmed, and a project may replace its
    /// archive. The gap keeps eviction and refilling from alternating.
    fn with_margin(self) -> Self {
        Self(self.0.saturating_add(self.0 / 2))
    }

    /// Whether an archive of `bytes`, already in `load`, fits the small share.
    /// It then neither waits for large archives beyond the budget nor evicts them.
    fn shares(self, load: Load, bytes: u64) -> bool {
        bytes <= SMALL_BYTES && load.small <= self.0 / SMALL_SHARE
    }

    /// Whether `load` fits, or at least `incoming`, which it includes.
    fn accepts(self, load: Load, incoming: Option<u64>) -> bool {
        self.admits(load) || incoming.is_some_and(|bytes| self.shares(load, bytes))
    }

    pub(super) fn fits_start(self, bytes: u64) -> bool {
        self.at_least(Self::floor())
            .admits(Load::default().with(bytes))
    }

    fn admits(self, load: Load) -> bool {
        let reserve = self.0 / SMALL_SHARE;
        let shared = load.small.saturating_sub(reserve);
        load.large.saturating_add(shared) <= self.0 - reserve
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct Load {
    small: u64,
    large: u64,
}

impl Load {
    fn class(&mut self, bytes: u64) -> &mut u64 {
        if bytes <= SMALL_BYTES {
            &mut self.small
        } else {
            &mut self.large
        }
    }

    fn with(mut self, bytes: u64) -> Self {
        let class = self.class(bytes);
        *class = class.saturating_add(bytes);
        self
    }

    fn without(mut self, bytes: u64) -> Self {
        let class = self.class(bytes);
        *class = class.saturating_sub(bytes);
        self
    }

    fn total(self) -> u64 {
        self.small.saturating_add(self.large)
    }
}

#[derive(Clone, Debug)]
struct Entry {
    path: PathBuf,
    hash: String,
    bytes: u64,
    used: SystemTime,
    /// No project currently resolves to it.
    superseded: bool,
    /// Superseded, but its project is still building the archive that replaces it.
    /// Meanwhile, background work for other projects may not take its place.
    held: bool,
    /// On a node, time since a newer archive of its project was offered.
    replaced: Option<Duration>,
    /// Linked by a run, or by a download that is being published.
    pinned: bool,
    /// Only the beginning of an archive, from an interrupted transfer.
    partial: bool,
    /// Keys of the projects whose index names it, on the manager.
    projects: Vec<String>,
}

/// The cached archives, read under the cache lock by callers that evict.
pub(super) struct Inventory {
    entries: Vec<Entry>,
    /// The archive to admit takes the place of a cached one of its project.
    replacement: bool,
    /// Space of the node's budget that only the floor may use.
    keep_free: u64,
}

impl Inventory {
    /// The manager records each project's archive in an index and its last use
    /// in a marker. A node has neither; there the file time is the last use, and
    /// the manager's last catalogue tells which archives are obsolete.
    pub(super) async fn read(root: &Path) -> Result<Self> {
        Self::load_from(root, false).await
    }

    /// As `read`, for the manager's own cache: what no index names is superseded
    /// there, even when no index is left.
    pub(super) async fn of_manager(root: &Path) -> Result<Self> {
        Self::load_from(root, true).await
    }

    async fn load_from(root: &Path, manager: bool) -> Result<Self> {
        let directory = root.join("project-archives");
        crate::skills::private_dir(&directory).await?;
        tokio::task::spawn_blocking(move || read(&directory, manager))
            .await
            .map_err(Error::internal)?
    }

    /// Before publishing `target` for a project: the archive that its index still
    /// names is about to be replaced, however recently it was used.
    pub(super) fn replacing(mut self, project: &str, target: &Path) -> Self {
        for entry in &mut self.entries {
            let only =
                !entry.projects.is_empty() && entry.projects.iter().all(|key| key == project);
            if only && entry.path != target {
                entry.superseded = true;
                entry.held = false;
                self.replacement = true;
            }
        }
        self
    }

    /// As `read`, on a node about to stage `wanted`: their projects give up their
    /// other revisions before any other project loses its archive.
    pub(super) async fn for_start(root: &Path, wanted: &[&Archive]) -> Result<Self> {
        let mut inventory = Self::read(root).await?;
        // The start continues these parts, and counts them as its own space.
        let continued = |entry: &Entry| {
            entry.partial && wanted.iter().any(|archive| archive.hash == entry.hash)
        };
        inventory.entries.retain(|entry| !continued(entry));

        if let Some(catalog) = Catalog::load(&root.join("project-archives")) {
            let replaced = catalog.giving_way_to(wanted);
            for entry in &mut inventory.entries {
                entry.superseded |= replaced.contains(&entry.hash);
            }
            inventory.replacement = inventory.holds_previous(&catalog, wanted);
        }
        Ok(inventory)
    }

    /// As `read`, on a node about to preload `archive`.
    pub(super) async fn for_preload(root: &Path, archive: &Archive) -> Result<Self> {
        let mut inventory = Self::read(root).await?;
        if let Some(catalog) = Catalog::load(&root.join("project-archives")) {
            inventory.replacement = inventory.holds_previous(&catalog, &[archive]);
        }
        Ok(inventory)
    }

    fn holds_previous(&self, catalog: &Catalog, wanted: &[&Archive]) -> bool {
        let complete = self.entries.iter().filter(|entry| !entry.partial);
        let mut hashes = complete.map(|entry| &entry.hash);
        hashes.any(|hash| wanted.iter().any(|next| catalog.precedes(hash, next)))
    }

    pub(super) fn is_replacement(&self) -> bool {
        self.replacement
    }

    /// Time since the last use of each archive.
    pub(super) fn idle(&self) -> HashMap<String, Duration> {
        let now = SystemTime::now();
        let entries = self.entries.iter().filter(|entry| !entry.partial);
        entries
            .map(|entry| (entry.hash.clone(), idle(entry, now).unwrap_or_default()))
            .collect()
    }

    /// What eviction could free.
    fn evictable(&self) -> Load {
        self.load(|entry| !entry.pinned)
    }

    fn load(&self, charged: impl Fn(&Entry) -> bool) -> Load {
        let charged = self.entries.iter().filter(|entry| charged(entry));
        charged.fold(Load::default(), |load, entry| load.with(entry.bytes))
    }

    pub(super) fn evictable_bytes(&self) -> u64 {
        self.evictable().total()
    }

    pub(super) fn holds_more_than_floor(&self) -> bool {
        self.evictable_bytes() > FLOOR
    }

    /// The budget with that much `usable` space. A replacement barely changes what the
    /// cache holds, so it has until the next trim: a project in use must not lose its
    /// place to idle ones when free space drops a little.
    pub(super) fn budget(&self, usable: Usable) -> Budget {
        self.budget_for(usable, MAX_ARCHIVE_BYTES)
    }

    pub(super) fn budget_for(&self, usable: Usable, incoming: u64) -> Budget {
        let room = usable.with(self.evictable_bytes());
        let mut budget = Budget::for_room(room.disk, 0);
        if let Some(bytes) = room.budget {
            budget = budget.at_most(Budget::for_room(bytes, self.keep_free));
        }
        if self.replacement {
            // Its own archive takes space before that trim measures it.
            let left = usable.budget;
            let left = left.map(|bytes| bytes.saturating_sub(incoming.max(LEGACY_ARCHIVE_BYTES)));
            self.trim_limit(budget, left)
        } else {
            budget
        }
    }

    /// What the cache may hold before a trim, with `left` in the node's budget.
    fn trim_limit(&self, budget: Budget, left: Option<u64>) -> Budget {
        // The manager also counts the files of the smallest start.
        let target = self.keep_free.saturating_add(SMALL_BYTES);
        let limit = if left.is_some_and(|bytes| bytes < target) {
            budget
        } else {
            budget.with_margin()
        };
        limit.at_least(Budget::floor())
    }

    /// Whether background work may add `bytes` without losing a current archive.
    /// Current ones count even while linked: they stay once their runs end.
    pub(super) fn background_fits(&self, bytes: u64, budget: Budget) -> bool {
        let kept = self.load(|entry| !entry.superseded || entry.held);
        budget.accepts(kept.with(bytes), Some(bytes))
    }

    fn eviction_candidates(&self, may: impl Fn(&Entry) -> bool) -> Vec<&Entry> {
        let mut candidates = self
            .entries
            .iter()
            .filter(|entry| !entry.pinned && may(entry))
            .collect::<Vec<_>>();
        candidates.sort_by_key(|entry| (!entry.superseded, entry.used));
        candidates
    }

    /// Entries to remove so that `load`, which includes `incoming`, fits. Least
    /// recently used first, with whether that is enough. None goes in vain: large
    /// archives do not push out the small ones within their share, and the most
    /// recent ones that turn out to fit after all stay.
    fn select(
        &self,
        mut load: Load,
        incoming: Option<u64>,
        budget: Budget,
        may: impl Fn(&Entry) -> bool,
    ) -> (Vec<&Entry>, bool) {
        let mut selected = Vec::new();
        for entry in self.eviction_candidates(may) {
            if budget.accepts(load, incoming) {
                break;
            }
            if !budget.shares(load, entry.bytes) {
                load = load.without(entry.bytes);
                selected.push(entry);
            }
        }
        let enough = budget.accepts(load, incoming);
        if enough {
            let mut removed = Vec::new();
            for entry in selected.into_iter().rev() {
                let kept = load.with(entry.bytes);
                if !entry.superseded && budget.accepts(kept, incoming) {
                    load = kept;
                } else {
                    removed.push(entry);
                }
            }
            selected = removed;
        }
        (selected, enough)
    }

    /// Make room for an archive of `bytes` that a start needs now. A start may
    /// always use the floor, so a full disk costs it no more than before.
    pub(super) async fn admit_foreground(
        &self,
        target: &Path,
        bytes: u64,
        budget: Budget,
    ) -> Result<()> {
        let kept = self.load(|entry| !entry.pinned && entry.path != target);
        let load = kept.with(bytes);
        let budget = budget.at_least(Budget::floor());
        let (victims, enough) =
            self.select(load, Some(bytes), budget, |entry| entry.path != target);
        admitted(victims, enough, "start").await
    }

    /// As `admit_foreground`, giving up superseded archives only.
    pub(super) async fn admit_background(&self, bytes: u64, budget: Budget) -> Result<()> {
        // A run can hold a superseded archive for days. That must not keep out the
        // revision that replaces it.
        let load = self
            .load(|entry| !entry.superseded || entry.held || !entry.pinned)
            .with(bytes);
        let replaceable = |entry: &Entry| entry.superseded && !entry.held;
        let (victims, enough) = self.select(load, Some(bytes), budget, replaceable);
        admitted(victims, enough, "refresh").await
    }

    /// Give up archives that no project uses any more.
    pub(super) async fn remove_superseded(&self) -> Result<u64> {
        let old = |entry: &&Entry| entry.superseded && !entry.held && !entry.pinned;
        remove(self.entries.iter().filter(old).collect(), "superseded").await
    }

    /// Archives of a node that were replaced, and last used, at least `grace` ago.
    fn replaced(&self, grace: Duration) -> Vec<&Entry> {
        let now = SystemTime::now();
        let since = |time: Option<Duration>| time.is_some_and(|time| time >= grace);
        let old =
            |entry: &&Entry| !entry.pinned && since(entry.replaced) && since(idle(entry, now));
        self.entries.iter().filter(old).collect()
    }

    pub(super) fn holds_replaced(&self, grace: Duration) -> bool {
        !self.replaced(grace).is_empty()
    }

    pub(super) async fn remove_replaced(&self, grace: Duration) -> Result<u64> {
        remove(self.replaced(grace), "superseded").await
    }

    /// Whether `trim` would act.
    pub(super) fn needs_trim(&self, usable: Usable) -> bool {
        let limit = self.trim_limit(self.budget(usable), usable.budget);
        !limit.admits(self.evictable())
    }

    /// Return to the budget once free space has shrunk well below it, or below what
    /// the cache must keep free. Archives of active projects may still use the floor:
    /// cloning one again would write more than its archive holds.
    pub(super) async fn trim(&self, usable: Usable) -> Result<u64> {
        if !self.needs_trim(usable) {
            return Ok(0);
        }
        let (load, budget) = (self.evictable(), self.budget(usable));
        let now = SystemTime::now();
        // A node keeps a replaced archive for a while. It goes before a current one.
        let inactive = |entry: &Entry| {
            entry.superseded && !entry.held || idle(entry, now).is_some_and(|age| age >= ACTIVE)
        };
        let (mut victims, enough) = self.select(load, None, budget, inactive);
        if !enough {
            let left = victims
                .iter()
                .fold(load, |load, entry| load.without(entry.bytes));
            let limit = budget.at_least(Budget::floor());
            victims.extend(self.select(left, None, limit, |entry| !inactive(entry)).0);
        }
        remove(victims, "disk pressure").await
    }

    /// Give back what the cache holds beyond its floor to a waiting start.
    pub(super) async fn shrink(&self) -> Result<u64> {
        let (victims, _) = self.select(self.evictable(), None, Budget::floor(), |_| true);
        remove(victims, "waiting start").await
    }

    /// Free `needed` bytes for foreground work, whatever the budget, sparing the
    /// archives in `keep`.
    pub(super) async fn reclaim(&self, needed: u64, keep: &[String]) -> Result<u64> {
        self.reclaim_from(needed, |entry| !keep.contains(&entry.hash))
            .await
    }

    /// As `reclaim`, for background work.
    pub(super) async fn reclaim_superseded(&self, needed: u64) -> Result<u64> {
        self.reclaim_from(needed, |entry| entry.superseded && !entry.held)
            .await
    }

    async fn reclaim_from(&self, needed: u64, may: impl Fn(&Entry) -> bool) -> Result<u64> {
        let mut candidates = self.eviction_candidates(may);
        let mut freed = 0u64;
        candidates.retain(|entry| {
            let take = freed < needed;
            if take {
                freed = freed.saturating_add(entry.bytes);
            }
            take
        });
        // A large archive taken last can make smaller ones unnecessary.
        let mut victims = Vec::new();
        for entry in candidates.into_iter().rev() {
            let without = freed - entry.bytes;
            if !entry.superseded && without >= needed {
                freed = without;
            } else {
                victims.push(entry);
            }
        }
        remove(victims, "foreground work").await
    }

    /// As `reclaim`, only when that covers all of `needed` beside the `other`
    /// bytes the caller can free. Losing archives for work that stays refused
    /// would only slow later starts.
    pub(super) async fn reclaim_covering(&self, needed: u64, other: u64) -> Result<u64> {
        if self.evictable_bytes().saturating_add(other) < needed {
            return Ok(0);
        }
        self.reclaim(needed, &[]).await
    }
}

fn idle(entry: &Entry, now: SystemTime) -> Option<Duration> {
    // A clock that went back leaves future times; those entries are recent.
    now.duration_since(entry.used).ok()
}

async fn admitted(victims: Vec<&Entry>, enough: bool, reason: &str) -> Result<()> {
    if !enough {
        return Err(Error::too_large(
            "Project archive exceeds remaining cache space.",
        ));
    }
    remove(victims, reason).await?;
    Ok(())
}

async fn remove(entries: Vec<&Entry>, reason: &str) -> Result<u64> {
    let mut freed = 0u64;
    for entry in &entries {
        match tokio::fs::remove_file(&entry.path).await {
            Ok(()) => freed = freed.saturating_add(entry.bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    if !entries.is_empty() {
        tracing::info!(
            target: "cairn_performance",
            operation = "project_archive_eviction",
            reason,
            archives = entries.len(),
            bytes = freed,
            "Project archives evicted"
        );
    }
    Ok(freed)
}

fn read(directory: &Path, manager: bool) -> Result<Inventory> {
    let mut entries = Vec::new();
    let mut partials = Vec::new();
    let mut indexed = HashMap::<String, (Option<SystemTime>, Vec<String>)>::new();
    let mut held = HashMap::<String, Vec<String>>::new();
    let mut complete = true;
    for item in std::fs::read_dir(directory)? {
        let item = item?;
        let path = item.path();
        if let Some(hash) = item.file_name().to_str().and_then(partial::hash_of) {
            partials.extend(partial_entry(hash, &path)?);
            continue;
        }
        let extension = path.extension().and_then(|value| value.to_str());
        let Some(stem) = path.file_stem().and_then(|value| value.to_str()) else {
            continue;
        };
        if extension == Some("json") {
            match std::fs::read(&path) {
                Ok(bytes) => {
                    // A damaged index already counts as a missing one.
                    if let Ok(archive) = serde_json::from_slice::<Archive>(&bytes) {
                        let used = last_use(directory, stem);
                        let (latest, projects) = indexed.entry(archive.hash).or_default();
                        *latest = (*latest).max(used);
                        projects.push(stem.to_owned());
                    }
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                // An unreadable index could name any archive. Until it can be
                // read, none of them is known to be superseded.
                Err(_) => complete = false,
            }
        } else if extension == Some("retired") {
            let recent = item.metadata().and_then(|file| file.modified());
            let recent = recent.is_ok_and(|at| at.elapsed().is_ok_and(|age| age < REBUILD));
            let archive = std::fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Archive>(&bytes).ok());
            if let Some(archive) = archive.filter(|_| recent) {
                held.entry(archive.hash).or_default().push(stem.to_owned());
            }
        } else if extension == Some("zip") && item.file_type()?.is_file() {
            // Pins and catalogue updates may race with this listing.
            let metadata = match item.metadata() {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error.into()),
            };
            entries.push(Entry {
                hash: stem.to_owned(),
                bytes: metadata.len(),
                used: metadata.modified()?,
                superseded: false,
                held: false,
                replaced: None,
                pinned: crate::platform::fs::links(&path, &metadata)? > 1,
                partial: false,
                projects: Vec::new(),
                path,
            });
        }
    }
    if manager || !indexed.is_empty() {
        for entry in &mut entries {
            match indexed.remove(&entry.hash) {
                Some((used, projects)) => {
                    entry.used = used.unwrap_or(entry.used);
                    entry.projects = projects;
                }
                None => entry.superseded = complete,
            }
            if entry.superseded
                && let Some(projects) = held.remove(&entry.hash)
            {
                entry.held = true;
                // Its project is as active as before the push.
                let used = projects.iter().filter_map(|key| last_use(directory, key));
                entry.used = used.max().unwrap_or(entry.used);
                entry.projects = projects;
            }
        }
    } else if let Some(catalog) = Catalog::load(directory) {
        let now = SystemTime::now();
        for entry in &mut entries {
            entry.superseded = catalog.obsolete(&entry.hash, idle(entry, now).unwrap_or_default());
            entry.replaced = catalog.replaced_for(&entry.hash);
        }
    }
    entries.extend(partials);
    Ok(Inventory {
        entries,
        replacement: false,
        keep_free: free_space_target(directory),
    })
}

/// Someone waits for the archive of a recent part, so it has the place of one that was
/// just used. It then leaves like one that was replaced when its transfer stopped: no
/// start came back for it.
fn partial_entry(hash: &str, path: &Path) -> Result<Option<Entry>> {
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !metadata.is_file() {
        return Ok(None);
    }
    let used = metadata.modified()?;
    let age = SystemTime::now().duration_since(used).ok();
    Ok(Some(Entry {
        path: path.to_owned(),
        hash: hash.to_owned(),
        bytes: metadata.len(),
        used,
        superseded: age.is_some_and(|age| age >= SUPERSEDED_GRACE),
        held: false,
        replaced: age,
        // The transfer that keeps it still links it from its private directory.
        pinned: crate::platform::fs::links(path, &metadata)? > 1,
        partial: true,
        projects: Vec::new(),
    }))
}

pub(super) fn free_space_target(directory: &Path) -> u64 {
    std::fs::read_to_string(directory.join(FREE_SPACE_TARGET))
        .ok()
        .and_then(|recorded| recorded.parse().ok())
        .unwrap_or(KEEP_FREE)
}

/// Record the configured free-space target for every process that uses this cache.
pub(super) async fn follow_free_space_target(directory: &Path, configured: u64) -> Result<()> {
    let target = configured.max(KEEP_FREE);
    if free_space_target(directory) == target {
        return Ok(());
    }
    let path = directory.join(FREE_SPACE_TARGET);
    crate::skills::atomic_write(&path, target.to_string().as_bytes()).await
}

fn marker(directory: &Path, key: &str) -> PathBuf {
    directory.join(format!("{key}.used"))
}

fn last_use(directory: &Path, key: &str) -> Option<SystemTime> {
    std::fs::metadata(marker(directory, key))
        .and_then(|metadata| metadata.modified())
        .ok()
}

/// Withdraw the index of an obsolete archive. Its project keeps its place in the
/// cache for the archive that replaces it, even if the first build fails.
pub(super) fn retire(index: &Path) -> Result<()> {
    std::fs::File::open(index)?.set_modified(SystemTime::now())?;
    Ok(std::fs::rename(index, index.with_extension("retired"))?)
}

/// The archive that `retire` withdrew and nothing has replaced yet.
pub(super) fn retired(index: &Path) -> Option<Archive> {
    let recorded = std::fs::read(index.with_extension("retired")).ok()?;
    serde_json::from_slice(&recorded).ok()
}

/// The project has published its new archive, or will not have one.
pub(super) fn settle(index: &Path) {
    if let Err(error) = std::fs::remove_file(index.with_extension("retired"))
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::debug!(kind = ?error.kind(), "Retired project archive index not removed");
    }
}

/// When a start last used a project on this manager. Unlike the archive, it
/// survives eviction and new revisions.
pub(super) fn project_last_use(root: &Path, key: &str) -> Option<SystemTime> {
    last_use(&root.join("project-archives"), key)
}

/// Record that a start uses a project now. Losing it only affects eviction order.
pub(super) fn touch_project(root: &Path, key: &str) {
    let path = marker(&root.join("project-archives"), key);
    let touched = std::fs::File::create(path).and_then(|file| file.set_modified(SystemTime::now()));
    if let Err(error) = touched
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::debug!(kind = ?error.kind(), "Project archive use not recorded");
    }
}

/// Date an archive by its last use rather than by its download or build. One
/// that no start has used yet goes first.
pub(super) fn date(path: &Path, used: Option<SystemTime>) {
    let used = used.unwrap_or(SystemTime::UNIX_EPOCH);
    let dated = std::fs::File::open(path).and_then(|file| file.set_modified(used));
    if let Err(error) = dated
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::debug!(kind = ?error.kind(), "Project archive use not recorded");
    }
}

/// Forget projects that are no longer registered and that no run has used for a
/// day. Their archives are then superseded. A project registered with another branch,
/// source or location has another key: nothing can use the archive of the old one.
/// `registered` holds the project of each key.
pub(super) async fn forget_projects(
    root: &Path,
    registered: &HashMap<String, String>,
) -> Result<()> {
    let directory = root.join("project-archives");
    let registered = registered.clone();
    tokio::task::spawn_blocking(move || {
        let now = SystemTime::now();
        let replaced = |key: &str| {
            ["json", "retired"].iter().any(|extension| {
                std::fs::read(directory.join(key).with_extension(extension))
                    .ok()
                    .and_then(|recorded| serde_json::from_slice::<Archive>(&recorded).ok())
                    .is_some_and(|archive| registered.values().any(|id| *id == archive.project_id))
            })
        };
        // Without its marker, an index would look as recent as its last build.
        let mut unused = Vec::new();
        for item in std::fs::read_dir(&directory)? {
            let path = item?.path();
            let record = path.extension().is_some_and(|extension| {
                ["json", "used", "retired"]
                    .iter()
                    .any(|name| extension == *name)
            });
            let Some(key) = path.file_stem().and_then(|value| value.to_str()) else {
                continue;
            };
            if !record || registered.contains_key(key) {
                continue;
            }
            let written = || {
                std::fs::metadata(&path)
                    .and_then(|file| file.modified())
                    .ok()
            };
            let used = last_use(&directory, key).or_else(written);
            let age = used.and_then(|used| now.duration_since(used).ok());
            let unused_for_a_day = age.is_some_and(|age| age >= ACTIVE);
            if (unused_for_a_day || replaced(key)) && path.is_file() {
                unused.push(path);
            }
        }
        for path in unused {
            std::fs::remove_file(path)?;
        }
        Ok(())
    })
    .await
    .map_err(Error::internal)?
}

/// Free space on the manager's disk.
#[derive(Clone, Copy)]
pub(super) struct Space {
    pub free: u64,
    /// The part beyond what running work should keep.
    pub usable: u64,
}

pub(super) fn manager_space(root: &Path) -> Result<Space> {
    let (total, free) = crate::storage::policy::physical_space(root)?;
    let usable = beyond_reserve(total, free);
    Ok(Space { free, usable })
}

/// A native node may keep its own files on this disk, with this reserve or a larger one.
fn beyond_reserve(total: u64, free: u64) -> u64 {
    let reserve = crate::storage::policy::Policy::default().reserve(total);
    free.saturating_sub(reserve.min(total / 10))
}

/// Usable space of a data directory before the background build in progress there.
static BEFORE_BUILD: Mutex<BTreeMap<PathBuf, u64>> = Mutex::new(BTreeMap::new());

/// A background build in progress. Its files are gone when it ends, so they must not
/// cost a start that runs meanwhile an archive that fits.
pub(super) struct BackgroundBuild(PathBuf);

impl BackgroundBuild {
    pub(super) fn begin(root: &Path, space: Space) -> Self {
        let mut before = BEFORE_BUILD.lock().unwrap_or_else(PoisonError::into_inner);
        before.insert(root.to_owned(), space.usable);
        Self(root.to_owned())
    }
}

impl Drop for BackgroundBuild {
    fn drop(&mut self) {
        let mut before = BEFORE_BUILD.lock().unwrap_or_else(PoisonError::into_inner);
        before.remove(&self.0);
    }
}

/// What the cache can use when a start publishes an archive whose `written` bytes
/// are already on the disk.
pub(super) fn usable_for_start(root: &Path, written: u64) -> Result<Usable> {
    let usable = manager_space(root)?.usable.saturating_add(written);
    let before = BEFORE_BUILD.lock().unwrap_or_else(PoisonError::into_inner);
    let usable = usable.max(before.get(root).copied().unwrap_or_default());
    Ok(Usable::of_manager(usable))
}

/// Remember across processes and restarts that foreground work lacked space.
pub(super) fn record_pressure(state: &Path) {
    let recorded = std::fs::File::create(state.join(PRESSURE))
        .and_then(|file| file.set_modified(SystemTime::now()));
    if let Err(error) = recorded {
        tracing::debug!(kind = ?error.kind(), "Archive space pressure not recorded");
    }
}

/// Without this, a download would take the space back while the start waits.
/// A clock that has since gone back must not keep the marker in force.
pub(super) fn after_pressure(state: &Path, budget: Budget) -> Budget {
    let recent = std::fs::metadata(state.join(PRESSURE))
        .and_then(|metadata| metadata.modified())
        .ok()
        .is_some_and(|at| {
            let age = SystemTime::now().duration_since(at);
            age.unwrap_or_else(|ahead| ahead.duration()) < PRESSURE_PAUSE
        });
    if recent {
        budget.at_most(Budget::floor())
    } else {
        budget
    }
}

#[cfg(test)]
#[path = "retention_tests.rs"]
mod tests;
