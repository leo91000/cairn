//! Local structured timings. Identities are run/VM/transfer IDs, never paths or credentials.
use std::time::{Duration, Instant};

mod activity;
mod isolated;
pub mod native;
pub mod startup;

pub use activity::{Activity, heartbeat};
pub use isolated::{Delivery, try_record, try_record_detached};
pub use startup::{Startup, unix_ms};

#[cfg(any(test, feature = "test-support"))]
pub use isolated::flush;

/// A broken logging filter must not interrupt the work being observed.
pub fn enabled() -> bool {
    let result = std::panic::catch_unwind(
        || tracing::event_enabled!(target: "cairn_performance", tracing::Level::INFO),
    );
    #[cfg(any(test, feature = "test-support"))]
    let _ = ENABLED_OBSERVATION.try_with(|observed| {
        if observed.get().is_some() {
            observed.set(Some(Some(match &result {
                Ok(true) => EnabledOutcome::True,
                Ok(false) => EnabledOutcome::False,
                Err(_) => EnabledOutcome::Panicked,
            })));
        }
    });
    result.unwrap_or(false)
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy)]
pub enum EnabledOutcome {
    True,
    False,
    Panicked,
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static ENABLED_OBSERVATION: std::cell::Cell<Option<Option<EnabledOutcome>>> = const {
        std::cell::Cell::new(None)
    };
}

/// Inspect the existing gate once, without priming its shared callsite or
/// retaining subscriber metadata. Restore an enclosing observer on unwind.
#[cfg(any(test, feature = "test-support"))]
pub fn observed_enabled() -> (bool, bool, bool, Option<EnabledOutcome>) {
    struct Restore(Option<Option<EnabledOutcome>>);
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = ENABLED_OBSERVATION.try_with(|observed| observed.set(self.0));
        }
    }
    let previous = ENABLED_OBSERVATION
        .try_with(|observed| observed.replace(Some(None)))
        .unwrap_or_default();
    let _restore = Restore(previous);
    let static_info = tracing::Level::INFO <= tracing::level_filters::STATIC_MAX_LEVEL;
    let runtime_info = tracing::Level::INFO <= tracing::level_filters::LevelFilter::current();
    let enabled = enabled();
    let outcome = ENABLED_OBSERVATION
        .try_with(|observed| observed.get().flatten())
        .unwrap_or_default();
    (enabled, static_info, runtime_info, outcome)
}

/// The sole fieldless enabled-event callsite in this source file. Do not count
/// ordinary performance records or expose metadata in diagnostics.
#[cfg(any(test, feature = "test-support"))]
pub fn is_enabled_callsite(metadata: &tracing::Metadata<'_>) -> bool {
    metadata.target() == "cairn_performance"
        && *metadata.level() == tracing::Level::INFO
        && metadata.file() == Some(file!())
        && metadata.is_event()
        && metadata.fields().is_empty()
        && metadata
            .name()
            .starts_with(concat!("enabled ", file!(), ":"))
}

/// Aggregate stream waits without emitting a log for every archive chunk.
#[derive(Default)]
pub struct StreamMetrics {
    pub bytes: u64,
    pub chunks: u64,
    pub read: Duration,
    pub write: Duration,
}

impl StreamMetrics {
    pub fn record(&self, id: &str, side: &'static str) {
        tracing::info!(
            target: "cairn_performance",
            operation = "vm_archive_stream",
            id,
            side,
            bytes = self.bytes,
            chunks = self.chunks,
            read_ms = self.read.as_millis() as u64,
            write_ms = self.write.as_millis() as u64
        );
    }
}

/// Optional correlation fields from older plans may be absent. Never log arbitrary values.
pub fn identity(value: &str) -> &str {
    if uuid::Uuid::parse_str(value).is_ok() {
        value
    } else {
        "unknown"
    }
}

/// Observes slow awaits without timeouts, cancellation, or another database write.
/// The enclosing tracing span supplies run/attempt correlation.
pub async fn wait<T>(phase: &'static str, future: impl std::future::Future<Output = T>) -> T {
    let started = tokio::time::Instant::now();
    let mut heartbeat = heartbeat();
    tokio::pin!(future);
    let result = loop {
        tokio::select! {
            result = &mut future => break result,
            _ = heartbeat.tick() => {
                tracing::info!(target: "cairn_performance", operation = "agent_wait", phase, event = "waiting", elapsed_ms = started.elapsed().as_millis() as u64);
            }
        }
    };
    let elapsed_ms = started.elapsed().as_millis() as u64;
    if elapsed_ms >= 100 {
        tracing::info!(target: "cairn_performance", operation = "agent_wait", phase, event = "completed", elapsed_ms);
    }
    result
}

/// Consecutive phases of one operation, for an observer that reports them once.
/// A repeated phase accumulates, so the report stays bounded by the source code.
pub struct Phases {
    started: Instant,
    phase: &'static str,
    phase_started: Instant,
    completed: Vec<(&'static str, Duration)>,
}

impl Phases {
    pub fn new(phase: &'static str) -> Self {
        let now = Instant::now();
        Self {
            started: now,
            phase,
            phase_started: now,
            completed: Vec::new(),
        }
    }

    pub fn next(&mut self, phase: &'static str) {
        let now = Instant::now();
        let elapsed = now - self.phase_started;
        match self
            .completed
            .iter_mut()
            .find(|(name, _)| *name == self.phase)
        {
            Some((_, total)) => *total += elapsed,
            None => self.completed.push((self.phase, elapsed)),
        }
        self.phase = phase;
        self.phase_started = now;
    }

    pub fn elapsed(&self) -> Duration {
        self.started.elapsed()
    }

    /// The phase in progress; after an interruption, where the time went last.
    pub fn current(&self) -> (&'static str, Duration) {
        (self.phase, self.phase_started.elapsed())
    }

    pub fn completed_ms(&self) -> Vec<(&'static str, u64)> {
        self.completed
            .iter()
            .map(|(name, elapsed)| (*name, elapsed.as_millis() as u64))
            .collect()
    }
}

/// Times one operation and its phases; dropping it unfinished records `incomplete`.
pub struct Operation {
    operation: &'static str,
    id: String,
    phase: &'static str,
    started: Instant,
    phase_started: Instant,
    finished: bool,
}

impl Operation {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn new(operation: &'static str, id: &str, phase: &'static str) -> Self {
        let now = Instant::now();
        tracing::info!(target: "cairn_performance", operation, id, phase, event = "started");
        Self {
            operation,
            id: id.to_owned(),
            phase,
            started: now,
            phase_started: now,
            finished: false,
        }
    }

    /// Closes the current phase and starts `phase`.
    pub fn next(&mut self, phase: &'static str) {
        self.record("phase_completed");
        self.phase = phase;
        self.phase_started = Instant::now();
        tracing::info!(
            target: "cairn_performance",
            operation = self.operation,
            id = self.id,
            phase,
            event = "started"
        );
    }

    pub fn finish(mut self) {
        self.record("completed");
        self.finished = true;
    }

    fn record(&self, event: &'static str) {
        let phase_ms = self.phase_started.elapsed().as_millis() as u64;
        let total_ms = self.started.elapsed().as_millis() as u64;
        tracing::info!(
            target: "cairn_performance",
            operation = self.operation,
            id = self.id,
            phase = self.phase,
            event,
            phase_ms,
            total_ms
        );
    }
}

impl Drop for Operation {
    fn drop(&mut self) {
        if !self.finished {
            self.record("incomplete");
        }
    }
}

#[cfg(test)]
mod test_support {
    use serde_json::Value;
    use std::{
        io::Write,
        sync::{Arc, Mutex},
    };

    pub(super) const RUN: &str = "11111111-1111-4111-8111-111111111111";
    pub(super) const ATTEMPT: &str = "22222222-2222-4222-8222-222222222222";

    #[derive(Clone, Default)]
    pub(super) struct Logs(Arc<Mutex<Vec<u8>>>);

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
        pub(super) fn capture(&self) -> tracing::subscriber::DefaultGuard {
            let writer = self.clone();
            let subscriber = tracing_subscriber::fmt()
                .json()
                .without_time()
                .with_writer(move || writer.clone())
                .finish();
            tracing::subscriber::set_default(subscriber)
        }

        pub(super) fn contains(&self, text: &str) -> bool {
            String::from_utf8_lossy(&self.0.lock().unwrap()).contains(text)
        }

        pub(super) fn events(&self) -> Vec<Value> {
            let bytes = self.0.lock().unwrap();
            String::from_utf8_lossy(&bytes)
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap()["fields"].clone())
                .collect()
        }
    }
}
