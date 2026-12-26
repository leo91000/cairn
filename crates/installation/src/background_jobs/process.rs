#[cfg(not(target_os = "linux"))]
use crate::linux_abi as libc;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fs,
    io::{self, Read, Write},
    os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
    os::unix::{
        fs::OpenOptionsExt,
        net::{UnixDatagram, UnixStream},
    },
    path::PathBuf,
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};

#[cfg(target_os = "macos")]
#[path = "process/darwin.rs"]
mod darwin;

pub(super) const MAX_REQUEST: usize = 256 * 1024;
pub(super) const GRACEFUL_PROVIDER_STOP: &[u8] = b"g";
pub(super) const PAUSE_PROVIDER: &[u8] = b"p";
pub(super) const SUDO_FALLBACK: &str = "CAIRN_HELPER_SUDO_FALLBACK";
const FORCE_BUDGET: Duration = Duration::from_millis(1500);
// A process that accepted SIGKILL still releases its memory and dirty pages
// before it becomes waitable. Large compilers under I/O pressure take seconds.
const KILLED_EXIT_BUDGET: Duration = Duration::from_secs(30);
// Claude allows three seconds for child termination, then drains stderr.
// Only a planned pause gives the adapter time for that whole sequence.
const PAUSE_WRAPPER_GRACE: Duration = Duration::from_secs(5);
const LOG_LIMIT: usize = 16 * 1024;
const MAX_PROCESSES: usize = 4096;
const INCONCLUSIVE_STARTUP_PRESSURE: u64 = u64::MAX;
const TERMINATION_GRACE: Duration = Duration::from_secs(2);
const PROVIDER_STOP_GRACE: Duration = Duration::from_millis(1300);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    pub command: String,
    #[serde(default)]
    pub environment: crate::process::Environment,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<Vec<String>>,
    /// Optional startup cutoff. Once started, the provider has the original lifetime.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_before_boot_ms: Option<u64>,
    /// Project-inheriting directory whose quota is rechecked in the provider child.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup_project: Option<PathBuf>,
    /// Use the controller-owned startup flag and unrestricted capacity mount.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_startup_space: Option<super::protocol::NativeStartupSpace>,
    /// Absolute CLOCK_BOOTTIME deadline shared by this environment and helper.
    pub deadline_boot_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Receipt {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub elapsed_ms: u64,
    pub stopped: bool,
    pub timed_out: bool,
    pub log_tail: String,
    pub log_truncated: bool,
}

impl Receipt {
    pub(crate) fn failed(&self) -> bool {
        !self.stopped
            && !self.timed_out
            && (self.signal.is_some() || self.exit_code.is_some_and(|code| code != 0))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProcessReceipt {
    pub receipt: Receipt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_error: Option<bool>,
}

impl From<Receipt> for ProcessReceipt {
    fn from(receipt: Receipt) -> Self {
        Self {
            receipt,
            disk_error: None,
        }
    }
}

struct Process {
    descriptor: OwnedFd,
}

impl Process {
    fn open(pid: u32) -> io::Result<Self> {
        let descriptor = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
        if descriptor < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            descriptor: unsafe { OwnedFd::from_raw_fd(descriptor as RawFd) },
        })
    }

    fn signal(&self, signal: i32) -> io::Result<()> {
        let result = unsafe {
            libc::syscall(
                libc::SYS_pidfd_send_signal,
                self.descriptor.as_raw_fd(),
                signal,
                std::ptr::null::<libc::siginfo_t>(),
                0,
            )
        };
        if result == 0 || io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH) {
            return Ok(());
        }
        Err(io::Error::last_os_error())
    }

    /// One sudo invocation per adoption pass, even for servers with many
    /// workers. Queue only verified pidfds, then close the sending end before
    /// starting the privileged reader. The job cannot supply requests.
    fn privileged_kill(children: &[(u32, &Self)], since: Instant) -> io::Result<()> {
        const BATCH: usize = 128;
        const KILL: &str = r#"import os, signal, socket
with socket.socket(fileno=0) as control:
    while True:
        count, fds, flags, _ = socket.recv_fds(control, 1, 128)
        if not count:
            break
        if flags & socket.MSG_CTRUNC or len(fds) != count[0]:
            raise SystemExit(1)
        for fd in fds:
            try:
                signal.pidfd_send_signal(fd, signal.SIGKILL)
            except ProcessLookupError:
                pass
            finally:
                os.close(fd)
"#;
        let (sender, receiver) = UnixStream::pair()?;
        for batch in children.chunks(BATCH) {
            send_pidfds(&sender, batch)?;
        }
        drop(sender);

        if since.elapsed() >= FORCE_BUDGET {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        let mut child = Command::new("/usr/bin/sudo")
            .args(["-n", "--", "/usr/bin/python3", "-IS", "-c", KILL])
            .env_clear()
            .current_dir("/")
            .stdin(OwnedFd::from(receiver))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        while since.elapsed() < FORCE_BUDGET {
            if let Some(status) = child.try_wait()? {
                if status.success() {
                    return Ok(());
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Err(io::Error::other("Privileged termination was not confirmed"))
    }

    fn exit_is_waitable(&self) -> bool {
        self.child_exit_state() == Some(true)
    }

    /// A successful non-consuming wait proves this pidfd is our child,
    /// including when it is still running and no exit status is available.
    fn child_exit_state(&self) -> Option<bool> {
        Self::pidfd_exit_state(self.descriptor.as_raw_fd())
    }

    fn pidfd_exit_state(fd: RawFd) -> Option<bool> {
        let mut status: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // A readable pidfd alone is insufficient: a tracer can hold a zombie's
        // exit status. Check that we can reap it without consuming that status.
        let result = unsafe {
            libc::waitid(
                libc::P_PIDFD,
                fd as libc::id_t,
                &raw mut status,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT | libc::__WALL,
            )
        };
        (result == 0).then(|| unsafe { status.si_pid() > 0 })
    }
}

/// Each one-byte record carries its descriptor count. Never fall back to
/// sending numeric PIDs, or block on a queue that cannot hold the batch.
fn send_pidfds(socket: &UnixStream, batch: &[(u32, &Process)]) -> io::Result<()> {
    let mut count = batch.len() as u8;
    let size = (batch.len() * size_of::<RawFd>()) as u32;
    let space = unsafe { libc::CMSG_SPACE(size) } as usize;
    // Word alignment and CMSG_SPACE cover the header, payload and padding.
    let mut control = vec![0usize; space.div_ceil(size_of::<usize>())];
    let mut byte = libc::iovec {
        iov_base: (&raw mut count).cast(),
        iov_len: 1,
    };
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = &raw mut byte;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = space as _;

    let sent = unsafe {
        let header = libc::CMSG_FIRSTHDR(&message);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(size) as _;
        let descriptors = libc::CMSG_DATA(header).cast::<RawFd>();
        for (index, (_, process)) in batch.iter().enumerate() {
            descriptors.add(index).write(process.descriptor.as_raw_fd());
        }
        libc::sendmsg(
            socket.as_raw_fd(),
            &message,
            libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
        )
    };
    if sent != 1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Blocking entry point, invoked before starting a runtime or helper threads.
/// FD 3 is a private socket inherited solely from the environment supervisor.
/// The helper inherits the workload UID, namespaces, cgroup, cwd and environment.
/// It does not accept credentials, paths or privileges in the job request.
pub fn helper() -> io::Result<()> {
    run_helper(true, Process::signal)
}

fn run_helper(
    use_cgroup: bool,
    signal_child: impl FnMut(&Process, i32) -> io::Result<()>,
) -> io::Result<()> {
    let mut kind = 0;
    let mut length = std::mem::size_of::<i32>() as libc::socklen_t;
    if unsafe {
        libc::getsockopt(
            3,
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            (&raw mut kind).cast(),
            &raw mut length,
        )
    } != 0
        || kind != libc::SOCK_STREAM
    {
        return Err(io::Error::other("Missing private job control socket"));
    }
    let mut control = unsafe { UnixStream::from_raw_fd(3) };
    // Do not let a command acquire the receipt channel, even if it enumerates FDs.
    if unsafe { libc::fcntl(3, libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
        return Err(io::Error::last_os_error());
    }
    #[cfg(target_os = "linux")]
    if unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1, 0, 0, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // The workload must not steal the private receipt socket with ptrace or
    // /proc access merely because it executes under the same unprivileged UID.
    #[cfg(target_os = "linux")]
    if unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    control.set_read_timeout(Some(Duration::from_secs(5)))?;
    let request = read_request(&mut control)?;
    control.set_read_timeout(None)?;
    control.set_nonblocking(true)?;
    let result = supervise(&mut control, &request, use_cgroup, signal_child);
    if let Err(error) = &result
        && let Some(failure) = error.get_ref().and_then(|e| e.downcast_ref::<Unstopped>())
    {
        // A separate failure frame can never deserialize as a receipt.
        let _ = serde_json::to_writer(&mut control, failure);
    }
    let receipt = result?;
    control.set_nonblocking(false)?;
    control.set_write_timeout(Some(Duration::from_secs(2)))?;
    if request.program.is_some() {
        serde_json::to_writer(&mut control, &receipt.receipt)?;
    } else {
        serde_json::to_writer(&mut control, &receipt)?;
    }
    control.write_all(b"\n")
}

pub(super) fn boot_ms() -> io::Result<u64> {
    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &raw mut time) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((time.tv_sec as u64)
        .saturating_mul(1000)
        .saturating_add(time.tv_nsec as u64 / 1_000_000))
}

fn cancelled(control: &mut UnixStream) -> io::Result<bool> {
    let mut byte = [0];
    match control.read(&mut byte) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(false),
        Err(error) => Err(error),
    }
}

// Snapshot after ECHILD: consume every already queued byte without waiting for
// EOF or following new writes from an externally passed descriptor.
fn drain_final(fd: RawFd, tail: &mut Tail) -> io::Result<()> {
    let mut available: libc::c_int = 0;
    if unsafe { libc::ioctl(fd, libc::FIONREAD, &raw mut available) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut remaining = available.max(0) as usize;
    let mut buffer = [0; 4096];
    while remaining > 0 {
        let count =
            unsafe { libc::read(fd, buffer.as_mut_ptr().cast(), buffer.len().min(remaining)) };
        if count == 0 {
            break;
        }
        if count < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            if error.kind() == io::ErrorKind::WouldBlock {
                break;
            }
            return Err(error);
        }
        remaining -= count as usize;
        tail.push(&buffer[..count as usize]);
    }
    Ok(())
}

fn read_request(control: &mut UnixStream) -> io::Result<Request> {
    let mut bytes = Vec::new();
    let mut buffer = [0; 8192];
    loop {
        // This is the only reader. Leave everything after LF in the socket for
        // cancellation, including the final pre-exec check in the forked child.
        let limit = buffer.len().min(MAX_REQUEST + 1 - bytes.len());
        let count = unsafe {
            libc::recv(
                control.as_raw_fd(),
                buffer.as_mut_ptr().cast(),
                limit,
                libc::MSG_PEEK,
            )
        };
        if count < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if count == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }

        let chunk = &mut buffer[..count as usize];
        let newline = chunk.iter().position(|&byte| byte == b'\n');
        let size = newline.unwrap_or(chunk.len());
        if bytes.len() + size > MAX_REQUEST {
            return Err(io::Error::other("Job request is too large"));
        }
        control.read_exact(&mut chunk[..size + usize::from(newline.is_some())])?;
        bytes.extend_from_slice(&chunk[..size]);
        if newline.is_some() {
            break;
        }
    }
    let request: Request = serde_json::from_slice(&bytes)?;
    if (request.command.is_empty() && request.program.as_ref().is_none_or(Vec::is_empty))
        || request.deadline_boot_ms > boot_ms()?.saturating_add(86_400_000)
        || (request.native_startup_space.is_some()
            && (request.start_before_boot_ms.is_none() || request.program.is_none()))
        || request.startup_project.as_ref().is_some_and(|path| {
            !path.is_absolute()
                || request.start_before_boot_ms.is_none()
                || request.program.is_none()
        })
    {
        return Err(io::Error::other("Invalid job command or lifetime"));
    }
    Ok(request)
}

fn require_start_before_exec(
    command: &mut Command,
    deadline_boot_ms: Arc<AtomicU64>,
    project: Option<fs::File>,
    pool: Option<(fs::File, super::protocol::NativeStartupSpace)>,
    startup: Option<fs::File>,
    control: Option<RawFd>,
    quota_observed: Option<UnixDatagram>,
) {
    use std::os::unix::process::CommandExt;

    // Check in the forked child so a freeze while building the command or
    // scheduling the fork cannot permit startup after the retained cutoff.
    // Pinned directories let a child thawed after admission verify current
    // project and shared capacity, plus the controller's revocable Stop gate.
    unsafe {
        command.pre_exec(move || {
            if boot_ms()? >= deadline_boot_ms.load(Ordering::Acquire) {
                return Err(io::Error::from_raw_os_error(libc::ETIMEDOUT));
            }
            let storage_refusal = |stamp: u64, errno| {
                let stamp = stamp.to_ne_bytes();
                // Only the child can report the result of its checks. An
                // identical fork errno alone carries no storage evidence.
                if !quota_observed.as_ref().is_some_and(|report| {
                    libc::send(
                        report.as_raw_fd(),
                        stamp.as_ptr().cast(),
                        stamp.len(),
                        libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
                    ) == stamp.len() as isize
                }) {
                    return Err(io::Error::from_raw_os_error(libc::ECANCELED));
                }
                Err(io::Error::from_raw_os_error(errno))
            };
            let pool_ready = || {
                pool.as_ref().is_none_or(|(directory, space)| {
                    crate::native::starting_headroom(
                        directory.as_raw_fd(),
                        space.pool_reserve,
                        space.minimum_bytes,
                    ) == Some(true)
                })
            };
            if !pool_ready() {
                return storage_refusal(INCONCLUSIVE_STARTUP_PRESSURE, libc::EAGAIN);
            }
            if let Some(directory) = &project {
                let space = pool.as_ref().map(|(_, space)| *space).unwrap_or_default();
                match crate::native::starting_headroom(
                    directory.as_raw_fd(),
                    0,
                    space.minimum_bytes,
                ) {
                    Some(true) => {}
                    Some(false) if !space.soft_quota_may_mask_headroom && pool_ready() => {
                        return storage_refusal(boot_ms()?, libc::EDQUOT);
                    }
                    _ => return storage_refusal(INCONCLUSIVE_STARTUP_PRESSURE, libc::EAGAIN),
                }
            }
            if let Some(fd) = control {
                let mut byte = 0u8;
                let pending = libc::recv(
                    fd,
                    (&raw mut byte).cast(),
                    1,
                    libc::MSG_PEEK | libc::MSG_DONTWAIT,
                );
                if pending >= 0 || io::Error::last_os_error().kind() != io::ErrorKind::WouldBlock {
                    return Err(io::Error::from_raw_os_error(libc::ECANCELED));
                }
            }
            if startup.as_ref().is_some_and(|directory| {
                libc::faccessat(directory.as_raw_fd(), c"startup".as_ptr(), libc::F_OK, 0) != 0
            }) {
                return Err(io::Error::from_raw_os_error(libc::ECANCELED));
            }
            if boot_ms()? >= deadline_boot_ms.load(Ordering::Acquire) {
                return Err(io::Error::from_raw_os_error(libc::ETIMEDOUT));
            }
            Ok(())
        });
    }
}

pub(super) fn stopped_startup(timed_out: bool) -> ProcessReceipt {
    Receipt {
        exit_code: None,
        signal: None,
        elapsed_ms: 0,
        stopped: true,
        timed_out,
        log_tail: String::new(),
        log_truncated: false,
    }
    .into()
}

fn supervise(
    control: &mut UnixStream,
    request: &Request,
    use_cgroup: bool,
    mut signal_child: impl FnMut(&Process, i32) -> io::Result<()>,
) -> io::Result<ProcessReceipt> {
    let start = Instant::now();
    let initial_time = boot_ms()?;
    let startup_deadline = request
        .start_before_boot_ms
        .map_or(request.deadline_boot_ms, |before| {
            before.min(request.deadline_boot_ms)
        });
    if initial_time >= startup_deadline || cancelled(control)? {
        return Ok(stopped_startup(initial_time >= startup_deadline));
    }
    let provider = request.program.is_some();
    let mut command = if let Some(program) = &request.program {
        let mut command = Command::new(&program[0]);
        command.args(&program[1..]);
        command
            .stdin(Stdio::inherit())
            .stdout(Stdio::inherit())
            .stderr(Stdio::inherit());
        command
    } else {
        let mut command = Command::new("/bin/sh");
        command.args(["-c", &request.command]);
        command
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    };
    command.env_clear().envs(
        request
            .environment
            .iter()
            .filter(|(key, _)| !crate::process::storage_key(key)),
    );
    let mut group = use_cgroup
        .then(|| super::cgroup::CommandGroup::attach(&mut command).ok())
        .flatten();
    let allow_sudo = std::env::var(SUDO_FALLBACK).as_deref() == Ok("1");
    let launch_cutoff = Arc::new(AtomicU64::new(startup_deadline));
    let (quota_observation, report_quota) = if request.startup_project.is_some() {
        let (receipt, report) = UnixDatagram::pair()?;
        receipt.set_nonblocking(true)?;
        (Some(receipt), Some(report))
    } else {
        (None, None)
    };
    if request.start_before_boot_ms.is_some() {
        let directory = |path: &std::path::Path| {
            fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_PATH | libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(path)
        };
        let pool = request
            .native_startup_space
            .filter(|_| request.startup_project.is_some())
            .map(|reserve| directory(&crate::guest::pool()).map(|directory| (directory, reserve)))
            .transpose();
        let project = request
            .startup_project
            .as_deref()
            .map(directory)
            .transpose();
        let startup = request
            .native_startup_space
            .is_some()
            .then(|| directory(&crate::guest::environment()))
            .transpose();
        let (Ok(project), Ok(pool), Ok(startup)) = (project, pool, startup) else {
            return Ok(stopped_startup(false));
        };
        require_start_before_exec(
            &mut command,
            Arc::clone(&launch_cutoff),
            project,
            pool,
            startup,
            Some(control.as_raw_fd()),
            report_quota,
        );
    }
    // Descendants that outlive their parent keep this group on macOS.
    #[cfg(target_os = "macos")]
    std::os::unix::process::CommandExt::process_group(&mut command, 0);
    let mut child = loop {
        match command.spawn() {
            Err(error)
                if request.startup_project.is_some()
                    && matches!(error.raw_os_error(), Some(libc::EDQUOT | libc::EAGAIN)) =>
            {
                // A failed exec cannot have started the provider. Only positive
                // project pressure shortens its admission window.
                let mut stamp = [0; 8];
                if !quota_observation
                    .as_ref()
                    .is_some_and(|receipt| receipt.recv(&mut stamp).ok() == Some(stamp.len()))
                {
                    return Err(error);
                }
                let stamp = u64::from_ne_bytes(stamp);
                match (error.raw_os_error(), stamp) {
                    (Some(libc::EAGAIN), INCONCLUSIVE_STARTUP_PRESSURE) => {}
                    (Some(libc::EDQUOT), stamp) if stamp != INCONCLUSIVE_STARTUP_PRESSURE => {
                        let until =
                            stamp.saturating_add(super::protocol::DISK_RECOVERY_WINDOW_MS as u64);
                        launch_cutoff.fetch_min(until, Ordering::AcqRel);
                    }
                    _ => return Err(error),
                }
                let remaining = launch_cutoff
                    .load(Ordering::Acquire)
                    .saturating_sub(boot_ms()?);
                if remaining == 0 || cancelled(control)? {
                    return Ok(stopped_startup(remaining == 0));
                }
                std::thread::sleep(Duration::from_millis(remaining.min(250)));
                if cancelled(control)? {
                    return Ok(stopped_startup(false));
                }
            }
            Err(error)
                if request.start_before_boot_ms.is_some()
                    && matches!(
                        error.raw_os_error(),
                        Some(libc::ETIMEDOUT | libc::ECANCELED)
                    ) =>
            {
                return Ok(stopped_startup(
                    error.raw_os_error() == Some(libc::ETIMEDOUT),
                ));
            }
            result => break result?,
        }
    };
    drop(command);
    let root = child.id();
    let mut output = Vec::new();
    if !provider {
        output.push(OwnedFd::from(child.stdout.take().unwrap()));
        output.push(OwnedFd::from(child.stderr.take().unwrap()));
    }
    for stream in &output {
        nonblocking(stream.as_raw_fd())?;
    }
    #[cfg(target_os = "macos")]
    if cfg!(target_os = "macos") {
        return darwin::watch(control, request, root, &output, start, allow_sudo);
    }

    let mut descriptors = Vec::new();

    let mut known = HashMap::new();
    let mut tail = Tail::default();
    let mut root_status = None;
    let mut terminating = None;
    let mut stopped = false;
    let mut wrapper_grace = None;
    let mut wrapper_signalled = false;
    let mut timed_out = false;
    let mut group_signalled = false;
    let mut force_started = None;
    let mut killed = HashSet::new();
    loop {
        let mut command = [0; 32];
        match control.read(&mut command) {
            Ok(size) => {
                if provider && !stopped {
                    wrapper_grace = match &command[..size] {
                        GRACEFUL_PROVIDER_STOP => Some(PROVIDER_STOP_GRACE),
                        PAUSE_PROVIDER => Some(PAUSE_WRAPPER_GRACE),
                        _ => None,
                    };
                }
                stopped = true;
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(_) => stopped = true,
        }
        timed_out |= boot_ms()? >= request.deadline_boot_ms;
        // An incomplete inventory cannot prove termination. Let the trusted
        // environment observe helper failure and fence its owned cgroup.
        collect_owned(std::process::id(), &mut known).map_err(|error| proof_failure(&error))?;
        // Reap only after acquiring descendant identities. A shell may exit
        // while a detached child is being adopted by this subreaper.
        let mut has_children = true;
        let mut reaped = false;
        loop {
            let mut status = 0;
            let pid = unsafe { libc::waitpid(-1, &raw mut status, libc::WNOHANG | libc::__WALL) };
            if pid > 0 {
                reaped = true;
                known.remove(&(pid as u32));
                killed.remove(&(pid as u32));
                if pid as u32 == root && root_status.is_none() {
                    root_status = Some(status);
                }
                continue;
            }
            if pid == -1 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                if error.raw_os_error() != Some(libc::ECHILD) {
                    return Err(proof_failure(&error));
                }
                has_children = false;
            }
            break;
        }
        if !has_children {
            if let Some(group) = &group {
                group
                    .confirm_empty()
                    .map_err(|error| proof_failure(&error))?;
            }
            // No living descendant can inherit the pipes now. Drain once more;
            // never wait for EOF from a descriptor passed to a foreign process.
            for stream in &output {
                drain_final(stream.as_raw_fd(), &mut tail)?;
            }
            let status = root_status.ok_or_else(|| io::Error::other("Missing job exit status"))?;
            let receipt = Receipt {
                exit_code: libc::WIFEXITED(status).then(|| libc::WEXITSTATUS(status)),
                signal: libc::WIFSIGNALED(status).then(|| libc::WTERMSIG(status)),
                elapsed_ms: start.elapsed().as_millis().min(u64::MAX as u128) as u64,
                stopped,
                timed_out,
                log_tail: String::from_utf8_lossy(&tail.bytes.into_iter().collect::<Vec<_>>())
                    .into_owned(),
                log_truncated: tail.truncated,
            };
            return Ok(ProcessReceipt {
                receipt,
                // Older controllers scan the log tail when this field is absent.
                disk_error: Some(false),
            });
        }
        if stopped || timed_out || root_status.is_some() {
            let since = terminating.get_or_insert_with(Instant::now);
            let elapsed = since.elapsed();
            // Give the wrapper time to cancel the native protocol before
            // signalling its descendants. An expired deadline bypasses this.
            let wrapper_only = !timed_out
                && root_status.is_none()
                && wrapper_grace.is_some_and(|grace| elapsed < grace);
            let within_grace = wrapper_only || elapsed < TERMINATION_GRACE;
            let signal = if within_grace {
                libc::SIGTERM
            } else {
                libc::SIGKILL
            };
            // cgroup.kill reaches every UID and nested group atomically.
            // Neither its success nor a successful signal proves exit. Always
            // inventory again, including adopted children outside this leaf.
            if !within_grace && !group_signalled {
                group_signalled = true;
                if group.as_mut().is_some_and(|group| group.kill().is_ok()) {
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
            }
            // A native volume freeze can span the whole grace period. Start
            // this budget only once the forced pidfd pass can actually run.
            if !within_grace {
                force_started.get_or_insert_with(Instant::now);
            }
            let mut denied = Vec::new();
            for (pid, process) in &known {
                if wrapper_only {
                    if *pid != root || wrapper_signalled {
                        continue;
                    }
                    wrapper_signalled = true;
                }
                let error = match signal_child(process, signal) {
                    Ok(()) => {
                        if signal == libc::SIGKILL {
                            killed.insert(*pid);
                        }
                        continue;
                    }
                    Err(error) => error,
                };
                // An exited child can deny a repeated signal before waitpid.
                if killed.contains(pid) {
                    continue;
                }
                if error.raw_os_error() == Some(libc::EPERM) {
                    if within_grace || process.exit_is_waitable() {
                        continue;
                    }
                    if allow_sudo {
                        denied.push((*pid, process));
                        continue;
                    }
                }
                if !process.exit_is_waitable() {
                    return Err(unstopped(*pid));
                }
            }
            // Each batch has its own budget: a child under another UID may be
            // adopted only when its killed parent finally exits.
            if !denied.is_empty() {
                if Process::privileged_kill(&denied, Instant::now()).is_ok() {
                    killed.extend(denied.iter().map(|(pid, _)| *pid));
                } else if let Some((pid, _)) = denied
                    .iter()
                    .find(|(_, process)| !process.exit_is_waitable())
                {
                    return Err(unstopped(*pid));
                }
            }
            // Judge only after this pass: a child adopted while its killed
            // parent was exiting must receive SIGKILL before its deadline.
            // A reap can orphan a child this pass never inventoried. Repeated
            // reaps cannot postpone the absolute budget.
            if let Some(started) = force_started
                && (!reaped || started.elapsed() >= KILLED_EXIT_BUDGET)
            {
                check_force_deadline(started.elapsed(), &known, &killed)?;
            }
        }
        // A reap can expose a newly adopted child after the last inventory.
        if stopped && reaped && known.is_empty() {
            continue;
        }

        // A latched stop must not spin on EOF. Wake on child exits instead so
        // nested adoptions don't each cost another 20 ms of the close budget.
        descriptors.clear();
        descriptors.push(poll_input(if stopped { -1 } else { control.as_raw_fd() }));
        for stream in &output {
            descriptors.push(poll_input(stream.as_raw_fd()));
        }
        if stopped {
            for process in known.values() {
                descriptors.push(poll_input(process.descriptor.as_raw_fd()));
            }
        } else if let Some(process) = known.get(&root) {
            // Short jobs can finish between pipe wakeups. Reap promptly even
            // when the command produces no output or has already closed it.
            descriptors.push(poll_input(process.descriptor.as_raw_fd()));
        }
        wait_for_activity(&mut descriptors, output.len(), &mut tail)?;
    }
}

fn poll_input(fd: RawFd) -> libc::pollfd {
    libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    }
}

// Service ready pipes between inventory passes. Output must neither trigger a
// /proc scan per wakeup nor reset the wait for reaping and termination checks.
fn wait_for_activity(
    descriptors: &mut [libc::pollfd],
    pipe_count: usize,
    tail: &mut Tail,
) -> io::Result<()> {
    let next_pass = Instant::now() + Duration::from_millis(20);
    loop {
        let remaining = next_pass.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        let timeout = remaining.as_nanos().div_ceil(1_000_000) as i32;
        let ready = unsafe {
            libc::poll(
                descriptors.as_mut_ptr(),
                descriptors.len() as libc::nfds_t,
                timeout,
            )
        };
        if ready < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        if ready == 0 || descriptors[0].revents != 0 {
            return Ok(());
        }

        let (pipes, children) = descriptors[1..].split_at_mut(pipe_count);
        for child in children {
            if child.revents != 0 {
                if Process::pidfd_exit_state(child.fd) == Some(true) {
                    return Ok(());
                }
                // A tracer can hold a readable zombie. Retry next pass.
                child.fd = -1;
            }
        }

        for pipe in pipes {
            if pipe.revents != 0 {
                drain(pipe, tail)?;
            }
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Unstopped {
    pub uid: u32,
}

impl std::fmt::Display for Unstopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&crate::runner::TerminalReason::UnstoppedProcess(self.uid).message())
    }
}

impl std::error::Error for Unstopped {}

fn check_force_deadline(
    elapsed: Duration,
    known: &HashMap<u32, Process>,
    killed: &HashSet<u32>,
) -> io::Result<()> {
    if elapsed < FORCE_BUDGET {
        return Ok(());
    }
    // waitpid still reports children. A restricted /proc may hide all their
    // identities. Never wait forever or follow an unverified numeric PID.
    if known.is_empty() {
        return Err(io::Error::other(unidentified_child()));
    }
    for (pid, process) in known {
        if process.exit_is_waitable() {
            continue;
        }
        // Only a pinned child that accepted SIGKILL is certain to exit.
        if killed.contains(pid) && elapsed < KILLED_EXIT_BUDGET {
            continue;
        }
        return Err(unstopped(*pid));
    }
    Ok(())
}

fn proof_failure(error: &io::Error) -> io::Error {
    io::Error::new(error.kind(), unidentified_child())
}

fn unidentified_child() -> Unstopped {
    // When the child UID is invisible, identify the account running the tree.
    Unstopped {
        uid: unsafe { libc::geteuid() },
    }
}

fn unstopped(pid: u32) -> io::Error {
    // The child is pinned and has not been reaped. Avoid command lines and
    // process names, both of which may contain secrets or terminal controls.
    let uid = fs::read(format!("/proc/{pid}/status"))
        .ok()
        .and_then(|status| {
            status.split(|byte| *byte == b'\n').find_map(|line| {
                let fields = line.strip_prefix(b"Uid:")?;
                std::str::from_utf8(fields)
                    .ok()?
                    .split_ascii_whitespace()
                    .nth(1)?
                    .parse::<u32>()
                    .ok()
            })
        });
    match uid {
        Some(uid) => io::Error::other(Unstopped { uid }),
        None => io::Error::other(unidentified_child()),
    }
}

fn nonblocking(fd: RawFd) -> io::Result<()> {
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

#[derive(Default)]
struct Tail {
    bytes: VecDeque<u8>,
    truncated: bool,
}

impl Tail {
    fn push(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(LOG_LIMIT) {
            let overflow = (self.bytes.len() + chunk.len()).saturating_sub(LOG_LIMIT);
            if overflow > 0 {
                self.bytes.drain(..overflow);
                self.truncated = true;
            }
            self.bytes.extend(chunk);
        }
    }
}

fn drain(pipe: &mut libc::pollfd, tail: &mut Tail) -> io::Result<()> {
    let mut buffer = [0; 4096];
    // A continuous output producer cannot starve cancellation or deadline checks.
    for _ in 0..16 {
        let count = unsafe { libc::read(pipe.fd, buffer.as_mut_ptr().cast(), buffer.len()) };
        if count > 0 {
            tail.push(&buffer[..count as usize]);
            continue;
        }
        if count == 0 {
            // A job can reopen a pipe via /proc/self/fd. Skip it only until
            // the next inventory pass so persistent HUP cannot spin.
            pipe.fd = -1;
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::WouldBlock {
            return Ok(());
        }
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
    Ok(())
}

fn identity(pid: u32) -> io::Result<Option<u64>> {
    // Linux may truncate comm in the middle of a UTF-8 character.
    // It may also contain parentheses. Only the numeric suffix is text.
    let stat = match fs::read(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::PermissionDenied
            ) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };
    let end = stat
        .iter()
        .rposition(|byte| *byte == b')')
        .ok_or_else(|| io::Error::other("Invalid process identity"))?;
    std::str::from_utf8(&stat[end + 1..])
        .map_err(io::Error::other)?
        .split_ascii_whitespace()
        .nth(19)
        .and_then(|value| value.parse().ok())
        .map(Some)
        .ok_or_else(|| io::Error::other("Missing process start time"))
}

fn collect_owned(root: u32, known: &mut HashMap<u32, Process>) -> io::Result<()> {
    // Signal only direct children. A killed parent makes its children ours via
    // subreaper adoption on the next pass. Traversing a reaped grandchild's PID
    // could otherwise follow a reused process identity outside this job.
    for thread in fs::read_dir(format!("/proc/{root}/task"))? {
        let path = thread?.path().join("children");
        let children = match fs::read_to_string(&path) {
            Ok(children) => children,
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        for child in children.split_whitespace() {
            let pid = child
                .parse()
                .map_err(|_| io::Error::other("Invalid child identity"))?;
            if known.contains_key(&pid) {
                continue;
            }
            if known.len() >= MAX_PROCESSES {
                return Err(io::Error::other("Job process inventory exceeded its limit"));
            }
            let before = identity(pid)?;
            let process = match Process::open(pid) {
                Ok(process) => process,
                Err(error)
                    if error.raw_os_error() == Some(libc::ESRCH)
                        || error.kind() == io::ErrorKind::PermissionDenied =>
                {
                    continue;
                }
                Err(error) => return Err(error),
            };
            // Check start time and parentage across pidfd_open. If hidepid
            // conceals both samples, require the kernel to verify the pinned
            // child directly. Only this helper can reap it and allow PID reuse.
            if identity(pid)? != before
                || (before.is_none() && process.child_exit_state().is_none())
                || !fs::read_to_string(&path)?
                    .split_whitespace()
                    .any(|value| value == child)
            {
                continue;
            }
            known.insert(pid, process);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;

    #[test]
    #[ignore = "isolated helper process"]
    fn helper_child() {
        helper().unwrap();
    }

    #[test]
    #[ignore = "isolated helper process"]
    fn helper_with_denied_signals() {
        let release = std::env::var_os("CAIRN_TEST_RELEASE_JOB_CHILD").unwrap();
        let release_signal: i32 = std::env::var("CAIRN_TEST_RELEASE_JOB_SIGNAL")
            .unwrap()
            .parse()
            .unwrap();
        let mut released = false;
        run_helper(false, |process, signal| {
            if signal == release_signal && !released {
                fs::write(&release, []).unwrap();
                released = true;
            }
            if signal == libc::SIGKILL {
                // Make the child exit after waitpid, before returning the denial.
                let deadline = Instant::now() + Duration::from_secs(1);
                while !process.exit_is_waitable() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(1));
                }
                assert!(process.exit_is_waitable());
            }
            Err(io::Error::from_raw_os_error(libc::EPERM))
        })
        .unwrap();
        assert!(released);
    }

    #[test]
    #[ignore = "isolated helper process without delegated cgroups"]
    fn pidfd_helper() {
        run_helper(false, Process::signal).unwrap();
    }

    #[test]
    #[ignore = "requires passwordless sudo and system Python with pidfd support"]
    fn privileged_daemon_is_killed_by_pidfd_without_cgroups() {
        assert_ne!(unsafe { libc::geteuid() }, 0);
        let (child, control) = launch_with_helper(
            "pidfd_helper",
            // More than one packet of workers, all self-limiting on failure.
            r#"/usr/bin/sudo -n /bin/sh -c '
                i=0
                while [ "$i" -lt 132 ]; do
                    /bin/sleep 8 </dev/null >/dev/null 2>&1 &
                    echo $!
                    i=$((i+1))
                done'"#,
            10_000,
            [(SUDO_FALLBACK.into(), "1".into())].into(),
        );
        let result = receipt(child, control);
        assert_eq!(result.exit_code, Some(0));
        assert_eq!(result.log_tail.lines().count(), 132);
        for line in result.log_tail.lines() {
            let pid = line.parse::<u32>().unwrap();
            assert!(!std::path::Path::new(&format!("/proc/{pid}")).exists());
        }
    }

    // Start the short fixture deadline after libtest has loaded the helper.
    // The production helper protocol has no readiness byte.
    fn deadline_ready() {
        assert_eq!(unsafe { libc::write(3, b"r".as_ptr().cast(), 1) }, 1);
    }

    #[test]
    #[ignore = "isolated helper whose workload inherits ignored SIGTERM"]
    fn helper_ignoring_term() {
        // SIG_IGN survives exec, so even a delayed shell ignores the first
        // signal without racing a shell trap against the 100 ms deadline.
        assert_ne!(
            unsafe { libc::signal(libc::SIGTERM, libc::SIG_IGN) },
            libc::SIG_ERR
        );
        deadline_ready();
        helper().unwrap();
    }

    #[test]
    #[ignore = "isolated helper process suspended during grace"]
    fn helper_frozen_during_grace() {
        deadline_ready();
        let mut suspended = false;
        run_helper(false, |process, signal| {
            if signal == libc::SIGTERM && !suspended {
                suspended = true;
                std::thread::sleep(TERMINATION_GRACE + FORCE_BUDGET);
                return Ok(());
            }
            process.signal(signal)
        })
        .unwrap();
    }

    #[test]
    #[ignore = "isolated helper whose killed child exits after the forced budget"]
    fn helper_with_slow_killed_exit() {
        let mut slow = None;
        run_helper(false, |process, signal| {
            if signal != libc::SIGKILL {
                return Ok(());
            }
            let pid = pinned_pid(process);
            if slow.is_some_and(|slow| slow != pid) {
                return process.signal(signal);
            }
            if slow.is_none() {
                slow = Some(pid);
                // A large process accepts SIGKILL but releases its memory and
                // dirty pages for longer than the forced inventory budget.
                let pinned = Process {
                    descriptor: process.descriptor.try_clone()?,
                };
                std::thread::spawn(move || {
                    std::thread::sleep(FORCE_BUDGET + Duration::from_secs(1));
                    pinned.signal(libc::SIGKILL).unwrap();
                });
            }
            Ok(())
        })
        .unwrap();
    }

    fn pinned_pid(process: &Process) -> u32 {
        let fd = process.descriptor.as_raw_fd();
        fs::read_to_string(format!("/proc/self/fdinfo/{fd}"))
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("Pid:"))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }

    #[test]
    fn an_accepted_kill_may_exit_after_the_forced_budget() {
        let (child, control) = launch_with_helper(
            "helper_with_slow_killed_exit",
            "sleep 8 >/dev/null 2>&1 & exit 0",
            8000,
            HashMap::new(),
        );
        let result = receipt(child, control);
        assert_eq!(result.exit_code, Some(0));
        assert!(!result.timed_out);
    }

    #[test]
    fn a_child_adopted_from_a_slowly_killed_parent_is_killed_before_its_deadline() {
        let (child, control) = launch_with_helper(
            "helper_with_slow_killed_exit",
            "/bin/sh -c 'sleep 8 & wait' >/dev/null 2>&1 & exit 0",
            8000,
            HashMap::new(),
        );
        let result = receipt(child, control);
        assert_eq!(result.exit_code, Some(0));
        assert!(result.elapsed_ms < 7000);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn thaw_after_grace_still_attempts_forced_termination() {
        let (child, control) = launch_with_helper(
            "helper_frozen_during_grace",
            "exec sleep 8",
            200,
            HashMap::new(),
        );
        let result = receipt(child, control);
        assert!(result.timed_out);
        assert_eq!(result.signal, Some(libc::SIGKILL));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn child_status_cannot_authorize_an_unrelated_pidfd() {
        let own = Process::open(std::process::id()).unwrap();
        assert_eq!(own.child_exit_state(), None);
        let mut child = Command::new("/bin/sleep").arg("3").spawn().unwrap();
        let process = Process::open(child.id()).unwrap();
        let status = process.child_exit_state();
        process.signal(libc::SIGKILL).unwrap();
        child.wait().unwrap();
        assert_eq!(status, Some(false));
        assert_eq!(process.child_exit_state(), None);
    }

    #[test]
    fn hidden_live_children_cannot_extend_forced_shutdown() {
        let missing = HashMap::new();
        let killed = HashSet::new();
        assert!(check_force_deadline(Duration::ZERO, &missing, &killed).is_ok());
        let error = check_force_deadline(FORCE_BUDGET, &missing, &killed).unwrap_err();
        assert!(error.to_string().contains("UID"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_accepted_kill_cannot_extend_the_wait_beyond_its_budget() {
        let mut child = Command::new("/bin/sleep").arg("8").spawn().unwrap();
        let pid = child.id();
        let known = HashMap::from([(pid, Process::open(pid).unwrap())]);
        let killed = HashSet::from([pid]);
        let waiting = KILLED_EXIT_BUDGET - Duration::from_millis(1);
        assert!(check_force_deadline(waiting, &known, &killed).is_ok());
        let error = check_force_deadline(KILLED_EXIT_BUDGET, &known, &killed).unwrap_err();
        assert!(error.to_string().contains("UID"));
        assert!(check_force_deadline(FORCE_BUDGET, &known, &HashSet::new()).is_err());
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn denied_forced_signal_reports_the_uid_without_issuing_a_receipt() {
        let (child, mut control) = launch_with_helper(
            "helper_with_live_denial",
            "sleep 3 >/dev/null 2>&1 & exit 0",
            8000,
            HashMap::new(),
        );
        let mut bytes = Vec::new();
        control.read_to_end(&mut bytes).unwrap();
        assert!(!child.wait_with_output().unwrap().status.success());
        assert!(serde_json::from_slice::<ProcessReceipt>(&bytes).is_err());
        let failure = serde_json::from_slice::<Unstopped>(&bytes).unwrap();
        assert_eq!(failure.uid, unsafe { libc::geteuid() });
        assert!(failure.to_string().contains("Stop the service"));
    }

    #[test]
    #[ignore = "isolated helper process with a persistent signal denial"]
    fn helper_with_live_denial() {
        let error =
            run_helper(false, |_, _| Err(io::Error::from_raw_os_error(libc::EPERM))).unwrap_err();
        // Keep ownership of the short-lived fixture through its natural exit.
        unsafe {
            libc::waitpid(-1, std::ptr::null_mut(), 0);
        }
        panic!("{error}");
    }

    fn launch(command: &str, remaining_ms: u64) -> (std::process::Child, UnixStream) {
        launch_with_helper("helper_child", command, remaining_ms, HashMap::new())
    }

    fn launch_with_helper(
        helper: &str,
        command: &str,
        remaining_ms: u64,
        environment: crate::process::Environment,
    ) -> (std::process::Child, UnixStream) {
        let (mut parent, child) = UnixStream::pair().unwrap();
        let fd = child.as_raw_fd();
        let mut process = Command::new(std::env::current_exe().unwrap());
        process
            .args([
                "--exact",
                &format!("background_jobs::process::tests::{helper}"),
                "--ignored",
            ])
            .envs(&environment)
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        unsafe {
            process.pre_exec(move || {
                if libc::dup2(fd, 3) < 0 || libc::fcntl(3, libc::F_SETFD, 0) < 0 {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let process = process.spawn().unwrap();
        drop(child);
        parent
            .set_read_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        if matches!(
            helper,
            "helper_ignoring_term" | "helper_frozen_during_grace"
        ) {
            let mut ready = [0];
            parent.read_exact(&mut ready).unwrap();
            assert_eq!(ready, *b"r");
        }
        serde_json::to_writer(
            &mut parent,
            &Request {
                command: command.into(),
                program: None,
                environment,
                start_before_boot_ms: None,
                startup_project: None,
                native_startup_space: None,
                deadline_boot_ms: boot_ms().unwrap() + remaining_ms,
            },
        )
        .unwrap();
        parent.write_all(b"\n").unwrap();
        (process, parent)
    }

    fn completion(child: std::process::Child, mut control: UnixStream) -> ProcessReceipt {
        let mut bytes = String::new();
        control.read_to_string(&mut bytes).unwrap();
        let output = child.wait_with_output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_str(&bytes).unwrap()
    }

    fn receipt(child: std::process::Child, control: UnixStream) -> Receipt {
        completion(child, control).receipt
    }

    #[test]
    fn unreadable_inventory_fails_instead_of_waiting_for_command_exit() {
        let mut known = HashMap::new();
        let error = collect_owned(u32::MAX, &mut known)
            .map_err(|error| proof_failure(&error))
            .unwrap_err();
        let failure = error
            .get_ref()
            .unwrap()
            .downcast_ref::<Unstopped>()
            .unwrap();
        assert_eq!(failure.uid, unsafe { libc::geteuid() });
        assert!(known.is_empty());
    }

    #[test]
    fn expired_admission_never_launches_command() {
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("not-started");
        let (child, control) = launch(&format!("touch {}", marker.display()), 0);
        let result = receipt(child, control);
        assert!(result.timed_out);
        assert_eq!(result.exit_code, None);
        assert!(!marker.exists());
    }

    #[test]
    fn expired_retained_start_cannot_use_the_remaining_environment_lifetime() {
        let (_peer, mut control) = UnixStream::pair().unwrap();
        control.set_nonblocking(true).unwrap();
        let now = boot_ms().unwrap();
        let request = Request {
            command: String::new(),
            program: Some(vec!["/usr/bin/true".into()]),
            environment: crate::process::Environment::new(),
            start_before_boot_ms: Some(now),
            startup_project: None,
            native_startup_space: None,
            deadline_boot_ms: now + 60_000,
        };
        let result = supervise(&mut control, &request, false, |_, _| unreachable!()).unwrap();
        assert!(result.receipt.timed_out);
        assert!(result.receipt.exit_code.is_none());
    }

    #[test]
    fn retained_provider_deadline_is_enforced_at_exec() {
        let mut command = Command::new("/usr/bin/true");
        require_start_before_exec(
            &mut command,
            Arc::new(AtomicU64::new(boot_ms().unwrap())),
            None,
            None,
            None,
            None,
            None,
        );
        assert_eq!(
            command.spawn().unwrap_err().raw_os_error(),
            Some(libc::ETIMEDOUT)
        );
    }

    #[test]
    fn retained_provider_observes_stop_published_after_the_command_was_prepared() {
        let control = tempfile::tempdir().unwrap();
        let startup = control.path().join("startup");
        fs::write(&startup, []).unwrap();
        let mut command = Command::new("/usr/bin/true");
        require_start_before_exec(
            &mut command,
            Arc::new(AtomicU64::new(boot_ms().unwrap() + 10_000)),
            None,
            None,
            Some(fs::File::open(control.path()).unwrap()),
            None,
            None,
        );
        assert!(command.status().unwrap().success());
        fs::remove_file(startup).unwrap();
        assert_eq!(
            command.spawn().unwrap_err().raw_os_error(),
            Some(libc::ECANCELED)
        );
    }

    #[test]
    fn pre_exec_reports_inconclusive_pool_pressure_separately_from_fork_errors() {
        let pool = tempfile::tempdir().unwrap();
        let (receipt, report) = UnixDatagram::pair().unwrap();
        let mut command = Command::new("/usr/bin/true");
        require_start_before_exec(
            &mut command,
            Arc::new(AtomicU64::new(boot_ms().unwrap() + 10_000)),
            None,
            Some((
                fs::File::open(pool.path()).unwrap(),
                super::super::protocol::NativeStartupSpace {
                    pool_reserve: u64::MAX,
                    ..Default::default()
                },
            )),
            None,
            None,
            Some(report),
        );
        assert_eq!(
            command.spawn().unwrap_err().raw_os_error(),
            Some(libc::EAGAIN)
        );
        let mut stamp = [0; 8];
        receipt.set_nonblocking(true).unwrap();
        assert_eq!(receipt.recv(&mut stamp).unwrap(), stamp.len());
        assert_eq!(u64::from_ne_bytes(stamp), INCONCLUSIVE_STARTUP_PRESSURE);
    }

    #[test]
    fn request_leaves_coalesced_controls_and_eof_for_pre_exec() {
        for suffix in [b"s".as_slice(), GRACEFUL_PROVIDER_STOP, PAUSE_PROVIDER, b""] {
            let (mut sender, mut control) = UnixStream::pair().unwrap();
            let frame: &[u8] = br#"{"program":["/usr/bin/true"],"command":"","deadlineBootMs":1}"#;
            sender.write_all(&[frame, b"\n", suffix].concat()).unwrap();
            if suffix.is_empty() {
                sender.shutdown(std::net::Shutdown::Write).unwrap();
            }

            let request = read_request(&mut control).unwrap();
            let mut command = Command::new(&request.program.unwrap()[0]);
            require_start_before_exec(
                &mut command,
                Arc::new(AtomicU64::new(boot_ms().unwrap() + 10_000)),
                None,
                None,
                None,
                Some(control.as_raw_fd()),
                None,
            );
            assert_eq!(
                command.spawn().unwrap_err().raw_os_error(),
                Some(libc::ECANCELED)
            );
            control.set_nonblocking(true).unwrap();
            let mut byte = [0];
            let count = control.read(&mut byte).unwrap();
            assert_eq!(&byte[..count], suffix);
        }
    }

    #[test]
    fn request_limit_excludes_newline_and_requires_it() {
        for size in [MAX_REQUEST, MAX_REQUEST + 1] {
            let (mut sender, mut control) = UnixStream::pair().unwrap();
            let writer = std::thread::spawn(move || {
                let mut frame = br#"{"command":"true","deadlineBootMs":1}"#.to_vec();
                frame.resize(size, b' ');
                frame.extend_from_slice(b"\np");
                sender.write_all(&frame).unwrap();
            });
            let request = read_request(&mut control);
            writer.join().unwrap();
            if size == MAX_REQUEST {
                assert_eq!(request.unwrap().command, "true");
                let mut byte = [0];
                control.read_exact(&mut byte).unwrap();
                assert_eq!(byte, *b"p");
            } else {
                assert_eq!(request.unwrap_err().to_string(), "Job request is too large");
            }
        }

        let (mut sender, mut control) = UnixStream::pair().unwrap();
        sender.write_all(b"{}").unwrap();
        drop(sender);
        assert_eq!(
            read_request(&mut control).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
    }

    #[test]
    fn final_drain_keeps_tail_beyond_normal_iteration_limit() {
        let (mut sender, receiver) = UnixStream::pair().unwrap();
        let bytes = [vec![b'x'; 150000], b"final-marker".to_vec()].concat();
        assert!(
            unsafe {
                libc::setsockopt(
                    sender.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_SNDBUF,
                    (&1_000_000_i32 as *const i32).cast(),
                    std::mem::size_of::<i32>() as libc::socklen_t,
                )
            } == 0
        );
        sender
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        sender.write_all(&bytes).unwrap();
        nonblocking(receiver.as_raw_fd()).unwrap();
        let mut tail = Tail::default();
        drain_final(receiver.as_raw_fd(), &mut tail).unwrap();
        let output = tail.bytes.into_iter().collect::<Vec<_>>();
        assert!(output.ends_with(b"final-marker"));
        assert_eq!(output.len(), LOG_LIMIT);
    }

    #[test]
    fn failed_job_logs_do_not_report_disk_pressure() {
        let (child, control) = launch("echo ENOSPC; echo 'disk quota exceeded' >&2; exit 1", 5000);
        let result = completion(child, control);
        assert_eq!(result.receipt.exit_code, Some(1));
        assert!(result.receipt.log_tail.contains("ENOSPC"));
        assert!(result.receipt.log_tail.contains("disk quota exceeded"));
        assert_eq!(result.disk_error, Some(false));
    }

    #[test]
    fn truncated_logs_do_not_report_disk_pressure() {
        let (child, control) = launch(
            "printf 'No space left on device\\n'; head -c 32768 /dev/zero | tr '\\000' x; exit 7",
            5000,
        );
        let result = completion(child, control);
        assert!(result.receipt.log_truncated);
        assert!(!result.receipt.log_tail.contains("No space left on device"));
        assert_eq!(result.disk_error, Some(false));
    }

    #[test]
    fn signaled_failure_does_not_infer_disk_pressure_from_output() {
        let (child, control) = launch("printf 'No space left on device\n'; kill -TERM $$", 5000);
        let result = completion(child, control);
        assert_eq!(result.receipt.signal, Some(libc::SIGTERM));
        assert_eq!(result.receipt.exit_code, None);
        assert_eq!(result.disk_error, Some(false));
    }

    #[test]
    fn records_exit_and_bounded_log() {
        let (child, control) = launch(
            "printf first; head -c 32768 /dev/zero | tr '\\000' x; printf last; exit 7",
            5000,
        );
        let result = receipt(child, control);
        assert_eq!(result.exit_code, Some(7));
        assert!(result.log_truncated);
        assert!(result.log_tail.ends_with("last"));
        assert_eq!(result.log_tail.len(), LOG_LIMIT);
        assert!(!result.stopped);
        assert!(!result.timed_out);
    }

    #[test]
    fn truncated_multibyte_process_names_do_not_break_inventory() {
        let directory = tempfile::tempdir().unwrap();
        let executable = directory.path().join("é".repeat(8));
        std::os::unix::fs::symlink("/bin/sleep", &executable).unwrap();
        let (child, control) = launch(&format!("exec '{}' 0.3", executable.display()), 5000);
        assert_eq!(receipt(child, control).exit_code, Some(0));
    }

    #[test]
    fn stops_adopted_session_after_shell_exit() {
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("pid");
        let command = format!(
            "/usr/bin/python3 -IS -c 'import os; os.setsid(); \
             os.execv(\"/bin/sh\", [\"sh\", \"-c\", \"echo $$ > {marker}; exec sleep 30\"])' \
             </dev/null >/dev/null 2>&1 & \
             while [ ! -s {marker} ]; do sleep 0.01; done",
            marker = marker.display(),
        );
        let (child, control) = launch(&command, 5000);
        let result = receipt(child, control);
        assert_eq!(result.exit_code, Some(0));
        let pid: i32 = fs::read_to_string(marker).unwrap().trim().parse().unwrap();
        assert_eq!(unsafe { libc::kill(pid, 0) }, -1);
        assert_eq!(io::Error::last_os_error().raw_os_error(), Some(libc::ESRCH));
        assert!(result.elapsed_ms < 4000);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reaps_child_that_exits_after_signal_is_denied() {
        assert_denied_child_exit(libc::SIGTERM);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn reaps_child_that_exits_during_denied_forced_signal() {
        assert_denied_child_exit(libc::SIGKILL);
    }

    #[cfg(target_os = "linux")]
    fn assert_denied_child_exit(release_signal: i32) {
        let directory = tempfile::tempdir().unwrap();
        let release = directory.path().join("release");
        let command = "(i=0; while [ ! -f \"$CAIRN_TEST_RELEASE_JOB_CHILD\" ] && [ \"$i\" -lt 250 ]; \
                       do sleep 0.02; i=$((i+1)); done) & exit 0";
        let environment = [
            (
                "CAIRN_TEST_RELEASE_JOB_CHILD".into(),
                release.to_string_lossy().into_owned(),
            ),
            (
                "CAIRN_TEST_RELEASE_JOB_SIGNAL".into(),
                release_signal.to_string(),
            ),
        ]
        .into();
        let (child, control) =
            launch_with_helper("helper_with_denied_signals", command, 8000, environment);
        let result = receipt(child, control);
        assert_eq!(result.exit_code, Some(0));
        assert!(!result.stopped);
        assert!(!result.timed_out);
    }

    #[test]
    fn deadline_stops_a_job_ignoring_term_after_closing_both_pipes() {
        let (child, control) = launch_with_helper(
            "helper_ignoring_term",
            "exec >&- 2>&-; while :; do sleep 1; done",
            100,
            HashMap::new(),
        );
        let result = receipt(child, control);
        assert!(result.timed_out);
        assert_eq!(result.signal, Some(libc::SIGKILL));
        assert!(result.elapsed_ms >= 2000 && result.elapsed_ms < 5000);
        assert!(result.log_tail.is_empty());
        assert!(!result.log_truncated);
    }

    #[test]
    fn verbose_job_retains_the_exact_tail_after_one_pipe_closes() {
        let (child, control) = launch(
            "exec >&-; head -c 33554432 /dev/zero >&2; printf final >&2",
            5000,
        );
        let result = receipt(child, control);
        assert_eq!(result.exit_code, Some(0));
        assert!(result.log_truncated);
        assert_eq!(result.log_tail, "\0".repeat(LOG_LIMIT - 5) + "final");
    }

    #[test]
    fn immediate_stop_reaps_nested_children_within_registry_close_budget() {
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("ready");
        // Without cgroup.kill each generation becomes ours only after its
        // parent dies. A 20 ms delay per generation would exhaust the two
        // seconds left in Registry::close after TERM grace.
        let command = r#"exec /usr/bin/python3 -IS -c '
import os, signal, time
signal.signal(signal.SIGTERM, signal.SIG_IGN)
for _ in range(108):
    if os.fork():
        time.sleep(9)
        os._exit(0)
open(os.environ["READY"], "w").close()
time.sleep(9)
'"#;
        let (child, control) = launch_with_helper(
            "pidfd_helper",
            command,
            14_000,
            [("READY".into(), marker.to_string_lossy().into_owned())].into(),
        );
        let start = Instant::now();
        while !marker.exists() && start.elapsed() < Duration::from_secs(4) {
            std::thread::sleep(Duration::from_millis(10));
        }

        let stop = Instant::now();
        control.shutdown(std::net::Shutdown::Write).unwrap();
        let result = receipt(child, control);
        assert!(marker.exists());
        assert!(result.stopped);
        assert_eq!(result.signal, Some(libc::SIGKILL));
        assert!(stop.elapsed() < Duration::from_secs(4));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn job_can_reopen_a_pipe_after_eof() {
        let (child, control) = launch(
            "exec 3</proc/self/fd/1; exec >&-; sleep 0.15; \
             exec >/proc/self/fd/3; head -c 2097152 /dev/zero; printf reopened",
            5000,
        );
        let result = receipt(child, control);
        assert_eq!(result.exit_code, Some(0));
        assert!(result.log_truncated);
        assert!(result.log_tail.ends_with("reopened"));
    }

    #[test]
    fn control_cancellation_preempts_continuous_output() {
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("running");
        let (child, control) = launch(
            &format!(
                "head -c 131072 /dev/zero; touch '{}'; exec yes",
                marker.display()
            ),
            5000,
        );
        let start = Instant::now();
        while !marker.exists() && start.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(10));
        }
        control.shutdown(std::net::Shutdown::Write).unwrap();
        let result = receipt(child, control);
        assert!(marker.exists());
        assert!(result.stopped);
        assert!(!result.timed_out);
        assert!(result.elapsed_ms < 4000);
        assert!(result.log_truncated);
        assert_eq!(result.log_tail.len(), LOG_LIMIT);
    }
}
