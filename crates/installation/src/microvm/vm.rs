//! One booted Firecracker VM and the attempt it executes.
use super::{
    host::{self, call, connect, import, valid_runtime_name},
    mcp,
    network::Network,
    plan::{CHAT_INBOX, HOME, Import, Plan},
    protocol::{Event, GuestRequest, GuestStatus, Reply},
    wire,
};
use crate::{
    error::{Error, Result},
    nodes::Resources,
    performance::Operation,
    skills::{atomic_write, private_dir},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{
    io::BufReader,
    net::{UnixListener, UnixStream},
    process::Command,
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

/// Exit code of an attempt stopped by the controller.
const STOPPED: i32 = 143;
const MAX_OUTPUT_BYTES: usize = 100_000_000;

/// Balloon inflation touches guest pages even when their virtual address space
/// has never occupied host RAM. Bound idle work by the physical working set,
/// rather than walking tens of GiB of unused address space under CPU pressure.
fn idle_balloon_target(memory_mib: u64, actual: u64, available: u64, resident_bytes: u64) -> u64 {
    let physical_mib = resident_bytes.div_ceil(1_048_576);
    let reclaim_mib = available.saturating_sub(768).min(physical_mib).min(2048);
    actual
        .saturating_add(reclaim_mib)
        .min(memory_mib.saturating_sub(1024))
}

fn balloon_client(jail: &Path) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .unix_socket(jail.join("api.sock"))
        .timeout(Duration::from_millis(500))
        .build()
        .map_err(Error::internal)
}

/// Inflates the idle balloon of the VM in `vm` and waits until its guest
/// acknowledges the returned target. Hold the returned ownership until the
/// CPUs pause: pressure rebalancing may otherwise lower the target first.
async fn reclaim_idle_memory(
    vm: &Path,
    memory_mib: u64,
    active_bytes: u64,
) -> Result<(crate::file_lock::Guard, u64)> {
    // Pressure rebalancing locks the same VM directory for at most one
    // bounded API exchange.
    let owner = crate::file_lock::exclusive_directory_after_release(vm).await?;

    let started = std::time::Instant::now();
    let vm_id = vm
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("unknown");
    let client = balloon_client(&vm.join("root"))?;

    let stats: Value = client
        .get("http://localhost/balloon/statistics")
        .send()
        .await
        .map_err(Error::internal)?
        .error_for_status()
        .map_err(Error::internal)?
        .json()
        .await
        .map_err(Error::internal)?;
    let actual = stats["actual_mib"].as_u64().unwrap_or(0);
    let available = stats["available_memory"].as_u64().unwrap_or(0) / 1_048_576;
    // Keep guest working-memory headroom, but reclaim only a bounded physical
    // working set. Free-page reporting returns unused backing independently
    // of the remaining virtual size; admission still measures actual bytes.
    let target = idle_balloon_target(memory_mib, actual, available, active_bytes);
    if target > actual {
        client
            .patch("http://localhost/balloon")
            .json(&json!({ "amount_mib": target }))
            .send()
            .await
            .map_err(Error::internal)?
            .error_for_status()
            .map_err(Error::internal)?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            let stats: Value = client
                .get("http://localhost/balloon/statistics")
                .send()
                .await
                .map_err(Error::internal)?
                .error_for_status()
                .map_err(Error::internal)?
                .json()
                .await
                .map_err(Error::internal)?;
            if stats["actual_mib"].as_u64().unwrap_or(0) >= target.saturating_sub(16) {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                tracing::warn!(target: "cairn_performance", operation = "vm_retention", event = "balloon_unacknowledged", vm_id, requested_mib = target, actual_mib = stats["actual_mib"].as_u64(), active_bytes, elapsed_ms = started.elapsed().as_millis() as u64);
                return Err(Error::unavailable(
                    "Idle balloon reclamation was not acknowledged.",
                ));
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
    Ok((owner, target))
}

/// `{attempt}.vm.json`: which VM executes an attempt, for pause and erasure.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AttemptRecord {
    pub vm_id: String,
    pub run_id: String,
}

/// `runtime.json` in a disk directory: the image a conversation's disk was created with.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RuntimeRecord {
    runtime_id: String,
}

/// Owns every resource of a booted VM. A prepared disk can be adopted once only.
pub struct Vm {
    pub socket: PathBuf,
    jail: PathBuf,
    lock: Option<std::fs::File>,
    child: Option<tokio::process::Child>,
    storage_watchdog: Option<StorageWatchdog>,
    storage_stop: CancellationToken,
    reservation: Option<crate::storage::reservation::Reservation>,
    closing: bool,
    image_sync: Option<JoinHandle<std::io::Result<()>>>,
    image_synced: bool,
    image_flush_failed: bool,
    consoles: Vec<JoinHandle<()>>,
    network: Network,
    image: PathBuf,
    disk_bytes: u64,
    anonymous: bool,
    uid: u32,
    warmed: bool,
    idle: bool,
    memory_mib: u64,
}

/// Invalid/stale observations must stop even an unassigned ready VM. Pin the
/// unreaped child rather than looking up a PID again when a later sample fails.
struct StorageWatchdog {
    unassigned: Arc<AtomicBool>,
    failed: CancellationToken,
    stop: CancellationToken,
    task: JoinHandle<()>,
}

impl StorageWatchdog {
    fn start(
        state: &Path,
        child: &tokio::process::Child,
        execution: CancellationToken,
        unassigned: bool,
    ) -> Result<Self> {
        let pid = child
            .id()
            .ok_or_else(|| Error::unavailable("VMM already exited."))?;
        let raw = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
        if raw < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        let process = unsafe { OwnedFd::from_raw_fd(raw as i32) };
        let state = state.to_owned();
        let stop = CancellationToken::new();
        let cancelled = stop.clone();
        let failed = CancellationToken::new();
        let failure = failed.clone();
        let unassigned = Arc::new(AtomicBool::new(unassigned));
        let background = unassigned.clone();
        let task = tokio::spawn(async move {
            loop {
                let observation = tokio::select! {
                    () = cancelled.cancelled() => return,
                    result = crate::storage::image::capacity_blocked(&state) => result,
                };
                let error = match observation {
                    Err(error) => Some(error),
                    Ok(true) if background.load(Ordering::Acquire) => Some(Error::new(
                        507,
                        "Unassigned VM exhausted its physical reserve.",
                    )),
                    _ => None,
                };
                if let Some(error) = error {
                    failure.cancel();
                    execution.cancel();
                    tracing::error!(pid, message = %error.message, "VMM storage observation failed; stopping its pinned process");
                    let result = unsafe {
                        libc::syscall(
                            libc::SYS_pidfd_send_signal,
                            process.as_raw_fd(),
                            libc::SIGKILL,
                            std::ptr::null::<libc::siginfo_t>(),
                            0,
                        )
                    };
                    if result != 0 {
                        tracing::error!(pid, error = %std::io::Error::last_os_error(), "Could not stop pinned VMM; retaining its ownership for cleanup");
                    }
                    return;
                }
                // Valid pressure is handled by startup cancellation, the pool
                // or attempt suspension. This guard only fences lost evidence.
                tokio::select! {
                    () = cancelled.cancelled() => return,
                    () = tokio::time::sleep(Duration::from_millis(250)) => {}
                }
            }
        });
        Ok(Self {
            unassigned,
            failed,
            stop,
            task,
        })
    }
}

impl Drop for StorageWatchdog {
    fn drop(&mut self) {
        self.stop.cancel();
        self.task.abort();
    }
}

impl Drop for Vm {
    fn drop(&mut self) {
        if let Some(child) = &mut self.child {
            let _ = child.start_kill();
            // A kill request is not a reap. The enclosing pool quarantines a
            // lost boot/shutdown future; retain physical ownership until its
            // controller fence/recovery can establish that the VMM is gone.
            if let Some(lock) = self.lock.take() {
                std::mem::forget(lock);
            }
        }
    }
}

fn console(
    mut stream: impl tokio::io::AsyncRead + Unpin + Send + 'static,
    path: PathBuf,
) -> JoinHandle<()> {
    use tokio::io::AsyncReadExt;
    tokio::spawn(async move {
        if let Ok(mut log) = tokio::fs::File::create(path).await {
            let _ = tokio::io::copy(&mut (&mut stream).take(4 * 1024 * 1024), &mut log).await;
        }
        // Drain excess guest console output without allowing it to fill host storage.
        let _ = tokio::io::copy(&mut stream, &mut tokio::io::sink()).await;
    })
}

fn resources(resources: Option<&Value>) -> Result<Resources> {
    let resources = match resources {
        Some(value) => {
            Resources::deserialize(value).map_err(|_| Error::bad("Invalid VM resources."))?
        }
        None => crate::nodes::placement::defaults(),
    };
    resources.validate().map_err(Error::bad)?;
    Ok(resources)
}

fn lock_disk(disk_dir: &Path) -> Result<std::fs::File> {
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(disk_dir.join("lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
        return Err(Error::conflict(
            "The previous VM still owns this workspace.",
        ));
    }
    Ok(lock)
}

/// Resume persistent workspace data with the controller's current guest build.
async fn current_image(image: &Path, disk_dir: &Path) -> Result<PathBuf> {
    if !image.join("root.ext4").exists() || !image.join("vmlinux").exists() {
        return Err(Error::conflict("Current VM runtime is not installed."));
    }
    let runtime_id = image
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty() && valid_runtime_name(name))
        .ok_or_else(|| Error::bad("Invalid VM runtime identity."))?
        .to_owned();
    let record = RuntimeRecord { runtime_id };
    atomic_write(
        &disk_dir.join("runtime.json"),
        &serde_json::to_vec(&record)?,
    )
    .await?;
    Ok(image.to_owned())
}

fn firecracker_config(
    network: &Network,
    resources: &Resources,
    slot: usize,
    drives: &[Value],
) -> Value {
    // Virtio guests have no PS/2 devices. Keep warnings and errors on the
    // serial console without paying for informational output during boot.
    let boot_args = format!(
        concat!(
            "console=ttyS0 loglevel=5 i8042.nokbd i8042.noaux ",
            "reboot=k panic=1 pci=off root=/dev/vda ro ",
            "init=/bin/sh ip={}::{}:255.255.255.252:cairn:eth0:off ",
            "-- -c \"set -e; mount -t devtmpfs devtmpfs /dev || true; ",
            "mount -t squashfs -o ro,nodev,nosuid {} /mnt; exec /mnt/cairn-init\""
        ),
        network.guest, network.gateway, "/dev/vdc"
    );
    let mut configured_drives = vec![json!({
        "drive_id": "root",
        "path_on_host": "root.ext4",
        "is_root_device": true,
        "is_read_only": true
    })];
    configured_drives.extend_from_slice(drives);
    configured_drives.push(json!({
        "drive_id": "control",
        "path_on_host": "control.squashfs",
        "is_root_device": false,
        "is_read_only": true
    }));
    json!({
        "boot-source": { "kernel_image_path": "vmlinux", "boot_args": boot_args },
        "drives": configured_drives,
        "machine-config": {
            "vcpu_count": resources.cpu,
            "mem_size_mib": resources.memory_mi_b,
            "smt": false
        },
        "balloon": {
            "amount_mib": 0,
            "deflate_on_oom": true,
            "stats_polling_interval_s": 1,
            "free_page_reporting": true
        },
        "network-interfaces": [
            { "iface_id": "net", "host_dev_name": network.tap, "guest_mac": network.mac }
        ],
        "vsock": { "guest_cid": slot + 3, "uds_path": "v.sock" }
    })
}

fn jailer(id: &str, uid: u32, state: &Path, disk_bytes: u64) -> Command {
    let uid = uid.to_string();
    let file_limit = format!("fsize={disk_bytes}");
    let mut command = Command::new("/usr/local/bin/jailer");
    command
        .args([
            "--id",
            id,
            "--exec-file",
            "/usr/local/bin/firecracker",
            "--uid",
            &uid,
            "--gid",
            &uid,
            "--cgroup-version",
            "2",
            "--chroot-base-dir",
            state.join("jails").to_str().unwrap(),
            "--resource-limit",
            &file_limit,
            "--resource-limit",
            "no-file=256",
            "--",
            "--api-sock",
            "api.sock",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    command.args(["--config-file", "config.json"]);
    command
}

/// Whether an earlier import already copied `source` to `target` as part of its tree.
fn already_imported(imported: &[Import<'_>], source: &Path, target: &str) -> bool {
    imported.iter().any(|parent| {
        source
            .strip_prefix(parent.source)
            .is_ok_and(|relative| Path::new(parent.target).join(relative) == Path::new(target))
    })
}

/// Relays the guest's provider authentication socket to this run's manager socket.
fn auth_relay(
    listener: UnixListener,
    manager: Option<PathBuf>,
    stop: CancellationToken,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            let accepted = tokio::select! {
                () = stop.cancelled() => break,
                accepted = listener.accept() => accepted,
            };
            let Ok((mut guest, _)) = accepted else {
                break;
            };
            let Some(path) = &manager else {
                continue;
            };
            // Bound concurrency and lifetime; only this run's manager socket is reachable.
            if let Ok(mut manager) = UnixStream::connect(path).await {
                let relay = tokio::io::copy_bidirectional(&mut guest, &mut manager);
                let _ = tokio::time::timeout(Duration::from_secs(45), relay).await;
            }
        }
    })
}

/// The VMM can allocate its sparse image before an attempt has a socket or
/// suspension record. Keep this phase under the same current capacity policy.
async fn protect_startup<T>(
    state: &Path,
    operation: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    async fn check(state: &Path) -> Result<()> {
        if crate::storage::image::capacity_blocked(state).await? {
            return Err(Error::new(
                507,
                "VM startup stopped to preserve storage reserve.",
            ));
        }
        Ok(())
    }
    check(state).await?;
    let monitor = async {
        loop {
            tokio::time::sleep(Duration::from_millis(250)).await;
            check(state).await?;
        }
    };
    tokio::select! {
        biased;
        result = monitor => result,
        result = operation => result,
    }
}

impl Vm {
    pub(super) fn bind_stop(&self, stop: &crate::storage::runtime::AttemptStop) -> Result<()> {
        if stop.execution.is_cancelled() {
            return Err(Error::unavailable("VM preparation stopped."));
        }
        Ok(())
    }

    pub async fn boot(
        state: &Path,
        image: &Path,
        disk_dir: PathBuf,
        slot: usize,
        stop: &CancellationToken,
        resources: Option<&Value>,
        reservation: &mut Option<crate::storage::reservation::Reservation>,
    ) -> Result<Self> {
        // GC cannot unlink a runtime between selecting it, publishing the disk
        // pin and linking the immutable files into the new jail.
        let _images = super::images::IMAGE_LIFECYCLE.read().await;
        let run_id = disk_dir.file_name().and_then(|v| v.to_str()).unwrap_or("");
        let mut timing = Operation::new("vm_boot", run_id, "prepare");
        let resources = self::resources(resources)?;
        let network = Network::new(slot)?;
        private_dir(&disk_dir).await?;
        let lock = lock_disk(&disk_dir)?;
        let id = crate::config::id();
        let current_kernel = image.join("vmlinux");
        let current_control = image.join("control.squashfs");
        let image = current_image(image, &disk_dir).await?;
        if disk_dir.join("restore.pending").exists() {
            return Err(Error::conflict("VM restore is incomplete."));
        }

        timing.next("open_image");
        let disk_bytes = resources.disk_mi_b * 1024 * 1024;
        let image_path = crate::storage::image::path_for_boot(&disk_dir, disk_bytes).await?;
        let anonymous = crate::storage::image::unassigned(&disk_dir).await?;
        let jail = state.join("jails/firecracker").join(&id).join("root");
        let mut vm = Self {
            socket: jail.join("v.sock"),
            jail,
            lock: Some(lock),
            child: None,
            storage_watchdog: None,
            storage_stop: stop.clone(),
            reservation: reservation.take(),
            closing: false,
            image_sync: None,
            image_synced: false,
            image_flush_failed: false,
            consoles: Vec::new(),
            network,
            image: image_path,
            disk_bytes,
            anonymous,
            uid: 40000 + slot as u32,
            warmed: false,
            idle: false,
            memory_mib: resources.memory_mi_b,
        };
        let result = tokio::select! {
            result = protect_startup(state, vm.launch(state, (&image, &current_kernel, &current_control), &id, &resources, slot, &mut timing)) => result,
            () = stop.cancelled() => Err(Error::unavailable("VM preparation stopped.")),
        };
        if let Err(error) = result {
            // A failed boot has no running attempt to finish gracefully. Stop
            // its exact child immediately, then reap/flush before releasing it.
            vm.closing = true;
            vm.shutdown().await;
            return Err(Error::new(
                error.status,
                format!("{} (VM {id})", error.message),
            ));
        }
        timing.finish();
        Ok(vm)
    }

    async fn launch(
        &mut self,
        state: &Path,
        (image, kernel, control): (&Path, &Path, &Path),
        id: &str,
        resources: &Resources,
        slot: usize,
        timing: &mut Operation,
    ) -> Result<()> {
        timing.next("mount_and_network");
        let jail = &self.jail;
        private_dir(jail).await?;
        tokio::fs::hard_link(&self.image, jail.join("data.ext4")).await?;
        std::os::unix::fs::chown(jail.join("data.ext4"), Some(self.uid), Some(self.uid))?;
        tokio::fs::hard_link(image.join("root.ext4"), jail.join("root.ext4")).await?;
        tokio::fs::copy(kernel, jail.join("vmlinux")).await?;
        tokio::fs::hard_link(control, jail.join("control.squashfs")).await?;
        self.network.create(self.uid).await?;

        timing.next("spawn_and_guest_ready");
        let drive = json!({
            "drive_id": "data",
            "path_on_host": "data.ext4",
            "is_root_device": false,
            "is_read_only": false,
            "cache_type": "Writeback",
            "io_engine": "Async",
            "discard": true
        });
        let config = firecracker_config(&self.network, resources, slot, &[drive]);
        atomic_write(&jail.join("config.json"), &serde_json::to_vec(&config)?).await?;
        std::os::unix::fs::chown(jail.join("config.json"), Some(self.uid), Some(self.uid))?;
        let disk_bytes = self.disk_bytes;
        tracing::info!(target: "cairn_performance", operation = "vm_configuration", id,
            cpu = resources.cpu, memory_mib = resources.memory_mi_b, disk_bytes,
            file_limit_bytes = disk_bytes, transport = "local-image");
        let child = self
            .child
            .insert(jailer(id, self.uid, state, disk_bytes).spawn()?);
        self.storage_watchdog = Some(StorageWatchdog::start(
            state,
            child,
            self.storage_stop.clone(),
            self.anonymous,
        )?);
        self.consoles.push(console(
            child.stdout.take().unwrap(),
            state.join(format!("{id}.boot.log")),
        ));
        self.consoles.push(console(
            child.stderr.take().unwrap(),
            state.join(format!("{id}.vmm.log")),
        ));
        self.wait_for_guest().await?;
        Ok(())
    }

    async fn wait_for_guest(&mut self) -> Result<GuestStatus> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
        loop {
            if self.child.as_mut().unwrap().try_wait()?.is_some() {
                return Err(Error::unavailable(
                    "Firecracker exited before the guest was ready. Check the VM boot log.",
                ));
            }
            let probe = host::status(&self.socket);
            if let Ok(result) = tokio::time::timeout(Duration::from_secs(1), probe).await {
                match result {
                    Ok(status) => return Ok(status),
                    Err(error) if error.status == 502 => return Err(error),
                    Err(_) => {}
                }
            }
            if tokio::time::Instant::now() > deadline {
                return Err(Error::unavailable("Guest startup timed out."));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn synchronize_clock(&self) -> Result<()> {
        let request = GuestRequest::Clock {
            epoch_ms: crate::config::now(),
        };
        let reply: Reply =
            tokio::time::timeout(Duration::from_secs(5), call(&self.socket, &request))
                .await
                .map_err(|_| Error::unavailable("Guest clock synchronization timed out."))??;
        if !reply.succeeded() {
            return Err(Error::unavailable("Guest clock synchronization failed."));
        }
        Ok(())
    }

    pub async fn shutdown(&mut self) -> bool {
        loop {
            match self.shutdown_once().await {
                Ok(flushed) => return flushed,
                Err(error) => {
                    tracing::error!(vm_id = self.id(), message = %error.message, "VM close is unconfirmed; retaining disk ownership and capacity for retry");
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
            }
        }
    }

    async fn shutdown_once(&mut self) -> Result<bool> {
        let id = self.id().to_owned();
        let mut timing = Operation::new("vm_shutdown", &id, "guest_shutdown");
        let mut acknowledged = false;
        if !self.closing {
            self.closing = true;
            let blocked = super::suspension::inspect_jail(&self.jail)
                .await
                .map_or(true, |status| {
                    status.is_some_and(|status| status.paused || !status.acknowledged)
                });
            if !blocked
                && !self.idle
                && let Ok(Ok(reply)) = tokio::time::timeout(
                    Duration::from_secs(10),
                    call::<Reply>(&self.socket, &GuestRequest::Shutdown),
                )
                .await
            {
                acknowledged = reply.succeeded();
            }
        }
        timing.next("wait_vmm");
        if let Some(child) = self.child.as_mut() {
            if !acknowledged {
                let _ = child.start_kill();
            }
            tokio::time::timeout(Duration::from_secs(8), child.wait())
                .await
                .map_err(|_| Error::unavailable("VMM exit is not confirmed."))??;
            self.child.take();
        }
        self.storage_watchdog.take();
        if let Err(error) = super::suspension::finish_jail(&self.jail).await {
            tracing::warn!(vm_id = id, message = %error.message, "Could not finalize VM suspension accounting");
        }
        while let Some(console) = self.consoles.last_mut() {
            let result = tokio::time::timeout(Duration::from_secs(2), console)
                .await
                .map_err(|_| Error::unavailable("VM console closure is not confirmed."))?;
            if let Err(error) = result {
                tracing::warn!(%error, "VM console task failed");
            }
            self.consoles.pop();
        }
        timing.next("sync_image");
        if !self.image_synced {
            if self.image_sync.is_none() {
                let image = self.image.clone();
                let lease = self.lock.as_ref().unwrap().try_clone()?;
                self.image_sync = Some(tokio::spawn(async move {
                    let _lease = lease;
                    crate::storage::image::sync_io(&image).await
                }));
            }
            let sync =
                tokio::time::timeout(Duration::from_secs(30), self.image_sync.as_mut().unwrap())
                    .await
                    .map_err(|_| Error::unavailable("Stopped VM image flush is still pending."))?;
            self.image_flush_failed = !matches!(sync, Ok(Ok(())));
            if self.image_flush_failed {
                tracing::error!(
                    vm_id = id,
                    "Stopped VM image flush failed; retained work is a crash prefix"
                );
            }
            self.image_synced = true;
            self.image_sync.take();
        }
        timing.next("network_cleanup");
        self.network.remove().await;
        match tokio::fs::remove_dir_all(self.jail.parent().unwrap()).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        if let Some(reservation) = self.reservation.as_ref() {
            reservation.release().await?;
        }
        self.reservation.take();
        self.lock.take();
        timing.finish();
        Ok(!self.image_flush_failed)
    }

    pub(super) fn id(&self) -> &str {
        self.jail
            .parent()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .unwrap_or("unknown")
    }

    pub(super) fn accepts_retained(&self, plan: &Plan) -> bool {
        // A resident receives per-thread configuration, but cannot apply new
        // process-level CLI options. Cold adapters start afresh on every turn.
        !self.warmed
            || plan.as_value()["chat"]["args"]
                .as_array()
                .is_none_or(Vec::is_empty)
    }

    /// Only a confirmed process exit permits retiring an unpublished idle VM.
    /// Uncertain process state keeps its physical ownership and journal pinned.
    pub(super) fn storage_failed(&self) -> bool {
        self.storage_watchdog
            .as_ref()
            .is_some_and(|watchdog| watchdog.failed.is_cancelled())
    }

    pub(super) fn exited(&mut self) -> bool {
        self.child
            .as_mut()
            .is_some_and(|child| matches!(child.try_wait(), Ok(Some(_))))
    }

    /// No CPU or guest background process may run without an attempt lease.
    pub(super) async fn suspend_idle(&mut self) -> Result<()> {
        let active_bytes = self
            .resident_bytes()
            .ok_or_else(|| Error::unavailable("VM resident memory is unavailable."))?;
        let started = std::time::Instant::now();
        // Ownership of the balloon is held until the CPUs pause.
        let (_owner, target) =
            reclaim_idle_memory(self.jail.parent().unwrap(), self.memory_mib, active_bytes).await?;

        self.idle = true;
        super::suspension::set_retention(&self.jail, true).await?;
        let retained_bytes = self
            .resident_bytes()
            .ok_or_else(|| Error::unavailable("Retained VM memory is unavailable."))?;
        tracing::info!(target: "cairn_performance", operation = "vm_retention", event = "memory_reclaimed", vm_id = self.id(), active_bytes, retained_bytes, reclaimed_bytes = active_bytes.saturating_sub(retained_bytes), balloon_mib = target, elapsed_ms = started.elapsed().as_millis() as u64);
        Ok(())
    }

    pub(super) async fn resume_idle(&mut self) -> Result<()> {
        // Restore usable guest address space on demand. This does not reserve
        // the whole virtual size in RAM; the shared cgroup remains the ceiling.
        balloon_client(&self.jail)?
            .patch("http://localhost/balloon")
            .json(&json!({ "amount_mib": 0 }))
            .send()
            .await
            .map_err(Error::internal)?
            .error_for_status()
            .map_err(Error::internal)?;
        super::suspension::set_retention(&self.jail, false).await?;
        self.idle = false;
        Ok(())
    }

    /// Native virtio-blk uses anonymous guest RAM, included in the VMM RSS.
    pub(super) fn resident_bytes(&self) -> Option<u64> {
        let pid = self.child.as_ref()?.id()?;
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let field = |key| {
            status.lines().find_map(|line| {
                line.strip_prefix(key)?
                    .split_whitespace()
                    .next()?
                    .parse::<u64>()
                    .ok()?
                    .checked_mul(1024)
            })
        };
        field("VmRSS:")
    }

    pub async fn execute(
        &mut self,
        plan: &Plan,
        state: &Path,
        stop: CancellationToken,
    ) -> Result<i32> {
        if let Some(watchdog) = &self.storage_watchdog {
            // The startup guard below covers binding until the broker can pause
            // this execution. Never keep anonymous eviction after assignment.
            watchdog.unassigned.store(false, Ordering::Release);
        }
        let mut timing = Operation::new("guest_prepare", plan.run_id(), "clock_and_auth");
        let prepared = protect_startup(state, async {
            super::suspension::prepare_attempt(state, plan.id(), self.id()).await?;
            self.synchronize_clock().await?;
            let record = AttemptRecord {
                vm_id: self.id().to_owned(),
                run_id: plan.run_id().to_owned(),
            };
            atomic_write(
                &state.join(format!("{}.vm.json", plan.id())),
                &serde_json::to_vec(&record)?,
            )
            .await?;
            Ok(())
        })
        .await;
        if let Err(error) = prepared {
            self.closing = true;
            return Err(error);
        }
        let relay_path = self.jail.join("v.sock_5201");
        let listener = UnixListener::bind(&relay_path)?;
        std::os::unix::fs::chown(&relay_path, Some(self.uid), Some(self.uid))?;
        let mcp_path = self.jail.join(format!("v.sock_{}", mcp::PORT));
        let mcp_listener = UnixListener::bind(&mcp_path)?;
        std::os::unix::fs::chown(&mcp_path, Some(self.uid), Some(self.uid))?;

        let provider = plan.chat_provider()?;
        let home = plan.import_to(HOME);
        let manager = provider.and_then(|provider| {
            let auth_socket = format!("{}/cairn-auth.sock", provider.adapter().state_directory());
            home.map(|home| home.source.join(auth_socket))
        });
        let channel = home.map(|home| home.source.join(mcp::SOCKET));
        let relay_stop = CancellationToken::new();
        let relay = auth_relay(listener, manager, relay_stop.clone());
        // Only this run's MCP channel is reachable: the guest firewall is unchanged.
        let mcp_relay = mcp::relay(mcp_listener, channel, relay_stop.clone());
        let socket = &self.socket;
        let warmed = self.warmed;
        let finalization_failed = Arc::new(AtomicBool::new(false));
        let operation = async {
            timing.next("imports");
            let status = host::status(socket).await?;
            if warmed && !status.codex_ready {
                return Err(Error::unavailable(
                    "Prepared Codex service is no longer ready.",
                ));
            }
            if status.initialized {
                refresh_imports(socket, plan).await?;
            } else {
                import_workspace(socket, plan).await?;
            }
            if plan.command().is_none() && !status.codex_ready {
                timing.next("current_entrypoint");
                host::prepare_entrypoint(socket).await?;
            }
            run(socket, plan, state, timing, &finalization_failed).await
        };
        let result = tokio::select! {
            result = operation => result,
            () = stop.cancelled() => Ok(STOPPED),
        };
        let result = if finalization_failed.load(Ordering::SeqCst) {
            Ok(crate::runner::FINALIZATION_FAILED_SENTINEL)
        } else {
            result
        };
        relay_stop.cancel();
        relay.abort();
        let _ = relay.await;
        let _ = mcp_relay.await;
        let _ = tokio::fs::remove_file(relay_path).await;
        let _ = tokio::fs::remove_file(mcp_path).await;
        result
    }

    /// Warm only an anonymous local disk. A live native process must never be
    /// initialized over a previous conversation or a borrowed storage grant.
    pub async fn warm_codex(&mut self, stop: &CancellationToken) -> Result<bool> {
        if !self.anonymous {
            return Err(Error::conflict("Only an anonymous VM can prewarm Codex."));
        }
        let status = host::status(&self.socket).await?;
        if status.initialized {
            return Err(Error::conflict("VM already contains a conversation."));
        }
        let mut timing = Operation::new("vm_codex_warm", self.id(), "clock");
        self.synchronize_clock().await?;
        timing.next("current_entrypoint");
        host::prepare_entrypoint(&self.socket).await?;
        // Any uncertain outcome retires this VM; execute cannot silently start
        // a second native process over databases opened by the first one.
        self.warmed = true;
        timing.next("native_initialize");
        let result = tokio::select! {
            () = stop.cancelled() => Err(Error::unavailable("VM Codex warmup cancelled.")),
            result = tokio::time::timeout(Duration::from_secs(65), call::<Reply>(&self.socket, &GuestRequest::WarmCodex)) => {
                result.map_err(|_| Error::gateway_timeout("VM Codex warmup timed out."))?
            },
        }?;
        if !result.succeeded() || !host::status(&self.socket).await?.codex_ready {
            return Err(Error::unavailable("VM Codex warmup was not acknowledged."));
        }
        timing.finish();
        Ok(true)
    }

    /// A speculative guest can be discarded on an uncertain probe, before any
    /// account, conversation or remote grant has been assigned to it.
    pub async fn codex_ready(&self) -> bool {
        matches!(tokio::time::timeout(Duration::from_secs(1), host::status(&self.socket)).await,
            Ok(Ok(status)) if status.codex_ready && !status.initialized)
    }
}

/// First boot of a disk: copy every import into the guest.
async fn import_workspace(socket: &Path, plan: &Plan) -> Result<()> {
    if plan.as_value()["workspaceSeeded"] == false {
        return Err(Error::conflict(
            "Resuming requires an initialized VM disk; source files are preserved.",
        ));
    }
    let mut imported = Vec::new();
    for import in plan.imports() {
        // The workspace root already includes its projects. Separate
        // entries still carry their read-only policy, but need no second archive.
        if already_imported(&imported, import.source, import.target) {
            continue;
        }
        host::import(socket, import.source, import.target).await?;
        imported.push(import);
    }
    Ok(())
}

/// Credentials and the volatile inbox are refreshed, never the saved workspaces.
pub(crate) async fn refresh_imports(socket: &Path, plan: &Plan) -> Result<()> {
    for import in plan.imports() {
        if import.target == CHAT_INBOX {
            host::import(socket, import.source, CHAT_INBOX).await?;
        }
        if import.target != HOME {
            continue;
        }
        if let Some(provider) = plan.chat_provider()?
            && provider.adapter().refresh_state_on_resume()
            && plan.as_value()["environmentProtocol"] != 1
        {
            let adapter = provider.adapter();
            let source = import.source.join(adapter.state_directory());
            let target = format!("{HOME}/{}", adapter.state_directory());
            if source.exists() {
                host::import(socket, &source, &target).await?;
            }
        }
        // Plugin run credentials, including files a withdrawn grant emptied.
        let Some(run_directory) = import.source.parent() else {
            continue;
        };
        let mut directories = crate::execution::credential_files(run_directory)
            .await
            .iter()
            .filter_map(|file| Path::new(file).parent().map(Path::to_path_buf))
            .filter(|directory| !directory.as_os_str().is_empty())
            .collect::<Vec<_>>();
        directories.push(".config/cairn".into());
        directories.sort();
        directories.dedup();
        for directory in directories {
            let source = import.source.join(&directory);
            if source.is_dir() {
                let target = format!("{HOME}/{}", directory.display());
                host::import(socket, &source, &target).await?;
            }
        }
    }
    Ok(())
}

/// Starts the agent and records its output until the guest reports its exit.
async fn run(
    socket: &Path,
    plan: &Plan,
    state: &Path,
    mut timing: Operation,
    finalization_failed: &AtomicBool,
) -> Result<i32> {
    timing.next("run_connect");
    let mut stream = connect(socket).await?;
    let request = GuestRequest::Run {
        plan: plan.for_guest(),
    };
    timing.next("run_request");
    wire::write(stream.get_mut(), &request).await?;
    let record: AttemptRecord = serde_json::from_slice(
        &tokio::fs::read(state.join(format!("{}.vm.json", plan.id()))).await?,
    )?;
    super::suspension::bind_attempt(state, plan.id(), &record.vm_id).await?;
    timing.finish();

    let mut inbox = Inbox::new(plan);
    let mut logs = tokio::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(state.join(format!("{}.log", plan.id())))
        .await?;
    let mut total = 0usize;
    loop {
        let event = next_event(&mut stream, socket, &mut inbox, state, plan.id()).await?;
        match event {
            Event::Output { ref data, .. } => {
                let bytes = STANDARD
                    .decode(data)
                    .map_err(|_| Error::bad("Invalid guest output."))?;
                total += bytes.len();
                if total > MAX_OUTPUT_BYTES {
                    return Err(Error::bad("Guest output exceeded the run limit."));
                }
                wire::write(&mut logs, &event).await?;
            }
            Event::Exit { code, result } => {
                let code = code
                    .filter(|n| (0..=255).contains(n))
                    .ok_or_else(|| Error::bad("Invalid guest exit status."))?;
                if let Some(output) = plan.chat_output().filter(|output| !output.is_empty()) {
                    atomic_write(Path::new(output), result.as_bytes()).await?;
                    std::os::unix::fs::chown(output, Some(1000), Some(1000))?;
                }
                return Ok(code as i32);
            }
            Event::Environment { event } => {
                use crate::background_jobs::protocol::{
                    CONTROL_INTERRUPTED, Event as EnvironmentEvent, Request as EnvironmentRequest,
                };
                let control = plan
                    .environment()
                    .ok_or_else(|| Error::bad("Unexpected environment event."))?;
                match event {
                    EnvironmentEvent::Ready {
                        attempt_id,
                        generation,
                    } => {
                        if attempt_id != plan.id() {
                            return Err(Error::bad("Guest environment attempt mismatch."));
                        }
                        control.canonical_plan(plan.as_value().clone()).await;
                        control.attach_guest(socket.to_owned(), generation).await?;
                        let turn = plan.as_value()["turnId"]
                            .as_str()
                            .ok_or_else(|| Error::bad("Missing turn identity."))?;
                        let initial = control
                            .request(EnvironmentRequest::ResumeTurn {
                                request_id: format!("start-{turn}"),
                                turn_id: turn.into(),
                                plan: plan.for_guest(),
                            })
                            .await?;
                        if let EnvironmentEvent::Refused { message, .. } = initial {
                            return Err(Error::unavailable(message));
                        }
                    }
                    EnvironmentEvent::Output { stderr, data, .. } => {
                        let bytes = STANDARD
                            .decode(&data)
                            .map_err(|_| Error::bad("Invalid guest output."))?;
                        total = total.saturating_add(bytes.len());
                        if total > MAX_OUTPUT_BYTES {
                            return Err(Error::bad("Guest output exceeded the run limit."));
                        }
                        wire::write(&mut logs, &Event::Output { stderr, data }).await?;
                    }
                    EnvironmentEvent::TurnStarted { turn_id } => {
                        control
                            .begin(&turn_id, logs.metadata().await?.len())
                            .await?;
                    }
                    EnvironmentEvent::TurnFinished { turn_id, code, .. } => {
                        control
                            .finished(plan.id(), &turn_id, code, logs.metadata().await?.len())
                            .await?;
                    }
                    EnvironmentEvent::TurnFailed { message, .. } => {
                        return Err(Error::coded(502, CONTROL_INTERRUPTED, message));
                    }
                    EnvironmentEvent::JobChanged {
                        outcome: crate::background_jobs::Outcome::Unknown { message },
                        ..
                    } => return Err(Error::coded(502, CONTROL_INTERRUPTED, message)),
                    _ => {}
                }
            }
            Event::EnvironmentProtocolFailed => {
                return Err(crate::background_jobs::protocol::invalid_control_frame());
            }
            Event::FinalizationFailed => {
                finalization_failed.store(true, Ordering::SeqCst);
                let exit = state.join(format!("{}.exit", plan.id()));
                let outcome = serde_json::json!({ "StatusCode": crate::runner::CONTROLLER_FAILED, "FinalizationFailed": true });
                if !matches!(
                    tokio::time::timeout(
                        Duration::from_secs(1),
                        atomic_write(&exit, outcome.to_string().as_bytes())
                    )
                    .await,
                    Ok(Ok(()))
                ) {
                    tracing::error!(
                        attempt = plan.id(),
                        "Guest flush evidence could not be saved before physical cleanup"
                    );
                }
                return Ok(crate::runner::FINALIZATION_FAILED_SENTINEL);
            }
            Event::Heartbeat | Event::Unknown => return Err(Error::bad("Unknown guest event.")),
        }
    }
}

/// Reads the next run event while forwarding chat inbox changes to the guest.
async fn next_event(
    stream: &mut BufReader<UnixStream>,
    socket: &Path,
    inbox: &mut Inbox,
    state: &Path,
    attempt: &str,
) -> Result<Event> {
    // Keep the read future alive across inbox ticks: dropping it halfway
    // through a fragmented frame would discard already-consumed bytes.
    let next = wire::read(stream);
    tokio::pin!(next);
    let event = loop {
        tokio::select! {
            event = &mut next => break event,
            _ = inbox.timer.tick() => {
                if let Some(_running) = super::suspension::hold_running(state, attempt).await? {
                    match tokio::time::timeout(Duration::from_secs(5), inbox.forward(socket)).await {
                        Ok(result) => result?,
                        Err(_) => {
                            tracing::warn!(attempt, "Guest inbox forwarding will retry after its response timed out");
                        },
                    }
                }
            },
        }
    };
    let event = event?.ok_or_else(|| {
        Error::unavailable("Guest disconnected. Its workspace disk has been preserved.")
    })?;
    wire::decode(event, "Unknown guest event.")
}

struct Inbox {
    timer: tokio::time::Interval,
    source: Option<PathBuf>,
    last: Vec<u8>,
}

impl Inbox {
    fn new(plan: &Plan) -> Self {
        Self {
            timer: tokio::time::interval(Duration::from_millis(500)),
            source: plan
                .import_to(CHAT_INBOX)
                .map(|import| import.source.to_owned()),
            last: Vec::new(),
        }
    }

    async fn forward(&mut self, socket: &Path) -> Result<()> {
        let Some(source) = &self.source else {
            return Ok(());
        };
        let content = crate::chat_inbox::read(source, crate::chat_inbox::TRANSPORT_LIMIT)
            .await?
            .unwrap_or_default();
        if content != self.last {
            import(socket, source, CHAT_INBOX).await?;
            self.last = content;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::microvm::budget;
    use std::os::unix::process::CommandExt;

    #[tokio::test]
    async fn retained_turn_refresh_preserves_provider_session_directories() {
        let root = tempfile::tempdir().unwrap();
        for (provider, directory) in [
            ("claude", ".claude"),
            ("codex", ".codex"),
            ("opencode", ".opencode"),
        ] {
            let home = root.path().join(provider).join("home");
            tokio::fs::create_dir_all(home.join(directory))
                .await
                .unwrap();
            let plan = Plan::new(json!({
                "environmentProtocol": 1,
                "chat": { "provider": provider },
                "imports": [{ "source": home, "target": HOME }],
            }));
            // No transient plugin files or inbox need importing. Opening this
            // nonexistent socket would reveal a destructive state-directory refresh.
            refresh_imports(&root.path().join("no-guest.sock"), &plan)
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn unassigned_vmm_is_stopped_when_capacity_observations_fail() {
        let root = tempfile::tempdir().unwrap();
        set_startup_policy(root.path(), false).await;
        let retained = root.path().join("data.ext4");
        std::fs::write(&retained, b"retained-work").unwrap();
        let mut child = Command::new("sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut other = Command::new("sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let watchdog =
            StorageWatchdog::start(root.path(), &child, CancellationToken::new(), true).unwrap();
        atomic_write(&root.path().join("storage-policy.json"), b"invalid")
            .await
            .unwrap();
        let exit = tokio::time::timeout(Duration::from_secs(6), child.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(!exit.success());
        assert!(other.try_wait().unwrap().is_none());
        assert_eq!(std::fs::read(&retained).unwrap(), b"retained-work");
        assert!(!root.path().join("attempt.vm.json").exists());
        drop(watchdog);
        other.kill().await.unwrap();
        other.wait().await.unwrap();
    }

    #[tokio::test]
    async fn unassigned_vmm_is_stopped_when_capacity_observations_stall() {
        use std::os::unix::ffi::OsStrExt;
        let root = tempfile::tempdir().unwrap();
        let policy = root.path().join("storage-policy.json");
        let name = std::ffi::CString::new(policy.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        let mut child = Command::new("sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let watchdog =
            StorageWatchdog::start(root.path(), &child, CancellationToken::new(), true).unwrap();
        let exit = tokio::time::timeout(Duration::from_secs(8), child.wait()).await;
        // Release the read-only observation worker even if an assertion fails.
        let mut writer = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(policy)
            .unwrap();
        std::io::Write::write_all(&mut writer, b"{}").unwrap();
        drop(writer);
        assert!(!exit.unwrap().unwrap().success());
        assert!(watchdog.failed.is_cancelled());
        drop(watchdog);
    }

    #[tokio::test]
    async fn unassigned_vmm_enforces_pressure_without_waiting_for_pool_maintenance() {
        let root = tempfile::tempdir().unwrap();
        set_startup_policy(root.path(), false).await;
        let mut child = Command::new("sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let watchdog =
            StorageWatchdog::start(root.path(), &child, CancellationToken::new(), true).unwrap();
        // No pool exists or can perform retirement while this standalone owner
        // changes policy. The per-VMM watchdog must enforce valid pressure.
        set_startup_policy(root.path(), true).await;
        let exit = tokio::time::timeout(Duration::from_secs(6), child.wait())
            .await
            .unwrap()
            .unwrap();
        assert!(!exit.success());
        assert!(watchdog.failed.is_cancelled());
        drop(watchdog);
    }

    #[tokio::test]
    async fn assigned_vmm_leaves_valid_pressure_to_attempt_suspension() {
        let root = tempfile::tempdir().unwrap();
        set_startup_policy(root.path(), false).await;
        let mut child = Command::new("sleep")
            .arg("30")
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let watchdog =
            StorageWatchdog::start(root.path(), &child, CancellationToken::new(), true).unwrap();
        watchdog.unassigned.store(false, Ordering::Release);
        set_startup_policy(root.path(), true).await;
        assert!(
            tokio::time::timeout(Duration::from_millis(600), child.wait())
                .await
                .is_err()
        );
        assert!(!watchdog.failed.is_cancelled());
        drop(watchdog);
        child.kill().await.unwrap();
        child.wait().await.unwrap();
    }

    async fn set_startup_policy(state: &Path, blocked: bool) {
        let (total, _) = crate::storage::policy::physical_space(state).unwrap();
        let reserve = if blocked { total / 1_048_576 + 1 } else { 64 };
        atomic_write(
            &state.join("storage-policy.json"),
            &serde_json::to_vec(&json!({ "reserveMiB": reserve, "reservePercent": 1 })).unwrap(),
        )
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn startup_refuses_pressure_before_starting_the_vmm() {
        let root = tempfile::tempdir().unwrap();
        set_startup_policy(root.path(), true).await;
        let started = AtomicBool::new(false);
        let result = protect_startup(root.path(), async {
            started.store(true, Ordering::SeqCst);
            Ok(())
        })
        .await;
        assert_eq!(result.unwrap_err().status, 507);
        assert!(!started.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn startup_observes_policy_changes_before_any_attempt_record_exists() {
        let root = tempfile::tempdir().unwrap();
        set_startup_policy(root.path(), false).await;
        let (entered, running) = tokio::sync::oneshot::channel();
        let startup = protect_startup(root.path(), async {
            entered.send(()).unwrap();
            std::future::pending::<Result<()>>().await
        });
        let change_policy = async {
            running.await.unwrap();
            set_startup_policy(root.path(), true).await;
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(3), async {
            tokio::join!(startup, change_policy)
        })
        .await
        .unwrap();
        assert_eq!(result.unwrap_err().status, 507);
        assert!(!root.path().join("attempt.vm.json").exists());
    }

    #[tokio::test]
    async fn startup_completes_under_current_capacity_and_refuses_invalid_observations() {
        let root = tempfile::tempdir().unwrap();
        set_startup_policy(root.path(), false).await;
        assert_eq!(
            protect_startup(root.path(), async { Ok(42) })
                .await
                .unwrap(),
            42
        );
        atomic_write(&root.path().join("storage-policy.json"), b"invalid")
            .await
            .unwrap();
        assert!(
            protect_startup(root.path(), async { Ok(42) })
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn resumed_disks_use_the_current_guest_image_without_changing_workspace_bytes() {
        let root = tempfile::tempdir().unwrap();
        let image = root.path().join("images/current");
        let disk = root.path().join("disk");
        tokio::fs::create_dir_all(&image).await.unwrap();
        tokio::fs::create_dir_all(&disk).await.unwrap();
        for file in ["root.ext4", "vmlinux"] {
            tokio::fs::write(image.join(file), b"current")
                .await
                .unwrap();
        }
        tokio::fs::write(disk.join("runtime.json"), br#"{"runtimeId":"previous"}"#)
            .await
            .unwrap();
        tokio::fs::write(disk.join("workspace"), b"retained")
            .await
            .unwrap();
        assert_eq!(current_image(&image, &disk).await.unwrap(), image);
        let saved: RuntimeRecord =
            serde_json::from_slice(&tokio::fs::read(disk.join("runtime.json")).await.unwrap())
                .unwrap();
        assert_eq!(saved.runtime_id, "current");
        assert_eq!(
            tokio::fs::read(disk.join("workspace")).await.unwrap(),
            b"retained"
        );
    }

    #[tokio::test]
    async fn reduced_resume_seed_cannot_initialize_an_empty_guest() {
        let plan = Plan::new(json!({"workspaceSeeded":false,"imports":[]}));
        let error = import_workspace(Path::new("/no-guest.sock"), &plan)
            .await
            .unwrap_err();
        assert!(error.is_conflict(), "{error}");
        assert!(error.message.contains("initialized"));
    }

    #[tokio::test]
    async fn oversized_inbox_is_rejected_before_guest_import_and_can_be_retried() {
        let root = tempfile::tempdir().unwrap();
        let mut inbox = Inbox {
            timer: tokio::time::interval(Duration::from_secs(1)),
            source: Some(root.path().to_owned()),
            last: b"[]".to_vec(),
        };
        let socket = root.path().join("no-guest.sock");
        tokio::fs::write(root.path().join("messages.json"), vec![b' '; 16_000_001])
            .await
            .unwrap();
        let error = inbox.forward(&socket).await.unwrap_err();
        assert_eq!(error.status, 400);
        assert_eq!(error.message, "Chat inbox is too large.");
        assert_eq!(inbox.last, b"[]");

        tokio::fs::write(root.path().join("messages.json"), b"[]")
            .await
            .unwrap();
        inbox.forward(&socket).await.unwrap();
        tokio::fs::remove_file(root.path().join("messages.json"))
            .await
            .unwrap();
        inbox.last.clear();
        inbox.forward(&socket).await.unwrap();
    }

    #[test]
    fn control_disk_bootstrap_uses_the_third_guest_device() {
        let network = Network::new(1).unwrap();
        let resources = crate::nodes::placement::defaults();
        let drives = vec![json!({"drive_id": "data"})];
        let device = "/dev/vdc";
        let config = firecracker_config(&network, &resources, 1, &drives);
        let boot = config["boot-source"]["boot_args"].as_str().unwrap();
        assert!(boot.contains(&format!("ro,nodev,nosuid {device} /mnt")));
        assert!(boot.contains("-- -c \"set -e;"));
        assert!(boot.ends_with("exec /mnt/cairn-init\""));
        let configured = config["drives"].as_array().unwrap();
        assert_eq!(configured[1..1 + drives.len()], drives);
        let control = configured.last().unwrap();
        assert_eq!(control["path_on_host"], "control.squashfs");
        assert_eq!(control["is_read_only"], true);
    }

    #[tokio::test]
    async fn suspension_preserves_fragmented_events_and_defers_inbox_rpc() {
        use crate::microvm::suspension::{self, Reason};
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt};

        let root = tempfile::tempdir().unwrap();
        let vm_id = crate::config::id();
        let directory = root
            .path()
            .join("jails/firecracker")
            .join(&vm_id)
            .join("root");
        tokio::fs::create_dir_all(&directory).await.unwrap();
        suspension::prepare_attempt(root.path(), "attempt", &vm_id)
            .await
            .unwrap();
        atomic_write(
            &root.path().join("attempt.vm.json"),
            &serde_json::to_vec(&AttemptRecord {
                vm_id: vm_id.clone(),
                run_id: String::new(),
            })
            .unwrap(),
        )
        .await
        .unwrap();
        suspension::bind_attempt(root.path(), "attempt", &vm_id)
            .await
            .unwrap();
        let api = UnixListener::bind(directory.join("api.sock")).unwrap();
        let controller = tokio::spawn(async move {
            let (stream, _) = api.accept().await.unwrap();
            let mut stream = BufReader::new(stream);
            let mut line = String::new();
            stream.read_line(&mut line).await.unwrap();
            assert!(line.starts_with("PATCH /vm "));
            stream
                .get_mut()
                .write_all(b"HTTP/1.1 204 No Content\r\n\r\n")
                .await
                .unwrap();
        });
        let reason = Reason::Exclusive {
            reservation_id: "reservation".to_owned(),
            epoch: 1,
        };
        suspension::set_reason(root.path(), "attempt", &reason, true)
            .await
            .unwrap();
        controller.await.unwrap();
        let source = root.path().join("inbox");
        tokio::fs::create_dir_all(&source).await.unwrap();
        tokio::fs::write(source.join("messages.json"), b"changed while paused")
            .await
            .unwrap();
        let guest_path = directory.join("guest.sock");
        let guest = UnixListener::bind(&guest_path).unwrap();
        let (reader, mut writer) = UnixStream::pair().unwrap();
        let output = tokio::spawn(async move {
            writer
                .write_all(b"{\"type\":\"output\",\"stderr\":false,\"data\":")
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(40)).await;
            writer.write_all(b"\"cHJlc2VydmVk\"}\n").await.unwrap();
        });
        let mut inbox = Inbox {
            timer: tokio::time::interval(Duration::from_millis(5)),
            source: Some(source),
            last: Vec::new(),
        };
        let event = next_event(
            &mut BufReader::new(reader),
            &guest_path,
            &mut inbox,
            root.path(),
            "attempt",
        )
        .await
        .unwrap();
        assert!(matches!(event, Event::Output { data, .. } if data == "cHJlc2VydmVk"));
        assert!(inbox.last.is_empty());
        assert!(
            tokio::time::timeout(Duration::from_millis(10), guest.accept())
                .await
                .is_err()
        );
        output.await.unwrap();
    }

    #[test]
    fn idle_balloon_does_not_walk_unallocated_large_guest_memory() {
        let physical_bytes = 1322995712;
        assert_eq!(idle_balloon_target(35840, 0, 35000, physical_bytes), 1262);
        assert_eq!(idle_balloon_target(9728, 0, 9000, physical_bytes), 1262);
        assert_eq!(
            idle_balloon_target(35840, 0, 35000, 32 * 1_048_576 * 1024),
            2048
        );
    }

    #[test]
    fn idle_balloon_preserves_guest_headroom_and_existing_inflation() {
        let physical_bytes = 2 * 1024 * 1_048_576;
        assert_eq!(idle_balloon_target(4096, 256, 768, physical_bytes), 256);
        assert_eq!(idle_balloon_target(4096, 256, 900, physical_bytes), 388);
        assert_eq!(idle_balloon_target(2048, 256, 2000, physical_bytes), 1024);
        assert_eq!(idle_balloon_target(4096, 256, 3500, 0), 256);
        assert_eq!(idle_balloon_target(1024, 0, 1000, physical_bytes), 0);
    }

    /// Firecracker's balloon API with a guest that applies each target at once.
    #[derive(Default)]
    struct Balloon {
        target_mib: u64,
        actual_mib: u64,
        monitored: bool,
    }

    #[tokio::test]
    async fn pressure_rebalancing_never_replaces_an_unacknowledged_idle_target() {
        use axum::{
            Json, Router,
            extract::State,
            http::StatusCode,
            routing::{get, patch},
        };
        use std::sync::Mutex;

        let state = tempfile::tempdir().unwrap();
        let vm = state
            .path()
            .join("jails/firecracker")
            .join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir_all(vm.join("root")).unwrap();
        let listener = UnixListener::bind(vm.join("root/api.sock")).unwrap();
        let balloon = Arc::new(Mutex::new(Balloon::default()));
        let monitor_state = state.path().to_owned();

        let statistics = |State(balloon): State<Arc<Mutex<Balloon>>>| async move {
            let balloon = balloon.lock().unwrap();
            Json(json!({
                "target_mib": balloon.target_mib,
                "actual_mib": balloon.actual_mib,
                "available_memory": 3u64 << 30,
            }))
        };
        let resize = move |State(balloon): State<Arc<Mutex<Balloon>>>, Json(body): Json<Value>| async move {
            let first = {
                let mut balloon = balloon.lock().unwrap();
                balloon.target_mib = body["amount_mib"].as_u64().unwrap();
                balloon.actual_mib = balloon.target_mib;
                !std::mem::replace(&mut balloon.monitored, true)
            };

            // A monitor tick lands after the guest reaches the idle target,
            // before retention reads that acknowledgement back.
            if first {
                budget::rebalance(&monitor_state, 0, 4096).await.unwrap();
            }
            StatusCode::NO_CONTENT
        };
        let app = Router::new()
            .route("/", get(|| async { Json(json!({ "state": "Running" })) }))
            .route("/balloon/statistics", get(statistics))
            .route("/balloon", patch(resize))
            .with_state(balloon.clone());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

        let reclaimed = reclaim_idle_memory(&vm, 3584, 600 * 1_048_576).await;

        assert_eq!(reclaimed.unwrap().1, 600);
        assert_eq!(balloon.lock().unwrap().target_mib, 600);
        server.abort();
    }

    #[test]
    fn jailer_allows_writes_to_the_end_of_a_grown_disk() {
        let directory = tempfile::tempdir().unwrap();
        let disk_bytes = 64_u64 * 1024 * 1024 * 1024;
        let disk = directory.path().join("data.ext4");
        std::fs::File::create(&disk)
            .unwrap()
            .set_len(disk_bytes)
            .unwrap();
        let command = jailer("test", 1000, directory.path(), disk_bytes);
        let limit = command
            .as_std()
            .get_args()
            .find_map(|arg| arg.to_str()?.strip_prefix("fsize="))
            .unwrap()
            .parse::<libc::rlim_t>()
            .unwrap();
        let mut write = std::process::Command::new("dd");
        write
            .args([
                "if=/dev/zero",
                "bs=1",
                "count=1",
                "conv=notrunc",
                "status=none",
            ])
            .arg(format!("of={}", disk.display()))
            .arg(format!("seek={}", disk_bytes - 1));
        // Apply the actual jailer limit only in the child performing the write.
        unsafe {
            write.pre_exec(move || {
                let limits = libc::rlimit {
                    rlim_cur: limit,
                    rlim_max: limit,
                };
                if libc::setrlimit(libc::RLIMIT_FSIZE, &limits) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let result = write.output().unwrap();
        assert!(
            result.status.success(),
            "disk write failed: {:?}",
            result.status
        );
    }
}
