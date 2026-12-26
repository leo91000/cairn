//! macOS process ownership lives in launchd, including when the node daemon crashes.
//! Every attempt is one job. Its resource coalition holds all its descendants, as
//! a cgroup does on Linux.
//!
//! macOS has no counterpart to cgroup CPU, memory or IO ceilings. The shared budget
//! therefore only controls admission here.
use super::bundles::browser_bundle;
pub(super) use super::bundles::tools;
use crate::{
    error::{Error, Result},
    host,
    validation::text,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::{Child, Command};

#[path = "launchd/job.rs"]
mod job;

pub use job::{attach_job, launch_job};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(25);
const START_TIMEOUT: Duration = Duration::from_secs(30);
const PAUSE_TIMEOUT: Duration = Duration::from_secs(5);
/// launchd reports that it does not know the job.
const UNKNOWN_JOB: [i32; 2] = [3, 113];

pub struct Identity {
    pub user: String,
    pub uid: u32,
    pub gid: u32,
}

/// Written by the job itself before it starts any part of the workload.
#[derive(Debug, Deserialize, PartialEq, Serialize)]
struct Membership {
    boot: String,
    coalition: u64,
}

impl Membership {
    /// `None` when nothing from this record can still run.
    fn read(directory: &Path) -> Result<Option<Self>> {
        let bytes = match std::fs::read(directory.join(MEMBERSHIP)) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        let record: Self = serde_json::from_slice(&bytes)?;
        Ok((record.boot == host::boot_id()?).then_some(record))
    }
}

const MEMBERSHIP: &str = "coalition.json";
const SOCKET: &str = "io.sock";

async fn output(binary: &str, args: &[&str]) -> Result<std::process::Output> {
    let mut command = Command::new(binary);
    command
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .env("LANG", "C")
        .kill_on_drop(true);
    tokio::time::timeout(COMMAND_TIMEOUT, command.output())
        .await
        .map_err(|_| Error::timeout("Native supervisor operation timed out."))?
        .map_err(Error::from)
}

pub(super) use label as unit;

pub(super) fn label(attempt: &str) -> Result<String> {
    crate::validation::uuid(attempt)?;
    Ok(format!("dev.cairn.native.{attempt}"))
}

fn guardian_label(attempt: &str) -> Result<String> {
    crate::validation::uuid(attempt)?;
    Ok(format!("dev.cairn.guardian.{attempt}"))
}

fn jobs(state: &Path) -> PathBuf {
    state.join("launchd")
}

fn job_directory(state: &Path, attempt: &str) -> Result<PathBuf> {
    crate::validation::uuid(attempt)?;
    Ok(jobs(state).join(attempt))
}

/// A signed-in session can reach the window server, which Simulator needs.
/// The background domain also works on a Mac where nobody is signed in.
fn domains() -> [String; 2] {
    let uid = unsafe { libc::geteuid() };
    [format!("gui/{uid}"), format!("user/{uid}")]
}

pub async fn identity() -> Result<Identity> {
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    if uid == 0 {
        return Err(Error::unavailable(
            "A macOS node runs in the account that owns it, not as root.",
        ));
    }
    let user = output("/usr/bin/id", &["-un"]).await?;
    let user = String::from_utf8(user.stdout).map_err(Error::internal)?;
    if user.trim().is_empty() {
        return Err(Error::unavailable("The node account has no name."));
    }
    Ok(Identity {
        user: user.trim().into(),
        uid,
        gid,
    })
}

pub(super) async fn apply_startup_budget(
    budget: &crate::microvm::budget::Budget,
    _pool: &std::fs::File,
) -> Result<()> {
    apply_budget(budget).await
}

pub(super) async fn apply_budget(budget: &crate::microvm::budget::Budget) -> Result<()> {
    let memory = budget.limits.memory_mi_b.saturating_mul(1_048_576);
    if memory_current().await? > memory {
        return Err(Error::conflict(
            "Shared native RAM budget is below current usage.",
        ));
    }
    Ok(())
}

/// Memory held by every live attempt, compressed pages included.
pub(super) async fn memory_current() -> Result<u64> {
    let state = super::state_dir();
    tokio::task::spawn_blocking(move || memory_of(&jobs(&state)))
        .await
        .map_err(Error::internal)?
}

fn memory_of(jobs: &Path) -> Result<u64> {
    let entries = match std::fs::read_dir(jobs) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(error.into()),
    };
    let mut coalitions = std::collections::HashSet::new();
    for entry in entries {
        if let Some(record) = Membership::read(&entry?.path())? {
            coalitions.insert(record.coalition);
        }
    }
    if coalitions.is_empty() {
        return Ok(0);
    }

    Ok(host::processes()?
        .into_iter()
        .filter(|pid| host::coalition(*pid).is_some_and(|id| coalitions.contains(&id)))
        .map(host::memory_footprint)
        .sum())
}

/// Whether a process runs inside its attempt.
pub(super) async fn contains(attempt: &str, pid: u32) -> Result<bool> {
    let directory = job_directory(&super::state_dir(), attempt)?;
    let coalition = i32::try_from(pid).ok().and_then(host::coalition);
    Ok(Membership::read(&directory)?.is_some_and(|record| Some(record.coalition) == coalition))
}

pub(super) async fn wait_started(
    attempt: &str,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<()> {
    let directory = job_directory(&super::state_dir(), attempt)?;
    tokio::time::timeout(START_TIMEOUT, async {
        loop {
            if Membership::read(&directory)?.is_some() {
                return Ok(());
            }
            tokio::select! {
                () = stop.cancelled() => {
                    return Err(Error::conflict(
                        "Native execution stopped before CPU control was ready.",
                    ));
                }
                () = tokio::time::sleep(Duration::from_millis(20)) => {}
            }
        }
    })
    .await
    .map_err(|_| Error::timeout("Native workload startup was not confirmed."))?
}

/// Signals members of a coalition. An attempt may use sudo, so a refused signal is
/// retried through it. Returns the processes that no signal could reach.
async fn signal(members: &[i32], signal: i32) -> Result<Vec<i32>> {
    let mut refused = Vec::new();
    for pid in members {
        if unsafe { libc::kill(*pid, signal) } != 0
            && io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
        {
            refused.push(*pid);
        }
    }
    if refused.is_empty() {
        return Ok(refused);
    }

    let number = format!("-{signal}");
    let pids = refused.iter().map(i32::to_string).collect::<Vec<_>>();
    let mut args = vec!["-n", "/bin/kill", &number];
    args.extend(pids.iter().map(String::as_str));
    let sent = output("/usr/bin/sudo", &args).await?;
    // A process can exit in between. Only the next inventory settles that.
    Ok(if sent.status.success() {
        Vec::new()
    } else {
        refused
    })
}

async fn members(coalition: u64) -> Result<Vec<i32>> {
    tokio::task::spawn_blocking(move || host::coalition_members(coalition))
        .await
        .map_err(Error::internal)?
        .map_err(Error::from)
}

async fn boot_out(label: &str) -> Result<()> {
    for domain in domains() {
        let target = format!("{domain}/{label}");
        let deadline = tokio::time::Instant::now() + COMMAND_TIMEOUT;
        loop {
            let known = output("/bin/launchctl", &["print", &target]).await?;
            if !known.status.success() {
                break;
            }
            let removed = output("/bin/launchctl", &["bootout", &target]).await?;
            if removed.status.success()
                || removed
                    .status
                    .code()
                    .is_some_and(|code| UNKNOWN_JOB.contains(&code))
            {
                continue;
            }
            // launchd answers "in progress" while the job is still exiting.
            if tokio::time::Instant::now() >= deadline {
                return Err(Error::unavailable(
                    "Native workload termination is not confirmed.",
                ));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    Ok(())
}

pub async fn stop_workload(attempt: &str) -> Result<()> {
    stop_workload_in(&super::state_dir(), attempt).await
}

pub(super) async fn stop_workload_in(state: &Path, attempt: &str) -> Result<()> {
    let directory = job_directory(state, attempt)?;
    let label = label(attempt)?;
    // Suspended members cannot react to launchd's termination request.
    if let Some(record) = Membership::read(&directory)? {
        signal(&members(record.coalition).await?, libc::SIGCONT).await?;
    }
    boot_out(&label).await?;

    // The job is gone, so a missing record proves that no workload was started.
    let Some(record) = Membership::read(&directory)? else {
        return Ok(());
    };
    let deadline = tokio::time::Instant::now() + COMMAND_TIMEOUT;
    loop {
        let members = members(record.coalition).await?;
        if members.is_empty() {
            return Ok(());
        }
        let refused = signal(&members, libc::SIGKILL).await?;
        if tokio::time::Instant::now() >= deadline {
            tracing::warn!(
                attempt,
                remaining = members.len(),
                refused = refused.len(),
                "Native processes survived termination"
            );
            return Err(Error::unavailable(
                "Native workload termination is not confirmed.",
            ));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

pub async fn stop(attempt: &str) -> Result<()> {
    stop_workload(attempt).await?;
    boot_out(&guardian_label(attempt)?).await?;
    let directory = job_directory(&super::state_dir(), attempt)?;
    match tokio::fs::remove_dir_all(directory).await {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error.into()),
        _ => Ok(()),
    }
}

/// Suspend or resume every process of an attempt. Report the pause only once an
/// inventory finds no running member.
pub async fn set_paused(attempt: &str, paused: bool) -> Result<()> {
    set_paused_in(&super::state_dir(), attempt, paused).await
}

async fn set_paused_in(state: &Path, attempt: &str, paused: bool) -> Result<()> {
    let directory = job_directory(state, attempt)?;
    let refused = || Error::unavailable("Native storage CPU transition was refused.");
    let record = Membership::read(&directory)?.ok_or_else(refused)?;

    tokio::time::timeout(PAUSE_TIMEOUT, async {
        loop {
            let members = members(record.coalition).await?;
            if members.is_empty() {
                return Err(refused());
            }
            let pending = members
                .into_iter()
                .filter(|pid| host::process(*pid).is_some_and(|process| process.stopped != paused))
                .collect::<Vec<_>>();
            if pending.is_empty() {
                return Ok(());
            }
            let signal_number = if paused { libc::SIGSTOP } else { libc::SIGCONT };
            if !signal(&pending, signal_number).await?.is_empty() {
                return Err(refused());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .map_err(|_| Error::unavailable("Native storage CPU transition was not confirmed."))?
}

pub async fn start_guardian(attempt: &str, lease: &Path) -> Result<()> {
    let owner = crate::recovery::process_identity(std::process::id())
        .await?
        .ok_or_else(|| Error::unavailable("Missing native controller identity."))?;
    let state = super::state_dir();
    let label = guardian_label(attempt)?;
    let directory = job_directory(&state, attempt)?;
    crate::skills::private_dir(&directory).await?;
    let plist = directory.join("guardian.plist");
    let definition = json!({
        "Label": label,
        "ProgramArguments": [
            std::env::current_exe()?,
            "native-watchdog",
            lease,
            attempt,
        ],
        "EnvironmentVariables": {
            "CAIRN_NATIVE_CONTROLLER": format!("{}:{}", owner.pid, owner.start),
            "RUNNER_STATE_DIR": state,
        },
        "LimitLoadToSessionType": SESSIONS,
        "ProcessType": "Interactive",
        "RunAtLoad": true,
        // A crashed guardian returns and still fences an expired lease.
        "KeepAlive": { "SuccessfulExit": false },
        "ThrottleInterval": 1,
        "Umask": 0o077,
    });
    crate::skills::atomic_write(&plist, property_list(&definition)?.as_bytes()).await?;
    let loaded = tokio::task::spawn_blocking(move || job::bootstrap(&plist))
        .await
        .map_err(Error::internal)?;
    loaded.map_err(|error| {
        tracing::warn!(attempt, %error, "launchd refused the lease guardian");
        Error::unavailable("Could not start the native lease guardian.")
    })
}

/// Lets both a signed-in session and the background domain load the job.
const SESSIONS: [&str; 5] = ["Aqua", "Background", "LoginWindow", "StandardIO", "System"];

fn escaped(text: &str) -> Result<String> {
    if text
        .chars()
        .any(|c| c.is_control() && c != '\n' && c != '\t')
    {
        return Err(Error::bad(
            "Job values must not contain control characters.",
        ));
    }
    Ok(text
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;"))
}

fn property(value: &Value) -> Result<String> {
    Ok(match value {
        Value::Bool(value) => format!("<{value}/>"),
        Value::Number(value) => format!("<integer>{value}</integer>"),
        Value::String(value) => format!("<string>{}</string>", escaped(value)?),
        Value::Array(values) => {
            let values = values.iter().map(property).collect::<Result<String>>()?;
            format!("<array>{values}</array>")
        }
        Value::Object(values) => {
            let mut entries = String::new();
            for (key, value) in values {
                entries += &format!("<key>{}</key>{}", escaped(key)?, property(value)?);
            }
            format!("<dict>{entries}</dict>")
        }
        Value::Null => return Err(Error::internal("A job property has no value.")),
    })
}

fn property_list(definition: &Value) -> Result<String> {
    Ok(format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\">{}</plist>\n",
        property(definition)?
    ))
}

pub struct Launch<'a> {
    pub id: &'a str,
    pub plan: &'a Value,
    pub data: &'a Path,
    pub root: &'a Path,
    pub home: &'a Path,
    pub identity: &'a Identity,
    pub temporary: &'a Path,
    pub auth: Option<&'a Path>,
    pub startup_pool: &'a Path,
}

/// The programs that owners install with Homebrew or Apple's packages.
const SYSTEM_PATH: &str =
    "/opt/homebrew/bin:/opt/homebrew/sbin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin";

fn environment(launch: &Launch<'_>) -> Result<serde_json::Map<String, Value>> {
    let tools = tools(text(launch.plan, "runtimeId"))?;
    let inbox = launch
        .data
        .join("runs")
        .join(text(launch.plan, "runId"))
        .join("chat-input");
    // Engines start `cairn` by name, for their MCP servers and job commands.
    let binary = std::env::current_exe()?;
    let binaries = binary
        .parent()
        .ok_or_else(|| Error::internal("The node binary has no directory."))?;
    let path = format!(
        "{}:{}:{}:{SYSTEM_PATH}",
        binaries.display(),
        tools.join("bin").display(),
        launch.home.join(".local/bin").display()
    );

    let mut values = json!({
        "HOME": launch.home,
        "USER": launch.identity.user,
        "LOGNAME": launch.identity.user,
        "SHELL": "/bin/zsh",
        "LANG": "en_US.UTF-8",
        "PATH": path,
        "TMPDIR": launch.temporary,
        crate::guest::TOOLS: tools,
        crate::guest::ENVIRONMENT: launch.root.with_extension("e"),
        crate::guest::POOL: launch.startup_pool,
        crate::guest::PLAN: launch.root.with_extension("plan.json"),
        crate::guest::INBOX: inbox,
    });
    if let Some(auth) = launch.auth {
        values["CAIRN_AUTH_SOCKET"] = json!(auth);
    }
    if let Some(browser) = browser_bundle()? {
        values[crate::browser_profiles::BROWSER_DIR_ENV] = json!(browser);
    }
    match values {
        Value::Object(values) => Ok(values),
        _ => Err(Error::internal("Invalid job environment.")),
    }
}

/// Agents see real paths, so the volume must sit where the manager expects its data.
fn check_data_root(plan: &Value) -> Result<()> {
    let expected = Path::new(text(plan, "guestDataRoot")).join("runs");
    let pool = super::workspace::data_root(&super::state_dir());
    if expected.canonicalize().ok() == Some(pool.canonicalize()?) {
        return Ok(());
    }
    Err(Error::unavailable(format!(
        "This Mac keeps conversations in {}, but its manager expects {}.",
        pool.display(),
        expected.display()
    )))
}

/// Writes the job definition and returns the command that submits it.
pub fn arguments(launch: &Launch<'_>) -> Result<Vec<String>> {
    check_data_root(launch.plan)?;
    let directory = job_directory(&super::state_dir(), launch.id)?;
    let socket = directory.join(SOCKET);
    let binary = std::env::current_exe()?;
    let definition = json!({
        "Label": label(launch.id)?,
        "ProgramArguments": [binary, "native-attach", directory],
        "EnvironmentVariables": environment(launch)?,
        "LimitLoadToSessionType": SESSIONS,
        "ProcessType": "Interactive",
        "RunAtLoad": true,
        "Nice": 10,
        "ExitTimeOut": 10,
        "Umask": 0o077,
        "SoftResourceLimits": { "NumberOfFiles": 65_536 },
    });

    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)?;
    let plist = directory.join("job.plist");
    std::fs::write(&plist, property_list(&definition)?)?;
    Ok([&binary, Path::new("native-launch"), &plist, &socket]
        .map(|value| value.to_string_lossy().into_owned())
        .into())
}

pub(super) fn spawn_prepared(arguments: Vec<String>) -> Result<Child> {
    let (binary, arguments) = arguments
        .split_first()
        .ok_or_else(|| Error::internal("Missing native launcher."))?;
    Command::new(binary)
        .args(arguments)
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(Error::from)
}

/// No managed container engine keeps a retained directory busy here.
pub(super) mod directory_consumers {
    pub(in crate::native) async fn stop(_workload: &std::path::Path) -> crate::error::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
#[path = "launchd/tests.rs"]
mod tests;
