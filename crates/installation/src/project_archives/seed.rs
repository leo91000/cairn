//! A run's project seed held as a pinned archive instead of an expanded tree.
//!
//! Native nodes start from the archive itself, so the manager only links the
//! cached ZIP into the run's workspace generation. The link keeps those exact
//! bytes through cache eviction and restarts; anything that reads the project
//! files expands them first with [`materialize`]. An expanded tree always wins
//! over its pin.
use super::{Archive, archive, extract_verified, fingerprint};
use crate::{
    error::{Error, Result},
    service::Service,
    validation::text,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Directory of pins inside a workspace generation. It never travels to a node.
const PINS: &str = ".cairn-seeds";

/// Facts read from a finished archive's index, saved when it is packed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Contents {
    pub entries: u64,
    /// Provider state a run must hide behind an empty mount.
    pub private_state: Vec<String>,
}

/// An archive as recorded on the manager, with the facts of its contents.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Recorded {
    #[serde(flatten)]
    pub archive: Archive,
    /// Absent from records written by earlier versions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub contents: Option<Contents>,
}

pub(super) async fn contents(file: std::fs::File) -> Result<Contents> {
    tokio::task::spawn_blocking(move || archive::contents(file))
        .await
        .map_err(Error::internal)?
}

/// Paths of one project's pin. The record is written last and commits the pin.
struct Pin {
    tree: PathBuf,
    directory: PathBuf,
}

impl Pin {
    fn new(project_root: &Path, project: &str) -> Result<Self> {
        crate::validation::uuid(project)?;
        Ok(Self {
            tree: project_root.join(project),
            directory: project_root.join(PINS).join(project),
        })
    }

    fn archive(&self) -> PathBuf {
        self.directory.join("project.zip")
    }

    fn record(&self) -> PathBuf {
        self.directory.join("seed.json")
    }

    fn expanded(&self) -> Result<bool> {
        match std::fs::symlink_metadata(&self.tree) {
            Ok(_) => Ok(true),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(Error::io_at("inspect project seed", &self.tree)(error)),
        }
    }

    fn read(&self) -> Result<Option<Recorded>> {
        if self.expanded()? {
            return Ok(None);
        }
        let record = self.record();
        let bytes = match std::fs::read(&record) {
            Ok(bytes) => bytes,
            // The tree may have been published, and its pin removed, meanwhile.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(Error::io_at("read project seed", &record)(error)),
        };
        let recorded: Recorded = serde_json::from_slice(&bytes)?;
        recorded.archive.validate()?;
        Ok(Some(recorded))
    }

    async fn remove(&self) -> Result<()> {
        match tokio::fs::remove_dir_all(&self.directory).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(Error::io_at("remove project seed", &self.directory)(error)),
        }
        // Left in place while another project is still pinned.
        if let Some(pins) = self.directory.parent() {
            let _ = tokio::fs::remove_dir(pins).await;
        }
        Ok(())
    }
}

/// Whether a path of the run directory belongs to a pin of any generation.
pub(crate) fn is_pin(relative: &Path) -> bool {
    let mut parts = relative.components();
    parts
        .next()
        .and_then(|part| part.as_os_str().to_str())
        .is_some_and(crate::execution::is_workspace_generation)
        && parts.next().is_some_and(|part| part.as_os_str() == PINS)
}

/// The archive standing in for `project`'s files, or none once they are expanded.
pub(crate) fn pinned(project_root: &Path, project: &str) -> Result<Option<Archive>> {
    Ok(Pin::new(project_root, project)?
        .read()?
        .map(|recorded| recorded.archive))
}

/// Whether `path` is a project directory that currently exists only as a pin.
pub(crate) fn is_pinned_path(path: &Path) -> Result<bool> {
    let (Some(root), Some(project)) = (
        path.parent(),
        path.file_name().and_then(|name| name.to_str()),
    ) else {
        return Ok(false);
    };
    Ok(crate::validation::uuid(project).is_ok() && pinned(root, project)?.is_some())
}

/// Logical bytes and entries, including each project directory, of the pinned projects.
pub(crate) fn pinned_payload(project_root: &Path) -> Result<Vec<(u64, u64)>> {
    let directory = project_root.join(PINS);
    let entries = match std::fs::read_dir(&directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(Error::io_at("open project seeds", &directory)(error)),
    };
    let mut payloads = Vec::new();
    for entry in entries {
        let name = entry?.file_name();
        let project = name
            .to_str()
            .ok_or_else(|| Error::bad("Invalid project seed."))?;
        if let Some(recorded) = Pin::new(project_root, project)?.read()? {
            let contents = recorded
                .contents
                .ok_or_else(|| Error::bad("Incomplete project seed."))?;
            payloads.push((recorded.archive.logical_bytes, contents.entries + 1));
        }
    }
    Ok(payloads)
}

/// Links a verified cached archive into the run instead of expanding it.
///
/// Returns false when the tree must be expanded after all: the archive was
/// evicted, cannot be linked, or holds provider state that needs a mount.
/// A damaged archive is an error, so the caller can discard it.
pub(super) async fn pin(root: &Path, recorded: Recorded, tree: &Path) -> Result<bool> {
    let (Some(project_root), false) = (tree.parent(), tree.exists()) else {
        return Ok(false);
    };
    let pin = Pin::new(project_root, &recorded.archive.project_id)?;
    if pin.tree != tree {
        return Ok(false);
    }
    pin.remove().await?;
    crate::skills::private_dir(&project_root.join(PINS)).await?;
    crate::skills::private_dir(&pin.directory).await?;

    let linked = tokio::fs::hard_link(recorded.archive.path(root), pin.archive()).await;
    if let Err(error) = linked {
        if error.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(kind = ?error.kind(), "Project archive cannot be pinned; expanding it");
        }
        pin.remove().await?;
        return Ok(false);
    }

    let prepared = async {
        let file = tokio::fs::File::open(pin.archive()).await?.into_std().await;
        let (hash, bytes) = fingerprint(file.try_clone()?).await?;
        if hash != recorded.archive.hash || bytes != recorded.archive.bytes {
            return Err(Error::bad("Project archive checksum mismatch."));
        }
        let contents = match recorded.contents {
            Some(contents) => contents,
            None => contents(file).await?,
        };
        if !contents.private_state.is_empty() {
            return Ok(false);
        }
        let record = Recorded {
            archive: recorded.archive,
            contents: Some(contents),
        };
        crate::skills::atomic_write(&pin.record(), &serde_json::to_vec(&record)?).await?;
        Ok(true)
    }
    .await;
    if !matches!(prepared, Ok(true)) {
        pin.remove().await?;
    }
    prepared
}

/// Opens the pinned bytes of a project, whatever happened to the shared cache.
pub(super) async fn open(
    project_root: &Path,
    project: &str,
) -> Result<Option<(Archive, std::fs::File)>> {
    let pin = Pin::new(project_root, project)?;
    let Some(recorded) = pin.read()? else {
        return Ok(None);
    };
    match tokio::fs::File::open(pin.archive()).await {
        Ok(file) => Ok(Some((recorded.archive, file.into_std().await))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && pin.expanded()? => Ok(None),
        Err(error) => Err(Error::io_at("open project seed", &pin.archive())(error)),
    }
}

/// Expands a pinned project for a reader of its files. Does nothing for a
/// project already expanded or never pinned.
pub(crate) async fn materialize(
    s: &Service,
    run: &str,
    project_root: &Path,
    project: &str,
) -> Result<()> {
    let pin = Pin::new(project_root, project)?;
    let guard = s
        .projects
        .lock(format!("seed:{run}:{project}"))
        .await
        .lock_owned()
        .await;
    if !pin.directory.exists() {
        return Ok(());
    }

    // The extraction thread outlives a disconnected caller. Keep the lock with
    // it, so a retry cannot clear a directory that is still being written.
    tokio::spawn(async move {
        let _guard = guard;
        expand(&pin).await
    })
    .await
    .map_err(Error::internal)?
}

async fn expand(pin: &Pin) -> Result<()> {
    if let Some(recorded) = pin.read()? {
        let staged = pin.directory.join("tree");
        match tokio::fs::remove_dir_all(&staged).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(Error::io_at("clear project expansion", &staged)(error)),
        }
        let file = tokio::fs::File::open(pin.archive())
            .await
            .map_err(Error::io_at("open project seed", &pin.archive()))?
            .into_std()
            .await;
        extract_verified(file, &recorded.archive, &staged, super::LOGICAL_BYTES).await?;
        tokio::fs::rename(&staged, &pin.tree)
            .await
            .map_err(Error::io_between(
                "publish project seed",
                &staged,
                &pin.tree,
            ))?;
    }
    if pin.expanded()? {
        pin.remove().await?;
    }
    Ok(())
}

/// Expands every pinned project of a prepared run.
pub(crate) async fn materialize_all(
    s: &Service,
    run: &str,
    project_root: &Path,
    workspaces: &Value,
) -> Result<()> {
    for workspace in workspaces.as_array().into_iter().flatten() {
        materialize(s, run, project_root, text(workspace, "projectId")).await?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "seed_tests.rs"]
mod tests;
