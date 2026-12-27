//! Run tests that must own process-global controller state in a fresh process,
//! and bound test steps that only have to finish, not finish quickly.

use crate::platform::libc;
use std::{
    process::{Command, ExitStatus},
    time::{Duration, Instant},
};

/// Process CPU time in milliseconds, excluding children.
#[cfg(unix)]
pub(crate) fn cpu_ms() -> f64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    assert_eq!(
        unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) },
        0
    );
    let usage = unsafe { usage.assume_init() };
    (usage.ru_utime.tv_sec + usage.ru_stime.tv_sec) as f64 * 1000.0
        + (usage.ru_utime.tv_usec + usage.ru_stime.tv_usec) as f64 / 1000.0
}

/// Hang watchdog for one step of a test that exercises native staging. It is
/// never a latency assertion: the step only has to finish. Staging issues
/// syncfs and fsync barriers, which on a shared disk filesystem also wait for
/// unrelated writeback (see [`tmpfs_tempdir`]). The product's own storage and
/// staging waits allow 300 seconds.
pub(crate) const STEP_WATCHDOG: Duration = Duration::from_secs(300);

/// Hang watchdog for a whole child test process: loading this large test
/// binary on a loaded host, the steps of its test and runtime shutdown.
pub(crate) const CHILD_WATCHDOG: Duration = Duration::from_secs(900);

/// Awaits a test step that only has to finish. A hang names the step and how
/// long it was pending.
pub(crate) async fn step<T>(name: &str, future: impl Future<Output = T>) -> T {
    let started = Instant::now();
    match tokio::time::timeout(STEP_WATCHDOG, future).await {
        Ok(output) => output,
        Err(_) => panic!(
            "{name} was still pending after {:?}, past the {STEP_WATCHDOG:?} hang watchdog",
            started.elapsed()
        ),
    }
}

/// A temporary directory on a tmpfs, for a test whose code issues syncfs and
/// fsync barriers. On a disk filesystem each barrier also waits for every other
/// writer's dirty data: on a busy host one has stalled for minutes behind
/// unrelated builds. A tmpfs has no writeback, so the test's barriers depend on
/// the test alone. `None` where `/dev/shm` is not a tmpfs with room for native
/// staging fixtures, such as a container's small default mount. On the disk
/// fallback, a stall can still exceed product deadlines that tests exercise,
/// such as the 30 s archive download idle timeout.
pub(crate) fn tmpfs_tempdir() -> Option<tempfile::TempDir> {
    const SHM: &str = "/dev/shm";
    const ROOM: u64 = 4 << 30;
    let mut status = std::mem::MaybeUninit::<libc::statfs>::zeroed();
    if unsafe { libc::statfs(c"/dev/shm".as_ptr(), status.as_mut_ptr()) } != 0
        || unsafe { status.assume_init() }.f_type != libc::TMPFS_MAGIC
    {
        return None;
    }
    let (_, free) = crate::storage::policy::physical_space(std::path::Path::new(SHM)).ok()?;
    if free < ROOM {
        return None;
    }
    tempfile::tempdir_in(SHM).ok()
}

/// A child test process that exited before its watchdog.
pub(crate) struct Finished {
    name: String,
    elapsed: Duration,
    pub(crate) status: ExitStatus,
    pub(crate) stdout: String,
    pub(crate) stderr: String,
}

impl Finished {
    /// Asserts that the child selected exactly one test and that it passed.
    pub(crate) fn assert_passed_once(&self) {
        assert!(
            self.status.success() && self.stdout.contains("1 passed; 0 failed;"),
            "{}",
            self.failure("did not pass exactly once")
        );
    }

    /// Describes the child for a failed assertion: its status, duration and output.
    pub(crate) fn failure(&self, problem: &str) -> String {
        format!(
            "isolated test {} {problem} ({}, after {:?}):\n{}\n{}",
            self.name, self.status, self.elapsed, self.stdout, self.stderr
        )
    }
}

pub(crate) fn run_ignored(name: &str) {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--ignored", "--nocapture"])
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains("1 passed; 0 failed; 0 ignored"),
        "isolated test {name} did not pass exactly once:\n{stdout}\n{stderr}"
    );
}

/// Run an isolated test with a deadline covering the entire child process,
/// including runtime shutdown and any blocking tasks.
pub(crate) fn run_ignored_with_timeout(name: &str, timeout: Duration) {
    let finished = spawn_exact(
        name,
        |command| {
            command.arg("--ignored");
        },
        timeout,
    );
    assert!(
        finished.status.success() && finished.stdout.contains("1 passed; 0 failed; 0 ignored"),
        "{}",
        finished.failure("did not pass exactly once")
    );
}

/// Runs one exact test of this binary in a fresh process, which `configure`
/// can give arguments such as `--ignored` and its environment. The process is
/// killed if it outlives [`CHILD_WATCHDOG`], with its output in the panic.
pub(crate) fn run_exact(name: &str, configure: impl FnOnce(&mut Command)) -> Finished {
    spawn_exact(name, configure, CHILD_WATCHDOG)
}

/// [`run_exact`] for a child, such as a manual measurement, that legitimately
/// outlasts [`CHILD_WATCHDOG`].
pub(crate) fn spawn_exact(
    name: &str,
    configure: impl FnOnce(&mut Command),
    timeout: Duration,
) -> Finished {
    use std::io::{Read, Seek};

    // Files avoid filling a pipe while the parent waits for the child to exit.
    let mut stdout = tempfile::tempfile().unwrap();
    let mut stderr = tempfile::tempfile().unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", name, "--nocapture"])
        .stdout(stdout.try_clone().unwrap())
        .stderr(stderr.try_clone().unwrap());
    configure(&mut command);
    let started = Instant::now();
    let mut child = command.spawn().unwrap();
    let completed = wait_with_timeout(&mut child, timeout).unwrap();
    let status = child.wait().unwrap();
    let elapsed = started.elapsed();
    let read = |file: &mut std::fs::File| {
        file.rewind().unwrap();
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes).unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    };
    let finished = Finished {
        name: name.to_owned(),
        elapsed,
        status,
        stdout: read(&mut stdout),
        stderr: read(&mut stderr),
    };
    assert!(
        completed,
        "{}",
        finished.failure(&format!("was killed by its {timeout:?} hang watchdog"))
    );
    finished
}

fn wait_with_timeout(child: &mut std::process::Child, timeout: Duration) -> std::io::Result<bool> {
    let deadline = Instant::now() + timeout;
    loop {
        if child.try_wait()?.is_some() {
            return Ok(true);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            // The child may have exited since try_wait. Always wait after kill,
            // including when kill reports that the process has already exited.
            let kill_result = child.kill();
            child.wait()?;
            if let Err(error) = kill_result
                && error.kind() != std::io::ErrorKind::InvalidInput
            {
                return Err(error);
            }
            return Ok(false);
        }
        std::thread::sleep(remaining.min(Duration::from_millis(10)));
    }
}

#[cfg(all(test, unix))]
mod tests {
    #[test]
    fn deadline_kills_and_reaps_a_blocked_child() {
        let mut child = std::process::Command::new("sleep")
            .arg("30")
            .spawn()
            .unwrap();
        let pid = child.id() as libc::pid_t;
        let started = std::time::Instant::now();
        assert!(
            !super::wait_with_timeout(&mut child, std::time::Duration::from_millis(100)).unwrap()
        );
        assert!(started.elapsed() < std::time::Duration::from_secs(5));
        let mut status = 0;
        // A reaped child is no longer available to waitpid.
        assert_eq!(
            unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) },
            -1
        );
        assert_eq!(
            std::io::Error::last_os_error().raw_os_error(),
            Some(libc::ECHILD)
        );
    }
}
