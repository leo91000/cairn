//! Linux process ownership lives in systemd, including when the node daemon crashes.
use crate::{
    error::{Error, Result},
    validation::text,
};
use serde_json::Value;
use std::{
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

async fn output(binary: &str, args: &[&str]) -> Result<std::process::Output> {
    tokio::time::timeout(Duration::from_secs(25), command(binary).args(args).output())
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
    bound_pool_writeback(&pool).await;

    let mut properties = budget_properties(budget);
    properties.extend(io_properties(&pool, 256 * 1_048_576)?);
    let mut args = vec!["set-property", "--runtime", &slice];
    args.extend(properties.iter().map(String::as_str));
    if !output("/usr/bin/systemctl", &args).await?.status.success() {
        return Err(Error::unavailable(
            "Could not apply the shared native CPU/RAM budget.",
        ));
    }
    Ok(())
}

/// Actual aggregate workload RAM; freezing peers does not free their memory.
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

pub(super) async fn wait_started(
    attempt: &str,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<()> {
    let unit = unit(attempt)?;
    let arguments = ["show", &unit, "--property=ActiveState", "--value"];
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            tokio::select! {
                () = stop.cancelled() => return Err(Error::conflict("Native execution stopped before CPU control was ready.")),
                result = output("/usr/bin/systemctl", &arguments) => {
                    let result = result?;
                    if result.status.success() && result.stdout == b"active\n" { return Ok(()); }
                },
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }).await.map_err(|_| Error::timeout("Native workload startup was not confirmed."))?
}

/// Each attempt's read/write ceiling on the shared data pool.
const ATTEMPT_IO_BYTES_PER_SECOND: u64 = 64 * 1_048_576;

/// Dirty pages the data pool may hold: about four seconds of one attempt's
/// write ceiling.
const POOL_DIRTY_BYTES: u64 = 4 * ATTEMPT_IO_BYTES_PER_SECOND;

/// Close, recovery and base seeding call syncfs on the whole shared pool. That
/// call waits for every attempt's dirty pages, written back at the owning
/// attempt's capped rate: gigabytes left by one build stalled other
/// conversations for minutes. A strict per-device bound instead throttles the
/// writer itself, at the rate it is already capped to.
async fn bound_pool_writeback(pool: &Path) {
    use std::os::unix::fs::MetadataExt;

    let device = match tokio::fs::metadata(pool).await {
        Ok(metadata) => metadata.dev(),
        Err(error) => {
            tracing::warn!(%error, "Native data pool writeback remains unbounded");
            return;
        }
    };
    if let Err(error) = bound_writeback_in(Path::new("/sys"), device, POOL_DIRTY_BYTES).await {
        tracing::warn!(%error, "Native data pool writeback remains unbounded");
    }
}

async fn bound_writeback_in(sys: &Path, device: u64, bytes: u64) -> std::io::Result<()> {
    let block =
        sys.join("dev/block")
            .join(format!("{}:{}", libc::major(device), libc::minor(device)));
    if !tokio::fs::try_exists(&block).await? {
        return Err(std::io::Error::other("the pool is not on a block device"));
    }

    // A partition shares its disk's writeback state with its siblings, which
    // can include the host root filesystem. Leave that device to its owner.
    if tokio::fs::try_exists(block.join("partition")).await? {
        return Err(std::io::Error::other(
            "the pool is a partition whose disk writeback is shared",
        ));
    }

    // An operator's strict bound at or below this one already keeps syncfs
    // short: never loosen it. The kernel stores max_bytes as a share of the
    // global dirty limit, so its readback drifts with available memory.
    let bdi = block.join("bdi");
    let strict = tokio::fs::read_to_string(bdi.join("strict_limit")).await?;
    let current = tokio::fs::read_to_string(bdi.join("max_bytes")).await?;
    let within = current
        .trim()
        .parse::<u64>()
        .is_ok_and(|current| current <= bytes);
    if strict.trim() == "1" && within {
        return Ok(());
    }

    // max_bytes (Linux 6.2+) only binds when strict_limit is set; otherwise the
    // global dirty threshold applies first. Set the bound before enabling it,
    // so a failure never leaves a strict share of the default ratio.
    write_knob(&bdi.join("max_bytes"), &bytes.to_string()).await?;
    write_knob(&bdi.join("strict_limit"), "1").await
}

/// A sysfs attribute either exists or the kernel lacks it: never create one.
async fn write_knob(path: &Path, value: &str) -> std::io::Result<()> {
    use tokio::io::AsyncWriteExt;

    let mut knob = tokio::fs::OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(path)
        .await?;
    knob.write_all(value.as_bytes()).await?;
    knob.flush().await
}

/// Apply rate caps to the actual backing filesystem, including buffered ext4
/// writeback. IOWeight alone only shares contention and does not bound a rate.
fn io_properties(path: &Path, bytes_per_second: u64) -> Result<Vec<String>> {
    let path = path_property(path)?;
    Ok(vec![
        format!("IOReadBandwidthMax={path} {bytes_per_second}"),
        format!("IOWriteBandwidthMax={path} {bytes_per_second}"),
    ])
}

fn budget_properties(budget: &crate::microvm::budget::Budget) -> Vec<String> {
    let memory = budget.limits.memory_mi_b.saturating_mul(1_048_576);
    vec![
        format!("CPUQuota={}%", u64::from(budget.limits.cpu) * 100),
        format!("MemoryMax={memory}"),
        format!("MemoryHigh={}", memory - memory / 10),
        "MemorySwapMax=0".into(),
        "CPUWeight=10".into(),
        "IOWeight=10".into(),
    ]
}

pub async fn stop_workload(attempt: &str) -> Result<()> {
    stop_workload_in(&super::state_dir(), attempt).await
}

pub(super) async fn stop_workload_in(state_directory: &Path, attempt: &str) -> Result<()> {
    let unit = unit(attempt)?;
    // systemd refuses stop jobs for frozen units. Protection/lease fencing can
    // leave an owned workload frozen; restore signal delivery before stopping.
    let _ = output("/usr/bin/systemctl", &["thaw", &unit]).await?;
    if let Err(error) = super::docker::lifecycle::stop_attempt(state_directory, attempt).await {
        tracing::warn!(attempt, %error, "Native Docker could not stop cleanly; fencing its cgroup");
    }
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
        match tokio::fs::read_to_string(&path).await {
            Ok(events) => {
                frozen = diagnostics::frozen(&events);
                observed_group = path.parent().map(Path::to_owned);
                events.lines().any(|line| line == "populated 1")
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

fn guardian_unit(attempt: &str) -> Result<String> {
    crate::validation::uuid(attempt)?;
    Ok(format!("cairn-native-guardian-{attempt}.service"))
}

pub async fn stop(attempt: &str) -> Result<()> {
    stop_workload(attempt).await?;
    let _ = output("/usr/bin/systemctl", &["stop", &guardian_unit(attempt)?]).await?;
    Ok(())
}

pub async fn start_guardian(attempt: &str, lease: &Path) -> Result<()> {
    let parent = supervisor_unit()?;
    let binary = std::env::current_exe()?;
    let args = vec![
        "--quiet".into(),
        "--collect".into(),
        "--service-type=exec".into(),
        format!("--unit={}", guardian_unit(attempt)?),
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
    pub docker_data: Option<&'a Path>,
    pub docker_runtime: Option<&'a Path>,
    pub temporary: &'a Path,
    pub auth: Option<&'a Path>,
    pub startup_pool: &'a Path,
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
    let administrator = launch.plan["nativeMode"]["mode"] == "administrator";
    let mut property = |value: String| args.push(format!("--property={value}"));
    for value in [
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
        "MemorySwapMax=0",
        "OOMScoreAdjust=1000",
        "OOMPolicy=kill",
        "CPUWeight=10",
        "IOWeight=10",
        "Nice=10",
    ] {
        let restriction = value.starts_with("Protect")
            || value.starts_with("Restrict")
            || value.starts_with("NoNewPrivileges=")
            || value.starts_with("CapabilityBoundingSet=")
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
        for group in ["render", "video"] {
            if std::fs::read_to_string("/etc/group")?
                .lines()
                .any(|line| line.starts_with(&format!("{group}:")))
            {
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
    property(format!(
        "BindsTo={} {}",
        supervisor_unit()?,
        guardian_unit(launch.id)?
    ));
    property(format!(
        "After={} {}",
        supervisor_unit()?,
        guardian_unit(launch.id)?
    ));
    property(format!("CPUQuota={}%", cpu * 100));
    property(format!("MemoryMax={}M", memory));
    for limit in io_properties(launch.workspace, ATTEMPT_IO_BYTES_PER_SECOND)? {
        property(limit);
    }
    property(format!("Slice={}", workload_slice()?));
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
    for source in [
        "/usr",
        "/bin",
        "/sbin",
        "/lib",
        "/lib64",
        "/etc/ssl",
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
    ] {
        if !administrator && Path::new(source).exists() {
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
    if let (Some(docker_data), Some(docker_runtime)) = (launch.docker_data, launch.docker_runtime) {
        for (source, target) in [
            (docker_data.to_owned(), "/var/lib/cairn-docker"),
            (docker_runtime.join("runtime"), "/run/cairn-docker"),
            (docker_runtime.join("rootlesskit"), "/run/cairn-rootlesskit"),
            (docker_runtime.join("plugins"), "/run/docker/plugins"),
        ] {
            property(format!("BindPaths={}:{}", path_property(&source)?, target));
            property(format!("ReadWritePaths=+{target}"));
        }
        let tools = std::env::var("CAIRN_NATIVE_DOCKER_TOOLS")
            .unwrap_or_else(|_| "/opt/cairn-native/docker-tools/v2".into());
        property(format!(
            "BindReadOnlyPaths={}:/opt/cairn-docker",
            path_property(Path::new(&tools))?
        ));
        if administrator {
            property(format!(
                "BindReadOnlyPaths={}:/run/cairn-entrypoint/docker",
                path_property(&docker_runtime.join("docker"))?
            ));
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
    }
    let bindings: Vec<super::home::Binding> = serde_json::from_value(
        launch
            .plan
            .get("nativeHomeBindings")
            .cloned()
            .unwrap_or_else(|| serde_json::json!([])),
    )?;
    for binding in bindings {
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
    let group = Path::new("/sys/fs/cgroup")
        .join(workload_cgroup()?.trim_start_matches('/'))
        .join(&unit);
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
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let properties = budget_properties(&budget);
        assert!(properties.contains(&"CPUQuota=1200%".into()));
        assert!(properties.contains(&format!("MemoryMax={}", 32768_u64 * 1_048_576)));
        assert!(properties.contains(&"MemorySwapMax=0".into()));
        assert!(workload_slice().unwrap().ends_with("-workloads.slice"));
    }

    #[tokio::test]
    async fn pool_writeback_is_bounded_only_on_its_own_device() {
        let sys = tempfile::tempdir().unwrap();
        let loop_device = libc::makedev(7, 1);
        let bdi = sys.path().join("dev/block/7:1/bdi");
        tokio::fs::create_dir_all(&bdi).await.unwrap();
        tokio::fs::write(bdi.join("max_bytes"), b"23879987200")
            .await
            .unwrap();
        tokio::fs::write(bdi.join("strict_limit"), b"0")
            .await
            .unwrap();

        bound_writeback_in(sys.path(), loop_device, POOL_DIRTY_BYTES)
            .await
            .unwrap();
        assert_eq!(
            tokio::fs::read_to_string(bdi.join("max_bytes"))
                .await
                .unwrap(),
            "268435456"
        );
        assert_eq!(
            tokio::fs::read_to_string(bdi.join("strict_limit"))
                .await
                .unwrap(),
            "1"
        );

        let partition = sys.path().join("dev/block/259:2");
        tokio::fs::create_dir_all(partition.join("bdi"))
            .await
            .unwrap();
        tokio::fs::write(partition.join("partition"), b"2")
            .await
            .unwrap();
        bound_writeback_in(sys.path(), libc::makedev(259, 2), POOL_DIRTY_BYTES)
            .await
            .unwrap_err();
        assert!(
            !tokio::fs::try_exists(partition.join("bdi/strict_limit"))
                .await
                .unwrap()
        );
    }

    async fn fake_bdi(sys: &Path, device: &str, max_bytes: &str, strict: &str) -> PathBuf {
        let bdi = sys.join("dev/block").join(device).join("bdi");
        tokio::fs::create_dir_all(&bdi).await.unwrap();
        tokio::fs::write(bdi.join("max_bytes"), max_bytes)
            .await
            .unwrap();
        tokio::fs::write(bdi.join("strict_limit"), strict)
            .await
            .unwrap();
        bdi
    }

    async fn knobs(bdi: &Path) -> (String, String) {
        (
            tokio::fs::read_to_string(bdi.join("max_bytes"))
                .await
                .unwrap(),
            tokio::fs::read_to_string(bdi.join("strict_limit"))
                .await
                .unwrap(),
        )
    }

    #[tokio::test]
    async fn pool_writeback_never_loosens_an_existing_strict_bound() {
        let sys = tempfile::tempdir().unwrap();

        // A stricter operator bound, or this bound's own drifted readback, stays.
        let stricter = fake_bdi(sys.path(), "7:1", "134217728", "1").await;
        bound_writeback_in(sys.path(), libc::makedev(7, 1), POOL_DIRTY_BYTES)
            .await
            .unwrap();
        assert_eq!(knobs(&stricter).await, ("134217728".into(), "1".into()));

        // A looser strict bound is tightened.
        let looser = fake_bdi(sys.path(), "7:2", "1073741824", "1").await;
        bound_writeback_in(sys.path(), libc::makedev(7, 2), POOL_DIRTY_BYTES)
            .await
            .unwrap();
        assert_eq!(knobs(&looser).await, ("268435456".into(), "1".into()));

        // A smaller max_bytes without strict_limit does not bind: replace it.
        let lenient = fake_bdi(sys.path(), "7:3", "244205971", "0").await;
        bound_writeback_in(sys.path(), libc::makedev(7, 3), POOL_DIRTY_BYTES)
            .await
            .unwrap();
        assert_eq!(knobs(&lenient).await, ("268435456".into(), "1".into()));
    }

    #[tokio::test]
    async fn unavailable_writeback_knobs_leave_the_device_untouched() {
        let sys = tempfile::tempdir().unwrap();

        // Not a block device, e.g. an anonymous or network filesystem.
        bound_writeback_in(sys.path(), libc::makedev(0, 52), POOL_DIRTY_BYTES)
            .await
            .unwrap_err();
        assert!(!tokio::fs::try_exists(sys.path().join("dev")).await.unwrap());

        // A kernel without the knobs (before Linux 6.2): nothing is created.
        let bdi = sys.path().join("dev/block/7:4/bdi");
        tokio::fs::create_dir_all(&bdi).await.unwrap();
        bound_writeback_in(sys.path(), libc::makedev(7, 4), POOL_DIRTY_BYTES)
            .await
            .unwrap_err();
        let mut entries = tokio::fs::read_dir(&bdi).await.unwrap();
        assert!(entries.next_entry().await.unwrap().is_none());

        // An unusable strict_limit: the bound is neither set nor enabled.
        let failing = fake_bdi(sys.path(), "7:5", "23879987200", "0").await;
        tokio::fs::remove_file(failing.join("strict_limit"))
            .await
            .unwrap();
        tokio::fs::create_dir(failing.join("strict_limit"))
            .await
            .unwrap();
        bound_writeback_in(sys.path(), libc::makedev(7, 5), POOL_DIRTY_BYTES)
            .await
            .unwrap_err();
        assert_eq!(
            tokio::fs::read_to_string(failing.join("max_bytes"))
                .await
                .unwrap(),
            "23879987200"
        );
    }

    #[tokio::test]
    #[ignore = "requires root and an explicitly disposable loop-backed pool"]
    async fn pool_writeback_bound_reaches_a_disposable_loop_device() {
        use std::os::unix::fs::MetadataExt;

        let pool = PathBuf::from(std::env::var_os("CAIRN_NATIVE_WRITEBACK_TEST_POOL").unwrap());
        let device = std::fs::metadata(&pool).unwrap().dev();
        assert_eq!(libc::major(device), 7, "Only a loop device is disposable.");
        let bdi = PathBuf::from(format!(
            "/sys/dev/block/{}:{}/bdi",
            libc::major(device),
            libc::minor(device)
        ));

        bound_writeback_in(Path::new("/sys"), device, POOL_DIRTY_BYTES)
            .await
            .unwrap();
        let (bound, strict) = knobs(&bdi).await;
        let bound = bound.trim().parse::<u64>().unwrap();
        assert_eq!(strict.trim(), "1");
        assert!(bound.abs_diff(POOL_DIRTY_BYTES) <= POOL_DIRTY_BYTES / 100);

        // Applying it again, as every budget update does, keeps the bound.
        bound_writeback_in(Path::new("/sys"), device, POOL_DIRTY_BYTES)
            .await
            .unwrap();
        assert_eq!(knobs(&bdi).await.1.trim(), "1");

        write_knob(&bdi.join("strict_limit"), "0").await.unwrap();
        write_knob(&bdi.join("max_ratio"), "100").await.unwrap();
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
}
