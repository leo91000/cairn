use super::*;
use crate::chats::fallback::{self, Cause, Outcome};
use crate::platform::libc;

async fn on_windows(s: &Service, node: &str) -> Result<bool> {
    Ok(s.store
        .node(node)
        .await?
        .is_some_and(|node| node.capabilities.windows()))
}

/// Require both the controller's authenticated receipt and the matching
/// relay exit. The latter follows delivery of the entire sealed log range.
async fn pause_native_turn(
    s: &Service,
    run: Value,
    runner: &str,
    turn: String,
    child: &mut Supervised,
) -> Result<(i32, Option<crate::background_jobs::controller::TurnReceipt>)> {
    use crate::background_jobs::{
        environment::NATIVE_TURN_PAUSED,
        protocol::{Event, Request},
    };
    let id = crate::config::id();
    let request = Request::PauseTurn {
        request_id: id.clone(),
        turn_id: turn.clone(),
    };
    // A terminal result can overtake PauseTurn. Keep draining the normal
    // relay even on refusal, within the caller's single bounded deadline.
    let sending = super::super::held::request_bound(s, &run, Some(runner), &request);
    tokio::pin!(sending);
    let waiting = child.child.wait();
    tokio::pin!(waiting);
    let (status, reply) = tokio::select! {
        reply = &mut sending => (waiting.await?, reply),
        status = &mut waiting => {
            let status = status?;
            if status.code() != Some(NATIVE_TURN_PAUSED) {
                return Ok((status.code().unwrap_or(STOPPED), None));
            }
            (status, sending.await)
        }
    };
    let code = status.code().unwrap_or(STOPPED);
    let accepted = matches!(reply, Ok(Event::Accepted { request_id }) if request_id == id);
    let receipt = if accepted && code == NATIVE_TURN_PAUSED {
        super::super::held::turn_receipt(s, text(&run, "chatId"), &turn, false)
            .await
            .ok()
    } else {
        None
    };
    Ok((code, receipt))
}

/// The supervisor is still waiting for its start command. A placement
/// retired during remote preparation proves this attempt is unsent.
pub(super) fn native_admission_ready(
    db: &crate::store::Db<'_>,
    run_id: &str,
    saved: &mut RunCheckpoint,
    runner: &str,
) -> Result<bool> {
    let placement = db
        .attempt(runner)?
        .ok_or_else(|| Error::conflict("Missing native placement."))?;
    if saved.runner_id() != Some(runner)
        || placement.run_id != run_id
        || saved.node_id.as_ref().and_then(Option::as_deref) != Some(placement.node_id.as_str())
    {
        return Err(Error::conflict("Native placement changed before dispatch."));
    }
    let draining = db
        .node_boundary(&placement.node_id)?
        .is_some_and(|node| !node["maintenance"].is_null());
    if placement.released || draining {
        saved.defer_native_admission();
        return Ok(false);
    }
    Ok(true)
}

/// A drain can arrive after the placement transaction committed but
/// before the supervisor was given permission to submit the input.
pub(super) async fn start_after_admission(
    service: &Service,
    cancel: &CancellationToken,
    native: Option<&NativeTurn>,
    child: &mut Supervised,
    prompt: String,
) -> Result<()> {
    let mut maintenance = native.map(|turn| turn.maintenance.clone());
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(Error::conflict("Execution stopped before launch.")),
        () = super::super::held::wait_for_pause(service, maintenance.as_mut()) => {
            Err(Error::coded(409, super::super::held::PAUSE_DURING_ADMISSION,
                "Execution stopped before launch."))
        }
        result = child.start(prompt) => result,
    }
}

async fn native_ingress_refused(mut response: reqwest::Response) -> bool {
    if response.status() != reqwest::StatusCode::INSUFFICIENT_STORAGE {
        return false;
    }
    let mut remaining = crate::native::ingress::CAPACITY_REFUSAL.as_bytes();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                let Some(next) = remaining.strip_prefix(chunk.as_ref()) else {
                    return false;
                };
                remaining = next;
            }
            Ok(None) => return remaining.is_empty(),
            Err(_) => return false,
        }
    }
}

fn claim_paid_retry(
    db: &crate::store::Db<'_>,
    saved: &mut RunCheckpoint,
    id: &str,
    turn: String,
    attempt: Option<u64>,
) -> Result<bool> {
    let state = db
        .run_state(id)?
        .ok_or_else(|| Error::not_found("Run not found"))?;
    let at = now();
    let Some(mut retry) = state.retry.filter(|retry| {
        Some(retry.attempt) == attempt
            && !retry.cause.startup
            && retry.next_attempt_at.is_some_and(|due| due <= at)
    }) else {
        return Err(Error::conflict(
            "The Antigravity retry is no longer authorized.",
        ));
    };
    if state.status != RunStatus::Running || state.cancel_requested_at.is_some() {
        return Err(Error::conflict(
            "Execution stopped before the Antigravity retry.",
        ));
    }
    let expired = crate::run_retry::Retry::expired(Some(&retry), at);
    retry.next_attempt_at = None;
    if !expired {
        saved.antigravity_paid_turn = Some(turn);
    }
    db.change_run(
        id,
        crate::runs::RunChanges {
            resume_available: (!expired).then_some(false),
            retry: Some(Some(retry)),
            ..Default::default()
        },
    )?;
    Ok(!expired)
}

#[derive(Default)]
struct SnapshotBatch {
    snapshots: Vec<super::super::checkpoint::TextSnapshot>,
    #[cfg(test)]
    frames: Vec<output::Output>,
}

impl SnapshotBatch {
    fn push(&mut self, execution: &Execution<'_>, event: &Value, _frame: output::Output) {
        self.snapshots.push(output::redact_snapshot(
            &execution.id,
            event,
            &execution.sensitive.snapshot(),
        ));
        #[cfg(test)]
        self.frames.push(_frame);
    }

    async fn publish(&mut self, execution: &Execution<'_>) -> Result<()> {
        let snapshots = std::mem::take(&mut self.snapshots);
        crate::performance::wait(
            "persist_output",
            execution.checkpoint.record_text_snapshots(snapshots),
        )
        .await?;

        #[cfg(test)]
        if let Some(probe) = &execution.output_probe {
            for frame in self.frames.drain(..) {
                probe.recorded(&frame);
            }
        }
        Ok(())
    }
}

/// How far one continuation got towards a live environment, read once dispatch
/// ends to decide whether a failed launch can be undone.
struct Delivery {
    /// The request ID the controller knows this submission by.
    turn: String,
    /// The request may have left the manager and was not refused before the
    /// controller forwarded it. An uncertain request is never sent again.
    attempted: bool,
    /// Dispatch itself saved this submission as launched, just before sending it.
    /// Other launches are recorded before dispatch and do not set this.
    claimed: bool,
    /// The proved startup or storage wait a refusal returns the message to.
    waiting: Option<NativeResume>,
}

impl Delivery {
    fn new(turn: String, saved: Option<NativeResume>) -> Self {
        Self {
            turn,
            attempted: false,
            claimed: false,
            waiting: saved.filter(|resume| !matches!(resume, NativeResume::Dispatched { .. })),
        }
    }

    /// The node or controller answered that it did not forward this request. Any
    /// claim remains until the refusal is saved.
    fn refused(&mut self) {
        self.attempted = false;
    }

    /// The refusal is saved, so the checkpoint no longer holds the claim.
    fn refusal_recorded(&mut self) {
        debug_assert!(!self.attempted, "an unanswered request stays claimed");
        self.claimed = false;
    }
}

impl Execution<'_> {
    pub(super) async fn resume_environment(
        &mut self,
        workspace: &mut Workspace,
        chat: Value,
        launch: &mut Launch,
        window: &mut ResumeWindow,
    ) -> Result<()> {
        use tokio::time::Instant;

        use crate::background_jobs::protocol::{
            Event, RESUME_ATTACHMENTS_UNAVAILABLE, RESUME_DEADLINE_ELAPSED,
            RESUME_PAUSED_BY_STORAGE, RESUME_STAGING_FAILED, Request,
        };
        let antigravity = self.provider.uses_acp_receipts();
        if antigravity && self.cancel.is_cancelled() {
            return Err(Error::conflict("Execution stopped before launch."));
        }
        let saved = self.checkpoint.snapshot().await;
        let held = saved
            .held_environment
            .clone()
            .ok_or_else(|| Error::conflict("Missing live environment."))?;
        let paid_retry = chat["antigravityRetryAuthorized"] == true;
        let plan_path = nodes::workspace::runner_plan_path(self.s, &held.attempt);
        let mut plan = nodes::workspace::read_runner_plan(&plan_path).await?;
        let native = plan["backend"] == "native";
        if native {
            // ResumeTurn starts the remote provider before the local relay
            // exists. Retain any maintenance signal across that entire gap.
            if launch.native.is_none() {
                launch.native = Some(NativeTurn::register(self.s, &held.attempt).await);
            }
            if launch.native.as_ref().is_some_and(NativeTurn::draining) {
                return Err(Error::coded(
                    409,
                    super::super::held::PAUSE_DURING_ADMISSION,
                    "Node maintenance interrupted native admission.",
                ));
            }
            let mut context = crate::plugins::agents::with_instructions(self.s, self.run).await;
            context["nativeMode"] = plan["nativeMode"].clone();
            let node = saved.node_id.as_ref().and_then(Option::as_deref);
            context["nativeWindows"] = on_windows(self.s, node.unwrap_or_default()).await?.into();
            let mut native_chat = chat;
            run_output::native_chat_privileges(&mut native_chat, &context, &workspace.prepared);
            plan["chat"] = native_chat;
            plan["nativeResumeQuotaRequired"] =
                (saved.native_resume_quota_required == Some(true)).into();
        } else {
            plan["chat"] = chat;
        }
        let node = saved.node_id.as_ref().and_then(Option::as_deref);
        let backend = plan["backend"].clone();
        crate::mcps::fit_browser(self.s, &mut plan["chat"], &backend, node).await?;
        plan["buildCache"] = crate::build_cache::for_turn(
            self.s,
            self.run,
            &plan["backend"],
            &plan["nativeMode"],
            node,
        )
        .await?
        .unwrap_or_default();
        plan["mcpEnv"] = workspace.mcp["env"].clone();
        plan["turnId"] = self.turn.clone().into();
        if let Some(proof) = &launch.wait_input {
            plan["waitInputAuthorization"] = serde_json::to_value(proof)?;
        } else if let Some(fields) = plan.as_object_mut() {
            fields.remove("waitInputAuthorization");
        }

        if let Some(receipts) = self
            .s
            .worker
            .take_codex_receipts(&self.s.store, &self.id, &plan["chat"], &plan)
            .await
        {
            plan["chat"]["codexReceipts"] = receipts;
        }

        atomic_write(&plan_path, &serde_json::to_vec(&plan)?).await?;
        if let Some(fields) = plan.as_object_mut() {
            fields.remove("waitInputAuthorization");
        }
        // The environment starts the turn as soon as it accepts it: unless it refuses, its
        // message may be read even if this launch fails before the runner client is recorded
        // (ADR-0091).
        let turn = launched_turn(self.run);
        if !native && launch.wait_input.is_none() {
            let publication = workspace.authorization.clone();
            let turn = turn.clone();
            let review_chat = self.id.clone();
            let review_attempt = self.attempt_id.clone();
            self.checkpoint
                .decide(move |c, db| {
                    publication.authorize_in(db)?;
                    crate::review::claimed(db, &review_chat, &review_attempt)?;
                    c.record_launch(turn);
                    Ok(())
                })
                .await?;
        }
        if paid_retry {
            self.mark_paid_retry_started().await?;
        }
        let owner = super::super::held::Observation::for_held(self.run, &held);
        let authorization = &workspace.authorization;
        let wait_input = &launch.wait_input;
        // A persisted quota cutoff limits admission only. A controller that
        // started in time can still acknowledge until the hold or run expires.
        let observation_deadline = || {
            self.checkpoint
                .deadline()
                .map_or(held.expires_at, |limit| limit.min(held.expires_at))
        };
        let admission_deadline = || match saved.native_resume {
            Some(
                NativeResume::WaitingForStorage { deadline } | NativeResume::Preparing { deadline },
            ) => deadline.min(observation_deadline()),
            _ => observation_deadline(),
        };
        let remaining =
            |deadline: i64| Duration::from_millis(deadline.saturating_sub(now()).max(0) as u64);
        let admission_budget = |quota: Option<Instant>| {
            let original = remaining(admission_deadline());
            quota.map_or(original, |until| {
                original.min(until.saturating_duration_since(Instant::now()))
            })
        };
        let record_refusal = async |prior| {
            let owner = owner.clone();
            let revision = self.admission_revision.clone();
            self.checkpoint
                .decide(move |c, db| {
                    owner.require_resume_identity(db, c, Some(&revision))?;
                    c.native_resume_refused(prior);
                    Ok(())
                })
                .await
        };
        let mut dispatch = async |delivery: &mut Delivery| {
            if native && window.clock.is_none() {
                let sample = tokio::time::timeout(
                    admission_budget(None),
                    super::super::held::resume_clock(self.s, self.run, &held.attempt),
                );
                let mut maintenance = launch.native.as_ref().map(|turn| turn.maintenance.clone());
                window.clock = tokio::select! {
                    biased;
                    () = self.cancel.cancelled() => return Err(Error::conflict("Execution stopped before launch.")),
                    () = super::super::held::wait_for_pause(self.s, maintenance.as_mut()) => {
                        return Err(Error::coded(409, super::super::held::PAUSE_DURING_ADMISSION,
                            "Execution stopped before launch."));
                    }
                    sampled = sample => Some(sampled.map_err(|_| {
                        Error::conflict("The native continuation deadline elapsed.")
                    })??),
                };
            }
            let mut probe_first = matches!(
                delivery.waiting,
                Some(NativeResume::WaitingForStorage { .. })
            );
            let mut readiness_outage = super::super::held::TransportOutage::default();
            let mut outage_logged = false;
            let wait_expired = |quota: Option<Instant>| {
                Error::conflict(if quota.is_some() {
                    "Cairn could not confirm usable native workspace quota before resuming. Check available disk space and retry."
                } else {
                    "The native workspace stayed paused until this environment expired."
                })
            };
            loop {
                let at = Instant::now();
                let observe_before = at + remaining(observation_deadline());
                let wait_before = observe_before.min(at + admission_budget(window.quota_deadline));
                let wait_until = now().saturating_add(
                    wait_before
                        .saturating_duration_since(Instant::now())
                        .as_millis() as i64,
                );
                let mut continuation = plan.clone();
                continuation["turnId"] = delivery.turn.clone().into();
                if let Some((sample, received_at)) = &window.clock {
                    let elapsed_budget = wait_before
                        .saturating_duration_since(*received_at)
                        .as_millis() as u64;
                    continuation["resumeBeforeBootMs"] = sample
                        .boot_ms
                        .saturating_add(elapsed_budget)
                        .min(window.quota_cutoff.unwrap_or(u64::MAX))
                        .into();
                    continuation["resumeBootId"] = sample.boot_id.clone().into();
                }
                let request = Request::ResumeTurn {
                    request_id: delivery.turn.clone(),
                    turn_id: delivery.turn.clone(),
                    plan: continuation,
                };
                let readiness = if probe_first {
                    let query_before = readiness_outage.query_deadline(Instant::now());
                    Some(
                        match tokio::time::timeout_at(
                            wait_before.min(query_before),
                            super::super::held::resume_readiness(
                                self.s,
                                self.run,
                                &held.attempt,
                                &request,
                                self.cancel,
                            ),
                        )
                        .await
                        {
                            Ok(response) => response,
                            // The wait ended before the query was overdue.
                            Err(_) if wait_before < query_before && !readiness_outage.ongoing() => {
                                Err(wait_expired(window.quota_deadline))
                            }
                            Err(_) => Err(super::super::held::readiness_unreachable()),
                        },
                    )
                } else {
                    None
                };
                let (response, attempted_submission) = match readiness {
                    Some(response) if !matches!(response, Ok(Event::Accepted { .. })) => {
                        (response, false)
                    }
                    _ => {
                        let response = super::super::held::request_tracking_dispatch(
                            self.s,
                            self.run,
                            &held.attempt,
                            &request,
                            super::super::held::RequestControl {
                                attempted: Some(&mut delivery.attempted),
                                maintenance: launch
                                    .native
                                    .as_ref()
                                    .map(|turn| turn.maintenance.clone()),
                                cancel: (native || wait_input.is_some()).then_some(self.cancel),
                                // Only admission uses the shorter startup cutoff.
                                deadline: native.then_some(observe_before),
                            },
                            async || {
                                if !native && wait_input.is_none() {
                                    return Ok(());
                                }
                                if native {
                                    tokio::time::timeout_at(
                                        observe_before,
                                        authorization.recheck(),
                                    )
                                    .await
                                    .map_err(|_| {
                                        Error::conflict("The native continuation deadline elapsed.")
                                    })??;
                                } else {
                                    authorization.recheck().await?;
                                }
                                let require_dispatchable = || {
                                    if self.stopping() {
                                        return Err(Error::conflict(
                                            "Execution stopped before launch.",
                                        ));
                                    }
                                    if launch.native.as_ref().is_some_and(NativeTurn::draining) {
                                        return Err(Error::coded(
                                            409,
                                            super::super::held::PAUSE_DURING_ADMISSION,
                                            "Node maintenance interrupted native admission.",
                                        ));
                                    }
                                    if Instant::now() >= wait_before
                                        || now() >= admission_deadline()
                                    {
                                        return Err(Error::conflict(
                                            "The continuation deadline elapsed before dispatch.",
                                        ));
                                    }
                                    Ok(())
                                };
                                require_dispatchable()?;
                                if native {
                                    launch.delivery = Some(
                                        self.s.worker.native_delivery(&self.s.shutdown).await?,
                                    );
                                }
                                let owner = owner.clone();
                                let revision = self.admission_revision.clone();
                                let authorization = authorization.clone();
                                let turn = turn.clone();
                                let controller_turn = delivery.turn.clone();
                                let review_attempt = self.attempt_id.clone();
                                let wait_input = wait_input.clone();
                                let run_id = self.id.clone();
                                self.checkpoint
                                    .decide(move |c, db| {
                                        owner.authorize_current(db, Some(&revision))?;
                                        authorization.authorize_in(db)?;
                                        if native
                                            && let Some(node) =
                                                c.node_id.as_ref().and_then(Option::as_deref)
                                            && db
                                                .node_boundary(node)?
                                                .is_some_and(|node| !node["maintenance"].is_null())
                                        {
                                            return Err(Error::coded(
                                                409,
                                                super::super::held::PAUSE_DURING_ADMISSION,
                                                "Node maintenance interrupted native admission.",
                                            ));
                                        }
                                        if let Some(wait_input) = wait_input {
                                            let run = crate::error::required(
                                                db.run(&run_id)?,
                                                "Run not found",
                                            )?;
                                            wait_input.authorize(db, &run)?;
                                        }
                                        crate::review::claimed(db, &run_id, &review_attempt)?;
                                        if native {
                                            c.record_native_dispatch(
                                                turn,
                                                controller_turn,
                                                Some(wait_until),
                                            );
                                        } else {
                                            c.record_launch(turn);
                                        }
                                        Ok(())
                                    })
                                    .await?;
                                delivery.claimed = true;
                                // The writer may have waited through shutdown or the deadline.
                                require_dispatchable()?;
                                Ok(())
                            },
                        )
                        .await;
                        (response, true)
                    }
                };
                let code = response
                    .as_ref()
                    .err()
                    .and_then(|error| error.code.as_deref());
                // The node explicitly refused this request before contacting the
                // controller. Lost responses still leave the dispatch uncertain.
                if native && code == Some(RESUME_ATTACHMENTS_UNAVAILABLE) {
                    delivery.refused();
                    return Err(Error::conflict(
                        "Cairn could not prepare the attachments. The message was not sent.",
                    ));
                }
                if native && code == Some(RESUME_STAGING_FAILED) {
                    delivery.refused();
                    return Err(Error::conflict(
                        "Cairn could not prepare the environment. The message was not sent.",
                    ));
                }
                if native && code == Some(RESUME_DEADLINE_ELAPSED) {
                    delivery.refused();
                    record_refusal(delivery.waiting).await?;
                    delivery.refusal_recorded();
                    return Err(Error::conflict(
                        "The native continuation deadline or lease expired before dispatch.",
                    ));
                }
                // A readiness query never reaches the workload. Losing its answer
                // leaves the message unsent, so the wait it belongs to goes on.
                let query_lost = !attempted_submission
                    && response
                        .as_ref()
                        .is_err_and(super::super::held::observation_transport_failed);
                if query_lost && !outage_logged {
                    // An unstable node can lose every other query of a long wait.
                    outage_logged = true;
                    tracing::warn!(run = %self.id, attempt = %held.attempt, "Lost a native readiness query");
                }
                readiness_outage.observe(query_lost, Instant::now());
                // Maintenance still ends a wait whose node does not answer.
                let ask_again = readiness_outage.tolerated(Instant::now())
                    && !launch.native.as_ref().is_some_and(NativeTurn::draining);
                let observed_cutoff = match &response {
                    Ok(Event::ResumeQuotaPending {
                        retry_before_boot_ms,
                        ..
                    }) if native => Some(*retry_before_boot_ms),
                    _ if native && code == Some(RESUME_PAUSED_BY_STORAGE) => None,
                    _ if ask_again => None,
                    _ if query_lost => {
                        return Err(super::super::held::readiness_unreachable());
                    }
                    _ => return response,
                };
                // The controller refused before forwarding this request, or only
                // a readiness query was lost. A timeout or ambiguous reply to a
                // submission never authorizes another dispatch.
                delivery.refused();
                if self.checkpoint.took_idle() {
                    // Pressure can no longer release this place. An ordinary
                    // start waits for storage without one.
                    return Err(Error::conflict(
                        "The idle environment has no usable storage for this message.",
                    ));
                }
                if let Some(observed) = observed_cutoff
                    && let Some((sample, received_at)) = &window.clock
                {
                    if window.quota_cutoff.is_none() {
                        tracing::info!(run = %self.id, attempt = %held.attempt, "Waiting for native quota before continuing");
                    }
                    let cutoff = window
                        .quota_cutoff
                        .map_or(observed, |previous: u64| previous.min(observed));
                    window.quota_cutoff = Some(cutoff);
                    // The next node request uses its exact original monotonic
                    // cutoff regardless of response latency or clock skew.
                    let deadline = *received_at
                        + Duration::from_millis(
                            cutoff
                                .saturating_sub(sample.boot_ms)
                                .min(crate::microvm::plan::MAX_ENVIRONMENT_MS as u64),
                        );
                    window.quota_deadline = Some(deadline);
                }
                let budget = admission_budget(window.quota_deadline);
                delivery.waiting = Some(NativeResume::WaitingForStorage {
                    deadline: now().saturating_add(budget.as_millis() as i64),
                });
                record_refusal(delivery.waiting).await?;
                launch.delivery = None;
                delivery.refusal_recorded();
                // Only an actual submission allocates a durable dispatch ID.
                // Dry readiness checks preserve the same request without growing
                // the refusal ledger while a workspace is paused.
                probe_first = true;
                if attempted_submission {
                    delivery.turn = crate::config::id();
                }
                let retry_delay = Duration::from_millis(if readiness_outage.ongoing() {
                    1_000
                } else {
                    250
                });
                if !budget.is_zero() && !self.stopping() {
                    tokio::select! {
                        () = self.cancel.cancelled() => {},
                        () = self.s.shutdown.cancelled() => {},
                        () = tokio::time::sleep(budget.min(retry_delay)) => {}
                    }
                }
                if self.stopping() || admission_budget(window.quota_deadline).is_zero() {
                    return Err(if self.stopping() {
                        Error::conflict("Execution stopped before launch.")
                    } else if readiness_outage.ongoing() {
                        super::super::held::readiness_unreachable()
                    } else {
                        wait_expired(window.quota_deadline)
                    });
                }
            }
        };
        let mut delivery = Delivery::new(self.turn.clone(), saved.native_resume);
        let response = if antigravity && !native && wait_input.is_none() {
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => Ok(None),
                result = dispatch(&mut delivery) => result.map(Some),
            }
        } else {
            dispatch(&mut delivery).await.map(Some)
        };
        let refusal = match response {
            Err(error) if (native || delivery.claimed) && !delivery.attempted => Some(error),
            // The provider may already be running when shutdown interrupts
            // the admission reply. Start only its read-only relay. A missing
            // receipt still leaves the launch durably uncertain.
            Err(error)
                if native
                    && delivery.attempted
                    && delivery.claimed
                    && error.code.as_deref()
                        == Some(super::super::held::PAUSE_DURING_ADMISSION) =>
            {
                None
            }
            Err(_) if antigravity && self.cancel.is_cancelled() => None,
            Err(error) => return Err(error),
            Ok(None) if !delivery.attempted => {
                Some(Error::conflict("Execution stopped before launch."))
            }
            // Once the request may have left the manager, a read-only relay
            // can still collect that turn during Stop without launching one.
            Ok(None | Some(Event::Accepted { .. })) => None,
            Ok(Some(Event::Refused { message, .. })) => Some(Error::conflict(message)),
            Ok(Some(_)) => {
                return Err(Error::unavailable(
                    "Invalid environment continuation acknowledgement.",
                ));
            }
        };
        if let Some(error) = refusal {
            let id = self.id.clone();
            let review_attempt = self.attempt_id.clone();
            let has_session = self.run["sessionId"].is_string();
            let revision = self.admission_revision.clone();
            let unsent_wait = delivery.claimed && wait_input.is_some() && !delivery.attempted;
            let paused_before_dispatch = native
                && !delivery.attempted
                && error.code.as_deref() == Some(super::super::held::PAUSE_DURING_ADMISSION)
                && matches!(delivery.waiting, Some(NativeResume::Preparing { .. }));
            self.checkpoint
                .decide(move |c, db| {
                    crate::review::unstarted(db, &id, &review_attempt)?;
                    if unsent_wait {
                        owner.rollback_unsent_wait_launch(
                            db,
                            c,
                            native.then_some(delivery.turn.as_str()),
                            delivery.waiting,
                        )?;
                    } else if native {
                        owner.require_resume_identity(db, c, Some(&revision))?;
                        // Preserve a proved storage wait across a transient
                        // authorization failure. Before any refusal the
                        // regular known-unsent recovery still applies.
                        c.native_resume_refused(delivery.waiting);
                    } else {
                        c.launched_turn = c.launched_turn_before.take();
                    }
                    if paused_before_dispatch {
                        c.turn_pending = Some(true);
                    }
                    if paid_retry {
                        c.antigravity_paid_turn = None;
                    }
                    if paid_retry && has_session {
                        db.change_run(
                            &id,
                            crate::runs::RunChanges {
                                resume_available: Some(true),
                                ..Default::default()
                            },
                        )?;
                    }
                    Ok(())
                })
                .await?;
            return Err(error);
        }
        workspace.env.insert(
            "RUNNER_URL".into(),
            nodes::transport::url(self.s, &self.id).await?,
        );
        workspace.env.insert(
            "RUNNER_TOKEN".into(),
            execution::secret(&self.s.config.data_dir, "runner-secret").await?,
        );
        self.turn = delivery.turn;
        workspace
            .env
            .insert("CAIRN_PROVIDER_TURN".into(), self.turn.clone());
        workspace
            .env
            .remove(crate::runner::NATIVE_START_OBSERVE_UNTIL_ENV);
        launch.binary = current_exe()?;
        launch.args = vec!["runner-client".into(), held.attempt];
        Ok(())
    }

    /// Every execution uses the coding agent’s chat protocol.
    pub(super) async fn prepare_chat_inputs(&self) -> Result<()> {
        let s = self.s;
        if !self.run["chatExecution"].is_object() {
            return Err(Error::conflict(
                "This conversation has no saved input to run.",
            ));
        }
        private_dir(&self.directory.join("chat-input")).await?;
        if self.run["environmentExpiredAt"].is_number() {
            let run_id = self.id.clone();
            let attachments = s
                .store
                .read(move |db| {
                    let Some(chat) = db.conversation(&run_id)? else {
                        return Ok(Vec::new());
                    };
                    db.attachments(&chat.id)
                })
                .await?;
            s.prepare_chat_files(&self.id, &serde_json::to_value(attachments)?)
                .await?;
        }
        s.prepare_chat_files(&self.id, &self.run["chatExecution"]["attachments"])
            .await?;
        Ok(())
    }

    pub(super) async fn chat_plan(
        &self,
        workspace: &Workspace,
        resume: Option<&str>,
        launch: &mut Launch,
    ) -> Result<Value> {
        let s = self.s;
        let adapter = self.provider.adapter();
        if self.provider == Provider::Acp
            && (!workspace.isolated()
                || !crate::coding_agent::catalog::supports_run(
                    self.run,
                    &workspace.prepared["backend"],
                ))
        {
            return Err(Error::bad(
                "This ACP profile requires a compatible configured node.",
            ));
        }
        self.prepare_chat_inputs().await?;
        let mut run = crate::plugins::agents::with_instructions(s, self.run).await;
        if let Some(wakeup) = run["waitInputId"].as_str() {
            crate::chats::github::verify_wait_member(s, &self.id, wakeup).await?;
            let (prepared, wait_input) = s
                .store
                .read(move |db| {
                    db.read_consistent(|db| {
                        let authorization =
                            crate::chats::continuation::append_wait_input(db, &mut run)?;
                        Ok((run, authorization))
                    })
                })
                .await?;
            run = prepared;
            launch.wait_input = wait_input;
        }
        // A live node grant change can move this turn between shared and
        // isolated execution. Bind manual paths to the actual installed copies.
        let execution = &run["chatExecution"];
        if text(execution, "text").contains('$') && !run["waitInputId"].is_string() {
            let id = self.id.clone();
            let message = text(execution, "messageId").to_owned();
            let source = s
                .store
                .read(move |db| {
                    if crate::conversation_writers::person(db, &id, &message)?.is_none() {
                        return Ok(None);
                    }
                    db.conversation_message(&id, &message)
                })
                .await?;
            let input = text(execution, "text");
            if let Some(source) = source.filter(|message| input.starts_with(&message.text)) {
                let requested = crate::chats::manual_mentions(&run["snapshot"]["skills"], &source);
                let annotated = crate::chats::manual_invocation(
                    input,
                    &requested,
                    &workspace.prepared["skills"],
                )
                .ok_or_else(|| {
                    Error::conflict("A requested skill revision is unavailable in this workspace.")
                })?;
                run["chatExecution"]["text"] = annotated.into();
            }
        }
        let mut chat = run_output::chat_plan(
            &run,
            &workspace.prepared,
            &self.directory,
            &workspace.mcp,
            resume,
        )?;
        crate::review::prepare(s, &self.id, &mut chat).await?;
        chat["runId"] = self.id.clone().into();
        chat["attemptId"] = self.attempt_id.clone().into();
        if let Some(history) = self
            .checkpoint
            .read(|saved| saved.native_history.clone())
            .await
        {
            if workspace.prepared["backend"] != "native" {
                return Err(Error::conflict(NativeResume::UNCERTAIN_MESSAGE));
            }
            history.configure(&run, &mut chat)?;
        } else if self.provider == Provider::Codex
            && self
                .checkpoint
                .read(|saved| saved.resumes_paused_native_input(&run))
                .await
        {
            chat["codexRequireSavedInput"] = true.into();
        }

        if self.provider.uses_acp_receipts() {
            self.checkpoint
                .read(|saved| saved.authorize_antigravity_input(&mut chat, resume.is_some()))
                .await?;
        }
        if chat["antigravityRetryAuthorized"] == false
            && chat["antigravityRetryAttempt"].is_number()
        {
            chat["antigravityPreviousAttempt"] = self
                .checkpoint
                .read(|saved| {
                    saved
                        .progress
                        .as_ref()
                        .map(|progress| progress.execution_id.clone())
                })
                .await
                .into();
        }
        adapter
            .configure_plan(s, &mut chat, self.account.as_ref())
            .await?;
        if run["snapshot"]["delegation"] == "comparison" {
            crate::delegation::comparison::stage_model(s, &run, &chat).await?;
        }
        launch.binary = current_exe()?;
        launch.args = vec!["chat".into(), adapter.binary(&s.config).to_owned()];
        // Isolated launches attach the hint only to the final chat field,
        // keeping the legacy copy in the runner prompt unchanged.
        if !workspace.isolated()
            && let Some(receipts) = s
                .worker
                .take_codex_receipts(&s.store, &self.id, &chat, &chat)
                .await
        {
            chat["codexReceipts"] = receipts;
        }
        launch.prompt = chat.to_string();
        Ok(chat)
    }

    /// Places the run on a node and routes the launch through its isolated runner.
    pub(super) async fn prepare_runner(
        &mut self,
        workspace: &mut Workspace,
        resume: Option<&str>,
        chat: Value,
        launch: &mut Launch,
        phase: &mut LaunchPhase,
    ) -> Result<()> {
        let s = self.s;
        let mut timing = Operation::new("runner_prepare", &self.id, "placement");
        let (runner, placement) = match self.reservation.take() {
            Some(reservation) => reservation,
            None => {
                let runner = crate::config::id();
                let mut admission = s.store.run(&self.id).await?;
                admission["environmentAdmissionRevision"] = self.admission_revision.clone();
                let placement = if workspace.prepared["backend"] == "native" {
                    placement::reserve_prepared(
                        s,
                        &admission,
                        &runner,
                        &self.directory,
                        &workspace.prepared,
                        &workspace.authorization,
                    )
                    .await?
                } else {
                    placement::reserve(s, &admission, &runner).await?
                };
                (runner, placement)
            }
        };
        self.reservation = Some((runner.clone(), placement.clone()));
        // Publish the maintenance receiver before the attempt becomes visible.
        if workspace.prepared["backend"] == "native" {
            launch.native = Some(NativeTurn::register(s, &runner).await);
        }
        timing.next("materialize");
        workspace.authorization.recheck().await?;
        let node_id = placement["nodeId"].as_str().map(str::to_owned);
        let runtime_id = placement["runtimeId"].clone();
        let state = s.store.run_state(&self.id).await?;
        let publication = workspace.authorization.clone();
        let admitted_run = self.id.clone();
        let admitted_attempt = runner.clone();
        let admitted_revision = self.admission_revision.clone();
        self.checkpoint
            .update_and_publish(
                |c| {
                    c.bind_paid_admission(&runner, &state);
                    c.turn_pending = None;
                    c.recovery_deadline_ms = None;
                    c.codex_close_lease_until = None;
                    c.terminal_code = None;
                    c.provider_failed = None;
                    c.node_id = Some(node_id);
                    c.runtime_id = Some(Some(runtime_id));
                    c.fixed_destination_admission =
                        (placement["fixedDestination"] == true).then_some(true);
                    c.automatic_backend_admission =
                        (placement["automaticBackend"] == true).then_some(true);
                },
                move |db| {
                    publication.authorize_in(db)?;
                    placement::publish_admission(
                        db,
                        &admitted_run,
                        &admitted_attempt,
                        &admitted_revision,
                    )
                },
            )
            .await?;
        // The persisted checkpoint now owns fencing/release on subsequent errors.
        *phase = LaunchPhase::Admitted;
        self.reservation = None;
        drop(self.preparation.take());
        s.worker.notify();
        crate::admission_priority::log_wait(&s.store, &self.id).await;
        timing.next("plan");
        let preparation = async {
            self.write_runner_plan(workspace, &runner, &placement, resume, chat, launch)
                .await?;
            timing.next("remote_prepare");
            let runner_url = nodes::transport::url(s, &self.id).await?;
            if placement["nodeId"] != nodes::LOCAL_NODE_ID {
                self.prepare_remote(
                    &runner_url,
                    &runner,
                    text(&placement, "nodeId"),
                    &workspace.authorization,
                )
                .await?;
            }
            workspace.authorization.recheck().await?;
            Ok(runner_url)
        };
        let runner_url = self
            .guard_native_preparation(launch.native.as_ref(), Box::pin(preparation))
            .await?;
        timing.next("placement_commit");
        let publication = workspace.authorization.clone();
        let run_id = self.id.clone();
        let revision = self.admission_revision.clone();
        let changes = crate::nodes::run_placement::PlacementChanges {
            node_id: Some(serde_json::from_value(placement["nodeId"].clone())?),
            resources: Some(serde_json::from_value(placement["resources"].clone())?),
            node_state: Some(None),
            ..Default::default()
        };
        s.store
            .transaction(move |db| {
                let current = db
                    .run(&run_id)?
                    .ok_or_else(|| Error::not_found("Run not found"))?;
                crate::environment_expiration::require_admission_revision(&current, &revision)?;
                publication.authorize_in(db)?;
                db.update_run_placement(&run_id, changes)
            })
            .await?;
        let runner_token = execution::secret(&s.config.data_dir, "runner-secret").await?;
        workspace.env.insert("RUNNER_URL".into(), runner_url);
        workspace.env.insert("RUNNER_TOKEN".into(), runner_token);
        workspace
            .env
            .insert("CAIRN_PROVIDER_TURN".into(), self.turn.clone());
        let plan_path = nodes::workspace::runner_plan_path(s, &runner);
        let plan = nodes::workspace::read_runner_plan(&plan_path).await?;
        let observer_key = crate::runner::NATIVE_START_OBSERVE_UNTIL_ENV;
        workspace.env.remove(observer_key);
        if plan["nativeRecoveryBeforeBootMs"].is_u64()
            && let Some(until) = self
                .checkpoint
                .read(|saved| saved.native_resume.and_then(NativeResume::preparing_until))
                .await
        {
            // The replacement can wait through generic pauses under its original
            // startup cutoff. A short readout grace covers a start at that edge.
            let grace = until.saturating_add(30_000);
            let observe_until = self
                .checkpoint
                .deadline()
                .map_or(grace, |deadline| deadline.min(grace));
            workspace
                .env
                .insert(observer_key.into(), observe_until.to_string());
        }
        launch.binary = current_exe()?;
        launch.args = vec!["runner-client".into(), runner];
        timing.finish();
        Ok(())
    }

    pub(super) async fn write_runner_plan(
        &self,
        workspace: &Workspace,
        runner: &str,
        placement: &Value,
        resume: Option<&str>,
        mut chat: Value,
        launch: &Launch,
    ) -> Result<()> {
        let s = self.s;
        let prepared = &workspace.prepared;
        // Only a remote native node can request the archives. A VM, or a runner
        // reading the manager's own directory, needs the project files.
        if prepared["projectRoot"].is_string()
            && (prepared["backend"] != "native" || placement["nodeId"] == nodes::LOCAL_NODE_ID)
        {
            crate::project_archives::materialize_all(
                s,
                &self.id,
                Path::new(text(prepared, "projectRoot")),
                &prepared["workspaces"],
            )
            .await?;
            workspace.authorization.recheck().await?;
        }
        let plans = s.config.data_dir.join("runner-plans");
        private_dir(&plans).await?;
        let mut imports = prepared["mounts"].as_array().unwrap().clone();
        imports.push(json!({
            "source": self.directory.join("chat-input"),
            "target": "/run/cairn-chat",
            "readOnly": true,
        }));
        let mut context = crate::plugins::agents::with_instructions(s, self.run).await;
        context["snapshot"]["skills"] = run_output::prepared_skills(self.run, prepared);
        context["nativeMode"] = placement["nativeMode"].clone();
        context["nativeWindows"] = on_windows(s, text(placement, "nodeId")).await?.into();
        if prepared["backend"] == "native" {
            run_output::native_chat_privileges(&mut chat, &context, prepared);
            let id = self.id.clone();
            let reports = s
                .store
                .read(move |db| super::super::held::foreground_recovery_context(db, &id))
                .await?;
            if !reports.is_empty() {
                chat["instructions"] = format!(
                    "{}\n\nCairn diagnostics from a previous native attempt. Verify current capacity before retrying.\n{}",
                    text(&chat, "instructions"),
                    reports.join("\n"),
                ).into();
            }
        }
        let prompt = if resume.is_some() && launch.wait_input.is_none() {
            launch.prompt.clone()
        } else {
            run_output::prompt(&context, false)
        };
        let prompt = if prepared["backend"] == "native" {
            format!("{}\n\n{prompt}", run_output::native_privileges(&context))
        } else {
            prompt
        };
        let storage_node = text(placement, "nodeId");
        crate::mcps::fit_browser(s, &mut chat, &prepared["backend"], Some(storage_node)).await?;
        let node_storage = if prepared["backend"] == "native" {
            let (run, attempt, placement) = (self.id.clone(), runner.to_owned(), placement.clone());
            s.store
                .transaction(move |db| {
                    nodes::native_mode::acknowledge_plan(db, &run, &attempt, &placement)
                })
                .await?
        } else {
            s.store
                .node_boundary(storage_node)
                .await?
                .unwrap_or_default()["storage"]
                .clone()
        };
        let storage_policy = crate::storage::policy::for_node(&node_storage)?;
        s.store
            .update_run_boundary(
                &self.id,
                json!({ "storage": { "mode": crate::storage::status::StorageMode::of_backend(prepared["backend"] == "native") } }),
            )
            .await?;
        placement::renew_local(s, &self.id).await?;
        let resume_workspace = resume.is_some()
            || self
                .checkpoint
                .read(|saved| saved.workspace_initialized == Some(true))
                .await;
        // The original hold has been retired. Its replacement keeps the old
        // admission deadline while verifying quota.
        let mut native_recovery_before_boot_ms = None;
        let mut native_recovery_boot_id = None;
        let mut native_resume_quota_required = None;
        if prepared["backend"] == "native"
            && let Some((until, expired)) = self
                .checkpoint
                .read(|saved| {
                    let until = saved.native_resume?.preparing_until()?;
                    let reason = "The original native continuation deadline elapsed.";
                    Some((until, saved.native_start_failure(reason)))
                })
                .await
        {
            let until = self
                .checkpoint
                .deadline()
                .map_or(until, |deadline| deadline.min(until));
            let budget = Duration::from_millis(until.saturating_sub(now()).max(0) as u64);
            let local_deadline = tokio::time::Instant::now() + budget;
            let (sample, received_at) = tokio::time::timeout_at(
                local_deadline,
                super::super::held::resume_clock(s, self.run, runner),
            )
            .await
            .map_err(|_| Error::conflict(expired))??;
            let boot_budget = local_deadline
                .saturating_duration_since(received_at)
                .as_millis() as u64;
            native_recovery_before_boot_ms = Some(sample.boot_ms.saturating_add(boot_budget));
            native_recovery_boot_id = Some(sample.boot_id);
            native_resume_quota_required = self
                .checkpoint
                .read(|saved| saved.native_resume_quota_required)
                .await;
        }
        let mut plan = RunnerPlan {
            id: runner,
            run_id: &self.id,
            resume_workspace,
            args: &launch.args,
            cwd: &prepared["cwd"],
            project_root: &prepared["projectRoot"],
            prompt,
            imports,
            expires: Some(crate::microvm::plan::execution_deadline(
                self.checkpoint.deadline(),
                now(),
            )),
            sandbox: policy(&self.run["snapshot"]["agent"])["sandbox"].clone(),
            mcp_env: &workspace.mcp["env"],
            resources: &placement["resources"],
            node_lease_required: true,
            native_mode: placement["nativeMode"].clone(),
            build_cache: crate::build_cache::for_turn(
                s,
                self.run,
                &prepared["backend"],
                &placement["nativeMode"],
                placement["nodeId"].as_str(),
            )
            .await?,
            backend: &prepared["backend"],
            runtime_id: &placement["runtimeId"],
            storage: RunnerStorage {
                owner: &self.id,
                policy: storage_policy,
            },
            chat,
            wait_input_authorization: launch.wait_input.as_ref(),
            requires_project_archives: (prepared["backend"] == "native"
                && placement["requiresProjectArchives"] == true)
                .then_some(true),
            full_native_seed: (placement["fullNativeSeed"] == true).then_some(true),
            archive_only: (placement["archiveOnly"] == true).then_some(true),
            turn_id: self.turn.as_str(),
            native_recovery_before_boot_ms,
            native_recovery_boot_id,
            native_resume_quota_required,
        };
        if let Some(receipts) = s
            .worker
            .take_codex_receipts(&s.store, &self.id, &plan.chat, &plan)
            .await
        {
            plan.chat["codexReceipts"] = receipts;
        }

        workspace.authorization.recheck().await?;
        atomic_write(
            &plans.join(format!("{runner}.json")),
            &serde_json::to_vec(&plan)?,
        )
        .await
    }

    /// The published placement owns cleanup, but its supervisor cannot start
    /// until the plan and the remote workspace are both ready. Observe the
    /// drain here before maintenance falls back to deleting the transfer.
    pub(super) async fn guard_native_preparation<T>(
        &self,
        native: Option<&NativeTurn>,
        preparation: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        let Some(native) = native else {
            return preparation.await;
        };
        let mut maintenance = native.maintenance.clone();
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => Err(Error::conflict("Execution stopped before launch.")),
            () = super::super::held::wait_for_pause(self.s, Some(&mut maintenance)) => {
                self.checkpoint.update(|saved| {
                    if saved.runner_id() == Some(native.runner.as_str()) {
                        saved.defer_native_admission();
                    }
                }).await?;
                Err(Error::coded(
                    409,
                    super::super::held::PAUSE_DURING_ADMISSION,
                    "Node maintenance interrupted native admission.",
                ))
            }
            result = preparation => result,
        }
    }

    pub(super) async fn prepare_remote(
        &self,
        runner_url: &str,
        runner: &str,
        node_id: &str,
        authorization: &crate::plugins::run_credentials::Authorization,
    ) -> Result<()> {
        let stage = self.stage_remote_workspace(runner_url, runner, node_id, authorization);
        let Some((deadline, expired)) = self
            .checkpoint
            .read(|saved| {
                let deadline = saved.native_resume?.preparing_until()?;
                Some((
                    deadline,
                    saved.native_start_failure(NativeResume::PREPARATION_EXPIRED),
                ))
            })
            .await
        else {
            return stage.await;
        };
        let deadline = self
            .checkpoint
            .deadline()
            .map_or(deadline, |limit| limit.min(deadline));
        let remaining = Duration::from_millis(deadline.saturating_sub(now()).max(0) as u64);
        if remaining.is_zero() {
            return Err(Error::conflict(expired));
        }
        // The persisted placement owns fencing even if the request has
        // started staging files on the node when this future is dropped.
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => Err(Error::conflict("Execution stopped before launch.")),
            () = self.s.shutdown.cancelled() => Err(Error::conflict("Execution stopped before launch.")),
            () = tokio::time::sleep(remaining) => Err(Error::conflict(expired)),
            result = stage => result,
        }
    }

    async fn stage_remote_workspace(
        &self,
        runner_url: &str,
        runner: &str,
        node_id: &str,
        authorization: &crate::plugins::run_credentials::Authorization,
    ) -> Result<()> {
        let s = self.s;
        let secret = execution::secret(&s.config.data_dir, "runner-secret").await?;
        authorization.recheck().await?;
        let response = s
            .http
            .post(format!("{runner_url}/prepare/{runner}"))
            .bearer_auth(secret)
            .timeout(Duration::from_secs(300))
            .send()
            .await
            .map_err(|_| Error::unavailable("Remote workspace preparation interrupted."))?;
        authorization.recheck().await?;
        if !response.status().is_success() {
            let status = response.status().as_u16();
            if crate::native::policy::native(&self.run["snapshot"]["agent"])
                && native_ingress_refused(response).await
            {
                let runner = runner.to_owned();
                let node_id = node_id.to_owned();
                let authorization = authorization.clone();
                self.checkpoint
                    .decide(move |c, db| {
                        authorization.authorize_in(db)?;
                        if c.runner_id() != Some(runner.as_str())
                            || c.node_id.as_ref().and_then(Option::as_deref)
                                != Some(node_id.as_str())
                        {
                            return Err(Error::conflict("Preparation attempt changed."));
                        }
                        if !c.launched() && c.process().is_none() {
                            c.start_rejected = Some(true);
                            c.native_preparation_refused_at = Some(now());
                        }
                        Ok(())
                    })
                    .await?;
                return Err(Error::coded(
                    503,
                    crate::native::ingress::CAPACITY_REFUSAL,
                    format!(
                        "{} can stage this native workspace yet. Waiting for a new measurement of the staging reserve and shared disk budget. Source files are preserved.",
                        placement::NO_CAPACITY,
                    ),
                ));
            }
            if status == 504 {
                return Err(Error::unavailable(
                    "Remote workspace preparation timed out after 280 seconds; source files are preserved.",
                ));
            }
            return Err(Error::new(
                status,
                format!(
                    "Remote workspace preparation failed (HTTP {status}); source files are preserved.",
                ),
            ));
        }
        let stamp = response
            .json::<nodes::disk_capacity::PoolStamp>()
            .await
            .ok();
        let message = format!("Executing on node {node_id}");
        let run = self.id.clone();
        let runner = runner.to_owned();
        s.store
            .transaction(move |db| {
                if let Some(stamp) = stamp {
                    nodes::disk_capacity::confirm_stage(db, &runner, &stamp)?;
                }
                db.event(&run, &EventKind::Status, &message, None)
            })
            .await
    }

    /// Publish the idle supervisor and claim the turn in the same transaction
    /// as the final authorization. No stale claim can spend a retry or a wait.
    pub(super) async fn publish_launch(
        &mut self,
        workspace: &Workspace,
        identity: Option<recovery::ProcessIdentity>,
        wait_input: Option<crate::chats::continuation::WaitInputAuthorization>,
        admission: Option<NativeAdmission>,
        options: RelayOptions,
    ) -> Result<()> {
        if let Some(wakeup) = self.run["waitInputId"].as_str() {
            crate::chats::github::verify_wait_member(self.s, &self.id, wakeup).await?;
        }
        let RelayOptions {
            paid_retry,
            manual_antigravity_resume,
            replacing_account,
        } = options;
        let controller_turn = workspace.env.get("CAIRN_PROVIDER_TURN");
        let (codex_turn, antigravity_turn) = match self.provider {
            Provider::Codex if workspace.prepared["backend"] == "firecracker" => {
                (controller_turn.cloned(), None)
            }
            Provider::Antigravity | Provider::Acp => (None, controller_turn.cloned()),
            _ => (None, None),
        };
        let launched_turn = if paid_retry {
            antigravity_execution_id(self.run).map(str::to_owned)
        } else {
            launched_turn(self.run)
        };
        let observed_turn = crate::waits::execution_id(self.run)
            .as_str()
            .map(str::to_owned);
        let execution_patch = self.run["chatExecution"].is_object().then(|| {
            let mut execution = self.run["chatExecution"].clone();
            execution["recovery"] = true.into();
            json!({ "chatExecution": execution })
        });
        let run_id = self.id.clone();
        let launched_at = now();
        let authorization = workspace.authorization.clone();
        let revision = self.admission_revision.clone();
        let retained = self.retained;
        let turn = self.turn.clone();
        let execution_id = self.attempt_id.clone();
        let native_codex =
            self.provider == Provider::Codex && workspace.prepared["backend"] == "native";
        let controller_turn = controller_turn.cloned();
        let message = text(&self.run["chatExecution"], "messageId").to_owned();

        let retry_attempt = self.run["retry"]["attempt"].as_u64();
        let construction = self
            .checkpoint
            .decide(move |c, db| {
                let construction = if retained {
                    None
                } else {
                    let current = run_at_revision(db, &run_id, &revision)?;
                    let built = idle::identity(&current);
                    authorization.authorize_in(db)?;
                    if !current["cancelRequestedAt"].is_null() {
                        return Err(Error::conflict("Execution stopped before launch."));
                    }
                    if let Some(history) = &c.native_history {
                        if !history.matches(&current) {
                            return Err(Error::conflict(NativeResume::UNCERTAIN_MESSAGE));
                        }
                        if crate::chats::conversation(db, &run_id)?.paused {
                            c.defer_native_admission();
                            return Ok(Err(Error::coded(
                                409,
                                super::super::held::PAUSE_DURING_ADMISSION,
                                "Execution stopped before launch.",
                            )));
                        }
                    }
                    if let Some(wait_input) = wait_input {
                        wait_input.authorize(db, &current)?;
                    }
                    if let Some(deadline) = admission
                        .as_ref()
                        .and_then(|native| native.recovery_deadline)
                    {
                        let preparing = c.native_resume.and_then(NativeResume::preparing_until);
                        if preparing != Some(deadline) || now() >= deadline {
                            return Err(Error::conflict(c.native_start_failure(
                                "Recovered native continuation is no longer available for launch.",
                            )));
                        }
                    }
                    if let Some(native) = &admission
                        && !native_admission_ready(db, &run_id, c, &native.runner)?
                    {
                        // Commit the deferral, without claiming a launch or spending a retry.
                        return Ok(Err(Error::coded(
                            409,
                            super::super::held::PAUSE_DURING_ADMISSION,
                            "Node maintenance interrupted native admission.",
                        )));
                    }
                    if paid_retry {
                        let paid_turn = launched_turn
                            .clone()
                            .ok_or_else(|| Error::conflict("Missing Antigravity retry turn."))?;
                        if !claim_paid_retry(db, c, &run_id, paid_turn, retry_attempt)? {
                            return Ok(Err(Error::conflict(
                                crate::run_retry::CHAT_RECOVERY_EXPIRED,
                            )));
                        }
                    }
                    crate::review::claimed(db, &run_id, &execution_id)?;
                    if let Some(native) = admission.as_ref().filter(|native| native.replacement) {
                        c.record_native_dispatch(launched_turn, turn, native.recovery_deadline);
                    } else {
                        c.record_launch(launched_turn);

                        // The controller can prove a first launch unsent only by
                        // its wire turn. Persist it alongside the message claim.
                        if admission.is_some()
                            && !c.wait_launch_claimed(&current)
                            && current["chatExecution"]["operation"].is_null()
                            && c.launched_turn.as_deref().is_some_and(|id| !id.is_empty())
                        {
                            c.native_initial_turn = Some(turn);
                        }
                    }
                    Some(built)
                };

                if manual_antigravity_resume
                    && !c.bind_manual_antigravity_resume(&message, &execution_id)
                {
                    return Err(Error::conflict("Antigravity Resume authorization changed."));
                }

                c.progress = Some(super::super::progress::Progress::launched(
                    execution_id,
                    c.runner_id().map(str::to_owned),
                    identity.clone(),
                    observed_turn,
                    launched_at,
                ));
                c.process = Some(identity);
                c.retained_completion = None;
                c.turn_pending = None;
                c.recovery_deadline_ms = None;
                c.codex_close_lease_until = None;
                c.start_rejected = Some(false);
                c.capacity_retry_at = None;
                c.native_preparation_refused_at = None;
                c.output_interrupted = None;
                c.provider_failure_attempt = None;
                c.antigravity_retry_execution = None;
                c.native_codex_turn = native_codex.then_some(controller_turn).flatten();
                c.codex_quota = None;
                c.controller_turn_id = codex_turn;
                c.antigravity_controller_turn = antigravity_turn;
                c.turn_failure_confirmed = None;
                c.reset_finalization_observation();
                c.retry_cause = Some(None);
                c.completed = Some(false);
                c.terminal_code = None;
                c.last_error = Some(None);

                if let Some(patch) = execution_patch {
                    db.update_run_boundary(&run_id, &patch)?;
                }
                if replacing_account {
                    // Account rotation keeps the run and turn. The new
                    // adapter owns a fresh activity window and inventory.
                    db.update_run_boundary(
                        &run_id,
                        &json!({
                            "providerBackgroundTasks": null,
                            "providerUnfinishedTools": null,
                            "providerTurnTerminal": null,
                        }),
                    )?;
                }
                Ok(Ok(construction))
            })
            .await??;
        if let Some(built) = construction {
            self.construction = Some(built);
        }
        if self.run["chatExecution"].is_object() {
            self.run["chatExecution"]["recovery"] = true.into();
        }
        Ok(())
    }

    pub(super) async fn authorize_relay(
        &self,
        workspace: &Workspace,
        phase: LaunchPhase,
    ) -> Result<()> {
        let mut result = workspace.authorization.recheck().await;
        // A submitted native turn must drain its pause receipt during
        // shutdown. Refresh only the observer proof, never the dispatch.
        while self.retained
            && phase == LaunchPhase::Submitted
            && !self.cancel.is_cancelled()
            && !self.checkpoint.expired()
            && (!self.s.shutdown.is_cancelled() || workspace.prepared["backend"] == "native")
            && result
                .as_ref()
                .is_err_and(|error| error.stale_agent_revision)
        {
            result = workspace.authorization.recheck_relay(self.run).await;
        }
        result
    }

    /// Launches the supervised process and records its output until it exits.
    pub(super) async fn supervise(
        &mut self,
        workspace: &Workspace,
        launch: Launch,
        log_total: &mut usize,
        phase: &mut LaunchPhase,
        options: RelayOptions,
    ) -> Result<Exit> {
        let attempt = output::Attempt {
            previously_launched: self.checkpoint.read(RunCheckpoint::launched).await,
            // The local chat wrapper and both runner protocols emit this
            // adapter's normalized events for Antigravity executions.
            antigravity_adapter: self.provider.uses_acp_receipts(),
        };
        let native = launch.native;
        let mut delivery = launch.delivery;
        let admission = if !self.retained && workspace.prepared["backend"] == "native" {
            let runner = native
                .as_ref()
                .ok_or_else(|| Error::conflict("Missing native runner."))?
                .runner
                .clone();
            let (recovery_deadline, paused_input) = self
                .checkpoint
                .read(|saved| {
                    (
                        saved.native_resume.and_then(NativeResume::preparing_until),
                        saved.resumes_paused_native_input(self.run),
                    )
                })
                .await;
            Some(NativeAdmission {
                runner,
                replacement: recovery_deadline.is_some() || paused_input,
                recovery_deadline,
            })
        } else {
            None
        };
        let controller_turn = workspace.env.get("CAIRN_PROVIDER_TURN");
        let observe_retained_native = self.retained && native.is_some();
        let retained_stop = if self.retained
            && self.provider.uses_acp_receipts()
            && let Some(turn) = controller_turn
        {
            crate::validation::uuid(turn)?;
            let runner = launch
                .args
                .get(1)
                .ok_or_else(|| Error::conflict("Missing retained runner identity."))?;
            let url = workspace
                .env
                .get("RUNNER_URL")
                .ok_or_else(|| Error::conflict("Missing retained runner URL."))?;
            let token = workspace
                .env
                .get("RUNNER_TOKEN")
                .ok_or_else(|| Error::conflict("Missing retained runner credential."))?;
            Some(
                self.s
                    .http
                    .delete(format!("{url}/runs/{runner}?turn={turn}"))
                    .bearer_auth(token),
            )
        } else {
            None
        };
        self.authorize_relay(workspace, *phase).await?;
        let mut relay_env = workspace.env.clone();
        if self.run["diskWait"].is_object() && workspace.isolated() {
            relay_env.insert(crate::runner::DISK_WAIT_ENV.into(), "1".into());
        }
        relay_env.remove(crate::runner::MANAGED_CODEX_RUN_ENV);
        relay_env.remove(crate::runner::MANAGED_CODEX_RECOVERY_DIR_ENV);
        relay_env.remove(crate::runner::MANAGED_ANTIGRAVITY_STOP_DRAIN_ENV);
        relay_env.remove(crate::runner::RETAINED_TURN_RELAY_ENV);
        if retained_stop.is_some() || observe_retained_native {
            relay_env.insert(crate::runner::RETAINED_TURN_RELAY_ENV.into(), "1".into());
        }
        if self.provider.uses_acp_receipts() && workspace.isolated() {
            relay_env.insert(
                crate::runner::MANAGED_ANTIGRAVITY_STOP_DRAIN_ENV.into(),
                "1".into(),
            );
        }
        if self.provider == Provider::Codex && controller_turn.is_some() {
            relay_env.insert(crate::runner::MANAGED_CODEX_RUN_ENV.into(), self.id.clone());
            relay_env.insert(
                crate::runner::MANAGED_CODEX_RECOVERY_DIR_ENV.into(),
                self.s.config.data_dir.to_string_lossy().into_owned(),
            );
        }
        // An isolated relay works from its plan. The manager may hold the
        // project only as an archive, without the directory the node will use.
        let directory = if workspace.isolated() {
            self.directory.as_path()
        } else {
            workspace.cwd()
        };
        let mut child =
            Supervised::spawn(&launch.binary, &launch.args, &relay_env, directory).await?;
        let identity = recovery::process_identity(child.child.id().unwrap()).await?;
        // A retained native turn already has a remote owner. Even during
        // maintenance its relay must collect the final output and receipt.
        let drain_stop = retained_stop.is_some() && self.cancel.is_cancelled();
        let drain_pause = observe_retained_native && !self.cancel.is_cancelled();
        if self.stopping() && !drain_stop && !drain_pause {
            child.stop().await;
            if admission.is_some() {
                self.checkpoint
                    .update(RunCheckpoint::defer_native_admission)
                    .await?;
            }
            return Err(Error::conflict("Execution stopped before launch."));
        }

        // The supervisor cannot start a provider until it receives start.
        // Recheck asynchronous grants while idle, then publish the launch
        // and its local authorization together. A stale revision rolls back
        // the entire claim before any paid or manual retry is consumed.
        if let Err(error) = self.authorize_relay(workspace, *phase).await {
            child.stop().await;
            return Err(error);
        }
        if admission.as_ref().is_some_and(|native| native.replacement) {
            match self.s.worker.native_delivery(&self.s.shutdown).await {
                Ok(token) => delivery = Some(token),
                Err(error) => {
                    child.stop().await;
                    self.checkpoint
                        .update(RunCheckpoint::defer_native_admission)
                        .await?;
                    return Err(error);
                }
            }
        }
        let claim_at_start = admission.is_some() || (!self.retained && launch.wait_input.is_some());
        if let Err(error) = self
            .publish_launch(
                workspace,
                identity,
                launch.wait_input,
                admission.clone(),
                options,
            )
            .await
        {
            child.stop().await;
            return Err(error);
        }
        if self.stopping()
            && !(retained_stop.is_some() && self.cancel.is_cancelled())
            && !(observe_retained_native && !self.cancel.is_cancelled())
            && !claim_at_start
        {
            child.stop().await;
            self.record_unstarted_relay(attempt, claim_at_start, admission)
                .await?;
            return Err(Error::conflict("Execution stopped before launch."));
        }
        let stdout = child.child.stdout.take().unwrap();
        let stderr = child.child.stderr.take().unwrap();
        let (telemetry, reports) = output::Publisher::channel(&self.id, &self.attempt_id);
        let (tx, mut events) = mpsc::channel(32);
        let out = AbortOnDropHandle::new(tokio::spawn(output::read_output(
            stdout,
            false,
            tx.clone(),
            self.sensitive.snapshot().as_ref().clone(),
        )));
        let observed = self.observation.as_ref().is_some_and(Observation::active);
        let err = AbortOnDropHandle::new(tokio::spawn(async move {
            if observed {
                output::read_diagnostics(stderr, tx, Some(telemetry)).await;
            } else {
                output::read_output(stderr, true, tx, Vec::new()).await;
            }
        }));
        let start = async {
            *phase = LaunchPhase::Submitted;
            if claim_at_start {
                return start_after_admission(
                    self.s,
                    self.cancel,
                    native.as_ref(),
                    &mut child,
                    launch.prompt,
                )
                .await;
            }
            child.start(launch.prompt).await
        };
        if let Err(error) = start.await {
            self.revoke_output_scope();
            child.stop().await;
            close_output_readers(out, err, true).await;
            // A failed control write never delivered the terminating
            // newline of the start command to the supervisor.
            self.record_unstarted_relay(attempt, claim_at_start, admission)
                .await?;
            return Err(error);
        }
        let span = tracing::info_span!(target: "cairn_performance", "agent_attempt", run_id = self.id, attempt_id = self.attempt_id);
        let result = Box::pin(self.wait(
            &mut child,
            &mut events,
            log_total,
            attempt,
            observed.then_some(reports),
            RelayControl {
                delivery,
                native,
                retained_stop,
            },
        ))
        .instrument(span)
        .await;
        if result.is_err() {
            self.revoke_output_scope();
            child.stop().await;
        }
        close_output_readers(out, err, result.is_err()).await;
        result
    }

    pub(super) async fn record_unstarted_relay(
        &self,
        attempt: output::Attempt,
        claim_at_start: bool,
        admission: Option<NativeAdmission>,
    ) -> Result<()> {
        // A retained turn can already be running remotely before the local
        // supervisor receives its start signal for the relay.
        if self.retained || !(attempt.antigravity_adapter || claim_at_start) {
            return Ok(());
        }

        let id = self.id.clone();
        let execution = self.attempt_id.clone();
        self.checkpoint
            .decide(move |saved, db| {
                if saved
                    .progress
                    .as_ref()
                    .is_none_or(|progress| progress.execution_id != execution)
                {
                    return Err(Error::conflict("Execution changed before launch rollback."));
                }

                crate::review::unstarted(db, &id, &execution)?;
                if attempt.antigravity_adapter {
                    saved.restore_unstarted_antigravity_stop(
                        db,
                        &id,
                        &execution,
                        attempt.previously_launched,
                    )?;
                    saved.restore_rejected_manual_antigravity_resume();
                } else {
                    saved.launched = Some(attempt.previously_launched);
                    saved.launched_turn = saved.launched_turn_before.take();
                }
                if let Some(native) = admission {
                    saved.native_initial_turn = None;
                    saved.defer_native_admission();
                    if native.replacement {
                        saved.restore_paused_native_preparation();
                        saved.native_resume = native
                            .recovery_deadline
                            .map(|deadline| NativeResume::Preparing { deadline });
                        saved.native_recovery_turn = None;
                    }
                }
                Ok(())
            })
            .await
    }

    pub(super) async fn mark_paid_retry_started(&self) -> Result<()> {
        let id = self.id.clone();
        let turn = antigravity_execution_id(self.run)
            .ok_or_else(|| Error::conflict("Missing Antigravity retry turn."))?
            .to_owned();
        let attempt = self.run["retry"]["attempt"].as_u64();
        let launched = self
            .checkpoint
            .decide(move |saved, db| claim_paid_retry(db, saved, &id, turn, attempt))
            .await?;
        if !launched {
            return Err(Error::conflict(crate::run_retry::CHAT_RECOVERY_EXPIRED));
        }
        Ok(())
    }

    pub(super) async fn close_account_output(&mut self, broker: Option<broker::Broker>) {
        self.revoke_output_scope();
        if let Some(broker) = broker {
            broker.close().await;
        }
        self.observation.take();
    }

    pub(super) fn revoke_output_scope(&self) {
        if let Some(observation) = &self.observation {
            observation.revoke();
        }
    }

    pub(super) async fn wait(
        &mut self,
        child: &mut Supervised,
        events: &mut mpsc::Receiver<output::Output>,
        log_total: &mut usize,
        attempt: output::Attempt,
        mut reports: Option<output::Reports>,
        control: RelayControl,
    ) -> Result<Exit> {
        let s = self.s;
        let cancel = self.cancel;
        let mut exit = Exit::default();
        let mut events = output::Queue {
            receiver: events,
            pending: None,
        };
        let mut open = true;
        let mut activity = Activity::new(&self.id, &self.attempt_id, "worker", self.provider);
        let mut heartbeat = crate::performance::heartbeat();
        let mut timeout = tokio::time::interval(Duration::from_millis(250));
        timeout.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let (managed_codex, dispatched) = self
            .checkpoint
            .read(|saved| {
                let managed =
                    saved.controller_turn_id.is_some() || saved.native_codex_turn.is_some();
                (managed, saved.native_resume)
            })
            .await;
        let RelayControl {
            mut delivery,
            mut native,
            mut retained_stop,
        } = control;
        let mut paused = None;
        let mut receipt_wait_started = None;
        while exit.code.is_none() || open || reports.is_some() {
            // Accepted means the controller started the wrapper. Keep the
            // shutdown guard until the adapter acknowledges this exact input
            // durably, refuses it, or exits.
            if delivery.is_some()
                && self
                    .checkpoint
                    .read(|saved| {
                        saved.native_steering_ready == Some(true)
                            || saved.start_rejected == Some(true)
                            || saved.provider_failed()
                            || saved.completed()
                    })
                    .await
            {
                delivery = None;
            }
            let running = exit.code.is_none();
            tokio::select! {
                () = cancel.cancelled(), if running => {
                    self.revoke_output_scope();
                    if attempt.antigravity_adapter {
                        // Keep the worker's bounded output channel open while
                        // the relay drains the controller's last frames.
                        let stop = async {
                            if let Some(request) = retained_stop.take() {
                                // The retained provider may already be running.
                                // Cancel it here while the read-only relay starts
                                // and collects the exact turn's final frames.
                                let result = tokio::time::timeout(crate::runner::ANTIGRAVITY_STOP_DRAIN, async {
                                    tokio::join!(request.send(), child.child.wait())
                                }).await;
                                if matches!(result, Ok((_, Ok(_)))) {
                                    return;
                                }
                            }
                            child.stop().await;
                        };
                        tokio::pin!(stop);
                        loop {
                            tokio::select! {
                                () = &mut stop => break,
                                event = events.recv(), if open => match event {
                                    Some(output) => {
                                        exit.exhausted |= self.record_relay_output(
                                            &output, attempt, log_total, &mut activity,
                                        ).await?;
                                    }
                                    None => open = false,
                                },
                            }
                        }
                    } else {
                        child.stop().await;
                    }
                    exit.code = Some(STOPPED);
                }
                () = super::super::held::wait_for_pause(
                    s, native.as_mut().map(|turn| &mut turn.maintenance),
                ), if running => {
                    if let Some(turn) = &mut native {
                        // A bounded relay queue can fill while the controller
                        // waits for the wrapper to finish. Drain it concurrently.
                        let request = pause_native_turn(
                            s, self.run.clone(), &turn.runner, self.turn.clone(), child,
                        );
                        let request = tokio::time::timeout(Duration::from_secs(7), request);
                        tokio::pin!(request);
                        loop {
                            tokio::select! {
                                () = cancel.cancelled() => break,
                                result = &mut request => {
                                    if let Ok(Ok((code, receipt))) = result {
                                        exit.code = Some(code);
                                        paused = receipt;
                                    }
                                    break;
                                }
                                event = events.recv(), if open => match event {
                                    Some(output) => {
                                        exit.exhausted |= self.record_relay_output(
                                            &output, attempt, log_total, &mut activity,
                                        ).await?;
                                    }
                                    None => open = false,
                                },
                            }
                        }
                        if exit.code.is_some() {
                            // Carry maintenance into the ordinary completion
                            // path even if this select consumed its signal.
                            turn.maintenance.mark_changed();
                            continue;
                        }
                    }
                    // The controller retains the exact-turn receipt until its
                    // relay stops. Give buffered provider output a bounded drain
                    // before confirming that receipt and retiring the environment.
                    if self.checkpoint.read(|saved| {
                        saved.controller_turn_id.is_some() || saved.native_codex_turn.is_some() || saved.antigravity_controller_turn.is_some()
                    }).await {
                        let deadline = tokio::time::Instant::now() + Duration::from_secs(1);
                        while open && !self.checkpoint.read(RunCheckpoint::provider_failed).await {
                            let next = tokio::select! {
                                () = cancel.cancelled() => break,
                                result = tokio::time::timeout_at(deadline, events.recv()) => result,
                            };
                            match next {
                                Ok(Some(output)) => {
                                    exit.exhausted |= self.record_relay_output(
                                        &output, attempt, log_total, &mut activity,
                                    ).await?;
                                }
                                Ok(None) => open = false,
                                Err(_) => break,
                            }
                            if tokio::time::Instant::now() >= deadline {
                                break;
                            }
                        }
                        // A frame can reach the queue just as the timeout fires.
                        for _ in 0..events.len() {
                            let Some(output) = events.try_recv() else { break };
                            exit.exhausted |= self.record_relay_output(
                                &output, attempt, log_total, &mut activity,
                            ).await?;
                        }
                        let _ = super::super::execution::confirm_provider_failure(
                            s, self.checkpoint, cancel,
                        ).await;
                    }
                    self.revoke_output_scope();
                    child.stop().await;
                    exit.code = Some(STOPPED);
                }
                _ = timeout.tick(), if running => {
                    // The controller owns confirmed suspension timing. An unavailable
                    // observation must not turn an administratively paused VM into a timeout.
                    if self.checkpoint.expired()
                        && self.checkpoint.refresh_pause(s).await.is_ok()
                        && self.checkpoint.expired()
                    {
                        exit.timed_out = true;
                        self.revoke_output_scope();
                        child.stop().await;
                        exit.code = Some(STOPPED);
                    } else if managed_codex
                        && self.checkpoint.read(RunCheckpoint::needs_codex_close_recovery).await
                        && receipt_wait_started
                            .get_or_insert_with(tokio::time::Instant::now)
                            .elapsed() >= super::super::execution::CODEX_RECEIPT_TIMEOUT
                    {
                        // Stop the relay after the bounded drain. The durable
                        // failure leaves the guest available for reconciliation.
                        self.revoke_output_scope();
                        child.stop().await;
                        exit.code = Some(crate::runner::CONTROLLER_INTERRUPTED);
                    }
                }
                code = child.child.wait(), if running => {
                    exit.code = Some(code?.code().unwrap_or(STOPPED));
                }
                _ = heartbeat.tick() => activity.heartbeat("receive_output"),
                changed = async { reports.as_mut().unwrap().changed().await }, if reports.is_some() => {
                    if changed {
                        // Credential generations already join the shared history
                        // synchronously before persistence/delivery. There is no
                        // per-metric Store lookup, output slot or detached reporter.
                        reports.as_mut().unwrap().publish_latest();
                    } else { reports = None; }
                }
                event = events.recv(), if open => match event {
                    Some(output) => {
                        exit.exhausted |= Box::pin(self.record_ready_output(
                            output, &mut events, attempt, log_total, &mut activity,
                        )).await?;
                    }
                    None => open = false,
                },
            }
        }
        activity.finish();
        if let Some(receipt) = paused
            && !cancel.is_cancelled()
            && !exit.exhausted
            && !self.checkpoint.expired()
        {
            let id = self.id.clone();
            let execution = self.attempt_id.clone();
            self.checkpoint
                .decide(move |saved, db| {
                    let current = crate::error::required(db.run(&id)?, "Run not found")?;
                    saved.record_native_pause(&current, &execution, dispatched, receipt);
                    Ok(())
                })
                .await?;
        }
        if exit.code == Some(0) {
            exit.native = native;
        } else if let Some(turn) = native {
            s.worker.native_turns.lock().await.remove(&turn.runner);
        }
        Ok(exit)
    }

    async fn record_ready_output(
        &mut self,
        output: output::Output,
        events: &mut output::Queue<'_>,
        attempt: output::Attempt,
        log_total: &mut usize,
        activity: &mut Activity,
    ) -> Result<bool> {
        // Only drain frames already queued at entry. Bound both writer occupancy
        // and time spent refreshing credentials before publishing the first frame.
        const MAX_FRAMES: usize = 8;
        const MAX_BYTES: usize = 128 * 1024;
        let available = events.len().min(MAX_FRAMES - 1);
        let mut bytes = output.raw.len();
        let first = (available > 0 && bytes < MAX_BYTES && !self.cancel.is_cancelled())
            .then(|| output.text_snapshot())
            .flatten();
        let Some(first) = first else {
            return self
                .record_relay_output(&output, attempt, log_total, activity)
                .await;
        };

        self.begin_output(&output, activity).await?;
        activity.observe(&first);
        let mut batch = SnapshotBatch::default();
        batch.push(self, &first, output);

        let deadline = tokio::time::Instant::now() + Duration::from_millis(4);
        for _ in 0..available {
            if self.cancel.is_cancelled()
                || self.s.shutdown.is_cancelled()
                || tokio::time::Instant::now() >= deadline
            {
                break;
            }
            let Some(next) = events.try_recv() else { break };
            bytes += next.raw.len();
            let Some(event) = (bytes <= MAX_BYTES).then(|| next.text_snapshot()).flatten() else {
                events.pending = Some(next);
                break;
            };
            {
                // A credential read can already hold an open file from a
                // generation about to rotate. Publish the prefix on timeout,
                // but always finish that same read before redacting this frame.
                let refresh = self.begin_output(&next, activity);
                tokio::pin!(refresh);
                match tokio::time::timeout_at(deadline, &mut refresh).await {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        batch.publish(self).await?;
                        return Err(error);
                    }
                    Err(_) => {
                        batch.publish(self).await?;
                        refresh.await?;
                    }
                }
            }

            activity.observe(&event);
            batch.push(self, &event, next);
        }

        batch.publish(self).await?;
        Ok(false)
    }

    async fn begin_output(&self, output: &output::Output, activity: &mut Activity) -> Result<()> {
        use output::OutputKind;

        let queue_ms = output.received.elapsed().as_millis() as u64;
        if queue_ms >= 100 {
            tracing::info!(target: "cairn_performance", operation = "agent_output", run_id = self.id, attempt_id = self.attempt_id, phase = "queue", elapsed_ms = queue_ms);
        }
        if output.kind == OutputKind::Stdout {
            activity.output();
            #[cfg(test)]
            if let Some(probe) = &self.output_probe {
                probe.canonical();
            }
        }
        crate::performance::wait("refresh_redactions", self.refresh_redactions()).await?;
        #[cfg(test)]
        if let Some(probe) = &self.output_probe {
            probe.before_record(output)?;
        }
        Ok(())
    }

    async fn record_relay_output(
        &mut self,
        output: &output::Output,
        attempt: output::Attempt,
        log_total: &mut usize,
        activity: &mut Activity,
    ) -> Result<bool> {
        self.begin_output(output, activity).await?;
        let exhausted = crate::performance::wait(
            "persist_output",
            // The relay polls several output paths in one select. Keep the
            // checkpoint writer out of each branch's stack frame.
            Box::pin(output::record(
                self.s,
                output,
                self.checkpoint,
                attempt,
                &self.sensitive.snapshot(),
                log_total,
                activity,
            )),
        )
        .await?;
        #[cfg(test)]
        if let Some(probe) = &self.output_probe {
            probe.recorded(output);
        }
        Ok(exhausted)
    }

    /// Account credentials may rotate while the process runs.
    pub(super) async fn refresh_redactions(&self) -> Result<()> {
        #[cfg(test)]
        if let Some(probe) = &self.output_probe {
            probe.refresh(self.sensitive).await;
        }
        let Some(account) = self.account.as_ref() else {
            return Ok(());
        };
        self.sensitive
            .extend(self.s.accounts.redactions(self.s, account).await?);
        Ok(())
    }

    pub(super) fn may_switch_account(&self, exit: &Exit) -> bool {
        exit.exhausted
            && exit.code != Some(0)
            && self.account.is_some()
            && !self.stopping()
            && !exit.timed_out
    }

    /// Moves a turn its exhausted account ended to the agent's fallback, when it has one
    /// and no other account can run its model. Once started, the turn stops here.
    pub(super) async fn fall_back(&self) -> Result<Outcome> {
        let s = self.s;
        let Some(account) = self.account.as_ref() else {
            return Ok(Outcome::Unchanged);
        };
        if !fallback::configured(s, &self.id).await? {
            return Ok(Outcome::Unchanged);
        }
        let model = text(&self.run["snapshot"]["agent"], "model");
        s.accounts.exhausted(s, &account.account_id, model).await?;
        s.accounts.refresh(s, &account.account_id).await?;
        fallback::start(s, &self.id, Cause::Ended).await
    }

    /// Parks the exhausted account and waits for another one to continue the session.
    pub(super) async fn switch_account(&mut self, workspace: &Workspace) -> Result<()> {
        let s = self.s;
        let label = self.provider.label();
        let previous = self.account.take().unwrap();
        let model = text(&self.run["snapshot"]["agent"], "model").to_owned();
        s.accounts
            .exhausted(s, &previous.account_id, &model)
            .await?;
        s.accounts.release(s, &previous).await?;
        let patch = crate::runs::RunChanges {
            account_wait_reason: Some(Some(format!(
                "Usage exhausted. Waiting for an available {label} account to resume."
            ))),
            account_id: Some(None),
            account_name: Some(None),
            // It gave up its slot: the time it ran is no wait.
            boundary: Some(json!({ "requeuedAt": now() })),
            ..Default::default()
        };
        let id = self.id.clone();
        let moving = crate::chats::continuation::switched_turn(self.run);
        s.store.transaction(move |db| {
            db.change_run(&id, patch)?;
            db.event(&id, &EventKind::Status, "Usage exhausted. Saving this session and restoring capacity or switching accounts.", moving.as_ref())
        }).await?;
        s.accounts.refresh(s, &previous.account_id).await?;
        self.wait_for_account(&model, None).await?;
        let Some(account) = self.account.as_mut() else {
            return Ok(());
        };
        self.provider
            .adapter()
            .rotate_account(s, account, &previous.home, workspace.isolated())
            .await?;
        self.sensitive
            .extend(s.accounts.redactions(s, account).await?);
        let name = s.accounts.account(s, &account.account_id).await?.name;
        let message = format!("Resuming saved session with {label} account: {name}");
        let patch = crate::runs::RunChanges {
            account_wait_reason: Some(None),
            account_id: Some(Some(account.account_id.clone())),
            account_name: Some(Some(name)),
            ..Default::default()
        };
        let id = self.id.clone();
        s.store
            .transaction(move |db| {
                db.change_run(&id, patch)?;
                db.event(&id, &EventKind::Status, &message, None)
            })
            .await
    }

    /// Take an account that is free now. Never wait in an environment's place.
    pub(super) async fn lease_account(&mut self, model: &str) -> Result<()> {
        let speed = text(&self.run["snapshot"]["agent"], "speed");
        *self.account = self
            .s
            .accounts
            .acquire_for(self.s, &self.id, self.provider, model, speed)
            .await?;
        Ok(())
    }

    pub(super) async fn wait_for_account(
        &mut self,
        model: &str,
        slot: Option<&NativeTurn>,
    ) -> Result<()> {
        let s = self.s;
        let mut needs_slot = false;
        let mut second = None;
        while self.account.is_none()
            && !self.stopping()
            && !self.checkpoint.expired()
            && !slot.is_some_and(NativeTurn::draining)
        {
            if self
                .checkpoint
                .snapshot()
                .await
                .held_environment
                .is_some_and(|held| now() >= held.expires_at)
            {
                return Err(Error::coded(
                    409,
                    HELD_DEADLINE_CODE,
                    super::super::held::DEADLINE_MESSAGE,
                ));
            }
            if !needs_slot || s.worker.reserve_resume(s, &self.id).await? {
                match self.lease_account(model).await {
                    Ok(()) => return Ok(()),
                    Err(error) if error.is_conflict() => {
                        // Only retained resumes hold this reservation. While an
                        // account is unavailable let another branch run.
                        needs_slot = s.worker.resuming.lock().await.remove(&self.id);
                        if needs_slot {
                            s.worker.notify();
                        }
                        // Accepting the switch cancels this execution.
                        let reason = match fallback::start(s, &self.id, Cause::Waiting).await? {
                            Outcome::Unavailable(reason) => Some(reason),
                            Outcome::Started | Outcome::Unchanged => None,
                        };
                        if reason != second {
                            // A turn taken by an environment kept alive says nothing yet.
                            let state = s.store.run_state(&self.id).await?;
                            if reason.is_some() && state.account_wait_reason.is_none() {
                                crate::worker::schedule::report_account_wait(
                                    s,
                                    &state,
                                    self.provider,
                                    &error,
                                )
                                .await?;
                            }
                            self.report_second_reason(reason.clone()).await?;
                            second = reason;
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
            tokio::select! {
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
                () = self.cancel.cancelled() => {}
                () = s.shutdown.cancelled() => {}
            }
        }
        Ok(())
    }

    /// Says beside the current wait why the fallback cannot take the turn either.
    pub(super) async fn report_second_reason(&self, second: Option<String>) -> Result<()> {
        let id = self.id.clone();
        self.s
            .store
            .transaction(move |db| {
                let Some(run) = db.run_state(&id)? else {
                    return Ok(());
                };
                let waiting = run.account_wait_reason.unwrap_or_default();
                let first = waiting
                    .split_once(fallback::SECOND_REASON)
                    .map_or(waiting.as_str(), |(first, _)| first.trim_end());
                if first.is_empty() {
                    return Ok(());
                }
                let reason = match second {
                    Some(second) => format!("{first} {second}"),
                    None => first.to_owned(),
                };
                let patch = crate::runs::RunChanges {
                    account_wait_reason: Some(Some(reason)),
                    ..Default::default()
                };
                db.change_run(&id, patch)?;
                Ok(())
            })
            .await
    }

    pub(super) fn retained_completion<'saved>(
        &self,
        saved: &'saved RunCheckpoint,
        exit: &Exit,
    ) -> Option<&'saved RetainedCompletion> {
        saved
            .held_environment
            .as_ref()
            .and_then(|held| {
                saved.confirmed_retained_completion(
                    &held.attempt,
                    self.run["chatExecution"]["messageId"].as_str(),
                )
            })
            .filter(|_| exit.code == Some(0) && !exit.timed_out)
    }

    pub(super) async fn output_summary(&self, workspace: &Workspace) -> Option<String> {
        // A result is read before the turn receipt is saved. A pipe in the
        // output directory must not block completion while awaiting a writer.
        let file = tokio::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(workspace.output())
            .await
            .ok()?;
        if !file.metadata().await.ok()?.is_file() {
            return None;
        }
        let bytes = crate::process::read_bounded(file, SUMMARY_LIMIT)
            .await
            .ok()?;
        let summary = String::from_utf8(bytes).ok()?;
        (!summary.is_empty()).then(|| self.redact_summary(&summary))
    }

    pub(super) fn redact_summary(&self, summary: &str) -> String {
        run_output::redact(summary, &self.sensitive.snapshot())
            .chars()
            .take(SUMMARY_LIMIT)
            .collect()
    }

    pub(super) async fn finish(
        &self,
        workspace: &Workspace,
        exit: &Exit,
        saved: &RunCheckpoint,
        has_session: bool,
    ) -> Result<()> {
        let s = self.s;
        let retained_completion = self.retained_completion(saved, exit);
        // Keep a confirmed failure when optional disk or cleanup observation
        // ends after the execution budget. Explicit timeout still wins.
        let report_expiration = retained_completion.is_none()
            && !saved.confirmed_disk_failure_before_expiry()
            && !saved.native_cleanup_failure();
        let status = if self.cancel.is_cancelled() {
            RunStatus::Cancelled
        } else if exit.timed_out
            || (retained_completion.is_none() && self.checkpoint.expired())
            || saved.output_error().is_some()
            || saved.provider_failed()
        {
            RunStatus::Failed
        } else if exit.code == Some(0)
            || (s.shutdown.is_cancelled() && saved.completed() && !saved.managed())
        {
            RunStatus::Succeeded
        } else {
            RunStatus::Failed
        };
        if status == RunStatus::Failed
            && !exit.timed_out
            && !self.checkpoint.expired()
            && saved.output_error().is_none()
            && saved.finalization_error().is_none()
            && !self.stopping()
            && !saved.completed()
            && let Some(cause) = saved.retry_cause.as_ref().and_then(Option::as_ref)
            && (has_session || cause.startup)
        {
            // The provider confirmed this turn failed. Recovery is scheduled by
            // the worker after the previous execution is fenced, not replayed here.
            return Err(Error::conflict(cause.message.clone()));
        }
        if status == RunStatus::Succeeded
            && !self.stopping()
            && self
                .checkpoint
                .deadline()
                .is_none_or(|deadline| deadline > crate::config::now() + 10_000)
        {
            let discovery = crate::chats::github::discover(
                s,
                &self.id,
                text(&self.run["chatExecution"], "messageId"),
                self.checkpoint.take_branches(),
            );
            tokio::select! {
                () = self.cancel.cancelled() => {}
                () = s.shutdown.cancelled() => {}
                _ = tokio::time::timeout(Duration::from_secs(3), discovery) => {}
            }
        }
        let status = if self.cancel.is_cancelled() {
            RunStatus::Cancelled
        } else {
            status
        };
        let error = self.failure_message(status, exit, saved, report_expiration);
        let summary = if status != RunStatus::Succeeded {
            self.redact_summary(&error)
        } else if let Some(summary) =
            retained_completion.and_then(|receipt| receipt.output_summary.as_deref())
        {
            summary.to_owned()
        } else {
            self.output_summary(workspace)
                .await
                .unwrap_or_else(|| self.redact_summary(saved.last_message()))
        };
        let native_replay_refused = saved.native_replay_refused();
        let claimed_wait = saved.wait_launch_claimed(self.run);
        let resume_available = (status != RunStatus::Succeeded
            || self.run["chatExecution"].is_object())
            && has_session
            && !saved.antigravity_replay_refused_for(self.run)
            && (status == RunStatus::Succeeded || !(native_replay_refused || claimed_wait));
        let error =
            (!error.is_empty()).then(|| run_output::redact(&error, &self.sensitive.snapshot()));
        // A first input may still be proved unsent during DELETE. Even Stop
        // and timeout must keep the queue provisional until the fence settles.
        let first_input = status != RunStatus::Succeeded
            && !has_session
            && !claimed_wait
            && saved.runner_id().is_some()
            && saved.initial_native_input().is_some();
        let pending_native_fence = first_input
            || (status == RunStatus::Failed
                && !exit.timed_out
                && !exit.exhausted
                && saved.native_start_outcome_unknown());
        // A failed run's final status says why it ended when no earlier event did.
        let details = error
            .as_ref()
            .map(|message| json!({ "error": { "message": message } }));
        let mut patch = crate::runs::RunChanges {
            status: Some(status),
            finished_at: Some(Some(if status == RunStatus::Succeeded {
                retained_completion.map_or_else(now, |receipt| receipt.finished_at)
            } else {
                now()
            })),
            resume_available: Some(resume_available),
            summary: Some((summary).to_owned()),
            error: Some(error.clone()),
            ..Default::default()
        };
        if status == RunStatus::Succeeded {
            patch.retry = Some(None);
        }
        let id = self.id.clone();
        let deadline = self.checkpoint.deadline();
        if pending_native_fence {
            let id = id.clone();
            let mut outcome = super::super::checkpoint::Settled {
                status,
                summary: patch.summary.clone(),
                error: error.clone(),
                finished_at: Some(now()),
                pending_failure_event: true,
            };
            let resume_available = patch.resume_available;
            let deferred = self
                .checkpoint
                .decide(move |saved, db| {
                    let current = crate::error::required(db.run_state(&id)?, "Run not found")?;
                    let expired = deadline.is_some_and(|deadline| now() >= deadline);
                    if first_input {
                        if current.session_id.is_some() || saved.initial_native_input().is_none() {
                            return Ok(false);
                        }
                        if current.cancel_requested_at.is_some() {
                            outcome.status = RunStatus::Cancelled;
                        } else if expired && report_expiration && status != RunStatus::Cancelled {
                            let message = crate::run_limits::EXCEEDED_MESSAGE;
                            outcome.summary = Some(message.into());
                            outcome.error = Some(message.into());
                        }
                    } else if current.cancel_requested_at.is_some()
                        || expired
                        || !saved.native_start_outcome_unknown()
                    {
                        return Ok(false);
                    }
                    saved.settled = Some(Some(outcome));
                    db.change_run(
                        &id,
                        crate::runs::RunChanges {
                            status: Some(RunStatus::Queued),
                            recovery_pending: Some(true),
                            finished_at: Some(None),
                            resume_available,
                            ..Default::default()
                        },
                    )?;
                    Ok(true)
                })
                .await?;
            if deferred {
                return Ok(());
            }
        }
        let exit_timed_out = exit.timed_out;
        s.store
            .transaction(move |db| {
                let current = db
                    .run(&id)?
                    .ok_or_else(|| Error::not_found("Run not found"))?;
                let expired = exit_timed_out
                    || (report_expiration && deadline.is_some_and(|deadline| now() >= deadline));
                let status = if !current["cancelRequestedAt"].is_null() {
                    RunStatus::Cancelled
                } else if expired {
                    let message = crate::run_limits::EXCEEDED_MESSAGE;
                    patch.error = Some(Some(message.into()));
                    patch.summary = Some(message.into());
                    RunStatus::Failed
                } else {
                    status
                };
                patch.status = Some(status);
                if status == RunStatus::Cancelled
                    && let Some(mut saved) = RunCheckpoint::load_in(db, &id)?
                    && saved.fence_unobserved_antigravity_stop(
                        super::super::checkpoint::antigravity_execution_id(&current),
                    )
                {
                    saved.store_in(db, &id)?;
                    let message =
                        format!("Run stopped. {}", crate::antigravity::FRESH_INPUT_MESSAGE);
                    patch.resume_available = Some(false);
                    patch.summary = Some(message.clone());
                    patch.error = Some(Some(message));
                }
                if status != RunStatus::Succeeded && claimed_wait {
                    patch.resume_available = Some(false);
                }
                if status == RunStatus::Cancelled && claimed_wait {
                    let message = super::super::checkpoint::WAIT_CONTINUATION_UNCERTAIN_MESSAGE;
                    patch.summary = Some(message.into());
                    patch.error = Some(Some(message.into()));
                } else if status == RunStatus::Cancelled && native_replay_refused {
                    let message = "Run stopped. Send a new message to continue.";
                    patch.summary = Some(message.into());
                    patch.error = Some(Some(message.into()));
                }
                if status == RunStatus::Succeeded {
                    crate::chats::keep_reply_after_compaction(&current, &mut patch)?;
                }
                db.change_run(&id, patch)?;
                let details = if status == RunStatus::Cancelled {
                    crate::chats::continuation::stop_event_payload(db, &current)?
                } else if status == RunStatus::Failed && expired {
                    Some(json!({ "error": { "message": crate::run_limits::EXCEEDED_MESSAGE } }))
                } else {
                    details.filter(|_| status == RunStatus::Failed)
                };
                db.event(&id, &EventKind::Status, status.as_str(), details.as_ref())
            })
            .await
    }

    pub(super) fn failure_message(
        &self,
        status: RunStatus,
        exit: &Exit,
        saved: &RunCheckpoint,
        report_expiration: bool,
    ) -> String {
        if status == RunStatus::Succeeded {
            return String::new();
        }
        if self.cancel.is_cancelled() {
            if saved.antigravity_replay_refused_for(self.run) {
                return format!("Run stopped. {}", crate::antigravity::FRESH_INPUT_MESSAGE);
            }
            if saved.native_replay_refused() {
                return "Run stopped. Send a new message to continue.".into();
            }
            return "Run stopped. You can resume this conversation.".into();
        }
        if exit.timed_out || (report_expiration && self.checkpoint.expired()) {
            return crate::run_limits::EXCEEDED_MESSAGE.into();
        }
        if let Some(error) = saved.output_error() {
            return error.to_owned();
        }
        if let Some(error) = saved.finalization_error() {
            return error.to_owned();
        }
        if !saved.last_error().is_empty() {
            return saved.native_start_failure(saved.last_error()).to_owned();
        }
        // A conversation shows what continues it: its returned message or its held queue (ADR-0091).
        match exit.code {
            Some(crate::runner::CONTROLLER_FAILED) => {
                format!(
                    "{} failed while running this attempt.",
                    controller_name(self.run)
                )
            }
            Some(code) => format!("Process exited with status {code}."),
            None => "Process stopped before finishing.".into(),
        }
    }
}

/// Join on ordinary EOF; abort AND join on failure. Abort-on-drop ownership also
/// covers cancellation of this cleanup future itself, unlike bare JoinHandles.
pub(super) async fn close_output_readers(
    out: AbortOnDropHandle<()>,
    err: AbortOnDropHandle<()>,
    abort: bool,
) {
    if abort {
        out.abort();
        err.abort();
    }
    let _ = out.await;
    let _ = err.await;
}

/// Records which input the agent may already have received.
pub(super) fn launched_turn(run: &Value) -> Option<String> {
    Some(
        run["chatExecution"]["messageId"]
            .as_str()
            .unwrap_or_default()
            .to_owned(),
    )
}

pub(super) fn has_live_environment(
    saved: &RunCheckpoint,
    retained: bool,
    env: &Environment,
) -> bool {
    saved.held_environment.is_some() || retained || env.contains_key("CAIRN_PROVIDER_TURN")
}

pub(super) fn can_reuse_environment(
    provider: Provider,
    was_trial: bool,
    run: &Value,
) -> Result<bool> {
    let trial = run["snapshot"]["delegation"] == "comparison";
    Ok(was_trial == trial && provider == Provider::of_run(run)? && run["sessionId"].is_string())
}

pub(super) fn controller_name(run: &Value) -> &'static str {
    if crate::native::policy::native(&run["snapshot"]["agent"]) {
        "Native controller"
    } else {
        "VM controller"
    }
}

pub(super) fn current_exe() -> Result<String> {
    Ok(std::env::current_exe()?.to_string_lossy().into_owned())
}

#[cfg(test)]
mod delivery_tests {
    use super::*;

    #[test]
    fn a_dispatched_continuation_is_not_a_wait_to_return_to() {
        let waiting = |saved| Delivery::new("turn".into(), saved).waiting;
        assert!(waiting(None).is_none());
        assert!(waiting(Some(NativeResume::Dispatched { deadline: None })).is_none());
        assert!(matches!(
            waiting(Some(NativeResume::Preparing { deadline: 1 })),
            Some(NativeResume::Preparing { deadline: 1 })
        ));
        assert!(matches!(
            waiting(Some(NativeResume::WaitingForStorage { deadline: 2 })),
            Some(NativeResume::WaitingForStorage { deadline: 2 })
        ));
    }

    #[test]
    fn a_refused_request_stays_claimed_until_the_refusal_is_recorded() {
        let mut delivery = Delivery::new("turn".into(), None);
        delivery.attempted = true;
        delivery.claimed = true;

        delivery.refused();
        assert!(!delivery.attempted && delivery.claimed);

        delivery.refusal_recorded();
        assert!(!delivery.attempted && !delivery.claimed);
        assert_eq!(delivery.turn, "turn");
    }
}
