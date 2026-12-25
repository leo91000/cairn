//! Expiration of a conversation's working environment (ADR-0083, local conversation
//! disks). The conversation keeps its history, attachments and artifacts; its next
//! turn starts an empty environment. Expiration detaches the old environment in one
//! transaction. Its physical retirement continues from a durable queue: it never
//! blocks messages or a node change, only the admission of the next environment.
use crate::{
    config::{id, now},
    error::{Error, Result},
    nodes::disk_capacity::PoolStamp,
    recovery::ProcessIdentity,
    run_status::RunStatus,
    service::Service,
    store::Db,
    validation::text,
    worker::checkpoint::{NativeResume, RunCheckpoint},
};
use cairn_contracts::{EnvironmentExpirationCause as Cause, EventKind};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const WARNING: &str = "This conversation's working files will be lost. Its history, attachments and artifacts are kept.";
pub const NODE_WARNING: &str = "The working files of this node's conversations will be lost. Their history, attachments and artifacts are kept.";

/// A fresh placement choice invalidates any preparation that captured its predecessor.
pub(crate) fn require_admission_revision(run: &Value, expected: &Value) -> Result<()> {
    if run["environmentAdmissionRevision"] != *expected {
        return Err(Error::unavailable(format!(
            "{} can admit the previous placement selection: it changed during preparation. Retrying the current destination.",
            crate::nodes::placement::NO_CAPACITY
        )));
    }
    Ok(())
}

/// Claim a detached disk under the same transaction as the ownership checks.
/// Admission observes the retirement before it can materialize a replacement.
pub(crate) fn queue_stale_disk(db: &Db<'_>, run: &str, node: &str) -> Result<Option<String>> {
    if crate::validation::uuid(run).is_err()
        || pending(db, run)?
        || db
            .run_attempts(run)?
            .iter()
            .any(|attempt| attempt.node_id == node && !attempt.released)
    {
        return Ok(None);
    }

    let checkpoint = RunCheckpoint::load_in(db, run)?.unwrap_or_default();
    let owner = checkpoint.node_id.as_ref().and_then(|id| id.as_deref());
    let current = db.run_state(run)?;
    if current.is_some() {
        let placement = db.run_placement(run)?;
        if owner.is_none_or(|id| id == node || crate::validation::uuid(id).is_err())
            || placement.node_id.as_deref() == Some(node)
            || placement.target_node_id.as_deref() == Some(node)
            || db.conversation(run)?.is_some_and(|chat| {
                chat.lifecycle != cairn_contracts::ConversationLifecycle::Active
            })
        {
            return Ok(None);
        }
    } else if db.conversation(run)?.is_some() || owner.is_some() {
        return Ok(None);
    }

    if let Some(entry) = retirements(db, run)?
        .into_iter()
        .find(|r| r.nodes.iter().any(|id| id == node))
    {
        // Never take over an expiration, migration or purge.
        return Ok(entry.stale_disk.then_some(entry.id));
    }
    let Some(volume) = db.get("node-volumes", &format!("{run}:{node}"))? else {
        return Ok(None);
    };
    if volume["runId"] != run
        || volume["nodeId"] != node
        || volume["materialized"] != true
        || !volume["legacyRunId"].is_null()
        || db
            .get(PURGE_RELEASES, &purge_release_key(run, node))?
            .is_some()
    {
        return Ok(None);
    }

    let retirement = Retirement {
        id: id(),
        run_id: run.to_owned(),
        nodes: vec![node.to_owned()],
        expired_at: now(),
        // Manual and automatic claims must both yield to admitted starts
        // and must never hold a ready fallback.
        background: true,
        stale_disk: true,
        fenced: true,
        local: true,
        // Disk-only cleanup must never erase the current manager namespace.
        cleaned: true,
        ..Default::default()
    };
    db.put(RETIREMENTS, &serde_json::to_value(&retirement)?)?;
    Ok(Some(retirement.id))
}

pub(crate) fn pending_disk(db: &Db<'_>, id: &str, node: &str) -> Result<Option<Retirement>> {
    Ok(db
        .get_as::<Retirement>(RETIREMENTS, id)?
        .filter(|entry| entry.nodes.iter().any(|target| target == node)))
}

/// Expirations waiting for the previous execution to stop, keyed by run.
pub(crate) const PENDING: &str = "environment-expirations";
/// Detached environments whose physical cleanup has not finished.
const RETIREMENTS: &str = "environment-retirements";
const RETRY_MS: i64 = 60_000;
const PRESSURE_RECLAIMS: &str = "native-capacity-reclaims";
const DISK_RELEASES: &str = "native-capacity-disk-releases";
const DISK_DELETIONS: &str = "native-capacity-disk-deletions";
const PURGE_RELEASES: &str = "native-capacity-purge-releases";
const NATIVE_START_PENDING: &str = "native_start_pending";

pub(crate) enum ReclaimState {
    Available,
    Waiting(BeforeRetirement),
    Failed(BeforeRetirement),
}

pub(crate) struct BeforeRetirement {
    pub victim: String,
    requester: Value,
    pub same_observation: bool,
}

impl BeforeRetirement {
    pub(crate) fn is_background(&self) -> bool {
        self.requester["backgroundRetirementId"].is_string()
    }

    pub(crate) fn belongs_to(&self, run: &Value) -> bool {
        pressure_requested_by(&self.requester, run)
    }

    pub(crate) fn holds_fallback(&self) -> bool {
        self.requester["fallbackAfter"]
            .as_i64()
            .or_else(|| {
                self.requester["before"]["capturedAt"]
                    .as_i64()
                    .map(|at| at.saturating_add(RETRY_MS))
            })
            .is_some_and(|deadline| now() < deadline)
    }
}

fn pressure_requested_by(record: &Value, run: &Value) -> bool {
    record["requestingRun"].is_string()
        && record["requestingRun"] == run["chatId"]
        && record["requestingExecution"] == *crate::waits::execution_id(run)
        && record["requestingRevision"] == run["environmentAdmissionRevision"]
}

fn pressure_reclaim_key(node: &str) -> String {
    format!("{PRESSURE_RECLAIMS}:{node}")
}

/// A revoked node cannot return to this fleet or confirm erasure. Release
/// the requester's placement barrier without recording any reclaimed bytes.
pub(crate) fn abandon_revoked_reclaim(db: &Db<'_>, node: &str) -> Result<()> {
    db.remove(PRESSURE_RECLAIMS, &pressure_reclaim_key(node))?;
    db.remove(DISK_RELEASES, &disk_release_key(node))?;
    crate::nodes::disk_capacity::forget_retirement_baseline(db, node)?;
    db.0.execute(
        "DELETE FROM records WHERE kind IN (?1,?2) AND json_extract(data, '$.nodeId')=?3",
        [PURGE_RELEASES, DISK_DELETIONS, node],
    )?;
    Ok(())
}

/// A request must give its existing retirement time to settle before
/// considering victims on another node.
pub(crate) fn requesting_reclaims(db: &Db<'_>, run: &Value) -> Result<Vec<String>> {
    Ok(db
        .list(PRESSURE_RECLAIMS)?
        .into_iter()
        .filter(|record| pressure_requested_by(record, run))
        .filter_map(|record| {
            text(&record, "id")
                .strip_prefix(PRESSURE_RECLAIMS)?
                .strip_prefix(':')
                .map(str::to_owned)
        })
        .collect())
}

fn observed_after_release(record: &Value, stamp: Option<&PoolStamp>, captured_at: i64) -> bool {
    let Some(at) = record["releasedAt"].as_i64() else {
        return false;
    };
    let release_stamp: Option<PoolStamp> =
        serde_json::from_value(record["releaseStamp"].clone()).ok();
    stamp
        .zip(release_stamp.as_ref())
        .and_then(|(stamp, previous)| stamp.after(previous))
        // After a reboot or an unstamped acknowledgement, allow every
        // observation that could predate the delete to age out first.
        .unwrap_or_else(|| captured_at > at.saturating_add(30_000))
}

fn disk_release_key(node: &str) -> String {
    format!("{DISK_RELEASES}:{node}")
}

fn disk_deletion_prefix(run: &str, node: &str) -> String {
    format!("{DISK_DELETIONS}:{node}:{run}:")
}

fn disk_deletion_key(run: &str, node: &str, retirement: Option<&str>) -> String {
    format!(
        "{}{}",
        disk_deletion_prefix(run, node),
        retirement.unwrap_or("purge")
    )
}

fn save_disk_deletion(
    db: &Db<'_>,
    key: &str,
    node: &str,
    before: Option<&Value>,
    background: bool,
) -> Result<()> {
    db.put(
        DISK_DELETIONS,
        &json!({
            "id": key,
            "nodeId": node,
            "before": before,
            "wholeRetirement": true,
            "background": background,
        }),
    )?;
    Ok(())
}

fn tracks_native_disk_deletion(db: &Db<'_>, node: &str) -> Result<bool> {
    Ok(db.node_boundary(node)?.as_ref().is_some_and(|record| {
        record["revoked"] != true && crate::native::policy::node_native(record)
    }))
}

/// Preserve the last observation known to predate the physical request.
pub(crate) fn begin_disk_deletion(
    db: &Db<'_>,
    run: &str,
    node: &str,
    retirement: Option<&str>,
) -> Result<()> {
    let id = disk_deletion_key(run, node, retirement);
    let existing = db.get(DISK_DELETIONS, &id)?;
    if existing.is_none() && !tracks_native_disk_deletion(db, node)? {
        return Ok(());
    }
    // The logical expiration may precede this physical fence. Foreground
    // admission can use its existing budget until this fence is published.
    let background = match (existing.as_ref(), retirement) {
        (Some(existing), _) => existing["background"] == true,
        (None, Some(retirement)) => db
            .get(RETIREMENTS, retirement)?
            .is_some_and(|value| value["runId"] == run && value["background"] == true),
        (None, None) => false,
    };
    if background && crate::nodes::disk_capacity::native_starts_pending(db, node)? {
        return Err(Error::coded(
            503,
            NATIVE_START_PENDING,
            "Waiting for a native execution to start before retiring an inactive disk.",
        ));
    }
    if existing.is_none() {
        let before = crate::nodes::disk_capacity::retirement_baseline(db, node)?;
        save_disk_deletion(db, &id, node, before.as_ref(), background)?;
    }
    if background {
        set_background_deletion_in_flight(db, run, node, retirement, true)?;
    }
    Ok(())
}

pub(crate) fn set_background_deletion_in_flight(
    db: &Db<'_>,
    run: &str,
    node: &str,
    retirement: Option<&str>,
    in_flight: bool,
) -> Result<()> {
    db.0.prepare_cached(
        "UPDATE records SET data=json_set(data,'$.inFlight',?3)
         WHERE kind=?1 AND id=?2 AND json_extract(data,'$.background')=1",
    )?
    .execute(rusqlite::params![
        DISK_DELETIONS,
        disk_deletion_key(run, node, retirement),
        in_flight
    ])?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum BackgroundDeletion {
    InFlight,
    Unacknowledged,
}

pub(crate) fn background_disk_deletion(
    db: &Db<'_>,
    node: &str,
) -> Result<Option<BackgroundDeletion>> {
    let in_flight: Option<bool> =
        db.0.prepare_cached(
            "SELECT MAX(coalesce(json_extract(data, '$.inFlight'), 0)) FROM records
             WHERE kind=?1 AND json_extract(data, '$.nodeId')=?2
               AND json_extract(data, '$.background')=1",
        )?
        .query_row([DISK_DELETIONS, node], |row| row.get(0))?;
    Ok(in_flight.map(|active| {
        if active {
            BackgroundDeletion::InFlight
        } else {
            BackgroundDeletion::Unacknowledged
        }
    }))
}

/// A later sample could already include a partial unlink. The unchanged
/// pre-delete sample is available while the controller owns the operation.
pub(crate) fn usable_capacity_sample(
    db: &Db<'_>,
    node: &str,
    stamp: Option<&PoolStamp>,
    captured_at: i64,
) -> Result<bool> {
    if db.get(DISK_RELEASES, &disk_release_key(node))?.is_some() {
        return Ok(false);
    }
    let deletions = db.json_rows(
        "SELECT data FROM records WHERE kind=?1 AND json_extract(data, '$.nodeId')=?2",
        [DISK_DELETIONS, node],
    )?;
    Ok(deletions.iter().all(|record| {
        let before = &record["before"];
        stamp.is_some_and(|stamp| {
            before["capturedAt"] == captured_at
                && serde_json::from_value::<PoolStamp>(before["stamp"].clone())
                    .is_ok_and(|old| &old == stamp)
        })
    }))
}

pub(crate) fn finish_disk_deletion(
    db: &Db<'_>,
    run: &str,
    node: &str,
    retirement: Option<&str>,
    stamp: Option<&PoolStamp>,
) -> Result<()> {
    let key = disk_deletion_key(run, node, retirement);
    let background = db
        .get(DISK_DELETIONS, &key)?
        .is_some_and(|record| record["background"] == true);
    let fallback_after = scheduled_fallback_deadline(db, node)?;
    if let Some(id) = retirement
        && db
            .get(RETIREMENTS, id)?
            .is_some_and(|entry| entry["staleDisk"] == true)
    {
        crate::nodes::cleanup::acknowledged(db, id, node)?;
        if stamp.is_none() && !tracks_native_disk_deletion(db, node)? {
            let at = now();
            db.set_as(&format!("vm-disk-release:{node}"), &at, Some(at + RETRY_MS))?;
        }
    }
    confirm_pressure_release(db, run, node, stamp, fallback_after, background)?;
    db.remove(DISK_DELETIONS, &key)
}

fn purge_release_key(run: &str, node: &str) -> String {
    format!("{PURGE_RELEASES}:{run}:{node}")
}

/// Publish the purge fence before the controller can erase any files.
pub(crate) fn begin_purge_release(db: &Db<'_>, run: &str, node: &str) -> Result<bool> {
    if !tracks_native_disk_deletion(db, node)? {
        return Ok(false);
    }
    let id = purge_release_key(run, node);
    if db.get(PURGE_RELEASES, &id)?.is_none() {
        db.put(
            PURGE_RELEASES,
            &json!({
                "id": id,
                "runId": run,
                "nodeId": node,
                "fallbackAfter": now().saturating_add(RETRY_MS),
            }),
        )?;
    }
    Ok(true)
}

pub(crate) fn finish_purge_release(
    db: &Db<'_>,
    run: &str,
    node: &str,
    stamp: Option<&PoolStamp>,
) -> Result<()> {
    finish_disk_deletion(db, run, node, None, stamp)?;
    // A confirmed whole-disk purge supersedes routine retirements for this disk.
    // Their records may be forgotten before any cleanup worker can replay them.
    let prefix = disk_deletion_prefix(run, node);
    let upper = format!("{prefix}\u{10ffff}");
    db.0.execute(
        "DELETE FROM records WHERE kind=?1 AND id>=?2 AND id<?3",
        [DISK_DELETIONS, &prefix, &upper],
    )?;
    forget_purge_release(db, run, node)
}

/// No conversation remains to replay the purge. Acknowledgement of the
/// orphan's entire disk supersedes only that disk's interrupted purge.
pub(crate) fn finish_orphan_purge(db: &Db<'_>, run: &str, node: &str) -> Result<()> {
    db.remove(DISK_DELETIONS, &disk_deletion_key(run, node, None))?;
    forget_purge_release(db, run, node)
}

pub(crate) fn forget_purge_release(db: &Db<'_>, run: &str, node: &str) -> Result<()> {
    db.remove(PURGE_RELEASES, &purge_release_key(run, node))
}

/// Keep unacknowledged disks fenced, but permit a fallback during cleanup backoff.
pub(crate) fn defer_purge_releases(db: &Db<'_>, run: &str) -> Result<()> {
    db.0.execute(
        "UPDATE records SET data=json_set(data, '$.fallbackAfter', 0)
         WHERE kind=?1 AND json_extract(data, '$.runId')=?2
           AND json_extract(data, '$.fallbackAfter')>0",
        [PURGE_RELEASES, run],
    )?;
    Ok(())
}

pub(crate) fn pending_purge_nodes(db: &Db<'_>, run: &str) -> Result<Vec<String>> {
    let rows =
        db.0.prepare_cached(
            "SELECT json_extract(data, '$.nodeId') FROM records
         WHERE kind=?1 AND json_extract(data, '$.runId')=?2
         ORDER BY updated_at DESC",
        )?
        .query_map([PURGE_RELEASES, run], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScheduledRetirement {
    Clear,
    Pending,
    Deferred,
    Background,
}

/// A disk already scheduled for retirement can satisfy this admission.
/// The oldest unresolved cleanup bounds how long a ready fallback waits.
pub(crate) fn scheduled_retirement(db: &Db<'_>, node: &str) -> Result<ScheduledRetirement> {
    let receipt = db.get(DISK_RELEASES, &disk_release_key(node))?;
    let deadline = scheduled_fallback_deadline(db, node)?
        .into_iter()
        .chain(
            receipt
                .as_ref()
                .filter(|receipt| receipt["background"] != true)
                .map(release_fallback_deadline),
        )
        .min();
    Ok(match deadline {
        None if receipt.is_some() || background_retirement_pending(db, node)? => {
            ScheduledRetirement::Background
        }
        None => ScheduledRetirement::Clear,
        Some(until) if until > now() => ScheduledRetirement::Pending,
        Some(_) => ScheduledRetirement::Deferred,
    })
}

/// A failed disk must not starve other detached disks on a healthy
/// controller. Preserve the native post-delete measurement barrier.
pub(crate) fn stale_cleanup_available(db: &Db<'_>, node: &str) -> Result<bool> {
    if db.get(DISK_RELEASES, &disk_release_key(node))?.is_some() {
        return Ok(false);
    }
    Ok(db
        .0
        .prepare_cached(
            "SELECT NOT EXISTS(SELECT 1 FROM records, json_each(records.data, '$.nodes') AS n
         WHERE records.kind=?1 AND n.value=?2 AND json_extract(records.data, '$.error') IS NULL)",
        )?
        .query_row([RETIREMENTS, node], |row| row.get(0))?)
}

/// When every destination is full, give newly detached disks a bounded
/// chance to satisfy admission before sacrificing a usable workspace elsewhere.
/// A failed request in backoff must not stall the other nodes.
pub(crate) fn awaiting_detached_capacity(db: &Db<'_>, node: &str) -> Result<bool> {
    let since = now() - RETRY_MS;
    // A VM heartbeat is dated on arrival and may have been collected
    // before the ACK. A ready destination bypasses this wait altogether.
    if db.kv(&format!("vm-disk-release:{node}"))?.is_some() {
        return Ok(true);
    }
    if db
        .get(DISK_RELEASES, &disk_release_key(node))?
        .is_some_and(|receipt| receipt["releasedAt"].as_i64().is_some_and(|at| at > since))
    {
        return Ok(true);
    }

    Ok(db
        .0
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM records, json_each(records.data, '$.nodes') AS n
         WHERE records.kind=?1 AND n.value=?2
           AND json_extract(records.data, '$.staleDisk')=1
           AND json_extract(records.data, '$.expiredAt')>?3
           AND json_extract(records.data, '$.error') IS NULL)",
        )?
        .query_row(rusqlite::params![RETIREMENTS, node, since], |row| {
            row.get(0)
        })?)
}

fn background_retirement_pending(db: &Db<'_>, node: &str) -> Result<bool> {
    Ok(db
        .0
        .prepare_cached(
            "SELECT EXISTS(SELECT 1 FROM records, json_each(records.data, '$.nodes') AS n
         WHERE records.kind=?1 AND n.value=?2 AND json_extract(records.data, '$.background')=1)",
        )?
        .query_row([RETIREMENTS, node], |row| row.get(0))?)
}

fn release_fallback_deadline(receipt: &Value) -> i64 {
    receipt["fallbackAfter"].as_i64().unwrap_or_else(|| {
        receipt["releasedAt"]
            .as_i64()
            .unwrap_or(0)
            .saturating_add(RETRY_MS)
    })
}

fn scheduled_fallback_deadline(db: &Db<'_>, node: &str) -> Result<Option<i64>> {
    let at = now();
    let oldest_retirement: Option<i64> =
        db.0.prepare_cached(
            "SELECT MIN(CASE WHEN coalesce(json_extract(records.data, '$.retryAfter'), 0) > ?3
                         THEN 0 ELSE coalesce(json_extract(records.data, '$.expiredAt'), updated_at) END)
             FROM records, json_each(records.data, '$.nodes') AS n
             WHERE records.kind=?1 AND n.value=?2
               AND coalesce(json_extract(records.data, '$.background'), 0)=0",
        )?
        .query_row(rusqlite::params![RETIREMENTS, node, at], |row| row.get(0))?;
    let fallback_after: Option<i64> =
        db.0.prepare_cached(
            "SELECT MIN(json_extract(data, '$.fallbackAfter')) FROM records
         WHERE kind=?1 AND json_extract(data, '$.nodeId')=?2",
        )?
        .query_row([PURGE_RELEASES, node], |row| row.get(0))?;
    Ok(oldest_retirement
        .map(|expired| expired.saturating_add(RETRY_MS))
        .into_iter()
        .chain(fallback_after)
        .min())
}

/// Remember a verified post-delete report, even if the node later disconnects.
pub(crate) fn observe_pressure_release(
    db: &Db<'_>,
    node: &str,
    stamp: Option<&PoolStamp>,
    captured_at: i64,
) -> Result<()> {
    let release = disk_release_key(node);
    if let Some(receipt) = db.get(DISK_RELEASES, &release)?
        && stamp.is_some()
        && observed_after_release(&receipt, stamp, captured_at)
    {
        db.remove(DISK_RELEASES, &release)?;
    }
    let Some(mut record) = db.get(PRESSURE_RECLAIMS, &pressure_reclaim_key(node))? else {
        return Ok(());
    };
    if stamp.is_some()
        && record["observedRelease"] != true
        && observed_after_release(&record, stamp, captured_at)
    {
        record["observedRelease"] = true.into();
        db.put(PRESSURE_RECLAIMS, &record)?;
    }
    Ok(())
}

/// Wait for physical retirement and then for a post-delete capacity sample.
pub(crate) fn pressure_reclaim_state(
    db: &Db<'_>,
    node: &str,
    stamp: Option<&PoolStamp>,
    captured_at: i64,
) -> Result<ReclaimState> {
    let Some(reclaim) = db.get(PRESSURE_RECLAIMS, &pressure_reclaim_key(node))? else {
        return Ok(ReclaimState::Available);
    };
    let before = || {
        let saved_stamp: Option<PoolStamp> =
            serde_json::from_value(reclaim["before"]["stamp"].clone()).ok();
        BeforeRetirement {
            victim: text(&reclaim, "victim").to_owned(),
            requester: reclaim.clone(),
            same_observation: stamp.is_some()
                && saved_stamp.as_ref() == stamp
                && reclaim["before"]["capturedAt"] == captured_at,
        }
    };
    let waiting = || ReclaimState::Waiting(before());
    if reclaim["observedRelease"] == true {
        return Ok(ReclaimState::Available);
    }
    if reclaim["releasedAt"].is_number() {
        return Ok(waiting());
    }
    let victim = text(&reclaim, "victim");
    let retirement = retirements(db, victim)?
        .into_iter()
        .find(|entry| entry.nodes.iter().any(|id| id == node));
    Ok(match retirement {
        Some(entry) if entry.error.is_some() => ReclaimState::Failed(before()),
        Some(_) => waiting(),
        // Administrative removal can retire this request outside the worker.
        // Never use an unconfirmed shortfall to start a second deletion.
        None => ReclaimState::Failed(before()),
    })
}

/// Both the retirement worker and explicit purge acknowledge the same node
/// capacity barrier when the controller confirms a physical deletion.
fn confirm_pressure_release(
    db: &Db<'_>,
    run: &str,
    node: &str,
    stamp: Option<&PoolStamp>,
    fallback_after: Option<i64>,
    background: bool,
) -> Result<()> {
    // Revocation can commit while a deletion is awaiting its ACK. Keep
    // the erasure receipt, but never reinstate a capacity fence for a
    // controller that can no longer publish a fresh observation.
    let record = db.node_boundary(node)?;
    if record
        .as_ref()
        .is_some_and(|record| record["revoked"] == true)
    {
        return Ok(());
    }
    if stamp.is_some()
        || record
            .as_ref()
            .is_some_and(crate::native::policy::node_native)
    {
        let key = disk_release_key(node);
        let latest = db.get(DISK_RELEASES, &key)?;
        let previous = latest.as_ref().and_then(|receipt| {
            serde_json::from_value::<PoolStamp>(receipt["releaseStamp"].clone()).ok()
        });
        if stamp
            .zip(previous.as_ref())
            .and_then(|(new, previous)| new.after(previous))
            != Some(false)
        {
            let at = now();
            let deadline = fallback_after
                .into_iter()
                .chain(
                    latest
                        .as_ref()
                        .filter(|receipt| receipt["background"] != true)
                        .map(release_fallback_deadline),
                )
                .min();
            let background_only = background && deadline.is_none();
            let deadline = deadline.unwrap_or_else(|| {
                if background_only {
                    0
                } else {
                    at.saturating_add(RETRY_MS)
                }
            });
            db.put(
                DISK_RELEASES,
                &json!({
                    "id": key,
                    "releasedAt": at,
                    "releaseStamp": stamp,
                    "fallbackAfter": deadline,
                    "background": background_only,
                }),
            )?;
        }
    }
    if let Some(mut reclaim) = db.get(PRESSURE_RECLAIMS, &pressure_reclaim_key(node))?
        && reclaim["victim"] == run
        && reclaim["releasedAt"].is_null()
    {
        reclaim["releasedAt"] = now().into();
        reclaim["releaseStamp"] = serde_json::to_value(stamp)?;
        db.put(PRESSURE_RECLAIMS, &reclaim)?;
    }
    Ok(())
}

pub(crate) fn reclaim_under_pressure(
    db: &Db<'_>,
    node: &str,
    victim: &str,
    requester: Option<&Value>,
) -> Result<()> {
    let before = crate::nodes::disk_capacity::retirement_baseline(db, node)?;
    let expiration = Expiration {
        preserve_pins: true,
        ..Expiration::new(Cause::Inactivity)
    };
    request_in(db, victim, &expiration, false)?;
    let background_retirement = if requester.is_none() {
        let retirement = crate::error::required(
            db.run(victim)?
                .and_then(|run| run["environmentRetirementId"].as_str().map(str::to_owned)),
            "The expired environment has no disk retirement.",
        )?;
        let mut record = crate::error::required(
            db.get(RETIREMENTS, &retirement)?,
            "Disk retirement not found.",
        )?;
        record["background"] = true.into();
        db.put(RETIREMENTS, &record)?;
        Some(retirement)
    } else {
        None
    };
    // A background cleanup fences stale capacity without delaying a ready fallback.
    let fallback_after = requester.map_or(0, |_| now().saturating_add(RETRY_MS));
    db.put(
        PRESSURE_RECLAIMS,
        &json!({
            "id": pressure_reclaim_key(node),
            "victim": victim,
            "requestingRun": requester.map(|run| &run["chatId"]),
            "requestingExecution": requester.map(crate::waits::execution_id),
            "requestingRevision": requester.map(|run| &run["environmentAdmissionRevision"]),
            "backgroundRetirementId": background_retirement,
            "fallbackAfter": fallback_after,
            "before": before,
        }),
    )?;
    db.audit(
        "chat.environment.capacity_reclaimed",
        &json!({
            "runId": victim,
            "nodeId": node,
        }),
    )
}

/// The distinct confirmation of every operation that discards working files.
pub(crate) fn require_discard(confirmed: bool, warning: &str) -> Result<()> {
    if confirmed {
        return Ok(());
    }
    Err(Error::conflict(format!(
        "{warning} Repeat with discardWorkingFiles: true to confirm."
    )))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Expiration {
    pub cause: Cause,
    /// Node imposed on the first admission of the next environment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destination: Option<String>,
    /// The conversation's own agent changed node: its turn continues there.
    #[serde(default)]
    pub continue_turn: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) preserve_pins: bool,
}

impl Expiration {
    pub(crate) fn new(cause: Cause) -> Self {
        Self {
            cause,
            destination: None,
            continue_turn: false,
            preserve_pins: false,
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pending {
    id: String,
    run_id: String,
    expired_at: i64,
    #[serde(flatten)]
    expiration: Expiration,
    /// Detached environment metadata while the interrupted worker finishes fencing.
    #[serde(default)]
    environment: Value,
    #[serde(default)]
    cancelled: bool,
    /// The accepted continuation's identity anchors queue settlement even
    /// when a new message supersedes the wait.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wait_input_turn: Option<String>,
}

impl Pending {
    fn retained_wait_input(&self, db: &Db<'_>, run: &Value) -> Result<Option<&str>> {
        let Some(turn) = self.wait_input_turn.as_deref() else {
            return Ok(None);
        };
        if self.cancelled || run["chatExecution"]["messageId"] != turn {
            return Ok(None);
        }
        let checkpoint = RunCheckpoint::load_in(db, &self.run_id)?;
        let launched = checkpoint
            .as_ref()
            .and_then(|saved| saved.launched_turn.as_deref());
        let unconfirmed_revocation = self.expiration.cause == Cause::NodeRevocation
            && run["status"] != RunStatus::Succeeded
            && checkpoint
                .as_ref()
                .is_some_and(RunCheckpoint::managed_start_outcome_unknown);
        Ok((launched != Some(turn) || unconfirmed_revocation).then_some(turn))
    }
}

// A durable launch claim can outlive the worker that wrote it. Retirement
// keeps that checkpoint until the controller has been fenced.
fn unconfirmed_wait_start(
    db: &Db<'_>,
    run: &str,
    turn: &str,
    cause: Cause,
) -> Result<Option<RunCheckpoint>> {
    Ok(RunCheckpoint::load_in(db, run)?.filter(|checkpoint| {
        checkpoint.launched_turn.as_deref() == Some(turn)
            && if cause == Cause::NodeRevocation {
                checkpoint.managed_start_outcome_unknown()
            } else {
                checkpoint.native_start_outcome_unknown()
            }
    }))
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RetiredAttempt {
    pub(crate) id: String,
    pub(crate) node_id: String,
}

/// What the retired environment still occupies, captured when it was detached.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Retirement {
    pub(crate) id: String,
    pub(crate) run_id: String,
    /// Pre-v45 manager directories and controller disks retain their physical name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) legacy_run_id: Option<String>,
    pub(crate) cause: Option<Cause>,
    pub(crate) expired_at: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) background: bool,
    /// Disk-only retirement, independent of any environment expiration.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) stale_disk: bool,
    /// Nodes that may still hold a disk of the retired environment.
    pub(crate) nodes: Vec<String>,
    pub(crate) attempt: Option<String>,
    pub(crate) attempt_node: Option<String>,
    /// Includes admission that materialized before checkpoint publication failed.
    #[serde(default)]
    pub(crate) attempts: Vec<RetiredAttempt>,
    /// Older turns may have released capacity before their manager plan was erased.
    #[serde(default)]
    pub(crate) manager_plans: Vec<String>,
    pub(crate) process: Option<ProcessIdentity>,
    pub(crate) isolated: bool,
    pub(crate) account_id: Option<String>,
    pub(crate) workspaces: Vec<Value>,
    pub(crate) projects: Vec<Value>,
    /// The previous execution is confirmed stopped, or its node lease lapsed.
    pub(crate) fenced: bool,
    /// Manager namespaces and recovery/account references are logically detached.
    pub(crate) local: bool,
    /// Physical erasure may keep retrying after the new environment is admitted.
    #[serde(default)]
    pub(crate) cleaned: bool,
    pub(crate) error: Option<String>,
    pub(crate) retry_after: Option<i64>,
}

impl Retirement {
    pub(crate) fn physical_id(&self) -> &str {
        self.legacy_run_id.as_deref().unwrap_or(&self.run_id)
    }

    // v45 replaced the checkpoint before restart recovery could settle
    // held jobs. Only the captured attempts are fenced here.
    fn settle_legacy_jobs(&self, db: &Db<'_>) -> Result<()> {
        for attempt in self.plan_ids() {
            // A superseded v45 boundary may no longer name this receipt.
            // Jobs still record the exact attempt owner.
            let owner: Option<String> = if self.physical_id() == self.run_id {
                db.0.query_row(
                    "SELECT CASE WHEN count(DISTINCT chat_id)=1 THEN max(chat_id) END
                     FROM background_jobs WHERE attempt_id=?1",
                    [&attempt],
                    |row| row.get(0),
                )?
            } else {
                None
            };
            crate::worker::jobs::unknown(
                db,
                owner.as_deref().unwrap_or(&self.run_id),
                &attempt,
                "The retired environment stopped before job completion was confirmed.",
            )?;
        }
        Ok(())
    }

    fn plan_ids(&self) -> Vec<String> {
        let mut ids = self
            .attempt
            .iter()
            .cloned()
            .chain(self.attempts.iter().map(|attempt| attempt.id.clone()))
            .chain(self.manager_plans.iter().cloned())
            .collect::<Vec<_>>();
        ids.sort();
        ids.dedup();
        ids
    }
}

/// A restart ends the requests of the previous process. Their capacity fences
/// remain until a node acknowledges the unlink or the request is retried.
pub(crate) fn restore_interrupted_deletion_fences(db: &Db<'_>) -> Result<()> {
    db.0.prepare_cached(
        "UPDATE records SET data=json_remove(data,'$.inFlight')
         WHERE kind=?1 AND json_extract(data,'$.inFlight')=1",
    )?
    .execute([DISK_DELETIONS])?;
    Ok(())
}

/// Why the next environment of `run` cannot start yet, if it cannot.
pub fn admission_blocked(db: &Db<'_>, run: &str) -> Result<bool> {
    retirement_blocks(db, run, None)
}

/// During startup only, v45 may have admitted an unpublished replacement
/// before the old receipt was repaired. That reservation is still eligible
/// for the normal unclaimed-attempt checks unless a retirement owns it.
pub(crate) fn retirement_blocks(
    db: &Db<'_>,
    run: &str,
    recovering_attempt: Option<&str>,
) -> Result<bool> {
    if db.get(PENDING, run)?.is_some() {
        return Ok(true);
    }
    Ok(retirements(db, run)?.iter().any(|entry| {
        if entry.fenced && entry.local {
            return false;
        }
        entry.legacy_run_id.is_none()
            || recovering_attempt.is_none_or(|attempt| {
                entry.attempt.as_deref() == Some(attempt)
                    || entry.attempts.iter().any(|held| held.id == attempt)
                    || entry.manager_plans.iter().any(|plan| plan == attempt)
            })
    }))
}

/// Nodes that must delete the retired disk of `run` before admitting its next environment.
pub fn retiring_nodes(db: &Db<'_>, run: &str) -> Result<Vec<String>> {
    Ok(retirements(db, run)?
        .into_iter()
        .flat_map(|retirement| retirement.nodes)
        .collect())
}

pub fn pending(db: &Db<'_>, run: &str) -> Result<bool> {
    Ok(db.get(PENDING, run)?.is_some())
}

/// Runs whose working environment is on `node`.
pub(crate) fn runs_on_node(db: &Db<'_>, node: &str) -> Result<Vec<String>> {
    let mut runs =
        db.0.prepare_cached(
            "SELECT r.chat_id FROM conversation_executions r LEFT JOIN conversation_checkpoints c ON c.chat_id=r.chat_id
             WHERE (json_type(r.boundary,'$.environmentExpired') IS NOT 'true'
                 AND (r.placement_node_id=?1 OR json_extract(c.state,'$.nodeId')=?1))
                OR EXISTS(SELECT 1 FROM placements p JOIN attempts a ON a.id=p.id
                    WHERE p.chat_id=r.chat_id AND p.node_id=?1 AND a.released=0
                      AND (json_type(r.boundary,'$.environmentExpired') IS NOT 'true'
                        OR r.placement_target_node_id IS NULL OR r.placement_target_node_id=p.node_id)
                      AND NOT EXISTS(SELECT 1 FROM records retired
                          WHERE retired.kind='environment-retirements'
                            AND json_extract(retired.data,'$.runId')=r.chat_id
                            AND (json_extract(retired.data,'$.attempt')=a.id
                              OR EXISTS(SELECT 1 FROM json_each(retired.data,'$.attempts') held
                                  WHERE json_extract(held.value,'$.id')=a.id))))",
        )?
        .query_map([node], |row| row.get::<_, String>(0))?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    runs.sort();
    runs.dedup();
    Ok(runs)
}

/// A revoked node's environments expire with it. `idle` names the runs whose
/// previous executions already stopped.
pub(crate) fn expire_node_in(
    db: &Db<'_>,
    node: &str,
    idle: &std::collections::HashSet<String>,
) -> Result<Vec<String>> {
    let mut expired = Vec::new();
    for run in runs_on_node(db, node)? {
        let purging = db
            .conversation(&run)?
            .is_some_and(|chat| chat.lifecycle == cairn_contracts::ConversationLifecycle::Purging);
        if db.get(PENDING, &run)?.is_some() || purging {
            continue;
        }
        request_in(
            db,
            &run,
            &Expiration::new(Cause::NodeRevocation),
            !idle.contains(&run),
        )?;
        expired.push(run);
    }
    Ok(expired)
}

pub(crate) fn continuation_pending(db: &Db<'_>, run: &str) -> Result<bool> {
    Ok(db
        .get(PENDING, run)?
        .is_some_and(|pending| pending["continueTurn"] == true))
}

/// Explicit Stop wins over the automatic continuation recorded by a self move.
pub(crate) fn cancel_continuation_in(db: &Db<'_>, run: &str) -> Result<()> {
    if let Some(mut pending) = db.get(PENDING, run)? {
        pending["continueTurn"] = false.into();
        pending["cancelled"] = true.into();
        db.put(PENDING, &pending)?;
    }
    Ok(())
}

/// Runs whose expiration waits for their interrupted execution to stop.
pub(crate) async fn pending_runs(s: &Service) -> Result<std::collections::HashSet<String>> {
    Ok(s.store
        .list(PENDING)
        .await?
        .iter()
        .map(|pending| text(pending, "runId").to_owned())
        .collect())
}

/// Captured worktree registrations must also be removed by explicit deletion.
pub(crate) fn detached_worktrees(db: &Db<'_>, run: &str) -> Result<Vec<(Vec<Value>, Vec<Value>)>> {
    let mut environments = retirements(db, run)?
        .into_iter()
        .filter(|retirement| !retirement.local)
        .map(|retirement| (retirement.workspaces, retirement.projects))
        .collect::<Vec<_>>();
    if let Some(pending) = db.get(PENDING, run)? {
        let environment = &pending["environment"];
        environments.push((
            environment["workspaces"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
            crate::service::run_projects(environment),
        ));
    }
    Ok(environments)
}

/// A purged conversation deletes everything of its run, including retired environments.
pub(crate) fn forget_in(db: &Db<'_>, run: &str) -> Result<()> {
    db.remove(PENDING, run)?;
    for retirement in retirements(db, run)? {
        db.remove(RETIREMENTS, &retirement.id)?;
    }
    Ok(())
}

fn retirements(db: &Db<'_>, run: &str) -> Result<Vec<Retirement>> {
    db.list(RETIREMENTS)?
        .into_iter()
        .filter(|retirement| retirement["runId"] == run)
        .map(|retirement| Ok(serde_json::from_value(retirement)?))
        .collect()
}

// A superseded v45 receipt may have no chat pointer. Attempt IDs are
// globally unique, so check every outstanding disk owner regardless of
// which run key still names it. Purge has already erased its own disks.
fn unclaimed_plans(
    db: &Db<'_>,
    mut plans: Vec<String>,
    purged: Option<&str>,
) -> Result<Vec<String>> {
    if plans.is_empty() {
        return Ok(plans);
    }
    let mut pending = std::collections::HashSet::new();
    for record in db.list(RETIREMENTS)? {
        if purged.is_some_and(|run| record["runId"] == run)
            || record["nodes"].as_array().is_none_or(Vec::is_empty)
        {
            continue;
        }
        let entry: Retirement = serde_json::from_value(record)?;
        pending.extend(entry.plan_ids());
    }
    plans.retain(|attempt| !pending.contains(attempt));
    Ok(plans)
}

/// Detaches the environment immediately. A live worker retains its execution
/// checkpoint solely to finish stopping. A managed wait may also keep the
/// checkpoint for its startup result after a manager restart. Returns whether
/// the caller must signal a live worker to stop.
pub(crate) fn request_in(
    db: &Db<'_>,
    run_id: &str,
    expiration: &Expiration,
    live: bool,
) -> Result<bool> {
    let run = crate::error::required(db.run(run_id)?, "Run not found")?;
    if db.get(PENDING, run_id)?.is_some() {
        return Err(Error::conflict(
            "The working environment is already being retired.",
        ));
    }
    let expired_at = now();
    crate::chats::questions::close_open(db, run_id)?;
    let active = RunStatus::of(&run).is_some_and(RunStatus::is_active);
    let mut had_wait = false;
    let mut preserve_wait_boundary = false;
    let mut wait_input_turn = None;
    if let Some(mut chat) = db.conversation(run_id)? {
        if active && crate::chats::continuation::accepted_wait_input(db, &chat, &run)? {
            wait_input_turn = run["chatExecution"]["messageId"]
                .as_str()
                .map(str::to_owned);
        }
        crate::chats::continuation::restore_retiring_takeover(db, &mut chat, &run, false)?;
        had_wait = chat.wakeup.is_some();
        let claimed_wait = active
            && run["waitInputId"].is_string()
            && RunCheckpoint::load_in(db, run_id)?
                .is_some_and(|checkpoint| checkpoint.wait_launch_claimed(&run));
        preserve_wait_boundary = (active
            && chat.wakeup.as_ref().is_some_and(|wakeup| {
                wakeup.message_id.as_deref() == run["chatExecution"]["messageId"].as_str()
            }))
            || claimed_wait
            || (!had_wait && crate::chats::continuation::preserves_queue(db, &chat, &run)?);
        if had_wait
            && !active
            && run["status"] != RunStatus::Succeeded
            && !crate::chats::continuation::accepted_resume(db, &chat, &run)?
        {
            // Retirement can run before the chat tick observes a terminal failure.
            chat.wakeup = None;
        }
        chat.environment_expired = true;
        chat.environment_expired_at = Some(expired_at);
        chat.environment_error = None;
        chat.environment_retry_after = None;
        db.save_conversation(&chat)?;
    }
    let mut boundary = json!({
        "environmentExpired": true,
        "environmentExpiredAt": expired_at,
        "environmentExpirationCause": expiration.cause,
        "environmentAdmissionRevision": id(),
    });
    // A message can replace the wakeup before or during retirement. Preserve
    // the old turn's boundary so its settlement keeps unclaimed work queued.
    if preserve_wait_boundary {
        boundary["retiredWait"] = json!({ "messageId": run["chatExecution"]["messageId"] });
    }
    db.update_run_boundary(run_id, &boundary)?;
    db.revoke_mcp_run(run_id)?;
    let stopped = !run["cancelRequestedAt"].is_null();
    let mut expiration = expiration.clone();
    expiration.continue_turn &= !stopped && !had_wait;
    let fence_before_detaching =
        if let Some(turn) = wait_input_turn.as_deref().filter(|_| !live && !stopped) {
            unconfirmed_wait_start(db, run_id, turn, expiration.cause)?.is_some()
        } else {
            false
        };
    if !live && !fence_before_detaching {
        detach_in(db, run_id, &expiration, expired_at)?;
        return Ok(false);
    }
    let completing_chat =
        RunStatus::of(&run) == Some(RunStatus::Succeeded) && run["recoveryPending"] == true;
    // An idle environment only waits for a message. Its owner sees this request
    // and closes it, so the finished turn keeps its result.
    let resting = RunStatus::of(&run) == Some(RunStatus::Succeeded)
        && match RunCheckpoint::load_in(db, run_id)? {
            Some(saved) => crate::worker::idle::resting(db, run_id, &saved)?,
            None => false,
        };
    let finishing_native =
        resting || RunCheckpoint::finishing_native_turn_in(db, run_id, completing_chat)?;
    if !stopped && !finishing_native {
        db.change_run(
            run_id,
            crate::runs::RunChanges::cancel_requested_at(Some(now())),
        )?;
    }
    db.event(
        run_id,
        &EventKind::Status,
        &format!(
            "Environment expired {}. {WARNING}",
            expiration.cause.reason()
        ),
        Some(&json!({
            "environmentExpiredAt": expired_at,
            "environmentExpirationCause": expiration.cause,
        })),
    )?;
    let pending = Pending {
        id: run_id.to_owned(),
        run_id: run_id.to_owned(),
        expired_at,
        expiration: expiration.clone(),
        environment: run,
        cancelled: stopped,
        wait_input_turn,
    };
    db.change_run(
        run_id,
        crate::runs::RunChanges {
            session_id: Some(None),
            resume_available: Some(false),
            workspace: Some(None),
            placement: Some(Box::new(crate::nodes::run_placement::PlacementChanges {
                node_id: Some(None),
                target_node_id: Some(expiration.destination),
                pinned_node_id: (expiration.cause != Cause::NodeRevocation).then_some(None),
                preferred_node_id: (expiration.cause != Cause::NodeRevocation).then_some(None),
                ..Default::default()
            })),
            boundary: Some(json!({ "workspaces": [], "backup": null, "storage": null, "environmentRetirementId":null })),
            ..Default::default()
        },
    )?;
    db.put(PENDING, &serde_json::to_value(pending)?)?;
    Ok(live && !finishing_native)
}

/// Applies a retirement once its previous execution can be detached.
fn detach_pending_in(db: &Db<'_>, run_id: &str) -> Result<()> {
    let Some(pending) = db.get(PENDING, run_id)? else {
        return Ok(());
    };
    let pending: Pending = serde_json::from_value(pending)?;
    let current = crate::error::required(db.run(run_id)?, "Run not found")?;
    let retained_wait = pending
        .retained_wait_input(db, &current)?
        .map(str::to_owned);
    let retain_unconfirmed = retained_wait.is_some();
    let mut expiration = pending.expiration;
    if let Some(turn) = retained_wait {
        expiration.continue_turn = false;
        db.update_run_boundary(run_id, &json!({ "retiredWait": { "messageId": turn } }))?;
    }
    if !pending.cancelled
        && current["chatExecution"]["messageId"]
            == pending.environment["chatExecution"]["messageId"]
        && let Some(mut chat) = db.conversation(run_id)?
        && chat.wakeup.is_none()
    {
        // A refusal may have arrived after the first snapshot. If revocation
        // hid the exact startup result, keep the receipt in the lost environment's
        // card. Either case waits for new input and never replays this turn.
        crate::chats::continuation::restore_retiring_takeover(
            db,
            &mut chat,
            &pending.environment,
            retain_unconfirmed,
        )?;
        if chat.wakeup.is_some() {
            expiration.continue_turn = false;
            db.save_conversation(&chat)?;
            db.update_run_boundary(
                run_id,
                &json!({
                    "retiredWait": { "messageId": current["chatExecution"]["messageId"] },
                }),
            )?;
        }
    }
    if pending.cancelled {
        expiration.continue_turn = false;
    } else if (pending.environment["status"] == RunStatus::Succeeded
        || current["status"] == RunStatus::Succeeded)
        && db
            .conversation(run_id)?
            .is_some_and(|chat| chat.wakeup.is_some())
    {
        db.change_run(
            run_id,
            crate::runs::RunChanges {
                status: Some(RunStatus::Succeeded),
                finished_at: current["finishedAt"]
                    .is_null()
                    .then_some(Some(pending.expired_at)),
                cancel_requested_at: Some(None),
                ..Default::default()
            },
        )?;
    }
    expiration.destination = current["targetNodeId"].as_str().map(str::to_owned);
    detach_environment_in(
        db,
        run_id,
        &expiration,
        pending.expired_at,
        Some(pending.environment),
    )
}

/// Readers may observe the stopped run while its retirement record still
/// owns the queue boundary, before detachment publishes the durable marker.
pub(crate) fn pending_keeps_wait_queue(db: &Db<'_>, run: &Value) -> Result<bool> {
    if run["environmentExpired"] != true {
        return Ok(false);
    }
    let Some(pending) = db.get(PENDING, crate::validation::text(run, "chatId"))? else {
        return Ok(false);
    };
    let pending: Pending = serde_json::from_value(pending)?;
    Ok(pending.retained_wait_input(db, run)?.is_some())
}

/// Releases the old environment from the run and queues its physical retirement.
fn detach_in(db: &Db<'_>, run_id: &str, expiration: &Expiration, expired_at: i64) -> Result<()> {
    detach_environment_in(db, run_id, expiration, expired_at, None)
}

fn detach_environment_in(
    db: &Db<'_>,
    run_id: &str,
    expiration: &Expiration,
    expired_at: i64,
    environment: Option<Value>,
) -> Result<()> {
    let stopped_live_worker = environment.is_some();
    db.remove(PENDING, run_id)?;
    let Some(mut run) = db.run(run_id)? else {
        return Ok(());
    };
    crate::nodes::placement::release_unclaimed(db, Some(run_id))?;
    let checkpoint = RunCheckpoint::load_in(db, run_id)?.unwrap_or_default();
    if crate::worker::finish_native_cleanup_before_detach(db, run_id, &checkpoint)? {
        run = crate::error::required(db.run(run_id)?, "Run not found")?;
    }
    let environment = environment
        .filter(Value::is_object)
        .unwrap_or_else(|| run.clone());
    let placement = db.run_placement(run_id)?;

    let mut nodes = db
        .list("node-volumes")?
        .into_iter()
        .filter(|volume| {
            volume["runId"] == run_id
                && volume["legacyRunId"].is_null()
                && (volume["materialized"] == true || volume["stagingCleanup"] == true)
        })
        .map(|volume| text(&volume, "nodeId").to_owned())
        .collect::<Vec<_>>();
    for node in [
        checkpoint.node_id.clone().flatten(),
        environment["nodeId"].as_str().map(str::to_owned),
    ]
    .into_iter()
    .flatten()
    {
        if !nodes.contains(&node) {
            nodes.push(node);
        }
    }
    let recorded = db.attempts()?;
    let manager_plans = recorded
        .iter()
        .filter(|attempt| attempt.run_id == run_id)
        .map(|attempt| attempt.id.clone())
        .collect();
    let attempts = recorded
        .into_iter()
        .filter(|attempt| attempt.run_id == run_id && !attempt.released)
        .map(|attempt| RetiredAttempt {
            id: attempt.id,
            node_id: attempt.node_id,
        })
        .collect::<Vec<_>>();
    for attempt in &attempts {
        if !nodes.contains(&attempt.node_id) {
            nodes.push(attempt.node_id.clone());
        }
    }
    let isolated = run["isolated"] == true || checkpoint.isolated();
    let attempt_node = checkpoint
        .node_id
        .clone()
        .flatten()
        .or_else(|| environment["nodeId"].as_str().map(str::to_owned))
        .or_else(|| placement.node_id.clone())
        .or_else(|| isolated.then(|| crate::nodes::LOCAL_NODE_ID.to_owned()));
    if isolated
        && let Some(node) = &attempt_node
        && !nodes.contains(node)
    {
        nodes.push(node.clone());
    }
    let retirement = Retirement {
        id: id(),
        run_id: run_id.to_owned(),
        cause: Some(expiration.cause),
        expired_at,
        nodes,
        attempt: checkpoint.runner_id().map(str::to_owned),
        attempt_node,
        attempts,
        manager_plans,
        process: checkpoint.process().cloned(),
        isolated,
        account_id: run["accountId"].as_str().map(str::to_owned),
        workspaces: environment["workspaces"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|workspace| workspace["kind"] == "worktree")
            .cloned()
            .collect(),
        projects: crate::service::run_projects(&environment)
            .into_iter()
            .map(|project| json!({ "id": project["id"], "path": project["path"] }))
            .collect(),
        ..Default::default()
    };
    let retirement_id = retirement.id.clone();
    db.put(RETIREMENTS, &serde_json::to_value(retirement)?)?;

    let chat = db.conversation(run_id)?;
    let interrupted = RunStatus::of(&run).is_some_and(RunStatus::is_active);
    let waiting = chat.as_ref().is_some_and(|chat| chat.wakeup.is_some());
    let chat_ready = chat.as_ref().is_none_or(|chat| {
        chat.lifecycle == cairn_contracts::ConversationLifecycle::Active && !chat.paused
    });
    let replay_refused = checkpoint.antigravity_replay_refused_for(&run)
        || (run["snapshot"]["agent"]["provider"] == "antigravity"
            && run["retry"]["cause"]["startup"] == false
            && run["retry"]["nextAttemptAt"].is_number());
    let native_replay_refused = checkpoint.native_replay_refused();
    let claimed_wait = checkpoint.wait_launch_claimed(&run);
    let native_storage_wait = matches!(
        checkpoint.native_resume,
        Some(NativeResume::WaitingForStorage { .. })
    );
    let leaving_native_continuation = expiration.cause == Cause::NodeChange
        && placement.execution_backend.as_deref() == Some("firecracker")
        && matches!(
            checkpoint.native_resume,
            Some(NativeResume::Preparing { .. })
        );
    let resume = expiration.continue_turn
        && chat_ready
        && !waiting
        && !replay_refused
        && !native_replay_refused
        && !claimed_wait
        && !native_storage_wait
        && !leaving_native_continuation
        && run["chatExecution"].is_object();
    let node_change = expiration.cause == Cause::NodeChange;
    let keep_pins = expiration.preserve_pins || expiration.cause == Cause::NodeRevocation;

    let mut boundary = json!({
        "environmentExpired": true,
        "environmentExpiredAt": expired_at,
        "environmentExpirationCause": expiration.cause,
        "environmentRetirementId": retirement_id,
        // The retirement fences the old execution. Recovery must not contact
        // its node before the next environment is placed.
        "isolated": false,
        "backup": null,
        "storage": null,
        "requiredRuntimeId": null,
        "requiredRuntime": null,
        "runtimeId": null,
        "workspaces": [],
        "contextUsage": null,
    });
    let mut changes = crate::runs::RunChanges {
        session_id: Some(None),
        resume_available: Some(false),
        workspace: Some(None),
        recovery_pending: Some(false),
        capacity_wait_until: Some(None),
        account_wait_reason: Some(None),
        placement: Some(Box::new(crate::nodes::run_placement::PlacementChanges {
            node_id: Some(None),
            target_node_id: Some(expiration.destination.clone()),
            preferred_node_id: (!keep_pins && !stopped_live_worker).then_some(None),
            pinned_node_id: (!keep_pins && !stopped_live_worker).then_some(None),
            node_state: Some(None),
            ..Default::default()
        })),
        ..Default::default()
    };
    let mut fresh = RunCheckpoint {
        completed: Some(true),
        antigravity_fresh_input_for: replay_refused.then(|| {
            crate::waits::execution_id(&run)
                .as_str()
                .unwrap_or(run_id)
                .to_owned()
        }),
        ..Default::default()
    };
    if resume {
        fresh.completed = Some(false);
        fresh.launched = Some(false);
        // An earlier attempt of this turn may have delivered its message.
        fresh.launched_turn = checkpoint.launched_turn.clone();
        fresh.turn_pending = Some(true);
        // A planned move may continue known-unsent work under its existing
        // startup cutoff. A confirmed storage wait belonged to the old hold.
        fresh.native_resume = checkpoint
            .native_resume
            .filter(|resume| matches!(resume, NativeResume::Preparing { .. }));
        fresh.native_resume_quota_required = checkpoint.native_resume_quota_required;
        fresh.remaining_ms = Some(crate::run_limits::budget_ms(&run["snapshot"]["agent"]));
        let mut execution = run["chatExecution"].clone();
        execution["context"] = crate::chats::handoff_context(db, run_id)?.into();
        execution["recovery"] = false.into();
        boundary["chatExecution"] = execution;
        changes.status = Some(RunStatus::Queued);
        changes.cancel_requested_at = Some(None);
        changes.error = Some(None);
        changes.finished_at = Some(None);
        changes.retry = Some(None);
    } else if interrupted {
        changes.status = Some(RunStatus::Cancelled);
        changes.finished_at = Some(Some(now()));
        changes.retry = Some(None);
        changes.summary = Some(if leaving_native_continuation {
            "The pending native continuation stopped when this conversation moved to Firecracker."
                .to_owned()
        } else {
            format!(
                "Stopped: working environment removed {}.",
                expiration.cause.reason()
            )
        });
    }
    changes.boundary = Some(boundary);
    db.change_run(run_id, changes)?;
    if (native_replay_refused || native_storage_wait || leaving_native_continuation)
        && !checkpoint.completed()
        && run["status"] != RunStatus::Succeeded
    {
        // Settle before discarding the launch evidence. Retiring the disk
        // cannot revoke input the provider may already have received.
        if let Some(chat) = &chat
            && let Some(ended) = db.run(run_id)?
        {
            crate::chats::settle_turn(db, &chat.id, &ended)?;
        }
    }
    if native_replay_refused || claimed_wait {
        fresh.completed = checkpoint.completed;
        fresh.launched = checkpoint.launched;
        fresh.launched_turn.clone_from(&checkpoint.launched_turn);
    }
    if native_replay_refused {
        fresh.native_resume = checkpoint.native_resume;
        fresh.native_history.clone_from(&checkpoint.native_history);
    }
    fresh.store_in(db, run_id)?;

    let destination = expiration
        .destination
        .as_deref()
        .and_then(|node| db.node_boundary(node).ok().flatten())
        .and_then(|node| node["name"].as_str().map(str::to_owned));
    let next = if resume {
        "The conversation continues in a fresh environment"
    } else {
        "The next message starts a fresh environment"
    };
    let next = match (&destination, node_change) {
        (Some(name), true) => format!("{next} on {name}."),
        _ => format!("{next}."),
    };
    db.event(
        run_id,
        &EventKind::Status,
        &format!(
            "Environment removed {}. Conversation history, uploads and published artifacts are retained. {next}",
            expiration.cause.reason()
        ),
        Some(&json!({
            "environmentExpiredAt": expired_at,
            "environmentExpirationCause": expiration.cause,
        })),
    )?;

    // Terminal settlement can pause the chat and advance its revision.
    if let Some(mut chat) = db.conversation(run_id)? {
        chat.environment_expired = !resume;
        chat.environment_expired_at = Some(expired_at);
        chat.environment_error = None;
        chat.environment_retry_after = None;
        if resume {
            chat.cancelled_by_deletion = false;
        }
        db.save_conversation(&chat)?;
    }
    db.revoke_mcp_run(run_id)?;
    db.audit(
        "chat.environment.expired",
        &json!({ "runId": run_id, "cause": expiration.cause, "nodeId": expiration.destination }),
    )
}

impl Service {
    /// Expires the environment of `run` now, interrupting its live execution first.
    pub(crate) async fn expire_environment<F>(
        &self,
        run: &str,
        expiration: Expiration,
        authorize: F,
    ) -> Result<()>
    where
        F: FnOnce(&Db<'_>) -> Result<()> + Send + 'static,
    {
        let preparation = self.worker.run_preparation_lock(run).await;
        let idle = preparation.try_lock_owned().ok();
        let active = self.worker.active.lock().await;
        let live = idle.is_none() || active.contains_key(run);
        let owner = run.to_owned();
        let interrupt = self
            .store
            .transaction(move |db| {
                authorize(db)?;
                request_in(db, &owner, &expiration, live)
            })
            .await?;
        if interrupt && let Some(cancel) = active.get(run) {
            cancel.cancel();
        }
        drop(active);
        drop(idle);
        self.worker.wake_held(run).await;
        self.worker.notify_retirement();
        self.worker.notify();
        Ok(())
    }

    /// Detaches environments whose interrupted execution has stopped since its expiration.
    pub async fn detach_stopped_environments(&self) -> Result<()> {
        for pending in self.store.list(PENDING).await? {
            let pending: Pending = serde_json::from_value(pending)?;
            let run = pending.run_id.clone();
            let preparation = self.worker.run_preparation_lock(&run).await;
            let Ok(_preparation) = preparation.try_lock_owned() else {
                continue;
            };
            if self.worker.active.lock().await.contains_key(&run) {
                continue;
            }
            let checkpoint =
                if let Some(turn) = pending.wait_input_turn.filter(|_| !pending.cancelled) {
                    let id = run.clone();
                    let cause = pending.expiration.cause;
                    self.store
                        .read(move |db| unconfirmed_wait_start(db, &id, &turn, cause))
                        .await?
                } else {
                    None
                };
            if let Some(checkpoint) = checkpoint {
                // Before resetting the checkpoint, let the exact controller
                // prove whether this continuation reached its provider.
                if let Err(error) =
                    crate::recovery::fence_attempt(self, &pending.environment, Some(&checkpoint))
                        .await
                {
                    tracing::warn!(run_id = %run, status = error.status, "Wait continuation fence pending");
                    continue;
                }
            }
            let active = self.worker.active.lock().await;
            if active.contains_key(&run) {
                continue;
            }
            self.store
                .transaction(move |db| detach_pending_in(db, &run))
                .await?;
            drop(active);
        }
        Ok(())
    }

    pub(crate) async fn retire_stale_disk(&self, run: &str, node: &str) -> Result<()> {
        let (run, node) = (run.to_owned(), node.to_owned());
        let requested_node = node.clone();
        let retirement = self
            .store
            .transaction(move |db| {
                queue_stale_disk(db, &run, &node)?.ok_or_else(|| {
                    Error::conflict(
                        "The conversation still owns this node's disk or the inventory changed.",
                    )
                })
            })
            .await?;
        self.worker.notify_retirement();
        self.retire_environments().await?;
        if self
            .store
            .read(move |db| pending_disk(db, &retirement, &requested_node))
            .await?
            .is_some()
        {
            return Err(Error::unavailable(
                "The stale disk retirement is queued and will retry in the background.",
            ));
        }
        Ok(())
    }

    /// Fencing and logical namespace detachment run independently of slow erasure.
    pub(crate) async fn detach_retired_environments(&self) -> Result<()> {
        for value in self.store.list(RETIREMENTS).await? {
            let mut retirement: Retirement = serde_json::from_value(value)?;
            if (retirement.local && retirement.fenced)
                || retirement.retry_after.unwrap_or(0) > now()
            {
                continue;
            }
            let preparation = self.worker.run_preparation_lock(&retirement.run_id).await;
            let Ok(_preparation) = preparation.try_lock_owned() else {
                continue;
            };
            let Some(current) = self.store.get(RETIREMENTS, &retirement.id).await? else {
                continue;
            };
            retirement = serde_json::from_value(current)?;
            if retirement.local && retirement.fenced {
                continue;
            }
            if let Err(error) = self.detach_retirement(&mut retirement).await {
                self.store
                    .transaction(move |db| {
                        save_progress(db, retirement, Some(error.message), false)
                    })
                    .await?;
            }
        }
        Ok(())
    }

    /// Convenience for explicit cleanup and tests; the worker uses two independent loops.
    pub async fn retire_environments(&self) -> Result<()> {
        self.detach_retired_environments().await?;
        self.cleanup_retired_environments().await
    }

    /// Physical retirement cannot hold the logical-detachment loop or admission.
    pub(crate) async fn cleanup_retired_environments(&self) -> Result<()> {
        let _cleanup = self.worker.retirement_cleanup.lock().await;
        let mut due = self
            .store
            .list(RETIREMENTS)
            .await?
            .into_iter()
            .map(serde_json::from_value::<Retirement>)
            .collect::<std::result::Result<Vec<_>, _>>()?;
        due.retain(|retirement| {
            retirement.local && retirement.fenced && retirement.retry_after.unwrap_or(0) <= now()
        });
        due.sort_by_key(|retirement| retirement.expired_at);
        for mut retirement in due {
            if self.shutdown.is_cancelled() {
                break;
            }
            let error = self
                .retire(&mut retirement)
                .await
                .err()
                .map(|error| error.message);
            let done = error.is_none() && retirement.nodes.is_empty() && retirement.cleaned;
            self.store
                .transaction(move |db| save_progress(db, retirement, error, done))
                .await?;
        }
        self.worker.notify();
        Ok(())
    }

    /// Whole-conversation deletion targets the new disk name. Finish any
    /// outstanding legacy names first, under the same cleanup lock.
    pub(crate) async fn purge_legacy_environments(&self, run: &str) -> Result<()> {
        let owned = run.to_owned();
        for mut retirement in self.store.read(move |db| retirements(db, &owned)).await? {
            if retirement.legacy_run_id.is_none() {
                continue;
            }
            self.detach_retirement(&mut retirement).await?;
            self.retire(&mut retirement).await?;
            if !retirement.nodes.is_empty() {
                return Err(Error::unavailable("Waiting for legacy disk retirement."));
            }
            self.store
                .transaction(move |db| save_progress(db, retirement, None, true))
                .await?;
        }
        Ok(())
    }

    /// Explicit purge still waits for every detached namespace to be erased.
    /// The caller owns the retirement cleanup gate and has fenced all disks/ACKs.
    pub(crate) async fn purge_retired_resources(&self, run: &str) -> Result<()> {
        let owned = run.to_owned();
        let (entries, plans) = self
            .store
            .read(move |db| {
                let entries = retirements(db, &owned)?;
                let plans = entries.iter().flat_map(Retirement::plan_ids).collect();
                Ok((entries, unclaimed_plans(db, plans, Some(&owned))?))
            })
            .await?;
        if !plans.is_empty() {
            crate::conversation_deletion::retired::erase_plans(self, &plans).await?;
        }
        for retirement in entries {
            let directory = crate::conversation_deletion::retired::directory(self, &retirement.id);
            if tokio::fs::try_exists(directory).await? {
                crate::conversation_deletion::retired::erase(
                    self,
                    run,
                    &retirement.id,
                    &retirement.workspaces,
                    &retirement.projects,
                )
                .await?;
            }
        }
        Ok(())
    }

    async fn detach_retirement(&self, retirement: &mut Retirement) -> Result<()> {
        if !retirement.fenced {
            crate::recovery::fence_retired(
                self,
                retirement.attempt.as_deref(),
                retirement.attempt_node.as_deref(),
                retirement.process.as_ref(),
                retirement.isolated,
            )
            .await?;
            for attempt in &retirement.attempts {
                if retirement.attempt.as_deref() == Some(attempt.id.as_str()) {
                    continue;
                }
                crate::recovery::fence_retired(
                    self,
                    Some(&attempt.id),
                    Some(&attempt.node_id),
                    None,
                    true,
                )
                .await?;
            }
        }

        let run = retirement.run_id.clone();
        if !retirement.local {
            // Preserve a completed fence across a failed directory rename.
            // Admission still waits for the local flag.
            retirement.fenced = true;
            if let Some(old) = &retirement.legacy_run_id {
                // There must never be a replacement namespace under the old UUID.
                crate::conversation_deletion::retired::detach_namespaces(self, old, &retirement.id)
                    .await?;
            } else {
                crate::conversation_deletion::retired::detach(self, &run, &retirement.id).await?;
            }
        }

        // A partially repaired receipt can lack the fence alone. Publish the
        // last flag and job outcomes together, including on retry.
        let mut detached = retirement.clone();
        *retirement = self
            .store
            .transaction(move |db| {
                if detached.legacy_run_id.is_some() {
                    detached.settle_legacy_jobs(db)?;
                }

                // A broken v45 retirement did not gate admission under the
                // chat ID. Never reset a replacement's account or storage.
                let owns_current = detached.legacy_run_id.is_none()
                    || db.run(&run)?.is_some_and(|current| {
                        current["environmentExpired"] == true
                            && current["environmentRetirementId"] == detached.id
                    });
                if !detached.local && owns_current {
                    db.remove_account_lease(&run)?;
                    db.update_run_boundary(&run, &json!({ "storage": null }))?;
                }
                detached.local = true;
                detached.fenced = true;
                db.put(RETIREMENTS, &serde_json::to_value(&detached)?)?;
                Ok(detached)
            })
            .await?;

        // This commit opens admission, independently of physical cleanup.
        self.worker.notify();
        self.worker.notify_retirement();
        Ok(())
    }

    async fn retire(&self, retirement: &mut Retirement) -> Result<()> {
        let mut failure = None;
        let mut remaining = Vec::new();
        for node in std::mem::take(&mut retirement.nodes) {
            if let Err(error) =
                crate::conversation_deletion::delete_retired_disk(self, retirement, &node).await
            {
                let (run, target, id) = (
                    retirement.run_id.clone(),
                    node.clone(),
                    retirement.id.clone(),
                );
                if let Err(fence_error) = self
                    .store
                    .transaction(move |db| {
                        set_background_deletion_in_flight(db, &run, &target, Some(&id), false)
                    })
                    .await
                {
                    failure.get_or_insert(fence_error);
                }
                // A disk-only batch reports this deferral to its observers
                // instead of keeping a dialog open for an unrelated start.
                if retirement.stale_disk || error.code.as_deref() != Some(NATIVE_START_PENDING) {
                    failure.get_or_insert(error);
                }
                remaining.push(node);
            }
        }
        retirement.nodes = remaining;
        let released = serde_json::to_value(&retirement)?;
        let plans = if retirement.nodes.is_empty() {
            retirement.plan_ids()
        } else {
            Vec::new()
        };
        // A bundled controller can still need a shared plan to find failed
        // cleanup. Several retirements can capture the same attempt, so wait
        // for every owner to acknowledge its disk before erasing that plan.
        let plans = self
            .store
            .transaction(move |db| {
                db.put(RETIREMENTS, &released)?;
                unclaimed_plans(db, plans, None)
            })
            .await?;
        self.worker.notify();
        if !plans.is_empty()
            && let Err(error) =
                crate::conversation_deletion::retired::erase_plans(self, &plans).await
        {
            failure.get_or_insert(error);
        }
        if !retirement.cleaned {
            match crate::conversation_deletion::retired::erase(
                self,
                retirement.physical_id(),
                &retirement.id,
                &retirement.workspaces,
                &retirement.projects,
            )
            .await
            {
                Ok(()) => retirement.cleaned = true,
                Err(error) => {
                    failure.get_or_insert(error);
                }
            }
        }
        failure.map_or(Ok(()), Err)
    }
}

fn save_progress(
    db: &Db<'_>,
    mut retirement: Retirement,
    error: Option<String>,
    done: bool,
) -> Result<()> {
    let run = retirement.run_id.clone();
    let current = db
        .run(&run)?
        .is_some_and(|run| run["environmentRetirementId"] == retirement.id);
    if done {
        db.remove(RETIREMENTS, &retirement.id)?;
    } else {
        retirement.retry_after = error.as_ref().map(|_| now() + RETRY_MS);
        retirement.error.clone_from(&error);
        db.put(RETIREMENTS, &serde_json::to_value(retirement)?)?;
    }
    // The expired conversation shows why its previous environment is still retained.
    if let Some(mut chat) = db.conversation(&run)?
        && current
        && chat.environment_error != error
        && (error.is_none() || chat.environment_expired)
    {
        chat.environment_error = error;
        db.save_conversation(&chat)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_fixture::DbRunFixture;

    #[tokio::test]
    async fn retiring_an_unfinished_turn_never_turns_its_wait_into_a_success() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store
            .transaction(|db| {
                for live in [false, true] {
                    let chat = id();
                    let run = chat.clone();
                    let time = now();
                    db.save_conversation_boundary(&json!({
                        "id": chat,
                        "wakeup": {
                            "id": "wait", "messageId": "turn", "reason": "Wait", "seconds": 1,
                            "createdAt": time - 2_000, "wakeAt": time - 1_000,
                        },
                    }))?;
                    db.add_run_fixture(&json!({
                        "chatId": chat, "status": "running",
                        "sessionId": "saved", "workspace": "/saved",
                        "chatExecution": { "messageId": "turn", "text": "Finish the job" },
                    }))?;
                    request_in(
                        db,
                        &run,
                        &Expiration {
                            cause: Cause::NodeRevocation,
                            destination: None,
                            continue_turn: true,
                            preserve_pins: false,
                        },
                        live,
                    )?;
                    if live {
                        db.change_run(&run, crate::runs::RunChanges::status(RunStatus::Cancelled))?;
                        detach_pending_in(db, &run)?;
                    }
                    let retired = db.run(&run)?.unwrap();
                    let chat = db.conversation(&chat)?.unwrap();
                    assert_eq!(retired["status"], RunStatus::Cancelled);
                    assert_eq!(retired["retiredWait"]["messageId"], "turn");
                    assert!(retired["sessionId"].is_null());
                    assert_eq!(chat.wakeup.as_ref().unwrap().id, "wait");
                    assert_eq!(
                        crate::chats::continuation::resume_state(db, &chat, Some(&retired), now())?
                            .unwrap()
                            .state,
                        cairn_contracts::ChatWaitResumeState::EnvironmentLost,
                    );
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn retiring_an_environment_does_not_keep_a_failed_turns_wait() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store
            .transaction(|db| {
                let (chat, turn) = (id(), id());
                let run = chat.clone();
                let time = now();
                db.save_conversation_boundary(&json!({
                    "id": chat,
                    "wakeup": {
                        "id": id(), "messageId": turn, "reason": "Wait", "seconds": 1,
                        "createdAt": time - 2_000, "wakeAt": time - 1_000,
                    },
                }))?;
                db.add_run_fixture(&json!({
                    "chatId": chat, "status": "failed", "finishedAt": time,
                    "chatExecution": { "messageId": turn, "text": "Finish the job" },
                }))?;
                request_in(
                    db,
                    &run,
                    &Expiration {
                        cause: Cause::NodeChange,
                        destination: Some(id()),
                        continue_turn: true,
                        preserve_pins: false,
                    },
                    false,
                )?;

                let retired = db.run(&run)?.unwrap();
                let chat = db.conversation(&chat)?.unwrap();
                assert_eq!(retired["status"], RunStatus::Failed);
                assert!(retired["retiredWait"].is_null());
                assert!(chat.wakeup.is_none());
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn retiring_a_native_wait_keeps_the_unclaimed_followups_in_order() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store
            .transaction(|db| {
                let (chat, turn, first, second) = (id(), id(), id(), id());
                let run = chat.clone();
                let time = now();
                db.save_conversation_boundary(&json!({
                    "id": chat,
                    "wakeup": {
                        "id": id(), "messageId": turn, "reason": "Wait", "seconds": 1,
                        "createdAt": time - 2_000, "wakeAt": time - 1_000,
                    },
                }))?;
                db.add_run_fixture(&json!({
                    "chatId": chat, "status": "running", "startedAt": time - 5_000,
                    "executionBackend": "native", "sessionId": "saved",
                    "chatExecution": { "messageId": turn, "text": "Finish the job" },
                }))?;
                db.save_checkpoint_boundary(&run, &json!({
                    "launched": true, "launchedTurn": turn, "runnerId": id(),
                    "prepared": { "backend": "native", "isolated": true },
                    "nativeResume": { "state": "dispatched", "deadline": time + 60_000 },
                    "nativeSteeringReady": true,
                }))?;
                for (id, status, created_at) in [
                    (&turn, "delivered", time - 5_000),
                    (&first, "queued", time - 4_000),
                    (&second, "queued", time - 3_000),
                ] {
                    db.put_message(&json!({
                        "id": id, "chatId": chat, "text": id, "status": status, "createdAt": created_at,
                    }))?;
                    crate::conversation_writers::record_message(
                        db, &chat, id, &crate::conversation_writers::EntryWriter::Person("fixture-owner".into()),
                    )?;
                }
                request_in(db, &run, &Expiration::new(Cause::NodeRevocation), false)?;

                let retired = db.run(&run)?.unwrap();
                let chat = db.conversation(&chat)?.unwrap();
                assert_eq!(retired["status"], RunStatus::Cancelled);
                assert!(crate::chats::continuation::retirement_blocks_wait(db, &chat, &retired)?);
                assert!(!chat.paused);
                let queued: Vec<_> = db.conversation_messages(&chat.id)?
                    .into_iter()
                    .filter(|message| message.status == cairn_contracts::MessageStatus::Queued)
                    .map(|message| message.id.clone())
                    .collect();
                assert_eq!(queued, [first, second]);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_message_during_a_self_move_does_not_replay_the_waiting_turn() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store
            .transaction(|db| {
                let (chat, turn, next, destination) = (id(), id(), id(), id());
                let run = chat.clone();
                let time = now();
                db.save_conversation_boundary(&json!({
                    "id": chat,
                    "agentId": crate::config::MAIN_AGENT_ID,
                    "nativeProvenanceUnknown": false,
                    "wakeup": {
                        "id": id(), "messageId": turn, "reason": "Wait", "seconds": 1,
                        "createdAt": time - 2_000, "wakeAt": time - 1_000,
                    },
                }))?;
                db.add_run_fixture(&json!({
                    "chatId": chat, "status": "running",
                    "sessionId": "saved", "workspace": "/saved",
                    "chatExecution": { "messageId": turn, "text": "Finish the job" },
                    "snapshot": { "agent": { "id": crate::config::MAIN_AGENT_ID, "provider": "claude" } },
                }))?;
                let saved = db.run(&run)?.unwrap();
                db.save_agent(&serde_json::from_value(saved["snapshot"]["agent"].clone())?)?;
                assert!(request_in(
                    db,
                    &run,
                    &Expiration {
                        cause: Cause::NodeChange,
                        destination: Some(destination.clone()),
                        continue_turn: true,
                        preserve_pins: false,
                    },
                    true,
                )?);
                let message = crate::chats::send_as_in(
                    db,
                    &chat,
                    json!({ "id": next, "text": "Continue from the saved result", "mode": "queue" }),
                    &crate::native::policy::Origin::default(),
                )?;
                assert_eq!(message["status"], "queued");
                let chat = db.conversation(&chat)?.unwrap();
                assert!(chat.wakeup.is_none());

                db.change_run(
                    &run,
                    crate::runs::RunChanges::finished(RunStatus::Cancelled, now()),
                )?;
                detach_pending_in(db, &run)?;
                let retired = db.run(&run)?.unwrap();
                assert_eq!(retired["status"], RunStatus::Cancelled);
                assert_eq!(retired["retiredWait"]["messageId"], turn);
                assert_eq!(retired["targetNodeId"], destination);
                assert!(crate::chats::continuation::preserves_queue(db, &chat, &retired)?);
                assert_eq!(db.messages(&chat.id)?[0]["id"], next);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_self_move_does_not_replay_a_dispatched_wait() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store
            .transaction(|db| {
                for dispatched in [true, false] {
                    let (run, chat, wakeup, destination) = (id(), id(), id(), id());
                    db.add_run_fixture(&json!({
                        "id": run, "taskId": chat, "status": "running",
                        "sessionId": "saved", "workspace": "/saved",
                        "waitInputId": wakeup,
                        "chatExecution": { "messageId": wakeup, "text": "Continue after the wait" },
                        "snapshot": { "agent": { "id": crate::config::MAIN_AGENT_ID, "provider": "claude" } },
                    }))?;
                    db.save_conversation_boundary(&json!({
                        "id": chat, "runId": run, "agentId": crate::config::MAIN_AGENT_ID,
                        "nativeProvenanceUnknown": false,
                    }))?;
                    db.save_checkpoint_boundary(
                        &run,
                        &json!({
                            "launched": true,
                            "launchedTurn": if dispatched { &wakeup } else { "previous" },
                            "prepared": { "backend": "firecracker", "isolated": true },
                        }),
                    )?;
                    assert!(request_in(
                        db,
                        &run,
                        &Expiration {
                            cause: Cause::NodeChange,
                            destination: Some(destination.clone()),
                            continue_turn: true,
                            preserve_pins: false,
                        },
                        true,
                    )?);
                    db.change_run(
                        &run,
                        crate::runs::RunChanges::finished(RunStatus::Cancelled, now()),
                    )?;
                    if dispatched {
                        let ending = db.run(&run)?.unwrap();
                        let conversation = db.conversation(&chat)?.unwrap();
                        assert!(crate::chats::continuation::preserves_queue(db, &conversation, &ending)?);
                    }
                    detach_pending_in(db, &run)?;
                    let retired = db.run(&run)?.unwrap();
                    let expected = if dispatched { RunStatus::Cancelled } else { RunStatus::Queued };
                    assert_eq!(retired["status"], expected);
                    assert_eq!(retired["targetNodeId"], destination);
                    assert_eq!(retired["chatExecution"]["messageId"], wakeup);
                    if dispatched {
                        assert!(RunCheckpoint::load_in(db, &run)?.unwrap().wait_launch_claimed(&retired));
                    }
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn two_messages_around_retirement_preserve_the_queue_after_an_accepted_stop() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store
            .transaction(|db| {
                let (chat, turn, wakeup, first, before, after) =
                    (id(), id(), id(), id(), id(), id());
                let run = chat.clone();
                let time = now();
                db.save_conversation_boundary(&json!({
                    "id": chat, "agentId": crate::config::MAIN_AGENT_ID,
                    "nativeProvenanceUnknown": false,
                    "wakeup": {
                        "id": wakeup, "messageId": turn, "reason": "Wait", "seconds": 1,
                        "createdAt": time - 800_000, "wakeAt": time - 799_000,
                    },
                }))?;
                db.add_run_fixture(&json!({
                    "chatId": chat, "status": "running", "createdAt": time - 900_000,
                    "sessionId": "saved", "workspace": "/saved",
                    "chatExecution": { "messageId": turn, "text": "Finish the job" },
                    "snapshot": { "agent": { "id": crate::config::MAIN_AGENT_ID, "provider": "claude" } },
                }))?;
                let saved = db.run(&run)?.unwrap();
                db.save_agent(&serde_json::from_value(saved["snapshot"]["agent"].clone())?)?;
                db.put_message(&json!({
                    "id": first, "chatId": chat, "text": "Earlier follow-up",
                    "mode": "queue", "status": "queued", "createdAt": time - 5_000,
                }))?;
                crate::worker::control::resume_chat_wait_in(
                    db, &chat, &wakeup, &std::collections::HashSet::from([run.clone()]),
                )?;

                let send = |id: &str| {
                    crate::chats::send_as_in(
                        db, &chat, json!({ "id": id, "text": "Continue", "mode": "queue" }),
                        &crate::native::policy::Origin::default(),
                    )
                };
                assert_eq!(send(&before)?["status"], "queued");
                assert!(db.conversation(&chat)?.unwrap().wakeup.is_none());
                assert!(request_in(db, &run, &Expiration::new(Cause::NodeRevocation), true)?);
                assert_eq!(send(&after)?["status"], "queued");

                db.change_run(
                    &run,
                    crate::runs::RunChanges::finished(RunStatus::Cancelled, now()),
                )?;
                detach_pending_in(db, &run)?;
                let retired = db.run(&run)?.unwrap();
                crate::chats::settle_turn(db, &chat, &retired)?;
                let conversation = db.conversation(&chat)?.unwrap();
                assert!(conversation.wakeup.is_none());
                assert!(!conversation.paused);
                let queued: Vec<_> = db
                    .conversation_messages(&chat)?
                    .into_iter()
                    .filter(|message| message.status == cairn_contracts::MessageStatus::Queued)
                    .map(|message| message.id.clone())
                    .collect();
                assert_eq!(queued, [first, before, after]);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn new_input_prevents_retirement_from_restoring_an_accepted_wait_again() {
        use crate::plugins::{connections::Connection, queues::Delivery, work};

        let directory = tempfile::tempdir().unwrap();
        let service = crate::service::Service::new(crate::common::config(directory.path()))
            .await
            .unwrap();
        let (connection, deliveries) = service.store.transaction(|db| {
            db.save_plugin_version("fixture", "1", &"1".repeat(64))?;
            let mut connection = Connection::draft(&id(), "fixture", json!({}), Vec::new());
            connection.name = "Fixture relay".into();
            connection.enabled = true;
            connection.revision = id();
            connection.user_ids = vec!["person".into()];
            db.save_plugin_instance(&connection)?;
            let mut deliveries = Vec::new();
            for (restore_immediately, proved_unsent, replace_wait) in [
                (true, true, true),
                (false, true, true),
                (false, false, false),
                (false, false, true),
            ] {
                let (chat_id, turn, wakeup, followup) = (id(), id(), id(), id());
                let run = chat_id.clone();
                let time = now();
                db.save_conversation_boundary(&json!({
                    "id": chat_id, "agentId": crate::config::MAIN_AGENT_ID,
                    "nativeProvenanceUnknown": false,
                    "wakeup": {
                        "id": wakeup, "messageId": turn, "reason": "Wait", "seconds": 1,
                        "createdAt": time - 2_000, "wakeAt": time - 1_000,
                    },
                }))?;
                let initial = db.add_run_fixture(&json!({
                    "chatId": chat_id, "status": "running",
                    "snapshot": { "agent": { "id": crate::config::MAIN_AGENT_ID, "provider": "claude" } },
                    "chatExecution": { "messageId": turn, "text": "Finish the job" },
                }))?;
                db.save_agent(&serde_json::from_value(initial["snapshot"]["agent"].clone())?)?;
                let mut chat = db.conversation(&chat_id)?.unwrap();
                crate::chats::continuation::request_takeover(db, &chat, &initial, time)?;
                let mut scheduled = serde_json::to_value(chat.wakeup.take().unwrap())?;
                scheduled["observation"] = json!({ "state": "completed", "type": "time" });
                db.save_conversation(&chat)?;
                db.update_run_boundary(&run, &json!({
                    "chatExecution": { "messageId": wakeup, "text": "Resume the wait" },
                    "waitInputId": wakeup,
                }))?;
                db.event(
                    &run, &cairn_contracts::EventKind::ChatWakeup,
                    "Resuming after scheduled wait", Some(&scheduled),
                )?;
                db.put_message(&json!({
                    "id": followup, "chatId": chat_id, "text": "Plugin follow-up",
                    "mode": "queue", "status": "queued", "createdAt": time - 500,
                }))?;
                let mut checkpoint = RunCheckpoint {
                    launched_turn: Some(if restore_immediately { turn.clone() } else { wakeup.clone() }),
                    ..Default::default()
                };
                if !proved_unsent {
                    checkpoint.runner_id = Some(Some(id()));
                    checkpoint.prepared = Some(Some(json!({ "backend": "native", "isolated": true })));
                }
                checkpoint.store_in(db, &run)?;
                assert!(request_in(db, &run, &Expiration::new(Cause::NodeRevocation), true)?);
                assert_eq!(
                    db.conversation(&chat_id)?.unwrap().wakeup.is_some(),
                    restore_immediately,
                );
                if replace_wait {
                    let queued = crate::chats::send_as_in(
                        db, &chat_id, json!({ "id": id(), "text": "Continue from the saved result", "mode": "queue" }),
                        &crate::native::policy::Origin::default(),
                    )?;
                    assert_eq!(queued["status"], "queued");
                }

                // A refusal can arrive after retirement has claimed the run.
                if proved_unsent {
                    checkpoint.launched_turn = Some(turn);
                    checkpoint.store_in(db, &run)?;
                }
                db.change_run(&run, crate::runs::RunChanges::finished(RunStatus::Cancelled, time))?;
                let chat = db.conversation(&chat_id)?.unwrap();
                assert_eq!(chat.wakeup.is_some(), restore_immediately && !replace_wait);
                let messages = db.messages(&chat_id)?;
                assert_eq!(messages[0]["id"], followup);
                assert_eq!(messages[0]["status"], "queued");
                let delivery: Delivery = serde_json::from_value(json!({
                    "id": followup, "chatId": chat_id, "connectionId": connection.id,
                    "revision": connection.revision, "thread": "fixture",
                    "userId": "person", "reply": {}, "attempts": 0,
                    "createdAt": time, "nextAttemptAt": time,
                }))?;
                deliveries.push((run, delivery, replace_wait));
            }
            Ok((connection, deliveries))
        }).await.unwrap();
        for (run, delivery, replace_wait) in deliveries {
            let reply = work::reply(&service, &connection, &delivery).await.unwrap();
            assert!(
                reply.is_none(),
                "The queued plugin delivery should remain pending before detachment: {reply:?}"
            );
            let chat_id = delivery.chat_id.clone();
            let message_id = delivery.id.clone();
            service
                .store
                .transaction(move |db| {
                    detach_pending_in(db, &run)?;
                    assert_eq!(
                        db.conversation(&chat_id)?.unwrap().wakeup.is_none(),
                        replace_wait
                    );
                    let message = db.conversation_message(&chat_id, &message_id)?.unwrap();
                    assert_eq!(message.status, cairn_contracts::MessageStatus::Queued);
                    Ok(())
                })
                .await
                .unwrap();
            let reply = work::reply(&service, &connection, &delivery).await.unwrap();
            assert!(
                reply.is_none(),
                "The queued plugin delivery should remain pending after detachment: {reply:?}"
            );
        }
    }

    #[tokio::test]
    async fn permanent_purge_settles_only_the_acknowledged_runs_deletions_on_that_node() {
        use crate::node_fixture::DbNodeFixture;
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store
            .transaction(|db| {
                let node = id();
                let other_node = id();
                for target in [&node, &other_node] {
                    db.put_node_fixture(
                        &json!({ "id": target, "capabilities": { "backend": "native" } }),
                    )?;
                    begin_disk_deletion(db, "old-run", target, Some("interrupted"))?;
                }
                begin_disk_deletion(db, "other-run", &node, Some("interrupted"))?;
                begin_disk_deletion(db, "old-run", &node, None)?;
                assert!(begin_purge_release(db, "old-run", &node)?);
                let stamp = |boot_ms| {
                    serde_json::from_value::<PoolStamp>(json!({
                        "bootId": "fixture", "bootMs": boot_ms,
                    }))
                };
                let acknowledged = stamp(3)?;
                finish_purge_release(db, "old-run", &node, Some(&acknowledged))?;

                for retirement in [None, Some("interrupted")] {
                    assert!(
                        db.get(
                            DISK_DELETIONS,
                            &disk_deletion_key("old-run", &node, retirement)
                        )?
                        .is_none()
                    );
                }
                assert!(
                    db.get(
                        DISK_DELETIONS,
                        &disk_deletion_key("other-run", &node, Some("interrupted"))
                    )?
                    .is_some()
                );
                assert!(
                    db.get(
                        DISK_DELETIONS,
                        &disk_deletion_key("old-run", &other_node, Some("interrupted"))
                    )?
                    .is_some()
                );
                db.remove(
                    DISK_DELETIONS,
                    &disk_deletion_key("other-run", &node, Some("interrupted")),
                )?;
                let at = now();
                observe_pressure_release(db, &node, Some(&acknowledged), at)?;
                assert!(!usable_capacity_sample(db, &node, Some(&acknowledged), at)?);
                let fresh = stamp(4)?;
                observe_pressure_release(db, &node, Some(&fresh), at)?;
                assert!(usable_capacity_sample(db, &node, Some(&fresh), at)?);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_late_ack_after_revocation_cannot_strand_other_detached_disks() {
        use crate::node_fixture::DbNodeFixture;

        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let node = id();
                let mut record = json!({
                    "id": node, "capabilities": { "backend": "native" },
                });
                db.put_node_fixture(&record)?;
                let run = id();
                let retirement = id();
                begin_disk_deletion(db, &run, &node, Some(&retirement))?;

                record["revoked"] = true.into();
                db.put_node_fixture(&record)?;
                abandon_revoked_reclaim(db, &node)?;
                let stamp = serde_json::from_value(json!({ "bootId": "fixture", "bootMs": 5 }))?;
                finish_disk_deletion(db, &run, &node, Some(&retirement), Some(&stamp))?;
                assert_eq!(scheduled_retirement(db, &node)?, ScheduledRetirement::Clear);

                // Pre-existing receipts from an older manager are obsolete too.
                db.put(
                    DISK_RELEASES,
                    &json!({ "id": disk_release_key(&node), "releasedAt": now() }),
                )?;
                let other = id();
                db.put(
                    "node-volumes",
                    &json!({
                        "id": format!("{other}:{node}"), "runId": other, "nodeId": node,
                        "materialized": true, "diskMiB": 256,
                    }),
                )?;
                assert!(crate::nodes::queue_stale_disks(
                    db,
                    [&record],
                    &db.list("node-volumes")?,
                    &[]
                )?);
                assert_eq!(retiring_nodes(db, &other)?, [node]);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn ordinary_capacity_waits_for_deletion_ack_and_a_newer_sample() {
        use crate::{node_fixture::DbNodeFixture, nodes::disk_capacity};
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let node = id();
                let at = now();
                let stamp = |ms| {
                    serde_json::from_value::<PoolStamp>(json!({
                        "bootId": "node", "bootMs": ms,
                    }))
                    .unwrap()
                };
                let mut record = json!({
                    "id": node, "capabilities": {"backend": "native"},
                });
                let observation = json!({
                    "capturedAt": at, "usedBytes": 10, "freeBytes": 20,
                    "ownedBytes": {}, "retainedBytes": {}, "requests": [], "stamp": stamp(1),
                    "independentStorageGeneration": "",
                });
                disk_capacity::report(db, &mut record, &observation)?;
                db.put_node_fixture(&record)?;

                begin_disk_deletion(db, "purge", &node, None)?;
                begin_disk_deletion(db, "expired", &node, Some("retirement"))?;
                assert!(usable_capacity_sample(db, &node, Some(&stamp(1)), at)?);
                assert!(!usable_capacity_sample(db, &node, Some(&stamp(2)), at + 1)?);
                finish_purge_release(db, "purge", &node, Some(&stamp(3)))?;
                assert!(!usable_capacity_sample(db, &node, Some(&stamp(4)), at + 2)?);
                finish_disk_deletion(db, "expired", &node, Some("retirement"), Some(&stamp(5)))?;
                assert!(!usable_capacity_sample(db, &node, Some(&stamp(1)), at)?);
                assert!(!usable_capacity_sample(db, &node, Some(&stamp(5)), at + 3)?);
                let mut reported_after = observation;
                reported_after["stamp"] = serde_json::to_value(stamp(6))?;
                reported_after["independentStorageGeneration"] = Value::Null;
                disk_capacity::report(db, &mut record, &reported_after)?;
                assert!(!usable_capacity_sample(db, &node, Some(&stamp(6)), at)?);
                assert_eq!(
                    scheduled_retirement(db, &node)?,
                    ScheduledRetirement::Pending
                );

                reported_after["stamp"] = serde_json::to_value(stamp(7))?;
                reported_after["independentStorageGeneration"] = "".into();
                disk_capacity::report(db, &mut record, &reported_after)?;
                assert!(usable_capacity_sample(db, &node, Some(&stamp(7)), at)?);
                assert_eq!(scheduled_retirement(db, &node)?, ScheduledRetirement::Clear);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn scheduled_retirement_blocks_early_expiry_until_a_new_sample() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store
            .transaction(|db| {
                let stamp = |boot_ms| {
                    serde_json::from_value::<PoolStamp>(
                        json!({ "bootId": "controller", "bootMs": boot_ms }),
                    )
                    .unwrap()
                };
                let at = now();
                let status = |node| scheduled_retirement(db, node);
                let mut retirement = json!({ "id": "scheduled", "nodes": ["node"] });
                for (fenced, detached) in [(false, false), (true, false), (true, true)] {
                    retirement["fenced"] = fenced.into();
                    retirement["local"] = detached.into();
                    db.put(RETIREMENTS, &retirement)?;
                    assert_eq!(status("node")?, ScheduledRetirement::Pending);
                }
                assert_eq!(status("other")?, ScheduledRetirement::Clear);
                retirement["expiredAt"] = (at - RETRY_MS - 1).into();
                db.put(RETIREMENTS, &retirement)?;
                assert_eq!(status("node")?, ScheduledRetirement::Deferred);
                retirement["expiredAt"] = at.into();
                retirement["retryAfter"] = (at + RETRY_MS).into();
                db.put(RETIREMENTS, &retirement)?;
                assert_eq!(status("node")?, ScheduledRetirement::Deferred);
                confirm_pressure_release(
                    db,
                    "scheduled-run",
                    "node",
                    Some(&stamp(12)),
                    None,
                    false,
                )?;
                db.remove(RETIREMENTS, "scheduled")?;
                observe_pressure_release(db, "node", Some(&stamp(11)), at)?;
                assert_eq!(status("node")?, ScheduledRetirement::Pending);
                observe_pressure_release(db, "node", Some(&stamp(12)), at)?;
                assert_eq!(status("node")?, ScheduledRetirement::Pending);
                observe_pressure_release(db, "node", Some(&stamp(13)), at)?;
                assert_eq!(status("node")?, ScheduledRetirement::Clear);
                assert!(db.get(DISK_RELEASES, &disk_release_key("node"))?.is_none());

                let mut purge = json!({
                    "id": purge_release_key("purged-run", "node"),
                    "nodeId": "node", "fallbackAfter": at + RETRY_MS,
                });
                db.put(PURGE_RELEASES, &purge)?;
                assert_eq!(status("node")?, ScheduledRetirement::Pending);
                assert_eq!(status("other")?, ScheduledRetirement::Clear);
                purge["fallbackAfter"] = at.into();
                db.put(PURGE_RELEASES, &purge)?;
                assert_eq!(status("node")?, ScheduledRetirement::Deferred);
                finish_purge_release(db, "purged-run", "node", Some(&stamp(14)))?;
                observe_pressure_release(db, "node", Some(&stamp(14)), at)?;
                assert_eq!(status("node")?, ScheduledRetirement::Deferred);
                observe_pressure_release(db, "node", Some(&stamp(15)), at)?;
                assert_eq!(status("node")?, ScheduledRetirement::Clear);

                confirm_pressure_release(
                    db,
                    "scheduled-run",
                    "node",
                    Some(&stamp(16)),
                    None,
                    false,
                )?;
                observe_pressure_release(db, "node", None, now() + 30_001)?;
                assert_eq!(status("node")?, ScheduledRetirement::Pending);
                observe_pressure_release(db, "node", Some(&stamp(17)), at)?;
                assert_eq!(status("node")?, ScheduledRetirement::Clear);

                confirm_pressure_release(db, "scheduled-run", "node", None, None, false)?;
                observe_pressure_release(db, "node", None, now() + 30_001)?;
                assert_eq!(status("node")?, ScheduledRetirement::Clear);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn pressure_waits_for_a_pool_sample_started_after_physical_retirement() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store
            .transaction(|db| {
                let stamp = |boot_ms| {
                    serde_json::from_value::<PoolStamp>(
                        json!({"bootId": "controller-boot", "bootMs": boot_ms}),
                    )
                    .unwrap()
                };
                let at = now();
                db.put(
                    PRESSURE_RECLAIMS,
                    &json!({
                        "id": pressure_reclaim_key("node"), "victim": "retired",
                        "releasedAt": at, "releaseStamp": stamp(10),
                    }),
                )?;
                // A sample received late is still pre-delete if its collection started before the receipt.
                observe_pressure_release(db, "node", Some(&stamp(9)), at + 20_000)?;
                assert!(matches!(
                    pressure_reclaim_state(db, "node", Some(&stamp(9)), at + 20_000)?,
                    ReclaimState::Waiting(_)
                ));
                observe_pressure_release(db, "node", Some(&stamp(11)), at - 20_000)?;
                assert!(matches!(
                    pressure_reclaim_state(db, "node", Some(&stamp(11)), at - 20_000)?,
                    ReclaimState::Available
                ));
                db.put(
                    PRESSURE_RECLAIMS,
                    &json!({
                        "id": pressure_reclaim_key("node"), "victim": "next",
                    }),
                )?;
                confirm_pressure_release(db, "next", "node", None, None, false)?;
                let release = db
                    .get(PRESSURE_RECLAIMS, &pressure_reclaim_key("node"))?
                    .unwrap();
                let released_at = release["releasedAt"].as_i64().unwrap();
                observe_pressure_release(db, "node", None, released_at + 30_001)?;
                assert!(matches!(
                    pressure_reclaim_state(db, "node", Some(&stamp(12)), released_at + 30_000)?,
                    ReclaimState::Waiting(_)
                ));
                observe_pressure_release(db, "node", Some(&stamp(12)), released_at + 30_000)?;
                assert!(matches!(
                    pressure_reclaim_state(db, "node", Some(&stamp(12)), released_at + 30_000)?,
                    ReclaimState::Waiting(_)
                ));
                observe_pressure_release(db, "node", Some(&stamp(13)), released_at + 30_001)?;
                assert!(matches!(
                    pressure_reclaim_state(db, "node", Some(&stamp(13)), released_at + 30_001)?,
                    ReclaimState::Available
                ));
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn moving_pending_native_work_keeps_its_admission_boundary() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let deadline = now() + 60_000;
                for (native_state, backend, status, expected) in [
                    (
                        "preparing",
                        "native",
                        "queued",
                        Some(NativeResume::Preparing { deadline }),
                    ),
                    ("preparing", "firecracker", "cancelled", None),
                    ("waiting_for_storage", "native", "cancelled", None),
                ] {
                    let (run, chat, turn) = (id(), id(), id());
                    db.add_run_fixture(&json!({
                        "id": run, "taskId": chat, "status": "running",
                        "executionBackend": backend,
                        "sessionId": "saved-session", "startedAt": 1,
                        "chatExecution": { "messageId": turn, "text": "Wake", "attachments": [] },
                    }))?;
                    db.save_conversation_boundary(&json!({ "id": chat, "runId": run }))?;
                    db.save_checkpoint_boundary(
                        &run,
                        &json!({
                            "launched": true, "launchedTurn": "previous-turn", "runnerId": id(),
                            "prepared": { "backend": "native", "isolated": true },
                            "nativeResume": { "state": native_state, "deadline": deadline },
                        }),
                    )?;
                    request_in(
                        db,
                        &run,
                        &Expiration {
                            cause: Cause::NodeChange,
                            destination: Some(id()),
                            continue_turn: true,
                            preserve_pins: false,
                        },
                        false,
                    )?;
                    let saved = RunCheckpoint::load_in(db, &run)?.unwrap();
                    assert_eq!(saved.native_resume, expected);
                    assert_eq!(db.run(&run)?.unwrap()["status"], status);
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn detaching_native_turns_preserves_followups_for_completed_work() {
        use cairn_contracts::MessageStatus;

        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                for completed in [false, true] {
                    let run_status = if completed { "succeeded" } else { "failed" };
                    let (chat, turn, fresh, pending_rule) = (id(), id(), id(), id());
                    let run = chat.clone();
                    db.save_conversation_boundary(&json!({ "id": chat }))?;
                    db.add_run_fixture(&json!({
                        "chatId": chat, "status": run_status,
                        "sessionId": "saved-session", "startedAt": 1, "finishedAt": 900,
                        "chatExecution": { "messageId": turn, "text": "Wake", "attachments": [] },
                    }))?;
                    db.save_checkpoint_boundary(
                        &run,
                        &json!({
                            "launched": true, "launchedTurn": turn, "runnerId": id(),
                            "completed": completed,
                            "prepared": { "backend": "native", "isolated": true },
                            "nativeResume": { "state": "dispatched", "deadline": 1000 },
                        }),
                    )?;
                    for (id, status, created_at) in [
                        (&turn, if completed { "delivered" } else { "sending" }, 20),
                        (&pending_rule, "queued", 850),
                        (&fresh, "queued", 950),
                    ] {
                        db.put_message(&json!({
                    "id": id, "chatId": chat, "text": id, "status": status, "createdAt": created_at,
                }))?;
                    }
                    request_in(
                        db,
                        &run,
                        &Expiration {
                            cause: Cause::NodeChange,
                            destination: Some(id()),
                            continue_turn: true,
                            preserve_pins: false,
                        },
                        false,
                    )?;

                    let detached = db.run(&run)?.unwrap();
                    assert_eq!(detached["status"], run_status);
                    assert!(detached["sessionId"].is_null());
                    assert!(RunCheckpoint::native_replay_refused_in(db, &run)?);
                    assert_eq!(db.conversation(&chat)?.unwrap().paused, !completed);
                    let messages = db.conversation_messages(&chat)?;
                    assert_eq!(
                        messages.iter().find(|msg| msg.id == turn).unwrap().status,
                        if completed {
                            MessageStatus::Delivered
                        } else {
                            MessageStatus::Cancelled
                        }
                    );
                    if completed {
                        assert_eq!(
                            messages
                                .iter()
                                .find(|msg| msg.id == pending_rule)
                                .unwrap()
                                .status,
                            MessageStatus::Queued
                        );
                    }
                    assert_eq!(
                        messages.iter().find(|msg| msg.id == fresh).unwrap().status,
                        MessageStatus::Queued
                    );
                    assert!(!crate::chats::turn_returned(db, &run)?);
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn environment_detachment_settles_the_old_native_cleanup_before_replacing_its_checkpoint()
    {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        for (live, explicit_stop, verdict, status, published) in [
            (false, false, "unobserved", RunStatus::Failed, false),
            (true, false, "unobserved", RunStatus::Failed, false),
            (false, true, "unobserved", RunStatus::Cancelled, false),
            (true, true, "unobserved", RunStatus::Cancelled, false),
            (false, false, "flushed", RunStatus::Succeeded, false),
            (true, false, "known-failure", RunStatus::Failed, false),
            (false, false, "observing", RunStatus::Failed, false),
            (false, false, "unconfirmed", RunStatus::Failed, false),
            (false, false, "retired", RunStatus::Succeeded, false),
            (true, false, "unconfirmed", RunStatus::Failed, false),
            (true, false, "retired", RunStatus::Succeeded, false),
            (true, true, "retired", RunStatus::Cancelled, false),
            (false, false, "retired", RunStatus::Failed, true),
        ] {
            store.transaction(move |db| {
                let (run, attempt) = (id(), id());
                db.add_run_fixture(&json!({
                    "id": run, "taskId": run,                     "status": if published { RunStatus::Failed } else { RunStatus::Succeeded },
                    "summary": "Provider result", "finishedAt": 42, "isolated": true,
                    "recoveryPending": !published, "cancelRequestedAt": explicit_stop.then_some(43),
                    "error": published.then_some("Native cleanup is still pending"),
                }))?;
                let mut checkpoint = json!({
                    "runnerId": attempt,
                    "prepared": { "backend": "native", "isolated": true },
                    "settled": { "status": "succeeded", "summary": "Provider result", "finishedAt": 42 },
                });
                match verdict {
                    "unobserved" => {}
                    "flushed" => checkpoint["nativeFlushedAttempt"] = json!(attempt),
                    "known-failure" => {
                        checkpoint["finalizationFailureAttempt"] = json!(attempt);
                        checkpoint["lastError"] = json!("Native cleanup: Flush failed");
                    }
                    _ => checkpoint["pendingNativeCleanup"] = json!({
                        "attempt": attempt, "state": verdict, "until": now() + 5_000,
                        "message": "Native cleanup is still pending",
                    }),
                }
                db.save_checkpoint_boundary(&run, &checkpoint)?;
                let interrupt = request_in(db, &run, &Expiration {
                    cause: Cause::NodeChange, destination: Some(id()), continue_turn: false, preserve_pins: false,
                }, live)?;
                assert!(!interrupt);
                if live {
                    let stopping = db.run_state(&run)?.unwrap();
                    assert_eq!(stopping.cancel_requested_at, explicit_stop.then_some(43));
                    assert!(stopping.recovery_pending);
                    detach_pending_in(db, &run)?;
                }

                let changed = db.run_state(&run)?.unwrap();
                assert_eq!(changed.status, status);
                assert_eq!(changed.finished_at, Some(42));
                assert!(!changed.recovery_pending);
                let expected_error = (status == RunStatus::Failed).then_some(match verdict {
                    "unobserved" => "Native disk cleanup could not be confirmed before the environment expired.",
                    "known-failure" => "Flush failed",
                    _ => "Native cleanup is still pending",
                });
                assert_eq!(changed.error.as_deref(), expected_error);
                assert!(RunCheckpoint::load_in(db, &run)?.unwrap().pending_native_cleanup().is_none());
                Ok(())
            }).await.unwrap();
        }
    }

    #[tokio::test]
    async fn an_older_retirement_cannot_replace_or_clear_the_new_environments_error() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store.transaction(|db| {
            let (run,chat,newest) = (id(),id(),id());
            db.add_run_fixture(&json!({ "id":run, "taskId":chat, "status":"succeeded", "createdAt":0, "environmentExpired":true, "environmentRetirementId":newest }))?;
            db.save_conversation_boundary(&json!({ "id":chat,"runId":run,"environmentExpired":true,"environmentExpiredAt":42,"environmentError":"new cleanup failure" }))?;
            let old = Retirement { id:id(),run_id:run.clone(),expired_at:42,..Retirement::default() };
            save_progress(db,old.clone(),Some("old cleanup failure".into()),false)?;
            assert_eq!(db.conversation_boundary(&chat)?.unwrap()["environmentError"],"new cleanup failure");
            save_progress(db,old,None,true)?;
            assert_eq!(db.conversation_boundary(&chat)?.unwrap()["environmentError"],"new cleanup failure");
            Ok(())
        }).await.unwrap();
    }

    #[tokio::test]
    async fn retiring_an_environment_preserves_account_quota_through_the_cooldown() {
        use crate::accounts::{Account, AccountState, Lease};
        use crate::provider::Provider;
        use crate::worker::checkpoint::{Checkpoint, EventChanges};

        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        let run = id();
        let account = Account::new(Provider::Antigravity, "Quota fixture", AccountState::Ready);
        let lease = Lease {
            account_id: account.id.clone(),
            provider: Provider::Antigravity,
            run_id: run.clone(),
            model: "fixture-model".into(),
            home: root.path().join("account"),
        };
        let saved = RunCheckpoint {
            runner_id: Some(Some(id())),
            ..RunCheckpoint::default()
        };
        let (initial_lease, initial_checkpoint) = (lease.clone(), saved.clone());
        store.transaction(move |db| {
            let run = &initial_lease.run_id;
            db.add_run_fixture(&json!({ "id": run, "taskId": "chat", "status": "running", "sessionId": "saved-session" }))?;
            db.save_conversation_boundary(&json!({ "id": "chat", "runId": run }))?;
            db.save_coding_account(&account)?;
            db.reserve_account_lease(&initial_lease)?;
            initial_checkpoint.store_in(db, run)
        }).await.unwrap();

        let checkpoint = Checkpoint::new(store.clone(), run.clone(), saved);
        checkpoint
            .record_event(
                EventKind::TurnFailed,
                "Usage limit reached".into(),
                json!({"type":"turn.failed"}),
                EventChanges {
                    run: None,
                    failure: Some(("Usage limit reached".into(), None, true)),
                    quota_failure: true,
                    antigravity_quota_refusal: true,
                    antigravity_retry: None,
                    antigravity_requires_fresh_input: false,
                    antigravity_paid_outcome: false,
                    antigravity_probe_failed: false,
                    completed: false,
                    finalizing: true,
                    progress_complete: true,
                    last_message: None,
                },
            )
            .await
            .unwrap();

        store
            .transaction(move |db| {
                let exhausted = db.coding_account(&lease.account_id)?.unwrap().exhausted;
                assert_eq!(exhausted.as_ref().unwrap().model, lease.model);
                request_in(db, &run, &Expiration::new(Cause::NodeChange), false)?;
                assert!(db.run_state(&run)?.unwrap().session_id.is_none());
                assert!(
                    RunCheckpoint::load_in(db, &run)?
                        .unwrap()
                        .runner_id()
                        .is_none()
                );

                let mut next = lease;
                next.run_id = id();
                assert!(db.reserve_account_lease(&next).unwrap_err().is_conflict());

                let driver = Provider::Antigravity.driver();
                let mut account = db.coding_account(&next.account_id)?.unwrap();
                assert!(account.usage.is_none());
                crate::accounts::replenish(&mut account, driver);
                assert!(account.exhausted.is_some());

                account.exhausted.as_mut().unwrap().at = now() - driver.fresh_for();
                db.save_coding_account(&account)?;
                let mut account = db.coding_account(&next.account_id)?.unwrap();
                crate::accounts::replenish(&mut account, driver);
                assert!(account.exhausted.is_none());
                db.save_coding_account(&account)?;
                // The other slot becomes usable even if the old controller
                // remains unreachable and still owns the retiring lease.
                db.reserve_account_lease(&next)?;
                db.remove_account_lease(&run)?;
                let account = db.coding_account(&next.account_id)?.unwrap();
                assert!(account.exhausted.is_none());
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn late_engine_session_events_keep_history_without_reattaching_the_expired_environment() {
        use crate::worker::checkpoint::{Checkpoint, EventChanges};
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        let run = id();
        let saved = RunCheckpoint {
            completed: Some(false),
            ..Default::default()
        };
        let (owner, checkpoint) = (run.clone(), saved.clone());
        store.transaction(move |db| {
            db.add_run_fixture(&json!({ "id": owner, "taskId": "chat", "status": "running", "createdAt": 0, "sessionId": "old-session" }))?;
            db.save_conversation_boundary(&json!({ "id": "chat", "runId": owner }))?;
            checkpoint.store_in(db, &owner)?;
            request_in(db, &owner, &Expiration::new(Cause::NodeChange), true)
        }).await.unwrap();
        let checkpoint = Checkpoint::new(store.clone(), run.clone(), saved);
        checkpoint
            .record_event(
                EventKind::Status,
                "Late engine metadata".into(),
                json!({}),
                EventChanges {
                    run: Some(crate::runs::RunChanges {
                        session_id: Some(Some("late-session".into())),
                        resume_available: Some(true),
                        ..Default::default()
                    }),
                    completed: false,
                    finalizing: false,
                    failure: None,
                    quota_failure: false,
                    antigravity_quota_refusal: false,
                    antigravity_retry: None,
                    antigravity_requires_fresh_input: false,
                    antigravity_paid_outcome: false,
                    antigravity_probe_failed: false,
                    progress_complete: true,
                    last_message: None,
                },
            )
            .await
            .unwrap();
        let current = store.run(&run).await.unwrap();
        assert!(current["sessionId"].is_null());
        assert_eq!(current["resumeAvailable"], false);
        store
            .read(move |db| {
                let recorded: i64 = db.0.query_row(
                    "SELECT COUNT(*) FROM events WHERE chat_id=? AND text='Late engine metadata'",
                    [run],
                    |row| row.get(0),
                )?;
                assert_eq!(recorded, 1);
                Ok(())
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn a_failed_background_fence_update_keeps_every_disk_queued_for_retry() {
    use crate::node_fixture::DbNodeFixture;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    let run = id();
    let retirement_id = id();
    let first = crate::nodes::LOCAL_NODE_ID;
    let second = id();
    let fail = Arc::new(AtomicBool::new(true));
    let node_routes = axum::Router::new().route(
        "/disks/{run}/delete",
        axum::routing::post({
            let fail = fail.clone();
            move |axum::Json(body): axum::Json<Value>| {
                let fail = fail.clone();
                async move {
                    if fail.load(Ordering::SeqCst) {
                        (
                            axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            axum::Json(json!({})),
                        )
                    } else {
                        (
                            axum::http::StatusCode::OK,
                            axum::Json(json!({
                                "deleted": true, "retirementId": body["retirementId"],
                                "poolStamp": { "bootId": "fixture", "bootMs": 1 },
                            })),
                        )
                    }
                }
            }
        }),
    );
    let app = node_routes
        .clone()
        .nest(&format!("/internal/execution/{second}"), node_routes);
    let (origin, server) = crate::common::serve_locally(app).await;
    let root = tempfile::tempdir().unwrap();
    let service = Service::new(crate::config::Config {
        public_url: origin.clone(),
        runner_url: origin,
        ..crate::common::config(root.path())
    })
    .await
    .unwrap();
    let expected = vec![first.to_owned(), second];
    let retirement = Retirement {
        id: retirement_id.clone(),
        run_id: run,
        nodes: expected.clone(),
        background: true,
        local: true,
        fenced: true,
        cleaned: true,
        isolated: true,
        ..Default::default()
    };
    service.store.transaction(move |db| {
            for node in &retirement.nodes {
                db.put_node_fixture(&json!({ "id": node, "capabilities": { "backend": "native" } }))?;
            }
            db.put(RETIREMENTS, &serde_json::to_value(retirement)?)?;
            db.0.execute_batch(
                "CREATE TRIGGER fail_fence_clear BEFORE UPDATE OF data ON records
                 WHEN NEW.kind='native-capacity-disk-deletions' AND json_extract(NEW.data,'$.inFlight')=0
                 BEGIN SELECT RAISE(FAIL,'fixture fence write failed'); END;",
            )?;
            Ok(())
        }).await.unwrap();

    service.cleanup_retired_environments().await.unwrap();
    let saved = service
        .store
        .get(RETIREMENTS, &retirement_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved["nodes"], json!(expected));
    assert!(saved["error"].is_string());

    let mut retry = saved;
    retry["retryAfter"] = Value::Null;
    service
        .store
        .transaction(move |db| {
            db.0.execute_batch("DROP TRIGGER fail_fence_clear;")?;
            db.put(RETIREMENTS, &retry)?;
            Ok(())
        })
        .await
        .unwrap();
    fail.store(false, Ordering::SeqCst);
    service.cleanup_retired_environments().await.unwrap();
    assert!(
        service
            .store
            .get(RETIREMENTS, &retirement_id)
            .await
            .unwrap()
            .is_none()
    );
    service
        .store
        .read(|db| {
            assert!(db.list(DISK_DELETIONS)?.is_empty());
            Ok(())
        })
        .await
        .unwrap();
    service.shutdown.cancel();
    server.abort();
}
