//! Runs one attempt: its files, its process tree and its control channel.
use super::{
    super::{layout, storage},
    controller::Controller,
    directory, disk,
    ingress::Admission,
    paths::{Locations, Paths, spelled},
    seed, tools,
};
use crate::{
    background_jobs::{
        Outcome,
        channel::Channel,
        controller::{Control, NATIVE_RECOVERY_REFUSAL_FILE, record_native_recovery_refusal},
        protocol::{
            CONTROL_INTERRUPTED, Event, NATIVE_RECOVERY_ADMISSION_REFUSED, Request,
            invalid_control_frame,
        },
    },
    error::{Error, Result},
    microvm::mcp,
    nodes::disk_capacity::{native_preparation_refused, preparation_detail},
    platform::{
        job::{Job, Limits},
        net::{UnixListener, UnixStream},
        process,
    },
    skills::private_dir,
    validation::text,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{io::AsyncReadExt, process::Child, sync::mpsc};
use tokio_util::{sync::CancellationToken, task::AbortOnDropHandle};

/// The chat plan fields where coding agents carry MCP server URLs.
const MCP_FIELDS: [&str; 5] = [
    "codexConfig",
    "claudeMcps",
    "opencodeConfig",
    "antigravityMcp",
    "args",
];

const STOPPED: i32 = 143;
const CONNECT: Duration = Duration::from_secs(30);
/// The environment stops its engine and jobs within this time, then exits.
const STOP_GRACE: Duration = Duration::from_secs(12);
const OUTPUT_DRAIN: Duration = Duration::from_secs(5);

/// The control channel of an environment, and where its plan is.
const CONTROL_ENV: &str = "CAIRN_CONTROL_SOCKET";
const PLAN_ENV: &str = "CAIRN_PLAN_FILE";

/// Called by the environment process: its channel and its plan.
pub async fn connect() -> Result<(UnixStream, Value)> {
    let path = |name| {
        std::env::var_os(name)
            .map(PathBuf::from)
            .ok_or_else(|| Error::bad("This command is started by the node service."))
    };
    let plan = serde_json::from_slice(&tokio::fs::read(path(PLAN_ENV)?).await?)?;
    let stream = UnixStream::connect(path(CONTROL_ENV)?).await?;
    Ok((stream, plan))
}

/// Where an attempt finds its files on this computer.
pub(super) fn locations(controller: &Controller, run: &str) -> Result<Locations> {
    let view = directory::view(&controller.state, run)?;
    Ok(Locations {
        home: view.home,
        workspace: view.workspace,
        output: view.output,
        temporary: directory::temporary(&controller.state, run)?,
        inbox: controller.data.join("runs").join(run).join("chat-input"),
        executable: std::env::current_exe()?,
    })
}

/// Files that exist only while an attempt runs.
struct AttemptFiles([PathBuf; 2]);

impl Drop for AttemptFiles {
    fn drop(&mut self) {
        for file in &self.0 {
            let _ = std::fs::remove_file(file);
        }
    }
}

impl Paths {
    /// Makes a plan of the manager usable here, for a first or a later turn.
    pub fn localize(&self, plan: &mut Value) {
        self.rewrite(plan);
        // Both name features that only a Linux project quota can provide.
        if let Some(plan) = plan.as_object_mut() {
            plan.remove("nativeStartupGuard");
            plan.remove("nativeResumeQuotaRequired");
        }
    }
}

impl Controller {
    pub async fn execute(
        &self,
        id: &str,
        plan: &Value,
        stop: CancellationToken,
        control: Control,
    ) -> Result<i32> {
        if crate::execution::Sandbox::is_read_only(&plan["sandbox"]) {
            return Err(Error::conflict(
                "Windows nodes cannot protect a read-only workspace. Use a Linux node for this agent.",
            ));
        }
        let run = text(plan, "runId");
        let bundle = tools::bundle(text(plan, "runtimeId"))?;
        let at = locations(self, run)?;
        let paths = Arc::new(Paths::new(plan, &at)?);
        let stage = self.data.join("runs").join(run).join("home");
        let prepared = self.prepare(plan, &stage, &at, &stop).await;
        if stop.is_cancelled() {
            return Ok(STOPPED);
        }
        let bindings = match prepared {
            Ok(bindings) => bindings,
            Err(error) => {
                self.record_capacity_refusal(id, plan, &error).await?;
                return Err(error);
            }
        };

        let provider = stage.join(crate::nodes::workspace::provider_home(plan));
        let mut plan = plan.clone();
        paths.localize(&mut plan);
        if plan["chat"]["provider"] == "claude" {
            plan["chat"]["claudeCredentialsDirectory"] = spelled(&provider).into();
        }
        plan["nativeBuildJobs"] = self.build_jobs(&plan).await.into();
        let relay_stop = stop.child_token();
        let _relay = relay_stop.clone().drop_guard();
        let channel = stage.join(mcp::SOCKET);
        serve_mcp(&mut plan, channel.clone(), relay_stop).await?;
        let auth = provider.join("cairn-auth.sock");
        if plan["chat"].is_object() {
            wait_for([&auth, &channel]).await;
        }

        control.bind_native_files(&bindings).await?;
        let plan_file = self.file(id, "plan.json");
        let socket = self.file(id, "control.sock");
        // The plan holds credentials, so a failed start must not leave it either.
        let _files = AttemptFiles([plan_file.clone(), socket.clone()]);
        super::super::atomic_write(&plan_file, &serde_json::to_vec(&plan)?).await?;
        let listener = UnixListener::bind(&socket)?;
        let mut environment = tools::environment(&bundle, &at.home, &at.temporary)?;
        for (name, path) in [
            (CONTROL_ENV, &socket),
            (PLAN_ENV, &plan_file),
            ("CAIRN_AUTH_SOCKET", &auth),
        ] {
            environment.insert(name.into(), path.to_string_lossy().into_owned());
        }

        let limits = Limits {
            cpu: plan["resources"]["cpu"].as_u64().unwrap_or(1) as u32,
            memory_bytes: plan["resources"]["memoryMiB"]
                .as_u64()
                .unwrap_or(0)
                .saturating_mul(disk::MIB) as usize,
        };
        // Remote Desktop's fair share scheduling, for example, excludes CPU limits.
        let job = Job::new(Some(limits)).map_err(|error| {
            Error::conflict(format!(
                "Windows refused the CPU and memory limits of this conversation: {error}"
            ))
        })?;
        if stop.is_cancelled() || self.lease(id).await.is_none() {
            return Ok(STOPPED);
        }
        if let Some(attempt) = self.active.lock().await.get_mut(id) {
            attempt.paths = Some(paths);
        }
        let mut command = tokio::process::Command::new(std::env::current_exe()?);
        command
            .arg("environment-entry")
            .env_clear()
            .envs(&environment)
            .current_dir(&at.workspace)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = process::spawn_in(&mut command, &job)?;

        let code = self
            .run_environment(id, &plan, &mut child, listener, control, &stop)
            .await;
        stop.cancel();
        // Nothing may still write to these files when the attempt is released.
        terminate(id, &job).await;
        let _ = child.wait().await;
        code
    }

    /// Follows the environment until it exits, and collects its last output.
    async fn run_environment(
        &self,
        id: &str,
        plan: &Value,
        child: &mut Child,
        listener: UnixListener,
        control: Control,
        stop: &CancellationToken,
    ) -> Result<i32> {
        let mut out = self.collect(id, false, child.stdout.take());
        let mut err = self.collect(id, true, child.stderr.take());
        let events = self.serve_environment(id, plan, listener, control.clone(), stop);
        tokio::pin!(events);
        let mut limits = tokio::time::interval(Duration::from_secs(5));
        let mut finished: Option<Result<()>> = None;
        let mut closing: Option<tokio::time::Instant> = None;
        let mut close = Box::pin(async {
            let request = Request::Close {
                request_id: crate::config::id(),
            };
            let _ = tokio::time::timeout(Duration::from_secs(2), control.request(request)).await;
        });
        let mut closed = false;
        let code = loop {
            let deadline = closing.unwrap_or_else(tokio::time::Instant::now);
            tokio::select! {
                status = child.wait() => break status?.code().unwrap_or(STOPPED),
                () = stop.cancelled(), if closing.is_none() => {
                    closing = Some(tokio::time::Instant::now() + STOP_GRACE);
                }
                () = &mut close, if closing.is_some() && !closed => closed = true,
                () = tokio::time::sleep_until(deadline), if closing.is_some() => break STOPPED,
                result = &mut events, if finished.is_none() => {
                    if result.is_err() {
                        stop.cancel();
                    }
                    finished = Some(result);
                }
                _ = limits.tick(), if closing.is_none() => {
                    if let Some(usage) = self.over_budget().await {
                        self.record_stop(id, "node_disk_limit", usage).await;
                        stop.cancel();
                    }
                }
            }
        };
        // The last events were written before the environment exited.
        let result = match finished {
            Some(result) => result,
            None => tokio::time::timeout(Duration::from_secs(2), &mut events)
                .await
                .unwrap_or(Ok(())),
        };
        for reader in [&mut out, &mut err] {
            let _ = tokio::time::timeout(OUTPUT_DRAIN, reader).await;
        }
        result?;
        Ok(if closing.is_some() { STOPPED } else { code })
    }

    async fn over_budget(&self) -> Option<Value> {
        let (node, _) = self.measured("").await;
        let limit = self.disk_limit().await;
        node.filter(|bytes| *bytes > limit)
            .map(|bytes| json!({ "nodeBytes": bytes, "nodeLimitBytes": limit }))
    }

    fn collect(
        &self,
        id: &str,
        stderr: bool,
        stream: Option<impl tokio::io::AsyncRead + Send + Unpin + 'static>,
    ) -> AbortOnDropHandle<()> {
        let (controller, id) = (self.clone(), id.to_owned());
        AbortOnDropHandle::new(tokio::spawn(async move {
            let Some(mut stream) = stream else { return };
            let mut buffer = vec![0; 65_536];
            while let Ok(count) = stream.read(&mut buffer).await {
                if count == 0 {
                    break;
                }
                // A full log must not block the process that is still writing.
                let _ = controller.append(&id, stderr, &buffer[..count], true).await;
            }
        }))
    }

    async fn build_jobs(&self, plan: &Value) -> u64 {
        let budget = self.budget.lock().await;
        let share = u64::from(budget.limits.cpu) / budget.slots.max(1) as u64;
        let allocated = plan["resources"]["cpu"].as_u64().unwrap_or(1);
        allocated.min(share).max(1)
    }

    /// Fills the durable directories under the node's disk budget.
    async fn prepare(
        &self,
        plan: &Value,
        stage: &Path,
        at: &Locations,
        stop: &CancellationToken,
    ) -> Result<Vec<layout::Binding>> {
        let run = text(plan, "runId");
        let _staging = storage::lock_staging_after_release(&self.state, run, stop).await?;
        let retained = layout::data_root(&self.state);
        private_dir(&layout::directory(&self.state, run)?).await?;
        private_dir(&layout::workload(&self.state, run)?).await?;
        let policy = crate::storage::policy::for_node(&plan["storage"]["policy"])?;
        let limit = self.disk_limit().await;
        let admission = Admission::new(
            &self.data,
            &self.state,
            &retained,
            &self.state,
            limit,
            &policy,
        )?;
        let budget = disk::available(limit, admission.sampled_usage());
        let credit = Arc::new(Mutex::new(seed::Credit::new(admission, stop.clone())));

        seed::initialize(&self.state, plan, budget, &credit).await?;
        seed::reset_temporary(&at.temporary).await?;
        private_dir(&at.inbox).await?;
        let bindings = seed::install_home(stage, &at.home, &credit).await?;
        disk::forget_usage(&self.state);
        Ok(bindings)
    }

    /// Tells the manager that a recovered turn needs more space, not a retry.
    async fn record_capacity_refusal(&self, id: &str, plan: &Value, error: &Error) -> Result<()> {
        let refused =
            native_preparation_refused(error.status, Some(&error.message), error.code.as_deref());
        if !refused || !plan["nativeRecoveryBeforeBootMs"].is_u64() {
            return Ok(());
        }
        record_native_recovery_refusal(
            &self.file(id, NATIVE_RECOVERY_REFUSAL_FILE),
            id,
            text(plan, "turnId"),
            &preparation_detail(&error.message, error.disk_shortfall_bytes),
            true,
        )
        .await
    }

    async fn serve_environment(
        &self,
        id: &str,
        plan: &Value,
        listener: UnixListener,
        control: Control,
        stop: &CancellationToken,
    ) -> Result<()> {
        let result = self
            .environment(id, plan, &listener, control.clone(), stop)
            .await;
        if let Err(error) = &result {
            control.fail_with(error.clone()).await;
        }
        result
    }

    async fn environment(
        &self,
        id: &str,
        plan: &Value,
        listener: &UnixListener,
        control: Control,
        stop: &CancellationToken,
    ) -> Result<()> {
        let (stream, ()) = tokio::time::timeout(CONNECT, listener.accept())
            .await
            .map_err(|_| Error::timeout("Execution environment did not connect."))??;
        let (channel, mut events, _reader) = Channel::attach_native(stream);
        let ready = tokio::time::timeout(CONNECT, events.recv())
            .await
            .map_err(|_| Error::timeout("Execution environment did not become ready."))?;
        let Some(Event::Ready {
            attempt_id,
            generation,
        }) = ready
        else {
            return Err(if ready.is_none() {
                channel.disconnect_error()
            } else {
                Error::bad_gateway("Invalid environment readiness.")
            });
        };
        if attempt_id != id {
            return Err(Error::forbidden("Environment attempt does not match."));
        }
        control.canonical_plan(plan.clone()).await;
        control.attach(channel.clone(), generation).await?;
        if !self.begin_first_turn(id, plan, &control, stop).await? {
            return Ok(());
        }
        self.follow(id, &control, &channel, &mut events).await
    }

    /// Returns `false` when the attempt stopped before its turn was sent.
    async fn begin_first_turn(
        &self,
        id: &str,
        plan: &Value,
        control: &Control,
        stop: &CancellationToken,
    ) -> Result<bool> {
        let turn = plan["turnId"]
            .as_str()
            .ok_or_else(|| Error::bad("Missing provider turn identity."))?;
        let recovery = plan["nativeRecoveryBeforeBootMs"].as_u64();
        let mut start = Request::ResumeTurn {
            request_id: format!("start-{turn}"),
            turn_id: turn.into(),
            plan: plan.clone(),
        };
        let reply = if let Some(cutoff) = recovery {
            let refused = |message: &str| {
                Error::coded(409, NATIVE_RECOVERY_ADMISSION_REFUSED, message.to_owned())
            };
            let boot = text(plan, "nativeRecoveryBootId");
            let Some(until) = self.continuation_deadline(id, boot, cutoff).await else {
                self.record_no_start(id, turn).await?;
                return Err(refused(
                    "The continuation deadline passed before the environment was ready.",
                ));
            };
            if let Request::ResumeTurn { plan, .. } = &mut start {
                plan["resumeBeforeBootMs"] = until.into();
            }
            let stopped = || stop.is_cancelled();
            let reply = control
                .resume_with_storage_gate(start, &stopped, std::future::ready(Ok(None)))
                .await;
            if stop.is_cancelled() && reply.is_err() {
                self.record_no_start(id, turn).await?;
                return Ok(false);
            }
            reply?
        } else {
            tokio::select! {
                () = stop.cancelled() => return Ok(false),
                reply = control.request(start) => reply?,
            }
        };
        if let Event::Refused { message, .. } = self.retain_refusal(id, turn, reply).await? {
            return Err(if recovery.is_some() {
                Error::coded(
                    409,
                    NATIVE_RECOVERY_ADMISSION_REFUSED,
                    "The native environment refused the recovered turn before provider startup.",
                )
            } else {
                Error::unavailable(message)
            });
        }
        Ok(true)
    }

    /// Records a refusal by the environment, which proves that no turn started.
    pub async fn retain_refusal(&self, id: &str, turn: &str, reply: Event) -> Result<Event> {
        let Event::TurnRefused {
            request_id,
            turn_id,
            message,
        } = reply
        else {
            return Ok(reply);
        };
        if turn_id != turn {
            return Err(invalid_control_frame());
        }
        self.record_no_start(id, turn).await?;
        Ok(Event::Refused {
            request_id,
            message,
        })
    }

    async fn follow(
        &self,
        id: &str,
        control: &Control,
        channel: &Channel,
        events: &mut mpsc::Receiver<Event>,
    ) -> Result<()> {
        while let Some(event) = events.recv().await {
            let interrupted = match event {
                Event::TurnStarted { turn_id } => {
                    let observed = tokio::time::Instant::now();
                    self.turn_started(id, control, &turn_id, observed).await?;
                    continue;
                }
                Event::Output { stderr, data, .. } => {
                    let bytes = STANDARD.decode(data).map_err(Error::internal)?;
                    self.append(id, stderr, &bytes, true).await?;
                    continue;
                }
                Event::TurnFinished {
                    turn_id,
                    code,
                    provider_never_started,
                } => {
                    if provider_never_started {
                        self.record_no_start(id, &turn_id).await?;
                    }
                    self.turn_finished(id, control, &turn_id, code).await?;
                    continue;
                }
                Event::ProcessUnstopped { uid } => {
                    let _ = control.unstopped_uid.set(uid);
                    crate::runner::TerminalReason::UnstoppedProcess(uid).message()
                }
                Event::TurnFailed { message, .. }
                | Event::JobChanged {
                    outcome: Outcome::Unknown { message },
                    ..
                } => message,
                _ => continue,
            };
            return Err(Error::coded(502, CONTROL_INTERRUPTED, interrupted));
        }
        channel.finish_native()
    }
}

/// Ends the whole tree. The attempt keeps its files until that is confirmed.
async fn terminate(id: &str, job: &Job) {
    let mut reported = false;
    loop {
        let empty = job.kill(STOPPED as u32).and_then(|()| job.active());
        match empty {
            Ok(0) => return,
            Ok(_) => {}
            Err(error) if !reported => {
                reported = true;
                tracing::error!(attempt = id, %error, "Native workload termination is unconfirmed");
            }
            Err(_) => {}
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Ends as soon as either side closes. A pipe has no half-close that could tell
/// the server about a request which its client gave up, and HTTP clients keep
/// their side open while they wait for a response.
async fn relay(client: &mut tokio::net::TcpStream, server: &mut UnixStream) {
    use tokio::io::AsyncWriteExt as _;

    let (mut requests, mut responses) = client.split();
    let (mut source, mut sink) = tokio::io::split(server);
    tokio::select! {
        _ = tokio::io::copy(&mut requests, &mut sink) => {}
        _ = tokio::io::copy(&mut source, &mut responses) => {
            let _ = responses.shutdown().await;
        }
    }
}

/// Engines connect to a loopback port that this service relays to the run's own
/// MCP channel.
async fn serve_mcp(plan: &mut Value, channel: PathBuf, stop: CancellationToken) -> Result<()> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://127.0.0.1:{}", listener.local_addr()?.port());
    for field in MCP_FIELDS {
        if let Some(value) = plan["chat"].get_mut(field) {
            mcp::replace_origin(value, &origin);
        }
    }
    if let Some(value) = plan.get_mut("args") {
        mcp::replace_origin(value, &origin);
    }
    plan["mcpEnv"][crate::plugins::cli::ORIGIN_ENV] = origin.into();
    tokio::spawn(async move {
        let _ = crate::microvm::listener::serve(
            || listener.accept(),
            |(mut client, _)| {
                let channel = channel.clone();
                async move {
                    if let Ok(mut server) = UnixStream::connect(channel).await {
                        relay(&mut client, &mut server).await;
                    }
                }
            },
            mcp::CONNECTIONS,
            stop,
        )
        .await;
    });
    Ok(())
}

async fn wait_for(sockets: [&Path; 2]) {
    let _ = tokio::time::timeout(Duration::from_secs(3), async {
        while !sockets.iter().all(|socket| socket.exists()) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{io::AsyncWriteExt as _, net::TcpStream};

    #[tokio::test]
    async fn a_client_that_leaves_ends_its_request_and_others_get_whole_responses() {
        let root = tempfile::tempdir().unwrap();
        let channel = root.path().join("mcp.sock");
        let manager = UnixListener::bind(&channel).unwrap();
        let stop = CancellationToken::new();
        let _stopping = stop.clone().drop_guard();
        let mut plan = json!({});
        serve_mcp(&mut plan, channel, stop).await.unwrap();
        let origin = plan["mcpEnv"][crate::plugins::cli::ORIGIN_ENV]
            .as_str()
            .unwrap();
        let address = origin.strip_prefix("http://").unwrap();

        let mut client = TcpStream::connect(address).await.unwrap();
        client.write_all(b"request").await.unwrap();
        let (mut request, ()) = manager.accept().await.unwrap();
        let mut bytes = [0; 7];
        request.read_exact(&mut bytes).await.unwrap();
        assert_eq!(&bytes, b"request");
        drop(client);
        let ended = tokio::time::timeout(Duration::from_secs(5), request.read(&mut bytes)).await;
        assert_eq!(ended.unwrap().unwrap(), 0);

        let mut client = TcpStream::connect(address).await.unwrap();
        client.write_all(b"request").await.unwrap();
        let (mut request, ()) = manager.accept().await.unwrap();
        request.read_exact(&mut bytes).await.unwrap();
        let response = vec![7; 300_000];
        request.write_all(&response).await.unwrap();
        request.shutdown().await.unwrap();
        drop(request);
        let mut received = Vec::new();
        client.read_to_end(&mut received).await.unwrap();
        assert!(received == response);
    }
}
