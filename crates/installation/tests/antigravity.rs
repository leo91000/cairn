mod common;

use cairn_installation::{
    accounts::broker, antigravity, config::Config, provider::Provider, service::Service,
    validation::text,
};
use serde_json::{Value, json};
use std::{
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant, SystemTime},
};
use tempfile::TempDir;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const KEY: &str = "synthetic-gemini-key-never-a-real-credential";
const MODEL: &str = "gemini-4-neon";
const RUN: &str = "antigravity-test";
const PLAN_REFUSAL: &str = "This is a Cairn plan turn";
const NATIVE_QUESTION_REFUSAL: &str = "Antigravity's own question tool is unavailable in Cairn";

/// The executable Cairn launches as `agy`. Integration tests run from a test
/// executable whose own `antigravity-hook` mode does not exist, so the hook
/// configuration Cairn writes is pointed at the package's `cairn` binary first.
/// `base_url` redirects a native release to a local model server: Cairn strips
/// ambient `GOOGLE_GEMINI_*` variables from the native environment.
fn launcher(root: &Path, binary: &str, base_url: Option<&str>) -> String {
    let test = std::env::current_exe().unwrap();
    let cairn = env!("CARGO_BIN_EXE_cairn");
    let base = base_url.map_or_else(String::new, |url| {
        format!("export GOOGLE_GEMINI_BASE_URL='{url}'\n")
    });
    let script = format!(
        "#!/bin/sh\nhooks=\"$HOME/.gemini/config/hooks.json\"\n\
         if [ -f \"$hooks\" ]; then sed -i 's|{test}|{cairn}|g' \"$hooks\"; fi\n\
         {base}if [ \"${{1-}}\" = 'usage' ] || [ \"${{2-}}\" = '/usage' ]; then\n\
           exec bash -c 'exec \"$@\"' cairn-quota '{binary}' \"$@\"\n\
         fi\n\
         exec '{binary}' \"$@\"\n",
        test = test.display(),
    );
    let path = root.join("agy-launcher.sh");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path.to_string_lossy().into_owned()
}

async fn service(root: &TempDir) -> Arc<Service> {
    service_with(root, &common::fixture("antigravity.mjs")).await
}

async fn service_with(root: &TempDir, binary: &str) -> Arc<Service> {
    Service::new(Config {
        antigravity_bin: launcher(root.path(), binary, None),
        ..common::config(root.path())
    })
    .await
    .unwrap()
}

/// The root of a test with a short deadline that includes syncing a receipt or an
/// outcome, such as the 1.2 seconds of Stop. It is in memory where Linux allows it,
/// so a busy disk cannot use up that time.
fn memory_dir() -> TempDir {
    let memory = TempDir::new_in("/dev/shm").ok().filter(|root| {
        // Some containers refuse to execute files there, such as this launcher.
        std::process::Command::new(launcher(root.path(), "true", None))
            .env("HOME", root.path())
            .status()
            .is_ok_and(|status| status.success())
    });
    memory.unwrap_or_else(|| TempDir::new().unwrap())
}

async fn connect(s: &Service, kind: &str, secret: &str) -> Value {
    serde_json::to_value(
        s.accounts
            .connect_api_key(s, Provider::Antigravity, "Antigravity", kind, secret, None)
            .await
            .unwrap(),
    )
    .unwrap()
}

fn service_account() -> Value {
    json!({
        "type": "service_account",
        "project_id": "synthetic-project",
        "private_key": "-----BEGIN PRIVATE KEY-----\nsynthetic-private-key\n-----END PRIVATE KEY-----\n",
        "client_email": "agent@synthetic-project.iam.gserviceaccount.com",
    })
}

fn google_cloud_secret() -> String {
    json!({ "credentials": service_account(), "location": "us-central1" }).to_string()
}

fn plan(root: &TempDir, slug: &str, body: &str) -> Value {
    json!({
        "sandbox": "yolo",
        "model": MODEL,
        "antigravityModel": slug,
        "cwd": root.path(),
        "inputDirectory": root.path().join("inbox"),
        "output": root.path().join("result.md"),
        "instructions": "Be concise.",
        "reasoning": "high",
        "execution": { "messageId": "initial", "text": body, "attachments": [] },
    })
}

async fn fixture_paid_retry(s: &Service, root: &TempDir, body: &str) -> Value {
    let mut seed = plan(root, "gemini-4-neon-high", "Create a conversation.");
    seed["execution"]["messageId"] = "seed".into();
    let (result, initial) = run(s, seed).await;
    result.unwrap();
    let mut retry = plan(root, "gemini-4-neon-high", body);
    retry["sessionId"] = thread(&initial).into();
    retry["execution"]["recovery"] = true.into();
    retry["antigravityRetryAttempt"] = 1.into();
    retry["antigravityRetryAuthorized"] = true.into();
    retry
}

/// The lease's native home, where the fixture keeps its log and conversations.
fn native_home(s: &Service) -> PathBuf {
    common::run_home(s, Provider::Antigravity, RUN)
}

fn records(home: &Path, kind: &str) -> Vec<Value> {
    std::fs::read_to_string(home.join("agy-fixture.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|record| record["type"] == kind)
        .collect()
}

fn write_inbox(root: &TempDir, messages: &Value) {
    write_inbox_at(root.path(), messages);
}

fn write_inbox_at(root: &Path, messages: &Value) {
    let inbox = root.join("inbox");
    std::fs::create_dir_all(&inbox).unwrap();
    let temporary = inbox.join(".messages.json.tmp");
    std::fs::write(&temporary, messages.to_string()).unwrap();
    std::fs::rename(temporary, inbox.join("messages.json")).unwrap();
}

/// Runs one Cairn turn through the adapter with a leased account and its broker.
/// `react` sees each event as it arrives, to steer the turn or ask a side question.
async fn run_with(
    s: &Service,
    plan: Value,
    react: impl FnMut(&Value) + Send,
) -> (cairn_installation::error::Result<()>, Vec<Value>) {
    run_cancellable(s, plan, CancellationToken::new(), 256, react).await
}

async fn run_cancellable(
    s: &Service,
    plan: Value,
    cancel: CancellationToken,
    output_capacity: usize,
    mut react: impl FnMut(&Value) + Send,
) -> (cairn_installation::error::Result<()>, Vec<Value>) {
    let lease = s
        .accounts
        .acquire(s, RUN, Provider::Antigravity, text(&plan, "model"))
        .await
        .unwrap()
        .expect("an Antigravity account is leased");
    let broker = broker::serve(s, &lease).await.unwrap();
    let mut config = s.config.clone();
    config.home = lease.home.parent().unwrap().to_owned();
    let (tx, mut rx) = mpsc::channel(output_capacity);
    let task = tokio::spawn(async move { antigravity::run(&config, plan, tx, cancel).await });
    let mut events = Vec::new();
    let collected = tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(event) = rx.recv().await {
            react(&event);
            events.push(event);
        }
    })
    .await;
    collected.expect("native turn must finish or fail without hanging");
    let result = task.await.unwrap();
    // The launch removed its credential files itself: on an execution node the lease's
    // manager-side cleanup never reaches that disk.
    for file in [
        "cairn-adc.json",
        ".gemini/antigravity-cli/antigravity-oauth-token",
    ] {
        assert!(
            !lease.home.join(file).exists(),
            "{file} outlived the launch"
        );
    }
    drop(broker);
    s.accounts.release(s, &lease).await.unwrap();
    (result, events)
}

async fn run(s: &Service, plan: Value) -> (cairn_installation::error::Result<()>, Vec<Value>) {
    run_with(s, plan, |_| {}).await
}

fn thread(events: &[Value]) -> String {
    text(
        events
            .iter()
            .find(|e| e["type"] == "thread.started")
            .expect("the native conversation started"),
        "thread_id",
    )
    .to_owned()
}

fn delivered(events: &[Value], id: &str) -> bool {
    events
        .iter()
        .any(|e| e["type"] == "chat.delivered" && e["messageId"] == id)
}

fn completed<'a>(events: &'a [Value], kind: &str) -> Vec<&'a Value> {
    events
        .iter()
        .filter(|e| e["type"] == "item.completed" && e["item"]["type"] == kind)
        .map(|e| &e["item"])
        .collect()
}

fn efforts(model: &Value) -> Vec<&str> {
    model["supportedReasoningEfforts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| text(e, "reasoningEffort"))
        .collect()
}

#[tokio::test]
async fn gemini_keys_stay_private_and_catalogs_group_levels_across_account_kinds() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let providers = Provider::Antigravity
        .driver()
        .api_key_providers(&s)
        .await
        .unwrap();
    assert_eq!(
        providers,
        json!([{ "id": "gemini", "name": "Gemini API" }, { "id": "google-cloud", "name": "Google Cloud" }])
    );
    let empty = s.antigravity.models(&s).await.unwrap();
    assert_eq!(empty["models"], json!([]));
    assert!(text(&empty, "error").contains("Connect an Antigravity account"));

    let account = connect(&s, "gemini", KEY).await;
    assert_eq!(account["modelProvider"], "gemini");
    assert_eq!(account["modelProviderName"], "Gemini API");
    assert_eq!(account["state"], "ready");
    assert!(!account.to_string().contains(KEY));
    assert!(
        s.accounts
            .connect_api_key(&s, Provider::Antigravity, "Again", "gemini", KEY, None)
            .await
            .unwrap_err()
            .message
            .contains("already connected")
    );
    assert!(
        s.accounts
            .connect_api_key(
                &s,
                Provider::Antigravity,
                "Bad",
                "gemini",
                "two words",
                None
            )
            .await
            .is_err()
    );

    let catalog = s.antigravity.models(&s).await.unwrap();
    assert_eq!(catalog["error"], "", "{catalog}");
    let models = catalog["models"].as_array().unwrap();
    let ids = models.iter().map(|m| text(m, "model")).collect::<Vec<_>>();
    assert_eq!(
        ids,
        [
            "gemini-4-neon",
            "gemini-3.5-flash",
            "gemini-3-flash-preview"
        ]
    );
    assert_eq!(models[0]["displayName"], "Gemini 4 Neon");
    assert_eq!(models[0]["description"], "Via Gemini API");
    assert_eq!(models[0]["defaultReasoningEffort"], "high");
    assert_eq!(models[0]["isDefault"], true);
    assert_eq!(efforts(&models[0]), ["low", "high", "xhigh"]);
    assert_eq!(models[0]["routes"], json!([]));
    assert!(models[0].get("slugs").is_none());
    assert_eq!(efforts(&models[2]), Vec::<&str>::new());
    assert_eq!(
        s.antigravity
            .resolve(&s, "gemini", MODEL, "xhigh")
            .await
            .unwrap()
            .as_deref(),
        Some("gemini-4-neon-xhigh")
    );
    assert_eq!(
        s.antigravity
            .resolve(&s, "gemini", "gemini-3.5-flash", "")
            .await
            .unwrap()
            .as_deref(),
        Some("gemini-3.5-flash")
    );
    // Each listing ran in a private directory that no longer holds credentials.
    let catalogs = s.config.data_dir.join("antigravity-catalog");
    assert!(
        std::fs::read_dir(&catalogs).map_or(true, |mut entries| entries.next().is_none()),
        "catalog listings must not leave credential copies"
    );

    // The broker hands a run the key; the run never reads the vault.
    let lease = s
        .accounts
        .acquire(&s, RUN, Provider::Antigravity, MODEL)
        .await
        .unwrap()
        .unwrap();
    let served = broker::serve(&s, &lease).await.unwrap();
    let credential = broker::request(
        &lease.home.join(broker::SOCKET),
        &broker::Request::default(),
        Duration::from_secs(2),
    )
    .await
    .unwrap();
    assert_eq!(credential, json!({ "kind": "gemini", "key": KEY }));
    drop(served);
    s.accounts.release(&s, &lease).await.unwrap();

    // A Google Cloud account joins the catalog: shared models keep only shared levels.
    let cloud = connect(&s, "google-cloud", &google_cloud_secret()).await;
    assert_eq!(cloud["modelProviderName"], "Google Cloud");
    assert!(!cloud.to_string().contains("synthetic-private-key"));
    let catalog = s.antigravity.models(&s).await.unwrap();
    let models = catalog["models"].as_array().unwrap();
    let neon = models.iter().find(|m| m["model"] == MODEL).unwrap();
    assert_eq!(efforts(neon), ["low", "high"]);
    assert_eq!(neon["description"], "Via Gemini API, Google Cloud");
    let claude = models
        .iter()
        .find(|m| m["model"] == "claude-sonnet-4-6-thinking")
        .unwrap();
    assert_eq!(claude["description"], "Via Google Cloud");
    assert_eq!(claude["displayName"], "Claude Sonnet 4.6 (Thinking)");
    assert!(
        s.antigravity
            .resolve(&s, "gemini", "claude-sonnet-4-6-thinking", "")
            .await
            .unwrap()
            .is_none()
    );

    s.accounts.remove(&s, text(&account, "id")).await.unwrap();
    assert!(
        s.vault
            .get(&format!("antigravity-account:{}", text(&account, "id")))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_turn_streams_delivers_replays_its_receipt_and_resumes_the_conversation() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(&root, "gemini-4-neon-high", "Build the status panel");
    let (result, events) = run(&s, input.clone()).await;
    result.unwrap();
    let conversation = thread(&events);
    assert!(cairn_installation::validation::uuid(&conversation).is_ok());
    assert!(delivered(&events, "initial"));
    assert!(events.iter().any(|e| e["type"] == "chat.side.available"));
    let answer = std::fs::read_to_string(root.path().join("result.md")).unwrap();
    assert_eq!(
        answer,
        "I prepared a compact status panel. You asked: \"Build the status panel\". Earlier steps in this conversation: 0."
    );
    let messages = completed(&events, "agent_message");
    assert!(messages.iter().any(|m| m["text"] == answer.as_str()));
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "item.updated" && e["item"]["text"] == answer)
    );
    // Streaming updates the item before it completes.
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "item.started" && e["item"]["type"] == "agent_message")
    );
    assert_eq!(
        events.last().unwrap()["type"],
        "turn.completed",
        "{events:?}"
    );
    assert!(!serde_json::to_string(&events).unwrap().contains(KEY));

    let home = native_home(&s);
    let launches = records(&home, "launch");
    assert_eq!(launches.len(), 1);
    let launch = &launches[0];
    let args = launch["args"].as_array().unwrap();
    for expected in [
        "--input-format",
        "stream-json",
        "--output-format",
        "--dangerously-skip-permissions",
        "--disable-slash-commands",
        "-p=",
    ] {
        assert!(args.contains(&json!(expected)), "{expected} in {args:?}");
    }
    assert_eq!(launch["model"], "gemini-4-neon-high");
    assert_eq!(launch["mode"], "default");
    assert_eq!(launch["conversation"], Value::Null);
    assert_eq!(launch["settings"]["modelProvider"], "gemini");
    assert_eq!(launch["settings"]["disableSlashCommands"], true);
    assert_eq!(launch["settings"]["permissions"]["deny"], json!([]));
    assert_eq!(launch["env"]["GEMINI_API_KEY"], KEY);
    assert_eq!(launch["env"]["HOME"], home.to_string_lossy().as_ref());
    assert_eq!(launch["env"]["AGY_CLI_DISABLE_AUTO_UPDATE"], "true");
    assert_eq!(
        launch["env"]["BASH_ENV"],
        home.join("cairn-shell-env.sh").to_string_lossy().as_ref()
    );
    assert!(launch["env"].get("AGY_ADC_AUTH").is_none());
    assert!(launch["env"].get("DBUS_SESSION_BUS_ADDRESS").is_none());
    assert_eq!(launch["geminiMd"], "Be concise.");
    assert_eq!(launch["mcpConfig"], json!({ "mcpServers": {} }));
    assert_eq!(launch["token"], Value::Null);
    assert_eq!(
        records(&home, "message")
            .iter()
            .map(|m| text(m, "content"))
            .collect::<Vec<_>>(),
        ["Build the status panel"]
    );
    // Shell commands get the shell's HOME back, without the run's credentials.
    let shell = std::fs::read_to_string(home.join("cairn-shell-env.sh")).unwrap();
    assert!(shell.contains(&format!(
        "export HOME='{}'",
        home.parent().unwrap().display()
    )));
    assert!(shell.contains("unset GEMINI_API_KEY"));
    let receipt_path = root.path().join("result.antigravity-receipt.json");
    let receipt = std::fs::read_to_string(&receipt_path).unwrap();
    assert!(!receipt.contains(KEY));

    // A completed receipt replays without agy.
    let (tx, mut rx) = mpsc::channel(128);
    let config = Config {
        antigravity_bin: "/nonexistent-agy".into(),
        ..s.config.clone()
    };
    antigravity::run(&config, input.clone(), tx, CancellationToken::new())
        .await
        .unwrap();
    let mut replayed = Vec::new();
    while let Some(event) = rx.recv().await {
        replayed.push(event);
    }
    assert!(delivered(&replayed, "initial"));
    assert!(
        completed(&replayed, "agent_message")
            .iter()
            .any(|m| m["text"] == answer.as_str())
    );
    assert_eq!(replayed.last().unwrap()["type"], "turn.completed");
    assert_eq!(records(&home, "launch").len(), 1);

    // The next message resumes the same native conversation with its history.
    let mut follow_up = input;
    follow_up["sessionId"] = conversation.clone().into();
    follow_up["execution"]["messageId"] = "follow-up".into();
    follow_up["execution"]["text"] = "Now add the project status.".into();
    follow_up["output"] = root
        .path()
        .join("follow-up.md")
        .to_string_lossy()
        .into_owned()
        .into();
    let (result, events) = run(&s, follow_up).await;
    result.unwrap();
    assert_eq!(thread(&events), conversation);
    assert!(delivered(&events, "follow-up"));
    assert!(!delivered(&events, "initial"));
    let launches = records(&home, "launch");
    assert_eq!(launches.len(), 2);
    assert_eq!(launches[1]["conversation"], conversation.as_str());
    let args = launches[1]["args"].as_array().unwrap();
    assert!(
        args.windows(2)
            .any(|w| w[0] == "--conversation" && w[1] == conversation.as_str())
    );
    assert_eq!(args.last().unwrap(), "-p=");
    assert_eq!(
        std::fs::read_to_string(root.path().join("follow-up.md")).unwrap(),
        "I prepared a compact status panel. You asked: \"Now add the project status.\". Earlier steps in this conversation: 2."
    );
}

#[tokio::test]
async fn planned_native_pause_cannot_certify_a_prior_headless_disconnect() {
    let root = memory_dir();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let mut input = plan(&root, "gemini-4-neon-high", "fixture:agy-closed-output");
    input["backend"] = "native".into();
    let cancel = CancellationToken::new();
    let stop = async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !root.path().join("agy-closed-output").exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        cancel.cancel();
    };
    let ((result, events), ()) = tokio::join!(
        run_cancellable(&s, input, cancel.clone(), 256, |_| {}),
        stop
    );
    assert!(delivered(&events, "initial"));
    assert_ne!(
        result.unwrap_err().code.as_deref(),
        Some(cairn_installation::background_jobs::environment::ADAPTER_STOPPED)
    );
}

#[tokio::test]
async fn planned_native_headless_pause_cannot_repeat_an_unacknowledged_input() {
    for steer in [false, true] {
        let root = memory_dir();
        let s = service(&root).await;
        connect(&s, "gemini", KEY).await;
        let pending = "fixture:agy-hold-user-step";
        let initial = if steer {
            "fixture:agy-slow=1000"
        } else {
            pending
        };
        let mut input = plan(&root, "gemini-4-neon-high", initial);
        input["backend"] = "native".into();
        input["antigravitySettings"]["permissions"]["deny"] = json!(["command(*)"]);
        let cancel = CancellationToken::new();
        let stop = async {
            tokio::time::timeout(Duration::from_secs(10), async {
                while !root.path().join("agy-before-user-step").exists() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await
            .unwrap();
            cancel.cancel();
        };
        let ((result, events), ()) = tokio::join!(
            run_cancellable(&s, input.clone(), cancel.clone(), 256, |event| {
                if steer && event["type"] == "chat.delivered" && event["messageId"] == "initial" {
                    write_inbox(&root, &json!([{ "id": "steer", "text": pending }]));
                }
            }),
            stop
        );
        assert!(result.unwrap_err().message.contains("execution stopped"));
        assert_eq!(delivered(&events, "initial"), steer);
        assert!(events.iter().any(
            |e| e["type"] == "antigravity.stop_disposition" && e["requiresFreshInput"] == true
        ));
        input["sessionId"] = thread(&events).into();
        input["execution"]["recovery"] = true.into();
        let sent = records(&native_home(&s), "message").len();
        let (result, _) = run(&s, input).await;
        assert!(result.is_err());
        assert_eq!(records(&native_home(&s), "message").len(), sent);
    }
}

#[tokio::test]
async fn steering_messages_join_the_running_process_in_order() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:agy-slow=1500 Build the status panel",
    );
    let mut steered = false;
    let (result, events) = run_with(&s, input, |event| {
        if event["type"] == "chat.delivered" && event["messageId"] == "initial" && !steered {
            steered = true;
            write_inbox(
                &root,
                &json!([{ "id": "steer", "text": "Also add the project status." }]),
            );
        }
    })
    .await;
    result.unwrap();
    assert!(delivered(&events, "initial") && delivered(&events, "steer"));
    let home = native_home(&s);
    assert_eq!(records(&home, "launch").len(), 1, "one native process");
    assert_eq!(
        records(&home, "message")
            .iter()
            .map(|m| text(m, "content"))
            .collect::<Vec<_>>(),
        [
            "fixture:agy-slow=1500 Build the status panel",
            "Also add the project status."
        ]
    );
    // The reply is the answer to the last message, after both native turns.
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        "I prepared a compact status panel. You asked: \"Also add the project status.\". Earlier steps in this conversation: 2."
    );
    let receipt: Value = serde_json::from_slice(
        &std::fs::read(root.path().join("result.antigravity-receipt.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(receipt["submissions"], json!(["initial", "steer"]));
    assert_eq!(receipt["complete"], true);
}

#[tokio::test]
async fn ordinary_turns_run_native_tools_through_cairns_hook() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let (result, events) = run(
        &s,
        plan(
            &root,
            "gemini-4-neon-high",
            "fixture:agy-tools Mark the workspace",
        ),
    )
    .await;
    result.unwrap();
    let home = native_home(&s);
    let hooks = records(&home, "hook");
    assert_eq!(
        hooks
            .iter()
            .map(|h| (text(h, "tool"), text(h, "decision")))
            .collect::<Vec<_>>(),
        [
            ("list_dir", "allow"),
            ("run_command", "allow"),
            ("write_file", "allow")
        ],
        "{hooks:?}"
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("agy-command.txt")).unwrap(),
        "fixture-command\n"
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("agy-written.txt")).unwrap(),
        "fixture file"
    );
    let commands = completed(&events, "command_execution");
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0]["status"], "completed");
    assert_eq!(commands[0]["aggregated_output"], "ran\n");
    let tools = completed(&events, "mcp_tool_call");
    assert!(tools.iter().any(|t| t["server"] == "Antigravity"
        && t["tool"] == "write_file"
        && t["status"] == "completed"));
}

#[tokio::test]
async fn plan_turns_refuse_shell_and_writes_in_the_hook_and_native_rules() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let mut input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:agy-tools Plan the workspace changes",
    );
    input["planning"] = true.into();
    input["sandbox"] = "read-only".into();
    // Native settings from the agent's configuration only add restrictions.
    input["antigravitySettings"] = json!({
        "enableTerminalSandbox": true,
        "permissions": { "deny": ["command(rm)"] },
    });
    let (result, events) = run(&s, input).await;
    result.unwrap();
    let home = native_home(&s);
    let hooks = records(&home, "hook");
    let decisions = hooks
        .iter()
        .map(|h| (text(h, "tool"), text(h, "decision")))
        .collect::<Vec<_>>();
    assert_eq!(
        decisions,
        [
            ("list_dir", "allow"),
            ("run_command", "deny"),
            ("write_file", "deny")
        ],
        "{hooks:?}"
    );
    assert!(text(&hooks[1], "reason").starts_with(PLAN_REFUSAL));
    assert!(!root.path().join("agy-command.txt").exists());
    assert!(!root.path().join("agy-written.txt").exists());
    let commands = completed(&events, "command_execution");
    assert_eq!(commands[0]["status"], "failed");
    assert!(text(commands[0], "aggregated_output").contains(PLAN_REFUSAL));

    let launch = &records(&home, "launch")[0];
    let args = launch["args"].as_array().unwrap();
    assert!(args.windows(2).any(|w| w[0] == "--mode" && w[1] == "plan"));
    let deny = launch["settings"]["permissions"]["deny"]
        .as_array()
        .unwrap();
    for rule in [
        "command(*)",
        "write_file(*)",
        "read_url(*)",
        "execute_url(*)",
        "download_url(*)",
        "command(rm)",
    ] {
        assert!(deny.contains(&json!(rule)), "{rule} in {deny:?}");
    }
    assert_eq!(launch["settings"]["enableTerminalSandbox"], true);
    let message = text(&records(&home, "message")[0], "content").to_owned();
    assert!(message.starts_with("Shell commands, file changes and subagents are unavailable"));
    // The plan turn ran in a fresh native HOME, removed with its credentials afterwards,
    // while the run's own native state kept its ordinary hook policy untouched.
    assert!(
        launch["env"]["HOME"]
            .as_str()
            .unwrap()
            .ends_with("/plan-turn")
    );
    assert!(!home.join("plan-turn").exists());
    assert!(!home.join("cairn-hook-policy.json").exists());
}

#[tokio::test]
async fn plan_turns_refuse_repositories_that_define_antigravity_commands() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    std::fs::create_dir_all(root.path().join(".agents")).unwrap();
    std::fs::write(root.path().join(".agents/hooks.json"), "{}").unwrap();
    let mut input = plan(&root, "gemini-4-neon-high", "Plan the workspace changes");
    input["planning"] = true.into();
    input["sandbox"] = "read-only".into();
    let (result, _) = run(&s, input).await;
    let error = result.unwrap_err();
    assert_eq!(error.status, 409);
    assert!(
        error.message.contains(".agents/hooks.json"),
        "{}",
        error.message
    );
    // agy never started: its repository hooks could not run.
    assert!(records(&native_home(&s), "launch").is_empty());
}

#[tokio::test]
async fn side_questions_refuse_repositories_that_define_antigravity_commands() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    std::fs::create_dir_all(root.path().join(".agents")).unwrap();
    std::fs::write(root.path().join(".agents/mcp_config.json"), "{}").unwrap();
    let input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:agy-slow=3000 Build the status panel",
    );
    let mut asked = false;
    let (result, events) = run_with(&s, input, |event| {
        if event["type"] == "chat.delivered" && !asked {
            asked = true;
            write_inbox(
                &root,
                &json!([{ "id": "side-message", "sideQuestion": { "id": "side-1", "text": "Why?" } }]),
            );
        }
    })
    .await;
    // The ordinary turn runs: YOLO turns may use repository configuration.
    result.unwrap();
    let failed = events
        .iter()
        .find(|e| e["type"] == "chat.side.failed")
        .unwrap_or_else(|| panic!("no side failure: {events:?}"));
    assert!(
        text(failed, "error").contains(".agents/mcp_config.json"),
        "{failed}"
    );
    assert!(events.iter().all(|e| e["type"] != "chat.side.answered"));
}

#[tokio::test]
async fn runs_wait_with_an_explanation_when_no_account_offers_the_model() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    s.antigravity.models(&s).await.unwrap();
    let error = s
        .accounts
        .acquire(&s, RUN, Provider::Antigravity, "gemini-unknown")
        .await
        .unwrap_err();
    assert!(
        error
            .message
            .contains("No enabled Antigravity account supports model gemini-unknown"),
        "{}",
        error.message
    );
}

/// A copy of `input` that sends `text` as message `id`, writing its own output.
fn next_message(root: &TempDir, input: &Value, id: &str, text: &str) -> Value {
    let mut next = input.clone();
    next["execution"]["messageId"] = id.into();
    next["execution"]["text"] = text.into();
    next["output"] = root
        .path()
        .join(format!("{id}.md"))
        .to_string_lossy()
        .into_owned()
        .into();
    next
}

#[tokio::test]
async fn plan_turns_resume_in_a_fresh_home_and_hand_their_steps_back() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let first = plan(&root, "gemini-4-neon-high", "Build the status panel");
    let (result, events) = run(&s, first.clone()).await;
    result.unwrap();
    let conversation = thread(&events);

    let mut planning = next_message(&root, &first, "plan", "Plan the next step");
    planning["sessionId"] = conversation.clone().into();
    planning["planning"] = true.into();
    planning["sandbox"] = "read-only".into();
    let (result, events) = run(&s, planning).await;
    result.unwrap();
    assert_eq!(thread(&events), conversation);
    // The fresh home resumed the conversation: it saw the first turn's two steps.
    assert!(
        std::fs::read_to_string(root.path().join("plan.md"))
            .unwrap()
            .ends_with("Earlier steps in this conversation: 2.")
    );
    assert!(!native_home(&s).join("plan-turn").exists());

    // The plan turn's steps are back in the run's native state.
    let mut follow_up = next_message(&root, &first, "after-plan", "Implement it");
    follow_up["sessionId"] = conversation.clone().into();
    let (result, _) = run(&s, follow_up).await;
    result.unwrap();
    assert!(
        std::fs::read_to_string(root.path().join("after-plan.md"))
            .unwrap()
            .ends_with("Earlier steps in this conversation: 4.")
    );
}

#[tokio::test]
async fn a_stopped_first_plan_turn_hands_its_conversation_back() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let mut planning = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:agy-slow=60000 Plan the status panel",
    );
    planning["planning"] = true.into();
    planning["sandbox"] = "read-only".into();
    let lease = s
        .accounts
        .acquire(&s, RUN, Provider::Antigravity, MODEL)
        .await
        .unwrap()
        .expect("an Antigravity account is leased");
    let broker = broker::serve(&s, &lease).await.unwrap();
    let mut config = s.config.clone();
    config.home = lease.home.parent().unwrap().to_owned();
    let (tx, mut rx) = mpsc::channel(256);
    let stop = CancellationToken::new();
    let cancel = stop.clone();
    let input = planning.clone();
    let task = tokio::spawn(async move { antigravity::run(&config, input, tx, cancel).await });
    // Stop once the native conversation exists, as a user pressing Stop would.
    let conversation = tokio::time::timeout(Duration::from_secs(20), async {
        while let Some(event) = rx.recv().await {
            if event["type"] == "chat.delivered" {
                break;
            }
        }
        let conversations = lease
            .home
            .join("plan-turn/.gemini/antigravity-cli/conversations");
        loop {
            if let Some(name) = std::fs::read_dir(&conversations)
                .ok()
                .and_then(|mut entries| entries.next())
                .and_then(Result::ok)
            {
                return name.file_name().to_string_lossy().replace(".db", "");
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the plan turn starts its conversation");
    stop.cancel();
    assert!(task.await.unwrap().is_err());
    drop(broker);
    s.accounts.release(&s, &lease).await.unwrap();
    assert!(
        lease
            .home
            .join(format!(
                ".gemini/antigravity-cli/conversations/{conversation}.db"
            ))
            .exists(),
        "the stopped plan turn lost its conversation"
    );
    assert!(!lease.home.join("plan-turn").exists());

    // The next ordinary turn resumes it.
    let mut follow_up = next_message(&root, &planning, "after-stop", "Build it");
    follow_up["planning"] = Value::Null;
    follow_up["sandbox"] = "yolo".into();
    follow_up["sessionId"] = conversation.clone().into();
    let (result, events) = run(&s, follow_up).await;
    result.unwrap();
    assert_eq!(thread(&events), conversation);
}

/// A plan turn after a first ordinary turn, in the run of `root`.
fn plan_after(root: &TempDir, first: &Value, conversation: &str) -> Value {
    let mut planning = next_message(root, first, "plan", "Plan the next step");
    planning["sessionId"] = conversation.into();
    planning["planning"] = true.into();
    planning["sandbox"] = "read-only".into();
    planning
}

#[tokio::test]
async fn plan_turns_refuse_conversations_redirected_by_a_link() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let first = plan(&root, "gemini-4-neon-high", "Build the status panel");
    let (result, events) = run(&s, first.clone()).await;
    result.unwrap();
    let conversation = thread(&events);
    // An earlier YOLO turn planted the conversation's journal as a link to a working
    // file, which SQLite would write through.
    let journal = native_home(&s).join(format!(
        ".gemini/antigravity-cli/conversations/{conversation}.db-wal"
    ));
    let target = root.path().join("main.rs");
    std::fs::write(&target, "fn main() {}\n").unwrap();
    std::os::unix::fs::symlink(&target, &journal).unwrap();
    let launches = records(&native_home(&s), "launch").len();
    let (result, _) = run(&s, plan_after(&root, &first, &conversation)).await;
    let error = result.unwrap_err();
    assert_eq!(error.status, 409, "{}", error.message);
    assert!(
        error.message.contains("replaced by a link"),
        "{}",
        error.message
    );
    assert_eq!(
        records(&native_home(&s), "launch").len(),
        launches,
        "agy never started"
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "fn main() {}\n");
}

#[tokio::test]
async fn native_configuration_adds_rules_to_ordinary_turns() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    common::save_native_configuration(
        &s,
        "antigravity",
        None,
        &json!({
            "enableTerminalSandbox": true,
            "permissions": { "deny": ["command(rm)"] },
        })
        .to_string(),
    )
    .await;
    connect(&s, "gemini", KEY).await;
    let mut input = plan(&root, "gemini-4-neon-high", "Build the status panel");
    input["antigravitySettings"] = json!({
        "enableTerminalSandbox": true,
        "permissions": { "deny": ["command(rm)"] },
    });
    let (result, _) = run(&s, input.clone()).await;
    result.unwrap();
    let launch = &records(&native_home(&s), "launch")[0];
    assert_eq!(
        launch["settings"]["permissions"],
        json!({ "deny": ["command(rm)"] })
    );
    assert_eq!(launch["settings"]["enableTerminalSandbox"], true);

    input["execution"]["messageId"] = "invalid".into();
    input["antigravitySettings"] = json!({ "permissions": { "deny": [1] } });
    let (result, _) = run(&s, input).await;
    assert!(
        result
            .unwrap_err()
            .message
            .contains("Invalid Antigravity native permissions")
    );
}

#[tokio::test]
async fn side_questions_answer_from_a_copy_without_touching_the_conversation() {
    let root = memory_dir();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:agy-slow=6000 Build the status panel",
    );
    let mut asked = false;
    let (result, events) = run_with(&s, input, |event| {
        if event["type"] == "chat.delivered" && !asked {
            asked = true;
            write_inbox(
                &root,
                &json!([{ "id": "side-message", "sideQuestion": { "id": "side-1", "text": "What did I ask for?" } }]),
            );
        }
    })
    .await;
    result.unwrap();
    let answered = events
        .iter()
        .find(|e| e["type"] == "chat.side.answered")
        .unwrap_or_else(|| panic!("no side answer: {events:?}"));
    assert_eq!(answered["sideQuestionId"], "side-1");
    // The copy held the running turn's user step, and the question was its last line.
    assert_eq!(
        answered["text"],
        "I prepared a compact status panel. You asked: \"What did I ask for?\". Earlier steps in this conversation: 1."
    );
    assert!(!delivered(&events, "side-message"));
    let home = native_home(&s);
    // The main process received only the user's message.
    assert_eq!(records(&home, "message").len(), 1);
    assert_eq!(records(&home, "launch").len(), 1);
    // The saved conversation has no trace of the side question.
    let database = home.join(format!(
        ".gemini/antigravity-cli/conversations/{}.db",
        thread(&events)
    ));
    let connection = rusqlite::Connection::open(database).unwrap();
    let steps = connection
        .prepare("SELECT role, content FROM steps ORDER BY step_index")
        .unwrap()
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    assert_eq!(steps.len(), 2, "{steps:?}");
    assert!(
        steps
            .iter()
            .all(|(_, content)| !content.contains("What did I ask for?"))
    );
    assert!(!home.join("side-questions").exists());
}

#[tokio::test]
async fn cancelling_a_turn_stops_the_commands_agy_started() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:agy-command fixture:agy-slow=60000 Run the build",
    );
    let lease = s
        .accounts
        .acquire(&s, RUN, Provider::Antigravity, MODEL)
        .await
        .unwrap()
        .expect("an Antigravity account is leased");
    let broker = broker::serve(&s, &lease).await.unwrap();
    let mut config = s.config.clone();
    config.home = lease.home.parent().unwrap().to_owned();
    let (tx, mut rx) = mpsc::channel(256);
    let stop = CancellationToken::new();
    let cancel = stop.clone();
    let task = tokio::spawn(async move { antigravity::run(&config, input, tx, cancel).await });
    let drain = tokio::spawn(async move { while rx.recv().await.is_some() {} });
    let pid_file = native_home(&s).join("agy-command.pid");
    let pid: i32 = tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            if let Ok(pid) = std::fs::read_to_string(&pid_file)
                && let Ok(pid) = pid.trim().parse()
            {
                return pid;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("the command starts");
    // A killed command may stay a zombie until its new parent reaps it.
    let alive = |pid: i32| {
        std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
            stat.rsplit_once(')')
                .is_some_and(|(_, rest)| !rest.trim_start().starts_with('Z'))
        })
    };
    assert!(alive(pid));

    stop.cancel();
    assert!(task.await.unwrap().is_err());
    let stopped = tokio::time::timeout(Duration::from_secs(10), async {
        while alive(pid) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    assert!(stopped.is_ok(), "the command outlived the cancelled turn");
    drain.abort();
    drop(broker);
    s.accounts.release(&s, &lease).await.unwrap();
}

#[tokio::test]
async fn quota_failures_report_exhaustion() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let (result, events) = run(
        &s,
        plan(
            &root,
            "gemini-4-neon-high",
            "fixture:agy-429 Build the status panel",
        ),
    )
    .await;
    let error = result.unwrap_err();
    assert_eq!(
        error.message,
        "Usage limit reached for Antigravity. Check this account's quota or connect another account."
    );
    assert!(delivered(&events, "initial"));
    assert!(!events.iter().any(|e| e["type"] == "turn.completed"));
    let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
    assert_eq!(failure["error"]["code"], "usage_limit_reached");
    assert_eq!(failure["error"]["automaticRecovery"], false);
    assert_eq!(
        failure["error"]["resetsAt"],
        chrono::DateTime::parse_from_rfc3339("2030-11-28T08:35:49Z")
            .unwrap()
            .timestamp_millis()
    );
}

#[tokio::test]
async fn capacity_and_unknown_429_refusals_keep_separate_diagnostics() {
    for (prompt, code, delay) in [
        (
            "fixture:agy-capacity-429",
            "antigravity_model_capacity",
            Some(42_000),
        ),
        (
            "fixture:agy-unknown-429",
            "antigravity_request_refused",
            None,
        ),
        (
            "fixture:agy-stderr-429",
            "antigravity_rate_limit",
            Some(42_000),
        ),
    ] {
        let root = TempDir::new().unwrap();
        let s = service(&root).await;
        connect(&s, "gemini", KEY).await;
        let (result, events) = run(&s, plan(&root, "gemini-4-neon-high", prompt)).await;
        assert_eq!(result.unwrap_err().code.as_deref(), Some(code));
        let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
        assert_eq!(failure["error"]["code"], code);
        assert_eq!(failure["error"]["providerCode"], 429);
        assert_eq!(failure["error"]["providerStatus"], "RESOURCE_EXHAUSTED");
        assert_eq!(failure["error"]["retryAfterMs"].as_i64(), delay);
        assert_eq!(
            failure["error"]["automaticRecovery"],
            prompt == "fixture:agy-capacity-429"
        );
        if prompt != "fixture:agy-stderr-429" {
            assert_eq!(
                failure["error"]["providerErrorId"],
                "741aa0bc-0c03-4d5a-9ca0-75d3372c4931-9"
            );
        }
        assert!(!cairn_installation::run_output::exhausted(failure));
        assert!(!failure.to_string().contains("short_error"));
    }
}

#[tokio::test]
async fn incomplete_native_evidence_prevents_automatic_replay() {
    for (suffix, expected_delay) in [
        ("fixture:agy-partial-error", Some(42_000)),
        ("fixture:agy-late-diagnostic", None),
        ("fixture:agy-malformed-native-output", Some(42_000)),
        ("fixture:agy-unknown-native-output", Some(42_000)),
        ("fixture:agy-malformed-diagnostic", Some(42_000)),
    ] {
        let root = memory_dir();
        let s = service(&root).await;
        connect(&s, "gemini", KEY).await;
        let prompt = format!("fixture:agy-capacity-429 {suffix}");
        let (result, events) = run(&s, plan(&root, "gemini-4-neon-high", &prompt)).await;
        let code = "antigravity_model_capacity";
        assert_eq!(result.unwrap_err().code.as_deref(), Some(code));
        let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
        assert_eq!(failure["error"]["retryAfterMs"].as_i64(), expected_delay);
        assert_eq!(failure["error"]["automaticRecovery"], false);
    }
}

#[tokio::test]
async fn an_authorized_retry_reports_when_preflight_prevents_submission() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let mut input = plan(&root, "gemini-4-neon-high", "Show a status panel.");
    input["sandbox"] = "read-only".into();
    input["antigravityRetryAttempt"] = 1.into();
    input["antigravityRetryAuthorized"] = true.into();
    let (result, events) = run(&s, input).await;
    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some(antigravity::PREFLIGHT_FAILED_CODE)
    );
    assert!(events.is_empty());
    assert!(records(&native_home(&s), "launch").is_empty());
}

#[tokio::test]
async fn a_failed_steer_does_not_authorize_replaying_the_execution_input() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:agy-slow=1500 Finish the initial input",
    );
    let mut steered = false;
    let (result, events) = run_with(&s, input.clone(), |event| {
        if event["type"] == "chat.delivered" && event["messageId"] == "initial" && !steered {
            steered = true;
            write_inbox(
                &root,
                &json!([{ "id": "steer", "text": "fixture:agy-capacity-429 Only this input fails." }]),
            );
        }
    })
    .await;
    assert!(result.is_err());
    assert!(delivered(&events, "initial") && delivered(&events, "steer"));
    let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
    assert_eq!(failure["error"]["code"], "antigravity_model_capacity");
    assert!(text(&failure["error"], "message").contains("Send a new message to continue"));
    assert_eq!(failure["error"]["automaticRecovery"], false);
}

#[tokio::test]
async fn a_manager_authorized_retry_uses_the_same_native_session() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(&root, "gemini-4-neon-high", "fixture:agy-capacity-once");
    let (result, initial) = run(&s, input.clone()).await;
    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("antigravity_model_capacity")
    );
    let mut scheduled = input;
    scheduled["sessionId"] = thread(&initial).into();
    scheduled["execution"]["recovery"] = true.into();
    scheduled["antigravityRetryAttempt"] = 1.into();
    scheduled["antigravityRetryAuthorized"] = true.into();
    let (result, events) = run(&s, scheduled).await;
    result.unwrap();
    assert_eq!(thread(&events), thread(&initial));
    assert!(events.iter().any(|e| e["type"] == "turn.completed"));
}

#[tokio::test]
async fn malformed_acp_frames_after_submission_require_a_new_message() {
    for fault in [
        "fixture:bad-acp-frame",
        "fixture:wrong-acp-id",
        "fixture:malformed-acp-update",
        "fixture:malformed-acp-update-params",
        "fixture:malformed-acp-reply-error",
        "fixture:malformed-acp-prompt-result",
        "fixture:malformed-acp-text-chunk",
    ] {
        let root = TempDir::new().unwrap();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        connect(&s, "gemini", KEY).await;

        let (result, events) = run(&s, plan(&root, "gemini-4-neon-high", fault)).await;

        assert_eq!(
            result.unwrap_err().code.as_deref(),
            Some("antigravity_acp_unconfirmed")
        );
        assert!(
            events
                .iter()
                .any(|e| e["error"]["requiresFreshInput"] == true)
        );
        assert!(!events.iter().any(|e| e["type"] == "turn.completed"));
    }
}

#[tokio::test]
async fn interrupted_acp_streams_publish_the_complete_partial_answer_before_failure() {
    for (marker, code) in [
        (
            "fixture:acp-interrupted-answer",
            "antigravity_acp_unconfirmed",
        ),
        ("fixture:acp-interrupted-answer-eof", "antigravity_error"),
    ] {
        let root = TempDir::new().unwrap();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        connect(&s, "gemini", KEY).await;

        let (result, events) = run(&s, plan(&root, "gemini-4-neon-high", marker)).await;

        assert_eq!(result.unwrap_err().code.as_deref(), Some(code), "{marker}");
        let failure = events
            .iter()
            .position(|event| event["type"] == "turn.failed")
            .unwrap();
        assert_eq!(events[failure]["error"]["requiresFreshInput"], true);
        let answers = completed(&events[..failure], "agent_message");
        assert_eq!(answers.len(), 1, "{marker}");
        assert_eq!(answers[0]["text"], "First part, second part.", "{marker}");
        assert!(!events.iter().any(|event| event["type"] == "turn.completed"));
    }
}

#[tokio::test]
async fn terminal_acp_failures_settle_only_unfinished_tool_activity() {
    for (marker, code) in [
        ("fixture:unfinished-acp-tool", "antigravity_error"),
        ("fixture:unfinished-acp-tool-internal", "antigravity_error"),
        ("fixture:unfinished-acp-tool-eof", "antigravity_error"),
        (
            "fixture:unfinished-acp-tool-invalid",
            "antigravity_acp_unconfirmed",
        ),
    ] {
        let root = TempDir::new().unwrap();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        connect(&s, "gemini", KEY).await;

        let (result, events) = run(&s, plan(&root, "gemini-4-neon-high", marker)).await;

        assert_eq!(result.unwrap_err().code.as_deref(), Some(code), "{marker}");
        let started = events
            .iter()
            .find(|event| {
                event["type"] == "item.started" && event["item"]["command"] == "printf unfinished"
            })
            .unwrap();
        assert_eq!(started["item"]["status"], "in_progress", "{marker}");
        let tools = completed(&events, "command_execution");
        assert_eq!(tools.len(), 2, "{marker}");
        assert_eq!(tools[0]["status"], "completed", "{marker}");
        assert_eq!(tools[0]["aggregated_output"], "finished", "{marker}");
        assert_eq!(tools[1]["id"], started["item"]["id"], "{marker}");
        assert_eq!(tools[1]["status"], "failed", "{marker}");
        assert_eq!(
            tools[1]["aggregated_output"],
            "partial output\n\nAntigravity ended this tool before confirming its result.",
            "{marker}"
        );
    }
}

#[tokio::test]
async fn nontext_acp_content_disables_automatic_retry() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(&root, "gemini-4-neon-high", "fixture:nontext-acp-chunk");

    let (result, events) = run(&s, input).await;

    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("antigravity_model_capacity")
    );
    let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
    assert_eq!(failure["error"]["automaticRecovery"], false);
}

#[tokio::test]
async fn trusted_worker_stderr_authorizes_retry_before_any_native_work() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:worker-stderr-acp-capacity",
    );

    let (result, events) = run(&s, input).await;

    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("antigravity_model_capacity")
    );
    let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
    assert_eq!(failure["error"]["automaticRecovery"], true);
    let receipt: Value = serde_json::from_slice(
        &std::fs::read(root.path().join("result.antigravity-receipt.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        receipt["acpRefusal"],
        json!({ "submissionId": "initial", "beforeWork": true })
    );
}

#[tokio::test]
async fn corroborated_acp_refusals_keep_structured_retry_veto_and_delay() {
    for prompt in [
        "fixture:structured-acp-refusal",
        "fixture:structured-acp-refusal-nested",
        "fixture:structured-acp-refusal-embedded",
    ] {
        let root = TempDir::new().unwrap();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        connect(&s, "gemini", KEY).await;

        let (result, events) = run(&s, plan(&root, "gemini-4-neon-high", prompt)).await;

        assert_eq!(
            result.unwrap_err().code.as_deref(),
            Some("antigravity_model_capacity"),
            "{prompt}"
        );
        let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
        assert_eq!(failure["error"]["retryable"], false, "{prompt}");
        assert_eq!(failure["error"]["retryAfterMs"], 21_000, "{prompt}");
        assert_eq!(
            failure["error"]["providerErrorId"], "13fc9f67-e977-4cf5-b873-ea8da69cc5ec",
            "{prompt}"
        );
        assert_eq!(failure["error"]["automaticRecovery"], false, "{prompt}");
    }
}

#[tokio::test]
async fn a_refused_acp_notice_resumes_history_without_resubmitting_the_original_input() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let original = "fixture:accept-acp-steer Complete the work once.";
    let mut input = plan(&root, "gemini-4-neon-high", original);
    input["execution"]["attachments"] = json!([{
        "id": uuid::Uuid::new_v4(),
        "kind": "file",
        "name": "single-use-notes.md",
    }]);
    write_inbox(
        &root,
        &json!([{ "id": "disk-notice", "text": "fixture:operational-acp-refusal", "operationalNotice": true }]),
    );

    let (result, events) = run(&s, input.clone()).await;

    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("antigravity_model_capacity")
    );
    assert!(delivered(&events, "initial"));
    let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
    assert_eq!(failure["error"]["automaticRecovery"], false);
    assert_ne!(failure["error"]["requiresFreshInput"], true);
    let receipt: Value = serde_json::from_slice(
        &std::fs::read(root.path().join("result.antigravity-receipt.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        receipt["acpRefusal"],
        json!({ "submissionId": "disk-notice", "beforeWork": false })
    );

    input["sessionId"] = thread(&events).into();
    input["execution"]["recovery"] = true.into();
    input["antigravityManualResume"] = true.into();
    let (result, events) = run(&s, input).await;

    result.unwrap();
    assert!(events.iter().any(|e| e["type"] == "turn.completed"));
    let prompts = records(root.path(), "acp_prompt");
    assert_eq!(prompts.len(), 3);
    assert!(text(&prompts[0], "text").contains("single-use-notes.md"));
    assert_eq!(text(&prompts[1], "text"), "fixture:operational-acp-refusal");
    let continuation = text(&prompts[2], "text");
    assert!(continuation.contains("Continue from the saved Antigravity conversation."));
    assert!(!continuation.contains(original) && !continuation.contains("single-use-notes.md"));
}

#[tokio::test]
async fn damaged_acp_diagnostics_cannot_authorize_automatic_retry() {
    for (fault, code) in [
        (
            "fixture:damaged-acp-diagnostic",
            "antigravity_model_capacity",
        ),
        (
            "fixture:damaged-acp-after-valid",
            "antigravity_model_capacity",
        ),
        ("fixture:invalid-acp-diagnostic-fields", "antigravity_error"),
        ("fixture:empty-acp-diagnostic", "antigravity_error"),
        ("fixture:invalid-acp-legacy-errorinfo", "antigravity_error"),
        ("fixture:damaged-acp-go-details", "antigravity_error"),
        (
            "fixture:damaged-acp-go-details-missing-reason",
            "antigravity_error",
        ),
        ("fixture:multiple-acp-native-warnings", "antigravity_error"),
        (
            "fixture:empty-acp-with-warning",
            "antigravity_model_capacity",
        ),
        (
            "fixture:invalid-acp-retry-veto",
            "antigravity_model_capacity",
        ),
        (
            "fixture:invalid-acp-retry-delay",
            "antigravity_model_capacity",
        ),
        (
            "fixture:invalid-acp-quota-detail",
            "antigravity_model_capacity",
        ),
    ] {
        let root = TempDir::new().unwrap();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        connect(&s, "gemini", KEY).await;
        let input = plan(&root, "gemini-4-neon-high", fault);

        let (result, events) = run(&s, input).await;

        assert_eq!(result.unwrap_err().code.as_deref(), Some(code), "{fault}");
        let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
        assert_eq!(failure["error"]["automaticRecovery"], false);
        assert_eq!(failure["error"]["requiresFreshInput"], true);
        assert!(
            !cairn_installation::run_output::exhausted(failure),
            "{fault}"
        );
    }
}

#[tokio::test]
async fn embedded_acp_refusals_require_valid_native_retry_metadata() {
    for (prompt, valid) in [
        ("fixture:embedded-acp-diagnostic", false),
        ("fixture:embedded-acp-diagnostic-warning", false),
        ("fixture:embedded-acp-diagnostic-trailing", false),
        ("fixture:embedded-acp-diagnostic-overflow", false),
        ("fixture:embedded-acp-diagnostic-valid", true),
        (
            "fixture:embedded-acp-diagnostic-warning fixture:embedded-acp-diagnostic-valid",
            true,
        ),
    ] {
        let root = TempDir::new().unwrap();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        connect(&s, "gemini", KEY).await;

        let (result, events) = run(&s, plan(&root, "gemini-4-neon-high", prompt)).await;

        let code = if valid {
            "antigravity_model_capacity"
        } else {
            "antigravity_error"
        };
        assert_eq!(result.unwrap_err().code.as_deref(), Some(code), "{prompt}");
        let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
        assert_eq!(failure["error"]["automaticRecovery"], valid, "{prompt}");
        if valid {
            assert_eq!(failure["error"]["retryAfterMs"], 19_000, "{prompt}");
        } else {
            assert_eq!(failure["error"]["requiresFreshInput"], true, "{prompt}");
        }
    }
}

#[tokio::test]
async fn unverified_acp_errors_cannot_report_account_failures() {
    for fault in [
        "fixture:unverified-acp-quota",
        "fixture:unverified-acp-quota-empty",
        "fixture:unverified-acp-quota-damaged",
        "fixture:unverified-acp-quota-eof",
        "fixture:unverified-acp-auth",
    ] {
        let root = TempDir::new().unwrap();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        connect(&s, "gemini", KEY).await;

        let (result, events) = run(&s, plan(&root, "gemini-4-neon-high", fault)).await;

        assert_eq!(
            result.unwrap_err().code.as_deref(),
            Some("antigravity_error"),
            "{fault}"
        );
        let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
        assert_eq!(failure["error"]["requiresFreshInput"], true, "{fault}");
        assert!(
            !cairn_installation::run_output::exhausted(failure),
            "{fault}"
        );
        assert!(
            failure["error"]["accountQuotaExhausted"].is_null(),
            "{fault}"
        );
        assert!(failure["error"]["refusalId"].is_null(), "{fault}");
    }
}

#[tokio::test]
async fn setup_failure_keeps_the_unsent_input_available_for_explicit_acp_resume() {
    for before_spawn in [false, true] {
        let root = TempDir::new().unwrap();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        connect(&s, "gemini", KEY).await;
        let seed = plan(
            &root,
            "gemini-4-neon-high",
            "fixture:accept-acp-steer Open a session.",
        );
        let (result, events) = run(&s, seed).await;
        result.unwrap();
        let conversation = thread(&events);

        let original = "fixture:accept-acp-steer Handle these new notes.";
        let mut input = plan(&root, "gemini-4-neon-low", original);
        input["sessionId"] = conversation.clone().into();
        input["execution"]["messageId"] = "pending".into();
        input["execution"]["attachments"] = json!([{
            "id": uuid::Uuid::new_v4(),
            "kind": "file",
            "name": "preflight-notes.md",
        }]);
        let launcher = Path::new(&s.config.antigravity_bin);
        let saved_launcher = if before_spawn {
            let saved = std::fs::read(launcher).unwrap();
            std::fs::write(launcher, "#!/bin/sh\nexit 127\n").unwrap();
            Some(saved)
        } else {
            None
        };
        let (result, events) = run(&s, input.clone()).await;
        let error = result.unwrap_err();
        if let Some(saved) = saved_launcher {
            std::fs::write(launcher, saved).unwrap();
            assert_eq!(
                error.code.as_deref(),
                Some(antigravity::CLI_UNAVAILABLE_CODE)
            );
        } else {
            assert!(error.message.contains("does not offer the requested model"));
        }
        assert!(!delivered(&events, "pending"));
        assert_eq!(records(root.path(), "acp_prompt").len(), 1);

        let receipt: Value = serde_json::from_slice(
            &std::fs::read(root.path().join("result.antigravity-receipt.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(receipt["messageId"], "pending");
        assert_eq!(receipt["preparedSession"], conversation);
        assert_eq!(receipt["submissions"], json!([]));

        input["antigravityModel"] = "gemini-4-neon-high".into();
        input["execution"]["recovery"] = true.into();
        input["antigravityManualResume"] = true.into();
        let (result, events) = run(&s, input).await;
        result.unwrap();
        assert_eq!(thread(&events), conversation);
        assert!(delivered(&events, "pending"));
        let prompts = records(root.path(), "acp_prompt");
        assert_eq!(prompts.len(), 2);
        let sent = text(&prompts[1], "text");
        assert!(sent.contains(original) && sent.contains("preflight-notes.md"));
    }
}

#[tokio::test]
async fn manual_acp_resume_sends_proven_unstarted_input_in_a_saved_session() {
    for interrupted_rollback in [false, true] {
        let root = TempDir::new().unwrap();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        connect(&s, "gemini", KEY).await;
        let mut previous = plan(
            &root,
            "gemini-4-neon-high",
            "fixture:accept-acp-steer Prepare a session.",
        );
        previous["execution"]["messageId"] = "prior".into();
        let (result, events) = run(&s, previous).await;
        result.unwrap();

        let receipt_path = root.path().join("result.antigravity-receipt.json");
        if interrupted_rollback {
            let armed = json!({
                "messageId": "initial",
                "submissions": ["initial"],
                "delivered": [],
                "previouslyDelivered": ["prior"],
                "operationalNotices": [],
                "complete": false,
                "acp": true,
                "lastSubmissionAcp": true,
                "pendingAcpAdmission": "initial",
                "answer": "",
            });
            std::fs::write(&receipt_path, armed.to_string()).unwrap();
        }

        let original = "fixture:accept-acp-steer Handle a new input.";
        let mut input = plan(&root, "gemini-4-neon-high", original);
        input["sessionId"] = thread(&events).into();
        input["execution"]["recovery"] = false.into();
        input["antigravityManualResume"] = true.into();
        input["antigravityInputNeverStarted"] = true.into();
        input["execution"]["attachments"] = json!([{
            "id": uuid::Uuid::new_v4(), "kind": "file", "name": "unstarted-notes.md",
        }]);

        let (result, events) = run(&s, input).await;

        result.unwrap();
        assert!(delivered(&events, "initial"));
        let prompts = records(root.path(), "acp_prompt");
        assert_eq!(prompts.len(), 2);
        let sent = text(&prompts[1], "text");
        assert!(sent.starts_with(original) && sent.contains("unstarted-notes.md"));
        assert_eq!(prompts[0]["sessionId"], prompts[1]["sessionId"]);
        let receipt: Value = serde_json::from_slice(&std::fs::read(receipt_path).unwrap()).unwrap();
        assert_eq!(receipt["submissions"], json!(["initial"]));
        assert!(receipt["pendingAcpAdmission"].is_null());
    }
}

#[tokio::test]
async fn acp_side_question_rejects_a_partial_answer_with_stderr_failure() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let home = native_home(&s);
    let input = plan(&root, "gemini-4-neon-high", "fixture:hold-main-for-side");

    let (result, events) = run_with(&s, input, |event| {
        if event["type"] == "thread.started" {
            let directory = home.join(".gemini/antigravity-cli/conversations");
            std::fs::create_dir_all(&directory).unwrap();
            rusqlite::Connection::open(directory.join(format!("{}.db", text(event, "thread_id"))))
                .unwrap()
                .execute_batch("CREATE TABLE fixture (id INTEGER)")
                .unwrap();
            write_inbox(
                &root,
                &json!([{
                    "id": "side-message",
                    "sideQuestion": { "id": "side-1", "text": "fixture:side-stderr-quota" },
                }]),
            );
        }

        if event["sideQuestionId"] == "side-1"
            && matches!(
                text(event, "type"),
                "chat.side.failed" | "chat.side.answered"
            )
        {
            std::fs::write(root.path().join("acp-side-settled"), "").unwrap();
        }
    })
    .await;

    result.unwrap();
    let failure = events
        .iter()
        .find(|e| e["type"] == "chat.side.failed")
        .unwrap_or_else(|| panic!("no side failure: {events:?}"));
    assert_eq!(failure["sideQuestionId"], "side-1");
    assert!(
        text(failure, "error").contains("could not answer"),
        "{failure}"
    );
    assert_eq!(
        completed(&events, "agent_message")[0]["text"],
        "Main answer"
    );
    assert!(
        !events
            .iter()
            .any(|e| e["type"] == "chat.side.answered" || e["type"] == "turn.failed")
    );
}

#[tokio::test]
async fn native_acp_keeps_disk_evidence_from_a_long_local_write_failure() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let mut input = plan(&root, "gemini-4-neon-high", "fixture:acp-long-disk-error");
    input["backend"] = json!("native");

    let (result, events) = run(&s, input).await;
    result.unwrap();
    let failed = events
        .iter()
        .find(|event| event["type"] == "item.completed" && event["item"]["tool"] == "write_file")
        .unwrap();
    assert!(cairn_installation::run_output::native_disk_failure_hint(
        failed
    ));
    assert!(!failed.to_string().contains("PRIVATE FILE DIAGNOSTIC"));
    assert!(failed["item"]["result"].is_null());
}

#[tokio::test]
async fn acp_projects_native_file_paths_without_recording_the_bodies() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(&root, "gemini-4-neon-high", "fixture:acp-file-projection");

    let (result, events) = run(&s, input).await;

    result.unwrap();
    for event in &events {
        let event = event.to_string();
        assert!(!event.contains("synthetic-read-body"));
        assert!(!event.contains("synthetic-write-body"));
        assert!(!event.contains("private-"));
    }
    let tools = completed(&events, "mcp_tool_call");
    for (name, path) in [
        ("read_file", "read.txt"),
        ("write_file", "write.txt"),
        ("grep_search", "read.txt"),
    ] {
        let tool = tools
            .iter()
            .find(|tool| tool["tool"] == name && tool["status"] == "completed")
            .unwrap();
        assert_eq!(tool["arguments"], json!({ "Path": path }));
        assert!(tool["result"].is_null());
    }
    let web_search = tools
        .iter()
        .find(|tool| tool["tool"] == "search_web")
        .unwrap();
    assert_eq!(web_search["arguments"], json!({ "query": "example query" }));
    assert_eq!(web_search["result"], "Example web result");
    let failed = tools
        .iter()
        .find(|tool| tool["arguments"]["Path"] == "missing.txt")
        .unwrap();
    assert_eq!(failed["error"], "File missing.txt was not found");
    assert!(failed["result"].is_null());
    let oversized = tools
        .iter()
        .find(|tool| tool["arguments"]["Path"] == "oversized.txt")
        .unwrap();
    assert_eq!(
        oversized["error"],
        "Antigravity reported a file tool error."
    );
    let commands = completed(&events, "command_execution");
    assert_eq!(commands[0]["aggregated_output"], "");
    let late = events
        .iter()
        .find(|event| event["type"] == "item.updated" && event["item"]["id"] == commands[0]["id"])
        .unwrap();
    assert_eq!(late["item"]["command"], "printf late-tool");
    assert_eq!(late["item"]["status"], "completed");
    assert_eq!(late["item"]["aggregated_output"], "late command output");
    let large = commands
        .iter()
        .find(|item| item["command"] == "printf large-tool")
        .unwrap();
    let late = events
        .iter()
        .find(|event| event["type"] == "item.updated" && event["item"]["id"] == large["id"])
        .unwrap();
    assert_eq!(
        late["item"]["aggregated_output"],
        "ordinary output ".repeat(200)
    );
    let location = tools
        .iter()
        .find(|item| item["arguments"]["Path"] == "old-location.txt")
        .unwrap();
    let late = events
        .iter()
        .find(|event| event["type"] == "item.updated" && event["item"]["id"] == location["id"])
        .unwrap();
    assert_eq!(late["item"]["arguments"]["Path"], "new-location.txt");
    let mcp = tools
        .iter()
        .find(|tool| tool["server"] == "fixture")
        .unwrap();
    assert_eq!(mcp["arguments"], json!({ "visible": true }));
    assert_eq!(mcp["result"], json!({ "retained": true }));
    let changes = completed(&events, "file_change");
    assert_eq!(
        changes[0]["changes"],
        json!([{ "path": "write.txt", "kind": "update" }])
    );
    let replacement = events
        .iter()
        .find(|event| event["type"] == "item.updated" && event["item"]["id"] == changes[0]["id"])
        .unwrap();
    assert_eq!(
        replacement["item"]["changes"],
        json!([
            { "path": "write.txt", "kind": "update" },
            { "path": "additional.txt", "kind": "update" },
        ])
    );
    for (path, kind) in [
        ("created.txt", "add"),
        ("default-create.txt", "add"),
        ("appended.txt", "update"),
    ] {
        let changed = changes
            .iter()
            .find(|item| item["changes"][0]["path"] == path)
            .unwrap();
        assert_eq!(changed["changes"], json!([{ "path": path, "kind": kind }]));
        assert!(
            !events.iter().any(
                |event| event["type"] == "item.updated" && event["item"]["id"] == changed["id"]
            )
        );
    }
    let mixed = changes
        .iter()
        .find(|item| item["changes"][0]["path"] == "mixed.txt")
        .unwrap();
    assert!(
        !events
            .iter()
            .any(|event| { event["type"] == "item.updated" && event["item"]["id"] == mixed["id"] })
    );
    assert!(
        changes.iter().any(|item| {
            item["changes"] == json!([{ "path": "removed.txt", "kind": "delete" }])
        })
    );
}

#[tokio::test]
async fn an_acp_request_rejected_before_admission_does_not_deliver_a_question_answer() {
    for (answer, code) in [
        (
            "fixture:acp-reject-before-admission",
            "antigravity_acp_unconfirmed",
        ),
        (
            "fixture:acp-reject-before-admission-missing",
            antigravity::SESSION_UNAVAILABLE_CODE,
        ),
    ] {
        let root = TempDir::new().unwrap();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        connect(&s, "gemini", KEY).await;
        write_inbox(
            &root,
            &json!([{ "id": "answer", "questionId": "fixture-question", "text": answer }]),
        );
        let input = plan(&root, "gemini-4-neon-high", "fixture:accept-acp-steer");

        let (result, events) = run(&s, input).await;

        assert_eq!(result.unwrap_err().code.as_deref(), Some(code));
        assert!(delivered(&events, "initial"));
        assert!(!delivered(&events, "answer"));
        assert!(!events.iter().any(|e| e["type"] == "turn.completed"));
    }
}

#[tokio::test]
async fn restricted_headless_recovery_preserves_a_new_turns_input() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let mut previous = plan(
        &root,
        "gemini-4-neon-high",
        "Create a headless conversation.",
    );
    let restriction = json!({ "permissions": { "deny": ["command(*)"] } });
    previous["antigravitySettings"] = restriction.clone();
    let (result, events) = run(&s, previous).await;
    result.unwrap();
    let conversation = thread(&events);
    let receipt_path = root.path().join("result.antigravity-receipt.json");
    let previous_receipt = std::fs::read(&receipt_path).unwrap();

    for manual in [false, true] {
        std::fs::write(&receipt_path, &previous_receipt).unwrap();
        let body = format!("Preserve this new headless request. Manual: {manual}.");
        let mut input = plan(&root, "gemini-4-neon-high", &body);
        input["antigravitySettings"] = restriction.clone();
        input["sessionId"] = conversation.clone().into();
        input["execution"]["messageId"] = format!("next-{manual}").into();
        input["execution"]["attachments"] = json!([{
            "id": uuid::Uuid::new_v4(),
            "kind": "file",
            "name": "recover-notes.md",
        }]);
        input["execution"]["recovery"] = true.into();
        input["antigravityManualResume"] = manual.into();

        let (result, events) = run(&s, input).await;

        result.unwrap();
        assert_eq!(thread(&events), conversation);
        let messages = records(&native_home(&s), "message");
        let sent = text(messages.last().unwrap(), "content");
        assert!(sent.contains(&body) && sent.contains("recover-notes.md"));
    }
}

#[tokio::test]
async fn interrupted_headless_turns_keep_their_input_after_an_acp_upgrade() {
    for manual in [false, true] {
        let root = TempDir::new().unwrap();
        let s = service(&root).await;
        connect(&s, "gemini", KEY).await;
        let body = "fixture:agy-slow=1500 Continue the work with these notes.";
        let mut input = plan(&root, "gemini-4-neon-high", body);
        input["execution"]["attachments"] = json!([{
            "id": uuid::Uuid::new_v4(),
            "kind": "file",
            "name": "pre-upgrade-notes.md",
        }]);

        let cancel = CancellationToken::new();
        let (result, events) = run_cancellable(&s, input.clone(), cancel.clone(), 256, |event| {
            if event["type"] == "chat.delivered" && event["messageId"] == "initial" {
                cancel.cancel();
            }
        })
        .await;
        assert!(result.unwrap_err().message.contains("execution stopped"));
        let conversation = thread(&events);
        let receipt: Value = serde_json::from_slice(
            &std::fs::read(root.path().join("result.antigravity-receipt.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(receipt["acp"], false);
        assert_eq!(receipt["complete"], false);
        assert_eq!(receipt["submissions"], json!(["initial"]));
        launcher(root.path(), &common::fixture("antigravity-acp.mjs"), None);

        input["sessionId"] = conversation.clone().into();
        input["execution"]["recovery"] = true.into();
        input["antigravityManualResume"] = manual.into();
        let (result, events) = run(&s, input).await;

        let messages = records(&native_home(&s), "message");
        if !manual {
            assert_eq!(
                result.unwrap_err().code.as_deref(),
                Some("antigravity_resume_required")
            );
            assert!(
                !events
                    .iter()
                    .any(|e| e["error"]["requiresFreshInput"] == true)
            );
            assert_eq!(messages.len(), 1);
            continue;
        }
        result.unwrap();
        assert_eq!(thread(&events), conversation);
        assert_eq!(messages.len(), 2);
        let sent = text(messages.last().unwrap(), "content");
        assert!(sent.contains(body) && sent.contains("pre-upgrade-notes.md"));
    }
}

#[tokio::test]
async fn managed_antigravity_stop_relays_a_controller_bootstrap_refusal() {
    use axum::{
        Json, Router,
        http::StatusCode,
        routing::{get, post},
    };
    use tokio::io::{AsyncBufReadExt, BufReader};

    use std::sync::atomic::{AtomicUsize, Ordering};

    for hold_post_reply in [false, true] {
        let observing_start = CancellationToken::new();
        let stopped = CancellationToken::new();
        let posts = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/runs/{attempt}",
                post({
                    let observing_start = observing_start.clone();
                    let stopped = stopped.clone();
                    let posts = posts.clone();
                    move || async move {
                        posts.fetch_add(1, Ordering::Relaxed);
                        if hold_post_reply {
                            observing_start.cancel();
                            stopped.cancelled().await;
                        }
                        StatusCode::OK
                    }
                })
                .delete({
                    let stopped = stopped.clone();
                    move || async move {
                        stopped.cancel();
                        StatusCode::OK
                    }
                }),
            )
            .route(
                "/runs/{attempt}/turn/{turn}/start",
                get({
                    let observing_start = observing_start.clone();
                    move || async move {
                        observing_start.cancel();
                        stopped.cancelled().await;
                        (
                            StatusCode::CONFLICT,
                            Json(json!({ "code": "antigravity_turn_not_admitted" })),
                        )
                    }
                }),
            );
        let (url, server) = common::serve_locally(app).await;
        let attempt = uuid::Uuid::new_v4().to_string();
        let turn = uuid::Uuid::new_v4().to_string();
        let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_cairn"))
            .args(["runner-client", &attempt])
            .env("RUNNER_URL", url)
            .env("RUNNER_TOKEN", "synthetic-stop-relay-token")
            .env("CAIRN_PROVIDER_TURN", &turn)
            .env("CAIRN_MANAGED_ANTIGRAVITY_STOP_DRAIN", "1")
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();

        tokio::time::timeout(Duration::from_secs(5), observing_start.cancelled())
            .await
            .unwrap();
        let pid = i32::try_from(child.id().unwrap()).unwrap();
        assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);

        let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
        let line = tokio::time::timeout(Duration::from_secs(5), stdout.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap(),
            json!({
                "type": "antigravity.controller_unstarted", "runnerId": attempt, "turnId": turn,
            })
        );
        let exit = tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(exit.code(), Some(143));
        assert_eq!(posts.load(Ordering::Relaxed), 1);
        server.abort();
    }
}

#[tokio::test]
async fn managed_antigravity_stop_relays_late_activity_from_the_same_turn() {
    use axum::{
        Json, Router,
        body::Body,
        http::StatusCode,
        routing::{get, post},
    };
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use futures_util::{StreamExt, stream};
    use tokio::io::{AsyncBufReadExt, BufReader};

    use std::sync::atomic::{AtomicUsize, Ordering};

    for (retained, pending) in [(false, false), (true, false), (false, true), (true, true)] {
        let waiting_for_cursor = CancellationToken::new();
        let waiting = waiting_for_cursor.clone();
        let posts = Arc::new(AtomicUsize::new(0));
        let stopped = CancellationToken::new();
        let stop_request = stopped.clone();
        let stop_logs = stopped.clone();
        let stop_cursor = stopped.clone();
        let attempt = uuid::Uuid::new_v4().to_string();
        let turn = uuid::Uuid::new_v4().to_string();
        let receipt = json!({
            "attemptId": attempt, "turnId": turn, "generation": "fixture",
            "code": 143, "logStart": 0, "logEnd": 2,
        });
        let frame = |offset, event: Value| {
            let data = STANDARD.encode(format!("{event}\n"));
            format!(
                "{}\n",
                json!({
                    "type": "log", "offset": offset,
                    "event": { "type": "output", "stderr": false, "data": data },
                })
            )
            .into_bytes()
        };
        let initial = frame(1, json!({ "type": "thread.started" }));
        let late = frame(
            2,
            json!({ "type": "chat.delivered", "messageId": "initial" }),
        );
        let app = Router::new()
            .route(
                "/runs/{attempt}",
                post({
                    let posts = posts.clone();
                    move || async move {
                        posts.fetch_add(1, Ordering::Relaxed);
                        StatusCode::OK
                    }
                })
                .delete(move || async move {
                    stop_request.cancel();
                    StatusCode::OK
                }),
            )
            .route(
                "/runs/{attempt}/turn/{turn}/start",
                get(move |uri: axum::http::Uri| async move {
                    if pending {
                        if uri.query() != Some("waitForCursor=1") {
                            return (
                                StatusCode::ACCEPTED,
                                Json(json!({
                                    "pending": true,
                                    "nativeProviderElapsedMs": 1,
                                })),
                            );
                        }
                        waiting.cancel();
                        stop_cursor.cancelled().await;
                    }
                    (StatusCode::OK, Json(json!({ "offset": 0 })))
                }),
            )
            .route(
                "/runs/{attempt}/turn/{turn}",
                get(move || async move {
                    stopped.cancelled().await;
                    Json(receipt)
                }),
            )
            .route(
                "/runs/{attempt}/logs",
                get(move || async move {
                    Body::from_stream(
                        stream::once(async move { Ok::<_, std::io::Error>(initial) }).chain(
                            stream::once(async move {
                                stop_logs.cancelled().await;
                                Ok(late)
                            }),
                        ),
                    )
                }),
            );
        let (url, server) = common::serve_locally(app).await;
        let mut relay = tokio::process::Command::new(env!("CARGO_BIN_EXE_cairn"));
        if retained {
            relay.env("CAIRN_RETAINED_ANTIGRAVITY_RELAY", "1");
        }
        let mut child = relay
            .args(["runner-client", &attempt])
            .env("RUNNER_URL", &url)
            .env("RUNNER_TOKEN", "synthetic-stop-relay-token")
            .env("CAIRN_PROVIDER_TURN", turn)
            .env("CAIRN_MANAGED_ANTIGRAVITY_STOP_DRAIN", "1")
            .stdout(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();

        let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
        let expect_first =
            async |stdout: &mut tokio::io::Lines<BufReader<tokio::process::ChildStdout>>| {
                let first = tokio::time::timeout(Duration::from_secs(5), stdout.next_line())
                    .await
                    .unwrap()
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    serde_json::from_str::<Value>(&first).unwrap()["type"],
                    "thread.started"
                );
            };
        if pending {
            tokio::time::timeout(Duration::from_secs(5), waiting_for_cursor.cancelled())
                .await
                .unwrap();
        } else {
            expect_first(&mut stdout).await;
        }
        if retained {
            reqwest::Client::new()
                .delete(format!("{url}/runs/{attempt}"))
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap();
        } else {
            let pid = i32::try_from(child.id().unwrap()).unwrap();
            assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
        }

        if pending {
            expect_first(&mut stdout).await;
        }
        let tail = tokio::time::timeout(Duration::from_secs(5), stdout.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&tail).unwrap()["messageId"],
            "initial"
        );
        let exit = tokio::time::timeout(Duration::from_secs(5), child.wait())
            .await
            .unwrap()
            .unwrap();
        let expected = if retained {
            cairn_installation::runner::CONTROLLER_INTERRUPTED
        } else {
            143
        };
        assert_eq!(exit.code(), Some(expected));
        assert_eq!(posts.load(Ordering::Relaxed), usize::from(!retained));
        server.abort();
    }
}

fn encoded_log_bytes(events: &[Value]) -> usize {
    use base64::{Engine, engine::general_purpose::STANDARD};
    use cairn_installation::{microvm::protocol::Event, run_output};

    let mut encoded_log = 0;
    for event in events {
        for bytes in run_output::event_line(event).chunks(8192) {
            let frame = Event::Output {
                stderr: false,
                data: STANDARD.encode(bytes),
            };
            encoded_log += serde_json::to_vec(&frame).unwrap().len() + 1;
        }
    }
    encoded_log
}

#[tokio::test]
async fn headless_fragments_keep_live_and_terminal_text_with_bounded_output() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(&root, "gemini-4-neon-high", "fixture:agy-fragments");
    let live = "🌱".repeat(6000);
    let (result, events) = run_with(&s, input.clone(), |event| {
        if event["type"] == "item.updated" && event["item"]["text"] == live {
            std::fs::write(root.path().join("agy-preview-seen"), "").unwrap();
        }
    })
    .await;
    result.unwrap();

    let first = events.iter().find(|e| e["type"] == "item.started").unwrap();
    assert_eq!(first["item"]["text"], "🌱");
    let answer = format!("{live}!");
    let messages = completed(&events, "agent_message");
    assert_eq!(messages[0]["text"], answer);
    assert_eq!(messages[0]["id"], first["item"]["id"]);
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        answer
    );

    let encoded_log = encoded_log_bytes(&events);
    assert!(encoded_log < 1_000_000, "{encoded_log} encoded bytes");

    let (result, replay) = run(&s, input).await;
    result.unwrap();
    assert_eq!(completed(&replay, "agent_message"), [messages[0]]);
}

#[tokio::test]
async fn headless_fragments_flush_before_tools_and_unexpected_eof() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let mut input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:agy-fragments interrupt",
    );
    input["antigravitySettings"] = json!({ "permissions": { "deny": ["command(rm)"] } });
    let (result, events) = run(&s, input).await;
    assert!(result.is_err());

    let tool = events
        .iter()
        .position(|e| e["item"]["tool"] == "list_dir")
        .unwrap();
    let before = format!("{} before tool", "🌱".repeat(6000));
    assert_eq!(events[tool - 1]["item"]["text"], before);
    let last = events
        .iter()
        .rfind(|e| e["item"]["type"] == "agent_message")
        .unwrap();
    assert_eq!(last["type"], "item.updated");
    assert_eq!(last["item"]["text"], format!("{before} partial"));
    assert_eq!(last["item"]["id"], events[tool - 1]["item"]["id"]);
}

#[tokio::test]
async fn headless_stop_keeps_the_tail_when_a_steer_blocks() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let mut input = plan(&root, "gemini-4-neon-high", "fixture:agy-block-steer");
    input["backend"] = "native".into();
    let cancel = CancellationToken::new();
    let (started, ready) = tokio::sync::oneshot::channel();
    let mut started = Some(started);
    let running = run_cancellable(&s, input, cancel.clone(), 32, |event| {
        if event["type"] == "item.started"
            && let Some(started) = started.take()
        {
            started.send(()).unwrap();
        }
    });
    let steer = async {
        ready.await.unwrap();
        // Let the pending suffix reach the adapter. The cumulative text
        // exceeds the optional JSON budget even after the timer fires.
        tokio::time::sleep(Duration::from_millis(500)).await;
        write_inbox(
            &root,
            &json!([{ "id": "steer", "text": "🌱".repeat(45_000) }]),
        );
        let path = root.path().join("result.antigravity-receipt.json");
        loop {
            let receipt: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
            if receipt["submissions"][1] == "steer" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel.cancel();
    };
    let ((result, events), ()) = tokio::join!(running, async {
        tokio::time::timeout(Duration::from_secs(20), steer)
            .await
            .unwrap();
    });

    assert!(result.is_err());
    let tail = events
        .iter()
        .position(|event| {
            event["type"] == "item.updated" && text(&event["item"], "text").ends_with(" partial")
        })
        .unwrap();
    assert_eq!(text(&events[tail]["item"], "text").len(), 1_334_008);
    let stop = events
        .iter()
        .position(|event| event["type"] == "antigravity.stop_disposition")
        .unwrap();
    assert!(tail < stop);
}

#[tokio::test]
async fn many_acp_chunks_keep_the_full_answer_with_bounded_streaming_output() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:many-acp-answer-chunks",
    );

    let (result, events) = run(&s, input).await;

    result.unwrap();
    assert!(delivered(&events, "initial"));
    let answers = completed(&events, "agent_message");
    assert_eq!(text(answers.last().unwrap(), "text").len(), 125_000);
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "item.started" && e["item"]["type"] == "agent_message")
    );
    let forwarded = events
        .iter()
        .map(|event| serde_json::to_vec(event).unwrap().len())
        .sum::<usize>();
    assert!(forwarded < 17_000_000, "forwarded {forwarded} bytes");
}

#[tokio::test]
async fn escaped_acp_answer_fits_the_managed_encoded_log_budget() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(&root, "gemini-4-neon-high", "fixture:escaped-acp-answer");

    let (result, events) = run(&s, input).await;

    result.unwrap();
    let answers = completed(&events, "agent_message");
    assert_eq!(answers.len(), 1);
    assert_eq!(text(answers[0], "text").len(), 8_000_000);
    assert!(text(answers[0], "text").bytes().all(|byte| byte == 0));
    let encoded_log = encoded_log_bytes(&events);
    assert!(
        encoded_log < 64 * 1024 * 1024,
        "{encoded_log} encoded bytes"
    );
    assert!(events.iter().any(|e| e["type"] == "turn.completed"));
}

#[tokio::test]
async fn a_large_completed_acp_answer_replays_from_its_receipt() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(&root, "gemini-4-neon-high", "fixture:large-acp-answer");
    let (result, events) = run(&s, input.clone()).await;
    result.unwrap();
    let answers = completed(&events, "agent_message");
    assert_eq!(answers.len(), 1);
    let answer_id = text(answers[0], "id").to_owned();
    drop(events);

    let (result, replayed) = run(&s, input).await;

    result.unwrap();
    let answers = completed(&replayed, "agent_message");
    assert_eq!(answers.len(), 1);
    assert_eq!(answers[0]["id"], answer_id);
    assert_eq!(text(answers[0], "text").len(), 4_100_000);
    assert_eq!(
        std::fs::metadata(root.path().join("result.md"))
            .unwrap()
            .len(),
        4_100_000
    );
    assert_eq!(records(root.path(), "acp_prompt").len(), 1);
}

#[tokio::test]
async fn stderr_only_acp_quota_refusal_overrides_an_empty_end_turn() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:acp-stderr-quota-end-turn",
    );

    let (result, events) = run(&s, input).await;

    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("usage_limit_reached")
    );
    assert!(!events.iter().any(|e| e["type"] == "turn.completed"));
    let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
    assert!(cairn_installation::run_output::exhausted(failure));
    assert_eq!(failure["error"]["automaticRecovery"], false);
}

#[tokio::test]
async fn stopping_first_acp_setup_proves_the_message_was_never_sent() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    std::fs::write(root.path().join("hold-acp-initialize"), "").unwrap();
    let mut input = plan(&root, "gemini-4-neon-high", "The first message");
    input["attemptId"] = "fixture-attempt".into();
    let cancel = CancellationToken::new();
    let stop = async {
        tokio::time::timeout(Duration::from_secs(10), async {
            let initializing = root.path().join("acp-initialization-received");
            while !initializing.exists() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the ACP worker received initialize");
        cancel.cancel();
    };

    let ((result, events), ()) = tokio::join!(
        run_cancellable(&s, input, cancel.clone(), 256, |_| {}),
        stop
    );

    assert!(result.unwrap_err().message.contains("execution stopped"));
    assert!(!events.iter().any(|e| e["type"] == "thread.started"));
    assert!(!delivered(&events, "initial"));
    let notice = events
        .iter()
        .find(|e| e["type"] == "antigravity.stop_disposition")
        .unwrap();
    assert_eq!(notice["attemptId"], "fixture-attempt");
    assert_eq!(notice["messageId"], "initial");
    assert_eq!(notice["inputNeverStarted"], true);
    assert_eq!(notice["requiresFreshInput"], false);
}

#[tokio::test]
async fn compaction_reports_confirmed_quota_even_without_output_tokens() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    std::fs::write(root.path().join("compact-test"), "").unwrap();
    std::fs::write(root.path().join("compact-quota"), "").unwrap();
    let mut input = plan(&root, "gemini-4-neon-high", "");
    input["sessionId"] = uuid::Uuid::new_v4().to_string().into();
    input["execution"]["operation"] = "compact".into();
    let (result, events) = run(&s, input).await;
    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("usage_limit_reached")
    );
    let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
    assert!(cairn_installation::run_output::exhausted(failure));
    assert!(failure["error"]["refusalId"].is_string());
    assert_eq!(failure["error"]["providerReason"], "QUOTA_EXHAUSTED");
    assert_eq!(failure["error"]["automaticRecovery"], false);
    assert_eq!(
        failure["error"]["resetsAt"].as_i64(),
        Some(
            chrono::DateTime::parse_from_rfc3339("2030-11-28T08:35:49Z")
                .unwrap()
                .timestamp_millis()
        )
    );
    assert!(!events.iter().any(|e| e["type"] == "turn.completed"));
    assert!(completed(&events, "context_compaction").is_empty());
}

#[tokio::test]
async fn compaction_stop_requires_native_confirmation_and_preserves_a_racing_summary() {
    use cairn_installation::background_jobs::environment::ADAPTER_STOPPED;
    for outcome in ["completed", "cancelled", "closed", "late-quota"] {
        let root = memory_dir();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        connect(&s, "gemini", KEY).await;
        std::fs::write(root.path().join("compact-test"), "").unwrap();
        std::fs::write(root.path().join(format!("compact-{outcome}")), "").unwrap();
        let mut input = plan(&root, "gemini-4-neon-high", "");
        input["sessionId"] = uuid::Uuid::new_v4().to_string().into();
        input["execution"]["operation"] = "compact".into();
        let cancel = CancellationToken::new();
        let stop = async {
            common::eventually(
                Duration::from_secs(10),
                Duration::from_millis(10),
                async || root.path().join("compact-started").exists().then_some(()),
            )
            .await;
            cancel.cancel();
        };
        let ((result, events), ()) = tokio::join!(
            run_cancellable(&s, input, cancel.clone(), 256, |_| {}),
            stop
        );
        let notice = events
            .iter()
            .find(|e| e["type"] == "antigravity.stop_disposition")
            .unwrap();
        assert_eq!(notice["inputNeverStarted"], false);
        assert_eq!(
            result.is_ok(),
            outcome == "completed",
            "{outcome}: {result:?}"
        );
        assert_eq!(
            result.err().and_then(|e| e.code).as_deref(),
            match outcome {
                "cancelled" => Some(ADAPTER_STOPPED),
                "late-quota" => Some("usage_limit_reached"),
                _ => None,
            },
            "{outcome}"
        );
        assert_eq!(
            !completed(&events, "context_compaction").is_empty(),
            outcome == "completed"
        );
    }
}

#[tokio::test]
async fn acp_stop_drains_the_prompt_after_the_worker_closes_stdin() {
    for (marker, with_tool) in [
        ("fixture:acp-close-input-on-stop", false),
        ("fixture:acp-close-input-on-stop-with-tool", true),
    ] {
        let root = memory_dir();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        connect(&s, "gemini", KEY).await;
        let input = plan(&root, "gemini-4-neon-high", marker);
        let closed = root.path().join("acp-closed-input");
        let release = root.path().join("acp-send-after-close");
        let cancel = CancellationToken::new();
        let stop = async {
            tokio::time::timeout(Duration::from_secs(10), async {
                while !closed.exists() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .expect("the ACP worker closed its input");

            cancel.cancel();
            std::fs::write(&release, "").unwrap();
        };

        let ((result, events), ()) = tokio::join!(
            run_cancellable(&s, input, cancel.clone(), 256, |_| {}),
            stop
        );

        assert!(result.unwrap_err().message.contains("execution stopped"));
        assert!(delivered(&events, "initial"), "{marker}");
        let notice = events
            .iter()
            .find(|e| e["type"] == "antigravity.stop_disposition")
            .unwrap();
        assert_eq!(notice["requiresFreshInput"], false, "{marker}");
        let tools = completed(&events, "command_execution");
        assert_eq!(tools.len(), usize::from(with_tool), "{marker}");
        if with_tool {
            assert_eq!(tools[0]["status"], "completed");
            assert_eq!(tools[0]["aggregated_output"], "finished after stdin closed");
        }
    }
}

/// A held ACP prompt, stopped as soon as the fixture received it.
struct HeldStop {
    root: TempDir,
    s: Arc<Service>,
    input: Value,
    result: cairn_installation::error::Result<()>,
    events: Vec<Value>,
    /// From cancelling to the stop disposition.
    settled: Duration,
    /// From cancelling to the fixture's last late evidence, if it wrote that
    /// time before Stop ended it.
    evidence: Option<Duration>,
}

impl HeldStop {
    /// Stop's 800 ms drain and 1.2 s limit both start after the cancellation.
    /// Settling sooner than the drain proves that neither expired. A drain
    /// without a reply always expires: its evidence must then have been
    /// written well inside it, a margin that also covers clock resolution.
    fn timely(&self) -> bool {
        self.settled < Duration::from_millis(800)
            || (self.settled < Duration::from_millis(1200)
                && self
                    .evidence
                    .is_some_and(|delay| delay < Duration::from_millis(600)))
    }
}

async fn stop_held_acp_prompt(steering: bool, marker: &str) -> HeldStop {
    let root = memory_dir();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let held = format!("fixture:hold-acp-steer {marker}");
    let body = if steering {
        "fixture:accept-acp-steer"
    } else {
        &held
    };
    let mut input = plan(&root, "gemini-4-neon-high", body);
    input["attemptId"] = "fixture-attempt".into();
    if steering {
        write_inbox(&root, &json!([{ "id": "steer", "text": held }]));
    }
    let accepted = root.path().join("acp-accepted-steering");
    let cancel = CancellationToken::new();
    let stopped = async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !accepted.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the ACP process received the prompt");
        let stopped_at = (Instant::now(), SystemTime::now());
        cancel.cancel();
        stopped_at
    };
    let mut settled_at = None;
    let ((result, events), (stopped_at, stopped_on_clock)) = tokio::join!(
        run_cancellable(&s, input.clone(), cancel.clone(), 256, |event| {
            if event["type"] == "antigravity.stop_disposition" {
                settled_at = Some(Instant::now());
            }
        }),
        stopped
    );

    let settled = settled_at.expect("Stop reports its disposition") - stopped_at;
    let evidence = std::fs::read_to_string(root.path().join("acp-stop-evidence-sent"))
        .ok()
        .and_then(|written| written.parse().ok())
        .map(|written| SystemTime::UNIX_EPOCH + Duration::from_millis(written))
        .and_then(|written| written.duration_since(stopped_on_clock).ok());
    HeldStop {
        root,
        s,
        input,
        result,
        events,
        settled,
        evidence,
    }
}

fn stop_disposition(events: &[Value]) -> &Value {
    events
        .iter()
        .find(|e| e["type"] == "antigravity.stop_disposition")
        .expect("Stop reports its disposition")
}

#[tokio::test]
async fn acp_stop_preserves_admission_evidence_and_resumes_only_safe_input() {
    for (steering, marker, admitted) in [
        (false, "", false),
        (true, "", false),
        (false, "fixture:late-acp-step", true),
        (false, "fixture:late-acp-completion", true),
        (false, "fixture:late-acp-stop=refusal", true),
        (false, "fixture:late-acp-stop=max_tokens", true),
        (false, "fixture:late-acp-stop=max_turn_requests", true),
        (
            false,
            "fixture:late-acp-warning fixture:late-acp-completion",
            true,
        ),
        (false, "fixture:late-acp-literal", true),
        (false, "fixture:late-acp-warning", false),
        (false, "fixture:late-acp-native-warning", false),
        (false, "fixture:late-acp-answer-burst", true),
        (false, "fixture:cancel-open-tool", true),
        (
            false,
            "fixture:cancel-open-tool fixture:late-tool-completion",
            true,
        ),
        (
            false,
            "fixture:cancel-open-tool fixture:late-tool-completion fixture:saturate-stop-steps fixture:late-acp-file-effects fixture:initially-finished-file",
            true,
        ),
        (
            false,
            "fixture:cancel-open-tool fixture:initially-finished-tool fixture:late-tool-completion fixture:saturate-stop-steps",
            true,
        ),
        (false, "fixture:late-acp-file-effects", true),
        (false, "fixture:late-acp-step-without-reply", true),
        (false, "fixture:acp-permission-on-stop", false),
    ] {
        // Late evidence counts only inside Stop's time limits. A busy host can
        // delay the fixture past them; Stop must then fail closed, and only
        // an attempt that met them proves what was preserved.
        let case = format!("steering={steering} marker={marker:?}");
        let mut attempts = 0;
        let HeldStop {
            root,
            s,
            mut input,
            result,
            events,
            ..
        } = loop {
            attempts += 1;
            let stop = stop_held_acp_prompt(steering, marker).await;
            if stop.timely() {
                break stop;
            }
            eprintln!(
                "{case}: Stop settled in {:?}, with late evidence after {:?}",
                stop.settled, stop.evidence
            );
            let notice = stop_disposition(&stop.events);
            assert!(admitted || notice["requiresFreshInput"] == true, "{case}");
            assert!(
                attempts < 5,
                "{case}: the fixture missed Stop's time limits in every attempt"
            );
        };
        let accepted = root.path().join("acp-accepted-steering");
        let stopped = result.unwrap_err();
        assert!(stopped.message.contains("execution stopped"), "{case}");
        let terminal = marker.contains("late-acp-completion") || marker.contains("late-acp-stop=");
        if terminal || marker.contains("without-reply") {
            assert_ne!(
                stopped.code.as_deref(),
                Some(cairn_installation::background_jobs::environment::ADAPTER_STOPPED),
                "{case}"
            );
        } else if marker == "fixture:late-acp-step" {
            assert_eq!(
                stopped.code.as_deref(),
                Some(cairn_installation::background_jobs::environment::ADAPTER_STOPPED),
                "{case}"
            );
        }
        let notice = stop_disposition(&events);
        assert_eq!(notice["requiresFreshInput"], !admitted, "{case}");
        assert_eq!(notice["inputNeverStarted"], false, "{case}");
        assert_eq!(notice["messageId"], "initial", "{case}");
        assert_eq!(notice["attemptId"], "fixture-attempt", "{case}");
        assert_eq!(
            delivered(&events, "initial"),
            steering || admitted,
            "{case}"
        );
        if marker == "fixture:acp-permission-on-stop" {
            let outcome =
                std::fs::read_to_string(root.path().join("acp-cancelled-permission")).unwrap();
            assert_eq!(outcome, "cancelled");
        } else {
            assert!(root.path().join("acp-cancellation-reply").exists());
        }
        assert!(!delivered(&events, "steer"));
        if marker == "fixture:late-acp-literal" {
            let answers = completed(&events, "agent_message");
            let answer = text(answers[0], "text");
            assert!(answer.contains("⚠ agent executor error: "));
            assert!(answer.ends_with("Ordinary partial answer"));
        }
        if marker == "fixture:late-acp-native-warning" {
            assert!(completed(&events, "agent_message").is_empty());
        }
        if marker == "fixture:late-acp-warning" {
            let answers = completed(&events, "agent_message");
            assert!(text(answers[0], "text").contains("⚠ agent executor error: "));
            assert!(!delivered(&events, "initial"));
        }
        if marker == "fixture:late-acp-answer-burst" {
            let answers = completed(&events, "agent_message");
            assert_eq!(text(answers[0], "text"), "a".repeat(15_000));
        }
        if marker.contains("fixture:cancel-open-tool") {
            let started = events
                .iter()
                .find(|event| {
                    event["type"] == "item.started" && event["item"]["type"] == "command_execution"
                })
                .unwrap();
            let tools = completed(&events, "command_execution");
            assert_eq!(tools.len(), 1);
            assert_eq!(tools[0]["id"], started["item"]["id"]);
            let latest = events
                .iter()
                .rev()
                .find(|event| event["item"]["id"] == tools[0]["id"])
                .unwrap();
            if marker.contains("fixture:late-tool-completion") {
                assert_eq!(latest["item"]["status"], "completed");
                assert_eq!(
                    latest["item"]["aggregated_output"],
                    "finished before cancellation"
                );
            } else {
                assert_eq!(tools[0]["status"], "failed");
                assert_eq!(
                    tools[0]["aggregated_output"],
                    "Antigravity ended this tool before confirming its result."
                );
            }
        }
        if marker.contains("fixture:late-acp-file-effects") {
            let changes = completed(&events, "file_change");
            if marker.contains("fixture:initially-finished-file") {
                assert_eq!(
                    changes[0]["changes"],
                    json!([{ "path": "old-stop.txt", "kind": "update" }])
                );
                let replacement = events
                    .iter()
                    .find(|event| {
                        event["type"] == "item.updated" && event["item"]["id"] == changes[0]["id"]
                    })
                    .unwrap();
                let expected: Vec<_> = (0..48)
                    .map(|index| {
                        json!({
                            "path": format!("late-{index}-{}.txt", "p".repeat(48)), "kind": "update",
                        })
                    })
                    .collect();
                assert_eq!(replacement["item"]["changes"], json!(expected));
            } else {
                assert_eq!(
                    changes[0]["changes"],
                    json!([{ "path": "late-write.txt", "kind": "add" }])
                );
            }
            assert_eq!(
                completed(&events, "agent_message")[0]["text"],
                "Late partial output"
            );
            assert_eq!(
                completed(&events, "mcp_tool_call")[0]["status"],
                "completed"
            );
        }

        input["sessionId"] = thread(&events).into();
        input["execution"]["recovery"] = true.into();
        if !steering && marker == "fixture:late-acp-step" {
            // A plain restart lacks the manager's one-shot admission, even
            // if the interrupted ACP conversation is present on disk.
            let (refused, _) = run(&s, input.clone()).await;
            let error = refused.unwrap_err();
            assert_eq!(error.code.as_deref(), Some("antigravity_acp_unconfirmed"));
            assert!(
                error.message.contains(
                    "could not confirm what happened in the interrupted Antigravity turn"
                ),
                "{}",
                error.message
            );
        }
        input["antigravityManualResume"] = true.into();
        let (result, events) = run(&s, input).await;

        if admitted {
            result.unwrap();
            assert!(
                delivered(&events, "initial"),
                "the resumed prompt must enable steering"
            );
            assert!(events.iter().any(|e| e["type"] == "turn.completed"));
        } else {
            assert_eq!(
                result.unwrap_err().code.as_deref(),
                Some("antigravity_acp_unconfirmed")
            );
            assert!(
                events
                    .iter()
                    .any(|e| e["error"]["requiresFreshInput"] == true)
            );
        }
        assert!(!delivered(&events, "steer"));
        if !steering && !admitted {
            assert!(!delivered(&events, "initial"));
        }
        assert_eq!(std::fs::read_to_string(accepted).unwrap(), "received\n");
    }
}

#[tokio::test]
async fn acp_stop_requires_fresh_input_when_admission_arrives_after_its_drain() {
    // The terminal reply would prove admission, but agy sends it after the
    // 1.2 s Stop has ended. Stop cannot wait for it, so it fails closed.
    let HeldStop {
        root: _root,
        s,
        mut input,
        result,
        events,
        ..
    } = stop_held_acp_prompt(
        false,
        "fixture:late-acp-completion fixture:late-acp-after-stop-budget",
    )
    .await;
    assert!(result.unwrap_err().message.contains("execution stopped"));
    let notice = stop_disposition(&events);
    assert_eq!(notice["requiresFreshInput"], true);
    assert_eq!(notice["inputNeverStarted"], false);
    assert!(!delivered(&events, "initial"));

    input["sessionId"] = thread(&events).into();
    input["execution"]["recovery"] = true.into();
    input["antigravityManualResume"] = true.into();
    let (result, events) = run(&s, input).await;
    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("antigravity_acp_unconfirmed")
    );
    assert!(
        events
            .iter()
            .any(|e| e["error"]["requiresFreshInput"] == true)
    );
    assert!(!delivered(&events, "initial"));
}

#[tokio::test]
async fn an_old_acp_acknowledgement_does_not_authorize_resume_after_a_new_send() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let mut input = plan(&root, "gemini-4-neon-high", "fixture:acp-retry-before-ack");
    let (result, events) = run(&s, input.clone()).await;
    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("antigravity_model_capacity")
    );
    assert!(delivered(&events, "initial"));
    input["sessionId"] = thread(&events).into();
    input["execution"]["recovery"] = true.into();
    input["antigravityManualResume"] = true.into();

    let accepted = root.path().join("acp-accepted-steering");
    let cancel = CancellationToken::new();
    let stop = async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !accepted.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("the ACP retry reached the fixture");
        cancel.cancel();
    };
    let ((result, _), ()) = tokio::join!(
        run_cancellable(&s, input.clone(), cancel.clone(), 256, |_| {}),
        stop
    );
    assert!(result.unwrap_err().message.contains("execution stopped"));

    let receipt: Value = serde_json::from_slice(
        &std::fs::read(root.path().join("result.antigravity-receipt.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(receipt["pendingAcpAdmission"], "initial");
    assert_eq!(receipt["delivered"], json!(["initial"]));
    let (result, events) = run(&s, input).await;
    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("antigravity_acp_unconfirmed")
    );
    assert!(
        events
            .iter()
            .any(|e| e["error"]["requiresFreshInput"] == true)
    );
    assert_eq!(records(root.path(), "acp_prompt").len(), 2);
}

#[tokio::test]
async fn native_stop_reasons_keep_admission_and_resume_from_history() {
    for stop_during_diagnostics in [false, true] {
        let root = memory_dir();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        connect(&s, "gemini", KEY).await;
        let original = if stop_during_diagnostics {
            "fixture:acp-diagnostic-stop-race Continue the original work."
        } else {
            "fixture:acp-native-limit Continue the original work."
        };
        let mut input = plan(&root, "gemini-4-neon-high", original);

        let (result, events) = if stop_during_diagnostics {
            let reply = root.path().join("acp-terminal-reply-sent");
            let cancel = CancellationToken::new();
            let stop = async {
                tokio::time::timeout(Duration::from_secs(10), async {
                    while !reply.exists() {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                })
                .await
                .expect("the ACP fixture sent the terminal reply");
                cancel.cancel();
            };
            let (outcome, ()) = tokio::join!(
                run_cancellable(&s, input.clone(), cancel.clone(), 256, |_| {}),
                stop
            );
            outcome
        } else {
            run(&s, input.clone()).await
        };

        let error = result.unwrap_err();
        if stop_during_diagnostics {
            assert!(error.message.contains("execution stopped"));
        } else {
            assert_eq!(error.message, "Antigravity reached its output limit.");
            assert!(
                !events
                    .iter()
                    .any(|e| e["error"]["requiresFreshInput"] == true)
            );
        }
        assert!(delivered(&events, "initial"));
        input["sessionId"] = thread(&events).into();
        input["execution"]["recovery"] = true.into();
        input["antigravityManualResume"] = true.into();

        let (result, events) = run(&s, input).await;

        result.unwrap();
        assert!(events.iter().any(|e| e["type"] == "turn.completed"));
        let prompts = records(root.path(), "acp_prompt");
        assert_eq!(prompts.len(), 2);
        assert_eq!(text(&prompts[0], "text"), original);
        let continuation = text(&prompts[1], "text");
        assert!(continuation.contains("Continue from the saved Antigravity conversation."));
        assert!(!continuation.contains(original));
    }
}

#[tokio::test]
async fn a_paid_acp_retry_with_a_known_terminal_outcome_can_resume_history() {
    for (original, code) in [
        ("fixture:acp-native-limit", "antigravity_error"),
        (
            "fixture:partial-acp-paid-refusal",
            "antigravity_model_capacity",
        ),
    ] {
        let root = TempDir::new().unwrap();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        connect(&s, "gemini", KEY).await;
        let mut input = fixture_paid_retry(&s, &root, original).await;

        let (result, events) = run(&s, input.clone()).await;

        assert_eq!(result.unwrap_err().code.as_deref(), Some(code));
        let failure = events
            .iter()
            .find(|event| event["type"] == "turn.failed")
            .unwrap();
        assert_eq!(failure["error"]["providerOutcomeConfirmed"], true);
        assert_eq!(failure["error"]["automaticRecovery"], false);
        assert_ne!(failure["error"]["requiresFreshInput"], true);
        assert!(delivered(&events, "initial"));

        input["antigravityRetryAttempt"] = 0.into();
        input["antigravityRetryAuthorized"] = false.into();
        input["antigravityManualResume"] = true.into();
        let (result, events) = run(&s, input).await;

        result.unwrap();
        assert!(events.iter().any(|event| event["type"] == "turn.completed"));
        let prompts = records(root.path(), "acp_prompt");
        assert_eq!(prompts.len(), 2);
        assert!(text(&prompts[0], "text").contains(original));
        let continuation = text(&prompts[1], "text");
        assert!(continuation.contains("Continue from the saved Antigravity conversation."));
        assert!(!continuation.contains(original));
    }
}

#[tokio::test]
async fn stale_or_unrelated_acp_records_do_not_turn_answer_text_into_a_refusal() {
    for prompt in ["fixture:stale-acp-warning", "fixture:unrelated-acp-warning"] {
        let root = TempDir::new().unwrap();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        connect(&s, "gemini", KEY).await;

        let (result, events) = run(&s, plan(&root, "gemini-4-neon-high", prompt)).await;

        result.unwrap();
        assert!(events.iter().any(|e| e["type"] == "turn.completed"));
        assert!(!events.iter().any(|e| e["type"] == "turn.failed"));
        let answer = std::fs::read_to_string(root.path().join("result.md")).unwrap();
        let before = answer.find("Before the diagnostic example.").unwrap();
        let diagnostic = answer.find("Synthetic refusal").unwrap();
        let after = answer.find("After the diagnostic example.").unwrap();
        assert!(before < diagnostic && diagnostic < after, "{answer}");
    }
}

#[tokio::test]
async fn a_literal_acp_warning_does_not_hide_the_later_provider_refusal() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:literal-before-acp-refusal",
    );
    let (result, events) = run(&s, input).await;

    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("antigravity_model_capacity")
    );
    let items = completed(&events, "agent_message");
    let answer = text(items.last().unwrap(), "text");
    assert_eq!(answer.matches("Synthetic refusal").count(), 1);
    let before = answer.find("Before the diagnostic example.").unwrap();
    let diagnostic = answer.find("Synthetic refusal").unwrap();
    let after = answer.find("After the diagnostic example.").unwrap();
    assert!(before < diagnostic && diagnostic < after, "{answer}");
}

#[tokio::test]
async fn presented_acp_warnings_report_the_logged_provider_error() {
    for (case, code) in [
        ("quota", "usage_limit_reached"),
        ("after-literal", "usage_limit_reached"),
        ("subagent-woke-main", "usage_limit_reached"),
        ("subagent-then-answer", "usage_limit_reached"),
        ("subagent-late-log", "usage_limit_reached"),
        ("subagent-noisy-log", "usage_limit_reached"),
        ("subagent-other-error", "usage_limit_reached"),
        ("subagent-between-refusals", "usage_limit_reached"),
        ("detailed", "antigravity_model_capacity"),
    ] {
        let root = TempDir::new().unwrap();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        connect(&s, "gemini", KEY).await;
        let prompt = format!("fixture:acp-presented={case}");

        let (result, events) = run(&s, plan(&root, "gemini-4-neon-high", &prompt)).await;

        assert_eq!(result.unwrap_err().code.as_deref(), Some(code), "{case}");
        assert!(!events.iter().any(|e| e["type"] == "turn.completed"));
        let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
        assert_ne!(failure["error"]["requiresFreshInput"], true, "{case}");
        let quota = code == "usage_limit_reached";
        assert_eq!(cairn_installation::run_output::exhausted(failure), quota);
        assert_eq!(failure["error"]["automaticRecovery"], !quota, "{case}");
        if quota {
            let reset = chrono::DateTime::parse_from_rfc3339("2030-11-28T08:35:49Z").unwrap();
            assert_eq!(failure["error"]["providerReason"], "QUOTA_EXHAUSTED");
            assert_eq!(failure["error"]["resetsAt"], reset.timestamp_millis());
        }
        // Only the literal warning is part of the answer.
        let answers = completed(&events, "agent_message");
        let shown: usize = answers
            .iter()
            .map(|item| text(item, "text").matches("You have exhausted").count())
            .sum();
        assert_eq!(shown, usize::from(case == "after-literal"), "{events:?}");
    }
}

#[tokio::test]
async fn unproven_acp_provider_errors_fail_closed() {
    for case in [
        "capped",
        "unrecorded",
        "unknown-format",
        "silent",
        "late-silent",
        "failed-launch",
        "subagent-silent",
        "subagent-unmatched",
        "subagent-ambiguous",
    ] {
        let root = TempDir::new().unwrap();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        connect(&s, "gemini", KEY).await;
        let prompt = format!("fixture:acp-presented={case}");

        let (result, events) = run(&s, plan(&root, "gemini-4-neon-high", &prompt)).await;

        assert_eq!(
            result.unwrap_err().code.as_deref(),
            Some("antigravity_error"),
            "{case}"
        );
        assert!(!events.iter().any(|e| e["type"] == "turn.completed"));
        let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
        assert_eq!(failure["error"]["requiresFreshInput"], true, "{case}");
        assert_eq!(failure["error"]["automaticRecovery"], false, "{case}");
        assert!(!cairn_installation::run_output::exhausted(failure));
    }
}

#[tokio::test]
async fn acp_answers_that_resemble_provider_warnings_complete() {
    for (case, expected) in [
        ("literal", "⚠ You have exhausted your quota on this model."),
        (
            "noisy-log",
            "⚠ You have exhausted your quota on this model.",
        ),
        ("literal-then-tool", "All done."),
        ("subagent", "The reviewer failed."),
        ("subagent-resumed", "The reviewer failed."),
    ] {
        let root = TempDir::new().unwrap();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        connect(&s, "gemini", KEY).await;
        let prompt = format!("fixture:acp-presented={case}");

        let (result, events) = run(&s, plan(&root, "gemini-4-neon-high", &prompt)).await;

        assert!(result.is_ok(), "{case}: {result:?}");
        assert!(!events.iter().any(|e| e["type"] == "turn.failed"));
        let items: Vec<_> = events
            .iter()
            .filter(|e| e["type"] == "item.completed")
            .map(|e| &e["item"])
            .collect();
        assert_eq!(text(items.last().unwrap(), "text").trim(), expected);
        if case == "literal-then-tool" {
            assert!(text(items[0], "text").contains("You have exhausted"));
            assert_eq!(items[1]["type"], "command_execution");
        }
    }
}

#[tokio::test]
async fn acp_subagents_that_outlive_a_prompt_explain_later_provider_errors() {
    for (version, start, outlives) in [
        ("1.6.2", "start-swarm", true),
        ("1.5.21", "start-subagent", true),
        ("1.6.2", "start-subagent", false),
    ] {
        let root = TempDir::new().unwrap();
        let wrapper = root.path().join("agy-version.sh");
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nCAIRN_AGY_FIXTURE_VERSION={version} exec '{}' \"$@\"\n",
                common::fixture("antigravity-acp.mjs")
            ),
        )
        .unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let s = service_with(&root, &wrapper.to_string_lossy()).await;
        connect(&s, "gemini", KEY).await;
        let prompt = format!("fixture:acp-presented={start}");

        let mut steered = false;
        let (result, events) = run_with(&s, plan(&root, "gemini-4-neon-high", &prompt), |event| {
            if event["type"] == "item.started" && !steered {
                steered = true;
                write_inbox(
                    &root,
                    &json!([{ "id": "steer", "text": "fixture:acp-presented=earlier-subagent" }]),
                );
            }
        })
        .await;

        assert!(delivered(&events, "steer"), "{version} {start}: {events:?}");
        if outlives {
            result.unwrap();
            let answers = completed(&events, "agent_message");
            assert_eq!(text(answers.last().unwrap(), "text"), "Second answer.");
        } else {
            assert_eq!(
                result.unwrap_err().code.as_deref(),
                Some("antigravity_error"),
                "{version} {start}"
            );
        }
    }
}

#[tokio::test]
async fn an_oversized_acp_prompt_keeps_the_receipt_prepared() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(&root, "gemini-4-neon-high", &"a".repeat(16_000_000));
    let (result, events) = run(&s, input).await;

    assert!(result.unwrap_err().message.contains("ACP input exceeded"));
    let receipt: Value = serde_json::from_slice(
        &std::fs::read(root.path().join("result.antigravity-receipt.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(receipt["preparedSession"], thread(&events));
    assert_eq!(receipt["submissions"], json!([]));
}

#[tokio::test]
async fn a_disk_notice_keeps_explicit_resume_available_after_quota_refusal() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:agy-slow=1500 fixture:agy-429 fixture:agy-quota-inline",
    );
    let (_, events) = run_with(&s, input.clone(), |event| {
        if event["type"] == "chat.delivered" && event["messageId"] == "initial" {
            write_inbox(
                &root,
                &json!([{
                    "id": "disk-notice",
                    "text": "There is a workspace disk warning.",
                    "operationalNotice": true,
                }]),
            );
        }
    })
    .await;
    let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
    assert_eq!(failure["error"]["code"], "usage_limit_reached");
    assert_ne!(failure["error"]["requiresFreshInput"], true);
    assert_eq!(failure["error"]["automaticRecovery"], false);
    assert!(
        records(&native_home(&s), "message")
            .iter()
            .any(|message| { text(message, "content").contains("workspace disk warning") })
    );

    let mut resumed = input;
    resumed["sessionId"] = thread(&events).into();
    resumed["execution"]["recovery"] = true.into();
    resumed["antigravityManualResume"] = true.into();
    let (_, events) = run(&s, resumed).await;
    assert!(events.iter().any(|event| event["type"] == "turn.started"));
}

#[tokio::test]
async fn a_queued_steer_cannot_replace_the_first_quota_diagnostic() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:agy-slow=1500 fixture:agy-429 fixture:agy-quota-inline",
    );
    let (result, events) = run_with(&s, input, |event| {
        if event["type"] == "chat.delivered" && event["messageId"] == "initial" {
            write_inbox(
                &root,
                &json!([{ "id": "steer", "text": "fixture:agy-unknown-429" }]),
            );
        }
    })
    .await;
    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("usage_limit_reached")
    );
    let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
    assert_eq!(failure["error"]["providerReason"], "QUOTA_EXHAUSTED");
    assert!(failure["error"]["resetsAt"].is_i64());
    assert_eq!(failure["error"]["automaticRecovery"], false);
    assert!(text(&failure["error"], "message").contains("Send a new message to continue"));
}

#[tokio::test]
async fn a_queued_steers_quota_cannot_be_attributed_to_an_earlier_ambiguous_429() {
    let root = memory_dir();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(
        &root,
        "gemini-4-neon-high",
        // The steer must reach the CLI before this first message is refused.
        "fixture:agy-slow=4000 fixture:agy-result-429",
    );
    let (result, events) = run_with(&s, input, |event| {
        if event["type"] == "chat.delivered" && event["messageId"] == "initial" {
            write_inbox(
                &root,
                &json!([{ "id": "steer", "text": "fixture:agy-429" }]),
            );
        }
    })
    .await;
    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("antigravity_request_refused")
    );
    let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
    assert_eq!(failure["error"]["requiresFreshInput"], true);
    assert!(failure["error"]["resetsAt"].is_null());
    assert!(!cairn_installation::run_output::exhausted(failure));
    assert_eq!(failure["error"]["accountQuotaExhausted"], true);
    assert!(failure["error"]["accountQuotaResetAt"].is_i64());
}

#[tokio::test]
async fn an_attempt_without_a_confirmed_safe_refusal_stays_ineligible_for_retry() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(&root, "gemini-4-neon-high", "fixture:agy-stderr-model");
    let (result, events) = run(&s, input.clone()).await;
    assert!(result.is_err());
    let receipt: Value = serde_json::from_slice(
        &std::fs::read(root.path().join("result.antigravity-receipt.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(receipt["submissions"], json!(["initial"]));
    let mut recovered = input;
    recovered["sessionId"] = thread(&events).into();
    recovered["execution"]["recovery"] = true.into();
    recovered["antigravityManualResume"] = true.into();
    recovered["execution"]["text"] = "fixture:agy-capacity-429".into();
    let (_, events) = run(&s, recovered).await;
    let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
    assert_eq!(failure["error"]["code"], "antigravity_model_capacity");
    assert_eq!(failure["error"]["automaticRecovery"], false);
}

#[tokio::test]
async fn a_recovery_without_a_receipt_cannot_authorize_automatic_retry() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let mut recovering = plan(&root, "gemini-4-neon-high", "fixture:agy-capacity-429");
    recovering["execution"]["recovery"] = true.into();
    let (_, events) = run(&s, recovering).await;
    let failure = events
        .iter()
        .find(|event| event["type"] == "turn.failed")
        .unwrap();
    assert_eq!(failure["error"]["code"], "antigravity_acp_unconfirmed");
    assert_eq!(failure["error"]["requiresFreshInput"], true);
    assert!(records(&native_home(&s), "message").is_empty());
}

#[tokio::test]
async fn recovery_without_a_session_requires_manager_proof_before_sending_acp() {
    for (proof, corrupted_receipt) in [(false, false), (false, true), (true, false)] {
        let root = TempDir::new().unwrap();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        connect(&s, "gemini", KEY).await;
        let original = "fixture:accept-acp-steer Send the original once.";
        let mut input = plan(&root, "gemini-4-neon-high", original);
        input["execution"]["recovery"] = true.into();
        if corrupted_receipt {
            std::fs::write(
                root.path().join("result.antigravity-receipt.json"),
                "damaged",
            )
            .unwrap();
        }
        if proof {
            input["antigravityInputNeverStarted"] = true.into();
        }

        let (result, events) = run(&s, input).await;

        let prompts = records(root.path(), "acp_prompt");
        if proof {
            result.unwrap();
            assert!(delivered(&events, "initial"));
            assert_eq!(prompts.len(), 1);
            assert_eq!(text(&prompts[0], "text"), original);
        } else {
            assert_eq!(
                result.unwrap_err().code.as_deref(),
                Some("antigravity_acp_unconfirmed")
            );
            assert!(
                events
                    .iter()
                    .any(|e| e["error"]["requiresFreshInput"] == true)
            );
            assert!(prompts.is_empty());
        }
    }
}

#[tokio::test]
async fn an_interrupted_paid_retry_cannot_replay_from_a_workload_receipt() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let mut input = plan(&root, "gemini-4-neon-high", "Show a status panel.");
    // A local completion receipt cannot authorize replay of a spent retry.
    input["attemptId"] = "completed-attempt".into();
    let (result, initial) = run(&s, input.clone()).await;
    result.unwrap();
    assert!(delivered(&initial, "initial"));
    input["sessionId"] = thread(&initial).into();
    input["antigravityRetryAttempt"] = 1.into();
    input["execution"]["recovery"] = true.into();
    input["antigravityPreviousAttempt"] = "completed-attempt".into();
    let (result, restarted) = run(&s, input.clone()).await;
    result.unwrap();
    assert!(restarted.iter().all(|e| e["type"] != "turn.started"));
    assert!(restarted.iter().any(|e| e["type"] == "turn.completed"));
    input["antigravityPreviousAttempt"] = "different-attempt".into();
    for has_receipt in [true, false] {
        let (result, restarted) = run(&s, input.clone()).await;
        assert_eq!(
            result.unwrap_err().code.as_deref(),
            Some("antigravity_retry_unconfirmed")
        );
        assert!(
            restarted
                .iter()
                .all(|e| e["type"] != "turn.started" && e["type"] != "turn.completed")
        );
        assert_eq!(delivered(&restarted, "initial"), has_receipt);
        let failure = restarted
            .iter()
            .find(|e| e["type"] == "turn.failed")
            .unwrap();
        assert_eq!(failure["error"]["requiresFreshInput"], true);
        if has_receipt {
            std::fs::remove_file(root.path().join("result.antigravity-receipt.json")).unwrap();
        }
    }
}

#[tokio::test]
async fn a_paid_retry_with_an_unknown_outcome_requires_a_new_message() {
    for (prompt, code) in [
        ("fixture:agy-no-result", "antigravity_retry_unconfirmed"),
        ("fixture:agy-stderr-429", "antigravity_rate_limit"),
        ("fixture:agy-transport-result", "antigravity_error"),
    ] {
        let root = TempDir::new().unwrap();
        let s = service(&root).await;
        connect(&s, "gemini", KEY).await;
        let input = fixture_paid_retry(&s, &root, prompt).await;
        let (result, events) = run(&s, input).await;
        assert_eq!(result.unwrap_err().code.as_deref(), Some(code));
        assert!(delivered(&events, "initial"));
        let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
        assert_eq!(failure["error"]["requiresFreshInput"], true);
        assert_ne!(failure["error"]["automaticRecovery"], true);
        assert_ne!(failure["error"]["providerOutcomeConfirmed"], true);
    }
}

#[tokio::test]
async fn paid_retry_verifies_native_session_before_submitting() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let input = fixture_paid_retry(&s, &root, "This prompt must never be sent.").await;
    let home = native_home(&s);
    for unavailable in [Value::Null, cairn_installation::config::id().into()] {
        let mut retry = input.clone();
        retry["sessionId"] = unavailable;
        let (result, events) = run(&s, retry).await;
        assert_eq!(
            result.unwrap_err().code.as_deref(),
            Some(antigravity::SESSION_UNAVAILABLE_CODE)
        );
        assert!(events.is_empty());
        assert_eq!(records(&home, "message").len(), 1);
    }
    std::fs::write(root.path().join("agy-mismatched-init"), "").unwrap();
    let (result, events) = run(&s, input).await;
    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some(antigravity::SESSION_UNAVAILABLE_CODE)
    );
    assert!(events.is_empty());
    assert_eq!(records(&home, "message").len(), 1);
}

#[tokio::test]
async fn a_refusal_after_a_native_write_does_not_authorize_automatic_replay() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:agy-capacity-429 fixture:agy-write-before-refusal",
    );
    let (result, events) = run(&s, input.clone()).await;
    assert!(result.is_err());
    assert_eq!(
        std::fs::read_to_string(root.path().join("agy-write-before-refusal.txt")).unwrap(),
        "Completed before the refusal"
    );
    let refusal = |events: Vec<Value>| {
        events
            .into_iter()
            .find(|event| event["type"] == "turn.failed")
            .unwrap()
    };
    let conversation = thread(&events);
    assert_eq!(refusal(events)["error"]["automaticRecovery"], false);

    // A recovered process retains evidence of past work even if it now fails
    // before doing any further work on the same input.
    let mut recovered = input;
    recovered["sessionId"] = conversation.into();
    recovered["execution"]["recovery"] = true.into();
    recovered["antigravityManualResume"] = true.into();
    recovered["execution"]["text"] = "fixture:agy-capacity-429".into();
    let (_, events) = run(&s, recovered).await;
    assert_eq!(refusal(events)["error"]["automaticRecovery"], false);
}

#[tokio::test]
async fn stderr_only_authentication_and_model_failures_keep_their_guidance() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    for (prompt, code) in [
        ("fixture:agy-stderr-auth", "antigravity_authentication"),
        ("fixture:agy-stderr-model", "antigravity_model_selection"),
    ] {
        let (result, _) = run(&s, plan(&root, "gemini-4-neon-high", prompt)).await;
        assert_eq!(result.unwrap_err().code.as_deref(), Some(code));
    }
}

#[tokio::test]
async fn unsupported_releases_are_refused() {
    let root = TempDir::new().unwrap();
    let wrapper = root.path().join("old-agy.sh");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\nCAIRN_AGY_FIXTURE_VERSION=1.5.13 exec '{}' \"$@\"\n",
            common::fixture("antigravity.mjs")
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    let s = service_with(&root, &wrapper.to_string_lossy()).await;
    connect(&s, "gemini", KEY).await;
    let error = s.antigravity.models(&s).await.unwrap_err();
    assert!(
        error.message.contains("Install 1.5.14 or later"),
        "{}",
        error.message
    );
}

async fn sign_in_until(s: &Service, condition: impl Fn(&Value) -> bool) -> Value {
    common::eventually(
        Duration::from_secs(10),
        Duration::from_millis(30),
        async || {
            let view = serde_json::to_value(s.accounts.sign_in().await).unwrap();
            condition(&view).then_some(view)
        },
    )
    .await
}

/// Signs in a Google account through `agy acp --login`.
async fn sign_in_google(s: &Arc<Service>) -> String {
    let started = serde_json::to_value(
        s.accounts
            .add(s, Provider::Antigravity, "Google")
            .await
            .unwrap(),
    )
    .unwrap();
    assert_eq!(started["state"], "pending");
    let view = sign_in_until(s, |v| v["acceptsCode"] == true).await;
    assert!(
        text(&view, "url").starts_with("https://accounts.google.com/o/oauth2/auth?"),
        "{view}"
    );
    s.accounts
        .submit_code("4/fixture-authorization-code")
        .await
        .unwrap();
    let finished = sign_in_until(s, |v| v["state"] != "pending").await;
    assert_eq!(finished["state"], "complete", "{finished}");
    let account = s
        .accounts
        .of(s, Provider::Antigravity)
        .await
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    account.id.to_string()
}

async fn quota_usage(s: &Service, id: &str) -> Option<cairn_contracts::AntigravityQuota> {
    s.accounts
        .list(s)
        .await
        .unwrap()
        .into_iter()
        .find(|account| account.id == id)
        .and_then(|account| account.antigravity_quota)
}

#[tokio::test]
async fn manual_refresh_reads_google_quota_without_changing_admission() {
    async fn refresh(s: &Arc<Service>, id: &str) -> cairn_contracts::AntigravityQuota {
        let previous = quota_usage(s, id).await.map(|usage| usage.attempted_at);
        let result = common::owner_api_route(s, "POST", "/api/accounts/refresh", json!({}))
            .await
            .unwrap();
        assert_eq!(result["kind"], "refreshed");
        common::eventually(
            Duration::from_secs(15),
            Duration::from_millis(30),
            async || {
                let usage = quota_usage(s, id).await?;
                (Some(usage.attempted_at) > previous).then_some(usage)
            },
        )
        .await
    }

    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let id = sign_in_google(&s).await;
    let key = connect(&s, "gemini", KEY).await;
    let cloud = connect(&s, "google-cloud", &google_cloud_secret()).await;

    s.accounts.poll(&s, true).await.unwrap();
    assert!(quota_usage(&s, &id).await.is_none());

    let usage = refresh(&s, &id).await;
    assert!(usage.checked_at.is_some());
    assert!(usage.attempted_at > 0);
    assert!(!usage.stale);
    assert_eq!(usage.windows.len(), 4);
    assert_eq!(usage.windows[0].label, "Weekly · Gemini Models");
    assert_eq!(usage.windows[0].remaining_percent, 75.0);
    assert!(usage.windows[0].resets_at.is_some());
    assert!(
        usage.windows[1].resets_at.is_none(),
        "untouched bucket has no reset"
    );
    assert!(
        usage.windows[2].resets_at.is_none(),
        "invalid reset is unknown"
    );
    assert_eq!(usage.windows[3].remaining_percent, 0.0);
    for other in [&key, &cloud] {
        assert!(quota_usage(&s, text(other, "id")).await.is_none());
    }
    assert!(s.accounts.account(&s, &id).await.unwrap().usage.is_none());

    s.accounts.exhausted(&s, &id, MODEL).await.unwrap();
    let previous = refresh(&s, &id).await;
    let exhausted = s.accounts.account(&s, &id).await.unwrap();
    assert!(exhausted.exhausted.unwrap().usage.is_none());

    let secret = format!("antigravity-account:{id}");
    let mut credential = s.vault.get(&secret).await.unwrap().unwrap();
    credential["token"]["token"]["access_token"] = "fixture-quota-unavailable".into();
    s.vault.set(&secret, &credential).await.unwrap();
    let failed = refresh(&s, &id).await;
    assert!(s.accounts.account(&s, &id).await.unwrap().is_active());
    assert_eq!(failed.windows, previous.windows);
    assert_eq!(failed.checked_at, previous.checked_at);
    assert!(failed.error.is_some());

    credential["token"]["token"]["expiry"] = "2000-01-01T00:00:00Z".into();
    credential["token"]["token"]["refresh_token"] = "fixture-renew-unavailable".into();
    s.vault.set(&secret, &credential).await.unwrap();
    let failed_renewal = refresh(&s, &id).await;
    assert!(s.accounts.account(&s, &id).await.unwrap().is_active());
    assert_eq!(failed_renewal.windows, previous.windows);
    assert!(failed_renewal.error.is_some());
    assert!(
        std::fs::read_dir(s.config.data_dir.join("antigravity-accounts"))
            .unwrap()
            .next()
            .is_none()
    );
}

#[tokio::test]
async fn overlapping_quota_refresh_includes_newly_enabled_accounts() {
    use cairn_installation::accounts::{Account, AccountState};

    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let id = sign_in_google(&s).await;
    let secret = format!("antigravity-account:{id}");
    let mut credential = s.vault.get(&secret).await.unwrap().unwrap();
    credential["token"]["token"]["access_token"] = "fixture-quota-hold".into();
    s.vault.set(&secret, &credential).await.unwrap();

    let mut second = Account::new(Provider::Antigravity, "Second Google", AccountState::Ready);
    second.model_provider = Some("google".into());
    second.enabled = false;
    s.store.save_coding_account(&second).await.unwrap();
    credential["token"]["token"]["access_token"] = "fixture-second-google-access".into();
    s.vault
        .set(&format!("antigravity-account:{}", second.id), &credential)
        .await
        .unwrap();

    let private = s.config.data_dir.join("antigravity-accounts");
    let hold = private.join("fixture-quota-hold");
    std::fs::create_dir_all(&private).unwrap();
    std::fs::write(&hold, "").unwrap();
    let refresh = || common::owner_api_route(&s, "POST", "/api/accounts/refresh", json!({}));
    assert_eq!(refresh().await.unwrap()["kind"], "refreshed");
    common::eventually(
        Duration::from_secs(8),
        Duration::from_millis(30),
        async || {
            private
                .join("fixture-quota-started")
                .is_file()
                .then_some(())
        },
    )
    .await;
    assert!(quota_usage(&s, &id).await.is_none());

    second.enabled = true;
    s.store.save_coding_account(&second).await.unwrap();
    assert_eq!(refresh().await.unwrap()["kind"], "refreshed");
    std::fs::remove_file(hold).unwrap();
    let quota = common::eventually(
        Duration::from_secs(15),
        Duration::from_millis(30),
        async || quota_usage(&s, &second.id).await,
    )
    .await;
    assert_eq!(quota.windows.len(), 4);
}

#[tokio::test]
async fn broker_rejection_marks_the_account_unavailable_with_a_warm_catalog() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let id = sign_in_google(&s).await;
    let lease = s
        .accounts
        .acquire(&s, RUN, Provider::Antigravity, "")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(lease.account_id, id);
    let before = s.antigravity.models(&s).await.unwrap();
    assert!(!before["models"].as_array().unwrap().is_empty());

    let secret = format!("antigravity-account:{id}");
    let mut expired = s.vault.get(&secret).await.unwrap().unwrap();
    expired["token"]["token"]["expiry"] = "2000-01-01T00:00:00Z".into();
    expired["token"]["token"]["refresh_token"] = "".into();
    s.vault.set(&secret, &expired).await.unwrap();

    let error = s.accounts.access(&s, &lease, &json!({})).await.unwrap_err();
    assert!(
        error
            .message
            .contains("Reconnect this Antigravity Google account")
    );
    assert!(!s.accounts.account(&s, &id).await.unwrap().is_active());
    let after = s.antigravity.models(&s).await.unwrap();
    assert!(after["models"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn reconnecting_google_refreshes_a_partial_catalog_immediately() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let id = sign_in_google(&s).await;
    connect(&s, "gemini", KEY).await;
    let secret = format!("antigravity-account:{id}");
    let mut expired = s.vault.get(&secret).await.unwrap().unwrap();
    expired["token"]["token"]["expiry"] = "2000-01-01T00:00:00Z".into();
    expired["token"]["token"]["refresh_token"] = "".into();
    s.vault.set(&secret, &expired).await.unwrap();

    let lists_google = |catalog: &Value| {
        catalog["models"]
            .as_array()
            .unwrap()
            .iter()
            .any(|model| text(model, "description").contains("Google account"))
    };
    let partial = s.antigravity.models(&s).await.unwrap();
    assert!(text(&partial, "error").contains("Reconnect this Antigravity Google account"));
    assert!(!s.accounts.account(&s, &id).await.unwrap().is_active());
    assert!(!lists_google(&partial), "{partial}");

    s.accounts.reconnect(&s, &id).await.unwrap();
    sign_in_until(&s, |view| view["acceptsCode"] == true).await;
    s.accounts
        .submit_code("4/fixture-authorization-code")
        .await
        .unwrap();
    let finished = sign_in_until(&s, |view| view["state"] != "pending").await;
    assert_eq!(finished["state"], "complete", "{finished}");

    let catalog = s.antigravity.models(&s).await.unwrap();
    assert_eq!(catalog["error"], "", "{catalog}");
    assert!(lists_google(&catalog), "{catalog}");
}

#[tokio::test]
async fn google_accounts_sign_in_and_runs_receive_only_access_tokens() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let id = sign_in_google(&s).await;
    let account = s.accounts.account(&s, &id).await.unwrap();
    assert_eq!(account.email.as_deref(), Some("fixture.user@gmail.com"));
    assert_eq!(account.model_provider.as_deref(), Some("google"));
    let view = serde_json::to_value(
        s.accounts
            .list(&s)
            .await
            .unwrap()
            .into_iter()
            .find(|a| a.id == id)
            .unwrap(),
    )
    .unwrap();
    assert_eq!(view["modelProviderName"], "Google account");
    assert_eq!(view["state"], "ready");
    let stored = s
        .vault
        .get(&format!("antigravity-account:{id}"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored["kind"], "google");
    assert_eq!(
        stored["token"]["token"]["refresh_token"],
        "1//fixture-refresh-token"
    );
    // The sign-in home keeps no token once the vault holds it.
    assert!(
        !s.config
            .data_dir
            .join("account-login")
            .join(&id)
            .join(".gemini/antigravity-cli/antigravity-oauth-token")
            .exists()
    );

    let catalog = s.antigravity.models(&s).await.unwrap();
    assert_eq!(catalog["models"][0]["model"], MODEL);
    assert_eq!(catalog["models"][0]["description"], "Via Google account");
    let slug = s
        .antigravity
        .resolve(&s, "google", MODEL, "xhigh")
        .await
        .unwrap()
        .unwrap();
    let (result, _) = run(&s, plan(&root, &slug, "Build the status panel")).await;
    result.unwrap();
    let launch = &records(&native_home(&s), "launch")[0];
    let token = &launch["token"];
    assert_eq!(token["mode"], 0o600);
    assert_eq!(
        token["content"]["token"]["access_token"],
        stored["token"]["token"]["access_token"]
    );
    assert!(
        token["content"]["token"].get("refresh_token").is_none(),
        "{token}"
    );
    assert!(launch["env"].get("GEMINI_API_KEY").is_none());
    assert!(launch["settings"].get("modelProvider").is_none());
    // Releasing the lease removes the token from the run's state.
    assert!(
        !native_home(&s)
            .join(".gemini/antigravity-cli/antigravity-oauth-token")
            .exists()
    );
}

#[tokio::test]
async fn expired_google_tokens_are_renewed_by_the_manager_and_the_turn_relaunched() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let id = sign_in_google(&s).await;
    let secret = format!("antigravity-account:{id}");
    let mut stored = s.vault.get(&secret).await.unwrap().unwrap();
    let original = text(&stored["token"]["token"], "access_token").to_owned();
    stored["token"]["token"]["expiry"] = "2000-01-01T00:00:00Z".into();
    s.vault.set(&secret, &stored).await.unwrap();

    let (result, events) = run(
        &s,
        plan(
            &root,
            "gemini-4-neon-high",
            "fixture:agy-expired Build the status panel",
        ),
    )
    .await;
    result.unwrap();
    let renewed = s.vault.get(&secret).await.unwrap().unwrap();
    let access = text(&renewed["token"]["token"], "access_token").to_owned();
    assert_ne!(access, original);
    assert!(access.starts_with("ya29.fixture-renewed-"), "{renewed}");
    assert_eq!(
        renewed["token"]["token"]["refresh_token"],
        "1//fixture-refresh-token"
    );

    let home = native_home(&s);
    let launches = records(&home, "launch");
    assert_eq!(launches.len(), 2, "the turn relaunched once: {launches:?}");
    let conversation = thread(&events);
    assert_eq!(launches[0]["conversation"], Value::Null);
    assert_eq!(launches[1]["conversation"], conversation.as_str());
    for launch in &launches {
        assert_eq!(
            launch["token"]["content"]["token"]["access_token"],
            access.as_str()
        );
        assert!(
            launch["token"]["content"]["token"]
                .get("refresh_token")
                .is_none()
        );
    }
    let messages = records(&home, "message");
    assert_eq!(messages.len(), 2);
    assert!(text(&messages[1], "content").starts_with("Your access was renewed"));
    assert!(delivered(&events, "initial"));
    assert_eq!(events.last().unwrap()["type"], "turn.completed");
    assert!(
        std::fs::read_to_string(root.path().join("result.md"))
            .unwrap()
            .contains("Earlier steps in this conversation: 1.")
    );
}

#[tokio::test]
async fn native_headless_disk_result_preserves_the_acknowledged_input() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    connect(&s, "gemini", KEY).await;
    let mut input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:agy-disk-result Apply the edit",
    );
    input["backend"] = json!("native");

    let (result, events) = run(&s, input).await;
    let error = result.unwrap_err();
    assert_eq!(error.code.as_deref(), Some("native_disk_failure"));
    assert!(!error.message.contains("PRIVATE WORKSPACE"));
    assert!(delivered(&events, "initial"));
    assert_eq!(records(&native_home(&s), "launch").len(), 1);
}

#[tokio::test]
async fn native_acp_corroborated_disk_warning_remains_a_disk_failure() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let mut input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:verified-acp-disk-warning Apply the edit",
    );
    input["backend"] = json!("native");

    let (result, events) = run(&s, input).await;
    let error = result.unwrap_err();
    assert_eq!(error.code.as_deref(), Some("native_disk_failure"));
    assert!(!error.message.contains("PRIVATE ACP WORKSPACE"));
    assert!(delivered(&events, "initial"));
}

#[tokio::test]
async fn headless_token_renewal_retries_an_unacknowledged_notice() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    sign_in_google(&s).await;
    let notice = "fixture:agy-expired-before-user-step Disk space is low.";
    write_inbox(
        &root,
        &json!([{ "id": "disk-notice", "text": notice, "operationalNotice": true }]),
    );

    let (result, events) = run(
        &s,
        plan(&root, "gemini-4-neon-high", "Build the status panel."),
    )
    .await;

    result.unwrap();
    assert!(events.iter().any(|event| event["type"] == "turn.completed"));
    assert!(!delivered(&events, "disk-notice"));
    let home = native_home(&s);
    assert_eq!(records(&home, "launch").len(), 2);
    assert_eq!(
        records(&home, "message")
            .iter()
            .filter(|message| text(message, "content") == notice)
            .count(),
        2
    );
}

#[tokio::test]
async fn acp_google_token_expiry_continues_history_without_replaying_input() {
    for (steering, acknowledged) in [(false, false), (false, true), (true, false)] {
        let root = TempDir::new().unwrap();
        let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
        sign_in_google(&s).await;
        let expired = "fixture:acp-oauth-expired Read the attached notes.";
        let original = if steering {
            "fixture:acp-oauth Prepare the work."
        } else if acknowledged {
            "fixture:acp-oauth-accepted fixture:acp-oauth-expired Read the attached notes."
        } else {
            expired
        };
        let mut input = plan(&root, "gemini-4-neon-high", original);
        input["execution"]["attachments"] = json!([{
            "id": uuid::Uuid::new_v4(),
            "kind": "file",
            "name": "one-copy-notes.md",
        }]);
        if steering {
            write_inbox(&root, &json!([{ "id": "steer", "text": expired }]));
        }

        let (result, events) = run(&s, input).await;

        let prompts = records(root.path(), "acp_prompt");
        assert!(text(&prompts[0], "text").contains(original));
        assert!(text(&prompts[0], "text").contains("one-copy-notes.md"));
        if !steering && !acknowledged {
            assert!(result.is_err());
            assert_eq!(prompts.len(), 1);
            assert!(!delivered(&events, "initial"));
            assert!(
                events
                    .iter()
                    .any(|e| e["error"]["requiresFreshInput"] == true)
            );
            continue;
        }
        assert_eq!(prompts.len(), 2);
        assert_eq!(prompts[0]["sessionId"], prompts[1]["sessionId"]);
        let follow_up = text(&prompts[1], "text");
        if steering {
            assert!(result.is_err());
            assert_eq!(follow_up, expired);
            assert!(!delivered(&events, "steer"));
            assert!(
                events
                    .iter()
                    .any(|e| e["error"]["requiresFreshInput"] == true)
            );
        } else {
            result.unwrap();
            assert!(follow_up.contains("Continue from the saved Antigravity conversation."));
            assert!(!follow_up.contains(original));
            assert!(!follow_up.contains("one-copy-notes.md"));
        }
    }
}

#[tokio::test]
async fn google_token_expiry_does_not_resubmit_an_authorized_retry() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    sign_in_google(&s).await;
    let input = fixture_paid_retry(&s, &root, "fixture:agy-expired Build the status panel").await;
    let (result, events) = run(&s, input).await;
    assert!(result.is_err());
    let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
    assert_eq!(failure["error"]["requiresFreshInput"], true);
    assert_ne!(failure["error"]["providerOutcomeConfirmed"], true);
    assert_eq!(records(&native_home(&s), "launch").len(), 2);
    assert_eq!(records(&native_home(&s), "message").len(), 2);
}

#[tokio::test]
async fn google_sign_in_refuses_a_rejected_code() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    s.accounts
        .add(&s, Provider::Antigravity, "Google")
        .await
        .unwrap();
    sign_in_until(&s, |v| v["acceptsCode"] == true).await;
    s.accounts.submit_code("invalid").await.unwrap();
    let finished = sign_in_until(&s, |v| v["state"] != "pending").await;
    assert_eq!(finished["state"], "failed", "{finished}");
    assert!(
        text(&finished, "error").contains("did not complete"),
        "{finished}"
    );
}

#[tokio::test]
async fn google_cloud_runs_receive_a_private_credential_file_and_project() {
    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let account = connect(&s, "google-cloud", &google_cloud_secret()).await;
    assert_eq!(account["modelProvider"], "google-cloud");
    let slug = s
        .antigravity
        .resolve(&s, "google-cloud", MODEL, "low")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(slug, "gemini-4-neon-low");
    let (result, _) = run(&s, plan(&root, &slug, "Build the status panel")).await;
    result.unwrap();
    let home = native_home(&s);
    let launch = &records(&home, "launch")[0];
    assert_eq!(launch["env"]["AGY_ADC_AUTH"], "true");
    assert_eq!(
        launch["env"]["GOOGLE_APPLICATION_CREDENTIALS"],
        home.join("cairn-adc.json").to_string_lossy().as_ref()
    );
    assert_eq!(launch["env"]["GOOGLE_CLOUD_PROJECT"], "synthetic-project");
    assert_eq!(
        launch["env"]["GOOGLE_CLOUD_QUOTA_PROJECT"],
        "synthetic-project"
    );
    assert_eq!(launch["env"]["GOOGLE_CLOUD_LOCATION"], "us-central1");
    assert!(launch["env"].get("GEMINI_API_KEY").is_none());
    assert_eq!(launch["adc"]["mode"], 0o600);
    assert_eq!(launch["adc"]["content"], service_account());
    assert!(launch["settings"].get("modelProvider").is_none());
    // Releasing the lease removes the credential file.
    assert!(!home.join("cairn-adc.json").exists());
}

fn conversation_databases(home: &Path) -> Vec<String> {
    std::fs::read_dir(home.join(".gemini/antigravity-cli/conversations"))
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|file| file.ends_with(".db"))
        .collect()
}

/// A local Gemini API: `streamGenerateContent?alt=sse` replies, recorded in order.
/// A request whose user text names `PLAN-TOOLS` first receives a `run_command` call,
/// then a `write_file` call, then text.
async fn gemini_server(
    root: &Path,
) -> (
    String,
    Arc<std::sync::Mutex<Vec<Value>>>,
    tokio::task::JoinHandle<()>,
) {
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::post,
    };
    let requests = Arc::new(std::sync::Mutex::new(Vec::<Value>::new()));
    let recorded = requests.clone();
    let marker = root.join("native-marker.txt");
    let router = Router::new().route(
        "/v1beta/models/{*model}",
        post(move |headers: HeaderMap, body: axum::body::Bytes| {
            let recorded = recorded.clone();
            let marker = marker.clone();
            async move {
                assert_eq!(headers["x-goog-api-key"], KEY);
                let request: Value = serde_json::from_slice(&body).unwrap();
                let contents = request["contents"].to_string();
                recorded.lock().unwrap().push(request);
                if marker.with_file_name("refuse-summary").exists() {
                    return (StatusCode::BAD_REQUEST, Json(json!({
                        "error": { "code": 400, "status": "INVALID_ARGUMENT", "message": "Synthetic summary refusal" },
                    }))).into_response();
                }
                let responses = contents.matches("functionResponse").count();
                let quota = contents.contains("NATIVE-QUOTA")
                    && !contents.contains("Continue the interrupted request.")
                    && !contents.contains("Continue from the saved Antigravity conversation.");
                let quota_after_subagent = contents.contains("NATIVE-QUOTA-AFTER-SUBAGENT");
                let quota_after_tool =
                    quota_after_subagent || contents.contains("NATIVE-QUOTA-AFTER-TOOL");
                if quota && (!quota_after_tool || responses > 0) {
                    let message = if contents.contains("NATIVE-QUOTA-OVERSIZED") {
                        "é".repeat(75_000)
                    } else if quota_after_tool {
                        "Synthetic quota refusal\nPlease check the next reset.".into()
                    } else {
                        "Synthetic quota refusal".into()
                    };
                    return (StatusCode::TOO_MANY_REQUESTS, Json(json!({
                        "error": {
                            "code": 429, "status": "RESOURCE_EXHAUSTED",
                            "message": message,
                            "details": [{
                                "@type": "type.googleapis.com/google.rpc.ErrorInfo",
                                "domain": "generativelanguage.googleapis.com",
                                "reason": "QUOTA_EXHAUSTED",
                                "metadata": {"quotaResetTimeStamp": "2030-11-28T08:35:49Z"},
                            }],
                        },
                    }))).into_response();
                }
                let side = contents.contains("Side question about this conversation")
                    && contents.contains("ACP-SIDE-PROBE");
                let main_pending = !side && contents.contains("ACP-MAIN-PENDING");
                let stopping = contents.contains("ACP-STOP-RESUME-ORIGINAL")
                    && !contents.contains("Continue from the saved Antigravity conversation.");
                if side && responses == 0 {
                    let home = marker.parent().unwrap().join(format!("data/runs/{RUN}/home/.antigravity/side-questions"));
                    let copy = std::fs::read_dir(home).unwrap().next().unwrap().unwrap().path();
                    let databases = conversation_databases(&copy);
                    std::fs::write(marker.with_file_name("side-databases"), databases.join("\n")).unwrap();
                }
                if main_pending && !contents.contains("ACP-MAIN-FOLLOWUP") {
                    tokio::time::timeout(Duration::from_secs(15), async {
                        while !marker.with_file_name("side-settled").exists() {
                            tokio::time::sleep(Duration::from_millis(25)).await;
                        }
                    }).await.unwrap();
                }
                if stopping && responses > 0 {
                    tokio::time::sleep(Duration::from_secs(3)).await;
                }
                let workspace_tools: &[&str] = if contents.contains("ACP-WORKSPACE-TOOLS") {
                    &["ask_questions", "publish_artifact"]
                } else if contents.contains("ACP-PLAN-MCP") {
                    &["ask_questions"]
                } else {
                    &[]
                };
                let part = if quota && quota_after_subagent {
                    json!({ "functionCall": { "name": "invoke_subagent", "args": {
                        "TypeName": "self", "Role": "Reviewer",
                        "Prompt": "NATIVE-QUOTA Reply with the word reviewed.",
                    } } })
                } else if quota && quota_after_tool {
                    json!({ "functionCall": { "name": "run_command", "args": {
                        "CommandLine": "printf quota-fixture",
                        "WaitMsBeforeAsync": 3000,
                        "toolSummary": "Run a fixture command.",
                    } } })
                } else if stopping && responses == 0 {
                    json!({ "functionCall": { "name": "run_command", "args": {
                        "CommandLine": "printf stop-fixture",
                        "WaitMsBeforeAsync": 3000,
                        "toolSummary": "Run a fixture command.",
                    } } })
                } else if let Some(tool) = workspace_tools.get(responses) {
                    json!({ "functionCall": { "name": "call_mcp_tool", "args": {
                        "ServerName": "cairn_workspace", "ToolName": tool, "Arguments": {},
                    } } })
                } else if side && responses == 0 {
                    json!({ "functionCall": { "name": "write_file", "args": {
                        "Path": marker.to_string_lossy(), "Content": "x", "Overwrite": true,
                    } } })
                } else if side {
                    json!({ "text": "Side answer from the copy." })
                } else if contents.contains("NATIVE-SUBAGENT") && responses == 0 {
                    json!({ "functionCall": { "name": "invoke_subagent", "args": {
                        "Role": "Reviewer", "Prompt": "Reply with the word reviewed.",
                        "toolSummary": "Start a reviewer.",
                    } } })
                } else if contents.contains("ASK-NATIVE") && responses == 0 {
                    json!({ "functionCall": { "name": "ask_question", "args": {
                        "questions": [{ "question": "Which color?", "options": ["Red", "Blue"] }],
                    } } })
                } else if contents.contains("PLAN-TOOLS") && responses == 0 {
                    json!({ "functionCall": { "name": "run_command", "args": {
                        "CommandLine": format!("echo native > {}", marker.display()),
                        "WaitMsBeforeAsync": 3000, "toolSummary": "x",
                    } } })
                } else if contents.contains("PLAN-TOOLS") && responses == 1 {
                    json!({ "functionCall": { "name": "write_file", "args": {
                        "Path": marker.to_string_lossy(), "Content": "x", "Overwrite": true,
                    } } })
                } else {
                    json!({ "text": "Native Antigravity passed." })
                };
                let chunk = json!({ "candidates": [{ "content": { "role": "model", "parts": [part] } }] });
                let last = json!({
                    "candidates": [{ "content": { "role": "model", "parts": [{ "text": "" }] }, "finishReason": "STOP" }],
                    "usageMetadata": { "promptTokenCount": 10, "candidatesTokenCount": 5, "totalTokenCount": 15 },
                });
                (
                    [("content-type", "text/event-stream")],
                    format!("data: {chunk}\r\n\r\ndata: {last}\r\n\r\n"),
                )
                .into_response()
            }
        }),
    );
    let (url, server) = common::serve_locally(router).await;
    (url, requests, server)
}

async fn native_service(root: &TempDir, base_url: Option<&str>) -> Arc<Service> {
    let binary = std::env::var("ANTIGRAVITY_NATIVE_BIN").expect("set ANTIGRAVITY_NATIVE_BIN");
    Service::new(Config {
        antigravity_bin: launcher(root.path(), &binary, base_url),
        ..common::config(root.path())
    })
    .await
    .unwrap()
}

/// agy usage has no endpoint flag. A loopback-only HTTPS fixture answers the
/// synthetic account's requests locally. It never forwards any connection.
#[tokio::test]
#[ignore = "requires a native Antigravity binary with usage --json"]
async fn native_cli_reads_google_quota_without_starting_a_turn() {
    use axum::response::IntoResponse;
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    let root = TempDir::new().unwrap();
    let s = service(&root).await;
    let id = sign_in_google(&s).await;
    let cert = rcgen::generate_simple_self_signed(vec![
        "daily-cloudcode-pa.googleapis.com".into(),
        "www.googleapis.com".into(),
    ])
    .unwrap();
    let pem = root.path().join("test.pem");
    let der = cert.cert.der().clone();
    std::fs::write(
        &pem,
        format!(
            "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
            STANDARD.encode(&der)
        ),
    )
    .unwrap();
    let server = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(
        vec![der],
        rustls::pki_types::PrivatePkcs8KeyDer::from(cert.signing_key.serialize_der()).into(),
    )
    .unwrap();
    let tls = tokio_rustls::TlsAcceptor::from(Arc::new(server));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let quota_requested = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let observed = quota_requested.clone();
    let proxy = tokio::spawn(async move {
        while let Ok((socket, _)) = listener.accept().await {
            let tls = tls.clone();
            let observed = observed.clone();
            tokio::spawn(async move {
                let mut stream = BufReader::new(socket);
                let mut line = String::new();
                while stream.read_line(&mut line).await.unwrap() > 0 && line != "\r\n" {
                    line.clear();
                }
                stream.write_all(b"HTTP/1.1 200 OK\r\n\r\n").await.unwrap();
                let Ok(connection) = tls.accept(stream).await else {
                    return;
                };
                let service = hyper::service::service_fn(
                    async |request: hyper::Request<hyper::body::Incoming>| {
                        let body = match request.uri().path() {
                            "/v1internal:loadCodeAssist" => json!({
                                "currentTier": { "id": "free-tier", "name": "Test" },
                                "cloudaicompanionProject": "synthetic",
                            }),
                            "/v1internal:retrieveUserQuotaSummary" => {
                                observed.store(true, std::sync::atomic::Ordering::Relaxed);
                                json!({
                                    "groups": [{
                                        "displayName": "Gemini Models",
                                        "buckets": [{
                                            "bucketId": "weekly",
                                            "displayName": "Weekly",
                                            "window": "weekly",
                                            "remainingFraction": 0.75,
                                        }],
                                    }],
                                })
                            }
                            _ => json!({ "email": "test@example.invalid", "id": "synthetic" }),
                        };
                        Ok::<_, std::convert::Infallible>(axum::Json(body).into_response())
                    },
                );
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(hyper_util::rt::TokioIo::new(connection), service)
                    .await;
            });
        }
    });
    let binary = std::env::var("ANTIGRAVITY_NATIVE_BIN").unwrap();
    let fixture = common::fixture("antigravity.mjs");
    std::fs::write(
        &s.config.antigravity_bin,
        format!(
            "#!/bin/sh\nif [ \"$1\" = --version ] || [ \"$1\" = usage ]; then\n\
         export HTTPS_PROXY=http://{address} SSL_CERT_FILE='{}'\n\
         unset NO_PROXY no_proxy\n\
         exec '{binary}' \"$@\"\nfi\n[ \"$1\" = models ] || exit 2\nexec '{fixture}' \"$@\"\n",
            pem.display(),
        ),
    )
    .unwrap();
    common::owner_api_route(&s, "POST", "/api/accounts/refresh", json!({}))
        .await
        .unwrap();
    let quota = common::eventually(
        Duration::from_secs(15),
        Duration::from_millis(30),
        async || quota_usage(&s, &id).await,
    )
    .await;
    proxy.abort();
    assert!(quota_requested.load(std::sync::atomic::Ordering::Relaxed));
    assert!(quota.error.is_none(), "{quota:?}");
    assert_eq!(quota.windows[0].remaining_percent, 75.0);
    assert_eq!(quota.windows[0].label, "Weekly · Gemini Models");
}

/// Optional native qualification: the real release passes the version check and lists
/// models for a Gemini API key. Run with ANTIGRAVITY_NATIVE_BIN via the credential-isolated
/// backend launcher.
#[tokio::test]
#[ignore = "requires a native Antigravity binary"]
async fn native_cli_lists_models_for_a_gemini_key() {
    let root = TempDir::new().unwrap();
    let s = native_service(&root, None).await;
    connect(&s, "gemini", KEY).await;
    let catalog = s.antigravity.models(&s).await.unwrap();
    assert_eq!(catalog["error"], "", "{catalog}");
    let models = catalog["models"].as_array().unwrap();
    assert!(!models.is_empty(), "{catalog}");
    assert!(models.iter().all(|m| !text(m, "displayName").is_empty()));
}

/// The first model of the native catalog and its default slug on a Gemini key.
async fn native_model(s: &Service) -> (String, String) {
    let catalog = s.antigravity.models(s).await.unwrap();
    let model = text(&catalog["models"][0], "model").to_owned();
    let slug = s
        .antigravity
        .resolve(s, "gemini", &model, "")
        .await
        .unwrap()
        .unwrap();
    (model, slug)
}

/// Optional native smoke: the real release runs a turn against a local Gemini API with a
/// synthetic key, then resumes the conversation with its history.
#[tokio::test]
#[ignore = "requires a native Antigravity binary"]
async fn native_cli_runs_and_resumes_a_conversation() {
    let root = TempDir::new().unwrap();
    let (url, requests, server) = gemini_server(root.path()).await;
    let s = native_service(&root, Some(&url)).await;
    connect(&s, "gemini", KEY).await;
    let (model, slug) = native_model(&s).await;
    let mut input = plan(
        &root,
        &slug,
        "Reply with the local model result. Do not call tools.",
    );
    input["model"] = model.into();
    let (result, events) = run(&s, input.clone()).await;
    result.unwrap();
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        "Native Antigravity passed."
    );
    let conversation = thread(&events);
    let first = requests.lock().unwrap().len();
    assert!(first > 0);

    let receipt_path = root.path().join("result.antigravity-receipt.json");
    let mut receipt: Value =
        serde_json::from_slice(&std::fs::read(&receipt_path).unwrap()).unwrap();
    if receipt["acp"] == true {
        let (result, _) = run(&s, input.clone()).await;
        result.unwrap();
        assert_eq!(requests.lock().unwrap().len(), first);
        receipt["complete"] = false.into();
        std::fs::write(&receipt_path, receipt.to_string()).unwrap();
        let (result, events) = run(&s, input.clone()).await;
        assert!(result.is_err());
        assert!(
            events
                .iter()
                .any(|e| e["error"]["requiresFreshInput"] == true)
        );
        assert_eq!(requests.lock().unwrap().len(), first);
    }

    input["sessionId"] = conversation.clone().into();
    input["execution"]["messageId"] = "follow-up".into();
    input["execution"]["text"] = "Continue in the same conversation. Do not call tools.".into();
    input["antigravityRetryAttempt"] = 1.into();
    input["antigravityRetryAuthorized"] = true.into();
    input["output"] = root
        .path()
        .join("follow-up.md")
        .to_string_lossy()
        .into_owned()
        .into();
    let (result, events) = run(&s, input).await;
    server.abort();
    result.unwrap();
    assert_eq!(thread(&events), conversation);
    assert_eq!(
        std::fs::read_to_string(root.path().join("follow-up.md")).unwrap(),
        "Native Antigravity passed."
    );
    assert!(
        requests.lock().unwrap()[first..].iter().any(|request| {
            let contents = request["contents"].to_string();
            contents.contains("Reply with the local model result")
                && contents.contains("Native Antigravity passed.")
                && contents.contains("Continue in the same conversation")
        }),
        "the resumed request did not carry the first turn"
    );
}

#[tokio::test]
#[ignore = "requires a native Antigravity binary with ACP media"]
async fn native_acp_sends_verified_media_alongside_local_paths() {
    use base64::{Engine as _, engine::general_purpose::STANDARD};
    use sha2::{Digest, Sha256};

    let root = TempDir::new().unwrap();
    let (url, requests, server) = gemini_server(root.path()).await;
    let s = native_service(&root, Some(&url)).await;
    connect(&s, "gemini", KEY).await;
    let (model, slug) = native_model(&s).await;
    let mut input = plan(&root, &slug, "Inspect these files.");
    input["model"] = model.into();
    let mut uploads = Vec::new();
    let mut expected = Vec::new();
    for (name, mime) in [
        ("thumbnail.png", "image/png"),
        ("notes.wav", "audio/wav"),
        ("walkthrough.mp4", "video/mp4"),
        ("review.pdf", "application/pdf"),
    ] {
        let bytes = std::fs::read(common::fixture_path(&format!("artifacts/{name}"))).unwrap();
        let id = uuid::Uuid::new_v4().to_string();
        let dir = root.path().join("inbox/attachments").join(&id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), &bytes).unwrap();
        let image = mime.starts_with("image/");
        uploads.push(json!({
            "id": id,
            "kind": if image { "image" } else { "file" },
            "mediaType": if image { mime } else { "application/octet-stream" },
            "name": name,
            "digest": hex::encode(Sha256::digest(&bytes)),
        }));
        expected.push(json!({ "mimeType": mime, "data": STANDARD.encode(bytes) }));
    }
    for (name, bytes) in [
        (
            "photo.heic",
            b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00mif1heic".as_slice(),
        ),
        (
            "clip.mov",
            b"\x00\x00\x00\x14ftypqt  \x00\x00\x00\x00qt  ".as_slice(),
        ),
    ] {
        let id = uuid::Uuid::new_v4().to_string();
        let dir = root.path().join("inbox/attachments").join(&id);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), bytes).unwrap();
        uploads.push(json!({
            "id": id,
            "kind": "file",
            "mediaType": "application/octet-stream",
            "name": name,
            "digest": hex::encode(Sha256::digest(bytes)),
        }));
    }
    input["execution"]["attachments"] = uploads.into();
    let (result, _) = run(&s, input).await;
    server.abort();
    result.unwrap();
    let requests = requests.lock().unwrap();
    // The title generator receives a subset. Verify the actual model prompt.
    let contents = requests
        .iter()
        .map(|r| &r["contents"])
        .find(|c| c.to_string().contains("<USER_REQUEST>"))
        .unwrap();
    let parts = contents[0]["parts"].as_array().unwrap();
    let media: Vec<_> = parts.iter().filter_map(|p| p.get("inlineData")).collect();
    assert_eq!(media.len(), expected.len());
    for block in &expected {
        assert!(media.contains(&block), "missing {}", block["mimeType"]);
    }
    assert!(contents.to_string().contains("Local path:"));
    assert!(contents.to_string().contains("review.pdf"));
    assert!(contents.to_string().contains("photo.heic"));
    assert!(contents.to_string().contains("clip.mov"));
}

#[tokio::test]
#[ignore = "requires a native Antigravity binary with ACP /compact"]
async fn native_acp_compacts_context_without_delivering_a_message() {
    let root = TempDir::new().unwrap();
    let (url, requests, server) = gemini_server(root.path()).await;
    let s = native_service(&root, Some(&url)).await;
    connect(&s, "gemini", KEY).await;
    let (model, slug) = native_model(&s).await;
    let mut first = plan(&root, &slug, "ORIGINAL-CONTEXT");
    first["model"] = model.into();
    let (result, events) = run(&s, first.clone()).await;
    result.unwrap();
    let id = thread(&events);
    let completed_turn = events
        .iter()
        .find(|e| e["type"] == "turn.completed")
        .unwrap();
    assert_eq!(completed_turn["antigravityCompactSession"], id);
    first["sessionId"] = id.clone().into();

    // Disk compaction skips fresh sessions even with an explicit ID and exit 0.
    let output = tokio::process::Command::new(std::env::var("ANTIGRAVITY_NATIVE_BIN").unwrap())
        .env_clear()
        .env("HOME", native_home(&s))
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .current_dir(root.path())
        .args(["conversations", "compact", "--dry-run", &id])
        .output()
        .await
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stdout).contains("No conversations to compact"));

    let mut compact = next_message(&root, &first, "compact", "");
    compact["execution"]["operation"] = "compact".into();
    write_inbox(
        &root,
        &json!([{ "id": "queued", "text": "QUEUED-FOLLOWUP" }]),
    );
    let (result, events) = run(&s, compact.clone()).await;
    result.unwrap();
    assert_eq!(thread(&events), id);
    assert!(
        !events
            .iter()
            .any(|e| e["type"] == "chat.delivered" || e["type"] == "chat.side.available")
    );
    assert!(completed(&events, "agent_message").is_empty());
    assert_eq!(
        completed(&events, "context_compaction")[0]["status"],
        "completed"
    );
    assert_eq!(std::fs::read(root.path().join("compact.md")).unwrap(), b"");
    assert!(
        !root
            .path()
            .join("compact.antigravity-receipt.json")
            .exists()
    );
    assert!(
        !requests
            .lock()
            .unwrap()
            .iter()
            .any(|r| r["contents"].to_string().contains("QUEUED-FOLLOWUP"))
    );

    write_inbox(&root, &json!([]));
    let next = next_message(&root, &first, "after", "AFTER-SUMMARY");
    run(&s, next).await.0.unwrap();
    assert!(requests.lock().unwrap().iter().any(|request| {
        let history = request["contents"].to_string();
        // agy includes recent user requests in the summary.
        history.contains("AFTER-SUMMARY")
            && text(&request["contents"][0]["parts"][0], "text").starts_with("<CONTEXT_SUMMARY>")
            && !request["contents"]
                .as_array()
                .unwrap()
                .iter()
                .any(|message| message["role"] == "model")
    }));

    // A provider error can still return stopReason=end_turn.
    std::fs::write(root.path().join("refuse-summary"), "").unwrap();
    let (result, events) = run(&s, compact).await;
    server.abort();
    assert!(result.is_err());
    assert!(completed(&events, "context_compaction").is_empty());
}

#[tokio::test]
#[ignore = "requires an ACP-capable native Antigravity binary"]
async fn native_acp_side_question_forks_only_the_copy_and_refuses_writes() {
    let root = TempDir::new().unwrap();
    let (url, requests, server) = gemini_server(root.path()).await;
    let s = native_service(&root, Some(&url)).await;
    connect(&s, "gemini", KEY).await;
    let (model, slug) = native_model(&s).await;
    let mut input = plan(&root, &slug, "ACP-MAIN-PENDING Answer the main question.");
    input["model"] = model.into();

    let side = async {
        tokio::time::timeout(Duration::from_secs(10), async {
            while !requests
                .lock()
                .unwrap()
                .iter()
                .any(|request| request["contents"].to_string().contains("ACP-MAIN-PENDING"))
            {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        write_inbox_at(
            root.path(),
            &json!([{
                "id": "side-message",
                "sideQuestion": { "id": "side-1", "text": "ACP-SIDE-PROBE What did I ask for?" },
            }]),
        );
    };
    let main = run_with(&s, input.clone(), |event| {
        if matches!(
            text(event, "type"),
            "chat.side.answered" | "chat.side.failed"
        ) {
            std::fs::write(root.path().join("side-settled"), "").unwrap();
        }
    });
    let ((result, events), ()) = tokio::join!(main, side);
    result.unwrap();
    assert!(
        events.iter().any(|event| {
            event["type"] == "chat.side.answered" && event["text"] == "Side answer from the copy."
        }),
        "{events:?}"
    );
    assert!(!root.path().join("native-marker.txt").exists());
    assert!(!native_home(&s).join("side-questions").exists());
    let saved = conversation_databases(&native_home(&s));
    assert_eq!(saved, [format!("{}.db", thread(&events))]);
    let temporary = std::fs::read_to_string(root.path().join("side-databases")).unwrap();
    assert_eq!(temporary.lines().count(), 2);
    assert!(temporary.lines().any(|db| db == saved[0]));

    write_inbox(&root, &json!([]));
    let mut next = next_message(&root, &input, "next", "ACP-MAIN-FOLLOWUP");
    next["sessionId"] = thread(&events).into();
    run(&s, next).await.0.unwrap();
    server.abort();
    assert!(requests.lock().unwrap().iter().any(|request| {
        let contents = request["contents"].to_string();
        contents.contains("ACP-SIDE-PROBE")
            && contents.contains("ACP-MAIN-PENDING")
            && contents.contains("Tools are unavailable while answering")
    }));
    assert!(requests.lock().unwrap().iter().any(|request| {
        let contents = request["contents"].to_string();
        contents.contains("ACP-MAIN-FOLLOWUP") && !contents.contains("ACP-SIDE-PROBE")
    }));
}

#[tokio::test]
#[ignore = "requires an ACP-capable native Antigravity binary"]
async fn native_acp_discovers_and_calls_workspace_tools() {
    use axum::{
        Json, Router,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        routing::post,
    };
    let root = TempDir::new().unwrap();
    let (url, _, server) = gemini_server(root.path()).await;
    let s = native_service(&root, Some(&url)).await;
    connect(&s, "gemini", KEY).await;
    let (model, slug) = native_model(&s).await;
    let calls = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = calls.clone();
    let workspace = Router::new().route(
        "/mcp",
        post(move |headers: HeaderMap, Json(request): Json<Value>| {
            let recorded = recorded.clone();
            async move {
                assert_eq!(
                    headers["authorization"],
                    "Bearer synthetic-workspace-fixture"
                );
                let result = match text(&request, "method") {
                    "initialize" => json!({
                        "protocolVersion": request["params"]["protocolVersion"],
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "cairn_workspace", "version": "1" },
                    }),
                    "tools/list" => {
                        let tools = ["ask_questions", "publish_artifact"].map(|name| json!({
                            "name": name, "description": name, "inputSchema": { "type": "object" },
                        }));
                        json!({ "tools": tools })
                    }
                    "tools/call" => {
                        recorded
                            .lock()
                            .unwrap()
                            .push(text(&request["params"], "name").to_owned());
                        json!({ "content": [{ "type": "text", "text": "Test tool received." }] })
                    }
                    _ => json!({}),
                };
                if request.get("id").is_none() {
                    return StatusCode::ACCEPTED.into_response();
                }
                Json(json!({ "jsonrpc": "2.0", "id": request["id"], "result": result }))
                    .into_response()
            }
        }),
    );
    let (workspace_url, workspace_server) = common::serve_locally(workspace).await;
    let mut input = plan(
        &root,
        &slug,
        "ACP-WORKSPACE-TOOLS Check the available tools.",
    );
    input["model"] = model.into();
    input["antigravityMcp"] = json!({
        "mcpServers": {
            "cairn_workspace": {
                "serverUrl": format!("{workspace_url}/mcp"),
                "headers": { "Authorization": "Bearer synthetic-workspace-fixture" },
            },
        },
    });
    input["antigravityPolicyMcp"] =
        json!({ "cairn_workspace": ["ask_questions", "publish_artifact"] });

    let (result, events) = run(&s, input.clone()).await;
    result.unwrap();
    assert_eq!(
        *calls.lock().unwrap(),
        ["ask_questions", "publish_artifact"]
    );
    assert!(
        completed(&events, "mcp_tool_call").iter().any(|item| {
            item["server"] == "cairn_workspace" && item["tool"] == "publish_artifact"
        }),
        "{events:?}"
    );

    calls.lock().unwrap().clear();
    input["execution"]["messageId"] = "plan-with-question".into();
    input["execution"]["text"] = "ACP-PLAN-MCP Ask which approach I prefer.".into();
    input["planning"] = true.into();
    input["sandbox"] = "read-only".into();
    let (result, events) = run(&s, input).await;
    workspace_server.abort();
    server.abort();
    result.unwrap();
    assert_eq!(*calls.lock().unwrap(), ["ask_questions"]);
    assert!(
        completed(&events, "mcp_tool_call").iter().any(|item| {
            item["server"] == "cairn_workspace"
                && item["tool"] == "ask_questions"
                && item["status"] == "completed"
        }),
        "{events:?}"
    );
}

#[tokio::test]
#[ignore = "requires a native Antigravity binary"]
async fn native_cli_preserves_quota_reason_and_reset_from_a_gemini_429() {
    let root = TempDir::new().unwrap();
    let (url, requests, server) = gemini_server(root.path()).await;
    let s = native_service(&root, Some(&url)).await;
    connect(&s, "gemini", KEY).await;
    let (model, slug) = native_model(&s).await;
    let mut input = plan(&root, &slug, "NATIVE-QUOTA Reply with OK.");
    input["model"] = model.into();
    let (result, events) = run(&s, input).await;
    server.abort();

    assert!(!requests.lock().unwrap().is_empty());
    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("usage_limit_reached")
    );
    let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
    assert_eq!(failure["error"]["providerReason"], "QUOTA_EXHAUSTED");
    assert_eq!(
        failure["error"]["resetsAt"].as_i64(),
        Some(
            chrono::DateTime::parse_from_rfc3339("2030-11-28T08:35:49Z")
                .unwrap()
                .timestamp_millis()
        )
    );
    assert_eq!(failure["error"]["automaticRecovery"], false);
}

#[tokio::test]
#[ignore = "requires an ACP-capable native Antigravity binary"]
async fn native_acp_fails_closed_when_agy_truncates_a_provider_diagnostic() {
    let root = TempDir::new().unwrap();
    let (url, requests, server) = gemini_server(root.path()).await;
    let s = native_service(&root, Some(&url)).await;
    connect(&s, "gemini", KEY).await;
    let (model, slug) = native_model(&s).await;
    let mut input = plan(&root, &slug, "NATIVE-QUOTA-OVERSIZED Reply with OK.");
    input["model"] = model.into();

    let (result, events) = run(&s, input).await;

    server.abort();
    assert!(!requests.lock().unwrap().is_empty());
    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("antigravity_error")
    );
    assert!(!events.iter().any(|e| e["type"] == "turn.completed"));
    assert!(!events.iter().any(|e| e.to_string().contains("ééééé")));
    let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
    assert_eq!(failure["error"]["requiresFreshInput"], true);
    assert_eq!(failure["error"]["automaticRecovery"], false);
    assert!(!cairn_installation::run_output::exhausted(failure));
}

#[tokio::test]
#[ignore = "requires an ACP-capable native Antigravity binary"]
async fn native_acp_reports_quota_after_a_tool_and_allows_explicit_resume() {
    let root = TempDir::new().unwrap();
    let (url, requests, server) = gemini_server(root.path()).await;
    let s = native_service(&root, Some(&url)).await;
    connect(&s, "gemini", KEY).await;
    let (model, slug) = native_model(&s).await;
    let mut input = plan(
        &root,
        &slug,
        "NATIVE-QUOTA-AFTER-TOOL Use the checked fixture command.",
    );
    input["model"] = model.into();

    let (result, events) = run(&s, input.clone()).await;
    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("usage_limit_reached")
    );
    let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
    assert_eq!(failure["error"]["providerReason"], "QUOTA_EXHAUSTED");
    assert!(cairn_installation::run_output::exhausted(failure));
    assert_eq!(failure["error"]["automaticRecovery"], false);
    assert_ne!(failure["error"]["requiresFreshInput"], true);
    let reset = chrono::DateTime::parse_from_rfc3339("2030-11-28T08:35:49Z").unwrap();
    assert_eq!(failure["error"]["resetsAt"], reset.timestamp_millis());
    assert_eq!(completed(&events, "command_execution").len(), 1);
    let conversation = thread(&events);
    let count = requests.lock().unwrap().len();

    input["sessionId"] = conversation.clone().into();
    input["execution"]["recovery"] = true.into();
    let (result, events) = run(&s, input.clone()).await;
    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("antigravity_acp_refusal_confirmed")
    );
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "turn.failed" && e["error"]["requiresFreshInput"] != true)
    );
    assert_eq!(requests.lock().unwrap().len(), count);

    input["antigravityManualResume"] = true.into();
    let (result, events) = run(&s, input).await;
    server.abort();
    result.unwrap();
    assert_eq!(thread(&events), conversation);
    assert!(requests.lock().unwrap()[count..].iter().any(|request| {
        let contents = request["contents"].to_string();
        contents.contains("Continue from the saved Antigravity conversation.")
            && contents.contains("quota-fixture")
            && contents.matches("NATIVE-QUOTA-AFTER-TOOL").count() == 1
    }));
}

/// The failed child wakes the main agent, which then fails again.
#[tokio::test]
#[ignore = "requires an ACP-capable native Antigravity binary"]
async fn native_acp_reports_quota_shared_with_a_subagent() {
    let root = TempDir::new().unwrap();
    let (url, requests, server) = gemini_server(root.path()).await;
    let s = native_service(&root, Some(&url)).await;
    connect(&s, "gemini", KEY).await;
    let (model, slug) = native_model(&s).await;
    let mut input = plan(&root, &slug, "NATIVE-QUOTA-AFTER-SUBAGENT Ask a reviewer.");
    input["model"] = model.into();

    let (result, events) = run(&s, input).await;

    server.abort();
    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("usage_limit_reached"),
        "{events:?}"
    );
    let child = |request: &Value| {
        let contents = request["contents"].to_string();
        contents.contains("the word reviewed") && !contents.contains("AFTER-SUBAGENT")
    };
    assert!(requests.lock().unwrap().iter().any(child));
    assert!(!events.iter().any(|e| e["type"] == "turn.completed"));
    let failure = events.iter().find(|e| e["type"] == "turn.failed").unwrap();
    let reset = chrono::DateTime::parse_from_rfc3339("2030-11-28T08:35:49Z").unwrap();
    assert_eq!(failure["error"]["resetsAt"], reset.timestamp_millis());
    assert_eq!(failure["error"]["automaticRecovery"], false);
}

#[tokio::test]
#[ignore = "requires an ACP-capable native Antigravity binary"]
async fn native_acp_reports_a_missing_saved_conversation_without_sending_input() {
    let root = TempDir::new().unwrap();
    let (url, requests, server) = gemini_server(root.path()).await;
    let s = native_service(&root, Some(&url)).await;
    connect(&s, "gemini", KEY).await;
    let (model, slug) = native_model(&s).await;
    let mut input = plan(&root, &slug, "This message should not be sent.");
    input["model"] = model.into();
    input["sessionId"] = uuid::Uuid::new_v4().to_string().into();

    let (result, events) = run(&s, input).await;
    server.abort();
    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some(antigravity::SESSION_UNAVAILABLE_CODE)
    );
    assert!(requests.lock().unwrap().is_empty());
    assert!(!delivered(&events, "initial"));
}

#[tokio::test]
#[ignore = "requires an ACP-capable native Antigravity binary"]
async fn native_acp_resumes_stopped_work_without_resending_the_original_input() {
    let root = TempDir::new().unwrap();
    let (url, requests, server) = gemini_server(root.path()).await;
    let s = native_service(&root, Some(&url)).await;
    connect(&s, "gemini", KEY).await;
    let (model, slug) = native_model(&s).await;
    let mut input = plan(
        &root,
        &slug,
        "ACP-STOP-RESUME-ORIGINAL Run the fixture command.",
    );
    input["model"] = model.into();

    let cancel = CancellationToken::new();
    let (result, events) = run_cancellable(&s, input.clone(), cancel.clone(), 256, |event| {
        if event["type"] == "item.completed" && event["item"]["type"] == "command_execution" {
            cancel.cancel();
        }
    })
    .await;
    assert!(cancel.is_cancelled());
    assert!(result.unwrap_err().message.contains("execution stopped"));
    let conversation = thread(&events);
    let count = requests.lock().unwrap().len();

    input["sessionId"] = conversation.clone().into();
    input["execution"]["recovery"] = true.into();
    let receipt_path = root.path().join("result.antigravity-receipt.json");
    let saved = std::fs::read(&receipt_path).unwrap();
    for prepared in [false, true] {
        let mut stale: Value = serde_json::from_slice(&saved).unwrap();
        stale.as_object_mut().unwrap().remove("lastSubmissionAcp");
        stale["acp"] = prepared.into();
        if prepared {
            stale["preparedSession"] = conversation.clone().into();
            stale["submissions"] = json!([]);
        }
        std::fs::write(&receipt_path, stale.to_string()).unwrap();

        let (result, events) = run(&s, input.clone()).await;

        assert_eq!(
            result.unwrap_err().code.as_deref(),
            Some("antigravity_resume_required")
        );
        assert!(
            !events
                .iter()
                .any(|e| e["error"]["requiresFreshInput"] == true)
        );
        assert_eq!(requests.lock().unwrap().len(), count);
    }
    for fallback in [false, true] {
        let mut recovery = input.clone();
        if fallback {
            recovery["antigravitySettings"]["enableTerminalSandbox"] = false.into();
        }
        std::fs::remove_file(&receipt_path).unwrap();
        for contents in [None, Some(b"unreadable receipt".as_slice())] {
            if let Some(contents) = contents {
                std::fs::write(&receipt_path, contents).unwrap();
            }
            let (result, events) = run(&s, recovery.clone()).await;
            assert_eq!(
                result.unwrap_err().code.as_deref(),
                Some("antigravity_acp_unconfirmed")
            );
            assert!(
                events
                    .iter()
                    .any(|e| e["error"]["requiresFreshInput"] == true)
            );
            assert_eq!(requests.lock().unwrap().len(), count);
        }
    }

    std::fs::write(&receipt_path, saved).unwrap();
    input["antigravityManualResume"] = true.into();
    let (result, events) = run(&s, input).await;
    server.abort();
    result.unwrap();
    assert_eq!(thread(&events), conversation);
    assert!(requests.lock().unwrap()[count..].iter().any(|request| {
        let contents = request["contents"].to_string();
        contents.contains("Continue from the saved Antigravity conversation.")
            && contents.contains("stop-fixture")
            && contents.matches("ACP-STOP-RESUME-ORIGINAL").count() == 1
    }));
}

#[tokio::test]
#[ignore = "requires an ACP-capable native Antigravity binary"]
async fn native_acp_interrupted_headless_continuation_keeps_its_transport() {
    let root = TempDir::new().unwrap();
    let (url, requests, server) = gemini_server(root.path()).await;
    let s = native_service(&root, Some(&url)).await;
    connect(&s, "gemini", KEY).await;
    let (model, slug) = native_model(&s).await;
    let original = "ACP-STOP-RESUME-ORIGINAL Run the fixture command.";
    let mut input = plan(&root, &slug, original);
    input["model"] = model.into();
    let cancel = CancellationToken::new();
    let (result, events) = run_cancellable(&s, input.clone(), cancel.clone(), 256, |event| {
        if event["type"] == "item.completed" && event["item"]["type"] == "command_execution" {
            cancel.cancel();
        }
    })
    .await;
    assert!(result.unwrap_err().message.contains("execution stopped"));
    let conversation = thread(&events);
    assert!(delivered(&events, "initial"));

    input["sessionId"] = conversation.clone().into();
    input["execution"]["recovery"] = true.into();
    input["antigravityManualResume"] = true.into();
    let mut fallback = input.clone();
    fallback["antigravitySettings"]["enableTerminalSandbox"] = false.into();
    let cancel = CancellationToken::new();
    let (result, _) = run_cancellable(&s, fallback, cancel.clone(), 256, |event| {
        if event["type"] == "turn.started" {
            cancel.cancel();
        }
    })
    .await;
    assert!(result.unwrap_err().message.contains("execution stopped"));

    let receipt_path = root.path().join("result.antigravity-receipt.json");
    let receipt: Value = serde_json::from_slice(&std::fs::read(&receipt_path).unwrap()).unwrap();
    assert_eq!(receipt["acp"], true);
    assert_eq!(receipt["lastSubmissionAcp"], false);

    let count = requests.lock().unwrap().len();
    let mut recovery = input.clone();
    recovery["antigravityManualResume"] = false.into();
    let (result, _) = run(&s, recovery).await;
    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("antigravity_resume_required")
    );
    assert_eq!(requests.lock().unwrap().len(), count);

    let (result, events) = run(&s, input).await;
    server.abort();
    result.unwrap();
    assert_eq!(thread(&events), conversation);
    let receipt: Value = serde_json::from_slice(&std::fs::read(receipt_path).unwrap()).unwrap();
    assert_eq!(receipt["lastSubmissionAcp"], false);
    assert!(requests.lock().unwrap()[count..].iter().any(|request| {
        let contents = request["contents"].to_string();
        contents.contains("Continue from the saved Antigravity conversation.")
            && contents.matches(original).count() == 1
    }));
}

#[tokio::test]
#[ignore = "requires an ACP-capable native Antigravity binary"]
async fn native_acp_recovery_sends_prepared_input_with_attachments() {
    for fallback in [false, true] {
        let root = TempDir::new().unwrap();
        let (url, requests, server) = gemini_server(root.path()).await;
        let s = native_service(&root, Some(&url)).await;
        connect(&s, "gemini", KEY).await;
        let (model, slug) = native_model(&s).await;
        let original = "ACP-PREPARED-PROMPT Read the attached notes.";
        let mut input = plan(&root, &slug, original);
        input["model"] = model.into();
        input["execution"]["attachments"] = json!([{
            "id": uuid::Uuid::new_v4(),
            "kind": "file",
            "name": "prepared-notes.md",
        }]);

        let cancel = CancellationToken::new();
        let (result, events) = run_cancellable(&s, input.clone(), cancel.clone(), 1, |event| {
            if event["type"] == "thread.started" {
                cancel.cancel();
            }
        })
        .await;
        assert!(result.unwrap_err().message.contains("execution stopped"));
        let conversation = thread(&events);
        assert!(requests.lock().unwrap().is_empty());
        let receipt: Value = serde_json::from_slice(
            &std::fs::read(root.path().join("result.antigravity-receipt.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(receipt["preparedSession"], conversation);
        assert_eq!(receipt["submissions"], json!([]));

        input["sessionId"] = conversation.into();
        input["execution"]["recovery"] = true.into();
        if fallback {
            input["antigravitySettings"]["enableTerminalSandbox"] = false.into();
        }
        let (result, events) = run(&s, input.clone()).await;
        assert_eq!(
            result.unwrap_err().code.as_deref(),
            Some("antigravity_resume_required")
        );
        assert!(
            !events
                .iter()
                .any(|e| e["error"]["requiresFreshInput"] == true)
        );
        assert!(requests.lock().unwrap().is_empty());

        input["antigravityManualResume"] = true.into();
        let (result, _) = run(&s, input).await;
        server.abort();
        result.unwrap();
        assert!(requests.lock().unwrap().iter().any(|request| {
            let contents = request["contents"].to_string();
            contents.contains(original) && contents.contains("prepared-notes.md")
        }));
        let receipt: Value = serde_json::from_slice(
            &std::fs::read(root.path().join("result.antigravity-receipt.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(receipt["acp"], !fallback);
    }
}

/// Optional native qualification of plan-turn isolation: the real release resumes a
/// conversation in a fresh home whose `conversations` directory links to the run's,
/// and records the plan turn's steps there for the next turn.
#[tokio::test]
#[ignore = "requires a native Antigravity binary"]
async fn native_plan_turns_resume_the_conversation_in_a_fresh_home() {
    let root = TempDir::new().unwrap();
    let (url, requests, server) = gemini_server(root.path()).await;
    let s = native_service(&root, Some(&url)).await;
    connect(&s, "gemini", KEY).await;
    let (model, slug) = native_model(&s).await;
    let mut input = plan(&root, &slug, "FIRST-TURN Reply without tools.");
    input["model"] = model.into();
    let (result, events) = run(&s, input.clone()).await;
    result.unwrap();
    let conversation = thread(&events);

    let mut planning = next_message(&root, &input, "plan", "PLAN-RESUME Propose a plan.");
    planning["sessionId"] = conversation.clone().into();
    planning["planning"] = true.into();
    planning["sandbox"] = "read-only".into();
    let (result, events) = run(&s, planning).await;
    result.unwrap();
    assert_eq!(thread(&events), conversation);

    let mut follow_up = next_message(&root, &input, "after", "AFTER-PLAN Continue.");
    follow_up["sessionId"] = conversation.clone().into();
    let (result, _) = run(&s, follow_up).await;
    server.abort();
    result.unwrap();
    let requests = requests.lock().unwrap();
    let carried = |marker: &str, earlier: &[&str]| {
        requests.iter().any(|request| {
            let contents = request["contents"].to_string();
            contents.contains(marker) && earlier.iter().all(|e| contents.contains(e))
        })
    };
    assert!(
        carried("PLAN-RESUME", &["FIRST-TURN"]),
        "the plan turn lost the history"
    );
    assert!(
        carried("AFTER-PLAN", &["FIRST-TURN", "PLAN-RESUME"]),
        "the plan turn's steps did not return"
    );
}

/// Optional native boundary check: in a plan turn the real release asks Cairn's hook
/// before `run_command` and `write_file`, and neither runs.
#[tokio::test]
#[ignore = "requires a native Antigravity binary"]
async fn native_plan_turns_deny_commands_and_writes() {
    let root = TempDir::new().unwrap();
    let (url, requests, server) = gemini_server(root.path()).await;
    let s = native_service(&root, Some(&url)).await;
    connect(&s, "gemini", KEY).await;
    let (model, slug) = native_model(&s).await;
    let mut input = plan(&root, &slug, "PLAN-TOOLS Plan the workspace changes.");
    input["model"] = model.into();
    input["planning"] = true.into();
    input["sandbox"] = "read-only".into();
    let (result, events) = run(&s, input).await;
    server.abort();
    result.unwrap();
    assert!(!root.path().join("native-marker.txt").exists());
    // The release reports each refusal with the reason Cairn's hook gave.
    let requests = requests.lock().unwrap();
    let refused = |tool: &str| {
        requests.iter().any(|request| {
            request["contents"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|content| {
                    content["parts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|part| {
                            let response = &part["functionResponse"];
                            response["name"] == tool
                                && response["response"].to_string().contains(PLAN_REFUSAL)
                        })
                })
        })
    };
    assert!(refused("run_command"), "{requests:?}");
    assert!(refused("write_file"), "{requests:?}");
    let commands = completed(&events, "command_execution");
    assert_eq!(commands.len(), 1, "{events:?}");
    assert_eq!(commands[0]["status"], "failed");
    assert!(text(commands[0], "aggregated_output").contains(PLAN_REFUSAL));
    assert!(
        completed(&events, "mcp_tool_call")
            .iter()
            .any(|t| t["tool"] == "write_file" && t["status"] == "failed")
    );
    assert_eq!(events.last().unwrap()["type"], "turn.completed");
}

/// Optional native boundary check: from 1.6.2 an agent's own `deny` rules run through
/// ACP, and the release applies them to an ordinary turn that Cairn's hook allows.
#[tokio::test]
#[ignore = "requires an ACP-capable native Antigravity binary"]
async fn native_acp_applies_configured_deny_rules() {
    let root = TempDir::new().unwrap();
    let (url, requests, server) = gemini_server(root.path()).await;
    let s = native_service(&root, Some(&url)).await;
    // Record how Cairn launches the release.
    let launcher = PathBuf::from(&s.config.antigravity_bin);
    let inner = launcher.with_file_name("agy-launcher-inner.sh");
    std::fs::rename(&launcher, &inner).unwrap();
    let launches = root.path().join("agy-launches.txt");
    std::fs::write(
        &launcher,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"${{1-}}\" >> '{}'\nexec '{}' \"$@\"\n",
            launches.display(),
            inner.display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&launcher, std::fs::Permissions::from_mode(0o755)).unwrap();
    connect(&s, "gemini", KEY).await;
    let (model, slug) = native_model(&s).await;
    let mut input = plan(&root, &slug, "PLAN-TOOLS Change the workspace.");
    input["model"] = model.into();
    input["antigravitySettings"]["permissions"]["deny"] = json!(["command(*)", "write_file(*)"]);

    let (result, events) = run(&s, input).await;

    server.abort();
    result.unwrap();
    let launches = std::fs::read_to_string(&launches).unwrap();
    assert!(launches.lines().any(|line| line == "acp"), "{launches}");
    assert!(!root.path().join("native-marker.txt").exists());
    let commands = completed(&events, "command_execution");
    assert_eq!(commands.len(), 1, "{events:?}");
    assert_eq!(commands[0]["status"], "failed");
    // The release refused both tools itself: Cairn's hook allows them in this turn.
    let requests = requests.lock().unwrap();
    let hook_refused = requests
        .iter()
        .any(|request| request["contents"].to_string().contains(PLAN_REFUSAL));
    assert!(!hook_refused, "{requests:?}");
    assert_eq!(events.last().unwrap()["type"], "turn.completed");
}

/// Optional native check: the real release's `invoke_subagent` call becomes a subagent
/// that settles with the turn it ran in.
#[tokio::test]
#[ignore = "requires an ACP-capable native Antigravity binary"]
async fn native_acp_subagent_launches_become_subagents() {
    let root = TempDir::new().unwrap();
    let (url, _requests, server) = gemini_server(root.path()).await;
    let s = native_service(&root, Some(&url)).await;
    connect(&s, "gemini", KEY).await;
    let (model, slug) = native_model(&s).await;
    let mut input = plan(&root, &slug, "NATIVE-SUBAGENT Ask a reviewer.");
    input["model"] = model.into();

    let (result, events) = run(&s, input).await;

    server.abort();
    result.unwrap();
    let subagents = completed(&events, "subagent");
    assert!(
        subagents
            .iter()
            .any(|item| item["name"] == "Reviewer"
                && item["prompt"] == "Reply with the word reviewed."),
        "{events:?}"
    );
    assert!(
        subagents
            .iter()
            .any(|item| item["status"] == "completed" || item["status"] == "failed"),
        "{events:?}"
    );
    assert!(
        !completed(&events, "mcp_tool_call")
            .iter()
            .any(|item| item["tool"] == "invoke_subagent"),
        "{events:?}"
    );
    assert_eq!(events.last().unwrap()["type"], "turn.completed");
}

/// The real release sends Cairn's hook the tool call it can read: an ordinary turn
/// refuses Antigravity's own question tool, which only a parsed name can match.
#[tokio::test]
#[ignore = "requires a native Antigravity binary"]
async fn native_ordinary_turns_refuse_the_native_question_tool() {
    let root = TempDir::new().unwrap();
    let (url, requests, server) = gemini_server(root.path()).await;
    let s = native_service(&root, Some(&url)).await;
    connect(&s, "gemini", KEY).await;
    let (model, slug) = native_model(&s).await;
    let mut input = plan(&root, &slug, "ASK-NATIVE Ask me a question.");
    input["model"] = model.into();
    let (result, _) = run(&s, input).await;
    server.abort();
    result.unwrap();
    let requests = requests.lock().unwrap();
    let refused = requests.iter().any(|request| {
        request["contents"]
            .as_array()
            .into_iter()
            .flatten()
            .flat_map(|content| content["parts"].as_array().into_iter().flatten())
            .any(|part| {
                let response = &part["functionResponse"];
                response["name"] == "ask_question"
                    && response["response"]
                        .to_string()
                        .contains(NATIVE_QUESTION_REFUSAL)
            })
    });
    assert!(refused, "{requests:?}");
}

#[tokio::test]
async fn acp_subagent_launches_become_subagents_that_settle_with_their_turn() {
    for (version, settles) in [("1.6.2", true), ("1.5.21", false)] {
        let root = TempDir::new().unwrap();
        let wrapper = root.path().join("agy-version.sh");
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\nCAIRN_AGY_FIXTURE_VERSION={version} exec '{}' \"$@\"\n",
                common::fixture("antigravity-acp.mjs")
            ),
        )
        .unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        let s = service_with(&root, &wrapper.to_string_lossy()).await;
        connect(&s, "gemini", KEY).await;
        let input = plan(&root, "gemini-4-neon-high", "fixture:acp-subagent");

        let (result, events) = run(&s, input).await;

        result.unwrap();
        let subagents = completed(&events, "subagent");
        assert_eq!(
            subagents.len(),
            3 + usize::from(settles),
            "{version}: {events:?}"
        );

        // A launch that returned stays in progress while its child works.
        let reviewer = subagents[0];
        assert_eq!(reviewer["name"], "Reviewer");
        assert_eq!(reviewer["prompt"], "Review the diff.");
        assert_eq!(reviewer["status"], "in_progress");

        let tester = subagents[1];
        assert_eq!(tester["name"], "Tester");
        assert_eq!(tester["status"], "failed");
        assert_eq!(tester["result"], "Model unavailable.");

        // Swarm workers can outlive the prompt, so their launch never settles with it.
        let worker = subagents[2];
        assert_eq!(worker["name"], "@fixer");
        assert_eq!(worker["prompt"], "Fix lint.");
        assert_eq!(worker["status"], "in_progress");
        assert!(completed(&events, "mcp_tool_call").is_empty(), "{events:?}");
        if !settles {
            // An earlier release can end its prompt while children work: the turn's
            // end shows them stopped instead of finished.
            continue;
        }

        // The successful native turn settles the child it waited for.
        assert_eq!(subagents[3]["id"], reviewer["id"]);
        assert_eq!(subagents[3]["status"], "completed");
        let settled = events
            .iter()
            .position(|e| e["type"] == "item.completed" && e["item"] == *subagents[3])
            .unwrap();
        let turn_done = events
            .iter()
            .position(|e| e["type"] == "turn.completed")
            .unwrap();
        assert!(settled < turn_done);
    }
}

#[tokio::test]
async fn acp_completes_agent_messages_across_interleaved_tool_calls() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(&root, "gemini-4-neon-high", "fixture:acp-interleaved-tools");

    let (result, events) = run(&s, input.clone()).await;

    result.unwrap();
    let answers = completed(&events, "agent_message");
    assert_eq!(answers.len(), 2, "{events:?}");
    assert_eq!(answers[0]["text"], "Running the tests.");
    assert_eq!(answers[1]["text"], "All checks passed. Ready to merge.");
    assert_ne!(answers[0]["id"], answers[1]["id"]);

    let first_done = events
        .iter()
        .position(|e| e["type"] == "item.completed" && e["item"]["id"] == answers[0]["id"])
        .unwrap();
    let tool_start = events
        .iter()
        .position(|e| e["type"] == "item.started" && e["item"]["type"] == "command_execution")
        .unwrap();
    let second_start = events
        .iter()
        .position(|e| e["type"] == "item.started" && e["item"]["id"] == answers[1]["id"])
        .unwrap();
    assert!(
        first_done < tool_start && tool_start < second_start,
        "first_done={first_done} tool_start={tool_start} second_start={second_start}"
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        "All checks passed. Ready to merge."
    );

    // Receipt replay preserves the latest completed message ID and text.
    let (result, replayed) = run(&s, input).await;
    result.unwrap();
    let replayed_answers = completed(&replayed, "agent_message");
    assert_eq!(replayed_answers.len(), 1, "{replayed:?}");
    assert_eq!(replayed_answers[0]["id"], answers[1]["id"]);
    assert_eq!(
        replayed_answers[0]["text"],
        "All checks passed. Ready to merge."
    );
}

#[tokio::test]
async fn acp_preserves_last_answer_when_turn_ends_after_a_tool_call() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:acp-text-before-final-tool",
    );

    let (result, events) = run(&s, input.clone()).await;

    result.unwrap();
    let answers = completed(&events, "agent_message");
    assert_eq!(answers.len(), 1, "{events:?}");
    assert_eq!(answers[0]["text"], "Waiting for the background job.");
    let first_done = events
        .iter()
        .position(|e| e["type"] == "item.completed" && e["item"]["id"] == answers[0]["id"])
        .unwrap();
    let tool_start = events
        .iter()
        .position(|e| e["type"] == "item.started" && e["item"]["type"] == "command_execution")
        .unwrap();
    assert!(first_done < tool_start);
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        "Waiting for the background job."
    );

    let (result, replayed) = run(&s, input).await;
    result.unwrap();
    let replayed_answers = completed(&replayed, "agent_message");
    assert_eq!(replayed_answers.len(), 1, "{replayed:?}");
    assert_eq!(replayed_answers[0]["id"], answers[0]["id"]);
    assert_eq!(
        replayed_answers[0]["text"],
        "Waiting for the background job."
    );
}

#[tokio::test]
async fn acp_cancel_drain_completes_answer_segments_split_by_a_late_tool() {
    let root = memory_dir();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:acp-interleaved-cancel",
    );
    let cancel = CancellationToken::new();
    let cancel_trigger = cancel.clone();
    let ready = root.path().join("acp-interleaved-cancel-ready");
    let trigger = tokio::spawn(async move {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !ready.exists() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        cancel_trigger.cancel();
    });

    let (result, events) = run_cancellable(&s, input, cancel, 256, |_| {}).await;
    trigger.await.unwrap();

    assert!(result.is_err());
    let answers = completed(&events, "agent_message");
    assert_eq!(answers.len(), 2, "{events:?}");
    assert_eq!(answers[0]["text"], "First part continued");
    assert_eq!(answers[1]["text"], "Second part");
    assert_ne!(answers[0]["id"], answers[1]["id"]);
}

#[tokio::test]
async fn acp_ignores_whitespace_only_trailing_text_after_final_tool_for_receipt() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:acp-text-before-final-tool fixture:acp-trailing-whitespace",
    );

    let (result, events) = run(&s, input.clone()).await;

    result.unwrap();
    let answers = completed(&events, "agent_message");
    assert_eq!(answers.len(), 1, "{events:?}");
    assert_eq!(answers[0]["text"], "Waiting for the background job.");
    assert_eq!(
        events
            .iter()
            .filter(|e| e["type"] == "item.started" && e["item"]["type"] == "agent_message")
            .count(),
        1,
        "{events:?}"
    );
    assert_eq!(
        std::fs::read_to_string(root.path().join("result.md")).unwrap(),
        "Waiting for the background job."
    );

    let (result, replayed) = run(&s, input).await;
    result.unwrap();
    let replayed_answers = completed(&replayed, "agent_message");
    assert_eq!(replayed_answers.len(), 1, "{replayed:?}");
    assert_eq!(replayed_answers[0]["id"], answers[0]["id"]);
    assert_eq!(
        replayed_answers[0]["text"],
        "Waiting for the background job."
    );
}

#[tokio::test]
async fn acp_preserves_buffered_partial_answer_when_new_tool_exceeds_state_budget() {
    let root = TempDir::new().unwrap();
    let s = service_with(&root, &common::fixture("antigravity-acp.mjs")).await;
    connect(&s, "gemini", KEY).await;
    let input = plan(
        &root,
        "gemini-4-neon-high",
        "fixture:acp-oversized-tool-after-text",
    );

    let (result, events) = run(&s, input).await;

    assert_eq!(
        result.unwrap_err().code.as_deref(),
        Some("antigravity_acp_unconfirmed")
    );
    let failure = events
        .iter()
        .position(|event| event["type"] == "turn.failed")
        .unwrap();
    assert_eq!(
        events[..failure]
            .iter()
            .filter(|e| e["type"] == "item.started" && e["item"]["type"] == "command_execution")
            .count(),
        2,
        "{events:?}"
    );
    let answers = completed(&events[..failure], "agent_message");
    assert_eq!(answers.len(), 1, "{events:?}");
    assert_eq!(answers[0]["text"], "Partial before oversized tool.");
    assert!(!events.iter().any(|event| event["type"] == "turn.completed"));
}
