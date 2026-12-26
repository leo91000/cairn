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
