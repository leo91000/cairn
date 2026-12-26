//! Retained conversation directories.
//!
//! `native/<run>` holds the control records and `native-data/<run>` the durable
//! home and data, as on Linux. Nothing is mounted over them.
use super::super::layout;
use crate::error::Result;
use std::path::{Path, PathBuf};

pub(crate) const STORAGE: &str = "local-directory-v1";
const INITIALIZED: &str = "block-initialized";

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ArchiveSeed {
    New,
    Extract,
    Retained,
}

pub(crate) struct View {
    pub home: PathBuf,
    pub workspace: PathBuf,
    pub output: PathBuf,
    pub data: PathBuf,
}

/// The durable directories of a conversation, and what [`mark_initialized`]
/// protects from a second extraction of the project seeds.
pub(crate) fn view(state: &Path, run: &str) -> Result<View> {
    let data = layout::workload(state, run)?.join("data");
    Ok(View {
        home: data.join("home"),
        workspace: data.join("workspaces"),
        output: data.join("output"),
        data,
    })
}

/// Emptied before every attempt.
pub(crate) fn temporary(state: &Path, run: &str) -> Result<PathBuf> {
    Ok(layout::workload(state, run)?.join("tmp"))
}

pub(crate) fn initialized(state: &Path, run: &str) -> Result<bool> {
    Ok(layout::directory(state, run)?
        .join(INITIALIZED)
        .try_exists()?)
}

pub(crate) async fn mark_initialized(state: &Path, run: &str) -> Result<()> {
    let marker = layout::directory(state, run)?.join(INITIALIZED);
    super::super::atomic_write(&marker, b"1").await
}

/// Without a base cache, a conversation starts from its archives until its own
/// directory is complete.
pub(crate) async fn archive_seed(state: &Path, run: &str) -> Result<ArchiveSeed> {
    Ok(if initialized(state, run)? {
        ArchiveSeed::Retained
    } else {
        ArchiveSeed::Extract
    })
}

pub(crate) async fn sync(path: &Path) -> Result<()> {
    crate::platform::fs::sync_directory_async(path).await?;
    Ok(())
}

/// Files were flushed as they were written. This makes their names durable.
pub(crate) async fn sync_opened(directory: std::fs::File) -> std::io::Result<()> {
    tokio::task::spawn_blocking(move || directory.sync_all())
        .await
        .map_err(std::io::Error::other)?
}
