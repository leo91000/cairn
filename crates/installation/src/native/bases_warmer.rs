//! Background preparation of bases and environments, most used projects first.
//!
//! Selection and publication are short steps under the storage gate. Copies run
//! outside it, covered by a disk reservation, so a foreground operation neither
//! waits for the gate nor has to cancel one. They run at low priority, except
//! the build of a base while first starts wait for it. Work that lacks space or
//! finds the gate busy backs off instead of polling.
use super::{
    bases::{Bases, BuildAdmission, CATALOGUE_MIB, Evicted, Eviction, Ready, Space, base_sizes},
    bases_flight::{Builds, Lead, Urgency},
    capacity::{Capacity, Shortage},
    disk,
    spares::{self, Spare, SpareUse, Withdrawn},
};
use crate::platform::libc;
use crate::{
    error::{Error, Result},
    microvm::budget::Budget,
    project_archives::Archive,
    storage::policy::Policy,
};
use serde_json::Value;
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
    future::Future,
    sync::{Arc, Mutex as Lock, MutexGuard, PoisonError},
    time::{Duration, Instant},
};
use tokio::sync::{Mutex, Notify};
use tokio_util::sync::CancellationToken;

const MAX_JOBS: usize = 64;
const MAX_REMEMBERED: usize = 128;
const DEMAND: &str = "native-base-demand.json";
const FIRST_RETRY: Duration = Duration::from_millis(250);
const LAST_RETRY: Duration = Duration::from_secs(30);
/// Space rarely returns within one catalogue period, and each attempt measures
/// the pool under the storage gate. A start on this node retries at once.
const NO_ROOM_RETRY: Duration = Duration::from_secs(60);
const LAST_NO_ROOM_RETRY: Duration = Duration::from_secs(960);
/// After a foreground operation needed the space held by prepared environments.
const PRESSURE_PAUSE: Duration = Duration::from_secs(300);
/// Eviction order of what no current project uses.
const OBSOLETE: u64 = 0;
const STOP_DEADLINE: Duration = Duration::from_secs(10);

type Projects = [(String, String)];

#[derive(Clone)]
struct Job {
    archives: Vec<Archive>,
    disk_mib: u64,
    /// The size asked for, when the catalogue size replaces it.
    requested_mib: u64,
    key: String,
    demand: String,
}

impl Job {
    fn new(bases: &Bases, archives: Vec<Archive>, requested_mib: u64) -> Result<Self> {
        let disk_mib = base_sizes(requested_mib).next().unwrap_or(requested_mib);
        Ok(Self {
            key: bases.key(&archives, disk_mib)?,
            demand: demand_id(archives.iter().map(|archive| archive.project_id.as_str())),
            archives,
            disk_mib,
            requested_mib,
        })
    }

    /// A node smaller than the catalogue size prepares the size of the last start.
    fn within(mut self, bases: &Bases, limit: u64, last: Option<u64>) -> Result<Option<Self>> {
        if self.disk_mib.saturating_mul(disk::MIB) > limit {
            let started = last.unwrap_or(self.requested_mib);
            if started.saturating_mul(disk::MIB) > limit {
                return Ok(None);
            }
            self.disk_mib = started;
            self.key = bases.key(&self.archives, self.disk_mib)?;
        }
        Ok(Some(self))
    }
}

/// The last start of a project set on this node.
#[derive(Clone, Copy, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Start {
    at: u64,
    disk_mi_b: u64,
}

struct Failure {
    attempts: u32,
    retry_at: Instant,
}

#[derive(Default)]
struct Queue {
    jobs: Vec<Job>,
    /// Refused work, tried again with a later catalogue. The catalogue itself
    /// does not supply project sets.
    parked: Vec<Job>,
    running: bool,
    relieving: bool,
    failures: HashMap<String, Failure>,
    ranks: Ranks,
    demand_loaded: bool,
    /// Only the latest catalogue while the worker reads saved local starts.
    unranked_catalogue: Vec<Job>,
    demand_changed: bool,
    /// Bases whose spare was claimed and has not been replaced yet.
    claimed: HashSet<String>,
    paused_until: Option<Instant>,
    /// Copies that a foreground operation may stop to have their space.
    copying: HashMap<u64, RunningCopy>,
    last_copy: u64,
    /// Withdrawn environments whose files are being deleted without the gate.
    deleting: usize,
    /// Compare existing spares with the current room once per catalogue.
    check_room: bool,
}

struct RunningCopy {
    stop: CancellationToken,
    /// Absent for a copy that no start can wait for.
    urgency: Option<Arc<Urgency>>,
    /// What an admitted base will add to the cache once it is published.
    base_bytes: u64,
}

impl RunningCopy {
    fn awaited(&self) -> bool {
        self.urgency
            .as_ref()
            .is_some_and(|urgency| urgency.raised())
    }
}

/// Which projects deserve space. Starts on this node decide; the catalogue
/// supplies current revisions and the order of never used projects.
#[derive(Clone, Default)]
struct Ranks {
    demand: HashMap<String, Start>,
    catalogue: HashMap<String, String>,
    /// The projects that starts prepare now, once for each of them.
    wanted: Vec<Vec<(String, String)>>,
}

impl Ranks {
    fn demand(&self, projects: &Projects) -> u64 {
        let id = demand_id(projects.iter().map(|(project, _)| project.as_str()));
        self.last_start(&id)
    }

    fn last_start(&self, id: &str) -> u64 {
        self.demand.get(id).map_or(0, |start| start.at)
    }

    fn outdated(&self, projects: &Projects) -> bool {
        projects.iter().any(|(project, hash)| {
            self.catalogue
                .get(project)
                .is_some_and(|current| current != hash)
        })
    }

    /// Eviction order for making room at `demand`, or none to keep the entry.
    /// Equal demand never evicts: that would only rotate ready environments.
    fn evictable(&self, projects: &Projects, demand: u64) -> Option<u64> {
        if self.wanted.iter().any(|wanted| wanted == projects) {
            return None;
        }
        // The catalogue also omits a project whose archive is not cached now,
        // so absence alone does not outrank a recorded start.
        let own = self.demand(projects);
        let absent = !self.catalogue.is_empty()
            && projects
                .iter()
                .any(|(project, _)| !self.catalogue.contains_key(project));
        if self.outdated(projects) || (absent && own == 0) {
            return Some(OBSOLETE);
        }
        (own < demand).then_some(own.saturating_add(1))
    }

    /// Least useful first, when space must be found regardless of rank.
    fn eviction_order(&self, projects: &Projects) -> u64 {
        self.evictable(projects, u64::MAX).unwrap_or(u64::MAX)
    }
}

fn demand_id<'a>(projects: impl Iterator<Item = &'a str>) -> String {
    let mut projects: Vec<_> = projects.collect();
    projects.sort_unstable();
    blake3::hash(projects.join("\n").as_bytes())
        .to_hex()
        .to_string()
}

/// A first start that prepares its files. While it exists, later starts of these
/// projects know that they are not alone, no other base replaces one of these
/// projects, and a lack of space takes that one last. Neither the catalogue nor
/// the starts recorded so far have to know the projects yet.
#[must_use]
pub(super) struct Wanted {
    warmer: Arc<Warmer>,
    projects: Vec<(String, String)>,
    /// No other start was preparing these projects when this one began.
    pub(super) alone: bool,
}

impl Drop for Wanted {
    fn drop(&mut self) {
        let wanted = &mut self.warmer.queue().ranks.wanted;
        if let Some(index) = wanted.iter().position(|other| *other == self.projects) {
            wanted.swap_remove(index);
        }
    }
}

enum Step {
    Settled,
    /// A foreground operation owns or awaits the storage gate.
    Busy,
    NoRoom,
    Interrupted,
}

enum Prepared {
    Ready(Box<Ready>),
    Stopped(Step),
}

/// Registered under the storage gate before a reservation becomes visible, and
/// dropped after the copy and its cleanup have settled.
struct Copying<'a> {
    warmer: &'a Warmer,
    id: u64,
    stop: CancellationToken,
}

impl Copying<'_> {
    /// Caller holds the storage gate.
    fn set_base_bytes(&self, bytes: u64) {
        if let Some(copy) = self.warmer.queue().copying.get_mut(&self.id) {
            copy.base_bytes = bytes;
        }
    }
}

impl Drop for Copying<'_> {
    fn drop(&mut self) {
        self.stop.cancel();
        self.warmer.queue().copying.remove(&self.id);
        self.warmer.settled.notify_waiters();
    }
}

/// Registered under the storage gate, so that a foreground operation waits for
/// the space instead of being refused while it is being freed.
struct Deleting<'a>(&'a Warmer);

impl Drop for Deleting<'_> {
    fn drop(&mut self) {
        self.0.queue().deleting -= 1;
        self.0.settled.notify_waiters();
    }
}

struct Gate {
    _owner: Box<dyn Send>,
    limit: u64,
}

pub(crate) struct Warmer {
    queue: Lock<Queue>,
    capacity: Arc<Mutex<Capacity>>,
    wake: Notify,
    settled: Notify,
    builds: Builds,
    #[cfg(test)]
    pub(super) foreground_deferred: Notify,
}

impl Default for Warmer {
    fn default() -> Self {
        Self::new(Arc::default())
    }
}

impl Warmer {
    pub(super) fn new(capacity: Arc<Mutex<Capacity>>) -> Self {
        Self {
            queue: Lock::default(),
            capacity,
            wake: Notify::new(),
            settled: Notify::new(),
            builds: Builds::default(),
            #[cfg(test)]
            foreground_deferred: Notify::new(),
        }
    }

    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts that wait for the build of `key`, or none without such a build.
    #[cfg(test)]
    pub(super) fn waiting(&self, key: &str) -> Option<usize> {
        self.builds.waiting(key)
    }

    /// A build that the background has just begun, until the result is dropped.
    #[cfg(test)]
    pub(super) fn begin(&self, key: &str, stop: &CancellationToken) -> Lead {
        self.builds.lead(key, stop).ok().unwrap()
    }

    #[cfg(test)]
    pub(super) fn wanted(&self) -> usize {
        self.queue().ranks.wanted.len()
    }

    /// After the controller stopped: until no copy or deletion remains, also of a
    /// base that was built for a start.
    pub async fn finish(&self) {
        self.wait_idle().await;
        self.interrupt().await;
    }

    pub async fn wait_idle(&self) {
        loop {
            {
                let queue = self.queue();
                if !queue.running && !queue.relieving {
                    return;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    /// `individual` marks the node's catalogue: one base per project, with the
    /// current revisions. Any other request follows a start on this node.
    pub async fn enqueue(
        self: &Arc<Self>,
        bases: Bases,
        value: Value,
        budget: Arc<Mutex<Budget>>,
        stop: CancellationToken,
    ) -> Result<()> {
        let archives: Vec<Archive> = serde_json::from_value(value["archives"].clone())?;
        let disk_mib = value["diskMiB"]
            .as_u64()
            .ok_or_else(|| Error::bad("Missing native base size."))?;
        let catalogue = value["individual"] == true;
        let groups: Vec<Vec<Archive>> = if catalogue {
            archives
                .iter()
                .cloned()
                .map(|archive| vec![archive])
                .collect()
        } else {
            vec![archives.clone()]
        };
        let mut jobs = Vec::new();
        for group in groups {
            if Bases::eligible(&group, disk_mib) {
                jobs.push(Job::new(&bases, group, disk_mib)?);
            }
        }
        if jobs.is_empty() && !catalogue {
            return Ok(());
        }

        {
            let mut queue = self.queue();
            if catalogue && !queue.demand_loaded {
                // Acknowledge without waiting for disk, but do not drop lower
                // ranked candidates before local demand can promote them.
                queue.unranked_catalogue = std::mem::take(&mut jobs);
            }
            queue.accept(jobs, catalogue.then_some(archives.as_slice()));
            if queue.running {
                self.wake.notify_one();
                return Ok(());
            }
            queue.running = true;
        }
        let warmer = self.clone();
        tokio::spawn(async move { warmer.work(bases, budget, stop).await });
        Ok(())
    }

    /// Remember that a start took this base's spare until its replacement is ready.
    pub(super) fn claimed(&self, key: &str) {
        let mut queue = self.queue();
        if queue.claimed.len() >= MAX_REMEMBERED {
            queue.claimed.clear();
        }
        queue.claimed.insert(key.to_owned());
    }

    pub(super) async fn miss(
        &self,
        bases: &Bases,
        archives: &[Archive],
        disk_mib: u64,
    ) -> Result<SpareUse> {
        for size in base_sizes(disk_mib).filter(|size| Bases::eligible(archives, *size)) {
            let key = bases.key(archives, size)?;
            if self.queue().claimed.contains(&key) {
                return Ok(SpareUse::Claimed);
            }
        }
        spares::miss(&bases.state, &projects(archives))
    }

    /// Stop running copies, then wait until their files and reservations are gone
    /// and running deletions have finished. Returns whether there was anything
    /// to wait for. The caller may hold the storage gate.
    pub(super) async fn interrupt(&self) -> bool {
        self.interrupt_where(|_| true).await
    }

    async fn interrupt_where(&self, selected: impl Fn(&RunningCopy) -> bool) -> bool {
        let mut stopped = HashSet::new();
        {
            let queue = self.queue();
            for (id, copy) in &queue.copying {
                if selected(copy) {
                    copy.stop.cancel();
                    stopped.insert(*id);
                }
            }
            if stopped.is_empty() && queue.deleting == 0 {
                return false;
            }
        }
        let remains = |queue: &Queue| {
            queue.deleting > 0 || stopped.iter().any(|id| queue.copying.contains_key(id))
        };
        let settled = async {
            loop {
                let mut notified = std::pin::pin!(self.settled.notified());
                notified.as_mut().enable();
                {
                    let queue = self.queue();
                    if !remains(&queue) {
                        return;
                    }
                }
                notified.await;
            }
        };
        if tokio::time::timeout(STOP_DEADLINE, settled).await.is_err() {
            tracing::warn!("Background native preparation is still stopping");
        }
        true
    }

    /// As `interrupt`, and prepare nothing for later starts for a while. Only a
    /// caller that lacks the space itself may stop a base that starts wait for:
    /// each of them then needs room for its own copy.
    pub(super) async fn yield_space(&self) -> bool {
        self.queue().paused_until = Some(Instant::now() + PRESSURE_PAUSE);
        self.interrupt().await
    }

    /// As `yield_space`, except for copies that a start waits for.
    pub(super) async fn yield_unawaited_space(&self) -> bool {
        self.queue().paused_until = Some(Instant::now() + PRESSURE_PAUSE);
        self.interrupt_where(|copy| !copy.awaited()).await
    }

    /// Caller holds the storage gate. Withdraw the least used environments that
    /// help to free `needed` bytes, next to `other` bytes from elsewhere.
    pub(super) fn withdraw_covering(
        &self,
        bases: &Bases,
        needed: u64,
        other: u64,
        keep: Option<&str>,
    ) -> Result<Vec<Withdrawn>> {
        let ranks = self.queue().ranks.clone();
        spares::withdraw_covering(&bases.state, needed, other, keep, |spare| {
            ranks.eviction_order(&spare.projects)
        })
    }

    /// Caller holds the storage gate. As `Bases::trim_covering`, least used first.
    pub(super) async fn trim_covering(
        &self,
        bases: &Bases,
        needed: u64,
        keep: Option<&str>,
    ) -> Result<u64> {
        let ranks = self.queue().ranks.clone();
        let order = |projects: &Projects| ranks.eviction_order(projects);
        bases.trim_covering(needed, keep, order).await
    }

    /// Give back prepared environments in the background when that can free
    /// what is short. Unused bases go at a later refusal.
    pub(super) fn relieve(
        self: &Arc<Self>,
        bases: Bases,
        shortage: Shortage,
        stop: CancellationToken,
    ) {
        {
            let mut queue = self.queue();
            queue.paused_until = Some(Instant::now() + PRESSURE_PAUSE);
            if queue.relieving {
                return;
            }
            queue.relieving = true;
        }
        let warmer = self.clone();
        tokio::spawn(async move {
            if let Err(error) = warmer.release(&bases, shortage, &stop).await {
                tracing::warn!(status = error.status, message = %error.message, "Prepared native environments could not make room");
            }
            warmer.queue().relieving = false;
        });
    }

    async fn release(
        &self,
        bases: &Bases,
        shortage: Shortage,
        stop: &CancellationToken,
    ) -> Result<()> {
        let needed = shortage.needed();
        let stopped = self.interrupt_where(|copy| !copy.awaited()).await
            | crate::project_archives::stop_prefetch(&bases.state).await?;
        // A build that starts wait for keeps running and its base keeps the space,
        // so the conversation that grows now does not wait for it.
        if stopped {
            // The shortfall included their reservations. If it persists, the
            // manager repeats the request and prepared environments go then.
            return Ok(());
        }
        let mut delay = FIRST_RETRY;
        while !stop.is_cancelled() {
            match storage_gate(bases, "") {
                Ok(owner) => {
                    let unused = bases.unused_bytes(None).await?;
                    let archives = shortage.archive_bytes(&bases.data, &bases.state, unused);
                    let other = unused.saturating_add(archives.await?);
                    let withdrawn = self.withdraw_covering(bases, needed, other, None)?;
                    let mut evicted = Evicted::default();
                    if withdrawn.is_empty() {
                        let ranks = self.queue().ranks.clone();
                        let order = |projects: &Projects| ranks.eviction_order(projects);
                        evicted = bases.evict_covering(needed, order).await?;
                        if evicted.is_empty() {
                            shortage
                                .reclaim_archives(&bases.data, &bases.state, unused)
                                .await?;
                        }
                    }
                    evicted.spares.extend(withdrawn);
                    let _deleting = self.deleting();
                    drop(owner);
                    let worker = bases.clone();
                    return low_priority(async move { worker.delete_evicted(evicted).await }).await;
                }
                Err(error) if error.is_conflict() => {
                    pause(delay, stop, None).await;
                    delay = (delay * 2).min(LAST_RETRY);
                }
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    async fn work(
        self: Arc<Self>,
        bases: Bases,
        budget: Arc<Mutex<Budget>>,
        stop: CancellationToken,
    ) {
        let mut contention = FIRST_RETRY;
        loop {
            self.synchronize_demand(&bases).await;
            let Some(job) = self.next(&stop) else {
                return;
            };

            let started = Instant::now();
            let step = match &job {
                Some(job) => self.prepare(&bases, &budget, &stop, job).await,
                None => self.shrink(&bases, &budget).await,
            };
            let key = job.as_ref().map(|job| job.key.clone()).unwrap_or_default();
            let key = key.as_str();
            match step {
                Ok(Step::Busy) => {
                    self.retry(job);
                    pause(contention, &stop, Some(&self.wake)).await;
                    contention = (contention * 2).min(LAST_RETRY);
                    continue;
                }
                Ok(Step::Settled) => {
                    self.queue().failures.remove(key);
                }
                Ok(Step::NoRoom) => {
                    tracing::debug!(key, "Native preparation deferred without spare capacity");
                    let mut queue = self.queue();
                    queue.defer(key);
                    queue.park(job);
                }
                Ok(Step::Interrupted) => self.retry(job),
                Err(error) => {
                    let seconds = {
                        let mut queue = self.queue();
                        queue.park(job);
                        queue.back_off(key)
                    };
                    tracing::warn!(key, retry_seconds = seconds, status = error.status, message = %error.message, "Native base warming failed; publication was not completed");
                }
            }
            contention = FIRST_RETRY;

            // Keep most of the pool's bandwidth for conversations that run.
            let elapsed = started.elapsed();
            if !self.capacity.lock().await.attempts.is_empty() {
                pause((elapsed * 3).min(LAST_RETRY), &stop, None).await;
            }
        }
    }

    /// The best job, `Some(None)` for a room check, or none once idle.
    #[allow(clippy::option_option)]
    fn next(&self, stop: &CancellationToken) -> Option<Option<Job>> {
        let mut queue = self.queue();
        if queue.paused() {
            let jobs = std::mem::take(&mut queue.jobs);
            for job in jobs {
                queue.park(Some(job));
            }
        }
        if stop.is_cancelled() {
            queue.jobs.clear();
            queue.check_room = false;
        }
        if queue.jobs.is_empty() {
            if std::mem::take(&mut queue.check_room) {
                return Some(None);
            }
            queue.running = false;
            return None;
        }
        let best = queue.best();
        Some(Some(queue.jobs.remove(best)))
    }

    fn retry(&self, job: Option<Job>) {
        let mut queue = self.queue();
        match job {
            Some(job) => {
                if !queue.jobs.iter().any(|queued| queued.key == job.key) {
                    queue.jobs.insert(0, job);
                }
            }
            None => queue.check_room = true,
        }
    }

    async fn synchronize_demand(&self, bases: &Bases) {
        let path = bases.state.join(DEMAND);
        if !self.queue().demand_loaded {
            let saved: HashMap<String, Start> = tokio::fs::read(&path)
                .await
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default();
            let mut queue = self.queue();
            for (id, start) in saved {
                queue.ranks.demand.entry(id).or_insert(start);
            }
            queue.trim_demand();
            queue.demand_loaded = true;
            let catalogue = std::mem::take(&mut queue.unranked_catalogue);
            queue.rank_jobs(catalogue, false);
        }
        let demand = {
            let mut queue = self.queue();
            if !std::mem::take(&mut queue.demand_changed) {
                return;
            }
            queue.ranks.demand.clone()
        };
        // Losing this record only loses an ordering hint.
        let saved = match serde_json::to_vec(&demand) {
            Ok(bytes) => super::atomic_write(&path, &bytes).await,
            Err(error) => Err(error.into()),
        };
        if let Err(error) = saved {
            tracing::debug!(status = error.status, "Native project demand was not saved");
        }
    }

    async fn gate(&self, bases: &Bases, budget: &Mutex<Budget>, key: &str) -> Result<Option<Gate>> {
        // The budget lock orders this step with a node budget change.
        let limits = budget.lock().await;
        match storage_gate(bases, key) {
            Ok(owner) => Ok(Some(Gate {
                _owner: Box::new(owner),
                limit: disk_limit(&limits),
            })),
            Err(error) if error.is_conflict() => {
                #[cfg(test)]
                self.foreground_deferred.notify_one();
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    /// As `gate`, in turn with the other foreground operations, or none once
    /// stopped: whoever stops this work can hold the gate until it has settled.
    async fn foreground_gate(
        &self,
        bases: &Bases,
        budget: &Mutex<Budget>,
        key: &str,
        stop: &CancellationToken,
    ) -> Result<Option<Gate>> {
        let owner = tokio::select! {
            biased;
            () = stop.cancelled() => return Ok(None),
            owner = disk::observed_lock(&bases.state, "native_storage_base_build", key) => owner?,
        };
        Ok(Some(Gate {
            _owner: Box::new(owner),
            limit: disk_limit(&*budget.lock().await),
        }))
    }

    fn copying(&self, stop: &CancellationToken, urgency: Option<&Arc<Urgency>>) -> Copying<'_> {
        let stop = stop.child_token();
        let mut queue = self.queue();
        queue.last_copy += 1;
        let id = queue.last_copy;
        let copy = RunningCopy {
            stop: stop.clone(),
            urgency: urgency.cloned(),
            base_bytes: 0,
        };
        queue.copying.insert(id, copy);
        drop(queue);
        Copying {
            warmer: self,
            id,
            stop,
        }
    }

    /// What admitted builds will add to the cache. One that was stopped adds nothing.
    fn unpublished_bytes(&self) -> u64 {
        let queue = self.queue();
        let running = queue
            .copying
            .values()
            .filter(|copy| !copy.stop.is_cancelled());
        running.fold(0, |total, copy| total.saturating_add(copy.base_bytes))
    }

    fn deleting(&self) -> Deleting<'_> {
        self.queue().deleting += 1;
        Deleting(self)
    }

    /// Room beyond every active grant. The caller owns the storage gate.
    async fn room(&self, bases: &Bases, limit: u64, policy: &Policy) -> Result<u64> {
        let capacity = self.capacity.lock().await.clone();
        let (data, state, policy) = (bases.data.clone(), bases.state.clone(), policy.clone());
        tokio::task::spawn_blocking(move || {
            super::service::background_headroom(&data, &state, &capacity, limit, &policy)
        })
        .await
        .map_err(Error::internal)?
    }

    async fn prepare(
        &self,
        bases: &Bases,
        budget: &Mutex<Budget>,
        stop: &CancellationToken,
        job: &Job,
    ) -> Result<Step> {
        let limit = disk_limit(&*budget.lock().await);
        let last = {
            let queue = self.queue();
            let start = queue.ranks.demand.get(&job.demand);
            start.map(|start| start.disk_mi_b)
        };
        let Some(job) = job.clone().within(bases, limit, last)? else {
            return Ok(Step::Settled);
        };
        if !bases.can_warm(&job.archives, job.disk_mib).await? {
            return Ok(Step::Settled);
        }

        let ready = loop {
            let lead = match self.builds.lead(&job.key, stop) {
                Ok(lead) => lead,
                Err(finished) => {
                    #[cfg(test)]
                    self.foreground_deferred.notify_one();
                    // A start builds it: only its result is needed here.
                    finished.cancelled().await;
                    if stop.is_cancelled() {
                        return Ok(Step::Interrupted);
                    }
                    continue;
                }
            };
            // Only the leader publishes this base, so it cannot appear after this
            // lookup. The first one after a restart hashes the whole base.
            let (reader, wanted) = (bases.clone(), job.clone());
            let stored =
                low_priority(async move { reader.lookup(&wanted.archives, wanted.disk_mib).await })
                    .await?;
            if let Some(ready) = stored {
                break ready;
            }
            let (reader, archives) = (bases.clone(), job.archives.clone());
            let reading = lead.stop.clone();
            let expansion =
                low_priority(async move { reader.expansion(&archives, &reading).await }).await?;
            let Some(expanded) = expansion else {
                return Ok(Step::Settled);
            };
            let prepared = self.prepare_base(bases, budget, &lead, &job, expanded);
            match prepared.await? {
                Prepared::Ready(ready) => break *ready,
                Prepared::Stopped(step) => return Ok(step),
            }
        };

        // A start can still use an older revision than the catalogue. Its base
        // is worth keeping, an environment nobody else will claim is not.
        let ranks = self.queue().ranks.clone();
        if ranks.outdated(ready.projects()) {
            // Or the start is ahead of the catalogue: its next refresh decides.
            let mut queue = self.queue();
            queue.claimed.remove(&ready.key);
            queue.park(Some(job));
            return Ok(Step::Settled);
        }
        if !spares::is_prepared(&bases.state, &ready.key)? {
            let step = self
                .prepare_spare(bases, budget, stop, &job, &ready)
                .await?;
            if !matches!(step, Step::Settled) {
                return Ok(step);
            }
        }
        self.queue().claimed.remove(&ready.key);
        self.retire_superseded(bases, budget, &ready).await
    }

    /// Have the base of a start that found none built once, for every start that
    /// waits for it. Returning without a base is not an error: the caller then
    /// expands its archives privately, within its own reservation. `progress`
    /// receives the number of steps that the build has made meanwhile.
    pub(super) async fn share(
        self: &Arc<Self>,
        bases: &Bases,
        archives: Vec<Archive>,
        disk_mib: u64,
        budget: &Arc<Mutex<Budget>>,
        stop: &CancellationToken,
        progress: &(dyn Fn(u64) + Sync),
    ) -> Result<()> {
        // Without shared blocks a base costs one more copy than it saves.
        if !Bases::eligible(&archives, disk_mib) || !bases.reflink_enabled().await? {
            return Ok(());
        }
        let limit = disk_limit(&*budget.lock().await);
        let job = Job::new(bases, archives, disk_mib)?;
        let Some(job) = job.within(bases, limit, Some(disk_mib))? else {
            return Ok(());
        };

        // Each start decides this for its own grant, before it leads or joins a
        // build that would serve the grants of others.
        let reading = stop.child_token();
        let _reading = reading.clone().drop_guard();
        let Some(expanded) = bases.expansion(&job.archives, &reading).await? else {
            return Ok(());
        };
        if !bases.serves(expanded, disk_mib) {
            return Ok(());
        }

        while !stop.is_cancelled() {
            let (mut waiting, lead) = self.builds.board(&job.key, stop);
            if let Some(lead) = lead {
                let (warmer, bases, budget) = (self.clone(), bases.clone(), budget.clone());
                let job = job.clone();
                tokio::spawn(async move {
                    let build = warmer.build_for_start(&bases, &budget, &lead, &job, expanded);
                    let built = build.await;
                    if let Err(error) = built {
                        tracing::warn!(key = job.key, status = error.status, message = %error.message, "Shared native base was not built");
                    }
                });
            }
            if waiting.finished(progress).await
                || bases.lookup(&job.archives, job.disk_mib).await?.is_some()
            {
                break;
            }
        }
        Ok(())
    }

    pub(super) fn want(self: &Arc<Self>, archives: &[Archive]) -> Wanted {
        let projects = projects(archives);
        let wanted = &mut self.queue().ranks.wanted;
        let alone = !wanted.contains(&projects);
        wanted.push(projects.clone());
        Wanted {
            warmer: self.clone(),
            projects,
            alone,
        }
    }

    async fn build_for_start(
        &self,
        bases: &Bases,
        budget: &Mutex<Budget>,
        lead: &Lead,
        job: &Job,
        expanded: u64,
    ) -> Result<()> {
        // Another build may have published it before this one began.
        let stored = bases.lookup(&job.archives, job.disk_mib).await?;
        if stored.is_none() {
            self.prepare_base(bases, budget, lead, job, expanded)
                .await?;
        }
        Ok(())
    }

    /// Work for later starts yields to everything else. Once a start waits for
    /// it, the remaining steps take their turn as that start's own would.
    async fn prepare_base(
        &self,
        bases: &Bases,
        budget: &Mutex<Budget>,
        lead: &Lead,
        job: &Job,
        expanded: u64,
    ) -> Result<Prepared> {
        let policy = saved_policy(bases).await?;
        // At most one round for free space and one for the cache budget.
        for _ in 0..3 {
            let gate = if lead.urgency.raised() {
                self.foreground_gate(bases, budget, &job.key, &lead.stop)
                    .await?
            } else {
                self.gate(bases, budget, &job.key).await?
            };
            // An abandoned build may not make others give way any more.
            if lead.stop.is_cancelled() {
                return Ok(Prepared::Stopped(Step::Interrupted));
            }
            let Some(gate) = gate else {
                return Ok(Prepared::Stopped(Step::Busy));
            };
            // The starts may have come or gone during the wait for the gate.
            let awaited = lead.urgency.raised();
            // Foreground work can have asked for the space since this job began.
            if !awaited && self.queue().paused() {
                return Ok(Prepared::Stopped(Step::Interrupted));
            }
            let ranks = self.queue().ranks.clone();
            let demand = if awaited {
                u64::MAX
            } else {
                ranks.last_start(&job.demand)
            };
            let mut room = self.room(bases, gate.limit, &policy).await?;
            if !awaited && !self.capacity.lock().await.attempts.is_empty() {
                // Leave most of it to the conversations that run now.
                room /= super::ROOM_SHARE;
            }
            let copying = self.copying(&lead.stop, Some(&lead.urgency));
            let admission = bases
                .admit_build(
                    &job.archives,
                    job.disk_mib,
                    expanded,
                    Space {
                        limit: gate.limit,
                        room,
                        building: self.unpublished_bytes(),
                    },
                    |base| {
                        let replaced = gate.limit >= CATALOGUE_MIB * disk::MIB
                            && base_sizes(base.disk_mib()).next() != Some(base.disk_mib());
                        if replaced {
                            return Some(Eviction::Obsolete);
                        }
                        ranks.evictable(base.projects(), demand).map(|order| {
                            if order == OBSOLETE {
                                Eviction::Obsolete
                            } else {
                                Eviction::LessUsed(order)
                            }
                        })
                    },
                )
                .await?;
            if let BuildAdmission::Admitted(build) = &admission {
                copying.set_base_bytes(build.required);
            }
            drop(gate);

            let build = match admission {
                BuildAdmission::Refused => return Ok(Prepared::Stopped(Step::NoRoom)),
                BuildAdmission::Evicted(evicted) => {
                    let worker = bases.clone();
                    let deleting = async move { worker.delete_evicted(evicted).await };
                    isolated(lead.urgency.raised(), deleting).await?;
                    continue;
                }
                BuildAdmission::Admitted(mut build) => {
                    build.urgency = lead.urgency.clone();
                    build
                }
            };
            let (worker, archives, build_stop) =
                (bases.clone(), job.archives.clone(), copying.stop.clone());
            let build_policy = policy.clone();
            let (build, filled) = isolated(lead.urgency.raised(), async move {
                let filled = worker
                    .fill_build(&build, &archives, &build_policy, &build_stop)
                    .await;
                Ok((build, filled))
            })
            .await?;

            let published = match filled {
                Ok(Some(ready)) => self.publish(bases, budget, &copying, &build, ready).await,
                Ok(None) => Ok(Prepared::Stopped(Step::NoRoom)),
                Err(error) => Err(error),
            };
            let worker = bases.clone();
            let abandoning = async move { worker.abandon_build(build).await };
            isolated(lead.urgency.raised(), abandoning).await?;
            if copying.stop.is_cancelled() {
                return Ok(Prepared::Stopped(Step::Interrupted));
            }
            return published;
        }
        Ok(Prepared::Stopped(Step::NoRoom))
    }

    async fn publish(
        &self,
        bases: &Bases,
        budget: &Mutex<Budget>,
        copying: &Copying<'_>,
        build: &super::bases::Build,
        ready: Ready,
    ) -> Result<Prepared> {
        let mut delay = FIRST_RETRY / 4;
        while !copying.stop.is_cancelled() {
            let gate = if build.urgency.raised() {
                self.foreground_gate(bases, budget, &ready.key, &copying.stop)
                    .await?
            } else {
                self.gate(bases, budget, &ready.key).await?
            };
            if let Some(_gate) = gate {
                let published = bases.publish_build(build, &ready).await;
                // From here on the cache itself counts what was published.
                copying.set_base_bytes(0);
                return Ok(if published? {
                    Prepared::Ready(Box::new(ready))
                } else {
                    Prepared::Stopped(Step::NoRoom)
                });
            }
            pause(delay, &copying.stop, None).await;
            delay = (delay * 2).min(Duration::from_secs(1));
        }
        Ok(Prepared::Stopped(Step::Interrupted))
    }

    async fn prepare_spare(
        &self,
        bases: &Bases,
        budget: &Mutex<Budget>,
        stop: &CancellationToken,
        job: &Job,
        ready: &Ready,
    ) -> Result<Step> {
        if !spares::supported(&bases.state)? {
            return Ok(Step::Settled);
        }
        let policy = saved_policy(bases).await?;
        let ranks = self.queue().ranks.clone();
        let demand = ranks.last_start(&job.demand);
        for _ in 0..2 {
            let Some(gate) = self.gate(bases, budget, &ready.key).await? else {
                return Ok(Step::Busy);
            };
            if self.queue().paused() {
                return Ok(Step::Interrupted);
            }
            let room = self.room(bases, gate.limit, &policy).await?;
            let copying = self.copying(stop, None);
            let admission = spares::admit(bases, ready, room, |spare: &Spare| {
                ranks.evictable(&spare.projects, demand)
            })
            .await?;
            drop(gate);

            match admission {
                spares::Admission::Present => return Ok(Step::Settled),
                spares::Admission::Refused => return Ok(Step::NoRoom),
                spares::Admission::Evicted(withdrawn) => {
                    let state = bases.state.clone();
                    low_priority(async move { spares::delete(&state, withdrawn).await }).await?;
                }
                spares::Admission::Admitted(building) => {
                    let (worker, copy_policy, copy_stop) =
                        (bases.clone(), policy.clone(), copying.stop.clone());
                    let filled = low_priority(async move {
                        spares::fill(&worker, *building, &copy_policy, &copy_stop).await
                    })
                    .await;
                    return match filled {
                        Err(_) if copying.stop.is_cancelled() => Ok(Step::Interrupted),
                        result => result.map(|()| Step::Settled),
                    };
                }
            }
        }
        Ok(Step::NoRoom)
    }

    /// The previous revision's spare leaves only once this one is ready.
    async fn retire_superseded(
        &self,
        bases: &Bases,
        budget: &Mutex<Budget>,
        ready: &Ready,
    ) -> Result<Step> {
        if !spares::any_where(&bases.state, |spare| spares::superseded(spare, ready))? {
            return Ok(Step::Settled);
        }
        let Some(gate) = self.gate(bases, budget, &ready.key).await? else {
            return Ok(Step::Busy);
        };
        let withdrawn =
            spares::withdraw_where(&bases.state, |spare| spares::superseded(spare, ready))?;
        let _deleting = self.deleting();
        drop(gate);
        let state = bases.state.clone();
        low_priority(async move { spares::delete(&state, withdrawn).await }).await?;
        Ok(Step::Settled)
    }

    /// Grants issued since preparation can leave less room than the spares
    /// hold. Remove the least used ones until they hold no more than remains,
    /// and whatever an earlier removal could not finish.
    async fn shrink(&self, bases: &Bases, budget: &Mutex<Budget>) -> Result<Step> {
        let idle = self.capacity.lock().await.attempts.is_empty();
        let needed = if idle {
            spares::any_unfinished(&bases.state)?
        } else {
            spares::any(&bases.state)?
        };
        if !needed {
            return Ok(Step::Settled);
        }
        let policy = saved_policy(bases).await?;
        let ranks = self.queue().ranks.clone();
        let Some(gate) = self.gate(bases, budget, "").await? else {
            return Ok(Step::Busy);
        };
        let room = if idle {
            u64::MAX
        } else {
            self.room(bases, gate.limit, &policy).await?
        };
        let withdrawn = spares::withdraw_excess(&bases.state, room, |spare| {
            ranks.eviction_order(&spare.projects)
        })?;
        let _deleting = self.deleting();
        drop(gate);
        let state = bases.state.clone();
        low_priority(async move { spares::delete(&state, withdrawn).await }).await?;
        Ok(Step::Settled)
    }
}

impl Queue {
    fn paused(&self) -> bool {
        self.paused_until
            .is_some_and(|until| until > Instant::now())
    }

    fn accept(&mut self, mut jobs: Vec<Job>, catalogue: Option<&[Archive]>) {
        if let Some(archives) = catalogue {
            self.ranks.catalogue = archives
                .iter()
                .map(|archive| (archive.project_id.clone(), archive.hash.clone()))
                .collect();
            self.check_room = !self.failing("");
            for job in std::mem::take(&mut self.parked) {
                if self.failing(&job.key) {
                    self.parked.push(job);
                } else if !self.ranks.outdated(&projects(&job.archives)) {
                    jobs.push(job);
                }
            }
            let kept = self.parked.len().saturating_sub(MAX_JOBS);
            self.parked.drain(..kept);
        }
        self.rank_jobs(jobs, catalogue.is_none());
    }

    fn rank_jobs(&mut self, jobs: Vec<Job>, local_start: bool) {
        for job in jobs {
            if local_start {
                self.failures.remove(&job.key);
                self.parked.retain(|parked| parked.key != job.key);
                self.used(&job.demand, job.requested_mib);
            }
            if !self.failing(&job.key) && !self.jobs.iter().any(|queued| queued.key == job.key) {
                self.jobs.push(job);
            }
        }
        while self.jobs.len() > MAX_JOBS {
            let worst = self.worst();
            self.jobs.remove(worst);
        }
    }

    fn park(&mut self, job: Option<Job>) {
        if let Some(job) = job
            && !self.parked.iter().any(|parked| parked.key == job.key)
        {
            self.parked.push(job);
        }
    }

    fn failing(&self, key: &str) -> bool {
        self.failures
            .get(key)
            .is_some_and(|failure| failure.retry_at > Instant::now())
    }

    fn used(&mut self, id: &str, disk_mi_b: u64) {
        // Two starts in one millisecond still have an order.
        let latest = self.ranks.demand.values().map(|start| start.at).max();
        let now = u64::try_from(crate::config::now()).unwrap_or(0);
        let at = now.max(latest.unwrap_or(0).saturating_add(1));
        self.ranks
            .demand
            .insert(id.to_owned(), Start { at, disk_mi_b });
        self.demand_changed = true;
        self.trim_demand();
    }

    fn trim_demand(&mut self) {
        while self.ranks.demand.len() > MAX_REMEMBERED {
            let oldest = self
                .ranks
                .demand
                .iter()
                .min_by_key(|(_, start)| start.at)
                .map(|(id, _)| id.clone());
            let Some(oldest) = oldest else { break };
            self.ranks.demand.remove(&oldest);
        }
    }

    fn order(&self, index: usize) -> (u64, Reverse<usize>) {
        let last = self.ranks.last_start(&self.jobs[index].demand);
        (last, Reverse(index))
    }

    fn best(&self) -> usize {
        (0..self.jobs.len())
            .max_by_key(|index| self.order(*index))
            .unwrap_or(0)
    }

    fn worst(&self) -> usize {
        (0..self.jobs.len())
            .min_by_key(|index| self.order(*index))
            .unwrap_or(0)
    }

    fn failure(&mut self, key: &str) -> &mut Failure {
        if self.failures.len() >= MAX_REMEMBERED && !self.failures.contains_key(key) {
            let oldest = self
                .failures
                .iter()
                .min_by_key(|(_, failure)| failure.retry_at)
                .map(|(key, _)| key.clone());
            if let Some(key) = oldest {
                self.failures.remove(&key);
            }
        }
        self.failures.entry(key.to_owned()).or_insert(Failure {
            attempts: 0,
            retry_at: Instant::now(),
        })
    }

    fn defer(&mut self, key: &str) {
        let failure = self.failure(key);
        let delay = NO_ROOM_RETRY * (1 << failure.attempts.min(4));
        failure.attempts = failure.attempts.saturating_add(1);
        failure.retry_at = Instant::now() + delay.min(LAST_NO_ROOM_RETRY);
    }

    fn back_off(&mut self, key: &str) -> u64 {
        let failure = self.failure(key);
        failure.attempts = failure.attempts.saturating_add(1).min(6);
        let seconds = if failure.attempts >= 6 {
            3600
        } else {
            10u64 << (failure.attempts - 1)
        };
        failure.retry_at = Instant::now() + Duration::from_secs(seconds);
        seconds
    }
}

fn projects(archives: &[Archive]) -> Vec<(String, String)> {
    let mut projects: Vec<_> = archives
        .iter()
        .map(|archive| (archive.project_id.clone(), archive.hash.clone()))
        .collect();
    projects.sort();
    projects
}

fn disk_limit(budget: &Budget) -> u64 {
    budget.limits.disk_mi_b.saturating_mul(disk::MIB)
}

/// Yield to foreground intent before trying the gate itself.
fn storage_gate(bases: &Bases, key: &str) -> Result<disk::StorageOwnership> {
    let _priority = crate::file_lock::exclusive(
        &bases.state.join("storage-foreground.lock"),
        "Foreground storage is waiting.",
    )?;
    disk::try_storage_lock(
        &bases.state,
        "native_storage_base_warmer",
        key,
        "Native storage is busy.",
    )
}

async fn saved_policy(bases: &Bases) -> Result<Policy> {
    match tokio::fs::read(bases.state.join("storage-policy.json")).await {
        Ok(bytes) => Ok(crate::storage::policy::saved(&bytes)?),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Policy::default()),
        Err(error) => Err(error.into()),
    }
}

async fn pause(delay: Duration, stop: &CancellationToken, wake: Option<&Notify>) {
    tokio::select! {
        () = stop.cancelled() => {}
        () = tokio::time::sleep(delay) => {}
        () = async {
            match wake {
                Some(wake) => wake.notified().await,
                None => std::future::pending().await,
            }
        } => {}
    }
}

async fn low_priority<T: Send + 'static>(
    operation: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    isolated(false, operation).await
}

/// Run copies and deletions on their own runtime. Unless a start waits for them,
/// its filesystem workers and child processes inherit the lowest CPU and disk
/// priority of this thread; the controller's shared threads never change theirs.
async fn isolated<T: Send + 'static>(
    awaited: bool,
    operation: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    const IOPRIO_WHO_PROCESS: libc::c_int = 1;
    const IOPRIO_IDLE: libc::c_int = 3 << 13;

    let (send, receive) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("native-prepare".into())
        .spawn(move || {
            // Priority is an optimization. Failure to lower it is harmless.
            if !awaited {
                unsafe {
                    libc::setpriority(libc::PRIO_PROCESS, 0, 19);
                    libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, 0, IOPRIO_IDLE);
                }
            }
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(Error::from)
                .and_then(|runtime| runtime.block_on(operation));
            let _ = send.send(result);
        })?;
    receive.await.map_err(Error::internal)?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native::bases_tests::{fixture, warm_and_lookup, warm_budget};

    #[tokio::test]
    async fn a_stopped_build_leaves_the_cache_budget_to_the_others() {
        let (warmer, stop) = (Warmer::default(), CancellationToken::new());
        let (stopped, running) = (warmer.copying(&stop, None), warmer.copying(&stop, None));
        stopped.set_base_bytes(5);
        running.set_base_bytes(7);
        assert_eq!(warmer.unpublished_bytes(), 12);
        stopped.stop.cancel();
        assert_eq!(warmer.unpublished_bytes(), 7);
        running.set_base_bytes(0);
        assert_eq!(warmer.unpublished_bytes(), 0);
    }

    #[tokio::test]
    async fn stopping_unawaited_copies_does_not_wait_for_an_awaited_build() {
        let (warmer, stop) = (Warmer::default(), CancellationToken::new());
        let builds = Builds::default();
        let (_waiting, lead) = builds.board("awaited", &stop);
        let awaited = warmer.copying(&stop, Some(&lead.unwrap().urgency));
        let background = builds.lead("unawaited", &stop).ok().unwrap();
        let unawaited = warmer.copying(&stop, Some(&background.urgency));
        let copy = async {
            unawaited.stop.cancelled().await;
            drop(unawaited);
        };

        // Less than STOP_DEADLINE, after which every wait ends.
        let (stopped, ()) = tokio::time::timeout(STOP_DEADLINE / 2, async {
            tokio::join!(warmer.yield_unawaited_space(), copy)
        })
        .await
        .unwrap();
        assert!(stopped);
        assert!(!awaited.stop.is_cancelled());
    }

    #[tokio::test]
    async fn growth_takes_no_spare_when_stopping_a_copy_can_be_enough() {
        let (_root, bases, archive, policy) = fixture().await;
        let archives = std::slice::from_ref(&archive);
        let stop = CancellationToken::new();
        let ready = warm_and_lookup(&bases, archives, &policy, &stop).await;
        spares::record_ready(&bases.state, &ready).await;
        let warmer = Arc::new(Warmer::default());
        let relieve = async || {
            warmer.relieve(bases.clone(), Shortage::new(1, 0, 0), stop.clone());
            tokio::time::timeout(Duration::from_secs(20), warmer.wait_idle())
                .await
                .unwrap();
            spares::is_prepared(&bases.state, &ready.key).unwrap()
        };

        let copying = warmer.copying(&stop, None);
        let copy = async {
            copying.stop.cancelled().await;
            drop(copying);
        };
        let (kept, ()) = tokio::join!(relieve(), copy);
        assert!(kept);

        // The manager repeats a request that still does not fit.
        assert!(!relieve().await);
    }

    fn job(project: &str) -> Job {
        Job {
            archives: Vec::new(),
            disk_mib: CATALOGUE_MIB,
            requested_mib: CATALOGUE_MIB,
            key: project.into(),
            demand: demand_id([project].into_iter()),
        }
    }

    fn archive(project: &str, hash: &str) -> Archive {
        Archive {
            project_id: project.into(),
            revision: "a".repeat(40),
            origin_hash: None,
            key: "b".repeat(64),
            hash: hash.into(),
            bytes: 1,
            logical_bytes: 1,
        }
    }

    fn demand_of(ranks: &Ranks, project: &str) -> u64 {
        ranks.demand(&revision(project, "2"))
    }

    fn revision(project: &str, hash: &str) -> Vec<(String, String)> {
        vec![(project.into(), hash.into())]
    }

    #[test]
    fn started_projects_come_first_and_others_keep_the_catalogue_order() {
        let mut queue = Queue::default();
        let archives = ["a", "b", "c", "d"].map(|project| archive(project, "1"));
        queue.accept(vec![job("c")], None);
        queue.accept(vec![job("b")], None);
        queue.jobs.clear();
        let catalogue = ["a", "b", "c", "d"].map(job).to_vec();
        queue.accept(catalogue.clone(), Some(&archives));
        queue.accept(catalogue, Some(&archives));

        let mut order = Vec::new();
        while !queue.jobs.is_empty() {
            let best = queue.best();
            order.push(queue.jobs.remove(best).key);
        }
        assert_eq!(order, ["b", "c", "a", "d"]);
    }

    #[test]
    fn only_less_used_or_outdated_projects_make_way() {
        let mut queue = Queue::default();
        let archives = ["a", "b", "c"].map(|project| archive(project, "2"));
        queue.accept(vec![job("a")], Some(&archives));
        queue.used(&demand_id(["a"].into_iter()), CATALOGUE_MIB);
        queue.used(&demand_id(["b"].into_iter()), CATALOGUE_MIB);
        let ranks = &queue.ranks;
        let demand = |project: &str| demand_of(ranks, project);

        assert_eq!(ranks.evictable(&revision("c", "2"), demand("c")), None);
        assert_eq!(ranks.evictable(&revision("b", "2"), demand("a")), None);
        let (unused, older) = (
            ranks.evictable(&revision("c", "2"), demand("b")),
            ranks.evictable(&revision("a", "2"), demand("b")),
        );
        assert!(unused.is_some() && unused < older);
        assert_eq!(ranks.evictable(&revision("b", "1"), 0), Some(0));
        assert_eq!(ranks.evictable(&revision("gone", "1"), 0), Some(0));

        // A cold archive cache can hide the most used project for a while.
        queue.used(&demand_id(["cold"].into_iter()), CATALOGUE_MIB);
        let ranks = &queue.ranks;
        let cold = revision("cold", "1");
        assert_eq!(ranks.evictable(&cold, demand_of(ranks, "b")), None);
    }

    #[test]
    fn a_wanted_base_makes_way_for_no_other_and_goes_last() {
        let warmer = Arc::new(Warmer::default());
        let archives = [archive("a", "2")];
        warmer.queue().accept(Vec::new(), Some(&archives));
        let evictable = |project: &str, hash: &str| {
            let ranks = warmer.queue().ranks.clone();
            let projects = revision(project, hash);
            let order = ranks.eviction_order(&projects);
            (ranks.evictable(&projects, u64::MAX), order)
        };
        let unknown = [archive("new", "1")];
        assert_eq!(evictable("new", "1"), (Some(OBSOLETE), OBSOLETE));

        let (first, second) = (warmer.want(&unknown), warmer.want(&unknown));
        assert!(first.alone && !second.alone && warmer.want(&archives).alone);
        assert_eq!(evictable("new", "1"), (None, u64::MAX));
        assert_eq!(evictable("a", "1"), (Some(OBSOLETE), OBSOLETE));
        drop(first);
        assert_eq!(evictable("new", "1"), (None, u64::MAX));
        drop(second);
        assert_eq!(evictable("new", "1"), (Some(OBSOLETE), OBSOLETE));
    }

    #[test]
    fn refused_work_returns_with_a_later_catalogue_unless_it_is_outdated() {
        let mut queue = Queue::default();
        let current = [archive("a", "1")];
        queue.defer("a");
        let mut refused = job("a");
        refused.archives = current.to_vec();
        queue.park(Some(refused));
        queue.accept(Vec::new(), Some(&current));
        assert!(queue.jobs.is_empty());
        queue.failure("a").retry_at = Instant::now();
        queue.accept(Vec::new(), Some(&current));
        assert_eq!(queue.jobs.len(), 1);

        let refused = queue.jobs.pop();
        queue.park(refused);
        queue.accept(Vec::new(), Some(&[archive("a", "2")]));
        assert!(queue.jobs.is_empty() && queue.parked.is_empty());
    }

    #[test]
    fn refused_work_waits_and_a_start_retries_it_at_once() {
        let mut queue = Queue::default();
        let archives = [archive("a", "1")];
        queue.defer("a");
        queue.defer("a");
        let retry = queue.failures["a"].retry_at - Instant::now();
        assert!(retry > NO_ROOM_RETRY && retry <= NO_ROOM_RETRY * 2);
        queue.accept(vec![job("a")], Some(&archives));
        assert!(queue.jobs.is_empty());
        queue.accept(vec![job("a")], None);
        assert_eq!(queue.jobs.len(), 1);
        assert_eq!([queue.back_off("a"), queue.back_off("a")], [10, 20]);
    }

    #[tokio::test]
    async fn a_start_waits_for_space_that_a_deletion_is_freeing() {
        let warmer = Arc::new(Warmer::default());
        assert!(!warmer.interrupt().await);
        let deleting = warmer.deleting();
        let waiting = {
            let warmer = warmer.clone();
            tokio::spawn(async move { warmer.yield_space().await })
        };
        tokio::time::sleep(Duration::from_millis(20)).await;
        assert!(!waiting.is_finished());
        drop(deleting);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), waiting)
                .await
                .unwrap()
                .unwrap()
        );
    }

    #[tokio::test]
    async fn the_first_start_after_restart_keeps_saved_demand_bounded() {
        let (_root, bases, _, _) = fixture().await;
        let path = bases.state.join(DEMAND);
        let saved: HashMap<_, _> = (0..MAX_REMEMBERED)
            .map(|index| {
                (
                    index.to_string(),
                    Start {
                        at: index as u64 + 1,
                        disk_mi_b: CATALOGUE_MIB,
                    },
                )
            })
            .collect();
        std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();

        let warmer = Warmer::default();
        warmer.queue().accept(vec![job("new")], None);
        warmer.synchronize_demand(&bases).await;

        let merged: HashMap<String, Start> =
            serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        assert_eq!(merged.len(), MAX_REMEMBERED);
        assert!(merged.contains_key(&job("new").demand));
        assert!(!merged.contains_key("0"));
    }

    #[tokio::test]
    async fn the_first_catalogue_after_restart_keeps_local_favourites_beyond_the_job_limit() {
        let (_root, bases, local, _) = fixture().await;
        let previous = Warmer::default();
        let demand = job(&local.project_id).demand;
        previous.queue().used(&demand, CATALOGUE_MIB);
        previous.synchronize_demand(&bases).await;

        let mut archives: Vec<_> = (0..MAX_JOBS)
            .map(|_| Archive {
                project_id: crate::config::id(),
                ..local.clone()
            })
            .collect();
        archives.push(local);
        let warmer = Arc::new(Warmer::default());
        // Inspect the queue before any worker takes the best job.
        warmer.queue().running = true;
        warmer
            .enqueue(
                bases.clone(),
                serde_json::json!({
                    "archives": archives,
                    "diskMiB": CATALOGUE_MIB,
                    "individual": true,
                }),
                warm_budget(),
                CancellationToken::new(),
            )
            .await
            .unwrap();

        warmer.synchronize_demand(&bases).await;
        let queue = warmer.queue();
        assert_eq!(queue.jobs.len(), MAX_JOBS);
        assert_eq!(queue.jobs[queue.best()].demand, demand);
    }

    #[test]
    fn the_queue_and_demand_stay_bounded_and_drop_the_least_used() {
        let mut queue = Queue::default();
        queue.accept(vec![job("used")], None);
        queue.jobs.clear();
        let mut jobs: Vec<_> = (0..MAX_JOBS).map(|index| job(&index.to_string())).collect();
        jobs.push(job("used"));
        queue.accept(jobs, Some(&[]));
        assert_eq!(queue.jobs.len(), MAX_JOBS);
        assert!(queue.jobs.iter().any(|job| job.key == "used"));

        for index in 0..MAX_REMEMBERED {
            queue.used(&index.to_string(), CATALOGUE_MIB);
        }
        assert_eq!(queue.ranks.demand.len(), MAX_REMEMBERED);
        assert!(!queue.ranks.demand.contains_key(&job("used").demand));
    }

    #[tokio::test]
    async fn background_work_lowers_only_its_own_priority() {
        // The CPU priority, and the class above the bits of the disk priority.
        let priority = || unsafe {
            let cpu = libc::getpriority(libc::PRIO_PROCESS, 0);
            (cpu, libc::syscall(libc::SYS_ioprio_get, 1, 0) >> 13)
        };
        let before = priority();
        assert_ne!(before, (19, 3));
        for (awaited, expected) in [(false, (19, 3)), (true, before)] {
            let inside = isolated(awaited, async move {
                let worker = tokio::task::spawn_blocking(priority).await.unwrap();
                Ok((priority(), worker))
            })
            .await
            .unwrap();
            assert_eq!(inside, (expected, expected));
            assert_eq!(priority(), before);
        }
    }
}
