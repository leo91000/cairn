//! The operations a node accepts from its manager, with both ends' deadlines.
use crate::{
    background_jobs::{controller::stop_turn_query, protocol},
    error::{Error, Result},
    runner,
};
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Route {
    /// Performed by the node itself; its controller never receives this path.
    Prepare,
    Ordinary,
    ExclusiveChange,
    DeleteRun,
    DeleteDisk,
    ImportProject,
    Environment,
    Turn,
    TurnReceipt,
}

pub(super) struct Timeouts {
    /// How long the node's controller may take to answer.
    pub(super) controller: Duration,
    /// How long the manager waits for the start of that answer. Usually longer,
    /// so that the node's own refusal arrives in time.
    pub(super) head: Duration,
}

impl Route {
    pub(super) fn parse(method: &str, path: &str) -> Result<Self> {
        let (path, query) = path
            .split_once('?')
            .map_or((path, None), |(path, query)| (path, Some(query)));
        let parts = path.trim_start_matches('/').split('/').collect::<Vec<_>>();
        if let Some(query) = query {
            match (method, parts.as_slice()) {
                ("GET", ["runs", _, "logs"]) => {
                    runner::logs::offset(Some(query))?;
                }
                ("DELETE", ["runs", _]) if stop_turn_query(Some(query))?.is_some() => {}
                ("POST", ["runs", _, "wait"])
                    if matches!(
                        query,
                        runner::NATIVE_CLEANUP_RETIREMENT_QUERY | runner::CODEX_CLOSE_WAIT_QUERY
                    ) => {}
                ("GET", ["runs", _, "turn", _]) if query == runner::CODEX_RECEIPT_QUERY => {}
                ("GET", ["runs", _, "turn", _, "start"])
                    if query == runner::NATIVE_CURSOR_QUERY => {}
                _ => return Err(Error::bad("Unsupported execution query.")),
            }
        }

        let unsupported = || Error::bad("Unsupported execution operation.");
        let (identifiers, route) = match (method, parts.as_slice()) {
            ("GET", ["health" | "exclusive"]) | ("POST", ["storage-policy"]) => {
                (vec![], Self::Ordinary)
            }
            ("POST", ["exclusive", "acquire" | "release"]) => (vec![], Self::ExclusiveChange),
            ("POST", ["prepare", run]) => (vec![run], Self::Prepare),
            ("POST", ["disks", run, "delete"]) => (vec![run], Self::DeleteDisk),
            ("DELETE", ["runs", run]) => (vec![run], Self::DeleteRun),
            ("POST", ["runs", run, "environment"]) => (vec![run], Self::Environment),
            ("POST", ["runs", run] | ["disks", run, "storage-status"])
            | (
                "POST",
                [
                    "runs",
                    run,
                    "wait"
                    | "artifact"
                    | protocol::NATIVE_RESUME_READINESS_PATH
                    | protocol::NATIVE_DISK_RECEIPTS_PATH,
                ],
            )
            | (
                "GET",
                [
                    "runs",
                    run,
                    "logs"
                    | "administrative-pause"
                    | "cleanup-status"
                    | protocol::NATIVE_RESUME_CLOCK_PATH,
                ],
            ) => (vec![run], Self::Ordinary),
            ("POST", ["runs", run, "projects", project]) => {
                (vec![run, project], Self::ImportProject)
            }
            (
                "GET",
                ["runs", run, "turn", turn]
                | [
                    "runs",
                    run,
                    "turn",
                    turn,
                    "start" | protocol::NATIVE_RECOVERY_REFUSAL_PATH,
                ],
            ) => {
                let route = if query == Some(runner::CODEX_RECEIPT_QUERY) {
                    Self::TurnReceipt
                } else {
                    Self::Turn
                };
                (vec![run, turn], route)
            }
            _ => return Err(unsupported()),
        };
        if identifiers
            .into_iter()
            .any(|id| crate::validation::uuid(id).is_err())
        {
            return Err(unsupported());
        }
        Ok(route)
    }

    pub(super) fn timeouts(self, native: bool) -> Timeouts {
        let seconds = |controller, head| Timeouts {
            controller: Duration::from_secs(controller),
            head: Duration::from_secs(head),
        };
        match self {
            Self::Prepare => seconds(300, 300),
            Self::ExclusiveChange => seconds(150, 150),
            Self::Environment | Self::Turn => seconds(60, 65),
            Self::TurnReceipt => Timeouts {
                controller: runner::CODEX_RECEIPT_REQUEST_TIMEOUT,
                ..Self::Turn.timeouts(native)
            },
            Self::DeleteRun if native => seconds(300, 300),
            // Deleting a native disk can hold storage through the reclamation of
            // space. The manager also allows for the durable receipt.
            Self::DeleteDisk if native => seconds(65, 75),
            // Includes receiving the files on the node and the controller's import.
            Self::ImportProject if native => seconds(270, 285),
            Self::Ordinary | Self::DeleteRun | Self::DeleteDisk | Self::ImportProject => Timeouts {
                controller: Duration::from_secs(25),
                head: super::EXECUTION_RELAY_HEAD_TIMEOUT,
            },
        }
    }
}
