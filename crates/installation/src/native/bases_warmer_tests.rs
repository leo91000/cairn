//! Spare selection on the disposable project-quota pool. Every case drives the
//! production queue through the same catalogue request the connector sends.
use super::{
    bases::*,
    bases_warmer::Warmer,
    capacity::Capacity,
    disk,
    spares::{self, SpareUse},
};
use crate::{project_archives::Archive, skills::private_dir};
use serde_json::{Value, json};
use std::{io::Write, os::unix::fs::MetadataExt, path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

const DISK_MIB: u64 = 256;

struct Node {
    _root: tempfile::TempDir,
    bases: Bases,
    capacity: Arc<Mutex<Capacity>>,
    warmer: Arc<Warmer>,
    budget: Arc<Mutex<Value>>,
    stop: CancellationToken,
}

impl Node {
    async fn new() -> Self {
        assert_eq!(
            std::env::var("CAIRN_NATIVE_DISPOSABLE_HOST").as_deref(),
            Ok("1")
        );
        assert_eq!(unsafe { libc::geteuid() }, 0);
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::WARN)
            .with_test_writer()
            .try_init();
        let state = PathBuf::from(std::env::var_os("CAIRN_NATIVE_QUOTA_TEST_STATE").unwrap());
        super::quota::require(&state).unwrap();

        let root = tempfile::tempdir().unwrap();
        let bases = Bases {
            data: root.path().join("data"),
            state,
            identity: (0, 0),
            build_fixture: BuildFixture::Real,
        };
        private_dir(&bases.data.join("project-archives"))
            .await
            .unwrap();
        let budget = json!({
            "nativeModeProtocol": 1,
            "slots": 4,
            "limits": { "cpu": 2, "memoryMiB": 1024, "diskMiB": 65536 },
        });
        for (name, value) in [
            ("native-accounting.json", json!({ "data": bases.data })),
            (
                "storage-policy.json",
                json!({ "reserveMiB": 64, "reservePercent": 1 }),
            ),
            (crate::microvm::budget::FILE, budget.clone()),
        ] {
            super::atomic_write(
                &bases.state.join(name),
                &serde_json::to_vec(&value).unwrap(),
            )
            .await
            .unwrap();
        }

        let capacity = Arc::new(Mutex::new(Capacity::default()));
        Self {
            _root: root,
            warmer: Arc::new(Warmer::new(capacity.clone())),
            capacity,
            bases,
            budget: Arc::new(Mutex::new(budget)),
            stop: CancellationToken::new(),
        }
    }

    fn project(&self, files: usize, revision: &str) -> Archive {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated)
            .compression_level(Some(1));
        let project_id = crate::config::id();
        let mut logical_bytes = 0;
        for index in 0..files {
            // Realistic trees have small directories and mostly small files.
            if index % 16 == 0 {
                zip.add_directory(format!("{}/", index / 16), options)
                    .unwrap();
            }
            zip.start_file(format!("{}/{index}", index / 16), options)
                .unwrap();
            let contents = format!("{project_id}{revision}{index}\n").repeat(24);
            zip.write_all(contents.as_bytes()).unwrap();
            logical_bytes += contents.len() as u64;
        }
        let bytes = zip.finish().unwrap().into_inner();
        let hash = blake3::hash(&bytes).to_hex().to_string();
        std::fs::write(
            self.bases
                .data
                .join("project-archives")
                .join(format!("{hash}.zip")),
            &bytes,
        )
        .unwrap();
        Archive {
            project_id,
            revision: "a".repeat(40),
            origin_hash: None,
            key: "b".repeat(64),
            hash,
            bytes: bytes.len() as u64,
            logical_bytes,
        }
    }

    async fn catalogue(&self, archives: &[Archive]) {
        self.request(json!({ "archives": archives, "diskMiB": DISK_MIB, "individual": true }))
            .await;
    }

    async fn used(&self, archive: &Archive) {
        self.request(json!({ "archives": [archive], "diskMiB": DISK_MIB }))
            .await;
    }

    async fn request(&self, request: Value) {
        self.warmer
            .enqueue(
                self.bases.clone(),
                request,
                self.budget.clone(),
                self.stop.clone(),
            )
            .await
            .unwrap();
    }

    async fn miss(&self, archive: &Archive) -> SpareUse {
        let archives = std::slice::from_ref(archive);
        self.warmer
            .miss(&self.bases, archives, DISK_MIB)
            .await
            .unwrap()
    }

    /// Promise everything except `mib` to a running conversation.
    async fn leave_room(&self, mib: u64) {
        let state = &self.bases.state;
        disk::use_active_allowances(state).await.unwrap();
        let mut capacity = self.capacity.lock().await;
        let room = super::service::background_headroom(
            &self.bases.data,
            state,
            &capacity,
            65536 * disk::MIB,
            &crate::storage::policy::Policy::default(),
        )
        .unwrap();
        capacity.register(
            &crate::config::id(),
            &crate::config::id(),
            room - mib * disk::MIB,
        );
    }

    async fn settle(&self) {
        tokio::time::timeout(Duration::from_secs(120), self.warmer.wait_idle())
            .await
            .expect("background preparation did not settle");
    }

    fn inode(&self, archive: &Archive) -> Option<u64> {
        let key = self
            .bases
            .key(std::slice::from_ref(archive), DISK_MIB)
            .unwrap();
        spares::ready_inode(&self.bases.state, &key).unwrap()
    }

    fn inodes(&self, archives: &[Archive]) -> Vec<Option<u64>> {
        archives.iter().map(|archive| self.inode(archive)).collect()
    }

    /// The controller path from an admitted plan to a mounted workspace.
    async fn start(&self, archive: &Archive) -> (Duration, bool) {
        let expected = self.inode(archive);
        let state = &self.bases.state;
        let (run, attempt) = (crate::config::id(), crate::config::id());
        let plan = json!({
            "id": attempt, "runId": run, "runtimeId": "a".repeat(40),
            "resources": { "diskMiB": DISK_MIB },
            "nativeProjectArchives": [archive],
            "storage": { "owner": run, "policy": { "reserveMiB": 64, "reservePercent": 1 } }
        });
        let begin = std::time::Instant::now();
        assert!(self.bases.initialize(&plan, &self.stop).await.unwrap());
        let mut mounted = super::directory::mount(state, &run, &plan, &self.stop)
            .await
            .unwrap();
        super::directory::initialize(state, &run, &plan, DISK_MIB * disk::MIB)
            .await
            .unwrap();
        let elapsed = begin.elapsed();

        let workload = super::workspace::workload(state, &run).unwrap();
        let claimed = expected == Some(std::fs::metadata(&workload).unwrap().ino());
        let project = workload.join("data/workspaces").join(&archive.project_id);
        assert!(project.join("0/0").is_file());
        let control = super::workspace::directory(state, &run).unwrap();
        std::fs::write(control.join("attempt"), &attempt).unwrap();
        mounted.close().await.unwrap();
        drop(mounted);
        super::directory::delete(state, &run).await.unwrap();
        (elapsed, claimed)
    }

    async fn finish(self) {
        self.stop.cancel();
        self.settle().await;
        spares::discard_unclaimed(&self.bases.state, None)
            .await
            .unwrap();
        self.bases.trim(0, u64::MAX, None).await.unwrap();
        for name in [
            "native-accounting.json",
            "storage-policy.json",
            "native-active-allowances-only",
            crate::microvm::budget::FILE,
        ] {
            let _ = std::fs::remove_file(self.bases.state.join(name));
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires scripts/ci/qualify-native-quota.mjs on its dedicated disposable filesystem"]
async fn kernel_every_catalogue_project_keeps_a_stable_spare() {
    let node = Node::new().await;
    let projects: Vec<_> = (0..6).map(|_| node.project(32, "first")).collect();
    node.catalogue(&projects).await;
    node.settle().await;
    let first = node.inodes(&projects);

    // The connector repeats its catalogue every 30 seconds.
    for _ in 0..3 {
        node.catalogue(&projects).await;
        node.settle().await;
    }
    let repeated = node.inodes(&projects);
    node.finish().await;

    assert!(
        first.iter().all(Option::is_some),
        "every project fits, so every project needs a spare: {first:?}"
    );
    assert_eq!(first, repeated, "ready spares must not rotate");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires scripts/ci/qualify-native-quota.mjs on its dedicated disposable filesystem"]
async fn kernel_small_node_repeats_the_size_of_its_last_start() {
    const STARTED_MIB: u64 = 8192;
    let node = Node::new().await;
    node.budget.lock().await["limits"]["diskMiB"] = json!(2 * STARTED_MIB);
    let first = node.project(32, "first");
    let ready = |archive: &Archive| {
        let archives = std::slice::from_ref(archive);
        let key = node.bases.key(archives, STARTED_MIB).unwrap();
        spares::ready_inode(&node.bases.state, &key).unwrap()
    };
    let catalogue = async |archive: &Archive| {
        node.request(json!({
            "archives": [archive],
            "diskMiB": CATALOGUE_MIB,
            "individual": true,
        }))
        .await;
        node.settle().await;
    };

    catalogue(&first).await;
    let unknown = ready(&first);
    node.request(json!({ "archives": [first], "diskMiB": STARTED_MIB }))
        .await;
    node.settle().await;
    let started = ready(&first);

    // The base replaces a lost spare even after its archive left the cache.
    spares::discard_unclaimed(&node.bases.state, None)
        .await
        .unwrap();
    std::fs::remove_file(first.path(&node.bases.data)).unwrap();
    catalogue(&first).await;
    let restored = ready(&first);

    let second = Archive {
        project_id: first.project_id.clone(),
        ..node.project(32, "second")
    };
    catalogue(&second).await;
    let moved = ready(&second);
    node.finish().await;
    assert_eq!(unknown, None, "no start told this node a size that fits");
    assert!(started.is_some() && restored.is_some() && moved.is_some());
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires scripts/ci/qualify-native-quota.mjs on its dedicated disposable filesystem"]
async fn kernel_active_conversation_does_not_stop_spare_preparation() {
    let node = Node::new().await;
    disk::use_active_allowances(&node.bases.state)
        .await
        .unwrap();
    node.capacity
        .lock()
        .await
        .register(&crate::config::id(), &crate::config::id(), 64 * disk::MIB);
    let projects: Vec<_> = (0..3).map(|_| node.project(32, "first")).collect();
    node.catalogue(&projects).await;

    let ready = async {
        while node.inodes(&projects).iter().any(Option::is_none) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    };
    let prepared = tokio::time::timeout(Duration::from_secs(45), ready)
        .await
        .is_ok();
    node.finish().await;
    assert!(
        prepared,
        "an active grant with ample free space must not stop preparation"
    );
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires scripts/ci/qualify-native-quota.mjs on its dedicated disposable filesystem"]
async fn kernel_claimed_and_outdated_spares_are_replaced_alone() {
    let node = Node::new().await;
    let mut projects: Vec<_> = (0..3).map(|_| node.project(32, "first")).collect();
    node.catalogue(&projects).await;
    node.settle().await;
    let first = node.inodes(&projects);
    assert!(first.iter().all(Option::is_some), "{first:?}");

    // As the controller does: note the claim, then warm after submission.
    let key = node.bases.key(&projects[..1], DISK_MIB).unwrap();
    node.warmer.claimed(&key);
    let (_, claimed) = node.start(&projects[0]).await;
    assert!(claimed);
    assert_eq!(node.miss(&projects[0]).await, SpareUse::Claimed);
    node.used(&projects[0]).await;
    node.settle().await;
    let replaced = node.inodes(&projects);
    assert!(replaced[0].is_some());
    assert_eq!(replaced[1..], first[1..]);

    let old = projects[1].clone();
    projects[1] = Archive {
        project_id: old.project_id.clone(),
        ..node.project(32, "second")
    };
    assert_eq!(node.miss(&projects[1]).await, SpareUse::RevisionMismatch);
    node.catalogue(&projects).await;
    node.settle().await;
    let moved = node.inodes(&projects);
    assert!(moved[1].is_some());
    assert_eq!((moved[0], moved[2]), (replaced[0], replaced[2]));
    assert_eq!(node.inode(&old), None, "the previous revision is retired");

    // A start pinned to that revision keeps its base but gets no spare.
    let old_key = node
        .bases
        .key(std::slice::from_ref(&old), DISK_MIB)
        .unwrap();
    node.warmer.claimed(&old_key);
    node.used(&old).await;
    node.settle().await;
    assert_eq!(node.inode(&old), None);
    assert_eq!(node.miss(&old).await, SpareUse::RevisionMismatch);
    assert_eq!(node.inodes(&projects), moved);

    // A set can start with a revision that the catalogue does not list yet.
    let newest = Archive {
        project_id: projects[1].project_id.clone(),
        ..node.project(32, "third")
    };
    let set = [newest.clone(), projects[2].clone()];
    let key = node.bases.key(&set, DISK_MIB).unwrap();
    let ready = || spares::ready_inode(&node.bases.state, &key).unwrap();
    node.request(json!({ "archives": set, "diskMiB": DISK_MIB }))
        .await;
    node.settle().await;
    assert_eq!(ready(), None);
    projects[1] = newest;
    node.catalogue(&projects).await;
    node.settle().await;
    assert!(ready().is_some());
    node.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires scripts/ci/qualify-native-quota.mjs on its dedicated disposable filesystem"]
async fn kernel_scarce_room_goes_to_used_projects_without_rotation() {
    let node = Node::new().await;
    let projects: Vec<_> = (0..4).map(|_| node.project(32, "first")).collect();
    // A quarter of this room holds two spares of just over 16 MiB each.
    node.leave_room(150).await;
    let ready = |inodes: &[Option<u64>]| -> Vec<usize> {
        (0..inodes.len())
            .filter(|index| inodes[*index].is_some())
            .collect()
    };
    node.catalogue(&projects).await;
    node.settle().await;
    let first = node.inodes(&projects);
    assert_eq!(ready(&first), [0, 1]);
    node.catalogue(&projects).await;
    node.settle().await;
    assert_eq!(node.inodes(&projects), first);

    // One started project replaces one never started project, not both.
    node.used(&projects[3]).await;
    node.settle().await;
    let used = node.inodes(&projects);
    assert_eq!(ready(&used).len(), 2, "{used:?}");
    assert!(used[3].is_some());
    node.catalogue(&projects).await;
    node.settle().await;
    assert_eq!(node.inodes(&projects), used);

    // A later grant leaves less than both spares hold. The used one stays.
    node.leave_room(24).await;
    node.catalogue(&projects).await;
    node.settle().await;
    let shrunk = node.inodes(&projects);
    assert_eq!(ready(&shrunk), [3]);
    assert_eq!(shrunk[3], used[3]);
    node.finish().await;
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires scripts/ci/qualify-native-quota.mjs on its dedicated disposable filesystem"]
async fn kernel_ready_spares_do_not_hide_the_backing_of_active_grants() {
    let node = Node::new().await;
    let state = &node.bases.state;
    let (run, attempt) = (crate::config::id(), crate::config::id());
    let control = super::workspace::directory(state, &run).unwrap();
    let workload = super::workspace::workload(state, &run).unwrap();
    private_dir(&control).await.unwrap();
    private_dir(&workload).await.unwrap();
    super::quota::prepare(state, &workload, 256 * disk::MIB)
        .await
        .unwrap();
    std::fs::write(control.join("attempt"), &attempt).unwrap();
    let mut file = std::fs::File::create(workload.join("build")).unwrap();
    let chunk: Vec<u8> = (0..disk::MIB).map(|byte| byte as u8).collect();
    for _ in 0..128 {
        file.write_all(&chunk).unwrap();
    }
    file.sync_all().unwrap();

    let pool = super::workspace::data_root(state);
    let backed = || {
        let used = disk::pool_usage(&pool).unwrap();
        let free = crate::storage::policy::physical_space(&pool).unwrap().1;
        let active = std::iter::once((attempt.clone(), run.clone()));
        super::quota::exclusive_usage(state, active, used, |_, _| {})
            .unwrap()
            .expect("the active project is matched")
            .backed_bytes(used, free)
    };
    let projects: Vec<_> = (0..3).map(|_| node.project(2000, "first")).collect();
    node.catalogue(&projects).await;
    node.settle().await;
    assert!(node.inodes(&projects).iter().all(Option::is_some));

    let with_sharing = backed();
    let shared = spares::forget_sharing(state);
    let without = backed();
    drop(file);
    std::fs::remove_file(control.join("attempt")).unwrap();
    super::quota::retire(&control).await.unwrap();
    node.finish().await;

    // Each project has 2,000 files of one block.
    assert!(shared >= 3 * 2000 * 4096, "{shared}");
    assert_eq!(with_sharing, without + shared);
}

/// Foreground work on the pool while a 45,000 file project is prepared.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "measurement; requires a dedicated disposable filesystem of at least 12 GiB"]
async fn measure_foreground_latency_during_preparation() {
    let node = Node::new().await;
    let projects = [node.project(45000, "first")];
    let pool = super::workspace::data_root(&node.bases.state);
    let sample = || async {
        let begin = std::time::Instant::now();
        let gate = disk::lock(&node.bases.state).await.unwrap();
        let gate_ms = begin.elapsed().as_secs_f64() * 1000.0;
        drop(gate);
        let begin = std::time::Instant::now();
        let mut file = std::fs::File::create(pool.join("latency-probe")).unwrap();
        file.write_all(&[7; 4096]).unwrap();
        file.sync_all().unwrap();
        (gate_ms, begin.elapsed().as_secs_f64() * 1000.0)
    };
    let summary = |mut values: Vec<f64>| {
        values.sort_by(f64::total_cmp);
        let at = |share: usize| values[(values.len() - 1) * share / 100];
        json!({ "count": values.len(), "p50": at(50), "p95": at(95), "max": at(100) })
    };
    let mut rows = Vec::new();
    for preparing in [false, true] {
        let begin = std::time::Instant::now();
        if preparing {
            node.catalogue(&projects).await;
        }
        let (mut gates, mut writes) = (Vec::new(), Vec::new());
        while begin.elapsed() < Duration::from_secs(20)
            && (!preparing || node.inode(&projects[0]).is_none())
        {
            let (gate, write) = sample().await;
            gates.push(gate);
            writes.push(write);
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        rows.push(json!({
            "preparing": preparing, "seconds": begin.elapsed().as_secs_f64(),
            "spareReady": node.inode(&projects[0]).is_some(),
            "gateMs": summary(gates), "write4KiBMs": summary(writes),
        }));
    }
    println!("{}", json!(rows));
    std::fs::remove_file(pool.join("latency-probe")).unwrap();
    node.finish().await;
}

/// First starts for every eligible project, after repeated catalogues. Run it
/// alone on a pool of at least 12 GiB, on the base and on the candidate.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "measurement; requires a dedicated disposable filesystem of at least 12 GiB"]
async fn measure_first_starts_across_the_catalogue() {
    let node = Node::new().await;
    let sizes = [4700, 45000, 500, 500, 500, 500];
    let projects: Vec<_> = sizes
        .iter()
        .map(|files| node.project(*files, "first"))
        .collect();
    let pool = super::workspace::data_root(&node.bases.state);
    let free = || crate::storage::policy::physical_space(&pool).unwrap().1;
    let mut samples = Vec::new();
    let empty = free();
    let mut prepared = empty;
    for round in 0..3 {
        for _ in 0..2 {
            node.catalogue(&projects).await;
            node.settle().await;
        }
        if round == 0 {
            prepared = free();
        }
        for (index, archive) in projects.iter().enumerate().take(2) {
            let (elapsed, claimed) = node.start(archive).await;
            samples.push(json!({
                "round": round, "files": sizes[index], "claimed": claimed,
                "startMs": elapsed.as_secs_f64() * 1000.0,
            }));
        }
    }
    let spares = node.inodes(&projects).iter().flatten().count();
    println!(
        "{}",
        json!({
            "samples": samples, "readySpares": spares,
            "poolBytesForBasesAndSpares": empty.saturating_sub(prepared),
            "kernel": std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap().trim(),
        })
    );
    node.finish().await;
}
