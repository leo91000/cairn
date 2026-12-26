//! Optional cgroup v2 containment inside the existing VM / systemd boundary.
#[cfg(not(target_os = "linux"))]
use crate::linux_abi as libc;
use std::{
    fs::{self, File},
    io::{self, Write},
    os::{
        fd::AsRawFd,
        unix::{fs::FileExt, process::CommandExt},
    },
    path::{Component, Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

const LEAF_PREFIX: &str = "cairn-";

pub(crate) fn is_command_leaf(name: &str) -> bool {
    name.strip_prefix(LEAF_PREFIX).is_some_and(|id| {
        uuid::Uuid::parse_str(id)
            .is_ok_and(|uuid| uuid.get_version_num() == 4 && uuid.to_string() == id)
    })
}

pub(crate) struct Directory(PathBuf);

impl Directory {
    fn create() -> io::Result<Self> {
        let membership = fs::read_to_string("/proc/self/cgroup")?;
        let relative = membership
            .lines()
            .find_map(|line| line.strip_prefix("0::/"))
            .ok_or_else(|| io::Error::other("Missing unified cgroup"))?;
        let relative = Path::new(relative);
        if !relative
            .components()
            .all(|component| matches!(component, Component::Normal(_)))
        {
            return Err(io::Error::other("Cgroup is outside the visible hierarchy"));
        }

        let parent = Path::new("/sys/fs/cgroup").join(relative);
        let mut stat = std::mem::MaybeUninit::uninit();
        let directory = File::open(&parent)?;
        if unsafe { libc::fstatfs(directory.as_raw_fd(), stat.as_mut_ptr()) } != 0
            || unsafe { stat.assume_init() }.f_type != libc::CGROUP2_SUPER_MAGIC
        {
            return Err(io::Error::other("Missing cgroup v2 mount"));
        }

        let path = parent.join(format!("{LEAF_PREFIX}{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }

    fn attach(&self, command: &mut Command) -> io::Result<()> {
        let procs = File::options()
            .write(true)
            .open(self.0.join("cgroup.procs"))?;
        // Only the forked child moves. No workload code can run before this
        // write, and the helper and all sibling commands remain outside.
        unsafe {
            command.pre_exec(move || {
                // Some delegated mounts allow creation but deny migration.
                // The independent subreaper / pidfd path remains mandatory.
                libc::write(procs.as_raw_fd(), b"0".as_ptr().cast(), 1);
                Ok(())
            });
        }
        Ok(())
    }
}

impl Drop for Directory {
    fn drop(&mut self) {
        let _ = fs::remove_dir(&self.0);
    }
}

/// Guest PID 1 mounts cgroup2 as root. Delegate only a new subtree to the
/// environment UID, leaving the guest bridge and managed Docker outside it.
pub(crate) fn delegate_guest(command: &mut Command, uid: u32) -> io::Result<Directory> {
    let directory = Directory::create()?;
    std::os::unix::fs::chown(directory.0.join("cgroup.procs"), Some(uid), None)?;
    std::os::unix::fs::chown(&directory.0, Some(uid), None)?;
    directory.attach(command)?;
    Ok(directory)
}

pub(super) struct CommandGroup {
    _directory: Directory,
    kill: File,
    events: File,
}

impl CommandGroup {
    pub(super) fn attach(command: &mut Command) -> io::Result<Self> {
        let directory = Directory::create()?;
        // Pin the exact kernel object before launching the command. Never
        // resolve a workload-controlled path to select a group at shutdown.
        let kill = File::options()
            .write(true)
            .open(directory.0.join("cgroup.kill"))?;
        let events = File::open(directory.0.join("cgroup.events"))?;
        directory.attach(command)?;
        Ok(Self {
            _directory: directory,
            kill,
            events,
        })
    }

    pub(super) fn confirm_empty(&self) -> io::Result<()> {
        wait_for_empty(|| {
            let mut bytes = [0; 256];
            let count = self.events.read_at(&mut bytes, 0)?;
            match bytes[..count]
                .split(|byte| *byte == b'\n')
                .find_map(|line| line.strip_prefix(b"populated "))
            {
                Some(b"0") => Ok(true),
                Some(b"1") => Ok(false),
                _ => Err(io::Error::other("Missing cgroup population state")),
            }
        })
    }

    pub(super) fn kill(&mut self) -> io::Result<()> {
        self.kill.write_all(b"1")
    }
}

// The kernel can publish a waitable exit just before it updates cgroup.events.
// Leave room inside the four-second drain for the helper's final receipt.
fn wait_for_empty(mut empty: impl FnMut() -> io::Result<bool>) -> io::Result<()> {
    let start = Instant::now();
    while !empty()? {
        if start.elapsed() >= Duration::from_millis(250) {
            return Err(io::Error::from(io::ErrorKind::TimedOut));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reaping_still_requires_positive_evidence_of_an_empty_group() {
        let mut samples = [false, true].into_iter();
        wait_for_empty(|| Ok(samples.next().unwrap())).unwrap();
        assert_eq!(samples.len(), 0);

        let error = wait_for_empty(|| Ok(false)).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
        let error =
            wait_for_empty(|| Err(io::Error::from(io::ErrorKind::PermissionDenied))).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
    }
}
