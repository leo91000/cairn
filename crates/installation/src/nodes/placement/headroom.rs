//! Background native disk reclamation for future conversation starts.
use super::{Attempt, Db, FRESH_HEARTBEAT_MS, Result, Service, Value, native_default_disk_mib};
use crate::{
    environment_expiration::{
        ReclaimState, ScheduledRetirement, expire_capacity_victim, pressure_reclaim_state,
        scheduled_retirement, usable_capacity_sample,
    },
    nodes::{self, disk_capacity},
    validation::text,
};
use std::collections::{HashMap, HashSet};

fn target(db: &Db<'_>) -> Result<u64> {
    let policy = db.conversation_retention()?;
    if policy.inactivity_days == 0 || db.kv("deployment-lease")?.is_some() {
        return Ok(0);
    }

    Ok(u64::from(policy.native_start_reserve.unwrap_or_default()))
}

#[derive(Debug, PartialEq, Eq)]
enum Plan {
    Measure(Vec<String>),
    Expire(String),
}

fn select(
    db: &Db<'_>,
    node: &Value,
    attempts: &[Attempt],
    starts: u64,
    excluded: &HashSet<String>,
) -> Result<Option<Plan>> {
    let id = text(node, "id");
    if node["revoked"] == true
        || node["accepting"] != true
        || node["nativeEnabled"] != true
        || node["executionReady"] != true
        || node["diskGrowthProtocol"] != 1
        || node["runtimeId"] != nodes::component_runtime()
        || node["pressure"].is_string()
        || node["maintenance"].is_string()
        || node["exclusiveReservation"].is_object()
        || !crate::native::policy::node_native(node)
        || !nodes::native_mode::applied(node)
        || !nodes::seen_within(node, FRESH_HEARTBEAT_MS)
    {
        return Ok(None);
    }

    let active = attempts
        .iter()
        .filter(|attempt| attempt.node_id == id && nodes::is_active_attempt(attempt))
        .count() as u64;
    let slots = nodes::slots(node).min(node["runtimeSlots"].as_u64().unwrap_or(u64::MAX));
    let limit_mib = node["limits"]["diskMiB"].as_u64().unwrap_or(0);
    let allowance_mib = native_default_disk_mib(limit_mib, 0);
    if allowance_mib == 0 {
        return Ok(None);
    }
    let starts = starts
        .min(slots.saturating_sub(active))
        .min(limit_mib / allowance_mib);
    if starts == 0 || scheduled_retirement(db, id)? != ScheduledRetirement::Clear {
        return Ok(None);
    }

    let Some(sample) = disk_capacity::observation(node) else {
        return Ok(None);
    };
    let Some(pressure) = disk_capacity::pressure_sample(db, node, &sample)? else {
        return Ok(None);
    };
    let Some((staging, free)) = pressure.staging.zip(pressure.observed_free_bytes) else {
        return Ok(None);
    };
    let (pending, staging_inodes, work_inodes) = pressure.pending_staging();
    if !pressure.supports_retirement()
        || !pressure.staging_policy_is_current(db, id)?
        || pressure.waiting_for_retained_inventory()
        || staging.allocation_unit == 0
        || staging.work_quota.allocation_unit == 0
        || staging.free_inodes <= staging_inodes
        || staging.work_pool_free_inodes <= work_inodes
        || (!staging.shares_pool && staging.headroom_bytes <= pending)
        || !usable_capacity_sample(db, id, Some(&pressure.stamp), sample.captured_at)?
        || !matches!(
            pressure_reclaim_state(db, id, Some(&pressure.stamp), sample.captured_at)?,
            ReclaimState::Available
        )
    {
        return Ok(None);
    }

    let model = pressure.model(node, attempts);
    let proof = if pressure.reflink_pool_verified {
        model.reflink_pressure_floor(free)
    } else {
        None
    }
    .unwrap_or_else(|| disk_capacity::Model::pressure_floor(free));
    // Work towards the next attainable start. A small pool may be unable to
    // reach the whole requested reserve even after reclaiming every idle disk.
    let required = (1..=starts).find_map(|count| {
        let allowance = count * allowance_mib * disk_capacity::MIB;
        let shortfall = |model| {
            disk_capacity::admission_shortfall(node, attempts, &sample, "", allowance, false, model)
        };
        let proven = shortfall(proof);
        let expected = shortfall(model);
        (proven > 0 && expected > 0).then_some(proven.max(expected))
    });
    let Some(required) = required else {
        return Ok(None);
    };

    let mut by_run = HashMap::<&str, Vec<&Attempt>>::new();
    for attempt in attempts {
        if sample.retained_bytes.contains_key(&attempt.run_id) {
            by_run.entry(&attempt.run_id).or_default().push(attempt);
        }
    }
    let mut victims = Vec::new();
    for (run, retained) in &sample.retained_bytes {
        if *retained == 0 || excluded.contains(run) {
            continue;
        }
        let Some(related) = by_run.get(run.as_str()) else {
            continue;
        };
        let Some(activity) =
            super::retained_victim_activity(db, run, id, sample.captured_at, related)?
        else {
            continue;
        };
        let matching = |footprint: &&disk_capacity::ReclaimableFootprint| {
            disk_capacity::matches_retained_generation(
                related.iter().copied(),
                id,
                &footprint.attempt_id,
            )
        };
        let measured = pressure.reclaimable.get(run).filter(matching);
        if let Some(footprint) = measured {
            let bytes = footprint.bytes.min(*retained);
            if bytes > 0 {
                victims.push((activity, run, bytes, bytes, true));
            }
        } else if (pressure.measuring_reclaimable || pressure.can_measure_reclaimable)
            && related.iter().any(|attempt| {
                attempt.node_id == id
                    && attempt.released
                    && attempt.role == super::AttemptRole::Execution
                    && attempt.disk_materialized
            })
        {
            let estimate = pressure.measurement_estimates.get(run).filter(matching);
            let bytes = estimate.map_or(*retained, |footprint| footprint.bytes.min(*retained));
            victims.push((activity, run, bytes, *retained, false));
        }
    }
    victims.sort_unstable();
    victims.truncate(4096);
    let possible = victims
        .iter()
        .map(|(_, _, _, upper, _)| *upper)
        .fold(0, u64::saturating_add);
    if possible < required {
        return Ok(None);
    }

    let mut remaining = required;
    let mut prefix = Vec::new();
    let mut all_measured = true;
    for (_, run, bytes, _, measured) in victims {
        prefix.push(run.clone());
        remaining = remaining.saturating_sub(bytes);
        all_measured &= measured;
        if remaining == 0 {
            return Ok(Some(if all_measured {
                Plan::Expire(prefix.remove(0))
            } else {
                Plan::Measure(prefix)
            }));
        }
    }
    Ok(Some(Plan::Measure(prefix)))
}

pub(crate) async fn maintain(s: &Service) -> Result<()> {
    if s.store.read(|db| target(db)).await? == 0 {
        return Ok(());
    }

    let _process_lock = match crate::conversation_lifecycle::storage_lock(&s.config.data_dir) {
        Ok(lock) => lock,
        Err(error) if error.is_conflict() => return Ok(()),
        Err(error) => return Err(error),
    };
    let Ok(_storage) = s.conversation_storage_lock.try_lock() else {
        return Ok(());
    };

    let excluded: HashSet<_> = s.worker.active.lock().await.keys().cloned().collect();
    let selected = s
        .store
        .transaction(move |db| {
            let starts = target(db)?;
            if starts == 0 {
                return Ok(None);
            }
            let attempts = db.attempts()?;
            for node in db.nodes_boundary()? {
                let id = text(&node, "id");
                match select(db, &node, &attempts, starts, &excluded)? {
                    Some(Plan::Measure(runs)) => {
                        disk_capacity::request_headroom_measurement(db, id, &runs)?;
                    }
                    Some(Plan::Expire(run)) => return Ok(Some((id.to_owned(), run))),
                    None => {}
                }
            }
            Ok(None)
        })
        .await?;
    let Some((node, run)) = selected else {
        return Ok(());
    };

    let preparation = s.worker.run_preparation_lock(&run).await;
    let Ok(_preparation) = preparation.try_lock_owned() else {
        return Ok(());
    };
    let active = s.worker.active.lock().await;
    let excluded = active.keys().cloned().collect();
    let claimed = s
        .store
        .transaction(move |db| {
            let starts = target(db)?;
            if starts == 0 {
                return Ok(false);
            }
            let Some(current) = db.node_boundary(&node)? else {
                return Ok(false);
            };
            if select(db, &current, &db.attempts()?, starts, &excluded)?
                != Some(Plan::Expire(run.clone()))
            {
                return Ok(false);
            }
            expire_capacity_victim(db, &node, &run)?;
            Ok(true)
        })
        .await?;
    drop(active);
    if claimed {
        s.worker.notify_retirement();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        attempt_fixture::DbAttemptFixture,
        common::run_fixture::DbRunFixture,
        config::{id, now},
        node_fixture::DbNodeFixture,
    };
    use serde_json::json;

    #[tokio::test]
    async fn reserve_measures_then_expires_idle_work_before_admission() {
        let directory = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(directory.path()))
            .await
            .unwrap();
        let (node_id, victim, busy) = service.store.transaction(|db| {
            let gib = 1024 * disk_capacity::MIB;
            let at = now();
            let node_id = id();
            let victim = id();
            let attempt = id();
            let busy = id();
            let busy_attempt = id();
            let mut node = json!({
                    "id": node_id, "accepting": true, "lastSeen": at, "nativeEnabled": true,
                "executionReady": true, "runtimeId": nodes::component_runtime(),
                    "capabilities": { "backend": "native", "nativeModeProtocol": 1 },
                    "nativeModeObserved": { "mode": "protected", "status": "applied" },
                "limits": { "cpu": 2, "memoryMiB": 4096, "diskMiB": 200 * 1024 },
                "slots": 4, "diskGrowthProtocol": 1,
            });
            db.put_node_fixture(&node)?;
            for (run, attempt_id, age, status) in [
                (&victim, &attempt, 1, "succeeded"),
                (&busy, &busy_attempt, 2, "waiting"),
            ] {
                let activity = at - age * crate::conversation_lifecycle::DAY;
                db.add_run_fixture(
                    &json!({
                        "id": run, "taskId": id(), "trigger": "chat", "status": status,
                        "createdAt": activity, "finishedAt": activity, "nodeId": node_id,
                    }),
                    None,
                )?;
                db.update_run_placement(run, nodes::run_placement::PlacementChanges {
                    node_id: Some(Some(node_id.clone())),
                    ..Default::default()
                })?;
                db.save_conversation_boundary(&json!({
                    "id": id(), "runId": run, "lastActivityAt": activity,
                }))?;
                db.put_attempt_fixture(&json!({
                    "id": attempt_id, "runId": run, "nodeId": node_id, "released": true,
                    "diskMaterialized": true, "createdAt": activity, "releasedAt": activity,
                }))?;
            }

            let report = |free, footprint| json!({
                "protocol": 1, "capturedAt": at, "usedBytes": 100 * gib,
                "freeBytes": free * gib, "observedFreeBytes": free * gib,
                "ownedBytes": {}, "retainedBytes": { (&victim): 20 * gib, (&busy): 40 * gib },
                "stamp": { "bootId": "fixture", "bootMs": 10 },
                "independentStorageGeneration": "fixture",
                "canMeasureReclaimable": true,
                "reclaimable": {
                    (&victim): { "bytes": footprint, "attemptId": attempt },
                    (&busy): { "bytes": 40 * gib, "attemptId": busy_attempt },
                },
                "staging": {
                    "storagePolicyGeneration": 0, "headroomBytes": 10 * gib,
                    "headroomDeficitBytes": 0, "operatingReserveBytes": 0,
                    "allocationUnit": 4096, "freeInodes": 10000, "workPoolFreeInodes": 10000,
                    "workQuota": {
                        "totalBytes": 200 * gib, "workloadInodes": 1000000, "allocationUnit": 4096,
                    },
                    "sharesPool": false,
                },
                "requests": [],
            });
            let publish = |node: &mut Value, mut wire: Value| {
                if wire["reclaimable"][&victim]["bytes"].is_null() {
                    wire["reclaimable"].as_object_mut().unwrap().remove(&victim);
                }
                disk_capacity::save_observation(db, node, &mut serde_json::from_value(wire)?)
            };
            let attempts = db.attempts()?;
            let excluded = HashSet::new();

            publish(&mut node, report(90, Value::Null))?;
            assert_eq!(select(db, &node, &attempts, 2, &excluded)?, None);
            assert_eq!(select(db, &node, &attempts, 3, &excluded)?, Some(Plan::Measure(vec![victim.clone()])));
            disk_capacity::request_headroom_measurement(db, &node_id, std::slice::from_ref(&victim))?;
            assert_eq!(
                disk_capacity::request_extended_report(db, &node_id)?["reclaimableMeasurementRuns"],
                json!([victim]),
            );

            publish(&mut node, report(90, json!(gib)))?;
            assert_eq!(select(db, &node, &attempts, 3, &excluded)?, None);
            publish(&mut node, report(90, json!(20 * gib)))?;
            assert_eq!(select(db, &node, &attempts, 3, &HashSet::from([victim.clone()]))?, None);
            assert_eq!(select(db, &node, &attempts, 3, &excluded)?, Some(Plan::Expire(victim.clone())));

            node["runtimeSlots"] = 2.into();
            assert_eq!(select(db, &node, &attempts, 3, &excluded)?, None);
            node["runtimeSlots"] = 4.into();
            db.put_node_fixture(&node)?;
            db.save_conversation_retention(&cairn_contracts::ConversationRetention {
                inactivity_days: 0,
                native_start_reserve: Some(3),
            })?;
            Ok((node_id, victim, busy))
        }).await.unwrap();

        maintain(&service).await.unwrap();
        assert!(service.store.run(&victim).await.unwrap()["environmentState"].is_null());

        service
            .store
            .transaction(|db| {
                db.save_conversation_retention(&cairn_contracts::ConversationRetention {
                    native_start_reserve: Some(3),
                    ..Default::default()
                })
            })
            .await
            .unwrap();
        maintain(&service).await.unwrap();
        assert_eq!(
            service.store.run(&victim).await.unwrap()["environmentState"],
            "expired"
        );
        assert!(service.store.run(&busy).await.unwrap()["environmentState"].is_null());
        service
            .store
            .read(move |db| {
                assert_eq!(
                    scheduled_retirement(db, &node_id)?,
                    ScheduledRetirement::Pending
                );
                let node = db.node_boundary(&node_id)?.unwrap();
                assert_eq!(
                    select(db, &node, &db.attempts()?, 3, &HashSet::new())?,
                    None
                );
                Ok(())
            })
            .await
            .unwrap();
    }
}
