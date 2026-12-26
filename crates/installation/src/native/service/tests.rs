use super::*;
#[cfg(not(target_os = "linux"))]
use crate::linux_abi as libc;
use crate::native::bases_warmer::Wanted;

#[tokio::test]
async fn first_capacity_negotiation_preempts_background_storage_and_wakes_telemetry() {
    let (_root, controller) = fixture().await;
    tokio::fs::write(
        controller.state.join("native-active-allowances-only"),
        format!("{}-previous", crate::nodes::component_runtime()),
    )
    .await
    .unwrap();

    let owner = disk::try_storage_lock(
        &controller.state,
        "native_storage_archive_prefetch",
        "",
        "busy",
    )
    .unwrap();
    let ready = controller.capacity.lock().await.telemetry_wakeup();
    let background = async {
        crate::project_archives::foreground_waiter(&controller.state).await;
        assert!(!disk::active_allowances_only(&controller.state));
        assert!(controller.heartbeat_health().await["diskGrowth"].is_null());
        drop(owner);
    };
    let reply = json!({ "grants": [] });
    let negotiate = async {
        controller.apply_growth(&reply).await.unwrap();
        assert!(disk::active_allowances_only(&controller.state));
        ready.notified().await;
    };
    tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(background, negotiate);
    })
    .await
    .expect("first capacity must not wait for background prefetch or another heartbeat");
}

#[tokio::test]
async fn same_runtime_restart_wakes_telemetry_only_on_the_first_reply() {
    use futures_util::FutureExt;

    let (_root, controller) = fixture().await;
    disk::use_active_allowances(&controller.state)
        .await
        .unwrap();
    let ready = controller.capacity.lock().await.telemetry_wakeup();
    let reply = json!({ "grants": [] });

    let _storage = disk::lock(&controller.state).await.unwrap();
    for first in [true, false] {
        tokio::time::timeout(Duration::from_secs(1), controller.apply_growth(&reply))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ready.notified().now_or_never().is_some(), first);
    }
}

#[tokio::test]
async fn an_empty_negotiation_reply_replaces_a_previous_runtime_marker() {
    let (_root, controller) = fixture().await;
    let marker = controller.state.join("native-active-allowances-only");
    tokio::fs::write(
        &marker,
        format!("{}-previous", crate::nodes::component_runtime()),
    )
    .await
    .unwrap();
    assert!(!disk::active_allowances_only(&controller.state));
    controller
        .apply_growth(&json!({
            "grants": [],
        }))
        .await
        .unwrap();
    assert!(disk::active_allowances_only(&controller.state));
}

#[tokio::test]
async fn inherited_output_writer_cannot_hold_finalization_open() {
    let (mut input, mut output) = tokio::io::duplex(16);
    let mut reader = tokio::spawn(async move {
        let mut bytes = Vec::new();
        input.read_to_end(&mut bytes).await?;
        Ok(())
    });
    assert!(
        settle_output(&mut reader, Duration::from_millis(20))
            .await
            .is_err()
    );
    assert!(reader.is_finished());
    assert!(output.write_all(b"closed").await.is_err());
}

#[tokio::test]
async fn concurrent_copy_reservations_never_spend_the_same_pool_capacity() {
    let (_root, controller) = fixture().await;
    let budget = controller.disk_growth().await.unwrap();
    let requested = budget.saturating_mul(2) / 3;
    let policy = storage::policy::Policy {
        reserve_mi_b: 64,
        ..Default::default()
    };
    let (first, first_bytes) = controller
        .reserve_copy(requested, &controller.state, &policy, None)
        .await
        .unwrap();
    let (second, second_bytes) = controller
        .reserve_copy(requested, &controller.state, &policy, None)
        .await
        .unwrap();
    assert_eq!(first_bytes, requested);
    assert!(first_bytes + second_bytes <= budget);
    assert!(second_bytes < requested);
    drop((first, second));
    assert_eq!(controller.disk_growth().await.unwrap(), budget);

    disk::use_active_allowances(&controller.state)
        .await
        .unwrap();
    let active_budget = controller.disk_growth().await.unwrap();
    let remaining = 128 * disk::MIB;
    let active = crate::config::id();
    controller.capacity.lock().await.register(
        &active,
        &crate::config::id(),
        active_budget - remaining,
    );
    let (copy, independent) = controller
        .reserve_copy(512 * disk::MIB, &controller.state, &policy, None)
        .await
        .unwrap();
    assert_eq!(independent, remaining);
    drop(copy);
    let (_, within_grant) = controller
        .reserve_copy(512 * disk::MIB, &controller.state, &policy, Some(&active))
        .await
        .unwrap();
    assert_eq!(within_grant, 512 * disk::MIB);
}

#[tokio::test]
async fn admission_and_growth_cannot_spend_an_independent_copy_commitment() {
    let (_root, controller) = fixture().await;
    let policy = storage::policy::Policy {
        reserve_mi_b: 64,
        reserve_percent: 1,
    };
    let active = crate::config::id();
    let run = crate::config::id();
    let reply = json!({
        "grants": [{ "attemptId": active, "allowanceMiB": 768, "reason": "granted" }],
    });
    controller.apply_growth(&json!({})).await.unwrap();
    {
        let mut capacity = controller.capacity.lock().await;
        capacity.register(&active, &run, 384 * disk::MIB);
        capacity.observe(&active, 350 * disk::MIB, 0, 384 * disk::MIB);
    }
    let new_run = crate::config::id();
    let project = controller
        .data
        .join("runs")
        .join(&new_run)
        .join("workspace");
    private_dir(&project).await.unwrap();
    let plan = json!({
        "runId": new_run,
        "projectRoot": project,
        "resources": { "diskMiB": 384 },
        "imports": [{ "source": project, "target": project }],
    });
    let (copy, bytes) = controller
        .reserve_copy(320 * disk::MIB, &controller.state, &policy, None)
        .await
        .unwrap();
    assert_eq!(bytes, 320 * disk::MIB);
    {
        let _storage = disk::lock(&controller.state).await.unwrap();
        let error = controller
            .check_preparation_space(&plan, true)
            .await
            .unwrap_err();
        assert_eq!(error.status, 507);
        assert_eq!(
            error.message,
            crate::nodes::disk_capacity::NATIVE_PREPARATION_SHARED_BUDGET
        );
        assert!(controller.staging_sample(0).await.unwrap().available_bytes < 320 * disk::MIB);
        controller.apply_growth(&reply).await.unwrap();
    }
    controller.apply_growth(&reply).await.unwrap();
    {
        let capacity = controller.capacity.lock().await;
        assert_eq!(capacity.attempts[&active].bytes, 384 * disk::MIB);
        assert!(capacity.attempts[&active].requested);
    }
    drop(copy);

    // The same-sized work copy is charged to the already active allowance.
    let (owned, bytes) = controller
        .reserve_copy(320 * disk::MIB, &controller.state, &policy, Some(&active))
        .await
        .unwrap();
    assert_eq!(bytes, 320 * disk::MIB);
    {
        let _storage = disk::lock(&controller.state).await.unwrap();
        controller
            .check_preparation_space(&plan, true)
            .await
            .unwrap();
    }
    controller.apply_growth(&reply).await.unwrap();
    let capacity = controller.capacity.lock().await;
    assert_eq!(capacity.attempts[&active].bytes, 768 * disk::MIB);
    assert!(!capacity.attempts[&active].requested);
    drop(owned);
}

#[tokio::test]
async fn a_start_refused_beside_a_background_copy_takes_its_space() {
    refused_beside_a_background_copy(Foreground::Start).await;
}

#[tokio::test]
async fn a_seed_without_room_beside_a_background_copy_takes_its_space() {
    refused_beside_a_background_copy(Foreground::Seed).await;
}

#[tokio::test]
async fn a_start_waiting_at_the_manager_stops_a_background_copy() {
    refused_beside_a_background_copy(Foreground::WaitingAtManager).await;
}

#[tokio::test]
async fn a_start_waiting_at_the_manager_leaves_a_build_that_another_start_awaits() {
    refused_beside_a_copy(Foreground::WaitingAtManager, true).await;
}

#[tokio::test]
async fn a_start_or_seed_without_room_takes_the_space_of_a_build_that_another_start_awaits() {
    refused_beside_a_copy(Foreground::Start, true).await;
    refused_beside_a_copy(Foreground::Seed, true).await;
}

enum Foreground {
    Start,
    Seed,
    WaitingAtManager,
}

async fn refused_beside_a_background_copy(foreground: Foreground) {
    refused_beside_a_copy(foreground, false).await;
}

async fn refused_beside_a_copy(foreground: Foreground, awaited: bool) {
    use crate::native::{
        bases::{self, BuildFixture},
        bases_tests,
    };
    const GRANT: u64 = 384;
    let (_cache, mut bases, archive, policy) = bases_tests::fixture().await;
    let (_root, mut controller) = fixture().await;
    (controller.data, controller.state) = (bases.data.clone(), bases.state.clone());
    controller.apply_growth(&json!({})).await.unwrap();
    let project = controller.data.join("runs/new/workspace");
    private_dir(&project).await.unwrap();
    let plan = json!({
        "runId": crate::config::id(),
        "projectRoot": project,
        "resources": { "diskMiB": GRANT },
        "imports": [{ "source": project, "target": project }],
    });

    // The copy waits with its reservation of just over 16 MiB.
    let entered = Arc::new(tokio::sync::Notify::new());
    bases.build_fixture = BuildFixture::WaitForCancellation(entered.clone());
    let request = json!({ "archives": [&archive], "diskMiB": 128 });
    let shared = bases.clone();
    controller
        .base_warmer
        .enqueue(
            bases,
            request,
            controller.budget.clone(),
            controller.stop.clone(),
        )
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(10), entered.notified())
        .await
        .unwrap();

    // Other work leaves the grant 8 MiB short until that copy yields.
    let (sample, available) = controller
        .reserve_copy(u64::MAX, &controller.state, &policy, None)
        .await
        .unwrap();
    drop(sample);
    let (_other, _) = controller
        .reserve_copy(
            available - (GRANT - 8) * disk::MIB,
            &controller.state,
            &policy,
            None,
        )
        .await
        .unwrap();
    let pool = workspace::data_root(&controller.state).join(bases::POOL_DIRECTORY);
    let copies = || std::fs::read_dir(&pool).unwrap().count();
    assert_eq!(copies(), 1);
    let _storage = disk::lock(&controller.state).await.unwrap();
    let staging = async |needed| {
        let sample = controller.staging_sample(needed).await.unwrap();
        sample.available_bytes
    };
    let available = staging(0).await;
    // Another start joins that copy, and would build again once storage is free.
    let _awaiting = if awaited {
        bases::assume_reflink(&shared).await;
        let key = shared.key(std::slice::from_ref(&archive), 128).unwrap();
        let start = tokio::spawn({
            let controller = controller.clone();
            async move {
                let (budget, stop) = (&controller.budget, &controller.stop);
                controller
                    .base_warmer
                    .share(&shared, vec![archive], 128, budget, stop, &|_| {})
                    .await
            }
        });
        waiting_for_base(&controller, &key, Some(1)).await;
        Some(tokio_util::task::AbortOnDropHandle::new(start))
    } else {
        None
    };
    if matches!(foreground, Foreground::WaitingAtManager) {
        let mut reply = json!({ "grants": [] });
        controller.apply_growth(&reply).await.unwrap();
        assert_eq!(copies(), 1);
        reply["startWaiting"] = true.into();
        controller.apply_growth(&reply).await.unwrap();
        if awaited {
            // Nothing reports that the copy was left alone, so leave time to stop it.
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(copies(), 1);
            controller.base_warmer.yield_space().await;
            return;
        }
        tokio::time::timeout(Duration::from_secs(10), controller.base_warmer.wait_idle())
            .await
            .unwrap();
        assert_eq!(copies(), 0);
        assert!(staging(0).await > available);
        return;
    }
    if matches!(foreground, Foreground::Seed) {
        assert_eq!(staging(available).await, available);
        assert_eq!(copies(), 1, "a seed that fits leaves the copy alone");
        assert!(staging(available + 1).await > available);
        assert_eq!(copies(), 0);
        return;
    }
    controller
        .check_preparation_space(&plan, true)
        .await
        .unwrap();
    assert_eq!(copies(), 0, "the refused start must stop the copy");
}

/// A cached base of 24 MiB in a node whose other work leaves `room` free.
async fn cached_base_beside_other_work(
    room: u64,
) -> (
    (tempfile::TempDir, tempfile::TempDir),
    Controller,
    impl AsyncFn() -> bool,
    disk::Preparation,
) {
    use rand::{RngCore, SeedableRng};
    use std::io::Write;
    let (cache, bases, mut archive, policy) = crate::native::bases_tests::fixture().await;
    let mut contents = vec![0; 24 * 1024 * 1024];
    rand::rngs::StdRng::seed_from_u64(1).fill_bytes(&mut contents);
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file("file", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(&contents).unwrap();
    let bytes = zip.finish().unwrap().into_inner();
    archive.hash = blake3::hash(&bytes).to_hex().to_string();
    (archive.bytes, archive.logical_bytes) = (bytes.len() as u64, contents.len() as u64);
    std::fs::write(archive.path(&bases.data), &bytes).unwrap();
    bases
        .warm(
            std::slice::from_ref(&archive),
            128,
            1024 * disk::MIB,
            &policy,
            &CancellationToken::new(),
        )
        .await
        .unwrap();

    let (root, mut controller) = fixture().await;
    (controller.data, controller.state) = (bases.data.clone(), bases.state.clone());
    controller.apply_growth(&json!({})).await.unwrap();
    let (sample, available) = controller
        .reserve_copy(u64::MAX, &controller.state, &policy, None)
        .await
        .unwrap();
    drop(sample);
    let (other, _) = controller
        .reserve_copy(available - room, &controller.state, &policy, None)
        .await
        .unwrap();
    let cached = async move || {
        let ready = bases.lookup(std::slice::from_ref(&archive), 128).await;
        ready.unwrap().is_some()
    };
    assert!(cached().await);
    ((cache, root), controller, cached, other)
}

#[tokio::test]
async fn a_start_takes_the_space_of_unused_bases_only_when_that_is_enough() {
    let (_roots, controller, cached, _other) = cached_base_beside_other_work(300 * disk::MIB).await;
    let project = controller.data.join("runs/new/workspace");
    private_dir(&project).await.unwrap();
    let start = async |grant: u64| {
        let plan = json!({
            "runId": crate::config::id(),
            "projectRoot": project,
            "resources": { "diskMiB": grant },
            "imports": [{ "source": project, "target": project }],
        });
        let _storage = disk::lock(&controller.state).await.unwrap();
        controller.check_preparation_space(&plan, true).await
    };

    assert_eq!(start(400).await.unwrap_err().status, 507);
    assert!(cached().await, "no base may go in vain");
    start(310).await.unwrap();
    assert!(!cached().await);
}

#[tokio::test]
async fn a_start_takes_the_space_of_cached_archives_when_bases_do_not_suffice() {
    let (_roots, controller, cached, _other) = cached_base_beside_other_work(300 * disk::MIB).await;
    let project = controller.data.join("runs/new/workspace");
    private_dir(&project).await.unwrap();
    let archives = async || {
        crate::project_archives::reclaimable(&controller.data)
            .await
            .unwrap()
    };
    assert!(archives().await > 24 * disk::MIB);
    let start = async |grant: u64| {
        let plan = json!({
            "runId": crate::config::id(),
            "projectRoot": project,
            "resources": { "diskMiB": grant },
            "imports": [{ "source": project, "target": project }],
        });
        let _storage = disk::lock(&controller.state).await.unwrap();
        controller.check_preparation_space(&plan, true).await
    };

    assert_eq!(start(400).await.unwrap_err().status, 507);
    assert!(
        archives().await > 0 && cached().await,
        "nothing goes in vain"
    );
    start(335).await.unwrap();
    assert_eq!(archives().await, 0);
}

#[tokio::test]
async fn deferred_growth_is_granted_once_unused_bases_have_left() {
    let (_roots, controller, cached, _other) = cached_base_beside_other_work(300 * disk::MIB).await;
    let active = crate::config::id();
    controller
        .capacity
        .lock()
        .await
        .register(&active, &crate::config::id(), 100 * disk::MIB);
    let reply = json!({
        "grants": [{ "attemptId": active, "allowanceMiB": 310, "reason": "granted" }],
    });
    let granted = async || controller.capacity.lock().await.attempts[&active].bytes / disk::MIB;

    controller.apply_growth(&reply).await.unwrap();
    assert_eq!(granted().await, 100);
    tokio::time::timeout(Duration::from_secs(20), controller.base_warmer.wait_idle())
        .await
        .unwrap();
    assert!(!cached().await);
    controller.apply_growth(&reply).await.unwrap();
    assert_eq!(granted().await, 310);
}

#[tokio::test]
async fn deferred_growth_also_takes_archives_when_bases_do_not_suffice() {
    let (_roots, controller, cached, _other) = cached_base_beside_other_work(300 * disk::MIB).await;
    let active = crate::config::id();
    controller
        .capacity
        .lock()
        .await
        .register(&active, &crate::config::id(), 100 * disk::MIB);
    let grow = async |allowance: u64| {
        let reply = json!({
            "grants": [{ "attemptId": active, "allowanceMiB": allowance, "reason": "granted" }],
        });
        // The manager repeats an ungranted request.
        for _ in 0..3 {
            controller.apply_growth(&reply).await.unwrap();
            tokio::time::timeout(Duration::from_secs(20), controller.base_warmer.wait_idle())
                .await
                .unwrap();
        }
        controller.capacity.lock().await.attempts[&active].bytes / disk::MIB
    };
    let archives = async || {
        crate::project_archives::reclaimable(&controller.data)
            .await
            .unwrap()
    };

    assert_eq!(grow(400).await, 100);
    assert!(
        archives().await > 0 && cached().await,
        "nothing goes in vain"
    );
    assert_eq!(grow(335).await, 335);
    assert_eq!(archives().await, 0);
}

#[tokio::test]
async fn a_waiting_start_takes_archives_back_to_their_floor() {
    let (_root, controller) = fixture().await;
    let archives = controller.data.join("project-archives");
    private_dir(&archives).await.unwrap();
    for name in ["old", "new"] {
        let archive = std::fs::File::create(archives.join(format!("{name}.zip"))).unwrap();
        archive.set_len(2 * 1024 * disk::MIB).unwrap();
        if name == "old" {
            archive.set_modified(std::time::UNIX_EPOCH).unwrap();
        }
    }
    private_dir(&workspace::data_root(&controller.state))
        .await
        .unwrap();
    // The first reply holds the gate itself; the manager repeats it.
    tokio::time::timeout(Duration::from_secs(20), async {
        while archives.join("old.zip").exists() {
            controller
                .apply_growth(&json!({ "startWaiting": true }))
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(archives.join("new.zip").exists());
}

#[tokio::test]
async fn archives_go_before_the_manager_sees_less_than_the_free_space_target() {
    use crate::nodes::disk_capacity::{Observation, StagingCapacity, WorkQuotaGeometry};
    let (_root, controller) = fixture().await;
    let archives = controller.data.join("project-archives");
    private_dir(&archives).await.unwrap();
    let cache = |name: &str| {
        let archive = std::fs::File::create_new(archives.join(format!("{name}.zip"))).unwrap();
        archive.set_len(2 * 1024 * disk::MIB).unwrap();
    };
    cache("first");
    cache("second");
    let cached = || {
        let files = std::fs::read_dir(&archives).unwrap();
        let names = files.map(|file| file.unwrap().path());
        names.filter(|path| path.extension().is_some()).count()
    };
    let gib = 1024 * disk::MIB;
    let sample = |free: u64, headroom_bytes: u64, shares_pool: bool| {
        let observation = Observation {
            used_bytes: 500 * gib - free,
            independent_storage_generation: Some(String::new()),
            staging: Some(StagingCapacity {
                storage_policy_generation: None,
                headroom_bytes,
                headroom_deficit_bytes: None,
                operating_reserve_bytes: None,
                allocation_unit: 4096,
                free_inodes: 1,
                work_pool_free_inodes: 1,
                work_quota: WorkQuotaGeometry {
                    total_bytes: 1,
                    workload_inodes: 1,
                    allocation_unit: 4096,
                },
                shares_pool,
            }),
            ..Observation::default()
        };
        json!({ "budget": { "limits": { "diskMiB": 500 * 1024 } }, "diskGrowth": observation })
    };
    let expirable = |sample: &Value| {
        serde_json::from_value::<Observation>(sample["diskGrowth"].clone())
            .unwrap()
            .independent_storage_generation
            .is_some()
    };
    // Other tests of this process can hold the cache lock, which also blocks a trim.
    let settle = async |sample: Value| loop {
        let settled = controller.with_trimmed_archives(sample.clone()).await;
        if settled.as_ref().is_none_or(expirable) {
            return settled;
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    };

    let settled = settle(sample(100 * gib, 100 * gib, false)).await.unwrap();
    assert!(expirable(&settled));
    // The disk that holds the archives has no target to keep beside the pool.
    let settled = settle(sample(100 * gib, 30 * gib, false)).await.unwrap();
    assert!(expirable(&settled));
    assert_eq!(cached(), 2);
    // While other work holds the storage gate, the archives stay. No environment may
    // expire in their place.
    let storage = disk::lock(&controller.state).await.unwrap();
    let blocked = controller
        .with_trimmed_archives(sample(66 * gib, 100 * gib, false))
        .await
        .unwrap();
    assert!(!expirable(&blocked));
    assert_eq!(cached(), 2);
    drop(storage);
    // The target of 64 GiB is still free. The sample is then taken again.
    assert!(settle(sample(66 * gib, 100 * gib, false)).await.is_none());
    assert_eq!(cached(), 1);
    // The manager can grant all the growth that a sample asks for before it receives the
    // next one. The target must still be free then.
    cache("grown");
    let growing = |attempts: &[&str]| {
        let mut sample = sample(80 * gib, 100 * gib, false);
        let requests = attempts
            .iter()
            .map(|id| json!({ "attemptId": id, "currentMiB": 4096 }));
        sample["diskGrowth"]["requests"] = requests.collect();
        sample
    };
    assert!(settle(growing(&["one"])).await.is_some());
    assert_eq!(cached(), 2);
    assert!(settle(growing(&["one", "two"])).await.is_none());
    assert_eq!(cached(), 1);
    // The floor stays.
    let settled = settle(sample(0, 0, true)).await.unwrap();
    assert!(expirable(&settled));
    assert_eq!(cached(), 1);

    // Active work of 96 GiB owns 60 GiB, partly in blocks it shares with a base. The
    // manager credits what remains of the pool beyond the other projects.
    cache("third");
    controller
        .capacity
        .lock()
        .await
        .register("attempt", "run", 96 * gib);
    let shared = |other_projects: u64| {
        let mut sample = sample(158 * gib, 158 * gib, false);
        let growth = &mut sample["diskGrowth"];
        growth["freeBytes"] = json!(158 * gib);
        growth["ownedBytes"] = json!({ "attempt": 60 * gib });
        growth["exclusivePoolUsage"] = json!({
            "unownedPoolBytes": other_projects + 2 * gib, "outsidePoolBytes": 0,
            "usablePoolBytes": 500 * gib, "matchedAttempts": ["attempt"],
            "xfsStart": { "fixedBytes": other_projects, "poolBytes": 500 * gib, "inodeBytes": gib },
        });
        sample
    };
    assert!(settle(shared(282 * gib)).await.is_some());
    assert_eq!(cached(), 2);
    assert!(settle(shared(400 * gib)).await.is_none());
    assert_eq!(cached(), 1);

    // The manager's setting applies from its next reply.
    cache("fourth");
    let roomy = || sample(190 * gib, 190 * gib, false);
    assert!(settle(roomy()).await.is_some());
    controller
        .apply_growth(&json!({ crate::nodes::FREE_SPACE_TARGET: 200 * gib }))
        .await
        .unwrap();
    assert!(settle(roomy()).await.is_none());
    assert_eq!(cached(), 1);
}

#[tokio::test]
async fn a_new_runtime_does_not_mistake_the_disk_of_the_archives_for_the_pool() {
    use crate::nodes::disk_capacity::Observation;
    // Until the manager answers it, its samples do not say whether both share a disk.
    let sample = json!({
        "budget": { "limits": { "diskMiB": u64::MAX / disk::MIB } },
        "diskGrowth": Observation::default(),
    });
    let logical = Some(u64::MAX / disk::MIB * disk::MIB);
    let (_root, mut controller) = fixture().await;
    private_dir(&workspace::data_root(&controller.state))
        .await
        .unwrap();
    let shared = controller.space_for_archives(&sample).await.unwrap();
    assert_eq!(shared.budget, Some(shared.disk));

    let memory = tempfile::tempdir_in("/dev/shm").unwrap();
    controller.data = memory.path().to_owned();
    let separate = controller.space_for_archives(&sample).await.unwrap();
    assert_eq!(separate.budget, logical);
    assert!(Some(separate.disk) < separate.budget);
}

#[tokio::test]
async fn a_waiting_start_takes_archives_on_another_disk_only_where_they_help() {
    // Installed nodes separate them; a shared memory filesystem does here.
    let memory = tempfile::tempdir_in("/dev/shm").unwrap();
    let (_root, mut controller) = fixture().await;
    controller.data = memory.path().to_owned();
    let archives = controller.data.join("project-archives");
    private_dir(&archives).await.unwrap();
    private_dir(&workspace::data_root(&controller.state))
        .await
        .unwrap();
    disk::use_active_allowances(&controller.state)
        .await
        .unwrap();
    assert!(!crate::native::capacity::archives_share_pool(
        &controller.data,
        &controller.state
    ));
    for name in ["old", "new"] {
        let archive = std::fs::File::create(archives.join(format!("{name}.zip"))).unwrap();
        archive.set_len(2 * 1024 * disk::MIB).unwrap();
    }
    let policy = controller.state.join("storage-policy.json");
    let reserve = |mib: u64| {
        std::fs::write(&policy, json!({ "reserveMiB": mib }).to_string()).unwrap();
    };
    controller.budget.lock().await.limits.disk_mi_b = 1u64 << 30;

    // The pool is the scarcest: whatever the archives free is of no use to it.
    reserve(64);
    let (_, free) = crate::storage::policy::physical_space(&controller.state).unwrap();
    let attempt = crate::config::id();
    let filesystem = disk::work_filesystem(&controller.state).unwrap();
    let copy = disk::Preparation::reserve_on(&controller.state, &attempt, 2 * free, &filesystem);
    let copy = copy.await.unwrap();
    let storage = disk::lock(&controller.state).await.unwrap();
    assert_eq!(controller.shrink_archives().await.unwrap(), 0);
    drop(storage);
    controller.shrink_for_waiting_start().await.unwrap();
    drop(copy);

    // Their own disk lacks the space in which starts receive their files.
    reserve(16 * 1024 * 1024);
    let cached = || std::fs::read_dir(&archives).unwrap().count();
    // The manager repeats its reply every few seconds. Measuring each time would
    // keep the storage gate from the work that frees the space.
    controller.shrink_for_waiting_start().await.unwrap();
    assert_eq!(cached(), 2);
    *controller.archives_spent.lock().await = None;
    controller.shrink_for_waiting_start().await.unwrap();
    assert_eq!(cached(), 1);
}

#[tokio::test]
async fn preloads_leave_the_room_that_trimming_keeps_for_growth() {
    // Only the disk budget counts for archives on another disk than the pool.
    let memory = tempfile::tempdir_in("/dev/shm").unwrap();
    let (_root, mut controller) = fixture().await;
    controller.data = memory.path().to_owned();
    private_dir(&workspace::data_root(&controller.state))
        .await
        .unwrap();
    disk::use_active_allowances(&controller.state)
        .await
        .unwrap();
    let gib = 1024 * disk::MIB;
    controller.budget.lock().await.limits.disk_mi_b = 100 * 1024;
    let mut capacity = controller.capacity.lock().await;
    capacity.register("growing", "run", 4 * gib);
    capacity.register("settled", "other", 4 * gib);
    drop(capacity);
    let left = async || {
        let sample = controller.staging_sample(0).await.unwrap();
        sample.budget_bytes.unwrap() / gib
    };
    assert_eq!(left().await, 91);
    let mut capacity = controller.capacity.lock().await;
    capacity.attempts.get_mut("growing").unwrap().requested = true;
    drop(capacity);
    assert_eq!(left().await, 83);
    // A refusal withdraws the request until the work is measured again.
    let refusal = json!({ "grants": [{
        "attemptId": "growing", "allowanceMiB": 4096, "previousAllowanceMiB": 4096,
        "reason": "shared-capacity",
    }] });
    controller.apply_growth(&refusal).await.unwrap();
    assert!(!controller.capacity.lock().await.attempts["growing"].requested);
    assert_eq!(left().await, 83);
}

#[test]
fn interrupted_admission_recovers_without_workspace_attempt_and_preserves_quarantine() {
    let run = crate::config::id();
    let attempt = crate::config::id();
    let mut pending = HashMap::new();
    interrupted_attempt(&mut pending, run.clone(), attempt.clone());
    assert_eq!(pending[&run], attempt);
    interrupted_attempt(&mut pending, run.clone(), crate::config::id());
    assert_eq!(pending[&run], attempt);
}

pub(crate) async fn validate_staged_plan(data: &Path, id: &str) -> Result<Value> {
    let (_root, mut controller) = fixture().await;
    controller.data = data.to_owned();
    controller.plan(id).await
}

/// Real output guard, completion-error branch and authenticated wait/client.
/// Sparse files model exhausted disk allowances without storing child payloads.
pub(crate) async fn output_limit_completion(attempt: &str) -> crate::runner::ControllerResult {
    let (_root, controller) = fixture().await;
    let log = controller.file(attempt, "log");
    let file = tokio::fs::File::create(&log).await.unwrap();
    file.set_len(MAX_LOG + 1).await.unwrap();
    drop(file);
    let output = b"{\"type\":\"turn.started\"}\n";
    let result = controller.output(attempt, false, output.as_slice()).await;
    let error = result.as_ref().unwrap_err();
    assert_eq!(error.status, 400);
    assert_eq!(
        error.message,
        "Native output exceeded its bounded log budget."
    );
    let code = controller
        .execution_status(attempt, result.map(|()| 0))
        .await;
    let terminal = tokio::fs::read(controller.file(attempt, "terminal"))
        .await
        .unwrap();
    assert_eq!(terminal, br#"{"reason":"native_output_limit"}"#);
    assert!(terminal.len() as u64 <= MAX_TERMINAL_METADATA);
    assert_eq!(code, crate::runner::CONTROLLER_FAILED);
    assert_eq!(tokio::fs::metadata(log).await.unwrap().len(), MAX_LOG + 1);
    atomic_write(
        &controller.file(attempt, "exit"),
        exit_record(code, false, controller.terminal_reason(attempt).await).as_bytes(),
    )
    .await
    .unwrap();
    authenticated_wait_result(controller, attempt, false).await
}

pub(crate) async fn retired_cleanup_completion(attempt: &str) -> crate::runner::ControllerResult {
    let (_root, controller) = fixture().await;
    let run = crate::config::id();
    private_dir(&controller.state.join("native-cleanup"))
        .await
        .unwrap();
    atomic_write(&controller.file(attempt, "run"), run.as_bytes())
        .await
        .unwrap();
    controller
        .record_cleanup_pending(attempt, "Native cleanup was pending.")
        .await
        .unwrap();
    atomic_write(
        &controller.file(attempt, "cleanup-result"),
        br#"{"completion":"Flushed"}"#,
    )
    .await
    .unwrap();
    authenticated_wait_result(controller, attempt, true).await
}

async fn authenticated_wait_result(
    controller: Controller,
    attempt: &str,
    observe_retirement: bool,
) -> crate::runner::ControllerResult {
    let router = Router::new().fallback(any(handler)).with_state(controller);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let url = format!("http://{address}/runs/{attempt}");
    let http = reqwest::Client::new();
    let unauthorized = http.post(format!("{url}/wait")).send().await.unwrap();
    assert_eq!(unauthorized.status(), reqwest::StatusCode::UNAUTHORIZED);
    let token = "synthetic-private-controller-token";
    let initial = crate::runner::wait_for_exit(&http, &url, token)
        .await
        .unwrap();
    let result = if observe_retirement {
        assert!(initial.finalization_failed);
        assert!(!initial.physical_finalized);
        assert!(initial.native_cleanup.is_some());
        crate::runner::observe_cleanup_retirement(&http, &url, token)
            .await
            .unwrap()
    } else {
        initial
    };
    server.abort();
    let _ = server.await;
    result
}

#[tokio::test]
async fn native_budget_validates_persisted_protocol_and_keeps_fresh_bootstrap() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join(crate::microvm::budget::FILE);
    assert_eq!(load_budget(&path).await.unwrap().slots, 1);
    let request = json!({
        "slots": 6,
        "limits": { "cpu": 1, "memoryMiB": 1024, "diskMiB": 1024 },
    });
    let budget = budget_request(&request).unwrap();
    assert_eq!(budget.slots, 6);
    for protocol in [None, Some(json!(null)), Some(json!(2)), Some(json!("1"))] {
        let mut record = request.clone();
        if let Some(protocol) = protocol {
            record["nativeModeProtocol"] = protocol;
        }
        let bytes = serde_json::to_vec(&record).unwrap();
        atomic_write(&path, &bytes).await.unwrap();
        let error = load_budget(&path).await.unwrap_err();
        assert!(error.message.contains("native mode storage protocol"));
        assert_eq!(tokio::fs::read(&path).await.unwrap(), bytes);
    }
    atomic_write(&path, &serde_json::to_vec(&budget_record(&budget)).unwrap())
        .await
        .unwrap();
    assert_eq!(load_budget(&path).await.unwrap().slots, 6);
}

#[tokio::test]
async fn native_startup_reclaims_interrupted_preparations_and_preserves_committed_disks() {
    let (_fixture, controller) = fixture().await;
    let run = crate::config::id();
    let attempt = crate::config::id();
    let disk = controller.state.join("disks").join(&run);
    let abandoned = controller
        .state
        .join("environments")
        .join(crate::config::id());
    private_dir(&disk.join("lazy")).await.unwrap();
    atomic_write(&disk.join("lazy/preserved"), b"committed payload")
        .await
        .unwrap();
    private_dir(&abandoned.join("lazy")).await.unwrap();
    atomic_write(&abandoned.join("lazy/partial"), b"unclaimed")
        .await
        .unwrap();
    let stage = controller.data.join("runs").join(&run);
    private_dir(&stage).await.unwrap();
    let pin = super::super::bases::pin_path(&stage, &attempt).unwrap();
    atomic_write(&pin, b"").await.unwrap();
    recover_preparations(&controller.data, &controller.state)
        .await
        .unwrap();
    assert!(!abandoned.exists());
    assert!(!pin.exists());
    assert_eq!(
        storage::environment::directory(&controller.state, &run).unwrap(),
        disk
    );
    assert_eq!(
        tokio::fs::read(disk.join("lazy/preserved")).await.unwrap(),
        b"committed payload"
    );
}

#[tokio::test]
async fn optional_base_limits_do_not_reject_valid_zip_preparation() {
    let (_fixture, controller) = fixture().await;
    let run = crate::config::id();
    let project_root = controller.data.join("runs").join(&run).join("workspace");
    let archive = json!({
        "projectId": crate::config::id(),
        "revision": "a".repeat(40),
        "key": "b".repeat(64),
        "hash": "c".repeat(64),
        "bytes": 100,
        "logicalBytes": 15
    });
    for (size, count) in [(2_097_152, 1), (128, 65)] {
        let mut archives = Vec::new();
        for _ in 0..count {
            let mut value = archive.clone();
            value["projectId"] = crate::config::id().into();
            archives.push(value);
        }
        let plan = json!({
            "id": crate::config::id(),
            "runId": run,
            "projectRoot": project_root,
            "resources": { "cpu": 1, "memoryMiB": 512, "diskMiB": size },
            "imports": [{ "source": project_root, "target": project_root }],
            "nativeProjectArchives": archives
        });
        controller
            .check_preparation_space(&plan, false)
            .await
            .unwrap();
        assert!(
            !controller
                .bases()
                .initialize(&plan, &CancellationToken::new())
                .await
                .unwrap()
        );
    }
}

#[tokio::test]
async fn preparation_space_check_scans_usage_once_unless_it_reclaims() {
    let (_fixture, controller) = fixture().await;
    let run = crate::config::id();
    let project_root = controller.data.join("runs").join(&run).join("workspace");
    let plan = |logical_bytes: u64| {
        json!({
            "id": crate::config::id(),
            "runId": run,
            "projectRoot": project_root,
            "resources": { "cpu": 1, "memoryMiB": 512, "diskMiB": 128 },
            "imports": [{ "source": project_root, "target": project_root }],
            "nativeProjectArchives": [{
                "projectId": crate::config::id(),
                "revision": "a".repeat(40),
                "key": "b".repeat(64),
                "hash": "c".repeat(64),
                "bytes": 100,
                "logicalBytes": logical_bytes
            }]
        })
    };

    let before = disk::usage_scans_of(&controller.state);
    controller
        .check_preparation_space(&plan(15), false)
        .await
        .unwrap();
    assert_eq!(disk::usage_scans_of(&controller.state) - before, 1);

    // Reclamation changes the pool, so exactly one more sample follows it.
    let before = disk::usage_scans_of(&controller.state);
    let huge = controller.disk_limit().await * 2;
    assert!(
        controller
            .check_preparation_space(&plan(huge), false)
            .await
            .is_err()
    );
    assert!(disk::usage_scans_of(&controller.state) - before <= 2);
}

#[tokio::test]
async fn preparation_reports_shared_budget_shortfall_even_when_the_source_fits() {
    let (_fixture, controller) = fixture().await;
    let run = crate::config::id();
    let project = controller.data.join("runs").join(&run).join("workspace");
    private_dir(&project).await.unwrap();
    std::fs::write(project.join("seed"), vec![1; 5 * disk::MIB as usize]).unwrap();
    let mut plan = json!({
        "runId": run,
        "projectRoot": project,
        "resources": { "diskMiB": 16 },
        "imports": [{ "source": project, "target": project }],
    });
    controller.budget.lock().await.limits.disk_mi_b = 10;
    let error = controller
        .check_preparation_space(&plan, false)
        .await
        .unwrap_err();
    assert!(error.disk_shortfall_bytes.is_some_and(|bytes| bytes > 0));
    assert_eq!(error.status, 507);
    assert_eq!(
        error.message,
        crate::nodes::disk_capacity::NATIVE_PREPARATION_SHARED_BUDGET
    );
    plan["resources"]["diskMiB"] = 4.into();
    let error = controller
        .check_preparation_space(&plan, false)
        .await
        .unwrap_err();
    assert_eq!(error.status, 409);

    plan["resources"]["diskMiB"] = 16.into();
    controller.budget.lock().await.limits.disk_mi_b = 16;
    controller
        .check_preparation_space(&plan, false)
        .await
        .unwrap();
}

#[tokio::test]
async fn a_start_beyond_the_node_budget_takes_no_archive_in_vain() {
    let (_fixture, controller) = fixture().await;
    let archives = controller.data.join("project-archives");
    private_dir(&archives).await.unwrap();
    let cached = archives.join("cached.zip");
    let file = std::fs::File::create(&cached).unwrap();
    file.set_len(100 * disk::MIB).unwrap();
    let run = crate::config::id();
    let project = controller.data.join("runs").join(&run).join("workspace");
    private_dir(&project).await.unwrap();
    std::fs::write(project.join("seed"), vec![1; 5 * disk::MIB as usize]).unwrap();
    let start = async |budget: u64| {
        let plan = json!({
            "runId": run,
            "projectRoot": project,
            "resources": { "diskMiB": 16 },
            "imports": [{ "source": project, "target": project }],
        });
        controller.budget.lock().await.limits.disk_mi_b = budget;
        controller.check_preparation_space(&plan, false).await
    };

    // The budget decides here, not the default reserve on the disk of the host.
    let policy = controller.state.join("storage-policy.json");
    let small_reserve = r#"{"reserveMiB":64,"reservePercent":1}"#;
    std::fs::write(&policy, small_reserve).unwrap();
    // Without the archive, the seed and its copy still exceed this limit.
    assert_eq!(start(8).await.unwrap_err().status, 507);
    // The archive, the seed and the reserve already exceed it by 98 MiB.
    for active in [false, true] {
        if active {
            disk::use_active_allowances(&controller.state)
                .await
                .unwrap();
        }
        let sample = controller.staging_sample(0).await.unwrap();
        assert_eq!(sample.available_bytes, 0);
        assert!((98 * disk::MIB..99 * disk::MIB).contains(&sample.overrun_bytes));
        assert_eq!(sample.lacks(disk::MIB), disk::MIB + sample.overrun_bytes);
        assert_eq!(sample.lacks(0), 0);
    }
    // So does what the disk itself lacks, here to keep a reserve of 16 TiB.
    std::fs::write(&policy, r#"{"reserveMiB":16777216}"#).unwrap();
    controller.budget.lock().await.limits.disk_mi_b = 1u64 << 30;
    let sample = controller.staging_sample(0).await.unwrap();
    assert_eq!(sample.available_bytes, 0);
    assert!(sample.lacks(disk::MIB) > 1024 * 1024 * disk::MIB);
    std::fs::write(&policy, small_reserve).unwrap();
    assert!(cached.exists());
    start(50).await.unwrap();
    assert!(!cached.exists());
}

#[tokio::test]
async fn physical_shortfall_reclaims_only_unpinned_bases() {
    let (_fixture, controller) = fixture().await;
    let state = &controller.state;
    let pool = workspace::data_root(state).join(super::super::bases::POOL_DIRECTORY);
    let evictable = "a".repeat(64);
    let pinned = "b".repeat(64);
    for key in [&evictable, &pinned] {
        let contents = pool.join(key);
        private_dir(&contents).await.unwrap();
        std::fs::write(contents.join("cached"), b"cached work").unwrap();
        let control = state.join("native-bases").join(key);
        private_dir(&control).await.unwrap();
        std::fs::write(control.join("pin"), b"").unwrap();
    }
    std::fs::hard_link(
        state.join("native-bases").join(&pinned).join("pin"),
        state.join("pinned-source"),
    )
    .unwrap();
    let run = crate::config::id();
    let project = controller.data.join("runs").join(&run).join("workspace");
    private_dir(&project).await.unwrap();
    std::fs::write(project.join("seed"), b"new work").unwrap();
    let mut plan = json!({
        "runId": run,
        "projectRoot": project,
        "resources": { "diskMiB": 128 },
        "imports": [{ "source": project, "target": project }],
        "storage": { "policy": { "reserveMiB": 16 * 1024 * 1024 } },
    });
    assert!(controller.disk_growth().await.unwrap() > disk::MIB);
    // A negotiated pool does not count a configured percentage reserve.
    disk::use_active_allowances(state).await.unwrap();
    controller
        .check_preparation_space(&plan, false)
        .await
        .unwrap();
    assert!(pool.join(&evictable).is_dir());
    // A prior reservation can already exceed all physical space. Include
    // this deficit even if the new preparation itself is only a few KiB.
    let directory = workspace::data_root(state);
    let (total, _) = storage::policy::physical_space(&directory).unwrap();
    let pending = disk::Preparation::reserve_on(
        state,
        &crate::config::id(),
        total + 5 * disk::MIB,
        &directory,
    )
    .await
    .unwrap();
    let error = controller
        .check_preparation_space(&plan, false)
        .await
        .unwrap_err();
    assert!(
        error
            .disk_shortfall_bytes
            .is_some_and(|bytes| bytes >= 6 * disk::MIB)
    );
    drop(pending);
    // A sparse source models logical bytes allocated by preparation without
    // filling the machine where this fixture runs.
    let mut exceed_free_space = async || {
        let (_, free) = storage::policy::physical_space(&directory).unwrap();
        let seed = free + 64 * disk::MIB;
        std::fs::OpenOptions::new()
            .write(true)
            .open(project.join("seed"))
            .unwrap()
            .set_len(seed)
            .unwrap();
        let limit = seed.div_ceil(disk::MIB) + 128;
        plan["resources"]["diskMiB"] = limit.into();
        // The logical budget must cover the source, the incoming copy and the
        // cached base.
        let budget = limit + seed.div_ceil(disk::MIB) + 1024;
        controller.budget.lock().await.limits.disk_mi_b = budget;
        assert!(controller.disk_growth().await.unwrap() > seed);
        controller.check_preparation_space(&plan, false).await
    };
    assert_eq!(exceed_free_space().await.unwrap_err().status, 507);
    assert!(pool.join(&evictable).is_dir(), "no base may go in vain");

    let cached = std::fs::File::create(pool.join(&evictable).join("cached")).unwrap();
    let bytes = 512 * 1024 * 1024;
    let result = unsafe { libc::fallocate(std::os::fd::AsRawFd::as_raw_fd(&cached), 0, 0, bytes) };
    assert_eq!(result, 0);
    drop(cached);
    // Other tests use the same disk, so only the choice of base is certain.
    let _ = exceed_free_space().await;
    assert!(!pool.join(evictable).exists());
    assert!(pool.join(pinned).is_dir());
}

#[tokio::test]
async fn budget_update_does_not_block_budget_reads_while_waiting_for_storage() {
    let (_fixture, controller) = fixture().await;
    let owner =
        crate::file_lock::exclusive(&controller.state.join("storage.lock"), "fixture owner")
            .unwrap();
    let mut value = json!(*controller.budget.lock().await);
    value["slots"] = 2.into();
    let updating = controller.clone();
    let pending =
        tokio::spawn(async move { route(updating, request("/node-budget", &value)).await });
    let waiting = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if crate::file_lock::exclusive(
                &controller.state.join("storage-foreground.lock"),
                "priority probe",
            )
            .is_err()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .is_ok();
    let readable = controller.budget.try_lock().is_ok();
    // Abort this direct route before releasing the fixture disk; no real
    // systemd budget operation is admitted by this concurrency test.
    pending.abort();
    let _ = pending.await;
    drop(owner);
    assert!(waiting);
    assert!(readable);
}

#[tokio::test]
async fn mixed_storage_policy_changes_still_wait_for_the_disk_gate() {
    use crate::storage::policy::{Configuration, Policy};

    let (_fixture, controller) = fixture().await;
    let first = Configuration {
        generation: 1,
        policy: Policy::default(),
    };
    controller
        .storage_policy
        .apply(&controller.state, first.clone())
        .await
        .unwrap();
    let owner = disk::lock(&controller.state).await.unwrap();
    let mixed = Configuration {
        generation: 2,
        policy: Policy {
            reserve_mi_b: 64,
            reserve_percent: 10,
        },
    };
    let updating = controller.clone();
    let pending =
        tokio::spawn(
            async move { route(updating, request("/storage-policy", &json!(mixed))).await },
        );
    let waiting = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if crate::file_lock::exclusive(
                &controller.state.join("storage-foreground.lock"),
                "priority probe",
            )
            .is_err()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .is_ok();
    let current = controller.storage_policy.current().await;
    // A queued general update must not retain Control's mutex and prevent
    // a later committed reserve reduction from reaching blocked writers.
    let relief = Configuration {
        generation: 3,
        policy: Policy {
            reserve_mi_b: 64,
            ..first.policy.clone()
        },
    };
    let applied = tokio::time::timeout(
        Duration::from_secs(2),
        route(
            controller.clone(),
            request("/storage-policy", &json!(relief)),
        ),
    )
    .await;
    drop(owner);
    let result = tokio::time::timeout(Duration::from_secs(2), pending).await;
    assert!(waiting);
    assert_eq!(current, Some(first));
    applied.unwrap().unwrap();
    result.unwrap().unwrap().unwrap();
    assert_eq!(controller.storage_policy.current().await, Some(relief));
}

pub(super) async fn fixture() -> (tempfile::TempDir, Controller) {
    let root = tempfile::tempdir().unwrap();
    let data = root.path().join("data");
    let state = root.path().join("state");
    private_dir(&data).await.unwrap();
    private_dir(&state).await.unwrap();
    atomic_write(
        &data.join("runner-secret"),
        b"synthetic-private-controller-token",
    )
    .await
    .unwrap();
    let controller = Controller {
        bootstrap: bootstrap::Registry::new("fixture-runtime".into(), Some(crate::config::id())),
        storage_policy: crate::storage::policy::Control::default(),
        data,
        state,
        active: Arc::default(),
        capacity: Arc::default(),
        mounted: Arc::default(),
        leases: Arc::default(),
        admission: Arc::default(),
        starting: Arc::default(),
        disk_retirements: watch::channel(0).0,
        archives_spent: Arc::default(),
        exclusive: Arc::default(),
        base_warmer: Arc::default(),
        mode: Arc::new(Mutex::new(mode::State::applied(mode::Request::default()))),
        budget: Arc::new(Mutex::new(Budget {
            slots: 1,
            limits: crate::nodes::Resources {
                cpu: 1,
                memory_mi_b: 1024,
                disk_mi_b: 1024,
            },
        })),
        log_changes: Arc::default(),
        log_lock: Arc::default(),
        telemetry: health::Telemetry::default(),
        stop: CancellationToken::new(),
        cleanup: crate::native::cleanup::Registry::default(),
        recovery: cleanup::RecoveryTickets::default(),
        environments: Arc::default(),
        identity: Arc::new(systemd::Identity {
            user: "synthetic-workload".into(),
            uid: 65534,
            gid: 65534,
        }),
    };
    (root, controller)
}

#[tokio::test]
async fn failed_job_with_legacy_disk_hint_needs_confirmed_capacity_pressure() {
    use crate::background_jobs::Outcome;
    let (_root, controller) = fixture().await;
    let attempt = crate::config::id();
    controller
        .capacity
        .lock()
        .await
        .register(&attempt, &crate::config::id(), 32 << 30);
    for disk_error in [None, Some(true), Some(false)] {
        let job = crate::config::id();
        let outcome = Outcome::Finished {
            receipt: super::super::disk_recovery::failed_receipt(),
            disk_error,
            disk_recovery: None,
        };
        assert!(
            controller
                .check_failed_job_capacity(&attempt, &job, &outcome)
                .await
                .is_none()
        );
        let mut capacity = controller.capacity.lock().await;
        assert!(capacity.job_probe(&attempt, &job).unwrap().1.initialized());
        assert!(!capacity.disk_recovery_pending(&attempt));
        assert!(capacity.disk_failure_job(&attempt, &job).is_none());
    }
}

#[tokio::test]
async fn concurrent_job_observers_share_a_retry_and_keep_the_first_capacity_decision() {
    use super::super::disk_recovery::{Pressure, failed_receipt};
    use crate::background_jobs::{DiskRecovery, Outcome};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (_root, controller) = fixture().await;
    controller
        .capacity
        .lock()
        .await
        .register("attempt", "run", 32 << 30);
    let mut receipt = failed_receipt();
    receipt.log_tail.clear();
    let outcome = Outcome::Finished {
        receipt,
        disk_error: Some(false),
        disk_recovery: None,
    };
    for (job, pressure, full) in [
        (
            "room",
            Pressure::Available {
                quota_reached: false,
            },
            false,
        ),
        (
            "full",
            Pressure::Available {
                quota_reached: true,
            },
            true,
        ),
        ("pool", Pressure::PoolFull, true),
    ] {
        let probes = AtomicUsize::new(0);
        let measure = |_| async {
            match probes.fetch_add(1, Ordering::SeqCst) {
                0 => None,
                1 => Some(super::super::disk_recovery::Observation {
                    pressure,
                    quota_bytes: Some(32 << 30),
                    sampled_at: std::time::Instant::now(),
                }),
                _ => panic!("a settled job was probed again"),
            }
        };
        let check = || controller.check_job_with("attempt", job, &outcome, measure);
        let (first, second) = tokio::join!(check(), check());
        for result in [first, second, check().await] {
            if full {
                assert!(matches!(
                    result,
                    Some(Outcome::Finished {
                        disk_recovery: Some(DiskRecovery::Pending),
                        ..
                    })
                ));
            } else {
                assert!(result.is_none());
            }
        }
        assert_eq!(probes.load(Ordering::SeqCst), 2);
    }
}

#[tokio::test]
async fn reaped_disk_failure_remains_available_when_the_guest_does_not_answer() {
    use crate::background_jobs::{
        DiskRecovery, Outcome,
        controller::Control,
        protocol::{Event, NATIVE_DISK_RECEIPTS_PATH, Request as Operation},
    };

    let (_root, controller) = fixture().await;
    let attempt = crate::config::id();
    let run = crate::config::id();
    let job = crate::config::id();
    controller
        .environments
        .lock()
        .await
        .insert(attempt.clone(), Control::for_plan(json!({})));
    controller
        .capacity
        .lock()
        .await
        .register(&attempt, &run, 32 << 30);
    let receipt = super::super::disk_recovery::failed_receipt();
    controller
        .capacity
        .lock()
        .await
        .record_disk_failure(&attempt, Some((&job, &receipt)), None);

    let status = async |path: &str| {
        let response = tokio::time::timeout(
            Duration::from_secs(1),
            handler(
                State(controller.clone()),
                Request::builder()
                    .method("POST")
                    .uri(format!("/runs/{attempt}/{path}"))
                    .header("authorization", "Bearer synthetic-private-controller-token")
                    .body(Body::from(
                        serde_json::to_vec(&Operation::JobStatus {
                            request_id: "status".into(),
                            job_id: job.clone(),
                        })
                        .unwrap(),
                    ))
                    .unwrap(),
            ),
        )
        .await
        .expect("a cached completion must not need the frozen guest")
        .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), 32_768)
            .await
            .unwrap();
        serde_json::from_slice::<Event>(&bytes).unwrap()
    };

    assert!(matches!(
        status("environment").await,
        Event::JobStatus {
            outcome: Outcome::Finished {
                disk_recovery: Some(DiskRecovery::Pending),
                receipt: exit,
                ..
            },
            ..
        } if exit.exit_code == receipt.exit_code
    ));
    controller.environments.lock().await.remove(&attempt);

    {
        use super::super::disk_recovery::{Observation, Pressure};
        controller.capacity.lock().await.observe_disk_recovery(
            &attempt,
            Observation {
                pressure: Pressure::PoolFull,
                quota_bytes: None,
                sampled_at: std::time::Instant::now(),
            },
        );
    }
    controller.capacity.lock().await.retire_attempt(&attempt);
    assert!(matches!(
        status(NATIVE_DISK_RECEIPTS_PATH).await,
        Event::JobStatus {
            outcome: Outcome::Finished {
                disk_recovery: Some(DiskRecovery::PoolFull),
                ..
            },
            ..
        }
    ));
}

#[tokio::test]
async fn foreground_recovery_activity_survives_the_provider_and_reports_the_result() {
    use super::super::disk_recovery::{Observation, Pressure};
    use crate::background_jobs::{
        DiskRecovery,
        protocol::{Event, Request as Operation},
    };

    let (_root, controller) = fixture().await;
    let attempt = crate::config::id();
    controller
        .capacity
        .lock()
        .await
        .register(&attempt, &crate::config::id(), 32 << 30);
    controller
        .capacity
        .lock()
        .await
        .record_disk_failure(&attempt, None, None);

    let activity = async || {
        let response = handler(
            State(controller.clone()),
            Request::builder()
                .method("POST")
                .uri(format!("/runs/{attempt}/environment"))
                .header("authorization", "Bearer synthetic-private-controller-token")
                .body(Body::from(
                    serde_json::to_vec(&Operation::Activity {
                        request_id: "activity".into(),
                    })
                    .unwrap(),
                ))
                .unwrap(),
        )
        .await?;
        let bytes = axum::body::to_bytes(response.into_body(), 32_768)
            .await
            .unwrap();
        Ok::<_, Error>(serde_json::from_slice::<Event>(&bytes).unwrap())
    };

    assert!(matches!(
        activity().await.unwrap(),
        Event::Activity { disk: Some(disk), .. } if disk.pending
    ));
    controller.capacity.lock().await.observe_disk_recovery(
        &attempt,
        Observation {
            pressure: Pressure::PoolFull,
            quota_bytes: None,
            sampled_at: std::time::Instant::now(),
        },
    );
    controller.capacity.lock().await.retire_attempt(&attempt);
    assert!(matches!(
        activity().await.unwrap(),
        Event::Activity { disk: Some(disk), .. }
            if !disk.pending && disk.results[0].recovery == DiskRecovery::PoolFull
    ));
}

#[tokio::test]
async fn recovered_wake_can_wait_through_a_generic_storage_pause() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (_fixture, controller) = fixture().await;
    let attempt = crate::config::id();
    let clock = crate::nodes::disk_capacity::PoolStamp::capture().unwrap();
    let mut cutoff = clock.boot_ms + 5_000;
    controller
        .leases
        .lock()
        .await
        .insert(attempt.clone(), cutoff);
    let paused = AtomicBool::new(true);
    let stop = CancellationToken::new();
    let waiting = controller.wait_for_recovered_quota(
        &attempt,
        &clock.boot_id,
        &mut cutoff,
        false,
        || paused.load(Ordering::Acquire),
        &stop,
    );
    let (result, ()) = tokio::join!(waiting, async {
        tokio::time::sleep(Duration::from_millis(20)).await;
        paused.store(false, Ordering::Release);
    });
    assert_eq!(
        result.unwrap().map(|gate| gate.deadline),
        Some(clock.boot_ms + 5_000)
    );
}

#[tokio::test]
async fn retained_resume_requires_quota_readback_before_guest_dispatch() {
    use crate::background_jobs::{
        channel::Channel,
        controller::Control,
        protocol::{
            Event, RESUME_DEADLINE_ELAPSED, RESUME_PAUSED_BY_STORAGE, Request as Operation,
        },
    };
    use crate::microvm::wire;
    use tokio::io::AsyncReadExt;

    let (_root, controller) = fixture().await;
    let attempt = crate::config::id();
    let run = crate::config::id();
    let turn = crate::config::id();
    let (host, mut guest) = tokio::net::UnixStream::pair().unwrap();
    let (channel, _events) = Channel::attach(host);
    let control = Control::for_plan(json!({ "id": attempt, "runId": run }));
    control.attach(channel, "generation".into()).await.unwrap();
    controller
        .environments
        .lock()
        .await
        .insert(attempt.clone(), control);
    controller
        .capacity
        .lock()
        .await
        .register(&attempt, &run, 32 << 30);
    controller
        .leases
        .lock()
        .await
        .insert(attempt.clone(), crate::nodes::boot_ms() + 10_000);
    let boot = crate::nodes::disk_capacity::PoolStamp::capture()
        .unwrap()
        .boot_id;
    let request = |sampled_boot: &str, turn: &str, quota_required| {
        Request::builder()
            .method("POST")
            .uri(format!("/runs/{attempt}/environment"))
            .header("authorization", "Bearer synthetic-private-controller-token")
            .body(Body::from(
                serde_json::to_vec(&Operation::ResumeTurn {
                    request_id: turn.to_owned(),
                    turn_id: turn.to_owned(),
                    plan: json!({
                        "id": attempt, "runId": run, "resumeBootId": sampled_boot,
                        "resumeBeforeBootMs": crate::nodes::boot_ms() + 10_000,
                        "nativeResumeQuotaRequired": quota_required,
                    }),
                })
                .unwrap(),
            ))
            .unwrap()
    };
    let readiness_turn = crate::config::id();
    let mut readiness = request(&boot, &readiness_turn, true);
    *readiness.uri_mut() = format!(
        "/runs/{attempt}/{}",
        crate::background_jobs::protocol::NATIVE_RESUME_READINESS_PATH
    )
    .parse()
    .unwrap();
    let error = route(controller.clone(), readiness).await.unwrap_err();
    assert_eq!(error.code.as_deref(), Some(RESUME_PAUSED_BY_STORAGE));
    assert!(
        crate::background_jobs::controller::native_recovery_refusal(
            &controller.file(
                &attempt,
                crate::background_jobs::controller::NATIVE_RECOVERY_REFUSAL_FILE,
            ),
            &attempt,
            &readiness_turn,
        )
        .await
        .unwrap()
        .is_none()
    );
    let mut refused = Vec::new();
    for (sampled_boot, expected) in [
        (boot.clone(), RESUME_PAUSED_BY_STORAGE),
        (crate::config::id(), RESUME_DEADLINE_ELAPSED),
    ] {
        let refused_turn = crate::config::id();
        let error = tokio::time::timeout(
            Duration::from_secs(2),
            route(
                controller.clone(),
                request(&sampled_boot, &refused_turn, true),
            ),
        )
        .await
        .expect("pre-dispatch refusal must not wait for the guest")
        .unwrap_err();
        assert_eq!(error.code.as_deref(), Some(expected));
        assert!(
            crate::background_jobs::controller::native_recovery_refusal(
                &controller.file(
                    &attempt,
                    crate::background_jobs::controller::NATIVE_RECOVERY_REFUSAL_FILE
                ),
                &attempt,
                &refused_turn,
            )
            .await
            .unwrap()
            .is_some()
        );
        refused.push(refused_turn);
    }
    // A later poll must leave the old wire ID sealed even if its payload
    // would now pass quota checks.
    for refused_turn in refused {
        let error = route(controller.clone(), request(&boot, &refused_turn, false))
            .await
            .unwrap_err();
        assert_eq!(error.message, "This native dispatch was already decided.");
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(100), guest.read_u8())
            .await
            .is_err()
    );
    let (result, ()) = tokio::time::timeout(Duration::from_secs(2), async {
        tokio::join!(
            route(controller.clone(), request(&boot, &turn, false)),
            async {
                let mut peer = tokio::io::BufReader::new(guest);
                let frame = wire::read(&mut peer).await.unwrap().unwrap();
                assert_eq!(frame["plan"]["nativeResumeQuotaRequired"], false);
                wire::write(
                    &mut peer,
                    &Event::TurnRefused {
                        request_id: turn.clone(),
                        turn_id: turn.clone(),
                        message: "The cutoff elapsed inside the environment.".into(),
                    },
                )
                .await
                .unwrap();
            }
        )
    })
    .await
    .unwrap();
    let response = result.unwrap();
    assert!(response.status().is_success());
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    assert!(matches!(
        serde_json::from_slice::<Event>(&body).unwrap(),
        Event::Refused { .. }
    ));
    assert!(
        crate::background_jobs::controller::native_recovery_refusal(
            &controller.file(
                &attempt,
                crate::background_jobs::controller::NATIVE_RECOVERY_REFUSAL_FILE
            ),
            &attempt,
            &turn,
        )
        .await
        .unwrap()
        .is_some()
    );
}

#[tokio::test]
async fn submitted_unit_exit_before_dispatch_preserves_only_the_unsent_turn_receipt() {
    use crate::background_jobs::{
        channel::Channel,
        controller::{Control, NATIVE_RECOVERY_REFUSAL_FILE, native_recovery_refusal},
    };

    let (_root, controller) = fixture().await;
    for started in [false, true] {
        let attempt = crate::config::id();
        let turn = crate::config::id();
        let plan = json!({ "turnId": turn });
        let control = Control::for_plan(plan.clone());
        let (host, _guest) = tokio::net::UnixStream::pair().unwrap();
        let (channel, _events) = Channel::attach(host);
        if started {
            control.attach(channel, "generation".into()).await.unwrap();
            control.begin(&turn, 0).await.unwrap();
        }
        controller
            .environments
            .lock()
            .await
            .insert(attempt.clone(), control);
        controller.retire_environment(&attempt, &plan, None).await;
        // Outer cleanup runs after the unit exit path and cannot change its evidence.
        controller.retire_environment(&attempt, &plan, None).await;
        let path = controller.file(&attempt, NATIVE_RECOVERY_REFUSAL_FILE);
        assert_eq!(
            native_recovery_refusal(&path, &attempt, &turn)
                .await
                .unwrap()
                .is_some(),
            !started
        );
        assert!(
            native_recovery_refusal(&path, &attempt, &crate::config::id())
                .await
                .unwrap()
                .is_none()
        );
    }
}

#[tokio::test]
async fn recovered_admission_refusal_survives_removal_of_the_live_controller() {
    use crate::background_jobs::controller::{
        NATIVE_RECOVERY_REFUSAL_FILE, record_native_recovery_refusal,
    };
    use crate::background_jobs::protocol::NATIVE_RECOVERY_ADMISSION_REFUSED;

    let (_root, controller) = fixture().await;
    let (attempt, turn, other_turn) = (
        crate::config::id(),
        crate::config::id(),
        crate::config::id(),
    );
    let message = "The retained native workspace still has insufficient project quota.";
    record_native_recovery_refusal(
        &controller.file(&attempt, NATIVE_RECOVERY_REFUSAL_FILE),
        &attempt,
        &turn,
        message,
        false,
    )
    .await
    .unwrap();
    let request = |turn: &str, operation: &str| {
        Request::builder()
            .method("GET")
            .uri(format!("/runs/{attempt}/turn/{turn}/{operation}"))
            .header("authorization", "Bearer synthetic-private-controller-token")
            .body(Body::empty())
            .unwrap()
    };

    let response = route(
        controller.clone(),
        request(&turn, "native-recovery-refusal"),
    )
    .await
    .unwrap();
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let receipt: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        receipt,
        json!({ "attemptId": attempt, "turnId": turn, "message": message })
    );
    let error = route(
        controller.clone(),
        request(&other_turn, "native-recovery-refusal"),
    )
    .await
    .unwrap_err();
    assert_eq!(error.status, 404);
    let error = route(controller, request(&turn, "start"))
        .await
        .unwrap_err();
    assert_eq!(
        error.code.as_deref(),
        Some(NATIVE_RECOVERY_ADMISSION_REFUSED)
    );
}

#[tokio::test]
async fn capacity_advice_stays_out_of_partial_lines_and_sealed_turns() {
    use crate::background_jobs::{channel::Channel, controller::Control};

    let (_root, controller) = fixture().await;
    let attempt = crate::config::id();
    let turn = crate::config::id();
    let log_file = controller.file(&attempt, "log");
    atomic_write(&log_file, b"").await.unwrap();
    let (host, _guest) = tokio::net::UnixStream::pair().unwrap();
    let (channel, _events) = Channel::attach(host);
    let control = Control::for_plan(json!({}));
    control.attach(channel, "generation".into()).await.unwrap();
    control.begin(&turn, 0).await.unwrap();
    controller
        .environments
        .lock()
        .await
        .insert(attempt.clone(), control.clone());
    let advice = LogPurpose::CapacityNotice;
    let notice = b"{\"type\":\"runtime.disk_notice\"}\n";

    controller
        .append(&attempt, false, b"{\"type\"", LogPurpose::Execution)
        .await
        .unwrap();
    let partial = tokio::fs::metadata(&log_file).await.unwrap().len();
    controller
        .append(&attempt, false, notice, advice)
        .await
        .unwrap();
    assert_eq!(tokio::fs::metadata(&log_file).await.unwrap().len(), partial);

    controller
        .append(
            &attempt,
            false,
            b":\"item.completed\"}\n",
            LogPurpose::Execution,
        )
        .await
        .unwrap();
    let before = tokio::fs::metadata(&log_file).await.unwrap().len();
    controller
        .append(&attempt, false, notice, advice)
        .await
        .unwrap();
    let end = tokio::fs::metadata(&log_file).await.unwrap().len();
    assert!(end > before);
    control.finished(&attempt, &turn, 0, end).await.unwrap();
    controller
        .append(&attempt, false, notice, advice)
        .await
        .unwrap();
    assert_eq!(tokio::fs::metadata(&log_file).await.unwrap().len(), end);
}

#[tokio::test]
async fn bootstrap_phase_is_visible_while_real_admission_waits() {
    let (_root, controller) = fixture().await;
    let id = crate::config::id();
    let admission = controller.admission.lock().await;
    let (starting, attempt) = (controller.clone(), id.clone());
    let start = tokio::spawn(async move { starting.start(&attempt).await });
    tokio::task::yield_now().await;

    let response = tokio::time::timeout(
        Duration::from_secs(1),
        handler(
            State(controller.clone()),
            Request::builder()
                .uri(format!("/runs/{id}/bootstrap"))
                .header("authorization", "Bearer synthetic-private-controller-token")
                .body(Body::empty())
                .unwrap(),
        ),
    )
    .await
    .expect("bootstrap observation cannot wait for admission")
    .unwrap();
    let status = response.status();
    let body = axum::body::to_bytes(response.into_body(), 32_768)
        .await
        .unwrap();
    let health = tokio::time::timeout(Duration::from_secs(1), controller.health())
        .await
        .expect("observation cannot make health wait for admission");
    start.abort();
    let _ = start.await;
    drop(admission);

    assert_eq!(status, 200, "missing bootstrap observation: {body:?}");
    let report: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(report["bootstrap"]["attemptId"], id);
    assert_eq!(report["bootstrap"]["status"], "preparing");
    assert_eq!(report["bootstrap"]["phase"], "admission_wait");
    assert_eq!(health["activeRuns"], 0);
}

#[tokio::test]
async fn bootstrap_lookup_requires_authentication_and_reports_retention_loss() {
    let (_root, controller) = fixture().await;
    let id = crate::config::id();
    let observation = controller.bootstrap.begin(&id);
    observation.context(&crate::config::id(), Some("fixture-runtime"));
    observation.submitted();
    let unauthorized = route(
        controller.clone(),
        Request::builder()
            .uri(format!("/runs/{id}/bootstrap"))
            .body(Body::empty())
            .unwrap(),
    )
    .await
    .unwrap_err();
    assert_eq!(unauthorized.status, 401);
    let unknown = route(
        controller.clone(),
        Request::builder()
            .uri(format!("/runs/{}/bootstrap", crate::config::id()))
            .header("authorization", "Bearer synthetic-private-controller-token")
            .body(Body::empty())
            .unwrap(),
    )
    .await
    .unwrap_err();
    assert_eq!(unknown.status, 404);
    assert!(controller.bootstrap.get(&id).is_some());
}

#[tokio::test]
async fn actual_home_reconciliation_exposes_its_held_phase_without_blocking_controls() {
    let module = module_path!().split_once("::").unwrap().1;
    let mut child = tokio::process::Command::new(std::env::current_exe().unwrap());
    child
        .args([
            "--exact",
            &format!("{module}::held_home_reconciliation_child"),
            "--ignored",
        ])
        .kill_on_drop(true);
    let output = tokio::time::timeout(Duration::from_secs(15), child.output())
        .await
        .expect("isolated blocked-I/O regression must finish")
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed; 0 failed;"));
}

#[tokio::test]
#[ignore = "isolated FIFO regression, executed by its parent"]
async fn held_home_reconciliation_child() {
    use std::io::Write;
    use std::os::unix::fs::MetadataExt;

    let (root, controller) = fixture().await;
    let data = root.path().join("durable");
    let source = root.path().join("staging");
    private_dir(&data).await.unwrap();
    private_dir(&source).await.unwrap();
    let metadata = std::fs::metadata(&data).unwrap();
    let identity = super::super::identity::Identity {
        user: "fixture".into(),
        root_uid: metadata.uid().saturating_add(131072),
        root_gid: metadata.gid().saturating_add(131072),
        subuid: 100000,
        subgid: 200000,
        host_engine: Some((metadata.uid(), metadata.gid())),
    };
    std::fs::write(
        data.join(".cairn-identity.json"),
        serde_json::to_vec(&identity).unwrap(),
    )
    .unwrap();
    let path = data.join(".cairn-identity.transition.json");
    let fifo = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).unwrap();
    assert_eq!(unsafe { libc::mkfifo(fifo.as_ptr(), 0o600) }, 0);
    let transition = serde_json::to_vec(&json!({
        "previous": &identity,
        "target": &identity,
    }))
    .unwrap();
    let (opened, opening) = std::sync::mpsc::channel();
    let (release, blocked) = std::sync::mpsc::channel();
    let writer = std::thread::spawn(move || {
        let mut file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        opened.send(()).unwrap();
        blocked.recv_timeout(Duration::from_secs(5)).unwrap();
        file.write_all(&transition).unwrap();
    });
    let id = crate::config::id();
    let scope = controller.bootstrap.begin(&id);
    let trace = scope.trace();
    let preparing = tokio::spawn(async move {
        super::super::home::prepare_for_identity(&source, &data, &identity, &trace).await
    });
    let arrived = tokio::task::spawn_blocking(move || opening.recv_timeout(Duration::from_secs(3)))
        .await
        .unwrap();
    let response = tokio::time::timeout(Duration::from_secs(1), controller.health()).await;
    let phase = controller.bootstrap.get(&id).unwrap();
    let lease = tokio::time::timeout(
        Duration::from_secs(1),
        handler(
            State(controller.clone()),
            request(
                &format!("/runs/{id}/lease"),
                &json!({ "remainingMs": 60_000 }),
            ),
        ),
    )
    .await;
    release.send(()).unwrap();
    writer.join().unwrap();
    preparing.await.unwrap().unwrap();
    arrived.expect("the real reconciler must reach the held metadata read");
    response.expect("health must remain responsive during actual reconciliation");
    lease
        .expect("lease renewal must remain responsive")
        .unwrap();
    assert!(controller.leased(&id).await);
    let phase = serde_json::to_value(phase).unwrap();
    assert_eq!(phase["phase"], "identity_reconcile");
    assert_eq!(phase["status"], "preparing");
    assert_eq!(controller.health().await["activeRuns"], 0);
    drop(scope);
}

async fn busy_disk_fixture(controller: &Controller) -> (String, String, Value) {
    let run = crate::config::id();
    let id = crate::config::id();
    let root = workspace::directory(&controller.state, &run).unwrap();
    private_dir(&root).await.unwrap();
    // Stop before any privileged mount after ownership becomes available.
    // This permanent missing-directory conflict must never be retried.
    atomic_write(&root.join("initialized"), b"1").await.unwrap();
    atomic_write(&root.join("block-initialized"), b"1")
        .await
        .unwrap();
    atomic_write(&controller.file(&id, "log"), b"")
        .await
        .unwrap();
    let plan = json!({
        "runId": run,
        "resources": { "diskMiB": 128 },
    });
    controller
        .leases
        .lock()
        .await
        .insert(id.clone(), crate::nodes::boot_ms() + 60_000);
    (run, id, plan)
}

async fn stage_native_start(controller: &Controller, run: &str, id: &str) {
    let stage = controller.data.join("runs").join(run);
    let workspace = stage.join("workspace");
    let home = stage.join("home");
    let plans = controller.data.join("runner-plans");
    for directory in [&workspace, &home, &plans] {
        private_dir(directory).await.unwrap();
    }
    let plan = json!({
        "id": id, "runId": run, "backend": "native", "nodeLeaseRequired": true,
        "cwd": workspace, "projectRoot": workspace, "sandbox": "workspace-write",
        "args": [], "prompt": "fixture", "expires": null,
        "resources": { "cpu": 1, "memoryMiB": 128, "diskMiB": 128 },
        "imports": [
            { "source": workspace, "target": workspace },
            { "source": home, "target": "/home/node" },
        ],
    });
    atomic_write(
        &plans.join(format!("{id}.json")),
        &serde_json::to_vec(&plan).unwrap(),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn startup_waits_when_the_previous_attempt_still_owns_the_workspace() {
    assert_workspace_owner_refusal(false).await;
}

#[tokio::test]
async fn recovered_start_has_the_same_durable_workspace_owner_refusal() {
    assert_workspace_owner_refusal(true).await;
}

async fn assert_workspace_owner_refusal(recovered: bool) {
    let (_fixture, controller) = fixture().await;
    let (run, id, _) = busy_disk_fixture(&controller).await;
    tokio::fs::remove_file(controller.file(&id, "log"))
        .await
        .unwrap();
    stage_native_start(&controller, &run, &id).await;
    let turn = recovered.then(crate::config::id);
    if let Some(turn) = turn.as_ref() {
        let clock = crate::nodes::disk_capacity::PoolStamp::capture().unwrap();
        let mut plan = controller.plan(&id).await.unwrap();
        plan["turnId"] = json!(turn);
        plan["nativeRecoveryBeforeBootMs"] = json!(clock.boot_ms + 30_000);
        plan["nativeRecoveryBootId"] = json!(clock.boot_id);
        let path = controller
            .data
            .join("runner-plans")
            .join(format!("{id}.json"));
        atomic_write(&path, &serde_json::to_vec(&plan).unwrap())
            .await
            .unwrap();
    }

    let owner = workspace::execution_ownership(&controller.state, &run)
        .await
        .unwrap();
    let error = route(
        controller.clone(),
        request(&format!("/runs/{id}"), &Value::Null),
    )
    .await
    .unwrap_err();
    assert!(
        crate::nodes::disk_capacity::native_preparation_refused(
            error.status,
            Some(&error.message),
            error.code.as_deref(),
        ),
        "workspace ownership must lead to a capacity wait: {error:?}"
    );
    assert!(!controller.active.lock().await.contains_key(&id));
    assert!(
        controller.was_never_registered(&id),
        "Stop still needs to prove the turn was never admitted"
    );
    let wait = request(&format!("/runs/{id}/wait"), &Value::Null);
    let stop_path = turn.map_or_else(
        || format!("/runs/{id}"),
        |turn| format!("/runs/{id}?turn={turn}"),
    );
    let mut stop = request(&stop_path, &Value::Null);
    *stop.method_mut() = axum::http::Method::DELETE;
    for request in [wait, stop] {
        let response = route(controller.clone(), request).await.unwrap();
        let body = tokio::time::timeout(
            Duration::from_secs(2),
            axum::body::to_bytes(response.into_body(), 4096),
        )
        .await
        .unwrap()
        .unwrap();
        let receipt: Value = serde_json::from_slice(&body).unwrap();
        assert!(crate::runner::start_refusal(&receipt, &id).is_some());
    }
    let duplicate = controller.start(&id).await.unwrap_err();
    assert_eq!(duplicate.status, 409);

    drop(owner);
    assert!(
        workspace::execution_ownership(&controller.state, &run)
            .await
            .is_ok()
    );
    erase_native_attempts(&controller, &run).await.unwrap();
    assert!(controller.native_start_refusal(&id).await.is_none());
}

#[tokio::test]
async fn activation_fences_retirement_until_the_attempt_is_registered() {
    let (_fixture, controller) = fixture().await;
    let (run, id, _) = busy_disk_fixture(&controller).await;
    stage_native_start(&controller, &run, &id).await;
    let capacity = controller.capacity.lock().await;
    let mut starting = {
        let controller = controller.clone();
        let id = id.clone();
        tokio::spawn(async move { controller.start(&id).await })
    };
    tokio::time::timeout(Duration::from_secs(5), async {
        tokio::select! {
            result = &mut starting => panic!("Start exited before activation: {result:?}"),
            () = async {
                while !controller.active.lock().await.contains_key(&id) {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            } => {},
        }
    })
    .await
    .unwrap();

    let gate = crate::file_lock::exclusive(
        &controller.state.join("storage.lock"),
        "activation owns storage",
    );
    assert!(gate.err().unwrap().is_conflict());
    starting.abort();
    assert!(starting.await.unwrap_err().is_cancelled());
    drop(capacity);
}

#[tokio::test]
async fn start_path_observes_deadline_and_cancellation_before_storage_admission() {
    let (_fixture, controller) = fixture().await;
    let (run, id, _) = busy_disk_fixture(&controller).await;
    let stage = controller.data.join("runs").join(&run);
    for directory in [
        stage.join("workspace"),
        stage.join("home"),
        controller.data.join("runner-plans"),
    ] {
        private_dir(&directory).await.unwrap();
    }
    let mut plan = json!({
        "id": id,
        "runId": run,
        "backend": "native",
        "nodeLeaseRequired": true,
        "cwd": stage.join("workspace"),
        "projectRoot": stage.join("workspace"),
        "sandbox": "workspace-write",
        "args": [],
        "prompt": "fixture",
        "resources": { "cpu": 1, "memoryMiB": 128, "diskMiB": 128 },
        "imports": [
            { "source": stage.join("workspace"), "target": stage.join("workspace") },
            { "source": stage.join("home"), "target": "/home/node" }
        ],
    });
    let now = Arc::new(std::sync::atomic::AtomicI64::new(crate::config::now()));
    let expires = now.load(std::sync::atomic::Ordering::SeqCst) + 1000;
    plan["expires"] = expires.into();
    atomic_write(
        &controller
            .data
            .join("runner-plans")
            .join(format!("{id}.json")),
        plan.to_string().as_bytes(),
    )
    .await
    .unwrap();
    // Hold storage without foreground intent, so a foreground lock proves
    // start has validated the plan and reached its disk admission wait.
    let held = crate::file_lock::exclusive(&controller.state.join("storage.lock"), "fixture owner")
        .unwrap();
    controller
        .leases
        .lock()
        .await
        .insert(id.clone(), crate::nodes::boot_ms() + 10_000);
    let error = tokio::time::timeout(Duration::from_secs(5), async {
        let starting = crate::config::TEST_NOW.scope(now.clone(), controller.start(&id));
        tokio::pin!(starting);
        tokio::select! {
            result = &mut starting => result,
            () = async {
                while crate::file_lock::exclusive(
                    &controller.state.join("storage-foreground.lock"),
                    "fixture admission probe",
                )
                .is_ok()
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            } => {
                // Fixture fsyncs cannot consume the execution deadline.
                // Advance only start's wall clock once it waits on disk.
                now.store(expires, std::sync::atomic::Ordering::SeqCst);
                starting.await
            }
        }
    })
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(error.status, 408, "{}", error.message);
    let saved: Value = serde_json::from_slice(
        &tokio::fs::read(controller.file(&id, "stop-reason.json"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(saved["reason"], "time_limit");
    assert!(controller.active.lock().await.is_empty());

    let id = crate::config::id();
    plan["id"] = id.clone().into();
    plan["expires"] = Value::Null;
    atomic_write(
        &controller
            .data
            .join("runner-plans")
            .join(format!("{id}.json")),
        plan.to_string().as_bytes(),
    )
    .await
    .unwrap();
    controller
        .leases
        .lock()
        .await
        .insert(id.clone(), crate::nodes::boot_ms() + 10_000);
    let starting = tokio::spawn({
        let controller = controller.clone();
        let id = id.clone();
        async move { controller.start(&id).await }
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while controller.admission.try_lock().is_ok() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    // DELETE publishes this marker before it waits for admission/fencing.
    atomic_write(&controller.file(&id, "stopped"), b"1")
        .await
        .unwrap();
    let error = tokio::time::timeout(Duration::from_secs(2), starting)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(error.is_conflict());
    assert!(controller.admission.try_lock().is_ok());
    assert!(controller.active.lock().await.is_empty());
    drop(held);
}

#[tokio::test]
async fn stop_seals_a_control_registered_while_its_marker_is_written() {
    use crate::background_jobs::controller::{
        Control, NATIVE_RECOVERY_REFUSAL_FILE, native_recovery_refusal,
    };

    let (_fixture, controller) = fixture().await;
    let (run, attempt, turn) = (
        crate::config::id(),
        crate::config::id(),
        crate::config::id(),
    );
    let guard = controller
        .state
        .join("roots")
        .join(&attempt)
        .with_extension("e")
        .join("startup");
    tokio::fs::create_dir_all(guard.parent().unwrap())
        .await
        .unwrap();
    tokio::fs::write(&guard, []).await.unwrap();
    let admission = controller.admission.lock().await;
    let mut active = controller.active.lock().await;
    let stopping = tokio::spawn({
        let controller = controller.clone();
        let (attempt, turn) = (attempt.clone(), turn.clone());
        async move {
            controller
                .stop_attempt_turn(&attempt, Some(&turn), None)
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(3), async {
        while !controller.native_stop_pending(&attempt) {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(
        !guard.exists(),
        "Stop must revoke startup before waiting on admission"
    );
    controller
        .environments
        .lock()
        .await
        .insert(attempt.clone(), Control::default());
    active.insert(
        attempt.clone(),
        Attempt {
            run,
            expires: None,
            stop: CancellationToken::new(),
            started: false,
            protection: None,
            suspension: Arc::new(super::super::suspension::Suspension::new(
                &controller.state,
                &attempt,
            )),
            live_access: Arc::default(),
        },
    );
    drop(active);
    let path = controller.file(&attempt, NATIVE_RECOVERY_REFUSAL_FILE);
    let proof = tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if let Some(proof) = native_recovery_refusal(&path, &attempt, &turn)
                .await
                .unwrap()
            {
                break proof;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(!proof.capacity);
    // Keep global admission held so the test never calls the systemd backend.
    stopping.abort();
    assert!(stopping.await.unwrap_err().is_cancelled());
    drop(admission);
}

#[tokio::test]
async fn native_disk_admission_waits_without_holding_the_global_storage_lock() {
    let (_fixture, controller) = fixture().await;
    let (run, id, plan) = busy_disk_fixture(&controller).await;
    let held = storage::environment::ownership(&controller.state, &run, "fixture owner")
        .await
        .unwrap();
    let waiting = tokio::spawn({
        let controller = controller.clone();
        let id = id.clone();
        async move {
            controller
                .mount_after_release(
                    &id,
                    &plan,
                    &CancellationToken::new(),
                    Duration::from_secs(5),
                )
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if tokio::fs::metadata(controller.file(&id, "log"))
                .await
                .unwrap()
                .len()
                > 0
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(!waiting.is_finished());
    // Shutdown of the previous writer must be able to take this lock.
    let global = tokio::time::timeout(Duration::from_secs(1), disk::lock(&controller.state))
        .await
        .unwrap()
        .unwrap();
    drop(global);
    drop(held);
    let error = tokio::time::timeout(Duration::from_secs(2), waiting)
        .await
        .unwrap()
        .unwrap()
        .err()
        .unwrap();
    assert_eq!(error.status, 409);
    assert!(
        error
            .message
            .starts_with("Native directory metadata is missing")
    );
    assert!(!controller.file(&id, "exit").exists());
    assert!(
        storage::environment::ownership(&controller.state, &run, "probe")
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn native_disk_admission_retries_physical_contention_during_bootstrap() {
    let (_fixture, controller) = fixture().await;
    let (run, id, plan) = busy_disk_fixture(&controller).await;
    let root = workspace::directory(&controller.state, &run).unwrap();
    tokio::fs::remove_file(root.join("block-initialized"))
        .await
        .unwrap();
    let lease = storage::environment::ownership(&controller.state, &run, "fixture")
        .await
        .unwrap();
    let held =
        crate::file_lock::exclusive(&lease.directory.join("lock"), "physical owner").unwrap();
    drop(lease);
    let waiting = tokio::spawn({
        let controller = controller.clone();
        let id = id.clone();
        async move {
            controller
                .mount_after_release(
                    &id,
                    &plan,
                    &CancellationToken::new(),
                    Duration::from_secs(5),
                )
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if tokio::fs::metadata(controller.file(&id, "log"))
                .await
                .unwrap()
                .len()
                > 0
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    assert!(!waiting.is_finished());
    let global = tokio::time::timeout(Duration::from_secs(1), disk::lock(&controller.state))
        .await
        .unwrap()
        .unwrap();
    drop(global);
    drop(held);
    // The intentionally absent storage credentials reject before privileged
    // image preparation, proving that bootstrap retried after lock release.
    let error = tokio::time::timeout(Duration::from_secs(2), waiting)
        .await
        .unwrap()
        .unwrap()
        .err()
        .unwrap();
    assert!(
        error.is_internal(),
        "invalid storage fixture must reject before image preparation"
    );
    assert_ne!(error.message, directory::DISK_BUSY);
}

/// A start of an archived project without a base, whose shared build waits for
/// the held storage.
struct StartWithoutBase {
    _roots: [tempfile::TempDir; 2],
    controller: Controller,
    id: String,
    archive: crate::project_archives::Archive,
    key: String,
    stop: CancellationToken,
    start: tokio::task::JoinHandle<Result<(bool, directory::Mounted, Option<Wanted>)>>,
    storage: crate::file_lock::Guard,
    /// Another start that prepares the same project.
    other: Option<Wanted>,
    /// A build of the base that no start waits for.
    build: Option<crate::native::bases_flight::Lead>,
}

struct StartOptions {
    alone: bool,
    /// The background has begun to build the base.
    building: bool,
    wait: Duration,
    lifetime: Option<Duration>,
    /// The base would not fit the grant of the start.
    oversized: bool,
    /// The cached archive cannot be read.
    damaged: bool,
    budget_held: Duration,
    /// What an earlier start of the same conversation left.
    retained: Option<Retained>,
    protected: bool,
}

#[derive(Clone, Copy, Debug)]
enum Retained {
    Record,
    Workload,
}

impl Default for StartOptions {
    fn default() -> Self {
        Self {
            alone: false,
            building: false,
            wait: Duration::from_secs(60),
            lifetime: None,
            oversized: false,
            damaged: false,
            budget_held: Duration::ZERO,
            retained: None,
            protected: false,
        }
    }
}

async fn start_without_base(options: StartOptions) -> StartWithoutBase {
    use crate::native::{bases, bases_tests};

    let (cache, bases, mut archive, policy) = bases_tests::fixture().await;
    if options.oversized {
        archive.logical_bytes = 1024 * disk::MIB;
    }
    if options.damaged {
        let bytes = vec![0; archive.bytes as usize];
        std::fs::write(archive.path(&bases.data), bytes).unwrap();
    }
    let (root, mut controller) = fixture().await;
    (controller.data, controller.state) = (bases.data.clone(), bases.state.clone());
    controller.identity = Arc::new(systemd::Identity {
        user: "synthetic-workload".into(),
        uid: bases.identity.0,
        gid: bases.identity.1,
    });
    let saved = serde_json::to_vec(&policy).unwrap();
    atomic_write(&controller.state.join("storage-policy.json"), &saved)
        .await
        .unwrap();
    controller.apply_growth(&json!({})).await.unwrap();
    bases::assume_reflink(&bases).await;

    let id = crate::config::id();
    atomic_write(&controller.file(&id, "log"), b"")
        .await
        .unwrap();
    let lease = crate::nodes::boot_ms() + 60_000;
    controller.leases.lock().await.insert(id.clone(), lease);
    let expires = options
        .lifetime
        .map(|lifetime| crate::config::now() + lifetime.as_millis() as i64);
    let run = crate::config::id();
    let retained = options.retained.map(|retained| match retained {
        Retained::Record => crate::storage::environment::directory(&controller.state, &run)
            .unwrap()
            .join("directory.json"),
        Retained::Workload => workspace::workload(&controller.state, &run)
            .unwrap()
            .join("file"),
    });
    if let Some(retained) = retained {
        std::fs::create_dir_all(retained.parent().unwrap()).unwrap();
        std::fs::write(retained, "{}").unwrap();
    }
    let plan = json!({
        "runId": run,
        "expires": expires,
        "resources": { "diskMiB": 128 },
        // A protected one shares bases only where the host can map their owner.
        "nativeMode": { "mode": if options.protected { "protected" } else { "administrator" } },
        "nativeProjectArchives": [&archive],
        "projectRoot": "/fixture/project",
        "imports": [{ "source": "/fixture/seed", "target": "/fixture/project" }],
    });
    let storage =
        crate::file_lock::exclusive(&controller.state.join("storage.lock"), "fixture owner")
            .unwrap();
    if !options.budget_held.is_zero() {
        let budget = controller.budget.clone().lock_owned().await;
        tokio::spawn(async move {
            tokio::time::sleep(options.budget_held).await;
            drop(budget);
        });
    }
    let stop = CancellationToken::new();
    let archives = std::slice::from_ref(&archive);
    let key = bases.key(archives, 128).unwrap();
    let build = options
        .building
        .then(|| controller.base_warmer.begin(&key, &stop));
    let other = (!options.alone).then(|| controller.base_warmer.want(archives));
    let start = tokio::spawn({
        let (controller, id, stop) = (controller.clone(), id.clone(), stop.clone());
        async move {
            let scope = controller.bootstrap.begin(&id);
            controller
                .mount_after_release_observed(
                    &id,
                    &plan,
                    &stop,
                    options.wait,
                    &scope.trace(),
                    None,
                    None,
                    None,
                )
                .await
        }
    });
    StartWithoutBase {
        _roots: [cache, root],
        controller,
        id,
        archive,
        key,
        stop,
        start,
        storage,
        other,
        build,
    }
}

async fn waiting_for_base(controller: &Controller, key: &str, starts: Option<usize>) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while controller.base_warmer.waiting(key) != starts {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn a_start_stops_waiting_for_a_shared_base_with_its_attempt() {
    for expired in [false, true] {
        let lifetime = expired.then_some(Duration::from_secs(10));
        let waiting = start_without_base(StartOptions {
            lifetime,
            ..Default::default()
        })
        .await;
        waiting_for_base(&waiting.controller, &waiting.key, Some(1)).await;
        if !expired {
            waiting.stop.cancel();
        }
        let error = tokio::time::timeout(Duration::from_secs(30), waiting.start)
            .await
            .expect("the start still waits for the base")
            .unwrap()
            .err()
            .unwrap();
        let expected = if expired {
            "Native execution exceeded its time limit before disk admission."
        } else {
            "Native disk preparation stopped."
        };
        assert_eq!(error.message, expected);
        // Storage is still held: nothing of the build waits for it.
        waiting_for_base(&waiting.controller, &waiting.key, None).await;
    }
}

#[tokio::test]
async fn a_conversation_that_kept_its_files_waits_for_no_base() {
    for retained in [Retained::Record, Retained::Workload] {
        waits_for_no_base(
            StartOptions {
                retained: Some(retained),
                ..Default::default()
            },
            (2, 0),
        )
        .await;
    }
}

#[tokio::test]
async fn a_start_that_must_change_every_owner_waits_for_no_base() {
    let pool = tempfile::tempdir().unwrap();
    if crate::native::identity::idmapped_mounts_supported(pool.path()).await {
        return; // Only as root on a file system that maps owners.
    }
    waits_for_no_base(
        StartOptions {
            protected: true,
            ..Default::default()
        },
        (2, 0),
    )
    .await;
}

#[tokio::test]
async fn a_start_continues_when_a_shared_base_cannot_even_be_considered() {
    waits_for_no_base(
        StartOptions {
            damaged: true,
            ..Default::default()
        },
        (4, 0),
    )
    .await;
}

#[tokio::test]
async fn a_start_keeps_the_base_it_wants_until_it_can_pin_it() {
    // What it wants is known before whether a base could serve its grant.
    waits_for_no_base(
        StartOptions {
            oversized: true,
            ..Default::default()
        },
        (4, 1),
    )
    .await;
}

#[tokio::test]
async fn a_lone_start_waits_for_no_base_and_is_known_to_later_ones() {
    // Staging its archives usually has the background begin a build.
    for building in [false, true] {
        waits_for_no_base(
            StartOptions {
                alone: true,
                building,
                ..Default::default()
            },
            (2, 1),
        )
        .await;
    }
}

/// Its own admission wants the storage, or the build of a base would.
async fn waiting_for_storage(controller: &Controller) {
    let intent = controller.state.join("storage-foreground.lock");
    tokio::time::timeout(Duration::from_secs(10), async {
        while crate::file_lock::exclusive(&intent, "probe").is_ok() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}

/// Checks which milestones the start has used when it reaches disk admission,
/// and how many bases it then keeps in the cache.
async fn waits_for_no_base(options: StartOptions, (milestones, wanted): (u64, usize)) {
    let mut waiting = start_without_base(options).await;
    let other = usize::from(waiting.other.is_some());
    {
        waiting_for_storage(&waiting.controller).await;
        let starts = waiting.controller.base_warmer.waiting(&waiting.key);
        assert_eq!(starts, waiting.build.is_some().then_some(0));
        // The manager renews its deadline for each new one, so the clone after
        // this admission still needs its own.
        let progress = waiting
            .controller
            .bootstrap
            .preparation_progress(&waiting.id);
        assert_eq!(progress, Some(milestones));
        assert_eq!(waiting.controller.base_warmer.wanted(), other + wanted);
        drop(waiting.other.take());
        waiting.stop.cancel();
        let error = waiting.start.await.unwrap().err().unwrap();
        assert_eq!(error.message, "Native disk preparation stopped.");
        assert_eq!(waiting.controller.base_warmer.wanted(), 0);
    }
}

fn reported_steps(controller: &Controller, id: &str) -> u64 {
    let report = serde_json::to_value(controller.bootstrap.get(id).unwrap()).unwrap();
    let counters = report["counters"].as_array().unwrap();
    counters
        .iter()
        .find(|counter| counter["counter"] == "seed_allocations")
        .map_or(0, |counter| counter["value"].as_u64().unwrap())
}

#[tokio::test]
async fn the_wait_for_a_shared_base_is_no_disk_admission() {
    // Whether a base could serve this start is known only after its whole
    // deadline for disk admission. Storage is still held then.
    let wait = Duration::from_secs(3);
    let budget_held = wait + Duration::from_millis(200);
    let waiting = start_without_base(StartOptions {
        wait,
        oversized: true,
        budget_held,
        ..Default::default()
    })
    .await;
    tokio::time::sleep(budget_held + Duration::from_millis(100)).await;
    drop(waiting.other);
    // The start has not pinned a base yet.
    assert_eq!(waiting.controller.base_warmer.wanted(), 1);
    drop(waiting.storage);

    // The mount itself needs privileges that this test may lack.
    let result = tokio::time::timeout(Duration::from_secs(60), waiting.start)
        .await
        .unwrap()
        .unwrap();
    match result {
        Ok(started) => drop(started),
        Err(error) => assert_ne!(error.message, DISK_WAIT_TIMEOUT),
    }
    assert_eq!(waiting.controller.base_warmer.wanted(), 0);
}

#[tokio::test]
async fn a_slow_preparation_leaves_the_mount_its_whole_time() {
    let (_fixture, controller) = fixture().await;
    let (_, id, plan) = busy_disk_fixture(&controller).await;
    // The checks after disk admission read this budget.
    let wait = Duration::from_secs(3);
    let budget = controller.budget.clone().lock_owned().await;
    let held = tokio::spawn(async move {
        tokio::time::sleep(wait + Duration::from_millis(200)).await;
        drop(budget);
    });
    let stop = CancellationToken::new();
    let error = controller
        .mount_after_release(&id, &plan, &stop, wait)
        .await
        .err()
        .unwrap();
    held.await.unwrap();
    assert!(!stop.is_cancelled());
    // The mount itself refuses this fixture.
    assert!(error.message.contains("metadata is missing"), "{error}");
}

#[tokio::test]
async fn a_shared_wait_leaves_the_manager_a_milestone_for_the_clone() {
    // The manager renews its deadline for each one, and the queue for storage may
    // use a whole deadline. A lone start has the phase itself as a milestone.
    for (alone, queued, cloning) in [(false, 1, 2), (true, 0, 0)] {
        let waiting = start_without_base(StartOptions {
            alone,
            damaged: true,
            ..Default::default()
        })
        .await;
        waiting_for_storage(&waiting.controller).await;
        assert_eq!(reported_steps(&waiting.controller, &waiting.id), queued);
        drop(waiting.storage);
        let _mounted = tokio::time::timeout(Duration::from_secs(60), waiting.start)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(reported_steps(&waiting.controller, &waiting.id), cloning);
    }
}

#[tokio::test]
async fn a_start_reports_the_steps_of_its_shared_base_as_progress() {
    let waiting = start_without_base(StartOptions::default()).await;
    waiting_for_base(&waiting.controller, &waiting.key, Some(1)).await;
    drop(waiting.storage);
    let _mounted = tokio::time::timeout(Duration::from_secs(60), waiting.start)
        .await
        .unwrap()
        .unwrap();
    let controller = &waiting.controller;
    assert_eq!(controller.base_warmer.waiting(&waiting.key), None);
    // The start itself counts one step when its wait ends and one when it clones.
    assert!(reported_steps(controller, &waiting.id) > 2);
    let base = controller.bases().lookup(&[waiting.archive], 128).await;
    assert!(base.unwrap().is_some());
}

#[tokio::test]
async fn lease_expiry_during_start_storage_reports_a_pre_dispatch_refusal() {
    let (_fixture, controller) = fixture().await;
    let (_, id, plan) = busy_disk_fixture(&controller).await;
    let _held = disk::lock(&controller.state).await.unwrap();
    controller
        .leases
        .lock()
        .await
        .insert(id.clone(), crate::nodes::boot_ms() + 50);
    let error = tokio::time::timeout(Duration::from_secs(2), controller.start_storage(&id, &plan))
        .await
        .unwrap()
        .err()
        .unwrap();
    assert_eq!(error.status, 409);
    assert_eq!(error.code.as_deref(), Some("execution_start_lease_expired"));
}

#[tokio::test]
async fn lease_expiry_during_disk_admission_records_the_initiating_cause() {
    let (_fixture, controller) = fixture().await;
    let (run, id, plan) = busy_disk_fixture(&controller).await;
    let held = storage::environment::ownership(&controller.state, &run, "fixture")
        .await
        .unwrap();
    let stop = CancellationToken::new();
    controller
        .leases
        .lock()
        .await
        .insert(id.clone(), crate::nodes::boot_ms() + 150);
    let watching = tokio::spawn({
        let controller = controller.clone();
        let id = id.clone();
        let stop = stop.clone();
        async move { controller.watch_lease(&id, stop).await }
    });
    let error = tokio::time::timeout(
        Duration::from_secs(2),
        controller.mount_after_release(&id, &plan, &stop, Duration::from_secs(5)),
    )
    .await
    .unwrap()
    .err()
    .unwrap();
    assert_eq!(error.message, "Native disk preparation stopped.");
    watching.await.unwrap();
    let path = controller.file(&id, "stop-reason.json");
    // Fencing only waits a bounded time for diagnostics. Its blocking
    // writer retains ownership and may commit after both callers return.
    let saved = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match tokio::fs::read(&path).await {
                Ok(bytes) => break serde_json::from_slice::<Value>(&bytes).unwrap(),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Err(error) => panic!("Could not read native stop reason: {error}"),
            }
        }
    })
    .await
    .expect("Native stop diagnostics must finish committing after fencing");
    assert_eq!(saved["reason"], "lease_expired");
    controller.record_stop(&id, "cancelled", Value::Null).await;
    assert_eq!(
        serde_json::from_slice::<Value>(&tokio::fs::read(path).await.unwrap()).unwrap(),
        saved
    );
    assert!(
        storage::environment::ownership(&controller.state, &run, "probe")
            .await
            .is_err()
    );
    drop(held);
}

#[tokio::test]
async fn lease_expiry_on_global_lock_release_prevents_preparation_without_a_watcher() {
    let (_fixture, controller) = fixture().await;
    let (_, id, plan) = busy_disk_fixture(&controller).await;
    let held = disk::lock(&controller.state).await.unwrap();
    controller
        .leases
        .lock()
        .await
        .insert(id.clone(), crate::nodes::boot_ms() + 50);
    let waiting = tokio::spawn({
        let controller = controller.clone();
        let id = id.clone();
        async move {
            controller
                .mount_after_release(
                    &id,
                    &plan,
                    &CancellationToken::new(),
                    Duration::from_secs(5),
                )
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    drop(held);
    let error = tokio::time::timeout(Duration::from_secs(2), waiting)
        .await
        .unwrap()
        .unwrap()
        .err()
        .unwrap();
    assert_eq!(error.message, "Native disk preparation stopped.");
    let saved: Value = serde_json::from_slice(
        &tokio::fs::read(controller.file(&id, "stop-reason.json"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(saved["reason"], "lease_expired");
}

#[tokio::test]
async fn controller_shutdown_during_preparation_retains_its_specific_reason() {
    let (_fixture, controller) = fixture().await;
    let (_, id, plan) = busy_disk_fixture(&controller).await;
    let held = disk::lock(&controller.state).await.unwrap();
    let waiting = tokio::spawn({
        let controller = controller.clone();
        let id = id.clone();
        async move {
            let stop = controller.stop.child_token();
            controller
                .mount_after_release(&id, &plan, &stop, Duration::from_secs(5))
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    controller.stop.cancel();
    let error = tokio::time::timeout(Duration::from_secs(2), waiting)
        .await
        .unwrap()
        .unwrap()
        .err()
        .unwrap();
    assert_eq!(error.message, "Native disk preparation stopped.");
    let saved: Value = serde_json::from_slice(
        &tokio::fs::read(controller.file(&id, "stop-reason.json"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(saved["reason"], "controller_shutdown");
    drop(held);
}

#[tokio::test]
async fn native_disk_admission_deadline_keeps_the_existing_owner_fenced() {
    let (_fixture, controller) = fixture().await;
    let (run, id, plan) = busy_disk_fixture(&controller).await;
    let held = storage::environment::ownership(&controller.state, &run, "fixture owner")
        .await
        .unwrap();
    let error = controller
        .mount_after_release(
            &id,
            &plan,
            &CancellationToken::new(),
            Duration::from_millis(50),
        )
        .await
        .err()
        .unwrap();
    assert!(error.is_unavailable());
    assert!(error.message.contains("deadline"));
    assert!(
        storage::environment::ownership(&controller.state, &run, "probe")
            .await
            .is_err()
    );
    drop(held);
    assert!(
        storage::environment::ownership(&controller.state, &run, "probe")
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn native_disk_admission_cancels_while_waiting_for_global_storage() {
    let (_fixture, controller) = fixture().await;
    let (_, id, plan) = busy_disk_fixture(&controller).await;
    let held = disk::lock(&controller.state).await.unwrap();
    let stop = CancellationToken::new();
    let waiting = tokio::spawn({
        let controller = controller.clone();
        let stop = stop.clone();
        async move {
            controller
                .mount_after_release(&id, &plan, &stop, Duration::from_secs(5))
                .await
        }
    });
    tokio::time::sleep(Duration::from_millis(20)).await;
    stop.cancel();
    let error = tokio::time::timeout(Duration::from_secs(1), waiting)
        .await
        .unwrap()
        .unwrap()
        .err()
        .unwrap();
    assert_eq!(error.message, "Native disk preparation stopped.");
    drop(held);
    assert!(disk::lock(&controller.state).await.is_ok());
}

#[tokio::test]
async fn execution_deadline_bounds_global_disk_wait_and_records_the_cause() {
    let (_fixture, controller) = fixture().await;
    let (_, id, mut plan) = busy_disk_fixture(&controller).await;
    let held = disk::lock(&controller.state).await.unwrap();
    plan["expires"] = (crate::config::now() + 50).into();
    let error = tokio::time::timeout(
        Duration::from_secs(2),
        controller.mount_after_release(
            &id,
            &plan,
            &CancellationToken::new(),
            Duration::from_secs(5),
        ),
    )
    .await
    .unwrap()
    .err()
    .unwrap();
    assert_eq!(error.status, 408);
    let saved: Value = serde_json::from_slice(
        &tokio::fs::read(controller.file(&id, "stop-reason.json"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(saved["reason"], "time_limit");
    drop(held);
}

#[tokio::test]
async fn native_disk_admission_does_not_retry_permanent_conflicts_or_expired_plans() {
    let (_fixture, controller) = fixture().await;
    let (_, id, mut plan) = busy_disk_fixture(&controller).await;
    let error = tokio::time::timeout(
        Duration::from_secs(1),
        controller.mount_after_release(
            &id,
            &plan,
            &CancellationToken::new(),
            Duration::from_secs(5),
        ),
    )
    .await
    .unwrap()
    .err()
    .unwrap();
    assert!(
        error
            .message
            .starts_with("Native directory metadata is missing")
    );
    assert_eq!(
        tokio::fs::metadata(controller.file(&id, "log"))
            .await
            .unwrap()
            .len(),
        0
    );
    plan["expires"] = 1.into();
    let error = controller
        .mount_after_release(
            &id,
            &plan,
            &CancellationToken::new(),
            Duration::from_secs(5),
        )
        .await
        .err()
        .unwrap();
    assert_eq!(error.status, 408);
}

#[tokio::test]
async fn native_supervision_records_the_trigger_and_both_disk_budgets() {
    let (_fixture, controller) = fixture().await;
    let id = crate::config::id();
    atomic_write(&controller.file(&id, "log"), b"")
        .await
        .unwrap();
    let usage = json!({
        "workspaceBytes": 24,
        "temporaryBytes": 24,
        "conversationBytes": 48,
        "conversationLimitBytes": 32,
        "nodeBytes": 100,
        "nodeLimitBytes": 512,
    });
    let reason = supervision_stop_reason(true, false, 48, 32, 100, 512).unwrap();
    let details = json!({ "reason": reason, "at": crate::config::now(), "usage": usage });
    controller.write_stop_diagnostics(&id, &details).await;
    let saved: Value = serde_json::from_slice(
        &tokio::fs::read(controller.file(&id, "stop-reason.json"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(saved["reason"], "conversation_disk_limit");
    assert_eq!(saved["usage"], details["usage"]);
    assert!(saved["at"].as_i64().unwrap() > 0);
    assert!(
        tokio::fs::metadata(controller.file(&id, "log"))
            .await
            .unwrap()
            .len()
            > 0
    );
    assert_eq!(
        supervision_stop_reason(false, false, 0, 32, 0, 512),
        Some("lease_expired")
    );
    assert_eq!(
        supervision_stop_reason(true, true, 0, 32, 0, 512),
        Some("time_limit")
    );
    assert_eq!(
        supervision_stop_reason(true, false, 32, 32, 513, 512),
        Some("node_disk_limit")
    );
    assert_eq!(supervision_stop_reason(true, false, 32, 32, 512, 512), None);
}

#[tokio::test]
async fn native_stop_fences_after_the_log_lock_remains_held() {
    let (_fixture, controller) = fixture().await;
    let id = crate::config::id();
    atomic_write(&controller.file(&id, "log"), b"")
        .await
        .unwrap();
    let details = json!({ "reason": "time_limit", "at": crate::config::now(), "usage": null });
    super::super::record_stop_once(&controller.file(&id, "stop-reason.json"), &details)
        .await
        .unwrap();
    let held = controller.log_lock.lock().await;
    tokio::time::timeout(
        Duration::from_secs(5),
        controller.record_stop(&id, "time_limit", Value::Null),
    )
    .await
    .expect("Stop diagnostics must not prevent fencing when the log lock is held");
    assert_eq!(
        tokio::fs::metadata(controller.file(&id, "log"))
            .await
            .unwrap()
            .len(),
        0
    );
    let marker: Value = serde_json::from_slice(
        &tokio::fs::read(controller.file(&id, "stop-reason.json"))
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(marker, details);
    drop(held);
}

fn request(path: &str, body: &Value) -> Request {
    Request::builder()
        .method("POST")
        .uri(path)
        .header("authorization", "Bearer synthetic-private-controller-token")
        .body(Body::from(body.to_string()))
        .unwrap()
}

#[tokio::test]
async fn native_project_import_uses_the_current_generation_and_preserves_retained_files() {
    let (fixture, controller) = fixture().await;
    let (run, attempt, project) = (
        crate::config::id(),
        crate::config::id(),
        crate::config::id(),
    );
    let manager = fixture.path().join("manager");
    let project_root = manager.join("runs").join(&run).join("workspace-fdeab5b6");
    let stage = controller.data.join("runs").join(&run);
    let source = stage.join("workspace-fdeab5b6").join(&project);
    for directory in [
        &source,
        &stage.join("home"),
        &controller.data.join("runner-plans"),
    ] {
        private_dir(directory).await.unwrap();
    }
    tokio::fs::write(source.join("file"), b"original seed")
        .await
        .unwrap();
    let plan = json!({
        "id": attempt,
        "runId": run,
        "backend": "native",
        "expires": crate::config::now() + 60_000,
        "nodeLeaseRequired": true,
        "guestDataRoot": manager,
        "cwd": project_root,
        "projectRoot": project_root,
        "sandbox": "workspace-write",
        "args": [],
        "prompt": "fixture",
        "resources": { "cpu": 1, "memoryMiB": 128, "diskMiB": 128 },
        "imports": [
            { "source": stage.join("workspace-fdeab5b6"), "target": project_root },
            { "source": stage.join("home"), "target": "/home/node" }
        ],
    });
    atomic_write(
        &controller
            .data
            .join("runner-plans")
            .join(format!("{attempt}.json")),
        plan.to_string().as_bytes(),
    )
    .await
    .unwrap();
    super::super::atomic_write(
        &controller.state.join("storage-policy.json"),
        &serde_json::to_vec(
            &storage::policy::for_node(&json!({"reserveMiB": 64, "reservePercent": 1})).unwrap(),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    controller.active.lock().await.insert(
        attempt.clone(),
        Attempt {
            live_access: Arc::default(),
            run: run.clone(),
            expires: None,
            stop: CancellationToken::new(),
            started: true,
            protection: None,
            suspension: Arc::new(super::super::suspension::Suspension::new(
                &controller.state,
                &attempt,
            )),
        },
    );
    let view = directory::view(&controller.state, &run).unwrap();
    let retained = view.workspace.join(&project);
    private_dir(&retained).await.unwrap();
    tokio::fs::write(retained.join("file"), b"private edits")
        .await
        .unwrap();
    let path = format!("/runs/{attempt}/projects/{project}");
    let body = json!({
        "runId": run,
        "source": project_root.join(&project),
        "target": project_root.join(&project),
    });
    route(controller.clone(), request(&path, &body))
        .await
        .unwrap();
    assert_eq!(
        tokio::fs::read(retained.join("file")).await.unwrap(),
        b"private edits"
    );
    let mut wrong = body;
    wrong["source"] = manager
        .join("runs")
        .join(&run)
        .join("workspace")
        .join(&project)
        .to_string_lossy()
        .into_owned()
        .into();
    assert_eq!(
        route(controller, request(&path, &wrong))
            .await
            .unwrap_err()
            .status,
        403
    );
}

#[tokio::test]
async fn first_close_drain_does_not_wait_for_an_unrelated_pool_operation() {
    let (_fixture, controller) = fixture().await;
    // This is the production pool gate used by seed transfers and policy
    // updates, not a simulated delay in the close operation itself.
    let unrelated = disk::lock(&controller.state).await.unwrap();
    let mut close = StorageClose::default();
    let result = tokio::time::timeout(
        Duration::from_millis(250),
        close.finish(async { Ok(directory::Completion::Flushed) }),
    )
    .await;
    drop(unrelated);
    assert!(
        result.is_ok(),
        "unrelated pool ownership blocked the first close drain"
    );
    assert_eq!(result.unwrap().unwrap(), directory::Completion::Flushed);
}

#[tokio::test]
async fn close_drains_admitted_mutations_then_allows_policy_changes_and_refuses_late_mutations() {
    let (_fixture, controller) = fixture().await;
    let (run, id, _) = busy_disk_fixture(&controller).await;
    let stop = CancellationToken::new();
    stop.cancel();
    controller.active.lock().await.insert(
        id.clone(),
        Attempt {
            live_access: Arc::default(),
            run: run.clone(),
            expires: None,
            stop,
            started: true,
            protection: None,
            suspension: Arc::new(super::super::suspension::Suspension::new(
                &controller.state,
                &id,
            )),
        },
    );
    let live_access = controller
        .active
        .lock()
        .await
        .get(&id)
        .unwrap()
        .live_access
        .clone();
    let admitted = live_access.lock().await;
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let closing = tokio::spawn({
        let live_access = live_access.clone();
        let entered = entered.clone();
        let release = release.clone();
        async move {
            StorageClose::new(live_access)
                .finish(async {
                    entered.notify_one();
                    release.notified().await;
                    Ok(directory::Completion::Flushed)
                })
                .await
        }
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(100), entered.notified())
            .await
            .is_err()
    );
    assert!(!closing.is_finished());
    drop(admitted);
    tokio::time::timeout(Duration::from_secs(2), entered.notified())
        .await
        .unwrap();
    let result = async {
        let policy = storage::policy::Configuration {
            generation: 1,
            policy: storage::policy::Policy {
                reserve_mi_b: 64,
                reserve_percent: 1,
            },
        };
        route(
            controller.clone(),
            request("/storage-policy", &json!(policy)),
        )
        .await?;
        let mut budget = json!(*controller.budget.lock().await);
        budget["slots"] = 2.into();
        route(controller.clone(), request("/node-budget", &budget)).await?;
        for path in [
            format!("/runs/{id}/artifact"),
            format!("/runs/{id}/projects/{}", crate::config::id()),
        ] {
            let error = route(controller.clone(), request(&path, &json!({"runId":run})))
                .await
                .unwrap_err();
            assert_eq!(error.status, 403);
        }
        assert!(controller.active.lock().await.contains_key(&id));
        assert!(controller.leases.lock().await.contains_key(&id));
        assert!(!controller.file(&id, "exit").exists());
        Ok::<_, Error>(())
    };
    let result = tokio::time::timeout(Duration::from_secs(2), result).await;
    release.notify_one();
    assert_eq!(
        closing.await.unwrap().unwrap(),
        directory::Completion::Flushed
    );
    result.unwrap().unwrap();
}

#[tokio::test]
async fn native_wait_during_crash_recovery_respects_retirement() {
    use futures_util::StreamExt;

    struct Retire(tokio::sync::oneshot::Receiver<()>);

    #[async_trait::async_trait]
    impl super::super::cleanup::Work for Retire {
        async fn run(&mut self) -> Result<()> {
            (&mut self.0).await.unwrap();
            Ok(())
        }
    }

    let (_fixture, mut controller) = fixture().await;
    let owner = crate::config::id();
    let attempt = crate::config::id();
    let run = crate::config::id();
    let marker = controller.file(&attempt, "active");
    atomic_write(&controller.file(&attempt, "run"), run.as_bytes())
        .await
        .unwrap();
    atomic_write(&marker, run.as_bytes()).await.unwrap();
    super::super::cleanup::quarantine(&controller.state, &run, &owner).unwrap();
    controller.recovery = cleanup::RecoveryTickets::new(
        &HashMap::from([(run.clone(), owner.clone())]),
        vec![(attempt.clone(), run.clone())],
    );

    // Pause startup recovery between publishing the exit and removing the active marker.
    cleanup::record_recovery_owner(&marker, &attempt, &owner)
        .await
        .unwrap();
    preserve_interrupted_exit(&marker).await.unwrap();
    let response = handler(
        State(controller.clone()),
        request(&format!("/runs/{attempt}/wait"), &json!({})),
    )
    .await
    .unwrap();
    let mut body = response.into_body().into_data_stream();
    let heartbeat = tokio::time::timeout(Duration::from_secs(3), body.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(
        heartbeat.iter().all(u8::is_ascii_whitespace),
        "Native active marker survived wait: {}",
        std::fs::read_to_string(controller.file(&attempt, "exit")).unwrap()
    );

    let (release, blocked) = tokio::sync::oneshot::channel();
    let mut ticket = controller
        .cleanup
        .start(&controller.state, &run, &owner, Retire(blocked))
        .unwrap();
    let recovery = controller.recovery.worker(&owner);
    recovery.register(ticket.clone());
    recovery.confirm_fence();
    std::fs::remove_file(marker).unwrap();
    let heartbeat = tokio::time::timeout(Duration::from_secs(3), body.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(heartbeat.iter().all(u8::is_ascii_whitespace));

    // The ticket still owns quarantine. A delayed cleanup can only report
    // failure after the observation budget and proof of a workload fence.
    let unfenced =
        cleanup::RecoveryTickets::new(&HashMap::from([(run, attempt.clone())]), Vec::new());
    unfenced.worker(&attempt).register(ticket.clone());
    tokio::time::pause();
    tokio::time::advance(super::super::cleanup::WAIT).await;
    tokio::time::resume();
    let interrupted = json!({ "StatusCode": crate::runner::CONTROLLER_INTERRUPTED });
    assert!(
        unfenced
            .wait_result(&controller.state, &attempt, interrupted)
            .await
            .unwrap()
            .is_none()
    );
    for record in [
        exit_record(0, false, None),
        exit_record(crate::runner::CONTROLLER_INTERRUPTED, false, None),
        exit_record(crate::runner::CONTROLLER_FAILED, true, None),
    ] {
        let value: Value = serde_json::from_str(&record).unwrap();
        assert_eq!(
            controller
                .recovery
                .wait_result(&controller.state, &attempt, value.clone())
                .await
                .unwrap(),
            Some(value)
        );
    }
    // Even a flushed sibling with no active marker still shares this ticket.
    atomic_write(
        &controller.file(&attempt, "cleanup-result"),
        &serde_json::to_vec(&cleanup::Completed {
            completion: directory::Completion::Flushed,
        })
        .unwrap(),
    )
    .await
    .unwrap();
    let stopped = controller.stopped_result(&attempt).await;
    assert!(crate::runner::native_cleanup_failure(&stopped, &attempt).is_some());

    // Restart again before the worker releases quarantine. Only its owner
    // remains in the startup inventory.
    let mut restarted = controller.clone();
    let run = std::fs::read_to_string(controller.file(&attempt, "run")).unwrap();
    restarted.recovery =
        cleanup::RecoveryTickets::new(&HashMap::from([(run.clone(), owner.clone())]), Vec::new());
    let restarted_worker = restarted.recovery.worker(&owner);
    restarted_worker.register(ticket.clone());
    restarted_worker.confirm_fence();
    let mut waiting = restarted
        .wait(&attempt, true)
        .into_body()
        .into_data_stream();
    let heartbeat = tokio::time::timeout(Duration::from_secs(3), waiting.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(heartbeat.iter().all(u8::is_ascii_whitespace));
    tokio::time::pause();
    tokio::time::advance(super::super::cleanup::WAIT).await;
    tokio::time::resume();
    let stalled = restarted.wait(&attempt, true);
    let bytes = tokio::time::timeout(
        Duration::from_secs(3),
        axum::body::to_bytes(stalled.into_body(), 4096),
    )
    .await
    .unwrap()
    .unwrap();
    let failure = serde_json::from_slice::<Value>(&bytes).unwrap();
    assert!(crate::runner::native_cleanup_failure(&failure, &attempt).is_some());
    assert!(failure["NativeCleanup"].get("retired").is_none());
    assert_eq!(
        std::fs::read_to_string(controller.file(&attempt, "exit")).unwrap(),
        crate::runner::CONTROLLER_INTERRUPTED.to_string()
    );
    release.send(()).unwrap();
    assert!(matches!(
        ticket.wait(Duration::from_secs(3)).await,
        super::super::cleanup::Outcome::Complete
    ));

    assert_eq!(
        controller.stopped_result(&attempt).await,
        crate::runner::CONTROLLER_INTERRUPTED
    );

    // The manager makes a fresh request, which reads the preserved exit.
    for _ in 0..2 {
        let response = controller.wait(&attempt, true);
        let bytes = tokio::time::timeout(
            Duration::from_secs(3),
            axum::body::to_bytes(response.into_body(), 4096),
        )
        .await
        .unwrap()
        .unwrap();
        let reconciled = serde_json::from_slice::<Value>(&bytes).unwrap();
        assert!(crate::runner::native_cleanup_failure(&reconciled, &attempt).is_some());
        assert_eq!(reconciled["NativeCleanup"]["retired"], true);
        controller.recovery = cleanup::RecoveryTickets::default();
    }

    // A genuinely later recovery must not adopt a historical interruption.
    controller.recovery =
        cleanup::RecoveryTickets::new(&HashMap::from([(run, crate::config::id())]), Vec::new());
    let historical = tokio::time::timeout(
        Duration::from_secs(3),
        axum::body::to_bytes(controller.wait(&attempt, false).into_body(), 4096),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&historical).unwrap(),
        json!({
            "StatusCode": crate::runner::CONTROLLER_INTERRUPTED
        })
    );

    let result = tokio::time::timeout(Duration::from_secs(3), body.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&result).unwrap(),
        json!({
            "StatusCode": crate::runner::CONTROLLER_INTERRUPTED
        })
    );
}

#[tokio::test]
async fn native_wait_returns_fenced_cleanup_during_shared_recovery() {
    let (_fixture, mut controller) = fixture().await;
    let run = crate::config::id();
    let owner = crate::config::id();
    let attempt = crate::config::id();
    controller.recovery = cleanup::RecoveryTickets::new(
        &HashMap::from([(run.clone(), owner.clone())]),
        vec![(attempt.clone(), run)],
    );
    assert!(Arc::ptr_eq(
        &controller.recovery.worker(&owner),
        &controller.recovery.worker(&attempt)
    ));
    controller
        .record_cleanup_pending(&attempt, "disk busy")
        .await
        .unwrap();

    for observe in [false, true] {
        let response = controller.wait(&attempt, observe);
        let body = tokio::time::timeout(
            Duration::from_secs(3),
            axum::body::to_bytes(response.into_body(), 4096),
        )
        .await
        .unwrap()
        .unwrap();
        let value: Value = serde_json::from_slice(&body).unwrap();
        let result = crate::runner::native_cleanup_failure(&value, &attempt).unwrap();
        assert_eq!(result.native_cleanup.as_deref(), Some("disk busy"));
        assert!(!result.physical_finalized);
    }
}

#[tokio::test]
async fn native_wait_streams_heartbeats_until_physical_ownership_is_released() {
    use futures_util::StreamExt;

    let (_fixture, controller) = fixture().await;
    let attempt = crate::config::id();
    controller.active.lock().await.insert(
        attempt.clone(),
        Attempt {
            live_access: Arc::default(),
            run: crate::config::id(),
            expires: None,
            stop: CancellationToken::new(),
            started: true,
            protection: None,
            suspension: Arc::new(super::super::suspension::Suspension::new(
                &controller.state,
                &attempt,
            )),
        },
    );
    atomic_write(&controller.file(&attempt, "exit"), b"17")
        .await
        .unwrap();

    let response = tokio::time::timeout(
        Duration::from_millis(250),
        handler(
            State(controller.clone()),
            request(&format!("/runs/{attempt}/wait"), &json!({})),
        ),
    )
    .await
    .expect("Native wait must send response headers before the attempt finishes")
    .unwrap();
    assert_eq!(response.headers()["content-type"], "application/json");
    let mut body = response.into_body().into_data_stream();
    let mut received = Vec::new();
    for _ in 0..2 {
        let bytes = tokio::time::timeout(Duration::from_secs(2), body.next())
            .await
            .expect("An unfinished native attempt must keep its wait connection alive")
            .unwrap()
            .unwrap();
        assert!(bytes.iter().all(u8::is_ascii_whitespace));
        received.extend_from_slice(&bytes);
    }

    controller.active.lock().await.remove(&attempt);
    while let Some(bytes) = tokio::time::timeout(Duration::from_secs(2), body.next())
        .await
        .unwrap()
    {
        received.extend_from_slice(&bytes.unwrap());
    }
    let result: Value = serde_json::from_slice(&received).unwrap();
    assert_eq!(result, json!({ "StatusCode": 17 }));
}

#[tokio::test]
async fn failed_native_flush_survives_read_only_final_write_after_cleanup() {
    use futures_util::StreamExt;
    use std::os::unix::fs::PermissionsExt;
    let (_fixture, controller) = fixture().await;
    let attempt = crate::config::id();
    let (code, failed) = completion_status(1, directory::Completion::FailedFlush);
    let record = exit_record(code, failed, None);
    controller.active.lock().await.insert(
        attempt.clone(),
        Attempt {
            live_access: Arc::default(),
            run: crate::config::id(),
            expires: None,
            stop: CancellationToken::new(),
            started: true,
            protection: None,
            suspension: Arc::new(super::super::suspension::Suspension::new(
                &controller.state,
                &attempt,
            )),
        },
    );
    atomic_write(&controller.file(&attempt, "exit"), record.as_bytes())
        .await
        .unwrap();
    let marker = controller.file(&attempt, "active");
    atomic_write(&marker, b"run").await.unwrap();
    preserve_interrupted_exit(&marker).await.unwrap();
    let response = handler(
        State(controller.clone()),
        request(&format!("/runs/{attempt}/wait"), &json!({})),
    )
    .await
    .unwrap();
    let mut body = response.into_body().into_data_stream();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), body.next())
            .await
            .is_err()
    );
    let other_path = controller.file(&crate::config::id(), "exit");
    std::os::unix::fs::symlink(controller.file(&attempt, "exit"), &other_path).unwrap();
    std::fs::set_permissions(&controller.state, std::fs::Permissions::from_mode(0o500)).unwrap();
    let written = crate::runner::write_final_result(
        &controller.file(&attempt, "exit"),
        record.as_bytes(),
        true,
    )
    .await;
    let other = crate::runner::write_final_result(&other_path, record.as_bytes(), true).await;
    std::fs::write(controller.file(&attempt, "exit"), b"{broken").unwrap();
    let corrupt = crate::runner::write_final_result(
        &controller.file(&attempt, "exit"),
        record.as_bytes(),
        true,
    )
    .await;
    std::fs::write(controller.file(&attempt, "exit"), record.as_bytes()).unwrap();
    std::fs::set_permissions(&controller.state, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        written.is_ok(),
        "a committed failure must not require another write: {written:?}"
    );
    assert!(other.is_err() && corrupt.is_err());
    let hardlink = controller.file(&crate::config::id(), "exit");
    std::fs::hard_link(controller.file(&attempt, "exit"), &hardlink).unwrap();
    std::fs::set_permissions(&controller.state, std::fs::Permissions::from_mode(0o500)).unwrap();
    let other = crate::runner::write_final_result(&hardlink, record.as_bytes(), true).await;
    std::fs::set_permissions(&controller.state, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::remove_file(hardlink).unwrap();
    assert!(other.is_err());
    controller.active.lock().await.remove(&attempt);
    let mut received = Vec::new();
    while let Some(bytes) = tokio::time::timeout(Duration::from_secs(2), body.next())
        .await
        .unwrap()
    {
        received.extend_from_slice(&bytes.unwrap());
    }
    assert_eq!(
        serde_json::from_slice::<Value>(&received).unwrap(),
        json!({ "StatusCode": 70, "FinalizationFailed": true })
    );
    for _ in 0..2 {
        let response = handler(
            State(controller.clone()),
            request(&format!("/runs/{attempt}/wait"), &json!({})),
        )
        .await
        .unwrap();
        let body = axum::body::to_bytes(response.into_body(), 1024)
            .await
            .unwrap();
        let result: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            result,
            json!({ "StatusCode": 70, "FinalizationFailed": true })
        );
    }
    let (code, failed) = completion_status(1, directory::Completion::Flushed);
    assert_eq!(
        serde_json::from_str::<Value>(&exit_record(code, failed, None)).unwrap(),
        json!({ "StatusCode": 1, "PhysicalFinalized": true })
    );
}

#[tokio::test]
async fn native_stop_cancels_workload_when_stop_marker_cannot_be_written() {
    let (_root, controller) = fixture().await;
    let id = crate::config::id();
    let stop = CancellationToken::new();
    controller.active.lock().await.insert(
        id.clone(),
        Attempt {
            live_access: Arc::default(),
            run: crate::config::id(),
            expires: None,
            stop: stop.clone(),
            started: true,
            protection: None,
            suspension: Arc::new(super::super::suspension::Suspension::new(
                &controller.state,
                &id,
            )),
        },
    );
    tokio::fs::create_dir(controller.file(&id, "stopped"))
        .await
        .unwrap();
    assert!(
        tokio::time::timeout(
            Duration::from_secs(1),
            controller.stop_attempt_turn(&id, None, None)
        )
        .await
        .unwrap()
        .is_err()
    );
    assert!(stop.is_cancelled());
    assert!(controller.active.lock().await.contains_key(&id));
}

async fn active_log(controller: &Controller) -> String {
    let attempt = crate::config::id();
    controller.active.lock().await.insert(
        attempt.clone(),
        Attempt {
            live_access: Arc::default(),
            run: crate::config::id(),
            expires: None,
            stop: CancellationToken::new(),
            started: true,
            protection: None,
            suspension: Arc::new(super::super::suspension::Suspension::new(
                &controller.state,
                &attempt,
            )),
        },
    );
    let log = controller.file(&attempt, "log");
    atomic_write(&log, b"").await.unwrap();
    attempt
}

#[tokio::test(start_paused = true)]
async fn controller_bounds_retired_producers_even_when_their_runtime_stops_polling() {
    use futures_util::StreamExt;

    let (_fixture, controller) = fixture().await;
    let id = active_log(&controller).await;
    let stalled = controller.log_changes.begin_write(&id).unwrap();
    let mut stream = cursor_body(&controller, &id, 0).await.into_data_stream();
    controller.retire_log(&id).await;
    tokio::time::advance(LOG_RETIREMENT_LIMIT).await;

    let frame = stream.next().await.unwrap().unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&frame).unwrap()["type"],
        "end"
    );
    assert!(stalled.admit().is_err());
}

#[tokio::test(start_paused = true)]
async fn overdue_admitted_write_interrupts_the_cursor_until_it_settles() {
    use futures_util::StreamExt;

    let (_fixture, controller) = fixture().await;
    let id = active_log(&controller).await;
    let writing = controller
        .log_changes
        .begin_write(&id)
        .unwrap()
        .admit()
        .unwrap();
    controller.retire_log(&id).await;
    tokio::time::advance(LOG_RETIREMENT_LIMIT).await;

    let mut stream = cursor_body(&controller, &id, 0).await.into_data_stream();
    assert!(stream.next().await.unwrap().is_err());
    tokio::fs::write(controller.file(&id, "log"), b"{}\n")
        .await
        .unwrap();
    drop(writing);

    let mut retry = cursor_body(&controller, &id, 0).await.into_data_stream();
    for kind in ["log", "end"] {
        let frame = retry.next().await.unwrap().unwrap();
        let packet: Value = serde_json::from_slice(&frame).unwrap();
        assert_eq!(packet["type"], kind);
        assert_eq!(packet["offset"], 3);
    }
}

#[tokio::test(start_paused = true)]
async fn environment_output_can_drain_but_late_execution_cannot_reopen_the_log() {
    use futures_util::StreamExt;

    let (_fixture, controller) = fixture().await;
    let id = active_log(&controller).await;
    let execution_log = controller.log_changes.subscribe(&id);
    let _protection_log = execution_log.clone();
    let pending = controller.log_changes.begin_write(&id).unwrap();
    let (release, wait) = tokio::sync::oneshot::channel();
    let event = async {
        wait.await.unwrap();
        controller
            .append(&id, false, b"event", LogPurpose::Execution)
            .await
            .unwrap();
    };
    let drain = pending.drain(event, ENVIRONMENT_DRAIN);
    tokio::pin!(drain);
    assert!(futures_util::poll!(&mut drain).is_pending());

    controller.retire_log(&id).await;
    let mut stream = cursor_body(&controller, &id, 0).await.into_data_stream();
    let frame = stream.next().await.unwrap().unwrap();
    assert_eq!(frame, b"{\"type\":\"heartbeat\"}\n".as_slice());
    release.send(()).unwrap();
    drain.await.unwrap();

    for kind in ["log", "end"] {
        let frame = stream.next().await.unwrap().unwrap();
        let packet: Value = serde_json::from_slice(&frame).unwrap();
        assert_eq!(packet["type"], kind);
    }
    drop(stream);
    let path = controller.file(&id, "log");
    let bytes = tokio::fs::read(&path).await.unwrap();
    controller.record_stop(&id, "cancelled", Value::Null).await;
    drop(execution_log);
    controller
        .record_stop(&id, "storage_protection_failed", Value::Null)
        .await;
    assert_eq!(tokio::fs::read(path).await.unwrap(), bytes);
}

#[tokio::test(start_paused = true)]
async fn detached_output_drains_after_retirement_but_inherited_pipes_are_bounded() {
    use futures_util::StreamExt;

    let (_fixture, controller) = fixture().await;
    let id = active_log(&controller).await;
    let (mut writer, reader) = tokio::io::duplex(128);
    drop(controller.spawn_output(&id, false, reader));
    controller.retire_log(&id).await;

    let mut stream = cursor_body(&controller, &id, 0).await.into_data_stream();
    let heartbeat = stream.next().await.unwrap().unwrap();
    assert_eq!(heartbeat, b"{\"type\":\"heartbeat\"}\n".as_slice());

    writer.write_all(b"last").await.unwrap();
    let frame = stream.next().await.unwrap().unwrap();
    let packet: Value = serde_json::from_slice(&frame).unwrap();
    assert_eq!(packet["event"]["data"], STANDARD.encode(b"last"));

    tokio::time::advance(OUTPUT_DRAIN).await;
    let end = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let frame = stream.next().await.unwrap().unwrap();
            let packet: Value = serde_json::from_slice(&frame).unwrap();
            if packet["type"] != "heartbeat" {
                break packet;
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(end["type"], "end");
    assert_eq!(end["offset"], packet["offset"]);
    assert!(writer.write_all(b"late").await.is_err());
}

#[tokio::test(start_paused = true)]
async fn cancelled_lease_lookup_cannot_append_after_end() {
    use futures_util::StreamExt;

    let (_fixture, controller) = fixture().await;
    let id = active_log(&controller).await;
    let stop = controller.active.lock().await[&id].stop.clone();
    let leases = controller.leases.lock().await;
    let watcher = controller.watch_lease(&id, stop.clone());
    tokio::pin!(watcher);
    assert!(futures_util::poll!(&mut watcher).is_pending());
    tokio::time::advance(Duration::from_millis(110)).await;
    assert!(futures_util::poll!(&mut watcher).is_pending());

    stop.cancel();
    controller.retire_log(&id).await;
    let mut stream = cursor_body(&controller, &id, 0).await.into_data_stream();
    let frame = stream.next().await.unwrap().unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&frame).unwrap()["type"],
        "end"
    );
    drop(leases);
    watcher.await;
    assert!(
        tokio::fs::read(controller.file(&id, "log"))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn late_stop_cannot_add_an_unreserved_shutdown_diagnostic() {
    let (_fixture, controller) = fixture().await;
    let id = active_log(&controller).await;
    controller.retire_log(&id).await;
    controller.stop.cancel();

    // Fail the marker write to stop before invoking the unit manager.
    tokio::fs::create_dir(controller.file(&id, "stopped"))
        .await
        .unwrap();
    assert!(controller.stop_admitted(&id).await.is_err());
    assert!(
        tokio::fs::read(controller.file(&id, "log"))
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test(start_paused = true)]
async fn shutdown_reserves_its_diagnostic_before_retirement() {
    use futures_util::StreamExt;

    let (_fixture, controller) = fixture().await;
    let id = active_log(&controller).await;
    let mut stream = cursor_body(&controller, &id, 0).await.into_data_stream();
    let mut shutdown = controller.shutdown_attempts().await;
    let (stopping, diagnostic) = shutdown.pop().unwrap();
    assert_eq!(stopping, id);

    // The supervisor retires before shutdown gets admission to stop the unit.
    controller.retire_log(&id).await;
    let frame = stream.next().await.unwrap().unwrap();
    assert_eq!(frame, b"{\"type\":\"heartbeat\"}\n".as_slice());

    controller
        .record_stop(&id, "controller_shutdown", Value::Null)
        .await;
    drop(diagnostic);
    for kind in ["log", "end"] {
        let frame = stream.next().await.unwrap().unwrap();
        let packet: Value = serde_json::from_slice(&frame).unwrap();
        assert_eq!(packet["type"], kind);
    }
    assert!(stream.next().await.is_none());
}

async fn cursor_body(controller: &Controller, id: &str, offset: u64) -> Body {
    let request = Request::builder()
        .uri(format!("/runs/{id}/logs?cursor=1&offset={offset}"))
        .header("accept", crate::runner::prefix::CONTENT_TYPE)
        .header("authorization", "Bearer synthetic-private-controller-token")
        .body(Body::empty())
        .unwrap();
    let response = Box::pin(handler(State(controller.clone()), request))
        .await
        .unwrap();
    assert_eq!(
        response.headers()["content-type"],
        crate::runner::prefix::CONTENT_TYPE
    );
    response.into_body()
}

#[tokio::test(start_paused = true)]
async fn retirement_waits_for_stop_diagnostics_blocked_on_the_reason_file() {
    use futures_util::StreamExt;

    let (_fixture, controller) = fixture().await;
    let id = crate::config::id();
    atomic_write(&controller.file(&id, "log"), b"")
        .await
        .unwrap();
    let held =
        crate::file_lock::exclusive(&controller.file(&id, "stop-reason.lock"), "busy").unwrap();
    let diagnostic = controller.record_stop(&id, "lease_expired", Value::Null);
    tokio::pin!(diagnostic);
    assert!(futures_util::poll!(&mut diagnostic).is_pending());

    let mut stream = cursor_body(&controller, &id, 0).await.into_data_stream();
    assert!(
        tokio::time::timeout(Duration::from_millis(100), stream.next())
            .await
            .is_err()
    );

    drop(held);
    diagnostic.await;
    for kind in ["log", "end"] {
        let frame = stream.next().await.unwrap().unwrap();
        let packet: Value = serde_json::from_slice(&frame).unwrap();
        assert_eq!(packet["type"], kind);
    }
    assert!(stream.next().await.is_none());
}

#[tokio::test(start_paused = true)]
async fn retirement_waits_for_an_append_queued_behind_the_log_lock() {
    use futures_util::StreamExt;

    let (_fixture, controller) = fixture().await;
    let id = crate::config::id();
    let path = controller.file(&id, "log");
    atomic_write(&path, b"").await.unwrap();

    let held = controller.log_lock.lock().await;
    let append = controller.append(&id, true, b"last", LogPurpose::Diagnostic);
    tokio::pin!(append);
    assert!(futures_util::poll!(&mut append).is_pending());

    // Reconnect after the attempt has left the active set.
    let mut stream = cursor_body(&controller, &id, 0).await.into_data_stream();
    let heartbeat = stream.next().await.unwrap().unwrap();
    assert_eq!(heartbeat, b"{\"type\":\"heartbeat\"}\n".as_slice());

    drop(held);
    append.await.unwrap();
    let length = tokio::fs::metadata(path).await.unwrap().len();
    for kind in ["log", "end"] {
        let frame = stream.next().await.unwrap().unwrap();
        let packet: Value = serde_json::from_slice(&frame).unwrap();
        assert_eq!(packet["type"], kind);
        assert_eq!(packet["offset"], length);
    }
    assert!(stream.next().await.is_none());
}

#[tokio::test(start_paused = true)]
async fn retired_cursor_waits_for_a_detached_final_write_even_on_reconnect() {
    use futures_util::StreamExt;

    let (_fixture, controller) = fixture().await;
    let id = crate::config::id();
    let path = controller.file(&id, "log");
    atomic_write(&path, b"{}\n").await.unwrap();

    // The output reader drops its join handle on cancellation. Hold the
    // admitted write across a reconnect after removal from active attempts.
    let pending = controller.log_changes.begin_write(&id).unwrap();
    let (release, wait) = tokio::sync::oneshot::channel();
    drop(tokio::spawn(async move {
        let _pending = pending;
        wait.await.unwrap();
        let mut file = tokio::fs::OpenOptions::new()
            .append(true)
            .open(path)
            .await
            .unwrap();
        wire::write(&mut file, &json!({})).await.unwrap();
    }));

    let mut stream = cursor_body(&controller, &id, 3).await.into_data_stream();
    let heartbeat = stream.next().await.unwrap().unwrap();
    assert_eq!(heartbeat, b"{\"type\":\"heartbeat\"}\n".as_slice());

    release.send(()).unwrap();
    for kind in ["log", "end"] {
        let frame = stream.next().await.unwrap().unwrap();
        let packet: Value = serde_json::from_slice(&frame).unwrap();
        assert_eq!(packet["type"], kind);
        assert_eq!(packet["offset"], 6);
    }
    assert!(stream.next().await.is_none());
}

#[tokio::test]
async fn native_append_wakes_only_subscribers_to_that_attempt_and_releases_dropped_readers() {
    use futures_util::FutureExt;

    let (_fixture, controller) = fixture().await;
    let id = crate::config::id();
    atomic_write(&controller.file(&id, "log"), b"")
        .await
        .unwrap();

    let first = cursor_body(&controller, &id, 0).await;
    let second = cursor_body(&controller, &id, 0).await;
    let signal = controller.log_changes.subscribe(&id);
    let unrelated = controller.log_changes.subscribe(&crate::config::id());
    let listeners = [signal.changed.notified(), signal.changed.notified()];
    let other = unrelated.changed.notified();
    controller
        .append(&id, false, b"hello", LogPurpose::Execution)
        .await
        .unwrap();
    for listener in listeners {
        assert!(listener.now_or_never().is_some());
    }
    assert!(other.now_or_never().is_none());

    let weak = Arc::downgrade(&signal);
    drop(signal);
    drop(first);
    assert!(weak.upgrade().is_some());
    drop(second);
    assert!(weak.upgrade().is_none());
}

#[tokio::test]
async fn native_logs_keep_quiet_attempts_alive_without_splitting_json_records() {
    use futures_util::StreamExt;

    let (_fixture, controller) = fixture().await;
    let attempt = active_log(&controller).await;
    let log = controller.file(&attempt, "log");
    let request = Request::builder()
        .method("GET")
        .uri(format!("/runs/{attempt}/logs"))
        .header("authorization", "Bearer synthetic-private-controller-token")
        .body(Body::empty())
        .unwrap();
    let response = handler(State(controller.clone()), request).await.unwrap();
    let mut body = response.into_body().into_data_stream();
    let heartbeat = tokio::time::timeout(Duration::from_secs(2), body.next())
        .await
        .expect("A quiet native attempt must keep its logs connection alive")
        .unwrap()
        .unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&heartbeat).unwrap(),
        json!({ "type": "heartbeat" }),
    );

    let mut file = tokio::fs::OpenOptions::new()
        .append(true)
        .open(&log)
        .await
        .unwrap();
    file.write_all(b"{\"type\":\"agent_").await.unwrap();
    file.flush().await.unwrap();
    let prefix = tokio::time::timeout(Duration::from_secs(2), body.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!(&prefix[..], b"{\"type\":\"agent_");
    assert!(
        tokio::time::timeout(Duration::from_millis(1200), body.next())
            .await
            .is_err(),
        "Heartbeats must not be inserted inside a partially written JSON record",
    );
    // Queue the reader's EOF lifecycle check behind the final append and retirement.
    let mut active = controller.active.lock().await;
    tokio::time::sleep(Duration::from_millis(250)).await;
    file.write_all(b"message\",\"text\":\"ok\"}\n")
        .await
        .unwrap();
    file.flush().await.unwrap();
    assert_eq!(
        tokio::fs::read(&log).await.unwrap(),
        b"{\"type\":\"agent_message\",\"text\":\"ok\"}\n"
    );
    active.remove(&attempt);
    drop(active);
    let mut record = prefix.to_vec();
    while let Some(bytes) = tokio::time::timeout(Duration::from_secs(2), body.next())
        .await
        .unwrap()
    {
        record.extend_from_slice(&bytes.unwrap());
    }
    assert_eq!(
        serde_json::from_slice::<Value>(&record).unwrap(),
        json!({ "type": "agent_message", "text": "ok" }),
    );
}

async fn sparse(path: &Path, size: u64) {
    private_dir(path.parent().unwrap()).await.unwrap();
    tokio::fs::File::create(path)
        .await
        .unwrap()
        .set_len(size)
        .await
        .unwrap();
}

async fn artifact_fixture() -> (tempfile::TempDir, Controller, String, String, PathBuf) {
    let (fixture, controller) = fixture().await;
    let run = crate::config::id();
    let attempt = crate::config::id();
    let stage = controller.data.join("runs").join(&run);
    let environment = workspace::workload(&controller.state, &run).unwrap();
    for directory in [
        stage.join("workspace"),
        stage.join("home"),
        environment.join("tmp"),
        environment.join("data/tmp"),
        controller.data.join("runner-plans"),
    ] {
        private_dir(&directory).await.unwrap();
    }
    let plan = json!({
        "id": attempt, "runId": run, "backend": "native", "nodeLeaseRequired": true, "expires": null,
        "cwd": stage.join("workspace"), "projectRoot": stage.join("workspace"),
        "sandbox": "workspace-write", "args": [], "prompt": "fixture",
        "resources": { "cpu": 1, "memoryMiB": 128, "diskMiB": 128 },
        "imports": [
            { "source": stage.join("workspace"), "target": stage.join("workspace") },
            { "source": stage.join("home"), "target": "/home/node" }
        ]
    });
    atomic_write(
        &controller
            .data
            .join("runner-plans")
            .join(format!("{attempt}.json")),
        &serde_json::to_vec(&plan).unwrap(),
    )
    .await
    .unwrap();
    atomic_write(
        &controller.state.join("storage-policy.json"),
        &serde_json::to_vec(
            &storage::policy::for_node(&json!({"reserveMiB":64,"reservePercent":1})).unwrap(),
        )
        .unwrap(),
    )
    .await
    .unwrap();
    controller.active.lock().await.insert(
        attempt.clone(),
        Attempt {
            live_access: Arc::default(),
            run: run.clone(),
            expires: None,
            stop: CancellationToken::new(),
            started: true,
            protection: None,
            suspension: Arc::new(super::super::suspension::Suspension::new(
                &controller.state,
                &attempt,
            )),
        },
    );
    (fixture, controller, run, attempt, environment)
}

#[tokio::test]
async fn artifact_refuses_controller_filesystem_reserve_without_leaving_exports() {
    let (_fixture, controller, run, attempt, environment) = artifact_fixture().await;
    let source = environment.join("tmp/result");
    tokio::fs::write(&source, b"retained artifact")
        .await
        .unwrap();
    let (total, _) = storage::policy::physical_space(&controller.state).unwrap();
    let mut policy =
        storage::policy::for_node(&json!({"reserveMiB":64,"reservePercent":1})).unwrap();
    policy.reserve_mi_b = total / disk::MIB + 1;
    atomic_write(
        &controller.state.join("storage-policy.json"),
        &serde_json::to_vec(&policy).unwrap(),
    )
    .await
    .unwrap();
    let error = controller
        .artifact_snapshot(&attempt, json!({"runId":run,"path":"/tmp/result"}))
        .await
        .unwrap_err();
    assert_eq!(error.status, 507);
    assert!(!controller.state.join("exports").exists());
    assert_eq!(tokio::fs::read(source).await.unwrap(), b"retained artifact");
}

#[tokio::test]
async fn queued_live_routes_do_not_delay_close_or_admit_after_cancellation() {
    use std::{
        future::{Future, poll_fn},
        task::Poll,
    };

    for artifact in [true, false] {
        let (_fixture, controller, run, id, environment) = artifact_fixture().await;
        let project = crate::config::id();
        let target = environment.join("data/workspaces").join(&project);
        private_dir(&target).await.unwrap();
        tokio::fs::write(target.join("preserved"), b"existing project bytes")
            .await
            .unwrap();
        let plan = controller.plan(&id).await.unwrap();
        let (path, body) = if artifact {
            (
                format!("/runs/{id}/artifact"),
                json!({ "runId": run, "path": "/tmp/result" }),
            )
        } else {
            (
                format!("/runs/{id}/projects/{project}"),
                json!({
                    "runId": run,
                    "source": guest_data(&plan, &controller.data).join("runs").join(&run).join("workspace").join(&project),
                    "target": Path::new(text(&plan, "projectRoot")).join(&project),
                }),
            )
        };
        let unrelated = disk::lock(&controller.state).await.unwrap();
        let pending = route(controller.clone(), request(&path, &body));
        tokio::pin!(pending);
        // Poll the actual route into the global gate before closing. It
        // must not acquire this attempt's live-access guard while queued.
        let queued = poll_fn(|cx| Poll::Ready(pending.as_mut().poll(cx))).await;
        assert!(queued.is_pending());
        let live_access = {
            let active = controller.active.lock().await;
            let attempt = active.get(&id).unwrap();
            attempt.stop.cancel();
            attempt.live_access.clone()
        };
        let mut close = StorageClose::new(live_access);
        let closed = tokio::time::timeout(
            Duration::from_millis(250),
            close.finish(async { Ok(directory::Completion::Flushed) }),
        )
        .await;
        let still_held = crate::file_lock::exclusive(
            &controller.state.join("storage.lock"),
            "unrelated pool operation is still active",
        )
        .is_err();
        drop(unrelated);
        let rejected = tokio::time::timeout(Duration::from_secs(2), pending).await;
        assert_eq!(closed.unwrap().unwrap(), directory::Completion::Flushed);
        assert!(still_held);
        assert_eq!(rejected.unwrap().unwrap_err().status, 403);
        assert!(!controller.state.join("exports").exists());
        assert_eq!(
            tokio::fs::read(target.join("preserved")).await.unwrap(),
            b"existing project bytes"
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelled_artifact_request_drains_its_admitted_io_before_close() {
    assert_interrupted_artifact_drain(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn timed_out_artifact_request_drains_its_admitted_io_before_close() {
    assert_interrupted_artifact_drain(true).await;
}

async fn assert_interrupted_artifact_drain(request_timeout: bool) {
    let (_fixture, controller, run, id, environment) = artifact_fixture().await;
    let path = environment.join("tmp/result");
    tokio::fs::write(&path, b"preserved artifact bytes")
        .await
        .unwrap();
    let generation = disk::independent_storage_generation(&controller.state).unwrap();
    let (opening, release) = crate::artifacts::file::tests::delay_open(&path);
    let expire_request = Arc::new(Notify::new());
    let export = tokio::spawn({
        let controller = controller.clone();
        let id = id.clone();
        let expire_request = expire_request.clone();
        async move {
            let exporting = handler(
                State(controller),
                request(
                    &format!("/runs/{id}/artifact"),
                    &json!({ "runId": run, "path": "/tmp/result" }),
                ),
            );
            tokio::pin!(exporting);
            tokio::select! {
                result = &mut exporting => result,
                () = expire_request.notified() => {
                    // The real open is already blocked before this short
                    // HTTP deadline starts, so no scheduler timing is assumed.
                    tokio::time::timeout(Duration::from_millis(1), &mut exporting)
                        .await
                        .unwrap_or_else(|_| Err(Error::timeout("Synthetic request timeout.")))
                }
            }
        }
    });
    let opened = tokio::task::spawn_blocking(move || opening.recv_timeout(Duration::from_secs(5)))
        .await
        .unwrap();
    if opened.is_err() {
        let _ = release.send(());
    }
    opened.expect("artifact must reach its real blocking filesystem open");
    if request_timeout {
        expire_request.notify_one();
        assert_eq!(
            export.await.unwrap().unwrap_err().message,
            "Synthetic request timeout."
        );
    } else {
        export.abort();
        assert!(export.await.unwrap_err().is_cancelled());
    }
    controller
        .active
        .lock()
        .await
        .get(&id)
        .unwrap()
        .stop
        .cancel();
    let pool_available = crate::file_lock::exclusive(
        &controller.state.join("storage.lock"),
        "admitted filesystem work must not block other disks",
    )
    .is_ok();
    let entered = Arc::new(Notify::new());
    let live_access = controller
        .active
        .lock()
        .await
        .get(&id)
        .unwrap()
        .live_access
        .clone();
    let closing = tokio::spawn({
        let entered = entered.clone();
        async move {
            StorageClose::new(live_access)
                .finish(async {
                    entered.notify_one();
                    Ok(directory::Completion::Flushed)
                })
                .await
        }
    });
    let drained_too_early = tokio::time::timeout(Duration::from_millis(100), entered.notified())
        .await
        .is_ok();
    let generation_during_io = disk::independent_storage_generation(&controller.state);
    // Always release the actual blocking operation before an assertion.
    let _ = release.send(());
    let closed = tokio::time::timeout(Duration::from_secs(5), closing).await;
    assert!(
        pool_available,
        "request cancellation blocked the global pool despite isolated IO ownership"
    );
    assert!(
        !drained_too_early,
        "close raced an admitted filesystem open"
    );
    assert_eq!(
        closed.unwrap().unwrap().unwrap(),
        directory::Completion::Flushed
    );
    assert_eq!(
        tokio::fs::read(path).await.unwrap(),
        b"preserved artifact bytes"
    );
    assert_eq!(generation_during_io, None);
    assert_ne!(
        disk::independent_storage_generation(&controller.state).unwrap(),
        generation
    );
    assert_eq!(
        std::fs::read_dir(controller.state.join("exports"))
            .unwrap()
            .count(),
        0
    );
}

#[tokio::test]
async fn tmp_artifact_uses_the_ephemeral_path_and_rejects_redirects() {
    let (_fixture, controller, run, attempt, environment) = artifact_fixture().await;
    tokio::fs::write(environment.join("tmp/result"), b"actual temporary artifact")
        .await
        .unwrap();
    tokio::fs::write(environment.join("data/tmp/result"), b"wrong stale bytes")
        .await
        .unwrap();
    let response = route(
        controller.clone(),
        request(
            &format!("/runs/{attempt}/artifact"),
            &json!({ "runId": run, "path": "/tmp/result" }),
        ),
    )
    .await
    .unwrap();
    let bytes = axum::body::to_bytes(response.into_body(), 1024)
        .await
        .unwrap();
    assert_eq!(bytes.as_ref(), b"actual temporary artifact");
    std::os::unix::fs::symlink(
        environment.join("data/tmp/result"),
        environment.join("tmp/redirect"),
    )
    .unwrap();
    assert!(
        route(
            controller,
            request(
                &format!("/runs/{attempt}/artifact"),
                &json!({ "runId": run, "path": "/tmp/redirect" })
            )
        )
        .await
        .is_err()
    );
}

#[test]
fn delayed_artifact_keeps_health_leases_and_cancellation_responsive() {
    // Isolate the native tool bundle environment from parallel unit tests.
    let tools = tempfile::tempdir().unwrap();
    let bundle = tools.path().join("tools");
    std::fs::create_dir(&bundle).unwrap();
    std::fs::write(bundle.join("manifest.json"), b"{}").unwrap();
    std::fs::write(
        tools.path().join("release.json"),
        serde_json::to_vec(&json!({
            "runtimeId": crate::nodes::component_runtime(),
            "os": "linux", "arch": "x86_64"
        }))
        .unwrap(),
    )
    .unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "native::service::tests::delayed_artifact_control_child",
            "--ignored",
        ])
        .env("CAIRN_NATIVE_TOOLS", bundle)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
#[ignore = "isolated native tool bundle environment"]
fn delayed_artifact_control_child() {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (_fixture, controller, run, attempt, environment) = runtime.block_on(artifact_fixture());
    let path = environment.join("tmp/result");
    std::fs::write(&path, b"completed artifact").unwrap();
    let (opening, release) = crate::artifacts::file::tests::delay_open(&path);
    let exporting = controller.clone();
    let id = attempt.clone();
    let export = runtime.spawn(async move {
        handler(
            State(exporting),
            request(
                &format!("/runs/{id}/artifact"),
                &json!({ "runId": run, "path": "/tmp/result" }),
            ),
        )
        .await
    });
    let opened = opening.recv_timeout(Duration::from_secs(5));
    let physical_owner = crate::file_lock::exclusive(
        &controller.state.join("storage.lock"),
        "An isolated export must release the global pool",
    );
    let controls = controller.clone();
    let (progress, observed) = std::sync::mpsc::channel();
    let control = runtime.spawn(async move {
        let health = handler(
            State(controls.clone()),
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
        assert_eq!(health.status(), 200);
        let health: Value = serde_json::from_slice(
            &axum::body::to_bytes(health.into_body(), 100_000)
                .await
                .unwrap(),
        )
        .unwrap();
        assert_eq!(health["activeRuns"], 1);
        let lease = handler(
            State(controls.clone()),
            request(
                &format!("/runs/{attempt}/lease"),
                &json!({ "remainingMs": 60_000 }),
            ),
        )
        .await
        .unwrap();
        assert_eq!(lease.status(), 200);
        assert!(controls.leased(&attempt).await);
        // Exercise the same active-map cancellation and disk-abort path
        // without invoking privileged host systemd operations in a unit test.
        controls
            .active
            .lock()
            .await
            .get(&attempt)
            .unwrap()
            .stop
            .cancel();
        controls.abort_disk(&attempt).await.unwrap();
        let _ = progress.send(());
    });
    let responsive = observed.recv_timeout(Duration::from_secs(2));
    // Release the filesystem even when the old controller holds active.
    let _ = release.send(());
    let exported = runtime.block_on(export).unwrap();
    runtime.block_on(control).unwrap();
    opened.expect("The native artifact must reach its filesystem open");
    assert!(physical_owner.is_ok());
    drop(physical_owner);
    responsive.expect("Health, lease renewal and cancellation must finish during the delayed open");
    assert_eq!(exported.unwrap_err().status, 403);
    assert!(
        crate::file_lock::exclusive(&controller.state.join("storage.lock"), "Export finished",)
            .is_ok()
    );
    assert_eq!(
        std::fs::read_dir(controller.state.join("exports"))
            .unwrap()
            .count(),
        0
    );
}

#[tokio::test]
async fn native_disk_pool_charges_retained_conversations_archives_and_staging() {
    use std::os::unix::fs::MetadataExt;

    let (fixture, controller) = fixture().await;
    let first = crate::config::id();
    let second = crate::config::id();
    let retained = directory::view(&controller.state, &first)
        .unwrap()
        .workspace
        .join("model");
    let retained_bytes = 20 * disk::MIB;
    private_dir(retained.parent().unwrap()).await.unwrap();
    let mut model = tokio::fs::File::create(&retained).await.unwrap();
    // The native data pool charges allocated blocks, so a sparse file would
    // reserve no space in this fixture.
    model
        .write_all(&vec![0x5a; retained_bytes as usize])
        .await
        .unwrap();
    model.sync_all().await.unwrap();
    drop(model);
    let retained_allocated = tokio::fs::metadata(&retained).await.unwrap().blocks() * 512;
    assert!(retained_allocated > 0);

    let archive = controller.state.join("snapshots").join(crate::config::id());
    sparse(&archive.join("disk"), disk::MIB).await;
    atomic_write(&archive.join("run"), first.as_bytes())
        .await
        .unwrap();
    sparse(
        &controller.data.join("runs").join(&second).join("staging"),
        2 * disk::MIB,
    )
    .await;
    let fixture_control_bytes = tokio::fs::metadata(controller.data.join("runner-secret"))
        .await
        .unwrap()
        .len()
        + first.len() as u64;
    let expected_bytes = retained_allocated + 3 * disk::MIB + fixture_control_bytes;
    let expected_mib = expected_bytes.div_ceil(disk::MIB);
    let usage = controller.usage().await.unwrap();
    assert_eq!(usage["diskBytes"], expected_bytes);
    assert_eq!(usage["diskMiB"], expected_mib);
    controller.budget.lock().await.limits.disk_mi_b = expected_mib + 8;

    // A second 20 MiB conversation cannot consume the remaining shared pool.
    // The transfer checks the size frame before reading/writing its contents.
    let incoming = fixture.path().join("remote-source");
    sparse(&incoming.join("model"), retained_bytes).await;
    let receiving = tempfile::tempdir_in(controller.data.join("runs")).unwrap();
    let _owner = disk::lock(&controller.state).await.unwrap();
    let remaining = controller.disk_growth().await.unwrap();
    assert!(remaining > 0 && remaining < retained_bytes);
    let error = workspace::copy(&incoming, receiving.path(), remaining)
        .await
        .unwrap_err();
    assert!(error.message.contains("disk budget"), "{}", error.message);
    assert!(!receiving.path().join("model").exists());
    assert_eq!(
        tokio::fs::metadata(retained).await.unwrap().len(),
        retained_bytes
    );
    assert_eq!(controller.usage().await.unwrap(), usage);
}

#[tokio::test]
async fn private_socket_routes_ignore_a_spoofed_tcp_controller() {
    let (_root, controller) = fixture().await;
    let socket = controller.state.join("controller.sock");
    let listener = bind_controller(&socket).await.unwrap();
    let spoof = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", spoof.local_addr().unwrap());
    let router = Router::new().fallback(any(handler)).with_state(controller);
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let response = super::super::controller_client(&socket)
        .unwrap()
        .post(format!("{origin}/node-budget"))
        .bearer_auth("synthetic-private-controller-token")
        .json(&json!({
            "slots": 1,
            "limits": { "cpu": 1, "memoryMiB": 1024, "diskMiB": 1024 }
        }))
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
    assert_eq!(
        std::fs::metadata(&socket).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(50), spoof.accept())
            .await
            .is_err()
    );
    server.abort();
    let _ = server.await;
}

#[tokio::test]
async fn controller_socket_never_replaces_an_unrelated_file() {
    let (_root, controller) = fixture().await;
    let socket = controller.state.join("controller.sock");
    atomic_write(&socket, b"preserved owner data")
        .await
        .unwrap();
    assert!(bind_controller(&socket).await.is_err());
    assert_eq!(
        tokio::fs::read(socket).await.unwrap(),
        b"preserved owner data"
    );
}

#[tokio::test]
async fn frozen_skill_copy_preserves_approved_executable_bits() {
    let root = tempfile::tempdir().unwrap();
    let (source, target) = (root.path().join("seed"), root.path().join("home"));
    private_dir(&source.join(".agents/skills/game/scripts"))
        .await
        .unwrap();
    private_dir(&target).await.unwrap();
    let relative = ".agents/skills/game/scripts/build";
    atomic_write(&source.join(relative), b"#!/bin/sh\nexit 0\n")
        .await
        .unwrap();
    tokio::fs::set_permissions(
        source.join(relative),
        std::fs::Permissions::from_mode(0o700),
    )
    .await
    .unwrap();
    atomic_write(
        &source.join(".agents/skills/game/SKILL.md"),
        b"Use the build script",
    )
    .await
    .unwrap();
    install_home(&source, &target).await.unwrap();
    assert_eq!(
        tokio::fs::metadata(target.join(relative))
            .await
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        tokio::fs::metadata(target.join(".agents/skills/game/SKILL.md"))
            .await
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert!(
        tokio::process::Command::new(target.join(relative))
            .status()
            .await
            .unwrap()
            .success()
    );
}

#[tokio::test]
async fn private_controller_routes_require_the_node_credential() {
    let (_root, controller) = fixture().await;
    for (method, path) in [
        ("POST", "/node-budget"),
        ("GET", "/exclusive"),
        ("POST", "/exclusive/acquire"),
        ("POST", "/exclusive/release"),
    ] {
        let response = route(
            controller.clone(),
            Request::builder()
                .method(method)
                .uri(path)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap_err();
        assert_eq!(response.status, 401);
    }
}

#[tokio::test]
async fn native_mode_final_write_failure_reports_unconfirmed_privileges() {
    let (_root, controller) = fixture().await;
    let target = json!({ "mode": "administrator", "generation": crate::config::id() });
    {
        let mut mode = controller.mode.lock().await;
        *mode = mode.pending(mode::request(target.clone()).unwrap());
    }
    private_dir(&controller.state.join(mode::FILE))
        .await
        .unwrap();
    let applied = mode::State::applied(mode::request(target.clone()).unwrap());
    // Exercise final acknowledgement persistence without invoking host sudo.
    assert!(controller.persist_mode(&applied).await.is_err());
    let state = controller.mode.lock().await.clone();
    let observed = json!(state);
    assert_eq!(observed["status"], "failed");
    assert_eq!(
        observed["mode"], "protected",
        "Never publish an undurable applied mode"
    );
    assert_eq!(observed["target"], target);
    assert!(!text(&observed, "error").is_empty());
    assert!(mode::check_plan(&state, &json!({})).is_err());
    assert!(mode::check_plan(&state, &json!({ "nativeMode": target })).is_err());
}

#[tokio::test]
async fn native_mode_persistence_failure_blocks_previously_leased_plans() {
    let (_root, controller) = fixture().await;
    let run = crate::config::id();
    let attempt = crate::config::id();
    let stage = controller.data.join("runs").join(&run);
    for directory in [
        stage.join("workspace"),
        stage.join("home"),
        controller.data.join("runner-plans"),
    ] {
        private_dir(&directory).await.unwrap();
    }
    let plan = json!({
        "id": attempt, "runId": run, "backend": "native", "nodeLeaseRequired": true, "expires": null,
        "cwd": stage.join("workspace"), "projectRoot": stage.join("workspace"),
        "sandbox": "workspace-write", "args": [], "prompt": "fixture",
        "resources": { "cpu": 1, "memoryMiB": 128, "diskMiB": 128 },
        "imports": [
            { "source": stage.join("workspace"), "target": stage.join("workspace") },
            { "source": stage.join("home"), "target": "/home/node" }
        ]
    });
    atomic_write(
        &controller
            .data
            .join("runner-plans")
            .join(format!("{attempt}.json")),
        &serde_json::to_vec(&plan).unwrap(),
    )
    .await
    .unwrap();
    controller
        .leases
        .lock()
        .await
        .insert(attempt.clone(), crate::nodes::boot_ms() + 60000);
    controller.plan(&attempt).await.unwrap();
    mode::check_plan(&*controller.mode.lock().await, &plan).unwrap();
    // A directory at the state-file destination guarantees an atomic rename
    // failure on this disposable fixture, before any host sudo operation.
    private_dir(&controller.state.join(mode::FILE))
        .await
        .unwrap();
    let request = json!({ "mode": "administrator", "generation": crate::config::id() });
    assert!(controller.change_mode(request.clone()).await.is_err());
    let state = json!(*controller.mode.lock().await);
    assert_eq!(state["status"], "failed");
    assert!(!text(&state, "error").is_empty());
    assert_eq!(state["target"], request);
    let error = controller.start(&attempt).await.unwrap_err();
    assert_eq!(error.status, 409);
    assert!(error.message.contains("privilege generation"), "{error:?}");
    assert!(controller.active.lock().await.is_empty());
}

#[tokio::test]
async fn expired_or_stopped_attempts_cannot_start_or_regain_a_lease() {
    let (_root, controller) = fixture().await;
    let attempt = crate::config::id();
    assert_eq!(controller.start(&attempt).await.unwrap_err().status, 409);
    atomic_write(&controller.file(&attempt, "stopped"), b"1")
        .await
        .unwrap();
    let error = route(
        controller.clone(),
        request(
            &format!("/runs/{attempt}/lease"),
            &json!({ "remainingMs": 60000 }),
        ),
    )
    .await
    .unwrap_err();
    assert_eq!(error.status, 409);
    assert!(!controller.leased(&attempt).await);
}

#[tokio::test]
async fn pending_disk_retirement_refuses_startup_before_activation() {
    let (_fixture, controller) = fixture().await;
    let (run, attempt, _) = busy_disk_fixture(&controller).await;
    let stage = controller.data.join("runs").join(&run);
    let workspace = stage.join("workspace");
    let home = stage.join("home");
    let plans = controller.data.join("runner-plans");
    for directory in [&workspace, &home, &plans] {
        private_dir(directory).await.unwrap();
    }
    let plan = json!({
        "id": attempt, "runId": run, "backend": "native", "nodeLeaseRequired": true,
        "cwd": workspace, "projectRoot": workspace, "sandbox": "workspace-write",
        "args": [], "prompt": "fixture", "expires": null,
        "resources": { "cpu": 1, "memoryMiB": 128, "diskMiB": 128 },
        "imports": [
            { "source": workspace, "target": workspace },
            { "source": home, "target": "/home/node" },
        ],
    });
    atomic_write(
        &plans.join(format!("{attempt}.json")),
        &serde_json::to_vec(&plan).unwrap(),
    )
    .await
    .unwrap();

    let victim = crate::config::id();
    let retirement = crate::config::id();
    let held = crate::file_lock::exclusive(&controller.state.join("storage.lock"), "fixture owner")
        .unwrap();
    let starting = tokio::spawn(route(
        controller.clone(),
        request(&format!("/runs/{attempt}"), &Value::Null),
    ));
    tokio::time::timeout(Duration::from_secs(2), async {
        while crate::file_lock::exclusive(
            &controller.state.join("storage-foreground.lock"),
            "fixture admission probe",
        )
        .is_ok()
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let deleting = tokio::spawn(route(
        controller.clone(),
        request(
            &format!("/disks/{victim}/delete"),
            &json!({ "retirementId": retirement }),
        ),
    ));
    let error = tokio::time::timeout(Duration::from_secs(2), starting)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(error.status, 503);
    assert_eq!(
        error.code.as_deref(),
        Some(crate::nodes::disk_capacity::NATIVE_DISK_RETIRING)
    );

    // A new start queued behind the serialization mutex still receives proof
    // from the retirement intent, before it can take either lock.
    let admission = controller.admission.lock().await;
    let error = tokio::time::timeout(
        Duration::from_secs(2),
        route(
            controller.clone(),
            request(&format!("/runs/{attempt}"), &Value::Null),
        ),
    )
    .await
    .unwrap()
    .unwrap_err();
    assert_eq!(error.status, 503);
    assert_eq!(
        error.code.as_deref(),
        Some(crate::nodes::disk_capacity::NATIVE_DISK_RETIRING)
    );
    assert!(!controller.active.lock().await.contains_key(&attempt));
    assert!(!controller.file(&attempt, "active").exists());
    assert!(!deleting.is_finished());

    drop(admission);
    drop(held);
    let response = deleting.await.unwrap().unwrap();
    assert_eq!(response.status(), 200);
    let body = axum::body::to_bytes(response.into_body(), 4096)
        .await
        .unwrap();
    let receipt: Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(receipt["retirementId"], retirement);
    assert_eq!(receipt["deleted"], true);
    assert_eq!(*controller.disk_retirements.borrow(), 0);
}

#[tokio::test]
async fn native_retirement_retries_attempt_cleanup_before_persisting_its_receipt() {
    for bad_log in [true, false] {
        let (_fixture, controller) = fixture().await;
        let (run, attempt, retirement) = (
            crate::config::id(),
            crate::config::id(),
            crate::config::id(),
        );
        tokio::fs::write(controller.file(&attempt, "run"), run.as_bytes())
            .await
            .unwrap();
        for extension in ["active", "vm.json", "lease", "terminal"] {
            tokio::fs::write(
                controller.file(&attempt, extension),
                b"private attempt metadata",
            )
            .await
            .unwrap();
        }
        let roots = controller.state.join("roots");
        private_dir(&roots).await.unwrap();
        let directory = roots.join(&attempt);
        if bad_log {
            private_dir(&directory).await.unwrap();
            tokio::fs::write(directory.join("provider-home"), b"old private home")
                .await
                .unwrap();
            private_dir(&controller.file(&attempt, "log"))
                .await
                .unwrap();
        } else {
            tokio::fs::write(&directory, b"transient wrong file type")
                .await
                .unwrap();
        }
        let path = format!("/disks/{run}/delete");
        let body = json!({ "retirementId":retirement });
        assert!(
            route(controller.clone(), request(&path, &body))
                .await
                .is_err()
        );
        let receipt = controller
            .state
            .join("disk-retirements")
            .join(&run)
            .join(&retirement);
        assert!(
            !receipt.exists(),
            "failed cleanup was permanently acknowledged"
        );
        assert_eq!(
            tokio::fs::read_to_string(controller.file(&attempt, "run"))
                .await
                .unwrap(),
            run,
            "failed cleanup lost its retry ownership"
        );
        if bad_log {
            tokio::fs::remove_dir(controller.file(&attempt, "log"))
                .await
                .unwrap();
        } else {
            tokio::fs::remove_file(&directory).await.unwrap();
        }
        assert_eq!(
            route(controller.clone(), request(&path, &body))
                .await
                .unwrap()
                .status(),
            200
        );
        assert!(receipt.exists());
        assert!(!directory.exists());
        for extension in ["active", "vm.json", "run", "log", "lease", "terminal"] {
            assert!(
                !controller.file(&attempt, extension).exists(),
                "retired attempt retained {extension}"
            );
        }
        assert!(controller.file(&attempt, "stopped").exists());
    }
}

#[tokio::test]
async fn identified_native_retirement_preserves_a_shared_manager_namespace() {
    let (_fixture, controller) = fixture().await;
    let run = crate::config::id();
    let old = workspace::directory(&controller.state, &run).unwrap();
    private_dir(&old.join("data")).await.unwrap();
    tokio::fs::write(old.join("data/old.txt"), b"old disk")
        .await
        .unwrap();
    let manager = controller.data.join("runs").join(&run);
    private_dir(&manager).await.unwrap();
    tokio::fs::write(
        manager.join(crate::conversation_deletion::retired::MANAGER_NAMESPACE),
        b"manager",
    )
    .await
    .unwrap();
    tokio::fs::write(manager.join("new.txt"), b"new remote environment")
        .await
        .unwrap();
    let path = format!("/disks/{run}/delete");
    assert_eq!(
        route(controller.clone(), request(&path, &json!({})))
            .await
            .unwrap_err()
            .status,
        409
    );
    assert!(old.join("data/old.txt").exists());
    route(
        controller,
        request(&path, &json!({ "retirementId":crate::config::id() })),
    )
    .await
    .unwrap();
    assert!(!old.join("data").exists());
    assert_eq!(
        tokio::fs::read(manager.join("new.txt")).await.unwrap(),
        b"new remote environment"
    );
}

#[tokio::test]
async fn late_retirement_retry_preserves_the_next_native_environment() {
    let (_fixture, controller) = fixture().await;
    let run = crate::config::id();
    let retirement = crate::config::id();
    let root = workspace::directory(&controller.state, &run).unwrap();
    private_dir(&root.join("data")).await.unwrap();
    tokio::fs::write(root.join("data/old"), b"old environment")
        .await
        .unwrap();
    let path = format!("/disks/{run}/delete");
    let body = json!({ "retirementId": retirement });
    let held = disk::lock(&controller.state).await.unwrap();
    let mut late = Box::pin(route(controller.clone(), request(&path, &body)));
    assert!(futures_util::poll!(&mut late).is_pending());
    drop(held);
    // Leave the original waiter descheduled while its retry overtakes it.
    let acknowledged = route(controller.clone(), request(&path, &body))
        .await
        .unwrap();
    assert_eq!(acknowledged.status(), 200);
    std::fs::create_dir_all(root.join("data")).unwrap();
    std::fs::write(root.join("data/new"), b"next environment").unwrap();
    assert_eq!(late.await.unwrap().status(), 200);
    assert_eq!(
        std::fs::read(root.join("data/new")).unwrap(),
        b"next environment"
    );
    // Reopen the durable receipt before attempting ownership of an
    // environment that is now executing.
    let _active = crate::file_lock::exclusive(&root.join("owner.lock"), "active").unwrap();
    let repeated = route(controller.clone(), request(&path, &body))
        .await
        .unwrap();
    assert_eq!(repeated.status(), 200);
    assert_eq!(
        std::fs::read(root.join("data/new")).unwrap(),
        b"next environment"
    );
}

#[tokio::test]
async fn retirement_waits_for_the_conversations_staging_writer() {
    let (_root, controller) = fixture().await;
    let run = crate::config::id();
    let stage = controller.data.join("runs").join(&run);
    private_dir(&stage).await.unwrap();
    tokio::fs::write(stage.join("seed"), b"pending staging")
        .await
        .unwrap();
    let writer = disk::lock_staging(&controller.state, &run).await.unwrap();
    let deletion = || {
        request(
            &format!("/disks/{run}/delete"),
            &json!({ "permanentlyDeleted": true }),
        )
    };

    let error = route(controller.clone(), deletion()).await.unwrap_err();
    assert!(error.is_conflict());
    assert!(stage.join("seed").is_file());

    drop(writer);
    route(controller, deletion()).await.unwrap();
    assert!(!stage.exists());
}

#[tokio::test]
async fn deleting_a_managed_workspace_does_not_follow_its_symlink_or_remove_unrelated_files() {
    let (_root, controller) = fixture().await;
    let outside = tempfile::tempdir().unwrap();
    tokio::fs::write(outside.path().join("keep"), b"owner files")
        .await
        .unwrap();
    let run = crate::config::id();
    let directory = workspace::directory(&controller.state, &run).unwrap();
    private_dir(&directory).await.unwrap();
    std::os::unix::fs::symlink(outside.path(), directory.join("data")).unwrap();
    let docker_runtime = directory.join("docker-runtime");
    let mirror = docker_runtime.join("runtime/mounts/fixture/source");
    tokio::fs::create_dir_all(&mirror).await.unwrap();
    tokio::fs::create_dir_all(docker_runtime.join("rootlesskit"))
        .await
        .unwrap();
    std::os::unix::fs::symlink(outside.path(), mirror.join("outside")).unwrap();
    tokio::fs::write(docker_runtime.join("rootlesskit/child_pid"), b"123")
        .await
        .unwrap();
    tokio::fs::write(directory.join("unrelated"), b"preserved")
        .await
        .unwrap();
    let stage = controller.data.join("runs").join(&run);
    tokio::fs::create_dir_all(&stage).await.unwrap();
    tokio::fs::write(stage.join("scratch"), b"retained bytes")
        .await
        .unwrap();
    for _ in 0..2 {
        let response = route(
            controller.clone(),
            request(
                &format!("/disks/{run}/delete"),
                &json!({ "permanentlyDeleted": true }),
            ),
        )
        .await
        .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let receipt: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(receipt["deleted"], true);
        assert!(receipt["poolStamp"].is_object());
        assert!(!stage.exists());
    }
    assert_eq!(
        tokio::fs::read(outside.path().join("keep")).await.unwrap(),
        b"owner files"
    );
    assert!(!directory.join("data").exists());
    assert!(!docker_runtime.exists());
    assert!(directory.join("unrelated").exists());
}

#[tokio::test]
async fn native_budget_supports_six_slots_and_rejects_invalid_capacities() {
    let (_root, controller) = fixture().await;
    route(
        controller.clone(),
        request(
            "/node-budget",
            &json!({ "slots": 6, "limits": { "cpu": 1, "memoryMiB": 1024, "diskMiB": 1024 } }),
        ),
    )
    .await
    .unwrap();
    assert_eq!(controller.budget.lock().await.slots, 6);
    for slots in [json!(0), json!(4097), json!(1.5), json!(null)] {
        assert!(
            route(
                controller.clone(),
                request(
                    "/node-budget",
                    &json!({
                        "slots": slots, "limits": { "cpu": 1, "memoryMiB": 1024, "diskMiB": 1024 }
                    })
                )
            )
            .await
            .is_err()
        );
    }
    assert_eq!(controller.budget.lock().await.slots, 6);
}

#[tokio::test]
async fn replacement_slot_refusal_seals_and_receipts_the_exact_attempt() {
    use crate::background_jobs::controller::{
        NATIVE_RECOVERY_REFUSAL_FILE, native_recovery_refusal,
    };

    let (_root, controller) = fixture().await;
    controller.budget.lock().await.slots = 0;
    let (run, attempt, turn) = (
        crate::config::id(),
        crate::config::id(),
        crate::config::id(),
    );
    let stage = controller.data.join("runs").join(&run);
    for directory in [
        stage.join("workspace"),
        stage.join("home"),
        controller.data.join("runner-plans"),
    ] {
        private_dir(&directory).await.unwrap();
    }
    let clock = crate::nodes::disk_capacity::PoolStamp::capture().unwrap();
    let plan = json!({
        "id": attempt, "runId": run, "backend": "native", "nodeLeaseRequired": true,
        "expires": null,
        "cwd": stage.join("workspace"), "projectRoot": stage.join("workspace"),
        "sandbox": "workspace-write", "args": [], "prompt": "fixture",
        "resources": { "cpu": 1, "memoryMiB": 128, "diskMiB": 128 },
        "imports": [
            { "source": stage.join("workspace"), "target": stage.join("workspace") },
            { "source": stage.join("home"), "target": "/home/node" }
        ],
        "turnId": turn,
        "nativeRecoveryBeforeBootMs": clock.boot_ms + 30_000,
        "nativeRecoveryBootId": clock.boot_id,
    });
    let path = controller
        .data
        .join("runner-plans")
        .join(format!("{attempt}.json"));
    atomic_write(&path, plan.to_string().as_bytes())
        .await
        .unwrap();
    controller.plan(&attempt).await.unwrap();
    controller
        .record_native_no_start(&attempt, &turn)
        .await
        .unwrap();
    controller
        .leases
        .lock()
        .await
        .insert(attempt.clone(), clock.boot_ms + 30_000);

    assert_eq!(
        controller.start(&attempt).await.unwrap_err().message,
        crate::nodes::disk_capacity::NATIVE_SLOT_OCCUPIED
    );
    let receipt = native_recovery_refusal(
        &controller.file(&attempt, NATIVE_RECOVERY_REFUSAL_FILE),
        &attempt,
        &turn,
    )
    .await
    .unwrap()
    .unwrap();
    assert!(receipt.capacity);
    controller
        .record_native_no_start(&attempt, &turn)
        .await
        .unwrap();
    assert!(
        native_recovery_refusal(
            &controller.file(&attempt, NATIVE_RECOVERY_REFUSAL_FILE),
            &attempt,
            &turn,
        )
        .await
        .unwrap()
        .unwrap()
        .capacity
    );
    controller.budget.lock().await.slots = 1;
    assert_eq!(
        controller.start(&attempt).await.unwrap_err().message,
        "Attempt has already stopped."
    );

    // A previous launch may have left the active map during cleanup without
    // a final exit. Disk retirement must not claim this turn never started.
    tokio::fs::remove_file(controller.file(&attempt, "stopped"))
        .await
        .unwrap();
    tokio::fs::remove_file(controller.file(&attempt, NATIVE_RECOVERY_REFUSAL_FILE))
        .await
        .unwrap();
    atomic_write(&controller.file(&attempt, "run"), run.as_bytes())
        .await
        .unwrap();
    let _retirement = PendingDiskRetirement::begin(&controller.disk_retirements);
    assert_eq!(
        controller.start(&attempt).await.unwrap_err().message,
        "Attempt has already stopped."
    );
    assert!(
        native_recovery_refusal(
            &controller.file(&attempt, NATIVE_RECOVERY_REFUSAL_FILE),
            &attempt,
            &turn,
        )
        .await
        .unwrap()
        .is_none()
    );
}

#[tokio::test]
async fn controller_enforces_all_configured_slots_before_preparing_an_attempt() {
    let (_root, controller) = fixture().await;
    controller.budget.lock().await.slots = 6;
    let attempt = crate::config::id();
    controller
        .leases
        .lock()
        .await
        .insert(attempt.clone(), crate::nodes::boot_ms() + 60000);
    for _ in 0..5 {
        controller.active.lock().await.insert(
            crate::config::id(),
            Attempt {
                live_access: Arc::default(),
                run: crate::config::id(),
                expires: None,
                stop: CancellationToken::new(),
                started: true,
                protection: None,
                suspension: Arc::new(super::super::suspension::Suspension::new(
                    &controller.state,
                    &attempt,
                )),
            },
        );
    }
    // Five occupied slots still admit a sixth attempt as far as plan loading.
    assert_ne!(controller.start(&attempt).await.unwrap_err().status, 503);
    let existing = crate::config::id();
    controller.active.lock().await.insert(
        existing.clone(),
        Attempt {
            live_access: Arc::default(),
            run: crate::config::id(),
            expires: None,
            stop: CancellationToken::new(),
            started: true,
            protection: None,
            suspension: Arc::new(super::super::suspension::Suspension::new(
                &controller.state,
                &attempt,
            )),
        },
    );
    assert_eq!(controller.start(&attempt).await.unwrap_err().status, 503);
    // Retrying an existing attempt never consumes a second slot.
    controller.start(&existing).await.unwrap();
    controller.active.lock().await.remove(&existing);
    assert_ne!(controller.start(&attempt).await.unwrap_err().status, 503);
}

#[test]
fn build_parallelism_respects_the_grant_and_shared_node_capacity() {
    let budget = |cpu| Budget {
        slots: 8,
        limits: crate::nodes::Resources {
            cpu,
            ..Default::default()
        },
    };
    let plan = |cpu| json!({ "resources": { "cpu": cpu } });
    assert_eq!(build_jobs(&plan(32), &budget(32)), 4);
    assert_eq!(build_jobs(&plan(2), &budget(32)), 2);
    assert_eq!(build_jobs(&plan(2), &budget(2)), 1);
}
