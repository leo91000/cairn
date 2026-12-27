//! Expensive diagnostics never own the controller liveness path.
use super::super::capacity::{NATIVE_CAPACITY_SAMPLE_PERIOD, archives_share_pool};
use super::*;
use crate::nodes::disk_capacity::{STAGING_PRESSURE, StagingCapacity};
use crate::project_archives::Trim;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    os::unix::fs::MetadataExt,
    time::Instant,
};

const MAX_SAMPLE_AGE: Duration = Duration::from_secs(15);

const FOCUSED_DELIVERY_AGE: Duration = NATIVE_CAPACITY_SAMPLE_PERIOD.saturating_mul(3);
const MAX_FOCUSED_SAMPLES: usize = 3;

fn controller_staging_capacity(
    state: &Path,
    control: &Path,
    pool: &Path,
    applied: Option<&storage::policy::Configuration>,
) -> Result<(StagingCapacity, HashMap<String, u64>)> {
    let shares_pool = std::fs::metadata(control)?.dev() == std::fs::metadata(pool)?.dev();
    let control_stats = crate::nodes::connector::filesystem(control)?;
    let free_inodes = control_stats.f_favail;
    let work_pool_free_inodes = if shares_pool {
        free_inodes
    } else {
        crate::nodes::connector::filesystem(pool)?.f_favail
    };
    let (peers, attempts) = disk::control_preparations(state, control)?;
    let (headroom_bytes, deficit, operating_reserve_bytes) = if let Some(applied) = applied {
        disk::physical_headroom_for_policy(state, control, &applied.policy, peers)?
    } else {
        disk::physical_headroom_and_deficit(
            state,
            control,
            &storage::policy::Policy::default(),
            peers,
        )?
    };
    let capacity = StagingCapacity {
        storage_policy_generation: applied.map(|configuration| configuration.generation),
        headroom_bytes,
        headroom_deficit_bytes: Some(deficit),
        operating_reserve_bytes: Some(operating_reserve_bytes),
        allocation_unit: super::super::quota::observed_allocation_unit(control).unwrap_or(0),
        free_inodes,
        work_pool_free_inodes,
        work_quota: super::super::quota::project_quota_geometry(pool)?,
        shares_pool,
    };
    Ok((capacity, attempts))
}

type HealthSample = (Instant, Value);

#[derive(Clone, Default)]
pub(super) struct Telemetry(Arc<Mutex<TelemetrySamples>>);

#[derive(Default)]
struct TelemetrySamples {
    latest: Option<HealthSample>,
    focused: VecDeque<HealthSample>,
}

impl TelemetrySamples {
    fn publish(&mut self, value: Value, focused: bool) {
        let reported_at = Instant::now();
        self.focused.retain(|(reported, previous)| {
            reported.elapsed() < FOCUSED_DELIVERY_AGE
                && can_forward_focused_report(previous, &value)
                && !(focused && covers_proofs(&value, previous))
        });
        if focused
            && !self
                .focused
                .iter()
                .any(|(_, previous)| covers_proofs(previous, &value))
        {
            if self.focused.len() == MAX_FOCUSED_SAMPLES {
                self.focused.pop_front();
            }
            self.focused.push_back((reported_at, value.clone()));
        }
        self.latest = Some((reported_at, value));
    }

    fn take_for_heartbeat(&mut self) -> Option<HealthSample> {
        self.focused
            .retain(|(reported, _)| reported.elapsed() < FOCUSED_DELIVERY_AGE);
        self.focused.pop_front()
    }
}

fn equal_report_fields(previous: &Value, current: &Value, ignored: &[&str]) -> bool {
    let (Some(previous), Some(current)) = (previous.as_object(), current.as_object()) else {
        return false;
    };
    let relevant = |key: &str| !ignored.contains(&key);
    previous
        .iter()
        .filter(|(key, _)| relevant(key))
        .all(|(key, old)| current.get(key) == Some(old))
        && current
            .keys()
            .filter(|key| relevant(key))
            .all(|key| previous.contains_key(key))
}

fn equal_attempt_membership(previous: &Value, current: &Value) -> bool {
    if previous == current {
        return true;
    }
    let (Some(previous), Some(current)) = (previous.as_array(), current.as_array()) else {
        return false;
    };
    let previous: HashSet<_> = previous.iter().filter_map(Value::as_str).collect();
    let current: HashSet<_> = current.iter().filter_map(Value::as_str).collect();
    previous == current
}

fn equal_exclusive_pool_usage(previous: &Value, current: &Value) -> bool {
    previous == current
        || (equal_report_fields(previous, current, &["matchedAttempts"])
            && equal_attempt_membership(&previous["matchedAttempts"], &current["matchedAttempts"]))
}

fn can_forward_focused_report(previous: &Value, current: &Value) -> bool {
    let previous = &previous["diskGrowth"];
    let current = &current["diskGrowth"];
    current["stamp"].is_object()
        && current["retainedInventoryBusy"] != true
        && previous["stamp"]["bootId"] == current["stamp"]["bootId"]
        && equal_report_fields(
            previous,
            current,
            &[
                "capturedAt",
                "stamp",
                "reclaimable",
                "measuringReclaimable",
                "canMeasureReclaimable",
                "preparedWorkAttempts",
                "reactiveGrowthAttempts",
                "exclusivePoolUsage",
            ],
        )
        && equal_attempt_membership(
            &previous["preparedWorkAttempts"],
            &current["preparedWorkAttempts"],
        )
        && equal_attempt_membership(
            &previous["reactiveGrowthAttempts"],
            &current["reactiveGrowthAttempts"],
        )
        && equal_exclusive_pool_usage(
            &previous["exclusivePoolUsage"],
            &current["exclusivePoolUsage"],
        )
        && previous["reclaimable"].as_object().is_some_and(|proofs| {
            proofs.iter().all(|(run, proof)| {
                current["retainedQuota"][run]["attemptId"] == proof["attemptId"]
                    && current["reclaimable"]
                        .get(run)
                        .is_none_or(|newer| newer == proof)
            })
        })
}

fn covers_proofs(current: &Value, previous: &Value) -> bool {
    let current = &current["diskGrowth"]["reclaimable"];
    previous["diskGrowth"]["reclaimable"]
        .as_object()
        .is_some_and(|proofs| {
            proofs
                .iter()
                .all(|(run, proof)| current.get(run) == Some(proof))
        })
}

impl Controller {
    pub(super) fn independent_storage_generation(&self) -> Option<String> {
        // Logs grow on the controller filesystem and outside work quotas.
        // Include this controller's log epoch alongside cross-process writers.
        let log = self.log_lock.try_lock().ok()?;
        let disk = disk::independent_storage_generation(&self.state)?;
        Some(format!("{disk}/{}", log.epoch))
    }

    pub(super) async fn health(&self) -> Value {
        self.health_report(false).await
    }

    pub(super) async fn heartbeat_health(&self) -> Value {
        self.health_report(true).await
    }

    async fn health_report(&self, heartbeat: bool) -> Value {
        let sample = {
            let mut telemetry = self.telemetry.0.lock().await;
            let mut sample = telemetry.latest.clone();
            if heartbeat
                && let Some((_, focused)) = telemetry.take_for_heartbeat()
                && let Some((_, latest)) = &mut sample
            {
                // The original stamp covers the equivalent capacity inputs
                // and this proof set. Ordinary health always comes from latest.
                latest["diskGrowth"] = focused["diskGrowth"].clone();
            }
            sample
        };
        let (mut value, age) = match sample {
            Some((sampled, value)) => (value, Some(sampled.elapsed())),
            None => (json!({}), None),
        };
        // Health remains available if an in-flight allocation owns capacity.
        // Reactive requests require a fresh ownership check in that case too.
        super::super::capacity::Capacity::filter_cached_reactive_requests(
            &mut value,
            self.capacity.try_lock().ok().as_deref(),
        );
        let fresh = age.is_some_and(|age| age <= MAX_SAMPLE_AGE);
        value["status"] = if fresh { "ok" } else { "degraded" }.into();
        value["backend"] = "native".into();
        value["runtimeId"] = crate::nodes::component_runtime().into();
        value["dataRoot"] = json!(self.data);
        if let Ok(active) = self.active.try_lock() {
            value["activeRuns"] = active.len().into();
        }
        value["telemetryAgeMs"] = age.map(|age| age.as_millis() as u64).into();
        value["bootstrapObservation"] = self.bootstrap.health();
        value
    }

    async fn sample_health_once(&self, cgroup_root: &Path) -> Result<(Value, bool)> {
        // The stamp must precede every input used to authorize a later expiry.
        let started_at = crate::config::now();
        let stamp = disk::active_allowances_only(&self.state)
            .then(crate::nodes::disk_capacity::PoolStamp::capture)
            .flatten();
        let captured = if stamp.is_some() {
            self.capacity.lock().await.capture_reclamation_footprints()
        } else {
            None
        };
        let focused = captured.is_some();
        let independent_generation = stamp
            .as_ref()
            .and_then(|_| self.independent_storage_generation());
        // This phase is sampled before work-pool inode counts. A startup
        // can only spend its reserved work inodes before marking started.
        let prepared_work_attempts = if stamp.is_some() {
            self.active
                .lock()
                .await
                .iter()
                .filter(|(_, attempt)| attempt.started)
                .map(|(id, _)| id.clone())
                .collect()
        } else {
            std::collections::HashSet::new()
        };
        // The staging limits must name the precise applied policy used by
        // this observation, even if the cached health outlives a policy edit.
        let applied = self.storage_policy.current().await;
        let (state, control) = (self.state.clone(), self.data.clone());
        let workloads = cgroup_root.join(systemd::workload_cgroup()?.trim_start_matches('/'));
        let (capabilities, data_pool, staging, memory_bytes) =
            tokio::task::spawn_blocking(move || -> Result<_> {
                let capabilities = crate::nodes::connector::capabilities(&state)?;
                systemd::tools(&crate::nodes::component_runtime())?;
                // Filesystem, reflink support and quota enforcement of the pool;
                // an unavailable pool is reported by the storage checks instead.
                let data_pool = super::super::quota::describe(&state).ok();
                let staging = disk::active_allowances_only(&state)
                    .then(|| {
                        controller_staging_capacity(
                            &state,
                            &control,
                            &workspace::data_root(&state),
                            applied.as_ref(),
                        )
                    })
                    .transpose()?;

                // As on VM nodes, exclude reclaimable inactive file pages from
                // reported usage. Budget enforcement still uses the full charge.
                let memory_bytes = crate::microvm::budget::memory_usage(&workloads)?;
                Ok((capabilities, data_pool, staging, memory_bytes))
            })
            .await
            .map_err(Error::internal)??;
        let budget = self.budget.lock().await.clone();
        let capacity = self.capacity.lock().await.clone();
        let budget_bytes = budget.limits.disk_mi_b.saturating_mul(disk::MIB);
        let (data, state) = (self.data.clone(), self.state.clone());
        let mut observation = capacity
            .report(&self.state, budget_bytes, captured, move || {
                disk::actual_usage_parts(&data, &state)
            })
            .await?;
        observation.captured_at = started_at;
        observation.stamp = stamp;
        observation.prepared_work_attempts = prepared_work_attempts;
        let (staging, staging_attempts) = staging.unzip();
        if observation.stamp.is_some() {
            observation.staging = staging;
            observation.control_staging_attempts = staging_attempts.unwrap_or_default();
            observation.independent_storage_generation = independent_generation
                .filter(|before| self.independent_storage_generation().as_ref() == Some(before));
        }
        if observation.stamp.is_none() {
            observation.reclaimable.clear();
            observation.observed_free_bytes = None;
            observation.retained_quota.clear();
            observation.measuring_reclaimable = false;
            observation.can_measure_reclaimable = false;
            observation.reflink_pool = false;
            observation.reflink_pool_verified = false;
            observation.exclusive_pool_usage = None;
            observation.retained_inventory_busy = false;
            observation.preparation_bytes.clear();
            observation.staging_attempts.clear();
            observation.pool_staging_bytes = 0;
            observation.other_preparation_bytes = 0;
        }
        let offer_focused_proof = focused
            && observation.independent_storage_generation.is_some()
            && observation
                .reclaimable
                .values()
                .any(|proof| proof.bytes > 0);
        let used = observation.used_bytes;
        let usage = json!({
            "memoryMiB": memory_bytes / disk::MIB,
            "diskMiB": used.div_ceil(disk::MIB),
            "diskBytes": used,
        });
        let value = json!({
            "capabilities": capabilities,
            "activeRuns": self.active.lock().await.len(),
            "nativeMode": self.mode.lock().await.clone(),
            "pool": { "capacity": budget.slots },
            "sharedResources": true,
            "budget": budget,
            "usage": usage,
            "pressure": staging.is_some_and(|capacity| {
                !capacity.shares_pool
                    && (capacity.headroom_bytes <= disk::METADATA_RESERVE || capacity.free_inodes == 0)
            }).then_some(STAGING_PRESSURE),
            "diskGrowth": observation,
            "storagePolicy": self.storage_policy.current().await,
            "dataPool": data_pool
        });
        Ok((value, offer_focused_proof))
    }

    /// Archives are disposable and the environments that the manager expires for lack
    /// of space are not. None when archives went, so the sample is out of date.
    pub(super) async fn with_trimmed_archives(&self, mut sample: Value) -> Option<Value> {
        match self.trim_archives(&sample).await {
            Ok(Trim::Freed) => return None,
            Ok(Trim::Settled) => return Some(sample),
            Ok(Trim::Blocked) => {}
            Err(error) => tracing::warn!(
                status = error.status,
                "Project archives did not follow the lost disk space"
            ),
        }
        // Without it, the manager cannot expire an environment on this sample.
        sample["diskGrowth"]["independentStorageGeneration"] = Value::Null;
        Some(sample)
    }

    async fn trim_archives(&self, sample: &Value) -> Result<Trim> {
        let usable = self.space_for_archives(sample).await?;
        crate::project_archives::trim(&self.data, &self.state, usable).await
    }

    pub(super) async fn space_for_archives(
        &self,
        sample: &Value,
    ) -> Result<crate::project_archives::Usable> {
        let observation: crate::nodes::disk_capacity::Observation =
            serde_json::from_value(sample["diskGrowth"].clone())?;
        let limit = sample["budget"]["limits"]["diskMiB"].as_u64().unwrap_or(0);
        let owned = observation
            .owned_bytes
            .values()
            .fold(0, |total: u64, bytes| total.saturating_add(*bytes));
        // The manager reserves the growth that it grants on this sample at once. The next
        // sample would be too late to remove archives instead of an idle environment.
        let requested = (observation.requests.len() as u64)
            .saturating_mul(crate::nodes::disk_capacity::STEP_MIB * disk::MIB);
        let promised = self.capacity.lock().await.promised_bytes();
        let promised = promised.saturating_add(requested);
        // Files that active work shares with a base or another copy count as owned, yet
        // rewriting them needs new blocks. The manager only credits its own blocks.
        let kept = crate::project_archives::kept_free(&self.data);
        let backed = observation.exclusive_pool_usage.as_ref().map(|usage| {
            let grants = promised.saturating_add(kept);
            usage.start_backing(observation.used_bytes, observation.free_bytes, grants)
        });
        let unspent = promised.saturating_sub(owned.min(backed.unwrap_or(owned)));
        let logical = limit
            .saturating_mul(disk::MIB)
            .saturating_sub(observation.used_bytes)
            .saturating_sub(unspent);
        // On a disk that they share, the archives take the same space as the pool. Low
        // space on a separate disk does not expire environments.
        let (disk, shared) = match observation.staging {
            Some(staging) => {
                let headroom = staging.headroom_bytes;
                let shared = staging.shares_pool;
                (headroom, shared.then(|| headroom.saturating_sub(unspent)))
            }
            // A new runtime only measures staging once the manager has answered it.
            None => {
                let (_, free) = crate::storage::policy::physical_space(&self.data)?;
                let shared = archives_share_pool(&self.data, &self.state);
                (free, shared.then_some(free))
            }
        };
        Ok(crate::project_archives::Usable {
            disk: shared.unwrap_or(disk),
            budget: Some(shared.map_or(logical, |physical| logical.min(physical))),
        })
    }

    pub(super) async fn sample_health(self) {
        let telemetry_wakeup = self.capacity.lock().await.telemetry_wakeup();
        loop {
            let started = Instant::now();
            match self.sample_health_once(Path::new("/sys/fs/cgroup")).await {
                Ok((value, has_proof)) => {
                    let Some(value) = self.with_trimmed_archives(value).await else {
                        continue;
                    };
                    let has_proof =
                        has_proof && !value["diskGrowth"]["independentStorageGeneration"].is_null();
                    self.telemetry.0.lock().await.publish(value, has_proof);
                }
                Err(error) => tracing::warn!(
                    target: "cairn_performance",
                    status = error.status,
                    elapsed_ms = started.elapsed().as_millis() as u64,
                    "Native telemetry sampling failed; retaining last sample"
                ),
            }
            tokio::select! {
                () = self.stop.cancelled() => return,
                () = telemetry_wakeup.notified() => {},
                () = tokio::time::sleep(NATIVE_CAPACITY_SAMPLE_PERIOD) => {},
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn next_heartbeat_gets_focused_proofs_even_after_a_later_health_sample() {
        let (_root, controller) = super::super::tests::fixture().await;
        let report = |at, reclaimable| {
            json!({
                "nativeMode": { "observedAt": at },
                "diskGrowth": {
                    "capturedAt": at, "freeBytes": 100,
                    "stamp": { "bootId": "boot", "bootMs": at },
                    "independentStorageGeneration": "pool",
                    "preparedWorkAttempts": ["first", "second"],
                    "exclusivePoolUsage": { "usablePoolBytes": 100, "matchedAttempts": ["first", "second"] },
                    "retainedQuota": { "old": { "attemptId": "a" }, "new": { "attemptId": "b" } },
                    "reclaimable": reclaimable,
                },
            })
        };
        let old = json!({ "attemptId": "a", "bytes": 20 });
        let new = json!({ "attemptId": "b", "bytes": 30 });
        {
            let mut telemetry = controller.telemetry.0.lock().await;
            telemetry.publish(report(10, json!({ "old": old })), true);
            telemetry.publish(report(11, json!({ "old": old, "new": new })), true);
            let mut fewer_proofs = report(12, json!({ "new": new }));
            fewer_proofs["diskGrowth"]["preparedWorkAttempts"] = json!(["second", "first"]);
            fewer_proofs["diskGrowth"]["exclusivePoolUsage"]["matchedAttempts"] =
                json!(["second", "first"]);
            telemetry.publish(fewer_proofs, true);
        }
        assert_eq!(controller.health().await["diskGrowth"]["capturedAt"], 12);
        let local = |query| Request::builder().uri(query).body(Body::empty()).unwrap();
        let response =
            super::super::handler(State(controller.clone()), local("/health?nativeCapacity=1"))
                .await
                .unwrap();
        let sample: Value = serde_json::from_slice(
            &axum::body::to_bytes(response.into_body(), 1_000_000)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(sample["diskGrowth"]["capturedAt"], 11);
        assert_eq!(sample["nativeMode"]["observedAt"], 12);
        assert_eq!(
            sample["diskGrowth"]["reclaimable"],
            json!({ "old": old, "new": new })
        );
        assert_eq!(
            controller.heartbeat_health().await["diskGrowth"]["capturedAt"],
            12
        );

        let mut newer = report(14, json!({ "new": new }));
        newer["diskGrowth"]["retainedQuota"]["old"]["attemptId"] = "replacement".into();
        {
            let mut telemetry = controller.telemetry.0.lock().await;
            telemetry.publish(report(13, json!({ "old": old, "new": new })), true);
            telemetry.publish(newer, true);
        }
        assert_eq!(
            controller.heartbeat_health().await["diskGrowth"]["capturedAt"],
            14
        );
        {
            let mut telemetry = controller.telemetry.0.lock().await;
            telemetry.publish(report(15, json!({ "old": old, "new": new })), true);
            let mut roomy = report(16, json!({ "new": new }));
            roomy["diskGrowth"]["freeBytes"] = 120.into();
            telemetry.publish(roomy, true);
        }
        assert_eq!(
            controller.heartbeat_health().await["diskGrowth"]["capturedAt"],
            16
        );
        {
            let mut telemetry = controller.telemetry.0.lock().await;
            telemetry.publish(report(17, json!({ "old": old, "new": new })), true);
            let mut staging_changed = report(18, json!({ "new": new }));
            staging_changed["diskGrowth"]["staging"]["freeInodes"] = 32.into();
            telemetry.publish(staging_changed, true);
        }
        assert_eq!(
            controller.heartbeat_health().await["diskGrowth"]["capturedAt"],
            18
        );
        {
            let mut telemetry = controller.telemetry.0.lock().await;
            telemetry.publish(report(19, json!({ "old": old })), true);
            telemetry.publish(report(20, json!({ "new": new })), true);
            telemetry.publish(report(21, json!({})), false);
        }
        assert_eq!(
            controller.heartbeat_health().await["diskGrowth"]["capturedAt"],
            19
        );
        assert_eq!(
            controller.heartbeat_health().await["diskGrowth"]["capturedAt"],
            20
        );
        assert_eq!(
            controller.heartbeat_health().await["diskGrowth"]["capturedAt"],
            21
        );
    }

    #[test]
    fn work_pool_reclamation_cannot_restore_headroom_to_a_separate_controller_disk() {
        let root = tempfile::tempdir_in("/var/tmp").unwrap();
        let control = root.path();
        let other = Path::new("/dev/shm");
        let (total, _) = storage::policy::physical_space(control).unwrap();
        let policy = storage::policy::Policy {
            reserve_mi_b: total / disk::MIB + 1,
            ..Default::default()
        };
        std::fs::write(
            control.join("storage-policy.json"),
            serde_json::to_vec(&policy).unwrap(),
        )
        .unwrap();

        assert_ne!(
            std::fs::metadata(control).unwrap().dev(),
            std::fs::metadata(other).unwrap().dev()
        );
        let (separate, _) = controller_staging_capacity(control, control, other, None).unwrap();
        let (shared, _) = controller_staging_capacity(control, control, control, None).unwrap();
        assert_eq!(separate.headroom_bytes, 0);
        assert!(separate.free_inodes > 0);
        assert!(!separate.shares_pool);
        assert!(separate.work_pool_free_inodes > 0);
        assert!(shared.shares_pool);
        assert_eq!(shared.headroom_bytes, 0);
        assert!(shared.headroom_deficit_bytes.is_some_and(|bytes| bytes > 0));
        assert_eq!(shared.work_pool_free_inodes, shared.free_inodes);

        let applied = storage::policy::Configuration {
            generation: 3,
            policy: storage::policy::Policy {
                reserve_mi_b: 64,
                reserve_percent: 1,
            },
        };
        let (fresh, _) =
            controller_staging_capacity(control, control, other, Some(&applied)).unwrap();
        assert_eq!(fresh.storage_policy_generation, Some(3));
        assert_eq!(
            fresh.operating_reserve_bytes,
            Some(applied.policy.reserve(total))
        );
    }

    #[tokio::test(flavor = "current_thread")]
    async fn stalled_physical_worker_does_not_delay_health_or_cancellation() {
        struct Stalled(std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);
        #[async_trait::async_trait]
        impl super::super::super::cleanup::Work for Stalled {
            async fn run(&mut self) -> Result<()> {
                self.0.send(()).unwrap();
                self.1.recv().unwrap();
                Ok(())
            }
        }
        let (_root, controller) = super::super::tests::fixture().await;
        let (entered, received) = std::sync::mpsc::channel();
        let (release, blocked) = std::sync::mpsc::channel();
        let mut ticket = controller
            .cleanup
            .start(
                &controller.state,
                &crate::config::id(),
                &crate::config::id(),
                Stalled(entered, blocked),
            )
            .unwrap();
        received.recv_timeout(Duration::from_secs(3)).unwrap();
        let health = tokio::time::timeout(Duration::from_millis(100), controller.health()).await;
        controller.stop.cancel();
        release.send(()).unwrap();
        assert_eq!(health.unwrap()["backend"], "native");
        assert!(matches!(
            ticket.wait(Duration::from_secs(3)).await,
            super::super::super::cleanup::Outcome::Complete
        ));
    }

    #[tokio::test]
    async fn retained_credit_sampling_cannot_reject_a_stopped_workspace_delete() {
        use std::io::Write;

        for cancel_sample in [false, true] {
            let (_root, controller) = super::super::tests::fixture().await;
            let run = crate::config::id();
            let root = workspace::directory(&controller.state, &run).unwrap();
            let directory = storage::environment::directory(&controller.state, &run).unwrap();
            std::fs::create_dir_all(&root).unwrap();
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(directory.join("directory.json"), b"{}").unwrap();
            std::fs::write(
                directory.join("capacity.json"),
                serde_json::to_vec(&json!({ "workspaceBytes": disk::MIB })).unwrap(),
            )
            .unwrap();
            let attempt_path = root.join("attempt");
            let fifo = std::ffi::CString::new(attempt_path.as_os_str().as_encoded_bytes()).unwrap();
            assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);

            // Opening the writer proves the real sampler has acquired owner.lock
            // and reached its attempt read. Hold that read across the HTTP request.
            let (opened, observed_open) = tokio::sync::oneshot::channel();
            let (release, released) = std::sync::mpsc::channel();
            let writer = std::thread::spawn(move || {
                let mut file = std::fs::OpenOptions::new()
                    .write(true)
                    .open(attempt_path)
                    .unwrap();
                opened.send(()).unwrap();
                released.recv_timeout(Duration::from_secs(10)).unwrap();
                file.write_all(b"stopped-attempt").unwrap();
            });
            let state = controller.state.clone();
            let sampling = tokio::spawn(async move {
                crate::native::capacity::Capacity::default()
                    .report(&state, u64::MAX, None, || Ok(0.into()))
                    .await
            });
            tokio::time::timeout(Duration::from_secs(5), observed_open)
                .await
                .unwrap()
                .unwrap();
            let no_foreground_intent = crate::file_lock::exclusive(
                &controller.state.join("storage-foreground.lock"),
                "Diagnostic sampling must not preempt background preparation.",
            )
            .is_ok();
            if cancel_sample {
                sampling.abort();
            }
            let request = Request::builder()
                .method("POST")
                .uri(format!("/disks/{run}/delete"))
                .header("authorization", "Bearer synthetic-private-controller-token")
                .body(Body::from(r#"{"permanentlyDeleted":true}"#))
                .unwrap();
            let mut deleting =
                tokio::spawn(
                    async move { super::super::handler(State(controller), request).await },
                );
            let early_result =
                tokio::time::timeout(Duration::from_millis(100), &mut deleting).await;
            release.send(()).unwrap();
            writer.join().unwrap();
            let sample_result = sampling.await;
            assert!(
                no_foreground_intent,
                "diagnostics must not advertise foreground intent"
            );
            if cancel_sample {
                assert!(sample_result.err().unwrap().is_cancelled());
            } else {
                sample_result.unwrap().unwrap();
            }
            let result = match early_result {
                Ok(result) => result,
                Err(_) => tokio::time::timeout(Duration::from_secs(5), deleting)
                    .await
                    .unwrap(),
            };
            let response = result
                .unwrap()
                .expect("a stopped workspace delete must wait for diagnostic ownership to release");
            assert_eq!(response.status(), 200);
            assert!(!root.join("attempt").exists());
        }
    }

    #[tokio::test]
    async fn blocked_diagnostic_read_keeps_single_worker_health_and_leases_responsive() {
        let root = tempfile::tempdir().unwrap();
        let bundle = root.path().join("tools");
        std::fs::create_dir(&bundle).unwrap();
        std::fs::write(bundle.join("manifest.json"), b"{}").unwrap();
        let fifo = std::ffi::CString::new(
            root.path()
                .join("release.json")
                .as_os_str()
                .as_encoded_bytes(),
        )
        .unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
        let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
        child
            .args([
                "--exact",
                "native::service::health::tests::blocked_diagnostic_read_child",
                "--ignored",
            ])
            .env("CAIRN_NATIVE_TOOLS", bundle)
            .kill_on_drop(true);
        let output = tokio::time::timeout(Duration::from_secs(90), child.output())
            .await
            .expect("isolated diagnostic child must finish")
            .unwrap();
        assert!(
            output.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed;"));
    }

    #[test]
    #[ignore = "isolated native tool bundle environment; executed by parent regression"]
    fn blocked_diagnostic_read_child() {
        use std::io::Write;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let (_root, controller) = runtime.block_on(super::super::tests::fixture());
        let attempt = crate::config::id();
        let release_path = std::path::PathBuf::from(std::env::var("CAIRN_NATIVE_TOOLS").unwrap())
            .parent()
            .unwrap()
            .join("release.json");
        let (opened, observed_open) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel();
        let writer = std::thread::spawn(move || {
            let mut file = std::fs::OpenOptions::new()
                .write(true)
                .open(release_path)
                .unwrap();
            opened.send(()).unwrap();
            released.recv_timeout(Duration::from_secs(60)).unwrap();
            file.write_all(
                &serde_json::to_vec(&json!({
                    "runtimeId": crate::nodes::component_runtime(),
                    "os": "linux",
                    "arch": "x86_64",
                }))
                .unwrap(),
            )
            .unwrap();
        });

        let cgroup_root = tempfile::tempdir().unwrap();
        let workloads = cgroup_root
            .path()
            .join(systemd::workload_cgroup().unwrap().trim_start_matches('/'));
        std::fs::create_dir_all(&workloads).unwrap();
        std::fs::write(
            workloads.join("memory.current"),
            (768 * disk::MIB).to_string(),
        )
        .unwrap();
        std::fs::write(
            workloads.join("memory.stat"),
            format!("inactive_file {}\n", 256 * disk::MIB),
        )
        .unwrap();

        let sampling = controller.clone();
        let sampler =
            runtime.spawn(async move { sampling.sample_health_once(cgroup_root.path()).await });
        let opening = observed_open.recv_timeout(Duration::from_secs(5));
        let controls = controller.clone();
        let (progress, responsive) = std::sync::mpsc::channel();
        let control = runtime.spawn(async move {
            let health = super::super::handler(
                State(controls.clone()),
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
            assert_eq!(health.status(), 200);
            let request = Request::builder()
                .method("POST")
                .uri(format!("/runs/{attempt}/lease"))
                .header("authorization", "Bearer synthetic-private-controller-token")
                .header("content-type", "application/json")
                .body(Body::from(json!({"remainingMs": 60_000}).to_string()))
                .unwrap();
            assert_eq!(
                super::super::handler(State(controls.clone()), request)
                    .await
                    .unwrap()
                    .status(),
                200
            );
            assert!(controls.leased(&attempt).await);
            progress.send(()).unwrap();
        });
        // The read stays blocked until the release below, so the bound only has to
        // outlast the lease's durable writes on a busy disk.
        let result = responsive.recv_timeout(Duration::from_secs(30));
        release.send(()).unwrap();
        writer.join().unwrap();
        let (sample, _) = runtime.block_on(sampler).unwrap().unwrap();
        assert_eq!(sample["usage"]["memoryMiB"], 512);
        runtime.block_on(control).unwrap();
        opening.expect("sampler must reach the real blocking release metadata read");
        result.expect("blocked diagnostics must not hold the sole HTTP worker");
    }

    #[tokio::test]
    async fn staging_rechecks_live_quota_after_a_copy_even_with_fresh_or_stale_telemetry() {
        let (_root, controller) = super::super::tests::fixture().await;
        let budget = json!({
            "slots": 1,
            "limits": {"cpu": 1, "memoryMiB": 512, "diskMiB": 5},
        });
        *controller.budget.lock().await = serde_json::from_value(budget.clone()).unwrap();
        controller.telemetry.0.lock().await.latest = Some((
            Instant::now(),
            json!({
                "budget": budget,
                "usage": {"diskBytes": 0},
            }),
        ));

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new()
            .fallback(super::super::handler)
            .with_state(controller.clone());
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });

        let _ownership = disk::lock(&controller.state).await.unwrap();
        let client = reqwest::Client::new();
        let first = tokio::time::timeout(
            Duration::from_secs(2),
            disk::staging_budget_from(&client, &origin),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(first > 3 * disk::MIB);
        tokio::fs::write(
            controller.data.join("first-copy"),
            vec![1; (3 * disk::MIB) as usize],
        )
        .await
        .unwrap();

        for age in [Duration::ZERO, MAX_SAMPLE_AGE + Duration::from_secs(1)] {
            controller
                .telemetry
                .0
                .lock()
                .await
                .latest
                .as_mut()
                .unwrap()
                .0 = Instant::now() - age;
            let remaining = tokio::time::timeout(
                Duration::from_secs(2),
                disk::staging_budget_from(&client, &origin),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(
                remaining < 2 * disk::MIB,
                "another 2MiB copy must not reuse the cached free space: {remaining}"
            );
        }
        assert_eq!(
            controller.health().await["usage"]["diskBytes"],
            0,
            "health remains an independent diagnostic snapshot"
        );
        server.abort();
    }

    #[tokio::test]
    async fn staging_never_falls_back_to_cached_health_without_authoritative_quota() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let app = axum::Router::new().route(
            "/health",
            axum::routing::get(|| async {
                axum::Json(json!({
                    "status": "ok",
                    "budget": {"limits": {"diskMiB": 1024}},
                    "usage": {"diskBytes": 0},
                }))
            }),
        );
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let result = disk::staging_budget_from(&reqwest::Client::new(), &origin).await;
        server.abort();
        assert!(
            result.is_err(),
            "a missing authoritative endpoint must not authorize staging from health"
        );
    }

    #[tokio::test]
    async fn health_keeps_identity_without_waiting_for_diagnostics_or_configuration() {
        let (_root, controller) = super::super::tests::fixture().await;
        let _budget = controller.budget.lock().await;
        let _capacity = controller.capacity.lock().await;
        let _mode = controller.mode.lock().await;
        let value = tokio::time::timeout(Duration::from_secs(1), controller.health())
            .await
            .unwrap();
        assert_eq!(value["status"], "degraded");
        assert_eq!(value["runtimeId"], crate::nodes::component_runtime());
        assert_eq!(value["activeRuns"], 0);
    }

    #[tokio::test]
    async fn project_copy_ownership_cannot_hold_controller_liveness() {
        let (_root, controller) = super::super::tests::fixture().await;
        let _active = controller.active.lock().await;
        let value = tokio::time::timeout(Duration::from_secs(1), controller.health())
            .await
            .unwrap();
        assert_eq!(value["runtimeId"], crate::nodes::component_runtime());
        assert_eq!(value["status"], "degraded");
        assert!(value["activeRuns"].is_null());
    }

    #[tokio::test]
    async fn cursor_heartbeats_and_retained_output_survive_busy_attempt_ownership() {
        use futures_util::StreamExt;
        let (_root, controller) = super::super::tests::fixture().await;
        let id = crate::config::id();
        let path = controller.file(&id, "log");
        tokio::fs::write(&path, b"").await.unwrap();
        let active = controller.active.lock().await;
        let request = Request::builder()
            .uri(format!("/runs/{id}/logs?cursor=1&offset=0"))
            .header("authorization", "Bearer synthetic-private-controller-token")
            .body(Body::empty())
            .unwrap();
        let response = super::super::handler(axum::extract::State(controller.clone()), request)
            .await
            .unwrap();
        let stream = response
            .into_body()
            .into_data_stream()
            .map(|result| result.map_err(std::io::Error::other));
        let mut reader = tokio::io::BufReader::new(tokio_util::io::StreamReader::new(stream));
        for _ in 0..2 {
            let packet = tokio::time::timeout(Duration::from_secs(2), wire::read(&mut reader))
                .await
                .expect("busy ownership must not suppress cursor heartbeats")
                .unwrap()
                .unwrap();
            assert_eq!(packet["type"], "heartbeat");
        }
        let mut file = tokio::fs::OpenOptions::new()
            .append(true)
            .open(path)
            .await
            .unwrap();
        wire::write(
            &mut file,
            &Event::Output {
                stderr: false,
                data: "YQ==".into(),
            },
        )
        .await
        .unwrap();
        drop(file);
        drop(active);
        let packet = tokio::time::timeout(Duration::from_secs(2), wire::read(&mut reader))
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(packet["event"]["data"], "YQ==");
        assert_eq!(
            wire::read(&mut reader).await.unwrap().unwrap()["type"],
            "end"
        );
    }

    #[tokio::test]
    async fn stale_telemetry_fences_admission_without_losing_controller_identity() {
        let (_root, controller) = super::super::tests::fixture().await;
        controller.telemetry.0.lock().await.latest =
            Some((Instant::now(), json!({"pool": {"capacity": 3}})));
        assert_eq!(controller.health().await["status"], "ok");
        controller
            .telemetry
            .0
            .lock()
            .await
            .latest
            .as_mut()
            .unwrap()
            .0 = Instant::now() - MAX_SAMPLE_AGE - Duration::from_secs(1);
        let value = controller.health().await;
        assert_eq!(value["status"], "degraded");
        assert_eq!(value["pool"]["capacity"], 3);
        assert_eq!(value["runtimeId"], crate::nodes::component_runtime());
    }
}
