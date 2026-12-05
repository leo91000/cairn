//! Captures an opened project through the existing managed job and private file channels.
use super::snapshot::{self, Pending};
use crate::{
    background_jobs::{Outcome, protocol::Event},
    config::id,
    error::{Error, Result},
    project_workspaces,
    service::{Service, policy},
    store::Db,
    validation::{text, uuid},
    worker::held,
};
use serde_json::{Value, json};
use std::time::Duration;

static TRANSFERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Source {
    pub project: String,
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
        let run_id = text(run, "id");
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
        let path = format!("/tmp/cairn-delegation-{}.zip", id());
        let script = quote(include_str!("capture_project.py"));
        let project_path = quote(&self.path);
        let selection = quote(&serde_json::to_string(extra)?);
        let command = format!(
            "/usr/bin/timeout --kill-after=2s 50s /usr/bin/python3 -I -c {script} {project_path} {path} {selection}"
        );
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
            let result = async {
                let job = start_job(&s, &bearer, "Capture delegated project", command).await?;
                let captured = source.wait(&s, &caller, &job).await?;
                project_workspaces::authorize(&s, &bearer).await?;
                let (file, received) = crate::artifacts::download_private(
                    &s,
                    &source.run,
                    &source.attempt,
                    &path,
                    &snapshot::directory(&s.config),
                    snapshot::MAX_BYTES,
                )
                .await?;
                if captured != received {
                    return Err(Error::conflict(
                        "The project capture changed during transfer. Retry delegation.",
                    ));
                }
                Ok(file)
            }
            .await;
            if let Err(error) = start_job(
                &s,
                &bearer,
                "Remove delegated project capture",
                format!("/usr/bin/rm -f -- {path}"),
            )
            .await
            {
                tracing::debug!(
                    status = error.status,
                    "Snapshot temporary file will expire with the parent environment"
                );
            }
            result.map(|download| (download, guard))
        })
        .await
        .map_err(Error::internal)??;
        Ok((
            Pending::new(download, &self.project, &self.revision, extra)?,
            guard,
        ))
    }

    async fn wait(&self, s: &Service, caller: &Value, job: &str) -> Result<String> {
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
                        outcome: Outcome::Finished { receipt },
                        ..
                    } => {
                        if receipt.stopped || receipt.timed_out {
                            return Err(Error::conflict(
                                "The parent environment stopped during project capture.",
                            ));
                        }
                        return match receipt.exit_code {
                            Some(0) if snapshot::digest(receipt.log_tail.trim(), 64) => {
                                Ok(receipt.log_tail.trim().to_owned())
                            }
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
                            Some(124 | 137) => Err(Error::gateway_timeout(
                                "Project capture exceeded 50 seconds.",
                            )),
                            _ => Err(Error::bad(
                                "Could not read the open project. Check file permissions and that Python 3 and Git are installed in the workspace.",
                            )),
                        };
                    }
                    _ => {
                        return Err(Error::unavailable(
                            "The execution node could not confirm the project capture.",
                        ));
                    }
                }
            }
        };
        tokio::time::timeout(Duration::from_secs(60), operation)
            .await
            .map_err(|_| {
                Error::gateway_timeout("The execution node did not finish project capture in time.")
            })?
    }
}

async fn start_job(s: &Service, bearer: &str, name: &str, command: String) -> Result<String> {
    let args = json!({ "name": name, "command": command });
    let job = held::CALL_ID
        .scope(json!(id()), held::start_job(s, bearer, &args))
        .await?;
    let job = text(&job, "jobId");
    uuid(job)?;
    Ok(job.to_owned())
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}
