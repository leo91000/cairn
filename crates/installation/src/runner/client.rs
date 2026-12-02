//! Guest-side `runner` client: starts an attempt and relays its output and exit.
use super::{
    CONTROLLER_INTERRUPTED, NATIVE_ADMISSION_CONTENT_TYPE, NATIVE_PREPARATION_PENDING,
    NATIVE_PROVIDER_ELAPSED_MS, NATIVE_PROVIDER_READY, NATIVE_TURN_COMPLETED,
};
use crate::{
    background_jobs::controller::{ANTIGRAVITY_TURN_NOT_ADMITTED, TURN_RECEIPT_TERMINAL},
    background_jobs::protocol::{CONTROL_INTERRUPTED, INVALID_CONTROL_FRAME},
    error::{Error, Result},
    microvm::{protocol::Event, wire},
    run_output,
    validation::uuid,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::StreamExt;
use reqwest::StatusCode;
use serde_json::{Value, json};
use std::{
    future::Future,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// Exit code reported when this client is asked to stop.
const STOPPED: i32 = 143;
const ERROR_BODY_LIMIT: usize = 10_000;
const LOCAL_OUTPUT_FAILURE: &str = "Local output forwarding failed.";
const OUTPUT_INTERRUPTED_EVENT: &[u8] = b"\n{\"type\":\"runner.output_interrupted\"}\n";
const TURN_START_TIMEOUT: Duration = Duration::from_secs(180);
// Native bootstraps include disk ownership, seed extraction and identity
// reconciliation. The workload and its provider have not started yet.
const NATIVE_PREPARATION_TIMEOUT: Duration = Duration::from_secs(15 * 60);

const PROVIDER_START_TIMEOUT_MESSAGE: &str =
    "Provider turn did not start before the preparation deadline.";

const TURN_RECEIPT_REQUEST_TIMEOUT: Duration = Duration::from_secs(25);
const TURN_RECONNECT_GRACE: Duration = Duration::from_secs(30);
const TURN_RECONNECT_DELAY: Duration = Duration::from_secs(1);
const TURN_LOG_READ_TIMEOUT: Duration = Duration::from_secs(10);
const INVALID_TURN_LOG_PACKET: &str = "invalid_turn_log_packet";
const HEALTHY_OUTPUT_SPAN: Duration = Duration::from_secs(15);
const TURN_RECEIPT_UNAVAILABLE: &str = "Provider turn completion is unavailable.";
/// Terminal reconciliation after output EOF is bounded independently of execution.
pub(crate) const RECONCILE_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const NATIVE_CLEANUP_RETIREMENT_QUERY: &str = "cleanupRetirement=1";
pub(crate) const CODEX_CLOSE_WAIT_QUERY: &str = "observe=codex-close";
pub(crate) const MANAGED_CODEX_RUN_ENV: &str = "CAIRN_MANAGED_CODEX_RUN";
pub(crate) const MANAGED_CODEX_RECOVERY_DIR_ENV: &str = "CAIRN_MANAGED_CODEX_RECOVERY_DIR";
pub(crate) const MANAGED_NATIVE_RUN_ENV: &str = "CAIRN_MANAGED_NATIVE_RUN";
pub(crate) const RETAINED_NATIVE_START_MODE: &str = "retained";
pub(crate) const MANAGED_ANTIGRAVITY_STOP_DRAIN_ENV: &str = "CAIRN_MANAGED_ANTIGRAVITY_STOP_DRAIN";
pub(crate) const RETAINED_ANTIGRAVITY_RELAY_ENV: &str = "CAIRN_RETAINED_ANTIGRAVITY_RELAY";
// Stay inside the supervisor's two-second child grace period.
pub(crate) const ANTIGRAVITY_STOP_DRAIN: Duration = Duration::from_millis(1700);
const ANTIGRAVITY_STOP_POLL: Duration = Duration::from_millis(50);
const ANTIGRAVITY_STOP_READ_TIMEOUT: Duration = Duration::from_millis(200);

const NATIVE_TURN_START_TERMINAL: &str =
    "Native environment stopped before Cairn could confirm the provider turn.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum StartupMode {
    Ordinary,
    Native,
    RetainedNative,
}

#[derive(Clone, Copy, Debug)]
struct TurnAdmission {
    requested_at: Instant,
    native_preparation: bool,
}

struct Controller {
    http: reqwest::Client,
    url: String,
    token: String,
}

struct AntigravityDrain<'a> {
    started: AtomicBool,
    stop: &'a CancellationToken,
}

enum AntigravityStopObservation<'a> {
    Ordinary,
    Drain(&'a CancellationToken),
    Retained,
}

enum TurnStart {
    Unavailable,
    Terminal,
    NativePreparation(Instant),
    ProviderPending(Option<Instant>),
    ProviderOverdue,
    Started(u64),
    Completed(u64),
    Unstarted,
}

#[derive(Clone, Copy)]
enum TurnStartPhase {
    Unconfirmed,
    NativePreparation,
    Provider,
}

async fn observe_turn_start_until(
    deadline: Instant,
    observation: impl Future<Output = Result<TurnStart>>,
) -> Result<Option<(Instant, TurnStart)>> {
    // Tokio polls the observation before the timer when both are ready.
    let result = tokio::time::timeout_at(deadline, observation).await;
    let observed_at = Instant::now();
    match result {
        Ok(result) if observed_at < deadline => {
            result.map(|observation| Some((observed_at, observation)))
        }
        _ => Ok(None),
    }
}

fn native_preparation_refused(
    status: StatusCode,
    reason: Option<&str>,
    code: Option<&str>,
) -> bool {
    (status == StatusCode::SERVICE_UNAVAILABLE
        && (reason == Some(crate::nodes::disk_capacity::NATIVE_SLOT_OCCUPIED)
            || code == Some(crate::nodes::disk_capacity::NATIVE_DISK_RETIRING)))
        || status == StatusCode::INSUFFICIENT_STORAGE
            && matches!(
                reason,
                Some(
                    crate::nodes::disk_capacity::NATIVE_PREPARATION_HEADROOM
                        | crate::nodes::disk_capacity::NATIVE_PREPARATION_SHARED_BUDGET
                )
            )
}

/// Normalize explicit controller capacity refusals into the manager's wait contract.
fn startup_rejection(
    status: StatusCode,
    reason: Option<&str>,
    native_refusal: bool,
) -> (String, bool) {
    let mut message = format!("Execution controller rejected startup (HTTP {status}).");
    if let Some(reason) = reason {
        message.push(' ');
        message.push_str(reason);
    }
    let capacity = status == StatusCode::SERVICE_UNAVAILABLE
        && matches!(
            reason,
            Some("All VM slots are occupied." | "Shared node resources are under pressure.")
        )
        || native_refusal;
    if capacity {
        return (
            format!(
                "{} can accept this execution right now. {message}",
                crate::nodes::placement::NO_CAPACITY,
            ),
            true,
        );
    }
    (message, false)
}

impl Controller {
    async fn start(
        &self,
        mode: StartupMode,
        events: &mut (impl tokio::io::AsyncWrite + Unpin),
    ) -> Result<TurnAdmission> {
        let requested_at = Instant::now();
        let mut response = self
            .http
            .post(&self.url)
            .bearer_auth(&self.token)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|_| Error::unavailable("Execution controller could not start the run."))?;
        if !response.status().is_success() {
            let status = response.status();
            let mut body = Vec::new();
            let complete = loop {
                match response.chunk().await {
                    Ok(Some(chunk)) if body.len() + chunk.len() <= ERROR_BODY_LIMIT => {
                        body.extend_from_slice(&chunk);
                    }
                    Ok(None) => break true,
                    _ => break false,
                }
            };
            let error: Value = if complete {
                serde_json::from_slice(&body).unwrap_or_default()
            } else {
                Value::Null
            };
            let reason = error["error"].as_str();
            let native_refusal = native_preparation_refused(status, reason, error["code"].as_str());
            let retained_refusal = status == StatusCode::CONFLICT
                && error["code"] == crate::native::RETAINED_WORKSPACE_UNAVAILABLE;
            let (message, capacity_rejection) = startup_rejection(status, reason, native_refusal);
            let message = run_output::redact(&message, std::slice::from_ref(&self.token));

            // A relay can lose the response after the controller accepted the
            // start. A retained launch needs definitive proof to undo contact.
            if mode != StartupMode::RetainedNative || native_refusal || retained_refusal {
                let event = json!({
                    "type": "runner.start_rejected",
                    "message": message,
                    "capacityRejection": capacity_rejection,
                    "nativePreparationRefusal": native_refusal,
                    "retainedWorkspaceRefusal": retained_refusal,
                });
                events.write_all(format!("{event}\n").as_bytes()).await?;
                events.flush().await?;
            }
            return Err(Error::unavailable(message));
        }
        let native_preparation = mode != StartupMode::Ordinary
            && response
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .is_some_and(|content_type| content_type == NATIVE_ADMISSION_CONTENT_TYPE);
        Ok(TurnAdmission {
            requested_at,
            native_preparation,
        })
    }

    async fn logs(&self, offset: u64) -> Result<reqwest::Response> {
        let request = self
            .http
            .get(format!("{}/logs?cursor=1&offset={offset}", self.url))
            .bearer_auth(&self.token)
            .send();
        let logs = tokio::time::timeout(Duration::from_secs(10), request)
            .await
            .map_err(|_| Error::unavailable("Execution output connection timed out."))?
            .map_err(|_| Error::unavailable("Could not read execution output."))?;
        if !logs.status().is_success() {
            return Err(Error::new(
                logs.status().as_u16(),
                "Could not read execution output.",
            ));
        }
        Ok(logs)
    }

    async fn wait(&self) -> Result<ControllerResult> {
        wait_for_exit(&self.http, &self.url, &self.token).await
    }

    async fn output(&self) -> Result<()> {
        relay_attempt_output(
            |offset| self.logs(offset),
            &mut tokio::io::stdout(),
            &mut tokio::io::stderr(),
        )
        .await
    }

    async fn run(
        &self,
        turn: Option<&str>,
        mode: StartupMode,
        drain: Option<&AntigravityDrain<'_>>,
    ) -> Result<i32> {
        if let Some(turn) = turn {
            return self.run_turn(turn, mode, drain).await;
        }
        self.start(mode, &mut tokio::io::stdout()).await?;
        if let Some(drain) = drain {
            drain.started.store(true, Ordering::Relaxed);
        }
        let output = self.output();
        let (output, status) = collect_completion(output, self.wait()).await;
        if let Err(error) = output {
            eprintln!("{}", error.message);
            // Report the missing output independently of the controller result.
            // A leading newline separates this marker from a truncated provider frame.
            let mut stdout = tokio::io::stdout();
            stdout.write_all(OUTPUT_INTERRUPTED_EVENT).await?;
            stdout.flush().await?;
        }
        if let Ok(result) = &status
            && result.physical_finalized
        {
            // Emit only after output has drained, so this trusted controller
            // observation cannot interleave with an incomplete provider frame.
            let event = json!({
                "type": "runner.finalized",
                "attemptId": self.url.rsplit('/').next(),
                "physicalFinalized": true,
                "finalizationFailed": result.finalization_failed,
            });
            tokio::io::stdout()
                .write_all(format!("\n{event}\n").as_bytes())
                .await?;
        }
        // Preserve the last complete frames even when the next one was cut.
        let _ = tokio::io::stdout().flush().await;
        let _ = tokio::io::stderr().flush().await;
        match status {
            Ok(result) => Ok(result.code),
            Err(error) => Err(error),
        }
    }

    async fn run_turn(
        &self,
        turn: &str,
        mode: StartupMode,
        drain: Option<&AntigravityDrain<'_>>,
    ) -> Result<i32> {
        uuid(turn)?;
        let admission = self.start(mode, &mut tokio::io::stdout()).await?;
        if let Some(drain) = drain {
            drain.started.store(true, Ordering::Relaxed);
        }
        let stop = drain.map_or(AntigravityStopObservation::Ordinary, |drain| {
            AntigravityStopObservation::Drain(drain.stop)
        });
        self.observe_turn(turn, mode, stop, Some(admission)).await
    }

    async fn observe_turn(
        &self,
        turn: &str,
        mode: StartupMode,
        stop: AntigravityStopObservation<'_>,
        admission: Option<TurnAdmission>,
    ) -> Result<i32> {
        uuid(turn)?;
        let start_url = format!("{}/turn/{turn}/start", self.url);
        let native = mode != StartupMode::Ordinary;
        let stop = if native {
            stop
        } else {
            AntigravityStopObservation::Ordinary
        };
        let offset = self
            .wait_for_turn_start(&start_url, native, stop, admission)
            .await?;
        let Some(offset) = offset else {
            let event = json!({
                "type": "antigravity.controller_unstarted",
                "runnerId": self.url.rsplit('/').next(),
                "turnId": turn,
            });
            let mut stdout = tokio::io::stdout();
            stdout.write_all(format!("{event}\n").as_bytes()).await?;
            stdout.flush().await?;
            return Ok(STOPPED);
        };
        // Keep collecting output while completion is pending. A provider can
        // remain active arbitrarily long; waiting for its receipt first would
        // hide tool activity and progress from the conversation.
        let output_ended = CancellationToken::new();
        let completion = async {
            let receipt_url = format!("{}/turn/{turn}", self.url);
            let receipt: crate::background_jobs::controller::TurnReceipt = loop {
                let after_output_end = output_ended.is_cancelled();
                let observe_receipt = async || {
                    let response = self
                        .http
                        .get(&receipt_url)
                        .bearer_auth(&self.token)
                        .timeout(TURN_RECEIPT_REQUEST_TIMEOUT)
                        .send()
                        .await
                        .map_err(|_| Error::unavailable(TURN_RECEIPT_UNAVAILABLE))?;
                    let status = response.status();
                    if matches!(
                        status,
                        StatusCode::REQUEST_TIMEOUT | StatusCode::GATEWAY_TIMEOUT
                    ) {
                        return Err(Error::unavailable(TURN_RECEIPT_UNAVAILABLE));
                    }
                    if matches!(
                        status,
                        StatusCode::BAD_GATEWAY | StatusCode::SERVICE_UNAVAILABLE
                    ) {
                        let stream = response
                            .bytes_stream()
                            .map(|result| result.map_err(std::io::Error::other));
                        let body = crate::process::read_bounded(
                            tokio_util::io::StreamReader::new(stream),
                            ERROR_BODY_LIMIT,
                        )
                        .await
                        .map_err(|_| Error::unavailable(TURN_RECEIPT_UNAVAILABLE))?;
                        let body = serde_json::from_slice::<Value>(&body).unwrap_or_default();
                        if !matches!(
                            (status, body["code"].as_str()),
                            (
                                StatusCode::BAD_GATEWAY,
                                Some(CONTROL_INTERRUPTED | INVALID_CONTROL_FRAME)
                            ) | (StatusCode::SERVICE_UNAVAILABLE, Some(TURN_RECEIPT_TERMINAL))
                        ) {
                            return Err(Error::unavailable(TURN_RECEIPT_UNAVAILABLE));
                        }
                        // The controller reported a terminal control fault. Let
                        // the worker reconcile the attempt without polling it again.
                        return Ok((status, None));
                    }
                    let receipt = if status.is_success() && status != StatusCode::ACCEPTED {
                        let body = response
                            .bytes()
                            .await
                            .map_err(|_| Error::unavailable(TURN_RECEIPT_UNAVAILABLE))?;
                        Some(serde_json::from_slice(&body).map_err(Error::internal)?)
                    } else {
                        None
                    };
                    Ok((status, receipt))
                };
                let mut reconnect_until = None;
                let (status, receipt) = retry_turn_observation(
                    &mut reconnect_until,
                    || !output_ended.is_cancelled(),
                    observe_receipt,
                )
                .await?;
                // A pending response from before the end marker may be stale.
                // After the marker, allow one more bounded receipt observation.
                if status != StatusCode::ACCEPTED || after_output_end {
                    break receipt.ok_or_else(|| Error::unavailable(TURN_RECEIPT_UNAVAILABLE))?;
                }
            };
            if receipt.turn_id != turn
                || self.url.rsplit('/').next() != Some(receipt.attempt_id.as_str())
                || receipt.log_start != offset
                || receipt.log_end < offset
            {
                return Err(Error::bad("Invalid provider turn receipt."));
            }
            Ok(receipt)
        };
        tokio::pin!(completion);
        self.relay_turn(
            offset,
            &mut completion,
            &output_ended,
            &mut tokio::io::stdout(),
            &mut tokio::io::stderr(),
        )
        .await
    }

    async fn wait_for_turn_start(
        &self,
        url: &str,
        native: bool,
        stop: AntigravityStopObservation<'_>,
        admission: Option<TurnAdmission>,
    ) -> Result<Option<u64>> {
        let (drain, retained) = match stop {
            AntigravityStopObservation::Ordinary => (None, false),
            AntigravityStopObservation::Drain(stop) => (Some(stop), false),
            AntigravityStopObservation::Retained => (None, true),
        };
        let started_at = Instant::now();
        let preparation_deadline =
            admission.map_or(started_at, |start| start.requested_at) + NATIVE_PREPARATION_TIMEOUT;
        let native_preparation_admitted = admission.is_some_and(|start| start.native_preparation);
        let post_ack_deadline = started_at + TURN_START_TIMEOUT;
        let (mut phase, mut deadline) = if native_preparation_admitted {
            (TurnStartPhase::NativePreparation, preparation_deadline)
        } else {
            (TurnStartPhase::Unconfirmed, post_ack_deadline)
        };
        let mut retained_stop = None;
        let mut final_receipt_only = false;
        let mut active_stop_until = None;
        let mut delay = Duration::ZERO;
        loop {
            let timed_out = || {
                if let Some((_, message)) = retained_stop {
                    return Error::unavailable(message);
                }
                Error::unavailable(match phase {
                    TurnStartPhase::NativePreparation => {
                        "Native environment did not become ready before the preparation deadline."
                    }
                    _ => PROVIDER_START_TIMEOUT_MESSAGE,
                })
            };
            let observing_native_provider = native && matches!(phase, TurnStartPhase::Provider);
            let stopping = drain.is_some_and(CancellationToken::is_cancelled);
            let read_deadline = if stopping {
                // Stop can arrive while a same-turn GET outlives startup's
                // deadline. Give the fence its own bounded receipt observation.
                *active_stop_until.get_or_insert_with(|| Instant::now() + ANTIGRAVITY_STOP_DRAIN)
            } else if let Some((until, _)) = retained_stop {
                until
            } else if observing_native_provider && admission.is_some() && !retained {
                // Let an existing exact-turn GET deliver its result during
                // reconciliation. Its recorded age still bounds provider startup.
                if native_preparation_admitted {
                    deadline + TURN_RECONNECT_GRACE
                } else {
                    deadline.max(post_ack_deadline)
                }
            } else {
                deadline
            };
            let observed = observe_turn_start_until(read_deadline, async {
                let delay = if observing_native_provider {
                    // Leave time for a final observation even when less than
                    // one poll interval remains in the provider window.
                    let now = Instant::now();
                    let pace_until = if now < deadline {
                        deadline
                    } else {
                        read_deadline
                    };
                    delay.min(pace_until.saturating_duration_since(now) / 2)
                } else {
                    delay
                };
                if !delay.is_zero() {
                    match drain {
                        Some(stop) if stop.is_cancelled() => {
                            tokio::time::sleep(delay.min(ANTIGRAVITY_STOP_POLL)).await;
                        }
                        Some(stop) => {
                            // Wake for Stop without spending the normal poll interval on its drain.
                            tokio::select! {
                                () = stop.cancelled() => {}
                                () = tokio::time::sleep(delay) => {}
                            }
                        }
                        None => tokio::time::sleep(delay).await,
                    }
                }
                if retained || drain.is_some_and(CancellationToken::is_cancelled) {
                    return self.observe_turn_start_with_retry(url).await;
                }
                let observation = self.observe_turn_start(url, native);
                if let Some(stop) = drain {
                    // Stop can publish a receipt while the outstanding GET is stalled.
                    tokio::select! {
                        biased;
                        () = stop.cancelled() => Ok(TurnStart::Unavailable),
                        result = observation => result,
                    }
                } else {
                    observation.await
                }
            })
            .await;
            let observed = match observed {
                Err(_) if final_receipt_only => Some((Instant::now(), TurnStart::Unavailable)),
                observed => observed?,
            };
            let Some((observed_at, observation)) = observed else {
                if !stopping && drain.is_some_and(CancellationToken::is_cancelled) {
                    continue;
                }
                let unconfirmed = matches!(phase, TurnStartPhase::Unconfirmed);
                if retained
                    && native
                    && (observing_native_provider || unconfirmed)
                    && retained_stop.is_none()
                {
                    // The manager stops retained turns separately. A short
                    // read-only drain preserves their exact Stop receipt.
                    retained_stop = Some((
                        Instant::now() + ANTIGRAVITY_STOP_DRAIN,
                        PROVIDER_START_TIMEOUT_MESSAGE,
                    ));
                    // A late active observation cannot confirm a turn whose
                    // provider readiness was never observed before the cutoff.
                    final_receipt_only = unconfirmed;
                    continue;
                }
                return Err(timed_out());
            };
            match observation {
                TurnStart::Completed(offset) => return Ok(Some(offset)),
                TurnStart::Unstarted => return Ok(None),
                _ if final_receipt_only => {}
                TurnStart::Started(offset) => return Ok(Some(offset)),
                TurnStart::Terminal if retained => {
                    retained_stop.get_or_insert((
                        observed_at + ANTIGRAVITY_STOP_DRAIN,
                        NATIVE_TURN_START_TERMINAL,
                    ));
                }
                TurnStart::Terminal
                    if !matches!(phase, TurnStartPhase::Unconfirmed)
                        && !drain.is_some_and(CancellationToken::is_cancelled) =>
                {
                    return Err(Error::unavailable(NATIVE_TURN_START_TERMINAL));
                }
                TurnStart::NativePreparation(requested_at)
                    if !matches!(phase, TurnStartPhase::Provider) =>
                {
                    phase = TurnStartPhase::NativePreparation;
                    if !native_preparation_admitted {
                        // Older acknowledgements carry no preparation contract.
                        // Credit preparation observed at the GET's dispatch time.
                        deadline = (requested_at + TURN_START_TIMEOUT).min(preparation_deadline);
                    }
                }
                TurnStart::ProviderPending(provider_deadline) => {
                    if let Some(provider_deadline) = provider_deadline {
                        if provider_deadline <= observed_at
                            && !drain.is_some_and(CancellationToken::is_cancelled)
                        {
                            if retained {
                                retained_stop.get_or_insert((
                                    observed_at + ANTIGRAVITY_STOP_DRAIN,
                                    PROVIDER_START_TIMEOUT_MESSAGE,
                                ));
                            } else if !native_preparation_admitted {
                                return Err(Error::unavailable(PROVIDER_START_TIMEOUT_MESSAGE));
                            }
                            // A timely provider event can still be waiting for
                            // its log cursor. Keep the existing bounded reconciliation.
                        }
                        deadline = if matches!(phase, TurnStartPhase::Provider) {
                            deadline.min(provider_deadline)
                        } else {
                            provider_deadline
                        };
                    }
                    phase = TurnStartPhase::Provider;
                }
                TurnStart::ProviderOverdue if retained => {
                    retained_stop.get_or_insert((
                        observed_at + ANTIGRAVITY_STOP_DRAIN,
                        PROVIDER_START_TIMEOUT_MESSAGE,
                    ));
                }
                TurnStart::ProviderOverdue
                    if !drain.is_some_and(CancellationToken::is_cancelled) =>
                {
                    return Err(Error::unavailable(PROVIDER_START_TIMEOUT_MESSAGE));
                }
                TurnStart::NativePreparation(_)
                | TurnStart::ProviderOverdue
                | TurnStart::Terminal
                | TurnStart::Unavailable => {}
            }
            delay = if retained {
                // The manager stops retained turns without a local relay cancellation.
                ANTIGRAVITY_STOP_POLL
            } else if native && !matches!(phase, TurnStartPhase::Unconfirmed) {
                Duration::from_secs(1)
            } else {
                Duration::from_millis(250)
            };
        }
    }

    async fn observe_turn_start_with_retry(&self, url: &str) -> Result<TurnStart> {
        // A request can stall across Stop. Look for a newly published receipt
        // while allowing a healthy slow request to use its original deadline.
        let supplemental = async {
            tokio::time::sleep(ANTIGRAVITY_STOP_READ_TIMEOUT).await;
            loop {
                if let Ok(Ok(response)) = tokio::time::timeout(
                    ANTIGRAVITY_STOP_READ_TIMEOUT,
                    self.observe_turn_start(url, true),
                )
                .await
                    && !matches!(response, TurnStart::Unavailable)
                {
                    return response;
                }
                tokio::time::sleep(ANTIGRAVITY_STOP_POLL).await;
            }
        };
        tokio::select! {
            biased;
            result = self.observe_turn_start(url, true) => result,
            result = supplemental => Ok(result),
        }
    }

    async fn observe_turn_start(&self, url: &str, native: bool) -> Result<TurnStart> {
        let asked_at = Instant::now();
        let response = match self
            .http
            .get(url)
            .bearer_auth(&self.token)
            .timeout(Duration::from_secs(30))
            .send()
            .await
        {
            Ok(response) => response,
            Err(_) if native => return Ok(TurnStart::Unavailable),
            Err(_) => {
                return Err(Error::unavailable(
                    "Provider turn start response was unavailable.",
                ));
            }
        };
        let status = response.status();
        if status == StatusCode::ACCEPTED && !native {
            return Ok(TurnStart::ProviderPending(None));
        }
        if status == StatusCode::SERVICE_UNAVAILABLE && !native
            || native
                && matches!(
                    status,
                    StatusCode::REQUEST_TIMEOUT | StatusCode::GATEWAY_TIMEOUT
                )
        {
            return Ok(TurnStart::Unavailable);
        }
        let reconnecting = native && status == StatusCode::BAD_GATEWAY;
        if !status.is_success()
            && !matches!(
                status,
                StatusCode::SERVICE_UNAVAILABLE | StatusCode::CONFLICT
            )
            && !reconnecting
        {
            return Err(Error::unavailable(format!(
                "Provider turn did not start (HTTP {status})."
            )));
        }
        let stream = response
            .bytes_stream()
            .map(|result| result.map_err(std::io::Error::other));
        let body = crate::process::read_bounded(
            tokio_util::io::StreamReader::new(stream),
            ERROR_BODY_LIMIT,
        )
        .await;
        if status == StatusCode::CONFLICT {
            if native && body.is_err() {
                return Ok(TurnStart::Unavailable);
            }
            let error: Value = serde_json::from_slice(&body?).unwrap_or_default();
            if error["code"] == ANTIGRAVITY_TURN_NOT_ADMITTED {
                return Ok(TurnStart::Unstarted);
            }
            return Err(Error::unavailable(format!(
                "Provider turn did not start (HTTP {status})."
            )));
        }
        if status == StatusCode::SERVICE_UNAVAILABLE || reconnecting {
            let code = body
                .as_deref()
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(bytes).ok());
            match (
                status,
                code.as_ref().and_then(|failure| failure["code"].as_str()),
            ) {
                (StatusCode::SERVICE_UNAVAILABLE, Some(TURN_RECEIPT_TERMINAL)) => {
                    return Ok(TurnStart::Terminal);
                }
                (StatusCode::BAD_GATEWAY, Some(CONTROL_INTERRUPTED | INVALID_CONTROL_FRAME)) => {
                    return Err(Error::unavailable(
                        "Native environment control failed while Cairn was confirming the provider turn.",
                    ));
                }
                _ => return Ok(TurnStart::Unavailable),
            }
        }
        if status == StatusCode::ACCEPTED {
            // A relay can deliver the head and lose the body. The backend
            // phase and its deadline need positive evidence.
            return Ok(
                match body
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                {
                    Some(value) if value[NATIVE_PREPARATION_PENDING] == true => {
                        TurnStart::NativePreparation(asked_at)
                    }
                    Some(value) if value[NATIVE_PROVIDER_READY] == true => {
                        if let Some(elapsed_ms) = value[NATIVE_PROVIDER_ELAPSED_MS].as_u64() {
                            // The controller may sample after outbound relay
                            // delay. Use its reported age, including time
                            // already spent reconciling an elapsed window.
                            let age = Duration::from_millis(elapsed_ms)
                                .min(TURN_START_TIMEOUT + TURN_RECONNECT_GRACE);
                            let deadline = Instant::now() + TURN_START_TIMEOUT - age;
                            TurnStart::ProviderPending(Some(deadline))
                        } else {
                            TurnStart::Unavailable
                        }
                    }
                    _ => TurnStart::Unavailable,
                },
            );
        }
        let body = match body {
            Ok(body) => body,
            Err(_) if native => return Ok(TurnStart::Unavailable),
            Err(_) => {
                return Err(Error::unavailable(
                    "Provider turn start response body was interrupted.",
                ));
            }
        };
        let started: Value = serde_json::from_slice(&body).map_err(Error::internal)?;
        let offset = started["offset"]
            .as_u64()
            .ok_or_else(|| Error::bad("Invalid turn start cursor."))?;
        // A sealed turn still needs exact receipt and output validation.
        // The age cutoff below governs an active startup observation.
        if native && started[NATIVE_TURN_COMPLETED] == true {
            return Ok(TurnStart::Completed(offset));
        }
        if native
            && started[NATIVE_PROVIDER_ELAPSED_MS]
                .as_u64()
                .is_some_and(|elapsed_ms| Duration::from_millis(elapsed_ms) >= TURN_START_TIMEOUT)
        {
            return Ok(TurnStart::ProviderOverdue);
        }
        Ok(TurnStart::Started(offset))
    }

    async fn relay_turn(
        &self,
        mut offset: u64,
        completion: &mut (
                 impl Future<Output = Result<crate::background_jobs::controller::TurnReceipt>> + Unpin
             ),
        output_ended: &CancellationToken,
        stdout: &mut (impl tokio::io::AsyncWrite + Unpin),
        stderr: &mut (impl tokio::io::AsyncWrite + Unpin),
    ) -> Result<i32> {
        let mut receipt: Option<crate::background_jobs::controller::TurnReceipt> = None;
        let mut receipt_failure: Option<(Error, Instant)> = None;
        let mut output_interrupted = false;
        let mut reader = None;
        let mut reconnect_until = None;
        let mut progress = OutputProgress::default();
        let result = 'relay: loop {
            if let Some(receipt) = &receipt {
                if offset == receipt.log_end {
                    break Ok(receipt.code);
                }
                if offset > receipt.log_end {
                    break Err(Error::bad("Output crossed the turn boundary."));
                }
            }
            let packet = {
                let packet = retry_turn_observation(
                    &mut reconnect_until,
                    || true,
                    async || {
                        if reader.is_none() {
                            let response = self.logs(offset).await?;
                            let stream = response
                                .bytes_stream()
                                .map(|result| result.map_err(std::io::Error::other));
                            reader =
                                Some(BufReader::new(tokio_util::io::StreamReader::new(stream)));
                        }
                        let read = wire::read(reader.as_mut().unwrap());
                        match tokio::time::timeout(TURN_LOG_READ_TIMEOUT, read).await {
                            Ok(Ok(Some(packet))) => TurnLogPacket::decode(&packet, offset),
                            Ok(Err(error))
                                if error.code.as_deref() == Some(wire::INVALID_WIRE_FRAME) =>
                            {
                                Err(error)
                            }
                            _ => {
                                reader = None;
                                progress = OutputProgress::default();
                                Err(Error::unavailable("Provider turn output was interrupted."))
                            }
                        }
                    },
                );
                tokio::pin!(packet);
                loop {
                    let drain_until = receipt_failure.as_ref().map(|(_, deadline)| *deadline);
                    tokio::select! {
                        result = &mut *completion, if receipt.is_none() && receipt_failure.is_none() => {
                            match result {
                                Ok(finished) => {
                                    if offset == finished.log_end {
                                        break 'relay Ok(finished.code);
                                    }
                                    if offset > finished.log_end {
                                        break 'relay Err(Error::bad("Output crossed the turn boundary."));
                                    }
                                    receipt = Some(finished);
                                }
                                Err(error) => {
                                    // Let valid output drain through its terminal cursor while it advances.
                                    receipt_failure = Some((error, Instant::now() + TURN_LOG_READ_TIMEOUT));
                                }
                            }
                        }
                        packet = &mut packet => break packet,
                        () = tokio::time::sleep_until(drain_until.unwrap_or_else(Instant::now)), if drain_until.is_some() => {
                            break 'relay Err(receipt_failure.take().unwrap().0);
                        }
                    }
                }
            };
            let packet = match packet {
                Ok(packet) => packet,
                Err(error) => {
                    if let Some((failure, _)) = receipt_failure {
                        break Err(failure);
                    }
                    // Preserve the intact receipt read. The failed output channel
                    // can be ignored only if its full range was already forwarded.
                    output_ended.cancel();
                    let observed = match receipt {
                        Some(receipt) => Some(receipt),
                        None => (&mut *completion).await.ok(),
                    };
                    if let Some(receipt) = observed {
                        if receipt.log_end < offset {
                            break Err(Error::bad("Output crossed the turn boundary."));
                        }
                        if receipt.log_end == offset {
                            break Ok(receipt.code);
                        }
                        output_interrupted = true;
                    }
                    if error.code.as_deref() == Some(INVALID_TURN_LOG_PACKET) {
                        break Err(error);
                    }
                    break Err(Error::unavailable(error.message));
                }
            };
            progress.received();
            if progress.observed_span >= HEALTHY_OUTPUT_SPAN {
                reconnect_until = None;
            }
            match packet {
                TurnLogPacket::Heartbeat => {}
                TurnLogPacket::End => {
                    if let Some((failure, _)) = receipt_failure {
                        break Err(failure);
                    }
                    output_ended.cancel();
                    let observed = match receipt {
                        Some(receipt) => Ok(receipt),
                        None => (&mut *completion).await,
                    };
                    break observed.and_then(|receipt| {
                        if receipt.log_end != offset {
                            output_interrupted = receipt.log_end > offset;
                            return Err(Error::bad("Output ended outside the turn boundary."));
                        }
                        Ok(receipt.code)
                    });
                }
                TurnLogPacket::Log { next, output } => {
                    if receipt
                        .as_ref()
                        .is_some_and(|receipt| next > receipt.log_end)
                    {
                        output_interrupted = true;
                        break Err(Error::bad("Output crossed the turn boundary."));
                    }
                    if let Some((is_error, bytes)) = output {
                        let written = if is_error {
                            stderr.write_all(&bytes).await
                        } else {
                            stdout.write_all(&bytes).await
                        };
                        if let Err(error) = written {
                            break Err(error.into());
                        }
                    }
                    offset = next;
                    if let Some((_, deadline)) = &mut receipt_failure {
                        *deadline = Instant::now() + TURN_LOG_READ_TIMEOUT;
                    }
                }
            }
        };

        // Tokio stdio can still have a pending write after write_all returns.
        // Drain both streams before leaving the attempt, including on failure.
        if output_interrupted {
            // The matching receipt proves the provider has ended. Tag the
            // missing tail so the worker cannot replay the completed turn.
            stdout.write_all(OUTPUT_INTERRUPTED_EVENT).await?;
        }
        let stdout_flushed = stdout.flush().await;
        let stderr_flushed = stderr.flush().await;
        stdout_flushed?;
        stderr_flushed?;
        result
    }

    async fn stop(&self, turn: Option<&str>) {
        let url = turn.filter(|turn| uuid(turn).is_ok()).map_or_else(
            || self.url.clone(),
            |turn| format!("{}?turn={turn}", self.url),
        );
        let _ = self
            .http
            .delete(url)
            .bearer_auth(&self.token)
            .timeout(Duration::from_secs(17))
            .send()
            .await;
    }
}

enum TurnLogPacket {
    Heartbeat,
    End,
    Log {
        next: u64,
        output: Option<(bool, Vec<u8>)>,
    },
}

impl TurnLogPacket {
    fn decode(packet: &Value, offset: u64) -> Result<Self> {
        match packet["type"].as_str() {
            Some("heartbeat") => return Ok(Self::Heartbeat),
            Some("end") => {
                if packet["offset"].as_u64() != Some(offset) {
                    return Err(invalid_turn_log_packet("Invalid turn log boundary."));
                }
                return Ok(Self::End);
            }
            _ => {}
        }
        let next = packet["offset"]
            .as_u64()
            .filter(|next| *next > offset)
            .ok_or_else(|| invalid_turn_log_packet("Invalid turn log boundary."))?;
        let event: Event = serde_json::from_value(packet["event"].clone())
            .map_err(|_| invalid_turn_log_packet("Invalid execution output."))?;
        let output = match event {
            Event::Output { stderr, data } => Some((
                stderr,
                STANDARD
                    .decode(data)
                    .map_err(|_| invalid_turn_log_packet("Invalid execution output."))?,
            )),
            _ => None,
        };
        Ok(Self::Log { next, output })
    }
}

fn invalid_turn_log_packet(message: &'static str) -> Error {
    Error::coded(400, INVALID_TURN_LOG_PACKET, message)
}

/// Admit retries during a bounded window and let each individually timed
/// observation finish. A recovered controller can take a full long poll to
/// report that the turn is still pending. Once opened, the window retains its
/// deadline if the caller stops admitting new reconnects.
async fn retry_turn_observation<T>(
    reconnect_until: &mut Option<Instant>,
    may_start_reconnect: impl Fn() -> bool,
    mut observe: impl AsyncFnMut() -> Result<T>,
) -> Result<T> {
    let reconnectable = |error: &Error| matches!(error.status, 408 | 502..=504);
    let error = match observe().await {
        Err(error) if reconnectable(&error) && may_start_reconnect() => error,
        result => return result,
    };
    let deadline = *reconnect_until.get_or_insert_with(|| Instant::now() + TURN_RECONNECT_GRACE);
    loop {
        let next = (Instant::now() + TURN_RECONNECT_DELAY).min(deadline);
        tokio::time::sleep_until(next).await;
        if Instant::now() >= deadline {
            return Err(error);
        }
        let result = observe().await;
        if !result.as_ref().is_err_and(reconnectable) {
            return result;
        }
    }
}

#[derive(Default)]
struct OutputProgress {
    first_packet: Option<tokio::time::Instant>,
    observed_span: Duration,
}

impl OutputProgress {
    fn received(&mut self) {
        let now = tokio::time::Instant::now();
        let first = self.first_packet.get_or_insert(now);
        self.observed_span = now.duration_since(*first);
    }
}

async fn relay_attempt_output<F, Fut>(
    mut connect: F,
    stdout: &mut (impl tokio::io::AsyncWrite + Unpin),
    stderr: &mut (impl tokio::io::AsyncWrite + Unpin),
) -> Result<()>
where
    F: FnMut(u64) -> Fut,
    Fut: Future<Output = Result<reqwest::Response>>,
{
    let mut offset = 0;
    let mut failures = 0;
    loop {
        let mut progress = OutputProgress::default();
        let result = match connect(offset).await {
            Ok(logs)
                if logs
                    .headers()
                    .get("content-type")
                    .and_then(|value| value.to_str().ok())
                    == Some(super::logs::CONTENT_TYPE) =>
            {
                relay_cursor_output(logs, &mut offset, stdout, stderr, &mut progress).await
            }
            // Old controllers cannot resume safely: use the legacy reader once.
            Ok(logs) if offset == 0 => return relay_output(logs, stdout, stderr).await,
            Ok(_) => {
                return Err(Error::unavailable(
                    "Execution output cursor support changed.",
                ));
            }
            Err(error) => Err(error),
        };
        if result.as_ref().is_ok()
            || result
                .as_ref()
                .is_err_and(|error| error.message == LOCAL_OUTPUT_FAILURE)
        {
            return result;
        }
        if progress.observed_span >= HEALTHY_OUTPUT_SPAN {
            failures = 0;
        }
        if failures >= 3 {
            return result;
        }
        failures += 1;
        tracing::warn!(
            offset,
            failures,
            "Reconnecting output of the same execution attempt"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

/// A failed channel cannot truncate its intact peer. Output readers bound
/// transport inactivity per record, so an actively draining backlog can finish.
async fn collect_completion<T>(
    output: impl Future<Output = Result<()>>,
    status: impl Future<Output = Result<T>>,
) -> (Result<()>, Result<T>) {
    tokio::pin!(output, status);
    tokio::select! {
        output = &mut output => {
            let status = if output.is_ok() {
                tokio::time::timeout(RECONCILE_TIMEOUT, status).await
                    .unwrap_or_else(|_| Err(Error::unavailable("Execution completion is not confirmed.")))
            } else {
                status.await
            };
            (output, status)
        }
        status = &mut status => {
            (output.await, status)
        }
    }
}

/// Closed, payload-free reasons issued only by an authenticated controller.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalReason {
    NativeOutputLimit,
}

impl TerminalReason {
    pub(crate) fn message(self) -> &'static str {
        match self {
            Self::NativeOutputLimit => "Native output exceeded its bounded log budget.",
        }
    }
}

/// Read only the terminal result of this exact attempt. Both controller backends
/// publish it after finalization and physical ownership release.
#[derive(Clone, Debug)]
pub(crate) struct ControllerResult {
    pub code: i32,
    pub finalization_failed: bool,
    pub physical_finalized: bool,
    pub terminal_reason: Option<TerminalReason>,
    pub native_cleanup: Option<String>,
}

pub(crate) fn cleanup_result(value: &Value, attempt: &str) -> Option<ControllerResult> {
    if value["StatusCode"] != super::CONTROLLER_FAILED
        || value["FinalizationFailed"] != true
        || value["PhysicalFinalized"] == true
        || value["NativeCleanup"]["attemptId"] != attempt
        || value["NativeCleanup"]["workloadFenced"] != true
    {
        return None;
    }
    let message = value["NativeCleanup"]["message"]
        .as_str()
        .filter(|text| text.len() <= 8192)?;
    Some(ControllerResult {
        code: super::CONTROLLER_FAILED,
        finalization_failed: true,
        physical_finalized: false,
        terminal_reason: None,
        native_cleanup: Some(
            message
                .chars()
                .filter(|c| !c.is_control())
                .take(2048)
                .collect(),
        ),
    })
}

pub(crate) async fn wait_for_exit(
    http: &reqwest::Client,
    url: &str,
    token: &str,
) -> Result<ControllerResult> {
    wait_result(http, url, token, "", None).await
}

pub(crate) async fn read_codex_close(
    http: &reqwest::Client,
    url: &str,
    token: &str,
    timeout: Duration,
) -> Result<Option<ControllerResult>> {
    let response = wait_response(http, url, token, CODEX_CLOSE_WAIT_QUERY, Some(timeout)).await?;
    if response.status() == StatusCode::ACCEPTED {
        return Ok(None);
    }
    let value = decode_wait_response(response).await?;
    let attempt = url.rsplit('/').next().unwrap_or_default();
    terminal_result(&value, attempt).map(Some)
}

pub(crate) async fn observe_cleanup_retirement(
    http: &reqwest::Client,
    url: &str,
    token: &str,
) -> Result<ControllerResult> {
    wait_result(http, url, token, NATIVE_CLEANUP_RETIREMENT_QUERY, None).await
}

pub(crate) async fn read_cleanup_retirement(
    http: &reqwest::Client,
    url: &str,
    token: &str,
) -> Result<Value> {
    wait_value(http, url, token, NATIVE_CLEANUP_RETIREMENT_QUERY, None).await
}

/// Plain, attempt-scoped flush failure. A structured Native receipt must be
/// evaluated against current cleanup state by the controller's DELETE path.
pub(crate) fn plain_finalization_failure(value: &Value) -> Option<ControllerResult> {
    if !value["NativeCleanup"].is_null() {
        return None;
    }
    terminal_result(value, "")
        .ok()
        .filter(|result| result.finalization_failed)
}

pub(crate) async fn observe_plain_finalization_failure(
    http: &reqwest::Client,
    url: &str,
    token: &str,
) -> Result<Option<ControllerResult>> {
    let value = wait_value(http, url, token, "", None).await?;
    Ok(plain_finalization_failure(&value))
}

async fn wait_result(
    http: &reqwest::Client,
    url: &str,
    token: &str,
    query: &str,
    timeout: Option<Duration>,
) -> Result<ControllerResult> {
    let value = wait_value(http, url, token, query, timeout).await?;
    let attempt = url.rsplit('/').next().unwrap_or_default();
    terminal_result(&value, attempt)
}

async fn wait_value(
    http: &reqwest::Client,
    url: &str,
    token: &str,
    query: &str,
    timeout: Option<Duration>,
) -> Result<Value> {
    decode_wait_response(wait_response(http, url, token, query, timeout).await?).await
}

async fn wait_response(
    http: &reqwest::Client,
    url: &str,
    token: &str,
    query: &str,
    timeout: Option<Duration>,
) -> Result<reqwest::Response> {
    let wait_url = if query.is_empty() {
        format!("{url}/wait")
    } else {
        format!("{url}/wait?{query}")
    };
    let mut request = http.post(wait_url).bearer_auth(token);
    if let Some(timeout) = timeout {
        request = request.timeout(timeout);
    }
    let response = request
        .send()
        .await
        .map_err(|_| Error::unavailable("Could not wait for execution."))?;
    if !response.status().is_success() {
        return Err(Error::unavailable("Could not wait for execution."));
    }
    Ok(response)
}

async fn decode_wait_response(response: reqwest::Response) -> Result<Value> {
    response
        .json()
        .await
        .map_err(|_| Error::unavailable("Execution completion connection was interrupted."))
}

fn terminal_result(value: &Value, attempt: &str) -> Result<ControllerResult> {
    let code = value["StatusCode"]
        .as_i64()
        .filter(|n| (0..=255).contains(n))
        .map(|n| n as i32)
        .ok_or_else(|| Error::bad("Invalid execution exit status."))?;
    let cleanup = cleanup_result(value, attempt);
    let retired = cleanup.is_some() && value["NativeCleanup"]["retired"] == true;
    let finalization_failed =
        value["FinalizationFailed"] == true && code == super::CONTROLLER_FAILED && !retired;
    let physical_finalized =
        retired || (value["PhysicalFinalized"] == true && value["FinalizationFailed"] != true);
    let terminal_reason = if code == super::CONTROLLER_FAILED && physical_finalized && !retired {
        serde_json::from_value(value["TerminalReason"].clone()).ok()
    } else {
        None
    };
    let native_cleanup = if retired {
        Some("Native disk cleanup completed. The attempt's exit status is unknown, and automatic replay was stopped.".into())
    } else {
        cleanup.and_then(|result| result.native_cleanup)
    };
    Ok(ControllerResult {
        native_cleanup,
        code,
        finalization_failed,
        physical_finalized,
        terminal_reason,
    })
}

/// A cursor is acknowledged only after the complete frame reached its output.
async fn relay_cursor_output(
    logs: reqwest::Response,
    offset: &mut u64,
    stdout: &mut (impl tokio::io::AsyncWrite + Unpin),
    stderr: &mut (impl tokio::io::AsyncWrite + Unpin),
    progress: &mut OutputProgress,
) -> Result<()> {
    let stream = logs
        .bytes_stream()
        .map(|result| result.map_err(std::io::Error::other));
    let mut reader = BufReader::new(tokio_util::io::StreamReader::new(stream));
    loop {
        let packet = tokio::time::timeout(Duration::from_secs(10), wire::read(&mut reader))
            .await
            .map_err(|_| {
                Error::unavailable("Execution output stopped making transport progress.")
            })??
            .ok_or_else(|| {
                Error::unavailable("Execution output ended without a completion marker.")
            })?;
        match packet["type"].as_str() {
            Some("heartbeat") => {
                progress.received();
                continue;
            }
            Some("end") if packet["offset"].as_u64() == Some(*offset) => {
                stdout.flush().await?;
                stderr.flush().await?;
                return Ok(());
            }
            Some("log") => {
                let next = packet["offset"]
                    .as_u64()
                    .filter(|next| *next > *offset)
                    .ok_or_else(|| Error::bad("Invalid execution output cursor."))?;
                let event: Event =
                    wire::decode(packet["event"].clone(), "Invalid execution output.")?;
                if let Event::Output {
                    stderr: to_stderr,
                    data,
                } = event
                {
                    let bytes = STANDARD
                        .decode(data)
                        .map_err(|_| Error::bad("Invalid execution output."))?;
                    if to_stderr {
                        stderr
                            .write_all(&bytes)
                            .await
                            .map_err(|_| Error::bad(LOCAL_OUTPUT_FAILURE))?;
                        stderr
                            .flush()
                            .await
                            .map_err(|_| Error::bad(LOCAL_OUTPUT_FAILURE))?;
                    } else {
                        stdout
                            .write_all(&bytes)
                            .await
                            .map_err(|_| Error::bad(LOCAL_OUTPUT_FAILURE))?;
                        stdout
                            .flush()
                            .await
                            .map_err(|_| Error::bad(LOCAL_OUTPUT_FAILURE))?;
                    }
                }
                *offset = next;
                progress.received();
            }
            _ => return Err(Error::bad("Invalid execution output packet.")),
        }
    }
}

/// Writes attempt output to this process's stdout and stderr.
async fn relay_output(
    logs: reqwest::Response,
    stdout: &mut (impl tokio::io::AsyncWrite + Unpin),
    stderr: &mut (impl tokio::io::AsyncWrite + Unpin),
) -> Result<()> {
    let stream = logs
        .bytes_stream()
        .map(|r| r.map_err(std::io::Error::other));
    let mut reader = BufReader::new(tokio_util::io::StreamReader::new(stream));
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), wire::read(&mut reader))
            .await
            .map_err(|_| Error::unavailable("Execution output stopped making transport progress."))?
            .map_err(|error| {
                if error.status == 500 {
                    Error::unavailable("Execution output connection was interrupted.")
                } else {
                    error
                }
            })?;
        let Some(event) = event else {
            stdout.flush().await?;
            stderr.flush().await?;
            return Ok(());
        };
        let Event::Output {
            stderr: to_stderr,
            data,
        } = wire::decode(event, "Invalid execution output.")?
        else {
            continue;
        };
        let bytes = STANDARD
            .decode(data)
            .map_err(|_| Error::bad("Invalid execution output."))?;
        if to_stderr {
            stderr.write_all(&bytes).await?;
        } else {
            stdout.write_all(&bytes).await?;
        }
    }
}

pub async fn client(id: &str, stop: CancellationToken) -> Result<i32> {
    uuid(id)?;
    let base = std::env::var("RUNNER_URL").map_err(|_| Error::bad("Missing runner URL."))?;
    let token =
        std::env::var("RUNNER_TOKEN").map_err(|_| Error::bad("Missing runner credential."))?;
    let http = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(Error::internal)?;
    let controller = Controller {
        http,
        url: format!("{base}/runs/{id}"),
        token,
    };
    let turn = std::env::var("CAIRN_PROVIDER_TURN").ok();
    let mode = match std::env::var(MANAGED_NATIVE_RUN_ENV).as_deref() {
        Ok("1") => StartupMode::Native,
        Ok(RETAINED_NATIVE_START_MODE) => StartupMode::RetainedNative,
        _ => StartupMode::Ordinary,
    };
    let result = if std::env::var_os(RETAINED_ANTIGRAVITY_RELAY_ENV).is_some() {
        let turn = turn
            .as_deref()
            .ok_or_else(|| Error::bad("Missing retained Antigravity turn."))?;
        tokio::select! {
            () = stop.cancelled() => Ok(STOPPED),
            result = controller.observe_turn(turn, mode, AntigravityStopObservation::Retained, None) => result,
        }
    } else if std::env::var_os(MANAGED_ANTIGRAVITY_STOP_DRAIN_ENV).is_some() {
        controller
            .run_antigravity(turn.as_deref(), mode, &stop)
            .await
    } else {
        let result = tokio::select! {
            () = stop.cancelled() => Ok(STOPPED),
            result = controller.run(turn.as_deref(), mode, None) => result,
        };
        if stop.is_cancelled() && !preserve_codex_attempt(id).await {
            controller.stop(None).await;
        }
        result
    };
    match result {
        Err(error) if error.is_unavailable() => {
            eprintln!("{}", error.message);
            Ok(CONTROLLER_INTERRUPTED)
        }
        Ok(STOPPED) if !stop.is_cancelled() => Ok(CONTROLLER_INTERRUPTED),
        result => result,
    }
}

impl Controller {
    async fn run_antigravity(
        &self,
        turn: Option<&str>,
        mode: StartupMode,
        stop: &CancellationToken,
    ) -> Result<i32> {
        let drain = AntigravityDrain {
            started: AtomicBool::new(false),
            stop,
        };
        let result = {
            let relay = self.run(turn, mode, Some(&drain));
            tokio::pin!(relay);

            tokio::select! {
                biased;
                () = stop.cancelled() => {
                    if drain.started.load(Ordering::Relaxed) {
                        let _ = tokio::time::timeout(ANTIGRAVITY_STOP_DRAIN, async {
                            tokio::join!(&mut relay, self.stop(turn))
                        }).await;
                        Some(Ok(STOPPED))
                    } else {
                        None
                    }
                }
                result = &mut relay => Some(result),
            }
        };
        if let Some(result) = result {
            return result;
        }

        let _ = tokio::time::timeout(ANTIGRAVITY_STOP_DRAIN, async {
            if let Some(turn) = turn {
                // The controller may have registered the attempt before the
                // POST reply. Observe that turn without continuing the POST.
                let _ = tokio::join!(
                    self.observe_turn(turn, mode, AntigravityStopObservation::Drain(stop), None),
                    self.stop(Some(turn))
                );
            } else {
                self.stop(None).await;
            }
        })
        .await;
        Ok(STOPPED)
    }
}

async fn preserve_codex_attempt(attempt: &str) -> bool {
    let (Some(directory), Ok(run), Ok(turn)) = (
        std::env::var_os(MANAGED_CODEX_RECOVERY_DIR_ENV),
        std::env::var(MANAGED_CODEX_RUN_ENV),
        std::env::var("CAIRN_PROVIDER_TURN"),
    ) else {
        return false;
    };
    if uuid(&run).is_err() || uuid(&turn).is_err() {
        return false;
    }
    let attempt = attempt.to_owned();
    tokio::task::spawn_blocking(move || {
        crate::worker::checkpoint::RunCheckpoint::pending_codex_close_on_disk(
            std::path::Path::new(&directory),
            &run,
            &attempt,
            &turn,
        )
        // If the manager's proof cannot be read, its explicit fence or the
        // existing node lease can still stop this exact attempt.
        .unwrap_or(true)
    })
    .await
    .unwrap_or(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_finalization_failure_rejects_structured_cleanup_receipts() {
        let mut receipt = json!({
            "StatusCode": super::super::CONTROLLER_FAILED,
            "FinalizationFailed": true,
        });
        assert!(plain_finalization_failure(&receipt).is_some());
        receipt["NativeCleanup"] = json!({
            "attemptId": "different-attempt",
            "workloadFenced": true,
            "message": "Pending Native cleanup",
        });
        assert!(plain_finalization_failure(&receipt).is_none());
    }

    #[tokio::test]
    async fn broken_output_preserves_terminal_status_in_both_orders() {
        use axum::{
            Router,
            body::Body,
            routing::{get, post},
        };
        for code in [0, super::super::CONTROLLER_FAILED] {
            for logs_first in [true, false] {
                let logs = move || async move {
                    if !logs_first {
                        tokio::time::sleep(Duration::from_millis(30)).await;
                    }
                    // A partial final frame is a real relay_output failure.
                    Body::from("{\"type\":")
                };
                let wait = move || async move {
                    if logs_first {
                        tokio::time::sleep(Duration::from_millis(30)).await;
                    }
                    axum::Json(json!({ "StatusCode": code }))
                };
                let app = Router::new()
                    .route("/runs/fixture", post(|| async {}))
                    .route("/runs/fixture/logs", get(logs))
                    .route("/runs/fixture/wait", post(wait));
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
                let address = listener.local_addr().unwrap();
                let server = tokio::spawn(async move {
                    axum::serve(listener, app).await.unwrap();
                });
                let controller = Controller {
                    http: reqwest::Client::new(),
                    url: format!("http://{address}/runs/fixture"),
                    token: "fixture".into(),
                };
                assert_eq!(
                    controller
                        .run(None, StartupMode::Ordinary, None)
                        .await
                        .unwrap(),
                    code,
                    "logs_first={logs_first}"
                );
                server.abort();
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_channel_or_confirmed_exit_preserves_its_intact_peer() {
        let started = tokio::time::Instant::now();
        let (output, status) = collect_completion(
            async { Err(Error::unavailable("fixture output cut")) },
            async {
                tokio::time::sleep(RECONCILE_TIMEOUT * 2).await;
                Ok(0)
            },
        )
        .await;
        assert!(output.is_err());
        assert_eq!(status.unwrap(), 0);
        assert_eq!(started.elapsed(), RECONCILE_TIMEOUT * 2);
        let (output, status) = collect_completion(
            async {
                tokio::time::sleep(RECONCILE_TIMEOUT * 2).await;
                Ok(())
            },
            async { Ok(0) },
        )
        .await;
        assert!(output.is_ok());
        assert_eq!(status.unwrap(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn failed_wait_never_truncates_an_intact_attempt_output_channel() {
        let started = tokio::time::Instant::now();
        let duration = RECONCILE_TIMEOUT * 2;
        let (output, status) = collect_completion::<i32>(
            async {
                tokio::time::sleep(duration).await;
                Ok(())
            },
            async { Err(Error::unavailable("fixture wait transport failed")) },
        )
        .await;
        assert!(output.is_ok());
        assert!(status.is_err());
        assert!(started.elapsed() >= duration);
    }

    #[tokio::test]
    async fn failed_initial_wait_does_not_issue_unreserved_reads() {
        use axum::{
            Router,
            routing::{get, post},
        };
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let requests = Arc::new(AtomicUsize::new(0));
        let count = requests.clone();
        let app = Router::new()
            .route("/runs/fixture", post(|| async {}))
            .route("/runs/fixture/logs", get(|| async { "" }))
            .route(
                "/runs/fixture/wait",
                post(move || {
                    let count = count.clone();
                    async move {
                        count.fetch_add(1, Ordering::SeqCst);
                        StatusCode::SERVICE_UNAVAILABLE
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}/runs/fixture"),
            token: "fixture".into(),
        };
        assert!(
            controller
                .run(None, StartupMode::Ordinary, None)
                .await
                .unwrap_err()
                .is_unavailable()
        );
        assert_eq!(requests.load(Ordering::SeqCst), 1);
        server.abort();
    }

    #[tokio::test(start_paused = true)]
    async fn delayed_headers_and_silent_bodies_cannot_reset_connection_failures() {
        let mut requests = 0;
        let connect = |_offset| {
            requests += 1;
            async {
                tokio::time::sleep(Duration::from_secs(6)).await;
                let body = reqwest::Body::wrap_stream(futures_util::stream::pending::<
                    std::io::Result<bytes::Bytes>,
                >());
                let response = axum::http::Response::builder()
                    .status(200)
                    .header("content-type", super::super::logs::CONTENT_TYPE)
                    .body(body)
                    .unwrap();
                Ok(reqwest::Response::from(response))
            }
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let result = tokio::time::timeout(
            Duration::from_secs(100),
            relay_attempt_output(connect, &mut stdout, &mut stderr),
        )
        .await;
        assert!(
            result.is_ok(),
            "silent attempts must exhaust the reconnect ceiling"
        );
        assert!(result.unwrap().is_err());
        assert_eq!(requests, 4);
        assert!(stdout.is_empty() && stderr.is_empty());
    }

    #[test]
    fn startup_rejections_are_backend_neutral_and_preserve_capacity_detection() {
        let (message, capacity) = startup_rejection(
            StatusCode::CONFLICT,
            Some("Native workspace is still active."),
            false,
        );
        assert!(message.starts_with("Execution controller rejected startup"));
        assert!(message.ends_with("Native workspace is still active."));
        assert!(!capacity);
        for reason in [
            "All VM slots are occupied.",
            "The native execution slot is occupied.",
            "Shared node resources are under pressure.",
        ] {
            let native_refusal =
                native_preparation_refused(StatusCode::SERVICE_UNAVAILABLE, Some(reason), None);
            let (message, capacity) = startup_rejection(
                StatusCode::SERVICE_UNAVAILABLE,
                Some(reason),
                native_refusal,
            );
            assert!(message.starts_with(crate::nodes::placement::NO_CAPACITY));
            assert!(capacity);
        }
        assert!(native_preparation_refused(
            StatusCode::SERVICE_UNAVAILABLE,
            Some(crate::nodes::disk_capacity::NATIVE_SLOT_OCCUPIED),
            None,
        ));
        assert!(native_preparation_refused(
            StatusCode::SERVICE_UNAVAILABLE,
            Some("Shared node resources are under pressure."),
            Some(crate::nodes::disk_capacity::NATIVE_DISK_RETIRING),
        ));
        assert!(!native_preparation_refused(
            StatusCode::SERVICE_UNAVAILABLE,
            Some("All VM slots are occupied."),
            None,
        ));
        let (_, capacity) = startup_rejection(
            StatusCode::SERVICE_UNAVAILABLE,
            Some("VM controller unavailable"),
            false,
        );
        assert!(!capacity);
        for reason in [
            crate::nodes::disk_capacity::NATIVE_PREPARATION_HEADROOM,
            crate::nodes::disk_capacity::NATIVE_PREPARATION_SHARED_BUDGET,
        ] {
            let (message, capacity) = startup_rejection(
                StatusCode::INSUFFICIENT_STORAGE,
                Some(reason),
                native_preparation_refused(StatusCode::INSUFFICIENT_STORAGE, Some(reason), None),
            );
            assert!(message.starts_with(crate::nodes::placement::NO_CAPACITY));
            assert!(capacity);
        }
        assert!(!startup_rejection(StatusCode::INSUFFICIENT_STORAGE, None, false).1);
    }
}

#[cfg(test)]
mod physical_result_tests {
    use super::*;

    #[test]
    fn cleanup_evidence_is_attempt_bound_and_never_physical_finalization() {
        let attempt = crate::config::id();
        let mut value = json!({"StatusCode":70,"FinalizationFailed":true,"NativeCleanup":{"attemptId":attempt,"workloadFenced":true,"message":"disk held by valkey pid 42"}});
        let result = cleanup_result(&value, &attempt).unwrap();
        assert!(!result.physical_finalized);
        assert_eq!(
            result.native_cleanup.as_deref(),
            Some("disk held by valkey pid 42")
        );
        assert!(cleanup_result(&value, &crate::config::id()).is_none());
        value["PhysicalFinalized"] = true.into();
        assert!(cleanup_result(&value, &attempt).is_none());
        value["PhysicalFinalized"] = false.into();
        value["NativeCleanup"]["workloadFenced"] = false.into();
        assert!(cleanup_result(&value, &attempt).is_none());
    }

    #[tokio::test]
    async fn terminal_reason_requires_a_closed_value_and_failed_physically_finalized_status() {
        use axum::{Router, routing::post};
        for (value, expected) in [
            (
                json!({
                    "StatusCode": 70,
                    "PhysicalFinalized": true,
                    "TerminalReason": "native_output_limit",
                    "futureField": true
                }),
                Some(TerminalReason::NativeOutputLimit),
            ),
            (
                json!({
                    "StatusCode": 70,
                    "PhysicalFinalized": true
                }),
                None,
            ),
            (
                json!({
                    "StatusCode": 70,
                    "PhysicalFinalized": true,
                    "TerminalReason": "future_reason"
                }),
                None,
            ),
            (
                json!({
                    "StatusCode": 70,
                    "PhysicalFinalized": true,
                    "TerminalReason": {
                        "reason": "native_output_limit"
                    }
                }),
                None,
            ),
            (
                json!({
                    "StatusCode": 70,
                    "TerminalReason": "native_output_limit"
                }),
                None,
            ),
            (
                json!({
                    "StatusCode": 0,
                    "PhysicalFinalized": true,
                    "TerminalReason": "native_output_limit"
                }),
                None,
            ),
            (
                json!({
                    "StatusCode": 143,
                    "PhysicalFinalized": true,
                    "TerminalReason": "native_output_limit"
                }),
                None,
            ),
            (
                json!({
                    "StatusCode": 70,
                    "PhysicalFinalized": true,
                    "FinalizationFailed": true,
                    "TerminalReason": "native_output_limit"
                }),
                None,
            ),
        ] {
            let code = value["StatusCode"].as_i64().unwrap() as i32;
            let app = Router::new().route(
                "/wait",
                post(move || {
                    let value = value.clone();
                    async move { axum::Json(value) }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let result = wait_for_exit(
                &reqwest::Client::new(),
                &format!("http://{address}"),
                "fixture",
            )
            .await;
            server.abort();
            let result = result.unwrap();
            assert_eq!(result.code, code);
            assert_eq!(result.terminal_reason, expected);
        }
    }

    #[tokio::test]
    async fn exit_code_and_legacy_markers_never_substitute_for_a_physical_certificate() {
        use axum::{Router, routing::post};
        for (value, confirmed) in [
            (
                json!({
                    "StatusCode": 70,
                    "FinalizationFailed": true,
                    "NativeCleanup": {
                        "attemptId": "another-attempt",
                        "workloadFenced": true,
                        "message": "Pending cleanup",
                        "retired": true
                    }
                }),
                false,
            ),
            (
                json!({
                    "StatusCode": 70,
                    "FinalizationFailed": true,
                    "NativeCleanup": {
                        "attemptId": "fixture",
                        "workloadFenced": false,
                        "message": "Pending cleanup",
                        "retired": true
                    }
                }),
                false,
            ),
            (json!({"StatusCode":0}), false),
            (json!({"StatusCode":0,"PhysicalFinalized":false}), false),
            (json!({"StatusCode":17,"PhysicalFinalized":true}), true),
            (json!({"StatusCode":143,"PhysicalFinalized":true}), true),
            (
                json!({"StatusCode":70,"PhysicalFinalized":true,"FinalizationFailed":true}),
                false,
            ),
        ] {
            let expected_failure = value["StatusCode"] == super::super::CONTROLLER_FAILED
                && value["FinalizationFailed"] == true;
            let app = Router::new().route(
                "/runs/fixture/wait",
                post(move || {
                    let value = value.clone();
                    async move { axum::Json(value) }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();
            let server = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });
            let result = wait_for_exit(
                &reqwest::Client::new(),
                &format!("http://{address}/runs/fixture"),
                "fixture",
            )
            .await
            .unwrap();
            assert_eq!(result.physical_finalized, confirmed);
            assert_eq!(result.finalization_failed, expected_failure);
            assert!(result.native_cleanup.is_none());
            server.abort();
        }
    }

    #[tokio::test]
    async fn native_start_rejection_requires_definite_controller_evidence() {
        use axum::{Json, Router, routing::post};

        let app = Router::new()
            .route(
                "/uncertain",
                post(|| async { (StatusCode::SERVICE_UNAVAILABLE, "VM controller unavailable") }),
            )
            .route(
                "/exclusive",
                post(|| async {
                    (
                        StatusCode::CONFLICT,
                        Json(json!({ "error": "Exclusive execution is active." })),
                    )
                }),
            )
            .route(
                "/capacity",
                post(|| async {
                    (
                        StatusCode::SERVICE_UNAVAILABLE,
                        Json(json!({
                            "error": crate::nodes::disk_capacity::NATIVE_SLOT_OCCUPIED,
                        })),
                    )
                }),
            )
            .route(
                "/retained",
                post(|| async {
                    (
                        StatusCode::CONFLICT,
                        Json(json!({
                            "code": crate::native::RETAINED_WORKSPACE_UNAVAILABLE,
                        })),
                    )
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        for (path, mode, expected) in [
            ("uncertain", StartupMode::RetainedNative, None),
            ("uncertain", StartupMode::Ordinary, Some((false, false))),
            ("exclusive", StartupMode::Native, Some((false, false))),
            ("exclusive", StartupMode::RetainedNative, None),
            ("capacity", StartupMode::RetainedNative, Some((true, false))),
            ("retained", StartupMode::RetainedNative, Some((false, true))),
        ] {
            let controller = Controller {
                http: reqwest::Client::new(),
                url: format!("http://{address}/{path}"),
                token: "fixture".into(),
            };
            let mut events = Vec::new();
            assert!(
                controller
                    .start(mode, &mut events)
                    .await
                    .unwrap_err()
                    .is_unavailable()
            );
            if let Some((capacity, retained)) = expected {
                let event: Value = serde_json::from_slice(&events).unwrap();
                assert_eq!(event["type"], "runner.start_rejected");
                assert_eq!(event["nativePreparationRefusal"], capacity);
                assert_eq!(event["retainedWorkspaceRefusal"], retained);
            } else {
                assert!(events.is_empty());
            }
        }
        server.abort();
    }

    #[tokio::test]
    async fn provider_turn_start_transport_timeout_is_a_controller_interruption() {
        use axum::{Router, routing::get, routing::post};
        use std::sync::Arc;
        use tokio::sync::Notify;

        let request_received = Arc::new(Notify::new());
        let pending_start = request_received.clone();
        let app = Router::new()
            .route("/runs/{attempt}", post(|| async { StatusCode::OK }))
            .route(
                "/runs/{attempt}/turn/{turn}/start",
                get(move || async move {
                    pending_start.notify_one();
                    std::future::pending::<StatusCode>().await
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}/runs/{}", crate::config::id()),
            token: "fixture".into(),
        };
        let turn = crate::config::id();
        let run = controller.run_turn(&turn, StartupMode::Ordinary, None);
        tokio::pin!(run);
        tokio::select! {
            () = request_received.notified() => {}
            result = &mut run => panic!("turn-start request did not reach the controller: {result:?}"),
        }

        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(30)).await;
        let error = run.await.unwrap_err();
        server.abort();

        assert!(error.is_unavailable(), "{error:?}");
        assert_eq!(
            error.message,
            "Provider turn start response was unavailable."
        );
    }

    #[tokio::test]
    async fn provider_turn_start_truncated_response_is_a_controller_interruption() {
        let error = observe_truncated_turn_start("200 OK", false)
            .await
            .unwrap_err();
        assert!(error.is_unavailable(), "{error:?}");
        assert_eq!(
            error.message,
            "Provider turn start response body was interrupted."
        );
    }

    #[tokio::test]
    async fn truncated_pending_turn_start_is_observed_again() {
        assert_eq!(
            observe_truncated_turn_start("202 Accepted", true)
                .await
                .unwrap(),
            Some(0)
        );
    }

    async fn observe_truncated_turn_start(status: &str, continued: bool) -> Result<Option<u64>> {
        use tokio::io::AsyncBufReadExt;

        let mut responses = vec![
            (
                "POST ",
                "HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_owned(),
            ),
            (
                "GET ",
                format!(
                    "HTTP/1.1 {status}\r\nContent-Length: 12\r\nConnection: close\r\n\r\n{{\"offset\":"
                ),
            ),
        ];
        if continued {
            responses.push((
                "GET ",
                "HTTP/1.1 200 OK\r\nContent-Length: 12\r\nConnection: close\r\n\r\n{\"offset\":0}"
                    .to_owned(),
            ));
        }
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for (method, response) in responses {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                let mut line = String::new();
                socket.read_line(&mut line).await.unwrap();
                assert!(line.starts_with(method), "{line:?}");
                loop {
                    line.clear();
                    assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                }
                socket.write_all(response.as_bytes()).await.unwrap();
                socket.shutdown().await.unwrap();
            }
        });
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}/runs/{}", crate::config::id()),
            token: "fixture".into(),
        };

        controller
            .start(StartupMode::Ordinary, &mut tokio::io::sink())
            .await
            .unwrap();
        let url = format!("{}/turn/{}/start", controller.url, crate::config::id());
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            controller.wait_for_turn_start(
                &url,
                continued,
                AntigravityStopObservation::Ordinary,
                None,
            ),
        )
        .await
        .unwrap();
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
        result
    }

    #[tokio::test]
    async fn non_native_start_can_poll_again_while_the_pending_body_is_stalled() {
        use axum::{Json, Router, body::Body, response::IntoResponse, routing::get};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let polls = Arc::new(AtomicUsize::new(0));
        let requests = polls.clone();
        let app = Router::new().route(
            "/start",
            get(move || {
                let requests = requests.clone();
                async move {
                    if requests.fetch_add(1, Ordering::SeqCst) == 0 {
                        let stalled = Body::from_stream(futures_util::stream::pending::<
                            std::result::Result<Vec<u8>, std::io::Error>,
                        >());
                        return (StatusCode::ACCEPTED, stalled).into_response();
                    }
                    Json(json!({ "offset": 17 })).into_response()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}"),
            token: "fixture".into(),
        };
        let offset = tokio::time::timeout(
            Duration::from_secs(3),
            controller.wait_for_turn_start(
                &format!("http://{address}/start"),
                false,
                AntigravityStopObservation::Ordinary,
                None,
            ),
        )
        .await
        .unwrap()
        .unwrap();
        server.abort();
        assert_eq!(offset, Some(17));
        assert_eq!(polls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn confirmed_native_preparation_survives_lost_start_observations() {
        observe_interrupted_native_start(false).await;
    }

    #[tokio::test]
    async fn planned_native_start_retries_older_controller_receipt_during_bootstrap() {
        observe_interrupted_native_start(true).await;
    }

    async fn observe_interrupted_native_start(lose_first_observation: bool) {
        let pending = r#"{"pending":true,"nativePreparation":true}"#;
        let started = r#"{"offset":17}"#;
        let mut replies = vec![
            format!(
                "HTTP/1.1 202 Accepted\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{pending}",
                pending.len()
            ),
            String::new(),
            "HTTP/1.1 504 Gateway Timeout\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
            "HTTP/1.1 202 Accepted\r\nContent-Length: 30\r\nConnection: close\r\n\r\n{".into(),
            "HTTP/1.1 200 OK\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{".into(),
            format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{started}",
                started.len()
            ),
        ];
        if lose_first_observation {
            let legacy = json!({ "code": TURN_RECEIPT_TERMINAL }).to_string();
            replies = vec![
                String::new(),
                format!(
                    "HTTP/1.1 503 Service Unavailable\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{legacy}",
                    legacy.len()
                ),
                "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into(),
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{started}",
                    started.len()
                ),
            ];
        }
        assert_eq!(native_start_over_fixture(replies).await, 17);
    }

    async fn native_start_over_fixture(replies: Vec<String>) -> u64 {
        use tokio::io::AsyncBufReadExt;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for reply in replies {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                let mut line = String::new();
                socket.read_line(&mut line).await.unwrap();
                assert_eq!(line, "GET /start HTTP/1.1\r\n");
                loop {
                    line.clear();
                    assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                }
                socket.write_all(reply.as_bytes()).await.unwrap();
                socket.shutdown().await.unwrap();
            }
        });
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}"),
            token: "fixture".into(),
        };
        let offset = tokio::time::timeout(
            Duration::from_secs(12),
            controller.wait_for_turn_start(
                &format!("http://{address}/start"),
                true,
                AntigravityStopObservation::Ordinary,
                None,
            ),
        )
        .await
        .unwrap()
        .unwrap();
        server.await.unwrap();
        offset.unwrap()
    }

    #[tokio::test(start_paused = true)]
    async fn successful_start_observations_do_not_extend_an_elapsed_deadline() {
        for reply in [
            TurnStart::NativePreparation(Instant::now()),
            TurnStart::ProviderPending(Some(Instant::now() + TURN_START_TIMEOUT)),
            TurnStart::Started(17),
        ] {
            let deadline = Instant::now() + TURN_START_TIMEOUT;
            let (send, receive) = tokio::sync::oneshot::channel();
            let observation =
                observe_turn_start_until(deadline, async { Ok(receive.await.unwrap()) });
            tokio::pin!(observation);
            assert!(futures_util::poll!(&mut observation).is_pending());
            tokio::time::advance(TURN_START_TIMEOUT + Duration::from_secs(1)).await;
            assert!(send.send(reply).is_ok());
            assert!(observation.await.unwrap().is_none());
        }
    }

    #[tokio::test]
    async fn native_antigravity_drain_observes_a_delayed_unstarted_receipt() {
        observe_native_antigravity_stop(StopReceiptFixture::default()).await;
        observe_native_antigravity_stop(StopReceiptFixture {
            stalled_body: true,
            ..Default::default()
        })
        .await;
    }

    #[tokio::test]
    async fn native_stop_after_provider_deadline_observes_the_unstarted_receipt() {
        observe_provider_deadline_stop(false, true).await;
    }

    #[tokio::test]
    async fn retained_native_stop_at_provider_deadline_observes_the_unstarted_receipt() {
        observe_provider_deadline_stop(true, true).await;
    }

    #[tokio::test]
    async fn retained_native_stop_at_provider_deadline_keeps_a_fixed_drain_limit() {
        observe_provider_deadline_stop(true, false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn retained_native_stop_before_provider_readiness_drains_the_exact_receipt() {
        for (late_reply, expected) in [
            (
                (
                    StatusCode::CONFLICT,
                    json!({ "code": ANTIGRAVITY_TURN_NOT_ADMITTED }),
                ),
                None,
            ),
            (
                (
                    StatusCode::OK,
                    json!({ "offset": 17, (NATIVE_TURN_COMPLETED): true }),
                ),
                Some(17),
            ),
        ] {
            let result = observe_unconfirmed_retained_stop(late_reply).await;
            assert_eq!(result.unwrap(), expected);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn retained_native_stop_before_provider_readiness_preserves_the_timeout_without_receipt()
    {
        for late_reply in [
            (StatusCode::OK, json!({ "offset": 17 })),
            (
                StatusCode::OK,
                json!({ "offset": 17, (NATIVE_PROVIDER_ELAPSED_MS): 180_500 }),
            ),
            (StatusCode::CONFLICT, json!({})),
        ] {
            let result = observe_unconfirmed_retained_stop(late_reply).await;
            assert_eq!(result.unwrap_err().message, PROVIDER_START_TIMEOUT_MESSAGE);
        }
    }

    async fn observe_unconfirmed_retained_stop(
        late_reply: (StatusCode, Value),
    ) -> Result<Option<u64>> {
        use axum::{Json, Router, response::IntoResponse, routing::get};
        use std::sync::Arc;
        use tokio::sync::Notify;

        let pending = Arc::new(Notify::new());
        let receipt_ready = Arc::new(AtomicBool::new(false));
        let app = Router::new().route(
            "/start",
            get({
                let pending = pending.clone();
                let reply_ready = receipt_ready.clone();
                move || {
                    let pending = pending.clone();
                    let reply_ready = reply_ready.clone();
                    let (status, reply) = late_reply.clone();
                    async move {
                        if !reply_ready.load(Ordering::Acquire) {
                            pending.notify_one();
                            return std::future::pending().await;
                        }
                        (status, Json(reply)).into_response()
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}"),
            token: "fixture".into(),
        };
        let url = format!("{}/start", controller.url);
        let cutoff = Instant::now() + TURN_START_TIMEOUT;
        let observe =
            controller.wait_for_turn_start(&url, true, AntigravityStopObservation::Retained, None);
        let publish_stop = async {
            pending.notified().await;
            let receipt_at = cutoff + ANTIGRAVITY_STOP_POLL;
            tokio::time::advance(receipt_at.saturating_duration_since(Instant::now())).await;
            receipt_ready.store(true, Ordering::Release);
        };
        tokio::pin!(observe);
        let result = tokio::select! {
            result = &mut observe => result,
            () = publish_stop => {
                tokio::time::timeout(ANTIGRAVITY_STOP_DRAIN + 4 * ANTIGRAVITY_STOP_POLL, observe)
                    .await
                    .expect("The retained Stop observation must keep a fixed deadline")
            }
        };
        server.abort();
        result
    }

    async fn observe_provider_deadline_stop(retained: bool, publish_receipt: bool) {
        use axum::{Json, Router, response::IntoResponse, routing::get};
        use std::sync::Arc;
        use tokio::sync::Notify;

        let stop = CancellationToken::new();
        let first = Arc::new(AtomicBool::new(true));
        let receipt_ready = Arc::new(AtomicBool::new(false));
        let pending_read = Arc::new(Notify::new());
        let overdue_pending = Arc::new(AtomicBool::new(false));
        let overdue_start = Arc::new(Notify::new());
        let app = Router::new().route(
            "/start",
            get({
                let stop = stop.clone();
                let receipt_ready = receipt_ready.clone();
                let pending_read = pending_read.clone();
                let overdue_start = overdue_start.clone();
                move || async move {
                    if receipt_ready.load(Ordering::Acquire) {
                        return (
                            StatusCode::CONFLICT,
                            Json(json!({
                                "code": ANTIGRAVITY_TURN_NOT_ADMITTED,
                            })),
                        )
                            .into_response();
                    }
                    let elapsed = if first.swap(false, Ordering::AcqRel) {
                        179_500
                    } else if stop.is_cancelled() {
                        if overdue_pending.swap(true, Ordering::AcqRel) {
                            overdue_start.notify_one();
                            return Json(json!({
                                "offset": 17,
                                (NATIVE_PROVIDER_ELAPSED_MS): 180_500,
                            }))
                            .into_response();
                        }
                        180_500
                    } else {
                        pending_read.notify_one();
                        return std::future::pending().await;
                    };
                    (
                        StatusCode::ACCEPTED,
                        Json(json!({
                            (NATIVE_PROVIDER_READY): true,
                            (NATIVE_PROVIDER_ELAPSED_MS): elapsed,
                        })),
                    )
                        .into_response()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}"),
            token: "fixture".into(),
        };
        let url = format!("{}/start", controller.url);
        let admission = TurnAdmission {
            requested_at: Instant::now(),
            native_preparation: true,
        };
        let (stop_observation, admission) = if retained {
            (AntigravityStopObservation::Retained, None)
        } else {
            (AntigravityStopObservation::Drain(&stop), Some(admission))
        };
        let observation = controller.wait_for_turn_start(&url, true, stop_observation, admission);
        let stop_turn = async {
            pending_read.notified().await;
            let stop_delay = if retained { 420 } else { 600 };
            tokio::time::sleep(Duration::from_millis(stop_delay)).await;
            stop.cancel();
            overdue_start.notified().await;
            tokio::time::sleep(ANTIGRAVITY_STOP_POLL).await;
            if publish_receipt {
                receipt_ready.store(true, Ordering::Release);
            }
        };
        let result = tokio::time::timeout(Duration::from_secs(4), async {
            tokio::pin!(observation);
            tokio::select! {
                result = &mut observation => result,
                () = stop_turn => observation.await,
            }
        })
        .await
        .unwrap();
        server.abort();
        if publish_receipt {
            assert_eq!(result.unwrap(), None);
        } else {
            assert_eq!(result.unwrap_err().message, PROVIDER_START_TIMEOUT_MESSAGE);
        }
    }

    #[tokio::test]
    async fn native_antigravity_drain_accepts_a_slow_healthy_receipt() {
        observe_native_antigravity_stop(StopReceiptFixture {
            slow_receipt_headers: true,
            ..Default::default()
        })
        .await;
    }

    #[tokio::test]
    async fn native_antigravity_drain_survives_terminal_reply_before_stopped_receipt() {
        observe_native_antigravity_stop(StopReceiptFixture {
            terminal_before_receipt: true,
            ..Default::default()
        })
        .await;
    }

    #[tokio::test]
    async fn retained_native_antigravity_relay_observes_stop_without_a_local_signal() {
        observe_native_antigravity_stop(StopReceiptFixture {
            terminal_before_receipt: true,
            retained_relay: true,
            ..Default::default()
        })
        .await;
        observe_native_antigravity_stop(StopReceiptFixture {
            stalled_body: true,
            terminal_before_receipt: true,
            retained_relay: true,
            ..Default::default()
        })
        .await;
    }

    #[tokio::test]
    async fn retained_stop_observation_reconnects_when_response_headers_stall() {
        observe_native_antigravity_stop(StopReceiptFixture {
            stalled_headers: true,
            terminal_before_receipt: true,
            retained_relay: true,
            ..Default::default()
        })
        .await;
    }

    #[tokio::test]
    async fn retained_turn_start_accepts_a_healthy_slow_response() {
        use axum::{Json, Router, routing::get};

        let app = Router::new().route(
            "/start",
            get(|| async {
                tokio::time::sleep(Duration::from_millis(300)).await;
                Json(json!({ "offset": 17 }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}"),
            token: "fixture".into(),
        };
        let url = format!("{}/start", controller.url);
        let result = tokio::time::timeout(
            Duration::from_secs(2),
            controller.wait_for_turn_start(&url, true, AntigravityStopObservation::Retained, None),
        )
        .await
        .expect("a slow healthy start must remain observable");
        assert_eq!(result.unwrap(), Some(17));
        server.abort();
    }

    #[tokio::test]
    async fn retained_stop_observation_retries_a_truncated_receipt() {
        observe_native_antigravity_stop(StopReceiptFixture {
            truncated_receipt: true,
            retained_relay: true,
            ..Default::default()
        })
        .await;
    }

    #[derive(Clone, Copy, Default)]
    struct StopReceiptFixture {
        stalled_body: bool,
        stalled_headers: bool,
        slow_receipt_headers: bool,
        terminal_before_receipt: bool,
        retained_relay: bool,
        truncated_receipt: bool,
    }

    async fn observe_native_antigravity_stop(fixture: StopReceiptFixture) {
        use axum::{Json, Router, body::Body, response::IntoResponse, routing::get, routing::post};
        use std::sync::{Arc, Mutex};
        use tokio::sync::Notify;

        let pending = Arc::new(Notify::new());
        let fence_at = Arc::new(Mutex::new(None));
        let observed = Arc::new(AtomicBool::new(false));
        let truncate_first_receipt = Arc::new(AtomicBool::new(fixture.truncated_receipt));
        let stopping = fence_at.clone();
        let fence_delay = if fixture.slow_receipt_headers {
            500
        } else {
            1200
        };
        let app = Router::new()
            .route(
                "/runs/{attempt}",
                post(|| async { StatusCode::OK }).delete(move || async move {
                    *stopping.lock().unwrap() =
                        Some(Instant::now() + Duration::from_millis(fence_delay));
                    StatusCode::OK
                }),
            )
            .route(
                "/runs/{attempt}/turn/{turn}/start",
                get({
                    let pending = pending.clone();
                    let observed = observed.clone();
                    move || async move {
                        let fenced_at = *fence_at.lock().unwrap();
                        if fenced_at.is_some_and(|at| Instant::now() >= at) {
                            if fixture.slow_receipt_headers {
                                tokio::time::sleep(Duration::from_millis(300)).await;
                            }
                            if truncate_first_receipt.swap(false, Ordering::Relaxed) {
                                let body = Body::from_stream(futures_util::stream::unfold(
                                    false,
                                    |partial_sent| async move {
                                        if partial_sent {
                                            tokio::time::sleep(Duration::from_millis(10)).await;
                                            Some((
                                                Err(std::io::Error::other("Fixture interrupted")),
                                                true,
                                            ))
                                        } else {
                                            Some((
                                                Ok(axum::body::Bytes::from_static(b"{\"code\":")),
                                                true,
                                            ))
                                        }
                                    },
                                ));
                                return (StatusCode::CONFLICT, body).into_response();
                            }
                            observed.store(true, Ordering::Relaxed);
                            return (
                                StatusCode::CONFLICT,
                                Json(json!({ "code": ANTIGRAVITY_TURN_NOT_ADMITTED })),
                            )
                                .into_response();
                        }
                        if fixture.terminal_before_receipt && fenced_at.is_some() {
                            return (
                                StatusCode::SERVICE_UNAVAILABLE,
                                Json(json!({ "code": TURN_RECEIPT_TERMINAL })),
                            )
                                .into_response();
                        }
                        pending.notify_one();
                        if fixture.stalled_headers {
                            return std::future::pending().await;
                        }
                        if fixture.stalled_body {
                            let body = Body::from_stream(futures_util::stream::pending::<
                                std::result::Result<Vec<u8>, std::io::Error>,
                            >());
                            return (StatusCode::ACCEPTED, body).into_response();
                        }
                        (
                            StatusCode::ACCEPTED,
                            Json(json!({ "pending": true, "nativePreparation": true })),
                        )
                            .into_response()
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}/runs/{}", crate::config::id()),
            token: "fixture".into(),
        };
        let turn = crate::config::id();
        let stop = CancellationToken::new();
        let relay = async {
            if fixture.retained_relay {
                controller
                    .observe_turn(
                        &turn,
                        StartupMode::Native,
                        AntigravityStopObservation::Retained,
                        None,
                    )
                    .await
            } else {
                controller
                    .run_antigravity(Some(&turn), StartupMode::Native, &stop)
                    .await
            }
        };
        let stop_turn = async {
            pending.notified().await;
            tokio::time::sleep(Duration::from_millis(50)).await;
            if fixture.retained_relay {
                controller.stop(Some(&turn)).await;
            } else {
                stop.cancel();
            }
        };
        let (result, ()) =
            tokio::time::timeout(ANTIGRAVITY_STOP_DRAIN + Duration::from_millis(100), async {
                tokio::join!(relay, stop_turn)
            })
            .await
            .expect("The relay must observe the receipt within the manager's drain");
        server.abort();
        assert_eq!(result.unwrap(), STOPPED);
        assert!(observed.load(Ordering::Relaxed));
    }

    #[tokio::test(start_paused = true)]
    async fn provider_turn_can_start_after_a_slow_filesystem_preparation() {
        let (result, _) = simulate_native_preparation(
            Some(Duration::from_secs(205)),
            Duration::from_secs(5),
            Duration::ZERO,
            true,
            StartupReplyDelay::None,
        )
        .await;
        assert_eq!(result.unwrap(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn provider_start_can_cross_the_native_preparation_limit() {
        let (result, elapsed) = simulate_native_preparation(
            Some(NATIVE_PREPARATION_TIMEOUT - Duration::from_secs(10)),
            Duration::from_secs(15),
            Duration::ZERO,
            true,
            StartupReplyDelay::None,
        )
        .await;
        assert_eq!(result.unwrap(), 0);
        assert!(elapsed > NATIVE_PREPARATION_TIMEOUT, "{elapsed:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn lost_native_preparation_keeps_a_bounded_wait() {
        let (result, elapsed) = simulate_native_preparation(
            None,
            Duration::ZERO,
            Duration::ZERO,
            true,
            StartupReplyDelay::None,
        )
        .await;
        assert!(result.unwrap_err().is_unavailable());
        assert!(elapsed < Duration::from_secs(240), "{elapsed:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn native_provider_window_starts_even_when_all_preparation_responses_were_lost() {
        let (result, elapsed) = simulate_native_preparation(
            Some(Duration::from_secs(140)),
            Duration::from_secs(50),
            Duration::from_secs(170),
            true,
            StartupReplyDelay::None,
        )
        .await;
        assert_eq!(result.unwrap(), 0);
        assert!(elapsed > TURN_START_TIMEOUT);
    }

    #[tokio::test(start_paused = true)]
    async fn acknowledged_native_preparation_survives_lost_initial_observations() {
        let (result, elapsed) = simulate_native_preparation(
            Some(Duration::from_secs(205)),
            Duration::from_secs(5),
            Duration::from_secs(190),
            true,
            StartupReplyDelay::AcknowledgedPreparation,
        )
        .await;
        assert_eq!(result.unwrap(), 0);
        assert!(elapsed > TURN_START_TIMEOUT, "{elapsed:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn acknowledged_native_preparation_without_observations_has_a_hard_limit() {
        let (result, elapsed) = simulate_native_preparation(
            None,
            Duration::ZERO,
            NATIVE_PREPARATION_TIMEOUT + Duration::from_secs(10),
            true,
            StartupReplyDelay::AcknowledgedPreparation,
        )
        .await;
        assert!(result.unwrap_err().is_unavailable());
        assert!(elapsed >= NATIVE_PREPARATION_TIMEOUT, "{elapsed:?}");
        assert!(
            elapsed < NATIVE_PREPARATION_TIMEOUT + Duration::from_secs(2),
            "{elapsed:?}"
        );
    }

    #[tokio::test]
    async fn native_provider_observation_can_use_a_partial_poll_interval() {
        use axum::{Json, Router, response::IntoResponse, routing::get};
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;

        let requested = Arc::new(AtomicBool::new(false));
        let app = Router::new().route(
            "/start",
            get(move || {
                let requested = requested.clone();
                async move {
                    if requested.swap(true, Ordering::SeqCst) {
                        return Json(json!({
                            "offset": 23,
                            (NATIVE_PROVIDER_ELAPSED_MS): 179_450,
                        }))
                        .into_response();
                    }
                    (
                        StatusCode::ACCEPTED,
                        Json(json!({
                            (NATIVE_PROVIDER_READY): true,
                            (NATIVE_PROVIDER_ELAPSED_MS): 179_400,
                        })),
                    )
                        .into_response()
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let url = format!("http://{address}/start");
        let controller = Controller {
            http: reqwest::Client::new(),
            url: url.clone(),
            token: "fixture".into(),
        };
        let result = controller
            .wait_for_turn_start(&url, true, AntigravityStopObservation::Ordinary, None)
            .await;
        server.abort();
        assert_eq!(result.unwrap(), Some(23));
    }

    #[tokio::test(start_paused = true)]
    async fn native_reconnect_can_reconcile_completion_after_the_provider_deadline() {
        for completed_at in [Duration::from_secs(182), Duration::from_secs(200)] {
            let (result, elapsed) = simulate_native_preparation(
                Some(Duration::from_secs(1)),
                Duration::from_secs(179),
                Duration::ZERO,
                true,
                StartupReplyDelay::ProviderReconnect {
                    acknowledged_preparation: false,
                    admission_delay: Duration::from_secs(25),
                    relay_lost: Duration::from_secs(175),
                    relay_restored: Duration::from_secs(185),
                    completed_at,
                },
            )
            .await;
            assert_eq!(result.unwrap(), 0);
            assert!(elapsed >= Duration::from_secs(185), "{elapsed:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn native_reconciliation_keeps_a_timely_observation_in_flight() {
        for (preparation, acknowledgement, modern) in [(1, 25, false), (210, 0, true)] {
            let (result, elapsed) = simulate_native_preparation(
                Some(Duration::from_secs(preparation)),
                Duration::from_secs(178),
                Duration::ZERO,
                true,
                StartupReplyDelay::InFlightProviderObservation {
                    acknowledged_preparation: modern,
                    admission_delay: Duration::from_secs(acknowledgement),
                    body_delay: Duration::from_secs(4),
                },
            )
            .await;
            assert_eq!(result.unwrap(), 0);
            assert!(
                elapsed >= Duration::from_secs(preparation + 182),
                "{elapsed:?}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn native_reconnect_cannot_extend_provider_start_allowance() {
        let (result, elapsed) = simulate_native_preparation(
            Some(Duration::from_secs(1)),
            Duration::from_secs(190),
            Duration::ZERO,
            true,
            StartupReplyDelay::ProviderReconnect {
                acknowledged_preparation: false,
                admission_delay: Duration::from_secs(25),
                relay_lost: Duration::from_secs(175),
                relay_restored: Duration::from_secs(192),
                completed_at: Duration::from_secs(205),
            },
        )
        .await;
        assert_eq!(result.unwrap_err().message, PROVIDER_START_TIMEOUT_MESSAGE);
        assert!(elapsed >= Duration::from_secs(192), "{elapsed:?}");
        assert!(elapsed < Duration::from_secs(195), "{elapsed:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn acknowledged_native_preparation_leaves_time_to_reconcile_the_same_turn() {
        for (provider, completed_at, succeeds) in
            [(179, 391, true), (183, 394, true), (183, 420, false)]
        {
            let (result, elapsed) = simulate_native_preparation(
                Some(Duration::from_secs(210)),
                Duration::from_secs(provider),
                Duration::ZERO,
                true,
                StartupReplyDelay::ProviderReconnect {
                    acknowledged_preparation: true,
                    admission_delay: Duration::ZERO,
                    relay_lost: Duration::from_secs(386),
                    relay_restored: Duration::from_secs(395),
                    completed_at: Duration::from_secs(completed_at),
                },
            )
            .await;
            if succeeds {
                assert_eq!(result.unwrap(), 0);
            } else {
                assert_eq!(result.unwrap_err().message, PROVIDER_START_TIMEOUT_MESSAGE);
            }
            assert!(elapsed >= Duration::from_secs(395), "{elapsed:?}");
            assert!(elapsed < Duration::from_secs(400), "{elapsed:?}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn acknowledged_native_start_reconciles_cursor_publication() {
        let preparation = Duration::from_secs(210);
        for (provider_seconds, publication_seconds, succeeds) in
            [(179, 4, true), (181, 4, false), (179, 35, false)]
        {
            let (result, elapsed) = simulate_native_preparation(
                Some(preparation),
                Duration::from_secs(provider_seconds),
                Duration::ZERO,
                true,
                StartupReplyDelay::ProviderCursorPublication(Duration::from_secs(
                    publication_seconds,
                )),
            )
            .await;
            if succeeds {
                assert_eq!(result.unwrap(), 0);
            } else {
                assert_eq!(result.unwrap_err().message, PROVIDER_START_TIMEOUT_MESSAGE);
            }
            assert!(elapsed > preparation + TURN_START_TIMEOUT, "{elapsed:?}");
            assert!(
                elapsed <= preparation + TURN_START_TIMEOUT + TURN_RECONNECT_GRACE,
                "{elapsed:?}"
            );
        }
    }

    #[tokio::test(start_paused = true)]
    async fn overdue_first_provider_sample_cannot_restart_startup_reconciliation() {
        let preparation = Duration::from_secs(210);
        let first_sample =
            preparation + TURN_START_TIMEOUT + TURN_RECONNECT_GRACE + Duration::from_secs(3);
        let (result, elapsed) = simulate_native_preparation(
            Some(preparation),
            Duration::from_secs(179),
            first_sample,
            true,
            StartupReplyDelay::ProviderCursorPublication(Duration::from_secs(45)),
        )
        .await;
        assert_eq!(result.unwrap_err().message, PROVIDER_START_TIMEOUT_MESSAGE);
        assert!(elapsed >= first_sample, "{elapsed:?}");
        assert!(
            elapsed < first_sample + Duration::from_secs(3),
            "{elapsed:?}"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn relay_outage_does_not_restart_the_native_provider_deadline() {
        let (result, elapsed) = simulate_native_preparation(
            Some(Duration::from_secs(1)),
            Duration::from_secs(340),
            Duration::from_secs(170),
            true,
            StartupReplyDelay::None,
        )
        .await;
        assert!(result.unwrap_err().is_unavailable());
        assert!(elapsed < Duration::from_secs(182), "{elapsed:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn outbound_relay_delay_does_not_cut_a_timely_provider_start_short() {
        let (result, elapsed) = simulate_native_preparation(
            Some(Duration::from_secs(1)),
            Duration::from_secs(175),
            Duration::from_secs(145),
            true,
            StartupReplyDelay::ProviderObservation(Duration::from_secs(25)),
        )
        .await;
        assert_eq!(result.unwrap(), 0);
        assert!(elapsed >= Duration::from_secs(176), "{elapsed:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn legacy_native_pending_uses_the_original_bounded_start_window() {
        let (result, elapsed) = simulate_native_preparation(
            Some(Duration::from_secs(140)),
            Duration::from_secs(50),
            Duration::from_secs(170),
            false,
            StartupReplyDelay::None,
        )
        .await;
        assert!(result.unwrap_err().is_unavailable());
        assert!(elapsed < Duration::from_secs(190), "{elapsed:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn delayed_preparation_reply_cannot_extend_native_provider_startup() {
        let (result, elapsed) = simulate_native_preparation(
            Some(Duration::from_secs(1)),
            Duration::from_secs(190),
            Duration::ZERO,
            true,
            StartupReplyDelay::Preparation(Duration::from_secs(20)),
        )
        .await;
        assert!(result.unwrap_err().is_unavailable());
        assert!(elapsed < Duration::from_secs(182), "{elapsed:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn delayed_admission_reply_cannot_hide_a_late_native_provider_start() {
        let (result, _) = simulate_native_preparation(
            Some(Duration::from_secs(1)),
            Duration::from_secs(190),
            Duration::ZERO,
            true,
            StartupReplyDelay::Admission {
                delay: Duration::from_secs(20),
                hide_provider_pending: true,
            },
        )
        .await;
        assert!(result.unwrap_err().is_unavailable());
    }

    #[tokio::test(start_paused = true)]
    async fn delayed_admission_reply_cannot_extend_native_preparation() {
        let (result, elapsed) = simulate_native_preparation(
            Some(NATIVE_PREPARATION_TIMEOUT + Duration::from_secs(10)),
            Duration::from_secs(5),
            Duration::ZERO,
            true,
            StartupReplyDelay::Admission {
                delay: Duration::from_secs(20),
                hide_provider_pending: false,
            },
        )
        .await;
        assert!(result.unwrap_err().is_unavailable());
        assert!(
            elapsed < NATIVE_PREPARATION_TIMEOUT + Duration::from_secs(2),
            "{elapsed:?}"
        );
    }

    #[derive(Clone, Copy)]
    enum StartupReplyDelay {
        None,
        AcknowledgedPreparation,
        Preparation(Duration),
        ProviderObservation(Duration),
        ProviderCursorPublication(Duration),
        InFlightProviderObservation {
            acknowledged_preparation: bool,
            admission_delay: Duration,
            body_delay: Duration,
        },
        ProviderReconnect {
            acknowledged_preparation: bool,
            admission_delay: Duration,
            relay_lost: Duration,
            relay_restored: Duration,
            completed_at: Duration,
        },
        Admission {
            delay: Duration,
            hide_provider_pending: bool,
        },
    }

    async fn simulate_native_preparation(
        preparation: Option<Duration>,
        provider: Duration,
        observations_after: Duration,
        explicit_provider_ready: bool,
        reply_delay: StartupReplyDelay,
    ) -> (Result<i32>, Duration) {
        use axum::{
            Json, Router,
            body::Body,
            extract::{OriginalUri, RawQuery},
            response::IntoResponse,
            routing::get,
            routing::post,
        };

        let attempt = crate::config::id();
        let turn = crate::config::id();
        let started_at = tokio::time::Instant::now();
        let environment_at = started_at + preparation.unwrap_or(NATIVE_PREPARATION_TIMEOUT);
        let provider_at = environment_at + provider;
        let reconnect_output = matches!(reply_delay, StartupReplyDelay::ProviderReconnect { .. });
        let log_end = if reconnect_output { 17 } else { 0 };
        let receipt = json!({
            "attemptId": attempt,
            "generation": "fixture",
            "turnId": turn,
            "code": 0,
            "logStart": 0,
            "logEnd": log_end,
        });
        let app = Router::new()
            .route("/runs/{attempt}", post(move || async move {
                if let StartupReplyDelay::Admission { delay, .. }
                | StartupReplyDelay::InFlightProviderObservation { admission_delay: delay, .. }
                | StartupReplyDelay::ProviderReconnect { admission_delay: delay, .. } = reply_delay
                {
                    tokio::time::sleep(delay).await;
                }
                if matches!(reply_delay, StartupReplyDelay::AcknowledgedPreparation
                    | StartupReplyDelay::ProviderCursorPublication(_)
                    | StartupReplyDelay::ProviderReconnect { acknowledged_preparation: true, .. }
                    | StartupReplyDelay::InFlightProviderObservation { acknowledged_preparation: true, .. })
                {
                    return (
                        [("content-type", NATIVE_ADMISSION_CONTENT_TYPE)],
                        "{}",
                    )
                        .into_response();
                }
                StatusCode::OK.into_response()
            }))
            .route(
                "/runs/{attempt}/turn/{turn}/start",
                get(move |OriginalUri(uri): OriginalUri| async move {
                    let mut now = tokio::time::Instant::now();
                    if now < started_at + observations_after {
                        return StatusCode::BAD_GATEWAY.into_response();
                    }
                    if let StartupReplyDelay::ProviderReconnect { relay_lost, relay_restored, .. } = reply_delay
                        && (relay_lost..relay_restored).contains(&(now - started_at))
                    {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    if let StartupReplyDelay::ProviderObservation(delay) = reply_delay
                        && now < started_at + observations_after + delay
                    {
                        // The relay delays delivery before the controller samples its own clock.
                        tokio::time::sleep(delay).await;
                        now = tokio::time::Instant::now();
                    }
                    if preparation.is_none() && now >= started_at + Duration::from_secs(10) {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    if now < environment_at {
                        if let StartupReplyDelay::Preparation(delay) = reply_delay {
                            tokio::time::sleep(delay).await;
                        }
                        return (
                            StatusCode::ACCEPTED,
                            Json(json!({"pending": true, "nativePreparation": true})),
                        )
                            .into_response();
                    }
                    assert!(uri.query().is_none());
                    // The authenticated provider event records its age before
                    // the controller can publish the corresponding log cursor.
                    let cursor_publication = match reply_delay {
                        StartupReplyDelay::ProviderCursorPublication(delay) => delay,
                        _ => Duration::ZERO,
                    };
                    if now < provider_at + cursor_publication {
                        if matches!(reply_delay, StartupReplyDelay::Preparation(_) | StartupReplyDelay::Admission { hide_provider_pending: true, .. }) {
                            return StatusCode::BAD_GATEWAY.into_response();
                        }
                        let pending = if explicit_provider_ready {
                            json!({
                                "pending": true,
                                "nativeProviderReady": true,
                                (NATIVE_PROVIDER_ELAPSED_MS): (now - environment_at).as_millis() as u64,
                            })
                        } else {
                            json!({"pending": true})
                        };
                        return (StatusCode::ACCEPTED, Json(pending)).into_response();
                    }
                    let delayed_body = if let StartupReplyDelay::InFlightProviderObservation { body_delay, .. } = reply_delay {
                        if now >= environment_at + TURN_START_TIMEOUT {
                            // Any replacement GET loses its relay while the original GET holds the result.
                            return StatusCode::SERVICE_UNAVAILABLE.into_response();
                        }
                        Some(body_delay)
                    } else {
                        None
                    };
                    let completed = matches!(reply_delay, StartupReplyDelay::ProviderReconnect { completed_at, .. } if now >= started_at + completed_at);
                    let started = if completed {
                        json!({
                            "offset": 0,
                            (NATIVE_TURN_COMPLETED): true,
                            (NATIVE_PROVIDER_ELAPSED_MS): provider.as_millis() as u64,
                        })
                    } else if explicit_provider_ready {
                        json!({
                            "offset": 0,
                            (NATIVE_PROVIDER_ELAPSED_MS): provider.as_millis() as u64,
                        })
                    } else {
                        json!({"offset": 0})
                    };
                    if let Some(delay) = delayed_body {
                        let body = Body::from_stream(futures_util::stream::once(async move {
                            tokio::time::sleep(delay).await;
                            Ok::<_, std::io::Error>(serde_json::to_vec(&started).unwrap())
                        }));
                        return ([("content-type", "application/json")], body).into_response();
                    }
                    Json(started).into_response()
                }),
            )
            .route(
                "/runs/{attempt}/turn/{turn}",
                get(move || async move { Json(receipt) }),
            )
            .route(
                "/runs/{attempt}/logs",
                get(move |RawQuery(query): RawQuery| async move {
                    if reconnect_output {
                        assert_eq!(query.as_deref(), Some("cursor=1&offset=0"));
                        let packet = json!({
                            "offset": log_end,
                            "event": {
                                "type": "output",
                                "stderr": false,
                                "data": STANDARD.encode(b"recovered native output\n"),
                            },
                        });
                        return Body::from(format!("{packet}\n"));
                    }
                    Body::from_stream(futures_util::stream::pending::<
                        std::result::Result<Vec<u8>, std::io::Error>,
                    >())
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}/runs/{attempt}"),
            token: "fixture".into(),
        };
        // Keep Tokio from advancing past a localhost socket that is ready to respond.
        let (tick, mut ticks) = tokio::sync::mpsc::channel(1);
        let clock = tokio::task::spawn_blocking(move || {
            while !tick.is_closed() {
                std::thread::sleep(Duration::from_millis(5));
                if tick.blocking_send(()).is_err() {
                    break;
                }
            }
        });
        let run = controller.run_turn(&turn, StartupMode::Native, None);
        tokio::pin!(run);
        let result = loop {
            tokio::select! {
                result = &mut run => break result,
                Some(()) = ticks.recv() => tokio::time::advance(Duration::from_secs(1)).await,
            }
        };
        drop(ticks);
        clock.await.unwrap();
        server.abort();

        (result, started_at.elapsed())
    }

    #[tokio::test]
    async fn confirmed_native_preparation_stops_on_a_terminal_receipt() {
        use axum::{Json, Router, response::IntoResponse, routing::get};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let polls = Arc::new(AtomicUsize::new(0));
        let requests = polls.clone();
        let app = Router::new().route(
            "/start",
            get(move || {
                let requests = requests.clone();
                async move {
                    match requests.fetch_add(1, Ordering::SeqCst) {
                        1 => (
                            StatusCode::ACCEPTED,
                            Json(json!({ (NATIVE_PREPARATION_PENDING): true })),
                        )
                            .into_response(),
                        0 | 2 => StatusCode::SERVICE_UNAVAILABLE.into_response(),
                        _ => (
                            StatusCode::SERVICE_UNAVAILABLE,
                            Json(json!({ "code": TURN_RECEIPT_TERMINAL })),
                        )
                            .into_response(),
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}"),
            token: "fixture".into(),
        };
        let result = tokio::time::timeout(
            Duration::from_secs(8),
            controller.wait_for_turn_start(
                &format!("http://{address}/start"),
                true,
                AntigravityStopObservation::Ordinary,
                None,
            ),
        )
        .await;
        server.abort();
        let error = result.unwrap().unwrap_err();
        assert_eq!(
            error.message,
            "Native environment stopped before Cairn could confirm the provider turn."
        );
        assert_eq!(polls.load(Ordering::SeqCst), 4);
    }

    #[tokio::test]
    async fn provider_turn_keeps_running_after_receipt_connection_drops() {
        for interrupted_response in [
            "",
            "HTTP/1.1 408 Request Timeout\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            "HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            "HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            "HTTP/1.1 200 OK\r\nContent-Length: 48\r\nConnection: close\r\n\r\n{\"attemptId\":",
        ] {
            let (result, receipt_reads) =
                run_with_interrupted_receipt(interrupted_response, false).await;
            assert_eq!(result.unwrap(), 0);
            assert_eq!(receipt_reads, 2);
        }
    }

    #[tokio::test]
    async fn provider_turn_hands_off_an_authenticated_control_failure_without_retrying() {
        for (status, code) in [
            ("502 Bad Gateway", CONTROL_INTERRUPTED),
            ("502 Bad Gateway", INVALID_CONTROL_FRAME),
            ("503 Service Unavailable", TURN_RECEIPT_TERMINAL),
        ] {
            let body = json!({ "code": code });
            let body = body.to_string();
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let (result, receipt_reads) = run_with_interrupted_receipt(&response, true).await;
            assert!(result.unwrap_err().is_unavailable());
            assert_eq!(receipt_reads, 1);
        }
    }

    async fn run_with_interrupted_receipt(
        interrupted_response: &str,
        output_has_ended: bool,
    ) -> (Result<i32>, usize) {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        use tokio::io::AsyncBufReadExt;

        let attempt = crate::config::id();
        let turn = crate::config::id();
        let attempt_path = format!("/runs/{attempt}");
        let receipt_path = format!("{attempt_path}/turn/{turn}");
        let receipt = json!({
            "attemptId": attempt,
            "generation": "fixture",
            "turnId": turn,
            "code": 0,
            "logStart": 0,
            "logEnd": 0,
        })
        .to_string();
        let receipt_reads = Arc::new(AtomicUsize::new(0));
        let start_requests = Arc::new(AtomicUsize::new(0));
        let interrupted_response: Arc<str> = interrupted_response.into();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let reads = receipt_reads.clone();
        let starts = start_requests.clone();
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}{attempt_path}"),
            token: "fixture".into(),
        };
        let server = tokio::spawn(async move {
            let mut connections = tokio::task::JoinSet::new();
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                let attempt_path = attempt_path.clone();
                let receipt_path = receipt_path.clone();
                let start_path = format!("{receipt_path}/start");
                let logs_path = format!("{attempt_path}/logs?cursor=1&offset=0");
                let receipt = receipt.clone();
                let reads = reads.clone();
                let starts = starts.clone();
                let interrupted_response = interrupted_response.clone();
                connections.spawn(async move {
                    let mut socket = BufReader::new(socket);
                    let mut line = String::new();
                    socket.read_line(&mut line).await.unwrap();
                    let mut header = String::new();
                    loop {
                        header.clear();
                        assert_ne!(socket.read_line(&mut header).await.unwrap(), 0);
                        if header == "\r\n" {
                            break;
                        }
                    }
                    let request = line.split_whitespace().take(2).collect::<Vec<_>>();
                    let body = match request.as_slice() {
                        ["POST", path] if *path == attempt_path => {
                            starts.fetch_add(1, Ordering::SeqCst);
                            ""
                        }
                        ["GET", path] if *path == start_path => r#"{"offset":0}"#,
                        ["GET", path] if *path == receipt_path => {
                            if reads.fetch_add(1, Ordering::SeqCst) == 0 {
                                socket
                                    .write_all(interrupted_response.as_bytes())
                                    .await
                                    .unwrap();
                                socket.shutdown().await.unwrap();
                                return;
                            }
                            &receipt
                        }
                        ["GET", path] if *path == logs_path && output_has_ended => {
                            "{\"type\":\"end\",\"offset\":0}\n"
                        }
                        ["GET", path] if *path == logs_path => {
                            socket
                                .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
                                .await
                                .unwrap();
                            std::future::pending::<()>().await;
                            return;
                        }
                        _ => panic!("unexpected request: {line}"),
                    };
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    socket.write_all(response.as_bytes()).await.unwrap();
                });
            }
        });
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            controller.run_turn(&turn, StartupMode::Ordinary, None),
        )
        .await;
        server.abort();

        assert_eq!(start_requests.load(Ordering::SeqCst), 1);
        (result.unwrap(), receipt_reads.load(Ordering::SeqCst))
    }

    #[tokio::test]
    async fn provider_turn_reconnects_output_from_last_forwarded_cursor() {
        use crate::background_jobs::controller::TurnReceipt;
        use axum::{Router, body::Body, extract::RawQuery, routing::get};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        use tokio::sync::Notify;

        let connected = Arc::new(Notify::new());
        let reads = Arc::new(AtomicUsize::new(0));
        let logs_connected = connected.clone();
        let log_reads = reads.clone();
        let app = Router::new().route(
            "/logs",
            get(move |RawQuery(query): RawQuery| {
                let connected = logs_connected.clone();
                let reads = log_reads.clone();
                async move {
                    let (status, offset, text) = match reads.fetch_add(1, Ordering::SeqCst) {
                        0 => (StatusCode::OK, 0, "first"),
                        1 => (StatusCode::REQUEST_TIMEOUT, 7, ""),
                        2 => {
                            connected.notify_one();
                            (StatusCode::OK, 7, "second")
                        }
                        _ => panic!("unexpected log reconnect"),
                    };
                    assert_eq!(query.unwrap(), format!("cursor=1&offset={offset}"));
                    let frame = json!({
                        "offset": offset + 7,
                        "event": {"type": "output", "stderr": false, "data": STANDARD.encode(text)}
                    });
                    let mut body = format!("{frame}\n");
                    if text == "second" {
                        body.push_str("{\"type\":\"end\",\"offset\":14}\n");
                    }
                    (status, Body::from(body))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}"),
            token: "fixture".into(),
        };
        let output_ended = CancellationToken::new();
        let completion = async {
            connected.notified().await;
            output_ended.cancelled().await;
            // A receipt already in flight can arrive after the old EOF budget.
            tokio::time::sleep(RECONCILE_TIMEOUT + Duration::from_secs(1)).await;
            Ok(TurnReceipt {
                attempt_id: "attempt".into(),
                generation: "generation".into(),
                turn_id: "turn".into(),
                code: 0,
                log_start: 0,
                log_end: 14,
            })
        };
        tokio::pin!(completion);
        let mut output = Vec::new();
        let mut errors = Vec::new();
        let result = tokio::time::timeout(
            Duration::from_secs(12),
            controller.relay_turn(0, &mut completion, &output_ended, &mut output, &mut errors),
        )
        .await;
        server.abort();

        assert_eq!(result.unwrap().unwrap(), 0);
        assert_eq!(output, b"firstsecond");
        assert_eq!(reads.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn brief_log_reconnects_do_not_reset_the_turn_output_deadline() {
        use axum::{Router, routing::get};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let reads = Arc::new(AtomicUsize::new(0));
        let count = reads.clone();
        let app = Router::new().route(
            "/logs",
            get(move || {
                count.fetch_add(1, Ordering::SeqCst);
                async { "{\"type\":\"heartbeat\"}\n" }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}"),
            token: "fixture".into(),
        };
        let output_ended = CancellationToken::new();
        let completion = async {
            output_ended.cancelled().await;
            Err(Error::unavailable("No confirmed turn receipt."))
        };
        tokio::pin!(completion);
        let result = tokio::time::timeout(
            TURN_RECONNECT_GRACE + Duration::from_secs(5),
            controller.relay_turn(
                0,
                &mut completion,
                &output_ended,
                &mut Vec::new(),
                &mut Vec::new(),
            ),
        )
        .await;
        server.abort();

        let error = result.unwrap().unwrap_err();
        assert!(error.is_unavailable());
        assert_eq!(error.message, "Provider turn output was interrupted.");
        assert!(reads.load(Ordering::SeqCst) > 1);
    }

    #[tokio::test]
    async fn provider_turn_does_not_retry_a_definitive_log_failure() {
        for (status, body, error, terminal) in [
            (
                StatusCode::BAD_REQUEST,
                String::new(),
                "Could not read execution output.",
                false,
            ),
            (
                StatusCode::OK,
                "bad json\n".into(),
                "Guest sent malformed JSON.",
                false,
            ),
            (
                StatusCode::OK,
                "x".repeat(wire::MAX_MESSAGE + 1),
                "VM message exceeds limit.",
                false,
            ),
            (
                StatusCode::OK,
                "{}\n".into(),
                "Invalid turn log boundary.",
                true,
            ),
            (
                StatusCode::OK,
                "{\"offset\":1,\"event\":null}\n".into(),
                "Invalid execution output.",
                true,
            ),
            (
                StatusCode::OK,
                "{\"offset\":1,\"event\":{\"type\":\"output\",\"stderr\":false,\"data\":\"!\"}}\n"
                    .into(),
                "Invalid execution output.",
                true,
            ),
        ] {
            let (result, reads, output) =
                relay_turn_with_definitive_log_failure(status, body, None).await;
            let failure = result.unwrap_err();
            assert_eq!(failure.is_unavailable(), !terminal);
            assert_eq!(failure.message, error);
            assert_eq!(reads, 1);
            assert!(output.is_empty());
        }
    }

    #[tokio::test]
    async fn intact_receipt_can_confirm_all_output_after_a_definitive_log_failure() {
        for (body, expected) in [
            ("bad json\n", "Guest sent malformed JSON."),
            ("{}\n", "Invalid turn log boundary."),
        ] {
            for log_end in [0, 1] {
                let (result, reads, output) = relay_turn_with_definitive_log_failure(
                    StatusCode::OK,
                    body.into(),
                    Some(log_end),
                )
                .await;
                if log_end == 0 {
                    assert_eq!(result.unwrap(), 0);
                    assert!(output.is_empty());
                } else {
                    assert_eq!(result.unwrap_err().message, expected);
                    assert_eq!(output, OUTPUT_INTERRUPTED_EVENT);
                }
                assert_eq!(reads, 1);
            }
        }
    }

    #[tokio::test]
    async fn intact_turn_output_drains_and_flushes_after_receipt_failure() {
        use axum::{Router, routing::get};
        use std::sync::Arc;
        use tokio::{io::BufWriter, sync::Notify};

        let receipt_failed = Arc::new(Notify::new());
        let ready = receipt_failed.clone();
        let app = Router::new().route(
            "/logs",
            get(move || {
                let ready = ready.clone();
                async move {
                    ready.notified().await;
                    let packet = json!({
                        "type": "log",
                        "offset": 7,
                        "event": {
                            "type": "output",
                            "stderr": true,
                            "data": STANDARD.encode(b"last diagnostic")
                        }
                    });
                    format!("{packet}\n{{\"type\":\"end\",\"offset\":7}}\n")
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}"),
            token: "fixture".into(),
        };
        let completion = async {
            receipt_failed.notify_one();
            Err(Error::unavailable("Receipt unavailable"))
        };
        tokio::pin!(completion);
        let mut errors = BufWriter::new(Vec::new());
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            controller.relay_turn(
                0,
                &mut completion,
                &CancellationToken::new(),
                &mut Vec::new(),
                &mut errors,
            ),
        )
        .await;
        server.abort();

        assert_eq!(result.unwrap().unwrap_err().message, "Receipt unavailable");
        assert_eq!(errors.get_ref(), b"last diagnostic");
    }

    async fn relay_turn_with_definitive_log_failure(
        status: StatusCode,
        body: String,
        log_end: Option<u64>,
    ) -> (Result<i32>, usize, Vec<u8>) {
        use axum::{Router, routing::get};
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let reads = Arc::new(AtomicUsize::new(0));
        let count = reads.clone();
        let app = Router::new().route(
            "/logs",
            get(move || {
                count.fetch_add(1, Ordering::SeqCst);
                let body = body.clone();
                async move { (status, body) }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}"),
            token: "fixture".into(),
        };
        let output_ended = CancellationToken::new();
        let completion = async {
            output_ended.cancelled().await;
            let log_end =
                log_end.ok_or_else(|| Error::unavailable("No confirmed turn receipt."))?;
            Ok(crate::background_jobs::controller::TurnReceipt {
                attempt_id: "attempt".into(),
                generation: "generation".into(),
                turn_id: "turn".into(),
                code: 0,
                log_start: 0,
                log_end,
            })
        };
        tokio::pin!(completion);
        let mut output = Vec::new();
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            controller.relay_turn(
                0,
                &mut completion,
                &output_ended,
                &mut output,
                &mut Vec::new(),
            ),
        )
        .await;
        server.abort();

        (result.unwrap(), reads.load(Ordering::SeqCst), output)
    }

    #[tokio::test]
    async fn provider_turn_stops_polling_pending_receipts_after_output_ends() {
        for status in [StatusCode::ACCEPTED, StatusCode::SERVICE_UNAVAILABLE] {
            assert_provider_turn_makes_only_one_receipt_read_after_output_ends(status).await;
        }
    }

    async fn assert_provider_turn_makes_only_one_receipt_read_after_output_ends(
        status: StatusCode,
    ) {
        use axum::{
            Json, Router,
            routing::{get, post},
        };
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        let reads = Arc::new(AtomicUsize::new(0));
        let count = reads.clone();
        let receipt_started = Arc::new(tokio::sync::Notify::new());
        let pending = receipt_started.clone();
        let app = Router::new()
            .route("/runs/{attempt}", post(|| async { StatusCode::OK }))
            .route(
                "/runs/{attempt}/turn/{turn}/start",
                get(|| async { Json(json!({"offset": 0})) }),
            )
            .route(
                "/runs/{attempt}/turn/{turn}",
                get(move || {
                    let reads = count.fetch_add(1, Ordering::SeqCst);
                    pending.notify_one();
                    async move {
                        if reads == 0 {
                            tokio::time::sleep(Duration::from_millis(500)).await;
                            StatusCode::ACCEPTED
                        } else {
                            status
                        }
                    }
                }),
            )
            .route(
                "/runs/{attempt}/logs",
                get(move || {
                    let receipt_started = receipt_started.clone();
                    async move {
                        receipt_started.notified().await;
                        "{\"type\":\"end\",\"offset\":0}\n"
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}/runs/{}", crate::config::id()),
            token: "fixture".into(),
        };
        let turn = crate::config::id();
        let result = tokio::time::timeout(
            Duration::from_secs(5),
            controller.run_turn(&turn, StartupMode::Ordinary, None),
        )
        .await;
        server.abort();

        assert!(result.unwrap().unwrap_err().is_unavailable());
        assert_eq!(reads.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn provider_turn_reconnect_allows_a_recovered_controller_to_report_pending() {
        let started = Instant::now();
        let result = retry_turn_observation(
            &mut None,
            || started.elapsed() < Duration::from_secs(2),
            async || {
                if started.elapsed() < Duration::from_secs(12) {
                    return Err(Error::unavailable("fixture loss"));
                }
                tokio::time::sleep(Duration::from_secs(20)).await;
                Ok(StatusCode::ACCEPTED)
            },
        )
        .await;

        assert_eq!(result.unwrap(), StatusCode::ACCEPTED);
        assert_eq!(started.elapsed(), Duration::from_secs(32));
    }

    #[tokio::test(start_paused = true)]
    async fn provider_turn_reconnect_deadline_is_bounded_across_requests() {
        let mut calls = 0;
        let started = Instant::now();
        let result = retry_turn_observation(
            &mut None,
            || true,
            async || -> Result<()> {
                calls += 1;
                if calls == 1 {
                    return Err(Error::unavailable("fixture loss"));
                }
                tokio::time::timeout(TURN_RECEIPT_REQUEST_TIMEOUT, std::future::pending::<()>())
                    .await
                    .map_err(|_| Error::unavailable("fixture poll timeout"))
            },
        )
        .await;

        assert_eq!(result.unwrap_err().message, "fixture loss");
        assert_eq!(calls, 3);
        assert!(started.elapsed() < TURN_RECONNECT_GRACE + TURN_RECEIPT_REQUEST_TIMEOUT);
    }

    #[tokio::test(start_paused = true)]
    async fn completed_turn_does_not_wait_forever_for_missing_log_bytes() {
        use crate::background_jobs::controller::TurnReceipt;
        use axum::{Router, body::Body, routing::get};
        let app = Router::new().route(
            "/logs",
            get(|| async {
                Body::from_stream(futures_util::stream::pending::<
                    std::result::Result<Vec<u8>, std::io::Error>,
                >())
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}"),
            token: "fixture".into(),
        };
        let completion = async {
            Ok(TurnReceipt {
                attempt_id: "a".into(),
                generation: "g".into(),
                turn_id: "t".into(),
                code: 0,
                log_start: 0,
                log_end: 1,
            })
        };
        tokio::pin!(completion);
        let result = tokio::time::timeout(
            Duration::from_secs(60),
            controller.relay_turn(
                0,
                &mut completion,
                &CancellationToken::new(),
                &mut Vec::new(),
                &mut Vec::new(),
            ),
        )
        .await;
        assert!(result.unwrap().is_err());
        server.abort();
    }

    #[tokio::test]
    async fn turn_completion_during_a_partial_log_frame_preserves_output() {
        use crate::background_jobs::controller::TurnReceipt;
        use axum::{Router, body::Body, routing::get};
        use tokio::io::BufWriter;
        let mut first = format!(
            "{}\n",
            json!({
                "offset": 3,
                "event": { "type": "output", "stderr": true, "data": STANDARD.encode(b"diagnostic") }
            })
        )
        .into_bytes();
        let packet = format!(
            "{}\n",
            json!({
                "offset": 17,
                "event": { "type": "output", "stderr": false, "data": STANDARD.encode(b"hello") }
            })
        )
        .into_bytes();
        let half = packet.len() / 2;
        first.extend_from_slice(&packet[..half]);
        let second = packet[half..].to_vec();
        let ready = std::sync::Arc::new(tokio::sync::Notify::new());
        let completed = std::sync::Arc::new(tokio::sync::Notify::new());
        let (r, c) = (ready.clone(), completed.clone());
        let app = Router::new().route(
            "/logs",
            get(move || {
                let (first, second, ready, completed) =
                    (first.clone(), second.clone(), r.clone(), c.clone());
                async move {
                    let stream = futures_util::stream::unfold(0, move |index| {
                        let (first, second, ready, completed) = (
                            first.clone(),
                            second.clone(),
                            ready.clone(),
                            completed.clone(),
                        );
                        async move {
                            match index {
                                0 => Some((Ok::<_, std::io::Error>(first), 1)),
                                1 => {
                                    ready.notify_one();
                                    completed.notified().await;
                                    Some((Ok(second), 2))
                                }
                                _ => None,
                            }
                        }
                    });
                    Body::from_stream(stream)
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}"),
            token: "fixture".into(),
        };
        let completion = async move {
            ready.notified().await;
            completed.notify_one();
            Ok(TurnReceipt {
                attempt_id: "attempt".into(),
                generation: "generation".into(),
                turn_id: "turn".into(),
                code: 0,
                log_start: 0,
                log_end: 17,
            })
        };
        tokio::pin!(completion);
        let mut output = BufWriter::new(Vec::new());
        let mut errors = BufWriter::new(Vec::new());
        let code = tokio::time::timeout(
            Duration::from_secs(3),
            controller.relay_turn(
                0,
                &mut completion,
                &CancellationToken::new(),
                &mut output,
                &mut errors,
            ),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(code, 0);
        assert_eq!(output.get_ref(), b"hello");
        assert_eq!(errors.get_ref(), b"diagnostic");
        server.abort();
    }
}
