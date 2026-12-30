//! Materialize new work without updating the registered source or an existing run.
use crate::platform::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use crate::{
    config::Config,
    error::{Error, Result},
    plugins::run_credentials::GitAccess,
    process::{bounded_output, codex_environment, command},
    validation::text,
};
use serde_json::Value;
use std::{
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

fn path(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| Error::bad("Workspace paths must use UTF-8."))
}

async fn credential_store(credentials: &[GitAccess]) -> Result<(tempfile::TempDir, PathBuf)> {
    let lines = credentials
        .iter()
        .filter_map(GitAccess::store_line)
        .map(|line| format!("{line}\n"))
        .collect::<String>();

    // Only this command reads the store. Finish and close it before starting Git,
    // but do not wait for crash durability. The worker owns cleanup even on cancellation.
    tokio::task::spawn_blocking(move || {
        let store = tempfile::Builder::new()
            .prefix("cairn-git-")
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()?;
        let path = store.path().join("credentials");
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?
            .write_all(lines.as_bytes())?;

        Ok((store, path))
    })
    .await
    .map_err(Error::internal)?
}

/// Runs Git with only the given credentials, from a private credential-store file
/// removed afterwards. Credentials configured on the server are never used.
pub(crate) async fn git(
    config: &Config,
    credentials: &[GitAccess],
    args: &[&str],
) -> Result<String> {
    git_authorized(config, credentials, args, || std::future::ready(Ok(()))).await
}

pub(crate) async fn git_authorized<F, Fut>(
    config: &Config,
    credentials: &[GitAccess],
    args: &[&str],
    authorize: F,
) -> Result<String>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    git_with_lazy_fetch(config, credentials, args, true, authorize).await
}

/// A read-only filesystem source must not fetch missing promisor objects into
/// its registered repository while upload-pack is serving a comparison.
pub(crate) async fn git_with_lazy_fetch<F, Fut>(
    config: &Config,
    credentials: &[GitAccess],
    args: &[&str],
    lazy_fetch: bool,
    authorize: F,
) -> Result<String>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    let mut env = codex_environment(config, &config.home.join(".codex"));
    env.insert("GIT_TERMINAL_PROMPT".into(), "0".into());
    env.insert(
        "GIT_NO_LAZY_FETCH".into(),
        if lazy_fetch { "0" } else { "1" }.into(),
    );
    let (_store, file) = credential_store(credentials).await?;
    let helper = format!(
        "credential.helper=store --file='{}'",
        path(&file)?.replace('\'', "'\"'\"'")
    );
    let mut arguments = vec![
        "-c".to_owned(),
        "credential.helper=".into(),
        "-c".into(),
        helper,
    ];
    arguments.extend(args.iter().map(|s| (*s).to_owned()));
    authorize().await?;
    let output = bounded_output(
        command("git", &arguments, &env, None),
        Duration::from_secs(180),
        100000,
    )
    .await;
    // A failed lookup or clone may have used credentials superseded while
    // Git was running. Only a live guard can identify that race.
    if !output.as_ref().is_ok_and(|result| result.success) {
        authorize().await?;
    }
    let output = output?;
    if !output.success {
        return Err(Error::bad(
            "Could not fetch the project branch. Check its remote, its branch and the plugin \
                instance that grants access to it; no stale fallback was used.",
        ));
    }
    Ok(output.stdout.trim().into())
}

/// The HTTPS form of a remote: `user@host:path`, `host:path` and `ssh://user@host/path`
/// become `https://host/path`. HTTP(S) remotes lose their user information.
pub fn https_remote(raw: &str) -> Option<String> {
    if let Ok(mut url) = url::Url::parse(raw)
        && raw.contains("://")
    {
        match url.scheme() {
            "http" | "https" => {
                let _ = url.set_username("");
                let _ = url.set_password(None);
                return Some(url.to_string());
            }
            "ssh" | "git" => {
                let host = url.host_str()?;
                return Some(format!("https://{host}{}", url.path()));
            }
            _ => return None,
        }
    }
    let (host, path) = raw.split_once(':')?;
    let host = host.rsplit('@').next().unwrap_or(host);
    let valid = !host.is_empty()
        && !path.is_empty()
        && !host.contains('/')
        && !path.starts_with('/')
        && host.contains('.');
    valid.then(|| format!("https://{host}/{path}"))
}

/// The remote Git uses: HTTPS when some credential serves it, the original otherwise.
pub(crate) fn remote(raw: &str, credentials: &[GitAccess]) -> Result<String> {
    let https = https_remote(raw);
    if let Some(https) = &https
        && (raw.starts_with("http:")
            || raw.starts_with("https:")
            || credentials.iter().any(|git| git.covers(https)))
    {
        return Ok(https.clone());
    }
    if raw.starts_with("http:") || raw.starts_with("https:") {
        return Err(Error::bad("Invalid project remote."));
    }
    Ok(raw.to_owned())
}

pub async fn revision(source: &Path, config: &Config) -> Result<String> {
    git(config, &[], &["-C", path(source)?, "rev-parse", "HEAD"]).await
}

pub(crate) async fn origin(source: &Path, config: &Config) -> Option<String> {
    git(
        config,
        &[],
        &[
            "-C",
            path(source).ok()?,
            "config",
            "--get",
            "remote.origin.url",
        ],
    )
    .await
    .ok()
    .filter(|origin| !origin.is_empty())
}

pub(crate) enum RefreshTarget {
    Local,
    MissingBranch,
    Remote { revision: String, origin: String },
}

/// Unlike foreground checkout, maintenance needs to distinguish an advertised
/// ref disappearing from a failed lookup. Without --exit-code, a successful
/// empty listing confirms the branch is absent.
pub(crate) async fn refresh_target(
    source: &Path,
    project: &Value,
    config: &Config,
    credentials: &[GitAccess],
    authorization: &crate::plugins::run_credentials::Authorization,
) -> Result<RefreshTarget> {
    let Some(raw) = origin(source, config).await else {
        return Ok(RefreshTarget::Local);
    };
    let origin = remote(&raw, credentials)?;
    let branch = format!("refs/heads/{}", text(project, "baseBranch"));
    git(config, credentials, &["check-ref-format", &branch]).await?;
    let listing = git_authorized(
        config,
        credentials,
        &["ls-remote", "--", &origin, &branch],
        || authorization.recheck(),
    )
    .await?;
    let revision = advertised_branch(&listing, &branch);
    Ok(match revision {
        Some(revision) => RefreshTarget::Remote { revision, origin },
        None => RefreshTarget::MissingBranch,
    })
}

// ls-remote treats patterns as tail matches. Only accept the exact heads ref.
fn advertised_branch(listing: &str, branch: &str) -> Option<String> {
    listing.lines().find_map(|line| {
        let (hash, name) = line.split_once('\t')?;
        (name == branch).then(|| hash.to_owned())
    })
}

pub(crate) async fn local_branch_revision(
    source: &Path,
    project: &Value,
    config: &Config,
) -> Result<String> {
    let branch = format!("refs/heads/{}", text(project, "baseBranch"));
    git(
        config,
        &[],
        &[
            "-C",
            path(source)?,
            "show-ref",
            "--hash",
            "--verify",
            &branch,
        ],
    )
    .await
}

pub(crate) async fn remote_revision_authorized<F, Fut>(
    source: &Path,
    project: &Value,
    config: &Config,
    credentials: &[GitAccess],
    authorize: F,
) -> Result<Option<(String, String)>>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    let origin = git_authorized(
        config,
        &[],
        &["-C", path(source)?, "config", "--get", "remote.origin.url"],
        &authorize,
    )
    .await;
    let Ok(origin) = origin else {
        authorize().await?;
        return Ok(None);
    };
    Ok(Some(
        branch_tip(&origin, project, config, credentials, authorize).await?,
    ))
}

pub(crate) async fn branch_tip<F, Fut>(
    origin: &str,
    project: &Value,
    config: &Config,
    credentials: &[GitAccess],
    authorize: F,
) -> Result<(String, String)>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    let remote = remote(origin, credentials)?;
    let branch = format!("refs/heads/{}", text(project, "baseBranch"));
    git_authorized(
        config,
        credentials,
        &["check-ref-format", &branch],
        &authorize,
    )
    .await?;
    let result = git_authorized(
        config,
        credentials,
        &["ls-remote", "--exit-code", "--", &remote, &branch],
        &authorize,
    )
    .await?;
    let revision = advertised_branch(&result, &branch)
        .ok_or_else(|| Error::bad("Project branch is missing."))?;
    Ok((revision, remote))
}

pub async fn clone(
    source: &Path,
    target: &Path,
    project: &Value,
    config: &Config,
    credentials: &[GitAccess],
) -> Result<()> {
    clone_authorized(source, target, project, config, credentials, || {
        std::future::ready(Ok(()))
    })
    .await
}

pub(crate) async fn clone_authorized<F, Fut>(
    source: &Path,
    target: &Path,
    project: &Value,
    config: &Config,
    credentials: &[GitAccess],
    authorize: F,
) -> Result<()>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    let source = path(source)?;
    let target = path(target)?;
    let branch = text(project, "baseBranch");
    git_authorized(
        config,
        credentials,
        &["check-ref-format", &format!("refs/heads/{branch}")],
        &authorize,
    )
    .await?;
    let origin = git_authorized(
        config,
        &[],
        &["-C", source, "config", "--get", "remote.origin.url"],
        &authorize,
    )
    .await
    .ok()
    .map(|s| remote(&s, credentials))
    .transpose()?;
    // Repositories without a remote remain usable as local projects. A failed
    // remote fetch must never silently turn into an outdated local snapshot.
    if project["sourceMode"] != "local"
        && let Some(origin) = origin.as_deref().filter(|s| !s.is_empty())
    {
        return clone_branch(config, credentials, origin, target, branch, authorize).await;
    }
    // Copy the object store first, then check out after restoring the real
    // promisor remote. upload-pack on a partial local clone cannot lazy-fetch.
    git_authorized(
        config,
        credentials,
        &[
            "clone",
            "--local",
            "--no-hardlinks",
            "--no-checkout",
            "--",
            source,
            target,
        ],
        &authorize,
    )
    .await?;
    // A project may open after the turn begins. A local clone packs its
    // other branches and tags without reflogs, so preserve the initial tips
    // before the private checkout can receive any pushes. Match capture.py:
    // peel annotated tags and record only commits, never URLs or ref names.
    if let Ok(tips) = git_authorized(
        config,
        &[],
        &[
            "-C",
            target,
            "for-each-ref",
            "--count=1024",
            concat!(
                "--format=%(if:equals=commit)%(objecttype)%(then)%(objectname)",
                "%(else)%(if:equals=commit)%(*objecttype)%(then)%(*objectname)%(end)%(end)"
            ),
            "refs/remotes/origin",
            "refs/tags",
        ],
        &authorize,
    )
    .await
        && !tips.is_empty()
    {
        let tips = tips
            .lines()
            .filter(|tip| !tip.is_empty())
            .collect::<Vec<_>>()
            .join("\n");
        let _ = git_authorized(
            config,
            &[],
            &[
                "-C",
                target,
                "config",
                "--local",
                "cairn.reviewInitialTips",
                &tips,
            ],
            &authorize,
        )
        .await;
    }

    if let Some(origin) = origin {
        if git_authorized(
            config,
            credentials,
            &["-C", source, "config", "--get", "remote.origin.promisor"],
            &authorize,
        )
        .await
        .is_ok_and(|value| value == "true")
        {
            git_authorized(
                config,
                credentials,
                &["-C", target, "config", "remote.origin.promisor", "true"],
                &authorize,
            )
            .await?;
            git_authorized(
                config,
                credentials,
                &[
                    "-C",
                    target,
                    "config",
                    "remote.origin.partialclonefilter",
                    "blob:none",
                ],
                &authorize,
            )
            .await?;
        }
        git_authorized(
            config,
            credentials,
            &["-C", target, "remote", "set-url", "origin", &origin],
            &authorize,
        )
        .await?;
    }
    git_authorized(
        config,
        credentials,
        &["-C", target, "checkout", "--force", branch],
        &authorize,
    )
    .await?;
    Ok(())
}

/// Clone a repository a plugin resolved into a newly allocated managed directory.
pub async fn import(
    config: &Config,
    credentials: &[GitAccess],
    origin: &str,
    target: &Path,
    branch: &str,
) -> Result<()> {
    import_authorized(config, credentials, origin, target, branch, || {
        std::future::ready(Ok(()))
    })
    .await
}

pub(crate) async fn import_authorized<F, Fut>(
    config: &Config,
    credentials: &[GitAccess],
    origin: &str,
    target: &Path,
    branch: &str,
    authorize: F,
) -> Result<()>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    git_authorized(
        config,
        credentials,
        &["check-ref-format", &format!("refs/heads/{branch}")],
        &authorize,
    )
    .await?;
    clone_branch(
        config,
        credentials,
        origin,
        path(target)?,
        branch,
        authorize,
    )
    .await
}

/// Fetch the complete tip tree, including for filesystem-backed remotes where
/// Git would otherwise ignore depth. Keep ordinary fetch and tag behavior.
async fn clone_branch<F, Fut>(
    config: &Config,
    credentials: &[GitAccess],
    origin: &str,
    target: &str,
    branch: &str,
    authorize: F,
) -> Result<()>
where
    F: Fn() -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    git_authorized(
        config,
        credentials,
        &[
            "clone",
            "--no-local",
            "--depth=1",
            "--origin",
            "origin",
            "--no-tags",
            "--single-branch",
            "--branch",
            branch,
            "--",
            origin,
            target,
        ],
        &authorize,
    )
    .await?;

    // --branch can silently select a tag if the branch was deleted mid-clone.
    let head = git_authorized(
        config,
        &[],
        &["-C", target, "symbolic-ref", "HEAD"],
        &authorize,
    )
    .await?;
    if head != format!("refs/heads/{branch}") {
        return Err(Error::bad("Project branch changed during clone."));
    }
    // Protocol v0/v1 can also install a default-branch alias that v2
    // omits. Keep the same single tracking ref as the incremental fetch.
    if branch != "HEAD" {
        git(
            config,
            &[],
            &[
                "-C",
                target,
                "update-ref",
                "--no-deref",
                "-d",
                "refs/remotes/origin/HEAD",
            ],
        )
        .await?;
    }

    // --no-tags persists on clone. Only suppress tags during seeding, as on
    // an incremental fetch. Future ordinary fetches should follow tags.
    git_authorized(
        config,
        &[],
        &[
            "-C",
            target,
            "config",
            "--local",
            "--unset-all",
            "remote.origin.tagOpt",
        ],
        authorize,
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config(root: &Path) -> Config {
        Config {
            home: root.to_owned(),
            codex_bin: "false".into(),
            ..crate::common::config(root)
        }
    }

    #[tokio::test]
    async fn credential_stores_are_private_complete_and_independent() {
        let access = GitAccess {
            url: "https://forge.example".into(),
            username: "test".into(),
            password: "a@b".into(),
        };
        let (store, file) = credential_store(&[access]).await.unwrap();
        let (_empty_store, empty) = credential_store(&[]).await.unwrap();

        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        for path in [&file, &empty] {
            assert_eq!(mode(path.parent().unwrap()), 0o700);
            assert_eq!(mode(path), 0o600);
        }
        assert_eq!(
            std::fs::read_to_string(&file).unwrap(),
            "https://test:a%40b@forge.example\n"
        );
        assert!(std::fs::read(&empty).unwrap().is_empty());

        drop(store);
        assert!(!file.parent().unwrap().exists());
        assert!(empty.exists());
    }

    #[tokio::test]
    async fn git_resets_inherited_helpers_and_removes_even_an_empty_store_after_exit() {
        let root = tempfile::tempdir().unwrap();
        let helpers = git(
            &config(root.path()),
            &[],
            &[
                "-C",
                path(root.path()).unwrap(),
                "config",
                "--null",
                "--get-all",
                "credential.helper",
            ],
        )
        .await
        .unwrap();

        let mut entries = helpers.split_terminator('\0').rev();
        let helper = entries.next().unwrap();
        assert_eq!(entries.next(), Some(""));
        let file = helper
            .strip_prefix("store --file='")
            .unwrap()
            .strip_suffix('\'')
            .unwrap()
            .replace("'\"'\"'", "'");
        assert!(!Path::new(&file).parent().unwrap().exists());
    }

    #[tokio::test]
    async fn local_clone_records_initial_branch_and_tag_commits_only_in_private_checkout() {
        let root = tempfile::tempdir().unwrap();
        let config = config(root.path());
        let target = root.path().join("client");
        let source = root.path().join("source");
        let repo = path(&source).unwrap();
        git(&config, &[], &["init", "-b", "main", repo])
            .await
            .unwrap();
        for args in [
            vec!["config", "user.name", "Reviewer"],
            vec!["config", "user.email", "review@example.test"],
            vec!["commit", "--allow-empty", "-m", "Original"],
            vec!["branch", "release"],
            vec!["commit", "--allow-empty", "-m", "Main"],
            vec!["checkout", "-b", "temporary"],
            vec!["commit", "--allow-empty", "-m", "Version one"],
            vec!["tag", "v1"],
            vec!["commit", "--allow-empty", "-m", "Version two"],
            vec!["tag", "-a", "v2", "-m", "Annotated"],
            vec!["tag", "tree", "HEAD^{tree}"],
            vec!["tag", "-a", "annotated-tree", "-m", "Tree", "HEAD^{tree}"],
            vec!["checkout", "main"],
            vec!["branch", "-D", "temporary"],
        ] {
            let mut command = vec!["-C", repo];
            command.extend(args);
            git(&config, &[], &command).await.unwrap();
        }
        let expected = git(
            &config,
            &[],
            &[
                "-C",
                repo,
                "rev-parse",
                "main",
                "release",
                "v1",
                "v2^{commit}",
            ],
        )
        .await
        .unwrap();
        let project = serde_json::json!({
            "sourceMode": "local",
            "baseBranch": "main",
        });
        clone(&source, &target, &project, &config, &[])
            .await
            .unwrap();

        let tips = git(
            &config,
            &[],
            &[
                "-C",
                path(&target).unwrap(),
                "config",
                "--local",
                "--get",
                "cairn.reviewInitialTips",
            ],
        )
        .await
        .unwrap();
        assert_eq!(
            tips.lines().collect::<std::collections::BTreeSet<_>>(),
            expected.lines().collect::<std::collections::BTreeSet<_>>()
        );
        assert!(
            git(
                &config,
                &[],
                &[
                    "-C",
                    repo,
                    "config",
                    "--local",
                    "--get",
                    "cairn.reviewInitialTips"
                ]
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn clone_rechecks_authority_after_reading_the_remote() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let target = root.path().join("target");
        std::fs::create_dir(&source).unwrap();
        for args in [
            vec!["init", "-q"],
            vec!["remote", "add", "origin", "https://127.0.0.1:1/revoked.git"],
        ] {
            assert!(
                std::process::Command::new("git")
                    .args(args)
                    .current_dir(&source)
                    .env("HOME", root.path())
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let config = config(root.path());
        let calls = AtomicUsize::new(0);
        let result = clone_authorized(
            &source,
            &target,
            &serde_json::json!({
                "sourceMode": "remote", "baseBranch": "main",
            }),
            &config,
            &[],
            || {
                std::future::ready(if calls.fetch_add(1, Ordering::SeqCst) < 2 {
                    Ok(())
                } else {
                    Err(Error::forbidden("Execution revoked before clone."))
                })
            },
        )
        .await;
        assert_eq!(result.unwrap_err().status, 403);
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        assert!(!target.exists());
    }

    #[test]
    fn ssh_remotes_have_an_https_form() {
        const EXPECTED: &str = "https://forge.example/team/repo.git";
        for raw in [
            "git@forge.example:team/repo.git",
            "forge.example:team/repo.git",
            "ssh://git@forge.example/team/repo.git",
            "ssh://forge.example/team/repo.git",
            "https://user:pw@forge.example/team/repo.git",
        ] {
            assert_eq!(https_remote(raw).as_deref(), Some(EXPECTED), "{raw}");
        }
        for raw in ["/srv/repo", "repo", "file:///srv/repo", "C:/repo"] {
            assert_eq!(https_remote(raw), None, "{raw}");
        }
    }

    #[test]
    fn ssh_remotes_switch_to_https_only_when_a_credential_serves_them() {
        let credentials = [GitAccess {
            url: "https://forge.example".into(),
            username: "x".into(),
            password: "y".into(),
        }];
        assert_eq!(
            remote("git@forge.example:team/repo.git", &credentials).unwrap(),
            "https://forge.example/team/repo.git"
        );
        assert_eq!(
            remote("git@other.example:team/repo.git", &credentials).unwrap(),
            "git@other.example:team/repo.git"
        );
        assert_eq!(
            remote("https://user@forge.example/team/repo.git", &[]).unwrap(),
            "https://forge.example/team/repo.git"
        );
    }
}
