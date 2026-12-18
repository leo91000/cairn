use cairn_contracts::{
    AgentProvider, ConversationRequester, ConversationSnapshot, ExecutionState, Retry, RunStatus,
};
use serde_json::Value;

// A field listed here is always applied to the matching state field.
// The outer Option means "no change", including for nullable fields.
macro_rules! run_changes {
    ($($field:ident: $ty:ty),+ $(,)?) => {
        /// Changes prepared by the named admission, control and settlement operations.
        #[derive(Default)]
        pub struct RunChanges {
            pub placement: Option<Box<crate::nodes::run_placement::PlacementChanges>>,
            pub snapshot: Option<ConversationSnapshot>,
            $(pub $field: Option<$ty>,)+
            /// Temporary payload adapter for unconverted domains only.
            pub boundary: Option<Value>,
        }

        impl RunChanges {
            pub fn apply(
                self,
                state: &mut ExecutionState,
            ) -> (Option<ConversationSnapshot>, Option<Value>) {
                $(
                    if let Some(value) = self.$field {
                        state.$field = value;
                    }
                )+
                if let Some(snapshot) = &self.snapshot {
                    state.provider = Some(snapshot.agent.settings.provider);
                }
                (self.snapshot, self.boundary)
            }
        }
    };
}

run_changes! {
    project_id: Option<String>,
    status: RunStatus,
    created_at: i64,
    started_at: Option<i64>,
    finished_at: Option<i64>,
    summary: String,
    error: Option<String>,
    session_id: Option<String>,
    workspace: Option<String>,
    recovery_pending: bool,
    resume_available: bool,
    resume_count: u32,
    cancel_requested_at: Option<i64>,
    account_id: Option<String>,
    account_name: Option<String>,
    account_wait_reason: Option<String>,
    account_required: Option<AgentProvider>,
    provider: Option<AgentProvider>,
    capacity_wait_until: Option<i64>,
    requested_by: Option<ConversationRequester>,
    retry: Option<Retry>,
}

impl RunChanges {
    pub fn status(status: RunStatus) -> Self {
        Self {
            status: Some(status),
            ..Self::default()
        }
    }

    pub fn finished(status: RunStatus, at: i64) -> Self {
        Self {
            finished_at: Some(Some(at)),
            ..Self::status(status)
        }
    }

    pub fn cancel_requested_at(at: Option<i64>) -> Self {
        Self {
            cancel_requested_at: Some(at),
            ..Self::default()
        }
    }

    pub fn snapshot(snapshot: ConversationSnapshot) -> Self {
        Self {
            snapshot: Some(snapshot),
            ..Self::default()
        }
    }

    pub fn retry(retry: Option<Retry>) -> Self {
        Self {
            retry: Some(retry),
            ..Self::default()
        }
    }
}
