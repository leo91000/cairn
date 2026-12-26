//! Guest barriers over the conversation filesystem.
use crate::error::{Error, Result};
use std::process::Stdio;
use tokio::process::Command;

const SYSTEM: &str = "/oldroot/run/data";

async fn run(program: &str, arguments: &[&str]) -> Result<()> {
    if Command::new(program)
        .args(arguments)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .await?
        .success()
    {
        return Ok(());
    }
    Err(Error::unavailable("Guest filesystem operation failed."))
}

/// Flush the filesystem holding every persistent overlay. Unlike global sync(),
/// syncfs() reports writeback errors and does not flush unrelated guest mounts.
pub(super) async fn sync(program: &str) -> Result<()> {
    run(program, &["--file-system", SYSTEM]).await
}

pub(super) async fn freeze(freeze: bool) -> Result<bool> {
    if freeze && run("fsfreeze", &["--freeze", SYSTEM]).await.is_ok() {
        return Ok(true);
    }

    // A failed freeze can still leave the mount frozen. Thaw it best-effort
    // both on rollback and on explicit thaw requests.
    let _ = run("fsfreeze", &["--unfreeze", SYSTEM]).await;
    Ok(!freeze)
}
