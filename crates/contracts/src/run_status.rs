use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

wire_status! {
    /// Lifecycle status persisted in `runs.status` and in the run document.
    #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema, TS)]
    pub enum RunStatus {
        Queued => "queued",
        Running => "running",
        Waiting => "waiting",
        Succeeded => "succeeded",
        Failed => "failed",
        Cancelled => "cancelled",
        Interrupted => "interrupted",
    }
}

impl RunStatus {
    /// Reads the `status` field of a run document.
    pub fn of(run: &Value) -> Option<Self> {
        run["status"].as_str().and_then(Self::parse)
    }

    /// Queued, running and waiting runs hold the task's active slot (`runs_active_task`).
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Waiting)
    }

    /// Terminal states from which a stopped session may be resumed.
    pub const fn is_resumable(self) -> bool {
        matches!(self, Self::Failed | Self::Interrupted | Self::Cancelled)
    }
}

impl std::fmt::Display for RunStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::RunStatus;
    use serde_json::json;

    #[test]
    fn round_trips_through_run_documents() {
        for status in [
            RunStatus::Queued,
            RunStatus::Running,
            RunStatus::Waiting,
            RunStatus::Succeeded,
            RunStatus::Failed,
            RunStatus::Cancelled,
            RunStatus::Interrupted,
        ] {
            let run = json!({ "status": status });
            assert_eq!(RunStatus::of(&run), Some(status));
            assert_eq!(run["status"], status);
            assert_eq!(serde_json::to_value(status).unwrap(), status.as_str());
        }
        assert_eq!(RunStatus::of(&json!({ "status": "unknown" })), None);
        assert_eq!(RunStatus::of(&json!({})), None);
    }
}
