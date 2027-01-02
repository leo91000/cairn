//! Best-effort observations after a startup or a fence has already been refused.
//! None of these values establish ownership or permit releasing a workload.
use crate::error::Result;
use std::{
    future::Future,
    path::Path,
    sync::{LazyLock, Mutex},
    time::{Duration, Instant},
};
use tokio::io::AsyncReadExt;

#[derive(Default)]
struct Window {
    reported_at: Option<Instant>,
    observations: u64,
}

impl Window {
    fn admit(&mut self, now: Instant) -> Option<u64> {
        self.observations = self.observations.saturating_add(1);
        if self
            .reported_at
            .is_some_and(|reported| now.duration_since(reported) < Duration::from_secs(30))
        {
            return None;
        }
        self.reported_at = Some(now);
        Some(std::mem::take(&mut self.observations))
    }
}

static WINDOW: LazyLock<Mutex<Window>> = LazyLock::new(Mutex::default);

struct Report<'a> {
    state: &'a str,
    stop_succeeded: bool,
    populated: bool,
    frozen: Option<bool>,
    cgroup_available: bool,
    tasks: Option<u64>,
    observations: u64,
}

pub(super) fn frozen(events: &str) -> Option<bool> {
    events.lines().find_map(|line| match line {
        "frozen 0" => Some(false),
        "frozen 1" => Some(true),
        _ => None,
    })
}

fn active_state(state: &str) -> &'static str {
    match state {
        "active" => "active",
        "inactive" => "inactive",
        "failed" => "failed",
        "activating" => "activating",
        "deactivating" => "deactivating",
        "reloading" => "reloading",
        "maintenance" => "maintenance",
        _ => "unknown",
    }
}

async fn task_count(group: &Path) -> Option<u64> {
    let file = tokio::fs::File::open(group.join("pids.current"))
        .await
        .ok()?;
    let mut value = String::new();
    // The kernel counter is a u64 plus newline. Reject truncated/malformed input.
    file.take(32).read_to_string(&mut value).await.ok()?;
    if value.len() == 32 {
        return None;
    }
    value.trim().parse().ok()
}

pub(super) async fn record(
    state: &str,
    stop_succeeded: bool,
    populated: bool,
    frozen: Option<bool>,
    group: Option<&Path>,
) {
    let Some(observations) = WINDOW
        .lock()
        .ok()
        .and_then(|mut window| window.admit(Instant::now()))
    else {
        return;
    };
    // Diagnostic failure or delay never changes the already-refused fence.
    let tasks = match group {
        Some(group) => tokio::time::timeout(Duration::from_millis(100), task_count(group))
            .await
            .ok()
            .flatten(),
        None => None,
    };
    emit(&Report {
        state,
        stop_succeeded,
        populated,
        frozen,
        cgroup_available: group.is_some(),
        tasks,
        observations,
    });
}

fn emit(report: &Report<'_>) {
    tracing::warn!(
        target: "cairn_performance",
        parent: None,
        operation = "native_workload_fence",
        unconfirmed_observations = report.observations,
        active_state = active_state(report.state),
        stop_succeeded = report.stop_succeeded,
        cgroup_available = report.cgroup_available,
        populated = report.populated,
        frozen_available = report.frozen.is_some(),
        frozen = report.frozen.unwrap_or(false),
        remaining_tasks_available = report.tasks.is_some(),
        remaining_tasks = report.tasks.unwrap_or(0),
        "Native workload termination remains unconfirmed"
    );
}

pub(super) const UNCONFIRMED_STARTUP: &str = "Native workload startup was not confirmed.";

/// Each read is bounded alone, so a stuck one cannot hide the others.
const STARTUP_STATE_TIMEOUT: Duration = Duration::from_secs(2);
const STARTUP_READ_TIMEOUT: Duration = Duration::from_millis(500);

/// What a workload unit was doing when its startup was given up. Before systemd
/// executes the workload, the unit only builds its sandbox: CPU time and mounts
/// separate a slow sandbox from a unit that waits or a systemd that does not answer.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Startup {
    /// Whether systemd answered the request made once the startup was given up.
    answered: bool,
    state: Option<&'static str>,
    cpu_ms: Option<u64>,
    user_ms: Option<u64>,
    system_ms: Option<u64>,
    throttled_ms: Option<u64>,
    mounts: Option<usize>,
}

impl Startup {
    /// `seen` is the last state read earlier, for a systemd that does not answer now.
    pub(super) async fn observe(
        seen: Option<&'static str>,
        shown: impl Future<Output = Result<Option<String>>>,
        group: &Path,
        proc: &Path,
    ) -> Self {
        let shown = tokio::time::timeout(STARTUP_STATE_TIMEOUT, shown)
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
            .unwrap_or_default();
        let pid = match value(&shown, "MainPID=").and_then(process) {
            Some(pid) => Some(pid),
            None => member(group).await,
        };
        let mounts = match pid {
            Some(pid) => bounded_read(&proc.join(pid.to_string()).join("mountinfo")).await,
            None => None,
        };
        let usage = bounded_read(&group.join("cpu.stat")).await;
        // `cpu.stat` only counts throttling by the unit's own quota. The local file
        // also counts the quota of the slice that every attempt shares.
        let local = bounded_read(&group.join("cpu.stat.local")).await;
        let current = shown_state(&shown);

        Self {
            answered: current.is_some(),
            state: current.or(seen),
            cpu_ms: milliseconds(usage.as_deref(), "usage_usec "),
            user_ms: milliseconds(usage.as_deref(), "user_usec "),
            system_ms: milliseconds(usage.as_deref(), "system_usec "),
            throttled_ms: milliseconds(local.as_deref(), "throttled_usec "),
            mounts: mounts.map(|mounts| mounts.lines().count()),
        }
    }

    pub(super) fn message(&self) -> String {
        let state = match (self.state, self.answered) {
            (Some(state), true) => format!("The last state of its unit was {state}"),
            (Some(state), false) => {
                format!(
                    "systemd did not answer a last request. The last state of its unit was {state}"
                )
            }
            (None, _) => "systemd did not report the state of its unit".to_owned(),
        };
        let cpu = self.cpu_ms.map_or_else(String::new, |cpu| {
            format!(", after {}.{} s of CPU time", cpu / 1000, cpu % 1000 / 100)
        });
        format!("{UNCONFIRMED_STARTUP} {state}{cpu}.")
    }

    pub(super) fn emit(&self, attempt: &str) {
        tracing::warn!(
            parent: None,
            attempt,
            answered = self.answered,
            active_state = self.state.unwrap_or("unavailable"),
            cpu_ms = self.cpu_ms,
            user_ms = self.user_ms,
            system_ms = self.system_ms,
            throttled_ms = self.throttled_ms,
            mounts = self.mounts,
            "Native workload startup was not confirmed"
        );
    }
}

/// The state in what `systemctl show` printed, whose lines follow no fixed order.
pub(super) fn shown_state(shown: &str) -> Option<&'static str> {
    value(shown, "ActiveState=").map(active_state)
}

fn value<'a>(lines: &'a str, prefix: &str) -> Option<&'a str> {
    lines.lines().find_map(|line| line.strip_prefix(prefix))
}

fn process(pid: &str) -> Option<u32> {
    pid.parse().ok().filter(|pid| *pid != 0)
}

/// A process of the unit without asking systemd. An administrator's unit keeps
/// its processes in the subgroup that systemd delegates to it.
async fn member(group: &Path) -> Option<u32> {
    for group in [group.to_owned(), group.join("runner")] {
        let members = bounded_read(&group.join("cgroup.procs")).await;
        if let Some(pid) = members
            .as_deref()
            .and_then(|pids| pids.lines().find_map(process))
        {
            return Some(pid);
        }
    }
    None
}

fn milliseconds(statistics: Option<&str>, prefix: &str) -> Option<u64> {
    Some(value(statistics?, prefix)?.parse::<u64>().ok()? / 1000)
}

async fn bounded_read(path: &Path) -> Option<String> {
    tokio::time::timeout(STARTUP_READ_TIMEOUT, tokio::fs::read_to_string(path))
        .await
        .ok()?
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_capture::Capture;

    #[test]
    fn emitted_report_excludes_private_parent_span_and_unknown_state() {
        let output = Capture::default();
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_writer(output.clone())
            .finish();
        let private = "synthetic-private-unit-command-and-identifier";
        tracing::dispatcher::with_default(&tracing::Dispatch::new(subscriber), || {
            let span = tracing::info_span!("workload", command = private);
            let _entered = span.enter();
            emit(&Report {
                state: private,
                stop_succeeded: true,
                populated: true,
                frozen: None,
                cgroup_available: true,
                tasks: None,
                observations: 1,
            });
        });
        let text = output.text();
        assert!(!text.contains(private));
        assert!(!text.contains("workload{"));
        assert!(text.contains("native_workload_fence"));
        assert!(text.contains("active_state=\"unknown\""));
        assert!(text.contains("remaining_tasks_available=false"));
        assert!(text.contains("frozen_available=false"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_startup_observation_does_not_wait_for_a_silent_systemd() {
        let group = tempfile::tempdir().unwrap();
        let started = tokio::time::Instant::now();
        let pending = std::future::pending();
        let startup =
            Startup::observe(Some("activating"), pending, group.path(), Path::new("/")).await;
        assert!(started.elapsed() <= STARTUP_STATE_TIMEOUT + 5 * STARTUP_READ_TIMEOUT);
        let expected = Startup {
            state: Some("activating"),
            ..Startup::default()
        };
        assert_eq!(startup, expected);
    }

    #[test]
    fn repeated_refusals_share_a_bounded_node_report_window() {
        let mut window = Window::default();
        let now = Instant::now();
        assert_eq!(window.admit(now), Some(1));
        assert_eq!(window.admit(now + Duration::from_secs(1)), None);
        assert_eq!(window.admit(now + Duration::from_secs(29)), None);
        assert_eq!(window.admit(now + Duration::from_secs(30)), Some(3));
    }

    #[tokio::test]
    async fn missing_and_invalid_task_counters_are_not_reported_as_empty() {
        let directory = tempfile::tempdir().unwrap();
        assert_eq!(task_count(directory.path()).await, None);
        for (value, expected) in [("7\n", Some(7)), ("0\n", Some(0)), ("max\n", None)] {
            tokio::fs::write(directory.path().join("pids.current"), value)
                .await
                .unwrap();
            assert_eq!(task_count(directory.path()).await, expected);
        }
        tokio::fs::write(directory.path().join("pids.current"), "1".repeat(4096))
            .await
            .unwrap();
        assert_eq!(task_count(directory.path()).await, None);
    }

    #[test]
    fn diagnostics_keep_unknown_states_distinct_without_retaining_raw_values() {
        assert_eq!(frozen("populated 1\nfrozen 0\n"), Some(false));
        assert_eq!(frozen("populated 1\nfrozen 1\n"), Some(true));
        assert_eq!(frozen("populated 1\nfrozen private-value\n"), None);
        assert_eq!(active_state("failed"), "failed");
        assert_eq!(active_state("private-value"), "unknown");
    }
}
