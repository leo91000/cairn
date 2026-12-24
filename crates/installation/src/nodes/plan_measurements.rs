//! Plan retrieval between a node and its manager, through the production HTTP
//! router, authorization, plan description and seed offer.
use crate::{
    attempt_fixture::DbAttemptFixture, config::id, execution, node_fixture::DbNodeFixture,
    plugins::run_credentials::RunCredentials, run_fixture::DbRunFixture, service::Service,
    validation::text,
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

pub(super) fn git(directory: &Path, args: &[&str]) -> String {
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
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

/// A manager serving one enrolled node over loopback HTTP.
pub(super) struct Fixture {
    pub root: tempfile::TempDir,
    pub service: Arc<Service>,
    pub client: reqwest::Client,
    pub master: url::Url,
    pub token: String,
    pub node: String,
    agent: Value,
    server: tokio::task::JoinHandle<()>,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.server.abort();
        self.service.shutdown.cancel();
    }
}

pub(super) struct Project {
    pub value: Value,
    pub origin: PathBuf,
}

/// A prepared conversation whose attempt the node is authorized to start.
pub(super) struct Attempt {
    pub id: String,
    pub run: String,
    pub project_root: PathBuf,
    pub revision: String,
}

impl Fixture {
    pub async fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let config = crate::common::config(root.path());
        let codex = config.home.join(".codex");
        std::fs::create_dir_all(&codex).unwrap();
        std::fs::write(codex.join("cairn-managed-auth"), "1").unwrap();
        let service = Service::new(config).await.unwrap();

        let (node, agent, token) = (id(), id(), crate::auth::token());
        let token_key = format!("node-token:{}", crate::auth::digest(&token));
        let owner = node.clone();
        let agent = service
            .store
            .transaction(move |db| {
                db.put_node_fixture(&json!({ "id": owner, "revoked": false }))?;
                db.set(&token_key, &json!(owner), None)?;
                let profile = crate::agent_fixture::profile(json!({
                    "id": agent,
                    "access": { "nodes": [owner], "backend": "native", "sandbox": "workspace-write" },
                }))?;
                db.save_agent(&profile)?;
                Ok(db.agent_snapshot(&agent)?.unwrap())
            })
            .await
            .unwrap();

        let app = crate::http::router(service.clone()).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let master = format!("http://{}/", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            root,
            service,
            client: reqwest::Client::new(),
            master,
            token,
            node,
            agent,
            server,
        }
    }

    /// Source-like files, half incompressible, 1 to 11 KiB, 20 per directory.
    pub fn project(&self, files: usize) -> Project {
        use rand::{Rng, RngCore, SeedableRng};

        let project = id();
        let origin = self.root.path().join(format!("origin-{project}"));
        let source = self.root.path().join(format!("source-{project}"));
        std::fs::create_dir(&origin).unwrap();
        git(&origin, &["init", "-q", "-b", "main"]);
        let mut random = rand::rngs::StdRng::seed_from_u64(42);
        for index in 0..files {
            let directory = origin.join(format!("package-{}/part-{}", index / 400, index / 20));
            std::fs::create_dir_all(&directory).unwrap();
            let mut bytes = vec![b'x'; random.random_range(1024..11 * 1024)];
            let half = bytes.len() / 2;
            random.fill_bytes(&mut bytes[..half]);
            std::fs::write(directory.join(format!("file-{index}")), bytes).unwrap();
        }
        git(&origin, &["add", "."]);
        git(&origin, &["commit", "-qm", "seed"]);
        std::fs::create_dir(&source).unwrap();
        git(&source, &["init", "-q"]);
        git(
            &source,
            &["remote", "add", "origin", origin.to_str().unwrap()],
        );
        Project {
            value: json!({
                "id": project,
                "path": source,
                "sourceMode": "remote",
                "baseBranch": "main",
            }),
            origin,
        }
    }

    pub fn advance(&self, project: &Project) {
        git(
            &project.origin,
            &["commit", "-q", "--allow-empty", "-m", "next"],
        );
    }

    pub fn cache(&self) -> PathBuf {
        self.service.config.data_dir.join("project-archives")
    }

    /// Prepares a conversation as a new start does, then authorizes its attempt.
    /// `extra` is merged into the runner plan.
    pub async fn attempt(&self, project: &Project, extra: Value) -> Attempt {
        let (run, attempt) = (id(), id());
        let snapshot = json!({
            "agent": self.agent,
            "projects": [project.value],
            "task": { "projectId": project.value["id"] },
            "skills": [],
        });
        let prepared = execution::prepare_execution(
            &json!({ "chatId": run, "snapshot": snapshot }),
            &self.service.config,
            &RunCredentials::default(),
            None,
            Some(&id()),
        )
        .await
        .unwrap();
        let prepared = serde_json::to_value(prepared).unwrap();
        let project_root = PathBuf::from(text(&prepared, "projectRoot"));
        let revision = text(&prepared["workspaces"][0], "revision").to_owned();

        let mut plan = json!({
            "id": attempt,
            "runId": run,
            "backend": "native",
            "resumeWorkspace": true,
            "projectRoot": prepared["projectRoot"],
            "cwd": prepared["cwd"],
            "imports": [
                { "source": prepared["projectRoot"], "target": prepared["projectRoot"] },
            ],
        });
        for (field, value) in extra.as_object().into_iter().flatten() {
            plan[field] = value.clone();
        }
        let path = super::workspace::runner_plan_path(&self.service, &attempt);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, plan.to_string()).unwrap();

        let (run_id, attempt_id, node) = (run.clone(), attempt.clone(), self.node.clone());
        self.service
            .store
            .transaction(move |db| {
                db.add_run_fixture(&json!({
                    "id": run_id,
                    "taskId": run_id,
                    "status": "running",
                    "snapshot": snapshot,
                    "workspaces": prepared["workspaces"],
                }))?;
                db.put_attempt_fixture(&json!({
                    "id": attempt_id,
                    "nodeId": node,
                    "runId": run_id,
                }))?;
                db.save_checkpoint_boundary(
                    &run_id,
                    &json!({ "nodeId": node, "runnerId": attempt_id }),
                )
            })
            .await
            .unwrap();
        Attempt {
            id: attempt,
            run,
            project_root,
            revision,
        }
    }

    pub async fn post(&self, attempt: &str, operation: &str, body: Value) -> reqwest::Response {
        self.client
            .post(
                self.master
                    .join(&format!("internal/node-workspace/{attempt}/{operation}"))
                    .unwrap(),
            )
            .bearer_auth(&self.token)
            .json(&body)
            .send()
            .await
            .unwrap()
    }

    /// What a node asks for before its files are ready. A manager that knows
    /// nothing of deferral ignores the request field and offers as before.
    pub async fn exchange(&self, attempt: &str, retained: bool) -> Sample {
        let started = Instant::now();
        let mut response = self
            .post(attempt, "plan", json!({ "deferArchives": true }))
            .await;
        assert!(response.status().is_success(), "{}", response.status());
        let mut bytes = response.bytes().await.unwrap();
        let mut transferred = bytes.len();
        let mut descriptor: Value = serde_json::from_slice(&bytes).unwrap();
        let deferred = descriptor["archivesDeferred"] == true;
        if deferred && !retained {
            response = self.post(attempt, "plan", json!({})).await;
            assert!(response.status().is_success(), "{}", response.status());
            bytes = response.bytes().await.unwrap();
            transferred += bytes.len();
            descriptor = serde_json::from_slice(&bytes).unwrap();
        }
        let plan = started.elapsed();

        let archives = descriptor["projectArchives"].is_array();
        let selection = if deferred && retained {
            json!({ "kind": "initial", "workspace": false, "projectsRetained": true })
        } else {
            json!({
                "kind": "initial",
                "workspace": !archives,
                "projectArchives": archives,
                "projectsRetained": retained && archives,
            })
        };
        let started = Instant::now();
        let response = self.post(attempt, "seed", selection).await;
        assert!(response.status().is_success(), "{}", response.status());
        transferred += response.bytes().await.unwrap().len();
        Sample {
            plan,
            seed: started.elapsed(),
            bytes: transferred,
        }
    }
}

pub(super) struct Sample {
    pub plan: Duration,
    pub seed: Duration,
    pub bytes: usize,
}

/// Puts the shared cache back to the state a moved branch leaves: only the
/// newer revision is published, while the conversation holds the older tree.
struct Superseded {
    cache: PathBuf,
    files: Vec<(PathBuf, Vec<u8>)>,
}

impl Superseded {
    fn capture(cache: PathBuf) -> Self {
        let files = std::fs::read_dir(&cache)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| path.is_file())
            .map(|path| (path.clone(), std::fs::read(path).unwrap()))
            .collect();
        Self { cache, files }
    }

    fn restore(&self) {
        for entry in std::fs::read_dir(&self.cache).unwrap() {
            let path = entry.unwrap().path();
            if !self.files.iter().any(|(kept, _)| *kept == path) {
                std::fs::remove_file(path).unwrap();
            }
        }
        for (path, bytes) in &self.files {
            if std::fs::metadata(path).is_ok_and(|current| current.len() == bytes.len() as u64)
                && path.extension().is_some_and(|extension| extension == "zip")
            {
                continue;
            }
            std::fs::write(path, bytes).unwrap();
        }
    }
}

fn process(field: &str, file: &str) -> u64 {
    std::fs::read_to_string(file)
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix(field))
        .and_then(|value| value.split_whitespace().next()?.parse().ok())
        .unwrap()
}

fn cpu_ms() -> u64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    let mut total = 0;
    // Waited-for Git processes are part of the cost.
    for scope in [libc::RUSAGE_SELF, libc::RUSAGE_CHILDREN] {
        assert_eq!(unsafe { libc::getrusage(scope, usage.as_mut_ptr()) }, 0);
        let usage = unsafe { usage.assume_init() };
        total += (usage.ru_utime.tv_sec + usage.ru_stime.tv_sec) * 1_000_000
            + usage.ru_utime.tv_usec
            + usage.ru_stime.tv_usec;
    }
    total as u64 / 1000
}

/// CPU and writes of the exchanges alone, without the fixture work in between.
#[derive(Default)]
struct Cost {
    cpu: u64,
    written: u64,
}

impl Cost {
    fn new() -> Self {
        // Resets the peak resident size of this process.
        std::fs::write("/proc/self/clear_refs", "5").unwrap();
        Self::default()
    }

    async fn of<T>(&mut self, exchange: impl Future<Output = T>) -> T {
        let written = || process("write_bytes:", "/proc/self/io");
        let before = (cpu_ms(), written());
        let output = exchange.await;
        self.cpu += cpu_ms() - before.0;
        self.written += written() - before.1;
        output
    }

    /// `loaded` leaves out what the load in the same process would falsify.
    fn report(&self, name: &str, samples: &[Sample], loaded: bool) {
        let quantiles = |pick: fn(&Sample) -> Duration| {
            let mut values: Vec<_> = samples.iter().map(pick).collect();
            values.sort();
            let at = |quantile: f64| {
                let index = ((values.len() as f64 * quantile).ceil() as usize).max(1) - 1;
                (values[index].as_secs_f64() * 10_000.0).round() / 10.0
            };
            json!({ "min": at(0.0), "p50": at(0.5), "p95": at(0.95), "max": at(1.0) })
        };
        let count = samples.len() as u64;
        let own = |value: u64| (!loaded).then_some(value);
        println!(
            "MEASURE {}",
            json!({
                "case": name,
                "samples": count,
                "planMs": quantiles(|sample| sample.plan),
                "seedMs": quantiles(|sample| sample.seed),
                "cpuMsPerExchange": own(self.cpu / count),
                "writtenKiBPerExchange": own(self.written / 1024 / count),
                "peakRssMiB": process("VmHWM:", "/proc/self/status") / 1024,
                "responseBytes": samples[0].bytes,
            })
        );
    }
}

/// Four busy threads and one writer that flushes 4 MiB at a time.
struct Load(Arc<AtomicBool>, Vec<std::thread::JoinHandle<()>>);

impl Load {
    fn start(directory: &Path) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let mut threads: Vec<_> = (0..4)
            .map(|_| {
                let stop = stop.clone();
                std::thread::spawn(move || {
                    while !stop.load(Ordering::Relaxed) {
                        std::hint::black_box((0..10_000u64).fold(1, u64::wrapping_mul));
                    }
                })
            })
            .collect();
        let (writer, path) = (stop.clone(), directory.join("load"));
        threads.push(std::thread::spawn(move || {
            let bytes = vec![0x5a; 4 * 1024 * 1024];
            while !writer.load(Ordering::Relaxed) {
                std::fs::write(&path, &bytes).unwrap();
                std::fs::File::open(&path).unwrap().sync_all().unwrap();
            }
        }));
        Self(stop, threads)
    }
}

impl Drop for Load {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
        for thread in self.1.drain(..) {
            thread.join().unwrap();
        }
    }
}

/// Runs unchanged on a manager without deferral. Compare both revisions with the
/// same build profile, sample count and an otherwise similar host.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "manual measurement"]
async fn measure_plan_retrieval() {
    let samples: usize = std::env::var("CAIRN_PLAN_SAMPLES")
        .ok()
        .map_or(30, |value| value.parse().unwrap());
    let files: usize = std::env::var("CAIRN_PLAN_FILES")
        .ok()
        .map_or(4_700, |value| value.parse().unwrap());
    let fixture = Fixture::new().await;
    println!(
        "MEASURE {}",
        json!({
            "files": files,
            "load": std::fs::read_to_string("/proc/loadavg").unwrap().trim(),
        })
    );

    // A clone keeps its tree; the second start links the published archive.
    let mut projects = Vec::new();
    for _ in 0..4 {
        let project = fixture.project(files);
        let tree = fixture.attempt(&project, json!({})).await;
        projects.push((project, tree));
    }
    let pinned = fixture.attempt(&projects[0].0, json!({})).await;
    assert!(
        !pinned
            .project_root
            .join(text(&projects[0].0.value, "id"))
            .exists()
    );

    for (name, attempt) in [
        ("retained, pinned archive", &pinned),
        ("retained, current archive cached", &projects[0].1),
    ] {
        let mut cost = Cost::new();
        let mut measured = Vec::new();
        for _ in 0..samples {
            measured.push(cost.of(fixture.exchange(&attempt.id, true)).await);
        }
        cost.report(name, &measured, false);
    }

    for (project, _) in &projects {
        fixture.advance(project);
        fixture.attempt(project, json!({})).await;
    }
    let superseded = Superseded::capture(fixture.cache());
    let attempt = &projects[0].1;
    for (name, retained, loaded) in [
        ("retained, superseded archive", true, false),
        ("retained, superseded archive, loaded host", true, true),
        ("new disk, superseded archive", false, false),
    ] {
        let load = loaded.then(|| Load::start(fixture.root.path()));
        let mut cost = Cost::new();
        let mut measured = Vec::new();
        for _ in 0..samples {
            superseded.restore();
            measured.push(cost.of(fixture.exchange(&attempt.id, retained)).await);
        }
        cost.report(name, &measured, loaded);
        drop(load);
    }

    // Four conversations of different projects resume together.
    let mut cost = Cost::new();
    let mut measured = Vec::new();
    for _ in 0..samples.div_ceil(4) {
        superseded.restore();
        let resumed = projects
            .iter()
            .map(|(_, attempt)| fixture.exchange(&attempt.id, true));
        measured.extend(cost.of(futures_util::future::join_all(resumed)).await);
    }
    cost.report(
        "retained, superseded archives, four at once",
        &measured,
        false,
    );
}
