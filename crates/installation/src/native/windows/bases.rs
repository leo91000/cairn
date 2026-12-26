//! The Windows node has no copy-on-write clones, so it prepares no project base.
//! The connector asks its controller, which never offers one.
pub(crate) use super::super::base_pins::*;
