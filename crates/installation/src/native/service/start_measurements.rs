//! First starts of one project from a locally cached archive, through the
//! controller's admission, mount and file preparation. Measurement output
//! belongs in the PR, never in git. Run it alone, on the base and on the
//! candidate.
use super::*;
use crate::project_archives::Archive;
use rand::{RngCore, SeedableRng};
use std::{io::Write, time::Instant};

const DISK_MIB: u64 = 32768;

/// Contents of one synthetic project. As in a real archive, text is deflated
/// and Git packs, which do not compress, are stored.
struct Shape {
    name: &'static str,
    files: usize,
    file_bytes: usize,
    packs: &'static [usize],
}

const MIB: usize = 1 << 20;

const SHAPES: [Shape; 3] = [
    Shape {
        name: "small",
        files: 4_700,
        file_bytes: 12 * 1024,
        packs: &[40 * MIB],
    },
    Shape {
        name: "many-files",
        files: 44_000,
        file_bytes: 2_600,
        packs: &[340 * MIB],
    },
    Shape {
        name: "large",
        files: 42_000,
        file_bytes: 24 * 1024,
        packs: &[
            1100 * MIB,
            180 * MIB,
            90 * MIB,
            60 * MIB,
            30 * MIB,
            30 * MIB,
            30 * MIB,
        ],
    },
];

fn pack(index: usize) -> String {
    format!(".git/objects/pack/pack-{index}.pack")
}

fn project(data: &Path, shape: &Shape) -> Archive {
    let mut random = rand::rngs::StdRng::seed_from_u64(42);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .compression_level(Some(1));
    let directory = data.join("project-archives");
    std::fs::create_dir_all(&directory).unwrap();
    let building = directory.join("building");
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&building)
        .unwrap();
    let mut zip = zip::ZipWriter::new(std::io::BufWriter::new(file));
    let mut logical_bytes = 0;
    let mut noise = vec![0; shape.file_bytes / 4];
    for index in 0..shape.files {
        if index % 8 == 0 {
            zip.add_directory(format!("{}/", index / 8), options)
                .unwrap();
        }
        zip.start_file(format!("{}/{index}", index / 8), options)
            .unwrap();
        random.fill_bytes(&mut noise);
        let line = format!("let value_{index} = compute(input, {index});\n");
        let mut contents = noise.clone();
        contents.extend(line.repeat(shape.file_bytes / line.len()).into_bytes());
        contents.truncate(shape.file_bytes);
        zip.write_all(&contents).unwrap();
        logical_bytes += contents.len() as u64;
    }
    let mut chunk = vec![0; MIB];
    for directory in [".git/", ".git/objects/", ".git/objects/pack/"] {
        zip.add_directory(directory, options).unwrap();
    }
    let stored =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (index, bytes) in shape.packs.iter().enumerate() {
        zip.start_file(pack(index), stored).unwrap();
        for _ in 0..bytes / MIB {
            random.fill_bytes(&mut chunk);
            zip.write_all(&chunk).unwrap();
        }
        logical_bytes += *bytes as u64;
    }
    zip.finish()
        .unwrap()
        .into_inner()
        .unwrap()
        .sync_all()
        .unwrap();

    let mut hash = blake3::Hasher::new();
    hash.update_reader(std::fs::File::open(&building).unwrap())
        .unwrap();
    let hash = hash.finalize().to_hex().to_string();
    let bytes = std::fs::metadata(&building).unwrap().len();
    std::fs::rename(&building, directory.join(format!("{hash}.zip"))).unwrap();
    Archive {
        project_id: crate::config::id(),
        revision: "a".repeat(40),
        origin_hash: None,
        key: "b".repeat(64),
        hash,
        bytes,
        logical_bytes,
    }
}

async fn stage(controller: &Controller, archive: &Archive) -> (String, Value) {
    let (run, id) = (crate::config::id(), crate::config::id());
    let stage = controller.data.join("runs").join(&run);
    let (workspaces, home) = (stage.join("workspaces"), stage.join("home"));
    private_dir(&workspaces).await.unwrap();
    private_dir(&home).await.unwrap();
    private_dir(&stage.join("project-archives")).await.unwrap();
    tokio::fs::hard_link(
        archive.path(&controller.data),
        stage
            .join("project-archives")
            .join(format!("{}.zip", archive.project_id)),
    )
    .await
    .unwrap();
    let plan = json!({
        "id": id, "runId": run, "runtimeId": "a".repeat(40), "expires": null,
        "projectRoot": workspaces,
        "imports": [{ "source": workspaces, "target": workspaces }],
        "resources": { "diskMiB": DISK_MIB },
        "nativeProjectArchives": [archive],
        "storage": { "owner": run, "policy": { "reserveMiB": 64, "reservePercent": 1 } },
    });
    atomic_write(&controller.file(&id, "log"), b"")
        .await
        .unwrap();
    controller
        .leases
        .lock()
        .await
        .insert(id.clone(), crate::nodes::boot_ms() + 3_600_000);
    (id, plan)
}

struct Started {
    id: String,
    run: String,
    from_base: bool,
    /// Whether later starts knew about this one while it expanded its archives.
    known: bool,
    milliseconds: f64,
    mounted: Arc<directory::Handle>,
}

/// What `start_observed` and `execute` do from admission to prepared files.
async fn start(controller: Controller, id: String, plan: Value) -> Started {
    let begin = Instant::now();
    let observation = controller.bootstrap.begin(&id);
    let trace = observation.trace();
    let run = text(&plan, "runId").to_owned();
    trace.phase(Phase::StorageAdmission);
    let gate = disk::lock(&controller.state).await.unwrap();
    trace.phase(Phase::PoolAccounting);
    let space = controller
        .check_preparation_space(&plan, true)
        .await
        .unwrap();
    let pool = workspace::data_root(&controller.state);
    let preparation = disk::Preparation::reserve_on(&controller.state, &id, space.incoming, &pool)
        .await
        .unwrap();
    trace.phase(Phase::WorkspaceOwnership);
    let owner = Arc::new(
        workspace::execution_ownership(&controller.state, &run)
            .await
            .unwrap(),
    );
    let gate = if space.spare.is_some() {
        Some(gate)
    } else {
        drop(gate);
        None
    };
    let (usage, observed) = space.usage_sample;
    let ready_usage = space
        .spare
        .is_some()
        .then_some((usage.total.saturating_add(space.incoming), observed));
    let stop = CancellationToken::new();
    let (from_base, mounted, expanding) = controller
        .mount_after_release_observed(
            &id,
            &plan,
            &stop,
            Duration::from_secs(600),
            &trace,
            Some(owner),
            Some(&preparation),
            gate,
        )
        .await
        .unwrap();
    let mounted = Arc::new(directory::Handle::new(mounted));
    let storage = crate::native::identity::Identity::storage((
        controller.identity.uid,
        controller.identity.gid,
    ));
    let data = directory::view(&controller.state, &run).unwrap().data;
    let wanted = expanding.is_some();
    // Hold the files back to see that this start is still known by then.
    let held = mounted.ingress.clone().lock_owned().await;
    let mut files = std::pin::pin!(controller.prepare_files(
        plan,
        storage.clone(),
        storage,
        from_base,
        data,
        mounted.clone(),
        trace,
        stop,
        preparation,
        ready_usage,
        expanding,
    ));
    let early = tokio::time::timeout(Duration::ZERO, &mut files).await;
    assert!(early.is_err());
    let known = controller.base_warmer.wanted() > 0;
    assert!(known || !wanted);
    drop(held);
    files.await.unwrap();
    observation.submitted();
    Started {
        known,
        id,
        run,
        from_base,
        milliseconds: begin.elapsed().as_secs_f64() * 1000.0,
        mounted,
    }
}

fn cpu_ms() -> f64 {
    [libc::RUSAGE_SELF, libc::RUSAGE_CHILDREN]
        .into_iter()
        .map(|who| {
            let mut usage = std::mem::MaybeUninit::<libc::rusage>::zeroed();
            assert_eq!(unsafe { libc::getrusage(who, usage.as_mut_ptr()) }, 0);
            let usage = unsafe { usage.assume_init() };
            (usage.ru_utime.tv_sec + usage.ru_stime.tv_sec) as f64 * 1000.0
                + (usage.ru_utime.tv_usec + usage.ru_stime.tv_usec) as f64 / 1000.0
        })
        .sum()
}

/// Peak resident memory since the last call, without child processes.
fn peak_rss_mib() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let peak = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|line| line.split_whitespace().next())
        .unwrap()
        .parse::<u64>()
        .unwrap();
    std::fs::write("/proc/self/clear_refs", "5").unwrap();
    peak / 1024
}

/// Bytes the pool's block device has completed writing.
fn device_written(pool: &Path) -> u64 {
    use std::os::unix::fs::MetadataExt;
    let device = std::fs::metadata(pool).unwrap().dev();
    let (major, minor) = (libc::major(device), libc::minor(device));
    let stat = std::fs::read_to_string(format!("/sys/dev/block/{major}:{minor}/stat")).unwrap();
    stat.split_whitespace()
        .nth(6)
        .unwrap()
        .parse::<u64>()
        .unwrap()
        * 512
}

async fn scenario(
    controller: &Controller,
    archive: &Archive,
    name: &str,
    starts: usize,
    prepared: bool,
    warming: bool,
) -> Value {
    let bases = controller.bases();
    let archives = std::slice::from_ref(archive);
    let policy = storage::policy::Policy::default();
    if prepared {
        let limit = controller.disk_limit().await;
        bases
            .warm(
                archives,
                DISK_MIB,
                limit,
                &policy,
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(bases.lookup(archives, DISK_MIB).await.unwrap().is_some());
    }
    let pool = workspace::data_root(&controller.state);
    let mut staged = Vec::new();
    for _ in 0..starts {
        staged.push(stage(controller, archive).await);
    }
    unsafe { libc::sync() };
    peak_rss_mib();
    let allocated = disk::pool_usage(&pool).unwrap();
    let written = device_written(&pool);
    let cpu = cpu_ms();
    let begin = Instant::now();
    if warming {
        // As the connector does when it has staged archives without a base.
        let request = json!({ "archives": archives, "diskMiB": DISK_MIB });
        let budget = controller.budget.clone();
        controller
            .base_warmer
            .enqueue(bases.clone(), request, budget, controller.stop.clone())
            .await
            .unwrap();
    }
    let mut running = tokio::task::JoinSet::new();
    for (id, plan) in staged {
        running.spawn(start(controller.clone(), id, plan));
    }
    let mut started = running.join_all().await;
    let makespan = begin.elapsed().as_secs_f64() * 1000.0;
    controller.base_warmer.wait_idle().await;
    let cpu = cpu_ms() - cpu;
    let memory = peak_rss_mib();
    unsafe { libc::sync() };
    let written = device_written(&pool) - written;
    let allocated = disk::pool_usage(&pool).unwrap().saturating_sub(allocated);

    started.sort_by(|left, right| left.milliseconds.total_cmp(&right.milliseconds));
    let mut phases = Vec::new();
    for entry in &started {
        let snapshot = controller.bootstrap.get(&entry.id).unwrap();
        let mut value = serde_json::to_value(snapshot).unwrap();
        let mut costs = serde_json::Map::new();
        for phase in value["phases"].as_array_mut().unwrap() {
            if phase["elapsedMs"].as_u64().unwrap() >= 20 {
                costs.insert(
                    phase["phase"].as_str().unwrap().to_owned(),
                    phase["elapsedMs"].take(),
                );
            }
        }
        phases.push(costs);
    }
    let sample = json!({
        "scenario": name, "starts": starts,
        "startMs": started.iter().map(|entry| entry.milliseconds.round()).collect::<Vec<_>>(),
        "fromBase": started.iter().filter(|entry| entry.from_base).count(),
        "makespanMs": makespan.round(), "cpuMs": cpu.round(), "peakRssMiB": memory,
        "writtenMiB": written >> 20, "allocatedMiB": allocated >> 20,
        "phasesMs": phases,
    });
    for entry in started {
        delete(controller, entry).await;
    }
    sample
}

async fn disposable_controller() -> (tempfile::TempDir, Controller) {
    assert_eq!(
        std::env::var("CAIRN_NATIVE_DISPOSABLE_HOST").as_deref(),
        Ok("1")
    );
    assert_eq!(unsafe { libc::geteuid() }, 0);
    let state = PathBuf::from(std::env::var_os("CAIRN_NATIVE_QUOTA_TEST_STATE").unwrap());
    crate::native::quota::require(&state).unwrap();

    let (root, mut controller) = tests::fixture().await;
    controller.state = state.clone();
    let budget = crate::microvm::budget::Budget {
        slots: 8,
        limits: crate::nodes::Resources {
            cpu: 8,
            memory_mi_b: 8192,
            disk_mi_b: 524_288,
        },
    };
    let record = budget_record(&budget);
    controller.budget = Arc::new(Mutex::new(budget));
    for (name, value) in [
        ("native-accounting.json", json!({ "data": controller.data })),
        (
            "storage-policy.json",
            json!({ "reserveMiB": 64, "reservePercent": 1 }),
        ),
        (crate::microvm::budget::FILE, record),
    ] {
        atomic_write(&state.join(name), &serde_json::to_vec(&value).unwrap())
            .await
            .unwrap();
    }
    (root, controller)
}

fn leave_pool(controller: &Controller) {
    for name in [
        "native-accounting.json",
        "storage-policy.json",
        crate::microvm::budget::FILE,
    ] {
        std::fs::remove_file(controller.state.join(name)).unwrap();
    }
}

async fn delete(controller: &Controller, started: Started) {
    started.mounted.mount.lock().await.close().await.unwrap();
    drop(started.mounted);
    let control = workspace::directory(&controller.state, &started.run).unwrap();
    atomic_write(&control.join("attempt"), started.id.as_bytes())
        .await
        .unwrap();
    directory::delete(&controller.state, &started.run)
        .await
        .unwrap();
}

/// Every directory, file and link with its owner, mode and contents.
fn tree(root: &Path) -> std::collections::BTreeMap<PathBuf, (u32, u32, u32, Vec<u8>)> {
    use std::os::unix::{ffi::OsStringExt, fs::MetadataExt};
    let mut entries = std::collections::BTreeMap::new();
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        let metadata = std::fs::symlink_metadata(&path).unwrap();
        let contents = if metadata.is_dir() {
            let children = std::fs::read_dir(&path).unwrap();
            pending.extend(children.map(|child| child.unwrap().path()));
            Vec::new()
        } else if metadata.is_symlink() {
            std::fs::read_link(&path)
                .unwrap()
                .into_os_string()
                .into_vec()
        } else {
            std::fs::read(&path).unwrap()
        };
        entries.insert(
            path.strip_prefix(root).unwrap().to_owned(),
            (metadata.uid(), metadata.gid(), metadata.mode(), contents),
        );
    }
    entries
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "requires scripts/ci/qualify-native-quota.mjs on its dedicated disposable filesystem"]
async fn kernel_simultaneous_first_starts_share_one_base_and_no_file() {
    let (_root, controller) = disposable_controller().await;
    let shape = Shape {
        name: "tiny",
        files: 200,
        file_bytes: 4096,
        packs: &[2 * MIB],
    };
    let archive = project(&controller.data, &shape);
    let pool = workspace::data_root(&controller.state);
    let reflink = crate::native::quota::reflink(&std::fs::File::open(&pool).unwrap()).unwrap();

    // The first start of a node also finds no directory for its bases.
    let bases = pool.join(crate::native::bases::POOL_DIRECTORY);
    if bases.exists() {
        std::fs::remove_dir(&bases).unwrap();
    }
    let begin = |plan: (String, Value)| start(controller.clone(), plan.0, plan.1);
    let (lone, left, right, late) = (
        stage(&controller, &archive).await,
        stage(&controller, &archive).await,
        stage(&controller, &archive).await,
        stage(&controller, &archive).await,
    );
    let lone = begin(lone).await;
    assert_eq!((lone.from_base, lone.known), (false, reflink));
    assert_eq!(controller.base_warmer.wanted(), 0);
    let first = controller.base_warmer.want(std::slice::from_ref(&archive));
    let (left, right) = tokio::join!(begin(left), begin(right));
    drop(first);
    assert_eq!((left.from_base, right.from_base), (reflink, reflink));

    let project = |started: &Started| {
        workspace::workload(&controller.state, &started.run)
            .unwrap()
            .join("data/workspaces")
            .join(&archive.project_id)
    };
    let original = tree(&project(&left));
    assert_eq!(original.len(), 1 + 200 + 200 / 8 + 3 + 1);
    assert_eq!(tree(&project(&right)), original);
    assert_eq!(tree(&project(&lone)), original);
    for (path, (uid, gid, ..)) in &original {
        assert_eq!((*uid, *gid), (65534, 65534), "{}", path.display());
    }

    // Each conversation owns its files, and is charged for all of them.
    std::fs::write(project(&left).join(pack(0)), b"changed").unwrap();
    std::fs::remove_file(project(&left).join("0/0")).unwrap();
    assert_eq!(tree(&project(&right)), original);
    let workload = workspace::workload(&controller.state, &right.run).unwrap();
    assert!(crate::native::quota::usage(&workload).unwrap() >= archive.logical_bytes);
    let late = begin(late).await;
    assert_eq!(late.from_base, reflink);
    assert_eq!(tree(&project(&late)), original);

    let archives = std::slice::from_ref(&archive);
    // As after a restart: the recorded digest describes the published files.
    let key = controller.bases().key(archives, DISK_MIB).unwrap();
    crate::native::bases::forget_verification(&key);
    let base = controller.bases().lookup(archives, DISK_MIB).await.unwrap();
    assert_eq!(base.is_some(), reflink);
    if reflink {
        // Nor does a base with an owner that nobody gave it.
        let file = controller.bases().contents(&key).join("workspaces");
        let file = file.join(&archive.project_id).join(pack(0));
        std::os::unix::fs::lchown(file, Some(1), None).unwrap();
        crate::native::bases::forget_verification(&key);
        let base = controller.bases().lookup(archives, DISK_MIB).await.unwrap();
        assert!(base.is_none());
    }
    for started in [lone, left, right, late] {
        delete(&controller, started).await;
    }

    // No base can be built once the cache has lost the archive. Each start
    // still holds its own link to it and expands that one privately.
    let archive = Archive {
        project_id: crate::config::id(),
        ..archive
    };
    let (left, right) = (
        stage(&controller, &archive).await,
        stage(&controller, &archive).await,
    );
    std::fs::remove_file(archive.path(&controller.data)).unwrap();
    let first = controller.base_warmer.want(std::slice::from_ref(&archive));
    let (left, right) = tokio::join!(begin(left), begin(right));
    drop(first);
    for started in [left, right] {
        assert!(!started.from_base);
        let workload = workspace::workload(&controller.state, &started.run).unwrap();
        let files = workload.join("data/workspaces").join(&archive.project_id);
        assert_eq!(tree(&files), original);
        assert!(crate::native::quota::usage(&workload).unwrap() >= archive.logical_bytes);
        delete(&controller, started).await;
    }
    let archives = std::slice::from_ref(&archive);
    let base = controller.bases().lookup(archives, DISK_MIB).await.unwrap();
    assert!(base.is_none());
    controller.bases().trim(0, u64::MAX, None).await.unwrap();
    leave_pool(&controller);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "measurement; requires a dedicated disposable filesystem of at least 24 GiB"]
async fn measure_first_starts_of_one_project() {
    let selected = std::env::var("CAIRN_MEASURED_SHAPES").unwrap_or_else(|_| "small".into());
    let trials: usize =
        std::env::var("CAIRN_MEASURED_TRIALS").map_or(3, |trials| trials.parse().unwrap());
    let (_root, controller) = disposable_controller().await;
    println!(
        "{}",
        json!({
            "kernel": std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap().trim(),
            "cpus": std::thread::available_parallelism().unwrap().get(),
            "pool": crate::native::quota::describe(&controller.state).unwrap(),
        })
    );
    for shape in SHAPES
        .iter()
        .filter(|shape| selected.split(',').any(|name| name == shape.name))
    {
        let archive = project(&controller.data, shape);
        println!(
            "{}",
            json!({
                "shape": shape.name,
                "files": shape.files + shape.files.div_ceil(8) + 3 + shape.packs.len(),
                "logicalMiB": archive.logical_bytes >> 20, "zipMiB": archive.bytes >> 20,
            })
        );
        for trial in 0..trials {
            for (name, starts, prepared, warming) in [
                ("cold", 1, false, false),
                ("cold", 4, false, false),
                ("warming", 1, false, true),
                ("warming", 2, false, true),
                ("warming", 4, false, true),
                ("prepared", 1, true, false),
                ("prepared", 4, true, false),
            ] {
                let mut sample =
                    scenario(&controller, &archive, name, starts, prepared, warming).await;
                sample["shape"] = shape.name.into();
                sample["trial"] = trial.into();
                println!("{sample}");
                crate::native::spares::discard_unclaimed(&controller.state)
                    .await
                    .unwrap();
                controller.bases().trim(0, u64::MAX, None).await.unwrap();
            }
        }
        std::fs::remove_file(archive.path(&controller.data)).unwrap();
    }
    leave_pool(&controller);
}
