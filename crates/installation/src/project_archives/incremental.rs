//! Reuse a previous manager ZIP only as a source of Git objects. Never run Git
//! in an extracted repository or carry its config, working files or refs over.
use super::{Archive, cached, fingerprint, key};
use crate::{
    config::Config,
    error::{Error, Result},
    plugins::run_credentials::GitAccess,
    project_git::{git, git_authorized},
    validation::text,
};
use serde_json::Value;
use std::{
    fs::File,
    io::Read,
    path::{Path, PathBuf},
};

pub(super) struct Remote<'a> {
    pub config: &'a Config,
    pub credentials: &'a [GitAccess],
    pub project: &'a Value,
    pub origin: &'a str,
    pub revision: &'a str,
}

#[derive(Debug, PartialEq)]
pub(super) enum Transfer {
    Cloned,
    Reused,
}

impl Remote<'_> {
    pub async fn check_origin(&self) -> Result<()> {
        let source = Path::new(text(self.project, "path"));
        let current = crate::project_git::origin(source, self.config)
            .await
            .and_then(|raw| crate::project_git::remote(&raw, self.credentials).ok());
        if current.as_deref() != Some(self.origin) {
            return Err(Error::conflict("Project remote changed during checkout."));
        }
        Ok(())
    }

    pub async fn checkout<F, Fut>(
        &self,
        target: &Path,
        previous: Option<&Archive>,
        authorize: F,
    ) -> Result<Transfer>
    where
        F: Fn() -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        // The registered repository can change outside the project database
        // while checkout waits on publication or verifies a large predecessor.
        let guard = || async {
            authorize().await?;
            self.check_origin().await?;
            authorize().await
        };
        let branch = text(self.project, "baseBranch");
        // Relative filesystem remotes resolve differently under git -C.
        let stable_origin = Path::new(self.origin).is_absolute()
            || crate::project_git::https_remote(self.origin).is_some();
        if let Some(base) = previous
            && stable_origin
            && base.revision != self.revision
            && base.key == key(self.project)
            && base.project_id == text(self.project, "id")
            && base.origin_hash.as_deref()
                == Some(blake3::hash(self.origin.as_bytes()).to_hex().as_str())
            && base.bytes >= 16 * 1024 * 1024
        {
            authorize().await?;
            match self.reuse_pack(target, base, branch, guard).await {
                Ok(true) => return Ok(Transfer::Reused),
                Ok(false) => {}
                Err(error) if matches!(error.status, 401 | 403 | 409) => return Err(error),
                Err(error) => {
                    authorize().await?;
                    tracing::warn!(
                        status = error.status,
                        "Project pack reuse failed, cloning the authorized branch"
                    );
                }
            }
        }

        crate::project_git::import_authorized(
            self.config,
            self.credentials,
            self.origin,
            target,
            branch,
            guard,
        )
        .await?;
        self.check_origin().await?;
        Ok(Transfer::Cloned)
    }

    async fn reuse_pack<F, Fut>(
        &self,
        target: &Path,
        base: &Archive,
        branch: &str,
        authorize: F,
    ) -> Result<bool>
    where
        F: Fn() -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        let Some(file) = cached(&self.config.data_dir, base).await? else {
            return Ok(false);
        };
        if fingerprint(file.try_clone()?).await? != (base.hash.clone(), base.bytes) {
            return Ok(false);
        }
        let parent = target.parent().ok_or_else(invalid)?;
        let staging = tempfile::tempdir_in(parent)?;
        let repo = staging.path().join("checkout");
        let dir = repo.to_str().ok_or_else(invalid)?;
        let config = self.config;
        git(
            config,
            &[],
            &["init", "--template=", "-b", branch, "--", dir],
        )
        .await?;
        let objects = repo.join(".git/objects/pack");
        let revision = base.revision.clone();
        let Some(pack) = tokio::task::spawn_blocking(move || copy_pack(file, &objects, &revision))
            .await
            .map_err(Error::internal)??
        else {
            return Ok(false);
        };

        // Advertise just the previous tip. Suppress its reflog so repack cannot
        // retain the previous tree after a deletion or a force update.
        let shallow = repo.join(".git/shallow");
        tokio::fs::write(&shallow, format!("{}\n", base.revision)).await?;
        let temporary = "refs/cairn/base";
        git(
            config,
            &[],
            &[
                "-C",
                dir,
                "-c",
                "core.logAllRefUpdates=false",
                "update-ref",
                temporary,
                &base.revision,
            ],
        )
        .await?;
        git(
            config,
            &[],
            &[
                "-C",
                dir,
                "remote",
                "add",
                "-t",
                branch,
                "--",
                "origin",
                self.origin,
            ],
        )
        .await?;
        // fetch.pruneTags can inject a tag refspec even with --no-tags.
        // Request only the configured head regardless of manager defaults.
        let tracking = format!("refs/remotes/origin/{branch}");
        let refspec = format!("refs/heads/{branch}:{tracking}");
        git_authorized(
            config,
            self.credentials,
            &[
                "-C",
                dir,
                "-c",
                "remote.origin.followRemoteHEAD=never",
                "fetch",
                "--no-auto-maintenance",
                "--no-write-fetch-head",
                "--no-tags",
                "--no-prune-tags",
                "--no-prune",
                "--refmap=",
                "--depth=1",
                "origin",
                &refspec,
            ],
            &authorize,
        )
        .await?;
        authorize().await?;
        let fetched = git(
            config,
            &[],
            &["-C", dir, "show-ref", "--hash", "--verify", &tracking],
        )
        .await?;
        if fetched != self.revision {
            return Ok(false);
        }

        git(config, &[], &["-C", dir, "update-ref", "-d", temporary]).await?;
        tokio::fs::write(&shallow, format!("{fetched}\n")).await?;
        git(config, &[], &["-C", dir, "repack", "-ad"]).await?;
        if pack.try_exists()? {
            return Ok(false);
        }
        git(
            config,
            &[],
            &["-C", dir, "checkout", "-b", branch, "--track", &tracking],
        )
        .await?;
        authorize().await?;
        tokio::fs::rename(&repo, target).await?;
        Ok(true)
    }
}

fn invalid() -> Error {
    Error::bad("Invalid project pack seed.")
}

/// Accept only the single pack and matching index of a depth-one checkout.
/// Use fixed destination paths and cap expansion even for a verified archive.
fn copy_pack(file: File, objects: &Path, revision: &str) -> Result<Option<PathBuf>> {
    let mut zip = zip::ZipArchive::new(file).map_err(|_| invalid())?;
    if zip.len() > super::MAX_ARCHIVE_ENTRIES || zip.index_for_name(".git/shallow").is_none() {
        return Ok(None);
    }
    let mut shallow = String::new();
    zip.by_name(".git/shallow")
        .map_err(|_| invalid())?
        .take(42)
        .read_to_string(&mut shallow)?;
    if shallow != format!("{revision}\n") {
        return Ok(None);
    }

    let name = {
        let mut packs = zip.file_names().filter_map(|path| {
            path.strip_prefix(".git/objects/pack/pack-")?
                .strip_suffix(".pack")
        });
        let Some(hash) = packs.next() else {
            return Ok(None);
        };
        if packs.next().is_some()
            || hash.len() != 40
            || !hash.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Ok(None);
        }
        format!("pack-{hash}")
    };
    let mut remaining = super::MAX_ARCHIVE_BYTES;
    for ext in ["pack", "idx"] {
        let filename = format!("{name}.{ext}");
        let entry = zip
            .by_name(&format!(".git/objects/pack/{filename}"))
            .map_err(|_| invalid())?;
        let size = entry.size();
        remaining = remaining.checked_sub(size).ok_or_else(invalid)?;
        let mut output = File::create_new(objects.join(filename))?;
        if std::io::copy(&mut entry.take(size + 1), &mut output)? != size {
            return Err(invalid());
        }
    }
    Ok(Some(objects.join(format!("{name}.pack"))))
}
