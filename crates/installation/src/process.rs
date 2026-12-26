pub use cairn_installation_core::process::*;

use crate::{config::Config, error::Result};
use std::path::{Path, PathBuf};

/// Completes when the system or a person asks this process to stop.
pub async fn stop_requested() {
    use crate::platform::signal::{SignalKind, signal};

    let mut terminate = signal(SignalKind::terminate()).expect("signal handler");
    tokio::select! {
        _ = terminate.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}

/// The home of a workload, inside its own environment. Every Linux backend mounts
/// it at the same path; Windows gives each conversation its real directory.
#[cfg(unix)]
pub fn workload_home() -> Result<PathBuf> {
    Ok(crate::microvm::plan::HOME.into())
}

#[cfg(windows)]
pub fn workload_home() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .ok_or_else(|| crate::error::Error::bad("This command is started by the node service."))
}

pub fn codex_environment(config: &Config, home: &Path) -> Environment {
    let mut env = std::env::vars().collect::<Environment>();
    remove_storage_environment(&mut env);
    env.insert("HOME".into(), config.home.to_string_lossy().into_owned());
    env.insert("CODEX_HOME".into(), home.to_string_lossy().into_owned());
    for key in ["CODEX_API_KEY", "OPENAI_API_KEY", "CODEX_THREAD_ID"] {
        env.remove(key);
    }
    env
}
