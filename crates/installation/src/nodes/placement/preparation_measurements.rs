//! Manager-side cost of starting a native run, through the production preparation path.
use super::inspect_preparation;
use crate::{
    config::Config, execution, plugins::run_credentials::RunCredentials, project_archives,
    service::Service,
};
use serde_json::{Value, json};
use std::{
    os::unix::fs::MetadataExt,
    path::Path,
    process::Command,
    sync::Arc,
    time::{Duration, Instant},
};

fn git(directory: &Path, args: &[&str]) {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
}

/// Source-like files: about half incompressible, 1 to 11 KiB, 20 per directory.
fn repository(root: &Path, files: usize) -> (std::path::PathBuf, std::path::PathBuf) {
    use rand::{Rng, RngCore, SeedableRng};
    let origin = root.join("origin");
    std::fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "-q", "-b", "main"]);
    let mut random = rand::rngs::StdRng::seed_from_u64(42);
    for index in 0..files {
        let directory = origin.join(format!("package-{}/source-{}", index / 400, index / 20));
        std::fs::create_dir_all(&directory).unwrap();
        let mut bytes = vec![b'x'; random.random_range(1024..11 * 1024)];
        let half = bytes.len() / 2;
        random.fill_bytes(&mut bytes[..half]);
        std::fs::write(directory.join(format!("file-{index}")), bytes).unwrap();
    }
    git(&origin, &["add", "."]);
    git(&origin, &["commit", "-qm", "seed"]);
    let source = root.join("source");
    std::fs::create_dir(&source).unwrap();
    git(&source, &["init", "-q"]);
    git(
        &source,
        &["remote", "add", "origin", origin.to_str().unwrap()],
    );
    (origin, source)
}

fn tree(path: &Path) -> (u64, u64) {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return (0, 0);
    };
    let mut total = (metadata.blocks() * 512, 1);
    // An archive pin shares the cache's extents.
    if metadata.is_file() && metadata.nlink() > 1 {
        total.0 = 0;
    }
    if metadata.is_dir() {
        for entry in std::fs::read_dir(path).unwrap() {
            let child = tree(&entry.unwrap().path());
            total.0 += child.0;
            total.1 += child.1;
        }
    }
    total
}

fn written() -> u64 {
    storage_io("write_bytes: ")
}

/// Bytes this process and its reaped children moved to or from storage.
fn storage_io(field: &str) -> u64 {
    std::fs::read_to_string("/proc/self/io")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix(field))
        .unwrap()
        .parse()
        .unwrap()
}

fn cpu_ms() -> i64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    assert_eq!(
        unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) },
        0
    );
    let usage = unsafe { usage.assume_init() };
    (usage.ru_utime.tv_sec + usage.ru_stime.tv_sec) * 1000
        + (usage.ru_utime.tv_usec + usage.ru_stime.tv_usec) / 1000
}

fn ms(duration: Duration) -> f64 {
    (duration.as_secs_f64() * 10_000.0).round() / 10.0
}

struct Start {
    prepare: Duration,
    inspect: Duration,
    offer: Duration,
    archive: String,
    chat: String,
    project_root: std::path::PathBuf,
}

async fn start(s: Arc<Service>, project: Value) -> Start {
    let chat = crate::config::id();
    let project_id = project["id"].clone();
    let mut run = json!({
        "chatId": chat,
        "snapshot": {
            "agent": {
                "provider": "codex",
                "access": { "backend": "native", "sandbox": "workspace-write", "nodes": null },
            },
            "projects": [project],
            "task": { "projectId": project_id },
            "skills": [],
        },
    });
    let started = Instant::now();
    let prepared = execution::prepare_execution(
        &run,
        &s.config,
        &RunCredentials::default(),
        None,
        Some(&crate::config::id()),
    )
    .await
    .unwrap();
    let prepare = started.elapsed();
    let prepared = serde_json::to_value(prepared).unwrap();
    run["workspaces"] = prepared["workspaces"].clone();

    let root = s.config.data_dir.join("runs").join(&chat);
    let started = Instant::now();
    inspect_preparation(&root, &prepared, &run).await.unwrap();
    let inspect = started.elapsed();
    let started = Instant::now();
    let archives = project_archives::run_archives(&s, &run, &root, &prepared)
        .await
        .unwrap()
        .unwrap();
    Start {
        prepare,
        inspect,
        offer: started.elapsed(),
        archive: archives[0].hash.clone(),
        chat,
        project_root: prepared["projectRoot"].as_str().unwrap().into(),
    }
}

async fn case(s: &Arc<Service>, project: &Value, name: &str, starts: usize) {
    let runs = s.config.data_dir.join("runs");
    let (before, cpu, started) = (written(), cpu_ms(), Instant::now());
    let handles: Vec<_> = (0..starts)
        .map(|_| tokio::spawn(start(s.clone(), project.clone())))
        .collect();
    let mut samples = Vec::new();
    for handle in handles {
        samples.push(handle.await.unwrap());
    }
    let elapsed = started.elapsed();
    let (cpu, dirtied) = (cpu_ms() - cpu, written() - before);
    assert!(
        samples
            .iter()
            .all(|sample| sample.archive == samples[0].archive)
    );
    let (allocated, entries) = tree(&runs);
    println!(
        "{}",
        json!({
            "case": name,
            "wallMs": ms(elapsed),
            "prepareMs": samples.iter().map(|s| ms(s.prepare)).collect::<Vec<_>>(),
            "placementInspectMs": samples.iter().map(|s| ms(s.inspect)).collect::<Vec<_>>(),
            "archiveOfferMs": samples.iter().map(|s| ms(s.offer)).collect::<Vec<_>>(),
            "processCpuMs": cpu,
            "processWriteBytes": dirtied,
            "runTreeAllocatedBytes": allocated,
            "runTreeEntries": entries,
        })
    );
    std::fs::remove_dir_all(&runs).unwrap();
    std::fs::create_dir(&runs).unwrap();
}

/// A reader that needs the files of a project held as its archive.
async fn expansion(s: &Arc<Service>, project: &Value) {
    let sample = start(s.clone(), project.clone()).await;
    let root = s.config.data_dir.join("runs").join(&sample.chat);
    let (before, cpu, started) = (written(), cpu_ms(), Instant::now());
    project_archives::materialize(
        s,
        &sample.chat,
        &sample.project_root,
        project["id"].as_str().unwrap(),
    )
    .await
    .unwrap();
    println!(
        "{}",
        json!({
            "case": "expand on demand",
            "wallMs": ms(started.elapsed()),
            "processCpuMs": cpu_ms() - cpu,
            "processWriteBytes": written() - before,
            "runTreeEntries": tree(&root).1,
        })
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "manual measurement"]
async fn measure_native_manager_preparation() {
    for files in [4_700, 45_500] {
        let root = tempfile::tempdir().unwrap();
        let (origin, source) = repository(root.path(), files);
        let config: Config = serde_json::from_value(json!({
            "dataDir": root.path().join("data"), "home": root.path().join("home"),
            "workspaceRoots": [root.path()], "publicUrl": "http://localhost:4310",
            "host": "127.0.0.1", "port": 0, "codexBin": "unused", "concurrency": 1,
            "logger": false, "workerEnabled": false, "runnerUrl": "",
        }))
        .unwrap();
        let codex = root.path().join("home/.codex");
        std::fs::create_dir_all(&codex).unwrap();
        std::fs::write(codex.join("cairn-managed-auth"), "1").unwrap();
        let s = Service::new(config).await.unwrap();
        std::fs::create_dir_all(s.config.data_dir.join("runs")).unwrap();
        let project = json!({
            "id": crate::config::id(),
            "path": source,
            "sourceMode": "remote",
            "baseBranch": "main",
        });
        println!(
            "{}",
            json!({ "files": files, "projectEntries": tree(&origin).1 - tree(&origin.join(".git")).1,
                "load": std::fs::read_to_string("/proc/loadavg").unwrap().trim() })
        );

        let started = Instant::now();
        crate::project_git::remote_revision_authorized(&source, &project, &s.config, &[], || {
            std::future::ready(Ok(()))
        })
        .await
        .unwrap();
        println!("{}", json!({ "localLookupMs": ms(started.elapsed()) }));

        let cache = s.config.data_dir.join("project-archives");
        for _ in 0..3 {
            let _ = std::fs::remove_dir_all(&cache);
            case(&s, &project, "miss", 1).await;
        }
        for _ in 0..5 {
            case(&s, &project, "hit", 1).await;
        }
        for _ in 0..3 {
            case(&s, &project, "hit x4", 4).await;
        }
        for _ in 0..3 {
            expansion(&s, &project).await;
        }
        let zip = std::fs::read_dir(&cache)
            .unwrap()
            .filter_map(|entry| {
                let entry = entry.unwrap();
                entry
                    .path()
                    .extension()
                    .is_some_and(|extension| extension == "zip")
                    .then(|| entry.metadata().unwrap().len())
            })
            .sum::<u64>();
        println!("{}", json!({ "zipBytes": zip }));
        s.shutdown.cancel();
    }
}

/// A project whose archive holds about `archive_bytes`, half in its Git pack.
fn sized_repository(root: &Path, name: &str, archive_bytes: u64) -> (std::path::PathBuf, Value) {
    use rand::{RngCore, SeedableRng};
    const CHUNK: usize = 1024 * 1024;
    let origin = root.join(format!("{name}-origin"));
    std::fs::create_dir(&origin).unwrap();
    git(&origin, &["init", "-q", "-b", "main"]);
    git(&origin, &["config", "core.compression", "0"]);
    // Large files go straight into a pack, without a loose copy of each.
    git(&origin, &["config", "core.bigFileThreshold", "64k"]);
    let mut random = rand::rngs::StdRng::seed_from_u64(archive_bytes);
    let mut bytes = vec![0; CHUNK];
    let mut left = archive_bytes / 2;
    while left > 0 {
        let length = left.min(CHUNK as u64);
        random.fill_bytes(&mut bytes);
        std::fs::write(
            origin.join(format!("file-{left}")),
            &bytes[..length as usize],
        )
        .unwrap();
        left -= length;
    }
    git(&origin, &["add", "."]);
    git(&origin, &["commit", "-qm", "seed"]);

    let source = root.join(name);
    std::fs::create_dir(&source).unwrap();
    git(&source, &["init", "-q"]);
    let remote = origin.to_str().unwrap();
    git(&source, &["remote", "add", "origin", remote]);
    let project = json!({
        "id": crate::config::id(),
        "path": source,
        "sourceMode": "remote",
        "baseBranch": "main",
    });
    (origin, project)
}

/// Peak resident memory since the last reset, in KiB.
fn peak_memory() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let peak = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .unwrap();
    peak.trim().trim_end_matches(" kB").parse().unwrap()
}

/// One trial of two projects alternating on the manager, with the archive sizes
/// that evicted each other in production. Every run is removed after its start,
/// so that no run keeps an archive.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "manual measurement"]
async fn measure_project_archive_retention() {
    let root = tempfile::tempdir().unwrap();
    let config: Config = serde_json::from_value(json!({
        "dataDir": root.path().join("data"), "home": root.path().join("home"),
        "workspaceRoots": [root.path()], "publicUrl": "http://localhost:4310",
        "host": "127.0.0.1", "port": 0, "codexBin": "unused", "concurrency": 1,
        "logger": false, "workerEnabled": false, "runnerUrl": "",
    }))
    .unwrap();
    let codex = root.path().join("home/.codex");
    std::fs::create_dir_all(&codex).unwrap();
    std::fs::write(codex.join("cairn-managed-auth"), "1").unwrap();
    let s = Service::new(config).await.unwrap();
    let runs = s.config.data_dir.join("runs");
    let cache = s.config.data_dir.join("project-archives");
    std::fs::create_dir_all(&runs).unwrap();
    let (large_origin, large) = sized_repository(root.path(), "large", 2_109_000_000);
    let (_, small) = sized_repository(root.path(), "small", 88_000_000);

    let (mut hits, mut avoided) = (0, 0);
    for (step, project) in [
        ("A parent", &large),
        ("B", &small),
        ("A child", &large),
        ("A new revision", &large),
        ("B again", &small),
    ] {
        if step == "A new revision" {
            git(
                &large_origin,
                &["commit", "-q", "--allow-empty", "-m", "move"],
            );
        }
        std::fs::write("/proc/self/clear_refs", "5").unwrap();
        let (before, cpu, started) = (written(), cpu_ms(), Instant::now());
        let read = storage_io("read_bytes: ");
        let sample = start(s.clone(), project.clone()).await;
        let elapsed = started.elapsed();
        let (cpu, dirtied) = (cpu_ms() - cpu, written() - before);
        let read = storage_io("read_bytes: ") - read;

        let archive = cache.join(format!("{}.zip", sample.archive));
        let bytes = std::fs::metadata(archive).map_or(0, |file| file.len());
        // Only a cached archive leaves the project directory absent.
        let tree = sample.project_root.join(project["id"].as_str().unwrap());
        let hit = !tree.exists();
        if hit {
            hits += 1;
            avoided += bytes;
        }
        std::fs::remove_dir_all(&runs).unwrap();
        std::fs::create_dir(&runs).unwrap();
        println!(
            "{}",
            json!({
                "step": step, "hit": hit, "wallMs": ms(elapsed), "processCpuMs": cpu,
                "processReadBytes": read, "processWriteBytes": dirtied, "archiveBytes": bytes,
                "peakMemoryKiB": peak_memory(), "cacheAllocatedBytes": tree_bytes(&cache),
            })
        );
    }
    println!(
        "{}",
        json!({ "starts": 5, "hits": hits, "archiveBytesReused": avoided,
            "load": std::fs::read_to_string("/proc/loadavg").unwrap().trim() })
    );
    s.shutdown.cancel();
}

fn tree_bytes(path: &Path) -> u64 {
    tree(path).0
}
