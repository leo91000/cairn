//! Facts about the machine and its processes, on each supported node system.
use crate::error::{Error, Result};

#[cfg(target_os = "macos")]
#[path = "host/darwin.rs"]
mod system;
#[cfg(not(target_os = "macos"))]
#[path = "host/linux.rs"]
mod system;

#[cfg(target_os = "macos")]
pub(crate) use system::{
    Process, coalition, coalition_members, memory_footprint, mount_points, process, processes,
};
pub(crate) use system::{
    available_memory_mi_b, boot_id, cpu_count, memory_mi_b, open_directory_path, process_start,
    running_executable,
};

/// The architecture name used by node contracts and release metadata.
pub(crate) const ARCH: &str = if cfg!(target_arch = "aarch64") {
    "arm64"
} else {
    "x86_64"
};

/// The operating system name used by node contracts and release metadata.
pub(crate) const OS: &str = std::env::consts::OS;

/// Refuses a machine for which no node runtime is published.
pub(crate) fn supported() -> Result<()> {
    if cairn_contracts::node_platform(OS, ARCH) {
        return Ok(());
    }
    Err(Error::bad(
        "Nodes require Linux x86-64 or macOS on Apple silicon.",
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_live_process_keeps_one_identity_and_a_reaped_process_has_none() {
        let own = std::process::id();
        let start = process_start(own).await.unwrap().unwrap();
        assert_eq!(process_start(own).await.unwrap().unwrap(), start);

        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .spawn()
            .unwrap();
        let pid = child.id();
        child.wait().unwrap();
        assert_eq!(process_start(pid).await.unwrap(), None);
    }

    #[test]
    fn the_boot_identity_is_a_canonical_uuid() {
        let id = boot_id().unwrap();
        crate::validation::uuid(&id).unwrap();
        assert_eq!(boot_id().unwrap(), id);
    }

    #[test]
    fn capacity_is_detected_from_the_host() {
        assert!(cpu_count().unwrap() > 0);
        assert!(memory_mi_b().unwrap() > 128);
    }
}
