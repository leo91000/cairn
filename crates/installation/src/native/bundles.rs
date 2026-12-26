//! Installed component bundles that match this node's release.
use crate::error::{Error, Result};
use serde_json::Value;
use std::path::PathBuf;

pub(super) fn tools(runtime: &str) -> Result<PathBuf> {
    let current = PathBuf::from(
        std::env::var("CAIRN_NATIVE_TOOLS")
            .map_err(|_| Error::bad("Missing native tool bundle."))?,
    );
    let release_path = current
        .parent()
        .ok_or_else(|| Error::bad("Invalid native tool bundle path."))?
        .join("release.json");
    let release: Value = serde_json::from_slice(&std::fs::read(release_path)?)?;
    let expected_runtime = crate::nodes::component_runtime();
    if release["runtimeId"] != expected_runtime
        || release["os"] != crate::host::OS
        || release["arch"] != crate::host::ARCH
        || !current.join("manifest.json").is_file()
    {
        return Err(Error::conflict(
            "Native tool version mismatch; reinstall the current component bundle.",
        ));
    }
    if runtime != expected_runtime {
        return Err(Error::unavailable(
            "The pinned coding-engine runtime is not installed on this native node.",
        ));
    }
    Ok(current)
}

pub(super) fn browser_bundle() -> Result<Option<PathBuf>> {
    browser_bundle_from(std::env::var("CAIRN_NATIVE_BROWSER").ok().as_deref())
}

pub(super) fn browser_bundle_from(configured: Option<&str>) -> Result<Option<PathBuf>> {
    let Some(configured) = configured.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(None);
    };
    let path = PathBuf::from(configured);
    if !path.join("manifest.json").is_file() || !path.join("mcp-server.mjs").is_file() {
        return Err(Error::conflict(
            "Native browser bundle is incomplete; reinstall the current component bundle.",
        ));
    }
    Ok(Some(path))
}
