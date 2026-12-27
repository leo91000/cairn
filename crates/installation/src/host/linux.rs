use crate::error::{Error, Result};

pub(crate) fn boot_id() -> std::io::Result<String> {
    Ok(std::fs::read_to_string("/proc/sys/kernel/random/boot_id")?
        .trim()
        .to_owned())
}

/// Kernel start time of a process that has not exited.
pub(crate) async fn process_start(pid: u32) -> Result<Option<String>> {
    let stat = match tokio::fs::read_to_string(format!("/proc/{pid}/stat")).await {
        Ok(stat) => stat,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let fields = stat
        .rsplit_once(") ")
        .map(|(_, fields)| fields.split(' ').collect::<Vec<_>>())
        .ok_or_else(|| Error::internal("Invalid process status"))?;
    if fields.first() == Some(&"Z") {
        return Ok(None);
    }
    let start = fields
        .get(19)
        .ok_or_else(|| Error::internal("Invalid process status"))?;
    Ok(Some((*start).to_owned()))
}

/// Memory in MiB, bounded by the cgroup limit when one applies.
pub(crate) fn memory_mi_b() -> Result<u64> {
    let mut memory = std::fs::read_to_string("/proc/meminfo")?
        .lines()
        .find_map(|line| {
            line.strip_prefix("MemTotal:")
                .and_then(|v| v.split_whitespace().next())
                .and_then(|v| v.parse::<u64>().ok())
        })
        .ok_or_else(|| Error::bad("Cannot detect node memory."))?
        / 1024;
    for limit in [
        "/sys/fs/cgroup/memory.max",
        "/sys/fs/cgroup/memory/memory.limit_in_bytes",
    ] {
        if let Ok(value) = std::fs::read_to_string(limit)
            && let Ok(bytes) = value.trim().parse::<u64>()
        {
            memory = memory.min(bytes / 1_048_576);
        }
    }
    Ok(memory)
}

pub(crate) fn available_memory_mi_b() -> std::io::Result<u64> {
    let memory = std::fs::read_to_string("/proc/meminfo")?;
    memory
        .lines()
        .find_map(|line| line.strip_prefix("MemAvailable:"))
        .and_then(|value| value.split_whitespace().next())
        .and_then(|value| value.parse::<u64>().ok())
        .map(|kib| kib / 1024)
        .ok_or_else(|| std::io::Error::other("Available memory is missing"))
}

/// Read the namespace root quota, rather than the controller's configured leaf.
fn cpu_capacity(affinity: usize, quota: &str) -> Result<usize> {
    let mut fields = quota.split_whitespace();
    let quota = fields
        .next()
        .ok_or_else(|| Error::bad("Invalid node CPU quota."))?;
    let period = fields
        .next()
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|period| *period > 0)
        .ok_or_else(|| Error::bad("Invalid node CPU period."))?;
    if quota == "max" {
        return Ok(affinity);
    }
    let quota = quota.parse::<u64>().map_err(Error::internal)?;
    Ok(affinity.min((quota / period).max(1) as usize))
}

pub(crate) fn cpu_count() -> Result<usize> {
    let mut affinity = std::mem::MaybeUninit::<libc::cpu_set_t>::zeroed();
    if unsafe {
        libc::sched_getaffinity(
            0,
            std::mem::size_of::<libc::cpu_set_t>(),
            affinity.as_mut_ptr(),
        )
    } != 0
    {
        return Err(std::io::Error::last_os_error().into());
    }
    let count = unsafe { libc::CPU_COUNT(&affinity.assume_init()) } as usize;
    match std::fs::read_to_string("/sys/fs/cgroup/cpu.max") {
        Ok(quota) => cpu_capacity(count, &quota),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Ok(std::thread::available_parallelism()?.get())
        }
        Err(error) => Err(error.into()),
    }
}

/// Reaches an open directory wherever it was moved.
pub(crate) fn open_directory_path(
    directory: &std::fs::File,
) -> std::io::Result<std::path::PathBuf> {
    use std::os::fd::AsRawFd;

    Ok(format!("/proc/self/fd/{}/.", directory.as_raw_fd()).into())
}

/// The running Cairn inode, even after an update replaced its file.
pub(crate) fn running_executable() -> std::io::Result<String> {
    Ok(format!("/proc/{}/exe", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::cpu_capacity;

    #[test]
    fn parent_cpu_capacity_tracks_resize_and_affinity_independently_of_leaf_budget() {
        assert_eq!(cpu_capacity(32, "800000 100000").unwrap(), 8);
        assert_eq!(cpu_capacity(32, "1600000 100000").unwrap(), 16);
        assert_eq!(cpu_capacity(32, "400000 100000").unwrap(), 4);
        assert_eq!(cpu_capacity(2, "800000 100000").unwrap(), 2);
        assert_eq!(cpu_capacity(32, "max 100000").unwrap(), 32);
        assert!(cpu_capacity(32, "800000 0").is_err());
    }
}
