//! Direct conversation disk storage.
mod assignment;
pub mod environment;
pub mod image;
pub mod policy;
pub(crate) mod reservation;
pub(crate) mod retirement;

pub use cairn_block_storage::{digest, layout};
