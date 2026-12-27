//! A signed GitHub push prepares the project archive of its revision, through the
//! same Beacon delivery route, worker and Git commands as production. Git reaches a
//! local bare repository in place of github.com.
use crate::common;

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Request, StatusCode},
};
use cairn_installation::{
    auth::{InstallationIdentity, InstallationRole, digest},
    config::{MAIN_AGENT_ID, id, now},
    plugins::connections,
    service::Service,
};
use cairn_protocol::provider_webhooks::{DELIVERY_PATH, Provider, Source};
use common::{
    AgentFixture,
    github::{self, Github},
    node_fixture::StoreNodeFixture,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use tower::ServiceExt;

const REPOSITORY: &str = "fixture/repo";
const SECRET: &str = "fixture-signing-secret";
const ZERO: &str = "0000000000000000000000000000000000000000";

fn git(directory: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(["-c", "user.name=Fixture", "-c", "user.email=f@example.test"])
        .args(["-c", "gc.auto=0"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?}: {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

struct Fixture {
    root: tempfile::TempDir,
    s: Arc<Service>,
    router: Router,
    source: Source,
    digest: String,
    project: String,
    _github: Github,
}

impl Fixture {
    async fn new(files: usize) -> Self {
        let root = tempfile::tempdir().unwrap();
        let github = Github::start(root.path()).await;
        let work = root.path().join("work");
        std::fs::create_dir(&work).unwrap();
        git(&work, &["init", "-q", "-b", "main"]);
        write_files(&work, files);
        git(&work, &["add", "."]);
        git(&work, &["commit", "-qm", "seed"]);
        let remote = root.path().join("remote.git");
        git(
            root.path(),
            &["clone", "-q", "--bare", "work", remote.to_str().unwrap()],
        );
        git(
            &work,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );

        // Cairn's Git reads this home. Trace files count its commands without a shim.
        let home = root.path().join("home");
        let trace = root.path().join("trace");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir(&trace).unwrap();
        std::fs::write(
            home.join(".gitconfig"),
            format!(
                "[url \"{}\"]\n\tinsteadOf = https://github.com/{REPOSITORY}.git\n[trace2]\n\teventTarget = {}\n",
                remote.display(),
                trace.display()
            ),
        )
        .unwrap();
        let registered = root.path().join("registered");
        std::fs::create_dir(&registered).unwrap();
        git(&registered, &["init", "-q", "-b", "main"]);
        git(
            &registered,
            &[
                "remote",
                "add",
                "origin",
                &format!("https://github.com/{REPOSITORY}.git"),
            ],
        );

        let s = Service::new(common::config(root.path())).await.unwrap();
        github.attach(&s);
        s.agent_fixture(json!({ "name": "Main agent" }), Some(MAIN_AGENT_ID))
            .await
            .unwrap();
        common::relay_fixture::claimed(&s).await.unwrap();
        let instance = github::instance(&s, "Shared", "fixture-token", &[MAIN_AGENT_ID]).await;
        let mut connection = connections::get(&s, "github", &instance).await.unwrap();
        let owner = "fixture-owner".to_owned();
        connection.settings["watchRepositories"] = json!([REPOSITORY]);
        connection.owner_access_id = Some(owner.clone());
        s.store
            .transaction(move |db| db.save_plugin_instance(&connection))
            .await
            .unwrap();
        s.vault
            .set(
                &format!("github-webhook-secret:{instance}"),
                &json!({ "ownerAccessId": owner, "secrets": { REPOSITORY: SECRET } }),
            )
            .await
            .unwrap();
        let input = serde_json::from_value(json!({
            "settings": { "name": "Fixture", "path": registered, "baseBranch": "main" },
        }))
        .unwrap();
        let project = s.create_project(input, None, |_| Ok(())).await.unwrap();

        let hash = Sha256::digest(format!("github-webhook:{instance}:{REPOSITORY}"));
        let mut bytes = [0; 16];
        bytes.copy_from_slice(&hash[..16]);
        let source = Source {
            source_id: uuid::Builder::from_custom_bytes(bytes)
                .into_uuid()
                .to_string(),
            connection_id: instance,
            owner_access_id: owner,
            provider: Provider::Github {
                secret: SECRET.into(),
                repository: REPOSITORY.into(),
            },
        };
        let digest = hex::encode(Sha256::digest(serde_json::to_string(&source).unwrap()));
        Self {
            router: cairn_installation::http::router(s.clone()).await.unwrap(),
            project: project.id.to_string(),
            root,
            s,
            source,
            digest,
            _github: github,
        }
    }

    fn work(&self) -> PathBuf {
        self.root.path().join("work")
    }

    fn head(&self) -> String {
        git(&self.work(), &["rev-parse", "HEAD"])
    }

    /// Commits and pushes to the remote; the caller chooses which events arrive.
    fn commit(&self, name: &str) -> (String, String) {
        let before = self.head();
        std::fs::write(self.work().join("changed"), name).unwrap();
        git(&self.work(), &["add", "."]);
        git(&self.work(), &["commit", "-qm", name]);
        git(&self.work(), &["push", "-qf", "origin", "HEAD:main"]);
        (before, self.head())
    }

    async fn deliver(&self, delivery: &str, branch: &str, before: &str, after: &str) -> StatusCode {
        self.deliver_as(&self.digest, delivery, branch, before, after)
            .await
    }

    async fn measured_push(&self, delivery: &str, before: &str, after: &str) -> Instant {
        let started = Instant::now();
        assert_eq!(
            self.deliver(delivery, "main", before, after).await,
            StatusCode::OK
        );
        started
    }

    async fn deliver_as(
        &self,
        digest: &str,
        delivery: &str,
        branch: &str,
        before: &str,
        after: &str,
    ) -> StatusCode {
        let reference = if branch.starts_with("refs/") {
            branch.to_owned()
        } else {
            format!("refs/heads/{branch}")
        };
        let body = json!({
            "provider": "github",
            "sourceId": self.source.source_id,
            "connectionId": self.source.connection_id,
            "configurationDigest": digest,
            "expiresAt": now() + 600_000,
            "id": format!("github:{delivery}"),
            "name": "push",
            "repository": REPOSITORY,
            "payload": {
                "ref": reference, "before": before, "after": after,
                "sender": { "login": "ada" }, "commits": [],
            },
        });
        let request = post(DELIVERY_PATH)
            .extension(InstallationIdentity::trusted(InstallationRole::Owner, ""))
            .body(Body::from(body.to_string()))
            .unwrap();
        self.router.clone().oneshot(request).await.unwrap().status()
    }

    /// Enrolls a node by its stored state and returns its credential.
    async fn node(&self) -> String {
        let (node, token) = (id(), "n".repeat(43));
        self.s
            .store
            .put_node_fixture(json!({ "id": node, "capabilities": { "kvm": true } }))
            .await
            .unwrap();
        let key = format!("node-token:{}", digest(&token));
        self.s
            .store
            .transaction(move |db| db.set(&key, &json!(node), None))
            .await
            .unwrap();
        token
    }

    /// The catalogue generation in the manager's reply to a node's heartbeat.
    async fn generation(&self, token: &str) -> u64 {
        let request = post("/internal/nodes/heartbeat")
            .header("authorization", format!("Bearer {token}"))
            .body(Body::from(
                json!({ "runtimeId": "development" }).to_string(),
            ))
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let reply = axum::body::to_bytes(response.into_body(), 100_000)
            .await
            .unwrap();
        let reply: Value = serde_json::from_slice(&reply).unwrap();
        reply["projectCatalogGeneration"].as_u64().unwrap()
    }

    /// The generation that follows `known`, once the worker has finished its look.
    async fn next_generation(&self, node: &str, known: u64, within: Duration) -> u64 {
        let started = Instant::now();
        loop {
            let generation = self.generation(node).await;
            if generation != known {
                return generation;
            }
            assert!(started.elapsed() < within, "no heartbeat announced it");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    /// The revisions whose archive is indexed and present.
    fn prepared(&self) -> Vec<String> {
        let cache = self.s.config.data_dir.join("project-archives");
        let Ok(entries) = std::fs::read_dir(&cache) else {
            return Vec::new();
        };
        entries
            .filter_map(|entry| {
                let path = entry.unwrap().path();
                if path.extension()? != "json" {
                    return None;
                }
                let index: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
                let zip = cache.join(format!("{}.zip", index["hash"].as_str()?));
                zip.exists()
                    .then(|| index["revision"].as_str().unwrap().to_owned())
            })
            .collect()
    }

    async fn ready(&self, revision: &str, within: Duration) -> Option<Duration> {
        self.ready_since(revision, Instant::now(), within).await
    }

    async fn ready_since(
        &self,
        revision: &str,
        started: Instant,
        within: Duration,
    ) -> Option<Duration> {
        while started.elapsed() < within {
            if self.prepared().iter().any(|prepared| prepared == revision) {
                return Some(started.elapsed());
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        None
    }

    /// Git commands Cairn started, by subcommand.
    fn commands(&self) -> BTreeMap<String, usize> {
        let mut commands = BTreeMap::new();
        for entry in std::fs::read_dir(self.root.path().join("trace")).unwrap() {
            let trace = std::fs::read_to_string(entry.unwrap().path()).unwrap();
            // Only the outer process names its command without a parent hierarchy.
            for event in trace
                .lines()
                .map(|line| serde_json::from_str::<Value>(line).unwrap_or_default())
            {
                if event["event"] == "cmd_name"
                    && event["hierarchy"] == event["name"]
                    && let Some(name) = event["name"].as_str()
                {
                    *commands.entry(name.to_owned()).or_default() += 1;
                }
            }
        }
        commands
    }

    fn ran(&self, command: &str) -> usize {
        self.commands().get(command).copied().unwrap_or(0)
    }

    /// The worker prepares nothing ahead of a start on a disk without spare space.
    fn assert_free_disk(&self) {
        let path = std::ffi::CString::new(self.root.path().as_os_str().as_encoded_bytes()).unwrap();
        let mut stats = std::mem::MaybeUninit::<libc::statvfs>::zeroed();
        assert_eq!(
            unsafe { libc::statvfs(path.as_ptr(), stats.as_mut_ptr()) },
            0
        );
        let stats = unsafe { stats.assume_init() };
        assert!(
            stats.f_bavail > stats.f_blocks / 10,
            "use a TMPDIR on a disk with more than a tenth free"
        );
    }

    /// Starts the production worker and waits for its first complete pass. Returns how
    /// long a push may take from here. On an idle host that is less than the minute
    /// between two passes, which would hide a lost push. A slow host gets the time of
    /// a rest and two more builds.
    async fn start(&self) -> Duration {
        self.assert_free_disk();
        self.s.worker.start(self.s.clone()).await.unwrap();
        let first = self
            .ready(&self.head(), Duration::from_secs(180))
            .await
            .expect("the first pass prepares the project");
        Duration::from_secs(40) + first * 5
    }
}

/// The worker does not run here, so the requests stay where they can be read.
#[tokio::test]
async fn only_a_new_push_to_a_configured_branch_asks_for_its_projects() {
    let f = Fixture::new(1).await;
    let mut created = Vec::new();
    for (name, origin, branch, mode) in [
        ("same", "git@github.com:Fixture/Repo.git", "main", "remote"),
        (
            "branch",
            "https://github.com/fixture/repo",
            "next",
            "remote",
        ),
        (
            "other",
            "https://github.com/fixture/other",
            "main",
            "remote",
        ),
        (
            "host",
            "https://example.test/fixture/repo",
            "main",
            "remote",
        ),
        ("local", "https://github.com/fixture/repo", "main", "local"),
    ] {
        let path = f.root.path().join(name);
        std::fs::create_dir(&path).unwrap();
        git(&path, &["init", "-q", "-b", "main"]);
        git(&path, &["remote", "add", "origin", origin]);
        let input = serde_json::from_value(json!({
            "settings": {
                "name": name, "path": path, "baseBranch": branch, "sourceMode": mode,
            },
        }))
        .unwrap();
        let project = f.s.create_project(input, None, |_| Ok(())).await.unwrap();
        created.push(project.id.to_string());
    }

    for (delivery, reference) in [("branch", "other"), ("tag", "refs/tags/main")] {
        let status = f.deliver(delivery, reference, ZERO, ZERO).await;
        assert_eq!(status, StatusCode::OK);
    }
    // A delivery ID is accepted once, and only from the current configuration.
    f.deliver("branch", "main", ZERO, ZERO).await;
    f.deliver_as(&"0".repeat(64), "stale", "main", ZERO, ZERO)
        .await;
    assert!(f.s.waiting_archive_requests().is_empty());

    for delivery in ["push", "burst"] {
        let status = f.deliver(delivery, "main", ZERO, ZERO).await;
        assert_eq!(status, StatusCode::OK);
        let mut asked = f.s.waiting_archive_requests();
        let mut expected = vec![f.project.clone(), created[0].clone()];
        asked.sort();
        expected.sort();
        assert_eq!(asked, expected);
    }
    f.s.shutdown.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_push_prepares_its_revision_and_a_late_one_changes_nothing() {
    let f = Fixture::new(4).await;
    let node = f.node().await;
    let initial = f.generation(&node).await;
    let soon = f.start().await;
    let seed = f.head();
    let generation = f.next_generation(&node, initial, soon).await;
    let (before, after) = f.commit("push");
    let status = f.deliver("push", "main", &before, &after).await;
    assert_eq!(status, StatusCode::OK);
    f.ready(&after, soon).await.expect("the push prepares it");

    // A heartbeat then tells the nodes, before they would read the catalogue again.
    f.next_generation(&node, generation, soon).await;

    let (lookups, clones) = (f.ran("ls-remote"), f.ran("clone"));
    let status = f.deliver("late", "main", &seed, &before).await;
    assert_eq!(status, StatusCode::OK);
    let asked = Instant::now();
    while f.ran("ls-remote") == lookups {
        assert!(asked.elapsed() < soon);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(f.prepared(), [after]);
    assert_eq!(f.ran("clone"), clones);
    f.s.shutdown.cancel();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_burst_prepares_the_last_revision_and_a_deleted_branch_retires_it() {
    let f = Fixture::new(4).await;
    let soon = f.start().await;
    let (clones, begun) = (f.ran("clone"), Instant::now());
    for push in 0..12 {
        let (before, after) = f.commit(&format!("push {push}"));
        let status = f
            .deliver(&format!("burst-{push}"), "main", &before, &after)
            .await;
        assert_eq!(status, StatusCode::OK);
    }
    let last = f.head();
    f.ready(&last, soon).await.expect("the last push is ready");
    assert_eq!(f.prepared(), [last.as_str()]);
    // The project rests at least five seconds between two builds.
    let builds = 2 + begun.elapsed().as_secs() as usize / 5;
    assert!(f.ran("clone") - clones <= builds, "{:?}", f.commands());

    git(
        &f.root.path().join("remote.git"),
        &["update-ref", "-d", "refs/heads/main"],
    );
    f.deliver("deleted", "main", &last, ZERO).await;
    let asked = Instant::now();
    while !f.prepared().is_empty() {
        assert!(asked.elapsed() < soon, "the offer outlived its branch");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    f.s.shutdown.cancel();
}

fn post(path: &str) -> axum::http::request::Builder {
    Request::post(path)
        .header("host", "localhost")
        .header("content-type", "application/json")
        .extension(ConnectInfo(
            "127.0.0.1:0".parse::<std::net::SocketAddr>().unwrap(),
        ))
}

fn write_files(directory: &Path, files: usize) {
    use rand::{Rng, RngCore, SeedableRng};
    let mut random = rand::rngs::StdRng::seed_from_u64(42);
    for index in 0..files {
        let parent = directory.join(format!("source-{}", index / 20));
        std::fs::create_dir_all(&parent).unwrap();
        let mut bytes = vec![b'x'; random.random_range(1024..11 * 1024)];
        let half = bytes.len() / 2;
        random.fill_bytes(&mut bytes[..half]);
        std::fs::write(parent.join(format!("file-{index}")), bytes).unwrap();
    }
}

fn usage() -> (f64, u64) {
    let seconds = |who| {
        let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
        assert_eq!(unsafe { libc::getrusage(who, usage.as_mut_ptr()) }, 0);
        let usage = unsafe { usage.assume_init() };
        let time = |value: libc::timeval| value.tv_sec as f64 + value.tv_usec as f64 / 1e6;
        time(usage.ru_utime) + time(usage.ru_stime)
    };
    let written = std::fs::read_to_string("/proc/self/io")
        .unwrap()
        .lines()
        .find_map(|line| line.strip_prefix("wchar: ")?.parse().ok())
        .unwrap();
    // Finished Git children count towards both.
    (
        seconds(libc::RUSAGE_SELF) + seconds(libc::RUSAGE_CHILDREN),
        written,
    )
}

fn summary(mut samples: Vec<f64>) -> Value {
    samples.sort_by(f64::total_cmp);
    let at = |share: f64| samples[((samples.len() - 1) as f64 * share).round() as usize];
    json!({ "n": samples.len(), "min": at(0.0), "p50": at(0.5), "p95": at(0.95), "max": at(1.0) })
}

fn files() -> usize {
    std::env::var("CAIRN_MEASURE_FILES").map_or(400, |value| value.parse().unwrap())
}

/// One push per installation, spread evenly over the periodic interval. Time runs
/// from the delivery reaching the installation to a resident, indexed archive.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "manual measurement"]
async fn measure_push_to_ready() {
    let mut fixtures = Vec::new();
    for _ in 0..12 {
        fixtures.push(Fixture::new(files()).await);
    }
    let mut trials = tokio::task::JoinSet::new();
    for (index, f) in fixtures.into_iter().enumerate() {
        trials.spawn(async move {
            f.start().await;
            tokio::time::sleep(Duration::from_millis(2_500 + 5_000 * index as u64)).await;
            let (before, after) = f.commit("push");
            let pushed = f.measured_push("one", &before, &after).await;
            let elapsed = f
                .ready_since(&after, pushed, Duration::from_secs(90))
                .await
                .unwrap();
            f.s.shutdown.cancel();
            elapsed.as_secs_f64() * 1000.0
        });
    }
    let mut samples = Vec::new();
    while let Some(sample) = trials.join_next().await {
        samples.push(sample.unwrap());
    }
    println!(
        "{}",
        json!({ "scenario": "push to ready ms", "files": files(), "result": summary(samples),
            "load": std::fs::read_to_string("/proc/loadavg").unwrap().trim() })
    );
}

/// Twenty pushes in ten seconds. Reports the commands, CPU and bytes until the last
/// revision is ready, over a fixed 75-second window that holds one periodic pass.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "manual measurement"]
async fn measure_push_burst() {
    let f = Fixture::new(files()).await;
    f.start().await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let (commands, (cpu, bytes), started) = (f.commands(), usage(), Instant::now());
    let mut last = None;
    for push in 0..20 {
        let due = started + Duration::from_millis(500 * push);
        tokio::time::sleep_until(due.into()).await;
        let (before, after) = f.commit(&format!("push {push}"));
        let pushed = f
            .measured_push(&format!("burst-{push}"), &before, &after)
            .await;
        last = Some((after, pushed));
    }
    let (revision, pushed) = last.unwrap();
    let ready = f
        .ready_since(&revision, pushed, Duration::from_secs(90))
        .await
        .unwrap();
    tokio::time::sleep_until((started + Duration::from_secs(75)).into()).await;
    let (after, now) = (f.commands(), usage());
    let ran = |name: &str| {
        after.get(name).copied().unwrap_or(0) - commands.get(name).copied().unwrap_or(0)
    };
    println!(
        "{}",
        json!({ "scenario": "burst of 20 pushes", "files": files(),
            "lastPushToReadyMs": ready.as_secs_f64() * 1000.0,
            "clones": ran("clone"), "remoteLookups": ran("ls-remote"),
            "cpuSeconds": now.0 - cpu, "writtenBytes": now.1 - bytes })
    );
    f.s.shutdown.cancel();
}

/// How long a conversation waits for its workspace when it starts shortly after a
/// push, through the production preparation. Each installation keeps one delay.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore = "manual measurement"]
async fn measure_start_after_push() {
    let files = std::env::var("CAIRN_MEASURE_FILES").map_or(4_700, |value| value.parse().unwrap());
    let mut cases = tokio::task::JoinSet::new();
    let mut fixtures = Vec::new();
    for delay in [0, 1_000, 4_000, 8_000] {
        let f = Fixture::new(files).await;
        let codex = f.root.path().join("home/.codex");
        std::fs::create_dir_all(&codex).unwrap();
        std::fs::write(codex.join("cairn-managed-auth"), "1").unwrap();
        std::fs::create_dir_all(f.s.config.data_dir.join("runs")).unwrap();
        f.start().await;
        fixtures.push((delay, f));
    }
    let begun = Instant::now();
    for (index, (delay, f)) in fixtures.into_iter().enumerate() {
        cases.spawn(async move {
            let project = f.s.store.project(&f.project).await.unwrap().unwrap();
            let project = serde_json::to_value(project).unwrap();
            let mut samples = Vec::new();
            for trial in 0..5 {
                let due = begun + Duration::from_millis(3_000 * index as u64 + 14_000 * trial);
                tokio::time::sleep_until(due.into()).await;
                let (before, after) = f.commit(&format!("push {trial}"));
                f.measured_push(&format!("start-{trial}"), &before, &after)
                    .await;
                tokio::time::sleep(Duration::from_millis(delay)).await;
                let run = json!({
                    "chatId": id(),
                    "snapshot": {
                        "agent": {
                            "provider": "codex",
                            "access": {
                                "backend": "native", "sandbox": "workspace-write", "nodes": null,
                            },
                        },
                        "projects": [project],
                        "task": { "projectId": project["id"] },
                        "skills": [],
                    },
                });
                let started = Instant::now();
                let prepared = cairn_installation::execution::prepare_execution(
                    &run,
                    &f.s.config,
                    &cairn_installation::plugins::run_credentials::RunCredentials::default(),
                    None,
                    Some(&id()),
                )
                .await
                .unwrap();
                samples.push(started.elapsed().as_secs_f64() * 1000.0);
                let prepared = serde_json::to_value(prepared).unwrap();
                assert_eq!(prepared["workspaces"][0]["revision"], after.as_str());
            }
            f.s.shutdown.cancel();
            (delay, summary(samples))
        });
    }
    let mut results = BTreeMap::new();
    while let Some(result) = cases.join_next().await {
        let (delay, result) = result.unwrap();
        results.insert(delay, result);
    }
    println!(
        "{}",
        json!({ "scenario": "start after push ms, by delay", "files": files, "result": results,
            "load": std::fs::read_to_string("/proc/loadavg").unwrap().trim() })
    );
}
