//! Host execution. Permissions and lifecycle are separate from coding-engine adapters.
// The Linux implementation still compiles on macOS, where nothing runs it.
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub(crate) mod bases;
mod bases_flight;
#[cfg(test)]
mod bases_tests;
mod bases_warmer;
#[cfg(test)]
mod bases_warmer_tests;
mod bootstrap;
mod bundles;
mod capacity;
mod cleanup;
mod dedupe;
pub(crate) mod directory;
pub(crate) mod disk;
mod disk_measure;
pub(crate) mod disk_recovery;
#[cfg_attr(target_os = "macos", allow(dead_code))]
pub mod docker;
pub(crate) mod home;
#[cfg_attr(target_os = "macos", allow(dead_code))]
mod identity;
pub(crate) mod ingress;
#[cfg_attr(target_os = "macos", allow(dead_code))]
mod io_sharing;
pub(crate) mod limits;
mod mode;
pub mod policy;
mod protection;
#[cfg(not(target_os = "macos"))]
mod quota;
// APFS has no directory quotas. This module measures the same allowances.
#[cfg(target_os = "macos")]
#[path = "native/quota/measured.rs"]
mod quota;

pub(crate) use quota::starting_headroom;
pub(crate) use spares::ROOM_SHARE;

pub mod releases;
mod service;
mod spares;
mod suspension;
#[cfg(not(target_os = "macos"))]
mod systemd;
// launchd runs executions behind the interface that Linux gets from systemd.
#[cfg(target_os = "macos")]
#[path = "native/launchd.rs"]
mod systemd;
mod watchdog;
mod workspace;

pub use disk_measure::command as measure_disk;
pub use mode::administrator;
pub(crate) use mode::matches as mode_matches;
pub use quota::migration::command as pool_migration;
pub(crate) use service::native_budget;
pub use service::serve;
#[cfg(test)]
pub(crate) use service::tests::{
    output_limit_completion, retired_cleanup_completion, validate_staged_plan,
};
#[cfg(target_os = "macos")]
pub use systemd::{attach_job, launch_job};
pub use watchdog::serve as watchdog;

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
    tokio::fs::File::open(parent).await?.sync_all().await?;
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
        std::fs::File::open(parent)?.sync_all()?;
        Ok(())
    })
    .await
    .map_err(crate::error::Error::internal)?
}

pub(crate) fn state_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(
        std::env::var("RUNNER_STATE_DIR").unwrap_or_else(|_| "/var/lib/cairn-native/state".into()),
    )
}

pub(crate) fn controller_client(path: &std::path::Path) -> crate::error::Result<reqwest::Client> {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .unix_socket(path.to_owned())
        .build()
        .map_err(crate::error::Error::internal)
}

pub(crate) fn data_path(state: &std::path::Path) -> std::path::PathBuf {
    workspace::data_root(state)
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
