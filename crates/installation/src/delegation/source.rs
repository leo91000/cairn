//! Captures an opened project through the existing managed job and private file channels.
use super::snapshot::{self, Pending};
use crate::{
    background_jobs::{Outcome, Receipt, protocol::Event},
    config::id,
    error::{Error, Result},
    project_workspaces,
    service::{Service, policy},
    store::Db,
    validation::{text, uuid},
    worker::held,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};

static TRANSFERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Source {
    pub project: String,
    registered_path: String,
    path: String,
    revision: String,
    attempt: String,
    run: String,
    turn: Value,
}

impl Source {
    pub(super) fn check(db: &Db<'_>, run: &Value, target: &Value, project: &str) -> Result<Self> {
        uuid(project)?;
        let granted = project_workspaces::catalog(run)
            .into_iter()
            .find(|entry| entry["id"] == project)
            .ok_or_else(|| Error::forbidden("The requesting turn does not have this project."))?;
        let current = db
            .project(project)?
            .ok_or_else(|| Error::not_found("The project no longer exists."))?;
        if !project_workspaces::unchanged(&current, &granted) {
            return Err(Error::conflict(
                "The project configuration changed. Start a new conversation.",
            ));
        }
        if !crate::service::allowed(&policy(target)["projects"], project) {
            return Err(Error::forbidden(
                "The target agent does not have this project.",
            ));
        }
        let run_id = text(run, "chatId");
        let checkpoint = db.checkpoint_boundary(run_id)?.unwrap_or_default();
        let prepared = &checkpoint["prepared"];
        if !matches!(prepared["backend"].as_str(), Some("native" | "firecracker"))
            || !prepared["projectRoot"]
                .as_str()
                .is_some_and(|root| root.starts_with('/'))
        {
            return Err(Error::conflict(
                "Project snapshots require an active managed Linux workspace.",
            ));
        }
        if crate::execution::Sandbox::is_read_only(&policy(&run["snapshot"]["agent"])["sandbox"]) {
            return Err(Error::forbidden(
                "Project snapshots require a writable parent workspace.",
            ));
        }
        let root = text(prepared, "projectRoot");
        let path = format!("{root}/{project}");
        let opened = run["workspaces"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|entry| {
                entry["projectId"] == project && entry["path"] == path && entry["kind"] == "clone"
            });
        if !opened {
            return Err(Error::conflict(
                "Open the authorized Git project in this workspace before delegating its checkout.",
            ));
        }
        let attempt = text(&checkpoint, "runnerId");
        uuid(attempt)
            .map_err(|_| Error::conflict("The project has no active execution attempt."))?;
        Ok(Self {
            project: project.to_owned(),
            registered_path: current.settings.path,
            path,
            revision: current.revision,
            attempt: attempt.to_owned(),
            run: run_id.to_owned(),
            turn: crate::waits::execution_id(run).clone(),
        })
    }

    pub(super) fn recheck(&self, db: &Db<'_>, run: &Value, target: &Value) -> Result<()> {
        if Self::check(db, run, target, &self.project)? != *self {
            return Err(Error::conflict(
                "The project or parent execution changed during capture. Retry from the active workspace.",
            ));
        }
        Ok(())
    }

    pub(super) async fn capture(
        &self,
        s: &Service,
        bearer: &str,
        caller: &Value,
        extra: &[String],
        guard: tokio::sync::OwnedMutexGuard<()>,
    ) -> Result<(Pending, tokio::sync::OwnedMutexGuard<()>)> {
        // A child resolves its own authorized project skills through the
        // registered checkout before preparing the independent Git seed.
        let registered = Path::new(&self.registered_path);
        if !crate::skills::workspace(registered, &s.config.workspace_roots)
            .await
            .is_ok_and(|path| path == registered)
        {
            return Err(Error::conflict(
                "The manager cannot access the registered project directory required for the child’s setup.",
            ));
        }

        let path = format!("/tmp/cairn-delegation-{}.zip", id());
        let capture_call = json!(id());
        let capture_args = json!({
            "name": "Capture delegated project",
            "command": capture_command(&self.path, &path, extra),
        });
        let cleanup_call = json!(id());
        let cleanup_args = json!({
            "name": "Remove delegated project capture",
            "command": cleanup_command(&path),
        });
        // Cleanup is part of the same owned operation, even if the caller disconnects.
        // The parent execution still owns both jobs and can revoke them at any time.
        let (s, bearer, caller, source) =
            (s.clone(), bearer.to_owned(), caller.clone(), self.clone());
        let (download, guard) = tokio::spawn(async move {
            let _permit = TRANSFERS.try_acquire().map_err(|_| {
                Error::too_many_requests(
                    "Project capture is busy. Retry when another project transfer completes.",
                )
            })?;
            held::reserve_job_pair(
                &s,
                &bearer,
                &source.attempt,
                [
                    (&capture_call, &capture_args),
                    (&cleanup_call, &cleanup_args),
                ],
            )
            .await?;
            let result = async {
                let job = source
                    .start_job(&s, &bearer, capture_call, &capture_args)
                    .await?;
                let receipt = source
                    .wait(&s, &caller, &job, Duration::from_secs(60))
                    .await?;
                let captured = capture_digest(&receipt)?;
                project_workspaces::authorize(&s, &bearer).await?;
                let (file, received) = crate::artifacts::download_private(
                    &s,
                    &source.run,
                    &source.attempt,
                    &path,
                    &snapshot::directory(&s.config),
                    snapshot::MAX_BYTES,
                )
                .await
                .map_err(|mut error| {
                    error.message =
                        format!("Parent project snapshot transfer failed. {}", error.message);
                    error
                })?;
                if captured != received {
                    return Err(Error::conflict(
                        "The project capture changed during transfer. Retry delegation.",
                    ));
                }
                Ok(file)
            }
            .await;
            let cleanup = async {
                let job = source
                    .start_job(&s, &bearer, cleanup_call, &cleanup_args)
                    .await?;
                let receipt = source
                    .wait(&s, &caller, &job, Duration::from_secs(60))
                    .await?;
                if receipt.exit_code != Some(0) || receipt.stopped || receipt.timed_out {
                    return Err(Error::unavailable(
                        "Could not remove the temporary parent project snapshot.",
                    ));
                }
                Ok(())
            }
            .await;
            match (result, cleanup) {
                (Ok(download), Ok(())) => Ok((download, guard)),
                (Ok(_), Err(_)) => Err(Error::unavailable(
                    "The execution node did not confirm project capture cleanup.",
                )),
                (Err(mut error), cleanup) => {
                    if let Err(cleanup) = cleanup {
                        tracing::debug!(
                            status = cleanup.status,
                            "Snapshot temporary file will expire with the parent environment"
                        );
                        error.message.push_str(
                            " Temporary capture cleanup could not be confirmed. Any remaining file expires with the parent environment.",
                        );
                    }
                    Err(error)
                }
            }
        })
        .await
        .map_err(Error::internal)??;
        Ok((
            Pending::new(download, &self.project, &self.revision, extra)?,
            guard,
        ))
    }

    async fn start_job(
        &self,
        s: &Service,
        bearer: &str,
        call: Value,
        args: &Value,
    ) -> Result<String> {
        let job = held::CALL_ID
            .scope(
                call,
                held::start_job_bound(s, bearer, args, Some(&self.attempt)),
            )
            .await?;
        let job = text(&job, "jobId");
        uuid(job)?;
        Ok(job.to_owned())
    }

    async fn wait(
        &self,
        s: &Service,
        caller: &Value,
        job: &str,
        timeout: Duration,
    ) -> Result<Receipt> {
        let operation = async {
            loop {
                match held::observe_job_status(s, caller, &self.attempt, job).await? {
                    Event::JobStatus {
                        outcome: Outcome::Running,
                        ..
                    } => {
                        tokio::time::sleep(Duration::from_millis(300)).await;
                    }
                    Event::JobStatus {
                        outcome: Outcome::Finished { receipt, .. },
                        ..
                    } => return Ok(receipt),
                    _ => {
                        return Err(Error::unavailable(
                            "The execution node could not confirm the project snapshot job.",
                        ));
                    }
                }
            }
        };
        tokio::time::timeout(timeout, operation)
            .await
            .map_err(|_| {
                Error::gateway_timeout(
                    "The execution node did not finish the project snapshot job in time.",
                )
            })?
    }
}

fn capture_digest(receipt: &Receipt) -> Result<&str> {
    if receipt.stopped || receipt.timed_out {
        return Err(Error::conflict(
            "The parent environment stopped during project capture.",
        ));
    }
    let digest = receipt.log_tail.trim();
    match receipt.exit_code {
        Some(0) if snapshot::digest(digest, 64) => Ok(digest),
        Some(0) => Err(Error::conflict(
            "The execution node returned no verified project capture.",
        )),
        Some(21) => Err(Error::too_large(
            "Project capture exceeds 128 MiB or 20,000 files.",
        )),
        Some(22) => Err(Error::bad(
            "Project capture requires a complete Git checkout with a resolved index, no sparse paths or submodules, and all required objects available locally.",
        )),
        Some(23) => Err(Error::bad(
            "Project capture encountered an unsupported path, link or untracked file. Select existing, non-ignored untracked files inside the project.",
        )),
        Some(24) => Err(Error::conflict(
            "The project changed during capture. Pause edits and retry.",
        )),
        Some(26) => Err(Error::bad(
            "The project has intent-to-add index entries. Stage them or remove the intent and explicitly select those files.",
        )),
        Some(27) => Err(Error::conflict("The project capture was already closed.")),
        Some(28) => Err(Error::too_large(
            "A Git index or diff listing exceeds the 4 MiB capture limit.",
        )),
        Some(29) => Err(Error::too_large(
            "Project capture exceeds 20,000 directories, including the project root.",
        )),
        Some(30) => Err(Error::bad(
            "A staged file replaces a directory with a reserved path in HEAD. Resolve the file and directory conflict before delegating.",
        )),
        Some(124 | 137) => Err(Error::gateway_timeout(
            "Project capture exceeded 50 seconds.",
        )),
        _ => Err(Error::bad(
            "Could not read the open project. Check file permissions and that Python 3 and Git are installed in the workspace.",
        )),
    }
}

pub(super) fn capture_command(project: &str, destination: &str, paths: &[String]) -> String {
    // The paths contain no NUL. The delimiter and base64 keep shell expansion
    // below the runner's command ceiling even when all paths contain quotes.
    let selection = STANDARD.encode(paths.join("\0"));
    let project = quote(project);
    let destination = quote(destination);
    snapshot_command(50, &format!("{project} {destination} '{selection}'"))
}

pub(super) fn cleanup_command(destination: &str) -> String {
    snapshot_command(55, &format!("--close {}", quote(destination)))
}

fn snapshot_command(seconds: u32, arguments: &str) -> String {
    let script = quote(include_str!("capture_project.py"));
    format!(
        "/usr/bin/timeout --kill-after=2s {seconds}s /usr/bin/python3 -I -c {script} {arguments}"
    )
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}
