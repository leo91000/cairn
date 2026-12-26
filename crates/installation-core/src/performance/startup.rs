//! Splits an attempt's start, from its adapter to the session its engine opens,
//! into phases every engine shares. Records hold durations and IDs, no content.
use crate::validation::text;
use cairn_contracts::AgentProvider;

fn provider_name(provider: AgentProvider) -> &'static str {
    match provider {
        AgentProvider::Codex => "codex",
        AgentProvider::Claude => "claude",
        AgentProvider::Opencode => "opencode",
        AgentProvider::Antigravity => "antigravity",
    }
}

use serde_json::Value;
use std::{
    future::Future,
    sync::{Arc, Mutex},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

tokio::task_local! {
    static CURRENT: Startup;
}

#[derive(Clone, Copy)]
struct State {
    phase: &'static str,
    phase_started: Instant,
    finished: bool,
}

struct Shared {
    run_id: String,
    attempt_id: String,
    provider: AgentProvider,
    started: Instant,
    started_at_ms: u64,
    state: Mutex<State>,
}

/// Shared by the adapter, which names its phases, and the reader of its events,
/// which sees the session open. Unfinished startups record `incomplete`.
#[derive(Clone)]
pub struct Startup(Arc<Shared>);

/// Wall-clock time, to line records up with those of the node controller.
pub fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis() as u64)
}

/// Closes the current phase and starts `name`. Does nothing outside
/// [`Startup::observe`] or once the session is open.
pub fn phase(name: &'static str) {
    let _ = CURRENT.try_with(|startup| startup.0.next(name));
}

impl Startup {
    pub fn new(run_id: &str, attempt_id: &str, provider: impl Into<AgentProvider>) -> Self {
        let started = Instant::now();
        Self(Arc::new(Shared {
            run_id: super::identity(run_id).to_owned(),
            attempt_id: super::identity(attempt_id).to_owned(),
            provider: provider.into(),
            started,
            started_at_ms: unix_ms(),
            state: Mutex::new(State {
                phase: "adapter_prepare",
                phase_started: started,
                finished: false,
            }),
        }))
    }

    /// Runs the adapter whose phases belong to this startup.
    pub async fn observe<T>(&self, adapter: impl Future<Output = T>) -> T {
        CURRENT.scope(self.clone(), adapter).await
    }

    /// The first opened session completes the startup.
    pub fn event(&self, event: &Value) {
        if text(event, "type") != "thread.started" {
            return;
        }
        let mut state = self.0.state.lock().unwrap();
        if !state.finished {
            state.finished = true;
            self.0.record(&state, "completed");
        }
    }
}

impl Shared {
    fn next(&self, phase: &'static str) {
        let mut state = self.state.lock().unwrap();
        if state.finished || state.phase == phase {
            return;
        }
        self.record(&state, "phase_completed");
        state.phase = phase;
        state.phase_started = Instant::now();
    }

    fn record(&self, state: &State, event: &'static str) {
        tracing::info!(
            target: "cairn_performance",
            operation = "engine_startup",
            run_id = self.run_id,
            attempt_id = self.attempt_id,
            provider = provider_name(self.provider),
            phase = state.phase,
            event,
            phase_ms = state.phase_started.elapsed().as_millis() as u64,
            total_ms = self.started.elapsed().as_millis() as u64,
            started_at_ms = self.started_at_ms
        );
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        if let Ok(&mut state) = self.state.get_mut()
            && !state.finished
        {
            self.record(&state, "incomplete");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::io::Write;

    const RUN: &str = "11111111-1111-4111-8111-111111111111";
    const ATTEMPT: &str = "22222222-2222-4222-8222-222222222222";

    #[derive(Clone, Default)]
    struct Logs(Arc<Mutex<Vec<u8>>>);

    impl Write for Logs {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    impl Logs {
        fn capture(&self) -> tracing::subscriber::DefaultGuard {
            let writer = self.clone();
            tracing::subscriber::set_default(
                tracing_subscriber::fmt()
                    .json()
                    .with_writer(move || writer.clone())
                    .finish(),
            )
        }

        fn records(&self) -> Vec<(String, String)> {
            String::from_utf8_lossy(&self.0.lock().unwrap())
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap()["fields"].clone())
                .map(|fields| {
                    assert_eq!(fields["operation"], "engine_startup");
                    assert_eq!(fields["run_id"], RUN);
                    assert!(fields["started_at_ms"].as_u64().unwrap() > 0);
                    (
                        text(&fields, "phase").to_owned(),
                        text(&fields, "event").to_owned(),
                    )
                })
                .collect()
        }
    }

    fn record(phase: &str, event: &str) -> (String, String) {
        (phase.to_owned(), event.to_owned())
    }

    #[tokio::test]
    async fn a_startup_is_split_by_phase_until_its_first_session() {
        let logs = Logs::default();
        let _capture = logs.capture();
        phase("outside_a_startup");
        let startup = Startup::new(RUN, ATTEMPT, AgentProvider::Claude);
        let events = startup.clone();
        startup
            .observe(async {
                phase("engine_start");
                phase("session_open");
                phase("session_open");
                events.event(&json!({ "type": "chat.context", "text": "private" }));
                events.event(&json!({ "type": "thread.started", "thread_id": "private" }));
                phase("engine_start");
                events.event(&json!({ "type": "thread.started" }));
            })
            .await;
        drop((startup, events));

        assert_eq!(
            logs.records(),
            [
                record("adapter_prepare", "phase_completed"),
                record("engine_start", "phase_completed"),
                record("session_open", "completed"),
            ]
        );
        assert!(!String::from_utf8_lossy(&logs.0.lock().unwrap()).contains("private"));
    }

    #[tokio::test]
    async fn an_engine_that_never_opens_a_session_names_the_phase_it_stopped_in() {
        let logs = Logs::default();
        let _capture = logs.capture();
        let startup = Startup::new(RUN, ATTEMPT, AgentProvider::Codex);
        startup.observe(async { phase("engine_start") }).await;
        drop(startup);

        assert_eq!(
            logs.records(),
            [
                record("adapter_prepare", "phase_completed"),
                record("engine_start", "incomplete"),
            ]
        );
    }
}
