//! Direct conversation disk storage.
pub mod environment;
#[cfg(unix)]
pub mod image;
pub mod policy;
#[cfg(unix)]
pub(crate) mod reservation;
pub(crate) mod retirement;
pub mod status;

/// Format name of a VM image that its node owns.
pub(crate) const IMAGE_FORMAT: &str = "local-ext4-v1";

pub(crate) async fn remove_file_if_present(path: &std::path::Path) -> crate::error::Result<()> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}
