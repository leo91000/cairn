//! Messages from people against background work on a saturated node (ADR-0104).
use super::*;
use futures_util::StreamExt as _;
use std::{
    collections::HashMap,
    fmt::Write as _,
    sync::atomic::{AtomicBool, Ordering},
    time::Instant,
};

const SLOTS: usize = 8;
/// A real controller's idle cursor heartbeat interval. Pending turn receipts
/// use it too: shorter than a real long poll, so a finished turn ends promptly.
const HEARTBEAT: Duration = Duration::from_secs(1);

/// A node whose attempts last as long as their prompt says (`lasts <ms>`).
struct TimedNode {
    inner: Arc<Controller>,
    attempts: std::sync::Mutex<HashMap<String, Started>>,
    released: AtomicBool,
    budget: std::sync::Mutex<Value>,
}

struct Started {
    chat: String,
    at: Instant,
    until: Instant,
}

impl TimedNode {
    fn new(fixture: &Fixture) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(Controller::new(fixture)),
            attempts: std::sync::Mutex::default(),
            released: AtomicBool::new(false),
            budget: std::sync::Mutex::new(json!({ "slots": 4, "limits": {} })),
        })
    }

    fn router(self: &Arc<Self>) -> Router {
        Router::new()
            .fallback(any(serve_timed))
            .with_state(self.clone())
    }

    fn busy(&self, attempt: &str) -> bool {
        self.attempts
            .lock()
            .unwrap()
            .get(attempt)
            .is_some_and(|started| Instant::now() < started.until)
    }

    /// Waits up to `limit` for `attempt` to end, and answers whether it still runs.
    async fn busy_for(&self, attempt: &str, limit: Duration) -> bool {
        let until = Instant::now() + limit;
        while self.busy(attempt) && Instant::now() < until {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        self.busy(attempt)
    }

    /// Ends the current turn of `chat`.
    fn finish(&self, chat: &str) {
        for started in self.attempts.lock().unwrap().values_mut() {
            if started.chat == chat {
                started.until = started.at;
            }
        }
    }

    /// Ends every turn that runs, and those that start later.
    fn finish_all(&self) {
        self.released.store(true, Ordering::Relaxed);
        for started in self.attempts.lock().unwrap().values_mut() {
            started.until = started.at;
        }
    }

    fn starts(&self, chat: &str) -> Vec<Instant> {
        let mut starts: Vec<_> = self
            .attempts
            .lock()
            .unwrap()
            .values()
            .filter(|started| started.chat == chat)
            .map(|started| started.at)
            .collect();
        starts.sort_unstable();
        starts
    }
}

fn lasts(plan: &Value) -> Duration {
    let prompt = plan["chat"]["execution"]["text"].as_str().unwrap_or("");
    let millis = prompt
        .split_once("lasts ")
        .and_then(|(_, rest)| rest.split_whitespace().next()?.parse().ok())
        .unwrap_or(0);
    Duration::from_millis(millis)
}

async fn serve_timed(State(node): State<Arc<TimedNode>>, request: Request) -> Response {
    let path = request.uri().path().to_owned();
    if path == "/node-budget" {
        let bytes = axum::body::to_bytes(request.into_body(), 65_536)
            .await
            .unwrap();
        *node.budget.lock().unwrap() = serde_json::from_slice(&bytes).unwrap();
        return Json(json!({})).into_response();
    }
    if path == "/health" {
        let response = serve_controller(State(node.inner.clone()), request).await;
        let bytes = axum::body::to_bytes(response.into_body(), 65_536)
            .await
            .unwrap();
        let mut health: Value = serde_json::from_slice(&bytes).unwrap();
        // Slots, not memory or disk, are the contended resource here.
        health["budget"] = node.budget.lock().unwrap().clone();
        for (field, value) in [
            ("cpu", 64),
            ("memoryMiB", 540_672),
            ("diskMiB", 16_777_216),
            ("diskTotalMiB", 16_777_216_u64),
        ] {
            health["capabilities"][field] = value.into();
        }
        return Json(health).into_response();
    }
    let attempt = path.split('/').nth(2).unwrap_or("").to_owned();
    let starting = request.method() == "POST"
        && path.starts_with("/runs/")
        && path.trim_matches('/').split('/').count() == 2;
    // Like a real controller, keep a running attempt observable however long
    // it lasts: turn receipts are long polls answered 202 while the turn runs,
    // and log cursors carry heartbeats until the output can end. A silent
    // controller is a lost controller after the client's reconnect grace.
    let receipt = path.contains("/turn/") && !path.ends_with("/start");
    if receipt && node.busy_for(&attempt, HEARTBEAT).await {
        return StatusCode::ACCEPTED.into_response();
    }
    if path.ends_with("/logs") && node.busy(&attempt) {
        let inner = node.inner.clone();
        let heartbeats = futures_util::stream::unfold(node, move |node| {
            let attempt = attempt.clone();
            async move {
                let heartbeat = axum::body::Bytes::from_static(b"{\"type\":\"heartbeat\"}\n");
                node.busy_for(&attempt, HEARTBEAT)
                    .await
                    .then_some((Ok(heartbeat), node))
            }
        });
        let output = futures_util::stream::once(async move {
            serve_controller(State(inner), request)
                .await
                .into_body()
                .into_data_stream()
        })
        .flatten()
        .map(|chunk| chunk.map_err(std::io::Error::other));
        return fixture_log_response(Body::from_stream(heartbeats.chain(output)));
    }
    if path.ends_with("/wait") {
        while node.busy(&attempt) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    let response = serve_controller(State(node.inner.clone()), request).await;
    if starting {
        let plans = node.inner.plans.lock().await;
        let plan = plans.iter().find(|plan| plan["id"] == attempt).unwrap();
        let at = Instant::now();
        let lasts = if node.released.load(Ordering::Relaxed) {
            Duration::ZERO
        } else {
            lasts(plan)
        };
        node.attempts.lock().unwrap().insert(
            attempt,
            Started {
                chat: text(plan, "runId").to_owned(),
                at,
                until: at + lasts,
            },
        );
    }
    response
}

/// Sends as an authenticated person, through the worker's own API.
struct Person {
    client: reqwest::Client,
    url: String,
    session: String,
}

impl Person {
    async fn new(fixture: &Fixture) -> Self {
        Self {
            client: reqwest::Client::new(),
            url: fixture.url.clone(),
            session: text(
                &common::relay_fixture::context(&fixture.service).await,
                "value",
            )
            .to_owned(),
        }
    }

    async fn post(&self, path: &str, body: &Value) -> Value {
        let response = self
            .client
            .post(format!("{}{path}", self.url))
            .header("x-test-relay-token", &self.session)
            .json(body)
            .send()
            .await
            .unwrap();
        let status = response.status();
        let body = response.text().await.unwrap();
        assert!(status.is_success(), "{path}: {status} {body}");
        serde_json::from_str(&body).unwrap()
    }

    async fn chat(&self) -> String {
        text(&self.post("/api/chats", &json!({})).await, "id").to_owned()
    }

    async fn send(&self, chat: &str, prompt: &str) {
        self.post(&format!("/api/chats/{chat}/messages"), &message(prompt))
            .await;
    }
}

/// A worker with one node of `slots` slots, and a person who writes to it.
async fn saturable(slots: usize) -> (Fixture, Arc<TimedNode>, Person, tokio::task::JoinHandle<()>) {
    let mut fixture = Fixture::new().await;
    fixture.stop(false).await;
    let node = TimedNode::new(&fixture);
    let server = fixture.serve_runner(node.router()).await;
    cairn_installation::nodes::refresh_local(&fixture.service)
        .await
        .unwrap();
    let store = &fixture.service.store;
    let mut local = store
        .node_boundary(cairn_installation::nodes::LOCAL_NODE_ID)
        .await
        .unwrap()
        .unwrap();
    local["slots"] = slots.into();
    store.put_node_fixture(local).await.unwrap();
    fixture.seed_codex_home().await;
    fixture.start().await;
    let person = Person::new(&fixture).await;
    (fixture, node, person, server)
}

async fn started(node: &TimedNode, chat: &str, turns: usize) {
    eventually(
        WORKER_FIXTURE_TIMEOUT,
        Duration::from_millis(20),
        async || (node.starts(chat).len() == turns).then_some(()),
    )
    .await;
}

#[tokio::test]
async fn people_start_while_background_work_saturates_the_node() {
    let (mut fixture, node, person, server) = saturable(SLOTS).await;
    let resumed = person.chat().await;
    person.send(&resumed, "lasts 1").await;
    fixture.chat_run(&resumed).await;
    fixture.until_finished(&resumed).await;

    let mut background = Vec::new();
    for _ in 0..SLOTS + 2 {
        background.push(fixture.start_chat(message("lasts 600000")).await);
    }
    for chat in &background {
        fixture.chat_run(chat).await;
    }
    // Turns queued in the same instant start in any order.
    let begun = |chat: &String| !node.starts(chat).is_empty();
    eventually(
        WORKER_FIXTURE_TIMEOUT,
        Duration::from_millis(20),
        async || {
            let running = background.iter().filter(|chat| begun(chat)).count();
            (running == SLOTS - 1).then_some(())
        },
    )
    .await;
    let (running, waiting): (Vec<_>, Vec<_>) =
        background.iter().cloned().partition(|chat| begun(chat));
    let reserved = |run: &Value| {
        run["status"] == RunStatus::Queued
            && text(run, "accountWaitReason").contains("for messages from people")
    };
    for chat in &waiting {
        fixture.until(chat, reserved).await;
    }

    // The environment of an earlier turn, then a new conversation, while every
    // background turn still runs.
    person.send(&resumed, "lasts 1").await;
    started(&node, &resumed, 2).await;
    fixture.until_finished(&resumed).await;
    let new = person.chat().await;
    person.send(&new, "lasts 1").await;
    started(&node, &new, 1).await;
    fixture.until_finished(&new).await;

    for chat in &running {
        let run = fixture.service.store.run(chat).await.unwrap();
        assert_eq!(run["status"], RunStatus::Running);
        assert_eq!(node.starts(chat).len(), 1);
    }
    for chat in &waiting {
        assert!(node.starts(chat).is_empty());
        let run = fixture.service.store.run(chat).await.unwrap();
        assert_eq!(run["status"], RunStatus::Queued);
    }
    node.finish_all();
    for chat in &background {
        let run = fixture.until_finished(chat).await;
        assert_eq!(run["status"], RunStatus::Succeeded, "{run}");
        assert_eq!(node.starts(chat).len(), 1, "a background turn ran twice");
    }
    fixture.stop(false).await;
    server.abort();
}

#[tokio::test]
async fn a_freed_slot_goes_to_the_next_person_and_skips_a_stopped_message() {
    let (mut fixture, node, person, server) = saturable(4).await;
    let mut background = Vec::new();
    for _ in 0..3 {
        background.push(fixture.start_chat(message("lasts 600000")).await);
    }
    for chat in &background {
        started(&node, chat, 1).await;
    }
    let first = person.chat().await;
    person.send(&first, "lasts 600000").await;
    started(&node, &first, 1).await;

    // All four slots are busy. Background work queues before two more people.
    let late = fixture.start_chat(message("lasts 1")).await;
    let full = |run: &Value| text(run, "accountWaitReason").contains("has 0 free slots");
    fixture.chat_run(&late).await;
    fixture.until(&late, full).await;
    let (stopped, next) = (person.chat().await, person.chat().await);
    for chat in [&stopped, &next] {
        person.send(chat, "lasts 600000").await;
        fixture.chat_run(chat).await;
        fixture.until(chat, full).await;
    }
    person
        .post(&format!("/api/chats/{stopped}/stop"), &json!({}))
        .await;
    fixture
        .until(&stopped, |run| run["status"] == RunStatus::Cancelled)
        .await;

    node.finish(&background[0]);
    started(&node, &next, 1).await;
    assert!(node.starts(&late).is_empty());
    assert!(node.starts(&stopped).is_empty());

    node.finish_all();
    for chat in background.iter().chain([&first, &next, &late]) {
        let run = fixture.until_finished(chat).await;
        assert_eq!(run["status"], RunStatus::Succeeded, "{run}");
        assert_eq!(node.starts(chat).len(), 1);
    }
    assert!(node.starts(&stopped).is_empty());
    fixture.stop(false).await;
    server.abort();
}

/// Without a reserve, only the order protects people.
#[tokio::test]
async fn people_pass_the_backlog_of_a_small_node() {
    let (mut fixture, node, person, server) = saturable(1).await;
    let running = fixture.start_chat(message("lasts 600000")).await;
    started(&node, &running, 1).await;
    let task = fixture.start_chat(message("lasts 1")).await;
    let asked = fixture.start_chat(message("lasts 1")).await;
    let new = person.chat().await;
    fixture.chat_run(&asked).await;
    // A person waits for the task that holds up their question.
    person.send(&asked, "lasts 1").await;
    person.send(&new, "lasts 1").await;
    let full = |run: &Value| text(run, "accountWaitReason").contains("has 0 free slots");
    for chat in [&task, &asked, &new] {
        fixture.chat_run(chat).await;
        fixture.until(chat, full).await;
    }

    node.finish_all();
    for chat in [&task, &asked, &new] {
        let run = fixture.until_finished(chat).await;
        assert_eq!(run["status"], RunStatus::Succeeded, "{run}");
    }
    let first = |chat: &str| node.starts(chat)[0];
    assert!(first(&asked).max(first(&new)) < first(&task));
    assert_eq!(node.starts(&task).len(), 1);
    fixture.stop(false).await;
    server.abort();
}

struct Usage {
    cpu_ms: u64,
    peak_kib: u64,
}

fn usage(fixture: &Fixture) -> Usage {
    let pid = fixture.process.as_ref().unwrap().id().unwrap();
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
    let fields: Vec<_> = stat.rsplit_once(") ").unwrap().1.split(' ').collect();
    let ticks: u64 = fields[11].parse::<u64>().unwrap() + fields[12].parse::<u64>().unwrap();
    let status = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    let peak = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .and_then(|value| value.split_whitespace().next()?.parse().ok())
        .unwrap();
    Usage {
        cpu_ms: ticks * 10,
        peak_kib: peak,
    }
}

fn percentile(sorted: &[u128], percent: usize) -> u128 {
    sorted[(sorted.len() * percent).div_ceil(100).max(1) - 1]
}

/// A saturated node: a fixed background backlog, and people who resume old and
/// recent conversations or open new ones while it drains. Prints what they waited,
/// what the background completed and what the manager spent.
///
/// `CAIRN_MEASURE_ROUNDS` (default 3) repeats the scenario on fresh data, and
/// `CAIRN_MEASURE_STRETCH` (default 1) multiplies how long background turns last.
/// Zero measures an unsaturated baseline with instantaneous turns.
#[tokio::test]
#[ignore = "local measurement"]
async fn measure_message_wait_and_background_throughput() {
    const BACKGROUND: u64 = 32;
    let setting = |name: &str, default: u64| {
        std::env::var(name)
            .ok()
            .and_then(|value| value.parse().ok())
            .unwrap_or(default)
    };
    let rounds = setting("CAIRN_MEASURE_ROUNDS", 3);
    let stretch = setting("CAIRN_MEASURE_STRETCH", 1);
    let mut waits: HashMap<&str, Vec<u128>> = HashMap::new();
    let mut report = String::new();
    for round in 0..rounds {
        let (mut fixture, node, person, server) = saturable(SLOTS).await;
        let person = Arc::new(person);

        // Conversations with an environment on the node, older than the backlog.
        let mut old = Vec::new();
        for _ in 0..2 {
            let chat = person.chat().await;
            person.send(&chat, "lasts 10").await;
            fixture.chat_run(&chat).await;
            fixture.until_finished(&chat).await;
            old.push(chat);
        }
        let mut backlog = Vec::new();
        let started = Instant::now();
        for index in 0..BACKGROUND {
            // 2-4 s, spread deterministically, so that slots do not free in lockstep.
            let millis = 2_000 + (index * 7 + round * 3) % 11 * 200;
            backlog.push(
                fixture
                    .start_chat(message(&format!("lasts {}", millis * stretch)))
                    .await,
            );
        }
        // Instantaneous turns cannot hold slots. Otherwise require simultaneous use.
        if stretch > 0 {
            eventually(
                Duration::from_secs(120),
                Duration::from_millis(10),
                async || {
                    let attempts = node.attempts.lock().unwrap();
                    let now = Instant::now();
                    let active = attempts
                        .values()
                        .filter(|attempt| now < attempt.until && backlog.contains(&attempt.chat))
                        .count();
                    (active >= SLOTS - 1).then_some(())
                },
            )
            .await;
        }

        let before = usage(&fixture);
        let mut sends = Vec::new();
        for (index, (kind, existing)) in [
            ("resumed", Some(old[0].clone())),
            ("new", None),
            ("resumed", Some(old[1].clone())),
            ("new", None),
            ("new", None),
            ("new", None),
        ]
        .into_iter()
        .enumerate()
        {
            let (person, node) = (person.clone(), node.clone());
            sends.push(async move {
                tokio::time::sleep(Duration::from_millis(500 + 1_100 * index as u64)).await;
                let chat = match existing {
                    Some(chat) => chat,
                    None => person.chat().await,
                };
                let previous = node.starts(&chat).len();
                let sent = Instant::now();
                person.send(&chat, "lasts 400").await;
                let start = eventually(
                    Duration::from_secs(120),
                    Duration::from_millis(10),
                    async || node.starts(&chat).get(previous).copied(),
                )
                .await;
                (kind, start.duration_since(sent).as_millis())
            });
        }
        let drain = async {
            for chat in &backlog {
                fixture.chat_run(chat).await;
                let run = fixture.until_finished(chat).await;
                assert_eq!(run["status"], RunStatus::Succeeded, "{run}");
                assert_eq!(node.starts(chat).len(), 1, "a background turn ran twice");
            }
            started.elapsed().as_secs_f64()
        };
        let (elapsed, samples) = tokio::join!(drain, futures_util::future::join_all(sends));
        for (kind, wait) in samples {
            waits.entry(kind).or_default().push(wait);
        }
        let after = usage(&fixture);
        let database: u64 = ["manager.db", "manager.db-wal"]
            .iter()
            .filter_map(|name| fixture.service.config.data_dir.join(name).metadata().ok())
            .map(|file| file.len())
            .sum();
        let load = if stretch == 0 {
            "unsaturated baseline"
        } else {
            "saturated"
        };
        writeln!(
            report,
            "round {round} ({load}): {BACKGROUND} background turns in {elapsed:.1} s ({:.2}/s), manager CPU {} ms, peak {} MiB, database {} KiB",
            BACKGROUND as f64 / elapsed,
            after.cpu_ms - before.cpu_ms,
            after.peak_kib / 1024,
            database / 1024,
        )
        .unwrap();
        fixture.stop(false).await;
        server.abort();
    }
    for (kind, values) in &mut waits {
        values.sort_unstable();
        writeln!(
            report,
            "{kind}: n={} p50={} ms p95={} ms max={} ms {values:?}",
            values.len(),
            percentile(values, 50),
            percentile(values, 95),
            values.last().unwrap(),
        )
        .unwrap();
    }
    println!("{report}");
}
