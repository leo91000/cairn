//! Linux process ownership lives in systemd, including when the node daemon crashes.
use crate::{
    error::{Error, Result},
    validation::text,
};
use serde_json::Value;
use std::{
    future::Future,
    os::unix::fs::FileTypeExt,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::process::{Child, Command};

mod diagnostics;
pub(super) mod directory_consumers;

pub struct Identity {
    pub user: String,
    pub uid: u32,
    pub gid: u32,
}

fn command(binary: &str) -> Command {
    let mut command = Command::new(binary);
    command
        .env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LANG", "C.UTF-8")
        .kill_on_drop(true);
    command
}

const SUPERVISOR_TIMEOUT: Duration = Duration::from_secs(25);

async fn output(binary: &str, args: &[&str]) -> Result<std::process::Output> {
    tokio::time::timeout(SUPERVISOR_TIMEOUT, command(binary).args(args).output())
        .await
        .map_err(|_| Error::timeout("Native supervisor operation timed out."))?
        .map_err(Error::from)
}

pub fn unit(attempt: &str) -> Result<String> {
    crate::validation::uuid(attempt)?;
    Ok(format!("cairn-native-{attempt}.service"))
}

async fn require_controllers(root: &Path) -> Result<()> {
    let controllers = tokio::fs::read_to_string(root.join("cgroup.controllers"))
        .await
        .map_err(|_| {
            Error::unavailable(
                "Native nodes require cgroup v2 with CPU, memory, PID and IO controllers.",
            )
        })?;
    if !["cpu", "memory", "pids", "io"].iter().all(|required| {
        controllers
            .split_whitespace()
            .any(|controller| controller == *required)
    }) {
        return Err(Error::unavailable(
            "Native nodes require cgroup v2 with CPU, memory, PID and IO controllers.",
        ));
    }
    Ok(())
}

pub async fn identity() -> Result<Identity> {
    if unsafe { libc::geteuid() } != 0 || !Path::new("/run/systemd/system").is_dir() {
        return Err(Error::unavailable(
            "Native nodes require a root-owned systemd supervisor and a separate unprivileged workload user.",
        ));
    }
    require_controllers(Path::new("/sys/fs/cgroup")).await?;
    let version = output("/usr/bin/systemctl", &["--version"]).await?;
    let supported = String::from_utf8_lossy(&version.stdout)
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u32>().ok())
        .is_some_and(|version| version >= 255);
    if !version.status.success() || !supported {
        return Err(Error::unavailable(
            "Native rootless enclaves require systemd 255 or newer; older versions force NoNewPrivileges on the identity-mapping bootstrap.",
        ));
    }
    let user = std::env::var("CAIRN_NATIVE_USER").unwrap_or_else(|_| "cairn-workload".into());
    if !user
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        || user.is_empty()
    {
        return Err(Error::bad("Invalid native workload user."));
    }
    let uid = output("/usr/bin/id", &["-u", &user]).await?;
    let gid = output("/usr/bin/id", &["-g", &user]).await?;
    let parse = |value: std::process::Output| -> Result<u32> {
        if !value.status.success() {
            return Err(Error::bad("Native workload user is missing."));
        }
        std::str::from_utf8(&value.stdout)
            .ok()
            .and_then(|value| value.trim().parse().ok())
            .filter(|value| *value != 0)
            .ok_or_else(|| Error::bad("Native workload identity must be unprivileged."))
    };
    let supervisor = supervisor_unit()?;
    if !output("/usr/bin/systemctl", &["is-active", "--quiet", &supervisor])
        .await?
        .status
        .success()
    {
        return Err(Error::unavailable(
            "The native node must run in its installed systemd service.",
        ));
    }
    Ok(Identity {
        user,
        uid: parse(uid)?,
        gid: parse(gid)?,
    })
}

fn supervisor_unit() -> Result<String> {
    let unit = std::env::var("CAIRN_NATIVE_SUPERVISOR_UNIT")
        .unwrap_or_else(|_| "cairn-native-node.service".into());
    if !unit.ends_with(".service")
        || unit.len() > 100
        || !unit
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
    {
        return Err(Error::bad("Invalid native supervisor unit."));
    }
    Ok(unit)
}

fn workload_slice() -> Result<String> {
    Ok(format!(
        "{}-workloads.slice",
        supervisor_unit()?.trim_end_matches(".service")
    ))
}

pub(super) fn workload_cgroup() -> Result<String> {
    let slice = workload_slice()?;
    Ok(slice_cgroup(&slice))
}

pub(super) fn attempt_slice(attempt: &str) -> Result<String> {
    // Each hyphen in a slice name creates another systemd ancestor. Keep the
    // workload slice as the direct parent, including for custom supervisors.
    let id = uuid::Uuid::parse_str(attempt).map_err(|_| Error::bad("Invalid UUID"))?;
    let workloads = workload_slice()?;
    let stem = workloads.trim_end_matches(".slice");
    Ok(format!("{stem}-{}.slice", id.simple()))
}

pub(super) fn attempt_cgroup(attempt: &str) -> Result<String> {
    let parent = slice_cgroup(&attempt_slice(attempt)?);
    Ok(format!("{parent}/{}", unit(attempt)?))
}

fn slice_cgroup(slice: &str) -> String {
    let name = slice.strip_suffix(".slice").unwrap_or(slice);
    let mut path = String::new();
    for (position, _) in name.match_indices('-') {
        path.push('/');
        path.push_str(&name[..position]);
        path.push_str(".slice");
    }
    path.push('/');
    path.push_str(slice);
    path
}

/// Also lifts bandwidth limits that earlier versions left on the shared slice.
/// The slice keeps them until a reboot, even on a device the pool has left.
pub(super) async fn apply_startup_budget(budget: &crate::microvm::budget::Budget) -> Result<()> {
    apply_budget(budget).await?;
    let slice = workload_slice()?;
    let declared = output(
        "/usr/bin/systemctl",
        &[
            "show",
            &slice,
            "--property=IOReadBandwidthMax,IOWriteBandwidthMax",
        ],
    )
    .await?;
    // A limit that systemd still declares is an operator's decision.
    let group = Path::new("/sys/fs/cgroup").join(workload_cgroup()?.trim_start_matches('/'));
    if declared.status.success()
        && String::from_utf8_lossy(&declared.stdout).trim().is_empty()
        && let Err(error) = lift_former_limits(&group)
    {
        tracing::warn!(%error, "Cannot lift previous native IO limits");
    }
    Ok(())
}

/// Recognizes only the exact limits that Cairn used to apply.
fn lift_former_limits(group: &Path) -> std::io::Result<()> {
    let file = group.join("io.max");
    let limits = std::fs::read_to_string(&file)?;
    // One unavailable device must not keep the others limited.
    let mut result = Ok(());
    for device in formerly_limited(&limits) {
        result = result.and(std::fs::write(&file, format!("{device} rbps=max wbps=max")));
    }
    result
}

fn formerly_limited(limits: &str) -> impl Iterator<Item = &str> {
    limits
        .lines()
        .filter_map(|line| line.strip_suffix(" rbps=268435456 wbps=268435456 riops=max wiops=max"))
}

/// All attempts share one host ceiling. Per-attempt limits alone multiply the
/// owner's CPU/RAM budget when several conversations execute concurrently.
pub(super) async fn apply_budget(budget: &crate::microvm::budget::Budget) -> Result<()> {
    let slice = workload_slice()?;
    let started = output("/usr/bin/systemctl", &["start", &slice]).await?;
    if !started.status.success() {
        return Err(Error::unavailable(
            "Could not start the shared native workload slice.",
        ));
    }
    let current = memory_current().await?;
    let memory = budget.limits.memory_mi_b.saturating_mul(1_048_576);
    if current > memory {
        return Err(Error::conflict(
            "Shared native RAM budget is below current usage.",
        ));
    }
    let pool = super::workspace::data_root(&super::state_dir());

    let mut properties = budget_properties(budget);
    // Earlier versions limited the bandwidth of this surviving slice.
    let pool = path_property(&pool)?;
    properties.push(format!("IOReadBandwidthMax={pool} infinity"));
    properties.push(format!("IOWriteBandwidthMax={pool} infinity"));
    let mut args = vec!["set-property", "--runtime", &slice];
    args.extend(properties.iter().map(String::as_str));
    if !output("/usr/bin/systemctl", &args).await?.status.success() {
        return Err(Error::unavailable(
            "Could not apply the shared native CPU/RAM budget.",
        ));
    }
    Ok(())
}

/// Actual aggregate workload RAM, excluding swap. Frozen peers keep their
/// memory, in RAM or in swap.
pub(super) async fn memory_current() -> Result<u64> {
    let slice = workload_slice()?;
    let usage = output(
        "/usr/bin/systemctl",
        &["show", &slice, "--property=MemoryCurrent", "--value"],
    )
    .await?;
    if !usage.status.success() {
        return Err(Error::unavailable(
            "Native shared memory usage is unavailable.",
        ));
    }
    std::str::from_utf8(&usage.stdout)
        .ok()
        .and_then(|value| value.trim().parse::<u64>().ok())
        .filter(|value| *value != u64::MAX)
        .ok_or_else(|| Error::unavailable("Native shared memory usage is unavailable."))
}

const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);

/// Why a submitted unit was not confirmed as started.
pub(super) enum Unstarted {
    /// It stayed out of the active state. `state` is the last one seen.
    Expired { state: Option<&'static str> },
    /// systemd could not be asked.
    Unanswered {
        error: Error,
        state: Option<&'static str>,
    },
    /// The wait was cancelled, or the submission itself could not be observed.
    Other(Error),
}

impl From<Unstarted> for Error {
    fn from(unstarted: Unstarted) -> Self {
        match unstarted {
            Unstarted::Expired { .. } => Self::timeout(diagnostics::UNCONFIRMED_STARTUP),
            Unstarted::Unanswered { error, .. } | Unstarted::Other(error) => error,
        }
    }
}

impl Unstarted {
    /// Records what the unit was doing. Call it before stopping the unit, which
    /// erases that, and once its outcome is settled: this read can take 4.5 s.
    pub(super) async fn explain(
        self,
        attempt: &str,
        stop: &tokio_util::sync::CancellationToken,
    ) -> Error {
        let (Ok(unit), Ok(group)) = (unit(attempt), attempt_cgroup(attempt)) else {
            return self.into();
        };
        let group = Path::new("/sys/fs/cgroup").join(group.trim_start_matches('/'));
        let shown = show(&unit, "--property=ActiveState,MainPID");
        self.explain_from(attempt, stop, shown, &group, Path::new("/proc"))
            .await
    }

    async fn explain_from(
        self,
        attempt: &str,
        stop: &tokio_util::sync::CancellationToken,
        shown: impl Future<Output = Result<Option<String>>>,
        group: &Path,
        proc: &Path,
    ) -> Error {
        let (Self::Expired { state } | Self::Unanswered { state, .. }) = &self else {
            return self.into();
        };
        let startup = tokio::select! {
            biased;
            () = stop.cancelled() => return self.into(),
            startup = diagnostics::Startup::observe(*state, shown, group, proc) => startup,
        };
        startup.emit(attempt);

        match self {
            Self::Expired { .. } => Error::timeout(startup.message()),
            other => other.into(),
        }
    }
}

/// The properties of a unit as `Name=value` lines, unless systemd refuses.
async fn show(unit: &str, properties: &str) -> Result<Option<String>> {
    let result = output("/usr/bin/systemctl", &["show", unit, properties]).await?;
    Ok(result
        .status
        .success()
        .then(|| String::from_utf8_lossy(&result.stdout).into_owned()))
}

pub(super) async fn wait_started(
    attempt: &str,
    stop: &tokio_util::sync::CancellationToken,
) -> std::result::Result<(), Unstarted> {
    let unit = unit(attempt).map_err(Unstarted::Other)?;
    confirm_started(stop, STARTUP_TIMEOUT, || {
        show(&unit, "--property=ActiveState")
    })
    .await
}

async fn confirm_started<F, Fut>(
    stop: &tokio_util::sync::CancellationToken,
    timeout: Duration,
    show: F,
) -> std::result::Result<(), Unstarted>
where
    F: Fn() -> Fut,
    Fut: Future<Output = Result<Option<String>>>,
{
    let mut state = None;
    let confirmed = tokio::time::timeout(timeout, async {
        loop {
            let shown = tokio::select! {
                biased;
                () = stop.cancelled() => return Err(Unstarted::Other(Error::conflict("Native execution stopped before CPU control was ready."))),
                shown = show() => shown,
            };
            let shown = shown.map_err(|error| Unstarted::Unanswered { error, state })?;
            state = shown.as_deref().and_then(diagnostics::shown_state).or(state);
            if shown.is_some() && state == Some("active") {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    confirmed.unwrap_or(Err(Unstarted::Expired { state }))
}

/// Buffered writes queued beyond what keeps a fast disk busy only delay the
/// synchronous writes of other attempts.
const POOL_DIRTY_BYTES: u64 = 64 * 1_048_576;

/// Close, recovery and base seeding call syncfs on the whole shared pool. That
/// call waits for every attempt's dirty pages: gigabytes left by one build
/// stalled other conversations for minutes. A strict per-device bound instead
/// throttles the writer itself, at the rate of the disk.
pub(super) fn bound_pool_writeback(pool: &std::fs::File) -> Option<Writeback> {
    use std::os::unix::fs::MetadataExt;

    let result = pool.metadata().and_then(|metadata| {
        if metadata.dev() == std::fs::metadata("/")?.dev() {
            return Err(std::io::Error::other(
                "the pool shares the host root device",
            ));
        }
        bound_writeback_in(Path::new("/sys"), metadata.dev(), POOL_DIRTY_BYTES)
    });

    result
        .inspect_err(|error| {
            tracing::warn!(%error, "Cannot bound native data pool writeback");
        })
        .ok()
}

#[derive(Clone, Debug, PartialEq)]
struct Settings {
    strict: u64,
    ratio: u64,
}

fn attribute(bdi: &Path, name: &str) -> std::io::Result<u64> {
    std::fs::read_to_string(bdi.join(name))?
        .trim()
        .parse()
        .map_err(std::io::Error::other)
}

impl Settings {
    fn read(bdi: &Path) -> std::io::Result<Self> {
        Ok(Self {
            strict: attribute(bdi, "strict_limit")?,
            ratio: attribute(bdi, "max_ratio_fine")?,
        })
    }

    fn restore(&self, bdi: &Path) -> std::io::Result<()> {
        // An unwritable strict_limit must not prevent rolling back max_bytes.
        let strict = write_knob(&bdi.join("strict_limit"), self.strict);
        let ratio = write_knob(&bdi.join("max_ratio_fine"), self.ratio);
        strict.and(ratio)
    }
}

/// A loop number may later serve an unrelated image. Restore the exact
/// share (max_bytes drifts) unless the operator has since changed it.
#[derive(Debug)]
pub(super) struct Writeback {
    bdi: PathBuf,
    original: Settings,
    applied: Settings,
}

impl Drop for Writeback {
    fn drop(&mut self) {
        if self.original == self.applied {
            return;
        }
        let result = Settings::read(&self.bdi).and_then(|current| {
            if current == self.applied {
                self.original.restore(&self.bdi)?;
            }
            Ok(())
        });
        if let Err(error) = result {
            tracing::warn!(%error, "Cannot restore native data pool writeback");
        }
    }
}

fn bound_writeback_in(sys: &Path, device: u64, bytes: u64) -> std::io::Result<Writeback> {
    let block =
        sys.join("dev/block")
            .join(format!("{}:{}", libc::major(device), libc::minor(device)));
    if !block.try_exists()? {
        return Err(std::io::Error::other("the pool is not on a block device"));
    }

    // A partition shares its disk's writeback state with its siblings.
    if block.join("partition").try_exists()? {
        return Err(std::io::Error::other(
            "the pool is a partition whose disk writeback is shared",
        ));
    }

    let bdi = block.join("bdi");
    let original = Settings::read(&bdi)?;
    let current = attribute(&bdi, "max_bytes")?;
    if original.strict == 1 && current <= bytes {
        return Ok(Writeback {
            bdi,
            applied: original.clone(),
            original,
        });
    }

    // Enable strict mode only after setting the bound. Never create a knob.
    write_knob(&bdi.join("max_bytes"), bytes)?;
    let applied = write_knob(&bdi.join("strict_limit"), 1)
        .and_then(|()| Settings::read(&bdi))
        .inspect_err(|_| {
            if let Err(error) = original.restore(&bdi) {
                tracing::warn!(%error, "Cannot roll back native data pool writeback");
            }
        })?;
    Ok(Writeback {
        bdi,
        original,
        applied,
    })
}

fn write_knob(path: &Path, value: u64) -> std::io::Result<()> {
    use std::io::Write;
    let mut knob = std::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(path)?;
    knob.write_all(value.to_string().as_bytes())
}

/// Swap a workload may use beside `memory` bytes of RAM (ADR-0030).
fn swap_allowance(memory: u64) -> u64 {
    memory.saturating_add(memory / 2)
}

fn budget_properties(budget: &crate::microvm::budget::Budget) -> Vec<String> {
    let memory = budget.limits.memory_mi_b.saturating_mul(1_048_576);

    // Above MemoryHigh the kernel reclaims instead of killing. Without swap it
    // can only drop file cache, so anonymous memory over the threshold throttles
    // every attempt indefinitely (ADR-0030). Let the host swap absorb such peaks,
    // up to 1.5 times the RAM budget. The value is only a ceiling: a host with
    // less swap, or none, simply provides less.
    let swap = swap_allowance(memory);
    vec![
        format!("CPUQuota={}%", u64::from(budget.limits.cpu) * 100),
        format!("MemoryMax={memory}"),
        format!("MemoryHigh={}", memory - memory / 10),
        format!("MemorySwapMax={swap}"),
        "CPUWeight=10".into(),
        "IOWeight=10".into(),
    ]
}

pub(super) async fn stop_workload_in(state_directory: &Path, attempt: &str) -> Result<()> {
    let unit = unit(attempt)?;
    // systemd refuses stop jobs for frozen units. Protection/lease fencing can
    // leave an owned workload frozen; restore signal delivery before stopping.
    let _ = output("/usr/bin/systemctl", &["thaw", &unit]).await?;
    if let Err(error) = super::docker::lifecycle::stop_attempt(state_directory, attempt).await {
        tracing::warn!(attempt, %error, "Native Docker could not stop cleanly; fencing its cgroup");
    }

    let stop_deadline = tokio::time::Instant::now() + SUPERVISOR_TIMEOUT;
    let stopped = output("/usr/bin/systemctl", &["stop", &unit]).await?;
    // A collected or never-started transient unit has no processes to fence.
    let state = output(
        "/usr/bin/systemctl",
        &["show", &unit, "--property=ActiveState", "--value"],
    )
    .await?;
    let state = String::from_utf8_lossy(&state.stdout);
    let group = output(
        "/usr/bin/systemctl",
        &["show", &unit, "--property=ControlGroup", "--value"],
    )
    .await?;
    let group = String::from_utf8_lossy(&group.stdout);
    let mut observed_group = None;
    let mut frozen = None;
    let populated = if group.trim().is_empty() {
        false
    } else {
        let path = Path::new("/sys/fs/cgroup")
            .join(group.trim().trim_start_matches('/'))
            .join("cgroup.events");
        let events = observe_workload_events(
            state.trim(),
            stopped.status.success(),
            stop_deadline,
            || tokio::fs::read_to_string(&path),
        )
        .await;
        match events {
            Ok(events) => {
                frozen = diagnostics::frozen(&events);
                observed_group = path.parent().map(Path::to_owned);
                workload_populated(&events)
                    .ok_or_else(|| Error::unavailable("Native cgroup population is unknown."))?
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        }
    };
    if !populated
        && (matches!(state.trim(), "inactive" | "failed")
            || state.trim().is_empty() && !state_is_present(attempt).await?)
    {
        return Ok(());
    }
    diagnostics::record(
        state.trim(),
        stopped.status.success(),
        populated,
        frozen,
        observed_group.as_deref(),
    )
    .await;
    Err(Error::unavailable(
        "Native workload termination is not confirmed.",
    ))
}

fn workload_populated(events: &str) -> Option<bool> {
    let mut population = events.lines().filter(|line| line.starts_with("populated "));
    match (population.next(), population.next()) {
        (Some("populated 0"), None) => Some(false),
        (Some("populated 1"), None) => Some(true),
        _ => None,
    }
}

async fn observe_workload_events<Fut>(
    state: &str,
    stop_succeeded: bool,
    stop_deadline: tokio::time::Instant,
    mut read: impl FnMut() -> Fut,
) -> std::io::Result<String>
where
    Fut: std::future::Future<Output = std::io::Result<String>>,
{
    let mut events = read().await?;
    if !stop_succeeded || !matches!(state, "inactive" | "failed") {
        return Ok(events);
    }

    // A terminal systemd job can precede the last tasks leaving a delegated
    // Docker cgroup. Observe only that same group before aborting disk I/O.
    let deadline = stop_deadline.min(tokio::time::Instant::now() + Duration::from_secs(1));
    while workload_populated(&events) == Some(true) {
        let Ok(next) = tokio::time::timeout_at(deadline, async {
            tokio::time::sleep(Duration::from_millis(50)).await;
            read().await
        })
        .await
        else {
            break;
        };
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        events = next?;
    }
    Ok(events)
}

fn guardian_unit(attempt: &str) -> Result<String> {
    crate::validation::uuid(attempt)?;
    Ok(format!("cairn-native-guardian-{attempt}.service"))
}

pub async fn stop(attempt: &str) -> Result<()> {
    stop_workload_in(&super::state_dir(), attempt).await?;
    let _ = output("/usr/bin/systemctl", &["stop", &guardian_unit(attempt)?]).await?;
    stop_attempt_slice(attempt).await
}

// An implicit systemd slice can stay active after its service is collected.
// Retire it after fencing the service, including during startup recovery.
// Attempts from the previous layout have no slice to retire.
async fn stop_attempt_slice(attempt: &str) -> Result<()> {
    let slice = attempt_slice(attempt)?;
    let group = Path::new("/sys/fs/cgroup").join(slice_cgroup(&slice).trim_start_matches('/'));
    if !attempt_slice_ready_for_removal(&group).await? {
        return Ok(());
    }

    let stopped = output("/usr/bin/systemctl", &["stop", "--", &slice]).await?;
    if !stopped.status.success() && tokio::fs::try_exists(&group).await? {
        return Err(Error::unavailable(
            "Could not stop the native attempt slice.",
        ));
    }
    Ok(())
}

async fn attempt_slice_ready_for_removal(group: &Path) -> Result<bool> {
    // A concurrent cancellation can complete between the two reads.
    let observed = tokio::try_join!(
        tokio::fs::read_to_string(group.join("cgroup.events")),
        tokio::fs::read_to_string(group.join("cgroup.stat")),
    );
    let (events, stats) = match observed {
        Ok(values) => values,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error.into()),
    };
    // Stopping a slice stops all descendants. Never stop an unexpected unit.
    if !events.lines().any(|line| line == "populated 0")
        || !stats.lines().any(|line| line == "nr_descendants 0")
    {
        return Err(Error::unavailable("Native attempt slice is not empty."));
    }
    Ok(true)
}

pub async fn start_guardian(attempt: &str, lease: &Path) -> Result<()> {
    let parent = supervisor_unit()?;
    let owner = crate::recovery::process_identity(std::process::id())
        .await?
        .ok_or_else(|| Error::unavailable("Missing native controller identity."))?;
    let binary = std::env::current_exe()?;
    let args = vec![
        "--quiet".into(),
        "--collect".into(),
        "--service-type=exec".into(),
        format!("--unit={}", guardian_unit(attempt)?),
        format!(
            "--setenv=CAIRN_NATIVE_CONTROLLER={}:{}",
            owner.pid, owner.start
        ),
        format!("--property=BindsTo={parent}"),
        format!("--property=After={parent}"),
        "--property=WatchdogSec=5s".into(),
        "--property=NotifyAccess=main".into(),
        binary.to_string_lossy().into_owned(),
        "native-watchdog".into(),
        path_property(lease)?,
        attempt.into(),
    ];
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        command("/usr/bin/systemd-run").args(args).output(),
    )
    .await
    .map_err(|_| Error::timeout("Native lease guardian startup timed out."))??;
    if !result.status.success() {
        return Err(Error::unavailable(
            "Could not start the native lease guardian.",
        ));
    }
    Ok(())
}

async fn state_is_present(attempt: &str) -> Result<bool> {
    let unit = unit(attempt)?;
    let output = output(
        "/usr/bin/systemctl",
        &["show", &unit, "--property=LoadState", "--value"],
    )
    .await?;
    Ok(String::from_utf8_lossy(&output.stdout).trim() != "not-found")
}

fn path_property(path: &Path) -> Result<String> {
    let text = path
        .to_str()
        .ok_or_else(|| Error::bad("Native paths must be UTF-8."))?;
    if !path.is_absolute()
        || text
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b"%:\\\n\r\"".contains(&b))
        || path.components().any(|part| {
            matches!(
                part,
                std::path::Component::ParentDir | std::path::Component::CurDir
            )
        })
    {
        return Err(Error::bad(
            "Native paths must be absolute and free of systemd specifiers or separators.",
        ));
    }
    Ok(text.into())
}

pub struct Launch<'a> {
    pub id: &'a str,
    pub plan: &'a Value,
    pub data: &'a Path,
    pub root: &'a Path,
    pub home: &'a Path,
    pub workspace: &'a Path,
    pub output: &'a Path,
    pub identity: &'a Identity,
    pub conversation: Option<&'a super::identity::Identity>,
    pub docker_data: &'a Path,
    pub docker_runtime: &'a Path,
    pub home_bindings: &'a [super::home::Binding],
    pub temporary: &'a Path,
    pub auth: Option<&'a Path>,
    pub startup_pool: &'a Path,
}

/// Host paths a protected workload sees read-only, when the host has them.
/// Links inside these directories resolve within the sandbox, so their targets
/// must be listed too.
const SYSTEM_PATHS: [&str; 21] = [
    "/usr",
    "/bin",
    "/sbin",
    "/lib",
    "/lib64",
    "/etc/ssl",
    // Arch links the certificate bundles in /etc/ssl to files kept here.
    "/etc/ca-certificates",
    "/etc/alternatives",
    "/etc/fonts",
    "/etc/os-release",
    "/etc/ld.so.cache",
    "/etc/nsswitch.conf",
    "/etc/passwd",
    "/etc/group",
    "/etc/subuid",
    "/etc/subgid",
    "/etc/hosts",
    "/etc/resolv.conf",
    "/etc/vulkan",
    "/etc/OpenCL",
    "/etc/nvidia",
];

fn system_paths(host: &Path) -> impl Iterator<Item = &'static str> {
    SYSTEM_PATHS
        .into_iter()
        .filter(move |path| host.join(path.trim_start_matches('/')).exists())
}

fn docker_mounts(data: &Path, runtime: &Path, administrator: bool) -> Vec<(PathBuf, &'static str)> {
    let mut mounts = vec![
        (data.to_owned(), "/var/lib/cairn-docker"),
        (runtime.join("runtime"), "/run/cairn-docker"),
        (runtime.join("rootlesskit"), "/run/cairn-rootlesskit"),
        (runtime.join("plugins"), "/run/docker/plugins"),
    ];
    if !administrator {
        // containerd keeps its shim sockets at this fixed path. Recent systemd
        // versions give the unit a /run that only host root can write.
        mounts.push((runtime.join("containerd"), "/run/containerd"));
    }
    mounts
}

// Bubblewrap rejects the administrator capability. Codex and the supervisor
// still need it to traverse private host paths. Forward the complete sandbox
// command, including Codex's availability check, without a fallback.
pub(super) const BWRAP: &[u8] = b"#!/bin/sh\nexec /usr/bin/setpriv --inh-caps=-all --ambient-caps=-all -- /usr/bin/bwrap \"$@\"\n";

// Codex masks its daemon directory in every sandbox, including through bind
// aliases. The host alias of managed /tmp has root-only ancestors. Give just
// the socket directory its own filesystem so bwrap needs no host alias.
// A retained Codex environment can enter Plan even after an unrestricted turn.
fn codex_daemon_mount(plan: &Value, identity: &Identity) -> Option<String> {
    if !super::administrator(plan) || plan["chat"]["provider"] != "codex" {
        return None;
    }

    let Identity { uid, gid, .. } = identity;
    Some(format!(
        "TemporaryFileSystem=/tmp/codex-daemon-{uid}:mode=0700,uid={uid},gid={gid},nosuid,nodev,size=1M"
    ))
}

/// Fixed properties of every attempt's unit. Its swap is set with its memory
/// ceiling in `attempt_resources`.
const UNIT_PROPERTIES: [&str; 15] = [
    "KillMode=control-group",
    "ExecStop=!/run/cairn-entrypoint/cairn native-docker-stop",
    "TimeoutStopSec=10s",
    "SendSIGKILL=yes",
    "ProtectProc=invisible",
    "ProtectSystem=strict",
    "MountAPIVFS=yes",
    "DevicePolicy=closed",
    "UMask=0077",
    "TasksMax=4096",
    "OOMScoreAdjust=1000",
    "OOMPolicy=kill",
    "CPUWeight=10",
    "IOWeight=10",
    "Nice=10",
];

/// An attempt's own CPU/memory ceilings. Its swap allowance keeps `MemoryMax`
/// an OOM boundary: past RAM plus that swap the attempt is killed. A zero
/// allowance would instead leave the shared slice's reclaim stalled.
fn attempt_resources(cpu: u64, memory_mib: u64) -> Vec<String> {
    let swap = swap_allowance(memory_mib.saturating_mul(1_048_576));
    vec![
        format!("CPUQuota={}%", cpu * 100),
        format!("MemoryMax={memory_mib}M"),
        format!("MemorySwapMax={swap}"),
    ]
}

pub fn arguments(launch: &Launch<'_>) -> Result<Vec<String>> {
    let resources = &launch.plan["resources"];
    let cpu = resources["cpu"]
        .as_u64()
        .filter(|v| (1..=4096).contains(v))
        .ok_or_else(|| Error::bad("Invalid native CPU budget."))?;
    let memory = resources["memoryMiB"]
        .as_u64()
        .filter(|v| *v >= 128 && *v <= 1_073_741_824)
        .ok_or_else(|| Error::bad("Invalid native memory budget."))?;
    let mut args = vec![
        "--quiet".into(),
        "--wait".into(),
        "--pipe".into(),
        "--collect".into(),
        "--service-type=exec".into(),
        format!("--unit={}", unit(launch.id)?),
        format!(
            "--uid={}",
            launch
                .conversation
                .map_or(launch.identity.user.as_str(), |identity| identity
                    .user
                    .as_str())
        ),
    ];
    let administrator = super::administrator(launch.plan);
    let mut property = |value: String| args.push(format!("--property={value}"));
    for value in UNIT_PROPERTIES {
        let restriction = value.starts_with("Protect")
            || value.starts_with("DevicePolicy=")
            || value == "MountAPIVFS=yes";
        if !administrator || !restriction {
            property(value.into());
        }
    }
    if administrator {
        // Keep daemon and runner in one leaf while cgroupfs containers create
        // sibling leaves under the resource-controlled service. systemd owns
        // freeze/stop of the complete delegated tree, including containerd.
        property("Delegate=yes".into());
        property("DelegateSubgroup=runner".into());
    }
    if launch.conversation.is_some() {
        // RootlessKit's newuidmap/newgidmap need their standard setuid transition
        // under the unique host account. The immutable namespace entrypoint sets
        // NNP before any daemon or engine is launched and empties the engine's
        // bounding set. Proc/sys/cgroup read-only mounts are installed inside
        // the new namespace: inherited locked masks prevent a private procfs.
        property("NoNewPrivileges=no".into());
        property("CapabilityBoundingSet=~CAP_SYS_MODULE CAP_SYS_RAWIO CAP_SYS_TIME CAP_WAKE_ALARM CAP_SYS_BOOT".into());
        property("SystemCallFilter=~@clock @module @raw-io @reboot @swap".into());
        let groups = std::fs::read_to_string("/etc/group")?;
        for group in ["render", "video"] {
            let prefix = format!("{group}:");
            if groups.lines().any(|line| line.starts_with(&prefix)) {
                property(format!("SupplementaryGroups={group}"));
            }
        }
    } else if !administrator {
        for value in [
            "ProtectKernelTunables=yes",
            "ProtectKernelModules=yes",
            "ProtectControlGroups=yes",
            "ProtectClock=yes",
        ] {
            property(value.into());
        }
        property("NoNewPrivileges=yes".into());
        property("CapabilityBoundingSet=".into());
        property("RestrictSUIDSGID=yes".into());
    }
    let dependencies = format!("{} {}", supervisor_unit()?, guardian_unit(launch.id)?);
    property(format!("BindsTo={dependencies}"));
    property(format!("After={dependencies}"));
    for limit in attempt_resources(cpu, memory) {
        property(limit);
    }
    property(format!("Slice={}", attempt_slice(launch.id)?));
    if !administrator {
        property(format!("RootDirectory={}", path_property(launch.root)?));
    } else {
        property("ExecSearchPath=/run/cairn-entrypoint".into());
        property("AmbientCapabilities=CAP_DAC_READ_SEARCH".into());
    }
    // Namespace entry and administrator ambient capabilities require chdir
    // after exec; environment-entry uses the unchanged agent-visible cwd.
    property(format!(
        "WorkingDirectory={}",
        if administrator || launch.conversation.is_some() {
            "/".into()
        } else {
            path_property(Path::new(text(launch.plan, "cwd")))?
        }
    ));
    if !administrator {
        for source in system_paths(Path::new("/")) {
            property(format!("BindReadOnlyPaths={source}"));
        }
    }
    let target = PathBuf::from(text(launch.plan, "projectRoot"));
    for (source, destination, read_only) in [
        (launch.home, Path::new("/home/node"), false),
        (
            launch.workspace,
            target.as_path(),
            crate::execution::Sandbox::is_read_only(&launch.plan["sandbox"]),
        ),
        (
            launch.output,
            PathBuf::from(
                launch.plan["guestDataRoot"]
                    .as_str()
                    .unwrap_or_else(|| launch.data.to_str().unwrap_or("/data")),
            )
            .join("runs")
            .join(text(launch.plan, "runId"))
            .join("output")
            .as_path(),
            false,
        ),
    ] {
        let key = if read_only {
            "BindReadOnlyPaths"
        } else {
            "BindPaths"
        };
        property(format!(
            "{key}={}:{}",
            path_property(source)?,
            path_property(destination)?
        ));
        if !read_only {
            property(format!("ReadWritePaths=+{}", path_property(destination)?));
        }
    }
    property(format!(
        "BindReadOnlyPaths={}:/run/cairn-environment",
        path_property(&launch.root.with_extension("e"))?
    ));
    property(format!(
        "BindReadOnlyPaths={}:/run/cairn-pool-capacity",
        path_property(launch.startup_pool)?
    ));
    let original = crate::microvm::plan::Plan::new(launch.plan.clone());
    let empty = launch
        .data
        .join("runs")
        .join(text(launch.plan, "runId"))
        .join("empty");
    for import in original.imports().filter(|import| {
        import.source == empty && import.read_only && Path::new(import.target).starts_with(&target)
    }) {
        property(format!(
            "BindReadOnlyPaths={}:{}",
            path_property(import.source)?,
            path_property(Path::new(import.target))?
        ));
    }
    property(format!(
        "BindPaths={}:/tmp",
        path_property(launch.temporary)?
    ));
    property("ReadWritePaths=+/tmp".into());
    if !administrator {
        // Give each protected native unit its own RAM-backed tmpfs at /dev/shm so
        // decrypted browser profiles never touch disk and are discarded on exit.
        property("TemporaryFileSystem=/dev/shm:mode=1777,nosuid,nodev".into());
        property("ReadWritePaths=+/dev/shm".into());
    }

    for (source, target) in docker_mounts(launch.docker_data, launch.docker_runtime, administrator)
    {
        property(format!("BindPaths={}:{}", path_property(&source)?, target));
        property(format!("ReadWritePaths=+{target}"));
    }
    let docker_tools = std::env::var("CAIRN_NATIVE_DOCKER_TOOLS")
        .unwrap_or_else(|_| "/opt/cairn-native/docker-tools/v2".into());
    property(format!(
        "BindReadOnlyPaths={}:/opt/cairn-docker",
        path_property(Path::new(&docker_tools))?
    ));
    if administrator {
        property(format!(
            "BindReadOnlyPaths={}:/run/cairn-entrypoint/docker",
            path_property(&launch.docker_runtime.join("docker"))?
        ));
        if let Some(mount) = codex_daemon_mount(launch.plan, launch.identity) {
            property(mount);
            // Keep PATH discovery intact on hosts with a different installation.
            if Path::new("/usr/bin/bwrap").is_file() && Path::new("/usr/bin/setpriv").is_file() {
                property(format!(
                    "BindReadOnlyPaths={}:/run/cairn-entrypoint/bwrap",
                    path_property(&launch.docker_runtime.join("bwrap"))?
                ));
            }
        }
    }
    let channel = launch.root.with_extension("r").join("mcp.sock");
    if channel.exists() {
        property(format!(
            "BindReadOnlyPaths={}:/run/cairn-mcp.sock",
            path_property(&channel)?
        ));
    }
    if !administrator {
        property("DeviceAllow=/dev/net/tun rw".into());
        property("BindPaths=/dev/net/tun".into());
    }

    for binding in launch.home_bindings {
        let key = if binding.read_only {
            "BindReadOnlyPaths"
        } else {
            "BindPaths"
        };
        property(format!(
            "{key}={}:{}",
            path_property(&binding.source)?,
            path_property(&binding.target)?
        ));
        if !binding.read_only {
            property(format!(
                "ReadWritePaths=+{}",
                path_property(&binding.target)?
            ));
        }
    }
    let tools = tools(text(launch.plan, "runtimeId"))?;
    property(format!(
        "BindReadOnlyPaths={}:/opt/cairn-native-tools",
        path_property(&tools)?
    ));
    let has_browser = if let Some(browser) = browser_bundle()? {
        property(format!(
            "BindReadOnlyPaths={}:/opt/cairn-browser",
            path_property(&browser)?
        ));
        true
    } else {
        false
    };
    property(format!(
        "BindReadOnlyPaths={}:/run/cairn-plan.json",
        path_property(&launch.root.with_extension("plan.json"))?
    ));
    property(format!(
        "BindReadOnlyPaths={}:/run/cairn-entrypoint/cairn",
        path_property(&std::env::current_exe()?)?
    ));
    if let Some(auth) = launch.auth {
        property(format!(
            "BindReadOnlyPaths={}:/run/cairn-auth.sock",
            path_property(auth)?
        ));
    }
    let inbox = launch
        .data
        .join("runs")
        .join(text(launch.plan, "runId"))
        .join("chat-input");
    property(format!(
        "BindReadOnlyPaths={}:/run/cairn-chat",
        path_property(&inbox)?
    ));
    // Expose only GPU device nodes, never input devices, block devices or the Docker socket.
    let mut devices = Vec::new();
    if Path::new("/dev/kfd").exists() {
        devices.push(PathBuf::from("/dev/kfd"));
    }
    if Path::new("/dev/dri").exists() {
        devices.push(PathBuf::from("/dev/dri"));
    }
    if let Ok(entries) = std::fs::read_dir("/dev") {
        for entry in entries.flatten() {
            if entry.file_name().to_string_lossy().starts_with("nvidia") {
                devices.push(entry.path());
            }
        }
    }
    for device in devices.into_iter().filter(|_| !administrator) {
        property(format!("BindPaths={}", path_property(&device)?));
        if device.is_dir() {
            for entry in std::fs::read_dir(&device)?.flatten() {
                if entry.file_type()?.is_char_device() {
                    property(format!("DeviceAllow={} rw", path_property(&entry.path())?));
                }
            }
        } else if std::fs::symlink_metadata(&device)?
            .file_type()
            .is_char_device()
        {
            property(format!("DeviceAllow={} rw", path_property(&device)?));
        }
    }
    args.extend(
        [
            "--setenv=HOME=/home/node",
            "--setenv=CAIRN_AUTH_SOCKET=/run/cairn-auth.sock",
        ]
        .map(String::from),
    );
    if has_browser {
        args.push("--setenv=CAIRN_BROWSER_DIR=/opt/cairn-browser".into());
    }
    if launch.conversation.is_some() {
        args.extend(
            [
                // Helpers execute before namespace entry and before NNP. Never
                // search agent-writable directories, including for iptables.
                "--setenv=PATH=/opt/cairn-docker/bin:/usr/sbin:/usr/bin:/sbin:/bin",
                "--setenv=HOME=/run/cairn-docker",
                "--setenv=XDG_RUNTIME_DIR=/run/cairn-docker",
                "--",
                "/opt/cairn-docker/bin/rootlesskit",
                "--state-dir=/run/cairn-rootlesskit",
                "--subid-source=static",
                "--net=slirp4netns",
                "--disable-host-loopback",
                "--port-driver=none",
                "--pidns",
                "--ipcns",
                "--utsns",
                "--copy-up=/etc",
                "--propagation=rslave",
                "/run/cairn-entrypoint/cairn",
                "native-enclave",
            ]
            .map(String::from),
        );
    } else {
        args.extend([
            "--setenv=PATH=/run/cairn-entrypoint:/opt/cairn-native-tools/bin:/home/node/.local/bin:/usr/local/bin:/usr/bin:/bin",
            "--", "/run/cairn-entrypoint/cairn", "environment-entry",
        ].map(String::from));
    }
    Ok(args)
}

pub(super) fn spawn_prepared(arguments: Vec<String>) -> Result<Child> {
    command("/usr/bin/systemd-run")
        .args(arguments)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(Error::from)
}

pub fn tools(runtime: &str) -> Result<PathBuf> {
    let current = PathBuf::from(
        std::env::var("CAIRN_NATIVE_TOOLS")
            .map_err(|_| Error::bad("Missing native tool bundle."))?,
    );
    let release_path = current
        .parent()
        .ok_or_else(|| Error::bad("Invalid native tool bundle path."))?
        .join("release.json");
    let release: Value = serde_json::from_slice(&std::fs::read(release_path)?)?;
    let expected_runtime = crate::nodes::component_runtime();
    if release["runtimeId"] != expected_runtime
        || release["os"] != "linux"
        || release["arch"] != "x86_64"
        || !current.join("manifest.json").is_file()
    {
        return Err(Error::conflict(
            "Native tool version mismatch; reinstall the current component bundle.",
        ));
    }
    if runtime != expected_runtime {
        return Err(Error::unavailable(
            "The pinned coding-engine runtime is not installed on this native node.",
        ));
    }
    Ok(current)
}

pub fn browser_bundle() -> Result<Option<PathBuf>> {
    browser_bundle_from(std::env::var("CAIRN_NATIVE_BROWSER").ok().as_deref())
}

fn browser_bundle_from(configured: Option<&str>) -> Result<Option<PathBuf>> {
    let Some(configured) = configured.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let path = PathBuf::from(configured);
    if !path.join("manifest.json").is_file() || !path.join("mcp-server.mjs").is_file() {
        return Err(Error::conflict(
            "Native browser bundle is incomplete; reinstall the current component bundle.",
        ));
    }
    Ok(Some(path))
}

const FREEZER_CONFIRM_TIMEOUT: Duration = Duration::from_secs(5);
const FREEZER_CONFIRM_INTERVAL: Duration = Duration::from_millis(50);

async fn workload_frozen(group: &Path) -> Result<bool> {
    let events = tokio::fs::read_to_string(group.join("cgroup.events")).await?;
    if !events.lines().any(|line| line == "populated 1")
        || !events.lines().any(|line| line == "frozen 1")
    {
        return Ok(false);
    }

    // An ancestor freeze alone does not establish a request on this unit.
    let requested = tokio::fs::read_to_string(group.join("cgroup.freeze")).await?;
    Ok(requested.trim() == "1")
}

async fn confirm_freezer_state<F, Fut>(
    paused: bool,
    timeout: Duration,
    interval: Duration,
    mut read_state: F,
    group: &Path,
    reassert_freeze: impl AsyncFnOnce() -> Result<()>,
) -> Result<()>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<String>>,
{
    let expected = if paused { "frozen" } else { "running" };
    let transitional = if paused { "freezing" } else { "thawing" };
    let previous = if paused { "running" } else { "frozen" };
    let mut refresh = Some(reassert_freeze);

    tokio::time::timeout(timeout, async {
        loop {
            let state = read_state().await?;
            let state = state.trim();
            if state == expected {
                return Ok(());
            }
            if state != transitional && state != previous {
                return Err(Error::unavailable(
                    "Native storage CPU transition was not confirmed.",
                ));
            }

            // systemd 255 can settle on "running" while a delegated tree is
            // still freezing, then miss the final kernel event. A second freeze
            // makes it re-read the kernel. Never credit that request as proof.
            if paused
                && state == "running"
                && refresh.is_some()
                && workload_frozen(group).await?
                && let Some(reassert) = refresh.take()
            {
                reassert().await?;
            }

            tokio::time::sleep(interval).await;
        }
    })
    .await
    .map_err(|_| Error::unavailable("Native storage CPU transition was not confirmed."))?
}

async fn request_freezer_state(unit: &str, paused: bool) -> Result<()> {
    let action = if paused { "freeze" } else { "thaw" };
    let result = output("/usr/bin/systemctl", &[action, unit]).await?;
    if !result.status.success() {
        return Err(Error::unavailable(
            "Native storage CPU transition was refused.",
        ));
    }
    Ok(())
}

/// Freeze the entire workload, including descendants. An acknowledged command
/// alone is insufficient: report paused only once systemd confirms the state.
pub async fn set_paused(attempt: &str, paused: bool) -> Result<()> {
    let unit = unit(attempt)?;
    let group = Path::new("/sys/fs/cgroup").join(attempt_cgroup(attempt)?.trim_start_matches('/'));
    request_freezer_state(&unit, paused).await?;

    confirm_freezer_state(
        paused,
        FREEZER_CONFIRM_TIMEOUT,
        FREEZER_CONFIRM_INTERVAL,
        || async {
            let state = output(
                "/usr/bin/systemctl",
                &["show", &unit, "--property=FreezerState", "--value"],
            )
            .await?;
            if !state.status.success() {
                return Err(Error::unavailable(
                    "Native storage CPU transition was not confirmed.",
                ));
            }
            Ok(String::from_utf8_lossy(&state.stdout).into_owned())
        },
        &group,
        || request_freezer_state(&unit, true),
    )
    .await
}

#[cfg(test)]
mod system_path_tests {
    use super::*;

    #[test]
    fn protected_workloads_can_read_the_arch_certificate_bundle() {
        let host = tempfile::tempdir().unwrap();
        let bundle = host
            .path()
            .join("etc/ca-certificates/extracted/tls-ca-bundle.pem");
        let link = host.path().join("etc/ssl/certs/ca-certificates.crt");
        for file in [&bundle, &link] {
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        }
        std::fs::write(&bundle, "certificates").unwrap();
        std::os::unix::fs::symlink("../../ca-certificates/extracted/tls-ca-bundle.pem", &link)
            .unwrap();

        let host_root = host.path().canonicalize().unwrap();
        let target = link.canonicalize().unwrap();
        let target = Path::new("/").join(target.strip_prefix(&host_root).unwrap());

        let visible: Vec<_> = system_paths(&host_root).collect();
        assert!(
            visible.iter().any(|path| target.starts_with(path)),
            "{} is not visible through {visible:?}",
            target.display()
        );
        assert!(
            !visible.contains(&"/etc/fonts"),
            "Missing paths stay unbound."
        );
    }
}

#[cfg(test)]
mod docker_mount_tests {
    use super::*;

    #[test]
    fn only_protected_docker_gets_a_private_shim_directory() {
        let (data, runtime) = (Path::new("/data"), Path::new("/runtime"));
        let shim = (runtime.join("containerd"), "/run/containerd");

        assert!(docker_mounts(data, runtime, false).contains(&shim));
        assert!(!docker_mounts(data, runtime, true).contains(&shim));
    }
}

#[cfg(test)]
mod slice_path_tests {
    use super::*;

    #[test]
    fn cgroup_path_contains_each_systemd_slice_ancestor() {
        assert_eq!(
            slice_cgroup("cairn-native-node-workloads.slice"),
            "/cairn.slice/cairn-native.slice/cairn-native-node.slice/cairn-native-node-workloads.slice"
        );
        assert_eq!(
            slice_cgroup("custom_node-workloads.slice"),
            "/custom_node.slice/custom_node-workloads.slice"
        );
    }

    #[test]
    fn attempt_slice_is_one_level_above_the_unchanged_service() {
        let id = "01234567-89ab-cdef-0123-456789abcdef";
        let slice = attempt_slice(id).unwrap();
        let workloads = workload_slice().unwrap();
        let stem = workloads.strip_suffix(".slice").unwrap();
        assert_eq!(
            slice,
            format!("{stem}-0123456789abcdef0123456789abcdef.slice")
        );
        let root = workload_cgroup().unwrap();
        let service = format!("cairn-native-{id}.service");
        assert_eq!(
            attempt_cgroup(id).unwrap(),
            format!("{root}/{slice}/{service}")
        );
        assert!(attempt_slice("not-an-attempt").is_err());
    }

    #[tokio::test]
    async fn only_an_empty_attempt_slice_can_be_retired() {
        let group = tempfile::tempdir().unwrap();
        assert!(!attempt_slice_ready_for_removal(group.path()).await.unwrap());

        let events = group.path().join("cgroup.events");
        let stats = group.path().join("cgroup.stat");
        std::fs::write(&events, "populated 1\n").unwrap();
        std::fs::write(&stats, "nr_descendants 0\n").unwrap();
        assert!(attempt_slice_ready_for_removal(group.path()).await.is_err());

        std::fs::write(&events, "populated 0\nfrozen 0\n").unwrap();
        std::fs::write(&stats, "nr_descendants 1\n").unwrap();
        assert!(attempt_slice_ready_for_removal(group.path()).await.is_err());

        std::fs::write(&stats, "nr_descendants 0\nnr_dying_descendants 1\n").unwrap();
        assert!(attempt_slice_ready_for_removal(group.path()).await.unwrap());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn terminal_workload_waits_for_the_last_tasks_to_leave() {
        for state in ["failed", "inactive"] {
            let mut samples = ["populated 1", "populated 1", "populated 0"].into_iter();
            let deadline = tokio::time::Instant::now() + SUPERVISOR_TIMEOUT;
            let events = observe_workload_events(state, true, deadline, || {
                std::future::ready(Ok(samples.next().unwrap().into()))
            })
            .await
            .unwrap();
            assert_eq!(events, "populated 0");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_permanently_populated_workload_stays_unconfirmed() {
        let start = tokio::time::Instant::now();
        let deadline = start + Duration::from_millis(125);
        let mut reads = 0;
        let events = observe_workload_events("failed", true, deadline, || {
            reads += 1;
            std::future::ready(Ok("populated 1\nfrozen 0".into()))
        })
        .await
        .unwrap();
        assert_eq!(workload_populated(&events), Some(true));
        assert_eq!(reads, 3);
        assert_eq!(tokio::time::Instant::now(), deadline);
    }

    #[tokio::test(start_paused = true)]
    async fn workload_drain_never_extends_stop_or_credits_a_stalled_read() {
        for remaining in [Duration::from_millis(75), SUPERVISOR_TIMEOUT] {
            let start = tokio::time::Instant::now();
            let mut reads = 0;
            let events = observe_workload_events("failed", true, start + remaining, || {
                reads += 1;
                let first = reads == 1;
                async move {
                    if first {
                        return Ok("populated 1".into());
                    }
                    if remaining == SUPERVISOR_TIMEOUT {
                        std::future::pending::<()>().await;
                    }
                    tokio::time::sleep_until(start + remaining).await;
                    Ok("populated 0".into())
                }
            })
            .await
            .unwrap();
            assert_eq!(workload_populated(&events), Some(true));
            assert_eq!(reads, 2);
            assert_eq!(start.elapsed(), remaining.min(Duration::from_secs(1)));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn workload_drain_requires_a_terminal_stop_and_known_population() {
        let start = tokio::time::Instant::now();
        for (state, stopped, initial, expected) in [
            ("active", true, "populated 1", Some(true)),
            ("failed", false, "populated 1", Some(true)),
            ("inactive", true, "populated 0", Some(false)),
            ("failed", true, "frozen 0", None),
            ("failed", true, "populated 1\npopulated 0", None),
        ] {
            let events =
                observe_workload_events(state, stopped, start + SUPERVISOR_TIMEOUT, || {
                    std::future::ready(Ok(initial.into()))
                })
                .await
                .unwrap();
            assert_eq!(workload_populated(&events), expected);
            assert_eq!(start.elapsed(), Duration::ZERO);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn workload_drain_preserves_removal_and_read_errors() {
        use std::io::ErrorKind;
        for kind in [ErrorKind::NotFound, ErrorKind::PermissionDenied] {
            let mut samples = [Ok("populated 1".into()), Err(kind.into())].into_iter();
            let deadline = tokio::time::Instant::now() + SUPERVISOR_TIMEOUT;
            let error = observe_workload_events("failed", true, deadline, || {
                std::future::ready(samples.next().unwrap())
            })
            .await
            .unwrap_err();
            assert_eq!(error.kind(), kind);
        }
    }

    #[test]
    fn only_administrator_codex_gets_a_private_daemon_mount() {
        let identity = Identity {
            user: "workload".into(),
            uid: 987,
            gid: 654,
        };
        let mut plan = serde_json::json!({
            "nativeMode": { "mode": "administrator" },
            "chat": { "provider": "codex", "sandbox": "yolo" },
        });
        assert_eq!(
            codex_daemon_mount(&plan, &identity).as_deref(),
            Some(
                "TemporaryFileSystem=/tmp/codex-daemon-987:mode=0700,uid=987,gid=654,nosuid,nodev,size=1M"
            )
        );

        plan["chat"]["provider"] = "claude".into();
        assert_eq!(codex_daemon_mount(&plan, &identity), None);

        plan["chat"]["provider"] = "codex".into();
        plan["nativeMode"]["mode"] = "protected".into();
        assert_eq!(codex_daemon_mount(&plan, &identity), None);
    }

    #[test]
    fn concurrent_attempts_share_the_owner_budget() {
        let budget = crate::microvm::budget::Budget {
            slots: 6,
            limits: crate::nodes::Resources {
                cpu: 12,
                memory_mi_b: 32768,
                disk_mi_b: 512000,
            },
        };
        let gib = 1_073_741_824_u64;
        let properties = budget_properties(&budget);
        assert!(properties.contains(&"CPUQuota=1200%".into()));
        assert!(properties.contains(&format!("MemoryMax={}", 32 * gib)));
        assert!(properties.contains(&format!("MemorySwapMax={}", 48 * gib)));
        assert!(workload_slice().unwrap().ends_with("-workloads.slice"));
    }

    #[test]
    fn attempts_may_swap_within_the_shared_budget() {
        // A unit-level MemorySwapMax=0 cancels the slice's allowance and turns
        // MemoryHigh reclaim into an indefinite stall of every attempt. A bounded
        // allowance keeps the attempt's own ceiling an OOM boundary.
        let unit = attempt_resources(4, 16384);
        let swap = 24 * 1_073_741_824_u64;
        assert_eq!(
            unit,
            [
                "CPUQuota=400%".to_owned(),
                "MemoryMax=16384M".to_owned(),
                format!("MemorySwapMax={swap}"),
            ]
        );
        assert!(
            !UNIT_PROPERTIES
                .iter()
                .any(|property| property.starts_with("MemorySwapMax="))
        );
        assert_eq!(swap_allowance(u64::MAX), u64::MAX);
    }

    fn fake_bdi(sys: &Path, max_bytes: u64, strict: u64) -> PathBuf {
        let bdi = sys.join("dev/block/7:1/bdi");
        std::fs::create_dir_all(&bdi).unwrap();
        std::fs::write(bdi.join("max_bytes"), max_bytes.to_string()).unwrap();
        std::fs::write(bdi.join("strict_limit"), strict.to_string()).unwrap();
        std::fs::write(bdi.join("max_ratio_fine"), "1000000").unwrap();
        bdi
    }

    #[test]
    fn only_the_exact_former_limits_are_lifted() {
        let limits = "7:0 rbps=268435456 wbps=268435456 riops=max wiops=max\n\
            259:1 rbps=268435456 wbps=268435456 riops=max wiops=max\n\
            8:0 rbps=268435456 wbps=max riops=max wiops=max\n\
            8:16 rbps=268435456 wbps=268435456 riops=1000 wiops=max\n\
            8:32 rbps=134217728 wbps=134217728 riops=max wiops=max\n";
        let lifted: Vec<_> = formerly_limited(limits).collect();
        assert_eq!(lifted, ["7:0", "259:1"]);
    }

    #[test]
    fn pool_writeback_restores_the_original_share_unless_changed() {
        let sys = tempfile::tempdir().unwrap();
        let device = libc::makedev(7, 1);
        for (limit, strict) in [(23879987200, 0), (1073741824, 1), (244205971, 0)] {
            let bdi = fake_bdi(sys.path(), limit, strict);
            let original = Settings::read(&bdi).unwrap();
            let guard = bound_writeback_in(sys.path(), device, POOL_DIRTY_BYTES).unwrap();
            assert_eq!(attribute(&bdi, "max_bytes").unwrap(), POOL_DIRTY_BYTES);
            assert_eq!(attribute(&bdi, "strict_limit").unwrap(), 1);
            drop(guard);
            assert_eq!(Settings::read(&bdi).unwrap(), original);
        }

        let bdi = fake_bdi(sys.path(), 33554432, 1);
        let guard = bound_writeback_in(sys.path(), device, POOL_DIRTY_BYTES).unwrap();
        assert_eq!(guard.applied, guard.original);
        drop(guard);
        assert_eq!(attribute(&bdi, "max_bytes").unwrap(), 33554432);

        let bdi = fake_bdi(sys.path(), 1073741824, 0);
        let guard = bound_writeback_in(sys.path(), device, POOL_DIRTY_BYTES).unwrap();
        write_knob(&bdi.join("max_ratio_fine"), 500).unwrap();
        drop(guard);
        assert_eq!(attribute(&bdi, "max_ratio_fine").unwrap(), 500);
        assert_eq!(attribute(&bdi, "strict_limit").unwrap(), 1);
    }

    #[test]
    fn pool_writeback_restores_ratio_even_if_strict_limit_is_unwritable() {
        let sys = tempfile::tempdir().unwrap();
        let bdi = fake_bdi(sys.path(), 1073741824, 0);
        let original = Settings::read(&bdi).unwrap();
        write_knob(&bdi.join("max_ratio_fine"), 500).unwrap();
        std::fs::remove_file(bdi.join("strict_limit")).unwrap();
        std::fs::create_dir(bdi.join("strict_limit")).unwrap();

        original.restore(&bdi).unwrap_err();
        assert_eq!(attribute(&bdi, "max_ratio_fine").unwrap(), original.ratio);
    }

    #[test]
    fn pool_writeback_excludes_partitions_and_missing_attributes() {
        let sys = tempfile::tempdir().unwrap();
        let device = libc::makedev(7, 1);
        bound_writeback_in(sys.path(), device, POOL_DIRTY_BYTES).unwrap_err();
        assert!(!sys.path().join("dev").exists());

        let bdi = fake_bdi(sys.path(), 1073741824, 0);
        let partition = bdi.parent().unwrap().join("partition");
        std::fs::write(&partition, "2").unwrap();
        bound_writeback_in(sys.path(), device, POOL_DIRTY_BYTES).unwrap_err();
        assert_eq!(attribute(&bdi, "strict_limit").unwrap(), 0);

        std::fs::remove_file(partition).unwrap();
        std::fs::remove_file(bdi.join("strict_limit")).unwrap();
        bound_writeback_in(sys.path(), device, POOL_DIRTY_BYTES).unwrap_err();
        assert!(!bdi.join("strict_limit").exists());
        assert_eq!(attribute(&bdi, "max_bytes").unwrap(), 1073741824);
    }

    #[test]
    #[ignore = "requires root and an explicitly disposable loop-backed pool"]
    fn pool_writeback_bound_reaches_a_disposable_loop_device() {
        use std::os::unix::fs::MetadataExt;

        let path = std::env::var_os("CAIRN_NATIVE_WRITEBACK_TEST_POOL").unwrap();
        let pool = std::fs::File::open(path).unwrap();
        let device = pool.metadata().unwrap().dev();
        assert_eq!(libc::major(device), 7, "Expected a disposable loop device.");
        let bdi = PathBuf::from(format!("/sys/dev/block/7:{}/bdi", libc::minor(device)));
        let original = Settings::read(&bdi).unwrap();

        let guard = bound_pool_writeback(&pool).unwrap();
        let bound = attribute(&bdi, "max_bytes").unwrap();
        assert_eq!(attribute(&bdi, "strict_limit").unwrap(), 1);
        assert!(bound.abs_diff(POOL_DIRTY_BYTES) <= POOL_DIRTY_BYTES / 100);
        drop(guard);
        assert_eq!(Settings::read(&bdi).unwrap(), original);
    }

    #[tokio::test]
    async fn legacy_or_incomplete_cgroups_cannot_admit_native_execution() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            require_controllers(root.path()).await.unwrap_err().status,
            503
        );
        tokio::fs::write(root.path().join("cgroup.controllers"), b"cpu io pids")
            .await
            .unwrap();
        assert_eq!(
            require_controllers(root.path()).await.unwrap_err().status,
            503
        );
        tokio::fs::write(
            root.path().join("cgroup.controllers"),
            b"cpuset cpu io memory pids",
        )
        .await
        .unwrap();
        require_controllers(root.path()).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_startup_keeps_the_last_state_seen_until_its_deadline() {
        const STARTING: Option<&str> = Some("ActiveState=activating\n");

        let stop = tokio_util::sync::CancellationToken::new();
        let wait = Duration::from_secs(30);
        let answers = |answers: &'static [Option<&'static str>]| {
            let round = std::cell::Cell::new(0);
            move || {
                let answer = answers[round.get().min(answers.len() - 1)];
                round.set(round.get() + 1);
                async move { Ok(answer.map(str::to_owned)) }
            }
        };
        let confirmed = confirm_started(
            &stop,
            wait,
            answers(&[None, STARTING, Some("ActiveState=active\n")]),
        );
        assert!(confirmed.await.is_ok());

        // systemd then stops answering usefully: the state it gave is still known.
        let expired = confirm_started(&stop, wait, answers(&[STARTING, None])).await;
        assert!(matches!(
            expired,
            Err(Unstarted::Expired {
                state: Some("activating")
            })
        ));
        let Err(unstarted) = expired else { return };
        let plain = Error::from(unstarted);
        assert_eq!(
            (plain.status, plain.message.as_str()),
            (408, "Native workload startup was not confirmed.")
        );

        let failed = confirm_started(&stop, wait, || async {
            Err(Error::timeout("Native supervisor operation timed out."))
        });
        assert!(matches!(
            failed.await,
            Err(Unstarted::Unanswered { state: None, .. })
        ));

        stop.cancel();
        let stopped = confirm_started(&stop, wait, answers(&[STARTING])).await;
        assert!(matches!(stopped, Err(Unstarted::Other(error)) if error.status == 409));
    }

    /// Emits the startup report alone: a parallel test would share its callsite.
    #[tokio::test(start_paused = true)]
    async fn an_unconfirmed_startup_says_what_its_unit_was_doing() {
        let (group, proc) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let statistics =
            "usage_usec 17045123\nuser_usec 1045000\nsystem_usec 16000123\nthrottled_usec 0\n";
        std::fs::write(group.path().join("cpu.stat"), statistics).unwrap();
        std::fs::write(group.path().join("cpu.stat.local"), "throttled_usec 2500\n").unwrap();
        std::fs::write(group.path().join("cgroup.procs"), "").unwrap();
        std::fs::create_dir(group.path().join("runner")).unwrap();
        std::fs::write(group.path().join("runner/cgroup.procs"), "43\n44\n").unwrap();
        for (pid, mounts) in [("42", "1\n2\n3\n"), ("43", "1\n2\n")] {
            std::fs::create_dir(proc.path().join(pid)).unwrap();
            std::fs::write(proc.path().join(pid).join("mountinfo"), mounts).unwrap();
        }
        let output = crate::test_capture::Capture::default();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(output.clone())
            .finish();
        let _logs = tracing::dispatcher::set_default(&tracing::Dispatch::new(subscriber));
        let stop = tokio_util::sync::CancellationToken::new();
        let explain = async |unstarted: Unstarted, shown: Option<&str>| {
            let shown = async { Ok(shown.map(str::to_owned)) };
            output.clear();
            let error = unstarted
                .explain_from("attempt", &stop, shown, group.path(), proc.path())
                .await;
            (error.status, error.message, output.text())
        };

        let busy = Unstarted::Expired { state: None };
        let shown = "MainPID=42\nActiveState=activating\n";
        let (status, message, logs) = explain(busy, Some(shown)).await;
        assert_eq!(status, 408);
        assert_eq!(
            message,
            "Native workload startup was not confirmed. The last state of its unit was activating, after 17.0 s of CPU time."
        );
        assert!(
            logs.contains("answered=true active_state=\"activating\" cpu_ms=17045 user_ms=1045 system_ms=16000 throttled_ms=2 mounts=3"),
            "{logs}"
        );

        // A systemd that does not answer does not hide the other observations.
        let state = Some("activating");
        let (_, message, logs) = explain(Unstarted::Expired { state }, None).await;
        assert_eq!(
            message,
            "Native workload startup was not confirmed. systemd did not answer a last request. The last state of its unit was activating, after 17.0 s of CPU time."
        );
        assert!(
            logs.contains("answered=false active_state=\"activating\" cpu_ms=17045 user_ms=1045 system_ms=16000 throttled_ms=2 mounts=2"),
            "{logs}"
        );
        let error = Error::timeout("Native supervisor operation timed out.");
        let silent = Unstarted::Unanswered { error, state: None };
        let (status, message, logs) = explain(silent, None).await;
        assert_eq!(
            (status, message.as_str()),
            (408, "Native supervisor operation timed out.")
        );
        assert!(
            logs.contains("answered=false active_state=\"unavailable\" cpu_ms=17045"),
            "{logs}"
        );

        // A stop keeps its own deadline, even while systemd is still silent.
        output.clear();
        let pending = std::future::pending();
        let interrupted = Unstarted::Expired { state }.explain_from(
            "attempt",
            &stop,
            pending,
            group.path(),
            proc.path(),
        );
        let (error, ()) = tokio::join!(interrupted, async { stop.cancel() });
        assert_eq!(error.message, "Native workload startup was not confirmed.");
        assert!(output.text().is_empty(), "{}", output.text());
    }

    #[tokio::test]
    async fn stale_running_state_requires_systemd_to_confirm_the_frozen_workload() {
        let group = tempfile::tempdir().unwrap();
        std::fs::write(group.path().join("cgroup.freeze"), "1\n").unwrap();
        std::fs::write(
            group.path().join("cgroup.events"),
            "populated 1\nfrozen 1\n",
        )
        .unwrap();
        let refreshed = std::cell::Cell::new(false);

        confirm_freezer_state(
            true,
            Duration::from_millis(500),
            Duration::from_millis(5),
            || async {
                Ok(if refreshed.get() {
                    "frozen\n"
                } else {
                    "running\n"
                }
                .to_owned())
            },
            group.path(),
            async || {
                refreshed.set(true);
                Ok(())
            },
        )
        .await
        .unwrap();
        assert!(refreshed.get());
    }

    #[tokio::test]
    async fn kernel_freeze_alone_cannot_confirm_a_pause() {
        let group = tempfile::tempdir().unwrap();
        for (requested, events, should_refresh) in [
            ("1", "populated 1\nfrozen 1", true),
            ("0", "populated 1\nfrozen 1", false),
            ("1", "populated 1\nfrozen 0", false),
            ("1", "populated 0\nfrozen 1", false),
            ("1", "populated 1", false),
        ] {
            std::fs::write(group.path().join("cgroup.freeze"), requested).unwrap();
            std::fs::write(group.path().join("cgroup.events"), events).unwrap();
            let mut refreshed = false;
            let result = confirm_freezer_state(
                true,
                Duration::from_millis(100),
                Duration::from_millis(5),
                || async { Ok("running\n".to_owned()) },
                group.path(),
                async || {
                    refreshed = true;
                    Ok(())
                },
            )
            .await;
            assert_eq!(result.unwrap_err().status, 503);
            assert_eq!(refreshed, should_refresh);
        }
    }

    #[tokio::test]
    async fn freezer_confirmation_waits_for_transitional_states_and_fails_closed() {
        let mut freeze_states = ["freezing\n", "freezing\n", "frozen\n"].into_iter();
        confirm_freezer_state(
            true,
            Duration::from_millis(500),
            Duration::from_millis(5),
            || {
                let next = freeze_states.next().unwrap_or("frozen\n").to_owned();
                async move { Ok(next) }
            },
            Path::new("unused"),
            async || panic!("Unexpected freeze request"),
        )
        .await
        .unwrap();

        let mut thaw_states = ["frozen\n", "thawing\n", "running\n"].into_iter();
        confirm_freezer_state(
            false,
            Duration::from_millis(500),
            Duration::from_millis(5),
            || {
                let next = thaw_states.next().unwrap_or("running\n").to_owned();
                async move { Ok(next) }
            },
            Path::new("unused"),
            async || panic!("Unexpected freeze request"),
        )
        .await
        .unwrap();

        let stuck = confirm_freezer_state(
            true,
            Duration::from_millis(20),
            Duration::from_millis(5),
            || async { Ok("freezing\n".to_owned()) },
            Path::new("unused"),
            async || panic!("Unexpected freeze request"),
        )
        .await;
        assert_eq!(stuck.unwrap_err().status, 503);

        let unexpected = confirm_freezer_state(
            true,
            Duration::from_secs(5),
            Duration::from_millis(50),
            || async { Ok("unknown\n".to_owned()) },
            Path::new("unused"),
            async || panic!("Unexpected freeze request"),
        )
        .await;
        assert_eq!(unexpected.unwrap_err().status, 503);
    }

    #[test]
    fn browser_bundle_validates_env_and_required_files() {
        assert_eq!(browser_bundle_from(None).unwrap(), None);
        assert_eq!(browser_bundle_from(Some("   ")).unwrap(), None);

        let dir = tempfile::tempdir().unwrap();
        let dir_str = dir.path().to_str().unwrap();
        let missing = browser_bundle_from(Some(dir_str)).unwrap_err();
        assert_eq!(missing.status, 409);

        std::fs::write(dir.path().join("manifest.json"), "{}").unwrap();
        std::fs::write(dir.path().join("mcp-server.mjs"), "").unwrap();
        assert_eq!(
            browser_bundle_from(Some(dir_str)).unwrap(),
            Some(dir.path().to_path_buf())
        );
    }
}
