//! The capacity a node regains from retired disks. A controller confirms each
//! physical deletion, then admission waits for a measurement made after it.
use crate::{
    config::now,
    environment_expiration::{Expiration, RETIREMENTS, RETRY_MS, request_in, retirements},
    error::{Error, Result},
    nodes::disk_capacity::PoolStamp,
    store::Db,
    validation::text,
};
use cairn_contracts::EnvironmentExpirationCause as Cause;
use serde_json::{Value, json};

const PRESSURE_RECLAIMS: &str = "native-capacity-reclaims";
const DISK_RELEASES: &str = "native-capacity-disk-releases";
pub(crate) const DISK_DELETIONS: &str = "native-capacity-disk-deletions";
pub(crate) const PURGE_RELEASES: &str = "native-capacity-purge-releases";
pub(crate) const NATIVE_START_PENDING: &str = "native_start_pending";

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

pub(crate) fn purge_release_key(run: &str, node: &str) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{config::id, environment_expiration::retiring_nodes};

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
}
