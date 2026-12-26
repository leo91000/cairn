//! Firecracker execution: persistent guest disks, ephemeral jailed attempts.
pub mod budget;
#[cfg(unix)]
mod codex_state;
#[cfg(unix)]
mod entrypoint;
#[cfg(unix)]
pub mod guest;
#[cfg(unix)]
pub mod hibernation;
#[cfg(unix)]
pub mod host;
#[cfg(unix)]
pub(crate) mod images;
pub(crate) mod listener;
pub mod mcp;
#[cfg(unix)]
mod network;
pub mod plan;
#[cfg(unix)]
pub mod pool;
#[cfg(unix)]
pub mod projects;
pub mod protocol;
#[cfg(unix)]
pub mod suspension;
#[cfg(unix)]
pub mod vm;
pub mod wire;
