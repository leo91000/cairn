//! Native observations and manager-issued allowances; workloads cannot grant space.
use crate::{
    error::{Error, Result},
    nodes::disk_capacity::{
        GrowthRequest, MIB, Observation, RECLAIMABLE_FRESH_MS, ReclaimableFootprint, RetainedQuota,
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

#[derive(Clone)]
pub(super) struct Allowance {
    pub run: String,
    pub bytes: u64,
    pub requested: bool,
    deferred_grant: bool,
    pub reason: String,
    notice: Option<(u64, u8, String)>,
    last_notice_at: i64,
    workspace_bytes: u64,
}

#[derive(Clone)]
pub(super) struct Capacity {
    pub negotiated: bool,
    pub attempts: HashMap<String, Allowance>,
    max_task_bytes: u64,
    measure_reclaimable: bool,
    reclamation_runs: Arc<[String]>,
    reclamation: Arc<Mutex<ReclamationScan>>,
    reclamation_stop: CancellationToken,
}

impl Default for Capacity {
    fn default() -> Self {
        Self {
            negotiated: false,
            attempts: HashMap::new(),
            reclamation: Arc::default(),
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

type Targets = HashMap<String, (String, PathBuf, u64)>;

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

    /// Wake native telemetry when a focused scan has new proofs to collect.
    pub(super) fn reclamation_report_ready(&self) -> Arc<Notify> {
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
                workspace_bytes: 0,
            },
        );
    }

    pub fn apply(&mut self, reply: &Value, limit: u64) {
        self.apply_checked(reply, limit, true);
    }

    pub fn apply_checked(&mut self, reply: &Value, limit: u64, allow_increases: bool) {
        if reply["protocol"] != 1 {
            return;
        }
        self.negotiated = true;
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
            if bytes > attempt.bytes && !allow_increases {
                attempt.deferred_grant = true;
                continue;
            }
            attempt.deferred_grant = false;
            attempt.requested = false;
            attempt.bytes = bytes;
            attempt.reason = grant["reason"].as_str().unwrap_or("shared-capacity").into();
        }
    }

    pub fn observe(
        &mut self,
        id: &str,
        workspace: u64,
        temporary: u64,
        filesystem: u64,
    ) -> Option<(u64, Option<Value>)> {
        let attempt = self.attempts.get_mut(id)?;
        attempt.workspace_bytes = workspace;
        let used = workspace.saturating_add(temporary);
        let pressure = used >= attempt.bytes.saturating_mul(4) / 5
            || workspace >= filesystem.saturating_mul(4) / 5;
        let at_task_limit = attempt.bytes >= self.max_task_bytes;
        if self.negotiated && !at_task_limit && attempt.reason == "task-limit" {
            attempt.reason.clear();
        }
        if self.negotiated && at_task_limit {
            attempt.requested = false;
            attempt.reason = "task-limit".into();
        } else if self.negotiated && pressure && filesystem >= attempt.bytes {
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
            format!(
                "{}:{}:{}",
                self.negotiated, attempt.reason, self.max_task_bytes
            ),
        );
        let now = crate::config::now();
        let immediate = attempt.notice.as_ref().is_none_or(|previous| {
            previous.0 != state.0 || previous.2 != state.2 || tier > previous.1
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
            let outcome = if !self.negotiated {
                "Automatic growth is not negotiated with this installation; the current allowance remains in effect.".to_owned()
            } else {
                match attempt.reason.as_str() {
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
                    _ => "Cairn is checking shared capacity for automatic growth.".into(),
                }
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

    pub async fn report(
        &self,
        state: &Path,
        budget_bytes: u64,
        captured: Option<HashMap<String, ReclaimableFootprint>>,
        measure_usage: impl FnOnce() -> Result<super::disk::Usage> + Send + 'static,
    ) -> Result<Observation> {
        let (state, attempts) = (state.to_owned(), self.attempts.clone());
        let reclamation = self.reclamation.clone();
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
                workspace_attempts: retained_workspace_attempts,
                unverified: unverified_retained_workspaces,
                workspace_inventory_truncated: retained_workspace_inventory_truncated,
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
            for (id, attempt) in &attempts {
                owned_bytes.insert(id.clone(), owned_backing(&state, attempt, active_only)?);
                if attempt.requested || attempt.deferred_grant {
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
            let used_bytes = usage.total;
            let exclusive_pool_usage = if active_only && !reflink_pool && !attempts.is_empty() {
                usage.dedicated_pool.and_then(|pool_used| {
                    let owners = attempts
                        .iter()
                        .map(|(id, attempt)| (id.clone(), attempt.run.clone()));
                    super::quota::exclusive_usage(&state, owners, pool_used)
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
                let pending = crate::storage::cache::pending_write_bytes();
                free.min(free_before)
                    .saturating_sub(pending)
                    .saturating_sub(super::disk::METADATA_RESERVE)
            } else {
                crate::storage::policy::space(filesystem)?.1
            };
            if bracket_ownership {
                // A workload can free its allocation while the pool is sampled.
                // Retain only the lower quota attribution around that reading.
                bound_owned_bytes(&mut owned_bytes, |id| {
                    owned_backing(&state, &attempts[id], true).unwrap_or(0)
                });
            }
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
            if !scan_now {
                targets.clear();
            }
            let (mut reclaimable, measuring_reclaimable) = ReclamationScan::sample(
                &reclamation,
                (!retained_inventory_busy).then_some(targets),
                &reclamation_runs,
                captured,
                &reclamation_stop,
            );
            // A completed requested prefix does not attest to unrelated retained work.
            let can_measure_reclaimable = active_only && reclaimable.len() < target_count;
            reclaimable.extend(unavailable);
            Ok(Observation {
                protocol: 1,
                captured_at: crate::config::now(),
                used_bytes,
                free_bytes,
                observed_free_bytes,
                owned_bytes,
                retained_bytes,
                retained_quota,
                retained_workspace_attempts: (!retained_inventory_busy)
                    .then_some(retained_workspace_attempts),
                unverified_retained_workspaces,
                retained_workspace_inventory_truncated,
                reclaimable,
                measuring_reclaimable,
                can_measure_reclaimable,
                reflink_pool,
                reflink_pool_verified: reflink == Some(true),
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
                requests,
            })
        })
        .await
        .map_err(crate::error::Error::internal)?
    }
}

fn owned_backing(state: &Path, attempt: &Allowance, active_only: bool) -> Result<u64> {
    let directory = crate::storage::environment::directory(state, &attempt.run)?;
    if directory.join("directory.json").exists() {
        let workload = super::workspace::workload(state, &attempt.run)?;
        return Ok(super::quota::usage(&workload)
            .unwrap_or(0)
            .min(attempt.bytes));
    }
    // Legacy journals live on the controller filesystem. Their backing does
    // not reduce the room required for a fresh copy in the work pool.
    if active_only {
        return Ok(0);
    }
    let root = super::workspace::directory(state, &attempt.run)?;
    let local =
        crate::storage::LazyDisk::cached_backing_bytes(&directory.join("lazy")).unwrap_or(0);
    Ok(local
        .min(attempt.workspace_bytes)
        .saturating_add(super::workspace::credit_bytes(&root.join("tmp")).unwrap_or(0)))
}

fn bound_owned_bytes(owned: &mut HashMap<String, u64>, read: impl Fn(&str) -> u64) {
    for (attempt, bytes) in owned {
        if *bytes != 0 {
            *bytes = (*bytes).min(read(attempt));
        }
    }
}

/// A quota observation is valid only for this owned journal directory and
/// execution. Restoring/rebuilding a journal changes its inode and invalidates it.
pub(super) async fn record_retained(directory: &Path, attempt: &str, workspace: u64) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let metadata = tokio::fs::metadata(directory).await?;
    super::atomic_write(
        &directory.join("capacity.json"),
        &serde_json::to_vec(&json!({
            "attempt": attempt, "workspaceBytes": workspace,
            "journalDevice": metadata.dev(), "journalInode": metadata.ino(),
            "filesystemId": crate::storage::policy::filesystem_id(&std::fs::File::open(directory)?)?,
        }))?,
    )
    .await
}

#[derive(Default)]
struct RetainedInventory {
    credits: HashMap<String, u64>,
    quotas: HashMap<String, RetainedQuota>,
    workspace_attempts: HashMap<String, String>,
    unverified: HashSet<String>,
    workspace_inventory_truncated: bool,
    targets: Targets,
    unavailable: HashMap<String, ReclaimableFootprint>,
}

const RETAINED_REPORT_LIMIT: usize = 4096;

impl RetainedInventory {
    fn mark_unverified(&mut self, run: String) {
        if self.unverified.len() < RETAINED_REPORT_LIMIT {
            self.unverified.insert(run);
        } else {
            self.workspace_inventory_truncated = true;
        }
    }
}

fn retained_credits(
    state: &Path,
    active: &HashSet<String>,
    active_only: bool,
) -> Result<Option<RetainedInventory>> {
    retained_credits_with_mounts(state, active, active_only, super::workspace::mount_points)
}

fn retained_credits_with_mounts(
    state: &Path,
    active: &HashSet<String>,
    active_only: bool,
    load_mount_points: impl FnOnce() -> Result<Vec<PathBuf>>,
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
    let mount_points = load_mount_points().ok();
    let mounts = mount_points.as_deref().filter(|_| active_only);
    let control_namespace = state.join("native");
    let entries = match std::fs::read_dir(&control_namespace) {
        Ok(entries) => Some(entries),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    for entry in entries.into_iter().flatten() {
        let entry = entry?;
        let run = entry.file_name().to_string_lossy().into_owned();
        if inventory.credits.len() >= RETAINED_REPORT_LIMIT {
            // Directory order is arbitrary. A partial inventory can provide
            // ordinary reuse credits but must not justify a retirement.
            inventory.targets.clear();
            inventory.unavailable.clear();
            inventory.workspace_inventory_truncated = true;
            break;
        }
        if crate::validation::uuid(&run).is_err() {
            continue;
        }
        if !entry.file_type()?.is_dir() || active.contains(&run) {
            inventory.mark_unverified(run);
            continue;
        }
        let root = entry.path();
        let Ok(_owner) =
            crate::file_lock::exclusive(&root.join("owner.lock"), "Native workspace is active.")
        else {
            inventory.mark_unverified(run);
            continue;
        };
        let environment = crate::storage::environment::directory(state, &run)?;
        let Ok(direct) = environment.join("directory.json").try_exists() else {
            inventory.mark_unverified(run);
            continue;
        };
        let verified_attempt = if direct {
            super::workspace::attempt_marker(&root, "attempt")
        } else {
            None
        };
        if direct {
            if inventory.workspace_attempts.len() == RETAINED_REPORT_LIMIT {
                inventory.workspace_inventory_truncated = true;
            } else if let Some(attempt) = &verified_attempt
                && let Some(points) = mount_points.as_deref()
                && super::bases::require_retained_workspace(state, &run, points).is_ok()
            {
                inventory
                    .workspace_attempts
                    .insert(run.clone(), attempt.clone());
            } else {
                inventory.mark_unverified(run.clone());
            }
        } else if !fresh_unmounted_workspace(
            state,
            &run,
            &environment,
            &root,
            mount_points.as_deref(),
        ) {
            // Legacy or ambiguous backing cannot prove that the workspace is absent.
            inventory.mark_unverified(run.clone());
        }
        if active_only && !direct {
            continue;
        }
        let directory = if direct {
            environment
        } else {
            environment.join("lazy")
        };
        let attempt = verified_attempt
            .unwrap_or_else(|| std::fs::read_to_string(root.join("attempt")).unwrap_or_default());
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
        let metadata = std::fs::metadata(&directory)?;
        let Some(workspace) = usage["workspaceBytes"]
            .as_u64()
            .filter(|bytes| *bytes <= 1 << 40)
        else {
            continue;
        };
        let filesystem_matches = if usage.get("filesystemId").is_some() {
            usage["filesystemId"]
                == serde_json::to_value(crate::storage::policy::filesystem_id(
                    &std::fs::File::open(&directory)?,
                )?)?
        } else {
            usage["journalDevice"] == metadata.dev()
        };
        if usage["attempt"] != attempt
            || !filesystem_matches
            || usage["journalInode"] != metadata.ino()
        {
            continue;
        }
        let owned = if direct {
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
                && let Some(mounts) = mounts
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
            owned
        } else {
            crate::storage::LazyDisk::cached_backing_bytes(&directory)
                .unwrap_or(0)
                .min(workspace)
                .saturating_add(super::workspace::credit_bytes(&root.join("tmp")).unwrap_or(0))
        };
        inventory.credits.insert(run, owned);
    }
    mark_orphaned_backing(
        state,
        &control_namespace,
        active,
        mount_points.as_deref(),
        &mut inventory,
    )?;
    // Without a complete mount inventory this scan cannot certify absence.
    inventory.workspace_inventory_truncated |= mount_points.is_none();
    Ok(Some(inventory))
}

fn fresh_unmounted_workspace(
    state: &Path,
    run: &str,
    saved: &Path,
    control: &Path,
    mount_points: Option<&[PathBuf]>,
) -> bool {
    mount_points.is_some_and(|mounts| {
        super::workspace::workload(state, run)
            .and_then(|workload| {
                super::workspace::require_no_mounts_in(&workload, mounts)?;
                super::directory::require_fresh(saved, control, &workload)
            })
            .is_ok()
    })
}

fn mark_orphaned_backing(
    state: &Path,
    control_namespace: &Path,
    active: &HashSet<String>,
    mount_points: Option<&[PathBuf]>,
    inventory: &mut RetainedInventory,
) -> Result<()> {
    // The logical disk namespace includes pointers to claimed physical disks.
    // Backing without a control entry must still pass the physical fresh check.
    for root in [super::workspace::data_root(state), state.join("disks")] {
        if inventory.workspace_inventory_truncated {
            return Ok(());
        }
        let entries = match std::fs::read_dir(root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        for entry in entries {
            if inventory.workspace_inventory_truncated {
                return Ok(());
            }
            let entry = entry?;
            let run = entry.file_name().to_string_lossy().into_owned();
            if crate::validation::uuid(&run).is_err() || inventory.unverified.contains(&run) {
                continue;
            }

            let control = control_namespace.join(&run);
            match control.symlink_metadata() {
                Ok(_) => continue,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            if entry.file_type()?.is_dir()
                && !active.contains(&run)
                && let Ok(saved) = crate::storage::environment::directory(state, &run)
                && fresh_unmounted_workspace(state, &run, &saved, &control, mount_points)
            {
                continue;
            }
            inventory.mark_unverified(run);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_inventory_distinguishes_legacy_and_ambiguous_backing_from_empty() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path();
        let empty = crate::config::id();
        std::fs::create_dir_all(super::super::workspace::directory(state, &empty).unwrap())
            .unwrap();
        let mut unverified = HashSet::new();
        for (marker, control_marker) in [
            ("lazy/journal-v2.sqlite", None),
            ("resize-source/lazy/journal-v2.sqlite", None),
            ("", Some("block-initialized")),
        ] {
            let run = crate::config::id();
            let control = super::super::workspace::directory(state, &run).unwrap();
            std::fs::create_dir_all(&control).unwrap();
            if let Some(marker) = control_marker {
                std::fs::write(control.join(marker), b"initialized").unwrap();
            } else {
                let saved = crate::storage::environment::directory(state, &run).unwrap();
                let journal = saved.join(marker);
                std::fs::create_dir_all(journal.parent().unwrap()).unwrap();
                std::fs::write(journal, b"retained journal").unwrap();
            }
            unverified.insert(run);
        }
        let inventory = retained_credits(state, &HashSet::new(), true)
            .unwrap()
            .unwrap();
        assert_eq!(inventory.unverified, unverified);
        assert!(inventory.workspace_attempts.is_empty());
        assert!(!inventory.workspace_inventory_truncated);
    }

    #[test]
    fn retained_inventory_marks_aliases_and_orphaned_backing_unverified() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path();
        let workload_only = crate::config::id();
        let journal_only = crate::config::id();
        let empty = crate::config::id();
        let alias = crate::config::id();
        let workload = super::super::workspace::workload(state, &workload_only).unwrap();
        std::fs::create_dir_all(workload.join("data/home")).unwrap();
        std::fs::write(workload.join("data/home/preserved"), b"fixture").unwrap();
        let journal = crate::storage::environment::directory(state, &journal_only)
            .unwrap()
            .join("lazy");
        std::fs::create_dir_all(&journal).unwrap();
        std::fs::write(journal.join("journal-v2.sqlite"), b"fixture").unwrap();
        std::fs::create_dir_all(
            super::super::workspace::workload(state, &empty)
                .unwrap()
                .join("data"),
        )
        .unwrap();

        let sample = || {
            let inventory = retained_credits(state, &HashSet::new(), true)
                .unwrap()
                .unwrap();
            assert!(inventory.workspace_attempts.is_empty());
            assert!(!inventory.workspace_inventory_truncated);
            inventory.unverified
        };
        let without_control_namespace = sample();
        let control = state.join("native");
        std::fs::create_dir(&control).unwrap();
        std::os::unix::fs::symlink(&workload, control.join(&alias)).unwrap();
        let with_malformed_control = sample();

        let orphaned = HashSet::from([workload_only, journal_only]);
        let with_alias = orphaned.iter().cloned().chain([alias]).collect();
        assert_eq!(
            (without_control_namespace, with_malformed_control),
            (orphaned, with_alias)
        );
    }

    #[test]
    fn retained_inventory_requires_mount_evidence_before_reporting_absence() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path();
        let mounted_orphan = crate::config::id();
        let mounted_controlled = crate::config::id();
        let empty = crate::config::id();
        for run in [&mounted_orphan, &mounted_controlled, &empty] {
            std::fs::create_dir_all(
                super::super::workspace::workload(state, run)
                    .unwrap()
                    .join("data"),
            )
            .unwrap();
        }
        let control = super::super::workspace::directory(state, &mounted_controlled).unwrap();
        std::fs::create_dir_all(&control).unwrap();
        let mount_points = vec![
            super::super::workspace::workload(state, &mounted_orphan)
                .unwrap()
                .join("data"),
            super::super::workspace::workload(state, &mounted_controlled).unwrap(),
        ];

        let sampled =
            retained_credits_with_mounts(state, &HashSet::new(), true, || Ok(mount_points))
                .unwrap()
                .unwrap();
        let unavailable = retained_credits_with_mounts(state, &HashSet::new(), true, || {
            Err(Error::unavailable("Fixture mount inventory unavailable."))
        })
        .unwrap()
        .unwrap();
        assert!(sampled.workspace_attempts.is_empty());
        assert!(!sampled.workspace_inventory_truncated);
        assert_eq!(
            (
                sampled.unverified,
                unavailable.workspace_inventory_truncated
            ),
            (HashSet::from([mounted_orphan, mounted_controlled]), true),
        );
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
                    MeasuredFootprint {
                        started: stamp - FOOTPRINT_AGE,
                        proof: ReclaimableFootprint {
                            bytes: 32,
                            attempt_id: "first".into(),
                        },
                    },
                ),
                (
                    "newer".into(),
                    MeasuredFootprint {
                        started: stamp,
                        proof: ReclaimableFootprint {
                            bytes: 64,
                            attempt_id: "last".into(),
                        },
                    },
                ),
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
                MeasuredFootprint {
                    started: Instant::now() - FOOTPRINT_AGE,
                    proof: ReclaimableFootprint {
                        bytes: MIB,
                        attempt_id: "old".into(),
                    },
                },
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
                MeasuredFootprint {
                    started,
                    proof: ReclaimableFootprint {
                        bytes: MIB,
                        attempt_id: "first".into(),
                    },
                },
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
                MeasuredFootprint {
                    started: Instant::now() - Duration::from_secs(8),
                    proof: ReclaimableFootprint {
                        bytes: MIB,
                        attempt_id: "last".into(),
                    },
                },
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
                "protocol": 1,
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
                scan.footprints.insert(
                    run.into(),
                    MeasuredFootprint {
                        started: start - age,
                        proof: ReclaimableFootprint {
                            bytes: MIB,
                            attempt_id: attempt.into(),
                        },
                    },
                );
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
                MeasuredFootprint {
                    started: Instant::now(),
                    proof: ReclaimableFootprint {
                        bytes: 2 * MIB,
                        attempt_id: "replacement".into(),
                    },
                },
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
                MeasuredFootprint {
                    started: Instant::now(),
                    proof: ReclaimableFootprint {
                        bytes: 64,
                        attempt_id: "attempt".into(),
                    },
                },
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

    fn local_manifest(hash: &str) -> Value {
        let block = 4 * MIB;
        json!({ "version": 1, "size": 5 * block, "blockSize": block,
            "blocks": (0..5).map(|index| json!({ "offset": index * block, "size": block, "hash": hash })).collect::<Vec<_>>() })
    }

    #[tokio::test]
    async fn retained_credit_survives_controller_restart_but_not_a_journal_replacement() {
        let state = tempfile::tempdir().unwrap();
        let (run, attempt) = (crate::config::id(), crate::config::id());
        let directory = crate::storage::environment::directory(state.path(), &run)
            .unwrap()
            .join("lazy");
        let root = super::super::workspace::directory(state.path(), &run).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("attempt"), &attempt).unwrap();
        let payload = vec![7; 4 * MIB as usize];
        let hash = crate::storage::digest::block(&payload);
        std::fs::create_dir_all(directory.join("cache")).unwrap();
        std::fs::write(directory.join("cache").join(&hash), &payload).unwrap();
        let disk = crate::storage::LazyDisk::create(&directory, &local_manifest(&hash)).unwrap();
        std::fs::write(directory.join("cache").join(&hash), &payload).unwrap();
        record_retained(&directory, &attempt, 20 * MIB)
            .await
            .unwrap();
        let sample = Capacity::default()
            .report(state.path(), u64::MAX, None, || Ok((4 * MIB).into()))
            .await
            .unwrap();
        assert!(sample.retained_bytes[&run] > 0);
        assert!(sample.unverified_retained_workspaces.contains(&run));
        assert!(
            !sample
                .retained_workspace_attempts
                .as_ref()
                .unwrap()
                .contains_key(&run)
        );
        let storage = crate::file_lock::exclusive(
            &state.path().join("storage.lock"),
            "Background preparation owns storage.",
        )
        .unwrap();
        let busy_sample = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            Capacity::default().report(state.path(), u64::MAX, None, || Ok((4 * MIB).into())),
        )
        .await
        .expect("busy storage must not delay fresh telemetry")
        .unwrap();
        assert!(busy_sample.retained_bytes.is_empty());
        assert!(busy_sample.retained_workspace_attempts.is_none());
        assert!(busy_sample.retained_inventory_busy);
        assert_eq!(busy_sample.protocol, 1);
        drop(storage);
        let owner =
            crate::file_lock::exclusive(&root.join("owner.lock"), "Workspace is active.").unwrap();
        let owned_sample = Capacity::default()
            .report(state.path(), u64::MAX, None, || Ok((4 * MIB).into()))
            .await
            .unwrap();
        assert!(owned_sample.unverified_retained_workspaces.contains(&run));
        assert!(!owned_sample.retained_inventory_busy);
        assert!(!owned_sample.retained_workspace_inventory_truncated);
        drop(owner);
        super::super::disk::use_active_allowances(state.path())
            .await
            .unwrap();
        let negotiated = Capacity::default()
            .report(state.path(), u64::MAX, None, || Ok((4 * MIB).into()))
            .await
            .unwrap();
        assert!(!negotiated.retained_bytes.contains_key(&run));
        assert!(negotiated.unverified_retained_workspaces.contains(&run));
        drop(disk);
        let original = directory.with_file_name("previous");
        std::fs::rename(&directory, &original).unwrap();
        std::fs::create_dir(&directory).unwrap();
        std::fs::copy(
            original.join("capacity.json"),
            directory.join("capacity.json"),
        )
        .unwrap();
        let legacy = retained_credits(state.path(), &HashSet::new(), false)
            .unwrap()
            .unwrap();
        assert!(!legacy.credits.contains_key(&run));
    }

    #[test]
    fn retained_workspace_proof_checks_the_directory_tree_without_capacity_accounting() {
        let state = tempfile::tempdir().unwrap();
        let (run, attempt) = (crate::config::id(), crate::config::id());
        let environment = crate::storage::environment::directory(state.path(), &run).unwrap();
        let root = super::super::workspace::directory(state.path(), &run).unwrap();
        let workload = super::super::workspace::workload(state.path(), &run).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("attempt"), &attempt).unwrap();
        std::fs::write(root.join("block-initialized"), b"1").unwrap();
        std::fs::create_dir_all(&environment).unwrap();
        std::fs::write(environment.join("directory.json"), b"{}").unwrap();
        for path in ["data/home", "data/workspaces", "data/output"] {
            std::fs::create_dir_all(workload.join(path)).unwrap();
        }

        let sample = || {
            retained_credits(state.path(), &HashSet::new(), true)
                .unwrap()
                .unwrap()
        };
        assert!(!sample().workspace_attempts.contains_key(&run));
        std::fs::write(
            environment.join("directory.json"),
            serde_json::to_vec(&super::super::directory::format(&Value::Null)).unwrap(),
        )
        .unwrap();
        assert!(!sample().workspace_attempts.contains_key(&run));
        super::super::quota::write_retained_owner_fixture(&workload).unwrap();
        let verify_tree = || {
            super::super::bases::require_retained_workspace_with(
                state.path(),
                &run,
                &[],
                super::super::quota::require_retained_owner_record_fixture,
            )
        };
        assert!(verify_tree().is_ok());
        // The inode record is valid, and the filesystem project remains unassigned.
        let unassigned = sample();
        assert!(!unassigned.workspace_attempts.contains_key(&run));
        assert!(unassigned.quotas.is_empty());
        assert!(
            super::super::bases::require_retained_workspace_with(
                state.path(),
                &run,
                &[workload.join("data/workspaces/foreign-mount")],
                super::super::quota::require_retained_owner_record_fixture,
            )
            .unwrap_err()
            .is_conflict()
        );

        let workspaces = workload.join("data/workspaces");
        let alias = workload.join("data/old-workspaces");
        std::fs::rename(&workspaces, &alias).unwrap();
        assert!(verify_tree().is_err());

        std::os::unix::fs::symlink(&alias, &workspaces).unwrap();
        assert!(verify_tree().is_err());

        std::fs::remove_file(workspaces).unwrap();
        std::fs::rename(alias, workload.join("data/workspaces")).unwrap();
        std::fs::rename(&workload, workload.with_file_name("previous-workload")).unwrap();
        for path in ["data/home", "data/workspaces", "data/output"] {
            std::fs::create_dir_all(workload.join(path)).unwrap();
        }
        assert!(verify_tree().is_err());
    }

    #[tokio::test]
    async fn negotiated_observation_reports_preparation_commitments_by_attempt() {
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
        let legacy = capacity
            .report(state.path(), u64::MAX, None, || Ok((0).into()))
            .await
            .unwrap();
        let legacy_wire = serde_json::to_value(&legacy).unwrap();
        assert!(legacy_wire.get("stamp").is_none());
        assert!(legacy_wire.get("reclaimable").is_none());
        assert!(legacy_wire.get("measuringReclaimable").is_none());
        assert!(legacy_wire.get("preparationBytes").is_none());

        super::super::disk::use_active_allowances(state.path())
            .await
            .unwrap();
        let progress = reservation.progress().unwrap();
        let negotiated = capacity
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
        assert_eq!(negotiated.preparation_bytes[&attempt], 1024 * MIB);
        assert_eq!(negotiated.used_bytes, 512 * MIB);
        assert!(released.preparation_bytes.is_empty());
    }

    #[tokio::test]
    async fn observations_exclude_repeated_journal_overwrites_sparse_tmp_and_old_cache_generations()
    {
        use crate::storage::Disk;
        let state = tempfile::tempdir().unwrap();
        let (run, attempt) = (crate::config::id(), crate::config::id());
        let directory = crate::storage::environment::directory(state.path(), &run)
            .unwrap()
            .join("lazy");
        let payload = vec![7; 4 * MIB as usize];
        let hash = crate::storage::digest::block(&payload);
        std::fs::create_dir_all(directory.join("cache")).unwrap();
        std::fs::write(directory.join("cache").join(&hash), &payload).unwrap();
        let disk = crate::storage::LazyDisk::create(&directory, &local_manifest(&hash)).unwrap();
        for byte in 1..=16 {
            disk.write_at(0, &vec![byte; MIB as usize]).unwrap();
        }
        disk.sync().unwrap();
        assert!(disk.accounting().unwrap()["journalBytes"].as_u64().unwrap() > 8 * MIB);
        let temporary = super::super::workspace::directory(state.path(), &run)
            .unwrap()
            .join("tmp");
        std::fs::create_dir_all(&temporary).unwrap();
        std::fs::File::create(temporary.join("sparse"))
            .unwrap()
            .set_len(16 * MIB)
            .unwrap();
        let mut capacity = Capacity::default();
        capacity.register(&attempt, &run, 64 * MIB);
        capacity
            .observe(&attempt, 20 * MIB, 16 * MIB, 64 * MIB)
            .unwrap();
        let sample = capacity
            .report(state.path(), u64::MAX, None, || Ok((40 * MIB).into()))
            .await
            .unwrap();
        assert!(sample.owned_bytes[&attempt] > 0 && sample.owned_bytes[&attempt] <= 4 * MIB);
        std::fs::write(directory.join("cache").join(&hash), &payload).unwrap();
        std::fs::write(directory.join("cache").join("obsolete-hash"), &payload).unwrap();
        let sample = capacity
            .report(state.path(), u64::MAX, None, || Ok((48 * MIB).into()))
            .await
            .unwrap();
        assert!(sample.owned_bytes[&attempt] > 0 && sample.owned_bytes[&attempt] <= 4 * MIB);
        std::fs::hard_link(
            directory.join("cache").join(&hash),
            state.path().join("shared"),
        )
        .unwrap();
        assert_eq!(
            capacity
                .report(state.path(), u64::MAX, None, || Ok((48 * MIB).into()))
                .await
                .unwrap()
                .owned_bytes[&attempt],
            0
        );
    }

    #[test]
    fn threshold_oscillation_does_not_flood_the_coding_agent() {
        let mut capacity = Capacity::default();
        capacity.register("attempt", "run", 100 * MIB);
        assert!(
            capacity
                .observe("attempt", 81 * MIB, 0, 100 * MIB)
                .unwrap()
                .1
                .is_some()
        );
        for used in [79, 81, 79, 81] {
            assert!(
                capacity
                    .observe("attempt", used * MIB, 0, 100 * MIB)
                    .unwrap()
                    .1
                    .is_none()
            );
        }
        assert!(
            capacity
                .observe("attempt", 91 * MIB, 0, 100 * MIB)
                .unwrap()
                .1
                .is_some()
        );
        capacity.attempts.get_mut("attempt").unwrap().last_notice_at -= 60_001;
        assert!(
            capacity
                .observe("attempt", 70 * MIB, 0, 100 * MIB)
                .unwrap()
                .1
                .is_some()
        );
    }

    #[test]
    fn task_limit_counts_tmp_and_reports_cleanup_without_requesting_more_growth() {
        let gib = 1024 * MIB;
        for allowance in [150 * gib, 504 * gib] {
            let mut capacity = Capacity::default();
            capacity.register("attempt", "run", allowance);
            capacity.negotiated = true;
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
            "protocol": 1, "maxTaskDiskMiB": 200 * 1024,
            "grants": [{ "attemptId": "attempt", "allowanceMiB": 152 * 1024, "reason": "granted" }],
        }), 1024 * gib);
        assert_eq!(capacity.attempts["attempt"].bytes, 152 * gib);
        capacity.apply(
            &json!({ "protocol": 1, "maxTaskDiskMiB": 100 * 1024, "grants": [] }),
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
        capacity.negotiated = true;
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
            &json!({ "protocol": 1, "maxTaskDiskMiB": 100 * 1024, "grants": [] }),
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
            &json!({ "protocol": 1, "maxTaskDiskMiB": 200 * 1024, "grants": [] }),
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
            "protocol": 1, "maxTaskDiskMiB": 150 * 1024,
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
                "protocol": 1, "grants": [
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
                "protocol": 1, "grants": [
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
        capacity.negotiated = true;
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
        capacity.apply(&json!({ "protocol": 1, "grants": [{ "attemptId": "attempt", "allowanceMiB": 40960, "reason": "granted" }] }), 100 * gib);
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
        capacity.apply(&json!({ "protocol": 1, "grants": [{ "attemptId": "attempt", "allowanceMiB": 32768 }] }), 100 * gib);
        assert_eq!(capacity.attempts["attempt"].bytes, 40 * gib);
    }
}
