//! The toolkit belongs to the Linux images. Agents on Windows use the tools of
//! their computer, and their environment is complete before they start.
use crate::{error::Result, process::Environment};
use std::path::Path;

pub fn toolchain_environment(_home: &Path, env: Environment) -> Environment {
    env
}

#[expect(clippy::unused_async, reason = "Linux prepares files")]
pub async fn environment(_home: &Path, env: Environment) -> Result<Environment> {
    Ok(env)
}

#[expect(clippy::unused_async, reason = "Linux prepares files")]
pub async fn environment_for_resume(
    _home: &Path,
    env: Environment,
    _environment_ready: bool,
) -> Result<Environment> {
    Ok(env)
}
