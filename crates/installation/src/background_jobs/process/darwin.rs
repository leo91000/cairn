//! Descendant tracking for macOS, which has neither child subreapers nor pidfds.
//! The kernel records who forked each process, even after that process exits.
use super::{
    FORCE_BUDGET, GRACEFUL_PROVIDER_STOP, KILLED_EXIT_BUDGET, MAX_PROCESSES, PAUSE_PROVIDER,
    PAUSE_WRAPPER_GRACE, PROVIDER_STOP_GRACE, ProcessReceipt, Receipt, Request, TERMINATION_GRACE,
    Tail, Unstopped, boot_ms, drain, drain_final, poll_input, proof_failure,
};
use crate::host::{self, Process};
use std::{
    collections::{HashMap, HashSet},
    io::{self, Read},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const WAKE: Duration = Duration::from_millis(20);
/// A full inventory reads two records for every process on the Mac.
const INVENTORY: Duration = Duration::from_millis(100);
/// Consecutive inventories without a member that prove the end of a group. A member can
/// fork and exit while one inventory runs, which then sees neither process.
const EMPTY_INVENTORIES: u8 = 3;

/// Every process that this job ever started. Darwin does not reuse the identifiers
/// in `lineage` before the next boot, but it reuses the number of an empty group.
struct Family {
    lineage: HashSet<u64>,
    /// Each group, with its number of consecutive empty inventories.
    groups: HashMap<u32, u8>,
    /// The root's number cannot be reused until the root is collected.
    uncollected_root: Option<u32>,
}

impl Family {
    fn new(root: u32) -> Self {
        Self {
            lineage: host::process(root as i32)
                .map(|process| process.unique)
                .into_iter()
                .collect(),
            groups: HashMap::from([(root, 0)]),
            uncollected_root: Some(root),
        }
    }

    fn descends(&self, process: &Process) -> bool {
        self.lineage.contains(&process.unique) || self.lineage.contains(&process.parent_unique)
    }

    /// Forgets the groups that ended. Darwin gives a number to a new process only
    /// once no group uses it, so an unrelated process with that number proves the end.
    /// A group that stays empty ended too.
    fn forget_ended_groups(&mut self, processes: &[Process]) {
        let mut groups = std::mem::take(&mut self.groups);
        groups.retain(|group, empty| {
            if self.uncollected_root == Some(*group) {
                return true;
            }
            if processes
                .iter()
                .any(|process| process.pid as u32 == *group && !self.descends(process))
            {
                return false;
            }

            if processes.iter().any(|process| process.group == *group) {
                *empty = 0;
            } else {
                *empty += 1;
            }
            *empty < EMPTY_INVENTORIES
        });
        self.groups = groups;
    }

    fn owns(&self, process: &Process) -> bool {
        self.descends(process) || self.groups.contains_key(&process.group)
    }

    /// The living members. Repeats until a pass finds no new relative, because
    /// process numbers do not follow the order of birth.
    fn inventory(&mut self) -> io::Result<Vec<Process>> {
        let processes = host::processes()?
            .into_iter()
            .filter_map(host::process)
            .collect::<Vec<_>>();
        self.forget_ended_groups(&processes);
        loop {
            let known = self.lineage.len();
            for process in &processes {
                if self.owns(process) && self.lineage.insert(process.unique) {
                    // A member that leads a group brings its whole group along.
                    if process.group == process.pid as u32 {
                        self.groups.insert(process.group, 0);
                    }
                }
            }
            if self.lineage.len() > known {
                continue;
            }

            let members = processes
                .into_iter()
                .filter(|process| self.owns(process))
                .collect::<Vec<_>>();
            if members.len() > MAX_PROCESSES {
                return Err(io::Error::other("Job process inventory exceeded its limit"));
            }
            return Ok(members);
        }
    }
}

/// Whether the signal was accepted. The number must still name the same process.
fn signal(process: &Process, signal: i32) -> io::Result<()> {
    if host::process(process.pid).is_none_or(|now| now.unique != process.unique) {
        return Ok(());
    }
    if unsafe { libc::kill(process.pid, signal) } == 0 {
        return Ok(());
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        return Ok(());
    }
    Err(error)
}

fn privileged_kill(processes: &[Process]) -> io::Result<()> {
    let mut child = Command::new("/usr/bin/sudo")
        .args(["-n", "--", "/bin/kill", "-KILL"])
        .args(processes.iter().map(|process| process.pid.to_string()))
        .env_clear()
        .current_dir("/")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let since = Instant::now();
    while since.elapsed() < FORCE_BUDGET {
        if child.try_wait()?.is_some() {
            // The next inventory settles which processes are gone.
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    child.kill()?;
    child.wait()?;
    Err(io::ErrorKind::TimedOut.into())
}

fn reap(root: u32) -> io::Result<Option<i32>> {
    let mut status = 0;
    loop {
        let pid = unsafe { libc::waitpid(root as i32, &raw mut status, libc::WNOHANG) };
        if pid > 0 {
            return Ok(Some(status));
        }
        if pid == 0 {
            return Ok(None);
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

fn exited(root: u32) -> bool {
    let mut status: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let result = unsafe {
        libc::waitid(
            libc::P_PID,
            root,
            &raw mut status,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    result == 0 && status.si_pid != 0
}

pub(super) fn watch(
    control: &mut UnixStream,
    request: &Request,
    root: u32,
    output: &[OwnedFd],
    start: Instant,
    allow_sudo: bool,
) -> io::Result<ProcessReceipt> {
    let provider = request.program.is_some();
    let mut family = Family::new(root);
    let mut members = Vec::new();
    let mut inspected: Option<Instant> = None;
    let mut tail = Tail::default();
    let mut root_status = None;
    let mut stopped = false;
    let mut timed_out = false;
    let mut wrapper_grace = None;
    let mut wrapper_signalled = false;
    let mut terminating: Option<Instant> = None;
    let mut force_started: Option<Instant> = None;
    let mut empty = 0;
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

        // Find the children of an exited root before collecting it. Its number
        // cannot be reused until then.
        let root_exited = root_status.is_none() && exited(root);
        let ending = stopped || timed_out || root_exited || root_status.is_some();
        if ending || inspected.is_none_or(|at| at.elapsed() >= INVENTORY) {
            members = family.inventory().map_err(|error| proof_failure(&error))?;
            inspected = Some(Instant::now());
        }
        if root_exited {
            root_status = reap(root).map_err(|error| proof_failure(&error))?;
            if root_status.is_some() {
                family.uncollected_root = None;
            }
        }

        if members.is_empty() && root_status.is_some() {
            // A process can fork and exit while one inventory runs. Its child
            // then appears in the next one.
            empty += 1;
        } else {
            empty = 0;
        }
        if let Some(status) = root_status
            && empty >= 2
        {
            for stream in output {
                drain_final(stream.as_raw_fd(), &mut tail)?;
            }
            return Ok(ProcessReceipt {
                receipt: Receipt {
                    exit_code: libc::WIFEXITED(status).then(|| libc::WEXITSTATUS(status)),
                    signal: libc::WIFSIGNALED(status).then(|| libc::WTERMSIG(status)),
                    elapsed_ms: start.elapsed().as_millis().min(u64::MAX as u128) as u64,
                    stopped,
                    timed_out,
                    log_tail: String::from_utf8_lossy(&tail.bytes.into_iter().collect::<Vec<_>>())
                        .into_owned(),
                    log_truncated: tail.truncated,
                },
                disk_error: Some(false),
            });
        }
        if empty > 0 {
            continue;
        }

        if ending {
            let elapsed = terminating.get_or_insert_with(Instant::now).elapsed();
            // Give the wrapper time to cancel the native protocol before
            // signalling its descendants. An expired deadline bypasses this.
            let wrapper_only = !timed_out
                && root_status.is_none()
                && wrapper_grace.is_some_and(|grace| elapsed < grace);
            let within_grace = wrapper_only || elapsed < TERMINATION_GRACE;
            let number = if within_grace {
                libc::SIGTERM
            } else {
                libc::SIGKILL
            };

            let mut denied = Vec::new();
            for process in &members {
                if wrapper_only {
                    if process.pid as u32 != root || wrapper_signalled {
                        continue;
                    }
                    wrapper_signalled = true;
                }
                if signal(process, number).is_err() && !within_grace {
                    denied.push(*process);
                }
            }
            if !denied.is_empty() && (!allow_sudo || privileged_kill(&denied).is_err()) {
                return Err(unstopped(&denied[0]));
            }
            if !within_grace {
                let since = force_started.get_or_insert_with(Instant::now);
                if since.elapsed() >= KILLED_EXIT_BUDGET {
                    return Err(members.first().map_or_else(
                        || io::Error::other("Job termination is not confirmed"),
                        unstopped,
                    ));
                }
            }
        }

        wait(control, stopped, output, &mut tail)?;
    }
}

fn unstopped(process: &Process) -> io::Error {
    io::Error::other(Unstopped { uid: process.uid })
}

/// Forward output until the next pass, or until a control message arrives.
fn wait(
    control: &UnixStream,
    stopped: bool,
    output: &[OwnedFd],
    tail: &mut Tail,
) -> io::Result<()> {
    // A latched stop leaves the control socket readable forever.
    let mut descriptors = vec![poll_input(if stopped { -1 } else { control.as_raw_fd() })];
    descriptors.extend(output.iter().map(|stream| poll_input(stream.as_raw_fd())));
    let next = Instant::now() + WAKE;
    loop {
        let remaining = next.saturating_duration_since(Instant::now());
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
        for pipe in &mut descriptors[1..] {
            if pipe.revents != 0 {
                drain(pipe, tail)?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn process(pid: i32, unique: u64, parent_unique: u64, group: u32) -> Process {
        Process {
            pid,
            parent: 1,
            unique,
            parent_unique,
            group,
            uid: 501,
            stopped: false,
        }
    }

    #[test]
    fn a_reused_group_number_does_not_join_the_job() {
        let mut family = Family {
            lineage: HashSet::from([10, 11]),
            groups: HashMap::from([(100, 0), (200, 0), (300, 0)]),
            uncollected_root: Some(100),
        };

        family.forget_ended_groups(&[
            // Its leader exited, but the group never became empty.
            process(201, 21, 20, 200),
            // Another application received this number.
            process(300, 30, 1, 300),
            process(301, 31, 30, 300),
        ]);
        assert_eq!(family.groups, HashMap::from([(100, 0), (200, 0)]));
        assert!(family.owns(&process(201, 21, 20, 200)));
        assert!(!family.owns(&process(301, 31, 30, 300)));
    }

    #[test]
    fn a_group_ends_after_several_empty_inventories() {
        let mut family = Family {
            lineage: HashSet::from([10]),
            groups: HashMap::from([(100, 0), (200, 0)]),
            uncollected_root: Some(100),
        };

        // Its member forked and exited during one inventory. The child comes next.
        family.forget_ended_groups(&[]);
        let child = process(202, 22, 21, 200);
        assert!(family.owns(&child));
        family.forget_ended_groups(&[child]);

        for _ in 1..EMPTY_INVENTORIES {
            family.forget_ended_groups(&[]);
            assert!(family.owns(&child));
        }
        family.forget_ended_groups(&[]);
        assert_eq!(family.groups, HashMap::from([(100, 0)]));
    }
}
