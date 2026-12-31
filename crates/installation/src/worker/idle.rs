//! A finished native turn can leave its environment ready for the next message
//! of the same conversation (ADR-0105). The environment keeps its original
//! owner, slot and deadline. It runs no engine and holds no account or MCP
//! token, and gives way as soon as anything else needs its place.
use super::{
    Worker,
    checkpoint::{HeldEnvironment, NativeResume, RunCheckpoint},
};
use crate::{
    config::now,
    error::{Error, Result},
    plugins::run_credentials::RunCredentials,
    provider::Provider,
    run_status::RunStatus,
    service::Service,
    store::Db,
    validation::text,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    sync::Mutex,
    time::Duration,
};
use tokio::{sync::Notify, time::Instant};
use tokio_util::sync::CancellationToken;

const WINDOW_VARIABLE: &str = "CAIRN_ENVIRONMENT_IDLE_SECONDS";
const DEFAULT_WINDOW_SECONDS: u64 = 120;
const MAX_WINDOW_SECONDS: u64 = 300;
const ACTIVITY_REFUSAL_GRACE: Duration = Duration::from_secs(30);
/// A reused environment keeps its first deadline. Below this remainder the next
/// turn starts a new environment, so reuse never costs a turn over an hour of it.
const MINIMUM_LIFETIME_MS: i64 = crate::microvm::plan::MAX_ENVIRONMENT_MS - 60 * 60_000;
/// The owner reads the local store every second. It asks the node less often.
const OBSERVE_INTERVAL: Duration = Duration::from_secs(5);
/// Covers the environment close and the ordinary fence that follows it.
const RELEASE_TIMEOUT: Duration = Duration::from_secs(15);

/// Each turn starts a new engine with these values, so they can change freely.
const PER_TURN_AGENT_FIELDS: [&str; 8] = [
    "model",
    "reasoning",
    "speed",
    "name",
    "description",
    "avatar",
    "revision",
    "codingAgentDefaults",
];

/// Rights and placement chosen for the conversation outside its agent snapshot.
const EXECUTION_FIELDS: [&str; 13] = [
    "nativePrincipals",
    "nativeAuthorityNodes",
    "nativeParentChatId",
    "nativeParentAccess",
    "nativePluginGrants",
    "nativeProvenanceUnknown",
    "nativeModeInterruption",
    "pinnedNodeId",
    "preferredNodeId",
    "targetNodeId",
    "requiredTags",
    "environmentAdmissionRevision",
    "environmentExpired",
];

pub(super) fn window(value: std::result::Result<String, std::env::VarError>) -> Result<Duration> {
    let seconds = match value {
        Ok(value) => value
            .parse::<u64>()
            .ok()
            .filter(|seconds| *seconds <= MAX_WINDOW_SECONDS)
            .ok_or_else(|| {
                Error::bad(format!(
                    "{WINDOW_VARIABLE} must be between 0 and {MAX_WINDOW_SECONDS}."
                ))
            })?,
        Err(std::env::VarError::NotPresent) => DEFAULT_WINDOW_SECONDS,
        Err(_) => return Err(Error::bad("Invalid environment idle configuration.")),
    };
    Ok(Duration::from_secs(seconds))
}

/// What other tasks can tell the owner of a held environment.
#[derive(Default)]
pub(super) struct Hold {
    pub(super) wake: Notify,
    pub(super) release: CancellationToken,
    /// Set only while the environment is idle.
    idle_node: Mutex<Option<String>>,
}

impl Hold {
    pub(super) fn set_idle(&self, node: Option<String>) {
        *self.idle_node.lock().unwrap() = node;
    }

    fn is_idle(&self) -> bool {
        self.idle_node.lock().unwrap().is_some()
    }

    fn is_idle_on(&self, nodes: &[String]) -> bool {
        self.idle_node
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|node| nodes.contains(node))
    }
}

/// One idle period of a held environment.
pub(super) struct Idle {
    identity: Value,
    started: Instant,
    until: Instant,
    observe_at: Instant,
    /// Why the owner closes the environment, for its performance record.
    pub(super) outcome: &'static str,
}

/// How an idle environment answers a queued turn.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Answer {
    Ready,
    /// Something started in it after the turn. It is an ordinary hold again.
    Working,
    Refused,
}

/// What the owner of an idle environment does next.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Rest {
    Wait,
    /// Run the ordinary checks: the conversation changed or the node is due a read.
    Look,
    Release(&'static str),
}

impl Idle {
    pub(super) fn new(identity: Value, window: Duration) -> Self {
        let started = Instant::now();
        Self {
            identity,
            started,
            until: started + window,
            observe_at: started + OBSERVE_INTERVAL,
            outcome: "closed",
        }
    }

    /// Decide after a wake or a timer. A queued message takes precedence over
    /// the end of the window.
    pub(super) async fn check(
        &mut self,
        s: &Service,
        id: &str,
        held: &HeldEnvironment,
        supplied: RunCredentials,
    ) -> Result<Rest> {
        let run_id = id.to_owned();
        let expected = held.clone();
        let (queued, eligible) = s
            .store
            .read(move |db| {
                let queued = db
                    .run_state(&run_id)?
                    .is_none_or(|run| run.status != RunStatus::Succeeded);
                Ok((
                    queued,
                    // Its credential files stay readable there until it closes.
                    !queued
                        && eligible(db, &run_id, &expected)?.is_some()
                        && supplied.still_granted(db)?,
                ))
            })
            .await?;
        if queued {
            return Ok(Rest::Look);
        }
        if !eligible {
            return Ok(Rest::Release("yielded"));
        }
        let at = Instant::now();
        if at >= self.until {
            return Ok(Rest::Release("expired"));
        }
        if at >= self.observe_at {
            self.observe_at = at + OBSERVE_INTERVAL;
            return Ok(Rest::Look);
        }
        Ok(Rest::Wait)
    }

    pub(super) fn record(&self, id: &str) {
        tracing::info!(
            target: "cairn_performance",
            operation = "environment_idle",
            id = crate::performance::identity(id),
            phase = "idle",
            event = "completed",
            outcome = self.outcome,
            total_ms = self.started.elapsed().as_millis() as u64
        );
    }

    /// Whether the queued turn could run in this environment as it was built.
    pub(super) async fn accepts(
        &self,
        s: &Service,
        id: &str,
        held: &HeldEnvironment,
    ) -> Result<bool> {
        let (id, attempt) = (id.to_owned(), held.attempt.clone());
        let expected = self.identity.clone();
        s.store
            .read(move |db| {
                let Some(run) = db.run(&id)? else {
                    return Ok(false);
                };
                Ok(identity(&run) == expected
                    && !retiring(db, &id)?
                    && unchanged_node(db, &attempt)?.is_some())
            })
            .await
    }
}

/// Everything the environment was built with, apart from the task and the
/// fields each turn sets again. An unknown new snapshot field therefore ends
/// reuse. A new right stored outside the snapshot belongs in `EXECUTION_FIELDS`.
pub(super) fn identity(run: &Value) -> Value {
    let mut snapshot = run["snapshot"].clone();
    if let Some(fields) = snapshot.as_object_mut() {
        fields.remove("task");
    }
    if let Some(agent) = snapshot["agent"].as_object_mut() {
        for field in PER_TURN_AGENT_FIELDS {
            agent.remove(field);
        }
    }
    let execution = EXECUTION_FIELDS
        .iter()
        .map(|field| ((*field).to_owned(), run[*field].clone()))
        .collect::<serde_json::Map<_, _>>();
    json!({ "snapshot": snapshot, "execution": execution })
}

/// Return the node ID and run if the finished turn can keep this environment.
/// The owner repeats these local checks while the environment rests.
fn eligible(db: &Db<'_>, id: &str, held: &HeldEnvironment) -> Result<Option<(String, Value)>> {
    let (Some(run), Some(saved), Some(chat)) = (
        db.run(id)?,
        RunCheckpoint::load_in(db, id)?,
        db.conversation(id)?,
    ) else {
        return Ok(None);
    };
    let finished = RunStatus::of(&run) == Some(RunStatus::Succeeded)
        && run["cancelRequestedAt"].is_null()
        && run["sessionId"].is_string()
        && matches!(Provider::of_run(&run)?, Provider::Claude | Provider::Codex)
        && saved.completed()
        && saved.native_execution(&run);
    // A time limit covers one turn. It cannot be renewed in the same environment.
    let renewable = crate::run_limits::budget_ms(&run["snapshot"]["agent"]).is_none()
        && held.expires_at.saturating_sub(now()) >= MINIMUM_LIFETIME_MS;
    // A pause, a wait or a parent task decides itself when work continues.
    let conversational = chat.lifecycle == cairn_contracts::ConversationLifecycle::Active
        && !chat.paused
        && chat.wakeup.is_none()
        && chat.requested_by.is_none()
        && !chat.environment_expired;
    if !finished
        || !renewable
        || !conversational
        || !owns(&saved, held)
        || super::held::control_failure_reported(db, id)?
        || retiring(db, id)?
    {
        return Ok(None);
    }
    let Some(node) = unchanged_node(db, &held.attempt)? else {
        return Ok(None);
    };
    if !crate::nodes::placement::has_spare_slot(db, &node)? {
        return Ok(None);
    }
    Ok(Some((text(&node, "id").to_owned(), run)))
}

/// Another operation already waits for this environment to be gone.
fn retiring(db: &Db<'_>, id: &str) -> Result<bool> {
    Ok(crate::environment_expiration::pending(db, id)? || db.kv("deployment-lease")?.is_some())
}

fn owns(saved: &RunCheckpoint, held: &HeldEnvironment) -> bool {
    saved.runner_id() == Some(held.attempt.as_str())
        && saved.closing_held_generation.is_none()
        && saved.held_environment.as_ref().is_some_and(|current| {
            current.attempt == held.attempt && current.generation == held.generation
        })
}

/// The node, while it offers what this environment was admitted with.
fn unchanged_node(db: &Db<'_>, attempt: &str) -> Result<Option<Value>> {
    let Some(attempt) = db.attempt(attempt)?.filter(|attempt| !attempt.released) else {
        return Ok(None);
    };
    let Some(node) = db.node_boundary(&attempt.node_id)? else {
        return Ok(None);
    };
    let unchanged = node["runtimeId"] == attempt.runtime_id.as_str()
        && crate::nodes::native_mode::applied(&node)
        && crate::nodes::native_mode::requested(&node)
            == serde_json::to_value(&attempt.native_mode)?;
    Ok((unchanged && crate::nodes::placement::unrestricted(db, &node)?).then_some(node))
}

pub(crate) fn marker(run: &str) -> String {
    format!("idle-environment:{run}")
}

/// Record that nothing but the environment itself remains of this turn.
pub(super) fn begin(
    db: &Db<'_>,
    id: &str,
    held: &HeldEnvironment,
    built: &Value,
) -> Result<Option<String>> {
    let Some((node, run)) = eligible(db, id, held)? else {
        return Ok(None);
    };
    // A turn held for background work can have brought other settings.
    if identity(&run) != *built {
        return Ok(None);
    }
    mark(db, id, &held.attempt)?;
    Ok(Some(node))
}

fn mark(db: &Db<'_>, id: &str, attempt: &str) -> Result<()> {
    db.set(&marker(id), &json!({ "attempt": attempt }), None)
}

pub(super) fn end(db: &Db<'_>, id: &str) -> Result<()> {
    db.delete(&marker(id))
}

/// The environment is no longer idle, but its marker names the message it took.
/// Its failure to start is then one of an ordinary start, also after a restart.
pub(super) fn hand_over(db: &Db<'_>, id: &str, message: &str) -> Result<()> {
    db.set(&marker(id), &json!({ "message": message }), None)
}

/// Whether the current message of `run` took an idle environment.
pub(super) fn took(db: &Db<'_>, id: &str, run: &Value) -> Result<bool> {
    let Some(message) = run["chatExecution"]["messageId"].as_str() else {
        return Ok(false);
    };
    Ok(db
        .kv(&marker(id))?
        .is_some_and(|marker| marker["message"] == message))
}

/// The turn is over and only its idle environment remains to be closed. There
/// is nothing to stop, and losing that environment loses no work. The marker
/// outlives the hold: a manager can restart after its deadline.
pub(crate) fn resting(db: &Db<'_>, id: &str, saved: &RunCheckpoint) -> Result<bool> {
    saved
        .runner_id()
        .map_or(Ok(false), |attempt| rests_in(db, id, attempt))
}

/// Whether `attempt` is the idle environment of a finished turn of `run`, also
/// while the next message waits for it to close.
pub(crate) fn rests_in(db: &Db<'_>, id: &str, attempt: &str) -> Result<bool> {
    Ok(db
        .kv(&marker(id))?
        .is_some_and(|marker| marker["attempt"] == attempt))
}

/// A finished turn whose idle environment can close without interrupting anything.
pub(crate) fn only_environment_remains(db: &Db<'_>, id: &str) -> Result<bool> {
    if db
        .run_state(id)?
        .is_none_or(|run| run.status != RunStatus::Succeeded)
    {
        return Ok(false);
    }
    RunCheckpoint::load_in(db, id)?.map_or(Ok(false), |saved| resting(db, id, &saved))
}

/// Whether the environment to be cleaned up belongs to a finished turn whose next
/// message has not started. That message waits for its files, as a new one would.
pub(crate) fn precedes_queued_message(
    db: &Db<'_>,
    id: &str,
    saved: &RunCheckpoint,
) -> Result<bool> {
    Ok(saved.turn_pending == Some(true)
        && db.run_state(id)?.is_some_and(|run| {
            run.status == RunStatus::Queued && run.cancel_requested_at.is_none()
        })
        && resting(db, id, saved)?)
}

/// Leave an accepted message queued for an ordinary start. Its idle environment
/// closes first, and the engine never received the message.
pub(super) fn return_to_queue(db: &Db<'_>, id: &str, saved: &mut RunCheckpoint) -> Result<()> {
    let run = crate::error::required(db.run(id)?, "Run not found")?;
    if !matches!(
        RunStatus::of(&run),
        Some(RunStatus::Queued | RunStatus::Running)
    ) || saved.turn_pending != Some(true)
        || matches!(saved.native_resume, Some(NativeResume::Dispatched { .. }))
    {
        return Ok(());
    }
    saved.native_resume = None;
    saved.native_resume_quota_required = None;
    db.change_run(
        id,
        crate::runs::RunChanges {
            status: Some(RunStatus::Queued),
            // The old environment still has to be fenced, also after a restart.
            recovery_pending: Some(true),
            finished_at: Some(None),
            ..Default::default()
        },
    )?;
    Ok(())
}

/// Undo the handover of a message to an idle environment, unless an engine may
/// have received it. The marker returns, so the fence waits for its files.
pub(super) fn return_unsent(db: &Db<'_>, id: &str, saved: &mut RunCheckpoint) -> Result<bool> {
    let run = crate::error::required(db.run(id)?, "Run not found")?;
    if RunStatus::of(&run) != Some(RunStatus::Running) || !unsent(&run, saved) {
        return Ok(false);
    }
    let Some(held) = saved.held_environment.take() else {
        return Ok(false);
    };
    mark(db, id, &held.attempt)?;
    return_to_queue(db, id, saved)?;
    Ok(true)
}

/// Whether the current message of `run` was never sent to the held environment.
fn unsent(run: &Value, saved: &RunCheckpoint) -> bool {
    run["cancelRequestedAt"].is_null()
        && saved.turn_pending == Some(true)
        && !matches!(saved.native_resume, Some(NativeResume::Dispatched { .. }))
        && saved.launched_turn.as_deref() != run["chatExecution"]["messageId"].as_str()
        && saved
            .held_environment
            .as_ref()
            .is_some_and(|held| owns(saved, held))
}

/// The manager can stop between handing a message over and sending it. After a
/// restart, that message is where it was before it took the idle environment.
pub(super) fn undo_hand_over(
    db: &Db<'_>,
    id: &str,
    run: &Value,
    saved: &RunCheckpoint,
) -> Result<()> {
    if let Some(held) = &saved.held_environment
        && unsent(run, saved)
        && took(db, id, run)?
    {
        mark(db, id, &held.attempt)?;
    }
    Ok(())
}

/// A message that took an idle environment inherits no hold or deadline
/// unless native continuation still needs it.
pub(super) fn left_no_hold(saved: &RunCheckpoint) -> bool {
    saved.native_resume.is_none() && saved.native_history.is_none()
}

impl Worker {
    /// Read once at startup, so an invalid value stops the manager early.
    pub fn keep_environments_ready(&self) -> Result<()> {
        self.set_idle_window(window(std::env::var(WINDOW_VARIABLE))?);
        Ok(())
    }

    pub(super) fn set_idle_window(&self, window: Duration) {
        let _ = self.idle_window.set(window);
    }

    #[cfg(test)]
    pub(super) fn set_activity_refusal_grace(&self, grace: Duration) {
        let _ = self.activity_refusal_grace.set(grace);
    }

    /// How long a held environment without jobs may fail its Docker activity
    /// check before Cairn treats it as having no useful work left.
    pub(super) fn activity_refusal_grace(&self) -> Duration {
        self.activity_refusal_grace
            .get()
            .copied()
            .unwrap_or(ACTIVITY_REFUSAL_GRACE)
    }

    #[cfg(test)]
    pub(super) fn set_observation_retry_grace(&self, grace: Duration) {
        let _ = self.observation_retry_grace.set(grace);
    }

    /// How long a read of a held environment is repeated while its node cannot
    /// be reached.
    pub(super) fn observation_retry_grace(&self) -> Duration {
        self.observation_retry_grace
            .get()
            .copied()
            .unwrap_or(super::held::OBSERVATION_RETRY_GRACE)
    }

    /// Environments close with their turn until the manager enables this.
    pub(super) fn idle_window(&self) -> Duration {
        self.idle_window.get().copied().unwrap_or_default()
    }

    /// Tell the owner of a held environment that its conversation changed.
    pub(crate) async fn wake_held(&self, run: &str) {
        if let Some(hold) = self.held.lock().await.get(run) {
            hold.wake.notify_one();
        }
    }

    /// Give back the places idle environments use on `nodes`, which refused a
    /// start. Closing them elsewhere would not help that start.
    pub(crate) async fn release_idle_nodes(&self, nodes: &[String]) {
        for hold in self.held.lock().await.values() {
            if hold.is_idle_on(nodes) {
                hold.release.cancel();
            }
        }
    }

    /// The runs whose environment is idle now.
    pub(crate) async fn idle_runs(&self) -> HashSet<String> {
        self.held
            .lock()
            .await
            .iter()
            .filter(|(_, hold)| hold.is_idle())
            .map(|(run, _)| run.clone())
            .collect()
    }

    /// Close the idle environments on `node` and wait until their slots and disk
    /// allowances are free, for a start that would otherwise lose its node.
    pub(crate) async fn close_idle_on(&self, node: &str) {
        let node = [node.to_owned()];
        self.release_holds(|_, hold| hold.is_idle_on(&node)).await;
    }

    /// Close the idle environment of `run` before an operation that needs its
    /// worker gone. A live turn or background work is left alone.
    pub(crate) async fn release_idle(&self, run: &str) {
        self.release_holds(|held, _| held == run).await;
    }

    pub(crate) async fn release_all_idle(&self) {
        self.release_holds(|_, _| true).await;
    }

    /// Own an idle environment whose worker leaves `active` once `closed`
    /// finishes. The future starts when the environment is asked to close.
    #[cfg(test)]
    pub(crate) async fn hold_idle_fixture(
        self: &std::sync::Arc<Self>,
        run: &str,
        node: &str,
        closed: impl Future<Output = ()> + Send + 'static,
    ) {
        let hold = std::sync::Arc::new(Hold::default());
        hold.set_idle(Some(node.to_owned()));
        let release = hold.release.clone();
        self.held.lock().await.insert(run.to_owned(), hold);
        self.active
            .lock()
            .await
            .insert(run.to_owned(), CancellationToken::new());
        let (worker, run) = (self.clone(), run.to_owned());
        tokio::spawn(async move {
            release.cancelled().await;
            closed.await;
            let mut active = worker.active.lock().await;
            worker.owner_left(&mut active, &run).await;
        });
    }

    /// The owner of `run` finished. Runs with `active` locked: the next owner of
    /// that run must not be mistaken for the one whose environment had to close.
    pub(super) async fn owner_left(
        &self,
        active: &mut HashMap<String, CancellationToken>,
        run: &str,
    ) {
        active.remove(run);
        self.held.lock().await.remove(run);
        if let Some(left) = self.leaving.lock().await.remove(run) {
            left.cancel();
        }
    }

    /// Close the idle environments that `chosen` accepts and wait for their owners.
    async fn release_holds(&self, chosen: impl Fn(&str, &Hold) -> bool) {
        let chosen = |run: &str, hold: &Hold| hold.is_idle() && chosen(run, hold);
        // Admission can keep `active` for long. Without an idle environment
        // there is nothing to wait for.
        let held = self.held.lock().await;
        if !held.iter().any(|(run, hold)| chosen(run, hold)) {
            return;
        }
        drop(held);
        let closed = async {
            let mut closing = Vec::new();
            {
                let active = self.active.lock().await;
                let held = self.held.lock().await;
                let mut leaving = self.leaving.lock().await;
                for (run, hold) in held.iter() {
                    if !chosen(run, hold) {
                        continue;
                    }
                    hold.release.cancel();
                    if active.contains_key(run) {
                        let left = leaving.entry(run.clone()).or_default().clone();
                        closing.push((hold.clone(), left));
                    }
                }
            }
            for (hold, left) in closing {
                // A message can resume the environment first. Its turn is live work.
                while hold.is_idle() && !left.is_cancelled() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
        };
        let _ = tokio::time::timeout(RELEASE_TIMEOUT, closed).await;
    }
}

#[cfg(test)]
#[path = "idle_tests.rs"]
mod tests;
