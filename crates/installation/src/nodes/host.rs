//! What a node reports about its machine.
use super::Capabilities;
use crate::error::{Error, Result};
use serde_json::Value;
use std::path::Path;

#[cfg(unix)]
pub(crate) use linux::*;
#[cfg(windows)]
pub(crate) use windows::*;

#[cfg(unix)]
mod linux {
    use crate::{
        error::{Error, Result},
        platform::{
            libc,
            os::{fd::AsRawFd, unix::ffi::OsStrExt},
        },
    };
    use std::path::Path;

    pub(crate) const NAME: &str = "Linux node";

    fn mi_b(blocks: libc::fsblkcnt_t, block_size: libc::c_ulong) -> u64 {
        (u128::from(blocks) * u128::from(block_size) / 1_048_576).min(u128::from(u64::MAX)) as u64
    }

    /// Memory in MiB, bounded by the cgroup limit when one applies.
    pub(super) fn memory_mi_b() -> Result<u64> {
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

    /// Read the namespace root quota, rather than the controller's configured leaf.
    pub(in crate::nodes) fn cpu_capacity(affinity: usize, quota: &str) -> Result<usize> {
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

    pub(super) fn cpu_count() -> Result<usize> {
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

    pub(crate) fn filesystem(path: &Path) -> Result<libc::statvfs> {
        let name = std::ffi::CString::new(path.as_os_str().as_bytes())
            .map_err(|_| Error::bad("Invalid node directory."))?;
        let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
        if unsafe { libc::statvfs(name.as_ptr(), stat.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(unsafe { stat.assume_init() })
    }

    fn device_opens(path: &str) -> Option<std::fs::File> {
        std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .ok()
    }

    /// KVM_GET_API_VERSION must report the stable API version 12.
    pub(super) fn kvm() -> bool {
        // SAFETY: this request takes no argument and only returns a number.
        device_opens("/dev/kvm")
            .is_some_and(|file| unsafe { libc::ioctl(file.as_raw_fd(), 0xae00) } == 12)
    }

    pub(super) fn disk_mi_b(path: &Path) -> Result<(u64, u64)> {
        let stat = filesystem(path)?;
        Ok((
            mi_b(stat.f_bavail, stat.f_frsize),
            mi_b(stat.f_blocks, stat.f_frsize),
        ))
    }
}

#[cfg(windows)]
mod windows {
    use crate::error::Result;
    use std::path::Path;
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    pub(crate) const NAME: &str = "Windows node";
    const MIB: u64 = 1_048_576;

    pub(super) fn memory_mi_b() -> Result<u64> {
        let mut status: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
        status.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
        // SAFETY: the structure has the size it declares.
        if unsafe { GlobalMemoryStatusEx(&raw mut status) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(status.ullTotalPhys / MIB)
    }

    pub(super) fn cpu_count() -> Result<usize> {
        Ok(std::thread::available_parallelism()?.get())
    }

    /// Firecracker needs Linux.
    pub(super) fn kvm() -> bool {
        false
    }

    pub(super) fn disk_mi_b(path: &Path) -> Result<(u64, u64)> {
        let (total, available) = crate::platform::fs::space(path)?;
        Ok((available / MIB, total / MIB))
    }
}

pub fn capabilities(path: &Path) -> Result<Value> {
    let os = std::env::consts::OS;
    if !matches!(os, "linux" | "windows") || std::env::consts::ARCH != "x86_64" {
        return Err(Error::bad("Nodes require Linux or Windows on x86-64."));
    }
    if os == "windows" && !crate::native::enabled() {
        return Err(Error::bad("Windows nodes only run native environments."));
    }
    let memory = memory_mi_b()?;
    // Enrollment passes its identity directory, while health passes state.
    // Native capacity always comes from the configured pool, never either
    // caller's controller filesystem or a nonexistent derived enrollment path.
    let native_data = crate::native::data_path(&crate::native::state_dir());
    let (available, total) = disk_mi_b(if crate::native::enabled() {
        &native_data
    } else {
        path
    })?;
    let cpu = cpu_count()?;
    let detected = Capabilities {
        os: os.into(),
        arch: "x86_64".into(),
        backend: if crate::native::enabled() {
            cairn_contracts::NodeBackend::Native
        } else {
            cairn_contracts::NodeBackend::Firecracker
        },
        kvm: kvm(),
        cpu: u32::try_from(cpu).unwrap_or(u32::MAX),
        memory_mi_b: memory,
        disk_mi_b: available,
        disk_total_mi_b: total,
    };
    Ok(serde_json::to_value(detected)?)
}
