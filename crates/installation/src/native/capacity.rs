//! Native observations and manager-issued allowances; workloads cannot grant space.
use super::disk_recovery::{self, Recovery};
use crate::{
    background_jobs::{Outcome, Receipt},
    error::{Error, Result},
    nodes::disk_capacity::{
        ExclusivePoolUsage, GrowthRequest, MIB, Observation, RECLAIMABLE_FRESH_MS,
        ReclaimableFootprint, RetainedQuota,
    },
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

/// What an operation lacks. Archives and idle disks count towards the node's
/// budget wherever they are, but only free the filesystem that holds them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Shortage {
    pub logical: u64,
    pub physical: u64,
}

impl Shortage {
    /// `demand` against headroom that is negative when already overdrawn.
    pub(super) fn new(demand: u64, logical: i128, physical: i128) -> Self {
        let missing = |available: i128| {
            let missing = (i128::from(demand) - available).max(0);
            u64::try_from(missing).unwrap_or(u64::MAX)
        };
        Self {
            logical: missing(logical),
            physical: missing(physical),
        }
    }

    pub(super) fn needed(self) -> u64 {
        self.logical.max(self.physical)
    }

    /// What cached archives must cover beside the `unused` bytes of bases.
    /// Nothing when they are on another disk and the pool itself is too full.
    fn due_from_archives(self, unused: u64, share_pool: bool) -> u64 {
        if share_pool {
            self.needed()
        } else if self.physical > unused {
            0
        } else {
            self.logical
        }
    }

    /// Cached archives that `reclaim_archives` could take.
    pub(super) async fn archive_bytes(self, data: &Path, state: &Path, unused: u64) -> Result<u64> {
        if self.due_from_archives(unused, archives_share_pool(data, state)) == 0 {
            return Ok(0);
        }
        crate::project_archives::reclaimable(data).await
    }

    /// The caller owns the storage gate.
    pub(super) async fn reclaim_archives(
        self,
        data: &Path,
        state: &Path,
        unused: u64,
    ) -> Result<u64> {
        let needed = self.due_from_archives(unused, archives_share_pool(data, state));
        crate::project_archives::reclaim_covering(data, state, needed, unused).await
    }
}

/// Installed nodes keep the pool on a filesystem of its own.
pub(super) fn archives_share_pool(data: &Path, state: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    let device = |path: &Path| std::fs::metadata(path).ok().map(|path| path.dev());
    let pool = device(&super::workspace::data_root(state));
    pool.is_some() && pool == device(data)
}

#[derive(Clone)]
pub(super) struct Allowance {
    pub run: String,
    pub bytes: u64,
    pub requested: bool,
    deferred_grant: bool,
    pub reason: String,
    notice: Option<(u64, u8, String, u64)>,
    last_notice_at: i64,
    recovery: Recovery,
    job_probes: HashMap<String, Arc<tokio::sync::OnceCell<()>>>,
    recovery_requested: bool,
    process_exited: bool,
    recovery_notice: Option<Arc<Value>>,
    recovery_notice_published: bool,
    publishing_recovery_notice: bool,
}

impl Allowance {
    fn requests_reactive_growth(&self) -> bool {
        !self.process_exited && self.recovery_requested && self.recovery.may_request()
    }

    fn requests_ordinary_growth(&self) -> bool {
        self.requested || self.deferred_grant
    }
}

#[derive(Clone)]
pub(super) struct Capacity {
    /// The installation's first growth reply has arrived since this
    /// controller started. Its task limit governs every growth request.
    pub configured: bool,
    pub attempts: HashMap<String, Allowance>,
    retired_recovery: HashMap<String, (Instant, Recovery)>,
    max_task_bytes: u64,
    measure_reclaimable: bool,
    reclamation_runs: Arc<[String]>,
    reclamation: Arc<Mutex<ReclamationScan>>,
    dedupe: Arc<super::dedupe::Maintenance>,
    reclamation_stop: CancellationToken,
}

impl Default for Capacity {
    fn default() -> Self {
        Self {
            configured: false,
            attempts: HashMap::new(),
            retired_recovery: HashMap::new(),
            reclamation: Arc::default(),
            dedupe: Arc::default(),
            reclamation_stop: CancellationToken::new(),
            max_task_bytes: u64::from(cairn_contracts::DEFAULT_TASK_DISK_GIB) * 1024 * MIB,
            measure_reclaimable: false,
            reclamation_runs: Arc::default(),
        }
    }
}

#[derive(Default)]
struct ReclamationScan {
    measuring: bool,
    footprints: HashMap<String, MeasuredFootprint>,
    pending: VecDeque<(String, String, PathBuf)>,
    in_flight: Option<InFlightMeasurement>,
    attempted: HashMap<String, String>,
    prioritized: bool,
    report_ready: Arc<Notify>,
}

struct InFlightMeasurement {
    run: String,
    attempt: String,
    cancel: CancellationToken,
}

struct MeasuredFootprint {
    started: Instant,
    proof: ReclaimableFootprint,
}

pub(super) const NATIVE_CAPACITY_SAMPLE_PERIOD: Duration = Duration::from_secs(3);
const FOOTPRINT_AGE: Duration = Duration::from_millis(RECLAIMABLE_FRESH_MS as u64);

const FOCUSED_REFRESH_AGE: Duration =
    FOOTPRINT_AGE.saturating_sub(NATIVE_CAPACITY_SAMPLE_PERIOD.saturating_mul(2));

impl MeasuredFootprint {
    fn nearing_expiry(&self) -> bool {
        (FOCUSED_REFRESH_AGE..FOOTPRINT_AGE).contains(&self.started.elapsed())
    }
}

pub(super) type Targets = HashMap<String, (String, PathBuf, u64)>;

fn reattest_captured_footprints(
    captured: &mut HashMap<String, ReclaimableFootprint>,
    targets: &Targets,
) {
    captured.retain(|run, proof| {
        targets
            .get(run)
            .is_some_and(|(attempt, _, _)| proof.attempt_id == *attempt)
    });
}

impl ReclamationScan {
    fn sample(
        state: &Arc<Mutex<Self>>,
        targets: Option<Targets>,
        requested: &[String],
        captured: Option<HashMap<String, ReclaimableFootprint>>,
        stop: &CancellationToken,
    ) -> (HashMap<String, ReclaimableFootprint>, bool) {
        if stop.is_cancelled() {
            return (HashMap::new(), false);
        }
        let Ok(mut scan) = state.lock() else {
            return (HashMap::new(), false);
        };
        // A busy inventory cannot re-attest proofs or prove a target disappeared.
        let Some(mut targets) = targets else {
            if !requested.is_empty() {
                let order: HashMap<_, _> = requested
                    .iter()
                    .enumerate()
                    .map(|(index, run)| (run.as_str(), index))
                    .collect();
                if let Some(active) = &scan.in_flight
                    && !order.contains_key(active.run.as_str())
                {
                    active.cancel.cancel();
                }
                let Self {
                    attempted, pending, ..
                } = &mut *scan;
                pending.retain(|(run, _, _)| order.contains_key(run.as_str()));
                pending
                    .make_contiguous()
                    .sort_by_key(|(run, _, _)| (attempted.contains_key(run), order[run.as_str()]));
            }
            return (HashMap::new(), scan.measuring);
        };
        let observed_at = Instant::now();
        scan.footprints.retain(|run, measured| {
            observed_at.saturating_duration_since(measured.started) < FOOTPRINT_AGE
                && targets
                    .get(run)
                    .is_some_and(|(attempt, _, _)| measured.proof.attempt_id == *attempt)
        });
        scan.attempted.retain(|run, attempt| {
            targets
                .get(run)
                .is_some_and(|(current, _, _)| current == attempt)
        });
        // A report must describe one actual set of simultaneously fresh
        // proofs. Newer results schedule the next scan independently.
        let current = scan
            .footprints
            .iter()
            .map(|(run, measured)| (run.clone(), measured.proof.clone()))
            .collect::<HashMap<_, _>>();
        let current = if let Some(mut captured) = captured {
            reattest_captured_footprints(&mut captured, &targets);
            let missing_earlier = captured.keys().any(|run| !current.contains_key(run));
            let revised_earlier = captured.iter().any(|(run, earlier)| {
                current
                    .get(run)
                    .is_some_and(|later| later.bytes != earlier.bytes)
            });
            // Preserve a fresh earlier overlap if a proof aged during the
            // metadata reads. Prefer a later complete set or a changed proof.
            if missing_earlier && !revised_earlier {
                captured
            } else {
                current
            }
        } else {
            current
        };
        if let Some(in_flight) = &scan.in_flight
            && (!targets
                .get(&in_flight.run)
                .is_some_and(|(attempt, _, _)| attempt == &in_flight.attempt)
                || !requested.is_empty() && !requested.contains(&in_flight.run))
        {
            in_flight.cancel.cancel();
        }
        let in_flight = scan.in_flight.as_ref();
        let prioritized = !requested.is_empty();
        let needs_measurement = |run: &str, attempt: &str| {
            // Focused proofs can expire before an in-flight neighbor is ready.
            // Queue an early refresh behind the current work. The original
            // proof remains valid only until its ordinary age limit.
            scan.footprints
                .get(run)
                .is_none_or(|measured| prioritized && measured.nearing_expiry())
                && !in_flight.is_some_and(|active| {
                    active.run == run && active.attempt == attempt && !active.cancel.is_cancelled()
                })
        };
        let mut pending: VecDeque<_> = if !prioritized {
            targets
                .into_iter()
                .filter(|(run, (attempt, _, _))| needs_measurement(run, attempt))
                .map(|(run, (attempt, path, _))| (run, attempt, path))
                .collect()
        } else {
            requested
                .iter()
                .filter_map(|run| {
                    let (attempt, path, _) = targets.remove(run)?;
                    needs_measurement(run, &attempt).then(|| (run.clone(), attempt, path))
                })
                .collect()
        };
        let previous_order: HashMap<_, _> = scan
            .pending
            .iter()
            .enumerate()
            .filter(|_| prioritized == scan.prioritized)
            .map(|(index, (run, attempt, _))| ((run.as_str(), attempt.as_str()), index))
            .collect();
        // First measurements follow the manager's latest order. A refresh or
        // retry joins the end so it cannot starve the rest of the scan.
        pending.make_contiguous().sort_by_key(|(run, attempt, _)| {
            let previous_rank = || {
                previous_order
                    .get(&(run.as_str(), attempt.as_str()))
                    .copied()
                    .unwrap_or(usize::MAX)
            };
            match (prioritized, scan.attempted.contains_key(run)) {
                (true, false) => (false, 0),
                (_, retried) => (retried, previous_rank()),
            }
        });
        scan.prioritized = prioritized;
        scan.pending = pending;
        if !scan.measuring && !scan.pending.is_empty() {
            scan.measuring = true;
            let state = state.clone();
            let stop = stop.clone();
            // A stalled filesystem read must not keep the daemon's Tokio runtime
            // alive after shutdown. This worker owns no write or cleanup handles.
            let worker = std::thread::Builder::new()
                .name("native-reclamation".into())
                .spawn(move || Self::measure(&state, &stop));
            if let Err(error) = worker {
                scan.measuring = false;
                tracing::warn!(%error, "Could not start native reclamation measurement");
            }
        }
        (current, scan.measuring)
    }

    fn measure(state: &Mutex<Self>, stop: &CancellationToken) {
        while let Ok(mut scan) = state.lock() {
            let Some((run, attempt_id, path)) =
                scan.pending.pop_front().filter(|_| !stop.is_cancelled())
            else {
                scan.measuring = false;
                break;
            };
            let cancel = stop.child_token();
            scan.in_flight = Some(InFlightMeasurement {
                run: run.clone(),
                attempt: attempt_id.clone(),
                cancel: cancel.clone(),
            });
            drop(scan);

            let started = Instant::now();
            let check = || {
                if cancel.is_cancelled() || started.elapsed() >= FOOTPRINT_AGE {
                    return Err(Error::timeout("Native reclamation measurement stopped."));
                }
                Ok(())
            };
            let result = super::workspace::reclaimable_workload_bytes(&path, check);
            let Ok(mut scan) = state.lock() else { break };
            scan.in_flight = None;
            if !cancel.is_cancelled() {
                scan.attempted.insert(run.clone(), attempt_id.clone());
            }
            // The next health report attests that the measured generation is still retained.
            if let Ok(bytes) = result
                && check().is_ok()
            {
                scan.record_footprint(
                    run,
                    MeasuredFootprint {
                        started,
                        proof: ReclaimableFootprint { bytes, attempt_id },
                    },
                );
            }
        }
    }

    fn record_footprint(&mut self, run: String, footprint: MeasuredFootprint) {
        self.footprints.insert(run, footprint);
        // Send a coalesced wake before a brief overlap disappears, even when
        // this plan includes refreshes or work from another admission.
        if self.prioritized
            && (self.pending.is_empty()
                || self
                    .footprints
                    .values()
                    .any(MeasuredFootprint::nearing_expiry))
        {
            self.report_ready.notify_one();
        }
    }
}

impl Capacity {
    pub(super) fn with_reclamation_stop(stop: CancellationToken) -> Self {
        Self {
            reclamation_stop: stop,
            ..Self::default()
        }
    }

    /// Wake native telemetry after negotiation or when a focused scan has new proofs.
    pub(super) fn telemetry_wakeup(&self) -> Arc<Notify> {
        self.reclamation
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .report_ready
            .clone()
    }

    /// Snapshot focused proofs at the start of the capacity observation. The
    /// report later checks their generation against its retained inventory.
    pub(super) fn capture_reclamation_footprints(
        &self,
    ) -> Option<HashMap<String, ReclaimableFootprint>> {
        if self.reclamation_runs.is_empty() {
            return None;
        }
        if self.reclamation_stop.is_cancelled() {
            return Some(HashMap::new());
        }
        let Ok(scan) = self.reclamation.lock() else {
            return Some(HashMap::new());
        };
        let captured_at = Instant::now();
        Some(
            self.reclamation_runs
                .iter()
                .filter_map(|run| {
                    let measured = scan.footprints.get(run)?;
                    (captured_at.saturating_duration_since(measured.started) < FOOTPRINT_AGE)
                        .then(|| (run.clone(), measured.proof.clone()))
                })
                .collect(),
        )
    }

    pub(super) fn promised_bytes(&self) -> u64 {
        self.attempts
            .values()
            .map(|attempt| attempt.bytes)
            .fold(0u64, u64::saturating_add)
    }

    /// Growth that running work still waits for. Unlike the requests of one sample, it
    /// includes refused requests, which come back a moment later.
    pub(super) fn awaited_growth_bytes(&self) -> u64 {
        let waiting = |attempt: &&Allowance| {
            attempt.requests_ordinary_growth()
                || attempt.requests_reactive_growth()
                || attempt.reason == "shared-capacity"
        };
        let waiting = self.attempts.values().filter(waiting).count() as u64;
        waiting.saturating_mul(crate::nodes::disk_capacity::STEP_MIB * MIB)
    }

    pub fn register(&mut self, attempt: &str, run: &str, bytes: u64) {
        self.attempts.insert(
            attempt.into(),
            Allowance {
                run: run.into(),
                bytes,
                requested: false,
                deferred_grant: false,
                reason: String::new(),
                notice: None,
                last_notice_at: 0,
                recovery: Recovery::default(),
                job_probes: HashMap::new(),
                recovery_requested: false,
                process_exited: false,
                recovery_notice: None,
                recovery_notice_published: false,
                publishing_recovery_notice: false,
            },
        );
    }

    pub fn apply(&mut self, reply: &Value, limit: u64) {
        self.apply_checked(reply, limit, u64::MAX);
    }

    pub fn apply_checked(&mut self, reply: &Value, limit: u64, mut budget: u64) {
        self.configured = true;
        self.measure_reclaimable = reply["measureReclaimable"] == true;
        self.reclamation_runs = reply["reclaimableMeasurementRuns"]
            .as_array()
            .into_iter()
            .flatten()
            .take(4096)
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        if let Some(mib) = reply["maxTaskDiskMiB"].as_u64()
            && (u64::from(cairn_contracts::MIN_TASK_DISK_GIB) * 1024
                ..=u64::from(cairn_contracts::MAX_TASK_DISK_GIB) * 1024)
                .contains(&mib)
        {
            self.max_task_bytes = mib * MIB;
        }
        for grant in reply["grants"].as_array().into_iter().flatten() {
            let Some(attempt) = grant["attemptId"]
                .as_str()
                .and_then(|id| self.attempts.get_mut(id))
            else {
                continue;
            };
            let Some(bytes) = grant["allowanceMiB"]
                .as_u64()
                .and_then(|mib| mib.checked_mul(MIB))
            else {
                continue;
            };
            let previously_committed = grant["previousAllowanceMiB"]
                .as_u64()
                .and_then(|mib| mib.checked_mul(MIB))
                == Some(bytes);
            if bytes < attempt.bytes
                || bytes > limit.min(1 << 40)
                || bytes > self.max_task_bytes && bytes > attempt.bytes && !previously_committed
            {
                continue;
            }
            let increase = bytes - attempt.bytes;
            let applied = if increase <= budget {
                increase
            } else if (4096 * MIB..32768 * MIB).contains(&attempt.bytes) {
                // Writes can consume headroom between the manager grant and
                // this local check. Reconcile the remainder on the next report.
                budget / (4 * MIB) * (4 * MIB)
            } else {
                0
            };
            attempt.deferred_grant = applied < increase;
            if applied == 0 && attempt.deferred_grant {
                continue;
            }
            if applied > 0 {
                attempt.recovery_requested = false;
            }
            budget -= applied;
            attempt.requested = false;
            attempt.bytes += applied;
            attempt.reason = grant["reason"].as_str().unwrap_or("shared-capacity").into();
        }
    }

    #[cfg(test)]
    pub fn observe(
        &mut self,
        id: &str,
        workspace: u64,
        temporary: u64,
        filesystem: u64,
    ) -> Option<(u64, Option<Value>)> {
        self.observe_usage(id, workspace, temporary, filesystem, false)
    }

    pub fn observe_usage(
        &mut self,
        id: &str,
        workspace: u64,
        temporary: u64,
        filesystem: u64,
        inode_pressure: bool,
    ) -> Option<(u64, Option<Value>)> {
        let attempt = self.attempts.get_mut(id)?;
        if !self.configured {
            // Neither a growth request nor its notice can name the task limit
            // until the installation's reply brings it.
            return Some((attempt.bytes, None));
        }
        let used = workspace.saturating_add(temporary);
        let pressure = used >= attempt.bytes.saturating_mul(4) / 5
            || workspace >= filesystem.saturating_mul(4) / 5;
        // Small starts need more than the standard 20% margin for bursty
        // installers. Request growth early without emitting a premature warning.
        let small_start = attempt.bytes == 4096 * MIB || attempt.bytes == 8192 * MIB;
        let early_growth = small_start && used >= attempt.bytes - 2048 * MIB;
        let needs_growth = pressure || early_growth || inode_pressure;
        let at_task_limit = attempt.bytes >= self.max_task_bytes;
        // A refusal protects preload headroom until usage is sampled again.
        // A grant describes an expansion only while the filesystem lags it.
        let expired = match attempt.reason.as_str() {
            "shared-capacity" => !needs_growth,
            "granted" => filesystem >= attempt.bytes,
            "task-limit" => !at_task_limit,
            _ => false,
        };
        if expired {
            attempt.reason.clear();
        }
        if at_task_limit {
            attempt.requested = false;
            attempt.reason = "task-limit".into();
        } else if needs_growth && filesystem >= attempt.bytes {
            attempt.requested = true;
        }
        let tier = if used >= attempt.bytes.saturating_mul(9) / 10 {
            2
        } else if pressure {
            1
        } else {
            0
        };
        let state = (
            attempt.bytes,
            tier,
            attempt.reason.clone(),
            self.max_task_bytes,
        );
        let now = crate::config::now();
        // Expiring a capacity decision below the growth thresholds is a
        // recovery, even on subsequent samples before the minute has passed.
        let settled = !needs_growth
            && attempt.reason.is_empty()
            && attempt.notice.as_ref().is_some_and(|previous| {
                matches!(previous.2.as_str(), "shared-capacity" | "granted")
            });
        let immediate = attempt.notice.as_ref().is_none_or(|previous| {
            previous.0 != state.0
                || previous.3 != state.3
                || previous.2 != state.2 && !settled
                || tier > previous.1
        });
        let recovering = !immediate && now.saturating_sub(attempt.last_notice_at) < 60_000;
        let notice = if attempt.notice.as_ref() == Some(&state)
            || tier == 0 && attempt.notice.is_none()
            || recovering
        {
            None
        } else {
            attempt.notice = Some(state);
            attempt.last_notice_at = now;
            let gib = |bytes: u64| bytes as f64 / (1024.0 * 1024.0 * 1024.0);
            let outcome = match attempt.reason.as_str() {
                "task-limit" => format!(
                    "The installation's automatic growth limit is {} GiB per task. No further growth will be requested. Free regenerable build output or obsolete temporary files. Existing larger workspaces keep their saved files and current allowance.",
                    self.max_task_bytes / (1024 * MIB),
                ),
                "waiting-conversation" => {
                    "Additional capacity is reserved for a conversation waiting to start. Existing local environments remain on this node.".into()
                }
                "granted" => {
                    "Cairn granted additional shared capacity and is expanding the filesystem.".into()
                }
                "shared-capacity" => {
                    "Additional capacity is unavailable while the node protects currently granted disk allowances.".into()
                }
                _ if settled => "Disk usage is below the automatic growth thresholds.".into(),
                _ => "Cairn is checking shared capacity for automatic growth.".into(),
            };
            let message = format!(
                "Cairn runtime disk notice (operational information, not a new user request or authorization). \
                Workspace: {:.2} GiB; managed /tmp: {:.2} GiB; combined allowance: {:.2} GiB. {outcome} \
                Moving files between the workspace and /tmp does not reduce this allowance's usage. \
                Avoid large copies while space is low; reclaim only confirmed regenerable build output or your own obsolete temporary files. \
                Preserve source edits, sessions, credentials and unrecognized data.",
                gib(workspace),
                gib(temporary),
                gib(attempt.bytes),
            );
            Some(json!({ "id": crate::config::id(), "operationalNotice": true, "text": message }))
        };
        Some((attempt.bytes, notice))
    }

    pub fn disk_failure_job(&mut self, id: &str, job: &str) -> Option<Outcome> {
        if let Some(attempt) = self.attempts.get_mut(id) {
            return attempt.recovery.job_outcome(job);
        }
        self.prune_retired_recovery();
        self.retired_recovery.get_mut(id)?.1.job_outcome(job)
    }

    pub fn disk_activity(
        &mut self,
        id: &str,
    ) -> Option<crate::background_jobs::protocol::DiskActivity> {
        if let Some(attempt) = self.attempts.get(id) {
            return attempt.recovery.disk_activity();
        }
        self.prune_retired_recovery();
        self.retired_recovery.get(id)?.1.disk_activity()
    }

    fn prune_retired_recovery(&mut self) {
        self.retired_recovery
            .retain(|_, (retired, _)| retired.elapsed() < Duration::from_secs(30));
    }

    pub fn retire_attempt(&mut self, id: &str) {
        self.prune_retired_recovery();
        if let Some(mut attempt) = self.attempts.remove(id)
            && attempt.recovery.retire()
        {
            self.retired_recovery
                .insert(id.to_owned(), (Instant::now(), attempt.recovery));
        }
    }

    pub fn finish_process(&mut self, id: &str) {
        if let Some(attempt) = self.attempts.get_mut(id) {
            attempt.process_exited = true;
            attempt.recovery_requested = false;
        }
    }

    pub fn filter_cached_reactive_requests(report: &mut Value, live: Option<&Self>) {
        let Some(reactive) = report["diskGrowth"]["reactiveGrowthAttempts"].as_array() else {
            return;
        };
        let mut obsolete = HashSet::new();
        let still_reactive: Vec<_> = reactive
            .iter()
            .filter_map(Value::as_str)
            .filter(|id| {
                let attempt = live.and_then(|capacity| capacity.attempts.get(*id));
                if attempt.is_some_and(Allowance::requests_reactive_growth) {
                    return true;
                }
                if !attempt.is_some_and(Allowance::requests_ordinary_growth) {
                    obsolete.insert((*id).to_owned());
                }
                false
            })
            .map(str::to_owned)
            .collect();
        report["diskGrowth"]["reactiveGrowthAttempts"] = json!(still_reactive);
        if let Some(requests) = report["diskGrowth"]["requests"].as_array_mut() {
            requests.retain(|request| {
                !request["attemptId"]
                    .as_str()
                    .is_some_and(|id| obsolete.contains(id))
            });
        }
    }

    pub fn job_probe(
        &mut self,
        id: &str,
        job: &str,
    ) -> Option<(String, Arc<tokio::sync::OnceCell<()>>)> {
        let attempt = self.attempts.get_mut(id)?;
        let probe = attempt.job_probes.entry(job.to_owned()).or_default();
        Some((attempt.run.clone(), probe.clone()))
    }

    pub fn record_disk_failure(
        &mut self,
        id: &str,
        job: Option<(&str, &Receipt)>,
        from_bytes: Option<u64>,
    ) {
        if let Some(attempt) = self.attempts.get_mut(id) {
            if !attempt.recovery.may_request() {
                attempt.recovery_requested = false;
            }
            attempt.recovery.record(job, from_bytes);
        }
    }

    pub fn disk_recovery_pending(&self, id: &str) -> bool {
        self.attempts
            .get(id)
            .is_some_and(|attempt| attempt.recovery.pending())
    }

    pub fn observe_disk_recovery(
        &mut self,
        id: &str,
        observed: disk_recovery::Observation,
    ) -> Option<String> {
        let attempt = self.attempts.get_mut(id)?;
        let allowance = disk_recovery::Allowance {
            bytes: attempt.bytes,
            max: self.max_task_bytes,
            configured: self.configured,
            deferred_grant: attempt.deferred_grant,
            ordinary_request: attempt.requested,
            process_exited: attempt.process_exited,
        };
        let (request, notice) = attempt.recovery.observe(observed, allowance);
        attempt.recovery_requested = request
            || (attempt.deferred_grant
                && matches!(
                    observed.pressure,
                    disk_recovery::Pressure::Available {
                        quota_reached: true
                    }
                )
                && attempt.requests_reactive_growth());
        if let Some(message) = &notice {
            let mut notices = attempt
                .recovery_notice
                .as_deref()
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            notices.push(json!({
                "id": crate::config::id(), "operationalNotice": true, "text": message,
            }));
            // Providers can reach their next inbox boundary several turns
            // later. Keep a short history on disk across atomic publications.
            if notices.len() > 4 {
                notices.remove(0);
            }
            attempt.recovery_notice = Some(Arc::new(Value::Array(notices)));
            attempt.recovery_notice_published = false;
        }
        notice
    }

    pub fn claim_recovery_notice(&mut self, id: &str) -> Option<Arc<Value>> {
        let attempt = self.attempts.get_mut(id)?;
        if attempt.publishing_recovery_notice || attempt.recovery_notice_published {
            return None;
        }
        let notice = attempt.recovery_notice.clone()?;
        attempt.publishing_recovery_notice = true;
        Some(notice)
    }

    pub fn finish_recovery_notice(&mut self, id: &str, notice: &Value, published: bool) {
        if let Some(attempt) = self.attempts.get_mut(id) {
            attempt.publishing_recovery_notice = false;
            if published && attempt.recovery_notice.as_deref() == Some(notice) {
                attempt.recovery_notice_published = true;
            }
        }
    }

    pub async fn report(
        &self,
        state: &Path,
        budget_bytes: u64,
        captured: Option<HashMap<String, ReclaimableFootprint>>,
        measure_usage: impl FnOnce() -> Result<super::disk::Usage> + Send + 'static,
    ) -> Result<Observation> {
        let (state, attempts) = (state.to_owned(), self.attempts.clone());
        let reclamation = self.reclamation.clone();
        let dedupe = self.dedupe.clone();
        let reclamation_stop = self.reclamation_stop.clone();
        let max_task_bytes = self.max_task_bytes;
        let measure_reclaimable = self.measure_reclaimable;
        let reclamation_runs = self.reclamation_runs.clone();
        let active_allowances = self.promised_bytes();
        tokio::task::spawn_blocking(move || {
            let active_only = super::disk::active_allowances_only(&state);
            let active = attempts
                .values()
                .map(|attempt| attempt.run.clone())
                .collect();
            let retained = retained_credits(&state, &active, active_only)?;
            let retained_inventory_busy = retained.is_none();
            let RetainedInventory {
                credits: retained_bytes,
                quotas: retained_quota,
                mut targets,
                unavailable,
            } = retained.unwrap_or_default();
            let pool = super::workspace::data_root(&state);
            let filesystem = if pool.exists() { &pool } else { &state };
            let reflink = if active_only {
                std::fs::File::open(filesystem)
                    .ok()
                    .and_then(|file| super::quota::reflink(&file).ok())
            } else {
                Some(false)
            };
            let reflink_pool = reflink.unwrap_or(true);
            let bracket_ownership = active_only && !reflink_pool && !attempts.is_empty();
            let free_before = if bracket_ownership {
                crate::storage::policy::physical_space(filesystem)?.1
            } else {
                u64::MAX
            };
            let mut owned_bytes = HashMap::new();
            let mut requests = Vec::new();
            let mut reactive_growth_attempts = HashSet::new();
            for (id, attempt) in &attempts {
                owned_bytes.insert(id.clone(), owned_backing(&state, attempt)?);
                let reactive = attempt.requests_reactive_growth();
                if reactive {
                    reactive_growth_attempts.insert(id.clone());
                }
                if reactive || attempt.requests_ordinary_growth() {
                    requests.push(GrowthRequest {
                        attempt_id: id.clone(),
                        current_mi_b: attempt.bytes / MIB,
                    });
                }
            }
            // Observe owned backing and commitments before free space. A late
            // allocation cannot increase attribution against an earlier free sample.
            let prepares = if active_only {
                super::disk::preparation_claims(&state, filesystem)?
            } else {
                super::disk::PreparationClaims::default()
            };
            // A copy can advance its preparation receipt while usage is read.
            // Sample its commitment first so materialized bytes are never omitted.
            let usage = measure_usage()?;
            let PoolRead {
                used_bytes,
                observed_free_bytes,
                free_bytes,
                exclusive_pool_usage,
                stable,
            } = read_pool(|retry| {
                let mut used_bytes = usage.total;
                let mut dedicated_pool = usage.dedicated_pool;
                if retry {
                    // Resample only the dedicated filesystem, not the control trees.
                    // All quota reads and both filesystem reads belong to this pass.
                    for (id, attempt) in &attempts {
                        owned_bytes.insert(id.clone(), owned_backing(&state, attempt)?);
                    }
                    let previous = usage.dedicated_pool.expect("only dedicated pools retry");
                    let current = super::disk::pool_usage(filesystem)?;
                    used_bytes = used_bytes.saturating_sub(previous).saturating_add(current);
                    dedicated_pool = Some(current);
                }
                let mut stable = true;
                let exclusive_pool_usage =
                    if active_only && reflink.is_some() && !attempts.is_empty() {
                        dedicated_pool.and_then(|pool_used| {
                            let owners = attempts
                                .iter()
                                .map(|(id, attempt)| (id.clone(), attempt.run.clone()));
                            super::quota::exclusive_usage(&state, owners, pool_used, |id, bytes| {
                                stable &= !reflink_pool || owned_bytes.get(id) == Some(&bytes);
                            })
                            .ok()
                            .flatten()
                            .map(|mut basis| {
                                basis.outside_pool_bytes = used_bytes.saturating_sub(pool_used);
                                basis
                            })
                        })
                    } else {
                        None
                    };
                let observed_free_bytes = if active_only {
                    Some(crate::storage::policy::physical_space(filesystem)?.1)
                } else {
                    None
                };
                let free_bytes = if let Some(free) = observed_free_bytes {
                    free.min(free_before)
                        .saturating_sub(super::disk::METADATA_RESERVE)
                } else {
                    crate::storage::policy::space(filesystem)?.1
                };
                if bracket_ownership {
                    // A workload can free its allocation while the pool is sampled.
                    // Retain only the lower quota attribution around that reading.
                    bound_owned_bytes(&mut owned_bytes, |id| {
                        owned_backing(&state, &attempts[id]).unwrap_or(0)
                    });
                }
                if reflink_pool && !attempts.is_empty() {
                    // Metadata and shared extents can mask late writes entirely in
                    // the physical credit. Require matching counters at inventory
                    // and after the free-space read for reservation-based expiry.
                    stable &= exclusive_pool_usage.as_ref().is_some_and(|basis| {
                        basis.consistent_reads(used_bytes, free_bytes)
                            && basis.matched_attempts.len() == attempts.len()
                            && attempts.iter().all(|(id, attempt)| {
                                owned_backing(&state, attempt).ok().as_ref() == owned_bytes.get(id)
                            })
                    });
                }
                Ok(PoolRead {
                    used_bytes,
                    observed_free_bytes,
                    free_bytes,
                    exclusive_pool_usage,
                    stable,
                })
            })?;
            let max_retained = targets
                .values()
                .map(|(_, _, allowance)| *allowance)
                .max()
                .unwrap_or(0);
            let scan_now = active_only
                && (measure_reclaimable
                    || free_bytes.min(budget_bytes.saturating_sub(used_bytes))
                        < max_task_bytes
                            .max(max_retained)
                            .saturating_add(active_allowances));
            let target_count = targets.len();
            let (maintaining, deduplicated_bytes) = dedupe.poll(
                &state,
                &targets,
                reflink == Some(true),
                measure_reclaimable,
                &reclamation_stop,
            );
            if !scan_now || maintaining {
                targets.clear();
            }
            let (mut reclaimable, measuring_reclaimable) = ReclamationScan::sample(
                &reclamation,
                (maintaining || !retained_inventory_busy).then_some(targets),
                &reclamation_runs,
                captured,
                &reclamation_stop,
            );
            // A completed requested prefix does not attest to unrelated retained work.
            let can_measure_reclaimable = active_only && reclaimable.len() < target_count;
            reclaimable.extend(unavailable);
            Ok(Observation {
                deduplicated_bytes,
                captured_at: crate::config::now(),
                used_bytes,
                free_bytes,
                observed_free_bytes,
                owned_bytes,
                retained_bytes,
                retained_quota,
                reclaimable,
                measuring_reclaimable,
                can_measure_reclaimable,
                reflink_pool,
                reflink_pool_verified: reflink == Some(true) && stable,
                exclusive_pool_usage,
                retained_inventory_busy,
                preparation_bytes: prepares.workloads,
                staging_attempts: prepares.staging_attempts,
                control_staging_attempts: HashMap::new(),
                pool_staging_bytes: prepares.pool_staging_bytes,
                other_preparation_bytes: prepares.other_preparation_bytes,
                prepared_work_attempts: HashSet::new(),
                staging: None,
                stamp: None,
                independent_storage_generation: None,
                allowance_release_ack: None,
                reactive_growth_attempts,
                requests,
            })
        })
        .await
        .map_err(crate::error::Error::internal)?
    }
}

struct PoolRead {
    used_bytes: u64,
    observed_free_bytes: Option<u64>,
    free_bytes: u64,
    exclusive_pool_usage: Option<ExclusivePoolUsage>,
    stable: bool,
}

/// A busy workspace can change during the control-tree walk. Give XFS two
/// short, independent retries, without relaxing the proof needed for expiry.
fn read_pool(mut sample: impl FnMut(bool) -> Result<PoolRead>) -> Result<PoolRead> {
    let mut reading = sample(false)?;
    for _ in 0..2 {
        if reading.stable || reading.exclusive_pool_usage.is_none() {
            break;
        }
        reading = sample(true)?;
    }
    Ok(reading)
}

fn owned_backing(state: &Path, attempt: &Allowance) -> Result<u64> {
    let directory = crate::storage::environment::directory(state, &attempt.run)?;
    if directory.join("directory.json").exists() {
        let workload = super::workspace::workload(state, &attempt.run)?;
        return Ok(super::quota::usage(&workload)
            .unwrap_or(0)
            .min(attempt.bytes));
    }
    Ok(0)
}

fn bound_owned_bytes(owned: &mut HashMap<String, u64>, read: impl Fn(&str) -> u64) {
    for (attempt, bytes) in owned {
        if *bytes != 0 {
            *bytes = (*bytes).min(read(attempt));
        }
    }
}

/// A quota observation is bound to the retained environment and its execution.
pub(super) async fn record_retained(directory: &Path, attempt: &str, workspace: u64) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let metadata = tokio::fs::metadata(directory).await?;
    super::atomic_write(
        &directory.join("capacity.json"),
        &serde_json::to_vec(&json!({
            "attempt": attempt, "workspaceBytes": workspace,
            "journalInode": metadata.ino(),
            "filesystemId": crate::storage::policy::filesystem_id(&std::fs::File::open(directory)?)?,
        }))?,
    )
    .await
}

#[derive(Default)]
struct RetainedInventory {
    credits: HashMap<String, u64>,
    quotas: HashMap<String, RetainedQuota>,
    targets: Targets,
    unavailable: HashMap<String, ReclaimableFootprint>,
}

fn retained_credits(
    state: &Path,
    active: &HashSet<String>,
    active_only: bool,
) -> Result<Option<RetainedInventory>> {
    use std::{io::Read, os::unix::fs::MetadataExt};
    let mut inventory = RetainedInventory::default();
    // Diagnostic ownership follows storage -> workspace ordering without
    // advertising foreground intent or waiting behind real storage work.
    // A busy sample grants no retained credit and still refreshes health.
    let _storage = match super::disk::try_storage_lock(
        state,
        "native_storage_retained_credits",
        "",
        "Native retained capacity observation is busy.",
    ) {
        Ok(storage) => storage,
        Err(error) if error.status == 409 => return Ok(None),
        Err(error) => return Err(error),
    };
    let mounts = active_only
        .then(|| super::workspace::mount_points().ok())
        .flatten();
    let entries = match std::fs::read_dir(state.join("native")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Some(inventory));
        }
        Err(error) => return Err(error.into()),
    };
    for entry in entries {
        let entry = entry?;
        let run = entry.file_name().to_string_lossy().into_owned();
        if inventory.credits.len() >= 4096 {
            // Directory order is arbitrary. A partial inventory can provide
            // ordinary reuse credits but must not justify a retirement.
            inventory.targets.clear();
            inventory.unavailable.clear();
            break;
        }
        if !entry.file_type()?.is_dir()
            || active.contains(&run)
            || crate::validation::uuid(&run).is_err()
        {
            continue;
        }
        let root = entry.path();
        let Ok(_owner) =
            crate::file_lock::exclusive(&root.join("owner.lock"), "Native workspace is active.")
        else {
            continue;
        };
        let directory = crate::storage::environment::directory(state, &run)?;
        if !directory.join("directory.json").exists() {
            continue;
        }
        let marker = directory.join("capacity.json");
        let Ok(metadata) = std::fs::symlink_metadata(&marker) else {
            continue;
        };
        if !metadata.is_file() || metadata.len() > 1024 {
            continue;
        }
        let mut bytes = Vec::new();
        std::fs::File::open(marker)?
            .take(1025)
            .read_to_end(&mut bytes)?;
        let Ok(usage) = serde_json::from_slice::<Value>(&bytes) else {
            continue;
        };
        let attempt = std::fs::read_to_string(root.join("attempt")).unwrap_or_default();
        let metadata = std::fs::metadata(&directory)?;
        let Some(workspace) = usage["workspaceBytes"]
            .as_u64()
            .filter(|bytes| *bytes <= 1 << 40)
        else {
            continue;
        };
        let filesystem_matches = usage["filesystemId"]
            == serde_json::to_value(crate::storage::policy::filesystem_id(
                &std::fs::File::open(&directory)?,
            )?)?;
        if usage["attempt"] != attempt
            || !filesystem_matches
            || usage["journalInode"] != metadata.ino()
        {
            continue;
        }
        let workload = super::workspace::workload(state, &run)?;
        let usage = super::quota::retained_usage(&workload).ok();
        if active_only && let Some((bytes, inodes, migrated_inode_limit)) = usage {
            inventory.quotas.insert(
                run.clone(),
                RetainedQuota {
                    attempt_id: attempt.clone(),
                    bytes,
                    inodes,
                    initialized: root.join("initialized").is_file(),
                    migrated_inode_limit,
                },
            );
        }
        let owned = usage.map_or(0, |(bytes, _, _)| bytes.min(workspace));
        if owned > 0
            && let Some(mounts) = &mounts
        {
            if super::workspace::contains_mount(&workload, mounts) {
                // A mounted generation cannot be retired while the mount is
                // present. Distinguish its zero reclaim credit from a scan
                // still in flight, while preserving ordinary quota credit.
                inventory.unavailable.insert(
                    run.clone(),
                    ReclaimableFootprint {
                        bytes: 0,
                        attempt_id: attempt,
                    },
                );
            } else {
                let allowance = std::fs::read_to_string(directory.join("directory-limit"))
                    .ok()
                    .and_then(|value| value.trim().parse::<u64>().ok())
                    .unwrap_or(u64::MAX);
                inventory
                    .targets
                    .insert(run.clone(), (attempt, workload, allowance));
            }
        }
        inventory.credits.insert(run, owned);
    }
    Ok(Some(inventory))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn archives_on_another_disk_only_give_back_budget() {
        // Installed nodes separate them; a shared memory filesystem does here.
        let data = tempfile::tempdir_in("/dev/shm").unwrap();
        let state = tempfile::tempdir().unwrap();
        std::fs::create_dir(super::super::workspace::data_root(state.path())).unwrap();
        assert!(!archives_share_pool(data.path(), state.path()));
        let archives = data.path().join("project-archives");
        std::fs::create_dir(&archives).unwrap();
        let cached = archives.join("cached.zip");
        std::fs::File::create(&cached)
            .unwrap()
            .set_len(10 * MIB)
            .unwrap();
        let reclaim = async |demand, logical, physical, unused| {
            Shortage::new(demand, logical, physical)
                .reclaim_archives(data.path(), state.path(), unused)
                .await
                .unwrap()
        };

        // Prepared environments only count on the archives where they would help.
        let counted = async |logical, physical| {
            let shortage = Shortage::new(5 * MIB, logical, physical);
            let bytes = shortage.archive_bytes(data.path(), state.path(), 0);
            bytes.await.unwrap()
        };
        let full = i128::from(100 * MIB);
        assert_eq!(counted(full, 0).await, 0);
        assert_eq!(counted(0, full).await, 10 * MIB);
        // The pool is short: evicting archives would free nothing there.
        assert_eq!(reclaim(5 * MIB, full, 0, 0).await, 0);
        assert_eq!(reclaim(5 * MIB, 0, 0, 4 * MIB).await, 0);
        assert!(cached.exists());
        // Bases cover the pool, archives the rest of the budget.
        assert_eq!(
            reclaim(12 * MIB, 0, 8 * i128::from(MIB), 4 * MIB).await,
            10 * MIB
        );
        assert!(!cached.exists());

        let shortage = Shortage::new(5, 10, 2);
        assert_eq!(
            shortage,
            Shortage {
                logical: 0,
                physical: 3
            }
        );
        assert_eq!(shortage.due_from_archives(0, true), 3);
    }

    #[test]
    fn drifting_xfs_inventory_retries_without_combining_observations() {
        for stable_at in [1, 2, 3, 4] {
            let mut reads = 0;
            let result = read_pool(|retry| {
                assert_eq!(retry, reads > 0);
                reads += 1;
                Ok(PoolRead {
                    used_bytes: reads,
                    observed_free_bytes: Some(100 - reads),
                    free_bytes: 99 - reads,
                    exclusive_pool_usage: Some(ExclusivePoolUsage {
                        unowned_pool_bytes: reads,
                        outside_pool_bytes: 0,
                        usable_pool_bytes: 99,
                        matched_attempts: HashSet::new(),
                        xfs_start: None,
                    }),
                    stable: reads == stable_at,
                })
            })
            .unwrap();
            assert_eq!(reads, stable_at.min(3));
            assert_eq!(result.stable, stable_at <= 3);
            assert_eq!(result.used_bytes, reads);
            assert_eq!(result.free_bytes, 99 - reads);
            assert_eq!(
                result.exclusive_pool_usage.unwrap().unowned_pool_bytes,
                reads
            );
        }
    }

    #[test]
    fn exited_process_diagnoses_late_output_and_strips_cached_reactive_growth() {
        let bytes = 32 << 30;
        let mut capacity = Capacity {
            configured: true,
            max_task_bytes: 64 << 30,
            ..Capacity::default()
        };
        capacity.register("attempt", "run", bytes);
        capacity.register("late", "late-run", bytes);
        capacity.record_disk_failure("attempt", None, None);
        let sample = || disk_recovery::Observation {
            pressure: disk_recovery::Pressure::Available {
                quota_reached: true,
            },
            quota_bytes: Some(bytes),
            sampled_at: Instant::now(),
        };
        assert!(
            capacity
                .observe_disk_recovery("attempt", sample())
                .is_none()
        );
        assert!(capacity.attempts["attempt"].requests_reactive_growth());
        capacity.finish_process("attempt");
        capacity.finish_process("late");
        capacity.record_disk_failure("late", None, None);
        let mut report = json!({
            "diskGrowth": {
                "requests": [
                    {"attemptId": "attempt", "currentMiB": bytes / MIB},
                    {"attemptId": "other", "currentMiB": bytes / MIB}
                ],
                "reactiveGrowthAttempts": ["attempt"]
            }
        });
        Capacity::filter_cached_reactive_requests(&mut report, Some(&capacity));
        assert!(
            report["diskGrowth"]["reactiveGrowthAttempts"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            report["diskGrowth"]["requests"].as_array().unwrap().len(),
            1
        );
        assert_eq!(report["diskGrowth"]["requests"][0]["attemptId"], "other");
        for attempt in ["attempt", "late"] {
            capacity.observe_disk_recovery(attempt, sample()).unwrap();
            assert!(!capacity.attempts[attempt].requests_reactive_growth());
            let activity = capacity.disk_activity(attempt).unwrap();
            assert!(!activity.pending);
            assert_eq!(
                activity.results[0].recovery,
                crate::background_jobs::DiskRecovery::ExecutionEnded
            );
        }
    }

    #[test]
    fn rejected_notice_publish_leaves_the_result_queued_for_retry() {
        let mut capacity = Capacity::default();
        capacity.register("attempt", "run", 32 << 30);
        capacity.record_disk_failure("attempt", None, None);
        capacity.observe_disk_recovery(
            "attempt",
            disk_recovery::Observation {
                pressure: disk_recovery::Pressure::PoolFull,
                quota_bytes: None,
                sampled_at: Instant::now(),
            },
        );
        let notice = capacity.claim_recovery_notice("attempt").unwrap();
        assert!(capacity.claim_recovery_notice("attempt").is_none());
        capacity.finish_recovery_notice("attempt", &notice, false);
        assert_eq!(
            capacity.claim_recovery_notice("attempt"),
            Some(notice.clone())
        );
        capacity.finish_recovery_notice("attempt", &notice, true);
        assert!(capacity.claim_recovery_notice("attempt").is_none());
        capacity.record_disk_failure("attempt", None, None);
        capacity.observe_disk_recovery(
            "attempt",
            disk_recovery::Observation {
                pressure: disk_recovery::Pressure::Available {
                    quota_reached: false,
                },
                quota_bytes: Some(32 << 30),
                sampled_at: Instant::now(),
            },
        );
        let updated = capacity.claim_recovery_notice("attempt").unwrap();
        assert_eq!(updated.as_array().unwrap().len(), 2);
        assert_eq!(updated[0], notice[0]);
    }

    #[test]
    fn queued_reclamation_measures_the_requested_prefix_before_unrelated_workspaces() {
        let root = tempfile::tempdir().unwrap();
        let targets = (0..61)
            .map(|index| {
                (
                    format!("run-{index}"),
                    (format!("attempt-{index}"), root.path().into(), MIB),
                )
            })
            .collect::<Targets>();
        let stop = CancellationToken::new();
        let unrelated = stop.child_token();
        let scan = Arc::new(Mutex::new(ReclamationScan {
            measuring: true,
            pending: [16, 1, 59]
                .into_iter()
                .map(|index| {
                    (
                        format!("run-{index}"),
                        format!("attempt-{index}"),
                        root.path().into(),
                    )
                })
                .collect(),
            in_flight: Some(InFlightMeasurement {
                run: "run-0".into(),
                attempt: "attempt-0".into(),
                cancel: unrelated.clone(),
            }),
            ..Default::default()
        }));
        let requested = ["run-59".into(), "run-16".into()];

        let (proofs, busy) = ReclamationScan::sample(&scan, None, &[], None, &stop);
        assert!(proofs.is_empty());
        assert!(busy);
        assert!(!unrelated.is_cancelled());
        let (proofs, busy) = ReclamationScan::sample(&scan, None, &requested, None, &stop);
        assert!(proofs.is_empty());
        assert!(busy);
        assert!(unrelated.is_cancelled());
        assert_eq!(
            scan.lock()
                .unwrap()
                .pending
                .iter()
                .map(|(run, _, _)| run.clone())
                .collect::<Vec<_>>(),
            requested,
        );
        ReclamationScan::sample(&scan, Some(targets.clone()), &requested, None, &stop);
        {
            let mut active = scan.lock().unwrap();
            let actual: Vec<_> = active
                .pending
                .iter()
                .map(|(run, _, _)| run.as_str())
                .collect();
            assert_eq!(actual, ["run-59", "run-16"]);
            active.in_flight = None;
        }
        ReclamationScan::measure(&scan, &stop);

        let (proofs, measuring) =
            ReclamationScan::sample(&scan, Some(targets), &requested, None, &stop);
        assert!(!measuring);
        assert_eq!(proofs.len(), 2);
        assert_eq!(proofs["run-59"].attempt_id, "attempt-59");
        assert_eq!(proofs["run-16"].attempt_id, "attempt-16");
    }

    fn measured_footprint(started: Instant, bytes: u64, attempt: &str) -> MeasuredFootprint {
        MeasuredFootprint {
            started,
            proof: ReclaimableFootprint {
                bytes,
                attempt_id: attempt.into(),
            },
        }
    }

    #[tokio::test]
    async fn reclamation_measurements_expire_individually_during_a_scan() {
        let temp = tempfile::tempdir().unwrap();
        let targets = HashMap::from([
            ("older".into(), ("first".into(), temp.path().into(), 1024)),
            ("newer".into(), ("last".into(), temp.path().into(), 1024)),
        ]);
        let stamp = Instant::now();
        let scan = Arc::new(Mutex::new(ReclamationScan {
            measuring: true,
            footprints: HashMap::from([
                (
                    "older".into(),
                    measured_footprint(stamp - FOOTPRINT_AGE, 32, "first"),
                ),
                ("newer".into(), measured_footprint(stamp, 64, "last")),
            ]),
            ..Default::default()
        }));
        let (proofs, measuring) =
            ReclamationScan::sample(&scan, Some(targets), &[], None, &CancellationToken::new());
        assert!(measuring);
        assert!(!proofs.contains_key("older"));
        assert_eq!(proofs["newer"].bytes, 64);
    }

    #[test]
    fn new_first_measurements_follow_the_manager_order_before_refreshing_proofs() {
        let root = tempfile::tempdir().unwrap();
        let targets = HashMap::from([
            ("expired".into(), ("old".into(), root.path().into(), MIB)),
            (
                "new-priority".into(),
                ("priority".into(), root.path().into(), MIB),
            ),
            ("queued".into(), ("new".into(), root.path().into(), MIB)),
        ]);
        let scan = Arc::new(Mutex::new(ReclamationScan {
            measuring: true,
            prioritized: true,
            pending: [("queued".into(), "new".into(), root.path().into())].into(),
            attempted: HashMap::from([("expired".into(), "old".into())]),
            footprints: HashMap::from([(
                "expired".into(),
                measured_footprint(Instant::now() - FOOTPRINT_AGE, MIB, "old"),
            )]),
            ..Default::default()
        }));
        let requested = ["expired".into(), "new-priority".into(), "queued".into()];
        ReclamationScan::sample(
            &scan,
            Some(targets),
            &requested,
            None,
            &CancellationToken::new(),
        );
        let state = scan.lock().unwrap();
        let actual: Vec<_> = state
            .pending
            .iter()
            .map(|(run, _, _)| run.as_str())
            .collect();
        assert_eq!(actual, ["new-priority", "queued", "expired"]);
    }

    #[tokio::test]
    async fn focused_scans_refresh_aging_proofs_and_wake_the_sampler() {
        let root = tempfile::tempdir().unwrap();
        let stop = CancellationToken::new();
        let targets = HashMap::from([
            ("older".into(), ("first".into(), root.path().into(), MIB)),
            ("newer".into(), ("last".into(), root.path().into(), MIB)),
            (
                "other".into(),
                ("unmeasured".into(), root.path().into(), MIB),
            ),
        ]);
        let started = Instant::now() - FOCUSED_REFRESH_AGE;
        let scan = Arc::new(Mutex::new(ReclamationScan {
            measuring: true,
            prioritized: true,
            attempted: HashMap::from([("older".into(), "first".into())]),
            footprints: HashMap::from([(
                "older".into(),
                measured_footprint(started, MIB, "first"),
            )]),
            in_flight: Some(InFlightMeasurement {
                run: "newer".into(),
                attempt: "last".into(),
                cancel: stop.child_token(),
            }),
            ..Default::default()
        }));
        let requested = ["older".into(), "newer".into(), "other".into()];
        let (proofs, measuring) =
            ReclamationScan::sample(&scan, Some(targets.clone()), &requested, None, &stop);
        assert!(measuring);
        assert_eq!(proofs["older"].bytes, MIB);
        let report_ready = {
            let mut active = scan.lock().unwrap();
            assert_eq!(active.pending.len(), 2);
            assert_eq!(active.pending.front().unwrap().0, "other");
            assert_eq!(active.pending.back().unwrap().0, "older");
            // Finish the slow measurement without another periodic sample.
            active.in_flight = None;
            active.record_footprint(
                "newer".into(),
                measured_footprint(Instant::now() - Duration::from_secs(8), MIB, "last"),
            );
            active.report_ready.clone()
        };
        tokio::time::timeout(Duration::from_millis(100), report_ready.notified())
            .await
            .unwrap();
        let (overlapping, _) =
            ReclamationScan::sample(&scan, Some(targets.clone()), &requested, None, &stop);
        assert_eq!(overlapping.len(), 2);
        assert!(overlapping.contains_key("older"));
        assert!(overlapping.contains_key("newer"));
        ReclamationScan::measure(&scan, &stop);
        assert!(scan.lock().unwrap().footprints["older"].started > started);
        let (proofs, _) = ReclamationScan::sample(&scan, Some(targets), &requested, None, &stop);
        assert_eq!(proofs.len(), 3);
    }

    #[test]
    fn capture_keeps_narrow_overlap_only_for_generations_in_the_report_inventory() {
        let root = tempfile::tempdir().unwrap();
        let mut capacity = Capacity::default();
        capacity.apply(
            &json!({
                "measureReclaimable": true,
                "reclaimableMeasurementRuns": ["oldest", "newer", "already-expired"],
            }),
            u64::MAX,
        );
        let start = Instant::now();
        {
            let mut scan = capacity.reclamation.lock().unwrap();
            for (run, attempt, age) in [
                ("oldest", "first", FOOTPRINT_AGE - Duration::from_secs(2)),
                ("newer", "second", Duration::from_secs(7)),
                ("already-expired", "third", FOOTPRINT_AGE),
            ] {
                scan.footprints
                    .insert(run.into(), measured_footprint(start - age, MIB, attempt));
            }
        }
        let captured = capacity.capture_reclamation_footprints().unwrap();
        assert_eq!(captured.len(), 2);
        // Metadata work outlasts the first proof. Another generation is
        // measured before the inventory is ready, with no overlap in time.
        {
            let mut scan = capacity.reclamation.lock().unwrap();
            scan.measuring = true;
            scan.footprints.get_mut("oldest").unwrap().started = start - FOOTPRINT_AGE;
            scan.footprints.insert(
                "newer".into(),
                measured_footprint(Instant::now(), 2 * MIB, "replacement"),
            );
        }
        let targets = HashMap::from([
            ("oldest".into(), ("first".into(), root.path().into(), MIB)),
            (
                "newer".into(),
                ("replacement".into(), root.path().into(), MIB),
            ),
        ]);
        let stop = CancellationToken::new();
        let (proofs, _) = ReclamationScan::sample(
            &capacity.reclamation,
            Some(targets.clone()),
            &[],
            Some(captured.clone()),
            &stop,
        );
        assert_eq!(proofs.len(), 1);
        assert_eq!(proofs["oldest"].attempt_id, "first");
        let (later, _) =
            ReclamationScan::sample(&capacity.reclamation, Some(targets), &[], None, &stop);
        assert_eq!(later.len(), 1);
        assert_eq!(later["newer"].attempt_id, "replacement");
        let (busy, _) =
            ReclamationScan::sample(&capacity.reclamation, None, &[], Some(captured), &stop);
        assert!(busy.is_empty());
    }

    #[test]
    fn failed_reclamation_scan_is_retried_without_zero_byte_proof() {
        let root = tempfile::tempdir().unwrap();
        let unreadable = root.path().join("not-a-directory");
        let empty = root.path().join("empty");
        std::fs::write(&unreadable, b"changed workload root").unwrap();
        std::fs::create_dir(&empty).unwrap();
        let targets = HashMap::from([
            ("oldest".into(), ("previous".into(), unreadable, 1024)),
            ("newest".into(), ("other".into(), empty, 1024)),
        ]);
        let scan = Arc::new(Mutex::new(ReclamationScan::default()));
        assert!(
            ReclamationScan::sample(
                &scan,
                Some(targets.clone()),
                &[],
                None,
                &CancellationToken::new()
            )
            .1
        );
        // Pressure scanning must work independently of the daemon's Tokio runtime.
        let deadline = Instant::now() + Duration::from_secs(2);
        while scan.lock().unwrap().measuring {
            assert!(
                Instant::now() < deadline,
                "Reclamation worker did not finish."
            );
            std::thread::sleep(Duration::from_millis(1));
        }
        let (proofs, measuring) =
            ReclamationScan::sample(&scan, Some(targets), &[], None, &CancellationToken::new());
        assert!(measuring);
        assert!(!proofs.contains_key("oldest"));
        assert_eq!(proofs["newest"].bytes, 0);
    }

    #[test]
    fn stopped_reclamation_does_not_start_a_worker_or_publish_cached_space() {
        let root = tempfile::tempdir().unwrap();
        let targets = HashMap::from([
            ("run".into(), ("attempt".into(), root.path().into(), 64)),
            (
                "unmeasured".into(),
                ("other".into(), root.path().into(), 64),
            ),
        ]);
        let state = Arc::new(Mutex::new(ReclamationScan {
            measuring: false,
            footprints: HashMap::from([(
                "run".into(),
                measured_footprint(Instant::now(), 64, "attempt"),
            )]),
            ..Default::default()
        }));
        let stop = CancellationToken::new();
        stop.cancel();

        let (proofs, measuring) = ReclamationScan::sample(&state, Some(targets), &[], None, &stop);
        assert!(proofs.is_empty());
        assert!(!measuring);
        assert!(!state.lock().unwrap().measuring);
    }

    #[test]
    fn an_active_deallocation_is_not_credited_as_new_growth_space() {
        let mut owned = HashMap::from([("shrinking".into(), 40 * MIB), ("stable".into(), 5 * MIB)]);
        bound_owned_bytes(
            &mut owned,
            |attempt| if attempt == "stable" { 5 * MIB } else { 0 },
        );
        assert_eq!(owned["shrinking"], 0);
        assert_eq!(owned["stable"], 5 * MIB);
    }

    #[tokio::test]
    async fn configured_observation_reports_preparation_commitments_by_attempt() {
        let state = tempfile::tempdir().unwrap();
        let capacity = Capacity::default();
        let attempt = crate::config::id();
        let reservation = super::super::disk::Preparation::reserve_on(
            state.path(),
            &attempt,
            1024 * MIB,
            state.path(),
        )
        .await
        .unwrap();
        super::super::disk::use_active_allowances(state.path())
            .await
            .unwrap();
        let progress = reservation.progress().unwrap();
        let configured = capacity
            .report(state.path(), u64::MAX, None, move || {
                progress.credit(512 * MIB)?;
                Ok((512 * MIB).into())
            })
            .await
            .unwrap();
        drop(reservation);
        let released = capacity
            .report(state.path(), u64::MAX, None, || Ok((0).into()))
            .await
            .unwrap();
        assert_eq!(configured.preparation_bytes[&attempt], 1024 * MIB);
        assert_eq!(configured.used_bytes, 512 * MIB);
        assert!(released.preparation_bytes.is_empty());
    }

    #[test]
    fn small_starts_request_growth_with_two_gib_left_without_a_warning() {
        for size in [4096, 8192] {
            let bytes = size * MIB;
            let mut capacity = Capacity::default();
            capacity.register("attempt", "run", bytes);
            capacity.configured = true;
            let used = bytes - 2048 * MIB;
            capacity.observe("attempt", used - 1, 0, bytes).unwrap();
            assert!(!capacity.attempts["attempt"].requested);
            assert!(
                capacity
                    .observe("attempt", used, 0, bytes)
                    .unwrap()
                    .1
                    .is_none()
            );
            assert!(capacity.attempts["attempt"].requested);
        }
    }

    #[test]
    fn refused_growth_preserves_headroom_until_a_sample_needs_no_retry() {
        let gib = 1024 * MIB;
        let mut capacity = Capacity::default();
        capacity.register("attempt", "run", 4 * gib);
        capacity.configured = true;
        let refusal = json!({
            "grants": [{
                "attemptId": "attempt",
                "allowanceMiB": 4096,
                "reason": "shared-capacity",
            }],
        });

        for _ in 0..2 {
            capacity.observe("attempt", 2 * gib, 0, 4 * gib).unwrap();
            assert!(capacity.attempts["attempt"].requested);
            capacity.apply(&refusal, 100 * gib);
            assert!(!capacity.attempts["attempt"].requested);
            assert_eq!(capacity.awaited_growth_bytes(), 8 * gib);
        }

        let notice = |capacity: &mut Capacity, used| {
            capacity.observe("attempt", used, 0, 4 * gib).unwrap().1
        };
        assert!(notice(&mut capacity, 4 * gib).is_some());
        capacity.apply(&refusal, 100 * gib);

        // Cleanup releases the headroom immediately but delays the recovery notice.
        for _ in 0..2 {
            assert!(notice(&mut capacity, gib).is_none());
            assert!(!capacity.attempts["attempt"].requested);
            assert_eq!(capacity.awaited_growth_bytes(), 0);
        }
        capacity.attempts.get_mut("attempt").unwrap().last_notice_at -= 60_001;
        assert!(notice(&mut capacity, gib).is_some());
    }

    #[test]
    fn a_completed_early_grant_is_not_announced_as_a_new_expansion() {
        let gib = 1024 * MIB;
        let mut capacity = Capacity::default();
        capacity.register("attempt", "run", 4 * gib);
        capacity.configured = true;
        capacity.observe("attempt", 2 * gib, 0, 4 * gib).unwrap();
        capacity.apply(
            &json!({
                "grants": [{
                    "attemptId": "attempt",
                    "allowanceMiB": 12288,
                    "reason": "granted",
                }],
            }),
            100 * gib,
        );

        for filesystem in [4 * gib, 12 * gib] {
            let (_, notice) = capacity.observe("attempt", 2 * gib, 0, filesystem).unwrap();
            assert!(notice.is_none());
            assert!(!capacity.attempts["attempt"].requested);
        }
        let (_, notice) = capacity.observe("attempt", 10 * gib, 0, 12 * gib).unwrap();
        assert!(capacity.attempts["attempt"].requested);
        assert!(
            notice.unwrap()["text"]
                .as_str()
                .unwrap()
                .contains("checking shared capacity")
        );
    }

    #[test]
    fn small_grants_reconcile_writes_during_transit_without_double_spending_headroom() {
        let mut capacity = Capacity::default();
        for id in ["one", "two"] {
            capacity.register(id, id, 4096 * MIB);
        }
        let reply = json!({"grants": [
            {"attemptId": "one", "allowanceMiB": 8192},
            {"attemptId": "two", "allowanceMiB": 8192}
        ]});
        let limit = 16384 * MIB;
        capacity.apply_checked(&reply, limit, 4089 * MIB);
        assert_eq!(capacity.attempts["one"].bytes, 8184 * MIB);
        assert_eq!(capacity.attempts["two"].bytes, 4096 * MIB);
        assert!(
            capacity
                .attempts
                .values()
                .all(Allowance::requests_ordinary_growth)
        );
        capacity.apply_checked(&reply, limit, 4104 * MIB);
        for attempt in capacity.attempts.values() {
            assert_eq!(attempt.bytes, 8192 * MIB);
            assert!(!attempt.requests_ordinary_growth());
        }
    }

    #[test]
    fn inode_pressure_requests_growth_even_on_a_byte_light_project() {
        let mut capacity = Capacity::default();
        capacity.register("attempt", "run", 4096 * MIB);
        capacity.configured = true;
        capacity
            .observe_usage("attempt", MIB, 0, 4096 * MIB, true)
            .unwrap();
        assert!(capacity.attempts["attempt"].requested);
        capacity.apply(
            &json!({"grants": [{"attemptId":"attempt","allowanceMiB": 9216}]}),
            10240 * MIB,
        );
        assert_eq!(capacity.attempts["attempt"].bytes, 9216 * MIB);
    }

    #[test]
    fn threshold_oscillation_does_not_flood_the_coding_agent() {
        let mut capacity = Capacity::default();
        capacity.register("attempt", "run", 100 * MIB);
        let notice = |capacity: &mut Capacity, used_mib: u64| {
            capacity
                .observe("attempt", used_mib * MIB, 0, 100 * MIB)
                .unwrap()
                .1
        };

        // Before the installation's growth reply, nothing is announced.
        assert!(notice(&mut capacity, 91).is_none());
        capacity.apply(&json!({ "grants": [] }), 100 * MIB);
        assert!(notice(&mut capacity, 81).is_some());
        for used in [79, 81, 79, 81] {
            assert!(notice(&mut capacity, used).is_none());
        }
        assert!(notice(&mut capacity, 91).is_some());
        capacity.attempts.get_mut("attempt").unwrap().last_notice_at -= 60_001;
        assert!(notice(&mut capacity, 70).is_some());
    }

    #[test]
    fn task_limit_counts_tmp_and_reports_cleanup_without_requesting_more_growth() {
        let gib = 1024 * MIB;
        for allowance in [150 * gib, 504 * gib] {
            let mut capacity = Capacity::default();
            capacity.register("attempt", "run", allowance);
            capacity.configured = true;
            let (_, notice) = capacity
                .observe("attempt", allowance * 4 / 5, gib, allowance)
                .unwrap();
            let text = notice.unwrap()["text"].as_str().unwrap().to_owned();
            assert!(text.contains("150 GiB"), "{text}");
            assert!(text.contains("Free"), "{text}");
            assert!(!text.contains("checking shared capacity"), "{text}");
            assert!(!capacity.attempts["attempt"].requested);
            assert!(
                capacity
                    .observe("attempt", allowance * 4 / 5, gib, allowance)
                    .unwrap()
                    .1
                    .is_none()
            );
        }
    }

    #[test]
    fn installation_limit_updates_are_applied_to_growth_and_cleanup_notices() {
        let gib = 1024 * MIB;
        let mut capacity = Capacity::default();
        capacity.register("attempt", "run", 144 * gib);
        capacity.apply(&json!({
            "maxTaskDiskMiB": 200 * 1024,
            "grants": [{ "attemptId": "attempt", "allowanceMiB": 152 * 1024, "reason": "granted" }],
        }), 1024 * gib);
        assert_eq!(capacity.attempts["attempt"].bytes, 152 * gib);
        capacity.apply(
            &json!({ "maxTaskDiskMiB": 100 * 1024, "grants": [] }),
            1024 * gib,
        );
        let (_, notice) = capacity
            .observe("attempt", 125 * gib, 0, 152 * gib)
            .unwrap();
        assert!(
            notice.unwrap()["text"]
                .as_str()
                .unwrap()
                .contains("100 GiB")
        );
        assert!(!capacity.attempts["attempt"].requested);
        assert_eq!(capacity.attempts["attempt"].bytes, 152 * gib);
    }

    #[test]
    fn changing_a_reached_limit_refreshes_notices_and_can_allow_growth_again() {
        let gib = 1024 * MIB;
        let mut capacity = Capacity::default();
        capacity.register("attempt", "run", 150 * gib);
        capacity.configured = true;
        let (_, notice) = capacity
            .observe("attempt", 125 * gib, 0, 150 * gib)
            .unwrap();
        assert!(
            notice.unwrap()["text"]
                .as_str()
                .unwrap()
                .contains("150 GiB")
        );
        capacity.apply(
            &json!({ "maxTaskDiskMiB": 100 * 1024, "grants": [] }),
            1024 * gib,
        );
        let (_, notice) = capacity
            .observe("attempt", 125 * gib, 0, 150 * gib)
            .unwrap();
        assert!(
            notice.unwrap()["text"]
                .as_str()
                .unwrap()
                .contains("100 GiB")
        );
        assert!(!capacity.attempts["attempt"].requested);
        capacity.apply(
            &json!({ "maxTaskDiskMiB": 200 * 1024, "grants": [] }),
            1024 * gib,
        );
        let (_, notice) = capacity
            .observe("attempt", 125 * gib, 0, 150 * gib)
            .unwrap();
        assert!(
            !notice.unwrap()["text"]
                .as_str()
                .unwrap()
                .contains("No further growth")
        );
        assert!(capacity.attempts["attempt"].requested);
    }

    #[test]
    fn replayed_durable_grants_survive_a_lowered_cap_without_repeated_growth_requests() {
        let gib = 1024 * MIB;
        let mut capacity = Capacity::default();
        capacity.register("attempt", "run", 144 * gib);
        // The manager committed 152 GiB under a 200 GiB policy, but that reply
        // was lost. This is its authenticated replay after the cap became 150.
        let reply = json!({
            "maxTaskDiskMiB": 150 * 1024,
            "grants": [{
                "attemptId": "attempt", "allowanceMiB": 152 * 1024,
                "previousAllowanceMiB": 152 * 1024, "reason": "granted",
            }],
        });
        capacity.apply(&reply, 1024 * gib);
        assert_eq!(capacity.attempts["attempt"].bytes, 152 * gib);
        let (_, notice) = capacity
            .observe("attempt", 125 * gib, 0, 152 * gib)
            .unwrap();
        assert!(!capacity.attempts["attempt"].requested);
        assert!(
            notice.unwrap()["text"]
                .as_str()
                .unwrap()
                .contains("150 GiB")
        );
        capacity.apply(&reply, 1024 * gib);
        assert_eq!(capacity.attempts["attempt"].bytes, 152 * gib);
        assert!(
            capacity
                .observe("attempt", 125 * gib, 0, 152 * gib)
                .unwrap()
                .1
                .is_none()
        );
    }

    #[test]
    fn new_grants_cannot_cross_the_task_limit_or_shrink_older_workspaces() {
        let gib = 1024 * MIB;
        let mut capacity = Capacity::default();
        capacity.register("new", "new-run", 144 * gib);
        capacity.register("old", "old-run", 504 * gib);
        capacity.apply(
            &json!({
                "grants": [
                    { "attemptId": "new", "allowanceMiB": 160 * 1024, "previousAllowanceMiB": 144 * 1024 },
                    { "attemptId": "old", "allowanceMiB": 512 * 1024 },
                ],
            }),
            1024 * gib,
        );
        assert_eq!(capacity.attempts["new"].bytes, 144 * gib);
        assert_eq!(capacity.attempts["old"].bytes, 504 * gib);
        capacity.apply(
            &json!({
                "grants": [
                    { "attemptId": "new", "allowanceMiB": 150 * 1024 },
                    { "attemptId": "old", "allowanceMiB": 150 * 1024 },
                ],
            }),
            1024 * gib,
        );
        assert_eq!(capacity.attempts["new"].bytes, 150 * gib);
        assert_eq!(capacity.attempts["old"].bytes, 504 * gib);
    }

    #[test]
    fn warnings_count_tmp_preserve_user_authority_and_deduplicate_until_state_changes() {
        let gib = 1024 * MIB;
        let mut capacity = Capacity::default();
        capacity.register("attempt", "run", 32 * gib);
        capacity.configured = true;
        let (_, notice) = capacity
            .observe("attempt", 24 * gib, 5 * gib, 32 * gib)
            .unwrap();
        let notice = notice.unwrap();
        assert_eq!(notice["operationalNotice"], true);
        assert!(notice["text"].as_str().unwrap().contains("Moving files"));
        assert!(capacity.attempts["attempt"].requested);
        assert!(
            capacity
                .observe("attempt", 24 * gib, 5 * gib, 32 * gib)
                .unwrap()
                .1
                .is_none()
        );
        capacity.apply(&json!({ "grants": [{ "attemptId": "attempt", "allowanceMiB": 40960, "reason": "granted" }] }), 100 * gib);
        capacity.observe("attempt", 29 * gib, 0, 32 * gib).unwrap();
        assert!(
            !capacity.attempts["attempt"].requested,
            "An unapplied grant must not compound every heartbeat"
        );
        assert_eq!(
            capacity
                .observe("attempt", 24 * gib, 5 * gib, 40 * gib)
                .unwrap()
                .0,
            40 * gib
        );
        capacity.apply(
            &json!({ "grants": [{ "attemptId": "attempt", "allowanceMiB": 32768 }] }),
            100 * gib,
        );
        assert_eq!(capacity.attempts["attempt"].bytes, 40 * gib);
    }
}
