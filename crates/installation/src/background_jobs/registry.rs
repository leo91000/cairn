#[cfg(unix)]
use crate::platform::{libc, net::UnixStream, os::fd::AsRawFd};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
};
#[cfg(unix)]
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::{Receipt, Request, request::ProcessReceipt};
use crate::{
    error::{Error, Result},
    process::Environment,
};

const MAX_JOBS: usize = 64;
#[cfg(unix)]
const RECEIPT_LIMIT: u64 = 128 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Outcome {
    Running,
    Finished {
        receipt: Receipt,
        #[serde(rename = "diskError", default, skip_serializing_if = "Option::is_none")]
        disk_error: Option<bool>,
        #[serde(
            rename = "diskRecovery",
            default,
            skip_serializing_if = "Option::is_none"
        )]
        disk_recovery: Option<DiskRecovery>,
    },
    /// Helper failure cannot prove that its descendants have stopped. The
    /// environment still owns and must fence the workload before releasing it.
    Unknown {
        message: String,
    },
}

/// Controller evidence accompanying the original native job result.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(
    tag = "state",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum DiskRecovery {
    Pending,
    QuotaApplied { quota_bytes: u64 },
    QuotaHasRoom { quota_bytes: u64 },
    PoolFull,
    Unconfirmed,
    TaskLimit,
    ExecutionEnded,
    CapacityUnavailable,
    GrantNotApplied,
    ObservationTimedOut,
}

impl DiskRecovery {
    pub(crate) fn message(self) -> String {
        let detail = match self {
            Self::Pending => "Cairn is checking the workspace quota. Wait for confirmation before retrying the command.".into(),
            Self::QuotaApplied { quota_bytes } => format!(
                "The workspace quota has increased to {:.2} GiB. Check the failed command's partial output before retrying it.",
                quota_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
            ),
            Self::QuotaHasRoom { quota_bytes } => format!(
                "The workspace is currently below its verified {:.2} GiB quota. Check available space at the failing path and inspect partial output before retrying.",
                quota_bytes as f64 / (1024.0 * 1024.0 * 1024.0)
            ),
            Self::PoolFull => "The node's shared work volume has reached its usable space or file-entry limit. Additional workspace quota cannot free space on the shared volume.".into(),
            Self::Unconfirmed => "Cairn could not confirm that the workspace quota or the node's shared work volume caused the error. Check which path the command was writing to.".into(),
            Self::TaskLimit => "The workspace has reached the installation's quota limit. Free confirmed regenerable build output or obsolete temporary files before retrying.".into(),
            Self::ExecutionEnded => "The workspace reached its quota and the execution has ended. Check current space and partial output before retrying.".into(),
            Self::CapacityUnavailable => "Cairn did not verify extra usable quota. Check available space and free confirmed regenerable output if needed.".into(),
            Self::GrantNotApplied => "Additional quota was reserved but the node has not confirmed that it is usable. Check the workspace's current capacity before retrying.".into(),
            Self::ObservationTimedOut => "Cairn did not verify recovery in time. Check available space before retrying.".into(),
        };
        format!("Cairn runtime disk notice (operational information). {detail}")
    }
}

/// Keep a bounded, typed diagnostic separate from untrusted workload output.
/// Publication precedes cancellation, including when a job interrupts a turn.
#[derive(Clone, Default)]
pub(super) struct Poison {
    pub stop: CancellationToken,
    pub uid: std::sync::Arc<std::sync::OnceLock<u32>>,
}

impl Poison {
    pub fn report(&self, bytes: &[u8]) {
        if let Ok(failure) = serde_json::from_slice::<super::request::Unstopped>(bytes) {
            let _ = self.uid.set(failure.uid);
        }
        self.stop.cancel();
    }
}

struct Job {
    id: String,
    name: String,
    command: String,
    result: watch::Receiver<Outcome>,
}

/// Owned by one admitted environment, never shared between run generations.
/// This value must be retained through provider detach and environment fencing.
pub struct Registry {
    executable: PathBuf,
    pub(super) allow_sudo: bool,
    cwd: PathBuf,
    environment: Environment,
    deadline_boot_ms: u64,
    jobs: HashMap<String, Job>,
    stopped: CancellationToken,
    poisoned: Poison,
}

impl Registry {
    pub fn new(
        executable: &Path,
        cwd: &Path,
        environment: Environment,
        deadline_boot_ms: u64,
    ) -> Self {
        Self {
            executable: executable.to_owned(),
            allow_sudo: false,
            cwd: cwd.to_owned(),
            environment,
            deadline_boot_ms,
            jobs: HashMap::new(),
            stopped: CancellationToken::new(),
            poisoned: Poison::default(),
        }
    }

    // Update only the cache environment. Provider credentials and MCP tokens
    // must never be copied into the registry. Running jobs own their snapshot.
    pub(super) fn configure_build_cache(&mut self, plan: &serde_json::Value) {
        crate::build_cache::configure(plan, &mut self.environment);
    }

    /// The caller supplies its stable tool-call identity. Replayed delivery
    /// returns the same job; changing the payload under that identity is refused.
    pub async fn start(&mut self, call_id: &str, name: &str, command: &str) -> Result<String> {
        if call_id.is_empty()
            || call_id.len() > 256
            || name.trim().is_empty()
            || name.len() > 256
            || command.is_empty()
            || command.len() > 128 * 1024
        {
            return Err(Error::bad("Invalid job name, command or call identity."));
        }
        if let Some(job) = self.jobs.get(call_id) {
            if job.name != name || job.command != command {
                return Err(Error::conflict(
                    "This tool call already started a different job.",
                ));
            }
            return Ok(job.id.clone());
        }
        if self.stopped.is_cancelled() {
            return Err(Error::conflict("The environment is stopping."));
        }
        if self.jobs.len() >= MAX_JOBS {
            return Err(Error::too_many_requests(
                "This environment has reached its managed job limit.",
            ));
        }
        let now = super::request::boot_ms()?;
        if now >= self.deadline_boot_ms {
            return Err(Error::conflict(
                "The environment's work deadline has expired.",
            ));
        }
        let request = serde_json::to_vec(&Request {
            command: command.into(),
            program: None,
            environment: self.environment.clone(),
            start_before_boot_ms: None,
            startup_project: None,
            native_startup_space: None,
            deadline_boot_ms: self.deadline_boot_ms.min(now.saturating_add(86_400_000)),
        })?;
        if request.len() > super::request::MAX_REQUEST {
            return Err(Error::too_large(
                "The encoded job request exceeds its limit.",
            ));
        }
        #[cfg(unix)]
        let (child, mut control) = self.spawn_helper()?;
        #[cfg(windows)]
        let cwd = self.cwd.clone();
        let id = uuid::Uuid::new_v4().to_string();
        let (sender, result) = watch::channel(Outcome::Running);
        let stop = self.stopped.child_token();
        self.jobs.insert(
            call_id.into(),
            Job {
                id: id.clone(),
                name: name.into(),
                command: command.into(),
                result,
            },
        );
        // Register before delivery. An ambiguous write failure must not allow a
        // repeated request to start a second command under the same identity.
        let admission = self.stopped.clone();
        let poisoned = self.poisoned.clone();
        tokio::spawn(async move {
            #[cfg(unix)]
            let observed = observe(child, &mut control, &request, stop, &poisoned).await;
            #[cfg(windows)]
            let observed = super::windows::job(&request, &cwd, &stop).await;
            let outcome = match observed {
                Ok(ProcessReceipt {
                    receipt,
                    disk_error,
                }) => Outcome::Finished {
                    receipt,
                    disk_error,
                    disk_recovery: None,
                },
                Err(error) => Outcome::Unknown {
                    message: error.message,
                },
            };
            if matches!(outcome, Outcome::Unknown { .. }) {
                admission.cancel();
                poisoned.stop.cancel();
            }
            let _ = sender.send(outcome);
        });
        Ok(id)
    }

    /// Starts the helper that will own the job, before it receives the command.
    #[cfg(unix)]
    fn spawn_helper(&self) -> Result<(tokio::process::Child, UnixStream)> {
        use std::process::Stdio;

        let (parent, child_control) = crate::platform::os::unix::net::UnixStream::pair()?;
        parent.set_nonblocking(true)?;
        let control = UnixStream::from_std(parent)?;
        let descriptor = child_control.as_raw_fd();
        let mut process = crate::process::command(
            self.executable
                .to_str()
                .ok_or_else(|| Error::bad("Invalid job supervisor path."))?,
            &["background-job-helper".into()],
            &Environment::from([
                ("PATH".into(), "/usr/bin:/bin".into()),
                ("LANG".into(), "C.UTF-8".into()),
            ]),
            Some(&self.cwd),
        );
        process.envs(crate::guest::inherited());
        if self.allow_sudo {
            process.env(super::request::SUDO_FALLBACK, "1");
        }
        process
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .kill_on_drop(false);
        unsafe {
            process.pre_exec(move || {
                if libc::dup2(descriptor, 3) < 0 || libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = process.spawn()?;
        drop(child_control);
        Ok((child, control))
    }

    pub fn lookup(&self, call_id: &str) -> Option<String> {
        self.jobs.get(call_id).map(|job| job.id.clone())
    }

    pub fn status(&self, id: &str) -> Result<Outcome> {
        self.jobs
            .values()
            .find(|job| job.id == id)
            .map(|job| job.result.borrow().clone())
            .ok_or_else(|| Error::not_found("Job does not belong to this environment."))
    }

    /// Internal environment observation; callers cannot infer another run's job
    /// IDs because this registry belongs to exactly one admitted environment.
    pub fn subscribe(&self, id: &str) -> Result<watch::Receiver<Outcome>> {
        self.jobs
            .values()
            .find(|job| job.id == id)
            .map(|job| job.result.clone())
            .ok_or_else(|| Error::not_found("Job does not belong to this environment."))
    }

    pub(crate) fn executable(&self) -> &Path {
        &self.executable
    }

    pub(super) fn poisoned(&self) -> Poison {
        self.poisoned.clone()
    }

    pub fn deadline_boot_ms(&self) -> u64 {
        self.deadline_boot_ms
    }

    pub fn active(&self) -> bool {
        self.jobs
            .values()
            .any(|job| !matches!(*job.result.borrow(), Outcome::Finished { .. }))
    }

    pub async fn close(&mut self) -> Result<()> {
        self.stop();
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(4);
        for job in self.jobs.values_mut() {
            loop {
                match job.result.borrow().clone() {
                    Outcome::Finished { .. } => break,
                    Outcome::Unknown { .. } => {
                        return Err(Error::unavailable(
                            "Job termination is unknown; environment fencing is required.",
                        ));
                    }
                    Outcome::Running => {}
                }
                match tokio::time::timeout_at(deadline, job.result.changed()).await {
                    Ok(Ok(())) => {}
                    _ => {
                        return Err(Error::unavailable(
                            "Job termination was not confirmed; environment fencing is required.",
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    pub fn stop(&self) {
        self.stopped.cancel();
    }
}

impl Drop for Registry {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(unix)]
async fn observe(
    mut child: tokio::process::Child,
    control: &mut UnixStream,
    request: &[u8],
    stop: CancellationToken,
    poisoned: &Poison,
) -> Result<ProcessReceipt> {
    if stop.is_cancelled() {
        control.shutdown().await?;
        let _ = child.wait().await;
        return Ok(super::request::stopped_startup(false));
    }
    let delivery = async {
        control.write_all(request).await?;
        control.write_all(b"\n").await
    };
    tokio::select! {
        biased;
        () = stop.cancelled() => {
            control.shutdown().await?;
            let _ = child.wait().await;
            return Err(Error::unavailable("Job delivery was interrupted; environment fencing is required."));
        }
        result = delivery => result?,
    }
    let (reader, mut writer) = control.split();
    let mut bytes = Vec::new();
    let mut reader = reader.take(RECEIPT_LIMIT + 1);
    let read = reader.read_to_end(&mut bytes);
    tokio::pin!(read);
    tokio::select! {
        result = &mut read => { result?; }
        () = stop.cancelled() => {
            // Keep observing after cancellation: a request to stop is not proof
            // that the process and all descendants have actually stopped.
            writer.shutdown().await?;
            read.await?;
        }
    }
    let status = child.wait().await?;
    if !status.success() || bytes.len() as u64 > RECEIPT_LIMIT {
        poisoned.report(&bytes);
        if let Some(&uid) = poisoned.uid.get() {
            return Err(Error::unavailable(
                super::request::Unstopped { uid }.to_string(),
            ));
        }
        return Err(Error::unavailable(
            "The job supervisor did not confirm process termination.",
        ));
    }
    serde_json::from_slice(&bytes)
        .or_else(|_| serde_json::from_slice::<Receipt>(&bytes).map(ProcessReceipt::from))
        .map_err(|_| {
            Error::unavailable("The job supervisor returned an invalid completion receipt.")
        })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stop_refuses_new_job_before_spawning() {
        let mut jobs = Registry::new(
            Path::new("/nonexistent/helper"),
            Path::new("/"),
            Environment::new(),
            super::super::request::boot_ms().unwrap() + 5000,
        );
        jobs.stop();
        let error = jobs
            .start("call", "name", "touch unexpected")
            .await
            .unwrap_err();
        assert_eq!(error.status, 409);
        assert!(jobs.jobs.is_empty());
    }

    #[tokio::test]
    async fn cancelled_before_delivery_never_sends_command() {
        let (parent, child_socket) = crate::platform::os::unix::net::UnixStream::pair().unwrap();
        parent.set_nonblocking(true).unwrap();
        let mut parent = UnixStream::from_std(parent).unwrap();
        let fd = child_socket.as_raw_fd();
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("unexpected");
        let mut command = tokio::process::Command::new("/bin/bash");
        command.args([
            "-c",
            "if read -r -u 3 line; then touch \"$1\"; fi",
            "job-test",
            marker.to_str().unwrap(),
        ]);
        unsafe {
            command.pre_exec(move || {
                if libc::dup2(fd, 3) < 0 || libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = command.spawn().unwrap();
        drop(child_socket);
        let stop = CancellationToken::new();
        stop.cancel();
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            observe(child, &mut parent, b"execute", stop, &Poison::default()),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(result.receipt.stopped);
        assert!(!marker.exists());
    }

    #[tokio::test]
    async fn oversized_encoding_is_refused_before_launch() {
        let mut jobs = Registry::new(
            Path::new("/nonexistent/helper"),
            Path::new("/"),
            Environment::new(),
            super::super::request::boot_ms().unwrap() + 5000,
        );
        let error = jobs
            .start("call", "name", &format!("#{}", "\u{1}".repeat(45000)))
            .await
            .unwrap_err();
        assert_eq!(error.status, 413);
        assert!(jobs.jobs.is_empty());
    }
}
