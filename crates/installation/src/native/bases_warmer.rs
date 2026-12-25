//! Background preparation of bases and environments, most used projects first.
//!
//! Selection and publication are short steps under the storage gate. Copies run
//! outside it at low priority, covered by a disk reservation, so a foreground
//! operation neither waits for one nor has to cancel it. Work that lacks space
//! or finds the gate busy backs off instead of polling.
use super::{
    bases::{Bases, BuildAdmission, CATALOGUE_MIB, Evicted, Eviction, Ready, base_sizes},
    capacity::{Capacity, Shortage},
    disk,
    spares::{self, Spare, SpareUse, Withdrawn},
};
use crate::{
    error::{Error, Result},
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
    demand_changed: bool,
    /// Bases whose spare was claimed and has not been replaced yet.
    claimed: HashSet<String>,
    paused_until: Option<Instant>,
    copying: Option<CancellationToken>,
    /// Withdrawn environments whose files are being deleted without the gate.
    deleting: usize,
    /// Compare existing spares with the current room once per catalogue.
    check_room: bool,
}

/// Which projects deserve space. Starts on this node decide; the catalogue
/// supplies current revisions and the order of never used projects.
#[derive(Clone, Default)]
struct Ranks {
    demand: HashMap<String, Start>,
    catalogue: HashMap<String, String>,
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
    stop: CancellationToken,
}

impl Drop for Copying<'_> {
    fn drop(&mut self) {
        self.stop.cancel();
        self.warmer.queue().copying = None;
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
    _owner: disk::StorageOwnership,
    limit: u64,
}

pub(crate) struct Warmer {
    queue: Lock<Queue>,
    capacity: Arc<Mutex<Capacity>>,
    wake: Notify,
    settled: Notify,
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
            #[cfg(test)]
            foreground_deferred: Notify::new(),
        }
    }

    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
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
        budget: Arc<Mutex<Value>>,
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

    /// Stop a running copy, then wait until its files and reservation are gone
    /// and running deletions have finished. Returns whether there was anything
    /// to wait for. The caller may hold the storage gate.
    pub(super) async fn interrupt(&self) -> bool {
        {
            let queue = self.queue();
            if queue.copying.is_none() && queue.deleting == 0 {
                return false;
            }
            if let Some(copying) = &queue.copying {
                copying.cancel();
            }
        }
        let settled = async {
            loop {
                let mut notified = std::pin::pin!(self.settled.notified());
                notified.as_mut().enable();
                {
                    let queue = self.queue();
                    if queue.copying.is_none() && queue.deleting == 0 {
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

    /// As `interrupt`, and leave the space to foreground work for a while.
    pub(super) async fn yield_space(&self) -> bool {
        self.queue().paused_until = Some(Instant::now() + PRESSURE_PAUSE);
        self.interrupt().await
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
        let stopped =
            self.interrupt().await | crate::project_archives::stop_prefetch(&bases.state).await?;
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
        budget: Arc<Mutex<Value>>,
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
            queue.demand_loaded = true;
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

    async fn gate(&self, bases: &Bases, budget: &Mutex<Value>, key: &str) -> Result<Option<Gate>> {
        // The budget lock orders this step with a node budget change.
        let limits = budget.lock().await;
        match storage_gate(bases, key) {
            Ok(owner) => Ok(Some(Gate {
                _owner: owner,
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

    fn copying(&self, stop: &CancellationToken) -> Copying<'_> {
        let stop = stop.child_token();
        self.queue().copying = Some(stop.clone());
        Copying { warmer: self, stop }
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
        budget: &Mutex<Value>,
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

        // The first lookup after a restart hashes the whole base.
        let (reader, wanted) = (bases.clone(), job.clone());
        let stored =
            low_priority(async move { reader.lookup(&wanted.archives, wanted.disk_mib).await })
                .await?;
        let ready = match stored {
            Some(ready) => ready,
            None => match self.prepare_base(bases, budget, stop, &job).await? {
                Prepared::Ready(ready) => *ready,
                Prepared::Stopped(step) => return Ok(step),
            },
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

    async fn prepare_base(
        &self,
        bases: &Bases,
        budget: &Mutex<Value>,
        stop: &CancellationToken,
        job: &Job,
    ) -> Result<Prepared> {
        let (reader, archives, reading) = (bases.clone(), job.archives.clone(), stop.clone());
        let expansion =
            low_priority(async move { reader.expansion(&archives, &reading).await }).await?;
        let Some(expanded) = expansion else {
            return Ok(Prepared::Stopped(Step::Settled));
        };

        let policy = saved_policy(bases).await?;
        let ranks = self.queue().ranks.clone();
        let demand = ranks.last_start(&job.demand);
        // At most one round for free space and one for the cache budget.
        for _ in 0..3 {
            let Some(gate) = self.gate(bases, budget, &job.key).await? else {
                return Ok(Prepared::Stopped(Step::Busy));
            };
            // Foreground work can have asked for the space since this job began.
            if self.queue().paused() {
                return Ok(Prepared::Stopped(Step::Interrupted));
            }
            let mut room = self.room(bases, gate.limit, &policy).await?;
            if !self.capacity.lock().await.attempts.is_empty() {
                // Leave most of it to the conversations that run now.
                room /= spares::ROOM_SHARE;
            }
            let copying = self.copying(stop);
            let admission = bases
                .admit_build(
                    &job.archives,
                    job.disk_mib,
                    expanded,
                    gate.limit,
                    room,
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
            drop(gate);

            let build = match admission {
                BuildAdmission::Refused => return Ok(Prepared::Stopped(Step::NoRoom)),
                BuildAdmission::Evicted(evicted) => {
                    let worker = bases.clone();
                    low_priority(async move { worker.delete_evicted(evicted).await }).await?;
                    continue;
                }
                BuildAdmission::Admitted(build) => build,
            };
            let (worker, archives, build_stop) =
                (bases.clone(), job.archives.clone(), copying.stop.clone());
            let build_policy = policy.clone();
            let (build, filled) = low_priority(async move {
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
            low_priority(async move { worker.abandon_build(build).await }).await?;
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
        budget: &Mutex<Value>,
        copying: &Copying<'_>,
        build: &super::bases::Build,
        ready: Ready,
    ) -> Result<Prepared> {
        let mut delay = FIRST_RETRY / 4;
        while !copying.stop.is_cancelled() {
            if let Some(_gate) = self.gate(bases, budget, &ready.key).await? {
                return Ok(if bases.publish_build(build, &ready).await? {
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
        budget: &Mutex<Value>,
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
            let copying = self.copying(stop);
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
        budget: &Mutex<Value>,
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
    async fn shrink(&self, bases: &Bases, budget: &Mutex<Value>) -> Result<Step> {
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
        for job in jobs {
            if catalogue.is_none() {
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

fn disk_limit(budget: &Value) -> u64 {
    budget["limits"]["diskMiB"]
        .as_u64()
        .unwrap_or(0)
        .saturating_mul(disk::MIB)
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

/// Run copies and deletions on their own runtime. Its filesystem workers and
/// child processes inherit the lowest CPU and disk priority of this thread; the
/// controller's shared threads never change theirs.
async fn low_priority<T: Send + 'static>(
    operation: impl Future<Output = Result<T>> + Send + 'static,
) -> Result<T> {
    const IOPRIO_WHO_PROCESS: libc::c_int = 1;
    const IOPRIO_IDLE: libc::c_int = 3 << 13;

    let (send, receive) = tokio::sync::oneshot::channel();
    std::thread::Builder::new()
        .name("native-prepare".into())
        .spawn(move || {
            // Priority is an optimization. Failure to lower it is harmless.
            unsafe {
                libc::setpriority(libc::PRIO_PROCESS, 0, 19);
                libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, 0, IOPRIO_IDLE);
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

    #[tokio::test]
    async fn growth_takes_no_spare_when_stopping_a_copy_can_be_enough() {
        let (_root, bases, archive, policy) = crate::native::bases_tests::fixture().await;
        let archives = std::slice::from_ref(&archive);
        let stop = CancellationToken::new();
        bases
            .warm(archives, 128, 16 * 1024 * disk::MIB, &policy, &stop)
            .await
            .unwrap();
        let ready = bases.lookup(archives, 128).await.unwrap().unwrap();
        spares::record_ready(&bases.state, &ready).await;
        let warmer = Arc::new(Warmer::default());
        let relieve = async || {
            warmer.relieve(bases.clone(), Shortage::new(1, 0, 0), stop.clone());
            tokio::time::timeout(Duration::from_secs(20), warmer.wait_idle())
                .await
                .unwrap();
            spares::is_prepared(&bases.state, &ready.key).unwrap()
        };

        let copying = warmer.copying(&stop);
        let copy = async {
            copying.stop.cancelled().await;
            drop(copying.warmer.copying(&stop));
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
        let nice = || unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
        let before = nice();
        let inside = low_priority(async move {
            let worker = tokio::task::spawn_blocking(nice).await.unwrap();
            Ok((nice(), worker))
        })
        .await
        .unwrap();
        assert_eq!(inside, (19, 19));
        assert_eq!(nice(), before);
    }
}
