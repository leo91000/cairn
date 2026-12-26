//! Workspaces, homes and mounts an agent run executes with.
mod home;
mod prepared;
mod restore;
mod sandbox;
mod workspace;

#[cfg(windows)]
use crate::platform::os::unix::fs::OpenOptionsExt as _;
pub use prepared::{Backend, Mount, Prepared, Workspace, WorkspaceKind};
pub use sandbox::Sandbox;

use crate::{
    auth::token,
    config::Config,
    error::{Error, Result},
    plugins::run_credentials::RunCredentials,
    service::{isolated, policy, run_projects},
    skills::{atomic_write, private_dir},
    validation::text,
};
use serde_json::Value;
use std::path::{Path, PathBuf};
pub(crate) use workspace::PRIVATE_STATE;

/// Guest home directory of an isolated execution.
const GUEST_HOME: &str = "/home/node";

/// Explicit access to remote nodes uses private VMs even on a control-only master.
pub fn uses_vm(run: &Value, config: &Config) -> bool {
    let access = policy(&run["snapshot"]["agent"]);
    let remote_nodes = access["nodes"]
        .as_array()
        .is_some_and(|nodes| nodes.iter().any(|node| node != crate::nodes::LOCAL_NODE_ID));
    access["backend"] == "native"
        || !config.runner_url.is_empty()
        || access["nodes"].is_null()
        || remote_nodes
}

pub async fn secret(directory: &Path, name: &str) -> Result<String> {
    use tokio::io::AsyncWriteExt;
    let file = directory.join(name);
    match tokio::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&file)
        .await
    {
        Ok(mut output) => {
            output
                .write_all(token().as_bytes())
                .await
                .map_err(Error::io_at("write secret file", &file))?;
            output
                .sync_all()
                .await
                .map_err(Error::io_at("sync secret file", &file))?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(Error::io_at("create secret file", &file)(error)),
    }
    Ok(tokio::fs::read_to_string(&file)
        .await
        .map_err(Error::io_at("read secret file", &file))?
        .trim()
        .to_owned())
}

fn run_directory(run: &Value, config: &Config) -> PathBuf {
    config.data_dir.join("runs").join(text(run, "chatId"))
}

pub(crate) fn is_workspace_generation(name: &str) -> bool {
    name == "workspace"
        || name
            .strip_prefix("workspace-")
            .is_some_and(|suffix| !suffix.is_empty())
}

/// Validate the active plan's manager-side project path before mapping it onto a node.
pub(crate) fn project_seed_path(root: &Path, plan: &Value, project: &str) -> Result<PathBuf> {
    crate::validation::uuid(project)?;
    let project_root = Path::new(text(plan, "projectRoot"));
    let managed = project_root
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(is_workspace_generation);
    if !project_root.has_root() || project_root.parent() != Some(root) || !managed {
        return Err(Error::bad("Project seed is outside this run's workspace."));
    }
    Ok(project_root.join(project))
}

/// Open only a canonical immutable host seed, never a redirected guest workspace.
pub(crate) async fn project_seed_source(
    root: &Path,
    plan: &Value,
    project: &str,
) -> Result<PathBuf> {
    let source = project_seed_path(root, plan, project)?;
    if tokio::fs::canonicalize(&source)
        .await
        .map_err(Error::io_at("resolve project seed", &source))?
        != source
    {
        return Err(Error::bad("Project seed changed location."));
    }
    Ok(source)
}

/// Workspace mounts follow the agent's read-only sandbox.
fn read_only_workspaces(run: &Value) -> bool {
    Sandbox::is_read_only(&policy(&run["snapshot"]["agent"])["sandbox"])
}

/// Prepare an immutable host seed. Guest working files are never copied back or replaced.
pub async fn project_seed(
    run: &Value,
    project: &Value,
    config: &Config,
    root: &Path,
    credentials: &RunCredentials,
) -> Result<Value> {
    let entry = workspace::seed(run, project, config, root, credentials, None).await?;
    Ok(serde_json::to_value(entry)?)
}

pub(crate) async fn project_seed_authorized(
    run: &Value,
    project: &Value,
    config: &Config,
    root: &Path,
    credentials: &RunCredentials,
    authorization: &crate::plugins::run_credentials::Authorization,
) -> Result<Value> {
    let entry =
        workspace::seed(run, project, config, root, credentials, Some(authorization)).await?;
    Ok(serde_json::to_value(entry)?)
}

pub async fn prepare(
    run: &Value,
    config: &Config,
    credentials: &RunCredentials,
    account_home: Option<&Path>,
    generation: Option<&str>,
) -> Result<Value> {
    let prepared = prepare_execution(run, config, credentials, account_home, generation).await?;
    Ok(serde_json::to_value(prepared)?)
}

pub async fn prepare_execution(
    run: &Value,
    config: &Config,
    credentials: &RunCredentials,
    account_home: Option<&Path>,
    generation: Option<&str>,
) -> Result<Prepared> {
    prepare_execution_with(
        run,
        config,
        credentials,
        account_home,
        generation,
        None,
        None,
    )
    .await
}

/// Files created by this preparation alone, until the checkpoint owns them.
#[derive(Default)]
pub(crate) struct UnpublishedSeed {
    root: Option<PathBuf>,
    worktrees: std::sync::Mutex<Vec<Value>>,
}

impl UnpublishedSeed {
    pub(crate) async fn discard(
        self,
        service: &crate::service::Service,
        run: &Value,
    ) -> Result<()> {
        let worktrees = self.worktrees.into_inner().unwrap();
        crate::conversation_deletion::detach_retired_worktrees(
            service,
            text(run, "chatId"),
            &worktrees,
            &run_projects(run),
        )
        .await?;

        if let Some(root) = self.root
            && tokio::fs::try_exists(&root).await?
        {
            if tokio::fs::canonicalize(&root)
                .await
                .map_err(Error::io_at("resolve unpublished workspace", &root))?
                != root
            {
                return Err(Error::bad("Invalid unpublished workspace path."));
            }
            tokio::fs::remove_dir_all(&root)
                .await
                .map_err(Error::io_at("remove unpublished workspace", &root))?;
        }
        Ok(())
    }
}

pub(crate) async fn prepare_authorized(
    run: &Value,
    config: &Config,
    credentials: &RunCredentials,
    account_home: Option<&Path>,
    generation: Option<&str>,
    authorization: &crate::plugins::run_credentials::Authorization,
    seed: &mut UnpublishedSeed,
) -> Result<Value> {
    let prepared = prepare_execution_with(
        run,
        config,
        credentials,
        account_home,
        generation,
        Some(authorization),
        Some(seed),
    )
    .await?;
    Ok(serde_json::to_value(prepared)?)
}

async fn prepare_execution_with(
    run: &Value,
    config: &Config,
    credentials: &RunCredentials,
    account_home: Option<&Path>,
    generation: Option<&str>,
    authorization: Option<&crate::plugins::run_credentials::Authorization>,
    mut seed: Option<&mut UnpublishedSeed>,
) -> Result<Prepared> {
    if let Some(authorization) = authorization {
        authorization.recheck().await?;
    }
    let directory = run_directory(run, config);
    let microvm = uses_vm(run, config);
    let is_isolated = microvm || isolated(&run["snapshot"]["agent"]);
    if let Some(seed) = run.get("delegatedProject")
        && (!microvm || seed["project"] != run["snapshot"]["task"]["projectId"])
    {
        return Err(Error::conflict(
            "A delegated project snapshot requires its selected project in a managed Linux workspace.",
        ));
    }
    if is_isolated && !microvm {
        return Err(Error::unavailable(
            "Isolated runner is not configured. This agent will not fall back to shared execution.",
        ));
    }
    let root =
        directory.join(generation.map_or_else(|| "workspace".into(), |g| format!("workspace-{g}")));
    if let Some(seed) = seed.as_deref_mut() {
        if let Some(generation) = generation {
            crate::validation::uuid(generation)?;
        }
        private_dir(&directory).await?;
        match tokio::fs::create_dir(&root).await {
            Ok(()) => seed.root = Some(root.clone()),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(Error::io_at("create workspace", &root)(error)),
        }
    }
    private_dir(&root).await?;
    // A VM starts with its task project; others are opened on demand.
    let projects = run_projects(run)
        .into_iter()
        .filter(|project| !microvm || project["id"] == run["snapshot"]["task"]["projectId"])
        .collect::<Vec<_>>();
    let single = projects.len() == 1;
    let read_only = read_only_workspaces(run);
    // Only a native node can start from the archive. An unplaced run may still
    // go elsewhere, and then expands its pin before the runner plan is written.
    let backend = &policy(&run["snapshot"]["agent"])["backend"];
    let context = workspace::ProjectContext {
        config,
        authorization,
        seed: seed.as_deref(),
        pin_archive: microvm && (backend == "native" || backend == "auto"),
    };
    let checkouts = async {
        let mut workspaces = Vec::new();
        for project in &projects {
            workspaces.push(
                workspace::prepare_project(
                    run,
                    project,
                    context,
                    &root,
                    single,
                    generation,
                    credentials,
                )
                .await?,
            );
        }
        Ok::<_, Error>(workspaces)
    };
    let home = directory.join("home");
    let home_setup = async {
        if !is_isolated {
            return Ok(Vec::new());
        }
        let skills = home::prepare_home(run, &home, config, credentials, account_home).await?;
        if let Some(authorization) = authorization {
            authorization.recheck().await?;
        }
        Ok::<_, Error>(skills)
    };
    // The private home does not depend on the checkout. Prepare it during the
    // remote lookup, and let both settle: dropping either would leave its
    // blocking file work running in a directory the caller may discard.
    let (workspaces, skills) = tokio::join!(Box::pin(checkouts), Box::pin(home_setup));
    let workspaces = workspaces?;
    let skills = skills?;
    let mut mounts = Vec::new();
    if is_isolated {
        mounts.extend(
            workspaces
                .iter()
                .map(|entry| Mount::same(&entry.path, read_only)),
        );
    }
    let cwd = match workspaces.as_slice() {
        [only] => only.path.clone(),
        _ => root.clone(),
    };
    let output_directory = directory.join("output");
    private_dir(&output_directory).await?;
    let output = output_directory.join("result.md");
    if !is_isolated {
        return Ok(Prepared {
            project_root: None,
            cwd,
            output,
            workspaces,
            isolated: false,
            mounts,
            skills: home::frozen_skills(run, config).await?,
            backend: None,
        });
    }
    mounts.insert(0, Mount::same(&root, false));
    mounts.push(Mount::new(&home, GUEST_HOME, false));
    mounts.push(Mount::same(&output_directory, false));
    // Hide repository-provided provider state behind an empty read-only directory.
    // A pinned archive was checked to hold none.
    let empty = directory.join("empty");
    private_dir(&empty).await?;
    for workspace in &workspaces {
        for relative in PRIVATE_STATE {
            let target = workspace.path.join(relative);
            if tokio::fs::try_exists(&target).await? {
                mounts.push(Mount::new(&empty, target, true));
            }
        }
    }
    Ok(Prepared {
        project_root: Some(root),
        cwd,
        output,
        workspaces,
        isolated: true,
        mounts,
        skills: Value::Array(skills),
        backend: Some(
            if crate::native::policy::native(&run["snapshot"]["agent"]) {
                Backend::Native
            } else {
                Backend::Firecracker
            },
        ),
    })
}

pub async fn codex_home(config: &Config, home: &Path) -> Result<()> {
    private_dir(home).await?;
    let source = config.home.join(".codex");
    for file in ["config.toml", "AGENTS.md"] {
        match tokio::fs::read(source.join(file)).await {
            Ok(bytes) => atomic_write(&home.join(file), &bytes).await?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e.into()),
        }
    }
    for directory in ["rules", "skills", "plugins"] {
        if !tokio::fs::try_exists(source.join(directory)).await? {
            continue;
        }
        match crate::platform::fs::symlink_async(source.join(directory), home.join(directory)).await
        {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

pub async fn restore(
    run: &Value,
    prepared: Value,
    config: &Config,
    credentials: &RunCredentials,
) -> Result<Value> {
    restore::restore(run, prepared, config, credentials, None).await
}

pub(crate) async fn restore_authorized(
    run: &Value,
    prepared: Value,
    config: &Config,
    credentials: &RunCredentials,
    authorization: &crate::plugins::run_credentials::Authorization,
) -> Result<Value> {
    restore::restore(run, prepared, config, credentials, Some(authorization)).await
}

pub(crate) use home::run_credentials;
pub use home::{clear_run_credentials, credential_files};

#[cfg(test)]
mod seed_source_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn project_seed_paths_reject_invalid_roots_and_project_ids() {
        let directory = Path::new("/runs");
        let root = directory.join("run");
        let project = crate::config::id();

        for project_root in [
            PathBuf::new(),
            PathBuf::from("workspace"),
            root.clone(),
            root.join("home"),
            root.join("workspace-"),
            root.join("workspace/../workspace-fdeab5b6"),
            directory.join("another-run/workspace"),
        ] {
            assert!(
                project_seed_path(&root, &json!({ "projectRoot": project_root }), &project)
                    .is_err()
            );
        }
        assert!(
            project_seed_path(
                Path::new("run"),
                &json!({ "projectRoot": "run/workspace" }),
                &project,
            )
            .is_err()
        );
        assert!(
            project_seed_path(
                &root,
                &json!({ "projectRoot": root.join("workspace") }),
                "../home"
            )
            .is_err()
        );
    }

    #[tokio::test]
    async fn project_seed_sources_are_scoped_to_the_current_managed_generation() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("run");
        let project = crate::config::id();
        for name in ["workspace", "workspace-fdeab5b6"] {
            let project_root = root.join(name);
            let source = project_root.join(&project);
            std::fs::create_dir_all(&source).unwrap();
            assert_eq!(
                project_seed_source(&root, &json!({ "projectRoot": project_root }), &project)
                    .await
                    .unwrap(),
                source
            );
        }

        let workspace = root.join("workspace-symlink");
        crate::platform::os::unix::fs::symlink(root.join("workspace"), &workspace).unwrap();
        assert!(
            project_seed_source(&root, &json!({ "projectRoot": workspace }), &project)
                .await
                .is_err()
        );

        let project_root = root.join("workspace-project-symlink");
        std::fs::create_dir(&project_root).unwrap();
        crate::platform::os::unix::fs::symlink(
            root.join("workspace").join(&project),
            project_root.join(&project),
        )
        .unwrap();
        assert!(
            project_seed_source(&root, &json!({ "projectRoot": project_root }), &project)
                .await
                .is_err()
        );
    }
}
