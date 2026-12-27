//! Where a native node keeps each conversation.
use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub(super) const CLAUDE_CREDENTIALS: &str = ".claude/.credentials.json";
pub(super) const FROZEN_SKILLS: &str = ".agents/skills";

/// A runtime file and where the workload reads it.
#[derive(Clone, Serialize, Deserialize)]
pub struct Binding {
    pub source: PathBuf,
    pub target: PathBuf,
    pub read_only: bool,
}

/// The durable home contains directories and empty bind targets. The skill
/// bundle uses one directory target and Claude credentials have no target.
pub(crate) fn persists_target(relative: &Path) -> bool {
    relative != Path::new(CLAUDE_CREDENTIALS)
        && (relative == Path::new(FROZEN_SKILLS) || !relative.starts_with(FROZEN_SKILLS))
}

pub fn directory(state: &Path, run: &str) -> Result<PathBuf> {
    crate::validation::uuid(run)?;
    let path = state.join("native").join(run);
    require_real_directory(&path)?;
    Ok(path)
}

/// The directory of all workloads. A Linux node mounts its data pool here. A
/// Mac has no bind mounts, so this links to the path that workloads see.
pub(crate) fn data_root(state: &Path) -> PathBuf {
    let pool = state.join("native-data");
    if cfg!(target_os = "macos")
        && let Ok(target) = std::fs::read_link(&pool)
    {
        return target;
    }
    pool
}

pub(super) fn workload(state: &Path, run: &str) -> Result<PathBuf> {
    crate::validation::uuid(run)?;
    let path = data_root(state).join(run);
    require_real_directory(&path)?;
    Ok(path)
}

fn require_real_directory(path: &Path) -> Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(Error::conflict(
            "Native environment directory cannot be an alias.",
        )),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}
