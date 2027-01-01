//! Guest-side `runner` client: starts an attempt and relays its output and exit.
use super::{CONTROLLER_INTERRUPTED, TURN_START_TIMEOUT, prefix};
use crate::{
    background_jobs::controller::{ANTIGRAVITY_TURN_NOT_ADMITTED, TURN_RECEIPT_TERMINAL},
    background_jobs::protocol::{CONTROL_INTERRUPTED, INVALID_CONTROL_FRAME},
    error::{Error, Result},
    microvm::{protocol::Event, wire},
    nodes::disk_capacity::native_preparation_refused,
    run_output,
    validation::uuid,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::{StreamExt, TryStreamExt};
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
const NATIVE_PREPARATION_LIMIT: Duration = Duration::from_secs(480);

/// How long a recovered start can show no advance. The whole preparation of an
/// ordinary start never gets more than this.
const RECOVERY_IDLE_LIMIT: Duration = NATIVE_PREPARATION_LIMIT;
const TURN_START_DEADLINE: &str = "Provider turn did not start before the preparation deadline.";
const TURN_START_IDLE: &str = "Provider turn start stopped making progress.";

const TURN_ENVIRONMENT_GONE: &str =
    "The execution environment stopped before the provider turn started.";

enum TurnStart {
    Pending(Option<(u64, bool)>),
    /// The controller has neither an environment nor a receipt for this turn.
    EnvironmentGone,
    ProviderPending(Duration),
    Started(u64, Option<Duration>),
    Interrupted(&'static str),
    NotAdmitted,
    VmDiskRefused,
}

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
pub(crate) const NATIVE_START_OBSERVE_UNTIL_ENV: &str = "CAIRN_NATIVE_START_OBSERVE_UNTIL_MS";
pub(crate) const MANAGED_CODEX_RUN_ENV: &str = "CAIRN_MANAGED_CODEX_RUN";
pub(crate) const MANAGED_CODEX_RECOVERY_DIR_ENV: &str = "CAIRN_MANAGED_CODEX_RECOVERY_DIR";
pub(crate) const MANAGED_ANTIGRAVITY_STOP_DRAIN_ENV: &str = "CAIRN_MANAGED_ANTIGRAVITY_STOP_DRAIN";
pub(crate) const RETAINED_TURN_RELAY_ENV: &str = "CAIRN_RETAINED_ANTIGRAVITY_RELAY";
// Stay inside the supervisor's two-second child grace period.
pub(crate) const ANTIGRAVITY_STOP_DRAIN: Duration = Duration::from_millis(1700);

struct Controller {
    http: reqwest::Client,
    url: String,
    token: String,
}

async fn bounded_body(response: reqwest::Response, limit: usize) -> Result<Vec<u8>> {
    let stream = response.bytes_stream().map_err(std::io::Error::other);
    crate::process::read_bounded(tokio_util::io::StreamReader::new(stream), limit).await
}

/// Normalize explicit controller capacity refusals into the manager's wait contract.
fn startup_rejection(status: StatusCode, reason: &str, native_refusal: bool) -> (String, bool) {
    let message = format!("Execution controller rejected startup (HTTP {status}). {reason}");
    let capacity = status == StatusCode::SERVICE_UNAVAILABLE
        && matches!(
            reason,
            "All VM slots are occupied." | "Shared node resources are under pressure."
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

pub(crate) const DISK_WAIT_ENV: &str = "CAIRN_REPORT_DISK_ADMISSION";

async fn report_disk_admission() -> Result<()> {
    if std::env::var_os(DISK_WAIT_ENV).is_some() {
        let mut stdout = tokio::io::stdout();
        stdout
            .write_all(b"{\"type\":\"runner.disk_admitted\"}\n")
            .await?;
        stdout.flush().await?;
    }
    Ok(())
}

impl Controller {
    async fn start(&self, mut events: impl tokio::io::AsyncWrite + Unpin) -> Result<()> {
        let unconfirmed = || Error::unavailable("Could not confirm execution startup.");
        let response = self
            .http
            .post(&self.url)
            .bearer_auth(&self.token)
            .timeout(Duration::from_secs(30))
            .send()
            .await
            .map_err(|_| unconfirmed())?;
        if !response.status().is_success() {
            if response
                .headers()
                .contains_key(crate::nodes::transport::NODE_TRANSPORT_UNAVAILABLE_HEADER)
            {
                return Err(unconfirmed());
            }
            let status = response.status();
            let body = bounded_body(response, ERROR_BODY_LIMIT)
                .await
                .map_err(|_| unconfirmed())?;
            let error: Value = serde_json::from_slice(&body).map_err(|_| unconfirmed())?;
            let reason = error["error"].as_str().ok_or_else(unconfirmed)?;
            let code = error["code"].as_str();
            let native_refusal = native_preparation_refused(status.as_u16(), Some(reason), code);
            let reason = if native_refusal
                && code == Some(crate::nodes::disk_capacity::NATIVE_DISK_RETIRING)
            {
                crate::nodes::disk_capacity::NATIVE_DISK_RETIRING_MESSAGE
            } else {
                reason
            };
            let measured = (native_refusal && status == StatusCode::INSUFFICIENT_STORAGE)
                .then(|| error["diskShortfallBytes"].as_u64())
                .flatten();
            let detail = crate::nodes::disk_capacity::preparation_detail(reason, measured);
            let (message, capacity_rejection) = startup_rejection(status, &detail, native_refusal);
            let input_not_dispatched = capacity_rejection
                || (status == StatusCode::CONFLICT
                    && matches!(
                        code,
                        Some(
                            crate::runner::START_LEASE_EXPIRED
                                | crate::nodes::transport::NODE_REVOKED
                        )
                    ));
            let message = run_output::redact(&message, std::slice::from_ref(&self.token));

            // Only an explicit rejection proves that the native agent never started.
            // Transport failures deliberately leave the launch outcome uncertain.
            let event = json!({
                "type": "runner.start_rejected",
                "message": message,
                "capacityRejection": capacity_rejection,
                "nativePreparationRefusal": native_refusal,
                "nativeWorkspaceRefusal": native_refusal
                    && error["code"] == crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY,
                "inputNotDispatched": input_not_dispatched,
            });

            events.write_all(format!("{event}\n").as_bytes()).await?;
            events.flush().await?;
            return Err(Error::unavailable(message));
        }
        Ok(())
    }

    async fn logs(&self, offset: u64) -> Result<reqwest::Response> {
        let request = self
            .http
            .get(format!("{}/logs?cursor=1&offset={offset}", self.url))
            .header("accept", prefix::CONTENT_TYPE)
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

    async fn output(&self) -> Result<()> {
        relay_attempt_output(
            |offset| self.logs(offset),
            &mut tokio::io::stdout(),
            &mut tokio::io::stderr(),
        )
        .await
    }

    async fn run(&self, turn: Option<&str>, started: Option<&AtomicBool>) -> Result<i32> {
        if let Some(turn) = turn {
            return self.run_turn(turn, started).await;
        }
        self.start(tokio::io::stdout()).await?;
        if let Some(started) = started {
            started.store(true, Ordering::Relaxed);
        }
        report_disk_admission().await?;
        let output = self.output();
        let status = wait_for_exit(&self.http, &self.url, &self.token);
        let (output, status) = collect_completion(output, status).await;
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
        status.map(|result| result.code)
    }

    async fn run_turn(&self, turn: &str, started: Option<&AtomicBool>) -> Result<i32> {
        uuid(turn)?;
        self.start(tokio::io::stdout()).await?;
        if let Some(started) = started {
            started.store(true, Ordering::Relaxed);
        }
        self.observe_turn(turn).await
    }

    async fn poll_turn_start(&self, start_url: &str) -> Result<TurnStart> {
        let Ok(response) = self
            .http
            .get(start_url)
            .bearer_auth(&self.token)
            .timeout(Duration::from_secs(30))
            .send()
            .await
        else {
            return Ok(TurnStart::Interrupted(
                "Provider turn start response was unavailable.",
            ));
        };
        match response.status() {
            StatusCode::SERVICE_UNAVAILABLE => {
                let body = bounded_body(response, ERROR_BODY_LIMIT)
                    .await
                    .unwrap_or_default();
                let error: Value = serde_json::from_slice(&body).unwrap_or_default();
                Ok(if error["code"] == TURN_RECEIPT_TERMINAL {
                    TurnStart::EnvironmentGone
                } else {
                    TurnStart::Pending(None)
                })
            }
            StatusCode::ACCEPTED => {
                let pending = bounded_body(response, 1024)
                    .await
                    .ok()
                    .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok());
                if let Some(age) = pending
                    .as_ref()
                    .and_then(|value| value["nativeProviderElapsedMs"].as_u64())
                {
                    return Ok(TurnStart::ProviderPending(Duration::from_millis(age)));
                }
                let progress = pending.and_then(|value| {
                    Some((
                        value["nativePreparationProgress"].as_u64()?,
                        value["nativePreparationPressure"] == true,
                    ))
                });
                Ok(TurnStart::Pending(progress))
            }
            status if status.is_success() => {
                let Ok(body) = response.bytes().await else {
                    return Ok(TurnStart::Interrupted(
                        "Provider turn start response body was interrupted.",
                    ));
                };
                let started: Value = serde_json::from_slice(&body).map_err(Error::internal)?;
                let age = started["nativeProviderElapsedMs"]
                    .as_u64()
                    .map(Duration::from_millis);
                started["offset"]
                    .as_u64()
                    .map(|offset| TurnStart::Started(offset, age))
                    .ok_or_else(|| Error::bad("Invalid turn start cursor."))
            }
            status => {
                let refused = matches!(
                    status,
                    StatusCode::CONFLICT | StatusCode::INSUFFICIENT_STORAGE
                );
                let body = match bounded_body(response, ERROR_BODY_LIMIT).await {
                    Ok(body) => body,
                    Err(error) if refused && error.is_internal() => {
                        return Ok(TurnStart::Interrupted(
                            "Provider turn refusal was interrupted.",
                        ));
                    }
                    Err(error) if refused => return Err(error),
                    Err(_) => Vec::new(),
                };
                let error: Value = serde_json::from_slice(&body).unwrap_or_default();
                if status == StatusCode::INSUFFICIENT_STORAGE
                    && error["code"] == super::VM_DISK_REFUSED
                {
                    return Ok(TurnStart::VmDiskRefused);
                }
                if status == StatusCode::CONFLICT && error["code"] == ANTIGRAVITY_TURN_NOT_ADMITTED
                {
                    return Ok(TurnStart::NotAdmitted);
                }

                // The attempt's own log is only relayed once its turn starts, so
                // this answer is the one place that says why it never did.
                let reason = error["error"].as_str().unwrap_or_default();
                let message = format!("Provider turn did not start (HTTP {status}). {reason}");
                let message = run_output::redact(&message, std::slice::from_ref(&self.token));
                Err(Error::unavailable(message.trim_end()))
            }
        }
    }

    async fn observe_turn(&self, turn: &str) -> Result<i32> {
        let fixed = std::env::var(NATIVE_START_OBSERVE_UNTIL_ENV)
            .ok()
            .and_then(|value| value.parse::<i64>().ok())
            .map(|until| {
                Duration::from_millis(
                    until
                        .saturating_sub(crate::config::now())
                        .clamp(0, crate::microvm::plan::MAX_ENVIRONMENT_MS)
                        as u64,
                )
            });
        self.observe_turn_within(turn, fixed).await
    }

    /// `fixed` is the time left before the original cutoff of a recovered continuation.
    async fn observe_turn_within(&self, turn: &str, fixed: Option<Duration>) -> Result<i32> {
        uuid(turn)?;
        let mut start_url = format!("{}/turn/{turn}/start", self.url);
        let started = Instant::now();
        let limit = started + fixed.unwrap_or(NATIVE_PREPARATION_LIMIT);
        let mut deadline = started + fixed.unwrap_or(TURN_START_TIMEOUT);
        let mut previous = None;
        let mut provider = false;
        let mut interrupted = None;
        // The cutoff of a recovery is the end of its original environment, often
        // hours away. It allows a long storage wait or a slow preparation, but it
        // must not keep watching a start that can no longer happen.
        let mut idle_until = fixed.map(|_| started + RECOVERY_IDLE_LIMIT);
        let mut gone_until: Option<Instant> = None;
        let offset = loop {
            let limits = [
                (deadline, TURN_START_DEADLINE),
                (idle_until.unwrap_or(deadline), TURN_START_IDLE),
                (gone_until.unwrap_or(deadline), TURN_ENVIRONMENT_GONE),
            ];
            let (until, reason) = limits
                .into_iter()
                .min_by_key(|(until, _)| *until)
                .unwrap_or(limits[0]);
            if Instant::now() >= until {
                return Err(Error::unavailable(reason));
            }
            let poll = tokio::time::timeout_at(until, self.poll_turn_start(&start_url))
                .await
                .map_err(|_| Error::unavailable(reason))??;
            if !matches!(poll, TurnStart::EnvironmentGone | TurnStart::Interrupted(_)) {
                gone_until = None;
            }
            match poll {
                TurnStart::Started(offset, age) => {
                    if fixed.is_none() && age.is_some_and(|age| age > TURN_START_TIMEOUT) {
                        return Err(Error::unavailable(TURN_START_DEADLINE));
                    }
                    break Some(offset);
                }
                TurnStart::Interrupted(message) => {
                    // Retry only the idempotent cursor GET. Never resend admission.
                    if let Some(first) = interrupted.replace(message) {
                        return Err(Error::unavailable(first));
                    }
                }
                TurnStart::ProviderPending(age) => {
                    // The environment is connected. The controller itself bounds
                    // this stage, which includes waiting for usable storage.
                    idle_until = fixed.map(|_| Instant::now() + RECOVERY_IDLE_LIMIT);
                    if fixed.is_none() {
                        // Allow the controller to finish publishing a timely
                        // cursor after log contention. The event's own age is
                        // checked above, independently of this readout grace.
                        let readout = TURN_START_TIMEOUT + TURN_RECONNECT_GRACE;
                        let remaining = readout.saturating_sub(age);
                        let cutoff = Instant::now() + remaining;
                        // The controller measures from the authenticated channel,
                        // including time spent waiting for a lost poll response.
                        deadline = if provider {
                            deadline.min(cutoff)
                        } else {
                            cutoff
                        };
                    }
                    // Only controllers reporting the authenticated age support
                    // this long poll. Wake on cursor publication, including
                    // during the short Antigravity Stop drain.
                    if !provider {
                        start_url.push('?');
                        start_url.push_str(super::NATIVE_CURSOR_QUERY);
                        provider = true;
                    }
                    interrupted = None;
                    continue;
                }
                TurnStart::VmDiskRefused => {
                    let mut output = tokio::io::stdout();
                    output
                        .write_all(&run_output::event_line(&super::vm_capacity_event()))
                        .await?;
                    output.flush().await?;
                    return Ok(CONTROLLER_INTERRUPTED);
                }
                TurnStart::NotAdmitted => break None,
                TurnStart::EnvironmentGone => {
                    interrupted = None;
                    // A stop can publish its receipt just after the environment
                    // leaves. An ordinary start already has a short deadline.
                    if fixed.is_some() {
                        gone_until.get_or_insert(Instant::now() + TURN_RECONNECT_GRACE);
                    }
                }
                TurnStart::Pending(progress) => {
                    interrupted = None;
                    // Establish a baseline first. A static receipt (or an older
                    // controller) keeps the original timer. A recovery cutoff
                    // can never move, even when preparation is progressing.
                    if let Some((value, pressure)) = progress
                        && !provider
                    {
                        let advanced = previous.is_some_and(|last| value > last);
                        previous = Some(previous.unwrap_or(0).max(value));
                        if fixed.is_some() {
                            if advanced {
                                idle_until = Some(Instant::now() + RECOVERY_IDLE_LIMIT);
                            }
                        } else {
                            // Pressure alone buys one fixed grace, never a rolling lease.
                            if pressure {
                                deadline = deadline.max(started + Duration::from_secs(300));
                            }
                            if advanced {
                                deadline =
                                    deadline.max(limit.min(Instant::now() + TURN_START_TIMEOUT));
                            }
                        }
                    }
                }
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            let pace = if provider && gone_until.is_none() {
                Duration::from_millis(50)
            } else {
                Duration::from_millis(250)
            };
            let delay = pace.min(remaining / 2);
            tokio::time::sleep(delay).await;
        };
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
        report_disk_admission().await?;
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
                        let body = bounded_body(response, ERROR_BODY_LIMIT)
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
        let mut prefixes = None;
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
                            prefixes = response_prefixes(&response);
                            let stream = response
                                .bytes_stream()
                                .map(|result| result.map_err(std::io::Error::other));
                            reader =
                                Some(BufReader::new(tokio_util::io::StreamReader::new(stream)));
                        }
                        let read = wire::read(reader.as_mut().unwrap());
                        match tokio::time::timeout(TURN_LOG_READ_TIMEOUT, read).await {
                            Ok(Ok(Some(packet))) => {
                                LogPacket::decode(&packet, offset, &mut prefixes)
                            }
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
                LogPacket::Heartbeat => {}
                LogPacket::End => {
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
                LogPacket::Log { next, output } => {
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

fn response_prefixes(response: &reqwest::Response) -> Option<prefix::Prefix> {
    response
        .headers()
        .get("content-type")
        .is_some_and(|ty| ty == prefix::CONTENT_TYPE)
        .then(prefix::Prefix::default)
}

enum LogPacket {
    Heartbeat,
    End,
    Log {
        next: u64,
        output: Option<(bool, Vec<u8>)>,
    },
}

impl LogPacket {
    fn decode(packet: &Value, offset: u64, prefixes: &mut Option<prefix::Prefix>) -> Result<Self> {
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
        if packet["type"] == "stdout.prefix" {
            let bytes = prefixes
                .as_mut()
                .and_then(|prefix| prefix.expand(packet, offset, next))
                .ok_or_else(|| invalid_turn_log_packet("Invalid execution output prefix."))?;
            return Ok(Self::Log {
                next,
                output: Some((false, bytes)),
            });
        }
        let event: Event = serde_json::from_value(packet["event"].clone())
            .map_err(|_| invalid_turn_log_packet("Invalid execution output."))?;
        let output = match event {
            Event::Output { stderr, data } => {
                let bytes = STANDARD
                    .decode(data)
                    .map_err(|_| invalid_turn_log_packet("Invalid execution output."))?;
                if !stderr && let Some(prefix) = prefixes {
                    prefix.observe(&bytes);
                }
                Some((stderr, bytes))
            }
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
                    .is_some_and(|ty| {
                        matches!(ty, super::logs::CONTENT_TYPE | prefix::CONTENT_TYPE)
                    }) =>
            {
                relay_cursor_output(logs, &mut offset, stdout, stderr, &mut progress).await
            }
            Ok(_) => {
                return Err(Error::unavailable("Invalid execution output protocol."));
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

/// Closed reasons issued only by an authenticated controller. No free text.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalReason {
    NativeOutputLimit,
    NativeWorkspaceBusy,
    VmDiskRefused,
    UnstoppedProcess(u32),
}

impl TerminalReason {
    pub(crate) fn message(self) -> String {
        match self {
            Self::VmDiskRefused => super::vm_disk_wait_error().message,
            Self::NativeOutputLimit => "Native output exceeded its bounded log budget.".into(),
            Self::NativeWorkspaceBusy => {
                crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY_MESSAGE.into()
            }
            Self::UnstoppedProcess(uid) => format!(
                "Cairn could not confirm termination of a command or descendant associated with UID {uid}. Stop the service explicitly before ending the turn or job, then retry."
            ),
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

pub(crate) fn native_cleanup_failure(value: &Value, attempt: &str) -> Option<ControllerResult> {
    if value["PhysicalFinalized"] == true
        || value["NativeCleanup"]["attemptId"] != attempt
        || value["NativeCleanup"]["workloadFenced"] != true
    {
        return None;
    }
    let message = value["NativeCleanup"]["message"]
        .as_str()
        .filter(|text| text.len() <= 8192)?;
    let terminal_reason = serde_json::from_value(value["TerminalReason"].clone())
        .ok()
        .filter(|reason| matches!(reason, TerminalReason::UnstoppedProcess(_)));
    let message = terminal_reason.map_or_else(
        || message.to_owned(),
        |reason| format!("{} {message}", reason.message()),
    );
    Some(ControllerResult {
        code: super::CONTROLLER_FAILED,
        finalization_failed: true,
        physical_finalized: false,
        terminal_reason,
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
    wait_result(http, url, token, "").await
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
    wait_result(http, url, token, NATIVE_CLEANUP_RETIREMENT_QUERY).await
}

/// Attempt-scoped flush or supervision failure. A structured Native receipt must be
/// evaluated against current cleanup state by the controller's DELETE path.
pub(crate) fn fence_failure(value: &Value) -> Option<ControllerResult> {
    if !value["NativeCleanup"].is_null() {
        return None;
    }
    terminal_result(value, "").ok().filter(|result| {
        result.finalization_failed
            || matches!(
                result.terminal_reason,
                Some(TerminalReason::UnstoppedProcess(_))
            )
    })
}

pub(crate) async fn observe_fence_outcome(
    http: &reqwest::Client,
    url: &str,
    token: &str,
) -> Result<Option<ControllerResult>> {
    let value = wait_value(http, url, token, "").await?;
    let attempt = url.rsplit('/').next().unwrap_or_default();
    Ok(start_refusal(&value, attempt).or_else(|| fence_failure(&value)))
}

async fn wait_result(
    http: &reqwest::Client,
    url: &str,
    token: &str,
    query: &str,
) -> Result<ControllerResult> {
    let value = wait_value(http, url, token, query).await?;
    let attempt = url.rsplit('/').next().unwrap_or_default();
    terminal_result(&value, attempt)
}

async fn wait_value(http: &reqwest::Client, url: &str, token: &str, query: &str) -> Result<Value> {
    decode_wait_response(wait_response(http, url, token, query, None).await?).await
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

pub(crate) fn start_refusal(value: &Value, attempt: &str) -> Option<ControllerResult> {
    let refusal = &value["NativeStartupRefusal"];
    let reason = if !attempt.is_empty()
        && value["VmDiskRefused"] == attempt
        && refusal.is_null()
        && value["TerminalReason"].is_null()
    {
        TerminalReason::VmDiskRefused
    } else if refusal["attemptId"].as_str() == Some(attempt)
        && refusal["reason"] == crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY
    {
        TerminalReason::NativeWorkspaceBusy
    } else {
        return None;
    };
    (value["StatusCode"] == super::CONTROLLER_INTERRUPTED
        && matches!(
            value["FinalizationFailed"],
            Value::Null | Value::Bool(false)
        )
        && matches!(value["PhysicalFinalized"], Value::Null | Value::Bool(false))
        && value["NativeCleanup"].is_null())
    .then_some(ControllerResult {
        code: super::CONTROLLER_INTERRUPTED,
        finalization_failed: false,
        physical_finalized: false,
        terminal_reason: Some(reason),
        native_cleanup: None,
    })
}

fn terminal_result(value: &Value, attempt: &str) -> Result<ControllerResult> {
    if let Some(refusal) = start_refusal(value, attempt) {
        return Ok(refusal);
    }
    if let Some(mut cleanup) = native_cleanup_failure(value, attempt) {
        if value["NativeCleanup"]["retired"] == true {
            cleanup.finalization_failed = false;
            cleanup.physical_finalized = true;
            cleanup.native_cleanup = Some(cleanup.terminal_reason.map_or_else(
                || "Native disk cleanup completed. The attempt's exit status is unknown, and automatic replay was stopped.".into(),
                |reason| format!("Native disk cleanup completed. {}", reason.message()),
            ));
        }
        return Ok(cleanup);
    }
    let code = value["StatusCode"]
        .as_i64()
        .filter(|n| (0..=255).contains(n))
        .map(|n| n as i32)
        .ok_or_else(|| Error::bad("Invalid execution exit status."))?;
    let finalization_failed =
        value["FinalizationFailed"] == true && code == super::CONTROLLER_FAILED;
    let physical_finalized =
        value["PhysicalFinalized"] == true && value["FinalizationFailed"] != true;
    let terminal_reason = serde_json::from_value(value["TerminalReason"].clone())
        .ok()
        .filter(|reason| match reason {
            TerminalReason::NativeOutputLimit => {
                code == super::CONTROLLER_FAILED && physical_finalized
            }
            TerminalReason::NativeWorkspaceBusy | TerminalReason::VmDiskRefused => false,
            TerminalReason::UnstoppedProcess(_) => code != 0,
        });
    Ok(ControllerResult {
        native_cleanup: None,
        code,
        finalization_failed,
        physical_finalized,
        terminal_reason,
    })
}

async fn forward_chunk(
    stream: &mut (impl tokio::io::AsyncWrite + Unpin),
    bytes: &[u8],
) -> Result<()> {
    stream
        .write_all(bytes)
        .await
        .map_err(|_| Error::bad(LOCAL_OUTPUT_FAILURE))?;
    stream
        .flush()
        .await
        .map_err(|_| Error::bad(LOCAL_OUTPUT_FAILURE))
}

/// A cursor is acknowledged only after the complete frame reached its output.
async fn relay_cursor_output(
    logs: reqwest::Response,
    offset: &mut u64,
    stdout: &mut (impl tokio::io::AsyncWrite + Unpin),
    stderr: &mut (impl tokio::io::AsyncWrite + Unpin),
    progress: &mut OutputProgress,
) -> Result<()> {
    let mut prefixes = response_prefixes(&logs);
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
        if !matches!(
            packet["type"].as_str(),
            Some("heartbeat" | "end" | "log" | "stdout.prefix")
        ) {
            return Err(Error::bad("Invalid execution output packet."));
        }
        match LogPacket::decode(&packet, *offset, &mut prefixes)? {
            LogPacket::Heartbeat => progress.received(),
            LogPacket::End => {
                stdout.flush().await?;
                stderr.flush().await?;
                return Ok(());
            }
            LogPacket::Log { next, output } => {
                if let Some((to_stderr, bytes)) = output {
                    if to_stderr {
                        forward_chunk(stderr, &bytes).await?;
                    } else {
                        forward_chunk(stdout, &bytes).await?;
                    }
                }
                *offset = next;
                progress.received();
            }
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
    let result = if std::env::var_os(RETAINED_TURN_RELAY_ENV).is_some() {
        let turn = turn
            .as_deref()
            .ok_or_else(|| Error::bad("Missing retained provider turn."))?;
        tokio::select! {
            () = stop.cancelled() => Ok(STOPPED),
            result = controller.observe_turn(turn) => result,
        }
    } else if std::env::var_os(MANAGED_ANTIGRAVITY_STOP_DRAIN_ENV).is_some() {
        controller.run_antigravity(turn.as_deref(), &stop).await
    } else {
        let result = tokio::select! {
            () = stop.cancelled() => Ok(STOPPED),
            result = controller.run(turn.as_deref(), None) => result,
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
    async fn run_antigravity(&self, turn: Option<&str>, stop: &CancellationToken) -> Result<i32> {
        let started = AtomicBool::new(false);
        let result = {
            let relay = self.run(turn, Some(&started));
            tokio::pin!(relay);

            tokio::select! {
                biased;
                () = stop.cancelled() => {
                    if started.load(Ordering::Relaxed) {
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
                let _ = tokio::join!(self.observe_turn(turn), self.stop(Some(turn)));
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
mod prefix_tests;

#[cfg(test)]
async fn serve_controller(
    app: axum::Router,
    suffix: &str,
) -> (Controller, tokio::task::JoinHandle<()>) {
    let (url, server) = crate::common::serve_locally(app).await;
    let controller = Controller {
        http: reqwest::Client::new(),
        url: format!("{url}{suffix}"),
        token: "fixture".into(),
    };
    (controller, server)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fence_failure_rejects_structured_cleanup_receipts() {
        let mut receipt = json!({
            "StatusCode": super::super::CONTROLLER_FAILED,
            "FinalizationFailed": true,
        });
        assert!(fence_failure(&receipt).is_some());
        receipt["NativeCleanup"] = json!({
            "attemptId": "different-attempt",
            "workloadFenced": true,
            "message": "Pending Native cleanup",
        });
        assert!(fence_failure(&receipt).is_none());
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
                let (requests, count) = tokio::sync::watch::channel(0);
                let logs = move || async move {
                    requests.send_modify(|n| *n += 1);
                    if !logs_first {
                        tokio::time::sleep(Duration::from_millis(30)).await;
                    }
                    (
                        [("content-type", super::super::logs::CONTENT_TYPE)],
                        Body::from("{\"type\":"),
                    )
                };
                let mut retries = count.clone();
                let wait = move || async move {
                    if logs_first {
                        // Let the relay exhaust its retries before confirming the exit.
                        tokio::time::timeout(Duration::from_secs(5), retries.wait_for(|n| *n == 4))
                            .await
                            .unwrap()
                            .unwrap();
                        tokio::time::sleep(Duration::from_millis(30)).await;
                    }
                    axum::Json(json!({ "StatusCode": code }))
                };
                let app = Router::new()
                    .route("/runs/fixture", post(|| async {}))
                    .route("/runs/fixture/logs", get(logs))
                    .route("/runs/fixture/wait", post(wait));
                let (controller, server) = serve_controller(app, "/runs/fixture").await;
                assert_eq!(
                    controller.run(None, None).await.unwrap(),
                    code,
                    "logs_first={logs_first}"
                );
                assert_eq!(*count.borrow(), 4, "truncated frames trigger three retries");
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
        let (controller, server) = serve_controller(app, "/runs/fixture").await;
        assert!(
            controller
                .run(None, None)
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

    #[tokio::test]
    async fn startup_rejection_requires_a_complete_controller_response() {
        use axum::{
            Router,
            body::{Body, Bytes},
            http::StatusCode,
            response::IntoResponse,
            routing::post,
        };
        let busy = || {
            Error::coded(
                503,
                crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY,
                crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY_MESSAGE,
            )
        };
        let app = Router::new()
            .route("/relayed", post(|| async {
                (StatusCode::SERVICE_UNAVAILABLE, [
                    (crate::nodes::transport::NODE_TRANSPORT_UNAVAILABLE_HEADER, "1"),
                ], "{\"error\":\"VM controller unavailable\"}").into_response()
            }))
            .route("/malformed", post(|| async { (StatusCode::SERVICE_UNAVAILABLE, "{") }))
            .route("/interrupted", post(move || async move {
                let json = Bytes::from(json!({
                    "error": busy().message, "code": crate::nodes::disk_capacity::NATIVE_WORKSPACE_BUSY,
                }).to_string());
                let pieces = futures_util::stream::once(async { Ok::<_, std::io::Error>(json) })
                    .chain(futures_util::stream::once(async {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        Err(std::io::Error::other("simulated lost response frame"))
                    }));
                (StatusCode::SERVICE_UNAVAILABLE, Body::from_stream(pieces)).into_response()
            }))
            .route("/workspace", post(move || async move { busy() }))
            .route("/shortfall", post(|| async {
                crate::nodes::disk_capacity::preparation_refusal(0, 2 * 1024 * 1024 * 1024)
            }))
            .route("/retiring", post(|| async {
                Error::coded(503, crate::nodes::disk_capacity::NATIVE_DISK_RETIRING, "Shared node resources are under pressure.")
            }))
            .route("/lease", post(|| async {
                Error::coded(409, crate::runner::START_LEASE_EXPIRED, "Native execution lease is missing or expired.")
            }))
            .route("/revoked", post(|| async {
                Error::coded(409, crate::nodes::transport::NODE_REVOKED, "Node revoked.")
            }))
            .route("/vm-capacity", post(|| async { Error::unavailable("All VM slots are occupied.") }))
            .route("/conflict", post(|| async { Error::conflict("Execution already stopped.") }));
        let (url, server) = crate::common::serve_locally(app).await;
        for (path, expected_capacity) in [
            ("relayed", None),
            ("malformed", None),
            ("interrupted", None),
            ("workspace", Some(true)),
            ("retiring", Some(true)),
            ("shortfall", Some(true)),
            ("vm-capacity", Some(true)),
            ("lease", Some(false)),
            ("revoked", Some(false)),
            ("conflict", Some(false)),
        ] {
            let controller = Controller {
                http: reqwest::Client::new(),
                url: format!("{url}/{path}"),
                token: "fixture".into(),
            };
            let mut events = Vec::new();
            assert!(
                controller
                    .start(&mut events)
                    .await
                    .unwrap_err()
                    .is_unavailable()
            );
            if let Some(capacity) = expected_capacity {
                let event: Value = serde_json::from_slice(&events).unwrap();
                assert_eq!(event["type"], "runner.start_rejected");
                assert_eq!(event["capacityRejection"], capacity);
                assert_eq!(event["nativeWorkspaceRefusal"], path == "workspace");
                if path == "shortfall" {
                    assert_eq!(event["nativePreparationRefusal"], true);
                    assert!(
                        event["message"]
                            .as_str()
                            .unwrap()
                            .contains("2.15 GB more disk space")
                    );
                }
                if path == "retiring" {
                    assert!(
                        event["message"]
                            .as_str()
                            .unwrap()
                            .ends_with(crate::nodes::disk_capacity::NATIVE_DISK_RETIRING_MESSAGE)
                    );
                }
                assert_eq!(event["inputNotDispatched"], path != "conflict");
            } else {
                assert!(events.is_empty(), "{path} produced startup evidence");
            }
        }
        server.abort();
    }

    #[test]
    fn startup_rejections_are_backend_neutral_and_preserve_capacity_detection() {
        let (message, capacity) = startup_rejection(
            StatusCode::CONFLICT,
            "Native workspace is still active.",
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
            let native_refusal = native_preparation_refused(
                StatusCode::SERVICE_UNAVAILABLE.as_u16(),
                Some(reason),
                None,
            );
            let (message, capacity) =
                startup_rejection(StatusCode::SERVICE_UNAVAILABLE, reason, native_refusal);
            assert!(message.starts_with(crate::nodes::placement::NO_CAPACITY));
            assert!(capacity);
        }
        assert!(native_preparation_refused(
            StatusCode::SERVICE_UNAVAILABLE.as_u16(),
            Some(crate::nodes::disk_capacity::NATIVE_SLOT_OCCUPIED),
            None,
        ));
        assert!(native_preparation_refused(
            StatusCode::SERVICE_UNAVAILABLE.as_u16(),
            Some("Shared node resources are under pressure."),
            Some(crate::nodes::disk_capacity::NATIVE_DISK_RETIRING),
        ));
        assert!(!native_preparation_refused(
            StatusCode::SERVICE_UNAVAILABLE.as_u16(),
            Some("All VM slots are occupied."),
            None,
        ));
        let (_, capacity) = startup_rejection(
            StatusCode::SERVICE_UNAVAILABLE,
            "VM controller unavailable",
            false,
        );
        assert!(!capacity);
        for reason in [
            crate::nodes::disk_capacity::NATIVE_PREPARATION_HEADROOM,
            crate::nodes::disk_capacity::NATIVE_PREPARATION_SHARED_BUDGET,
        ] {
            let (message, capacity) = startup_rejection(
                StatusCode::INSUFFICIENT_STORAGE,
                reason,
                native_preparation_refused(
                    StatusCode::INSUFFICIENT_STORAGE.as_u16(),
                    Some(reason),
                    None,
                ),
            );
            assert!(message.starts_with(crate::nodes::placement::NO_CAPACITY));
            assert!(capacity);
        }
        assert!(!startup_rejection(StatusCode::INSUFFICIENT_STORAGE, "Unknown refusal.", false).1);
    }
}

#[cfg(test)]
mod physical_result_tests {
    use super::*;

    #[test]
    fn cleanup_evidence_is_attempt_bound_and_never_physical_finalization() {
        let attempt = crate::config::id();
        let mut value = json!({"StatusCode":70,"FinalizationFailed":true,"NativeCleanup":{"attemptId":attempt,"workloadFenced":true,"message":"disk held by valkey pid 42"}});
        let result = native_cleanup_failure(&value, &attempt).unwrap();
        assert!(!result.physical_finalized);
        assert_eq!(
            result.native_cleanup.as_deref(),
            Some("disk held by valkey pid 42")
        );
        assert!(native_cleanup_failure(&value, &crate::config::id()).is_none());
        value["PhysicalFinalized"] = true.into();
        assert!(native_cleanup_failure(&value, &attempt).is_none());
        value["PhysicalFinalized"] = false.into();
        value["NativeCleanup"]["workloadFenced"] = false.into();
        assert!(native_cleanup_failure(&value, &attempt).is_none());
    }

    async fn wait_for_fixture(value: Value) -> ControllerResult {
        use axum::{Router, routing::post};

        let app = Router::new().route(
            "/runs/fixture/wait",
            post(move || async move { axum::Json(value) }),
        );
        let (controller, server) = serve_controller(app, "/runs/fixture").await;
        let result = wait_for_exit(&controller.http, &controller.url, &controller.token).await;
        server.abort();
        result.unwrap()
    }

    #[tokio::test]
    async fn terminal_reason_requires_a_closed_value_and_failed_physically_finalized_status() {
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
            let result = wait_for_fixture(value).await;
            assert_eq!(result.code, code);
            assert_eq!(result.terminal_reason, expected);
        }
    }

    #[tokio::test]
    async fn exit_code_and_legacy_markers_never_substitute_for_a_physical_certificate() {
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
            let result = wait_for_fixture(value).await;
            assert_eq!(result.physical_finalized, confirmed);
            assert_eq!(result.finalization_failed, expected_failure);
            assert!(result.native_cleanup.is_none());
        }
    }

    #[test]
    fn vm_refusal_is_bound_to_the_attempt_and_cannot_mask_finalization() {
        let receipt = json!({"StatusCode": CONTROLLER_INTERRUPTED, "VmDiskRefused": "vm"});
        assert_eq!(
            terminal_result(&receipt, "vm").unwrap().terminal_reason,
            Some(TerminalReason::VmDiskRefused)
        );
        assert!(start_refusal(&receipt, "other").is_none());
        for key in [
            "FinalizationFailed",
            "PhysicalFinalized",
            "NativeCleanup",
            "TerminalReason",
        ] {
            let mut conflicting = receipt.clone();
            conflicting[key] = true.into();
            assert!(start_refusal(&conflicting, "vm").is_none());
        }
    }

    #[tokio::test]
    async fn only_explicit_vm_preparation_refusals_are_capacity_waits() {
        use axum::{Router, routing::get};

        let app = Router::new()
            .route(
                "/refused",
                get(|| async { super::super::vm_disk_refusal(Error::new(507, "reserve")) }),
            )
            .route("/unknown", get(|| async { Error::new(507, "unknown") }));
        let (controller, server) = serve_controller(app, "").await;
        let url = &controller.url;
        assert!(matches!(
            controller.poll_turn_start(&format!("{url}/refused")).await,
            Ok(TurnStart::VmDiskRefused)
        ));
        assert!(
            controller
                .poll_turn_start(&format!("{url}/unknown"))
                .await
                .is_err()
        );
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
        let (controller, server) =
            serve_controller(app, &format!("/runs/{}", crate::config::id())).await;
        let turn = crate::config::id();
        let run = controller.run_turn(&turn, None);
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

    async fn scripted_controller(
        replies: &'static [(&str, &str)],
    ) -> (Controller, tokio::task::JoinHandle<()>) {
        use tokio::io::AsyncBufReadExt;

        let (listener, address) = crate::common::bind().await;
        let server = tokio::spawn(async move {
            for &(method, response) in replies {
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
                let reply = format!(
                    "HTTP/1.1 {}",
                    response.replacen("\r\n", "\r\nConnection: close\r\n", 1)
                );
                socket.write_all(reply.as_bytes()).await.unwrap();
                socket.shutdown().await.unwrap();
            }
        });
        let controller = Controller {
            http: reqwest::Client::new(),
            url: format!("http://{address}/runs/{}", crate::config::id()),
            token: "fixture".into(),
        };
        (controller, server)
    }

    #[tokio::test]
    async fn provider_turn_start_truncated_response_is_a_controller_interruption() {
        let (controller, server) = scripted_controller(&[
            ("POST ", "200 OK\r\nContent-Length: 0\r\n\r\n"),
            ("GET ", "200 OK\r\nContent-Length: 12\r\n\r\n{\"offset\":"),
        ])
        .await;

        let error = controller
            .run_turn(&crate::config::id(), None)
            .await
            .unwrap_err();
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();

        assert!(error.is_unavailable(), "{error:?}");
        assert_eq!(
            error.message,
            "Provider turn start response body was interrupted."
        );
    }

    #[tokio::test]
    async fn a_lost_start_response_does_not_repeat_admission_or_lose_the_refusal() {
        let (controller, server) = scripted_controller(&[
            ("POST ", "200 OK\r\nContent-Length: 0\r\n\r\n"),
            ("GET ", "409 Conflict\r\nContent-Length: 40\r\n\r\n{"),
            (
                "GET ",
                concat!(
                    "409 Conflict\r\nContent-Length: 40\r\n\r\n",
                    "{\"code\":\"antigravity_turn_not_admitted\"}"
                ),
            ),
        ])
        .await;
        assert_eq!(
            controller
                .run_turn(&crate::config::id(), None)
                .await
                .unwrap(),
            STOPPED
        );
        server.await.unwrap();
    }

    #[tokio::test]
    async fn a_refused_turn_start_reports_the_controller_reason_without_its_credential() {
        use axum::{Router, routing::get};

        for (status, body, expected) in [
            (
                StatusCode::CONFLICT,
                r#"{"code":"native_recovery_admission_refused","error":"Native workload startup was not confirmed."}"#,
                "Provider turn did not start (HTTP 409 Conflict). Native workload startup was not confirmed.",
            ),
            (
                StatusCode::REQUEST_TIMEOUT,
                r#"{"error":"Execution environment did not connect."}"#,
                "Provider turn did not start (HTTP 408 Request Timeout). Execution environment did not connect.",
            ),
            (
                StatusCode::CONFLICT,
                r#"{"error":"Refused fixture."}"#,
                "Provider turn did not start (HTTP 409 Conflict). Refused [redacted].",
            ),
            (
                StatusCode::CONFLICT,
                "",
                "Provider turn did not start (HTTP 409 Conflict).",
            ),
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "<html>proxy</html>",
                "Provider turn did not start (HTTP 500 Internal Server Error).",
            ),
        ] {
            let app = Router::new().route(
                "/runs/{attempt}/turn/{turn}/start",
                get(move || async move { (status, body) }),
            );
            let (controller, server) =
                serve_controller(app, &format!("/runs/{}", crate::config::id())).await;
            assert_eq!(controller.token, "fixture");
            let error = controller
                .observe_turn_within(&crate::config::id(), None)
                .await
                .unwrap_err();
            server.abort();
            assert!(error.is_unavailable(), "{error:?}");
            assert_eq!(error.message, expected);
        }
    }

    #[tokio::test]
    async fn native_preparation_deadline_follows_only_advancing_work_and_stays_bounded() {
        use axum::{Json, Router, response::IntoResponse, routing::get};
        use std::sync::{Arc, atomic::AtomicU64};

        for (advancing, pressure, ready_after, provider_at, event_age, succeeds) in [
            (false, false, 11, None, None, false),
            (false, true, 11, None, None, true),
            (false, true, 17, None, None, false),
            (true, false, 11, None, None, true),
            (true, true, 26, None, None, false),
            // Authenticated readiness after 160 seconds leaves a separate
            // provider allowance. Repeated polls cannot extend that allowance.
            (false, false, 12, Some(8), Some(80_000), true),
            // Same delayed cursor publication, different actual start times.
            (false, false, 17, Some(8), Some(40_000), true),
            (false, false, 17, Some(8), Some(181_000), false),
            (false, false, 20, Some(8), Some(40_000), false),
        ] {
            let attempt = crate::config::id();
            let turn = crate::config::id();
            let receipt = json!({
                "attemptId": attempt,
                "generation": "fixture",
                "turnId": turn,
                "code": 0,
                "logStart": 0,
                "logEnd": 0,
            });
            let observed = Arc::new(AtomicU64::new(0));
            let app = Router::new()
                .route(
                    "/runs/{attempt}/turn/{turn}/start",
                    get(move || {
                        let poll = observed.fetch_add(1, Ordering::Relaxed);
                        async move {
                            if poll >= ready_after {
                                return Json(json!({
                                    "offset": 0,
                                    "nativeProviderElapsedMs": event_age,
                                }))
                                .into_response();
                            }
                            // One real controller long poll, accelerated on this test runtime.
                            tokio::time::pause();
                            tokio::time::advance(Duration::from_secs(20)).await;
                            tokio::time::resume();
                            let age = provider_at
                                .and_then(|at| (poll + 1).checked_sub(at))
                                .map(|polls| polls * 20_000);
                            let pending = json!({
                                "pending": true,
                                "nativeProviderElapsedMs": age,
                                "nativePreparationProgress": if advancing { poll + 1 } else { 1 },
                                "nativePreparationPressure": pressure,
                            });
                            (StatusCode::ACCEPTED, Json(pending)).into_response()
                        }
                    }),
                )
                .route(
                    "/runs/{attempt}/turn/{turn}",
                    get(move || async move { Json(receipt) }),
                )
                .route(
                    "/runs/{attempt}/logs",
                    get(|| async {
                        axum::body::Body::from_stream(futures_util::stream::pending::<
                            std::io::Result<Vec<u8>>,
                        >())
                    }),
                );
            let (controller, server) = serve_controller(app, &format!("/runs/{attempt}")).await;
            let result = controller.observe_turn(&turn).await;
            server.abort();
            if succeeds {
                assert_eq!(result.unwrap(), 0);
            } else {
                assert!(result.unwrap_err().message.contains("preparation deadline"));
            }
        }
    }

    /// What a controller answers about a recovered start, 20 seconds apart.
    #[derive(Clone, Copy, Debug)]
    enum RecoveryPoll {
        /// Work completed so far.
        Preparing(u64),
        /// The environment is connected and waits for storage.
        Connected,
        Unavailable,
        Gone,
        Started,
    }

    type Script = fn(u64) -> RecoveryPoll;

    async fn observe_recovery(
        cutoff: Duration,
        poll: impl Fn(u64) -> RecoveryPoll + Clone + Send + Sync + 'static,
    ) -> (Result<i32>, Duration) {
        use axum::{Json, Router, response::IntoResponse, routing::get};
        use std::sync::{Arc, atomic::AtomicU64};

        let (attempt, turn) = (crate::config::id(), crate::config::id());
        let receipt = json!({
            "attemptId": attempt,
            "generation": "fixture",
            "turnId": turn,
            "code": 0,
            "logStart": 0,
            "logEnd": 0,
        });
        let polls = Arc::new(AtomicU64::new(0));
        let app = Router::new()
            .route(
                "/runs/{attempt}/turn/{turn}/start",
                get(move || {
                    let index = polls.fetch_add(1, Ordering::Relaxed);
                    let answer = poll(index);
                    async move {
                        // One real controller long poll, accelerated on this test runtime.
                        tokio::time::pause();
                        tokio::time::advance(Duration::from_secs(20)).await;
                        tokio::time::resume();
                        let pending =
                            |body: Value| (StatusCode::ACCEPTED, Json(body)).into_response();
                        match answer {
                            RecoveryPoll::Preparing(progress) => pending(json!({
                                "pending": true,
                                "nativePreparationProgress": progress,
                                "nativePreparationPressure": true,
                            })),
                            RecoveryPoll::Connected => pending(json!({
                                "pending": true,
                                "nativeProviderElapsedMs": (index + 1) * 20_000,
                            })),
                            RecoveryPoll::Unavailable => {
                                StatusCode::SERVICE_UNAVAILABLE.into_response()
                            }
                            RecoveryPoll::Gone => {
                                crate::background_jobs::controller::turn_receipt_unavailable(
                                    "Execution environment is not active.",
                                )
                                .into_response()
                            }
                            RecoveryPoll::Started => Json(json!({ "offset": 0 })).into_response(),
                        }
                    }
                }),
            )
            .route(
                "/runs/{attempt}/turn/{turn}",
                get(move || async move { Json(receipt) }),
            )
            .route(
                "/runs/{attempt}/logs",
                get(|| async {
                    axum::body::Body::from_stream(futures_util::stream::pending::<
                        std::io::Result<Vec<u8>>,
                    >())
                }),
            );
        let (controller, server) = serve_controller(app, &format!("/runs/{attempt}")).await;
        let started = Instant::now();
        let result = controller.observe_turn_within(&turn, Some(cutoff)).await;
        server.abort();
        (result, started.elapsed())
    }

    #[tokio::test]
    async fn a_recovered_start_that_cannot_happen_ends_long_before_its_cutoff() {
        use RecoveryPoll::{Connected, Gone, Preparing, Unavailable};

        // The cutoff is the end of the original environment. The latest ends, in
        // seconds, leave a loaded host time to answer.
        let cutoff = Duration::from_secs(10 * 3600);
        let cases: [(Script, &str, u64); 6] = [
            (|_| Gone, TURN_ENVIRONMENT_GONE, 120),
            (
                |poll| if poll < 30 { Connected } else { Gone },
                TURN_ENVIRONMENT_GONE,
                720,
            ),
            // A lost node in between proves nothing about the environment.
            (
                |poll| if poll % 2 == 0 { Gone } else { Unavailable },
                TURN_START_IDLE,
                600,
            ),
            (|_| Preparing(7), TURN_START_IDLE, 600),
            (|_| Unavailable, TURN_START_IDLE, 600),
            (
                |poll| Preparing(poll.min(30)),
                TURN_START_IDLE,
                30 * 20 + 600,
            ),
        ];
        for (index, (script, reason, latest)) in cases.into_iter().enumerate() {
            let (result, elapsed) = observe_recovery(cutoff, script).await;
            assert_eq!(result.unwrap_err().message, reason, "case {index}");
            assert!(elapsed.as_secs() <= latest, "case {index}: {elapsed:?}");
        }
    }

    #[tokio::test]
    async fn a_recovered_start_keeps_its_cutoff_while_it_can_still_happen() {
        use RecoveryPoll::{Connected, Gone, Preparing, Started, Unavailable};

        let scripts: [Script; 4] = [
            // Twenty minutes of copying, then of waiting for storage.
            |poll| if poll < 60 { Preparing(poll) } else { Started },
            |poll| if poll < 60 { Connected } else { Started },
            // One step that lasts seven minutes.
            |poll| if poll < 21 { Preparing(7) } else { Started },
            // A short outage, and a receipt published just after the environment left.
            |poll| match poll {
                0..10 => Unavailable,
                10 => Gone,
                _ => Started,
            },
        ];
        for (index, script) in scripts.into_iter().enumerate() {
            let (result, _) = observe_recovery(Duration::from_secs(3600), script).await;
            assert_eq!(result.unwrap(), 0, "case {index}");
        }

        // Neither progress nor a storage wait can move the original cutoff.
        for script in [Preparing as fn(u64) -> RecoveryPoll, |_| Connected] {
            let (result, elapsed) = observe_recovery(Duration::from_secs(900), script).await;
            assert_eq!(result.unwrap_err().message, TURN_START_DEADLINE);
            assert!((900..=940).contains(&elapsed.as_secs()), "{elapsed:?}");
        }
    }

    #[tokio::test]
    async fn provider_turn_can_start_after_a_slow_filesystem_preparation() {
        use axum::{Json, Router, body::Body, response::IntoResponse, routing::get, routing::post};

        let attempt = crate::config::id();
        let turn = crate::config::id();
        let prepared_at = tokio::time::Instant::now() + Duration::from_secs(35);
        let environment_at = prepared_at - Duration::from_secs(2);
        let receipt = json!({
            "attemptId": attempt,
            "generation": "fixture",
            "turnId": turn,
            "code": 0,
            "logStart": 0,
            "logEnd": 0,
        });
        let app = Router::new()
            .route("/runs/{attempt}", post(|| async { StatusCode::OK }))
            .route(
                "/runs/{attempt}/turn/{turn}/start",
                get(move || async move {
                    let now = tokio::time::Instant::now();
                    if now < environment_at {
                        return StatusCode::SERVICE_UNAVAILABLE.into_response();
                    }
                    if now < prepared_at {
                        return (StatusCode::ACCEPTED, Json(json!({"pending": true})))
                            .into_response();
                    }
                    Json(json!({"offset": 0})).into_response()
                }),
            )
            .route(
                "/runs/{attempt}/turn/{turn}",
                get(move || async move { Json(receipt) }),
            )
            .route(
                "/runs/{attempt}/logs",
                get(|| async {
                    Body::from_stream(futures_util::stream::pending::<
                        std::result::Result<Vec<u8>, std::io::Error>,
                    >())
                }),
            );
        let (controller, server) = serve_controller(app, &format!("/runs/{attempt}")).await;
        let result = controller.run_turn(&turn, None).await;
        server.abort();

        assert_eq!(result.unwrap(), 0);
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
        let result =
            tokio::time::timeout(Duration::from_secs(5), controller.run_turn(&turn, None)).await;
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
        let (controller, server) = serve_controller(app, "").await;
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
        let (controller, server) = serve_controller(app, "").await;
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
        let (controller, server) = serve_controller(app, "").await;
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
        let (controller, server) = serve_controller(app, "").await;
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
        let (controller, server) =
            serve_controller(app, &format!("/runs/{}", crate::config::id())).await;
        let turn = crate::config::id();
        let result =
            tokio::time::timeout(Duration::from_secs(5), controller.run_turn(&turn, None)).await;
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
        let (controller, server) = serve_controller(app, "").await;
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
        let (controller, server) = serve_controller(app, "").await;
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
