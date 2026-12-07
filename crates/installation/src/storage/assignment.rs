//! Descriptor of an image's assigned owner.
use crate::error::{Error, Result};
use serde_json::Value;

pub(super) fn owner(context: &Value) -> Result<Option<&str>> {
    if context["unassigned"] == true {
        return Ok(None);
    }

    context["owner"]
        .as_str()
        .filter(|owner| !owner.is_empty())
        .map(Some)
        .ok_or_else(|| Error::bad("Missing local image owner."))
}
