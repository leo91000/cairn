//! Process trees started by the coding-engine adapters.
use super::job::Job;
use std::{
    collections::HashMap,
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::{LazyLock, Mutex},
    time::Duration,
};
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::System::{
    Console::{CTRL_BREAK_EVENT, GenerateConsoleCtrlEvent},
    Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    },
    Threading::{
        CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW, CREATE_SUSPENDED, OpenThread, ResumeThread,
        THREAD_SUSPEND_RESUME,
    },
};

/// Jobs of running engines by process ID. The attempt's own job contains them
/// too, so an engine that is never stopped here still ends with its attempt.
static OWNED: LazyLock<Mutex<HashMap<u32, Job>>> = LazyLock::new(Mutex::default);

/// Starts the command suspended, as the leader of a console group. It runs only
/// once [`own`] or [`contain`] has put it in a job, so no descendant can escape.
pub(crate) fn group(command: &mut tokio::process::Command) {
    command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_SUSPENDED);
}

/// Starts a process inside `job` with a console of its own that has no window.
/// Its descendants share that console, so a stop request can reach their groups.
pub(crate) fn spawn_in(
    command: &mut tokio::process::Command,
    job: &Job,
) -> io::Result<tokio::process::Child> {
    command.creation_flags(CREATE_NEW_PROCESS_GROUP | CREATE_SUSPENDED | CREATE_NO_WINDOW);
    let mut child = command.spawn()?;
    if let Err(error) = admit(&child, job) {
        // It is still suspended and has not run any of its code.
        let _ = child.start_kill();
        return Err(error);
    }
    Ok(child)
}

/// Puts a suspended child in a new job and starts it.
pub(crate) fn contain(child: &tokio::process::Child) -> io::Result<Job> {
    let job = Job::new(None)?;
    admit(child, &job)?;
    Ok(job)
}

fn admit(child: &tokio::process::Child, job: &Job) -> io::Result<()> {
    let (Some(pid), Some(handle)) = (child.id(), child.raw_handle()) else {
        return Err(io::Error::other("The process has no identity"));
    };
    // SAFETY: the child keeps its handle open for the duration of the call.
    let process = unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(handle) };
    job.assign(&process)?;
    resume(pid)
}

/// The standard library does not return the thread handle of a suspended child.
/// A process that never ran has exactly one thread.
fn resume(pid: u32) -> io::Result<()> {
    // SAFETY: the call has no preconditions and its result is checked.
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) };
    if snapshot == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: this call transferred ownership of a valid handle.
    let snapshot = unsafe { OwnedHandle::from_raw_handle(snapshot) };
    let mut entry: THREADENTRY32 = unsafe { std::mem::zeroed() };
    entry.dwSize = size_of::<THREADENTRY32>() as u32;
    // SAFETY: the entry has the size it declares, here and below.
    let mut found = unsafe { Thread32First(snapshot.as_raw_handle(), &raw mut entry) };
    while found != 0 {
        if entry.th32OwnerProcessID == pid {
            // SAFETY: opens the thread by its identity; the result is checked.
            let thread = unsafe { OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID) };
            if thread.is_null() {
                return Err(io::Error::last_os_error());
            }
            // SAFETY: this call transferred ownership of a valid handle.
            let thread = unsafe { OwnedHandle::from_raw_handle(thread) };
            // SAFETY: the thread handle is open with the required access.
            if unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
                return Err(io::Error::last_os_error());
            }
            return Ok(());
        }
        found = unsafe { Thread32Next(snapshot.as_raw_handle(), &raw mut entry) };
    }
    Err(io::Error::other("The suspended process has no thread"))
}

/// Takes ownership of a child that [`group`] prepared, and its descendants.
pub(crate) fn own(child: &tokio::process::Child) -> io::Result<()> {
    let job = contain(child)?;
    if let Some(pid) = child.id() {
        OWNED.lock().unwrap().insert(pid, job);
    }
    Ok(())
}

/// A single process has no stop request on Windows. The caller kills it when
/// its grace period ends.
pub(crate) fn interrupt(_pid: u32) {}

/// Asks a console group to stop. Engines without a console ignore it, and the
/// caller then kills the group once its grace period ends.
pub(crate) fn interrupt_group(pid: u32) {
    // SAFETY: the call only names a process group.
    unsafe { GenerateConsoleCtrlEvent(CTRL_BREAK_EVENT, pid) };
}

pub(crate) fn kill_group(pid: u32) {
    let job = OWNED.lock().unwrap().remove(&pid);
    if let Some(job) = job
        && let Err(error) = job.terminate(1, Duration::from_secs(2))
    {
        tracing::warn!(pid, %error, "Process tree termination is unconfirmed");
    }
}
