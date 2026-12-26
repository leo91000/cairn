//! The Windows service that installs, supervises and updates this node.
//!
//! It runs from a stable copy of the binary and starts the node from the release
//! that its manager approved. `deploy/nodes/native-install.ps1` registers it.
mod log;

use super::{super::host_release, tools};
use crate::{
    error::{Error, Result},
    nodes::connector,
    platform::{job::Job, process, service},
    process::Environment,
};
use host_release::{BINARY, CANDIDATE, Download, PROTOCOL, Release, Store};
use log::Log;
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::process::{Child, ChildStdin};
use tokio_util::sync::CancellationToken;

/// Set for the node process, which then stops once its input closes.
const SUPERVISED_ENV: &str = "CAIRN_SUPERVISED";

const USAGE: &str =
    "Use node-service install <manager-origin> <directory> or node-service run <directory>.";

const RELEASE_INTERVAL: Duration = Duration::from_secs(15);
const FAILURE_INTERVAL: Duration = Duration::from_secs(300);
const FIRST_RETRY: Duration = Duration::from_secs(3);
const DRAIN: Duration = Duration::from_secs(280);
/// The controller gives running conversations 30 seconds to stop.
const NODE_STOP: Duration = Duration::from_secs(45);
/// Antivirus software can delay the first start of a new program.
const NODE_START: Duration = Duration::from_secs(120);
const PROBE: Duration = Duration::from_secs(90);
const GATEWAY_RESTART: Duration = Duration::from_secs(5);

/// Runs `node-service`. The service manager's dispatcher blocks this thread.
pub fn command(arguments: &[String]) -> Result<()> {
    let runtime = || {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
    };
    match arguments {
        [action, manager, root] if action == "install" => {
            let host = Host::new(root)?;
            runtime()?.block_on(host.install(manager))
        }
        [action, root] if action == "run" => {
            let host = Host::new(root)?;
            let runtime = runtime()?;
            service::run(move |stop| {
                let result = runtime.block_on(host.run(&stop));
                runtime.shutdown_timeout(Duration::from_secs(2));
                match result {
                    Ok(()) => 0,
                    Err(error) => {
                        host.log
                            .write(&format!("Service stopped: {}", error.message));
                        1
                    }
                }
            })
            .map_err(|_| Error::bad("Windows must start this command as the CairnNode service."))
        }
        _ => Err(Error::bad(USAGE)),
    }
}

/// Stops the node when its service asks for it or disappears. A service has no
/// console through which it could send a stop request.
pub fn follow_supervisor(stop: &CancellationToken) {
    if std::env::var_os(SUPERVISED_ENV).is_none() {
        return;
    }
    let stop = stop.clone();
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin(), &mut std::io::sink());
        stop.cancel();
    });
}

struct Host {
    root: PathBuf,
    store: Store,
    client: reqwest::Client,
    log: Log,
}

/// The node process, and the job that ends every process it started.
struct Node {
    child: Child,
    input: Option<ChildStdin>,
    job: Job,
}

impl Node {
    fn exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    async fn stop(&mut self) {
        // Closing its input is the stop request.
        self.input.take();
        if tokio::time::timeout(NODE_STOP, self.child.wait())
            .await
            .is_err()
        {
            let _ = self.job.kill(1);
            let _ = self.child.wait().await;
        }
    }
}

/// Downloads and first starts of programs can outlast the stop of the service.
async fn unless_stopped<T>(
    stop: &CancellationToken,
    work: impl Future<Output = Result<T>>,
) -> Result<T> {
    tokio::select! {
        () = stop.cancelled() => Err(Error::unavailable("The service is stopping.")),
        result = work => result,
    }
}

/// Worth repeating soon: the network or the manager failed, not the release.
fn transient(error: &Error) -> bool {
    matches!(error.status, 408 | 429 | 502..=504)
}

fn unreachable(error: &reqwest::Error) -> Error {
    // The error can name the address of the manager, but never a credential.
    Error::unavailable(if error.is_timeout() {
        "The manager did not answer in time."
    } else {
        "Cannot reach the manager."
    })
}

impl Host {
    fn new(root: &str) -> Result<Self> {
        let root = PathBuf::from(root);
        if !root.is_absolute() {
            return Err(Error::bad(
                "Use an absolute directory for the Cairn service.",
            ));
        }
        let client = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(30))
            .build()
            .map_err(Error::internal)?;
        Ok(Self {
            store: Store::new(&root),
            log: Log::new(root.join("logs")),
            root,
            client,
        })
    }

    fn identity(&self) -> PathBuf {
        self.root.join("data").join("node")
    }

    fn state(&self) -> PathBuf {
        self.root.join("state")
    }

    fn pending(&self) -> PathBuf {
        self.root.join("update-pending")
    }

    fn token(&self) -> Result<String> {
        let identity: Value =
            serde_json::from_slice(&std::fs::read(self.identity().join("identity.json"))?)?;
        identity["token"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| Error::bad("Missing node credential."))
    }

    async fn install(&self, manager: &str) -> Result<()> {
        let manager = connector::master(manager)?;
        for directory in [
            self.identity(),
            super::super::data_path(&self.state()),
            self.store.versions(),
        ] {
            std::fs::create_dir_all(directory)?;
        }
        let settings = serde_json::to_vec(&json!({
            "manager": manager.as_str(),
        }))?;
        let enrolled = self.identity().join("identity.json").is_file();
        if enrolled {
            println!("This computer is already enrolled; its service is being repaired.");
            let token = self.token()?;
            self.repair(&manager, &Access::Token(&token)).await?;
        } else {
            let code = crate::process::read_bounded(tokio::io::stdin(), 256).await?;
            let code = String::from_utf8_lossy(&code)
                // PowerShell can put a byte order mark before piped text.
                .trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}')
                .to_owned();
            if code.len() != 43 {
                return Err(Error::bad("Invalid enrollment code."));
            }
            let access = Access::Code(&code);
            println!("Downloading Cairn and its coding agents…");
            let release = self.latest(&manager, &access).await?;
            let directory = self.prepare(&manager, &release, &access).await?;
            println!("Checking the coding agents…");
            self.probe(&directory).await?;
            // An identity must imply an installed release.
            self.store.select(&directory).await?;
            self.enroll(&manager, &directory, &code).await?;
        }
        crate::skills::atomic_write(&self.root.join("settings.json"), &settings).await
    }

    async fn enroll(&self, manager: &url::Url, directory: &Path, code: &str) -> Result<()> {
        use tokio::io::AsyncWriteExt;

        let mut child = tokio::process::Command::new(directory.join(BINARY))
            .arg("node-enroll")
            .arg(manager.as_str())
            .arg(self.identity())
            .envs(self.environment(directory)?)
            .stdin(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let mut input = child.stdin.take().expect("piped input");
        input.write_all(code.as_bytes()).await?;
        drop(input);
        if !child.wait().await?.success() {
            return Err(Error::bad("This computer could not be enrolled."));
        }
        Ok(())
    }

    fn environment(&self, directory: &Path) -> Result<Environment> {
        let release = Release::read(directory)?;
        let path = |path: PathBuf| path.to_string_lossy().into_owned();
        Ok(Environment::from([
            ("DATA_DIR".into(), path(self.root.join("data"))),
            ("RUNNER_STATE_DIR".into(), path(self.state())),
            ("RUNNER_URL".into(), "http://127.0.0.1:4311".into()),
            ("CAIRN_NODE_BACKEND".into(), "native".into()),
            ("CAIRN_NATIVE_TOOLS".into(), path(directory.join("tools"))),
            ("APP_RUNTIME_ID".into(), release.runtime_id),
            (SUPERVISED_ENV.into(), "1".into()),
        ]))
    }

    async fn request(
        &self,
        manager: &url::Url,
        operation: &str,
        mut body: Value,
        access: &Access<'_>,
    ) -> Result<reqwest::Response> {
        let url = manager
            .join("internal/nodes/")
            .and_then(|url| url.join(operation))
            .map_err(Error::internal)?;
        let mut request = self.client.post(url);
        match access {
            Access::Code(code) => body["code"] = (*code).into(),
            Access::Token(token) => request = request.bearer_auth(token),
        }
        let response = request
            .json(&body)
            .send()
            .await
            .map_err(|error| unreachable(&error))?;
        let status = response.status();
        if !status.is_success() {
            // Only this contract says why; other bodies are not shown.
            let refusal = response.json::<Value>().await.unwrap_or_default();
            let reason = refusal["error"]
                .as_str()
                .map(|reason| reason.chars().take(300).collect::<String>())
                .unwrap_or_default();
            return Err(Error::new(
                status.as_u16(),
                format!("The manager refused {operation} ({status}). {reason}"),
            ));
        }
        Ok(response)
    }

    async fn latest(&self, manager: &url::Url, access: &Access<'_>) -> Result<Release> {
        let body = json!({
            "os": "windows",
            "nativeHostProtocol": PROTOCOL,
        });
        let response = self
            .request(manager, "native-release", body, access)
            .await?;
        let release: Release = response
            .json()
            .await
            .map_err(|_| Error::bad("Invalid Windows release metadata."))?;
        release.validate()
    }

    async fn download(
        &self,
        manager: &url::Url,
        operation: &str,
        mut output: Download,
        access: &Access<'_>,
    ) -> Result<()> {
        let body = json!({
            "os": "windows",
        });
        let mut response = self.request(manager, operation, body, access).await?;
        while let Some(chunk) = response
            .chunk()
            .await
            .map_err(|error| unreachable(&error))?
        {
            output = tokio::task::spawn_blocking(move || {
                output.write(&chunk)?;
                Ok::<_, Error>(output)
            })
            .await
            .map_err(Error::internal)??;
        }
        output.finish()
    }

    /// Returns a verified release directory, downloading it when needed.
    async fn prepare(
        &self,
        manager: &url::Url,
        release: &Release,
        access: &Access<'_>,
    ) -> Result<PathBuf> {
        let destination = self.store.destination(release);
        if destination.is_dir() {
            let (directory, release) = (destination.clone(), release.clone());
            let intact = blocking(move || host_release::verify(&directory, &release)).await;
            match intact {
                Ok(()) => return Ok(destination),
                Err(error) => {
                    self.log
                        .write(&format!("Replacing a release: {}", error.message));
                    let directory = destination.clone();
                    blocking(move || Ok(crate::platform::fs::remove_tree(&directory)?)).await?;
                }
            }
        }
        let store = Store::new(&self.root);
        blocking(move || store.remove_candidates()).await?;
        let candidate = tempfile::Builder::new()
            .prefix(CANDIDATE)
            .tempdir_in(self.store.versions())?;
        let binary = Download::create(
            &candidate.path().join(BINARY),
            release.size,
            &release.sha256,
        )?;
        self.download(manager, "native-binary", binary, access)
            .await?;
        let archive = candidate.path().join("tools.zip");
        let tools = Download::create(&archive, release.tools_size, &release.tools_sha256)?;
        self.download(manager, "native-tools", tools, access)
            .await?;

        let (store, release) = (Store::new(&self.root), release.clone());
        blocking(move || {
            host_release::unpack(&archive, &candidate.path().join("tools"))?;
            std::fs::remove_file(archive)?;
            // A failure drops the candidate directory, and removes it.
            let destination = store.publish(candidate.path(), &release)?;
            let _ = candidate.keep();
            Ok(destination)
        })
        .await
    }

    /// Starts every program once, so an incompatible one is found before the
    /// running node stops.
    async fn probe(&self, directory: &Path) -> Result<()> {
        let home = tempfile::tempdir_in(&self.root)?;
        let bundle = directory.join("tools");
        let environment = tools::environment(&bundle, home.path(), home.path())?;
        let programs = std::iter::once(directory.join(BINARY)).chain(
            host_release::REQUIRED
                .iter()
                .map(|program| bundle.join(program)),
        );
        for program in programs {
            let job = Job::new(None)?;
            let mut command = tokio::process::Command::new(&program);
            command
                .arg("--version")
                .env_clear()
                .envs(&environment)
                .current_dir(home.path())
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .kill_on_drop(true);
            let mut child = process::spawn_in(&mut command, &job)?;
            let status = tokio::time::timeout(PROBE, child.wait()).await;
            let _ = job.terminate(1, Duration::from_secs(5));
            if !matches!(status, Ok(Ok(status)) if status.success()) {
                let name = program.file_name().unwrap_or_default().to_string_lossy();
                return Err(Error::conflict(format!(
                    "{name} does not run on this computer. Check that Windows is up to date and that security software allows it."
                )));
            }
        }
        Ok(())
    }

    fn start(&self, directory: &Path) -> Result<Node> {
        let job = Job::new(None)?;
        let mut command = tokio::process::Command::new(directory.join(BINARY));
        command
            .arg("node-daemon")
            .arg(self.identity())
            .envs(self.environment(directory)?)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = process::spawn_in(&mut command, &job)?;
        let input = child.stdin.take();
        self.log.follow(child.stderr.take().expect("piped output"));
        Ok(Node { child, input, job })
    }

    async fn healthy(&self, directory: &Path, node: &mut Node, stop: &CancellationToken) -> bool {
        let Ok(release) = Release::read(directory) else {
            return false;
        };
        let deadline = tokio::time::Instant::now() + NODE_START;
        while tokio::time::Instant::now() < deadline && !stop.is_cancelled() && !node.exited() {
            // The controller answers before it has measured every retained file,
            // which can take minutes. The manager waits for that; a restart here
            // would only begin the measurement again.
            if self.health().await.is_ok_and(|health| {
                health["backend"] == "native" && health["runtimeId"] == release.runtime_id
            }) {
                return true;
            }
            pause(Duration::from_millis(500), stop).await;
        }
        false
    }

    async fn health(&self) -> Result<Value> {
        let client = super::super::controller_client(&self.state().join("controller.sock"))?;
        let response = client
            .get("http://controller/health")
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .map_err(Error::internal)?;
        response.json().await.map_err(Error::internal)
    }

    async fn run(&self, stop: &CancellationToken) -> Result<()> {
        let settings: Value =
            serde_json::from_slice(&std::fs::read(self.root.join("settings.json"))?)?;
        let manager = connector::master(settings["manager"].as_str().unwrap_or_default())?;
        let token = self.token()?;
        let access = Access::Token(&token);
        let gateway = self.keep_gateway(stop);
        let node = self.supervise(&manager, &access, stop);
        tokio::select! {
            () = gateway => Ok(()),
            result = node => result,
        }
    }

    /// Selects the manager's release, whose files are verified and replaced when
    /// they are damaged. No node may be running.
    async fn repair(&self, manager: &url::Url, access: &Access<'_>) -> Result<()> {
        let release = self.latest(manager, access).await?;
        let directory = self.prepare(manager, &release, access).await?;
        self.probe(&directory).await?;
        self.store.select(&directory).await
    }

    /// Starts the selected release. Security software can have removed some of
    /// its files, so any failure only means that it needs a repair.
    async fn start_current(&self, stop: &CancellationToken) -> Result<(PathBuf, Node)> {
        let current = self.store.current()?;
        let mut node = self.start(&current)?;
        if self.healthy(&current, &mut node, stop).await {
            return Ok((current, node));
        }
        node.stop().await;
        Err(Error::unavailable("The node did not become ready."))
    }

    async fn supervise(
        &self,
        manager: &url::Url,
        access: &Access<'_>,
        stop: &CancellationToken,
    ) -> Result<()> {
        let (mut current, mut node) = match self.start_current(stop).await {
            Ok(started) => started,
            Err(_) if stop.is_cancelled() => return Ok(()),
            Err(error) => {
                self.log
                    .write(&format!("Repairing the release: {}", error.message));
                return match unless_stopped(stop, self.repair(manager, access)).await {
                    Err(_) if stop.is_cancelled() => Ok(()),
                    // The service manager starts the repaired release.
                    repaired => repaired.and(Err(error)),
                };
            }
        };
        self.log.write("The node is running.");

        let mut retry = Duration::ZERO;
        while !stop.is_cancelled() {
            if node.exited() {
                return Err(Error::unavailable("The node stopped unexpectedly."));
            }
            let updated = self
                .update(manager, access, &mut current, &mut node, stop)
                .await;
            let delay = match updated {
                Ok(()) => {
                    retry = Duration::ZERO;
                    RELEASE_INTERVAL
                }
                Err(error) => {
                    self.log
                        .write(&format!("Update postponed: {}", error.message));
                    if node.exited() {
                        return Err(Error::unavailable("The updated node did not start."));
                    }
                    retry = if transient(&error) {
                        (retry * 2).clamp(FIRST_RETRY, RELEASE_INTERVAL)
                    } else {
                        FAILURE_INTERVAL
                    };
                    retry
                }
            };
            tokio::select! {
                () = pause(delay, stop) => {}
                _ = node.child.wait() => {}
            }
        }
        node.stop().await;
        Ok(())
    }

    async fn update(
        &self,
        manager: &url::Url,
        access: &Access<'_>,
        current: &mut PathBuf,
        node: &mut Node,
        stop: &CancellationToken,
    ) -> Result<()> {
        self.complete(manager, access, current).await?;
        let release = self.latest(manager, access).await?;
        if self.store.destination(&release) == *current {
            return Ok(());
        }
        self.log
            .write(&format!("Installing Cairn {}.", release.version));
        let candidate = unless_stopped(stop, self.prepare(manager, &release, access)).await?;
        unless_stopped(stop, self.probe(&candidate)).await?;

        if let Err(error) = self.drain(manager, access, stop).await {
            // The node keeps its release, so it can accept work again.
            let failure = json!({
                "action": "complete",
                "image": "",
                "error": "The node could not pause its work; the update will be retried.",
            });
            let _ = self.request(manager, "maintenance", failure, access).await;
            return Err(error);
        }
        let name = candidate.file_name().unwrap_or_default().to_string_lossy();
        crate::skills::atomic_write(&self.pending(), name.as_bytes()).await?;
        node.stop().await;
        self.store.select(&candidate).await?;
        *node = self.start(&candidate)?;
        if !self.healthy(&candidate, node, stop).await {
            node.stop().await;
            return Err(Error::unavailable("The updated node did not become ready."));
        }
        let previous = std::mem::replace(current, candidate);
        self.log.write("The node was updated.");

        let (store, keep) = (Store::new(&self.root), current.clone());
        if let Err(error) = blocking(move || store.collect(&[&keep, &previous])).await {
            self.log
                .write(&format!("Old releases were kept: {}", error.message));
        }
        self.complete(manager, access, current).await
    }

    /// Tells the manager that the pending release runs. Safe to repeat.
    async fn complete(
        &self,
        manager: &url::Url,
        access: &Access<'_>,
        current: &Path,
    ) -> Result<()> {
        let pending = match std::fs::read_to_string(self.pending()) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            pending => pending?,
        };
        if current.file_name().and_then(|name| name.to_str()) != Some(pending.trim()) {
            return Ok(());
        }
        let body = json!({
            "action": "complete",
            "image": "",
            "error": null,
        });
        self.request(manager, "maintenance", body, access).await?;
        std::fs::remove_file(self.pending())?;
        Ok(())
    }

    /// Waits until the manager has paused every conversation of this node.
    async fn drain(
        &self,
        manager: &url::Url,
        access: &Access<'_>,
        stop: &CancellationToken,
    ) -> Result<()> {
        let request = |action: &'static str| async move {
            let body = json!({
                "action": action,
            });
            let response = self.request(manager, "maintenance", body, access).await?;
            response
                .json::<Value>()
                .await
                .map_err(|_| Error::unavailable("The manager did not answer completely."))
        };
        request("drain").await?;
        let deadline = tokio::time::Instant::now() + DRAIN;
        let mut interrupted = false;
        while tokio::time::Instant::now() < deadline && !stop.is_cancelled() {
            match request("status").await {
                Ok(status) if status["maintenance"] == "ready-to-update" => {
                    return match status["maintenanceError"].as_str() {
                        None => Ok(()),
                        Some(_) => Err(Error::conflict("The manager could not pause this node.")),
                    };
                }
                // The record survives a manager restart, but its task does not.
                Ok(status) if interrupted && status["maintenance"] == "draining" => {
                    interrupted = request("drain").await.is_err();
                }
                Ok(_) => {}
                Err(error) if transient(&error) => interrupted = true,
                Err(error) => return Err(error),
            }
            pause(Duration::from_secs(1), stop).await;
        }
        Err(Error::timeout("The node did not pause in time."))
    }

    /// Runs the gateway to a manager without a direct address, when the
    /// installer added one. Completes only when the service stops.
    async fn keep_gateway(&self, stop: &CancellationToken) {
        let directory = self.root.join("gateway");
        let program = directory.join("cairn-node-gateway.exe");
        while program.is_file() && !stop.is_cancelled() {
            if let Err(error) = self.run_gateway(&program, &directory, stop).await {
                self.log.write(&format!(
                    "The node gateway did not start: {}",
                    error.message
                ));
            }
            pause(GATEWAY_RESTART, stop).await;
        }
        // The node still reports its last state while it stops.
        std::future::pending().await
    }

    async fn run_gateway(
        &self,
        program: &Path,
        directory: &Path,
        stop: &CancellationToken,
    ) -> Result<()> {
        let job = Job::new(None)?;
        let mut command = tokio::process::Command::new(program);
        command
            .arg("run")
            .env("CAIRN_GATEWAY_ROOT", directory)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = process::spawn_in(&mut command, &job)?;
        self.log.follow(child.stderr.take().expect("piped output"));
        let status = child.wait().await?;
        if !stop.is_cancelled() {
            self.log.write(&format!(
                "The node gateway ended ({status}); restarting it."
            ));
        }
        Ok(())
    }
}

/// How the manager recognizes this computer.
enum Access<'a> {
    Code(&'a str),
    Token(&'a str),
}

async fn pause(duration: Duration, stop: &CancellationToken) {
    let _ = tokio::time::timeout(duration, stop.cancelled()).await;
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(Error::internal)?
}
