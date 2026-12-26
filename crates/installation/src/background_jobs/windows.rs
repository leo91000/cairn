//! Process trees of a Windows environment.
//!
//! Linux needs a helper process that adopts orphans. Here a job object already
//! contains every descendant from its first instruction, so the environment owns
//! the tree directly. A receipt is only produced once that job is empty.
use super::{Receipt, Request, environment::TurnStop, request::*};
use crate::{
    error::{Error, Result},
    platform::{job::Job, process as tree},
    process::Environment,
};
use std::{
    io,
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWriteExt},
    process::{Child, ChildStderr, ChildStdout, Command},
};
use tokio_util::{sync::CancellationToken, task::AbortOnDropHandle};

const STATUS_CONTROL_C_EXIT: i32 = 0xC000_013A_u32 as i32;
const STOPPED: i32 = 143;
const POLL: Duration = Duration::from_millis(20);

/// Set by the node service to the shell of its tool bundle.
pub(crate) const SHELL_ENV: &str = "CAIRN_NODE_SHELL";

fn shell(environment: &Environment) -> PathBuf {
    environment.get(SHELL_ENV).map_or_else(
        || r"C:\Program Files\Git\bin\bash.exe".into(),
        PathBuf::from,
    )
}

/// A running tree. Dropping it kills everything that is left.
struct Tree {
    child: Child,
    job: Job,
    pid: u32,
    started: Instant,
}

impl Tree {
    fn spawn(mut command: Command, environment: &Environment, cwd: &Path) -> io::Result<Self> {
        command.current_dir(cwd).env_clear().envs(
            environment
                .iter()
                .filter(|(key, _)| !crate::process::storage_key(key)),
        );
        tree::group(&mut command);
        let mut child = command.spawn()?;
        let job = match tree::contain(&child) {
            Ok(job) => job,
            Err(error) => {
                // It is still suspended and has not run any of its code.
                let _ = child.start_kill();
                return Err(error);
            }
        };
        let pid = child
            .id()
            .ok_or_else(|| io::Error::other("The process has no identity"))?;
        Ok(Self {
            child,
            job,
            pid,
            started: Instant::now(),
        })
    }

    /// Waits for the root and every descendant. `grace` is how long the root
    /// alone may still clean up after a stop request.
    async fn supervise(
        &mut self,
        deadline_boot_ms: u64,
        stop: &CancellationToken,
        grace: impl Fn() -> Option<Duration>,
    ) -> io::Result<Receipt> {
        let mut status: Option<ExitStatus> = None;
        let mut stopped = false;
        let mut timed_out = false;
        let mut terminating: Option<(Instant, Duration)> = None;
        let mut killed: Option<Instant> = None;
        loop {
            tokio::select! {
                result = self.child.wait(), if status.is_none() => status = Some(result?),
                () = stop.cancelled(), if !stopped => stopped = true,
                () = tokio::time::sleep(POLL) => {}
            }
            timed_out |= boot_ms()? >= deadline_boot_ms;
            if let Some(status) = status
                && self.job.active()? == 0
            {
                return Ok(self.receipt(status, stopped, timed_out));
            }
            if !stopped && !timed_out && status.is_none() {
                continue;
            }

            let (since, limit) = *terminating.get_or_insert_with(|| {
                // Reaches the root and the descendants that kept its group.
                tree::interrupt_group(self.pid);
                let limit = if stopped && !timed_out {
                    grace().unwrap_or(TERMINATION_GRACE)
                } else {
                    TERMINATION_GRACE
                };
                (Instant::now(), limit)
            });
            // Once the root is gone, nothing can use a longer wrapper grace.
            let limit = if status.is_some() || timed_out {
                limit.min(TERMINATION_GRACE)
            } else {
                limit
            };
            if since.elapsed() < limit {
                continue;
            }
            let since = *killed.get_or_insert_with(Instant::now);
            self.job.kill(STOPPED as u32)?;
            if since.elapsed() >= KILLED_EXIT_BUDGET {
                return Err(io::Error::other(
                    "A terminated process has not left its job object",
                ));
            }
        }
    }

    fn receipt(&self, status: ExitStatus, stopped: bool, timed_out: bool) -> Receipt {
        let code = match status.code() {
            Some(STATUS_CONTROL_C_EXIT) | None => STOPPED,
            Some(code) => code,
        };
        Receipt {
            exit_code: Some(code),
            signal: None,
            elapsed_ms: self.started.elapsed().as_millis().min(u64::MAX as u128) as u64,
            stopped,
            timed_out,
            log_tail: String::new(),
            log_truncated: false,
        }
    }
}

fn expired(request: &Request) -> io::Result<bool> {
    let cutoff = request
        .start_before_boot_ms
        .map_or(request.deadline_boot_ms, |before| {
            before.min(request.deadline_boot_ms)
        });
    Ok(boot_ms()? >= cutoff)
}

/// The coding-engine wrapper of one turn.
pub(super) struct Provider {
    tree: Tree,
    deadline_boot_ms: u64,
    _input: AbortOnDropHandle<()>,
}

impl Provider {
    /// Returns `None` when the startup cutoff passed before the process existed.
    pub fn spawn(request: &Request, cwd: &Path, prompt: String) -> Result<Option<Self>> {
        if expired(request)? {
            return Ok(None);
        }
        let program = request
            .program
            .as_ref()
            .and_then(|program| program.split_first())
            .ok_or_else(|| Error::bad("Missing provider executable."))?;
        let mut command = Command::new(program.0);
        command
            .args(program.1)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut tree = Tree::spawn(command, &request.environment, cwd)?;
        let mut input = tree.child.stdin.take().expect("piped provider input");
        let input = tokio::spawn(async move {
            let _ = input.write_all(prompt.as_bytes()).await;
            let _ = input.shutdown().await;
        });
        Ok(Some(Self {
            tree,
            deadline_boot_ms: request.deadline_boot_ms,
            _input: AbortOnDropHandle::new(input),
        }))
    }

    pub fn stdout(&mut self) -> ChildStdout {
        self.tree.child.stdout.take().expect("piped output")
    }

    pub fn stderr(&mut self) -> ChildStderr {
        self.tree.child.stderr.take().expect("piped output")
    }

    pub async fn supervise(&mut self, stop: &TurnStop) -> io::Result<Receipt> {
        let grace = || {
            if stop.pause.is_cancelled() {
                Some(PAUSE_WRAPPER_GRACE)
            } else if stop.graceful.is_cancelled() {
                Some(PROVIDER_STOP_GRACE.max(TERMINATION_GRACE))
            } else {
                None
            }
        };
        self.tree
            .supervise(self.deadline_boot_ms, &stop.cancel, grace)
            .await
    }
}

/// Runs one background command to its end and keeps the tail of its output.
pub(super) async fn job(
    request: &[u8],
    cwd: &Path,
    stop: &CancellationToken,
) -> Result<ProcessReceipt> {
    let request: Request = serde_json::from_slice(request)?;
    if stop.is_cancelled() {
        return Ok(stopped_startup(false));
    }
    if expired(&request)? {
        return Ok(stopped_startup(true));
    }
    let mut command = Command::new(shell(&request.environment));
    command
        .args(["-c", &request.command])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let tree = Tree::spawn(command, &request.environment, cwd);
    let mut tree = match tree {
        Ok(tree) => tree,
        // No process exists, so this is an ordinary failed job.
        Err(error) => return Ok(unstarted(&error)),
    };
    let tail = std::sync::Arc::new(std::sync::Mutex::new(Tail::default()));
    let stdout = tree.child.stdout.take().expect("piped output");
    let stderr = tree.child.stderr.take().expect("piped output");
    let readers = [
        AbortOnDropHandle::new(tokio::spawn(collect(stdout, tail.clone()))),
        AbortOnDropHandle::new(tokio::spawn(collect(stderr, tail.clone()))),
    ];
    let mut receipt = tree
        .supervise(request.deadline_boot_ms, stop, || None)
        .await
        .map_err(|error| {
            tracing::warn!(%error, "Job termination is unconfirmed");
            Error::unavailable("The job supervisor did not confirm process termination.")
        })?;
    // The job is empty, so its pipes end unless a foreign process holds a copy.
    let drain = async {
        for reader in readers {
            let _ = reader.await;
        }
    };
    let _ = tokio::time::timeout(Duration::from_secs(1), drain).await;
    let tail = std::mem::take(&mut *tail.lock().map_err(Error::internal)?);
    receipt.log_truncated = tail.truncated;
    receipt.log_tail =
        String::from_utf8_lossy(&tail.bytes.into_iter().collect::<Vec<_>>()).into_owned();
    Ok(ProcessReceipt {
        receipt,
        disk_error: Some(false),
    })
}

fn unstarted(error: &io::Error) -> ProcessReceipt {
    Receipt {
        exit_code: Some(127),
        signal: None,
        elapsed_ms: 0,
        stopped: false,
        timed_out: false,
        log_tail: format!("Unable to start the shell: {error}"),
        log_truncated: false,
    }
    .into()
}

async fn collect(mut stream: impl AsyncRead + Unpin, tail: std::sync::Arc<std::sync::Mutex<Tail>>) {
    let mut buffer = [0; 8192];
    while let Ok(count) = stream.read(&mut buffer).await {
        if count == 0 {
            break;
        }
        let Ok(mut tail) = tail.lock() else { break };
        tail.push(&buffer[..count]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn environment() -> Environment {
        std::env::vars().collect()
    }

    fn request(command: &str, lifetime: u64) -> Vec<u8> {
        serde_json::to_vec(&Request {
            command: command.into(),
            environment: environment(),
            program: None,
            start_before_boot_ms: None,
            startup_project: None,
            native_startup_space: None,
            deadline_boot_ms: boot_ms().unwrap() + lifetime,
        })
        .unwrap()
    }

    async fn run(command: &str, lifetime: u64, stop: &CancellationToken) -> Receipt {
        let cwd = std::env::temp_dir();
        job(&request(command, lifetime), &cwd, stop)
            .await
            .unwrap()
            .receipt
    }

    #[tokio::test]
    async fn a_job_reports_its_exit_code_and_output() {
        let receipt = run("echo visible; exit 7", 30_000, &CancellationToken::new()).await;
        assert_eq!(receipt.exit_code, Some(7));
        assert!(receipt.log_tail.contains("visible"));
        assert!(receipt.failed());
    }

    #[tokio::test]
    async fn stopping_a_job_ends_its_detached_descendants() {
        let stop = CancellationToken::new();
        let cancel = stop.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(1)).await;
            cancel.cancel();
        });
        let started = Instant::now();
        let receipt = run("sleep 60 & sleep 60", 60_000, &stop).await;
        assert!(receipt.stopped && !receipt.timed_out);
        assert!(started.elapsed() < Duration::from_secs(20));
    }

    #[tokio::test]
    async fn an_expired_deadline_ends_a_job() {
        let receipt = run("sleep 60", 1000, &CancellationToken::new()).await;
        assert!(receipt.timed_out && !receipt.stopped);
    }

    #[tokio::test]
    async fn a_background_descendant_does_not_outlive_its_command() {
        let started = Instant::now();
        let receipt = run("sleep 60 & exit 0", 60_000, &CancellationToken::new()).await;
        assert_eq!(receipt.exit_code, Some(0));
        assert!(started.elapsed() < Duration::from_secs(20));
    }
}
