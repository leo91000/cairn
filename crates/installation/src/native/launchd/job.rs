//! A launchd job has no terminal or parent of ours. The submitting process hands
//! it its output streams over a private socket and waits there for its exit code.
use super::{MEMBERSHIP, Membership, SOCKET, domains};
use crate::host;
use std::{
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::net::{UnixListener, UnixStream},
    },
    path::Path,
    process::{Command, Stdio},
    sync::atomic::{AtomicI32, Ordering},
    time::{Duration, Instant},
};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// The code of a workload that ended without reporting one.
const TERMINATED: i32 = 143;

/// Loads a job in the owner's signed-in session, or in the background domain when
/// nobody is signed in.
pub(super) fn bootstrap(plist: &Path) -> io::Result<()> {
    let mut failures = Vec::new();
    for domain in domains() {
        let result = Command::new("/bin/launchctl")
            .args(["bootstrap", &domain])
            .arg(plist)
            .env_clear()
            .stdin(Stdio::null())
            .output()?;
        if result.status.success() {
            return Ok(());
        }
        failures.push(format!(
            "{domain}: {}",
            String::from_utf8_lossy(&result.stderr).trim()
        ));
    }
    Err(io::Error::other(failures.join("; ")))
}

const STREAMS: usize = 2;
const PAYLOAD: u32 = (STREAMS * size_of::<RawFd>()) as u32;

/// Word-aligned storage for one control message with both streams.
fn control_buffer() -> Vec<usize> {
    let space = unsafe { libc::CMSG_SPACE(PAYLOAD) } as usize;
    vec![0; space.div_ceil(size_of::<usize>())]
}

fn message(byte: &mut libc::iovec, control: &mut [usize]) -> libc::msghdr {
    let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
    message.msg_iov = byte;
    message.msg_iovlen = 1;
    message.msg_control = control.as_mut_ptr().cast();
    message.msg_controllen = unsafe { libc::CMSG_SPACE(PAYLOAD) };
    message
}

fn send_streams(socket: &UnixStream, streams: [RawFd; STREAMS]) -> io::Result<()> {
    let mut payload = 0u8;
    let mut byte = libc::iovec {
        iov_base: (&raw mut payload).cast(),
        iov_len: 1,
    };
    let mut control = control_buffer();
    let message = message(&mut byte, &mut control);
    let sent = unsafe {
        let header = libc::CMSG_FIRSTHDR(&message);
        (*header).cmsg_level = libc::SOL_SOCKET;
        (*header).cmsg_type = libc::SCM_RIGHTS;
        (*header).cmsg_len = libc::CMSG_LEN(PAYLOAD);
        libc::CMSG_DATA(header)
            .cast::<[RawFd; STREAMS]>()
            .write_unaligned(streams);
        libc::sendmsg(socket.as_raw_fd(), &message, 0)
    };
    if sent != 1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn receive_streams(socket: &UnixStream) -> io::Result<[OwnedFd; STREAMS]> {
    let mut payload = 0u8;
    let mut byte = libc::iovec {
        iov_base: (&raw mut payload).cast(),
        iov_len: 1,
    };
    let mut control = control_buffer();
    let mut message = message(&mut byte, &mut control);
    if unsafe { libc::recvmsg(socket.as_raw_fd(), &raw mut message, 0) } != 1 {
        return Err(io::Error::other("The native launcher closed its socket"));
    }
    let header = unsafe { libc::CMSG_FIRSTHDR(&message) };
    let valid = !header.is_null()
        && unsafe {
            (*header).cmsg_level == libc::SOL_SOCKET
                && (*header).cmsg_type == libc::SCM_RIGHTS
                && (*header).cmsg_len == libc::CMSG_LEN(PAYLOAD)
        };
    if !valid || message.msg_flags & libc::MSG_CTRUNC != 0 {
        return Err(io::Error::other("The native launcher sent no streams"));
    }
    let streams = unsafe {
        libc::CMSG_DATA(header)
            .cast::<[RawFd; STREAMS]>()
            .read_unaligned()
    };
    Ok(streams.map(|stream| unsafe { OwnedFd::from_raw_fd(stream) }))
}

fn accept(listener: &UnixListener) -> io::Result<UnixStream> {
    listener.set_nonblocking(true)?;
    let deadline = Instant::now() + CONNECT_TIMEOUT;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false)?;
                return Ok(stream);
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                if Instant::now() >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "launchd did not start the native workload",
                    ));
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(error) => return Err(error),
        }
    }
}

/// `cairn native-launch PLIST SOCKET`: submit a job and stand in for it.
pub fn launch_job(args: &[String]) -> io::Result<i32> {
    let [plist, socket] = args else {
        return Err(io::Error::other("Missing native job definition"));
    };
    match std::fs::remove_file(socket) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    // The job directory is private, so only this account can connect.
    let listener = UnixListener::bind(socket)?;
    bootstrap(Path::new(plist))?;

    let mut stream = accept(&listener)?;
    send_streams(&stream, [1, 2])?;
    let mut code = [0; 4];
    match stream.read_exact(&mut code) {
        Ok(()) => Ok(i32::from_ne_bytes(code)),
        // Fenced jobs are killed before they can answer.
        Err(_) => Ok(TERMINATED),
    }
}

static WORKLOAD: AtomicI32 = AtomicI32::new(0);

extern "C" fn forward(signal: libc::c_int) {
    let pid = WORKLOAD.load(Ordering::Relaxed);
    if pid > 0 {
        unsafe { libc::kill(pid, signal) };
    }
}

fn record_membership(directory: &Path) -> io::Result<()> {
    let record = Membership {
        boot: host::boot_id()?,
        coalition: host::coalition(std::process::id() as i32)
            .ok_or_else(|| io::Error::other("launchd gave this job no coalition"))?,
    };
    let mut file = tempfile::NamedTempFile::new_in(directory)?;
    file.write_all(&serde_json::to_vec(&record)?)?;
    file.as_file().sync_all()?;
    file.persist(directory.join(MEMBERSHIP))?;
    std::fs::File::open(directory)?.sync_all()
}

/// `cairn native-attach DIRECTORY`: the first process of an attempt's job.
pub fn attach_job(args: &[String]) -> io::Result<i32> {
    let [directory] = args else {
        return Err(io::Error::other("Missing native job directory"));
    };
    let directory = Path::new(directory);
    let mut stream = UnixStream::connect(directory.join(SOCKET))?;
    let streams = receive_streams(&stream)?;
    for (stream, target) in streams.iter().zip([1, 2]) {
        if unsafe { libc::dup2(stream.as_raw_fd(), target) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    drop(streams);

    // Every later process inherits the coalition. Record it before the first one.
    record_membership(directory)?;
    let handler = forward as extern "C" fn(libc::c_int);
    unsafe { libc::signal(libc::SIGTERM, handler as libc::sighandler_t) };
    let mut workload = Command::new(std::env::current_exe()?);
    workload
        .arg("environment-entry")
        .stdin(Stdio::null())
        // launchd adds these for its own jobs, or for the owner's session.
        .env_remove("XPC_SERVICE_NAME")
        .env_remove("XPC_FLAGS")
        .env_remove("SSH_AUTH_SOCK");
    let mut workload = workload.spawn()?;
    WORKLOAD.store(workload.id() as i32, Ordering::Relaxed);

    let status = workload.wait()?;
    WORKLOAD.store(0, Ordering::Relaxed);
    let code = status.code().unwrap_or(TERMINATED);
    stream.write_all(&code.to_ne_bytes())?;
    Ok(code)
}
