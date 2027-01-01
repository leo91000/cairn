//! Trusted per-attempt turn observations, separate from physical retirement.
use super::{
    channel::{Channel, StoragePaused},
    protocol::{Event, Request},
};
use crate::error::{Error, Result};
use crate::platform::libc;
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::Path, sync::Arc, time::Duration};
use tokio::sync::{Mutex, Notify};
use tokio::time::Instant;

#[derive(Clone, Copy)]
pub(crate) struct NativeResumeAdmission {
    pub deadline: u64,
    pub startup_space: super::protocol::NativeStartupSpace,
}

pub(crate) const TURN_RECEIPT_TERMINAL: &str = "environment_turn_receipt_terminal";
pub(crate) const ANTIGRAVITY_TURN_NOT_ADMITTED: &str = "antigravity_turn_not_admitted";
pub(crate) const UNSTARTED_TURN_FILE: &str = "unstarted-turn";
pub(crate) const STOPPED_TURN_RECEIPT_FILE: &str = "stopped-turn-receipt";
pub(crate) const NATIVE_RECOVERY_REFUSAL_FILE: &str = "native-recovery-refusal";

pub(crate) const NATIVE_NO_START: &str =
    "The native continuation stopped before sending input to the agent.";

pub(crate) fn turn_receipt_unavailable(message: impl Into<String>) -> Error {
    Error::coded(503, TURN_RECEIPT_TERMINAL, message)
}

fn turn_not_admitted() -> Error {
    Error::coded(
        409,
        ANTIGRAVITY_TURN_NOT_ADMITTED,
        "Antigravity was stopped before the controller admitted its turn.",
    )
}

pub(crate) fn stop_turn_query(query: Option<&str>) -> Result<Option<&str>> {
    let turn = query.and_then(|query| query.strip_prefix("turn="));
    if let Some(turn) = turn {
        crate::validation::uuid(turn)?;
    }
    Ok(turn)
}

pub(crate) async fn record_unregistered_turn(
    path: &Path,
    plan: &serde_json::Value,
    expected: Option<&str>,
) {
    if matches!(
        plan["chat"]["provider"].as_str(),
        Some("antigravity" | "acp")
    ) && let Some(turn) = plan["turnId"]
        .as_str()
        .filter(|turn| crate::validation::uuid(turn).is_ok())
        && expected.is_none_or(|expected| expected == turn)
    {
        record_unstarted_turn(path, turn).await;
    }
}

async fn record_unstarted_turn(path: &Path, turn: &str) {
    write_stop_record(path, turn.as_bytes()).await;
}

async fn write_stop_record(path: &Path, bytes: &[u8]) {
    let _ = tokio::time::timeout(
        Duration::from_secs(1),
        crate::skills::atomic_write(path, bytes),
    )
    .await;
}

pub(crate) async fn check_unstarted_turn(path: &Path, turn: &str) -> Result<()> {
    if read_stop_record(path, 36).await.as_deref() == Some(turn.as_bytes()) {
        return Err(turn_not_admitted());
    }
    Ok(())
}

async fn read_stop_record(path: &Path, limit: usize) -> Option<Vec<u8>> {
    let file = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .await
        .ok()?;
    if !file.metadata().await.ok()?.is_file() {
        return None;
    }
    crate::process::read_bounded(file, limit).await.ok()
}

/// The manager reads a refusal through a 4 KiB limit, and JSON can escape one
/// character into six bytes. A longer reason would hide the proof it describes.
const MAX_NO_START_REASON_CHARS: usize = 512;

/// The cause a refusal gives, as a sentence a conversation can show. A node that
/// knows nothing more than the refusal itself gives none.
pub(crate) fn shown_no_start_reason(message: &str) -> Option<String> {
    let message = message.trim();
    if message.is_empty() || message == NATIVE_NO_START {
        return None;
    }
    let mut reason = crate::run_output::redact(message, &[]);
    if !reason.ends_with(['.', '!', '?']) {
        reason.push('.');
    }
    Some(reason)
}

const MAX_NATIVE_REFUSALS: usize = 4096;
const MAX_NATIVE_REFUSAL_BYTES: usize = 4 * 1024 * 1024;

type NativeRefusals = HashMap<String, super::protocol::NativeRecoveryRefusal>;

async fn read_native_refusals(path: &Path) -> Result<NativeRefusals> {
    let file = match tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .await
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(HashMap::new()),
        Err(error) => return Err(error.into()),
    };
    if !file.metadata().await?.is_file() {
        return Err(Error::unavailable(
            "Native refusal ledger is not a regular file.",
        ));
    }
    let bytes = crate::process::read_bounded(file, MAX_NATIVE_REFUSAL_BYTES).await?;
    Ok(serde_json::from_slice(&bytes)?)
}

// The caller holds the per-attempt refusal ledger lock. A retry proof stays
// sealed after subsequent polls choose other turn IDs.
pub(crate) async fn record_native_recovery_refusal(
    path: &Path,
    attempt: &str,
    turn: &str,
    message: &str,
    capacity: bool,
) -> Result<()> {
    let mut refusals = read_native_refusals(path).await?;
    if let Some(recorded) = refusals.get(turn) {
        if recorded.attempt_id != attempt || recorded.turn_id != turn {
            return Err(Error::unavailable(
                "Native refusal ledger contains a mismatched turn.",
            ));
        }
        if recorded.capacity || !capacity {
            return Ok(());
        }
    } else if refusals.len() >= MAX_NATIVE_REFUSALS {
        return Err(Error::unavailable(
            "Native refusal ledger reached its limit.",
        ));
    }
    refusals.insert(
        turn.into(),
        super::protocol::NativeRecoveryRefusal {
            attempt_id: attempt.into(),
            turn_id: turn.into(),
            message: message.into(),
            capacity,
        },
    );
    let bytes = serde_json::to_vec(&refusals)?;
    if bytes.len() > MAX_NATIVE_REFUSAL_BYTES {
        return Err(Error::unavailable(
            "Native refusal ledger exceeded its size limit.",
        ));
    }
    crate::native::atomic_write(path, &bytes).await
}

pub(crate) async fn native_recovery_refusal(
    path: &Path,
    attempt: &str,
    turn: &str,
) -> Result<Option<super::protocol::NativeRecoveryRefusal>> {
    let mut refusals = read_native_refusals(path).await?;
    let refusal = refusals.remove(turn);
    if refusal
        .as_ref()
        .is_some_and(|entry| entry.attempt_id != attempt || entry.turn_id != turn)
    {
        return Err(Error::unavailable(
            "Native refusal ledger contains a mismatched turn.",
        ));
    }
    Ok(refusal)
}

pub(crate) async fn stopped_turn_receipt(
    path: &Path,
    attempt: &str,
    turn: &str,
) -> Option<TurnReceipt> {
    let bytes = read_stop_record(path, 1024).await?;
    let receipt: TurnReceipt = serde_json::from_slice(&bytes).ok()?;
    (receipt.attempt_id == attempt
        && receipt.turn_id == turn
        && receipt.log_end >= receipt.log_start)
        .then_some(receipt)
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TurnReceipt {
    pub attempt_id: String,
    pub generation: String,
    pub turn_id: String,
    pub code: i32,
    pub log_start: u64,
    pub log_end: u64,
}

#[derive(Clone, Copy, PartialEq)]
enum StartWait {
    Offset,
    NativeReadiness,
    NativeCursor,
}

enum StoppedTurn {
    Unstarted(String),
    Finished(TurnReceipt),
}

#[derive(Default, Clone)]
pub struct Control {
    pub(crate) unstopped_uid: Arc<std::sync::OnceLock<u32>>,
    state: Arc<Mutex<State>>,
    changed: Arc<Notify>,
    transition: Arc<Mutex<()>>,
    file_refresh: Arc<Mutex<()>>,
}

#[derive(Default)]
struct State {
    channel: Option<Channel>,
    guest_socket: Option<std::path::PathBuf>,
    generation: Option<String>,
    turns: HashMap<String, TurnReceipt>,
    starts: HashMap<String, (u64, Option<Duration>)>,
    native_ready: Option<(String, Instant)>,
    failure: Option<Error>,
    stopping: bool,
    cancellation_requested: bool,
    preparing_turn: Option<String>,
    requested_turn: Option<String>,
    stopped_before_admission: Option<String>,
    canonical_plan: Option<serde_json::Value>,
    native_bindings: Vec<NativeBinding>,
}

/// Windows has no bind mounts. The workload reads a copy in its own home, and a
/// refresh writes the new content of the runtime file into that copy.
#[cfg(windows)]
#[derive(Clone)]
struct NativeBinding {
    source: std::path::PathBuf,
    target: std::path::PathBuf,
}

#[cfg(windows)]
impl NativeBinding {
    fn refresh(&self) -> std::io::Result<()> {
        use crate::platform::os::unix::fs::OpenOptionsExt;
        use std::io::{Read, Write};

        let source = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&self.source)?;
        if !source.metadata()?.is_file() {
            return Err(std::io::Error::other(
                "Runtime source is not a regular file.",
            ));
        }
        let mut bytes = Vec::new();
        source.take(2_000_001).read_to_end(&mut bytes)?;
        if bytes.len() > 2_000_000 {
            return Err(std::io::Error::other("Runtime source exceeds its limit."));
        }
        // The workload can delete its copy, or put a link in its place.
        if std::fs::symlink_metadata(&self.target)
            .is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            std::fs::remove_file(&self.target).or_else(|_| std::fs::remove_dir(&self.target))?;
        }
        if let Some(parent) = self.target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut target = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&self.target)?;
        if !target.metadata()?.is_file() {
            return Err(std::io::Error::other("Runtime copy was replaced."));
        }
        target.set_len(0)?;
        target.write_all(&bytes)
    }
}

#[cfg(unix)]
#[derive(Clone)]
struct NativeBinding {
    parent: Arc<std::fs::File>,
    name: std::ffi::CString,
    file: Arc<std::fs::File>,
}

#[cfg(unix)]
impl NativeBinding {
    fn refresh(&self) -> std::io::Result<()> {
        use crate::platform::os::{
            fd::{AsRawFd, FromRawFd},
            unix::fs::FileExt,
        };
        use std::io::Read;
        // Pin the source parent before the workload starts. Never follow a
        // replaced parent, symlink, FIFO or device while renewing credentials.
        let fd = unsafe {
            libc::openat(
                self.parent.as_raw_fd(),
                self.name.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let source = unsafe { std::fs::File::from_raw_fd(fd) };
        if !source.metadata()?.is_file() {
            return Err(std::io::Error::other(
                "Runtime source is not a regular file.",
            ));
        }
        let mut bytes = Vec::new();
        source.take(2_000_001).read_to_end(&mut bytes)?;
        if bytes.len() > 2_000_000 {
            return Err(std::io::Error::other("Runtime source exceeds its limit."));
        }
        self.file.write_all_at(&bytes, 0)?;
        self.file.set_len(bytes.len() as u64)
    }
}

impl Control {
    pub(crate) fn for_plan(plan: serde_json::Value) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                canonical_plan: Some(plan),
                ..Default::default()
            })),
            ..Self::default()
        }
    }

    pub async fn attach(&self, channel: Channel, generation: String) -> Result<()> {
        let mut state = self.state.lock().await;
        if state.channel.is_some() || state.guest_socket.is_some() || state.failure.is_some() {
            return Err(Error::conflict("Environment channel already attached."));
        }
        state.native_ready = state
            .canonical_plan
            .as_ref()
            .and_then(|plan| plan["turnId"].as_str())
            .map(|turn| (turn.to_owned(), Instant::now()));
        state.channel = Some(channel);
        state.generation = Some(generation);
        self.changed.notify_waiters();
        Ok(())
    }

    pub async fn attach_guest(&self, socket: std::path::PathBuf, generation: String) -> Result<()> {
        let mut state = self.state.lock().await;
        if state.channel.is_some() || state.guest_socket.is_some() || state.failure.is_some() {
            return Err(Error::conflict("Environment already attached."));
        }
        state.guest_socket = Some(socket);
        state.generation = Some(generation);
        Ok(())
    }

    #[cfg(windows)]
    pub(crate) async fn bind_native_files(
        &self,
        bindings: &[crate::native::layout::Binding],
    ) -> Result<()> {
        let files = bindings
            .iter()
            .filter(|binding| binding.read_only && binding.source.is_file())
            .map(|binding| NativeBinding {
                source: binding.source.clone(),
                target: binding.target.clone(),
            })
            .collect();
        self.state.lock().await.native_bindings = files;
        Ok(())
    }

    #[cfg(unix)]
    pub(crate) async fn bind_native_files(
        &self,
        bindings: &[crate::native::layout::Binding],
    ) -> Result<()> {
        use crate::platform::os::unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
        };
        let mut files = Vec::new();
        for binding in bindings {
            if !binding.read_only || !binding.source.is_file() {
                continue;
            }
            let file = std::fs::OpenOptions::new()
                .write(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(&binding.source)?;
            if !file.metadata()?.is_file() || file.metadata()?.nlink() != 1 {
                return Err(Error::forbidden(
                    "Native runtime binding is not a private regular file.",
                ));
            }
            let parent = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(
                    binding
                        .source
                        .parent()
                        .ok_or_else(|| Error::bad("Missing runtime parent."))?,
                )?;
            let name = std::ffi::CString::new(
                binding
                    .source
                    .file_name()
                    .ok_or_else(|| Error::bad("Missing runtime filename."))?
                    .as_bytes(),
            )
            .map_err(Error::internal)?;
            files.push(NativeBinding {
                parent: Arc::new(parent),
                name,
                file: Arc::new(file),
            });
        }
        self.state.lock().await.native_bindings = files;
        Ok(())
    }

    pub async fn canonical_plan(&self, plan: serde_json::Value) {
        self.state.lock().await.canonical_plan = Some(plan);
    }

    /// Why the environment ended before its turn reached the agent: the error its
    /// own connection recorded, or else what stopped its preparation. Closing a
    /// failed connection can itself fail, which must not replace the first error.
    pub(crate) async fn no_start_reason(&self, failure: Option<&Error>) -> String {
        let state = self.state.lock().await;
        let Some(error) = state.failure.as_ref().or(failure) else {
            return NATIVE_NO_START.into();
        };
        let detail = crate::nodes::disk_capacity::preparation_detail(
            &error.message,
            error.disk_shortfall_bytes,
        );
        // Redact first, so the cut cannot expose part of a secret.
        crate::run_output::redact(&detail, &[])
            .chars()
            .take(MAX_NO_START_REASON_CHARS)
            .collect()
    }

    pub(crate) async fn seal_native_admission(&self, expected: Option<&str>) -> bool {
        let mut state = self.state.lock().await;
        state.stopping = true;
        self.changed.notify_waiters();
        expected.is_some_and(|turn| {
            state.requested_turn.as_deref() != Some(turn) && !state.starts.contains_key(turn)
        })
    }

    /// Stop needs the sealed turn receipt before its cancellation deadline.
    /// A best-effort observation may finish later in the controller's drain.
    pub(crate) async fn before_native_stop(
        &self,
        check: impl Future<Output = Result<()>>,
    ) -> Result<()> {
        tokio::pin!(check);
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if self.state.lock().await.stopping {
                return Ok(());
            }
            tokio::select! {
                () = changed => {}
                result = &mut check => return result,
            }
        }
    }

    pub(crate) async fn native_turn_was_forwarded(&self, turn: &str) -> bool {
        let state = self.state.lock().await;
        state.requested_turn.as_deref() == Some(turn) || state.starts.contains_key(turn)
    }

    pub(crate) async fn drain_antigravity_stop_to(
        &self,
        unstarted: &Path,
        finished: &Path,
        expected: Option<&str>,
    ) {
        match self.drain_antigravity_stop(expected).await {
            Some(StoppedTurn::Unstarted(turn)) => record_unstarted_turn(unstarted, &turn).await,
            Some(StoppedTurn::Finished(receipt)) => {
                if let Ok(bytes) = serde_json::to_vec(&receipt) {
                    write_stop_record(finished, &bytes).await;
                }
            }
            None => {}
        }
    }

    /// Keep the controller's output reader alive until it has sealed the
    /// stopped Antigravity turn's log range. Hard retirement still follows.
    async fn drain_antigravity_stop(&self, expected: Option<&str>) -> Option<StoppedTurn> {
        let turn = {
            let mut state = self.state.lock().await;
            if !state.canonical_plan.as_ref().is_some_and(|plan| {
                matches!(
                    plan["chat"]["provider"].as_str(),
                    Some("antigravity" | "acp")
                )
            }) {
                return None;
            }
            state.stopping = true;
            self.changed.notify_waiters();
            let unstarted = if let Some(turn) = expected {
                // A retained request can still be in transit when this Stop
                // arrives. The dispatch gate is sealed for its exact UUID.
                (state.requested_turn.as_deref() != Some(turn) && !state.starts.contains_key(turn))
                    .then(|| turn.to_owned())
            } else {
                state
                    .preparing_turn
                    .as_ref()
                    .filter(|turn| state.requested_turn.as_ref() != Some(*turn))
                    .or(state.stopped_before_admission.as_ref())
                    .cloned()
                    .or_else(|| {
                        if state.requested_turn.is_none() && state.starts.is_empty() {
                            state
                                .canonical_plan
                                .as_ref()?
                                .get("turnId")?
                                .as_str()
                                .map(str::to_owned)
                        } else {
                            None
                        }
                    })
            };
            if let Some(turn) = unstarted {
                state.stopped_before_admission = Some(turn.clone());
                self.changed.notify_waiters();
                return Some(StoppedTurn::Unstarted(turn));
            }
            if let Some(receipt) = expected
                .or(state.requested_turn.as_deref())
                .and_then(|turn| state.turns.get(turn))
            {
                return Some(StoppedTurn::Finished(receipt.clone()));
            }
            expected.map(str::to_owned).or_else(|| {
                state
                    .starts
                    .keys()
                    .find(|turn| !state.turns.contains_key(*turn))
                    .or_else(|| {
                        state
                            .requested_turn
                            .as_ref()
                            .filter(|turn| !state.turns.contains_key(*turn))
                    })
                    .cloned()
            })
        };
        let turn = turn?;

        tokio::time::timeout(Duration::from_millis(1500), async {
            self.start_offset(&turn).await?;
            let send_cancel = {
                let mut state = self.state.lock().await;
                !std::mem::replace(&mut state.cancellation_requested, true)
            };
            let receipt = self.wait(&turn);
            if send_cancel {
                tokio::pin!(receipt);
                tokio::select! {
                    result = &mut receipt => result,
                    _ = self.request(Request::CancelTurn {
                        request_id: format!("stop-{turn}"),
                        turn_id: turn.clone(),
                    }) => receipt.await,
                }
            } else {
                // Concurrent Stops share the sealed log boundary.
                receipt.await
            }
        })
        .await
        .ok()?
        .ok()
        .map(StoppedTurn::Finished)
    }

    pub async fn request(&self, request: Request) -> Result<Event> {
        if let Request::PauseTurn { turn_id, .. } = &request {
            // The matching ResumeTurn can still be preparing files or
            // awaiting admission. Never pause the preceding provider.
            tokio::time::timeout(Duration::from_secs(5), self.start_offset(turn_id))
                .await
                .map_err(|_| Error::unavailable("Native turn start was not observed."))??;
        }
        self.request_with_storage_gate(request, None, std::future::ready(Ok(None)))
            .await
    }

    pub(crate) async fn resume_with_storage_gate(
        &self,
        request: Request,
        storage_paused: StoragePaused<'_>,
        verify_storage: impl Future<Output = Result<Option<NativeResumeAdmission>>> + Send,
    ) -> Result<Event> {
        self.request_with_storage_gate(request, Some(storage_paused), verify_storage)
            .await
    }

    async fn request_with_storage_gate(
        &self,
        mut request: Request,
        storage_paused: Option<StoragePaused<'_>>,
        verify_storage: impl Future<Output = Result<Option<NativeResumeAdmission>>> + Send,
    ) -> Result<Event> {
        let _transition = if matches!(request, Request::ResumeTurn { .. } | Request::Close { .. }) {
            Some(self.transition.lock().await)
        } else {
            None
        };
        let (channel, guest_socket, native_bindings, first_turn) = {
            let mut state = self.state.lock().await;
            if let Some(error) = &state.failure {
                return Err(error.clone());
            }
            if state.stopping
                && matches!(
                    request,
                    Request::ResumeTurn { .. } | Request::StartJob { .. }
                )
            {
                return Err(Error::conflict("The execution environment is stopping."));
            }
            if let Request::ResumeTurn { plan, turn_id, .. } = &mut request {
                if state
                    .starts
                    .keys()
                    .any(|turn| !state.turns.contains_key(turn))
                {
                    return Err(Error::conflict(
                        "The current provider turn is still active.",
                    ));
                }
                if let Some(canonical) = &state.canonical_plan {
                    if plan["id"] != canonical["id"] || plan["runId"] != canonical["runId"] {
                        return Err(Error::forbidden(
                            "Continuation belongs to another environment.",
                        ));
                    }
                    let mut updated = canonical.clone();
                    let mut chat = plan["chat"].clone();
                    if let Some(directory) = canonical["chat"].get("claudeCredentialsDirectory") {
                        chat["claudeCredentialsDirectory"] = directory.clone();
                    }
                    updated["chat"] = chat;
                    updated["mcpEnv"] = plan["mcpEnv"].clone();
                    // Cache consent can change between turns. Keep the node's
                    // canonical backend and privileges for the eligibility check.
                    updated["buildCache"] = plan["buildCache"].clone();
                    if storage_paused.is_some() {
                        updated["turnId"] = turn_id.clone().into();
                        updated["resumeBeforeBootMs"] = plan["resumeBeforeBootMs"].clone();
                        updated["nativeResumeQuotaRequired"] =
                            plan["nativeResumeQuotaRequired"].clone();
                    }
                    if let Some(origin) =
                        canonical["mcpEnv"][crate::plugins::cli::ORIGIN_ENV].as_str()
                    {
                        crate::microvm::mcp::replace_chat_origin(&mut updated["chat"], origin);
                        updated["mcpEnv"][crate::plugins::cli::ORIGIN_ENV] = origin.into();
                    }
                    *plan = updated;
                }
                if state.channel.is_some() || state.guest_socket.is_some() {
                    state.preparing_turn = Some(turn_id.clone());
                }
            }
            (
                state.channel.clone(),
                state.guest_socket.clone(),
                state.native_bindings.clone(),
                state.starts.is_empty(),
            )
        };
        if let Some(channel) = channel {
            if !first_turn && matches!(request, Request::ResumeTurn { .. }) {
                // Bind mounts keep an inode, not its path. Refresh through the
                // controller-owned handle after the previous provider stopped.
                // Source replacements therefore cannot redirect the write.
                let ownership = self.file_refresh.clone().lock_owned().await;
                let refresh = tokio::task::spawn_blocking(move || {
                    let _ownership = ownership;
                    for binding in native_bindings {
                        binding.refresh()?;
                    }
                    Ok::<_, std::io::Error>(())
                })
                .await;
                if !matches!(refresh, Ok(Ok(()))) {
                    self.fail(
                        "Native runtime file refresh failed; environment fencing required.".into(),
                    )
                    .await;
                    return Err(Error::unavailable("Native runtime file refresh failed."));
                }
            }
            let storage = verify_storage.await;
            let admission = storage.as_ref().ok().copied().flatten();
            let initial_deadline = self
                .mark_dispatch(&request, storage_paused, storage.map(|_| ()))
                .await?;
            if let (Some(verified), Request::ResumeTurn { plan, .. }) = (admission, &mut request) {
                plan["resumeBeforeBootMs"] = verified.deadline.into();
                plan["nativeStartupSpace"] = serde_json::to_value(verified.startup_space)?;
            }
            if let Some(storage_paused) = storage_paused {
                return channel
                    .resume_with_storage_pause(request, storage_paused)
                    .await;
            }
            if let Some(deadline) = initial_deadline {
                return channel.initial_turn(request, deadline).await;
            }
            // A native storage freeze can delay an observation. A late reply
            // to a read can be discarded by its ID without fencing the guest.
            if matches!(
                request,
                Request::JobStatus { .. } | Request::Activity { .. } | Request::LookupJob { .. }
            ) {
                return channel.observe(request).await;
            }
            return channel.request(request).await;
        }
        // Only Linux nodes run guests.
        #[cfg(windows)]
        let _ = (guest_socket, first_turn);
        #[cfg(unix)]
        if let Some(socket) = guest_socket {
            if !first_turn && matches!(request, Request::ResumeTurn { .. }) {
                let plan = self
                    .state
                    .lock()
                    .await
                    .canonical_plan
                    .clone()
                    .ok_or_else(|| Error::conflict("Missing environment plan."))?;
                crate::microvm::vm::refresh_imports(
                    &socket,
                    &crate::microvm::plan::Plan::new(plan),
                )
                .await?;
            }
            if let Request::ResumeTurn { plan, .. } = &mut request {
                // Host import paths and storage authority never cross into the guest.
                *plan = crate::microvm::plan::Plan::new(plan.clone()).for_guest();
            }
            self.mark_dispatch(&request, None, Ok(())).await?;
            let reply = crate::microvm::host::guest_request(
                &socket,
                &crate::microvm::protocol::GuestRequest::Environment { request },
            )
            .await
            .map_err(|error| {
                if error.code.as_deref() == Some(crate::microvm::wire::INVALID_WIRE_FRAME) {
                    super::protocol::invalid_control_frame()
                } else if error.is_internal() {
                    Error::coded(
                        502,
                        super::protocol::CONTROL_INTERRUPTED,
                        "Guest environment control I/O failed.",
                    )
                } else {
                    error
                }
            })?;
            let reply: crate::microvm::protocol::EnvironmentReply =
                serde_json::from_value(reply)
                    .map_err(|_| super::protocol::invalid_control_frame())?;
            return reply.into_event();
        }
        Err(Error::unavailable("Execution environment is not ready."))
    }

    async fn mark_dispatch(
        &self,
        request: &Request,
        storage_paused: Option<StoragePaused<'_>>,
        storage: Result<()>,
    ) -> Result<Option<Instant>> {
        if let Request::ResumeTurn { turn_id, .. } = request {
            let mut state = self.state.lock().await;
            if let Some(error) = &state.failure {
                return Err(error.clone());
            }
            if state.stopping {
                return Err(Error::conflict("The execution environment is stopping."));
            }
            if storage.is_ok() && storage_paused.is_some_and(|paused| paused()) {
                state.preparing_turn = None;
                return Err(super::protocol::resume_paused_by_storage());
            }
            if let Err(error) = storage {
                state.preparing_turn = None;
                return Err(error);
            }

            // The helper acknowledges the first turn only after preparing
            // the command. Check the original deadline while Stop can still
            // distinguish a proven refusal from an uncertain dispatch.
            let initial_deadline = state
                .native_ready
                .as_ref()
                .filter(|(id, _)| {
                    id == turn_id && state.starts.is_empty() && storage_paused.is_none()
                })
                .map(|(_, ready)| *ready + crate::runner::TURN_START_TIMEOUT);
            if initial_deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                state.preparing_turn = None;
                return Err(Error::timeout("Native provider startup deadline elapsed."));
            }

            // Both native and VM refreshes have finished. From here on a
            // lost acknowledgement leaves dispatch uncertain.
            if state.channel.is_some()
                && state
                    .native_ready
                    .as_ref()
                    .is_none_or(|(turn, _)| turn != turn_id)
            {
                state.native_ready = Some((turn_id.clone(), Instant::now()));
                self.changed.notify_waiters();
            }
            state.requested_turn = Some(turn_id.clone());
            state.preparing_turn = None;
            return Ok(initial_deadline);
        }
        Ok(None)
    }

    pub(crate) async fn has_open_turn(&self) -> bool {
        let state = self.state.lock().await;
        state.failure.is_none() && state.starts.keys().any(|id| !state.turns.contains_key(id))
    }

    pub async fn begin(&self, turn: &str, offset: u64) -> Result<()> {
        self.begin_observed(turn, offset, Instant::now()).await
    }

    pub(crate) async fn begin_observed(
        &self,
        turn: &str,
        offset: u64,
        observed: Instant,
    ) -> Result<()> {
        let mut state = self.state.lock().await;
        if state.failure.is_some() || state.generation.is_none() {
            return Err(Error::conflict("Environment is not active."));
        }
        if let Some((previous, _)) = state.starts.get(turn) {
            if *previous != offset {
                return Err(Error::conflict("Conflicting turn start."));
            }
            return Ok(());
        }
        if state.starts.len() >= 4096 {
            return Err(Error::too_many_requests("Environment turn limit reached."));
        }
        let elapsed = state
            .native_ready
            .as_ref()
            .filter(|(id, _)| id == turn)
            .map(|(_, ready)| observed.saturating_duration_since(*ready));
        state.starts.insert(turn.into(), (offset, elapsed));
        self.changed.notify_waiters();
        Ok(())
    }

    pub async fn finished(&self, attempt: &str, turn: &str, code: i32, log_end: u64) -> Result<()> {
        let mut state = self.state.lock().await;
        if state.failure.is_some() {
            return Err(Error::conflict(
                "Environment failed before turn completion.",
            ));
        }
        let generation = state
            .generation
            .clone()
            .ok_or_else(|| Error::conflict("Environment identity is missing."))?;
        let &(log_start, _) = state
            .starts
            .get(turn)
            .ok_or_else(|| Error::conflict("Turn completion without a start."))?;
        if log_end < log_start {
            return Err(Error::conflict("Invalid turn log boundary."));
        }
        let receipt = TurnReceipt {
            attempt_id: attempt.into(),
            generation,
            turn_id: turn.into(),
            code,
            log_start,
            log_end,
        };
        if let Some(previous) = state.turns.get(turn) {
            if previous.code != receipt.code || previous.log_end != receipt.log_end {
                return Err(Error::conflict("Conflicting turn completion."));
            }
            return Ok(());
        }
        state.turns.insert(turn.into(), receipt);
        self.changed.notify_waiters();
        Ok(())
    }

    pub(crate) async fn all_turns_succeeded(&self) -> bool {
        self.state
            .lock()
            .await
            .turns
            .values()
            .all(|receipt| receipt.code == 0)
    }

    pub(crate) async fn read_turn_receipt(&self, turn: &str) -> Result<Option<TurnReceipt>> {
        let state = self.state.lock().await;
        if let Some(receipt) = state.turns.get(turn) {
            return Ok(Some(receipt.clone()));
        }
        if let Some(error) = &state.failure {
            if error.is_unavailable() && error.code.is_none() {
                return Err(turn_receipt_unavailable(error.message.clone()));
            }
            return Err(error.clone());
        }
        Ok(None)
    }

    pub async fn wait(&self, turn: &str) -> Result<TurnReceipt> {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            if let Some(receipt) = self.read_turn_receipt(turn).await? {
                return Ok(receipt);
            }
            changed.await;
        }
    }

    pub async fn start_offset(&self, turn: &str) -> Result<u64> {
        let (offset, _) = self.observe_start(turn, StartWait::Offset).await?;
        offset.ok_or_else(|| Error::unavailable("Missing turn start."))
    }

    /// Report authentication immediately, even when it happened between
    /// polls or a previous response was lost near the preparation cutoff.
    pub(crate) async fn native_start(
        &self,
        turn: &str,
        wait_for_cursor: bool,
    ) -> Result<(Option<u64>, Option<Duration>)> {
        let wait = if wait_for_cursor {
            StartWait::NativeCursor
        } else {
            StartWait::NativeReadiness
        };
        self.observe_start(turn, wait).await
    }

    async fn observe_start(
        &self,
        turn: &str,
        wait: StartWait,
    ) -> Result<(Option<u64>, Option<Duration>)> {
        let native = wait != StartWait::Offset;
        let until = Instant::now() + Duration::from_secs(20);
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let state = self.state.lock().await;
                if state.stopped_before_admission.as_deref() == Some(turn) {
                    return Err(turn_not_admitted());
                }
                let cursor = state.starts.get(turn);
                if let Some(receipt) = state.turns.get(turn) {
                    return Ok((Some(receipt.log_start), cursor.and_then(|(_, age)| *age)));
                }
                if let Some(error) = &state.failure {
                    return Err(error.clone());
                }
                if let Some(&(offset, elapsed)) = cursor {
                    return Ok((Some(offset), elapsed));
                }
                if native {
                    let elapsed = state
                        .native_ready
                        .as_ref()
                        .filter(|(id, _)| id == turn)
                        .map(|(_, ready)| ready.elapsed());
                    if (wait == StartWait::NativeReadiness && elapsed.is_some())
                        || Instant::now() >= until
                    {
                        return Ok((None, elapsed));
                    }
                }
            }
            if native {
                let _ = tokio::time::timeout_at(until, changed).await;
            } else {
                changed.await;
            }
        }
    }

    pub async fn fail(&self, message: String) {
        self.fail_with(Error::unavailable(message)).await;
    }

    pub(crate) async fn fail_with(&self, error: Error) {
        // A cancelled HTTP request cannot release captured inodes while its
        // blocking refresh still writes them. Keep physical teardown behind it.
        let _refresh = self.file_refresh.lock().await;
        let mut state = self.state.lock().await;
        if state.failure.as_ref().is_none_or(Error::is_unavailable) {
            state.failure = Some(error);
        }
        state.channel = None;
        state.guest_socket = None;
        state.native_bindings.clear();
        state.canonical_plan = None;
        self.changed.notify_waiters();
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{microvm::wire, platform::net::UnixStream};
    use tokio::io::BufReader;

    #[tokio::test]
    async fn retained_administrator_turn_updates_cache_consent_and_only_rewrites_mcp_fields() {
        use crate::{microvm::mcp::ORIGIN, plugins::cli::ORIGIN_ENV};

        let relay = "http://127.0.0.1:39123";
        let mut plan = serde_json::json!({
            "id": "attempt",
            "runId": "run",
            "turnId": "initial",
            "backend": "native",
            "nativeMode": { "mode": "administrator" },
            "chat": {},
            "mcpEnv": { (ORIGIN_ENV): relay },
            "buildCache": { "localGiB": 100 }
        });
        let control = Control::for_plan(plan.clone());
        let (manager, peer) = UnixStream::pair().unwrap();
        let (channel, _events, _reader) = Channel::attach_native(manager);
        control.attach(channel, "generation".into()).await.unwrap();
        control
            .begin_observed("initial", 0, Instant::now())
            .await
            .unwrap();
        control.finished("attempt", "initial", 0, 1).await.unwrap();

        let text = format!("Compare {ORIGIN} with {ORIGIN}1");
        plan["chat"] = serde_json::json!({
            "execution": { "text": text },
            "claudeMcps": {
                "mcpServers": { "workspace": { "url": format!("{ORIGIN}/mcp") } }
            }
        });
        plan["mcpEnv"][ORIGIN_ENV] = ORIGIN.into();
        plan["buildCache"] = serde_json::Value::Null;
        let request = Request::ResumeTurn {
            request_id: "resume".into(),
            turn_id: "next".into(),
            plan,
        };
        let respond = async {
            let (read, mut write) = peer.into_split();
            let frame = wire::read(&mut BufReader::new(read))
                .await
                .unwrap()
                .unwrap();
            let plan = &frame["plan"];
            assert!(plan["buildCache"].is_null());
            assert_eq!(plan["chat"]["execution"]["text"], text);
            assert_eq!(
                plan["chat"]["claudeMcps"]["mcpServers"]["workspace"]["url"],
                format!("{relay}/mcp")
            );
            assert_eq!(plan["mcpEnv"][ORIGIN_ENV], relay);
            wire::write(
                &mut write,
                &Event::Accepted {
                    request_id: "resume".into(),
                },
            )
            .await
            .unwrap();
        };
        let (reply, ()) = tokio::join!(control.request(request), respond);
        assert!(matches!(reply, Ok(Event::Accepted { .. })), "{reply:?}");
    }

    #[tokio::test]
    async fn initial_native_dispatch_waits_for_the_provider_without_relaxing_other_requests() {
        let plan = serde_json::json!({
            "id": "attempt",
            "runId": "run",
            "turnId": "initial",
            "backend": "native",
            "chat": {},
        });
        let control = Control::for_plan(plan.clone());
        let (manager, peer) = UnixStream::pair().unwrap();
        let (channel, _events, _reader) = Channel::attach_native(manager);
        control.attach(channel, "generation".into()).await.unwrap();
        let (read, mut write) = peer.into_split();
        let mut read = BufReader::new(read);
        let start = Request::ResumeTurn {
            request_id: "start".into(),
            turn_id: "initial".into(),
            plan,
        };

        let respond = async {
            let frame = wire::read(&mut read).await.unwrap().unwrap();
            assert_eq!(frame["operation"], "resume_turn");
            // Advance only after the actual socket delivered the request.
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(40)).await;
            tokio::time::resume();
            wire::write(
                &mut write,
                &Event::Accepted {
                    request_id: "start".into(),
                },
            )
            .await
            .unwrap();
        };
        let (reply, ()) = tokio::join!(control.request(start), respond);
        assert!(matches!(reply, Ok(Event::Accepted { .. })), "{reply:?}");

        let job = Request::Activity {
            request_id: "activity".into(),
        };
        tokio::time::pause();
        let reply = tokio::time::timeout(Duration::from_secs(11), control.request(job))
            .await
            .unwrap();
        assert_eq!(reply.unwrap_err().status, 504);
    }

    #[tokio::test(start_paused = true)]
    async fn cursor_wait_wakes_on_publication_during_the_stop_drain() {
        let control = Control::for_plan(serde_json::json!({ "turnId": "turn" }));
        let (manager, _peer) = UnixStream::pair().unwrap();
        let (channel, _events) = Channel::attach(manager);
        control.attach(channel, "generation".into()).await.unwrap();
        assert_eq!(
            control.native_start("turn", false).await.unwrap(),
            (None, Some(Duration::ZERO))
        );
        let wait = control.native_start("turn", true);
        tokio::pin!(wait);
        assert!(futures_util::poll!(&mut wait).is_pending());

        let delay = Duration::from_millis(1100);
        tokio::time::advance(delay).await;
        assert!(futures_util::poll!(&mut wait).is_pending());
        control.begin("turn", 23).await.unwrap();
        assert_eq!(
            futures_util::poll!(&mut wait).map(Result::unwrap),
            std::task::Poll::Ready((Some(23), Some(delay)))
        );
    }

    #[tokio::test(start_paused = true)]
    async fn native_start_keeps_the_authenticated_age_across_log_delay_and_completion() {
        let control = Control::for_plan(serde_json::json!({ "turnId": "turn" }));
        let poll = control.native_start("turn", false);
        tokio::pin!(poll);
        assert!(futures_util::poll!(&mut poll).is_pending());

        let (manager, _peer) = UnixStream::pair().unwrap();
        let (channel, _events) = Channel::attach(manager);
        control.attach(channel, "generation".into()).await.unwrap();
        assert_eq!(poll.await.unwrap(), (None, Some(Duration::ZERO)));
        let ready = Instant::now();
        tokio::time::advance(Duration::from_secs(20)).await;
        assert_eq!(
            control.native_start("turn", false).await.unwrap(),
            (None, Some(Duration::from_secs(20)))
        );
        assert_eq!(
            control.native_start("another", false).await.unwrap(),
            (None, None)
        );

        let observed = Instant::now();
        tokio::time::advance(Duration::from_secs(150)).await;
        control.begin_observed("turn", 23, observed).await.unwrap();
        let expected = (Some(23), Some(observed.duration_since(ready)));
        assert_eq!(control.native_start("turn", false).await.unwrap(), expected);
        control.finished("attempt", "turn", 0, 29).await.unwrap();
        assert_eq!(control.native_start("turn", false).await.unwrap(), expected);
    }

    #[tokio::test(start_paused = true)]
    async fn initial_native_dispatch_cannot_restart_the_authenticated_clock() {
        let plan = serde_json::json!({ "turnId": "initial", "chat": {} });
        let control = Control::for_plan(plan.clone());
        let (manager, peer) = UnixStream::pair().unwrap();
        let (channel, _events, _reader) = Channel::attach_native(manager);
        control.attach(channel, "generation".into()).await.unwrap();
        tokio::time::advance(Duration::from_secs(160)).await;

        let start = Request::ResumeTurn {
            request_id: "start".into(),
            turn_id: "initial".into(),
            plan,
        };
        let mut read = BufReader::new(peer);
        let dispatched = async {
            wire::read(&mut read).await.unwrap().unwrap();
        };
        let since = Instant::now();
        let (reply, ()) = tokio::join!(control.request(start), dispatched);
        assert_eq!(reply.unwrap_err().status, 408);
        assert!((Duration::from_secs(20)..Duration::from_secs(21)).contains(&since.elapsed()));
        assert!(wire::read(&mut read).await.unwrap().is_none());
        assert!(control.native_turn_was_forwarded("initial").await);
        assert!(!control.seal_native_admission(Some("initial")).await);
    }

    #[tokio::test(start_paused = true)]
    async fn initial_native_dispatch_seals_expiry_before_sending_the_first_frame() {
        let plan = serde_json::json!({ "turnId": "initial", "chat": {} });
        let control = Control::for_plan(plan.clone());
        let (manager, peer) = UnixStream::pair().unwrap();
        let (channel, _events, _reader) = Channel::attach_native(manager);
        control.attach(channel, "generation".into()).await.unwrap();
        tokio::time::advance(Duration::from_secs(181)).await;

        let start = Request::ResumeTurn {
            request_id: "start".into(),
            turn_id: "initial".into(),
            plan,
        };
        assert_eq!(control.request(start).await.unwrap_err().status, 408);
        assert!(!control.native_turn_was_forwarded("initial").await);
        assert!(control.seal_native_admission(Some("initial")).await);

        let mut read = BufReader::new(peer);
        assert!(
            tokio::time::timeout(Duration::from_secs(1), wire::read(&mut read))
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn a_bootstrap_stop_confirms_only_an_antigravity_turn_that_was_never_dispatched() {
        for dispatch_started in [false, true] {
            let plan = serde_json::json!({
                "id": "attempt", "runId": "run", "turnId": "turn",
                "chat": { "provider": "antigravity" },
            });
            let control = Control::for_plan(plan.clone());
            let mut in_flight = None;
            if dispatch_started {
                let (manager, peer) = UnixStream::pair().unwrap();
                let (channel, events) = Channel::attach(manager);
                control.attach(channel, "generation".into()).await.unwrap();
                let launching = control.clone();
                let request = tokio::spawn(async move {
                    launching
                        .request(Request::ResumeTurn {
                            request_id: "start-turn".into(),
                            turn_id: "turn".into(),
                            plan,
                        })
                        .await
                });
                let mut peer = BufReader::new(peer);
                let sent = wire::read(&mut peer).await.unwrap().unwrap();
                assert_eq!(sent["operation"], "resume_turn");
                in_flight = Some((peer, events, request));
            }

            let unstarted = match control.drain_antigravity_stop(None).await {
                Some(StoppedTurn::Unstarted(turn)) => Some(turn),
                None => None,
                Some(StoppedTurn::Finished(_)) => panic!("the turn has no completion receipt"),
            };
            control.fail("Stopped".into()).await;

            let error = control.start_offset("turn").await.unwrap_err();
            assert_eq!(
                error.code.as_deref(),
                (!dispatch_started).then_some(ANTIGRAVITY_TURN_NOT_ADMITTED)
            );
            assert!(
                control
                    .start_offset("different-turn")
                    .await
                    .unwrap_err()
                    .code
                    .is_none()
            );
            assert_eq!(unstarted.as_deref(), (!dispatch_started).then_some("turn"));
            if let Some(turn) = unstarted {
                let directory = tempfile::tempdir().unwrap();
                let path = directory.path().join(UNSTARTED_TURN_FILE);
                crate::skills::atomic_write(&path, turn.as_bytes())
                    .await
                    .unwrap();
                drop(control);
                let error = check_unstarted_turn(&path, &turn).await.unwrap_err();
                assert_eq!(error.code.as_deref(), Some(ANTIGRAVITY_TURN_NOT_ADMITTED));
                check_unstarted_turn(&path, "different-turn").await.unwrap();
            }
            if let Some((peer, _, request)) = in_flight {
                drop(peer);
                assert!(request.await.unwrap().is_err());
            }
        }
    }

    #[tokio::test]
    async fn planned_native_pause_waits_for_the_matching_admission() {
        let control = Control::for_plan(serde_json::json!({ "backend": "native" }));
        let (manager, peer) = UnixStream::pair().unwrap();
        let (channel, _events) = Channel::attach(manager);
        control.attach(channel, "generation".into()).await.unwrap();
        control.begin("previous", 0).await.unwrap();
        let mut pause = std::pin::pin!(control.request(Request::PauseTurn {
            request_id: "pause".into(),
            turn_id: "new".into(),
        }));
        assert!(futures_util::poll!(&mut pause).is_pending());
        let (read, mut write) = peer.into_split();
        let mut read = BufReader::new(read);
        assert!(
            tokio::time::timeout(Duration::from_millis(50), wire::read(&mut read))
                .await
                .is_err()
        );
        control
            .finished("attempt", "previous", 0, 100)
            .await
            .unwrap();
        control.begin("new", 100).await.unwrap();
        let peer = async {
            let frame = wire::read(&mut read).await.unwrap().unwrap();
            assert_eq!(frame["operation"], "pause_turn");
            assert_eq!(frame["turnId"], "new");
            wire::write(
                &mut write,
                &Event::Accepted {
                    request_id: "pause".into(),
                },
            )
            .await
            .unwrap();
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(&mut pause, peer)
        })
        .await
        .unwrap();
        assert!(matches!(result, Ok(Event::Accepted { .. })));
    }

    #[tokio::test]
    async fn antigravity_stop_drains_a_turn_seen_before_its_admission_acknowledgement() {
        let plan = serde_json::json!({
            "id": "attempt", "runId": "run", "turnId": "turn",
            "chat": { "provider": "antigravity" },
        });
        let control = Control::for_plan(plan.clone());
        let (manager, peer) = UnixStream::pair().unwrap();
        let (channel, _events) = Channel::attach(manager);
        control.attach(channel, "generation".into()).await.unwrap();
        let launching = control.clone();
        let admission = tokio::spawn(async move {
            launching
                .request(Request::ResumeTurn {
                    request_id: "start".into(),
                    turn_id: "turn".into(),
                    plan,
                })
                .await
        });
        let (read, mut write) = peer.into_split();
        let mut read = BufReader::new(read);
        let request = wire::read(&mut read).await.unwrap().unwrap();
        assert_eq!(request["operation"], "resume_turn");

        let stopping = control.clone();
        let drained = tokio::spawn(async move { stopping.drain_antigravity_stop(None).await });
        tokio::task::yield_now().await;
        assert!(!drained.is_finished());
        control.begin("turn", 0).await.unwrap();
        let request = tokio::time::timeout(Duration::from_secs(1), wire::read(&mut read))
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let Request::CancelTurn {
            turn_id,
            request_id,
        } = serde_json::from_value(request).unwrap()
        else {
            panic!("expected cancellation after the observed turn start");
        };
        assert_eq!(turn_id, "turn");
        wire::write(&mut write, &Event::Accepted { request_id })
            .await
            .unwrap();
        assert!(!admission.is_finished());
        control.finished("attempt", "turn", 143, 128).await.unwrap();
        assert!(
            matches!(drained.await.unwrap(), Some(StoppedTurn::Finished(receipt)) if receipt.log_end == 128)
        );
        // The controller can now retire the socket before the old start
        // acknowledgement arrives.
        admission.abort();
        let _ = admission.await;
    }

    fn antigravity_plan() -> serde_json::Value {
        serde_json::json!({
            "id": "attempt",
            "runId": "run",
            "turnId": "previous-turn",
            "chat": { "provider": "antigravity" },
        })
    }

    async fn previous_turn(
        plan: &serde_json::Value,
    ) -> (Control, UnixStream, tokio::sync::mpsc::Receiver<Event>) {
        let control = Control::for_plan(plan.clone());
        let (manager, peer) = UnixStream::pair().unwrap();
        let (channel, events) = Channel::attach(manager);
        control.attach(channel, "generation".into()).await.unwrap();
        control.begin("previous-turn", 0).await.unwrap();
        control
            .finished("attempt", "previous-turn", 0, 64)
            .await
            .unwrap();
        (control, peer, events)
    }

    async fn wait_for_preparing_turn(control: &Control) {
        tokio::time::timeout(Duration::from_secs(2), async {
            while control.state.lock().await.preparing_turn.as_deref() != Some("next-turn") {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn stop_seals_the_exact_retained_turn_before_its_request_arrives() {
        let plan = antigravity_plan();
        let (control, _peer, _events) = previous_turn(&plan).await;

        let stopped = control.drain_antigravity_stop(Some("next-turn")).await;
        assert!(matches!(stopped, Some(StoppedTurn::Unstarted(turn)) if turn == "next-turn"));
        let late = control
            .request(Request::ResumeTurn {
                request_id: "late".into(),
                turn_id: "next-turn".into(),
                plan,
            })
            .await;
        assert!(late.unwrap_err().message.contains("stopping"));
        assert_eq!(control.wait("previous-turn").await.unwrap().log_end, 64);
    }

    #[tokio::test]
    async fn stop_seals_a_retained_turn_that_is_still_refreshing_its_files() {
        let plan = antigravity_plan();
        let (control, _peer, _events) = previous_turn(&plan).await;
        let refresh = control.file_refresh.lock().await;
        let launching = control.clone();
        let admission = tokio::spawn(async move {
            launching
                .request(Request::ResumeTurn {
                    request_id: "start".into(),
                    turn_id: "next-turn".into(),
                    plan,
                })
                .await
        });
        wait_for_preparing_turn(&control).await;

        assert!(
            matches!(control.drain_antigravity_stop(None).await, Some(StoppedTurn::Unstarted(turn)) if turn == "next-turn")
        );
        drop(refresh);
        assert!(
            admission
                .await
                .unwrap()
                .unwrap_err()
                .message
                .contains("stopping")
        );
        let error = control.start_offset("next-turn").await.unwrap_err();
        assert_eq!(error.code.as_deref(), Some(ANTIGRAVITY_TURN_NOT_ADMITTED));
    }

    #[tokio::test]
    async fn storage_pressure_or_stop_during_file_refresh_refuses_before_dispatch() {
        use std::sync::atomic::{AtomicBool, Ordering};

        for (quota, stop) in [(false, false), (true, false), (false, true)] {
            let plan = serde_json::json!({"id":"attempt","runId":"run","turnId":"previous-turn"});
            let (control, _peer, _events) = previous_turn(&plan).await;
            let refresh = control.file_refresh.lock().await;
            let paused = Arc::new(AtomicBool::new(false));
            let launching = control.clone();
            let pressure = paused.clone();
            let admission = tokio::spawn(async move {
                launching
                    .resume_with_storage_gate(
                        Request::ResumeTurn {
                            request_id: "resume".into(),
                            turn_id: "next-turn".into(),
                            plan,
                        },
                        &|| pressure.load(Ordering::Acquire),
                        async {
                            if quota && pressure.load(Ordering::Acquire) {
                                return Err(super::super::protocol::resume_waiting_for_quota());
                            }
                            Ok(None)
                        },
                    )
                    .await
            });
            wait_for_preparing_turn(&control).await;
            if stop {
                assert!(control.seal_native_admission(Some("next-turn")).await);
                assert!(!control.seal_native_admission(Some("previous-turn")).await);
            } else {
                paused.store(true, Ordering::Release);
            }
            drop(refresh);
            let error = tokio::time::timeout(Duration::from_secs(2), admission)
                .await
                .unwrap()
                .unwrap()
                .unwrap_err();
            let state = control.state.lock().await;
            assert!(state.requested_turn.is_none());
            if stop {
                assert_eq!(error.message, "The execution environment is stopping.");
            } else {
                assert_eq!(
                    error.code.as_deref(),
                    Some(if quota {
                        super::super::protocol::RESUME_WAITING_FOR_QUOTA
                    } else {
                        super::super::protocol::RESUME_PAUSED_BY_STORAGE
                    })
                );
                assert!(state.preparing_turn.is_none());
            }
        }
    }

    #[tokio::test]
    async fn antigravity_stop_waits_for_the_controller_to_seal_the_turn_log() {
        let control = Control::default();
        let (manager, peer) = UnixStream::pair().unwrap();
        let (channel, _events) = Channel::attach(manager);
        control.attach(channel, "generation".into()).await.unwrap();
        control
            .canonical_plan(serde_json::json!({ "chat": { "provider": "antigravity" } }))
            .await;
        control.begin("turn", 0).await.unwrap();

        let directory = tempfile::tempdir().unwrap();
        let receipt_path = directory.path().join(STOPPED_TURN_RECEIPT_FILE);
        let stopping = control.clone();
        let drained = tokio::spawn(async move { stopping.drain_antigravity_stop(None).await });
        let (read, write) = peer.into_split();
        let request = wire::read(&mut BufReader::new(read))
            .await
            .unwrap()
            .unwrap();
        let Request::CancelTurn { turn_id, .. } = serde_json::from_value(request).unwrap() else {
            panic!("expected a turn cancellation request");
        };
        assert_eq!(turn_id, "turn");
        let stopping = control.clone();
        let mut repeated = tokio::spawn(async move { stopping.drain_antigravity_stop(None).await });
        assert!(
            tokio::time::timeout(Duration::from_millis(50), &mut repeated)
                .await
                .is_err()
        );
        // The sealed receipt must suffice even while the control reply is held.
        let _keep_cancel_reply_pending = write;
        let next = control
            .request(Request::ResumeTurn {
                request_id: "next".into(),
                turn_id: "next".into(),
                plan: serde_json::Value::Null,
            })
            .await;
        assert!(next.unwrap_err().message.contains("stopping"));
        assert!(!drained.is_finished());

        control.finished("attempt", "turn", 143, 128).await.unwrap();
        let Some(StoppedTurn::Finished(receipt)) = drained.await.unwrap() else {
            panic!("the first Stop must observe the sealed receipt");
        };
        assert!(
            matches!(repeated.await.unwrap(), Some(StoppedTurn::Finished(receipt)) if receipt.log_end == 128)
        );
        crate::skills::atomic_write(&receipt_path, &serde_json::to_vec(&receipt).unwrap())
            .await
            .unwrap();
        drop(control);
        let receipt = stopped_turn_receipt(&receipt_path, "attempt", "turn")
            .await
            .unwrap();
        assert_eq!(receipt.log_end, 128);
        assert!(
            stopped_turn_receipt(&receipt_path, "other-attempt", "turn")
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn guest_control_distinguishes_io_errors_from_a_missing_endpoint() {
        let root = tempfile::tempdir().unwrap();
        for (socket, expected_code) in [
            (root.path().join("missing.sock"), None),
            (
                root.path().join("x".repeat(128)),
                Some(super::super::protocol::CONTROL_INTERRUPTED),
            ),
        ] {
            let control = Control::default();
            control
                .attach_guest(socket, "generation".into())
                .await
                .unwrap();
            let error = control
                .request(Request::Close {
                    request_id: "close".into(),
                })
                .await
                .unwrap_err();
            assert_eq!(error.code.as_deref(), expected_code);
            assert_eq!(
                error.status,
                if expected_code.is_some() { 502 } else { 503 }
            );
        }
    }

    #[tokio::test]
    async fn turn_receipts_require_a_start_and_preserve_exact_log_bounds() {
        let control = Control::default();
        assert!(control.begin("first", 10).await.is_err());
        control
            .attach_guest("unused.sock".into(), "generation".into())
            .await
            .unwrap();
        assert!(control.finished("attempt", "first", 0, 20).await.is_err());
        control.begin("first", 10).await.unwrap();
        assert!(control.begin("first", 11).await.is_err());
        assert!(control.finished("attempt", "first", 0, 9).await.is_err());
        control.finished("attempt", "first", 0, 20).await.unwrap();
        let receipt = control.wait("first").await.unwrap();
        assert_eq!((receipt.log_start, receipt.log_end), (10, 20));
        control.begin("second", 20).await.unwrap();
        control.finished("attempt", "second", 1, 30).await.unwrap();
        assert_eq!(control.wait("second").await.unwrap().log_start, 20);
    }

    #[tokio::test]
    async fn native_file_refresh_keeps_the_original_bound_inode() {
        use crate::platform::os::unix::fs::MetadataExt;
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("runtime");
        std::fs::write(&source, b"original").unwrap();
        let held = std::fs::File::open(&source).unwrap();
        let inode = held.metadata().unwrap().ino();
        let control = Control::default();
        control
            .bind_native_files(&[crate::native::layout::Binding {
                source: source.clone(),
                target: "/home/node/config".into(),
                read_only: true,
            }])
            .await
            .unwrap();
        let replacement = root.path().join("replacement");
        std::fs::write(&replacement, b"new bytes").unwrap();
        std::fs::rename(&replacement, &source).unwrap();
        assert_ne!(std::fs::metadata(&source).unwrap().ino(), inode);
        let files = control.state.lock().await.native_bindings.clone();
        assert_eq!(files[0].file.metadata().unwrap().ino(), inode);
        control.fail("stopped".into()).await;
        assert!(control.state.lock().await.native_bindings.is_empty());
    }

    #[tokio::test]
    async fn credential_refresh_rejects_redirects_and_keeps_original_parent() {
        use crate::platform::os::unix::fs::FileExt;
        let root = tempfile::tempdir().unwrap();
        let parent = root.path().join("parent");
        std::fs::create_dir(&parent).unwrap();
        let path = parent.join("credential");
        std::fs::write(&path, b"old").unwrap();
        let retained = std::fs::File::open(&path).unwrap();
        let control = Control::default();
        control
            .bind_native_files(&[crate::native::layout::Binding {
                source: path.clone(),
                target: "/home/node/config".into(),
                read_only: true,
            }])
            .await
            .unwrap();
        let binding = control.state.lock().await.native_bindings[0].clone();
        let original = root.path().join("original");
        std::fs::rename(&parent, &original).unwrap();
        std::fs::create_dir(&parent).unwrap();
        std::fs::write(&path, b"foreign").unwrap();
        std::fs::write(original.join("replacement"), b"updated").unwrap();
        std::fs::rename(original.join("replacement"), original.join("credential")).unwrap();
        binding.refresh().unwrap();
        let mut bytes = [0; 7];
        retained.read_exact_at(&mut bytes, 0).unwrap();
        assert_eq!(&bytes, b"updated");
        assert_eq!(std::fs::read(path).unwrap(), b"foreign");
        std::fs::remove_file(original.join("credential")).unwrap();
        crate::platform::os::unix::fs::symlink("/dev/zero", original.join("credential")).unwrap();
        assert!(binding.refresh().is_err());
    }

    #[tokio::test]
    async fn fencing_waits_for_cancelled_request_file_work() {
        let control = Control::default();
        let ownership = control.file_refresh.clone().lock_owned().await;
        let closed = control.clone();
        let mut closing = tokio::spawn(async move { closed.fail("closed".into()).await });
        assert!(
            tokio::time::timeout(std::time::Duration::from_millis(10), &mut closing)
                .await
                .is_err()
        );
        drop(ownership);
        closing.await.unwrap();
        assert!(control.state.lock().await.failure.is_some());
    }

    #[tokio::test]
    async fn terminal_failure_releases_waiting_start_and_completion_observers() {
        let control = Control::default();
        let start = control.clone();
        let finish = control.clone();
        let starting = tokio::spawn(async move { start.start_offset("turn").await });
        let finishing = tokio::spawn(async move { finish.wait("turn").await });
        tokio::task::yield_now().await;
        control.fail("VM stopped".into()).await;
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), starting)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
        assert!(
            tokio::time::timeout(std::time::Duration::from_secs(1), finishing)
                .await
                .unwrap()
                .unwrap()
                .is_err()
        );
    }

    #[tokio::test]
    async fn normal_teardown_keeps_the_reported_control_failure() {
        let control = Control::default();
        control
            .fail_with(Error::bad_gateway("Invalid control frame."))
            .await;
        control.fail("Execution environment stopped.".into()).await;
        let failure = control
            .request(Request::Activity {
                request_id: "activity".into(),
            })
            .await
            .unwrap_err();
        assert_eq!(failure.status, 502);
        assert_eq!(failure.message, "Invalid control frame.");
    }

    #[tokio::test]
    async fn every_waiter_observes_completion_and_failed_channels_cannot_reattach() {
        let control = Control::default();
        control
            .attach_guest("unused.sock".into(), "generation".into())
            .await
            .unwrap();
        control.begin("turn", 0).await.unwrap();
        let mut waiting = Vec::new();
        for _ in 0..64 {
            let control = control.clone();
            let (ready, pending) = tokio::sync::oneshot::channel();
            waiting.push(tokio::spawn(async move {
                let receipt = control.wait("turn");
                tokio::pin!(receipt);
                assert!(futures_util::poll!(&mut receipt).is_pending());
                ready.send(()).unwrap();
                receipt.await
            }));
            pending.await.unwrap();
        }

        control.finished("attempt", "turn", 0, 0).await.unwrap();
        for waiting in waiting {
            tokio::time::timeout(std::time::Duration::from_secs(1), waiting)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
        }
        assert!(
            control
                .read_turn_receipt("missing")
                .await
                .unwrap()
                .is_none()
        );
        control.fail("lost".into()).await;
        assert!(control.start_offset("missing").await.is_err());
        let receipt_error = control.wait("missing").await.unwrap_err();
        assert_eq!(receipt_error.status, 503);
        assert_eq!(receipt_error.code.as_deref(), Some(TURN_RECEIPT_TERMINAL));
        assert!(control.wait("turn").await.is_ok());
        assert!(
            control
                .attach_guest("replacement.sock".into(), "generation".into())
                .await
                .is_err()
        );
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::*;

    #[test]
    fn a_runtime_copy_that_the_workload_removed_is_restored() {
        let root = tempfile::tempdir().unwrap();
        let at = |name: &str| root.path().join(name);
        let binding = NativeBinding {
            source: at("source"),
            target: at("home").join(".config").join("hosts.yml"),
        };
        std::fs::write(&binding.source, b"first").unwrap();
        binding.refresh().unwrap();
        assert_eq!(std::fs::read(&binding.target).unwrap(), b"first");

        std::fs::write(&binding.source, b"new").unwrap();
        binding.refresh().unwrap();
        assert_eq!(std::fs::read(&binding.target).unwrap(), b"new");

        std::fs::write(at("foreign"), b"foreign").unwrap();
        std::fs::remove_file(&binding.target).unwrap();
        std::os::windows::fs::symlink_file(at("foreign"), &binding.target).unwrap();
        binding.refresh().unwrap();
        assert_eq!(std::fs::read(&binding.target).unwrap(), b"new");
        assert_eq!(std::fs::read(at("foreign")).unwrap(), b"foreign");
    }
}
