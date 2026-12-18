//! Command failures are hints. Only observations of the owned quota or
//! work volume can justify requesting or confirming a grant.
use crate::{
    background_jobs::protocol::{DISK_RECOVERY_WINDOW_MS, DiskActivity, DiskActivityResult},
    background_jobs::{DiskRecovery, Outcome, Receipt},
    run_output::{NATIVE_COMMAND_FAILED, NATIVE_DISK_FAILURE_HINT},
};
use serde_json::Value;
use std::{
    collections::{HashMap, VecDeque},
    sync::Arc,
    time::{Duration, Instant},
};

const RECOVERY_WAIT: Duration = Duration::from_millis(DISK_RECOVERY_WINDOW_MS as u64);

pub(super) fn failed_job(outcome: &Outcome) -> Option<&Receipt> {
    let Outcome::Finished { receipt, .. } = outcome else {
        return None;
    };
    receipt.failed().then_some(receipt)
}

pub(crate) fn reports_error(value: &Value) -> bool {
    let reports_text = |text: Option<&str>| {
        text.is_some_and(|output| crate::run_output::reports_disk_error(output, true, true))
    };
    reports_text(value.as_str().or_else(|| value["message"].as_str()))
        || value.as_array().is_some_and(|content| {
            content
                .iter()
                .any(|entry| reports_text(entry["text"].as_str()))
        })
}

/// Inspect normalized failures before their potentially large diagnostics are encoded.
pub(crate) fn reported_failure(event: &Value) -> bool {
    if event["type"] == "turn.failed" {
        return reports_error(&event["error"]);
    }
    if !matches!(
        event["type"].as_str(),
        Some("item.completed" | "item.updated")
    ) {
        return false;
    }
    let item = &event["item"];
    if item["type"] == "command_execution" {
        // A failed shell pipeline can print arbitrary source files or documentation.
        // Only a separate error from the adapter can report a disk failure.
        return crate::run_output::failed_command(event) && reports_error(&item["error"]);
    }
    // Remote tools can report their own storage failures. Restrict results
    // to the providers' local file operations and to terminal failures.
    item["type"] == "mcp_tool_call"
        && item["status"] == "failed"
        && matches!(
            (item["server"].as_str(), item["tool"].as_str()),
            (Some("OpenCode"), Some("write" | "edit" | "apply_patch"))
                | (
                    Some("Claude Code"),
                    Some("Write" | "Edit" | "MultiEdit" | "NotebookEdit")
                )
                | (
                    Some("Antigravity"),
                    Some("write_file" | "replace_file_content")
                )
        )
        && (reports_error(&item["error"]) || reports_error(&item["result"]))
}

/// Match only small markers at a line boundary. Never buffer the command's
/// transcript, which can span many chunks.
#[derive(Default)]
pub(super) struct CommandOutput {
    prefix: Vec<u8>,
    pub check_capacity: bool,
}

impl CommandOutput {
    pub fn observe(&mut self, bytes: &[u8]) -> bool {
        let mut failed = false;
        for segment in bytes.split_inclusive(|byte| *byte == b'\n') {
            let limit = NATIVE_DISK_FAILURE_HINT
                .len()
                .max(NATIVE_COMMAND_FAILED.len());
            self.prefix
                .extend_from_slice(&segment[..segment.len().min(limit - self.prefix.len())]);
            if segment.ends_with(b"\n") {
                failed |= self.prefix == NATIVE_DISK_FAILURE_HINT;
                self.check_capacity |= self.prefix == NATIVE_COMMAND_FAILED;
                self.prefix.clear();
            }
        }
        failed
    }
}

#[derive(Clone, Copy)]
pub(super) enum Pressure {
    PoolFull,
    Available { quota_reached: bool },
    Unconfirmed,
    ProbeUnavailable,
}

#[derive(Clone, Copy)]
pub(super) struct Observation {
    pub pressure: Pressure,
    pub quota_bytes: Option<u64>,
    pub sampled_at: Instant,
}

#[derive(Clone, Copy)]
pub(super) struct Allowance {
    pub bytes: u64,
    pub max: u64,
    pub configured: bool,
    pub deferred_grant: bool,
    pub ordinary_request: bool,
    pub process_exited: bool,
}

#[derive(Clone, Copy)]
pub(super) enum JobStatus {
    Pending(Episode),
    Finished(DiskRecovery),
}

#[derive(Clone, Default)]
pub(super) struct Recovery {
    // Managed jobs have a fixed per-environment limit. Keep the confirmed
    // receipt in the controller so a frozen guest cannot hide its result.
    jobs: HashMap<String, ManagedFailure>,
    foreground: VecDeque<Episode>,
    foreground_results: VecDeque<DiskActivityResult>,
}

#[derive(Clone)]
struct ManagedFailure {
    receipt: Arc<Receipt>,
    status: JobStatus,
}

#[derive(Clone, Copy)]
pub(super) struct Episode {
    from_bytes: Option<u64>,
    started_at: Instant,
    timeout: DiskRecovery,
}

impl Episode {
    fn expired(&self, now: Instant) -> bool {
        now.saturating_duration_since(self.started_at) >= RECOVERY_WAIT
    }

    fn assess(
        &mut self,
        observed: Observation,
        allowance: Allowance,
    ) -> (bool, Option<DiskRecovery>) {
        use DiskRecovery as Outcome;

        // A monitor sample started before this episode cannot classify it.
        if observed.sampled_at < self.started_at {
            return (false, None);
        }
        if self.expired(observed.sampled_at) {
            return (false, Some(self.timeout));
        }
        if matches!(observed.pressure, Pressure::ProbeUnavailable) {
            return (false, None);
        }
        if matches!(observed.pressure, Pressure::PoolFull) {
            return (false, Some(Outcome::PoolFull));
        }
        let quota_reached = matches!(
            observed.pressure,
            Pressure::Available {
                quota_reached: true
            }
        );
        // Record the first kernel readback. A promise from the manager
        // cannot establish this episode's starting effective quota.
        if let Some(quota_bytes) = observed.quota_bytes
            && quota_bytes > *self.from_bytes.get_or_insert(quota_bytes)
            && !quota_reached
        {
            return (false, Some(Outcome::QuotaApplied { quota_bytes }));
        }
        let awaiting_grant = allowance.deferred_grant
            || observed
                .quota_bytes
                .is_some_and(|effective| allowance.bytes > effective);
        if !quota_reached
            && (allowance.process_exited || (!awaiting_grant && !allowance.ordinary_request))
        {
            let result = if let (
                Pressure::Available {
                    quota_reached: false,
                },
                Some(quota_bytes),
            ) = (observed.pressure, observed.quota_bytes)
            {
                Outcome::QuotaHasRoom { quota_bytes }
            } else {
                Outcome::Unconfirmed
            };
            return (false, Some(result));
        }
        if !allowance.configured {
            // The installation's growth reply has not arrived since this
            // controller started; it decides the request on a later sample.
            return (false, None);
        }
        if quota_reached && !awaiting_grant && allowance.bytes >= allowance.max {
            return (false, Some(Outcome::TaskLimit));
        }
        if allowance.process_exited {
            return (false, Some(Outcome::ExecutionEnded));
        }
        self.timeout = if awaiting_grant {
            Outcome::GrantNotApplied
        } else if quota_reached {
            Outcome::CapacityUnavailable
        } else {
            Outcome::Unconfirmed
        };
        // Without proof that this project reached its quota, observe only a
        // grant that the existing capacity policy is already pursuing.
        (quota_reached && !awaiting_grant, None)
    }
}

impl Recovery {
    pub fn retire(&mut self) -> bool {
        if !self.foreground.is_empty() {
            self.foreground.clear();
            self.record_foreground_result(DiskRecovery::ObservationTimedOut);
        }
        for job in self.jobs.values_mut() {
            if matches!(job.status, JobStatus::Pending(_)) {
                job.status = JobStatus::Finished(DiskRecovery::ObservationTimedOut);
            }
        }
        !self.jobs.is_empty() || !self.foreground_results.is_empty()
    }

    pub fn disk_activity(&self) -> Option<DiskActivity> {
        let pending = !self.foreground.is_empty();
        (pending || !self.foreground_results.is_empty()).then(|| DiskActivity {
            pending,
            results: self.foreground_results.iter().cloned().collect(),
        })
    }

    fn record_foreground_result(&mut self, recovery: DiskRecovery) {
        if self.foreground_results.len() == 4 {
            self.foreground_results.pop_front();
        }
        self.foreground_results.push_back(DiskActivityResult {
            id: crate::config::id(),
            recovery,
        });
    }

    pub fn record(&mut self, job: Option<(&str, &Receipt)>, from_bytes: Option<u64>) {
        let episode = Episode {
            from_bytes,
            started_at: Instant::now(),
            timeout: DiskRecovery::ObservationTimedOut,
        };
        if let Some((job, receipt)) = job {
            self.jobs
                .entry(job.to_owned())
                .or_insert_with(|| ManagedFailure {
                    receipt: Arc::new(receipt.clone()),
                    status: JobStatus::Pending(episode),
                });
        } else {
            // The same readback can settle several commands. Hold the newest
            // signal as well as earlier failures that may predate the sample.
            if self.foreground.len() == 4 {
                self.foreground.pop_back();
            }
            self.foreground.push_back(episode);
        }
    }

    pub fn pending(&self) -> bool {
        !self.foreground.is_empty()
            || self
                .jobs
                .values()
                .any(|job| matches!(job.status, JobStatus::Pending(_)))
    }

    pub fn may_request(&self) -> bool {
        let now = Instant::now();
        let live = |episode: &Episode| !episode.expired(now);
        self.foreground.iter().any(live)
            || self
                .jobs
                .values()
                .any(|job| matches!(&job.status, JobStatus::Pending(episode) if live(episode)))
    }

    fn observed_job(&mut self, job: &str) -> Option<&ManagedFailure> {
        let job = self.jobs.get_mut(job)?;
        if let JobStatus::Pending(episode) = &job.status
            && episode.expired(Instant::now())
        {
            // A stalled monitor cannot strand the authoritative job receipt.
            job.status = JobStatus::Finished(episode.timeout);
        }
        Some(job)
    }

    pub fn job_outcome(&mut self, job: &str) -> Option<Outcome> {
        let job = self.observed_job(job)?;
        let result = match job.status {
            JobStatus::Pending(_) => DiskRecovery::Pending,
            JobStatus::Finished(result) => result,
        };
        Some(Outcome::Finished {
            receipt: job.receipt.as_ref().clone(),
            disk_error: None,
            disk_recovery: Some(result),
        })
    }

    #[cfg(test)]
    pub fn job_status(&mut self, job: &str) -> Option<JobStatus> {
        self.observed_job(job).map(|job| job.status)
    }

    pub fn observe(
        &mut self,
        observed: Observation,
        allowance: Allowance,
    ) -> (bool, Option<String>) {
        let mut request = false;
        let mut notices = Vec::new();
        for job in self.jobs.values_mut() {
            if let JobStatus::Pending(episode) = &mut job.status {
                let (grow, result) = episode.assess(observed, allowance);
                request |= grow;
                if let Some(result) = result {
                    job.status = JobStatus::Finished(result);
                    notices.push(result.message());
                }
            }
        }

        let mut foreground_results = Vec::new();
        self.foreground.retain_mut(|episode| {
            let (grow, result) = episode.assess(observed, allowance);
            request |= grow;
            if let Some(result) = result {
                notices.push(result.message());
                if !foreground_results.contains(&result) {
                    foreground_results.push(result);
                }
                return false;
            }
            true
        });
        for result in foreground_results {
            self.record_foreground_result(result);
        }
        notices.sort_unstable();
        notices.dedup();
        (request, (!notices.is_empty()).then(|| notices.join("\n")))
    }
}

#[cfg(test)]
pub(super) fn failed_receipt() -> Receipt {
    Receipt {
        exit_code: Some(1),
        signal: None,
        elapsed_ms: 10,
        stopped: false,
        timed_out: false,
        log_tail: "write: disk quota exceeded".into(),
        log_truncated: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const FULL_QUOTA: Pressure = Pressure::Available {
        quota_reached: true,
    };

    const ROOM: Pressure = Pressure::Available {
        quota_reached: false,
    };

    #[test]
    fn failed_commands_cannot_report_disk_pressure_through_their_output() {
        let mut event = serde_json::json!({
            "type": "item.completed",
            "item": {
                "type": "command_execution", "status": "failed", "exit_code": 1,
                "command": "cat docs/agents/pr-validation.md; cat /sys/fs/cgroup/cpu.max",
                "aggregated_output": "instead of losing logs to ENOSPC.\ncat: No such file or directory",
            },
        });
        assert!(!reported_failure(&event));
        assert!(crate::run_output::failed_command(&event));
        event["type"] = "item.updated".into();
        event["item"]["aggregated_output"] = "EDQUOT: disk quota exceeded".into();
        assert!(!reported_failure(&event));
    }

    #[test]
    fn explicit_command_errors_are_detected_before_encoding() {
        let mut event = serde_json::json!({
            "type": "item.completed",
            "item": { "type": "command_execution", "status": "failed",
                "aggregated_output": format!("{}[Errno 28]", "x".repeat(300_000)) },
        });
        assert!(!reported_failure(&event));
        event["item"]["error"] = "code: 'ENOSPC'".into();
        assert!(reported_failure(&event));
        event["type"] = "item.updated".into();
        assert!(
            reported_failure(&event),
            "a terminal ACP tool can report the error in a late update"
        );
        event["item"]["status"] = "completed".into();
        assert!(!reported_failure(&event));
        event["item"]["status"] = "failed".into();
        event["item"]["type"] = "agent_message".into();
        assert!(!reported_failure(&event));
    }

    #[test]
    fn native_adapter_startup_disk_failure_is_reported() {
        let mut event = serde_json::json!({
            "type": "turn.failed",
            "error": { "message": "Could not create session: disk quota exceeded" },
        });
        assert!(reported_failure(&event));
        event["error"]["message"] = "Could not start the provider".into();
        assert!(!reported_failure(&event));
    }

    #[test]
    fn claude_file_tool_failure_reads_its_text_blocks() {
        let mut event = serde_json::json!({
            "type": "item.completed",
            "item": { "type": "mcp_tool_call", "server": "Claude Code", "tool": "Write",
                "status": "failed", "result": [{"type": "text", "text": "No space left on device"}] },
        });
        assert!(reported_failure(&event));
        event["item"]["status"] = "completed".into();
        assert!(!reported_failure(&event));
        event["item"]["status"] = "failed".into();
        event["item"]["server"] = "Remote file service".into();
        assert!(!reported_failure(&event));
        event["item"]["server"] = "Antigravity".into();
        event["item"]["tool"] = "replace_file_content".into();
        assert!(reported_failure(&event));
    }

    #[test]
    fn the_marker_survives_fragmentation_and_is_never_matched_inside_a_line() {
        let mut output = CommandOutput::default();
        let marker = NATIVE_DISK_FAILURE_HINT;
        assert!(!output.observe(&vec![b'x'; 300_000]));
        assert!(!output.observe(marker));
        assert!(!output.observe(&marker[..marker.len() - 3]));
        assert!(output.observe(&marker[marker.len() - 3..]));
        assert!(!output.observe(&NATIVE_COMMAND_FAILED[..5]));
        assert!(!output.observe(&NATIVE_COMMAND_FAILED[5..]));
        assert!(output.check_capacity);
    }

    #[test]
    fn only_a_failed_job_needs_a_capacity_check_regardless_of_its_logs() {
        let mut receipt = Receipt {
            exit_code: Some(1),
            signal: None,
            elapsed_ms: 10,
            stopped: false,
            timed_out: false,
            log_tail: String::new(),
            log_truncated: true,
        };
        let outcome = |receipt| Outcome::Finished {
            receipt,
            disk_error: None,
            disk_recovery: None,
        };
        assert!(failed_job(&outcome(receipt.clone())).is_some());
        assert!(
            failed_job(&Outcome::Finished {
                receipt: receipt.clone(),
                disk_error: Some(false),
                disk_recovery: None,
            })
            .is_some(),
            "legacy log scanning cannot decide whether to check capacity"
        );
        receipt.log_tail = "write: disk quota exceeded".into();
        receipt.timed_out = true;
        assert!(failed_job(&outcome(receipt.clone())).is_none());
        receipt.timed_out = false;
        receipt.exit_code = Some(0);
        assert!(failed_job(&outcome(receipt)).is_none());
    }

    const STANDARD: Allowance = Allowance {
        bytes: 32,
        max: 150,
        configured: true,
        deferred_grant: false,
        ordinary_request: false,
        process_exited: false,
    };

    fn sample(pressure: Pressure, quota_bytes: u64) -> Observation {
        Observation {
            pressure,
            quota_bytes: Some(quota_bytes),
            sampled_at: Instant::now(),
        }
    }

    #[test]
    fn an_older_sample_cannot_settle_a_newer_foreground_failure() {
        let mut recovery = Recovery::default();
        recovery.record(None, None);
        let earlier = sample(ROOM, 32);
        recovery.record(None, None);
        let later = recovery.foreground.back_mut().unwrap();
        later.started_at = earlier.sampled_at + std::time::Duration::from_nanos(1);

        assert!(!recovery.observe(earlier, STANDARD).0);
        assert!(recovery.pending());
        let reached = Observation {
            sampled_at: recovery.foreground.back().unwrap().started_at,
            ..sample(FULL_QUOTA, 32)
        };
        assert!(recovery.observe(reached, STANDARD).0);
    }

    #[test]
    fn growth_between_failure_and_first_monitor_tick_settles_both_paths() {
        let mut recovery = Recovery::default();
        recovery.record(None, Some(32));
        recovery.record(Some(("job", &failed_receipt())), Some(32));
        let committed = Allowance {
            bytes: 40,
            ordinary_request: true,
            ..STANDARD
        };
        assert!(!recovery.observe(sample(ROOM, 40), committed).0);
        assert!(!recovery.pending());
        let applied = DiskRecovery::QuotaApplied { quota_bytes: 40 };
        assert_eq!(
            recovery.disk_activity().unwrap().results[0].recovery,
            applied
        );
        assert!(
            matches!(recovery.job_status("job"), Some(JobStatus::Finished(result)) if result == applied)
        );
    }

    #[test]
    fn job_wait_includes_the_outcome_only_after_quota_is_usable() {
        let mut recovery = Recovery::default();
        recovery.record(Some(("job", &failed_receipt())), None);
        assert!(recovery.observe(sample(FULL_QUOTA, 32), STANDARD).0);
        let committed = Allowance {
            bytes: 40,
            ..STANDARD
        };
        assert!(!recovery.observe(sample(FULL_QUOTA, 32), committed).0);
        assert!(matches!(
            recovery.job_status("job"),
            Some(JobStatus::Pending(_))
        ));

        assert!(recovery.observe(sample(FULL_QUOTA, 40), committed).0);
        assert!(matches!(
            recovery.job_status("job"),
            Some(JobStatus::Pending(_))
        ));
        assert!(!recovery.observe(sample(ROOM, 40), committed).0);
        assert!(matches!(
            recovery.job_status("job"),
            Some(JobStatus::Finished(DiskRecovery::QuotaApplied {
                quota_bytes: 40
            }))
        ));
        recovery.record(Some(("job", &failed_receipt())), None);
        assert!(!recovery.pending(), "a reread must not ask for more quota");
    }

    #[test]
    fn overlapping_jobs_keep_separate_baselines_and_deadlines() {
        let mut recovery = Recovery::default();
        recovery.record(Some(("first", &failed_receipt())), None);
        assert!(recovery.observe(sample(FULL_QUOTA, 32), STANDARD).0);
        let Some(JobStatus::Pending(first)) =
            recovery.jobs.get_mut("first").map(|job| &mut job.status)
        else {
            panic!()
        };
        first.started_at -= Duration::from_secs(29);
        recovery.record(Some(("second", &failed_receipt())), None);
        let mut observed = sample(ROOM, 40);
        observed.sampled_at += Duration::from_secs(2);
        let ordinary = Allowance {
            bytes: 40,
            ordinary_request: true,
            ..STANDARD
        };
        assert!(!recovery.observe(observed, ordinary).0);
        assert!(matches!(
            recovery.job_status("first"),
            Some(JobStatus::Finished(DiskRecovery::CapacityUnavailable))
        ));
        assert!(matches!(
            recovery.job_status("second"),
            Some(JobStatus::Pending(_))
        ));

        assert!(
            !recovery
                .observe(
                    Observation {
                        sampled_at: observed.sampled_at + Duration::from_secs(1),
                        ..sample(ROOM, 48)
                    },
                    Allowance {
                        bytes: 48,
                        ..STANDARD
                    }
                )
                .0
        );
        assert!(matches!(
            recovery.job_status("second"),
            Some(JobStatus::Finished(DiskRecovery::QuotaApplied {
                quota_bytes: 48
            }))
        ));
    }

    #[test]
    fn unrelated_or_physically_full_storage_never_requests_growth() {
        for (pressure, expected) in [
            (Pressure::PoolFull, DiskRecovery::PoolFull),
            (ROOM, DiskRecovery::QuotaHasRoom { quota_bytes: 32 }),
            (Pressure::Unconfirmed, DiskRecovery::Unconfirmed),
        ] {
            let mut recovery = Recovery::default();
            recovery.record(Some(("job", &failed_receipt())), None);
            assert!(!recovery.observe(sample(pressure, 32), STANDARD).0);
            assert!(
                matches!(recovery.job_status("job"), Some(JobStatus::Finished(outcome)) if outcome == expected)
            );
        }
    }

    #[test]
    fn deferred_confirmed_grant_has_a_distinct_timeout() {
        let mut recovery = Recovery::default();
        recovery.record(Some(("job", &failed_receipt())), None);
        let mut observed = sample(FULL_QUOTA, 32);
        let deferred = Allowance {
            deferred_grant: true,
            ..STANDARD
        };
        assert!(!recovery.observe(observed, deferred).0);
        observed.sampled_at += RECOVERY_WAIT;
        assert!(!recovery.observe(observed, deferred).0);
        assert!(matches!(
            recovery.job_status("job"),
            Some(JobStatus::Finished(DiskRecovery::GrantNotApplied))
        ));
    }

    #[test]
    fn a_missing_monitor_cannot_release_an_unannotated_result() {
        let mut recovery = Recovery::default();
        recovery.record(Some(("job", &failed_receipt())), None);
        let Some(JobStatus::Pending(episode)) =
            recovery.jobs.get_mut("job").map(|job| &mut job.status)
        else {
            panic!()
        };
        episode.started_at -= RECOVERY_WAIT;
        assert!(
            !recovery.may_request(),
            "a timed-out episode cannot keep requesting a grant"
        );
        assert!(matches!(
            recovery.job_status("job"),
            Some(JobStatus::Finished(DiskRecovery::ObservationTimedOut))
        ));
        assert!(!recovery.observe(sample(FULL_QUOTA, 32), STANDARD).0);
        assert!(!recovery.pending());
    }

    #[test]
    fn a_stalled_probe_cannot_keep_a_foreground_failure_pending() {
        let mut recovery = Recovery::default();
        recovery.record(None, None);
        let observed = Observation {
            pressure: Pressure::ProbeUnavailable,
            quota_bytes: None,
            sampled_at: Instant::now() + RECOVERY_WAIT,
        };
        let (request, notice) = recovery.observe(observed, STANDARD);
        assert!(!request);
        assert!(notice.unwrap().contains("did not verify recovery in time"));
        assert!(!recovery.pending());
    }
}
