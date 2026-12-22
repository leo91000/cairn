//! Operator-approved project skills. The trust decision lives outside the
//! checkout. Only a freshly advertised base ref can select a cached tree.
use super::{Skills, bundle};
use crate::{
    error::{Error, Result},
    plugins::run_credentials::{self, GitAccess},
    project_git::git,
    service::Service,
    validation::text,
};
use cairn_contracts::Project;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tempfile::TempDir;
use tokio::{fs, sync::Mutex};

#[derive(Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Policy {
    origin: String,
    base_branch: String,
    #[serde(default)]
    local: BTreeMap<String, String>,
}

async fn policy(s: &Service, project: &Project) -> Result<Option<Policy>> {
    let path = s
        .config
        .data_dir
        .join("project-skills")
        .join(format!("{}.json", project.id));
    match fs::symlink_metadata(&path).await {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(metadata) if metadata.is_file() => {}
        _ => {
            return Err(Error::bad(
                "Project skill policy must be a readable regular file.",
            ));
        }
    }
    let policy: Policy = serde_json::from_str(&super::small_file(&path).await?)
        .map_err(|_| Error::bad("Invalid project skill policy."))?;
    if project.settings.source_mode != "remote"
        || project.origin != policy.origin
        || !policy.origin.starts_with("https://")
        || project.settings.base_branch != policy.base_branch
    {
        return Err(Error::conflict(
            "Project skills require the approved HTTPS origin and base branch.",
        ));
    }
    Ok(Some(policy))
}

pub(crate) async fn require_writable(s: &Service, project: &Project) -> Result<()> {
    if policy(s, project).await?.is_some() {
        return Err(Error::conflict(
            "Repository skills are read-only. Edit the project base branch or update the operator policy.",
        ));
    }
    Ok(())
}

struct Tree {
    directory: TempDir,
    policy: Policy,
    commit: String,
}

type Slot = Arc<Mutex<Option<Arc<Tree>>>>;

#[derive(Default)]
pub(crate) struct Cache(Mutex<HashMap<String, Slot>>);

/// Keep the directory alive even if another request observes a newer commit.
pub(crate) struct Catalog {
    pub skills: Skills,
    pub project: Option<PathBuf>,
    tree: Option<Arc<Tree>>,
}

impl Catalog {
    pub async fn open(s: &Service, project: Option<&Project>) -> Result<Self> {
        let mut catalog = Self {
            skills: s.skills.clone(),
            project: project.map(|p| PathBuf::from(&p.settings.path)),
            tree: None,
        };
        if let Some(project) = project
            && let Some(policy) = policy(s, project).await?
        {
            let tree =
                tokio::time::timeout(Duration::from_secs(60), Box::pin(load(s, project, policy)))
                    .await
                    .map_err(|_| Error::gateway_timeout("Project skill refresh timed out."))??;
            if s.get_project(&project.id.to_string()).await?.revision != project.revision {
                return Err(Error::conflict("Project changed while refreshing skills."));
            }
            // Reuse the directory reader with a private root, never the editable checkout.
            catalog.skills.config.home = tree.directory.path().to_owned();
            catalog.project = None;
            catalog.tree = Some(tree);
        }
        Ok(catalog)
    }

    pub fn tracked(&self) -> bool {
        self.tree.is_some()
    }

    pub async fn list(&self, scope: &str) -> Result<Vec<Value>> {
        let mut items = self.skills.list(scope, self.project.as_deref()).await?;
        if let Some(tree) = &self.tree {
            for skill in &mut items {
                let name = text(skill, "name");
                if skill["valid"] != true {
                    return Err(Error::bad(format!("Invalid repository skill {name}.")));
                }
                skill["path"] =
                    format!("repository:{scope}/{}/skills/{name}/SKILL.md", tree.commit).into();
            }
        }
        Ok(items)
    }

    /// The bundle contains shared files once and exactly the granted skill
    /// directories. All its snapshot entries point to that same revision.
    pub async fn freeze(&self, selected: &mut [Value]) -> Result<()> {
        let Some(tree) = &self.tree else {
            return Ok(());
        };
        if selected.is_empty() {
            return Ok(());
        }
        let root = tree.directory.path().join(".agents");
        let (revision, files) = bundle::read_filtered(&root, |path| {
            path.strip_prefix("skills/").is_none_or(|relative| {
                relative
                    .split_once('/')
                    .is_some_and(|(name, _)| selected.iter().any(|skill| skill["name"] == name))
            })
        })
        .await?;
        let store = self.skills.config.data_dir.join("skill-bundles");
        let target = store.join(&revision);
        if !fs::try_exists(&target).await? {
            super::private_dir(&store).await?;
            super::publish_bundle(&store, target, files).await?;
        }
        for skill in selected {
            skill["bundle"] = revision.clone().into();
        }
        Ok(())
    }
}

async fn load(s: &Service, project: &Project, policy: Policy) -> Result<Arc<Tree>> {
    let slot = s
        .skill_repositories
        .0
        .lock()
        .await
        .entry(project.id.to_string())
        .or_default()
        .clone();
    let mut cached = slot.lock().await;
    let credentials = run_credentials::fetch(s, None, &serde_json::to_value(project)?).await?;
    let branch = format!("refs/heads/{}", policy.base_branch);
    git(&s.config, &[], &["check-ref-format", &branch]).await?;
    let refs = git(
        &s.config,
        &credentials,
        &["ls-remote", "--refs", "--", &policy.origin, &branch],
    )
    .await?;
    let commit = refs
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .find(|(hash, name)| *name == branch && valid_hash(hash))
        .map(|(hash, _)| hash.to_owned())
        .ok_or_else(|| Error::bad("Project skill base branch is missing."))?;
    if let Some(tree) = cached.as_ref()
        && tree.commit == commit
        && tree.policy == policy
    {
        return Ok(tree.clone());
    }

    let directory = tempfile::Builder::new()
        .prefix("project-skills-")
        .tempdir_in(&s.config.data_dir)?;
    let root = directory.path().join(".agents");
    super::private_dir(&root).await?;
    extract(s, &credentials, &policy.origin, &commit, &root).await?;

    // A project-local extension must match the exact operator-approved bundle.
    // Never use an untracked or PR-edited file just because the name matches.
    if !policy.local.is_empty() {
        let local = s
            .skills
            .root(Some(Path::new(&project.settings.path)))
            .await?;
        for (name, expected) in &policy.local {
            super::name(name)?;
            let source = local.join(name);
            let target = root.join("skills").join(name);
            if !fs::symlink_metadata(&source).await?.is_dir() || fs::try_exists(&target).await? {
                return Err(Error::conflict(
                    "Local skill directory missing, redirected or also present upstream.",
                ));
            }
            let entries = bundle::scan(&source).await?;
            super::check_sizes(entries.iter().map(|entry| entry.size))?;
            let (revision, files) = bundle::read_all(&source).await?;
            if revision != *expected {
                return Err(Error::conflict(format!(
                    "Local skill {name} differs from its approved revision."
                )));
            }
            for (file, bytes) in files {
                write(
                    &root,
                    &format!("skills/{name}/{}", file.path),
                    &bytes,
                    file.executable,
                )
                .await?;
            }
        }
    }
    let entries = bundle::scan(&root).await?;
    super::check_sizes(entries.iter().map(|entry| entry.size))?;
    let tree = Arc::new(Tree {
        directory,
        policy,
        commit,
    });
    *cached = Some(tree.clone());
    Ok(tree)
}

fn valid_hash(value: &str) -> bool {
    matches!(value.len(), 40 | 64) && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

async fn write(root: &Path, path: &str, bytes: &[u8], executable: bool) -> Result<()> {
    bundle::path(path)?;
    super::private_dir(root.join(path).parent().unwrap()).await?;
    let target = root.join(path);
    fs::write(&target, bytes).await?;
    fs::set_permissions(
        target,
        std::fs::Permissions::from_mode(bundle::mode(executable)),
    )
    .await?;
    Ok(())
}

/// Fetch trees first, then only the visible skill and resource blobs. No
/// checkout, filters, submodules, worktree configuration or local refs.
async fn extract(
    s: &Service,
    credentials: &[GitAccess],
    origin: &str,
    commit: &str,
    root: &Path,
) -> Result<()> {
    let bare = tempfile::tempdir()?;
    let dir = bare
        .path()
        .to_str()
        .ok_or_else(|| Error::bad("Invalid Git directory."))?;
    let config = &s.config;
    git(config, &[], &["init", "--bare", dir]).await?;
    git(
        config,
        credentials,
        &[
            "-C",
            dir,
            "fetch",
            "--no-tags",
            "--depth=1",
            "--filter=blob:none",
            "--",
            origin,
            commit,
        ],
    )
    .await?;
    let tree = git(
        config,
        &[],
        &["-C", dir, "ls-tree", "-rz", &format!("{commit}:.agents")],
    )
    .await?;
    let mut files = Vec::new();
    let mut fetch = vec!["-C", dir, "fetch", "--no-tags", "--depth=1", "--", origin];
    for line in tree.split_terminator('\0') {
        let Some((header, path)) = line.split_once('\t') else {
            return Err(Error::bad("Invalid project skill tree."));
        };
        if !super::visible(path) {
            continue;
        }
        let folder = path.split('/').next().unwrap_or_default();
        if !matches!(folder, "skills" | "references" | "scripts" | "lib") {
            continue;
        }
        bundle::path(path)?;
        if path.ends_with("/SKILL.md")
            && !matches!(
                path.split('/').collect::<Vec<_>>().as_slice(),
                ["skills", _, "SKILL.md"]
            )
        {
            return Err(Error::bad(
                "Place skill manifests directly under skills/<name>.",
            ));
        }
        let Some((mode, hash)) = header.split_once(" blob ") else {
            return Err(Error::bad("Project skills require regular files."));
        };
        if !matches!(mode, "100644" | "100755") || !valid_hash(hash) || path.contains('\u{fffd}') {
            return Err(Error::bad(
                "Project skills require regular files with UTF-8 paths.",
            ));
        }
        files.push((path, mode == "100755", hash));
        fetch.push(hash);
    }
    super::check_sizes(files.iter().map(|_| 0))?;
    if !files.iter().any(|(path, _, _)| path.ends_with("/SKILL.md")) {
        return Err(Error::bad("The base branch has no project skills."));
    }
    git(config, credentials, &fetch).await?;
    let mut total = 0;
    for (path, executable, hash) in files {
        let mut child = tokio::process::Command::new("git")
            .args(["-C", dir, "cat-file", "blob", hash])
            .env_clear()
            .env("GIT_NO_LAZY_FETCH", "1")
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true)
            .spawn()?;
        let bytes =
            crate::process::read_bounded(child.stdout.take().unwrap(), bundle::FILE_BYTES as usize)
                .await?;
        total += bytes.len() as u64;
        if !child.wait().await?.success() || total > bundle::BUNDLE_BYTES {
            return Err(Error::bad("Missing or oversized project skill data."));
        }
        write(root, path, &bytes, executable).await?;
    }
    Ok(())
}
