//! Storage and execution of a Windows node (ADR-0108).
//!
//! Windows has no project quota, bind mount or namespace. These modules keep the
//! interface of their Linux counterparts for the connector, with plain files, one
//! node-wide disk budget and job objects. Only administrator mode is offered.
pub(crate) mod bases;
mod controller;
pub(crate) mod directory;
pub(crate) mod disk;
mod execution;
mod host;
pub(crate) mod ingress;
pub(crate) mod limits;
mod paths;
mod seed;
mod tools;

pub use controller::serve;
pub use execution::connect as connect_environment;
pub use host::{command as host_service, follow_supervisor};
