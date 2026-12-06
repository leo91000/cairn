//! Private environment control, never accepted from provider stdout.
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{DiskRecovery, Outcome};

pub(crate) const CONTROL_INTERRUPTED: &str = "environment_control_interrupted";
pub(crate) const INVALID_CONTROL_FRAME: &str = "environment_invalid_control_frame";
pub(crate) const RESUME_PAUSED_BY_STORAGE: &str = "environment_resume_paused_by_storage";
pub(crate) const RESUME_WITH_STORAGE_GATE: &str = "turn-storage-gate:";
// The request ID already travels end to end on control protocol 1. Its
// purpose prefix lets a new reader opt into settled receipts without changing
// the strict JSON schema accepted by existing nodes and guests.
pub(crate) const JOB_STATUS_WITH_RECOVERY: &str = "job-status-with-recovery:";
pub(crate) const ACTIVITY_WITH_DISK_RECOVERY: &str = "activity-with-disk-recovery:";
pub(crate) const NATIVE_DISK_RECEIPTS_PATH: &str = "disk-receipts";
pub(crate) const DISK_RECOVERY_WINDOW_MS: i64 = 30_000;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiskActivity {
    pub pending: bool,
    pub results: Vec<DiskActivityResult>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiskActivityResult {
    pub id: String,
    pub recovery: DiskRecovery,
}

pub(crate) fn resume_paused_by_storage() -> crate::error::Error {
    crate::error::Error::coded(
        502,
        RESUME_PAUSED_BY_STORAGE,
        "Native storage protection has paused this workspace.",
    )
}

pub(crate) fn invalid_control_frame() -> crate::error::Error {
    crate::error::Error::coded(
        502,
        INVALID_CONTROL_FRAME,
        "Execution environment sent an invalid control frame.",
    )
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(
    tag = "operation",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Request {
    StartJob {
        request_id: String,
        name: String,
        command: String,
    },
    JobStatus {
        request_id: String,
        job_id: String,
    },
    Activity {
        request_id: String,
    },
    LookupJob {
        request_id: String,
        call_id: String,
    },
    /// A fresh provider plan for the same live environment. The receiver checks
    /// its immutable run, attempt, mounts and privilege policy before accepting.
    ResumeTurn {
        request_id: String,
        turn_id: String,
        plan: Value,
    },
    CancelTurn {
        request_id: String,
        turn_id: String,
    },
    Close {
        request_id: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(
    tag = "event",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum Event {
    Ready {
        attempt_id: String,
        generation: String,
    },
    Output {
        turn_id: String,
        stderr: bool,
        data: String,
    },
    TurnStarted {
        turn_id: String,
    },
    TurnFinished {
        turn_id: String,
        code: i32,
    },
    TurnFailed {
        turn_id: String,
        message: String,
    },
    JobStarted {
        request_id: String,
        job_id: String,
    },
    JobStatus {
        request_id: String,
        job_id: String,
        outcome: Outcome,
    },
    JobLookup {
        request_id: String,
        job_id: Option<String>,
    },
    Activity {
        request_id: String,
        jobs: bool,
        containers: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        disk: Option<DiskActivity>,
    },
    JobChanged {
        job_id: String,
        outcome: Outcome,
    },
    Accepted {
        request_id: String,
    },
    Refused {
        request_id: String,
        message: String,
    },
}
