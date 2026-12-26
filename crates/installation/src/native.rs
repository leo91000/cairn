//! Host execution. Permissions and lifecycle are separate from coding-engine adapters.
mod base_pins;
// The Linux implementation still compiles on macOS, where nothing runs it.
#[cfg(unix)]
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) mod bases;
#[cfg(unix)]
mod bases_flight;
#[cfg(all(test, unix))]
mod bases_tests;
#[cfg(unix)]
mod bases_warmer;
#[cfg(all(test, unix))]
mod bases_warmer_tests;
#[cfg(unix)]
mod bootstrap;
#[cfg(unix)]
mod bundles;
#[cfg(unix)]
mod capacity;
#[cfg(unix)]
mod cleanup;
#[cfg(unix)]
mod dedupe;
#[cfg(unix)]
pub(crate) mod directory;
#[cfg(unix)]
pub(crate) mod disk;
pub(crate) mod disk_recovery;
#[cfg(unix)]
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub mod docker;
#[cfg(unix)]
pub(crate) mod home;
#[cfg(any(windows, test))]
mod host_release;
#[cfg(unix)]
#[cfg_attr(target_os = "macos", allow(dead_code))]
mod identity;
#[cfg(unix)]
pub(crate) mod ingress;
pub(crate) mod layout;
#[cfg(unix)]
pub(crate) mod limits;
mod mode;
mod node_budget;
pub mod policy;
#[cfg(unix)]
mod protection;
#[cfg(all(unix, not(target_os = "macos")))]
mod quota;
// APFS has no directory quotas. This module measures the same allowances.
#[cfg(target_os = "macos")]
#[path = "native/quota/measured.rs"]
mod quota;
pub mod releases;
#[cfg(unix)]
mod service;
#[cfg(unix)]
mod spares;
mod storage;
#[cfg(unix)]
mod sudo;
#[cfg(unix)]
mod suspension;
#[cfg(all(unix, not(target_os = "macos")))]
mod systemd;
// launchd runs executions behind the interface that Linux gets from systemd.
#[cfg(target_os = "macos")]
#[path = "native/launchd.rs"]
mod systemd;
#[cfg(unix)]
mod watchdog;
#[cfg(windows)]
mod windows;
// A manager on Linux relies on these rules, which need no Windows call.
#[cfg(all(test, unix))]
#[path = "native/windows/paths.rs"]
mod windows_paths;
#[cfg(unix)]
mod workspace;

pub(crate) use layout::persists_target;
pub use mode::administrator;
pub(crate) use mode::matches as mode_matches;
pub(crate) use node_budget::native_budget;
pub(crate) use storage::ROOM_SHARE;

#[cfg(unix)]
pub use quota::migration::command as pool_migration;
#[cfg(unix)]
pub(crate) use quota::starting_headroom;
#[cfg(unix)]
pub use service::serve;
#[cfg(all(test, unix))]
pub(crate) use service::tests::{
    output_limit_completion, retired_cleanup_completion, validate_staged_plan,
};
#[cfg(target_os = "macos")]
pub use systemd::{attach_job, launch_job};
#[cfg(unix)]
pub use watchdog::serve as watchdog;

#[cfg(windows)]
pub(crate) use windows::{bases, directory, disk, ingress, limits};
#[cfg(windows)]
pub use windows::{connect_environment, follow_supervisor, host_service, serve};

pub fn enabled() -> bool {
    std::env::var("CAIRN_NODE_BACKEND").is_ok_and(|value| value == "native")
}

/// A derived workload allowance can be smaller than the node owner's limit minimum.
pub(crate) fn validate_launch_resources(
    resources: &crate::nodes::Resources,
) -> crate::error::Result<()> {
    resources
        .validate_allocation()
        .map_err(crate::error::Error::bad)?;
    if resources.disk_mi_b == 0 {
        return Err(crate::error::Error::bad(
            "Native disk allowance must be positive.",
        ));
    }
    Ok(())
}

/// Metadata transitions must survive power loss before acknowledgement.
pub(crate) async fn atomic_write(path: &std::path::Path, bytes: &[u8]) -> crate::error::Result<()> {
    crate::skills::atomic_write(path, bytes).await?;
    let parent = path
        .parent()
        .ok_or_else(|| crate::error::Error::bad("Native metadata needs a parent directory."))?;
    crate::platform::fs::sync_directory_async(parent).await?;
    Ok(())
}

/// Controller and independent guardian share the first durable initiating
/// reason. Later fencing observations must not replace quota measurements.
pub(crate) async fn record_stop_once(
    path: &std::path::Path,
    details: &serde_json::Value,
) -> crate::error::Result<()> {
    use std::io::Write;

    let lock = path.with_extension("lock");
    let owner = loop {
        match crate::file_lock::exclusive(&lock, "Native stop diagnostic is being recorded.") {
            Err(error) if error.is_conflict() => {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
            result => break result?,
        }
    };
    let path = path.to_owned();
    let bytes = serde_json::to_vec(details)?;
    // Caller timeouts may detach this task, but cannot release its flock while
    // a write/commit is still in flight. Never replace another durable cause.
    tokio::task::spawn_blocking(move || -> crate::error::Result<()> {
        let _owner = owner;
        if path.try_exists()? {
            return Ok(());
        }
        let parent = path.parent().ok_or_else(|| {
            crate::error::Error::bad("Native stop metadata needs a parent directory.")
        })?;
        let mut file = tempfile::NamedTempFile::new_in(parent)?;
        file.write_all(&bytes)?;
        file.as_file().sync_all()?;
        match file.persist_noclobber(&path) {
            Ok(_) => {}
            Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => return Ok(()),
            Err(error) => return Err(error.error.into()),
        }
        crate::platform::fs::sync_directory(parent)?;
        Ok(())
    })
    .await
    .map_err(crate::error::Error::internal)?
}

pub(crate) fn state_dir() -> std::path::PathBuf {
    // The Windows service always sets this directory.
    std::path::PathBuf::from(
        std::env::var("RUNNER_STATE_DIR").unwrap_or_else(|_| "/var/lib/cairn-native/state".into()),
    )
}

pub(crate) fn controller_client(path: &std::path::Path) -> crate::error::Result<reqwest::Client> {
    use crate::platform::net::LocalSocket;

    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .local_socket(path)
        .build()
        .map_err(crate::error::Error::internal)
}

pub(crate) fn data_path(state: &std::path::Path) -> std::path::PathBuf {
    layout::data_root(state)
}

#[cfg(test)]
mod stop_tests {
    use super::*;

    #[tokio::test]
    async fn concurrent_stop_recorders_publish_one_complete_immutable_cause() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("stop-reason.json");
        let mut writers = Vec::new();
        for index in 0..16 {
            let path = path.clone();
            writers.push(tokio::spawn(async move {
                record_stop_once(
                    &path,
                    &serde_json::json!({ "initiator": index, "usage": vec![index; 32] }),
                )
                .await
            }));
        }
        for writer in writers {
            writer.await.unwrap().unwrap();
        }
        let first = tokio::fs::read(&path).await.unwrap();
        let record: serde_json::Value = serde_json::from_slice(&first).unwrap();
        let index = record["initiator"].as_u64().unwrap();
        assert!(index < 16);
        assert!(
            record["usage"]
                .as_array()
                .unwrap()
                .iter()
                .all(|value| value.as_u64() == Some(index))
        );
        record_stop_once(&path, &serde_json::json!({ "reason": "later fencing" }))
            .await
            .unwrap();
        assert_eq!(tokio::fs::read(&path).await.unwrap(), first);
    }
}
