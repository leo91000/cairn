//! Jobs belong to an execution environment, independently of its provider turns.
//!
//! The environment owns each helper and its private control socket. The helper
//! adopts orphaned descendants and only reports completion after reaping them.
//! Workload stdout/stderr can never supply a completion receipt.
#[cfg(unix)]
pub(crate) mod cgroup;
pub mod channel;
pub mod controller;
pub mod environment;
#[cfg(unix)]
mod process;
pub mod protocol;
mod registry;
mod request;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
pub use process::helper;
pub use registry::{DiskRecovery, Outcome, Registry};
pub use request::{Receipt, Request};
#[cfg(windows)]
pub(crate) use windows::SHELL_ENV;

/// Monotonic deadline clock shared with the environment entrypoint.
pub fn boot_ms() -> std::io::Result<u64> {
    request::boot_ms()
}
