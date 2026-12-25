//! Background native disk reclamation for the configured free-space target.
use super::{Attempt, Db, FRESH_HEARTBEAT_MS, Result, Service, Value, native_default_disk_mib};
use crate::{
    native::policy::{self, AuthorityProof},
    nodes::capacity_release::{
        ReclaimState, ScheduledRetirement, pressure_reclaim_state, reclaim_under_pressure,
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

    Ok(u64::from(policy.native_reserve_gi_b.unwrap_or_default()))
}

#[derive(Debug, PartialEq, Eq)]
enum Plan {
    Measure(Vec<String>),
    Expire(String),
}

fn has_eligible_agent(db: &Db<'_>, node: &Value) -> Result<bool> {
    let Some(accounts) = node["nativeAccounts"]
        .as_array()
        .filter(|accounts| !accounts.is_empty())
    else {
        return Ok(false);
    };
    let authority = AuthorityProof::load(db)?;
    let id = text(node, "id");
    for agent in db.agent_snapshots()? {
        if policy::supports(&agent, "native")
            && nodes::agent_allows(&agent, id)
            && nodes::native_mode::reviewed(node, &agent)
        {
            for account in accounts.iter().filter_map(Value::as_str) {
                if authority.account_can_use_agent(db, account, text(&agent, "id"))? {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

fn select(
    db: &Db<'_>,
    node: &Value,
    attempts: &[Attempt],
    reserve_gib: u64,
    excluded: &HashSet<String>,
) -> Result<Option<Plan>> {
    let id = text(node, "id");
    if node["revoked"] == true
        || node["accepting"] != true
        || node["nativeEnabled"] != true
        || node["executionReady"] != true
        || node["runtimeId"] != nodes::component_runtime()
        || node["pressure"].is_string()
        || node["maintenance"].is_string()
        || node["exclusiveReservation"].is_object()
        || !policy::node_native(node)
        || !nodes::native_mode::applied(node)
        || !nodes::seen_within(node, FRESH_HEARTBEAT_MS)
    {
        return Ok(None);
    }

    let active = || {
        attempts
            .iter()
            .filter(|attempt| attempt.node_id == id && nodes::is_active_attempt(attempt))
    };
    let limit_mib = node["limits"]["diskMiB"].as_u64().unwrap_or(0);
    let allowance_mib = native_default_disk_mib(limit_mib).min(super::STANDARD_NATIVE_MIB);
    if allowance_mib == 0 {
        return Ok(None);
    }
    let allowance = reserve_gib.saturating_mul(1024 * disk_capacity::MIB);
    if allowance == 0
        || allowance > limit_mib.saturating_mul(disk_capacity::MIB)
        || scheduled_retirement(db, id)? != ScheduledRetirement::Clear
    {
        return Ok(None);
    }

    let Some(sample) = disk_capacity::observation(node) else {
        return Ok(None);
    };
    let Some(pressure) = disk_capacity::pressure_sample(db, node, &sample)? else {
        return Ok(None);
    };
    // An allowance can be materialized before the controller receives the start.
    // Wait for the controller's acknowledgement before queuing a deletion.
    if active().any(|attempt| !pressure.prepared_work_attempts.contains(&attempt.id)) {
        return Ok(None);
    }
    let Some((staging, free)) = pressure.staging.zip(pressure.observed_free_bytes) else {
        return Ok(None);
    };
    let (pending, staging_inodes, work_inodes) = pressure.pending_staging();
    let minimum_seed = super::super::workspace::empty_preparation_bound();
    let minimum_staging_bytes = minimum_seed.staging_bytes_for_allocation(staging.allocation_unit);
    let minimum_work_inodes = minimum_seed.workload(false).inodes;
    let staging_starts = if staging.shares_pool {
        staging
            .free_inodes
            .saturating_sub(staging_inodes.saturating_add(work_inodes))
            / minimum_seed
                .staging_inodes
                .saturating_add(minimum_work_inodes)
    } else {
        staging.free_inodes.saturating_sub(staging_inodes) / minimum_seed.staging_inodes
    };
    let work_starts =
        staging.work_pool_free_inodes.saturating_sub(work_inodes) / minimum_work_inodes;

    if !pressure.supports_retirement()
        || !pressure.staging_policy_is_current(db, id)?
        || pressure.waiting_for_retained_inventory()
        || staging.allocation_unit == 0
        || staging.work_quota.allocation_unit == 0
        || staging_starts == 0
        || work_starts == 0
        || staging
            .work_quota
            .inode_limit(allowance_mib * disk_capacity::MIB)
            < minimum_work_inodes
        || !usable_capacity_sample(db, id, Some(&pressure.stamp), sample.captured_at)?
        || !matches!(
            pressure_reclaim_state(db, id, Some(&pressure.stamp), sample.captured_at)?,
            ReclaimState::Available
        )
    {
        return Ok(None);
    }

    // The target is a disk budget, independent of how many slots are free.
    // Keep the staging and inode checks for a single minimum preparation.
    let staging_shortfall = staging.shortfall(minimum_staging_bytes, pending);
    if !staging.shares_pool && staging_shortfall > 0 {
        return Ok(None);
    }
    let model = pressure.admission_model(node, attempts, &sample, "", allowance);
    let work_free = free.saturating_sub(crate::native::disk::METADATA_RESERVE);
    let proof = model.reserve_pressure_floor(work_free, pressure.reflink_pool_verified);
    let shortfall = |model: disk_capacity::Model| {
        disk_capacity::admission_shortfall(
            node,
            attempts,
            &sample,
            "",
            allowance,
            false,
            model.with_initial_staging(minimum_staging_bytes, staging.shares_pool),
        )
    };
    let proven =
        shortfall(proof).max(staging.proven_staging_shortfall(minimum_staging_bytes, free));
    let expected = shortfall(model).max(staging_shortfall);
    if proven == 0 || expected == 0 {
        return Ok(None);
    }
    let required = proven.max(expected);

    if !has_eligible_agent(db, node)? {
        return Ok(None);
    }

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
                attempt.node_id == id && attempt.released && attempt.disk_materialized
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

/// Run inside the conversation cleanup pass with its storage locks held.
pub(crate) async fn maintain(s: &Service) -> Result<bool> {
    let excluded: HashSet<_> = s.worker.active.lock().await.keys().cloned().collect();
    let selected = s
        .store
        .transaction(move |db| {
            let reserve_gib = target(db)?;
            if reserve_gib == 0 {
                return Ok(None);
            }
            let attempts = db.attempts()?;
            for node in db.nodes_boundary()? {
                let id = text(&node, "id");
                match select(db, &node, &attempts, reserve_gib, &excluded)? {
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
        return Ok(false);
    };
    // The claim below checks the reserve again without their allowances.
    s.worker.close_idle_on(&node).await;

    let preparation = s.worker.run_preparation_lock(&run).await;
    let Ok(_preparation) = preparation.try_lock_owned() else {
        return Ok(false);
    };
    let active = s.worker.active.lock().await;
    let excluded = active.keys().cloned().collect();
    let claimed = s
        .store
        .transaction(move |db| {
            let reserve_gib = target(db)?;
            if reserve_gib == 0 {
                return Ok(false);
            }
            let Some(current) = db.node_boundary(&node)? else {
                return Ok(false);
            };
            let attempts = db.attempts()?;
            if select(db, &current, &attempts, reserve_gib, &excluded)?
                != Some(Plan::Expire(run.clone()))
            {
                return Ok(false);
            }
            // A heartbeat can clear a previous release barrier between the
            // periodic sweep and this claim, exposing another detached disk.
            if nodes::queue_stale_disks(db, [&current], &db.list("node-volumes")?, &attempts)? {
                return Ok(true);
            }
            reclaim_under_pressure(db, &node, &run, None)?;
            Ok(true)
        })
        .await?;
    drop(active);
    if claimed {
        s.worker.notify_retirement();
    }
    Ok(claimed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        attempt_fixture::DbAttemptFixture,
        common::run_fixture::DbRunFixture,
        config::{MAIN_AGENT_ID, id, now},
        node_fixture::DbNodeFixture,
    };
    use serde_json::json;

    #[tokio::test]
    async fn reserve_measures_then_expires_idle_work_before_admission() {
        check_reserve(false).await;
    }

    #[tokio::test]
    async fn an_idle_environment_covers_the_reserve_before_inactive_files_expire() {
        check_reserve(true).await;
    }

    async fn check_reserve(idle: bool) {
        let directory = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(directory.path()))
            .await
            .unwrap();
        let (node_id, victim, busy, due) = service.store.transaction(move |db| {
            let gib = 1024 * disk_capacity::MIB;
            let at = now();
            let node_id = id();
            let account = id();
            let victim = id();
            let attempt = id();
            let busy = id();
            let busy_attempt = id();
            let due = id();
            let mut node = json!({
                    "id": node_id, "accepting": true, "lastSeen": at, "nativeEnabled": true,
                    "nativeAccounts": [account],
                "executionReady": true, "runtimeId": nodes::component_runtime(),
                    "capabilities": { "backend": "native" },
                    "nativeModeObserved": { "mode": "protected", "status": "applied" },
                "limits": { "cpu": 2, "memoryMiB": 4096, "diskMiB": 200 * 1024 },
                "slots": 4,
            });
            db.put_node_fixture(&node)?;
            db.save_conversation_boundary(&json!({
                "id": due, "lastActivityAt": at - 8 * crate::conversation_lifecycle::DAY,
            }))?;
            for (run, attempt_id, age, status) in [
                (&victim, &attempt, 1, "succeeded"),
                (&busy, &busy_attempt, 2, "waiting"),
            ] {
                let activity = at - age * crate::conversation_lifecycle::DAY;
                db.save_conversation_boundary(&json!({
                    "id": run, "lastActivityAt": activity,
                }))?;
                db.add_run_fixture(
                    &json!({
                        "chatId": run, "status": status,
                        "createdAt": activity, "finishedAt": activity, "nodeId": node_id,
                    }),
                )?;
                db.update_run_placement(run, nodes::run_placement::PlacementChanges {
                    node_id: Some(Some(node_id.clone())),
                    ..Default::default()
                })?;
                db.put_attempt_fixture(&json!({
                    "id": attempt_id, "runId": run, "nodeId": node_id, "released": true,
                    "diskMaterialized": true, "createdAt": activity, "releasedAt": activity,
                }))?;
            }

            let report = |free, footprint| json!({
                "capturedAt": at, "usedBytes": 100 * gib,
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
                let mut sample: disk_capacity::Observation = serde_json::from_value(wire)?;
                let stamp = sample.stamp.take().expect("fixture samples are stamped");
                disk_capacity::save_observation(db, node, &mut sample, &stamp)
            };
            let attempts = db.attempts()?;
            let excluded = HashSet::new();

            let mut first = report(18, Value::Null);
            first["deduplicatedBytes"] = (5 * gib).into();
            first["observedFreeBytes"] = (19 * gib).into();
            publish(&mut node, first)?;
            node["availableSlots"] = 4.into();
            let accounting = disk_capacity::accounting(db, &node, &attempts)?;
            assert_eq!(accounting["estimatedStarts"], 2);
            assert_eq!(accounting["hostFreeBytes"], 19 * gib);
            for (field, value) in [("maintenance",json!("updating")), ("exclusiveReservation",json!({}))] {
                let mut busy = node.clone();
                busy[field] = value;
                assert_eq!(disk_capacity::accounting(db, &busy, &attempts)?["estimatedStarts"], 0);
            }
            assert_eq!(accounting["deduplicatedBytes"], 5 * gib);
            assert!(node["diskCapacity"].get("deduplicatedBytes").is_none());
            let sample = disk_capacity::observation(&node).unwrap();
            let pressure = disk_capacity::pressure_sample(db, &node, &sample)?.unwrap();
            let refused = json!({
                "nativePreparationRefusedNode": "other",
                "resources": { "diskMiB": 32768 }
            });
            for (prior, checkpoint, expected) in [
                (Value::Null, Value::Null, 4096),
                (json!(32768), Value::Null, 32768),
                (json!(32768), refused, 4096),
            ] {
                let run = json!({"resources":{"diskMiB":prior}});
                let mut request = super::super::Request::new(&run, &Value::Null, &checkpoint);
                request.preparation = super::super::PreparationProof::Measured(
                    crate::nodes::workspace::empty_preparation_bound()
                );
                assert_eq!(request.sized_resources(&node, Some(&pressure)).unwrap().disk_mi_b, expected);
            }
            let source = tempfile::tempdir()?;
            let project = source.path().join("workspace");
            std::fs::create_dir(&project)?;
            std::fs::File::create(project.join("large"))?.set_len(5 * gib)?;
            let bound = crate::nodes::workspace::prepared_seed_bound(source.path(), &project, 0)?;
            let mut vm = node.clone();
            vm["capabilities"]["backend"] = "firecracker".into();
            for (expired, native_size, vm_size) in [(true, 16384, 32768), (false, 4096, 4096)] {
                let run = json!({"environmentExpired":expired, "resources":{"diskMiB":4096}});
                let mut request = super::super::Request::new(&run, &Value::Null, &Value::Null);
                request.preparation = super::super::PreparationProof::Measured(bound);
                assert_eq!(request.sized_resources(&node, Some(&pressure)).unwrap().disk_mi_b, native_size);
                assert_eq!(request.sized_resources(&vm, None).unwrap().disk_mi_b, vm_size);
            }
            assert_eq!(select(db, &node, &attempts, 16, &excluded)?, None);
            assert_eq!(select(db, &node, &attempts, 24, &excluded)?, None, "no live native authority");
            let mut agent = db.agent(MAIN_AGENT_ID)?.unwrap();
            agent.settings.access.backend = "native".into();
            agent.settings.access.nodes = Some(vec![node_id.clone()]);
            db.save_agent(&agent)?;
            db.set("native-authority", &json!({
                "observedAt": at, "accounts": { (&account): { "accessId": id() } },
            }), None)?;
            assert_eq!(select(db, &node, &attempts, 24, &excluded)?, None, "no matching member grant");
            db.set("native-authority", &json!({
                "observedAt": at, "accounts": { (&account): { "accessId": format!("owner:{}:{account}", id()) } },
            }), None)?;
            node["nativeAccounts"] = json!([]);
            assert_eq!(select(db, &node, &attempts, 24, &excluded)?, None, "no trusted native account");
            node["nativeAccounts"] = json!([account]);
            assert_eq!(select(db, &node, &attempts, 24, &excluded)?, Some(Plan::Measure(vec![victim.clone()])));
            disk_capacity::request_headroom_measurement(db, &node_id, std::slice::from_ref(&victim))?;
            assert_eq!(
                disk_capacity::growth_reply_without_grants(db, &node_id)?["reclaimableMeasurementRuns"],
                json!([victim]),
            );

            publish(&mut node, report(18, json!(gib)))?;
            assert_eq!(select(db, &node, &attempts, 24, &excluded)?, None);
            publish(&mut node, report(18, json!(20 * gib)))?;
            assert_eq!(select(db, &node, &attempts, 24, &HashSet::from([victim.clone()]))?, None);
            assert_eq!(select(db, &node, &attempts, 24, &excluded)?, Some(Plan::Expire(victim.clone())));

            let mut starved = report(18, json!(20 * gib));
            starved["staging"]["freeInodes"] = 1.into();
            publish(&mut node, starved)?;
            assert_eq!(select(db, &node, &attempts, 24, &excluded)?, None, "a separate staging volume must hold the minimum seed");
            let mut starved = report(18, json!(20 * gib));
            starved["staging"]["headroomBytes"] = 1.into();
            publish(&mut node, starved)?;
            assert_eq!(select(db, &node, &attempts, 24, &excluded)?, None);

            let mut margin = report(24, json!(20 * gib));
            margin["freeBytes"] = (24 * gib - crate::native::disk::METADATA_RESERVE).into();
            publish(&mut node, margin)?;
            assert_eq!(
                select(db, &node, &attempts, 24, &excluded)?,
                Some(Plan::Expire(victim.clone())),
                "the fixed work-pool metadata margin also applies with separate staging",
            );

            let mut shared = report(24, json!(20 * gib));
            shared["staging"]["sharesPool"] = true.into();
            shared["staging"]["headroomBytes"] = (24 * gib).into();
            publish(&mut node, shared)?;
            assert_eq!(
                select(db, &node, &attempts, 24, &excluded)?,
                Some(Plan::Expire(victim.clone())),
                "minimum staging needs space on an exactly sized shared pool",
            );
            let mut shared = report(18, json!(20 * gib));
            shared["staging"]["sharesPool"] = true.into();
            shared["staging"]["headroomBytes"] = 0.into();
            shared["staging"]["headroomDeficitBytes"] = (30 * gib).into();
            shared["staging"]["operatingReserveBytes"] = (48 * gib).into();
            publish(&mut node, shared)?;
            assert_eq!(
                select(db, &node, &attempts, 24, &excluded)?,
                None,
                "reclaimable bytes must cover the shared staging floor too",
            );
            publish(&mut node, report(18, json!(20 * gib)))?;

            db.0.execute_batch("SAVEPOINT distinct_pool")?;
            let mut distinct = node.clone();
            distinct["limits"]["diskMiB"] = (57 * 1024).into();
            let active = id();
            db.put_attempt_fixture(&json!({
                "id": active, "runId": busy, "nodeId": node_id, "createdAt": at - 1,
                "resources": { "cpu": 2, "memoryMiB": 4096, "diskMiB": 32768 },
                "diskMaterialized": true,
            }))?;
            let mut sample = report(180, json!(20 * gib));
            sample["usedBytes"] = (20 * gib).into();
            sample["retainedBytes"] = json!({ (&victim): 20 * gib });
            sample["exclusivePoolUsage"] = json!({
                "unownedPoolBytes": 20 * gib, "outsidePoolBytes": 0,
                "usablePoolBytes": 200 * gib, "matchedAttempts": [active],
            });
            publish(&mut distinct, sample.clone())?;
            assert_eq!(
                select(db, &distinct, &db.attempts()?, 24, &excluded)?,
                None,
                "a manager-side allocation still approaching controller startup protects the node",
            );
            sample["preparedWorkAttempts"] = json!([active]);
            publish(&mut distinct, sample)?;
            assert_eq!(
                select(db, &distinct, &db.attempts()?, 24, &excluded)?,
                Some(Plan::Expire(victim.clone())),
                "measured ext4 ownership leaves a 24 GiB margin after expiration",
            );
            if idle {
                db.put_node_fixture(&distinct)?;
                db.save_conversation_retention(&cairn_contracts::ConversationRetention {
                    native_reserve_gi_b: Some(24),
                    ..Default::default()
                })?;
                return Ok((node_id, victim, busy, active));
            }
            // The active project is charged its entire grant, but XFS can
            // only prove ~7.5 GiB of independent backing for a 32 GiB target.
            distinct["limits"]["diskMiB"] = (128 * 1024).into();
            let mut xfs = report(48, json!(20 * gib));
            xfs["usedBytes"] = (80 * gib).into();
            xfs["ownedBytes"] = json!({ (&active): 32 * gib });
            xfs["preparedWorkAttempts"] = json!([active]);
            xfs["reflinkPool"] = true.into();
            xfs["exclusivePoolUsage"] = json!({
                "unownedPoolBytes": 80 * gib,
                "outsidePoolBytes": 0,
                "usablePoolBytes": 128 * gib,
                "matchedAttempts": [active],
                "xfsStart": {
                    "fixedBytes": 72 * gib, "poolBytes": 128 * gib, "inodeBytes": gib,
                },
            });
            for verified in [true, false] {
                xfs["reflinkPoolVerified"] = verified.into();
                publish(&mut distinct, xfs.clone())?;
                assert_eq!(
                    select(db, &distinct, &db.attempts()?, 32, &excluded)?,
                    verified.then(|| Plan::Expire(victim.clone())),
                    "a quota charge alone cannot establish XFS backing",
                );
            }
            db.0.execute_batch("ROLLBACK TO distinct_pool; RELEASE distinct_pool")?;

            node["runtimeSlots"] = 1.into();
            assert_eq!(select(db, &node, &attempts, 17, &excluded)?, None);
            assert_eq!(select(db, &node, &attempts, 19, &excluded)?, Some(Plan::Expire(victim.clone())));
            assert_eq!(select(db, &node, &attempts, 0, &excluded)?, None);
            assert_eq!(select(db, &node, &attempts, 201, &excluded)?, None);
            node["runtimeSlots"] = 4.into();
            db.put_node_fixture(&node)?;
            db.save_conversation_retention(&cairn_contracts::ConversationRetention {
                inactivity_days: 0,
                native_reserve_gi_b: Some(24),
            })?;
            Ok((node_id, victim, busy, due))
        }).await.unwrap();

        if idle {
            let (store, attempt) = (service.store.clone(), due);
            service
                .worker
                .hold_idle_fixture(&busy, &node_id, async move {
                    store
                        .transaction(move |db| super::super::release_in(db, &attempt))
                        .await
                        .unwrap();
                })
                .await;
            assert!(!maintain(&service).await.unwrap());
            assert!(service.worker.active.lock().await.is_empty());
            assert!(service.store.run(&victim).await.unwrap()["environmentExpired"] != true);
            return;
        }
        service.cleanup_conversations().await.unwrap();
        assert!(service.store.run(&victim).await.unwrap()["environmentExpired"] != true);

        service
            .store
            .transaction(|db| {
                db.save_conversation_retention(&cairn_contracts::ConversationRetention {
                    native_reserve_gi_b: Some(24),
                    ..Default::default()
                })
            })
            .await
            .unwrap();
        service.cleanup_conversations().await.unwrap();
        assert!(service.store.run(&victim).await.unwrap()["environmentExpired"] != true);
        assert_eq!(
            service
                .store
                .conversation_boundary(&due)
                .await
                .unwrap()
                .unwrap()["environmentExpired"],
            true,
        );
        // Simulate an old disk becoming eligible after the periodic sweep.
        let old = id();
        let key = format!("{old}:{node_id}");
        service
            .store
            .put(
                "node-volumes",
                json!({
                    "id": key, "runId": old, "nodeId": node_id,
                    "materialized": true, "diskMiB": 16 * 1024,
                }),
            )
            .await
            .unwrap();
        assert!(maintain(&service).await.unwrap());
        assert!(service.store.run(&victim).await.unwrap()["environmentExpired"] != true);
        let target = node_id.clone();
        service
            .store
            .transaction(move |db| {
                let stale = db
                    .list("environment-retirements")?
                    .into_iter()
                    .find(|entry| entry["runId"] == old)
                    .unwrap();
                assert_eq!(stale["nodes"], json!([target]));
                db.remove("environment-retirements", text(&stale, "id"))?;
                db.remove("node-volumes", &key)
            })
            .await
            .unwrap();

        let next_due = id();
        service
            .store
            .save_conversation_boundary(json!({
                "id": next_due, "lastActivityAt": now() - 8 * crate::conversation_lifecycle::DAY,
            }))
            .await
            .unwrap();
        service.cleanup_conversation_pass(true).await.unwrap();
        assert_eq!(
            service.store.run(&victim).await.unwrap()["environmentExpired"],
            true
        );
        assert!(
            service
                .store
                .conversation_boundary(&next_due)
                .await
                .unwrap()
                .unwrap()["environmentExpired"]
                != true,
            "a reserve claim and routine expiration share the pass limit",
        );
        assert!(service.store.run(&busy).await.unwrap()["environmentExpired"] != true);
        service
            .store
            .read(move |db| {
                assert_eq!(
                    scheduled_retirement(db, &node_id)?,
                    ScheduledRetirement::Background
                );
                let node = db.node_boundary(&node_id)?.unwrap();
                assert_eq!(
                    select(db, &node, &db.attempts()?, 24, &HashSet::new())?,
                    None
                );
                Ok(())
            })
            .await
            .unwrap();
    }
}
