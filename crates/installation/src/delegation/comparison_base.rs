//! A comparison pins a single authorized branch tip before admitting either
//! candidate. Preparation of either workspace (including retries after a
//! restart) reads only the captured objects, never the moving branch.
pub(crate) mod preparations;

use super::snapshot;
use crate::{
    authorization::Authorization,
    capabilities::plugin_packages::Authority,
    error::{Error, Result},
    plugins::run_credentials::{self, GitAccess},
    project_git,
    service::{Service, allowed, normalize_origin, policy},
    skills::{private_dir, workspace},
    store::Db,
};
use cairn_contracts::Project;
use serde_json::{Value, json};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

static TRANSFERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

pub(crate) struct Base {
    authority: run_credentials::Authorization,
    snapshot: snapshot::Pending,
    commit: String,
}

impl Base {
    /// Last operation in the transaction registering both delegated chats.
    pub(crate) fn install(self, db: &Db<'_>, children: [&str; 2]) -> Result<()> {
        self.authority.authorize_in(db)?;
        self.snapshot.commit_comparison(db, children, self.commit)
    }
}

struct Source {
    authority: run_credentials::Authorization,
    credentials: Vec<GitAccess>,
    repository: String,
    commit: String,
}

fn stale() -> Error {
    Error::conflict("The project branch changed. Preview the comparison again.")
}

async fn source(
    s: &Service,
    agent: &Value,
    project: &Project,
    authority: Authorization,
) -> Result<Source> {
    let access = policy(agent);
    if access["delegation"] != true || !allowed(&access["projects"], &project.id.to_string()) {
        return Err(Error::forbidden(
            "This agent cannot delegate work on that project.",
        ));
    }
    if !crate::execution::uses_vm(&json!({ "snapshot": { "agent": agent } }), &s.config)
        || crate::execution::Sandbox::is_read_only(&access["sandbox"])
    {
        return Err(Error::bad(
            "Model comparison requires a writable managed Linux workspace.",
        ));
    }

    let authority = authority.for_service(s);
    authority.recheck().await?;
    let path = workspace(Path::new(&project.settings.path), &s.config.workspace_roots).await?;
    if path != Path::new(&project.settings.path) || !path.join(".git").try_exists()? {
        return Err(Error::bad(
            "Select a registered Git project for comparison.",
        ));
    }

    let check = authority.clone();
    let caller = Authority::default()
        .with_guard(move |db| check.check_local(db))
        .with_recheck_guard(move |_| {
            let authority = authority.clone();
            Box::pin(async move { authority.recheck().await })
        });
    let selected = serde_json::to_value(project)?;
    let (credentials, authority) =
        run_credentials::for_project(s, agent, &selected, caller).await?;
    authority.recheck().await?;

    let origin = if project.settings.source_mode == "local" {
        None
    } else {
        let origin = project_git::origin(&path, &s.config).await;
        if normalize_origin(origin.as_deref().unwrap_or_default()) != project.origin {
            return Err(stale());
        }
        origin
    };

    let (commit, repository) = match origin {
        Some(origin) => {
            project_git::branch_tip(&origin, &selected, &s.config, &credentials, || {
                authority.recheck()
            })
            .await?
        }
        None => (
            project_git::local_branch_revision(&path, &selected, &s.config).await?,
            project.settings.path.clone(),
        ),
    };
    authority.recheck().await?;
    if !matches!(commit.len(), 40 | 64) || !snapshot::digest(&commit, commit.len()) {
        return Err(Error::bad("The comparison branch has no valid Git commit."));
    }
    Ok(Source {
        authority,
        credentials,
        repository,
        commit,
    })
}

pub(crate) async fn resolve(
    s: &Service,
    agent: &Value,
    project: &Project,
    authority: Authorization,
) -> Result<String> {
    Ok(source(s, agent, project, authority).await?.commit)
}

pub(crate) async fn prepare(
    s: &Service,
    agent: &Value,
    project: &Project,
    authority: Authorization,
    expected: &str,
) -> Result<Base> {
    let _transfer = tokio::time::timeout(Duration::from_secs(30), TRANSFERS.acquire())
        .await
        .map_err(|_| {
            Error::too_many_requests(
                "Comparison preparation is busy. Retry when a transfer finishes.",
            )
        })?
        .map_err(Error::internal)?;
    let source = source(s, agent, project, authority).await?;
    if source.commit != expected {
        return Err(stale());
    }

    let directory = snapshot::directory(&s.config);
    private_dir(&directory).await?;
    let staging = tempfile::tempdir()?;
    let target = staging
        .path()
        .to_str()
        .ok_or_else(|| Error::bad("Invalid checkout path."))?;
    let branch = &project.settings.base_branch;

    // --no-local also makes --depth effective for a filesystem source. No
    // checkout, templates, credentials, remotes or source config enter the pack.
    project_git::git_with_lazy_fetch(
        &s.config,
        &source.credentials,
        &[
            "clone",
            "--no-local",
            "--depth=1",
            "--no-checkout",
            "--no-tags",
            "--template=",
            "--single-branch",
            "--branch",
            branch,
            "--",
            &source.repository,
            target,
        ],
        false,
        || source.authority.recheck(),
    )
    .await?;
    // --branch can resolve a tag if the branch disappeared mid-clone.
    let actual = project_git::git(
        &s.config,
        &[],
        &[
            "-C",
            target,
            "show-ref",
            "--hash",
            "--verify",
            &format!("refs/heads/{branch}"),
        ],
    )
    .await?;
    if actual != expected {
        return Err(stale());
    }

    source.authority.recheck().await?;
    let pack = tempfile::NamedTempFile::new_in(&directory)?;
    write_pack(staging.path(), &pack, expected).await?;
    source.authority.recheck().await?;
    Ok(Base {
        authority: source.authority,
        snapshot: snapshot::Pending::new(pack, &project.id.to_string(), &project.revision, &[])?,
        commit: source.commit,
    })
}

async fn write_pack(checkout: &Path, file: &tempfile::NamedTempFile, commit: &str) -> Result<()> {
    let mut child = snapshot::git_command(
        checkout,
        &["pack-objects", "--stdout", "--revs", "--threads=2"],
        Stdio::piped(),
    )
    .stdout(Stdio::piped())
    .spawn()?;
    let operation = async {
        let mut input = child.stdin.take().expect("piped input");
        input.write_all(format!("{commit}\n").as_bytes()).await?;
        drop(input);

        let mut bytes = child
            .stdout
            .take()
            .expect("piped output")
            .take(snapshot::MAX_BYTES + 1);
        let mut pack = tokio::fs::File::from_std(file.reopen()?);
        if tokio::io::copy(&mut bytes, &mut pack).await? > snapshot::MAX_BYTES {
            return Err(Error::too_large(
                "The comparison Git snapshot exceeds 128 MiB.",
            ));
        }
        if !child.wait().await?.success() {
            return Err(Error::bad(
                "Could not capture all Git objects for the comparison.",
            ));
        }
        pack.sync_all().await?;
        Ok(())
    };
    tokio::time::timeout(Duration::from_secs(60), operation)
        .await
        .map_err(|_| Error::gateway_timeout("Timed out capturing the comparison branch."))?
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::{
        agent_fixture::StoreAgentFixture,
        common::{config, git, managed_codex_home},
        config::id,
        execution::prepare_execution,
        plugins::run_credentials::RunCredentials,
    };
    use std::{fs, path::PathBuf, sync::Arc};

    pub(in crate::delegation) struct Fixture {
        root: tempfile::TempDir,
        pub(in crate::delegation) s: Arc<Service>,
        pub(in crate::delegation) agent: Value,
        pub(in crate::delegation) project: Project,
    }

    impl Fixture {
        pub(in crate::delegation) async fn new(mode: &str) -> Self {
            let root = tempfile::tempdir().unwrap();
            let config = crate::config::Config {
                runner_url: "http://unused-runner:4311".into(),
                ..config(root.path())
            };
            managed_codex_home(&config.home);

            let remote = root.path().join("remote");
            fs::create_dir(&remote).unwrap();
            git(&remote, &["init", "-b", "main"]);
            commit(&remote, "registered");
            git(root.path(), &["clone", "--no-local", "remote", "source"]);
            commit(&remote, "remote");
            let source = root.path().join("source");
            fs::write(source.join("file"), "private edit").unwrap();

            let s = Service::new(config).await.unwrap();
            s.store
                .set(
                    "codex-models:",
                    json!({
                        "checkedAt": crate::config::now(),
                        "models": [{
                            "model": "gpt-5.4",
                            "supportedReasoningEfforts": [
                                {"reasoningEffort": "medium"},
                                {"reasoningEffort": "high"},
                            ],
                            "serviceTiers": [{"id": "priority"}],
                        }],
                    }),
                    None,
                )
                .await
                .unwrap();
            let input = serde_json::from_value(json!({
                "settings": { "name": "Git comparison", "path": source, "sourceMode": mode },
            }))
            .unwrap();
            let project = s.create_project(input, None, |_| Ok(())).await.unwrap();
            let agent = s
                .store
                .put_agent_fixture(json!({
                    "id": id(),
                    "access": {
                        "delegation": true,
                        "projects": [project.id],
                    },
                }))
                .await
                .unwrap();
            Self {
                root,
                s,
                agent,
                project,
            }
        }

        async fn preview(&self) -> String {
            resolve(
                &self.s,
                &self.agent,
                &self.project,
                Authorization::default(),
            )
            .await
            .unwrap()
        }

        async fn capture(&self, commit: &str) -> Result<Base> {
            prepare(
                &self.s,
                &self.agent,
                &self.project,
                Authorization::default(),
                commit,
            )
            .await
        }

        async fn start(&self, revision: &str) -> [String; 2] {
            let comparison = crate::delegation::comparison::invoke(
                &self.s,
                crate::capabilities::conversations::ChatOperationId::StartModelComparison,
                json!({
                    "requestId": id(),
                    "agentId": self.agent["id"],
                    "projectId": self.project.id,
                    "revision": revision,
                    "task": "Edit the same file",
                    "tests": ["git diff --check"],
                    "candidates": [
                        { "provider": "codex", "model": "gpt-5.4" },
                        { "provider": "codex", "model": "gpt-5.4-mini" },
                    ],
                    "maxConcurrentTasks": 1,
                }),
                Authorization::default(),
                crate::native::policy::origin(),
            )
            .await
            .unwrap();
            self.s
                .chat_tick(&std::collections::HashSet::new())
                .await
                .unwrap();
            [0, 1].map(|i| {
                comparison["candidates"][i]["chatId"]
                    .as_str()
                    .unwrap()
                    .to_owned()
            })
        }

        async fn checkout(&self, chat: &str, commit: &str) -> PathBuf {
            let run = self.s.store.run(chat).await.unwrap();
            assert_eq!(run["snapshot"]["delegation"], "comparison");
            assert_eq!(
                run["delegatedProject"],
                json!({ "project": self.project.id })
            );
            let run = snapshot::preparation_run(&self.s.store, &run)
                .await
                .unwrap();
            let prepared = prepare_execution(
                &run,
                &self.s.config,
                &RunCredentials::default(),
                None,
                Some(&id()),
            )
            .await
            .unwrap();
            let workspace = &prepared.workspaces[0];
            assert_eq!(workspace.revision.as_deref(), Some(commit));
            assert_eq!(git(&workspace.path, &["rev-parse", "HEAD"]), commit);
            assert!(git(&workspace.path, &["remote"]).is_empty());
            assert!(git(&workspace.path, &["status", "--porcelain"]).is_empty());
            workspace.path.clone()
        }
    }

    fn commit(path: &Path, contents: &str) {
        fs::write(path.join("file"), contents).unwrap();
        git(path, &["add", "file"]);
        git(path, &["commit", "-m", contents]);
    }

    #[tokio::test]
    async fn moving_branch_and_sibling_edits_cannot_change_the_selected_tip() {
        for (mode, original) in [("remote", "remote"), ("local", "registered")] {
            let fixture = Fixture::new(mode).await;
            let source = fixture.root.path().join("source");
            let remote = fixture.root.path().join("remote");
            let revision = fixture.preview().await;
            let root = source.join(".agents");
            assert!(!root.exists());
            let [left, right] = fixture.start(&revision).await;
            assert!(
                !root.exists(),
                "trial preparation must leave the registered source alone"
            );

            let first = fixture.checkout(&left, &revision).await;
            assert_eq!(fs::read_to_string(first.join("file")).unwrap(), original);
            commit(&first, "left");
            commit(&remote, "new tip");
            snapshot::recover(&fixture.s).await.unwrap();
            let second = fixture.checkout(&right, &revision).await;
            assert_eq!(fs::read_to_string(second.join("file")).unwrap(), original);
            commit(&second, "right");
            assert_eq!(fs::read_to_string(first.join("file")).unwrap(), "left");
            assert_eq!(fs::read_to_string(second.join("file")).unwrap(), "right");
            assert_eq!(
                fs::read_to_string(source.join("file")).unwrap(),
                "private edit"
            );
            assert_eq!(fs::read_to_string(remote.join("file")).unwrap(), "new tip");

            let retry = fixture.checkout(&right, &revision).await;
            assert_eq!(fs::read_to_string(retry.join("file")).unwrap(), original);
            fixture.s.shutdown.cancel();
        }
    }

    #[tokio::test]
    async fn rejects_stale_preview_and_rechecks_revoked_grants_at_publication() {
        let fixture = Fixture::new("remote").await;
        let old = fixture.preview().await;
        let missing_seed = json!({
            "chatId": id(),
            "snapshot": { "delegation": "comparison" },
        });
        assert!(
            snapshot::preparation_run(&fixture.s.store, &missing_seed)
                .await
                .is_err()
        );
        commit(&fixture.root.path().join("remote"), "advanced");
        assert!(matches!(fixture.capture(&old).await, Err(error) if error.status == 409));

        let base = fixture.capture(&fixture.preview().await).await.unwrap();
        let mut agent = fixture.agent.clone();
        agent["revision"] = id().into();
        agent["access"]["delegation"] = false.into();
        fixture.s.store.put_agent_fixture(agent).await.unwrap();
        let denied = fixture
            .s
            .store
            .transaction(move |db| base.install(db, [&id(), &id()]))
            .await
            .unwrap_err();
        assert_eq!(denied.status, 403);
        assert!(
            fs::read_dir(snapshot::directory(&fixture.s.config))
                .unwrap()
                .next()
                .is_none()
        );
        fixture.s.shutdown.cancel();
    }
}
