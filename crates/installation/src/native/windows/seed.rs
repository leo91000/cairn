//! Fills a conversation's directories before its workload starts.
use super::{
    super::{
        atomic_write,
        layout::{self, Binding, CLAUDE_CREDENTIALS, FROZEN_SKILLS},
    },
    directory, disk,
    ingress::Admission,
};
use crate::{
    error::{Error, Result},
    microvm::plan::Plan,
    nodes::files,
    skills::private_dir,
    validation::text,
};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

const COMPLETE: &str = ".cairn-seed-complete";
/// Every debit reads the policy, the budget and all promises again. Small files
/// share one debit, taken before the bytes that it covers.
const CREDIT: u64 = 16 * disk::MIB;

/// Admission for one copy, which ends early when the attempt stops.
pub(super) struct Credit {
    admission: Admission,
    remaining: u64,
    stop: CancellationToken,
}

impl Credit {
    pub fn new(admission: Admission, stop: CancellationToken) -> Self {
        Self {
            admission,
            remaining: 0,
            stop,
        }
    }

    pub fn admit(&mut self, bytes: u64) -> Result<()> {
        if self.stop.is_cancelled() {
            return Err(Error::unavailable("Native preparation stopped."));
        }
        if bytes > self.remaining {
            let missing = bytes - self.remaining;
            // Close to the limit, only what is needed may still fit.
            if self.admission.admit(missing.max(CREDIT)).is_ok() {
                self.remaining += missing.max(CREDIT);
            } else {
                self.admission.admit(missing)?;
                self.remaining += missing;
            }
        }
        self.remaining -= bytes;
        Ok(())
    }
}

type Shared = Arc<Mutex<Credit>>;

fn admit(credit: &Shared, bytes: u64) -> Result<()> {
    credit.lock().map_err(Error::internal)?.admit(bytes)
}

/// Copies a tree and flushes every file before it returns.
pub(super) async fn copy(source: &Path, target: &Path, budget: u64, credit: &Shared) -> Result<()> {
    let (mut writer, reader) = tokio::io::duplex(131_072);
    let source = source.to_owned();
    let send = tokio_util::task::AbortOnDropHandle::new(tokio::spawn(async move {
        files::send(&source, &mut writer).await
    }));
    let mut syncs = files::FileSyncs::default();
    let result = files::receive_admitted(
        &mut tokio::io::BufReader::new(reader),
        target,
        budget,
        budget,
        |_| std::future::ready(Ok(0)),
        files::Durability::Pipelined(&mut syncs),
        &mut |bytes| admit(credit, bytes),
    )
    .await;
    syncs.finish(result).await?;
    send.await.map_err(Error::internal)?
}

/// Extracts the project archives or copies the project files, once per retained
/// conversation. A partial copy is never visible to a workload.
pub(super) async fn initialize(
    state: &Path,
    plan: &Value,
    budget: u64,
    credit: &Shared,
) -> Result<()> {
    let run = text(plan, "runId");
    let view = directory::view(state, run)?;
    private_dir(&view.data).await?;
    if directory::initialized(state, run)? {
        return Ok(());
    }
    let marker = view.data.join(COMPLETE);
    if !marker.try_exists()? {
        if plan["workspaceSeeded"] == false && !plan["nativeProjectArchives"].is_array() {
            return Err(Error::conflict(
                "Resuming requires an initialized native disk; source files are preserved.",
            ));
        }
        let staged = view.data.join(".cairn-initial-seed");
        remove(&staged).await?;
        let prepared = fill(plan, &view, &staged, budget, credit).await;
        let cleaned = remove(&staged).await;
        prepared?;
        cleaned?;
        // Archive extraction does not flush each file by itself.
        let volume = view.data.clone();
        tokio::task::spawn_blocking(move || crate::platform::fs::sync_tree(&volume))
            .await
            .map_err(Error::internal)??;
        atomic_write(&marker, run.as_bytes()).await?;
    }
    let root = layout::directory(state, run)?;
    let runtime = serde_json::json!({
        "runtimeId": plan["runtimeId"],
        "storage": directory::STORAGE,
    });
    atomic_write(&root.join("runtime.json"), &serde_json::to_vec(&runtime)?).await?;
    directory::mark_initialized(state, run).await?;
    release_archives(plan).await
}

async fn fill(
    plan: &Value,
    view: &directory::View,
    staged: &Path,
    budget: u64,
    credit: &Shared,
) -> Result<()> {
    let seed = Plan::new(plan.clone());
    let source = project_seed(&seed, plan)?;
    private_dir(staged).await?;
    let project = staged.join("workspaces");
    let shared = credit.clone();
    let debit = Arc::new(Mutex::new(move |bytes| admit(&shared, bytes)));
    let extracted =
        crate::project_archives::initialize_admitted(plan, source, &project, budget, debit).await?;
    if !extracted {
        copy(source, &project, budget, credit).await?;
    }
    for path in [&view.home, &view.output] {
        private_dir(path).await?;
    }
    remove(&view.workspace).await?;
    crate::platform::fs::rename_fresh_async(&project, &view.workspace).await?;
    Ok(())
}

fn project_seed<'a>(seed: &'a Plan, plan: &Value) -> Result<&'a Path> {
    seed.imports()
        .find(|import| import.target == text(plan, "projectRoot"))
        .map(|import| import.source)
        .ok_or_else(|| Error::bad("Missing native workspace seed."))
}

/// The archives are only needed until the conversation has its own files.
async fn release_archives(plan: &Value) -> Result<()> {
    if !plan["nativeProjectArchives"].is_array() {
        return Ok(());
    }
    let seed = Plan::new(plan.clone());
    match project_seed(&seed, plan)?.parent() {
        Some(parent) => remove(&parent.join("project-archives")).await,
        None => Ok(()),
    }
}

pub(super) async fn remove(root: &Path) -> Result<()> {
    let root = root.to_owned();
    tokio::task::spawn_blocking(move || disk::remove_tree(&root))
        .await
        .map_err(Error::internal)??;
    Ok(())
}

/// Copies the generated runtime files into the durable home. Without bind
/// mounts, the workload reads these copies, and renewals update them in place.
pub(super) async fn install_home(
    source: &Path,
    home: &Path,
    credit: &Shared,
) -> Result<Vec<Binding>> {
    // Skills are frozen for a turn: none of an earlier bundle may remain.
    let skills = home.join(FROZEN_SKILLS);
    require_plain(&home.join(".agents")).await?;
    remove(&skills).await?;

    let mut bindings = Vec::new();
    let mut pending = vec![(source.to_owned(), home.to_owned())];
    while let Some((source_path, target)) = pending.pop() {
        let metadata = tokio::fs::symlink_metadata(&source_path).await?;
        if metadata.file_type().is_symlink() {
            return Err(Error::bad("Native runtime seed contains a symlink."));
        }
        if metadata.is_dir() {
            require_plain(&target).await?;
            tokio::fs::create_dir_all(&target).await?;
            let mut entries = tokio::fs::read_dir(&source_path).await?;
            while let Some(entry) = entries.next_entry().await? {
                pending.push((entry.path(), target.join(entry.file_name())));
            }
            continue;
        }
        let relative = source_path.strip_prefix(source).map_err(Error::internal)?;
        // The engine reads this credential from staging, and sockets have no
        // content that could be copied.
        if relative == Path::new(CLAUDE_CREDENTIALS)
            || relative
                .extension()
                .is_some_and(|extension| extension == "sock")
        {
            continue;
        }
        admit(credit, metadata.len().saturating_add(5120))?;
        replace_file(&source_path, &target).await?;
        if !relative.starts_with(FROZEN_SKILLS) {
            bindings.push(Binding {
                source: source_path,
                target,
                read_only: true,
            });
        }
    }
    Ok(bindings)
}

/// A link that an earlier workload left must not redirect a generated file.
async fn require_plain(directory: &Path) -> Result<()> {
    match tokio::fs::symlink_metadata(directory).await {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(Error::bad("Native runtime home was redirected.")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

async fn replace_file(source: &Path, target: &Path) -> Result<()> {
    match tokio::fs::symlink_metadata(target).await {
        Ok(metadata) if metadata.is_dir() => {
            return Err(Error::bad("Native configuration target is a directory."));
        }
        Ok(metadata) => {
            let mut permissions = metadata.permissions();
            if permissions.readonly() && metadata.is_file() {
                #[expect(
                    clippy::permissions_set_readonly_false,
                    reason = "Windows has a single read-only flag"
                )]
                permissions.set_readonly(false);
                tokio::fs::set_permissions(target, permissions).await?;
            }
            tokio::fs::remove_file(target).await?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    // Copying would also copy a read-only flag, which blocks renewals.
    let bytes = tokio::fs::read(source).await?;
    tokio::fs::write(target, bytes).await?;
    Ok(())
}

/// Emptied before every attempt.
pub(super) async fn reset_temporary(path: &PathBuf) -> Result<()> {
    remove(path).await?;
    private_dir(path).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::policy::Policy;

    fn credit(root: &Path) -> Shared {
        let admission =
            Admission::new(root, root, root, root, 1 << 40, &Policy::default()).unwrap();
        Arc::new(Mutex::new(Credit::new(admission, CancellationToken::new())))
    }

    #[tokio::test]
    async fn runtime_files_are_copied_without_credentials_or_sockets() {
        let root = tempfile::tempdir().unwrap();
        let (source, home) = (root.path().join("stage"), root.path().join("home"));
        for path in [".claude", ".agents/skills/new"] {
            std::fs::create_dir_all(source.join(path)).unwrap();
        }
        std::fs::create_dir_all(home.join(".agents/skills/old")).unwrap();
        std::fs::create_dir_all(home.join(".claude")).unwrap();
        std::fs::write(home.join(".claude/history"), b"kept").unwrap();
        std::fs::write(source.join(".claude/.credentials.json"), b"secret").unwrap();
        std::fs::write(source.join(".claude/settings.json"), b"{}").unwrap();
        std::fs::write(source.join(".claude/cairn-auth.sock"), b"").unwrap();
        std::fs::write(source.join(".agents/skills/new/SKILL.md"), b"skill").unwrap();

        let bindings = install_home(&source, &home, &credit(root.path()))
            .await
            .unwrap();
        assert_eq!(bindings.len(), 1);
        assert_eq!(
            bindings[0].target,
            home.join(".claude").join("settings.json")
        );
        assert!(home.join(".agents/skills/new/SKILL.md").exists());
        assert!(!home.join(".agents/skills/old").exists());
        assert!(!home.join(".claude/.credentials.json").exists());
        assert!(!home.join(".claude/cairn-auth.sock").exists());
        assert_eq!(
            std::fs::read(home.join(".claude/history")).unwrap(),
            b"kept"
        );
    }

    #[tokio::test]
    async fn a_stopped_attempt_admits_nothing() {
        let root = tempfile::tempdir().unwrap();
        let shared = credit(root.path());
        admit(&shared, 1000).unwrap();
        shared.lock().unwrap().stop.cancel();
        assert!(admit(&shared, 1).is_err());
    }
}
