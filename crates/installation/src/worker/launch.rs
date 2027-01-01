use super::{
    Admission,
    checkpoint::{
        Checkpoint, HeldEnvironment, NativeResume, PREPARED_BEFORE_PLACEMENT, RetainedCompletion,
        RunCheckpoint, antigravity_execution_id,
    },
    held::{
        HELD_DEADLINE_CODE, OBSERVATION_HANDED_OFF, OBSERVATION_STOPPED, ObservationRequest,
        ObservationRetry,
    },
    idle::{self, Answer, Hold, Idle, Rest},
    output,
};
use crate::{
    accounts::{
        Lease, broker,
        output_redactions::{History, Observation},
    },
    chats::fallback::Outcome,
    config::now,
    error::{Error, Result},
    execution,
    nodes::{self, placement},
    performance::{Activity, Operation},
    process::Environment,
    provider::Provider,
    recovery, run_output,
    run_status::RunStatus,
    service::{Service, covers, policy},
    skills::{atomic_write, private_dir},
    storage::policy::Policy,
    supervisor::Supervised,
    validation::text,
};
use cairn_contracts::EventKind;
use futures_util::future::BoxFuture;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::mpsc;
use tokio_util::{sync::CancellationToken, task::AbortOnDropHandle};
use tracing::Instrument;

/// Exit code reported for processes the worker had to stop.
const STOPPED: i32 = 143;
const SUMMARY_LIMIT: usize = 100_000;
const DOCKER_UNANSWERED: &str = "Docker in this environment could not report its containers, so Cairn closed the environment and its containers.";
const NODE_UNANSWERED: &str = "Cairn lost contact with this environment after the turn had finished, so it is closing the environment and any containers left in it.";

#[cfg(test)]
#[path = "launch_stream_tests.rs"]
mod stream_tests;

/// Boxes a large future outside its caller's frame. A debug build constructs the
/// future on the stack first, and a caller that did it would keep that space
/// while the future runs: nested turns would then exhaust a worker's stack.
fn boxed<'f, F>(build: impl FnOnce() -> F) -> BoxFuture<'f, F::Output>
where
    F: Future + Send + 'f,
{
    Box::pin(build())
}

/// Runs `run` until it finishes, retrying on another account when usage runs out.
pub(super) async fn execute(
    s: &Arc<Service>,
    run: &mut Value,
    admission: &mut Admission,
    cancel: &CancellationToken,
    checkpoint: &Checkpoint,
    existing: bool,
    sensitive: &History,
) -> Result<()> {
    let span = tracing::info_span!(target: "cairn_performance", "agent_execution", run_id = text(run, "chatId"));
    Box::pin(execute_inner(
        s, run, admission, cancel, checkpoint, existing, sensitive,
    ))
    .instrument(span)
    .await
}

async fn execute_inner(
    s: &Arc<Service>,
    run: &mut Value,
    admission: &mut Admission,
    cancel: &CancellationToken,
    checkpoint: &Checkpoint,
    existing: bool,
    sensitive: &History,
) -> Result<()> {
    let id = text(run, "chatId").to_owned();
    if !run["environmentExpiredAt"].is_null() {
        crate::conversation_deletion::retired::mark_manager_namespace(s, &id).await?;
    }
    let mut timing = Operation::new("agent_prepare", &id, "mark_running");
    let mut execution = Execution {
        s,
        provider: Provider::of_run(run)?,
        directory: s.config.data_dir.join("runs").join(&id),
        id,
        admission_revision: run["environmentAdmissionRevision"].clone(),
        run,
        account: &mut admission.account,
        preparation: admission.preparation.take(),
        cancel,
        checkpoint,
        sensitive,
        observation: None,
        attempt_id: String::new(),
        reservation: None,
        retained: false,
        construction: None,
        turn: String::new(),
        #[cfg(test)]
        output_probe: None,
    };
    let result = async {
        execution.mark_running().await?;
        timing.next("access");
        let workspace = execution.prepare_workspace(existing, &mut timing).await?;
        timing.next("session_lookup");
        let resume = execution.resume_session(&workspace).await?;
        timing.finish();
        boxed(|| execution.run_turns(workspace, resume, ResumeWindow::default())).await
    }
    .await;
    execution.release_reservation().await?;
    result
}

/// A controller may have accepted a first attempt before its engine created a
/// session. Prefer any recoverable session; only that controlled native restart
/// can start afresh when none was recorded. Ordinary and VM recovery stay strict.
async fn saved_session(
    s: &Service,
    run: &Value,
    home: &Path,
    cwd: &Path,
    allow_fresh_native_session: bool,
) -> Result<Option<String>> {
    match recovery::session(s, run, home, cwd).await {
        Ok(session) => Ok(Some(session)),
        Err(error)
            if error.status == 409
                && allow_fresh_native_session
                && crate::native::policy::native(&run["snapshot"]["agent"])
                && run["nativeModeInterruption"].is_string()
                && text(run, "sessionId").is_empty() =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
    }
}

struct Execution<'a> {
    s: &'a Arc<Service>,
    id: String,
    run: &'a mut Value,
    admission_revision: Value,
    account: &'a mut Option<Lease>,
    preparation: Option<tokio::sync::OwnedMutexGuard<()>>,
    cancel: &'a CancellationToken,
    checkpoint: &'a Checkpoint,
    sensitive: &'a History,
    observation: Option<Observation>,
    provider: Provider,
    directory: PathBuf,
    attempt_id: String,
    reservation: Option<(String, Value)>,
    retained: bool,
    /// The identity the current environment was built with. Held turns can
    /// change the conversation's settings without rebuilding it.
    construction: Option<Value>,
    turn: String,
    #[cfg(test)]
    output_probe: Option<stream_tests::OutputProbe>,
}

/// Prepared manager files and the authority under which they were created.
struct StagedWorkspace {
    prepared: Value,
    state_home: PathBuf,
    credentials: crate::plugins::run_credentials::RunCredentials,
    authorization: crate::plugins::run_credentials::Authorization,
}

/// The prepared execution environment shared by every launch attempt.
struct Workspace {
    prepared: Value,
    state_home: PathBuf,
    env: Environment,
    mcp: Value,
    authorization: crate::plugins::run_credentials::Authorization,
}

impl Workspace {
    fn isolated(&self) -> bool {
        self.prepared["isolated"] == true
    }

    fn cwd(&self) -> &Path {
        Path::new(text(&self.prepared, "cwd"))
    }

    fn output(&self) -> &str {
        text(&self.prepared, "output")
    }
}

#[derive(Clone)]
struct NativeTurn {
    runner: String,
    maintenance: tokio::sync::watch::Receiver<()>,
}

impl NativeTurn {
    fn draining(&self) -> bool {
        self.maintenance.has_changed().unwrap_or(true)
    }

    async fn register(s: &Service, runner: &str) -> Self {
        let (pause, maintenance) = tokio::sync::watch::channel(());
        let mut turns = s.worker.native_turns.lock().await;
        turns.retain(|_, turn| !turn.is_closed());
        turns.insert(runner.to_owned(), pause);
        Self {
            runner: runner.to_owned(),
            maintenance,
        }
    }
}

#[derive(Default)]
struct RelayControl {
    delivery: Option<tokio_util::task::task_tracker::TaskTrackerToken>,
    native: Option<NativeTurn>,
    retained_stop: Option<reqwest::RequestBuilder>,
}

#[derive(Default)]
struct Launch {
    delivery: Option<tokio_util::task::task_tracker::TaskTrackerToken>,
    native: Option<NativeTurn>,
    binary: String,
    args: Vec<String>,
    prompt: String,
    wait_input: Option<crate::chats::continuation::WaitInputAuthorization>,
}

#[derive(Default)]
struct Exit {
    // Successful completion still needs the controller receipt before
    // maintenance may retire this generation.
    native: Option<NativeTurn>,
    code: Option<i32>,
    timed_out: bool,
    exhausted: bool,
}

/// Last boundary crossed by this attempt. Only an unsubmitted turn can
/// restart preparation, and a published reservation first needs its fence.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LaunchPhase {
    Preparing,
    Admitted,
    Submitted,
}

/// One retained turn keeps the first node clock sample and the earliest
/// quota cutoff, even when a profile save invalidates its workspace plan.
#[derive(Default)]
struct ResumeWindow {
    // Keep the receiver through a discarded plan so maintenance cannot
    // fall between an invalidated preparation and the next attempt.
    native: Option<NativeTurn>,
    clock: Option<(nodes::disk_capacity::PoolStamp, tokio::time::Instant)>,
    quota_cutoff: Option<u64>,
    quota_deadline: Option<tokio::time::Instant>,
}

#[derive(Clone)]
struct NativeAdmission {
    runner: String,
    replacement: bool,
    recovery_deadline: Option<i64>,
}

#[derive(Default)]
struct RelayOptions {
    paid_retry: bool,
    manual_antigravity_resume: bool,
    replacing_account: bool,
}

enum Attempt {
    /// Authorization changed before the turn could reach a controller or provider.
    Reprepare,
    Finished,
    Held(Option<NativeTurn>),
    /// Usage ran out; continue the saved session, possibly on another account.
    Resume(String),
}

enum HeldTurn {
    Resume,
    Close,
    Expired,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RunnerPlan<'a> {
    id: &'a str,
    run_id: &'a str,
    resume_workspace: bool,
    args: &'a [String],
    cwd: &'a Value,
    project_root: &'a Value,
    prompt: String,
    imports: Vec<Value>,
    expires: Option<i64>,
    sandbox: Value,
    mcp_env: &'a Value,
    resources: &'a Value,
    node_lease_required: bool,
    native_mode: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    build_cache: Option<Value>,
    backend: &'a Value,
    runtime_id: &'a Value,
    storage: RunnerStorage<'a>,
    chat: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    wait_input_authorization: Option<&'a crate::chats::continuation::WaitInputAuthorization>,
    #[serde(skip_serializing_if = "Option::is_none")]
    requires_project_archives: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    full_native_seed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    archive_only: Option<bool>,
    turn_id: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    native_recovery_before_boot_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    native_recovery_boot_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    native_resume_quota_required: Option<bool>,
}

#[derive(Serialize)]
struct RunnerStorage<'a> {
    owner: &'a str,
    policy: Policy,
}

/// The managed manager seed is shared by both isolated backends. A saved
/// provisional descriptor follows the backend selected by durable admission.
fn bind_prepared_backend(prepared: &mut Value, run: &Value) {
    let backend = if crate::native::policy::native(&run["snapshot"]["agent"]) {
        "native"
    } else {
        "firecracker"
    };
    prepared["backend"] = backend.into();
    prepared
        .as_object_mut()
        .unwrap()
        .remove(PREPARED_BEFORE_PLACEMENT);
}

fn run_at_revision(db: &crate::store::Db<'_>, id: &str, revision: &Value) -> Result<Value> {
    let current = crate::error::required(db.run(id)?, "Run not found")?;
    crate::environment_expiration::require_admission_revision(&current, revision)?;
    Ok(current)
}

fn mcp_redactions(mcp: &Value) -> impl Iterator<Item = String> {
    mcp["redactions"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
}

fn copy_mcp_environment(mcp: &Value, env: &mut Environment) {
    for (key, value) in mcp["env"].as_object().unwrap() {
        env.insert(key.clone(), value.as_str().unwrap_or("").into());
    }
}

impl Execution<'_> {
    /// Bind a concrete backend atomically with admission. If the preferred
    /// native controller needs reclamation, prepare the manager files first
    /// so the expiry decision uses this authorized seed.
    async fn resolve_backend(&mut self, existing: bool) -> Result<Option<StagedWorkspace>> {
        let automatic = policy(&self.run["snapshot"]["agent"])["backend"] == "auto";
        let fresh_environment = self.run["environmentExpired"] == true;
        if !automatic && !fresh_environment {
            return Ok(None);
        }
        let rebuild_workspace = fresh_environment
            || self
                .checkpoint
                .read(|checkpoint| automatic && checkpoint.native_preparation_refused_at.is_some())
                .await;
        let runner = crate::config::id();
        let mut admission = self.run.clone();
        admission["environmentAdmissionRevision"] = self.admission_revision.clone();
        let (placement, mut staged) =
            match placement::reserve_before_preparation(self.s, &admission, &runner).await? {
                Some(placement) => (placement, None),
                None => {
                    if rebuild_workspace
                        && self
                            .checkpoint
                            .read(|checkpoint| {
                                checkpoint
                                    .prepared()
                                    .is_some_and(|p| p[PREPARED_BEFORE_PLACEMENT] != true)
                                    || checkpoint.generation.is_none()
                            })
                            .await
                    {
                        let revision = self.admission_revision.clone();
                        let id = self.id.clone();
                        self.checkpoint
                            .update_and_publish(
                                |checkpoint| {
                                    checkpoint.prepared = None;
                                    checkpoint.workspace_initialized = None;
                                    checkpoint.generation = Some(crate::config::id());
                                },
                                move |db| run_at_revision(db, &id, &revision).map(|_| ()),
                            )
                            .await?;
                    }
                    let staged = self.stage_workspace(existing, true).await?;
                    self.prepare_chat_inputs().await?;
                    let placement = placement::reserve_prepared(
                        self.s,
                        &admission,
                        &runner,
                        &self.directory,
                        &staged.prepared,
                        &staged.authorization,
                    )
                    .await?;
                    (placement, Some(staged))
                }
            };
        self.reservation = Some((runner.clone(), placement.clone()));
        *self.run = self.s.store.run(&self.id).await?;
        if !execution::uses_vm(self.run, &self.s.config) {
            // Development's shared process has no controller or retained node disk.
            // Keep the selected backend, but never give recovery a node to contact.
            placement::release(self.s, &runner).await?;
            self.reservation = None;
            if rebuild_workspace || staged.is_some() {
                let revision = self.admission_revision.clone();
                let id = self.id.clone();
                let generation = crate::config::id();
                self.checkpoint
                    .update_and_publish(
                        |checkpoint| {
                            checkpoint.prepared = None;
                            checkpoint.node_id = None;
                            checkpoint.runner_id = None;
                            checkpoint.runtime_id = None;
                            checkpoint.workspace_initialized = None;
                            checkpoint.generation = Some(generation);
                        },
                        move |db| run_at_revision(db, &id, &revision).map(|_| ()),
                    )
                    .await?;
            }
            return Ok(None);
        }
        let saved_runner = runner.clone();
        let state = self.s.store.run_state(&self.id).await?;
        let node = placement["nodeId"].as_str().map(str::to_owned);
        let runtime = placement["runtimeId"].clone();
        let id = self.id.clone();
        let revision = self.admission_revision.clone();
        let generation = crate::config::id();
        if let Some(staged) = staged.as_mut() {
            bind_prepared_backend(&mut staged.prepared, self.run);
        }
        let prepared = staged.as_ref().map(|staged| staged.prepared.clone());
        let publication = staged.as_ref().map(|staged| staged.authorization.clone());
        self.checkpoint
            .update_and_publish(
                |checkpoint| {
                    if let Some(prepared) = prepared {
                        checkpoint.prepared = Some(Some(prepared));
                    } else if rebuild_workspace {
                        checkpoint.prepared = None;
                        checkpoint.workspace_initialized = None;
                        checkpoint.generation = Some(generation);
                    }
                    checkpoint.bind_paid_admission(&saved_runner, &state);
                    checkpoint.turn_pending = None;
                    checkpoint.recovery_deadline_ms = None;
                    checkpoint.terminal_code = None;
                    checkpoint.provider_failed = None;
                    checkpoint.node_id = Some(node);
                    checkpoint.runtime_id = Some(Some(runtime));
                },
                move |db| {
                    let current = run_at_revision(db, &id, &revision)?;
                    if !current["cancelRequestedAt"].is_null() {
                        return Err(Error::conflict("Execution stopped before preparation."));
                    }
                    if let Some(authorization) = publication {
                        authorization.authorize_in(db)?;
                    }
                    Ok(())
                },
            )
            .await?;
        Ok(staged)
    }

    fn stopping(&self) -> bool {
        self.cancel.is_cancelled() || self.s.shutdown.is_cancelled()
    }

    async fn mark_running(&mut self) -> Result<()> {
        let s = self.s;
        // A queue or direct resume can win the race with failure settlement
        // and reuse the first message ID. Clear the old inbox before Running
        // permits any new steering, even after a crash. Automatic retries
        // retain their original claims and do not have a pending new turn.
        if self.run["sessionId"].is_null()
            && self
                .checkpoint
                .read(|saved| {
                    saved.turn_pending == Some(true)
                        && !saved.launched()
                        && saved.native_execution(self.run)
                })
                .await
        {
            let inbox = self.directory.join("chat-input/messages.json");
            match tokio::fs::remove_file(inbox).await {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }

        let account_name = match self.account.as_ref() {
            Some(account) => {
                serde_json::to_value(s.accounts.account(s, &account.account_id).await?.name)?
            }
            None => Value::Null,
        };
        // Recovery can return a node between scheduling and launch. The
        // earlier snapshot deliberately hid diskWait while the node was down.
        let current = s.store.run_state(&self.id).await?;
        let disk_wait = current
            .account_wait_reason
            .as_deref()
            .and_then(super::disk_wait);
        self.run["diskWait"] = serde_json::to_value(disk_wait)?;
        let mut patch = crate::runs::RunChanges {
            status: Some(RunStatus::Running),
            started_at: Some(Some(self.run["startedAt"].as_i64().unwrap_or_else(now))),
            finished_at: Some(None),
            // Preparing a workspace can still fail disk admission. The controller
            // confirms startup separately, after reservation and staging.
            account_wait_reason: self.run["diskWait"].is_null().then_some(None),
            account_required: Some(None),
            account_id: Some(
                self.account
                    .as_ref()
                    .map(|account| account.account_id.clone()),
            ),
            account_name: Some(account_name.as_str().map(str::to_owned)),
            // Each execution's adapter announces again whether it answers side questions.
            boundary: Some(json!({
                "sideQuestions": null,
                "sideQuestionsCompacting": null,
                "providerBackgroundTasks": null,
                "providerUnfinishedTools": null,
                "providerTurnTerminal": null,
                "sideQuestionsClosed": null,
            })),
            ..Default::default()
        };
        if let Some(mut retry) = current.retry {
            if self.provider != Provider::Antigravity || retry.cause.startup {
                retry.next_attempt_at = None;
            }
            patch.retry = Some(Some(retry));
        }
        let id = self.id.clone();
        let turn_message = self.run["chatExecution"]["messageId"].clone();
        let account_message = account_name
            .as_str()
            .map(|name| format!("Using {} account: {name}", self.provider.label()));
        self.checkpoint
            .update_and_publish(
                |state| {
                    state.paused_native_turn = None;
                    // Until a replacement binds, the checkpoint can still
                    // describe a settled controller refusal. Preserve its
                    // reporting marker through a restart during preparation.
                    if !state.native_recovery_capacity_refused() {
                        state.capacity_retry_at = None;
                    }
                    state.provider_failed = None;
                },
                move |db| {
                    db.change_run(&id, patch)?;
                    if let Some(message) = account_message {
                        db.event(&id, &EventKind::Status, &message, None)?;
                    }
                    // Marks where an attempt begins, for labels that last one attempt.
                    db.event(
                        &id,
                        &EventKind::Status,
                        "Preparing workspace",
                        Some(&json!({
                            "attempt": true,
                            "turnMessageId": turn_message,
                        })),
                    )
                },
            )
            .await?;
        private_dir(&self.directory).await
    }

    async fn release_reservation(&mut self) -> Result<()> {
        if let Some((runner, _)) = self.reservation.take() {
            // No controller received this attempt: ownership did not reach its
            // durable checkpoint, so preparation must release the reservation.
            let revision = self.admission_revision.clone();
            self.checkpoint
                .decide(move |saved, db| {
                    placement::release_before_publication(db, &runner, &revision, saved)
                })
                .await?;
        }
        Ok(())
    }

    /// Run the turn, then each turn its environment is held for.
    async fn run_turns(
        &mut self,
        mut workspace: Workspace,
        resume: Option<String>,
        mut window: ResumeWindow,
    ) -> Result<()> {
        let result = boxed(|| self.follow_turns(&mut workspace, resume, &mut window)).await;
        match result {
            Err(error) if self.checkpoint.took_idle() && self.return_unsent(&error).await? => {
                Ok(())
            }
            result => result,
        }
    }

    async fn follow_turns(
        &mut self,
        workspace: &mut Workspace,
        mut resume: Option<String>,
        window: &mut ResumeWindow,
    ) -> Result<()> {
        let mut log_total = 0;
        let mut replacing_account = false;
        loop {
            match boxed(|| {
                self.attempt(
                    workspace,
                    resume.as_deref(),
                    &mut log_total,
                    replacing_account,
                    window,
                )
            })
            .await?
            {
                Attempt::Reprepare => {
                    self.discard_preparation().await?;
                    if self.retained {
                        boxed(|| self.prepare_retained_workspace(workspace)).await?;
                    } else {
                        let mut retry = Operation::new("agent_prepare", &self.id, "access");
                        *workspace = boxed(|| self.prepare_workspace(true, &mut retry)).await?;
                        retry.finish();
                    }
                }
                Attempt::Finished => return Ok(()),
                Attempt::Held(native) => {
                    // One receiver follows the environment through idle,
                    // account selection, preparation and the next admission.
                    *window = ResumeWindow {
                        native,
                        ..ResumeWindow::default()
                    };
                    replacing_account = false;
                    self.checkpoint.set_took_idle(false);
                    if !boxed(|| self.wait_for_next_turn(workspace, window)).await? {
                        return Ok(());
                    }
                    resume = self.resume_session(workspace).await?;
                }
                Attempt::Resume(session) => {
                    replacing_account = true;
                    resume = Some(session);
                }
            }
        }
    }

    fn can_reprepare(&self, error: &Error) -> bool {
        error.stale_agent_revision && !self.stopping() && !self.checkpoint.expired()
    }

    async fn preparation_failure(&self, phase: LaunchPhase, error: Error) -> Result<Attempt> {
        if phase == LaunchPhase::Submitted || !self.can_reprepare(&error) {
            return Err(error);
        }

        if phase == LaunchPhase::Admitted {
            // A remote node may already have copied the old plan and credentials.
            // Reusing its attempt ID would reuse that preparation.
            let current = self.s.store.run(&self.id).await?;
            self.checkpoint.fence(self.s, &current).await?;
            let retired = self
                .checkpoint
                .decide(|saved, _| {
                    if saved.pending_native_cleanup().is_some()
                        || saved.finalization_failure_attempt.is_some()
                    {
                        return Err(Error::conflict(saved.finalization_error().unwrap_or(
                            "The previous workspace preparation could not be retired.",
                        )));
                    }

                    // This candidate was fenced before dispatch. Carry the original
                    // charge forward so a replacement can still prove a no-start.
                    if let Some(paid) = saved.pending_paid_admission.as_ref()
                        && saved.runner_id() == Some(paid.attempt.as_str())
                    {
                        if paid.controller {
                            saved.controller_recovery_reservation = Some(paid.attempt.clone());
                        }
                        if paid.provider_cause.is_some() {
                            saved.provider_retry_reservation = Some(paid.attempt.clone());
                        }
                    }
                    saved
                        .runner_id()
                        .map(str::to_owned)
                        .ok_or_else(|| Error::conflict("Missing retired preparation identity."))
                })
                .await?;
            // Final cleanup sees only the replacement's runner ID.
            crate::conversation_deletion::retired::erase_plans(self.s, &[retired]).await?;
        }
        Ok(Attempt::Reprepare)
    }

    async fn discard_preparation(&mut self) -> Result<()> {
        self.release_reservation().await?;
        self.s.mcps.revoke_run(self.s, &self.id).await?;

        let current = self.s.store.run(&self.id).await?;
        crate::environment_expiration::require_admission_revision(
            &current,
            &self.admission_revision,
        )?;
        if crate::waits::execution_id(&current) != crate::waits::execution_id(self.run)
            || !current["cancelRequestedAt"].is_null()
            || nodes::run_agent(&current) != nodes::run_agent(self.run)
        {
            return Err(Error::conflict(
                "Execution stopped or changed during preparation.",
            ));
        }
        *self.run = current;
        Ok(())
    }

    async fn prepare_workspace(
        &mut self,
        mut existing: bool,
        timing: &mut Operation,
    ) -> Result<Workspace> {
        loop {
            let result = async {
                self.refresh_access().await?;
                let staged = self.resolve_backend(existing).await?;
                timing.next("workspace");
                self.prepare(existing, staged).await
            }
            .await;
            let Err(error) = &result else { return result };
            if !self.can_reprepare(error) {
                return result;
            }

            self.discard_preparation().await?;
            timing.next("access");

            // Restore a published seed, or start a fresh workspace generation
            // if a fetch was interrupted before publication.
            existing = true;
        }
    }

    /// Refuses grants reduced since the run was queued. The run keeps the grants it
    /// was queued with, except node grants: placement follows the current ones,
    /// including whether execution needs a VM.
    async fn refresh_access(&mut self) -> Result<()> {
        let s = self.s;
        let (id, revision) = (self.id.clone(), self.admission_revision.clone());
        s.store
            .read(move |db| run_at_revision(db, &id, &revision).map(|_| ()))
            .await?;
        let current = s
            .agent_snapshot(text(&self.run["snapshot"]["agent"], "id"))
            .await?;
        nodes::require_node(&current)?;
        if !covers(&current, &self.run["snapshot"]["agent"]) {
            return Err(Error::conflict(crate::agent_grants::ACCESS_REDUCED));
        }
        let saved = self.checkpoint.snapshot().await;
        if let Some(observation) = super::held::Observation::capture(self.run, &saved) {
            crate::delegation::authorize_async_with(s, self.run, observation.authority()).await?;
        } else {
            crate::delegation::authorize_async(s, self.run).await?;
        }
        // A held owner runs beside the scheduler. Never write its stale
        // snapshot over a newly queued message, model or grant selection.
        let nodes = policy(&current)["nodes"].clone();
        self.run["snapshot"]["agent"]["access"]["nodes"] = nodes.clone();
        let revision = self.admission_revision.clone();
        let id = self.id.clone();
        let expected = crate::waits::execution_id(self.run).clone();
        s.store
            .transaction(move |db| {
                let mut latest = run_at_revision(db, &id, &revision)?;
                if *crate::waits::execution_id(&latest) != expected {
                    return Ok(());
                }
                latest["snapshot"]["agent"]["access"]["nodes"] = nodes;
                db.change_run(
                    &id,
                    crate::runs::RunChanges::snapshot(serde_json::from_value(
                        latest["snapshot"].clone(),
                    )?),
                )?;
                Ok(())
            })
            .await?;
        Ok(())
    }

    async fn prepare(
        &mut self,
        existing: bool,
        staged: Option<StagedWorkspace>,
    ) -> Result<Workspace> {
        let s = self.s;
        let mut timing = Operation::new("workspace_prepare", &self.id, "execution");
        let StagedWorkspace {
            prepared,
            credentials,
            authorization,
            state_home,
        } = match staged {
            Some(staged) => staged,
            None => self.stage_workspace(existing, false).await?,
        };
        // The live node grant may have changed since queuing. A shared
        // development workspace has no controller to acknowledge admission.
        let shared_start = prepared["isolated"] == false && self.run["diskWait"].is_object();
        let patch = crate::runs::RunChanges {
            account_wait_reason: shared_start.then_some(None),
            workspace: Some(serde_json::from_value(prepared["cwd"].clone())?),
            placement: Some(Box::new(crate::nodes::run_placement::PlacementChanges {
                execution_backend: Some(serde_json::from_value(serde_json::json!(
                    prepared["backend"]
                ))?),
                ..Default::default()
            })),
            boundary: Some(
                serde_json::json!({"workspaces": prepared["workspaces"],"isolated": prepared["isolated"]}),
            ),
            ..Default::default()
        };
        let revision = self.admission_revision.clone();
        let id = self.id.clone();
        s.store
            .transaction(move |db| {
                run_at_revision(db, &id, &revision)?;
                db.change_run(&id, patch)?;
                Ok(())
            })
            .await?;
        *self.run = s.store.run(&self.id).await?;
        timing.next("environment");
        let mut env = self
            .environment(prepared["isolated"] == true, &state_home)
            .await?;
        timing.next("mcp_configuration");
        let mcp = s.mcps.run_configuration(s, self.run).await?;
        self.sensitive.extend(mcp_redactions(&mcp));
        if let Some(account) = self.account.as_ref() {
            self.sensitive
                .extend(s.accounts.redactions(s, account).await?);
        }
        copy_mcp_environment(&mcp, &mut env);
        crate::delegation::authorize_async(s, self.run).await?;
        credentials.authorize(s).await?;
        authorization.recheck().await?;
        self.prepare_mcp_listings(&mcp);
        if !execution::uses_vm(self.run, &s.config) && self.run["environmentExpired"] == true {
            let id = self.id.clone();
            let revision = self.admission_revision.clone();
            self.checkpoint
                .update_and_publish(
                    |_| {},
                    move |db| {
                        let current = run_at_revision(db, &id, &revision)?;
                        if !current["cancelRequestedAt"].is_null() {
                            return Err(Error::conflict("Execution stopped before admission."));
                        }
                        db.update_run_placement(
                            &id,
                            nodes::run_placement::PlacementChanges {
                                node_id: Some(None),
                                target_node_id: Some(None),
                                ..Default::default()
                            },
                        )?;
                        db.update_run_boundary(&id, &json!({ "environmentExpired": false }))
                    },
                )
                .await?;
            *self.run = s.store.run(&self.id).await?;
        }
        timing.finish();
        Ok(Workspace {
            prepared,
            state_home,
            env,
            mcp,
            authorization,
        })
    }

    /// Prepares the workspace, or restores the one saved before a restart.
    async fn stage_workspace(
        &mut self,
        existing: bool,
        before_placement: bool,
    ) -> Result<StagedWorkspace> {
        let s = self.s;
        if existing && self.checkpoint.read(|c| c.prepared().is_none()).await {
            // A fresh generation keeps a half-prepared workspace from being reused.
            let generation = crate::config::id();
            self.checkpoint
                .update(|c| c.generation = Some(generation))
                .await?;
        }
        let saved = self.checkpoint.snapshot().await;
        let projects = crate::project_workspaces::catalog(self.run);
        let authority =
            crate::capabilities::plugin_packages::Authority::for_run(s, self.run).await?;
        let credentials = crate::plugins::run_credentials::for_execution_authorized(
            s,
            self.run,
            &projects,
            authority.clone(),
        )
        .await?;
        let authorization =
            crate::plugins::run_credentials::Authorization::new(s, authority, &credentials);
        let mut seed = execution::UnpublishedSeed::default();
        let prepared = match saved.prepared() {
            Some(prepared) => {
                let mut prepared = prepared.clone();
                if prepared[PREPARED_BEFORE_PLACEMENT] == true {
                    bind_prepared_backend(&mut prepared, self.run);
                }
                execution::restore_authorized(
                    self.run,
                    prepared,
                    &s.config,
                    &credentials,
                    &authorization,
                )
                .await?
            }
            None => {
                let account_home = self.account.as_ref().map(|a| a.home.as_path());
                let preparation_run =
                    crate::delegation::snapshot::preparation_run(&s.store, self.run).await?;
                match execution::prepare_authorized(
                    &preparation_run,
                    &s.config,
                    &credentials,
                    account_home,
                    saved.generation.as_deref(),
                    &authorization,
                    &mut seed,
                )
                .await
                {
                    Ok(prepared) => prepared,
                    Err(error) => {
                        if error.stale_agent_revision {
                            seed.discard(s, self.run).await?;
                        }
                        return Err(error);
                    }
                }
            }
        };
        let mut saved_prepared = prepared.clone();
        if before_placement {
            saved_prepared[PREPARED_BEFORE_PLACEMENT] = true.into();
        }
        let publication = authorization.clone();
        let id = self.id.clone();
        let revision = self.admission_revision.clone();
        if let Err(error) = self
            .checkpoint
            .update_and_publish(
                |c| c.prepared = Some(Some(saved_prepared)),
                move |db| {
                    run_at_revision(db, &id, &revision)?;
                    publication.authorize_in(db)
                },
            )
            .await
        {
            if error.stale_agent_revision {
                seed.discard(s, self.run).await?;
            }
            return Err(error);
        }
        // Plugin credentials written into the run are masked wherever they appear.
        self.sensitive.extend(credentials.secrets.iter().cloned());
        authorization.recheck().await?;
        let state_home = self.prepare_state_home(&prepared).await?;
        Ok(StagedWorkspace {
            prepared,
            state_home,
            credentials,
            authorization,
        })
    }

    async fn prepare_state_home(&mut self, prepared: &Value) -> Result<PathBuf> {
        let isolated = prepared["isolated"] == true;
        let adapter = self.provider.adapter();
        let home = adapter.state_home(&self.directory, isolated);
        adapter
            .prepare_home(self.s, &home, isolated, self.account.as_mut())
            .await?;
        Ok(home)
    }

    /// Lists the granted MCP servers while the environment is being prepared.
    /// Only Claude Code waits for prompts and resources before it answers.
    fn prepare_mcp_listings(&self, mcp: &Value) {
        if let Some(bearer) = mcp["env"][crate::mcps::RUN_TOKEN_ENV].as_str() {
            crate::mcp_server::gateway_catalog::listings::prepare(
                self.s,
                bearer,
                self.provider == Provider::Claude,
            );
        }
    }

    async fn environment(&self, isolated: bool, state_home: &Path) -> Result<Environment> {
        let config = &self.s.config;
        let mut env = if isolated {
            std::env::vars().collect::<Environment>()
        } else {
            crate::toolkit::environment(&config.home, std::env::vars().collect()).await?
        };
        crate::process::remove_storage_environment(&mut env);
        env.insert("HOME".into(), config.home.to_string_lossy().into_owned());
        let home = self
            .account
            .as_ref()
            .map_or(state_home, |account| &account.home);
        self.provider
            .configure_run_environment(&mut env, &self.directory, isolated, home);
        Ok(env)
    }

    /// Finds the conversation to continue when a previous launch already started it.
    async fn resume_session(&self, workspace: &Workspace) -> Result<Option<String>> {
        let s = self.s;
        if self.retained {
            return s.store.run(&self.id).await?["sessionId"]
                .as_str()
                .map(|session| Some(session.to_owned()))
                .ok_or_else(|| {
                    Error::conflict("Retained environment has no resumable provider session.")
                });
        }
        let message = text(&self.run["chatExecution"], "messageId");
        let has_saved_session = self.run["sessionId"].is_string();
        if !self
            .checkpoint
            .read(|saved| {
                saved.launched()
                    || (has_saved_session && saved.manual_antigravity_resume_pending(message))
            })
            .await
        {
            return Ok(None);
        }
        let (pending_startup, unconfirmed_antigravity_start) = self
            .checkpoint
            .read(|saved| {
                let pending_startup = saved.retries_antigravity_without_session(
                    self.run["chatExecution"]["messageId"].as_str(),
                ) || saved
                    .retry_cause
                    .as_ref()
                    .and_then(Option::as_ref)
                    .is_some_and(|cause| cause.startup);
                (pending_startup, saved.antigravity_start_unconfirmed())
            })
            .await;
        if !self.run["sessionId"].is_string() && pending_startup && !unconfirmed_antigravity_start {
            // The adapter confirmed no new turn was submitted; preserve the same
            // prepared workspace and start the same turn without a session.
            return Ok(None);
        }
        let session = match saved_session(
            s,
            self.run,
            &workspace.state_home,
            workspace.cwd(),
            !unconfirmed_antigravity_start,
        )
        .await
        {
            Ok(session) => session,
            Err(error)
                if error.is_conflict()
                    && self.provider.uses_acp_receipts()
                    && self.run["sessionId"].is_null() =>
            {
                // Without a manager-confirmed session, a workload's receipt
                // cannot determine whether the previous turn performed work.
                let (code, message) = if self.provider == Provider::Acp {
                    (
                        "acp_session_unconfirmed",
                        "The ACP session could not be verified. Send a new message to continue.",
                    )
                } else {
                    (
                        "antigravity_session_unconfirmed",
                        "The Antigravity session could not be verified. Send a new message to continue.",
                    )
                };
                let id = self.id.clone();
                self.checkpoint
                    .update_and_publish(
                        |saved| {
                            saved
                                .antigravity_fresh_input_for
                                .clone_from(&saved.launched_turn);
                        },
                        move |db| {
                            db.event(
                                &id,
                                &EventKind::TurnFailed,
                                message,
                                Some(&json!({
                                    "type": "turn.failed",
                                    "error": {
                                        "code": code,
                                        "message": message,
                                        "requiresFreshInput": true,
                                    },
                                })),
                            )
                        },
                    )
                    .await?;
                return Err(Error::coded(409, code, message));
            }
            Err(error) => {
                // Local session discovery happens before any new turn is submitted.
                // Preserve its specific transient failure instead of the previous cause.
                if let Some(failure) = crate::run_retry::startup_failure(&error) {
                    let cause = crate::run_retry::Cause::classify(&failure["error"]);
                    let id = self.id.clone();
                    let message = error.message.clone();
                    self.checkpoint
                        .update_and_publish(
                            |saved| saved.record_manager_startup_failure(&error, cause),
                            move |db| {
                                db.event(&id, &EventKind::TurnFailed, &message, Some(&failure))
                            },
                        )
                        .await?;
                }
                return Err(error);
            }
        };
        let Some(session) = session else {
            s.store.event(
                &self.id, &EventKind::Status,
                "Restarting with preserved files after the node mode change; no resumable engine session was recorded.",
                None,
            ).await?;
            return Ok(None);
        };
        let patch = crate::runs::RunChanges {
            session_id: Some(Some((session).to_owned())),
            resume_count: Some((self.run["resumeCount"].as_u64().unwrap_or(0) + 1) as u32),
            resume_available: Some(true),
            ..Default::default()
        };
        let id = self.id.clone();
        let revision = self.admission_revision.clone();
        s.store
            .transaction(move |db| {
                run_at_revision(db, &id, &revision)?;
                db.change_run(&id, patch)?;
                db.event(
                    &id,
                    &EventKind::Status,
                    "Resuming saved conversation and workspace",
                    None,
                )
            })
            .await?;
        Ok(Some(session))
    }

    async fn attempt(
        &mut self,
        workspace: &mut Workspace,
        resume: Option<&str>,
        log_total: &mut usize,
        replacing_account: bool,
        window: &mut ResumeWindow,
    ) -> Result<Attempt> {
        let s = self.s;
        self.attempt_id = crate::config::id();
        self.turn = crate::config::id();
        if self.stopping() {
            return Err(Error::conflict("Execution stopped."));
        }
        if self.checkpoint.expired() {
            return Err(Error::conflict(crate::run_limits::EXCEEDED_MESSAGE));
        }
        // Each attempt's adapter of a conversation, such as one resumed on another account,
        // announces again whether it answers side questions, and receives them only then.
        if self.run["chatExecution"].is_object() {
            crate::chats::side_questions::withdraw_announcement(
                &s.store,
                &self.id,
                &self.directory,
            )
            .await?;
        }
        if let Err(error) = workspace.authorization.recheck().await {
            return self
                .preparation_failure(LaunchPhase::Preparing, error)
                .await;
        }
        let output = workspace.output().to_owned();
        match tokio::fs::remove_file(&output).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let isolated = workspace.isolated();
        let home = self
            .account
            .as_ref()
            .map_or(&workspace.state_home, |account| &account.home);
        self.provider.configure_run_environment(
            &mut workspace.env,
            &self.directory,
            isolated,
            home,
        );
        let mut launch = Launch {
            native: window.native.clone(),
            ..Default::default()
        };
        self.observation = match self.account.as_ref() {
            Some(account) => {
                s.accounts
                    .observe_output_credentials(
                        s,
                        account,
                        &self.attempt_id,
                        self.sensitive.clone(),
                    )
                    .await?
            }
            None => None,
        };
        let broker_result = match self.account.as_ref() {
            Some(account) if self.retained && workspace.prepared["backend"] == "native" => {
                broker::serve_retained_native(
                    s,
                    account,
                    self.observation.as_ref().map(Observation::handle),
                )
                .await
                .map(Some)
            }
            Some(account) => match &self.observation {
                Some(observation) => broker::serve_observed(s, account, observation.handle())
                    .await
                    .map(Some),
                None => broker::serve(s, account).await.map(Some),
            },
            None => Ok(None),
        };
        let auth_broker = match broker_result {
            Ok(broker) => broker,
            Err(error) => {
                self.observation.take();
                return Err(error);
            }
        };
        let mut phase = LaunchPhase::Preparing;
        // Capture every result, including preparation/wait/reconcile failures,
        // before completing the account-scope and broker cleanup barrier.
        let result = async {
            // A VM reaches its run-scoped MCP only through this channel.
            let granted = workspace.mcp["env"]
                .get(crate::mcps::RUN_TOKEN_ENV)
                .is_some();
            let mcp_channel = if workspace.isolated() && granted {
                let home = self.directory.join("home");
                Some(crate::mcps::channel::serve(s, &home, &self.id).await?)
            } else {
                None
            };
            if replacing_account {
                // The replacement's route announcement belongs to the new attempt.
                s.store
                    .event(
                        &self.id,
                        &EventKind::Status,
                        "Starting the replacement provider attempt",
                        Some(json!({ "attempt": true })),
                    )
                    .await?;
            }
            let chat = self.chat_plan(workspace, resume, &mut launch).await?;
            let paid_retry = chat["antigravityRetryAuthorized"] == true;
            let manual_antigravity_resume = chat["antigravityManualResume"] == true;
            workspace.authorization.recheck().await?;
            if workspace.isolated() {
                if self.retained {
                    self.resume_environment(workspace, chat, &mut launch, window)
                        .await?;
                    phase = LaunchPhase::Submitted;
                } else {
                    self.prepare_runner(workspace, resume, chat, &mut launch, &mut phase)
                        .await?;
                }
            }
            let mut exit = Box::pin(self.supervise(
                workspace,
                launch,
                log_total,
                &mut phase,
                RelayOptions {
                    paid_retry,
                    manual_antigravity_resume,
                    replacing_account,
                },
            ))
            .await?;
            let receipt =
                if workspace.env.contains_key("CAIRN_PROVIDER_TURN") && exit.code == Some(0) {
                    let receipt = super::held::turn_receipt(s, &self.id, &self.turn, false).await?;
                    if receipt.code != 0 {
                        return Err(Error::unavailable(
                            "Provider turn failed despite successful client exit.",
                        ));
                    }
                    Some(receipt)
                } else {
                    None
                };
            let environment_expiry = if receipt.is_some() {
                // The runner identity may predate this provider turn.
                let runner = self
                    .checkpoint
                    .snapshot()
                    .await
                    .runner_id()
                    .map(str::to_owned)
                    .ok_or_else(|| Error::conflict("Missing environment identity."))?;
                let path = nodes::workspace::runner_plan_path(s, &runner);
                let plan = nodes::workspace::read_runner_plan(&path).await?;
                plan["expires"]
                    .as_i64()
                    .ok_or_else(|| Error::conflict("Missing environment deadline."))?
            } else {
                0
            };
            let receipt_can_complete = !exit.timed_out && !self.cancel.is_cancelled();
            let message_id = self.run["chatExecution"]["messageId"].as_str();
            let received_at = now();
            let output_summary =
                if receipt_can_complete && receipt.is_some() && message_id.is_some() {
                    self.output_summary(workspace).await
                } else {
                    None
                };
            self.checkpoint
                .update(|c| {
                    c.process = Some(None);
                    // The runner client can return zero only after parsing a healthy
                    // controller result. Nonzero process statuses are ambiguous: local
                    // errors, panics, signals and worker stops share the same channel.
                    // Only a read of this attempt can establish their provenance.
                    c.record_relay_exit(exit.code, receipt.is_some());
                    if let Some(receipt) = &receipt {
                        c.held_environment = Some(super::checkpoint::HeldEnvironment {
                            attempt: receipt.attempt_id.clone(),
                            generation: receipt.generation.clone(),
                            expires_at: c
                                .held_environment
                                .as_ref()
                                .map_or(environment_expiry, |held| held.expires_at),
                        });
                        if receipt_can_complete
                            && c.completed()
                            && c.output_error().is_none()
                            && !c.provider_failed()
                            && let Some(message_id) = message_id
                        {
                            c.retained_completion = Some(RetainedCompletion {
                                message_id: message_id.to_owned(),
                                finished_at: received_at,
                                output_summary,
                            });
                        }
                    }
                })
                .await?;
            if self
                .checkpoint
                .read(RunCheckpoint::native_turn_paused)
                .await
            {
                return Err(Error::unavailable("Native turn paused."));
            }
            if exit.code != Some(0) && !exit.timed_out {
                super::execution::reconcile(s, self.checkpoint, self.cancel).await?;
                if let Some(code) = self.checkpoint.snapshot().await.terminal_code() {
                    exit.code = Some(if code == STOPPED && !self.cancel.is_cancelled() {
                        crate::runner::CONTROLLER_INTERRUPTED
                    } else {
                        code
                    });
                }
            }
            drop(mcp_channel);
            Ok::<_, Error>(exit)
        }
        .await;
        self.close_account_output(auth_broker).await;
        let mut exit = match result {
            Ok(exit) => exit,
            Err(error) => return self.preparation_failure(phase, error).await,
        };
        let saved = self.checkpoint.snapshot().await;
        if saved.terminal_disk_failure_in_budget.is_some() {
            exit.exhausted = false;
        }
        let retained_completion = self.retained_completion(&saved, &exit);
        #[cfg(feature = "worker-fixture-hooks")]
        if retained_completion.is_some() {
            let path = self.directory.join("fixture-receipt.sock");
            if tokio::fs::try_exists(&path).await? {
                let _gate = tokio::net::UnixStream::connect(path).await?;
                s.shutdown.cancelled().await;
            }
        }
        if s.shutdown.is_cancelled()
            && !self.cancel.is_cancelled()
            && !exit.timed_out
            && retained_completion.is_none()
            && (!saved.completed() || saved.terminal_observation_pending())
        {
            // Shutdown may stop the local client before /wait responds. Keep
            // that same attempt readable after restart rather than settling
            // incomplete transport observations as failed finalization.
            return Err(Error::conflict("Worker is restarting"));
        }
        let session = s.store.run(&self.id).await?["sessionId"]
            .as_str()
            .map(str::to_owned);
        if workspace.prepared["backend"] == "native"
            && let Some(attempt) = saved.runner_id()
        {
            if exit.code != Some(0) {
                let deadline = self
                    .checkpoint
                    .deadline()
                    .into_iter()
                    .chain(saved.held_environment.as_ref().map(|held| held.expires_at))
                    .min();
                super::held::settle_failed_native_turn_disk_activity(
                    s,
                    self.run,
                    attempt,
                    self.cancel,
                    deadline,
                )
                .await;
            } else if saved.held_environment.is_none() {
                super::held::harvest_native_disk_activity(s, self.run, attempt).await;
            }
        }
        let stopped_by_controller =
            !self.cancel.is_cancelled() && !exit.timed_out && !exit.exhausted;
        let managed = matches!(
            workspace.prepared["backend"].as_str(),
            Some("firecracker" | "native")
        );
        if managed
            && stopped_by_controller
            && s.store.run(&self.id).await?["nativeModeInterruption"].is_string()
        {
            return Err(Error::unavailable(
                "Native node mode changed. Managed executions stopped; saved files and conversation history are retained for restart.",
            ));
        }
        if saved.output_error().is_some()
            || saved.finalization_error().is_some()
            || (managed
                && saved.completed()
                && saved.terminal_code() != Some(0)
                && saved.held_environment.is_none())
        {
            // A provider completion cannot repair EIO/EROFS or an unknown flush.
            // Existing execution cleanup fences it before releasing its resources.
            self.finish(workspace, &exit, &saved, session.is_some())
                .await?;
            return Ok(Attempt::Finished);
        }
        if stopped_by_controller && saved.native_recovery_capacity_refused() {
            return Err(Error::unavailable(saved.last_error().to_owned()));
        }
        let interrupted = exit.code == Some(crate::runner::CONTROLLER_INTERRUPTED);
        let controller_failed = exit.code == Some(crate::runner::CONTROLLER_FAILED);
        if managed
            && stopped_by_controller
            && (interrupted || controller_failed)
            && let Some(reason) = self.unsent_message_reason(&saved).await
        {
            return Err(Error::unavailable(format!(
                "{} stopped before the agent received your message: {reason} Your message and workspace were preserved.",
                controller_name(self.run),
            )));
        }
        if managed && stopped_by_controller && interrupted && !saved.provider_failed() {
            if saved.start_rejected == Some(true) {
                return Err(Error::unavailable(format!(
                    "{} Working files were preserved; retry when the controller is available.",
                    saved.last_error(),
                )));
            }

            let controller = controller_name(self.run);
            let message = if session.is_some() {
                format!(
                    "{controller} interrupted execution. The saved conversation and workspace have been preserved."
                )
            } else {
                format!(
                    "{controller} interrupted execution. Working files were preserved, but no resumable agent session was confirmed."
                )
            };
            return Err(Error::unavailable(message));
        }

        // Remote nodes retry unavailable attempts without a cap; bound this
        // possibly deterministic failure here instead.
        let may_retry = saved.controller_recoveries() < super::execution::MAX_CONTROLLER_RECOVERIES;
        if managed && stopped_by_controller && controller_failed && may_retry {
            return Err(Error::unavailable(format!(
                "{} failed while running this attempt. The saved conversation and workspace have been preserved.",
                controller_name(self.run),
            )));
        }

        // Closing a managed environment returns zero even though the provider
        // failed. Re-enter admission only after the normal cleanup fence.
        if saved.confirmed_codex_quota() {
            return Err(Error::conflict(saved.last_error()));
        }
        // Without a session, or in a live environment, an exhausted account ends the turn.
        if self.may_switch_account(&exit)
            && !saved.wait_launch_claimed(self.run)
            && (session.is_none() || has_live_environment(&saved, self.retained, &workspace.env))
        {
            match self.fall_back().await? {
                Outcome::Started => {
                    self.finish(workspace, &exit, &saved, session.is_some())
                        .await?;
                    return Ok(Attempt::Finished);
                }
                Outcome::Unavailable(reason) => {
                    // The turn ends with its coding agent's own error, which clients recognize.
                    let id = self.id.clone();
                    s.store
                        .transaction(move |db| db.event(&id, &EventKind::Status, &reason, None))
                        .await?;
                }
                Outcome::Unchanged => {}
            }
        }
        if let Some(session) = session.as_ref()
            && self.may_switch_account(&exit)
        {
            if saved.wait_launch_claimed(self.run) {
                let account = self.account.as_ref().unwrap();
                let model = text(&self.run["snapshot"]["agent"], "model");
                s.accounts.exhausted(s, &account.account_id, model).await?;
                return Err(Error::conflict(
                    "Provider account exhausted before the wait continuation finished. Check its effects before repeating any work.",
                ));
            }
            if has_live_environment(&saved, self.retained, &workspace.env) {
                // A failed provider turn must not implicitly replay jobs or
                // resume a controller that account rotation would fence.
                // A conversation continues with its next message (ADR-0091).
                return Err(Error::conflict(
                    "Provider account exhausted in a live environment. Background work will stop.",
                ));
            }
            // This adapter has exited; its side questions cannot wait for a different
            // account, even though the run and turn remain running during the switch.
            if self.run["chatExecution"].is_object() {
                crate::chats::side_questions::withdraw_announcement(
                    &s.store,
                    &self.id,
                    &self.directory,
                )
                .await?;
            }
            if workspace.isolated() {
                self.checkpoint
                    .fence(s, &s.store.run(&self.id).await?)
                    .await?;
            }
            self.switch_account(workspace).await?;
            return Ok(Attempt::Resume(session.clone()));
        }
        self.finish(workspace, &exit, &saved, session.is_some())
            .await?;
        if exit.code == Some(0) && saved.completed() && saved.held_environment.is_some() {
            return Ok(Attempt::Held(exit.native));
        }
        Ok(Attempt::Finished)
    }

    /// What the controller says prevented a first message from reaching the agent.
    /// A relay lost before the controller's verdict keeps its own retry instead.
    async fn unsent_message_reason(&self, saved: &RunCheckpoint) -> Option<String> {
        saved.terminal_code()?;
        saved.initial_native_input()?;
        let refusal = tokio::select! {
            () = self.cancel.cancelled() => None,
            () = self.s.shutdown.cancelled() => None,
            refusal = super::held::read_native_recovery_refusal(self.s, saved) => refusal,
        }?;
        crate::background_jobs::controller::shown_no_start_reason(&refusal.message)
    }

    /// Select retirement, or leave the environment available for its continuation.
    async fn close_idle_environment(&self) -> Result<Option<HeldTurn>> {
        self.close_environment_without_work(None, None).await
    }

    /// As `close_idle_environment`, recording `reason` in activity with the
    /// closure itself.
    ///
    /// `lost` is the last failure to reach the environment, when nothing can
    /// confirm that it has no work. It is returned while a wait or a job without
    /// a recorded outcome is unfinished. Closing only settles the finished turn:
    /// the outer fence must still prove the stop before releasing the attempt.
    async fn close_environment_without_work(
        &self,
        reason: Option<&'static str>,
        lost: Option<Error>,
    ) -> Result<Option<HeldTurn>> {
        let id = self.id.clone();
        self.checkpoint
            .decide(move |saved, db| {
                let run = db
                    .run_state(&id)?
                    .ok_or_else(|| Error::not_found("Run not found"))?;
                if run.status == RunStatus::Queued || saved.turn_pending == Some(true) {
                    return Ok(None);
                }
                if let Some(error) = lost
                    && (!super::held::completed_chat(db, &run)?
                        || super::jobs::has_pending_job(db, &id, None)?)
                {
                    return Err(error);
                }
                let record = db
                    .run(&id)?
                    .ok_or_else(|| Error::not_found("Run not found"))?;
                let owner = crate::waits::Owner::for_run(db, &record)?;
                // A goal's next turn starts like one for a new message.
                if let Some(wakeup) = &owner.wakeup
                    && !crate::chats::goals::owns(&wakeup.id)
                    && owner.resumable(&record)
                    && crate::waits::current_observation(db, &record, wakeup, now())?.is_some()
                {
                    // Completion can become visible before the scheduler queues
                    // its continuation. Keep its original environment for that handoff.
                    return Ok(None);
                }
                if saved.budget_spent()
                    || saved
                        .held_environment
                        .as_ref()
                        .is_some_and(|held| now() >= held.expires_at)
                {
                    return Ok(Some(HeldTurn::Expired));
                }
                // A stop requested meanwhile settles as cancelled instead.
                if let Some(reason) = reason.filter(|_| run.cancel_requested_at.is_none()) {
                    db.event(&id, &EventKind::Diagnostic, reason, None)?;
                }
                if let Some(held) = saved.held_environment.take() {
                    super::held::settle_retirement(
                        db,
                        &id,
                        saved,
                        super::held::Retirement::Close,
                        held.expires_at,
                        None,
                    )?;
                }
                Ok(Some(HeldTurn::Close))
            })
            .await
    }

    async fn wait_for_next_turn(
        &mut self,
        workspace: &mut Workspace,
        window: &mut ResumeWindow,
    ) -> Result<bool> {
        let s = self.s;
        // A chosen trial gets the ordinary profile's credential paths on its
        // next turn. They were deliberately absent from this preparation.
        let was_trial = self.run["snapshot"]["delegation"] == "comparison";
        let slot = &mut window.native;
        let saved = self.checkpoint.snapshot().await;
        let native = saved.native_execution(self.run);
        let held = saved
            .held_environment
            .ok_or_else(|| Error::conflict("Missing retained environment identity."))?;
        let hold = Arc::new(Hold::default());
        s.worker
            .held
            .lock()
            .await
            .insert(self.id.clone(), hold.clone());
        s.worker.resuming.lock().await.remove(&self.id);
        let checkpoint = self.checkpoint;
        let cancel = self.cancel.clone();
        let admission_revision = self.admission_revision.clone();
        let expires_at = || {
            checkpoint
                .deadline()
                .map_or(held.expires_at, |deadline| deadline.min(held.expires_at))
        };
        let expired = || checkpoint.expired() || now() >= held.expires_at;
        // An invalidated read has no outcome to settle. If the owner is
        // already retiring, retain its shutdown or deadline disposition.
        let retiring = |error: &Error| {
            error.code.as_deref() == Some(OBSERVATION_STOPPED)
                || (error.stale_agent_revision
                    && (expired() || cancel.is_cancelled() || s.shutdown.is_cancelled()))
        };
        let mut disk_results_seen = Vec::new();
        let mut resting: Option<Idle> = None;
        // Only consecutive refusals count: an iteration that does not ask the
        // environment ends the period.
        let mut activity_refused_since: Option<std::time::Instant> = None;
        // Until the environment answers again.
        let mut activity_refusal_logged = false;
        let mut activity_unanswered = false;
        // Work in the last answer that no recorded job accounts for.
        let mut unrecorded_work = false;
        let result = async {
            if let Some(account) = self.account.take() {
                s.accounts.release(s, &account).await?;
            }
            s.mcps.revoke_run(s, &self.id).await?;
            let mut timer = tokio::time::interval(Duration::from_secs(1));
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    biased;
                    () = self.cancel.cancelled() => return Ok(HeldTurn::Close),
                    () = super::held::wait_for_pause(
                        s, slot.as_mut().map(|turn| &mut turn.maintenance),
                    ) => return Ok(if expired() { HeldTurn::Expired } else { HeldTurn::Close }),
                    () = hold.release.cancelled(), if resting.is_some() => {}
                    () = hold.wake.notified() => {}
                    _ = timer.tick() => {}
                }
                let refused_since = activity_refused_since.take();
                if let Some(idle) = &mut resting {
                    let rest = if hold.release.is_cancelled() {
                        Rest::Release("pressure")
                    } else {
                        let supplied = workspace.authorization.supplied();
                        idle.check(s, &self.id, &held, supplied).await?
                    };
                    match rest {
                        Rest::Wait => continue,
                        Rest::Look => {}
                        Rest::Release(outcome) => {
                            idle.outcome = outcome;
                            // A message queued meanwhile starts in its ordinary turn.
                            return Ok(self
                                .close_idle_environment()
                                .await?
                                .unwrap_or(HeldTurn::Close));
                        }
                    }
                }
                if expired() {
                    return Ok(HeldTurn::Expired);
                }
                let current = s.store.run(&self.id).await?;
                if !current["cancelRequestedAt"].is_null() {
                    return Ok(HeldTurn::Close);
                }
                let run_id = self.id.clone();
                s.store
                    .read(move |db| crate::conversation_lifecycle::require_active_run(db, &run_id))
                    .await?;
                *self.run = current;
                let expected_execution = crate::waits::execution_id(self.run).clone();
                let owner = super::held::Observation::for_held(self.run, &held);
                let retry = ObservationRetry {
                    owner: &owner,
                    expires_at: expires_at(),
                    cancel: &cancel,
                    admission_revision: &admission_revision,
                };
                let refreshed = match self.refresh_access().await {
                    Err(error) if error.code.as_deref() == Some(HELD_DEADLINE_CODE) => {
                        return Ok(HeldTurn::Expired);
                    }
                    Err(error) => Err(error),
                    Ok(()) => {
                        if expired() {
                            return Ok(HeldTurn::Expired);
                        }
                        let observed = super::jobs::refresh_redacted(
                            s,
                            self.run,
                            &self.sensitive.snapshot(),
                            Some(&retry),
                        )
                        .await;
                        if expired()
                            && observed
                                .as_ref()
                                .err()
                                .is_none_or(super::held::observation_ended)
                        {
                            return Ok(HeldTurn::Expired);
                        }
                        observed
                    }
                };
                if let Err(error) = refreshed {
                    if retiring(&error) {
                        return Ok(if expired() {
                            HeldTurn::Expired
                        } else {
                            HeldTurn::Close
                        });
                    }
                    if error.stale_agent_revision
                        || self
                            .held_observation_handed_off(&expected_execution, &error)
                            .await?
                    {
                        continue;
                    }
                    return Err(error);
                }
                if self.run["status"] == RunStatus::Queued {
                    // The scheduler has queued a fresh turn. Keep the existing
                    // owner and lease; acquiring another placement would deadlock
                    // against our still-live environment.
                    let saved = RunCheckpoint::load(&s.store, &self.id)
                        .await?
                        .ok_or_else(|| Error::conflict("Continuation checkpoint missing."))?;
                    if saved.held_environment.as_ref().is_none_or(|value| {
                        value.attempt != held.attempt || value.generation != held.generation
                    }) {
                        return Err(Error::conflict("Continuation environment changed."));
                    }
                    if let Some(idle) = &mut resting {
                        match self.idle_answer(idle, &held, &retry).await? {
                            Answer::Ready => {}
                            Answer::Working => {
                                self.end_rest(&mut resting, &hold, "working").await?;
                            }
                            Answer::Refused => {
                                idle.outcome = "incompatible";
                                return Ok(HeldTurn::Close);
                            }
                        }
                    }
                    if !s.worker.reserve_resume(s, &self.id).await? {
                        if resting.is_some() {
                            return Ok(HeldTurn::Close);
                        }
                        continue;
                    }
                    self.checkpoint.adopt_continuation().await?;
                    let model = text(&self.run["snapshot"]["agent"], "model").to_owned();
                    if !can_reuse_environment(self.provider, was_trial, self.run)? {
                        // Keep the accepted turn queued while this
                        // owner stops its old environment and background work.
                        return Ok(HeldTurn::Close);
                    }
                    if workspace.prepared["backend"] == "native" {
                        let owner = owner.clone();
                        let revision = admission_revision.clone();
                        let deadline = expires_at();
                        self.checkpoint
                            .decide(move |saved, db| {
                                owner.authorize_current(db, Some(&revision))?;
                                let deadline = saved
                                    .native_resume
                                    .and_then(NativeResume::preparing_until)
                                    .map_or(deadline, |queued| queued.min(deadline));
                                saved.native_resume = Some(NativeResume::Preparing { deadline });
                                Ok(())
                            })
                            .await?;
                    }
                    let account = if resting.is_some() {
                        // An unavailable account is awaited without keeping this place.
                        self.lease_account(&model).await
                    } else {
                        self.wait_for_account(&model, slot.as_ref()).await
                    };
                    match account {
                        Err(error) if error.code.as_deref() == Some(HELD_DEADLINE_CODE) => {
                            return Ok(HeldTurn::Expired);
                        }
                        result => result?,
                    }
                    if expired() {
                        return Ok(HeldTurn::Expired);
                    }
                    if self.stopping() || slot.as_ref().is_some_and(NativeTurn::draining) {
                        return Ok(HeldTurn::Close);
                    }
                    match self.prepare_retained_turn(workspace).await {
                        Err(error) if retiring(&error) => {
                            return Ok(if expired() {
                                HeldTurn::Expired
                            } else {
                                HeldTurn::Close
                            });
                        }
                        Err(error) if error.code.as_deref() == Some(HELD_DEADLINE_CODE) => {
                            return Ok(HeldTurn::Expired);
                        }
                        result => result?,
                    }
                    if expired() {
                        return Ok(HeldTurn::Expired);
                    }
                    if resting.is_some() {
                        self.checkpoint.set_took_idle(true);
                        self.end_rest(&mut resting, &hold, "reused").await?;
                    }
                    self.retained = true;
                    return Ok(HeldTurn::Resume);
                }
                let id = self.id.clone();
                let (pending, recovering) = s
                    .store
                    .read(move |db| {
                        Ok((
                            super::jobs::has_pending_job(db, &id, None)?,
                            super::jobs::has_recovering_job(db, &id)?,
                        ))
                    })
                    .await?;
                if recovering {
                    // The node already received a settled receipt. Its guest may
                    // be frozen at the shared disk reserve during classification.
                    continue;
                }
                let activity = super::held::observe(
                    s,
                    self.run,
                    &held.attempt,
                    ObservationRequest::Activity,
                    Some(&retry),
                )
                .await;
                if expired()
                    && (matches!(
                        activity,
                        Ok(crate::background_jobs::protocol::Event::Activity { .. })
                    ) || activity.as_ref().is_err_and(super::held::observation_ended))
                {
                    return Ok(HeldTurn::Expired);
                }
                match activity {
                    Ok(crate::background_jobs::protocol::Event::Activity {
                        jobs,
                        containers,
                        disk,
                        ..
                    }) => {
                        activity_refusal_logged = false;
                        unrecorded_work =
                            (jobs && !pending) || disk.as_ref().is_some_and(|disk| disk.pending);
                        if let Some(disk) = disk {
                            let pending = disk.pending;
                            super::held::record_disk_activity(
                                s,
                                &self.id,
                                &held.attempt,
                                &mut disk_results_seen,
                                disk,
                            )
                            .await?;
                            if pending {
                                continue;
                            }
                        }
                        if pending || jobs || containers {
                            // Something in the environment started work after the turn.
                            self.end_rest(&mut resting, &hold, "working").await?;
                        } else if resting.is_none() {
                            resting = self.rest_environment(&held, &hold).await?;
                            if resting.is_some() {
                                continue;
                            }
                            if let Some(retirement) = self.close_idle_environment().await? {
                                return Ok(retirement);
                            }
                            s.worker.notify();
                        }
                    }
                    Ok(crate::background_jobs::protocol::Event::Refused { message, .. }) => {
                        // The environment refuses only while no job runs, when it
                        // cannot list its containers. A slow Docker daemon must not
                        // end a finished turn as failed.
                        unrecorded_work = false;
                        if resting.is_none() && !activity_refusal_logged {
                            activity_refusal_logged = true;
                            tracing::warn!(
                                run_id = self.id,
                                attempt = held.attempt,
                                message,
                                "Held environment could not report its activity"
                            );
                        }
                        if resting.is_some() {
                            return Err(Error::unavailable(message));
                        }
                        // A job whose outcome is not recorded yet keeps the hold,
                        // as it does when the environment answers. The period
                        // starts again once it is recorded.
                        if pending {
                            continue;
                        }
                        let since = refused_since.unwrap_or_else(std::time::Instant::now);
                        if since.elapsed() < s.worker.activity_refusal_grace() {
                            activity_refused_since = Some(since);
                            continue;
                        }
                        // Without an answer there is no useful work to keep: close
                        // as if the environment had reported none.
                        let closed = self
                            .close_environment_without_work(Some(DOCKER_UNANSWERED), None)
                            .await?;
                        if let Some(retirement) = closed {
                            // An expired hold settles as a deadline, not as Docker.
                            if matches!(retirement, HeldTurn::Close) {
                                tracing::warn!(
                                    run_id = self.id,
                                    attempt = held.attempt,
                                    "Closing a held environment that could not report its activity"
                                );
                                activity_unanswered = true;
                            }
                            return Ok(retirement);
                        }
                        s.worker.notify();
                    }
                    Ok(_) => {
                        return Err(Error::bad_gateway(
                            "Invalid environment activity observation.",
                        ));
                    }
                    Err(error) => {
                        if retiring(&error) {
                            return Ok(if expired() {
                                HeldTurn::Expired
                            } else {
                                HeldTurn::Close
                            });
                        }
                        if error.stale_agent_revision
                            || error.code.as_deref() == Some(OBSERVATION_HANDED_OFF)
                        {
                            continue;
                        }
                        if super::held::observation_transport_failed(&error)
                            && self
                                .held_observation_handed_off(&expected_execution, &error)
                                .await?
                        {
                            continue;
                        }
                        // The turn already finished. Losing its node says nothing
                        // about it, unless other work was left there.
                        if super::held::observation_transport_failed(&error)
                            && resting.is_none()
                            && !unrecorded_work
                        {
                            let message = error.message.clone();
                            let closed = self
                                .close_environment_without_work(Some(NODE_UNANSWERED), Some(error))
                                .await?;
                            if let Some(retirement) = closed {
                                if matches!(retirement, HeldTurn::Close) {
                                    tracing::warn!(
                                        run_id = self.id,
                                        attempt = held.attempt,
                                        message,
                                        "Closing a held environment whose node stopped answering"
                                    );
                                    activity_unanswered = true;
                                }
                                return Ok(retirement);
                            }
                            s.worker.notify();
                            continue;
                        }
                        return Err(error);
                    }
                }
            }
        }
        .await;
        if let Some(idle) = &mut resting {
            if result.is_err() {
                idle.outcome = "unavailable";
            }
            idle.record(&self.id);
        }
        let resting = resting.is_some();
        let result = match result {
            // The previous turn succeeded and nothing else ran here. A failed or
            // late reuse closes the environment; the message starts in a new one.
            Err(error) if resting => {
                tracing::warn!(run_id = self.id, message = %error.message, "Could not keep an idle environment");
                Ok(HeldTurn::Close)
            }
            Ok(HeldTurn::Expired) if resting => Ok(HeldTurn::Close),
            result => result,
        };
        if matches!(result, Ok(HeldTurn::Resume)) {
            s.worker.held.lock().await.remove(&self.id);
            return Ok(true);
        }

        let close_after_settlement = !matches!(result, Ok(HeldTurn::Close));
        let close_request = crate::config::id();
        let close = crate::background_jobs::protocol::Request::Close {
            request_id: close_request.clone(),
        };
        // The helper's TERM/reap barrier comes before the outer cgroup/VM
        // fence. Ordinary closure keeps its hold until the helper responds.
        let close_environment =
            || super::held::request_bound(s, self.run, Some(&held.attempt), &close);
        let early_failure = if close_after_settlement {
            None
        } else {
            let attempt = held.attempt.clone();
            let generation = held.generation.clone();
            let shutdown = s.shutdown.is_cancelled();
            let until = expires_at();
            let id = self.id.clone();
            self.checkpoint
                .decide(move |state, db| {
                    if state.held_environment.as_ref().is_some_and(|current| {
                        current.attempt == attempt && current.generation == generation
                    }) {
                        if shutdown && native {
                            state.remember_native_wake(db, &id, &attempt, until)?;
                        }
                        state.closing_held_generation = Some(generation);
                    }
                    Ok(())
                })
                .await?;
            let failure =
                super::held::close_control_failure(close_environment().await, &close_request);
            if resting && let Some(error) = &failure {
                // The outer fence still stops the environment and proves it.
                tracing::warn!(run_id = self.id, message = %error.message, "Idle environment did not confirm its close");
            }
            failure.filter(|_| !resting)
        };
        // Cleanup time cannot change the cause selected by the owner.
        let reached_deadline = matches!(result, Ok(HeldTurn::Expired));
        let observed_close_failure = early_failure.is_some();
        let expired_at = (reached_deadline
            || ((result.is_err() || observed_close_failure) && expired()))
        .then(expires_at);
        if native {
            tokio::join!(
                super::jobs::harvest_retiring_native_jobs(s, self.run, &held.attempt),
                async {
                    // Without an activity answer, no disk recovery result arrived.
                    if reached_deadline || activity_unanswered {
                        super::held::harvest_native_disk_activity(s, self.run, &held.attempt).await;
                    }
                },
            );
        }
        let interruption = result
            .err()
            .or(early_failure)
            .map(|error| run_output::redact(&error.message, &self.sensitive.snapshot()));
        let id = self.id.clone();
        let original_hold = held.clone();
        self.checkpoint
            .decide(move |state, db| {
                if !native {
                    super::jobs::unknown(
                        db,
                        &id,
                        &original_hold.attempt,
                        "Background supervision ended before job completion was confirmed.",
                    )?;
                }
                let Some(retiring) = state.held_environment.take() else {
                    // Idle closure released the hold before the helper request.
                    // A follow-up may already own the checkpoint now.
                    if observed_close_failure && let Some(message) = interruption.as_deref() {
                        super::held::record_close_failure(
                            db,
                            &id,
                            state,
                            &original_hold,
                            expired_at,
                            message,
                        )?;
                    }
                    return Ok(());
                };
                state.closing_held_generation = None;
                if resting {
                    idle::return_to_queue(db, &id, state)?;
                }
                let reason = match interruption.as_deref() {
                    Some(message) => super::held::Retirement::Interrupted(message),
                    None if reached_deadline => super::held::Retirement::Deadline,
                    None => super::held::Retirement::Close,
                };
                super::held::settle_retirement(
                    db,
                    &id,
                    state,
                    reason,
                    retiring.expires_at,
                    expired_at,
                )
            })
            .await?;

        if close_after_settlement
            && let Some(error) =
                super::held::close_control_failure(close_environment().await, &close_request)
        {
            let id = self.id.clone();
            let message = run_output::redact(&error.message, &self.sensitive.snapshot());
            self.checkpoint
                .decide(move |state, db| {
                    super::held::record_close_failure(db, &id, state, &held, expired_at, &message)
                })
                .await?;
        }
        Ok(false)
    }

    /// Keep the environment of a finished turn when its conversation allows it.
    async fn rest_environment(&self, held: &HeldEnvironment, hold: &Hold) -> Result<Option<Idle>> {
        let window = self.s.worker.idle_window();
        let Some(identity) = self.construction.clone() else {
            return Ok(None);
        };
        if window.is_zero() || hold.release.is_cancelled() {
            return Ok(None);
        }
        let (id, held, built) = (self.id.clone(), held.clone(), identity.clone());
        let begun = self
            .s
            .store
            .transaction(move |db| idle::begin(db, &id, &held, &built))
            .await?;
        let Some(node) = begun else {
            return Ok(None);
        };
        self.checkpoint.release_budget(true);
        hold.set_idle(Some(node));
        Ok(Some(Idle::new(identity, window)))
    }

    /// The environment has work again. Does nothing unless it was idle.
    async fn end_rest(
        &self,
        resting: &mut Option<Idle>,
        hold: &Hold,
        outcome: &'static str,
    ) -> Result<()> {
        let Some(idle) = resting else {
            return Ok(());
        };
        let id = self.id.clone();
        let taken =
            (outcome == "reused").then(|| text(&self.run["chatExecution"], "messageId").to_owned());
        self.s
            .store
            .transaction(move |db| match &taken {
                Some(message) => idle::hand_over(db, &id, message),
                None => idle::end(db, &id),
            })
            .await?;
        hold.set_idle(None);
        self.checkpoint.release_budget(false);
        idle.outcome = outcome;
        idle.record(&self.id);
        *resting = None;
        Ok(())
    }

    /// Queue again a message taken by an idle environment when no engine
    /// received it. Anything else keeps the ordinary rules of a held turn.
    async fn return_unsent(&self, error: &Error) -> Result<bool> {
        if self.cancel.is_cancelled() {
            return Ok(false);
        }
        let id = self.id.clone();
        let returned = self
            .checkpoint
            .decide(move |state, db| idle::return_unsent(db, &id, state))
            .await?;
        if returned {
            tracing::warn!(run_id = self.id, message = %error.message, "An idle environment did not take the message");
        }
        Ok(returned)
    }

    /// Check the queued turn against the idle environment, then that the
    /// environment still answers. A refusal precedes any dispatch.
    async fn idle_answer(
        &self,
        idle: &Idle,
        held: &HeldEnvironment,
        retry: &ObservationRetry<'_>,
    ) -> Result<Answer> {
        if !idle.accepts(self.s, &self.id, held).await? {
            return Ok(Answer::Refused);
        }
        let activity = super::held::observe(
            self.s,
            self.run,
            &held.attempt,
            ObservationRequest::Activity,
            Some(retry),
        )
        .await?;
        Ok(match activity {
            crate::background_jobs::protocol::Event::Activity {
                jobs,
                containers,
                disk,
                ..
            } => {
                if disk.is_some_and(|disk| disk.pending) {
                    Answer::Refused
                } else if jobs || containers {
                    Answer::Working
                } else {
                    Answer::Ready
                }
            }
            _ => Answer::Refused,
        })
    }

    async fn held_observation_handed_off(
        &self,
        expected_execution: &Value,
        error: &Error,
    ) -> Result<bool> {
        if super::held::reported_control_failure(error) {
            return Ok(false);
        }
        // A scheduler handoff supersedes the old turn's observation authority.
        let current = self.s.store.run(&self.id).await?;
        Ok(crate::waits::execution_id(&current) != expected_execution
            && current["status"] == RunStatus::Queued
            && current["cancelRequestedAt"].is_null())
    }

    async fn prepare_retained_turn(&mut self, workspace: &mut Workspace) -> Result<()> {
        self.mark_running().await?;
        self.prepare_retained_workspace(workspace).await
    }

    async fn prepare_retained_workspace(&mut self, workspace: &mut Workspace) -> Result<()> {
        loop {
            let result = self.refresh_retained_workspace(workspace).await;
            let Err(error) = &result else { return result };
            if !self.can_reprepare(error) {
                return result;
            }

            self.discard_preparation().await?;
        }
    }

    async fn refresh_retained_workspace(&mut self, workspace: &mut Workspace) -> Result<()> {
        self.refresh_access().await?;
        let s = self.s;
        let owner = super::held::Observation::capture(self.run, &self.checkpoint.snapshot().await)
            .ok_or_else(|| Error::conflict("Missing retained environment identity."))?;
        let (authorization, credentials) =
            crate::plugins::run_credentials::Authorization::for_retained_turn(
                s,
                self.run,
                &crate::project_workspaces::catalog(self.run),
                owner,
                self.admission_revision.clone(),
            )
            .await?;
        self.sensitive.extend(credentials.secrets.iter().cloned());
        let previous_files = execution::credential_files(&self.directory).await;
        if workspace.prepared["backend"] == "native"
            && credentials
                .files
                .iter()
                .any(|(path, _)| !previous_files.contains(path))
        {
            return Err(Error::conflict(
                "New credential paths require a fresh environment.",
            ));
        }
        execution::run_credentials(&self.directory.join("home"), &self.directory, &credentials)
            .await?;
        workspace.authorization = authorization;
        let home = self.prepare_state_home(&workspace.prepared).await?;
        workspace.env = self.environment(true, &home).await?;
        workspace.state_home = home;
        workspace.mcp = s.mcps.run_configuration(s, self.run).await?;
        self.prepare_mcp_listings(&workspace.mcp);
        self.sensitive.extend(mcp_redactions(&workspace.mcp));
        copy_mcp_environment(&workspace.mcp, &mut workspace.env);
        workspace.authorization.recheck().await
    }
}

#[path = "launch_runner.rs"]
mod runner;

use runner::*;

#[cfg(test)]
#[path = "launch_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "launch_idle_tests.rs"]
mod idle_tests;
