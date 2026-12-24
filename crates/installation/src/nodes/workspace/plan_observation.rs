//! Report where one plan request spent its time, on the manager and on the node.
//! Reports hold durations, sizes, fixed names and the attempt ID, nothing from
//! the plan itself. A report is also emitted when its request fails or is
//! abandoned; `outcome` tells these apart.
use super::PlanRequest;
use crate::performance::Phases;

/// Time the manager spent on the response, so a node can tell it from transport.
pub(super) const MANAGER_MS: &str = "x-cairn-plan-manager-ms";

/// Manager side: one report per launch plan requested by an enrolled node.
pub(super) struct Manager {
    pub phases: Phases,
    attempt: String,
    started_at_ms: i64,
    request: PlanRequest,
    archives: &'static str,
    /// Set once the caller proved to be an enrolled node.
    authenticated: bool,
    status: Option<u16>,
}

impl Manager {
    pub(super) fn new(attempt: &str, request: PlanRequest, phases: Phases) -> Self {
        Self {
            attempt: crate::performance::identity(attempt).to_owned(),
            started_at_ms: crate::config::now() - phases.elapsed().as_millis() as i64,
            phases,
            request,
            archives: "none",
            authenticated: false,
            status: None,
        }
    }

    pub(super) fn authenticated(&mut self) {
        self.authenticated = true;
    }

    pub(super) fn is_authenticated(&self) -> bool {
        self.authenticated
    }

    pub(super) fn archives(&mut self, outcome: &'static str) {
        self.archives = outcome;
    }

    /// Ends the observation and returns the time spent so far.
    pub(super) fn finish(mut self, status: u16) -> u64 {
        self.status = Some(status);
        self.phases.elapsed().as_millis() as u64
    }
}

impl Drop for Manager {
    fn drop(&mut self) {
        // Refreshing credentials is not part of a start, and a caller without a
        // node identity must not be able to write reports, even by leaving early.
        if self.request.credentials_only || !self.authenticated {
            return;
        }
        let (phase, phase_elapsed) = self.phases.current();
        let phase_ms = phase_elapsed.as_millis() as u64;
        let elapsed_ms = self.phases.elapsed().as_millis() as u64;
        let completed_phases = self.phases.completed_ms();
        let attempt = std::mem::take(&mut self.attempt);
        let started_at_ms = self.started_at_ms;
        let defer_archives = self.request.defer_archives;
        let (archives, status) = (self.archives, self.status);
        let outcome = match status {
            Some(200) => "served",
            Some(_) => "refused",
            None => "abandoned",
        };
        crate::performance::try_record_detached(move |delivery| {
            tracing::info!(
                target: "cairn_performance",
                operation = "node_plan_manager",
                attempt_id = attempt,
                started_at_ms,
                elapsed_ms,
                phase,
                phase_ms,
                ?completed_phases,
                defer_archives,
                archives,
                status,
                outcome,
                dropped_reports_total = delivery.dropped_reports_total,
                "Node plan request handled"
            );
        });
    }
}

/// Node side: one report per launch plan request.
pub(in crate::nodes) struct Node {
    phases: Phases,
    attempt: String,
    started_at_ms: i64,
    defer: bool,
    manager_ms: Option<u64>,
    headers_ms: Option<u64>,
    received_bytes: usize,
    /// From the response; absent when the connection failed.
    status: Option<u16>,
    outcome: &'static str,
}

impl Node {
    pub(in crate::nodes) fn new(attempt: &str, defer: bool) -> Self {
        Self {
            phases: Phases::new("response_headers"),
            attempt: crate::performance::identity(attempt).to_owned(),
            started_at_ms: crate::config::now(),
            defer,
            manager_ms: None,
            headers_ms: None,
            received_bytes: 0,
            status: None,
            outcome: "abandoned",
        }
    }

    pub(in crate::nodes) fn responded(&mut self, response: &reqwest::Response) {
        self.headers_ms = Some(self.phases.elapsed().as_millis() as u64);
        self.status = Some(response.status().as_u16());
        self.manager_ms = response
            .headers()
            .get(MANAGER_MS)
            .and_then(|value| value.to_str().ok()?.parse().ok());
        self.phases.next("response_body");
    }

    pub(in crate::nodes) fn received(&mut self, bytes: usize) {
        self.received_bytes = bytes;
        self.phases.next("decode");
    }

    pub(in crate::nodes) fn finish(mut self, received: bool) {
        self.outcome = if received { "received" } else { "failed" };
    }

    /// Time to the response headers that the manager does not account for:
    /// connection, proxies, both network directions and HTTP scheduling.
    /// Unknown when the manager predates the header.
    fn outside_manager_ms(&self) -> Option<u64> {
        Some(self.headers_ms?.saturating_sub(self.manager_ms?))
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        let (phase, phase_elapsed) = self.phases.current();
        let phase_ms = phase_elapsed.as_millis() as u64;
        let elapsed_ms = self.phases.elapsed().as_millis() as u64;
        let completed_phases = self.phases.completed_ms();
        let attempt = std::mem::take(&mut self.attempt);
        let started_at_ms = self.started_at_ms;
        let (manager_ms, outside_manager_ms) = (self.manager_ms, self.outside_manager_ms());
        let (defer, received_bytes) = (self.defer, self.received_bytes);
        let (status, outcome) = (self.status, self.outcome);
        crate::performance::try_record_detached(move |delivery| {
            tracing::info!(
                target: "cairn_performance",
                operation = "node_plan_request",
                attempt_id = attempt,
                started_at_ms,
                elapsed_ms,
                phase,
                phase_ms,
                ?completed_phases,
                manager_ms,
                outside_manager_ms,
                defer_archives = defer,
                received_bytes,
                status,
                outcome,
                dropped_reports_total = delivery.dropped_reports_total,
                "Node plan requested"
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use std::time::Duration;

    const ATTEMPT: &str = "22222222-2222-4222-8222-222222222222";

    /// The report `observe` leaves behind. The shared reporting queue may drop
    /// one while other tests use it.
    fn reported(observe: impl Fn()) -> Value {
        for _ in 0..100 {
            let log = tempfile::NamedTempFile::new().unwrap();
            let subscriber = tracing_subscriber::fmt()
                .json()
                .with_writer(std::sync::Arc::new(log.reopen().unwrap()))
                .finish();
            tracing::subscriber::with_default(subscriber, || {
                observe();
                crate::performance::flush(Duration::from_secs(5));
            });
            let output = std::fs::read_to_string(log.path()).unwrap();
            if let Some(line) = output.lines().next() {
                return serde_json::from_str::<Value>(line).unwrap()["fields"].take();
            }
        }
        panic!("no report was delivered");
    }

    #[test]
    fn an_abandoned_plan_reports_the_step_it_was_waiting_for() {
        let report = reported(|| {
            let request = PlanRequest {
                defer_archives: false,
                ..PlanRequest::default()
            };
            let mut observation = Manager::new(ATTEMPT, request, Phases::new("request_body"));
            observation.authenticated();
            for phase in ["authorization", "archive_lookup", "archive_queue"] {
                observation.phases.next(phase);
            }
            std::thread::sleep(Duration::from_millis(5));
        });
        assert_eq!(report["operation"], "node_plan_manager");
        assert_eq!(report["attempt_id"], ATTEMPT);
        assert_eq!(report["outcome"], "abandoned");
        assert!(report.get("status").is_none());
        assert_eq!(report["phase"], "archive_queue");
        assert!(report["phase_ms"].as_u64().unwrap() >= 5);
        let completed = report["completed_phases"].as_str().unwrap();
        for phase in ["request_body", "authorization", "archive_lookup"] {
            assert!(completed.contains(phase), "{completed}");
        }
        assert!(!completed.contains("archive_queue"));
    }

    #[test]
    fn a_served_plan_reports_its_archive_outcome_and_never_an_arbitrary_identity() {
        let report = reported(|| {
            let request = PlanRequest {
                defer_archives: true,
                ..PlanRequest::default()
            };
            let mut observation =
                Manager::new("secret-attempt", request, Phases::new("request_body"));
            observation.authenticated();
            observation.archives("deferred");
            observation.finish(200);
        });
        assert_eq!(report["archives"], "deferred");
        assert_eq!(report["defer_archives"], true);
        assert_eq!(report["outcome"], "served");
        assert_eq!(report["status"], 200);
        assert_eq!(report["attempt_id"], "unknown");
        assert!(!report.to_string().contains("secret-"));
    }

    #[test]
    fn callers_without_an_identity_and_credential_refreshes_leave_no_report() {
        let start = || Phases::new("authentication");
        let unreported: [fn(Phases); 3] = [
            |phases| {
                Manager::new(ATTEMPT, PlanRequest::default(), phases).finish(401);
            },
            // Leaving while the identity is still being checked.
            |phases| drop(Manager::new(ATTEMPT, PlanRequest::default(), phases)),
            |phases| {
                let request = PlanRequest {
                    credentials_only: true,
                    ..PlanRequest::default()
                };
                let mut refresh = Manager::new(ATTEMPT, request, phases);
                refresh.authenticated();
                refresh.finish(200);
            },
        ];
        for observe in unreported {
            // The refusal that follows is the first report to arrive. Its node was
            // revoked after the request had been accepted.
            let report = reported(|| {
                observe(start());
                let mut refused = Manager::new(ATTEMPT, PlanRequest::default(), start());
                refused.authenticated();
                refused.phases.next("wait_authorization");
                refused.finish(401);
            });
            assert_eq!(report["phase"], "wait_authorization");
            assert_eq!(report["status"], 401);
            assert_eq!(report["outcome"], "refused");
        }
    }

    fn response(status: u16, manager_ms: Option<&str>) -> reqwest::Response {
        let mut response = axum::http::Response::builder().status(status);
        if let Some(value) = manager_ms {
            response = response.header(MANAGER_MS, value);
        }
        reqwest::Response::from(response.body("").unwrap())
    }

    #[test]
    fn a_node_tells_manager_time_from_transport_only_when_the_manager_reports_it() {
        let observe = |manager_ms: Option<&'static str>| {
            reported(move || {
                let mut observation = Node::new(ATTEMPT, true);
                std::thread::sleep(Duration::from_millis(5));
                observation.responded(&response(200, manager_ms));
                observation.received(12);
                observation.finish(true);
            })
        };
        let report = observe(Some("2"));
        assert_eq!(report["operation"], "node_plan_request");
        assert_eq!(report["manager_ms"], 2);
        assert!(report["outside_manager_ms"].as_u64().unwrap() >= 3);
        assert_eq!(report["received_bytes"], 12);
        assert_eq!(report["status"], 200);
        assert_eq!(report["outcome"], "received");

        // An older manager, or a value that is not a duration.
        for manager_ms in [None, Some("secret-value")] {
            let report = observe(manager_ms);
            assert!(report.get("manager_ms").is_none());
            assert!(report.get("outside_manager_ms").is_none());
            assert!(!report.to_string().contains("secret-"));
        }
    }

    #[test]
    fn a_node_tells_a_lost_connection_from_a_refusal_and_from_an_abandoned_request() {
        let lost = reported(|| Node::new(ATTEMPT, true).finish(false));
        assert_eq!(lost["outcome"], "failed");
        assert!(lost.get("status").is_none());

        let refused = reported(|| {
            let mut observation = Node::new(ATTEMPT, true);
            observation.responded(&response(503, Some("0")));
            observation.finish(false);
        });
        assert_eq!(refused["outcome"], "failed");
        assert_eq!(refused["status"], 503);
        assert_eq!(refused["manager_ms"], 0);

        let abandoned = reported(|| drop(Node::new(ATTEMPT, true)));
        assert_eq!(abandoned["outcome"], "abandoned");
        assert_eq!(abandoned["phase"], "response_headers");
    }
}
