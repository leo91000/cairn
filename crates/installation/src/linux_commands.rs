//! Commands of the Linux controllers, VMs and managed Docker.
use super::{Error, Path, Result, Value, arg};
use tokio_util::sync::CancellationToken;

/// The supervisor passes its control socket as file descriptor 3.
pub fn has_control_socket() -> bool {
    let mut kind = 0_i32;
    let mut size = std::mem::size_of::<i32>() as libc::socklen_t;
    let status = unsafe {
        libc::getsockopt(
            3,
            libc::SOL_SOCKET,
            libc::SO_TYPE,
            (&raw mut kind).cast(),
            &raw mut size,
        )
    };
    status == 0 && kind == libc::SOCK_STREAM
}

/// Commands that must run before any thread exists. `None` continues startup.
pub fn before_runtime(args: &[String]) -> Option<std::result::Result<(), String>> {
    let done = match args.first()?.as_str() {
        "background-job-helper" => cairn_installation::background_jobs::helper()
            .map_err(|error| format!("Job supervision failed: {error}")),
        // Namespace changes must precede TLS/runtime/helper threads.
        "native-administrator-daemon" => {
            cairn_installation::native::docker::administrator::daemon(&args[1..])
                .map_err(|error| error.message)
        }
        // Both continue with the runtime once their own checks have passed.
        "native-enclave" => {
            return cairn_installation::native::docker::harden_enclave()
                .err()
                .map(|error| Err(format!("Could not harden the native enclave: {error}")));
        }
        "supervise" if !has_control_socket() => {
            Err("Missing supervisor control socket.".to_owned())
        }
        _ => return None,
    };
    Some(done)
}

/// Runs a command that only exists on Linux. `None` leaves it to the caller.
pub async fn run(args: &[String], stop: CancellationToken) -> Option<Result<i32>> {
    let mode = args.first()?.as_str();
    let known = [
        "guest",
        "native-enclave",
        "native-administrator-docker",
        "native-administrator-docker-ready",
        "native-docker-stop",
        "native-docker",
        "native-docker-reset",
        "native-pool-migrate",
        "native-watchdog",
        "runner-broker",
    ];
    if !known.contains(&mode) {
        return None;
    }
    Some(command(mode, args, stop).await)
}

async fn command(mode: &str, args: &[String], stop: CancellationToken) -> Result<i32> {
    use cairn_installation::native::{self, docker};

    match mode {
        "guest" => cairn_installation::microvm::guest::serve(stop).await?,
        "native-enclave" => return docker::enclave(stop).await,
        "native-administrator-docker" => docker::administrator::ensure(stop).await?,
        "native-administrator-docker-ready" => {
            println!("{}", docker::administrator::ready().await?);
        }
        "native-docker-stop" => {
            if let Err(error) = docker::stop_current().await {
                tracing::warn!(%error, "Docker graceful shutdown incomplete; systemd must fence the workload");
            }
        }
        "native-docker" => docker::ensure().await?,
        "native-docker-reset" => docker::reset().await?,
        "native-pool-migrate" => native::pool_migration(&args[1..]).await?,
        "native-watchdog" => {
            native::watchdog(
                Path::new(arg(args, 1, "Missing native lease file.")?),
                arg(args, 2, "Missing native attempt.")?,
                stop,
            )
            .await?;
        }
        _ => cairn_installation::runner::serve(stop).await?,
    }
    Ok(0)
}

/// The private channel and the plan that the controller mounted for this
/// environment.
pub async fn connect_environment() -> Result<(tokio::net::UnixStream, Value)> {
    use std::os::fd::FromRawFd;
    // FD 3 is supplied by the guest supervisor. Native execution connects to
    // its root-owned socket before any provider or workload job can start.
    let stream =
        if std::env::var("CAIRN_ENVIRONMENT_FD").as_deref() == Ok("3") && has_control_socket() {
            let stream = unsafe { std::os::unix::net::UnixStream::from_raw_fd(3) };
            stream.set_nonblocking(true)?;
            if unsafe { libc::fcntl(3, libc::F_SETFD, libc::FD_CLOEXEC) } != 0 {
                return Err(Error::internal(std::io::Error::last_os_error()));
            }
            tokio::net::UnixStream::from_std(stream)?
        } else {
            tokio::net::UnixStream::connect(
                cairn_installation::guest::environment().join("control.sock"),
            )
            .await?
        };
    #[cfg(target_os = "linux")]
    if unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0, 0, 0, 0) } != 0 {
        return Err(Error::internal(std::io::Error::last_os_error()));
    }
    let plan = serde_json::from_slice(&tokio::fs::read(cairn_installation::guest::plan()).await?)?;
    Ok((stream, plan))
}
