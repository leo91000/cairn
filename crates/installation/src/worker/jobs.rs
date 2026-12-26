//! Durable references to jobs owned by one admitted environment. Commands and
//! credentials stay in the environment; only bounded completion evidence persists.
use super::{
    checkpoint::RunCheckpoint,
    held::{self, ObservationRequest, ObservationRetry},
};
use crate::{
    background_jobs::{DiskRecovery, Outcome, protocol::Event},
    error::{Error, Result},
    service::Service,
    store::Db,
    validation::text,
};
use futures_util::{StreamExt, stream};
use rusqlite::OptionalExtension;
use serde_json::{Value, json};
use tokio::time::{Duration, Instant, timeout_at};

/// Names live only as long as the worker's credential history. A wait snapshots
/// the redacted label, never the command, in its existing display fields.
pub(crate) struct JobContext {
    history: crate::accounts::output_redactions::History,
    pub(super) names: std::collections::HashMap<String, String>,
}

impl JobContext {
    pub(super) fn new(history: crate::accounts::output_redactions::History) -> Self {
        Self {
            history,
            names: std::collections::HashMap::new(),
        }
    }

    /// The credentials the run has seen so far.
    pub(crate) fn secrets(&self) -> std::sync::Arc<Vec<String>> {
        self.history.snapshot()
    }

    pub(crate) fn display(&self, job_id: &str) -> Option<cairn_contracts::WaitDisplay> {
        let name = self.names.get(job_id)?;
        let safe = crate::run_output::redact(name, &self.history.snapshot());
        let title = safe.split_whitespace().collect::<Vec<_>>().join(" ");
        Some(cairn_contracts::WaitDisplay {
            short: title.clone(),
            title,
            details: vec![],
        })
    }
}

pub(crate) const SCHEMA: &str = "CREATE TABLE background_jobs(
 request_id TEXT PRIMARY KEY NOT NULL,
 chat_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
 attempt_id TEXT NOT NULL,
 job_id TEXT UNIQUE,
 payload_hash TEXT NOT NULL,
 outcome TEXT CHECK(outcome IS NULL OR json_valid(outcome))
) WITHOUT ROWID;
CREATE INDEX background_jobs_chat ON background_jobs(chat_id,attempt_id);";

pub(crate) async fn track(
    s: &Service,
    run: &Value,
    attempt: &str,
    request_id: &str,
    job_id: &str,
) -> Result<()> {
    let attempt = attempt.to_owned();
    let (run, request_id, job_id) = (
        text(run, "chatId").to_owned(),
        request_id.to_owned(),
        job_id.to_owned(),
    );
    s.store.transaction(move |db| {
        db.0.execute("UPDATE background_jobs SET job_id=? WHERE request_id=? AND chat_id=? AND attempt_id=? AND (job_id IS NULL OR job_id=?)", rusqlite::params![job_id,request_id,run,attempt,job_id])?;
        let actual: String = db.0.query_row("SELECT job_id FROM background_jobs WHERE request_id=? AND chat_id=? AND attempt_id=?", rusqlite::params![request_id,run,attempt], |row| row.get(0))?;
        if actual != job_id { return Err(Error::conflict("Conflicting job acknowledgement.")); }
        Ok(())
    }).await
}

pub(crate) async fn refused(s: &Service, run: &Value, attempt: &str, request: &str) -> Result<()> {
    let (id, attempt, request) = (
        text(run, "chatId").to_owned(),
        attempt.to_owned(),
        request.to_owned(),
    );
    s.store.write(move |db| {
        db.0.execute("UPDATE background_jobs SET outcome=? WHERE chat_id=? AND attempt_id=? AND request_id=? AND job_id IS NULL AND outcome IS NULL",
            rusqlite::params![serde_json::to_string(&Outcome::Unknown { message: "Job admission was refused.".into() })?,id,attempt,request])?;
        Ok(())
    }).await
}

pub(crate) fn access(db: &Db<'_>, run: &Value, job: &str) -> Result<()> {
    crate::validation::uuid(job)?;
    let owns: bool = db.0.query_row(
        "SELECT EXISTS(SELECT 1 FROM background_jobs WHERE chat_id=? AND job_id=?)",
        rusqlite::params![text(run, "chatId"), job],
        |row| row.get(0),
    )?;
    if !owns {
        return Err(Error::forbidden(
            "Job does not belong to this conversation.",
        ));
    }
    Ok(())
}

const RECOVERING: &str = "json_extract(outcome,'$.diskRecovery.state')='pending'";

const UNSETTLED: &str = "(outcome IS NULL OR json_extract(outcome,'$.state')='running'
    OR json_extract(outcome,'$.diskRecovery.state')='pending')";

// Match the refresh predicate exactly so SQLite can skip settled receipts
// without decoding their log tails. Keep the full index for admission counts.
pub(crate) fn ensure_unsettled_index(db: &rusqlite::Connection) -> rusqlite::Result<()> {
    db.execute_batch(&format!(
        "CREATE INDEX IF NOT EXISTS background_jobs_unsettled
         ON background_jobs(chat_id,attempt_id) WHERE {UNSETTLED}"
    ))
}

const CACHED_RECEIPT_READ_BUDGET: Duration = Duration::from_secs(2);

pub(crate) fn has_pending_job(db: &Db<'_>, run: &str, attempt: Option<&str>) -> Result<bool> {
    Ok(db.0.query_row(
        &format!(
            "SELECT EXISTS(SELECT 1 FROM background_jobs
         WHERE chat_id=?1 AND (?2 IS NULL OR (attempt_id=?2 AND job_id IS NOT NULL))
         AND {UNSETTLED})"
        ),
        rusqlite::params![run, attempt],
        |row| row.get(0),
    )?)
}

pub(super) fn has_recovering_job(db: &Db<'_>, run: &str) -> Result<bool> {
    Ok(db.0.query_row(
        &format!("SELECT EXISTS(SELECT 1 FROM background_jobs WHERE chat_id=? AND {RECOVERING})"),
        [run],
        |row| row.get(0),
    )?)
}

pub(crate) fn result(
    db: &Db<'_>,
    run: &Value,
    job: &str,
    include_recovering: bool,
) -> Result<Option<cairn_contracts::WaitObservation>> {
    result_before(db, run, job, include_recovering, None)
}

pub(crate) fn result_before(
    db: &Db<'_>,
    run: &Value,
    job: &str,
    include_recovering: bool,
    deadline: Option<i64>,
) -> Result<Option<cairn_contracts::WaitObservation>> {
    access(db, run, job)?;
    let value: Option<String> =
        db.0.query_row(
            "SELECT outcome FROM background_jobs WHERE chat_id=?1 AND job_id=?2
             AND (?3 IS NULL OR coalesce(
                coalesce(json_extract(outcome,'$.receiptObservedAt'), json_extract(outcome,'$.observedAt')) <= ?3, 1
             ))",
            rusqlite::params![text(run, "chatId"), job, deadline],
            |row| row.get(0),
        )
        .optional()?
        .flatten();
    let Some(value) = value else { return Ok(None) };
    let outcome: Outcome = serde_json::from_str(&value)?;
    let (state, message, display) = match &outcome {
        Outcome::Running => return Ok(None),
        Outcome::Finished {
            disk_recovery: Some(DiskRecovery::Pending),
            ..
        } if !include_recovering => return Ok(None),
        Outcome::Finished {
            receipt,
            disk_recovery,
            ..
        } => {
            let message = disk_recovery.map(DiskRecovery::message);
            let display = message
                .as_ref()
                .map(|message| cairn_contracts::WaitResultDisplay {
                    tone: "error".into(),
                    title: "Background job stopped".into(),
                    detail: format!(
                        "{} · {:.1}s\n{}\n{}",
                        match (receipt.exit_code, receipt.signal) {
                            (Some(code), _) => format!("Exit {code}"),
                            (_, Some(signal)) => format!("Signal {signal}"),
                            _ => "Exit unknown".into(),
                        },
                        receipt.elapsed_ms as f64 / 1000.0,
                        message,
                        receipt.log_tail,
                    ),
                });
            ("completed", message, display)
        }
        Outcome::Unknown { message } => ("unavailable", Some(message.clone()), None),
    };
    Ok(Some(cairn_contracts::WaitObservation {
        state: state.into(),
        kind: Some("job_finished".into()),
        message,
        display,
        job_id: Some(job.into()),
        job_result: Some(cairn_contracts::PluginWaitData(serde_json::from_value(
            serde_json::to_value(outcome)?,
        )?)),
        ..Default::default()
    }))
}

pub(crate) async fn refresh(s: &Service, run: &Value) -> Result<()> {
    refresh_redacted(s, run, &[], None).await
}

pub(super) async fn refresh_redacted(
    s: &Service,
    run: &Value,
    history: &[String],
    retry: Option<&ObservationRetry<'_>>,
) -> Result<()> {
    let id = text(run, "chatId").to_owned();
    let rows = s.store.read(move |db| {
        Ok(db.0.prepare(&format!("SELECT job_id,attempt_id FROM background_jobs WHERE chat_id=? AND job_id IS NOT NULL AND {UNSETTLED}"))?
            .query_map([id], |row| Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }).await?;
    if rows.is_empty() {
        return reconcile_job_admissions(s, run, retry).await;
    }
    let current = RunCheckpoint::load(&s.store, text(run, "chatId")).await?;
    let mut secrets = history.to_vec();
    let known = s
        .worker
        .job_contexts
        .lock()
        .await
        .get(text(run, "chatId"))
        .map(|context| context.history.clone());
    if let Some(account) = s.accounts.lease(s, text(run, "chatId")).await? {
        secrets.extend(s.accounts.redactions(s, &account).await?);
    }
    if s.worker
        .job_contexts
        .lock()
        .await
        .contains_key(text(run, "chatId"))
    {
        let projects = crate::service::run_projects(run);
        let credentials = match current
            .as_ref()
            .and_then(|saved| super::held::Observation::capture(run, saved))
        {
            Some(observation) => {
                crate::plugins::run_credentials::for_environment_observation(
                    s,
                    run,
                    &projects,
                    observation,
                )
                .await?
            }
            None => crate::plugins::run_credentials::for_execution(s, run, &projects).await?,
        };
        secrets.extend(credentials.secrets);
    } else {
        // A restarted manager no longer has the full rotating credential
        // history. The native controller can still provide typed terminal
        // evidence without publishing its retained output.
        let run_id = text(run, "chatId").to_owned();
        if let Some(attempt) = current
            .as_ref()
            .and_then(RunCheckpoint::runner_id)
            .map(str::to_owned)
        {
            if current
                .as_ref()
                .is_some_and(|saved| saved.native_execution(run))
            {
                // A failed observation can precede a successful retirement
                // read. Only the owner fence settles a still-unknown native exit.
                let jobs = rows
                    .into_iter()
                    .filter(|(_, owner)| *owner == attempt)
                    .map(|(job, _)| job)
                    .collect::<Vec<_>>();
                harvest_cached_native_jobs(
                    s,
                    run,
                    &attempt,
                    Some(&jobs),
                    Instant::now() + CACHED_RECEIPT_READ_BUDGET,
                )
                .await;
            } else {
                s.store.transaction(move |db| unknown(db,&run_id,&attempt,"Background supervision was interrupted; output cannot be safely reconstructed.")).await?;
            }
        }
        return Ok(());
    }
    for (job, attempt) in rows {
        let outcome =
            if current.as_ref().and_then(RunCheckpoint::runner_id) != Some(attempt.as_str()) {
                Outcome::Unknown {
                    message: "The job's environment was replaced; completion is unknown.".into(),
                }
            } else {
                match held::observe(s, run, &attempt, ObservationRequest::JobStatus(&job), retry)
                    .await?
                {
                    Event::JobStatus {
                        job_id, outcome, ..
                    } if job_id == job => outcome,
                    Event::Refused { message, .. } => Outcome::Unknown { message },
                    _ => return Err(Error::bad_gateway("Invalid job observation.")),
                }
            };
        let (_settlement, observed_at) = if !matches!(outcome, Outcome::Running) {
            let (guard, observed_at) = s.worker.lock_job_receipts(text(run, "chatId")).await;
            (Some(guard), Some(observed_at))
        } else {
            (None, None)
        };
        let history = known
            .clone()
            .ok_or_else(|| Error::conflict("Job credential history was lost."))?;
        let secrets = secrets.clone();
        let run_id = text(run, "chatId").to_owned();
        s.store
            .transaction(move |db| {
                let value = safe_outcome(outcome, &secrets, &history)?;
                persist_observed_outcome(db, &run_id, &job, &attempt, &value, false, observed_at)
            })
            .await?;
    }
    reconcile_job_admissions(s, run, retry).await
}

fn persist_observed_outcome(
    db: &Db<'_>,
    run: &str,
    job: &str,
    attempt: &str,
    value: &str,
    keep_observed_receipt: bool,
    observed_at: Option<i64>,
) -> Result<()> {
    let updated: Option<String> =
        db.0.query_row(
            &format!(
                "UPDATE background_jobs SET outcome=CASE
                    WHEN {RECOVERING} AND json_type(?1,'$.diskRecovery') IS NULL THEN outcome
                    WHEN {RECOVERING} AND ?5
                        THEN json_set(outcome,'$.diskRecovery',json_extract(?1,'$.diskRecovery'),
                            '$.receiptObservedAt', coalesce(json_extract(outcome,'$.receiptObservedAt'), ?6))
                    WHEN ?6 IS NOT NULL AND json_extract(?1,'$.state')='finished'
                        THEN json_set(?1,'$.receiptObservedAt',
                            coalesce(json_extract(outcome,'$.receiptObservedAt'), ?6))
                    WHEN ?6 IS NOT NULL AND json_extract(?1,'$.state')='unknown'
                        THEN json_set(?1,'$.observedAt', ?6)
                    ELSE ?1 END
                 WHERE job_id=?2 AND attempt_id=?3 AND chat_id=?4 AND {UNSETTLED}
                 RETURNING outcome"
            ),
            rusqlite::params![value, job, attempt, run, keep_observed_receipt, observed_at],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(value) = updated {
        record_job_observation(db, run, job, &value)?;
    }
    Ok(())
}

pub(super) async fn harvest_held_jobs_after_restart(s: &Service) -> Result<()> {
    let held = s.store.read(|db| {
        Ok(db.0.prepare(&format!(
            "SELECT DISTINCT background_jobs.chat_id,attempt_id
             FROM background_jobs JOIN conversation_checkpoints ON conversation_checkpoints.chat_id=background_jobs.chat_id
             WHERE job_id IS NOT NULL AND {UNSETTLED}
              AND json_extract(conversation_checkpoints.state,'$.heldEnvironment.attempt')=attempt_id"
        ))?.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }).await?;
    let deadline = Instant::now() + CACHED_RECEIPT_READ_BUDGET;
    stream::iter(held)
        .for_each_concurrent(8, |(run_id, attempt)| async move {
            if let Ok(Ok(run)) = timeout_at(deadline, s.store.run(&run_id)).await {
                harvest_cached_native_jobs(s, &run, &attempt, None, deadline).await;
            }
        })
        .await;
    Ok(())
}

pub(crate) async fn harvest_retiring_native_jobs(s: &Service, run: &Value, attempt: &str) {
    harvest_cached_native_jobs(
        s,
        run,
        attempt,
        None,
        Instant::now() + CACHED_RECEIPT_READ_BUDGET,
    )
    .await;
}

async fn harvest_cached_native_jobs(
    s: &Service,
    run: &Value,
    attempt: &str,
    waiting_jobs: Option<&[String]>,
    deadline: Instant,
) {
    use crate::background_jobs::protocol::Request;

    let id = text(run, "chatId");
    let matching_jobs = async {
        let saved = RunCheckpoint::load(&s.store, id).await?;
        if !saved
            .is_some_and(|saved| saved.runner_id() == Some(attempt) && saved.native_execution(run))
        {
            return Ok(Vec::new());
        }
        let run_id = id.to_owned();
        let attempt_id = attempt.to_owned();
        s.store
            .read(move |db| {
                Ok(db
                    .0
                    .prepare(&format!(
                        "SELECT job_id FROM background_jobs
                 WHERE chat_id=? AND attempt_id=? AND job_id IS NOT NULL AND {UNSETTLED}"
                    ))?
                    .query_map(rusqlite::params![run_id, attempt_id], |row| {
                        row.get::<_, String>(0)
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?)
            })
            .await
    };
    let jobs = match timeout_at(deadline, matching_jobs).await {
        Ok(Ok(jobs)) => jobs,
        Ok(Err(error)) => {
            tracing::debug!(run_id = id, %attempt, %error, "Cannot collect cached native jobs");
            return;
        }
        Err(_) => return,
    };
    stream::iter(jobs.into_iter().filter(|job| waiting_jobs.is_none_or(|waiting| waiting.contains(job))))
            .for_each_concurrent(8, |job| async move {
                let request = Request::JobStatus {
                    request_id: crate::config::id(),
                    job_id: job.clone(),
                };
                let Ok(Ok(Event::JobStatus {
                    outcome: Outcome::Finished { mut receipt, disk_recovery: Some(recovery), .. },
                    ..
                })) = timeout_at(deadline, held::request_disk_receipt(s, run, attempt, &request)).await
                else {
                    return;
                };

                // The read budget fences controller calls. Once its owner matches,
                // keep the receipt through any wait for the local writer.
                let (_settlement, observed_at) = s.worker.lock_job_receipts(id).await;
                // This read does not acquire current credential history.
                // Keep the receipt and classification without raw output.
                receipt.log_tail.clear();
                let run_id = id.to_owned();
                let attempt_id = attempt.to_owned();
                if let Err(error) = s.store.transaction(move |db| {
                    let value = serde_json::to_string(&Outcome::Finished {
                        receipt,
                        disk_error: None,
                        disk_recovery: Some(recovery),
                    })?;
                    persist_observed_outcome(db, &run_id, &job, &attempt_id, &value, true, Some(observed_at))
                }).await {
                    tracing::debug!(run_id = id, %attempt, %error, "Cannot preserve cached disk recovery result");
                }
            })
            .await;
}

async fn reconcile_job_admissions(
    s: &Service,
    run: &Value,
    retry: Option<&ObservationRetry<'_>>,
) -> Result<()> {
    // Reconcile a lost start acknowledgement without launching a replacement.
    // A negative lookup can race the original request, so leave its reservation
    // pending until an authoritative acknowledgement or environment retirement.
    let pending_id = text(run, "chatId").to_owned();
    let pending = s.store.read(move |db| {
        Ok(db.0.prepare("SELECT request_id,attempt_id FROM background_jobs WHERE chat_id=? AND job_id IS NULL AND outcome IS NULL")?
            .query_map([pending_id], |row| Ok((row.get::<_, String>(0)?,row.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?)
    }).await?;
    for (call_id, attempt) in pending {
        let current = RunCheckpoint::load(&s.store, text(run, "chatId")).await?;
        if current.as_ref().and_then(RunCheckpoint::runner_id) != Some(attempt.as_str()) {
            let id = text(run, "chatId").to_owned();
            s.store
                .transaction(move |db| {
                    unknown(db, &id, &attempt, "The job's environment was replaced.")
                })
                .await?;
            continue;
        }
        if let Event::JobLookup {
            job_id: Some(job), ..
        } = held::observe(
            s,
            run,
            &attempt,
            ObservationRequest::LookupJob(&call_id),
            retry,
        )
        .await?
        {
            track(s, run, &attempt, &call_id, &job).await?;
        }
    }
    Ok(())
}

fn safe_outcome(
    mut outcome: Outcome,
    secrets: &[String],
    history: &crate::accounts::output_redactions::History,
) -> Result<String> {
    let mut secrets = secrets.to_vec();
    secrets.extend(history.snapshot().iter().cloned());
    match &mut outcome {
        Outcome::Finished {
            receipt,
            disk_error,
            ..
        } => {
            *disk_error = None;
            if receipt.log_truncated {
                // Cutting raw bytes can remove the beginning of a credential. No
                // complete-string redactor can prove the retained fragment is safe.
                receipt.log_tail = "Log exceeded its limit; truncated output was omitted.".into();
            } else {
                receipt.log_tail = crate::run_output::redact(&receipt.log_tail, &secrets);
            }
        }
        Outcome::Unknown { message } => *message = crate::run_output::redact(message, &secrets),
        Outcome::Running => {}
    }
    // State names and disk-recovery metadata are trusted typed fields.
    serde_json::to_string(&outcome).map_err(Error::from)
}

fn record_job_observation(db: &Db<'_>, run: &str, job: &str, value: &str) -> Result<()> {
    let outcome: Outcome = serde_json::from_str(value)?;
    // Keep final evidence visible when an earlier wakeup returned Pending
    // or the provider cannot write to its home after a hard failure.
    if let Outcome::Finished {
        disk_recovery: Some(recovery),
        ..
    } = &outcome
        && recovery != &DiskRecovery::Pending
    {
        let message = recovery.message();
        db.event(
            run,
            &cairn_contracts::EventKind::EngineNotice,
            &message,
            Some(&json!({
                "level": "suggestion", "message": message, "jobId": job, "diskRecovery": recovery,
            })),
        )?;
    }
    if !matches!(
        outcome,
        Outcome::Running
            | Outcome::Finished {
                disk_recovery: Some(DiskRecovery::Pending),
                ..
            }
    ) {
        crate::waits::record_any_job_observation(db, run, job)?;
    }
    Ok(())
}

/// Call inside the same transaction that retires the attempt.
pub(crate) fn unknown(db: &Db<'_>, run: &str, attempt: &str, reason: &str) -> Result<()> {
    let outcome = serde_json::to_string(&json!({
        "state": "unknown", "message": reason, "observedAt": crate::config::now(),
    }))?;
    let updated =
        db.0.prepare(&format!(
            "UPDATE background_jobs SET outcome=CASE
            WHEN {RECOVERING} THEN json_set(outcome,'$.diskRecovery.state','observation_timed_out')
            ELSE ? END WHERE chat_id=? AND attempt_id=? AND {UNSETTLED} RETURNING job_id,outcome"
        ))?
        .query_map(rusqlite::params![outcome, run, attempt], |row| {
            Ok((row.get::<_, Option<String>>(0)?, row.get::<_, String>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for (job, value) in updated {
        if let Some(job) = job {
            record_job_observation(db, run, &job, &value)?;
        }
    }
    Ok(())
}

fn unsettled_chats_sql() -> String {
    format!("SELECT DISTINCT chat_id FROM background_jobs WHERE {UNSETTLED}")
}

/// Observe outside a store transaction: slow controller I/O never holds SQLite.
pub(crate) async fn refresh_all(s: &Service) -> Result<()> {
    let runs = s
        .store
        .read(|db| {
            Ok(db
                .0
                .prepare(&unsettled_chats_sql())?
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?)
        })
        .await?;
    stream::iter(runs).for_each_concurrent(8, |id| async move {
        if let Ok(run) = s.store.run(&id).await
            && let Err(error) = refresh(s, &run).await {
            tracing::debug!(run_id = id, error = %error, "Background job observation unavailable");
        }
    }).await;
    Ok(())
}

pub(crate) async fn reserve(
    s: &Service,
    bearer: &str,
    run: &Value,
    attempt: &str,
    request_id: &str,
    payload: &str,
) -> Result<()> {
    reserve_many(
        s,
        bearer,
        run,
        attempt,
        vec![(request_id.to_owned(), payload.to_owned())],
    )
    .await
}

/// Atomically reserves all slots needed by a compound operation. A failed
/// reservation leaves its caller free to retry without a partial admission.
pub(super) async fn reserve_many(
    s: &Service,
    bearer: &str,
    run: &Value,
    attempt: &str,
    jobs: Vec<(String, String)>,
) -> Result<()> {
    let (run_id, attempt, bearer) = (
        text(run, "chatId").to_owned(),
        attempt.to_owned(),
        bearer.to_owned(),
    );
    s.store.transaction(move |db| {
        let current = crate::project_workspaces::authorize_in(db, &bearer)?;
        let current_attempt = RunCheckpoint::load_in(db, &run_id)?;
        if text(&current, "chatId") != run_id
            || current_attempt.as_ref().and_then(RunCheckpoint::runner_id) != Some(attempt.as_str())
        {
            return Err(Error::conflict("Environment changed before job admission."));
        }
        for (request_id, payload) in jobs {
            let count: i64 = db.0.query_row(
                "SELECT count(*) FROM background_jobs WHERE chat_id=? AND attempt_id=? AND request_id!=?",
                rusqlite::params![run_id, attempt, request_id],
                |row| row.get(0),
            )?;
            if count >= 64 {
                return Err(Error::too_many_requests("Environment job limit reached."));
            }
            db.0.execute(
                "INSERT INTO background_jobs(request_id,chat_id,attempt_id,payload_hash) VALUES(?,?,?,?) ON CONFLICT(request_id) DO NOTHING",
                rusqlite::params![request_id, run_id, attempt, payload],
            )?;
            let matches: bool = db.0.query_row(
                "SELECT payload_hash=? AND attempt_id=? AND chat_id=? FROM background_jobs WHERE request_id=?",
                rusqlite::params![payload, attempt, run_id, request_id],
                |row| row.get(0),
            )?;
            if !matches {
                return Err(Error::conflict("This request previously started a different job."));
            }
        }
        Ok(())
    }).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn refresh_indexes_existing_jobs_and_tracks_settlement_across_reopens() {
        use crate::{run_fixture::DbRunFixture, store::Store};

        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                // Recreate a current-version store from before the index shipped.
                db.0.execute_batch("DROP INDEX background_jobs_unsettled")?;
                for chat in ["reserved", "running", "recovering", "settled"] {
                    db.add_run_fixture(&json!({ "chatId": chat, "status": "running" }))?;
                }
                db.0.execute_batch(
                    r#"INSERT INTO background_jobs VALUES
                        ('a','reserved','one',NULL,'hash',NULL),
                        ('b','running','one','b','hash','{"state":"running"}'),
                        ('c','running','two','c','hash',NULL),
                        ('d','recovering','one','d','hash','{"state":"finished","diskRecovery":{"state":"pending"}}'),
                        ('e','settled','one','e','hash','{"state":"finished"}'),
                        ('f','settled','two',NULL,'hash','{"state":"unknown"}'),
                        ('g','settled','two','g','hash','{"state":"finished","diskRecovery":{"state":"pool_full"}}')"#,
                )?;
                Ok(())
            })
            .await
            .unwrap();
        drop(store);

        let store = Store::open(root.path()).unwrap();
        store
            .read(|db| {
                let sql = unsettled_chats_sql();
                let plan: String =
                    db.0.query_row(&format!("EXPLAIN QUERY PLAN {sql}"), [], |row| row.get(3))?;
                assert!(plan.contains("background_jobs_unsettled"), "{plan}");

                let mut chats =
                    db.0.prepare(&sql)?
                        .query_map([], |row| row.get::<_, String>(0))?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                chats.sort();
                assert_eq!(chats, ["recovering", "reserved", "running"]);
                assert!(has_pending_job(db, "reserved", None)?);
                assert!(!has_pending_job(db, "reserved", Some("one"))?);
                assert!(has_pending_job(db, "running", Some("one"))?);
                assert!(has_pending_job(db, "running", Some("two"))?);
                assert!(!has_pending_job(db, "running", Some("other"))?);
                assert!(has_recovering_job(db, "recovering")?);
                assert!(!has_recovering_job(db, "settled")?);
                Ok(())
            })
            .await
            .unwrap();

        store
            .write(|db| {
                db.0.execute_batch(
                    r#"UPDATE background_jobs SET outcome='{"state":"unknown"}'
                       WHERE chat_id!='settled'"#,
                )?;
                Ok(())
            })
            .await
            .unwrap();
        drop(store);

        Store::open(root.path())
            .unwrap()
            .read(|db| {
                assert!(!db.0.prepare(&unsettled_chats_sql())?.exists([])?);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn an_any_wait_freezes_the_first_receipt_before_the_next_scheduler_tick() {
        use crate::run_fixture::DbRunFixture;

        const FIRST: &str = "77d595dc-97b7-4c13-923d-e163baf49ea8";
        const SECOND: &str = "85836c4f-b1d8-4ed1-bf5d-7415ac54b801";
        for paused in [false, true] {
            let root = tempfile::tempdir().unwrap();
            let store = crate::store::Store::open(root.path()).unwrap();
            store
                .transaction(move |db| {
                    let agent_id = crate::config::MAIN_AGENT_ID;
                    let profile = crate::agent_fixture::profile(json!({ "id": agent_id }))?;
                    db.save_agent(&profile)?;
                    let agent = db.agent_snapshot(agent_id)?.unwrap();
                    let time = crate::config::now();
                    db.save_conversation_boundary(&json!({
                        "id": "chat", "agentId": agent_id, "paused": paused,
                        "wakeup": {
                            "id": "wait", "messageId": "turn", "reason": "Wait", "seconds": 60,
                            "createdAt": time, "wakeAt": time + 60_000,
                            "condition": { "type": "group", "mode": "any", "conditions": [
                                { "type": "job_finished", "jobId": FIRST },
                                { "type": "job_finished", "jobId": SECOND },
                            ] },
                            "members": [{}, {}],
                        },
                    }))?;
                    db.add_run_fixture(&json!({
                        "chatId": "chat", "status": "running",
                        "chatExecution": { "messageId": "turn" },
                        "snapshot": { "agent": agent },
                    }))?;
                    for (request, job) in [("first", FIRST), ("second", SECOND)] {
                        db.0.execute(
                            "INSERT INTO background_jobs VALUES(?,'chat','attempt',?,'hash',NULL)",
                            [request, job],
                        )?;
                    }
                    Ok(())
                })
                .await
                .unwrap();

            for job in [FIRST, SECOND] {
                store
                    .transaction(move |db| {
                        let value = json!({
                            "state": "finished", "receipt": {
                                "exitCode": 0, "elapsedMs": 1, "stopped": false, "timedOut": false,
                                "logTail": "Job complete", "logTruncated": false,
                            },
                        });
                        persist_observed_outcome(
                            db,
                            "chat",
                            job,
                            "attempt",
                            &value.to_string(),
                            false,
                            Some(crate::config::now()),
                        )
                    })
                    .await
                    .unwrap();
            }

            store
                .read(|db| {
                    let wakeup = db.wakeup("chat")?.unwrap();
                    let snapshot = wakeup
                        .progress
                        .observation
                        .expect("the first receipt settled the group");
                    let members = snapshot.members.unwrap();
                    assert_eq!(
                        members[0].result.as_ref().unwrap().job_id.as_deref(),
                        Some(FIRST)
                    );
                    assert!(members[1].result.is_none());
                    let second = result(db, &json!({ "chatId": "chat" }), SECOND, false)?.unwrap();
                    assert_eq!(second.job_id.as_deref(), Some(SECOND));
                    let events: i64 = db.0.query_row(
                        "SELECT count(*) FROM events WHERE chat_id='chat' AND type='chat.wait_ready'",
                        [],
                        |row| row.get(0),
                    )?;
                    assert_eq!(events, 1);
                    Ok(())
                })
                .await
                .unwrap();
        }
    }

    #[test]
    fn wait_labels_are_scoped_and_redacted_before_publishing() {
        let history = crate::accounts::output_redactions::History::default();
        let mut context = JobContext::new(history.clone());
        context
            .names
            .insert("job".into(), "Android\nprivate-value".into());
        history.extend(["private-value".to_owned()]);
        assert!(context.display("other").is_none());
        let label = context.display("job").unwrap();
        assert_eq!(label.short, "Android [redacted]");
        assert_eq!(label.title, label.short);
    }

    #[test]
    fn receipt_publication_uses_current_history_and_omits_raw_truncated_fragments() {
        let history = crate::accounts::output_redactions::History::default();
        let before_request = history.snapshot();
        let secret = "synthetic-private-credential-34567890abcdef";
        history.extend([secret.into()]);
        let receipt = |text: &str, truncated| Outcome::Finished {
            disk_error: None,
            disk_recovery: None,
            receipt: crate::background_jobs::Receipt {
                exit_code: Some(0),
                signal: None,
                elapsed_ms: 1,
                stopped: false,
                timed_out: false,
                log_tail: text.into(),
                log_truncated: truncated,
            },
        };
        let value = safe_outcome(receipt(secret, false), &before_request, &history).unwrap();
        assert!(!value.contains(secret));
        assert!(value.contains("[redacted]"));
        let value =
            safe_outcome(receipt("34567890abcdef", true), &before_request, &history).unwrap();
        assert!(!value.contains("34567890abcdef"));
        assert!(value.contains("omitted"));

        let mut outcome = receipt("pending private output", false);
        if let Outcome::Finished { disk_recovery, .. } = &mut outcome {
            *disk_recovery = Some(DiskRecovery::Pending);
        }
        let value =
            safe_outcome(outcome, &["pending".into(), "finished".into()], &history).unwrap();
        let parsed: Outcome = serde_json::from_str(&value).unwrap();
        assert!(
            matches!(parsed, Outcome::Finished { disk_recovery: Some(DiskRecovery::Pending), receipt, .. }
            if receipt.log_tail == "[redacted] private output")
        );
    }

    #[tokio::test]
    async fn wait_decision_observes_an_accepted_receipt_before_freezing_the_deadline() {
        use crate::run_fixture::DbRunFixture;
        use std::sync::Arc;
        use tokio::sync::oneshot;

        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        let worker = Arc::new(super::super::Worker::default());
        let job = "77d595dc-97b7-4c13-923d-e163baf49ea8";
        store
            .transaction(move |db| {
                db.add_run_fixture(&json!({"chatId":"run","status":"running"}))?;
                db.0.execute(
                    "INSERT INTO background_jobs VALUES('request','run','attempt',?,'hash',NULL)",
                    [job],
                )?;
                Ok(())
            })
            .await
            .unwrap();

        let (accepted, _) = worker.lock_job_receipts("run").await;
        let (deciding, requested) = oneshot::channel();
        let decision_worker = worker.clone();
        let decision_store = store.clone();
        let decision = tokio::spawn(async move {
            deciding.send(()).unwrap();
            let (_receipt, _) = decision_worker.lock_job_receipts("run").await;
            decision_store
                .read(move |db| result_before(db, &json!({"chatId":"run"}), job, true, Some(100)))
                .await
                .unwrap()
        });
        requested.await.unwrap();
        assert!(!decision.is_finished());
        store
            .transaction(move |db| {
                let outcome = json!({
                    "state": "finished",
                    "diskRecovery": {"state":"pending"},
                    "receipt": {
                        "exitCode": 7, "elapsedMs": 1, "stopped": false, "timedOut": false,
                        "logTail": "", "logTruncated": false,
                    }
                });
                persist_observed_outcome(
                    db,
                    "run",
                    job,
                    "attempt",
                    &outcome.to_string(),
                    false,
                    Some(99),
                )
            })
            .await
            .unwrap();
        drop(accepted);
        let observation = decision.await.unwrap().unwrap();
        assert_eq!(observation.state, "completed");
        assert!(observation.display.unwrap().detail.contains("Exit 7"));
    }

    #[tokio::test]
    async fn receipt_timestamp_precedes_its_wait_for_an_earlier_database_write() {
        let worker = super::super::Worker::default();
        let (blocking_write, _) = worker.lock_job_receipts("run").await;
        let mut queued = std::pin::pin!(worker.lock_job_receipts("run"));
        assert!(futures_util::poll!(&mut queued).is_pending());
        let cutoff = crate::config::now();
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        drop(blocking_write);
        let (_receipt, accepted_at) = queued.await;
        assert!(accepted_at <= cutoff);
    }

    #[tokio::test]
    async fn unknown_job_outcomes_preserve_the_observation_deadline() {
        use crate::run_fixture::DbRunFixture;

        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let run = db.add_run_fixture(&json!({
                    "chatId": "run", "status": "running",
                }))?;
                let fenced = crate::config::id();
                let polled = crate::config::id();
                db.0.execute(
                    "INSERT INTO background_jobs VALUES('fenced','run','old',?,'fixture',NULL),
                        ('polled','run','current',?,'fixture',NULL)",
                    [&fenced, &polled],
                )?;
                let deadline = crate::config::now() - 1_000;
                unknown(db, "run", "old", "The controller was lost.")?;
                persist_observed_outcome(
                    db,
                    "run",
                    &polled,
                    "current",
                    &serde_json::to_string(&Outcome::Unknown {
                        message: "The controller could not report a receipt.".into(),
                    })?,
                    false,
                    Some(crate::config::now()),
                )?;
                for job in [&fenced, &polled] {
                    assert_eq!(result(db, &run, job, false)?.unwrap().state, "unavailable");
                    assert!(result_before(db, &run, job, false, Some(deadline))?.is_none());
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn completion_is_scoped_and_unknown_cannot_replace_finished_work() {
        use crate::run_fixture::DbRunFixture;
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store.transaction(|db| {
            db.add_run_fixture(&json!({ "chatId":"run", "status":"running" }))?;
            db.0.execute("INSERT INTO background_jobs VALUES('request','run','attempt','77d595dc-97b7-4c13-923d-e163baf49ea8','hash',?)",[serde_json::to_string(&Outcome::Finished { disk_error: None, disk_recovery: None, receipt: crate::background_jobs::Receipt { exit_code:Some(0),signal:None,elapsed_ms:1,stopped:false,timed_out:false,log_tail:"done".into(),log_truncated:false } })?])?;
            let run = json!({"chatId":"run"});
            assert!(access(db,&json!({"chatId":"another"}),"77d595dc-97b7-4c13-923d-e163baf49ea8").is_err());
            unknown(db,"run","attempt","lost")?;
            let observed = result(db, &run, "77d595dc-97b7-4c13-923d-e163baf49ea8", false)?.unwrap();
            assert_eq!(observed.state,"completed");
            assert_eq!(observed.kind.as_deref(),Some("job_finished"));

            db.0.execute("UPDATE background_jobs SET outcome=json_set(outcome,'$.diskRecovery',json('{\"state\":\"pending\"}')) WHERE chat_id='run'", [])?;
            unknown(db, "run", "attempt", "The environment was retired during recovery.")?;
            let observed = result(db, &run, "77d595dc-97b7-4c13-923d-e163baf49ea8", false)?.unwrap();
            assert!(observed.display.unwrap().detail.contains("did not verify recovery in time"));
            let (timeline, _) = crate::timeline::page(db, "run", i64::MAX, 10)?;
            assert!(timeline.iter().any(|entry| matches!(&entry.content,
                cairn_contracts::TimelineContent::Notice { notice }
                    if notice.prominent && notice.detail.as_deref().is_some_and(|detail| detail.contains("did not verify recovery in time")))));
            db.0.execute(
                r#"UPDATE background_jobs SET outcome=json_set(outcome,'$.diskRecovery',json('{"state":"pending"}'),'$.receiptObservedAt',100) WHERE chat_id='run'"#,
                [],
            )?;
            let cached_result = Outcome::Finished {
                receipt: crate::background_jobs::Receipt {
                    exit_code: Some(0), signal: None, elapsed_ms: 1, stopped: false,
                    timed_out: false, log_tail: String::new(), log_truncated: false,
                },
                disk_error: None,
                disk_recovery: Some(DiskRecovery::QuotaApplied { quota_bytes: 40_u64 << 30 }),
            };
            let job = "77d595dc-97b7-4c13-923d-e163baf49ea8";
            persist_observed_outcome(db, "run", job, "attempt", &serde_json::to_string(&cached_result)?, true, Some(200))?;
            let observed = result(db, &run, job, false)?.unwrap();
            let detail = observed.display.unwrap().detail;
            assert!(detail.contains("40.00 GiB"));
            assert!(detail.contains("done"));
            assert!(result_before(db, &run, job, true, Some(99))?.is_none());
            assert!(result_before(db, &run, job, true, Some(100))?.is_some());
            db.0.execute("UPDATE background_jobs SET outcome=NULL WHERE chat_id='run'", [])?;
            let mut plain_receipt = serde_json::to_value(&cached_result)?;
            plain_receipt.as_object_mut().unwrap().remove("diskRecovery");
            persist_observed_outcome(db, "run", job, "attempt", &plain_receipt.to_string(), false, Some(150))?;
            assert!(result_before(db, &run, job, false, Some(149))?.is_none());
            assert!(result_before(db, &run, job, false, Some(150))?.is_some());
            Ok(())
        }).await.unwrap();
    }
}
