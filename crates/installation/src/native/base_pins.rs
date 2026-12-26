//! Attempt pins and controller requests of the project base cache.
use crate::{
    error::{Error, Result},
    validation::text,
};
use serde_json::Value;
use std::path::{Path, PathBuf};

pub(crate) fn touch_pin(path: &Path) {
    if let Ok(file) = std::fs::File::open(path) {
        let _ = file.set_modified(std::time::SystemTime::now());
    }
}

pub(crate) fn pin_path(root: &Path, attempt: &str) -> Result<PathBuf> {
    crate::validation::uuid(attempt)?;
    Ok(root.join(format!("native-base-{attempt}.pin")))
}

pub(crate) struct PendingPin {
    path: PathBuf,
    keep: bool,
}

impl PendingPin {
    pub fn new(root: &Path, attempt: &str) -> Result<Self> {
        Ok(Self {
            path: pin_path(root, attempt)?,
            keep: false,
        })
    }

    pub fn keep(&mut self) {
        self.keep = true;
    }
}

impl Drop for PendingPin {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

pub(crate) async fn release_pin(root: &Path, attempt: &str) -> Result<()> {
    match tokio::fs::remove_file(pin_path(root, attempt)?).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

/// Startup calls this after fencing old attempts and before admitting any new
/// plans. The next connector preparation regenerates the required attempt pin.
pub(crate) async fn recover_pins(data: &Path) -> Result<()> {
    let mut runs = match tokio::fs::read_dir(data.join("runs")).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    while let Some(run) = runs.next_entry().await? {
        if !run.file_type().await?.is_dir() {
            continue;
        }
        let mut files = tokio::fs::read_dir(run.path()).await?;
        while let Some(file) = files.next_entry().await? {
            let name = file.file_name().to_string_lossy().into_owned();
            if let Some(attempt) = name
                .strip_prefix("native-base-")
                .and_then(|name| name.strip_suffix(".pin"))
                && crate::validation::uuid(attempt).is_ok()
            {
                tokio::fs::remove_file(file.path()).await?;
            }
        }
    }
    Ok(())
}

pub(crate) async fn release_attempt(data: &Path, attempt: &str) -> Result<()> {
    crate::validation::uuid(attempt)?;
    let file = data.join("runner-plans").join(format!("{attempt}.json"));
    let plan: Value = match tokio::fs::read(file).await {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let run = text(&plan, "runId");
    crate::validation::uuid(run)?;
    release_pin(&data.join("runs").join(run), attempt).await
}

pub(crate) async fn request(operation: &str, value: &Value) -> Result<Value> {
    let response = crate::nodes::local_client()?
        .post(format!("http://localhost/native-bases/{operation}"))
        .bearer_auth(
            crate::execution::secret(&crate::nodes::node_data_dir(), "runner-secret").await?,
        )
        .timeout(std::time::Duration::from_secs(5))
        .json(value)
        .send()
        .await
        .map_err(Error::internal)?;
    if !response.status().is_success() {
        return Err(Error::unavailable("Native base cache is unavailable."));
    }
    response.json().await.map_err(Error::internal)
}
