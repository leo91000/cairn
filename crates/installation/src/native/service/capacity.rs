use super::super::capacity::{Capacity, Shortage, archives_share_pool};
use super::super::disk_recovery::{Observation, Pressure};
use super::super::quota::{RESUME_HEADROOM_BYTES, RESUME_HEADROOM_INODES};
use super::super::spares::SpareUse;
use super::*;
use crate::background_jobs::{
    Outcome, controller::NativeResumeAdmission, protocol::NativeStartupSpace,
};
use std::os::unix::fs::MetadataExt;

static QUOTA_PROBES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
static RECOVERY_NOTICES: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);

async fn quota_probe<T: Send + 'static>(
    permits: &'static tokio::sync::Semaphore,
    read: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    // Queue briefly behind other attempts. The same deadline covers waiting
    // for a permit and the kernel read. A stuck read keeps its permit.
    tokio::time::timeout(Duration::from_millis(500), async {
        let permit = permits.acquire().await.ok()?;
        tokio::task::spawn_blocking(move || {
            let _permit = permit;
            read()
        })
        .await
        .ok()
    })
    .await
    .ok()?
}

struct DiskRecoverySample {
    observation: Observation,
    startup_space: NativeStartupSpace,
    observed_boot_ms: u64,
}

/// How long a waiting start leaves an archive cache alone that could not help it.
const ARCHIVES_RECHECK: Duration = Duration::from_secs(60);

/// A Linux workload sees its temporary directory at `/tmp`. macOS shares `/tmp`
/// with every program, so only the workload's own directory counts there.
fn temporary_path<'a>(path: &'a Path, temporary: &Path) -> Option<&'a Path> {
    let visible = if cfg!(target_os = "macos") {
        temporary
    } else {
        Path::new("/tmp")
    };
    path.strip_prefix(visible).ok()
}

impl Controller {
    pub(super) async fn attempt_storage(
        &self,
        id: &str,
    ) -> Option<Arc<super::super::directory::Volume>> {
        let run = self
            .capacity
            .lock()
            .await
            .attempts
            .get(id)
            .map(|attempt| attempt.run.clone());
        let mounted = self.mounted.lock().await;
        run.as_ref()
            .and_then(|run| mounted.get(run))
            .map(|handle| handle.volume.clone())
    }

    async fn command_pressure(&self, run: String) -> Option<Observation> {
        self.disk_recovery_sample(&run, 0, 1)
            .await
            .map(|sample| sample.observation)
    }

    async fn exhausted_with<F: Future<Output = Option<Observation>> + Send>(
        run: &str,
        mut measure: impl FnMut(String) -> F + Send,
    ) -> Option<Observation> {
        for delay in [0, 50, 150] {
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            let Some(sample) = measure(run.to_owned()).await else {
                continue;
            };
            match sample.pressure {
                Pressure::ProbeUnavailable | Pressure::Unconfirmed => continue,
                Pressure::Available {
                    quota_reached: false,
                } => return None,
                Pressure::PoolFull
                | Pressure::Available {
                    quota_reached: true,
                } => return Some(sample),
            }
        }
        tracing::debug!(run, "Native command capacity could not be verified");
        None
    }

    pub(super) async fn check_failed_job_capacity(
        &self,
        id: &str,
        job: &str,
        outcome: &Outcome,
    ) -> Option<Outcome> {
        self.check_job_with(id, job, outcome, |run| self.command_pressure(run))
            .await
    }

    pub(super) async fn check_job_with<F: Future<Output = Option<Observation>> + Send>(
        &self,
        id: &str,
        job: &str,
        outcome: &Outcome,
        measure: impl FnMut(String) -> F + Send,
    ) -> Option<Outcome> {
        let receipt = super::super::disk_recovery::failed_job(outcome)?;
        let (run, probe) = {
            let mut capacity = self.capacity.lock().await;
            let Some(probe) = capacity.job_probe(id, job) else {
                return capacity.disk_failure_job(id, job);
            };
            probe
        };
        // Coalesce JobChanged and JobStatus. The job registry bounds this cache.
        // Keep the first decision even when it rules out recovery, so later disk
        // use cannot reclassify an old failure. Never hold the capacity lock over I/O.
        probe
            .get_or_init(|| async {
                if let Some(sample) = Self::exhausted_with(&run, measure).await {
                    tracing::info!(attempt = id, job_id = job, exit_code = ?receipt.exit_code,
                    "Native job failed while workspace or pool capacity was exhausted");
                    self.capacity.lock().await.record_disk_failure(
                        id,
                        Some((job, receipt)),
                        sample.quota_bytes,
                    );
                }
            })
            .await;
        self.capacity.lock().await.disk_failure_job(id, job)
    }

    pub(super) async fn check_command_capacity(&self, run: &str) -> Option<Observation> {
        Self::exhausted_with(run, |run| self.command_pressure(run)).await
    }

    pub(super) async fn verify_resume_quota(
        &self,
        id: &str,
        boot: &str,
        cutoff: u64,
        quota_required: bool,
        storage_paused: impl Fn() -> bool,
        quota_cutoff: &mut Option<u64>,
    ) -> Result<Option<NativeResumeAdmission>> {
        use crate::background_jobs::protocol::{
            DISK_RECOVERY_WINDOW_MS, resume_deadline_elapsed, resume_paused_by_storage,
            resume_waiting_for_quota,
        };
        let sample = if quota_required {
            self.resume_quota_sample(id).await
        } else {
            None
        };
        let deadline = self.continuation_deadline(id, boot, cutoff).await;
        let Some(deadline) = deadline.filter(|until| *until > crate::nodes::boot_ms()) else {
            return Err(resume_deadline_elapsed());
        };
        if self.native_stop_pending(id) {
            return Err(Error::conflict("The execution environment is stopping."));
        }
        if let Some(sample) = &sample
            && matches!(
                sample.observation.pressure,
                Pressure::Available {
                    quota_reached: true
                }
            )
        {
            // Anchor the window to the node's observation. Receipt write or
            // transport delay must not grant an extra startup interval.
            *quota_cutoff = Some(
                deadline.min(
                    sample
                        .observed_boot_ms
                        .saturating_add(DISK_RECOVERY_WINDOW_MS as u64),
                ),
            );
            return Err(resume_waiting_for_quota());
        }
        if storage_paused()
            || (quota_required
                && sample.as_ref().is_none_or(|sample| {
                    !matches!(
                        sample.observation.pressure,
                        Pressure::Available {
                            quota_reached: false
                        }
                    )
                }))
        {
            return Err(resume_paused_by_storage());
        }
        Ok(Some(NativeResumeAdmission {
            deadline,
            startup_space: sample
                .map_or_else(NativeStartupSpace::default, |sample| sample.startup_space),
        }))
    }

    pub(super) async fn wait_for_recovered_quota(
        &self,
        id: &str,
        boot: &str,
        cutoff: &mut u64,
        quota_required: bool,
        storage_paused: impl Fn() -> bool,
        stop: &CancellationToken,
    ) -> Result<Option<NativeResumeAdmission>> {
        use crate::background_jobs::protocol::{
            NATIVE_RECOVERY_ADMISSION_REFUSED, RESUME_PAUSED_BY_STORAGE,
        };
        loop {
            let mut observed_cutoff = None;
            let error = match self
                .verify_resume_quota(
                    id,
                    boot,
                    *cutoff,
                    quota_required,
                    &storage_paused,
                    &mut observed_cutoff,
                )
                .await
            {
                Ok(deadline) => return Ok(deadline),
                Err(error) => error,
            };
            if let Some(observed) = observed_cutoff {
                *cutoff = (*cutoff).min(observed);
            } else if error.code.as_deref() != Some(RESUME_PAUSED_BY_STORAGE) {
                return Err(Error::coded(
                    409,
                    NATIVE_RECOVERY_ADMISSION_REFUSED,
                    error.message,
                ));
            }
            tokio::select! {
                () = stop.cancelled() => return Err(Error::coded(
                    409, NATIVE_RECOVERY_ADMISSION_REFUSED,
                    "Execution stopped before the native continuation started.",
                )),
                () = tokio::time::sleep(Duration::from_millis(
                    cutoff.saturating_sub(crate::nodes::boot_ms()).min(250)
                )) => {}
            }
        }
    }

    async fn resume_quota_sample(&self, id: &str) -> Option<DiskRecoverySample> {
        let run = self.capacity.lock().await.attempts.get(id)?.run.clone();
        self.disk_recovery_sample(&run, RESUME_HEADROOM_BYTES, RESUME_HEADROOM_INODES)
            .await
            .filter(|sample| sample.observation.quota_bytes.is_some())
    }

    async fn disk_recovery_sample(
        &self,
        run: &str,
        minimum_free_bytes: u64,
        minimum_free_inodes: u64,
    ) -> Option<DiskRecoverySample> {
        let (state, run) = (self.state.clone(), run.to_owned());
        let sampled_at = std::time::Instant::now();
        let sample = quota_probe(&QUOTA_PROBES, move || {
            let (free, reserve) = super::super::directory::work_pool_headroom(&state)?;
            let available = free.saturating_sub(reserve);
            if available == 0 || available < minimum_free_bytes {
                return Ok((Pressure::PoolFull, None, reserve, 0));
            }
            let (pressure, quota) = super::super::quota::recovery_pressure(
                &state,
                &run,
                minimum_free_bytes,
                minimum_free_inodes,
            )?;
            if minimum_free_bytes > 0
                && quota
                    .as_ref()
                    .is_some_and(|quota| available < quota.minimum_bytes)
            {
                return Ok((Pressure::PoolFull, None, reserve, 0));
            }
            // Stamp the result on the probing thread, before the async task
            // or HTTP relay has a chance to defer its observation.
            Ok::<_, Error>((pressure, quota, reserve, crate::nodes::boot_ms()))
        })
        .await?;
        let (pressure, quota, pool_reserve, observed_boot_ms) =
            sample.unwrap_or((Pressure::Unconfirmed, None, 0, 0));
        Some(DiskRecoverySample {
            observation: Observation {
                pressure,
                quota_bytes: quota.as_ref().map(|quota| quota.limit_bytes),
                sampled_at,
            },
            startup_space: NativeStartupSpace {
                pool_reserve,
                minimum_bytes: quota.as_ref().map_or(0, |quota| quota.minimum_bytes),
                soft_quota_may_mask_headroom: quota
                    .is_some_and(|quota| quota.soft_quota_may_mask_headroom),
            },
            observed_boot_ms,
        })
    }

    pub(super) async fn diagnose_disk_after_exit(&self, id: &str, run: &str) {
        if self.capacity.lock().await.disk_recovery_pending(id)
            && let Some(sample) = self.disk_recovery_sample(run, 0, 1).await
        {
            let diagnosis = self
                .capacity
                .lock()
                .await
                .observe_disk_recovery(id, sample.observation);
            if let Some(message) = diagnosis {
                tracing::info!(attempt = id, run, %message, "Native disk diagnosis after exit");
            }
        }
    }

    pub(super) async fn monitor_capacity(
        &self,
        id: &str,
        plan: &Value,
        workspace: u64,
        temporary: u64,
        inode_pressure: bool,
    ) -> Result<u64> {
        let run = text(plan, "runId");
        let mounted = self.mounted.lock().await.get(run).cloned();
        let filesystem = mounted.as_ref().map_or(self.disk_budget(plan), |handle| {
            handle.filesystem.load(std::sync::atomic::Ordering::Acquire)
        });
        let pending = self.capacity.lock().await.disk_recovery_pending(id);
        let pressure = if pending {
            Some(self.disk_recovery_sample(run, 0, 1).await.map_or_else(
                || Observation {
                    pressure: Pressure::ProbeUnavailable,
                    quota_bytes: None,
                    sampled_at: std::time::Instant::now(),
                },
                |sample| sample.observation,
            ))
        } else {
            None
        };
        let (allowance, notice, recovery, configured) = {
            let mut capacity = self.capacity.lock().await;
            let (allowance, notice) = capacity
                .observe_usage(id, workspace, temporary, filesystem, inode_pressure)
                .unwrap_or((self.disk_budget(plan), None));
            let recovery = pressure.and_then(|sample| capacity.observe_disk_recovery(id, sample));
            (allowance, notice, recovery, capacity.configured)
        };
        let growing = configured && allowance > filesystem;
        if let Some(mounted) = &mounted
            && !growing
        {
            // Reassert the current quota, including the managed /tmp share.
            // Increases go through the owned resize below and can be retried.
            mounted.volume.limit_backing(allowance)?;
        }
        if growing && let Some(mounted) = mounted {
            let attempt = id.to_owned();
            // The lifecycle lock pins the mount through the metadata commit and
            // resize, while supervision remains responsive to lease/cancellation.
            let _ = super::super::cleanup::spawn(async move {
                let Ok(mut mount) = mounted.mount.try_lock() else {
                    return;
                };
                if let Err(error) = mount.grow(allowance).await {
                    tracing::warn!(
                        attempt,
                        status = error.status,
                        "Native disk growth deferred; data retained"
                    );
                }
            });
        }
        if let Some(message) = recovery {
            // The provider may already have sealed its output range.
            tracing::info!(attempt = id, run, %message, "Native disk recovery");
        }
        self.send_recovery_notice(id, run).await;
        if let Some(notice) = notice {
            let directory = self.data.join("runs").join(run).join("chat-input");
            if let Err(error) = crate::nodes::workspace::publish_native_notice(
                &directory,
                &serde_json::to_vec(&notice)?,
            )
            .await
            {
                tracing::debug!(
                    attempt = id,
                    status = error.status,
                    "Native capacity advice could not be delivered"
                );
            }
            let event = json!({
                "type": "runtime.disk_notice", "text": notice["text"],
                "capacity": {
                    "capturedAt": crate::config::now(), "workspaceBytes": workspace,
                    "temporaryBytes": temporary, "allowanceBytes": allowance,
                    "filesystemBytes": filesystem,
                },
            });
            if let Err(error) = self
                .append(
                    id,
                    false,
                    format!("{event}\n").as_bytes(),
                    LogPurpose::CapacityNotice,
                )
                .await
            {
                tracing::debug!(
                    attempt = id,
                    status = error.status,
                    "Native capacity advice could not be recorded"
                );
            }
        }
        Ok(allowance)
    }

    async fn send_recovery_notice(&self, id: &str, run: &str) {
        let Ok(permit) = RECOVERY_NOTICES.try_acquire() else {
            return;
        };
        let Some(notice) = self.capacity.lock().await.claim_recovery_notice(id) else {
            return;
        };
        let capacity = self.capacity.clone();
        let directory = self.data.join("runs").join(run).join("chat-input");
        let attempt = id.to_owned();
        tokio::spawn(async move {
            let payload = notice.to_string();
            let owner = attempt.clone();
            let result = async {
                super::super::cleanup::spawn(async move {
                    let _permit = permit;
                    crate::nodes::workspace::publish_disk_recovery(
                        &directory,
                        &owner,
                        payload.as_bytes(),
                    )
                    .await
                })?
                .await
                .map_err(Error::internal)?
            }
            .await;
            capacity
                .lock()
                .await
                .finish_recovery_notice(&attempt, &notice, result.is_ok());
            if let Err(error) = result {
                tracing::debug!(
                    attempt,
                    status = error.status,
                    "Native disk recovery notice publication delayed"
                );
            }
        });
    }

    pub(super) fn disk_budget(&self, plan: &Value) -> u64 {
        plan["resources"]["diskMiB"]
            .as_u64()
            .unwrap_or(32768)
            .saturating_mul(1_048_576)
    }

    pub(super) async fn disk_limit(&self) -> u64 {
        let limit = self.budget.lock().await.limits.disk_mi_b;
        limit.saturating_mul(disk::MIB)
    }

    pub(super) async fn disk_growth(&self) -> Result<u64> {
        Ok(disk::available(
            self.disk_limit().await,
            disk::used(&self.data, &self.state).await?,
        ))
    }

    pub(super) async fn apply_growth(&self, reply: &Value) -> Result<()> {
        let limit = self.disk_limit().await;
        if let Some(target) = reply[crate::nodes::FREE_SPACE_TARGET].as_u64()
            && let Err(error) =
                crate::project_archives::follow_free_space_target(&self.data, target).await
        {
            tracing::warn!(status = error.status, "Free-space target not recorded");
        }
        if reply["startWaiting"] == true {
            // Background reservations count against it, and a running copy
            // withholds the generation that expiring environments requires.
            // One that admitted starts wait for ends soon and saves them each
            // a copy of their own.
            let controller = self.clone();
            tokio::spawn(async move {
                let state = &controller.state;
                controller.base_warmer.yield_unawaited_space().await;
                if let Err(error) = crate::project_archives::stop_prefetch(state).await {
                    tracing::warn!(
                        status = error.status,
                        "Project archive preload did not stop"
                    );
                }
                if let Err(error) = controller.shrink_for_waiting_start().await {
                    tracing::warn!(
                        status = error.status,
                        "Project archives did not make room for a waiting start"
                    );
                }
            });
        }

        // A new runtime cannot stamp any sample until the manager's first
        // reply has been reconciled. Advertise foreground intent so speculative
        // archive and base warming yield, without holding the capacity mutex.
        if !disk::active_allowances_only(&self.state) {
            let storage = tokio::select! {
                () = self.stop.cancelled() => return Ok(()),
                result = disk::observed_lock(&self.state, "native_storage_disk_growth", "") => result?,
            };
            disk::use_active_allowances(&self.state).await?;
            let result = self.apply_growth_locked(reply).await;
            drop(storage);
            self.capacity.lock().await.telemetry_wakeup().notify_one();
            return result;
        }

        {
            let mut current = self.capacity.lock().await;
            let mut proposed = current.clone();
            proposed.apply(reply, limit);
            if proposed.promised_bytes() <= current.promised_bytes() {
                let first_reply = !current.configured;
                current.apply(reply, limit);
                if first_reply {
                    // Same-runtime restart: resample with the applied policy.
                    current.telemetry_wakeup().notify_one();
                }
                return Ok(());
            }
        }

        // Start and independent copies publish their commitments under the
        // same gate. Preserve requests whose grants cannot yet be committed.
        let _storage = match disk::try_storage_lock(
            &self.state,
            "native_storage_disk_growth",
            "",
            "Native storage is busy.",
        ) {
            Ok(storage) => storage,
            Err(error) if error.status == 409 => {
                self.capacity.lock().await.apply_checked(reply, limit, 0);
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        self.apply_growth_locked(reply).await
    }

    async fn apply_growth_locked(&self, reply: &Value) -> Result<()> {
        let limit = self.disk_limit().await;
        let current = Arc::new(self.capacity.lock().await.clone());
        let mut proposed = (*current).clone();
        proposed.apply(reply, limit);
        let increase = proposed
            .promised_bytes()
            .saturating_sub(current.promised_bytes());
        let mut shortage = Shortage::default();
        let room = if increase == 0 {
            0
        } else {
            let room = self
                .allowance_headroom(current, limit, Commitment::Growth(increase))
                .await?;
            shortage = Shortage::new(increase, room.logical, room.physical);
            room.logical.min(room.physical)
        };
        let budget = u64::try_from(room.max(0)).unwrap_or(u64::MAX);
        if budget < increase {
            tracing::debug!(
                increase,
                "Native disk growth deferred by current pool commitments"
            );
            // The manager repeats an ungranted request. Free prepared
            // environments for it without holding the gate during deletion.
            self.base_warmer
                .relieve(self.bases(), shortage, self.stop.clone());
        }
        self.capacity
            .lock()
            .await
            .apply_checked(reply, limit, budget);
        Ok(())
    }

    /// Check both the configured budget and the filesystem under the storage
    /// gate. Sample commitments before usage so in-flight copies are covered by
    /// their reservation or their materialized bytes.
    async fn allowance_headroom(
        &self,
        capacity: Arc<Capacity>,
        limit: u64,
        incoming: Commitment,
    ) -> Result<AllowanceHeadroom> {
        let (data, state) = (self.data.clone(), self.state.clone());
        tokio::task::spawn_blocking(move || {
            measure_allowance_headroom(&data, &state, &capacity, limit, incoming)
        })
        .await
        .map_err(Error::internal)?
    }

    /// What the grant of this start lacks.
    async fn start_shortage(
        &self,
        plan: &Value,
        incoming: u64,
        usage: disk::Usage,
        capacity: Arc<Capacity>,
    ) -> Result<Shortage> {
        let limit = self.disk_limit().await;
        let run = text(plan, "runId");
        let granted = self.disk_budget(plan);
        let headroom = self
            .allowance_headroom(
                capacity,
                limit,
                Commitment::Start(StartupCommitment {
                    run: run.to_owned(),
                    granted,
                    incoming,
                    usage,
                }),
            )
            .await?;
        let additional = granted.saturating_sub(headroom.reuse).max(incoming);
        Ok(Shortage::new(
            additional,
            headroom.logical,
            headroom.physical,
        ))
    }

    /// The caller owns the storage gate and is about to stage `needed` bytes.
    pub(super) async fn staging_sample(&self, needed: u64) -> Result<disk::StagingSample> {
        let sample = self.measure_staging().await?;
        if sample.available_bytes < needed && self.base_warmer.yield_space().await {
            return self.measure_staging().await;
        }
        Ok(sample)
    }

    async fn measure_staging(&self) -> Result<disk::StagingSample> {
        let limit = self.disk_limit().await;
        if !disk::active_allowances_only(&self.state) {
            let used = disk::used(&self.data, &self.state).await?;
            return Ok(disk::StagingSample {
                available_bytes: disk::available(limit, used),
                used_bytes: Some(used),
                overrun_bytes: used
                    .saturating_add(disk::METADATA_RESERVE)
                    .saturating_sub(limit),
                budget_bytes: None,
            });
        }
        let (logical, physical, used) = self
            .independent_copy_headroom(&self.data, &storage::policy::Policy::default(), limit)
            .await?;
        let budget = logical - i128::from(disk::METADATA_RESERVE);
        let headroom = budget.min(physical);
        let shared = archives_share_pool(&self.data, &self.state);
        let for_archives = if shared { headroom } else { budget };
        // Trimming counts this growth too. A preload that did not would fetch again what
        // the next measurement removes.
        let growth = self.capacity.lock().await.awaited_growth_bytes();
        let bytes = |value: i128| u64::try_from(value.max(0)).unwrap_or(u64::MAX);
        Ok(disk::StagingSample {
            available_bytes: bytes(headroom),
            used_bytes: Some(used),
            overrun_bytes: bytes(-headroom),
            budget_bytes: Some(bytes(for_archives - i128::from(growth))),
        })
    }

    /// The caller owns the storage gate and can promise the returned bytes
    /// before another independent writer or workload is admitted. Both parts are
    /// negative when overdrawn. Only the physical one includes the metadata reserve.
    async fn independent_copy_headroom(
        &self,
        filesystem: &Path,
        policy: &storage::policy::Policy,
        limit: u64,
    ) -> Result<(i128, i128, u64)> {
        let capacity = Arc::new(self.capacity.lock().await.clone());
        let headroom = self
            .allowance_headroom(capacity, limit, Commitment::Independent)
            .await?;
        let physical = self.filesystem_headroom(filesystem, policy, &headroom)?;
        Ok((headroom.logical, physical, headroom.used))
    }

    /// The physical part of `independent_copy_headroom`.
    fn filesystem_headroom(
        &self,
        filesystem: &Path,
        policy: &storage::policy::Policy,
        headroom: &AllowanceHeadroom,
    ) -> Result<i128> {
        let same_pool = std::fs::metadata(filesystem)?.dev() == headroom.work_device;
        let peers = if same_pool {
            headroom.pending_pool
        } else {
            disk::physical_preparations(&self.state, filesystem, None)?
        };
        let (free, deficit, _) =
            disk::physical_headroom_and_deficit(&self.state, filesystem, policy, peers)?;
        let mut physical =
            i128::from(free) - i128::from(deficit) - i128::from(disk::METADATA_RESERVE);
        if same_pool {
            physical = physical.min(headroom.physical);
        }
        Ok(physical)
    }

    #[cfg(test)]
    pub(super) async fn usage(&self) -> Result<Value> {
        let used = disk::actual_used(&self.data, &self.state).await?;
        Ok(json!({
            "memoryMiB": 0,
            "diskMiB": used.div_ceil(disk::MIB),
            "diskBytes": used,
        }))
    }

    /// Returns whether a background copy or download gave its space back.
    async fn stop_background_copies(&self) -> Result<bool> {
        Ok(self.base_warmer.yield_space().await
            | crate::project_archives::stop_prefetch(&self.state).await?)
    }

    /// Caller holds the storage gate. Removes the least used spares that free
    /// `needed` bytes, never the one this start will claim, and none that would
    /// go in vain beside the `other` reclaimable bytes.
    async fn release_spares(&self, needed: u64, other: u64, keep: Option<&str>) -> Result<bool> {
        let withdrawn = self
            .base_warmer
            .withdraw_covering(&self.bases(), needed, other, keep)?;
        Ok(super::super::spares::discard(&self.state, withdrawn).await)
    }

    /// Caller holds the storage gate and measures again before relying on the
    /// space: deleted bases can still share blocks with retained clones.
    async fn release_prepared(
        &self,
        shortage: Shortage,
        spare: Option<&str>,
        base: Option<&str>,
    ) -> Result<bool> {
        let needed = shortage.needed();
        let bases = self.bases();
        let unused = bases.unused_bytes(base).await?;
        let archives = shortage.archive_bytes(&self.data, &self.state, unused);
        let other = unused.saturating_add(archives.await?);
        if self.release_spares(needed, other, spare).await?
            || self.base_warmer.trim_covering(&bases, needed, base).await? > 0
        {
            return Ok(true);
        }
        // The archive cache follows free space, so it can hold what is missing.
        let archives = shortage.reclaim_archives(&self.data, &self.state, unused);
        Ok(archives.await? > 0)
    }

    /// The manager repeats its reply while a start waits, so a busy gate only delays
    /// this. The full measurement is not repeated as often: it would keep the gate
    /// from the work that frees the space.
    pub(super) async fn shrink_for_waiting_start(&self) -> Result<()> {
        if !crate::project_archives::exceeds_floor(&self.data).await? {
            crate::project_archives::pause_preloads(&self.state);
            return Ok(());
        }
        let mut spent = self.archives_spent.lock().await;
        if spent.is_some_and(|at| at.elapsed() < ARCHIVES_RECHECK) {
            return Ok(());
        }
        let Ok(_storage) = disk::try_storage_lock(
            &self.state,
            "native_storage_archive_shrink",
            "",
            "Native storage is busy.",
        ) else {
            return Ok(());
        };
        let freed = self.shrink_archives().await?;
        *spent = (freed == 0).then(tokio::time::Instant::now);
        Ok(())
    }

    /// Caller holds the storage gate. A waiting start only gains from archives
    /// on another disk while that disk or the node's budget is scarcer than the pool.
    pub(super) async fn shrink_archives(&self) -> Result<u64> {
        if !archives_share_pool(&self.data, &self.state)
            && crate::project_archives::exceeds_floor(&self.data).await?
        {
            let capacity = Arc::new(self.capacity.lock().await.clone());
            let limit = self.disk_limit().await;
            let headroom = self
                .allowance_headroom(capacity, limit, Commitment::Independent)
                .await?;
            let policy = storage::policy::Policy::default();
            let archives = self.filesystem_headroom(&self.data, &policy, &headroom)?;
            if headroom.physical < headroom.logical.min(archives) {
                return Ok(0);
            }
        }
        crate::project_archives::shrink(&self.data, &self.state).await
    }

    /// Ceilings are not preallocated reservations. Charge actual retained
    /// payloads, then bound every additional copy by the remaining shared pool.
    pub(super) async fn check_preparation_space(
        &self,
        plan: &Value,
        for_new_start: bool,
    ) -> Result<PreparationSpace> {
        let run = text(plan, "runId");
        let root = workspace::directory(&self.state, run)?;
        let workload = workspace::workload(&self.state, run)?;
        let retained = directory::exists(&self.state, run).await?;
        let current = if retained {
            super::super::quota::usage(&workload)?
        } else {
            disk::bytes_if_present(&workload.join("data")).await?
        };
        let mut base_key = None;
        let mut spare_key = None;
        let mut project_bytes = None;
        let mut spare_outcome = None;
        let prepared_base = retained && root.join("file-owner.json").exists();
        let seed = if !prepared_base
            && !root.join("initialized").exists()
            && !workload.join("data/.cairn-seed-complete").exists()
        {
            let source = Plan::new(plan.clone())
                .imports()
                .find(|import| import.target == text(plan, "projectRoot"))
                .map(|import| import.source.to_owned())
                .ok_or_else(|| Error::bad("Missing native workspace seed."))?;
            if let Some(archives) = plan["nativeProjectArchives"].as_array() {
                let descriptors: Vec<crate::project_archives::Archive> = archives
                    .iter()
                    .cloned()
                    .map(serde_json::from_value)
                    .collect::<std::result::Result<_, _>>()?;
                let size = plan["resources"]["diskMiB"]
                    .as_u64()
                    .ok_or_else(|| Error::bad("Missing native disk size."))?;
                let pinned = plan["nativeProjectBase"].as_str();
                let base = if retained {
                    None
                } else {
                    self.bases()
                        .lookup_pinned(&descriptors, size, pinned)
                        .await?
                };
                if let Some(base) = base {
                    base_key = Some(base.key.clone());
                    if self.bases().claimable_spare(run, &base.key)? {
                        spare_key = Some(base.key);
                        spare_outcome = Some(SpareUse::Hit);
                        0
                    } else {
                        let bases = self.bases();
                        let miss = self.base_warmer.miss(&bases, &descriptors, size);
                        // Only an observation: its failure must not fail a start.
                        spare_outcome = miss.await.ok();
                        project_bytes = Some(base.metadata_bytes);
                        base.allocated_for_clone(self.bases().reflink_enabled().await?)
                    }
                } else {
                    if !retained {
                        let bases = self.bases();
                        let miss = self.base_warmer.miss(&bases, &descriptors, size);
                        spare_outcome = miss.await.ok();
                    }
                    archives.iter().try_fold(0u64, |bytes, archive| {
                        bytes
                            .checked_add(
                                archive["logicalBytes"]
                                    .as_u64()
                                    .ok_or_else(|| Error::bad("Invalid project archive size."))?,
                            )
                            .ok_or_else(|| Error::too_large("Project archives exceed disk budget."))
                    })?
                }
            } else {
                workspace::bytes(&source).await?
            }
        } else {
            0
        };
        let home = self.data.join("runs").join(run).join("home");
        let targets =
            tokio::task::spawn_blocking(move || super::super::home::preparation_bytes(&home))
                .await
                .map_err(Error::internal)??;
        let incoming = seed.saturating_add(targets).saturating_add(2 * 5120);
        let private_bytes = current.saturating_add(project_bytes.unwrap_or(seed));
        if private_bytes > self.disk_budget(plan) {
            return Err(Error::conflict(
                "Retained native work leaves insufficient disk allowance for this preparation.",
            ));
        }
        // Callers hold the storage gate, so no reservation can be published
        // between samples: one full scan suffices unless reclamation changed
        // the pool.
        let limit = self.disk_limit().await;
        let observed = std::time::Instant::now();
        let active = if for_new_start && disk::active_allowances_only(&self.state) {
            Some(Arc::new(self.capacity.lock().await.clone()))
        } else {
            None
        };
        let load_usage = || disk::committed_usage_async(&self.data, &self.state, active.clone());
        let mut usage = load_usage().await?;
        let policy = storage::policy::for_node(&plan["storage"]["policy"])?;
        let physical_need = incoming.saturating_add(disk::METADATA_RESERVE);
        let shortfall = |usage: disk::Usage| {
            let (state, policy) = (self.state.clone(), policy.clone());
            let pending = active.as_ref().map(|_| usage.uncovered_pool_preparations);
            async move {
                let sample = tokio::task::spawn_blocking(move || {
                    let pool = workspace::data_root(&state);
                    if !pool.try_exists()? {
                        return Ok::<_, Error>(0);
                    }
                    let peers = match pending {
                        Some(bytes) => bytes,
                        None => disk::physical_preparations(&state, &pool, None)?,
                    };
                    let (free, deficit, _) =
                        disk::physical_headroom_and_deficit(&state, &pool, &policy, peers)?;
                    Ok(physical_need.saturating_add(deficit).saturating_sub(free))
                });
                tokio::time::timeout(Duration::from_secs(5), sample)
                    .await
                    .map_err(|_| {
                        Error::unavailable("Native data pool capacity observation is stale.")
                    })?
                    .map_err(Error::internal)?
            }
        };
        let mut missing = shortfall(usage).await?;
        // A node already over its limit lacks that overrun as well.
        let excess = |usage: disk::Usage| {
            let used = usage.used_with_uncovered_preparations();
            if incoming == 0 && used <= limit {
                return 0;
            }
            let required = used
                .saturating_add(incoming)
                .saturating_add(disk::METADATA_RESERVE);
            required.saturating_sub(limit)
        };
        if excess(usage) > 0 || missing > 0 {
            let mut released = self.stop_background_copies().await?;
            loop {
                if released {
                    usage = load_usage().await?;
                    missing = shortfall(usage).await?;
                }
                if missing > 0 {
                    let shortage = Shortage {
                        logical: 0,
                        physical: missing,
                    };
                    released = self
                        .release_prepared(shortage, spare_key.as_deref(), base_key.as_deref())
                        .await?;
                } else if excess(usage) > 0 {
                    // Cached archives and bases follow below.
                    let unused = self.bases().unused_bytes(base_key.as_deref()).await?;
                    let archives = crate::project_archives::reclaimable(&self.data).await?;
                    let other = unused.saturating_add(archives);
                    released = self
                        .release_spares(excess(usage), other, spare_key.as_deref())
                        .await?;
                } else {
                    break;
                }
                if !released {
                    break;
                }
            }
        }
        if missing > 0 {
            return Err(crate::nodes::disk_capacity::preparation_refusal(0, missing));
        }
        let needed = excess(usage);
        if needed > 0 {
            let unused = self.bases().unused_bytes(base_key.as_deref()).await?;
            let archives =
                crate::project_archives::reclaim_covering(&self.data, &self.state, needed, unused);
            let mut reclaimed = archives.await?;
            if reclaimed < needed {
                reclaimed += self
                    .base_warmer
                    .trim_covering(&self.bases(), needed - reclaimed, base_key.as_deref())
                    .await?;
            }
            if reclaimed > 0 {
                usage = load_usage().await?;
            }
        }
        let needed = excess(usage);
        if needed > 0 {
            return Err(crate::nodes::disk_capacity::preparation_refusal(needed, 0));
        }
        if let Some(active) = &active {
            let mut shortage = self
                .start_shortage(plan, incoming, usage, active.clone())
                .await?;
            // Prepared environments and unused bases never outrank a grant.
            let mut released = shortage.needed() > 0 && self.stop_background_copies().await?;
            while shortage.needed() > 0 {
                if !released {
                    released = self
                        .release_prepared(shortage, spare_key.as_deref(), base_key.as_deref())
                        .await?;
                }
                if !released {
                    return Err(crate::nodes::disk_capacity::preparation_refusal(
                        shortage.logical,
                        shortage.physical,
                    ));
                }
                usage = load_usage().await?;
                shortage = self
                    .start_shortage(plan, incoming, usage, active.clone())
                    .await?;
                released = false;
            }
        }
        Ok(PreparationSpace {
            incoming,
            spare: spare_key.clone(),
            spare_outcome,
            usage_sample: (usage, observed),
        })
    }

    /// Admission is global before it is attempt-scoped: a queued pool waiter
    /// must never retain the guard needed by an unrelated physical close.
    pub(super) async fn with_live_access<T: Send + 'static, F, Fut>(
        &self,
        id: &str,
        requested_run: Value,
        forbidden: &'static str,
        operation: F,
    ) -> Result<T>
    where
        F: FnOnce(Self, String, CancellationToken, tokio::sync::OwnedMutexGuard<()>) -> Fut
            + Send
            + 'static,
        Fut: std::future::Future<Output = Result<T>> + Send + 'static,
    {
        uuid(id)?;
        let pool = disk::observed_lock(&self.state, "native_storage_live_access", id).await?;
        let live_access = {
            let active = self.active.lock().await;
            let attempt = active
                .get(id)
                .ok_or_else(|| Error::conflict("Native attempt is not active."))?;
            if !attempt.started {
                return Err(Error::conflict(
                    "Native attempt is still preparing its filesystem.",
                ));
            }
            if requested_run != attempt.run {
                return Err(Error::forbidden(forbidden));
            }
            attempt.live_access.clone()
        };
        drop(pool);
        let admitted = live_access.clone().lock_owned().await;
        let (run, stop) = {
            let active = self.active.lock().await;
            let attempt = active
                .get(id)
                .ok_or_else(|| Error::conflict("Native attempt is not active."))?;
            if requested_run != attempt.run
                || !Arc::ptr_eq(&live_access, &attempt.live_access)
                || attempt.stop.is_cancelled()
            {
                return Err(Error::forbidden(forbidden));
            }
            (attempt.run.clone(), attempt.stop.clone())
        };
        operation(self.clone(), run, stop, admitted).await
    }

    pub(super) async fn reserve_copy(
        &self,
        maximum: u64,
        filesystem: &Path,
        policy: &storage::policy::Policy,
        workload_attempt: Option<&str>,
    ) -> Result<(disk::Preparation, u64)> {
        let _pool = disk::observed_lock(&self.state, "native_storage_reserve_copy", "").await?;
        let (growth, physical) =
            if workload_attempt.is_none() && disk::active_allowances_only(&self.state) {
                let (growth, physical, _) = self
                    .independent_copy_headroom(filesystem, policy, self.disk_limit().await)
                    .await?;
                let growth = growth.saturating_sub(disk::METADATA_RESERVE.into());
                (
                    u64::try_from(growth).unwrap_or(0),
                    u64::try_from(physical).unwrap_or(0),
                )
            } else {
                let physical = disk::physical_headroom(&self.state, filesystem, policy, None)?;
                (
                    self.disk_growth().await?,
                    physical.saturating_sub(disk::MIB),
                )
            };
        let budget = maximum.min(growth).min(physical);
        let reservation = if let Some(attempt) = workload_attempt {
            disk::Preparation::reserve_work_copy(&self.state, attempt, budget, filesystem).await?
        } else {
            disk::Preparation::reserve_on(&self.state, &crate::config::id(), budget, filesystem)
                .await?
        };
        Ok((reservation, budget))
    }

    pub(super) async fn artifact_snapshot(
        &self,
        id: &str,
        value: Value,
    ) -> Result<(tempfile::NamedTempFile, u64)> {
        let attempt = id.to_owned();
        self.with_live_access(
            id,
            value["runId"].clone(),
            "Wrong native artifact scope.",
            move |controller, run, stop, admitted| async move {
                let plan = controller.plan(&attempt).await?;
                let view = directory::view(&controller.state, &run)?;
                let path = Path::new(text(&value, "path"));
                let project_root = Path::new(text(&plan, "projectRoot"));
                let temporary = directory::temporary(&controller.state, &run)?;
                let (source, allowed) = if let Ok(relative) = path.strip_prefix(project_root) {
                    (view.workspace.join(relative), view.workspace.clone())
                } else if let Ok(relative) = path.strip_prefix(
                    guest_data(&plan, &controller.data)
                        .join("runs")
                        .join(&run)
                        .join("output"),
                ) {
                    (view.output.join(relative), view.output.clone())
                } else if let Some(relative) = temporary_path(path, &temporary) {
                    (temporary.join(relative), temporary)
                } else {
                    return Err(Error::forbidden(
                        "Native artifacts must be in this conversation's workspace, output directory or /tmp.",
                    ));
                };
                let exports = controller.state.join("exports");
                let independent_write = disk::begin_independent_storage_write(&controller.state).await?;
                let policy = storage::policy::for_node(&plan["storage"]["policy"])?;
                let limit = controller.disk_limit().await;
                let mut admission = super::super::ingress::Admission::new(&controller.data, &controller.state, &exports, &controller.state, limit, &policy)?;
                admission.admit(5120)?;
                private_dir(&exports).await?;
                let (reservation, budget) = controller.reserve_copy(crate::artifacts::file::MAX_FILE, &exports, &policy, None).await?;
                let mut admission = super::super::ingress::Admission::new(&controller.data, &controller.state, &exports, &exports, limit, &policy)?.with_reservation(&reservation, false)?;
                let copying_stop = stop.clone();
                let (snapshot, size) = super::super::ingress::write((reservation, independent_write, admitted), async move {
                    crate::artifacts::file::snapshot_in(&source, &allowed, &exports, budget, |bytes| {
                        if copying_stop.is_cancelled() { return Err(Error::forbidden("Native artifact export stopped.")); }
                        admission.admit(bytes)
                    }).await
                }).await?;
                if stop.is_cancelled() {
                    return Err(Error::forbidden("Native artifact attempt stopped."));
                }

                Ok((snapshot, size))
            },
        )
        .await
    }

    pub(super) async fn import_project(
        &self,
        id: &str,
        project: &str,
        value: Value,
    ) -> Result<Value> {
        uuid(project)?;
        let attempt = id.to_owned();
        let project = project.to_owned();
        self.with_live_access(
            id,
            value["runId"].clone(),
            "Wrong native project scope.",
            move |controller, run, stop, admitted| {
                super::super::ingress::write(admitted, async move {
                    let plan = controller.plan(&attempt).await?;
                    if stop.is_cancelled() {
                        return Err(Error::conflict("Native project import stopped."));
                    }
                    let manager = guest_data(&plan, &controller.data);
                    let expected = crate::execution::project_seed_path(
                        &manager.join("runs").join(&run),
                        &plan,
                        &project,
                    )?;
                    if value["source"] != expected.to_string_lossy().as_ref()
                        || value["target"] != expected.to_string_lossy().as_ref()
                    {
                        return Err(Error::forbidden("Invalid native project path."));
                    }
                    let relative = expected.strip_prefix(&manager).map_err(Error::internal)?;
                    let source = controller.data.join(relative);
                    if tokio::fs::canonicalize(&source).await? != source {
                        return Err(Error::bad("Native project seed changed location."));
                    }
                    let view = directory::view(&controller.state, &run)?;
                    let target = view.workspace.join(&project);
                    if !target.exists() {
                        let data = &view.data;
                        // Stage on the mounted filesystem so installation is an atomic
                        // rename, and do not walk all lazy files to estimate free space.
                        let staged = tempfile::tempdir_in(data)?;
                        let received = staged.path().join("project");
                        let remaining = directory::free_bytes(data)?;
                        let pool = workspace::data_root(&controller.state);
                        let policy = storage::policy::for_node(&plan["storage"]["policy"])?;
                        let (reservation, budget) = controller
                            .reserve_copy(remaining, &pool, &policy, Some(&attempt))
                            .await?;
                        let mut admission = super::super::ingress::Admission::new(
                            &controller.data,
                            &controller.state,
                            staged.path(),
                            &workspace::data_root(&controller.state),
                            controller.disk_limit().await,
                            &policy,
                        )?
                        .with_reservation(&reservation, true)?;
                        workspace::copy_admitted(
                            &source,
                            &received,
                            budget,
                            workspace::CopyDurability::Synced,
                            &mut |bytes| {
                                if stop.is_cancelled() {
                                    return Err(Error::conflict("Native project import stopped."));
                                }
                                admission.admit(bytes)
                            },
                        )
                        .await?;
                        if stop.is_cancelled() {
                            return Err(Error::conflict("Native project import stopped."));
                        }
                        let mut identity =
                            super::super::identity::provision(&controller.state, &run, &stop)
                                .await?;
                        if mode::administrator(&plan) {
                            identity.host_engine =
                                Some((controller.identity.uid, controller.identity.gid));
                        }
                        let stored = super::super::identity::stored_owner(data)
                            .await?
                            .unwrap_or(identity);
                        workspace::own_tree(&received, stored.uid(), stored.gid())?;
                        if stop.is_cancelled() {
                            return Err(Error::conflict("Native project import stopped."));
                        }
                        tokio::fs::rename(received, &target).await?;
                    }
                    Ok(json!({ "ok": true }))
                })
            },
        )
        .await
    }

    pub(super) async fn abort_disk(&self, id: &str) -> Result<()> {
        let run = self
            .active
            .lock()
            .await
            .get(id)
            .map(|attempt| attempt.run.clone());
        if let Some(run) = run {
            let mounted = self.mounted.lock().await.get(&run).cloned();
            if let Some(mounted) = mounted {
                mounted.abort_io().await?;
            }
        }
        Ok(())
    }

    pub(super) async fn stop_attempt_turn(
        &self,
        id: &str,
        turn: Option<&str>,
        shutdown: Option<PendingWrite>,
    ) -> Result<()> {
        use crate::background_jobs::controller::{
            STOPPED_TURN_RECEIPT_FILE, UNSTARTED_TURN_FILE, record_unregistered_turn,
        };

        uuid(id)?;
        // A request already in the control channel can still be waiting for
        // exec, including in a frozen cgroup. Revoke its startup permission first.
        if self.revoke_native_startup(id).await.is_err()
            && let Some(attempt) = self.active.lock().await.get(id)
        {
            attempt.stop.cancel();
        }
        let control = self.environments.lock().await.get(id).cloned();
        let mut sealed_unstarted = if let Some(control) = &control {
            // A retained request can still be refreshing files or proving quota.
            // Close admission immediately, independently of storage writes.
            control.seal_native_admission(turn).await
        } else {
            false
        };
        // Publish cancellation before waiting for an admission that may itself
        // be waiting for storage. Its waiter observes this durable marker.
        let written = tokio::time::timeout(
            Duration::from_secs(1),
            atomic_write(&self.file(id, "stopped"), b"1"),
        )
        .await;
        if !matches!(written, Ok(Ok(()))) {
            if let Some(attempt) = self.active.lock().await.get(id) {
                attempt.stop.cancel();
            }
            return Err(Error::unavailable(
                "Could not persist the native stop marker.",
            ));
        }
        // Cover publication while the environment directory was still registering.
        if self.revoke_native_startup(id).await.is_err()
            && let Some(attempt) = self.active.lock().await.get(id)
        {
            attempt.stop.cancel();
        }
        // A dropped request may interrupt the drain, but must still stop the
        // owned unit through its existing attempt cancellation token.
        let (_stop_on_drop, unregistered) = {
            let active = self.active.lock().await;
            let stop = active
                .get(id)
                .map(|attempt| attempt.stop.clone().drop_guard());
            let unregistered = stop.is_none() && self.was_never_registered(id);
            (stop, unregistered)
        };
        // Registration publishes the control while holding the active lock.
        // With the stop marker written and that lock observed, the second read
        // also seals a control that was still registering at the first read.
        let control = if control.is_none() {
            let control = self.environments.lock().await.get(id).cloned();
            if let Some(control) = &control {
                sealed_unstarted = control.seal_native_admission(turn).await;
            }
            control
        } else {
            control
        };
        if let Some(turn) = turn {
            // A startup returning a canonical capacity refusal owns this
            // lock until it has sealed and published the stronger evidence.
            let start = if control.is_none() && unregistered {
                tokio::time::timeout(Duration::from_secs(1), self.starting.lock(id))
                    .await
                    .ok()
            } else {
                None
            };
            if sealed_unstarted || (start.is_some() && self.was_never_registered(id)) {
                let _ = self.record_native_no_start(id, turn).await;
            }
        }
        if !self.stop.is_cancelled() {
            let path = self.file(id, UNSTARTED_TURN_FILE);
            if let Some(control) = control {
                control
                    .drain_antigravity_stop_to(
                        &path,
                        &self.file(id, STOPPED_TURN_RECEIPT_FILE),
                        turn,
                    )
                    .await;
            } else if unregistered && let Ok(plan) = self.plan(id).await {
                record_unregistered_turn(&path, &plan, turn).await;
            }
        }
        {
            let _admission = self.admission.lock().await;
        }
        // Only the shutdown snapshot owns this diagnostic. A concurrent DELETE
        // can finish waiting for admission after the attempt already ended.
        if let Some(_diagnostic) = shutdown {
            self.record_stop(id, "controller_shutdown", Value::Null)
                .await;
        }
        self.stop_admitted(id).await
    }

    pub(super) async fn stop_admitted(&self, id: &str) -> Result<()> {
        let written = tokio::time::timeout(
            Duration::from_secs(1),
            atomic_write(&self.file(id, "stopped"), b"1"),
        )
        .await;
        if !matches!(written, Ok(Ok(()))) {
            if let Some(attempt) = self.active.lock().await.get(id) {
                attempt.stop.cancel();
            }
            return Err(Error::unavailable(
                "Could not persist the native stop marker.",
            ));
        }
        let requested = self.active.lock().await.get(id).and_then(|attempt| {
            if attempt.stop.is_cancelled() {
                return None;
            }
            // Cancellation can retire the attempt while the stop reason is
            // being prepared. Keep its cursor open through the diagnostic.
            let diagnostic = self.log_changes.begin_write(id);
            attempt.stop.cancel();
            Some((attempt.expires, diagnostic))
        });
        if let Some((expires, _diagnostic)) = requested {
            let reason = if self.expired(id, expires).await {
                "time_limit"
            } else {
                "cancelled"
            };
            self.record_stop(id, reason, Value::Null).await;
        }
        let preparing = self
            .active
            .lock()
            .await
            .get(id)
            .is_some_and(|attempt| !attempt.started);
        if preparing {
            self.abort_disk(id).await?;
        }
        let refused_before_start = self.was_never_registered(id)
            && self
                .native_start_refusal_owner(id)
                .await
                .is_ok_and(|owner| owner.is_some());
        if !refused_before_start {
            if let Err(error) = systemd::stop(id).await {
                self.abort_disk(id).await?;
                return Err(error);
            }
            self.wait_stopped(id).await?;
        }
        if let Err(error) = super::super::bases::release_attempt(&self.data, id).await {
            tracing::debug!(
                status = error.status,
                "Stopped native preparation pin cleanup deferred"
            );
        }
        Ok(())
    }

    pub(super) async fn wait_stopped(&self, id: &str) -> Result<()> {
        tokio::time::timeout(Duration::from_secs(300), async {
            while self.active.lock().await.contains_key(id) {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .map_err(|_| {
            Error::unavailable("Stopped native checkpoint did not finish before its deadline.")
        })
    }

    /// Match the VM wait protocol: headers and spaces keep relayed waits alive.
    pub(super) fn wait(&self, id: &str, observe_retirement: bool) -> Response {
        let stream = futures_util::stream::unfold(
            (self.clone(), id.to_owned(), false),
            move |(controller, id, done)| async move {
                if done {
                    return None;
                }
                // An exit marker alone does not release physical ownership.
                let released = controller
                    .active
                    .try_lock()
                    .is_ok_and(|active| !active.contains_key(&id));
                if released
                    && let Ok(code) = tokio::fs::read_to_string(controller.file(&id, "exit")).await
                {
                    let result = code
                        .parse::<i32>()
                        .map(|code| json!({ "StatusCode": code }))
                        .or_else(|_| serde_json::from_str::<Value>(&code));
                    let observed = match result {
                        Ok(value) => controller
                            .recovery
                            .wait_result(&controller.state, &id, value)
                            .await
                            .transpose(),
                        Err(error) => Some(Err(std::io::Error::other(error))),
                    };
                    if let Some(result) = observed {
                        let result = match result {
                            Ok(value) if observe_retirement => Ok(Bytes::from(
                                controller
                                    .reconcile_wait_result(&id, value)
                                    .await
                                    .to_string(),
                            )),
                            Ok(value) => Ok(Bytes::from(value.to_string())),
                            Err(error) => Err(error),
                        };
                        return Some((result, (controller, id, true)));
                    }
                } else if released && let Some(receipt) = controller.native_start_refusal(&id).await
                {
                    return Some((Ok(Bytes::from(receipt.to_string())), (controller, id, true)));
                }
                tokio::time::sleep(Duration::from_secs(1)).await;
                let stopped = controller.stop.is_cancelled();
                Some((Ok(Bytes::from_static(b" ")), (controller, id, stopped)))
            },
        );
        (
            [("content-type", "application/json")],
            Body::from_stream(stream),
        )
            .into_response()
    }
}

struct StartupCommitment {
    run: String,
    granted: u64,
    incoming: u64,
    usage: disk::Usage,
}

/// What a headroom measurement is about to commit.
enum Commitment {
    /// Copies, archives and spares: no live grant covers their inodes.
    Independent,
    /// Quota added to live grants.
    Growth(u64),
    Start(StartupCommitment),
}

impl Commitment {
    /// The part of the live grants that existing blocks already back.
    fn backed(
        &self,
        basis: &crate::nodes::disk_capacity::ExclusivePoolUsage,
        used: u64,
        free: u64,
        promised: u64,
    ) -> u64 {
        let incoming = match self {
            Self::Independent => return basis.backed_bytes(used, free),
            Self::Growth(increase) => *increase,
            Self::Start(start) => start.granted,
        };
        basis.start_backing(used, free, promised.saturating_add(incoming))
    }
}

fn measure_allowance_headroom(
    data: &Path,
    state: &Path,
    capacity: &Capacity,
    limit: u64,
    incoming: Commitment,
) -> Result<AllowanceHeadroom> {
    let filesystem = disk::work_filesystem(state)?;
    let usage = if let Commitment::Start(start) = &incoming {
        start.usage
    } else {
        disk::committed_usage(data, state, Some(capacity))?
    };
    let pending_pool = usage.uncovered_pool_preparations;
    let free = disk::physical_headroom_after_preparations(
        state,
        &filesystem,
        &storage::policy::Policy::default(),
        0,
    )?
    .saturating_sub(disk::METADATA_RESERVE);
    let raw_headroom = i128::from(free) - i128::from(pending_pool);
    let charged = usage.used_with_uncovered_preparations();
    let basis = usage.dedicated_pool.and_then(|pool_used| {
        let owners = capacity
            .attempts
            .iter()
            .map(|(id, attempt)| (id.clone(), attempt.run.clone()));
        super::super::quota::exclusive_usage_with_storage(state, owners, pool_used, |_, _| {})
            .ok()
            .flatten()
            .map(|basis| (basis, charged.saturating_sub(pool_used)))
    });
    let promised = capacity.promised_bytes();
    let reflink = basis.is_some()
        && std::fs::File::open(&filesystem)
            .ok()
            .and_then(|pool| super::super::quota::reflink(&pool).ok())
            .unwrap_or(true);
    let partitioned = basis.is_some() && !reflink;
    let (logical, physical) = match basis {
        Some((mut basis, outside)) if reflink => {
            // Both observations exclude pending preparations. Charging those
            // before bounding the credit would let staging back a live grant.
            basis.outside_pool_bytes = outside;
            let backed = incoming.backed(&basis, charged, free, promised);
            let remaining = promised.saturating_sub(backed);
            (
                i128::from(limit) - i128::from(charged) - i128::from(remaining),
                raw_headroom - i128::from(remaining),
            )
        }
        Some((basis, outside)) => {
            let work = basis.unowned_pool_bytes.saturating_add(promised);
            (
                i128::from(limit) - i128::from(work) - i128::from(outside),
                raw_headroom.min(
                    i128::from(basis.usable_pool_bytes)
                        - i128::from(work)
                        - i128::from(pending_pool),
                ),
            )
        }
        None => (
            i128::from(limit) - i128::from(charged) - i128::from(promised),
            raw_headroom - i128::from(promised),
        ),
    };
    let mut headroom = AllowanceHeadroom {
        logical,
        physical,
        used: usage.total,
        reuse: 0,
        work_device: std::fs::metadata(&filesystem)?.dev(),
        pending_pool,
    };
    if let Commitment::Start(start) = incoming
        && headroom.fits(start.incoming)
        && !headroom.fits(start.granted)
    {
        headroom.reuse = resumable_backing(state, &start.run, partitioned).unwrap_or(0);
    }
    Ok(headroom)
}

/// Bytes that background preparation can add without backing a promise twice:
/// what stays free after the reserve, in-flight copies and the unused part of
/// every active grant. The caller owns the storage gate.
pub(in crate::native) fn background_headroom(
    data: &Path,
    state: &Path,
    capacity: &Capacity,
    limit: u64,
    policy: &storage::policy::Policy,
) -> Result<u64> {
    if !disk::active_allowances_only(state) {
        let used = disk::usage_sync(data, state)?;
        return Ok(disk::available(limit, used).min(disk::data_pool_headroom(state, policy, None)?));
    }

    let headroom =
        measure_allowance_headroom(data, state, capacity, limit, Commitment::Independent)?;
    let room = u64::try_from(headroom.logical.min(headroom.physical).max(0)).unwrap_or(u64::MAX);
    Ok(room.saturating_sub(disk::METADATA_RESERVE))
}

struct AllowanceHeadroom {
    // Keep deficits below zero until the incoming demand has been included.
    logical: i128,
    physical: i128,
    used: u64,
    reuse: u64,
    work_device: u64,
    pending_pool: u64,
}

impl AllowanceHeadroom {
    fn fits(&self, additional: u64) -> bool {
        i128::from(additional) <= self.logical.min(self.physical)
    }
}

fn resumable_backing(state: &Path, run: &str, partitioned: bool) -> Result<u64> {
    let directory = storage::environment::directory(state, run)?;
    if !directory.join("directory.json").is_file() {
        return Ok(0);
    }
    let root = workspace::directory(state, run)?;
    let _owner =
        crate::file_lock::exclusive(&root.join("owner.lock"), "Native workspace is active.")?;
    let workload = workspace::workload(state, run)?;
    if partitioned {
        return super::super::quota::usage(&workload);
    }
    workspace::reclaimable_bytes(&workload)
}

#[tokio::test]
async fn a_command_can_wait_for_a_busy_quota_probe_within_the_read_deadline() {
    static BUSY: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
    let permit = BUSY.acquire().await.unwrap();
    let release = async {
        tokio::time::sleep(Duration::from_millis(300)).await;
        drop(permit);
    };
    let (observed, ()) = tokio::join!(quota_probe(&BUSY, || Pressure::PoolFull), release);
    assert!(matches!(observed, Some(Pressure::PoolFull)));
}

#[test]
fn growth_counts_its_grant_like_a_start_while_copies_keep_the_pool_bound() {
    use crate::nodes::disk_capacity::{ExclusivePoolUsage, XfsStartBudget};

    let mut basis = ExclusivePoolUsage {
        unowned_pool_bytes: 500,
        outside_pool_bytes: 0,
        usable_pool_bytes: 1_000,
        matched_attempts: ["live".into()].into(),
        xfs_start: Some(XfsStartBudget {
            fixed_bytes: 100,
            pool_bytes: 1_000,
            inode_bytes: 500,
        }),
    };
    let backed = |basis: &ExclusivePoolUsage, commitment: Commitment| {
        // 800 used, 200 free and 300 already promised.
        commitment.backed(basis, 800, 200, 300)
    };

    assert_eq!(backed(&basis, Commitment::Independent), 300);
    // The 100 new bytes add their own inode chunks: 800 - 100 - 400 / 2.
    assert_eq!(backed(&basis, Commitment::Growth(100)), 500);
    assert_eq!(backed(&basis, Commitment::Growth(200)), 450);
    let start = Commitment::Start(StartupCommitment {
        run: "new".into(),
        granted: 200,
        incoming: 0,
        usage: disk::Usage::default(),
    });
    assert_eq!(backed(&basis, start), 450);

    // Without the split, growth cannot claim more than a copy.
    basis.xfs_start = None;
    assert_eq!(backed(&basis, Commitment::Growth(100)), 300);
}
