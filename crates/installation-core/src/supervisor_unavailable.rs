//! Only a manager supervises runs through this process, and no manager runs on
//! Windows. The type keeps the shared worker code compiling there.
use crate::{
    error::{Error, Result},
    process::Environment,
};
use std::path::Path;
use tokio::process::Child;

pub struct Supervised {
    pub child: Child,
}

fn unavailable() -> Error {
    Error::unavailable("A manager cannot run on Windows.")
}

impl Supervised {
    pub async fn spawn(
        _binary: &str,
        _args: &[String],
        _env: &Environment,
        _cwd: &Path,
    ) -> Result<Self> {
        Err(unavailable())
    }

    pub async fn start(&mut self, _prompt: String) -> Result<()> {
        Err(unavailable())
    }

    pub async fn stop(&mut self) {
        let _ = self.child.kill().await;
    }
}
