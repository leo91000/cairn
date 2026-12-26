//! Environment-resident ownership of jobs and successive provider turns.
#[cfg(unix)]
use crate::platform::os::fd::AsRawFd;
use std::{
    collections::{HashMap, HashSet},
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::Arc,
    time::Duration,
};

use crate::platform::{libc, net::UnixStream};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use tokio::{
    io::{AsyncRead, AsyncReadExt, BufReader},
    sync::{Mutex, mpsc},
};
use tokio_util::sync::CancellationToken;

use super::{
    Registry,
    protocol::{Event, Request},
};
use crate::{
    error::{Error, Result},
    microvm::wire,
    validation::text,
};

/// Only a native adapter that handled cancellation and flushed its output
/// may return this status. The supervisor must independently confirm the stop.
pub const NATIVE_TURN_PAUSED: i32 = 76;
pub const ADAPTER_STOPPED: &str = "adapter_stopped";

pub struct Launch {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub environment: crate::process::Environment,
    pub prompt: String,
}

type Preparation = Pin<Box<dyn Future<Output = Result<Launch>> + Send>>;

#[derive(Clone, Default)]
pub(super) struct TurnStop {
    pub cancel: CancellationToken,
    pub graceful: CancellationToken,
    pub pause: CancellationToken,
    unstarted_output: Option<String>,
}

fn unstarted_turn_output(plan: &Value) -> Option<String> {
    let chat = &plan["chat"];
    if chat["provider"] != "antigravity" {
        return None;
    }
    let attempt = chat["attemptId"].as_str()?;
    let message = chat["execution"]["messageId"].as_str()?;
    let output = serde_json::json!({
        "type": "antigravity.stop_disposition",
        "attemptId": attempt,
        "messageId": message,
        "requiresFreshInput": false,
        "inputNeverStarted": true,
    });
    Some(STANDARD.encode(format!("{output}\n")))
}

/// Pin the managed credential directory before a provider can change paths.
/// The environment, which outlives that provider, removes its access snapshot
/// before publishing completion, including when the provider was killed.
struct TurnCredentials(Option<(std::fs::File, PathBuf)>);

impl TurnCredentials {
    fn capture(plan: &Value, launch: &Launch) -> Result<Self> {
        use crate::platform::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        if plan["chat"]["claudeManagedAuth"] != true {
            return Ok(Self(None));
        }
        let dedicated = plan["chat"]["claudeCredentialsDirectory"].as_str();
        let path = dedicated
            .or_else(|| {
                launch
                    .environment
                    .get("CLAUDE_CONFIG_DIR")
                    .map(String::as_str)
            })
            .ok_or_else(|| Error::bad("Missing managed credential directory."))?;
        let mut options = std::fs::OpenOptions::new();
        options
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC);
        // Without delete sharing, nothing can replace the directory while it is
        // held, so its path keeps naming the same one.
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::share_mode(
            &mut options,
            windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ
                | windows_sys::Win32::Storage::FileSystem::FILE_SHARE_WRITE,
        );
        let directory = match options.open(path) {
            Err(error)
                if error.kind() == std::io::ErrorKind::NotFound
                    && dedicated.is_none()
                    && plan["backend"] == "firecracker" =>
            {
                // A retained disk may be switching to Claude for the first
                // time. Create its private home without importing over saved state.
                match std::fs::DirBuilder::new().mode(0o700).create(path) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(error) => return Err(error.into()),
                }
                options.open(path)?
            }
            result => result?,
        };
        Ok(Self(Some((directory, path.into()))))
    }

    #[cfg(windows)]
    fn clear(&self) -> Result<()> {
        let Some((_, path)) = &self.0 else {
            return Ok(());
        };
        match std::fs::remove_file(path.join(".credentials.json")) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    #[cfg(unix)]
    fn clear(&self) -> Result<()> {
        use crate::platform::os::unix::fs::MetadataExt;
        let Some((directory, path)) = &self.0 else {
            return Ok(());
        };
        let result =
            unsafe { libc::unlinkat(directory.as_raw_fd(), c".credentials.json".as_ptr(), 0) };
        if result != 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() != std::io::ErrorKind::NotFound {
                return Err(error.into());
            }
        }
        let pinned = directory.metadata()?;
        let current = std::fs::symlink_metadata(path)?;
        if !current.is_dir() || current.dev() != pinned.dev() || current.ino() != pinned.ino() {
            return Err(Error::conflict(
                "Managed credential directory changed; environment fencing is required.",
            ));
        }
        Ok(())
    }
}

impl Drop for TurnCredentials {
    fn drop(&mut self) {
        let _ = self.clear();
    }
}

/// Keep the unsent suffix of one bounded frame across cancellation. A
/// diagnostic can follow only a complete frame, within the same write budget.
struct ControllerWriter {
    writer: Option<crate::platform::net::unix::OwnedWriteHalf>,
    pending: bytes::Bytes,
}

impl ControllerWriter {
    fn new(writer: crate::platform::net::unix::OwnedWriteHalf) -> Self {
        Self {
            writer: Some(writer),
            pending: bytes::Bytes::new(),
        }
    }

    async fn send(&mut self, event: &Event) -> Result<()> {
        let writer = self
            .writer
            .as_mut()
            .ok_or_else(|| Error::unavailable("Controller stream closed."))?;
        self.pending = wire::encode(event)?;
        wire::write_frame(writer, &mut self.pending).await
    }

    async fn report_failure(&mut self, poisoned: &super::registry::Poison) {
        if let Some(&uid) = poisoned.uid.get()
            && let Some(mut writer) = self.writer.take()
        {
            let _ = tokio::time::timeout(Duration::from_secs(1), async {
                wire::write_frame(&mut writer, &mut self.pending).await?;
                wire::write(&mut writer, &Event::ProcessUnstopped { uid }).await
            })
            .await;
        }
    }
}

/// Must be called inside the admitted execution namespaces and workload UID.
/// The private controller socket outlives any individual provider process.
pub async fn serve(
    stream: UnixStream,
    initial: Value,
    jobs: Registry,
    stop: CancellationToken,
    prepare: impl Fn(&Value) -> Preparation,
) -> Result<()> {
    serve_with_activity(stream, initial, jobs, stop, prepare, containers_active).await
}

#[cfg(unix)]
use crate::native::docker::lifecycle::active_current as containers_active;

/// Cairn does not manage a container engine on Windows.
#[cfg(windows)]
async fn containers_active(_firecracker: bool) -> Result<bool> {
    Ok(false)
}

async fn serve_with_activity<F: Future<Output = Result<bool>>>(
    stream: UnixStream,
    initial: Value,
    mut jobs: Registry,
    stop: CancellationToken,
    prepare: impl Fn(&Value) -> Preparation,
    activity: impl Fn(bool) -> F,
) -> Result<()> {
    let attempt = initial["id"]
        .as_str()
        .ok_or_else(|| Error::bad("Missing environment attempt."))?
        .to_owned();
    let generation = uuid::Uuid::new_v4().to_string();
    let policy = immutable_policy(&initial);
    let deadline = jobs.deadline_boot_ms();
    let allow_sudo = initial["backend"] == "firecracker"
        || (initial["backend"] == "native" && crate::native::administrator(&initial));
    jobs.allow_sudo = allow_sudo;
    let poisoned = jobs.poisoned();
    let executable = jobs.executable().to_owned();
    let jobs = Arc::new(Mutex::new(jobs));
    let lifetime = stop.child_token();
    let _lifetime_guard = lifetime.clone().drop_guard();
    let deadline_stop = lifetime.clone();
    let watchdog = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(async move {
        let mut timer = tokio::time::interval(Duration::from_millis(100));
        loop {
            timer.tick().await;
            if super::request::boot_ms().map_or(true, |now| now >= deadline) {
                deadline_stop.cancel();
                break;
            }
        }
    }));
    let (read, mut write) = stream.into_split();
    let mut read = BufReader::new(read);
    let (requests, mut pending_requests) = mpsc::channel(16);
    let reading_stop = lifetime.clone();
    let disconnected = CancellationToken::new();
    let reader_disconnected = disconnected.clone();
    let reader = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(async move {
        loop {
            let request = tokio::select! {
                () = reading_stop.cancelled() => break,
                request = wire::read(&mut read) => request,
            };
            let finished = !matches!(request, Ok(Some(_)));
            if finished {
                reader_disconnected.cancel();
            }
            if requests.send(request).await.is_err() || finished {
                break;
            }
        }
    }));
    let (events, mut received) = mpsc::channel(32);
    wire::write(
        &mut write,
        &Event::Ready {
            attempt_id: attempt,
            generation,
        },
    )
    .await?;
    let mut watched_jobs = HashSet::new();
    let mut turns = HashMap::<String, Value>::new();
    let mut job_admission =
        initial["chat"]["planning"] != true && initial["chat"]["sandbox"] != "read-only";
    let mut turn = None;
    let mut turn_stop = TurnStop::default();
    let mut controller = ControllerWriter::new(write);
    let operation = async {
        loop {
            tokio::select! {
                () = stop.cancelled() => break Ok(()),
                event = received.recv() => {
                    let Some(event) = event else { break Err(Error::unavailable("Environment event channel closed.")); };
                    if poisoned.stop.is_cancelled() { break Err(Error::unavailable("Workload ownership is unknown; environment fencing is required.")); }
                    let failed = matches!(event, Event::TurnFailed { .. } | Event::JobChanged { outcome: super::Outcome::Unknown { .. }, .. });
                    if matches!(event, Event::TurnFinished { .. }) { turn = None; }
                    if let Err(error) = controller.send(&event).await { break Err(error); }
                    if failed { break Err(Error::unavailable("Workload termination was not confirmed; environment fencing is required.")); }
                }
                message = pending_requests.recv() => {
                    let value = match message {
                        Some(Ok(Some(value))) => value,
                        Some(Err(error)) => break Err(error),
                        _ => break Err(Error::unavailable("Environment controller disconnected.")),
                    };
                    let decoded = serde_json::from_value::<Request>(value).map_err(Error::from);
                    let response = match decoded {
                        Err(error) => break Err(error),
                        Ok(Request::StartJob { request_id, name, command }) => {
                            if poisoned.stop.is_cancelled() { break Err(Error::unavailable("Workload ownership is unknown; environment fencing is required.")); }
                            if !job_admission {
                                controller.send(&Event::Refused { request_id, message: "Background jobs require a writable non-planning provider turn.".into() }).await?;
                                continue;
                            }
                            let mut jobs = jobs.lock().await;
                            match jobs.start(&request_id, &name, &command).await {
                                Ok(job_id) => {
                                    if watched_jobs.insert(job_id.clone()) {
                                        let mut result = jobs.subscribe(&job_id)?;
                                        let events = events.clone();
                                        let watched = job_id.clone();
                                        let cancel = lifetime.clone();
                                        tokio::spawn(async move {
                                            loop {
                                                tokio::select! {
                                                    () = cancel.cancelled() => break,
                                                    changed = result.changed() => { if changed.is_err() { break; } }
                                                }
                                                let outcome = result.borrow_and_update().clone();
                                                if events.send(Event::JobChanged { job_id: watched.clone(), outcome }).await.is_err() { break; }
                                            }
                                        });
                                    }
                                    Event::JobStarted { request_id, job_id }
                                }
                                Err(error) => Event::Refused { request_id, message: error.message },
                            }
                        }
                        Ok(Request::LookupJob { request_id, call_id }) => {
                            Event::JobLookup { request_id, job_id: jobs.lock().await.lookup(&call_id) }
                        }
                        Ok(Request::Activity { request_id }) => {
                            let active = jobs.lock().await.active();
                            let probe = activity(initial["backend"] == "firecracker");
                            let Some(containers) = poisoned.stop.run_until_cancelled(probe).await else {
                                continue;
                            };

                            // A running job already keeps the environment alive. Retry the
                            // container observation on the next poll before deciding it is idle.
                            match containers {
                                Err(error) if !active => Event::Refused {
                                    request_id,
                                    message: error.message,
                                },
                                observed => Event::Activity {
                                    request_id,
                                    jobs: active,
                                    containers: observed.unwrap_or(false),
                                    disk: None,
                                },
                            }
                        }
                        Ok(Request::JobStatus { request_id, job_id }) => {
                            match jobs.lock().await.status(&job_id) {
                                Ok(outcome) => Event::JobStatus { request_id, job_id, outcome },
                                Err(error) => Event::Refused { request_id, message: error.message },
                            }
                        }
                        Ok(Request::ResumeTurn { request_id, turn_id, plan }) => {
                            let start_before_boot_ms = native_resume_cutoff(&plan);
                            let expired = || start_before_boot_ms.is_some_and(|until| crate::nodes::boot_ms() >= until);
                            let before_submit = |request_id, message| {
                                if start_before_boot_ms.is_some() {
                                    Event::TurnRefused { request_id, turn_id: turn_id.clone(), message }
                                } else {
                                    Event::Refused { request_id, message }
                                }
                            };
                            let deadline_refusal = |request_id| {
                                before_submit(request_id, "The native continuation deadline elapsed before provider startup.".into())
                            };
                            if let Some(previous) = turns.get(&turn_id) {
                                if previous == &plan { Event::Accepted { request_id } }
                                else { Event::Refused { request_id, message: "This turn already has a different plan.".into() } }
                            } else if expired() {
                                deadline_refusal(request_id)
                            } else if turn.is_some() || immutable_policy(&plan) != policy || turns.len() >= 4096
                                || (plan["chat"]["sandbox"] != initial["chat"]["sandbox"]
                                    && plan["chat"]["sandbox"] != "read-only"
                                    && plan["chat"]["sandbox"] != initial["sandbox"]) {
                                Event::Refused { request_id, message: "Environment is busy, full or its execution policy changed.".into() }
                            } else {
                                let Some(prepared) = poisoned.stop.run_until_cancelled(prepare(&plan)).await else {
                                    continue;
                                };
                                match prepared {
                                    Err(error) => before_submit(request_id, error.message),
                                    Ok(command) => {
                                        if poisoned.stop.is_cancelled() { break Err(Error::unavailable("Workload ownership is unknown; environment fencing is required.")); }
                                        let credentials = TurnCredentials::capture(&plan, &command)?;
                                        if expired() {
                                            controller.send(&deadline_refusal(request_id)).await?;
                                            continue;
                                        }
                                        // Publish the boundary before spawning: the controller must
                                        // record the log cursor before any provider output arrives.
                                        controller.send(&Event::TurnStarted { turn_id: turn_id.clone() }).await?;
                                        if expired() {
                                            controller.send(&Event::TurnFinished {
                                                turn_id: turn_id.clone(),
                                                code: 124,
                                                provider_never_started: true,
                                            }).await?;
                                            controller.send(&deadline_refusal(request_id)).await?;
                                            continue;
                                        }
                                        turn_stop = TurnStop {
                                            cancel: lifetime.child_token(),
                                            graceful: CancellationToken::new(),
                                            pause: CancellationToken::new(),
                                            unstarted_output: unstarted_turn_output(&plan),
                                        };
                                        let startup_project = (start_before_boot_ms.is_some()
                                            && plan["nativeResumeQuotaRequired"] == true)
                                            .then(|| PathBuf::from(text(&plan, "projectRoot")));
                                        let startup_space = if start_before_boot_ms.is_some() && initial["nativeStartupGuard"] == true {
                                            Some(serde_json::from_value(plan["nativeStartupSpace"].clone())?)
                                        } else {
                                            None
                                        };
                                        let helper = spawn_turn((command, credentials), (&executable, allow_sudo), (deadline, start_before_boot_ms, startup_project, startup_space), turn_id.clone(), events.clone(), turn_stop.clone(), poisoned.clone())?;
                                        turn = Some((turn_id.clone(), helper));
                                        jobs.lock().await.configure_build_cache(&plan);
                                        job_admission = plan["chat"]["planning"] != true && plan["chat"]["sandbox"] != "read-only";
                                        turns.insert(turn_id, plan);
                                        Event::Accepted { request_id }
                                    }
                                }
                            }
                        }
                        Ok(Request::PauseTurn { request_id, turn_id }) => {
                            if initial["backend"] == "native"
                                && !turn_stop.cancel.is_cancelled()
                                && turn.as_ref().is_some_and(|(active, _)| *active == turn_id)
                            {
                                job_admission = false;
                                turn_stop.pause.cancel();
                                turn_stop.cancel.cancel();
                                Event::Accepted { request_id }
                            } else {
                                Event::Refused { request_id, message: "No active native turn to pause.".into() }
                            }
                        }
                        Ok(Request::CancelTurn { request_id, turn_id }) => {
                            if initial["chat"]["provider"] == "antigravity"
                                && turn.as_ref().is_some_and(|(active, _)| *active == turn_id)
                            {
                                job_admission = false;
                                turn_stop.graceful.cancel();
                                turn_stop.cancel.cancel();
                                Event::Accepted { request_id }
                            } else {
                                Event::Refused { request_id, message: "The Antigravity turn is no longer active.".into() }
                            }
                        }
                        Ok(Request::Close { request_id }) => {
                            controller.send(&Event::Accepted { request_id }).await?;
                            break Ok(());
                        }
                    };
                    controller.send(&response).await?;
                }
            }
        }
    };
    let result = tokio::select! {
        biased;
        () = disconnected.cancelled() => Err(Error::unavailable("Environment controller disconnected; workload fencing is required.")),
        () = poisoned.stop.cancelled() => Err(Error::unavailable("Workload ownership is unknown; environment fencing is required.")),
        () = lifetime.cancelled() => Ok(()),
        result = operation => result,
    };
    watchdog.abort();
    reader.abort();
    turn_stop.cancel.cancel();
    controller.report_failure(&poisoned).await;
    let jobs_closed = jobs.lock().await.close().await;
    controller.report_failure(&poisoned).await;
    let provider_closed = if let Some((_, turn)) = turn {
        match tokio::time::timeout(Duration::from_secs(4), turn).await {
            Ok(Ok(result)) => result,
            Ok(Err(error)) => Err(Error::internal(error)),
            Err(_) => Err(Error::unavailable(
                "Provider termination is unknown; environment fencing is required.",
            )),
        }
    } else {
        Ok(())
    };
    // Close and deadline can both start the drain before a helper fails.
    controller.report_failure(&poisoned).await;
    result.and(jobs_closed).and(provider_closed)
}

fn immutable_policy(plan: &Value) -> Value {
    serde_json::json!({
        "id": plan["id"], "runId": plan["runId"], "cwd": plan["cwd"],
        "projectRoot": plan["projectRoot"], "sandbox": plan["sandbox"],
        "backend": plan["backend"], "nativeMode": plan["nativeMode"], "resources": plan["resources"],
        "imports": plan["imports"], "runtimeId": plan["runtimeId"],
        "provider": plan["chat"]["provider"],
        "providerWritableRoots": plan["chat"]["writableRoots"],
    })
}

fn native_resume_cutoff(plan: &Value) -> Option<u64> {
    if plan["backend"] != "native" {
        return None;
    }
    plan["resumeBeforeBootMs"].as_u64()
}

type Admission = (
    u64,
    Option<u64>,
    Option<PathBuf>,
    Option<super::protocol::NativeStartupSpace>,
);

#[cfg(windows)]
fn spawn_turn(
    (launch, credentials): (Launch, TurnCredentials),
    _helper: (&std::path::Path, bool),
    (deadline_boot_ms, start_before_boot_ms, startup_project, native_startup_space): Admission,
    turn_id: String,
    events: mpsc::Sender<Event>,
    stop: TurnStop,
    poisoned: super::registry::Poison,
) -> Result<tokio::task::JoinHandle<Result<()>>> {
    if startup_project.is_some() || native_startup_space.is_some() {
        return Err(Error::bad("Windows nodes have no workspace quotas."));
    }
    let request = super::Request {
        command: String::new(),
        environment: launch.environment,
        program: Some([vec![launch.program], launch.args].concat()),
        start_before_boot_ms,
        startup_project: None,
        native_startup_space: None,
        deadline_boot_ms,
    };
    let provider = super::windows::Provider::spawn(&request, &launch.cwd, launch.prompt)?;
    Ok(tokio::spawn(async move {
        let turn = Turn {
            turn_id,
            events,
            stop,
            poisoned,
            credentials,
            resumed: start_before_boot_ms.is_some(),
        };
        let Some(mut provider) = provider else {
            let receipt = super::request::stopped_startup(true).receipt;
            return turn.finish(Some(receipt), true, async { Ok(()) }).await;
        };
        let (out, err) = turn.forward(provider.stdout(), provider.stderr());
        let receipt = provider.supervise(&turn.stop).await;
        if let Err(error) = &receipt {
            tracing::warn!(%error, "Provider termination is unconfirmed");
        }
        let confirmed = receipt.is_ok();
        turn.finish(receipt.ok(), confirmed, joined(out, err)).await
    }))
}

/// What outlives the process of one provider turn.
struct Turn {
    turn_id: String,
    events: mpsc::Sender<Event>,
    stop: TurnStop,
    poisoned: super::registry::Poison,
    credentials: TurnCredentials,
    /// Whether the turn could be refused by its own startup cutoff.
    resumed: bool,
}

type Reader = tokio_util::task::AbortOnDropHandle<Result<()>>;

async fn joined(out: Reader, err: Reader) -> Result<()> {
    out.await.map_err(Error::internal)??;
    err.await.map_err(Error::internal)??;
    Ok(())
}

#[cfg(unix)]
fn spawn_turn(
    prepared: (Launch, TurnCredentials),
    (executable, allow_sudo): (&std::path::Path, bool),
    admission: Admission,
    turn_id: String,
    events: mpsc::Sender<Event>,
    stop: TurnStop,
    poisoned: super::registry::Poison,
) -> Result<tokio::task::JoinHandle<Result<()>>> {
    let (launch, credentials) = prepared;
    let (deadline_boot_ms, start_before_boot_ms, startup_project, native_startup_space) = admission;
    let args = [vec![launch.program], launch.args].concat();
    let (parent, child_control) = crate::platform::os::unix::net::UnixStream::pair()?;
    parent.set_nonblocking(true)?;
    let control = UnixStream::from_std(parent)?;
    let fd = child_control.as_raw_fd();
    let mut helper = tokio::process::Command::new(executable);
    helper.arg("background-job-helper");
    helper
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("LANG", "C.UTF-8")
        .envs(crate::guest::inherited());
    if allow_sudo {
        helper.env(super::request::SUDO_FALLBACK, "1");
    }
    helper.current_dir(launch.cwd);
    unsafe {
        helper.pre_exec(move || {
            if libc::dup2(fd, 3) < 0 || libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let request = super::Request {
        command: String::new(),
        environment: launch.environment,
        program: Some(args),
        start_before_boot_ms,
        startup_project,
        native_startup_space,
        deadline_boot_ms,
    };
    helper
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .process_group(0)
        .kill_on_drop(true);
    let encoded = serde_json::to_vec(&request)?;
    if encoded.len() > super::request::MAX_REQUEST {
        return Err(Error::too_large(
            "Provider launch request exceeds its limit.",
        ));
    }
    let mut child = helper.spawn()?;
    drop(child_control);
    let mut input = child.stdin.take().unwrap();
    let stdin = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;
        let _ = input.write_all(launch.prompt.as_bytes()).await;
    }));
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    Ok(tokio::spawn(async move {
        use tokio::io::AsyncWriteExt;
        let mut control = control;
        let body = tokio::select! {
            () = stop.cancel.cancelled() => None,
            result = control.write_all(&encoded) => Some(result),
        };
        let delivered = match body {
            Some(Ok(())) => tokio::select! {
                () = stop.cancel.cancelled() => None,
                result = control.write_all(b"\n") => Some(result),
            },
            other => other,
        };
        if delivered.is_none()
            && (stop.unstarted_output.is_some() || start_before_boot_ms.is_some())
        {
            // The helper cannot launch without the terminating newline.
            let _ = control.shutdown().await;
            child.kill().await?;
            stdin.abort();
            credentials.clear()?;
            if let Some(data) = stop.unstarted_output.as_ref() {
                events
                    .send(Event::Output {
                        turn_id: turn_id.clone(),
                        stderr: false,
                        data: data.clone(),
                    })
                    .await
                    .map_err(Error::internal)?;
            }
            events
                .send(Event::TurnFinished {
                    turn_id,
                    code: 143,
                    provider_never_started: start_before_boot_ms.is_some(),
                })
                .await
                .map_err(Error::internal)?;
            return Ok(());
        }
        if !matches!(delivered, Some(Ok(()))) {
            poisoned.stop.cancel();
            let _ = control.shutdown().await;
            let _ = events
                .send(Event::TurnFailed {
                    turn_id,
                    message: "Provider supervisor did not start.".into(),
                })
                .await;
            return Err(Error::unavailable(
                "Provider supervisor did not start; environment fencing is required.",
            ));
        }
        let turn = Turn {
            turn_id,
            events,
            stop,
            poisoned,
            credentials,
            resumed: start_before_boot_ms.is_some(),
        };
        let (out, err) = turn.forward(stdout, stderr);
        let stop = &turn.stop;
        let (read, mut write) = control.split();
        let mut receipt = Vec::new();
        let mut read = read.take(128 * 1024 + 1);
        let receiving = read.read_to_end(&mut receipt);
        tokio::pin!(receiving);
        let result = tokio::select! {
            result = &mut receiving => result,
            () = stop.cancel.cancelled() => {
                if stop.pause.is_cancelled() {
                    let _ = write.write_all(super::request::PAUSE_PROVIDER).await;
                } else if stop.graceful.is_cancelled() {
                    let _ = write.write_all(super::request::GRACEFUL_PROVIDER_STOP).await;
                }
                let _ = write.shutdown().await;
                receiving.await
            }
        };
        let status = child.wait().await;
        stdin.abort();
        if status.as_ref().is_ok_and(|status| !status.success()) {
            turn.poisoned.report(&receipt);
        }
        let receipt = result
            .ok()
            .and_then(|_| serde_json::from_slice::<super::Receipt>(&receipt).ok());
        let confirmed = receipt.is_some() && status.is_ok_and(|status| status.success());
        turn.finish(receipt, confirmed, joined(out, err)).await
    }))
}

impl Turn {
    fn forward(
        &self,
        stdout: impl AsyncRead + Unpin + Send + 'static,
        stderr: impl AsyncRead + Unpin + Send + 'static,
    ) -> (Reader, Reader) {
        let start = |task| tokio_util::task::AbortOnDropHandle::new(task);
        (
            start(tokio::spawn(forward(
                stdout,
                false,
                self.turn_id.clone(),
                self.events.clone(),
            ))),
            start(tokio::spawn(forward(
                stderr,
                true,
                self.turn_id.clone(),
                self.events.clone(),
            ))),
        )
    }

    /// Publishes the end of the turn. `confirmed` states that the provider and
    /// its descendants have stopped.
    async fn finish(
        self,
        receipt: Option<super::Receipt>,
        confirmed: bool,
        readers: impl Future<Output = Result<()>>,
    ) -> Result<()> {
        let code = receipt
            .as_ref()
            .and_then(|receipt| receipt.exit_code)
            .unwrap_or(143);
        // An ordinary exit, lost supervisor or expired lease cannot certify a pause.
        let code = if code == NATIVE_TURN_PAUSED
            && !(self.stop.pause.is_cancelled()
                && receipt
                    .as_ref()
                    .is_some_and(|r| r.stopped && !r.timed_out && r.signal.is_none()))
        {
            // The chat wrapper also handles ordinary Stop. Keep its failure
            // status on that path without issuing a pause receipt.
            1
        } else {
            code
        };
        let credential_error = self.credentials.clear().err();
        let closed = confirmed
            && credential_error.is_none()
            && matches!(
                tokio::time::timeout(Duration::from_secs(2), readers).await,
                Ok(Ok(()))
            );
        if !closed {
            self.poisoned.stop.cancel();
        }
        let no_spawn = closed
            && receipt.as_ref().is_some_and(|receipt| {
                receipt.stopped && receipt.exit_code.is_none() && receipt.signal.is_none()
            });
        let unstarted = if no_spawn {
            self.stop.unstarted_output.map(|data| Event::Output {
                turn_id: self.turn_id.clone(),
                stderr: false,
                data,
            })
        } else {
            None
        };
        let event = match closed {
            true => Event::TurnFinished {
                turn_id: self.turn_id,
                code,
                provider_never_started: no_spawn && self.resumed,
            },
            _ => Event::TurnFailed {
                turn_id: self.turn_id,
                message: if credential_error.is_some() {
                    "Managed provider credentials could not be cleared; environment fencing is required.".into()
                } else {
                    "Provider output did not finish before its deadline.".into()
                },
            },
        };
        let forwarding = async {
            if let Some(unstarted) = unstarted {
                self.events.send(unstarted).await?;
            }
            self.events.send(event).await
        };
        let delivered = matches!(
            tokio::time::timeout(Duration::from_secs(2), forwarding).await,
            Ok(Ok(()))
        );
        if !delivered {
            self.poisoned.stop.cancel();
        }
        if closed && delivered {
            Ok(())
        } else {
            Err(Error::unavailable(
                "Provider termination was not confirmed; environment fencing is required.",
            ))
        }
    }
}

async fn forward(
    mut stream: impl AsyncRead + Unpin,
    stderr: bool,
    turn_id: String,
    events: mpsc::Sender<Event>,
) -> Result<()> {
    let mut bytes = [0; 16384];
    loop {
        let count = stream.read(&mut bytes).await?;
        if count == 0 {
            return Ok(());
        }
        let event = Event::Output {
            turn_id: turn_id.clone(),
            stderr,
            data: STANDARD.encode(&bytes[..count]),
        };
        events
            .send(event)
            .await
            .map_err(|_| Error::unavailable("Provider output channel closed."))?;
    }
}

#[cfg(all(test, unix))]
mod credential_tests {
    use super::*;

    #[tokio::test]
    async fn backpressure_preserves_the_partial_frame_before_the_uid_diagnostic() {
        let (receiver, sender) = UnixStream::pair().unwrap();
        let size: libc::c_int = 4096;
        assert_eq!(
            unsafe {
                libc::setsockopt(
                    sender.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_SNDBUF,
                    (&raw const size).cast(),
                    std::mem::size_of_val(&size) as libc::socklen_t,
                )
            },
            0
        );

        let mut controller = ControllerWriter::new(sender.into_split().1);
        let event = Event::Output {
            turn_id: "turn".into(),
            stderr: false,
            data: "x".repeat(256 * 1024),
        };
        // Cancel only once the socket has accepted part of this frame.
        tokio::select! {
            result = controller.send(&event) => panic!("expected backpressure, got {result:?}"),
            result = receiver.readable() => result.unwrap(),
        }
        assert!(!controller.pending.is_empty());

        let poison = super::super::registry::Poison::default();
        poison.report(br#"{"uid":113}"#);
        let drain = async {
            let mut reader = BufReader::new(receiver);
            let output = wire::read(&mut reader).await.unwrap().unwrap();
            assert!(output == serde_json::to_value(event).unwrap());
            let diagnostic = wire::read(&mut reader).await.unwrap().unwrap();
            assert_eq!(
                diagnostic,
                serde_json::to_value(Event::ProcessUnstopped { uid: 113 }).unwrap()
            );
            assert!(wire::read(&mut reader).await.unwrap().is_none());
        };
        tokio::join!(controller.report_failure(&poison), drain);
    }

    #[tokio::test]
    async fn deadline_forwards_a_failure_reported_only_after_shutdown() {
        use super::super::channel::Channel;
        use crate::platform::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("helper");
        std::fs::write(
            &executable,
            r#"#!/bin/sh
read -r request <&3
read -r stop <&3
echo '{"uid":113}' >&3
exit 1
"#,
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (controller, workload) = UnixStream::pair().unwrap();
        let jobs = Registry::new(
            &executable,
            dir.path(),
            crate::process::Environment::new(),
            super::super::boot_ms().unwrap() + 1500,
        );
        let serving = tokio::spawn(serve(
            workload,
            serde_json::json!({ "id": "attempt" }),
            jobs,
            CancellationToken::new(),
            |_| unreachable!(),
        ));
        let (channel, mut events) = Channel::attach(controller);
        assert!(matches!(events.recv().await, Some(Event::Ready { .. })));
        let reply = channel
            .request(Request::StartJob {
                request_id: "job".into(),
                name: "test".into(),
                command: "true".into(),
            })
            .await
            .unwrap();
        assert!(matches!(reply, Event::JobStarted { .. }));
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(5), events.recv())
                .await
                .unwrap(),
            Some(Event::ProcessUnstopped { uid: 113 })
        ));
        assert!(serving.await.unwrap().is_err());
    }

    #[tokio::test]
    async fn a_running_job_keeps_the_environment_active_when_docker_is_unreachable() {
        use super::super::channel::Channel;
        use crate::platform::os::unix::fs::PermissionsExt;
        use std::sync::atomic::{AtomicBool, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("helper");
        std::fs::write(
            &executable,
            r#"#!/bin/sh
read -r request <&3
read -r stop <&3
echo '{"exitCode":0,"elapsedMs":1,"stopped":true,"timedOut":false,"logTail":"","logTruncated":false}' >&3
"#,
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
        let (controller, workload) = UnixStream::pair().unwrap();
        let jobs = Registry::new(
            &executable,
            dir.path(),
            crate::process::Environment::new(),
            super::super::boot_ms().unwrap() + 10_000,
        );
        let docker_ready = Arc::new(AtomicBool::new(false));
        let ready = docker_ready.clone();
        let serving = tokio::spawn(serve_with_activity(
            workload,
            serde_json::json!({ "id": "attempt", "backend": "native" }),
            jobs,
            CancellationToken::new(),
            |_| unreachable!(),
            move |_| {
                std::future::ready(if ready.load(Ordering::Relaxed) {
                    Ok(true)
                } else {
                    Err(Error::internal(
                        "error sending request for url (http://localhost/containers/json)",
                    ))
                })
            },
        ));
        let (channel, mut events) = Channel::attach(controller);
        assert!(matches!(events.recv().await, Some(Event::Ready { .. })));

        let idle = channel
            .request(Request::Activity {
                request_id: "idle".into(),
            })
            .await
            .unwrap();
        assert!(matches!(idle, Event::Refused { .. }));

        let started = channel
            .request(Request::StartJob {
                request_id: "job".into(),
                name: "test".into(),
                command: "true".into(),
            })
            .await
            .unwrap();
        assert!(matches!(started, Event::JobStarted { .. }));
        let busy = channel
            .request(Request::Activity {
                request_id: "busy".into(),
            })
            .await
            .unwrap();

        docker_ready.store(true, Ordering::Relaxed);
        let recovered = channel
            .request(Request::Activity {
                request_id: "recovered".into(),
            })
            .await
            .unwrap();

        channel
            .request(Request::Close {
                request_id: "close".into(),
            })
            .await
            .unwrap();
        serving.await.unwrap().unwrap();
        assert!(
            matches!(busy, Event::Activity { jobs: true, .. }),
            "{busy:?}"
        );
        assert!(matches!(
            recovered,
            Event::Activity {
                jobs: true,
                containers: true,
                ..
            }
        ));
    }

    #[tokio::test]
    async fn a_stalled_container_probe_cannot_hide_a_termination_failure() {
        use super::super::channel::Channel;
        let (controller, workload) = UnixStream::pair().unwrap();
        let jobs = Registry::new(
            std::path::Path::new("/unused"),
            std::path::Path::new("/"),
            crate::process::Environment::new(),
            super::super::boot_ms().unwrap() + 10_000,
        );
        let poison = jobs.poisoned();
        let probing = Arc::new(tokio::sync::Notify::new());
        let started = probing.clone();
        let serving = tokio::spawn(serve_with_activity(
            workload,
            serde_json::json!({ "id": "attempt" }),
            jobs,
            CancellationToken::new(),
            |_| unreachable!(),
            move |_| {
                started.notify_one();
                std::future::pending()
            },
        ));
        let (channel, mut events) = Channel::attach(controller);
        assert!(matches!(events.recv().await, Some(Event::Ready { .. })));
        let query = tokio::spawn(async move {
            channel
                .request(Request::Activity {
                    request_id: "probe".into(),
                })
                .await
        });
        tokio::time::timeout(Duration::from_secs(2), probing.notified())
            .await
            .unwrap();
        poison.report(br#"{"uid":113}"#);
        assert!(matches!(
            events.recv().await,
            Some(Event::ProcessUnstopped { uid: 113 })
        ));
        assert!(serving.await.unwrap().is_err());
        assert!(query.await.unwrap().is_err());
    }

    #[tokio::test]
    async fn stopped_launch_reports_that_the_provider_wrapper_never_started() {
        let directory = tempfile::tempdir().unwrap();
        let plan = serde_json::json!({
            "chat": { "provider": "antigravity", "attemptId": "execution", "execution": { "messageId": "input" } },
        });
        let stop = TurnStop {
            unstarted_output: unstarted_turn_output(&plan),
            ..TurnStop::default()
        };
        stop.cancel.cancel();
        let launch = Launch {
            program: "/bin/false".into(),
            args: Vec::new(),
            cwd: directory.path().into(),
            environment: crate::process::Environment::new(),
            prompt: String::new(),
        };
        let (events, mut output) = mpsc::channel(4);
        let poisoned = super::super::registry::Poison::default();
        let turn = spawn_turn(
            (launch, TurnCredentials(None)),
            (&std::env::current_exe().unwrap(), false),
            (
                super::super::request::boot_ms().unwrap() + 5000,
                None,
                None,
                None,
            ),
            "provider-turn".into(),
            events,
            stop,
            poisoned.clone(),
        )
        .unwrap();

        turn.await.unwrap().unwrap();

        let Some(Event::Output {
            turn_id,
            data,
            stderr: false,
        }) = output.recv().await
        else {
            panic!("expected unstarted provider proof");
        };
        assert_eq!(turn_id, "provider-turn");
        let proof: Value = serde_json::from_slice(&STANDARD.decode(data).unwrap()).unwrap();
        assert_eq!(proof["attemptId"], "execution");
        assert_eq!(proof["messageId"], "input");
        assert_eq!(proof["inputNeverStarted"], true);
        assert!(matches!(
            output.recv().await,
            Some(Event::TurnFinished { code: 143, .. })
        ));
        assert!(!poisoned.stop.is_cancelled());
    }

    #[test]
    fn manages_claude_credentials_after_switching_a_retained_firecracker_home() {
        use crate::platform::os::unix::fs::PermissionsExt;

        let root = tempfile::tempdir().unwrap();
        let codex = root.path().join(".codex");
        std::fs::create_dir(&codex).unwrap();
        std::fs::write(codex.join("session"), b"saved").unwrap();
        let claude = root.path().join(".claude");
        let launch = Launch {
            program: String::new(),
            args: vec![],
            cwd: root.path().into(),
            environment: [("CLAUDE_CONFIG_DIR".into(), claude.to_str().unwrap().into())].into(),
            prompt: String::new(),
        };
        let plan = serde_json::json!({
            "backend": "firecracker",
            "chat": {"provider": "claude", "claudeManagedAuth": true}
        });

        let guard = TurnCredentials::capture(&plan, &launch).unwrap();
        assert_eq!(
            std::fs::metadata(&claude).unwrap().permissions().mode() & 0o777,
            0o700
        );
        std::fs::write(claude.join(".credentials.json"), b"managed").unwrap();
        std::fs::write(claude.join("session"), b"continued").unwrap();
        guard.clear().unwrap();
        assert!(!claude.join(".credentials.json").exists());
        assert_eq!(std::fs::read(claude.join("session")).unwrap(), b"continued");
        assert_eq!(std::fs::read(codex.join("session")).unwrap(), b"saved");
    }

    #[test]
    fn managed_credentials_clear_the_pinned_directory_and_preserve_unmanaged_files() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("credentials");
        std::fs::create_dir(&directory).unwrap();
        let launch = Launch {
            program: String::new(),
            args: vec![],
            cwd: root.path().into(),
            environment: crate::process::Environment::new(),
            prompt: String::new(),
        };
        let mut plan = serde_json::json!({"chat":{"claudeManagedAuth":true,"claudeCredentialsDirectory":directory}});
        let guard = TurnCredentials::capture(&plan, &launch).unwrap();
        std::fs::write(directory.join(".credentials.json"), "managed").unwrap();
        let moved = root.path().join("moved");
        std::fs::rename(&directory, &moved).unwrap();
        std::fs::create_dir(&directory).unwrap();
        std::fs::write(directory.join(".credentials.json"), "replacement").unwrap();
        assert!(guard.clear().is_err());
        assert!(!moved.join(".credentials.json").exists());
        assert_eq!(
            std::fs::read_to_string(directory.join(".credentials.json")).unwrap(),
            "replacement"
        );
        plan["chat"]["claudeManagedAuth"] = false.into();
        TurnCredentials::capture(&plan, &launch)
            .unwrap()
            .clear()
            .unwrap();
        assert!(directory.join(".credentials.json").exists());
        std::fs::write(moved.join(".credentials.json"), "managed-again").unwrap();
        drop(guard);
        assert!(!moved.join(".credentials.json").exists());
    }
}
