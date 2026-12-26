//! Operator-approved project skills. The trust decision lives outside the
//! checkout. Only a freshly advertised base ref can select a cached tree.
use super::{Skills, bundle};
use crate::platform::os::unix::fs::PermissionsExt;
use crate::{
    capabilities::plugin_packages::Authority,
    error::{Error, Result},
    plugins::run_credentials::{self, GitAccess},
    project_git::{git, git_authorized},
    service::Service,
    validation::text,
};
use cairn_contracts::Project;
use futures_util::{
    FutureExt,
    future::{BoxFuture, Shared},
};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tempfile::TempDir;
use tokio::{fs, sync::Mutex};

#[derive(Clone, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Policy {
    origin: String,
    base_branch: String,
    #[serde(default)]
    local: BTreeMap<String, String>,
}

pub(crate) fn policy_path(s: &Service, project: &Project) -> PathBuf {
    s.config
        .data_dir
        .join("project-skills")
        .join(format!("{}.json", project.id))
}

async fn policy(s: &Service, project: &Project) -> Result<Option<Policy>> {
    let path = policy_path(s, project);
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

pub(crate) fn unavailable(scope: &str) -> Value {
    serde_json::json!({
        "name": "repository-unavailable",
        "scope": scope,
        "valid": false,
        "path": format!("repository:{scope}/"),
        "description": "Repository skills unavailable",
        "error": "Check the project's approved base branch, credentials and skill files.",
        "content": "",
    })
}

struct Tree {
    directory: Arc<TempDir>,
    authority: Authority,
    policy: Policy,
    commit: String,
}

type Slot = Arc<Mutex<Option<Arc<Tree>>>>;

#[derive(Default)]
pub(crate) struct Cache {
    trees: Mutex<HashMap<String, Slot>>,
    pending: Mutex<HashMap<(String, String), Refresh>>,
}

struct Refresh {
    started: Instant,
    revision: String,
    policy: Policy,
    ready: Shared<BoxFuture<'static, Result<Arc<Tree>>>>,
}

impl Cache {
    // A withdrawn message may never reach finish().
    pub async fn prune(&self) {
        self.pending
            .lock()
            .await
            .retain(|_, entry| entry.started.elapsed() < Duration::from_secs(120));
    }

    pub async fn finish(&self, chat: &str) {
        self.pending.lock().await.retain(|(id, _), _| id != chat);
    }

    // Never wait on Git under the scheduler's global tick lock. Keep each
    // resolved tree through the tick that can admit the entire selection.
    async fn poll(
        &self,
        s: &Service,
        chat: &str,
        project: &Project,
        policy: Policy,
    ) -> Result<Option<Arc<Tree>>> {
        let key = (chat.to_owned(), project.id.to_string());
        let mut pending = self.pending.lock().await;
        if pending
            .get(&key)
            .is_some_and(|job| job.policy != policy || job.revision != project.revision)
        {
            pending.remove(&key);
        }
        let job = pending.entry(key).or_insert_with(|| Refresh {
            started: Instant::now(),
            revision: project.revision.clone(),
            // Keep polling a queued lock even if this chat is paused or withdrawn.
            ready: tokio::spawn(refresh(s, project, policy.clone()))
                .map(|result| result.map_err(Error::internal)?)
                .boxed()
                .shared(),
            policy,
        });
        job.ready.clone().now_or_never().transpose()
    }
}

// Waiting clients can cancel before acquiring the slot. Once acquired,
// one bounded refresh can finish warming the tree even if the unscoped
// listing stops waiting. Every later request still verifies the remote ref.
fn refresh(
    s: &Service,
    project: &Project,
    policy: Policy,
) -> BoxFuture<'static, Result<Arc<Tree>>> {
    let service = s.clone();
    let project = project.clone();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    async move {
        let slot = service
            .skill_repositories
            .trees
            .lock()
            .await
            .entry(project.id.to_string())
            .or_default()
            .clone();
        let cached = tokio::time::timeout_at(deadline, slot.lock_owned())
            .await
            .map_err(|_| Error::gateway_timeout("Project skill refresh timed out."))?;
        // Keep credential discovery off the nested MCP dispatch stack.
        tokio::spawn(async move {
            tokio::time::timeout_at(deadline, Box::pin(load(&service, &project, policy, cached)))
                .await
                .map_err(|_| Error::gateway_timeout("Project skill refresh timed out."))?
        })
        .await
        .map_err(Error::internal)?
    }
    .boxed()
}

/// Repository selections belong to the run, including through wakeups and
/// provider switches. Activation also leaves already prepared local runs alone.
pub(crate) async fn prior(
    s: &Service,
    project: &Project,
    run: &Value,
) -> Result<Option<Vec<Value>>> {
    let scope = project.id.to_string();
    if run["emptyRepositorySkills"]
        .as_array()
        .is_some_and(|ids| ids.iter().any(|id| id == scope.as_str()))
    {
        return Ok(Some(Vec::new()));
    }
    let prefix = format!("repository:{scope}/");
    let skills = run["snapshot"]["skills"].as_array().into_iter().flatten();
    let mut previous: Vec<_> = skills
        .clone()
        .filter(|skill| text(skill, "path").starts_with(&prefix))
        .cloned()
        .collect();
    if previous.is_empty() {
        let file = policy_path(s, project);
        if !fs::try_exists(file).await? {
            return Ok(None);
        }
        if let Some(old) = crate::service::run_projects(run)
            .iter()
            .find(|p| p["id"] == scope)
        {
            let root = Path::new(text(old, "path")).join(".agents/skills");
            previous.extend(
                skills
                    .filter(|skill| Path::new(text(skill, "path")).starts_with(&root))
                    .cloned(),
            );
        }
    }
    for skill in &mut previous {
        skill["scope"] = scope.clone().into();
        skill["valid"] = true.into();
        if !skill["bundle"].is_string() {
            return Err(Error::bad("Missing frozen repository skill revision."));
        }
    }
    Ok(Some(previous))
}

/// Keep the directory alive even if another request observes a newer commit.
pub(crate) struct Catalog {
    pub skills: Skills,
    pub project: Option<PathBuf>,
    tree: Option<Arc<Tree>>,
}

impl Catalog {
    pub async fn open(s: &Service, project: Option<&Project>) -> Result<Self> {
        Ok(Self::resolve(s, project, None)
            .await?
            .expect("direct catalog reads wait for Git"))
    }

    pub async fn resolve(
        s: &Service,
        project: Option<&Project>,
        tick: Option<&str>,
    ) -> Result<Option<Self>> {
        let mut catalog = Self {
            skills: s.skills.clone(),
            project: project.map(|p| PathBuf::from(&p.settings.path)),
            tree: None,
        };
        if let Some(project) = project
            && let Some(policy) = policy(s, project).await?
        {
            let tree = if let Some(chat) = tick {
                let Some(tree) = s.skill_repositories.poll(s, chat, project, policy).await? else {
                    return Ok(None);
                };
                tree
            } else {
                refresh(s, project, policy).await?
            };
            tree.authority.recheck(s).await?;
            // Reuse the directory reader with a private root, never the editable checkout.
            catalog.skills.config.home = tree.directory.path().to_owned();
            catalog.project = None;
            catalog.tree = Some(tree);
        }
        Ok(Some(catalog))
    }

    pub fn repository_root(&self, scope: &str) -> Option<String> {
        self.tree
            .as_ref()
            .map(|tree| format!("repository:{scope}/{}/skills", tree.commit))
    }

    pub fn authority(&self) -> Option<Authority> {
        self.tree.as_ref().map(|tree| tree.authority.clone())
    }

    pub fn tracked(&self) -> bool {
        self.tree.is_some()
    }

    pub async fn list(&self, scope: &str) -> Result<Vec<Value>> {
        let mut items = self.skills.list(scope, self.project.as_deref()).await?;
        if let Some(root) = self.repository_root(scope) {
            for skill in &mut items {
                let name = text(skill, "name");
                if skill["valid"] != true {
                    return Err(Error::bad(format!("Invalid repository skill {name}.")));
                }
                skill["path"] = format!("{root}/{name}/SKILL.md").into();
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

async fn load(
    s: &Service,
    project: &Project,
    policy: Policy,
    mut cached: tokio::sync::OwnedMutexGuard<Option<Arc<Tree>>>,
) -> Result<Arc<Tree>> {
    let (credentials, authority) = run_credentials::skill_fetch(s, project).await?;
    let branch = format!("refs/heads/{}", policy.base_branch);
    git(&s.config, &[], &["check-ref-format", &branch]).await?;
    let refs = git_authorized(
        &s.config,
        &credentials,
        &["ls-remote", "--refs", "--", &policy.origin, &branch],
        || authority.recheck(s),
    )
    .await?;
    authority.recheck(s).await?;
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
        return Ok(Arc::new(Tree {
            directory: tree.directory.clone(),
            authority,
            policy,
            commit,
        }));
    }

    let directory = tempfile::Builder::new()
        .prefix("project-skills-")
        .tempdir_in(&s.config.data_dir)?;
    let root = directory.path().join(".agents");
    super::private_dir(&root).await?;
    extract(s, &credentials, &authority, &policy.origin, &commit, &root).await?;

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
    authority.recheck(s).await?;
    let tree = Arc::new(Tree {
        directory: Arc::new(directory),
        authority,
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
    authority: &Authority,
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
    git_authorized(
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
        || authority.recheck(s),
    )
    .await?;
    // Bound the listing independently of the size of unrelated .agents data.
    // 240 path bytes plus header, object ID and terminator fit in 320 bytes.
    let mut command = crate::process::command(
        "git",
        &[],
        &crate::process::Environment::default(),
        Some(bare.path()),
    );
    command.args([
        "ls-tree",
        "-rz",
        &format!("{commit}:.agents"),
        "--",
        "skills",
        "references",
        "scripts",
        "lib",
    ]);
    let listing =
        crate::process::bounded_output(command, Duration::from_secs(10), bundle::FILES * 320)
            .await?;
    if !listing.success {
        return Err(Error::bad("Unable to read the project skill tree."));
    }
    let tree = listing.stdout;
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
    git_authorized(config, credentials, &fetch, || authority.recheck(s)).await?;
    authority.recheck(s).await?;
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
