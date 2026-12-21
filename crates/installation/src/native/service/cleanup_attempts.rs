use super::*;

pub(super) async fn remove_environment_sockets(root: &Path) -> Result<()> {
    for extension in ["e", "r"] {
        require_removed(tokio::fs::remove_dir_all(root.with_extension(extension)).await)?;
    }
    Ok(())
}

/// Erase attempt data attributed to this conversation on the controller.
pub(super) async fn erase_native_attempts(controller: &Controller, run: &str) -> Result<()> {
    let mut identities = Vec::new();
    let mut entries = tokio::fs::read_dir(&controller.state).await?;
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        let kind = path.extension().and_then(|extension| extension.to_str());
        if !matches!(kind, Some("run" | NATIVE_START_REFUSAL_FILE)) {
            continue;
        }
        let id = path.file_stem().unwrap().to_string_lossy().into_owned();
        let owner = if kind == Some(NATIVE_START_REFUSAL_FILE) {
            controller.native_start_refusal_owner(&id).await?
        } else {
            match tokio::fs::read_to_string(&path).await {
                Ok(owner) => Some(owner),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                Err(error) => return Err(error.into()),
            }
        };
        if owner.as_deref() != Some(run) {
            continue;
        }
        uuid(&id)?;
        if controller.active.lock().await.contains_key(&id) {
            return Err(Error::conflict("A native attempt is still active."));
        }
        atomic_write(&controller.file(&id, "stopped"), b"1").await?;
        for extension in [
            "active",
            "vm.json",
            "log",
            "lease",
            "terminal",
            "cleanup-result",
            "recovery-owner",
            crate::background_jobs::controller::UNSTARTED_TURN_FILE,
            crate::background_jobs::controller::STOPPED_TURN_RECEIPT_FILE,
            crate::background_jobs::controller::NATIVE_RECOVERY_REFUSAL_FILE,
        ] {
            require_removed(tokio::fs::remove_file(controller.file(&id, extension)).await)?;
        }
        controller.log_lock.lock().await.budget_starts.remove(&id);
        require_removed(
            tokio::fs::remove_file(
                controller
                    .state
                    .join("roots")
                    .join(&id)
                    .with_extension("plan.json"),
            )
            .await,
        )?;
        identities.push(path);
        require_removed(tokio::fs::remove_dir_all(controller.state.join("roots").join(&id)).await)?;
        remove_environment_sockets(&controller.state.join("roots").join(&id)).await?;
        require_removed(
            tokio::fs::remove_file(
                controller
                    .data
                    .join("runner-plans")
                    .join(format!("{id}.json")),
            )
            .await,
        )?;
    }
    for directory in [
        controller.state.clone(),
        controller.state.join("roots"),
        controller.data.join("runner-plans"),
    ] {
        if directory.is_dir() {
            tokio::fs::File::open(directory).await?.sync_all().await?;
        }
    }
    // Keep run ownership until private output and plan removals are durable.
    // A failed erase must remain discoverable even without request hints.
    for identity in identities {
        require_removed(tokio::fs::remove_file(identity).await)?;
    }
    tokio::fs::File::open(&controller.state)
        .await?
        .sync_all()
        .await?;
    Ok(())
}

pub(super) fn require_removed(result: std::io::Result<()>) -> Result<()> {
    match result {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub(super) const MAX_PLAN: u64 = 8_000_000;
pub(super) const MAX_LOG: u64 = 64 * 1024 * 1024;
/// Bounds one attempt's journal on the controller filesystem across all turns.
pub(super) const MAX_ATTEMPT_LOG: u64 = 1024 * 1024 * 1024;
pub(super) const MAX_TERMINAL_METADATA: u64 = 128;

#[cfg(test)]
mod environment_cleanup_tests {
    use super::*;

    #[tokio::test]
    async fn retirement_removes_only_its_environment_socket_directories() {
        let root = tempfile::tempdir().unwrap();
        let attempt = root.path().join("attempt");
        let other = root.path().join("other.e");
        for path in [
            attempt.with_extension("e"),
            attempt.with_extension("r"),
            other.clone(),
        ] {
            tokio::fs::create_dir(&path).await.unwrap();
            tokio::fs::write(path.join("marker"), b"keep")
                .await
                .unwrap();
        }
        remove_environment_sockets(&attempt).await.unwrap();
        remove_environment_sockets(&attempt).await.unwrap();
        assert!(!attempt.with_extension("e").exists());
        assert!(!attempt.with_extension("r").exists());
        assert!(other.join("marker").exists());
    }
}
