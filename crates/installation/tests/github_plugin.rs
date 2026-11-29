//! GitHub is the bundled GitHub package: Luau over generic plugin APIs. The owner signs
//! in through the host's device flow, granted agents' runs receive the account's
//! credentials, projects are imported through its project source, and data saved
//! before the package exists moves into instances. GitHub is simulated locally.
#[allow(unused_imports)]
use common::{PluginServiceFixture as _, PluginStoreFixture as _};

use common::AgentFixture;
use common::ChatRunFixture;

mod common;

use cairn_installation::{
    config::MAIN_AGENT_ID,
    execution,
    plugins::{connections, device_flow, registry, run_credentials},
    project_workspaces, run_output,
    service::Service,
    validation::text,
};
use common::github::{self, Github};
use serde_json::{Value, json};
use std::{io::Write, os::unix::fs::PermissionsExt, path::Path, sync::Arc, time::Duration};
use tempfile::TempDir;

struct Fixture {
    root: TempDir,
    s: Arc<Service>,
    github: Github,
}

async fn fixture() -> Fixture {
    let root = TempDir::new().unwrap();
    common::managed_codex_home(&root.path().join("home"));
    let github = Github::start(root.path()).await;
    let s = Service::new(cairn_installation::config::Config {
        runner_url: "http://runner:4311".into(),
        ..common::config(root.path())
    })
    .await
    .unwrap();
    github.attach(&s);
    common::relay_fixture::claimed(&s).await.unwrap();
    Fixture { root, s, github }
}

fn restricted(name: &str) -> Value {
    json!({ "name": name, "access": { "projects": [], "skills": [], "mcps": [] } })
}

async fn run(s: &Service, agent: &str) -> Value {
    let (_chat, run) = s.chat_run_fixture(agent, None, "Hello").await.unwrap();
    run
}

fn run_directory(s: &Service, run: &Value) -> std::path::PathBuf {
    s.config.data_dir.join("runs").join(text(run, "id"))
}

#[tokio::test]
async fn the_owner_signs_in_through_the_host_and_the_token_never_leaves_it() {
    let f = fixture().await;
    let started = device_flow::start(&f.s, "github").await.unwrap();
    assert_eq!(started["state"], "pending");
    assert_eq!(started["userCode"], "WDJB-MJHT");
    assert_eq!(
        started["verificationUri"],
        "https://github.com/login/device"
    );
    let flow = text(&started, "id").to_owned();
    let request = f
        .github
        .calls()
        .into_iter()
        .find(|call| call["path"] == "login/device/code")
        .unwrap();
    let body = text(&request, "body");
    assert!(body.contains("client_id=") && body.contains("scope=repo+workflow+read%3Aorg"));

    // Saving before the owner approves is refused.
    let early = common::save_plugin(
        &f.s,
        "github",
        &json!({ "name": "GitHub", "enabled": true, "credentialFlow": flow }),
        None,
    )
    .await;
    assert_eq!(early.unwrap_err().status, 400);

    f.github.state(&json!({ "device": "approved" }));
    let completed = common::eventually(
        Duration::from_secs(10),
        Duration::from_millis(50),
        || async {
            let status = device_flow::status(&f.s, "github", &flow).unwrap();
            (status["state"] == "completed").then_some(status)
        },
    )
    .await;
    assert!(!completed.to_string().contains(github::USER_TOKEN));

    // The package's form checks the account with the signed-in token, unsaved.
    let form = common::save_plugin(
        &f.s,
        "github",
        &json!({ "name": "GitHub", "enabled": true, "credentialFlow": flow, "agentIds": [MAIN_AGENT_ID] }),
        None,
    )
    .await
    .unwrap();
    assert!(!form.to_string().contains(github::USER_TOKEN));
    assert_eq!(form["settings"]["login"], "octo");
    assert_eq!(form["settings"]["gitName"], "Octo Cat");
    assert_eq!(
        form["settings"]["gitEmail"],
        "583231+octo@users.noreply.github.com"
    );
    let account = f
        .github
        .calls()
        .into_iter()
        .rfind(|call| call["path"] == "user")
        .unwrap();
    assert_eq!(account["token"], github::USER_TOKEN);
    assert_eq!(account["userAgent"], "Cairn");
    // The sign-in is consumed by the save.
    assert_eq!(
        device_flow::status(&f.s, "github", &flow)
            .unwrap_err()
            .status,
        404
    );

    // A declined sign-in fails with a message and keeps nothing.
    let declined = device_flow::start(&f.s, "github").await.unwrap();
    let declined = text(&declined, "id").to_owned();
    f.github.state(&json!({ "device": "denied" }));
    let failed = common::eventually(
        Duration::from_secs(10),
        Duration::from_millis(50),
        || async {
            let status = device_flow::status(&f.s, "github", &declined).unwrap();
            (status["state"] == "failed").then_some(status)
        },
    )
    .await;
    assert_eq!(failed["message"], "The sign-in was declined.");
    assert!(device_flow::start(&f.s, "onepassword").await.is_err());
}

#[tokio::test]
async fn granted_runs_receive_the_account_and_lose_it_with_the_grant() {
    let f = fixture().await;
    let agent =
        f.s.agent_fixture(restricted("Builder"), None)
            .await
            .unwrap();
    let agent_id = text(&agent, "id").to_owned();
    let other =
        f.s.agent_fixture(restricted("Bystander"), None)
            .await
            .unwrap();
    let instance = github::instance(
        &f.s,
        "GitHub",
        "gho_fixture_run_token_1234567890",
        &[&agent_id],
    )
    .await;

    let granted = run(&f.s, &agent_id).await;
    let credentials = run_credentials::for_run(&f.s, &agent_id, &[])
        .await
        .unwrap();
    execution::prepare(&granted, &f.s.config, &credentials, None, None)
        .await
        .unwrap();
    let directory = run_directory(&f.s, &granted);
    let home = directory.join("home");
    let hosts = std::fs::read_to_string(home.join(".config/gh/hosts.yml")).unwrap();
    assert!(hosts.contains("oauth_token: gho_fixture_run_token_1234567890"));
    let store = std::fs::read_to_string(home.join(".config/cairn/git-credentials")).unwrap();
    assert_eq!(
        store,
        "https://x-access-token:gho_fixture_run_token_1234567890@github.com\n"
    );
    assert!(
        credentials
            .secrets
            .contains(&"gho_fixture_run_token_1234567890".to_owned())
    );
    let main = std::fs::read_to_string(home.join(".gitconfig")).unwrap();
    assert!(main.contains("path = .config/cairn/gitconfig"));
    let gitconfig = std::fs::read_to_string(home.join(".config/cairn/gitconfig")).unwrap();
    assert!(gitconfig.contains("[credential \"https://github.com\"]"));
    assert!(gitconfig.contains("helper = store --file ~/.config/cairn/git-credentials"));
    assert!(gitconfig.contains("name = Octo Cat"));
    let mode = std::fs::metadata(home.join(".config/gh/hosts.yml"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o077, 0, "credential files are private");
    // Git itself answers with the account's token from the run's home.
    let mut fill = std::process::Command::new("git")
        .args(["credential", "fill"])
        .env_clear()
        .env("HOME", &home)
        .env("PATH", std::env::var("PATH").unwrap())
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    fill.stdin
        .take()
        .unwrap()
        .write_all(b"protocol=https\nhost=github.com\npath=fixture/repo.git\n\n")
        .unwrap();
    let answer = String::from_utf8(fill.wait_with_output().unwrap().stdout).unwrap();
    assert!(answer.contains("username=x-access-token"), "{answer}");
    assert!(
        answer.contains("password=gho_fixture_run_token_1234567890"),
        "{answer}"
    );

    // An agent without a grant gets nothing.
    let ungranted = run(&f.s, text(&other, "id")).await;
    let none = run_credentials::for_run(&f.s, text(&other, "id"), &[])
        .await
        .unwrap();
    execution::prepare(&ungranted, &f.s.config, &none, None, None)
        .await
        .unwrap();
    let other_home = run_directory(&f.s, &ungranted).join("home");
    assert!(!other_home.join(".config/gh/hosts.yml").exists());
    assert_eq!(
        std::fs::read_to_string(other_home.join(".config/cairn/git-credentials")).unwrap(),
        ""
    );

    // Withdrawing the grant empties the files when the run resumes.
    common::enable_plugin(&f.s, "github", &instance, &json!({ "enabled": false }))
        .await
        .unwrap();
    let withdrawn = run_credentials::for_run(&f.s, &agent_id, &[])
        .await
        .unwrap();
    assert!(withdrawn.files.is_empty() && withdrawn.git.is_empty());
    let prepared = execution::prepare(&granted, &f.s.config, &withdrawn, None, None)
        .await
        .unwrap();
    execution::restore(&granted, prepared, &f.s.config, &withdrawn)
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(home.join(".config/gh/hosts.yml")).unwrap(),
        ""
    );
    // The resumed run's Git loses the helper and the account's identity with it.
    let gitconfig = std::fs::read_to_string(home.join(".config/cairn/gitconfig")).unwrap();
    assert!(!gitconfig.contains("helper"), "{gitconfig}");
    assert!(!gitconfig.contains("Octo Cat"), "{gitconfig}");
    assert_eq!(
        execution::credential_files(&directory).await,
        [".config/gh/hosts.yml"]
    );
    execution::clear_run_credentials(&directory).await;
    assert!(!home.join(".config/gh/hosts.yml").exists());
    assert!(!home.join(".config/cairn/git-credentials").exists());
}

#[tokio::test]
async fn each_agent_runs_with_one_account_and_tokens_are_masked() {
    let f = fixture().await;
    let agent =
        f.s.agent_fixture(restricted("Builder"), None)
            .await
            .unwrap();
    let first = github::instance(&f.s, "First", "fixture-first", &[]).await;
    let second = github::instance(&f.s, "Second", "fixture-second", &[]).await;
    let mut edited = agent.clone();
    edited["plugins"] = json!([first, second]);
    f.s.agent_fixture(edited, Some(text(&agent, "id")))
        .await
        .unwrap();
    let agent_id = text(&agent, "id");
    let path = format!("/api/agents/{agent_id}/plugin-grants");
    let current = common::owner_api_route(&f.s, "GET", &path, json!({}))
        .await
        .unwrap();
    assert_eq!(current["runCredentialInstances"], json!([]));
    assert!(
        run_credentials::for_run(&f.s, agent_id, &[])
            .await
            .unwrap()
            .files
            .is_empty(),
        "a profile save must not choose a credential supplier"
    );
    common::owner_api_route(
        &f.s,
        "PUT",
        &path,
        json!({
            "agentId": agent_id,
            "revision": current["revision"],
            // Deliberately change the profile projection order while choosing the first
            // account's credentials: supplier choice must not depend on grant order.
            "grants": [
                {
                    "instanceId": second,
                    "access": { "type": "full" },
                },
                {
                    "instanceId": first,
                    "access": { "type": "full" },
                },
            ],
            "runCredentialInstances": [first],
        }),
    )
    .await
    .unwrap();
    let credentials = run_credentials::for_run(&f.s, text(&agent, "id"), &[])
        .await
        .unwrap();
    assert!(
        credentials
            .files
            .iter()
            .any(|(_, content)| content.contains("fixture-first"))
    );
    assert!(
        !credentials
            .files
            .iter()
            .any(|(_, content)| content.contains("fixture-second"))
    );
    // Existing instance editors must use a revision-guarded profile command.
    // Compare with the accepted explicit replacement, not the earlier profile's order.
    let before_refused = f.s.agent_snapshot(agent_id).await.unwrap();
    let grants_before_refused = common::owner_api_route(&f.s, "GET", &path, json!({}))
        .await
        .unwrap();
    assert_eq!(before_refused["plugins"], json!([second, first]));
    assert_eq!(
        grants_before_refused["runCredentialInstances"],
        json!([first])
    );
    let refused = common::save_plugin(
        &f.s,
        "github",
        &json!({ "name": "Second", "enabled": true, "agentIds": [agent["id"]] }),
        Some(&second),
    )
    .await
    .unwrap_err();
    assert_eq!(refused.status, 400);
    assert!(refused.message.contains("current revision"));
    assert_eq!(f.s.agent_snapshot(agent_id).await.unwrap(), before_refused);
    assert_eq!(
        common::owner_api_route(&f.s, "GET", &path, json!({}))
            .await
            .unwrap(),
        grants_before_refused
    );

    // Long display names are cut on character boundaries.
    f.github
        .state(&json!({ "user": { "id": 7, "login": "long", "name": "é".repeat(150) } }));
    let long = github::instance(&f.s, "Long", "fixture-long", &[]).await;
    let saved = f.s.instance_fixture(&long).await.unwrap();
    assert_eq!(saved["settings"]["gitName"], "é".repeat(100));

    let package = registry::builtin("github").unwrap();
    run_output::set_plugin_secret_patterns(package.manifest.secret_regexes());
    let output = run_output::redact(
        "pushed with ghp_abcdefghijklmnopqrstuvwxyz and github_pat_11ABCDEFGHIJ0123456789_abc",
        &[],
    );
    assert_eq!(output, "pushed with [redacted] and [redacted]");
    run_output::set_plugin_secret_patterns(Vec::new());
}

#[tokio::test]
async fn granted_agents_see_github_conditions_and_others_do_not() {
    let f = fixture().await;
    let agent =
        f.s.agent_fixture(restricted("Watcher"), None)
            .await
            .unwrap();
    let agent_id = text(&agent, "id").to_owned();
    let instance = github::instance(&f.s, "GitHub", "fixture-token", &[&agent_id]).await;
    let run = run(&f.s, &agent_id).await;
    let run =
        f.s.store
            .change_run(
                text(&run, "id"),
                cairn_installation::runs::RunChanges {
                    status: Some(cairn_contracts::RunStatus::Running),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    let run = f.s.store.run(&run.id).await.unwrap();
    let config = f.s.mcps.run_configuration(&f.s, &run).await.unwrap();
    let bearer = text(&config["env"], "CAIRN_MCP_RUN_TOKEN").to_owned();
    let types = |listing: &Value| {
        listing["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "wait_for")
            .unwrap()["inputSchema"]["properties"]["conditions"]["items"]["oneOf"]
            .as_array()
            .unwrap()
            .iter()
            .map(|condition| condition["properties"]["type"]["const"].clone())
            .collect::<Vec<_>>()
    };
    let listing = project_workspaces::rpc(&f.s, &bearer, "tools/list", &json!({}))
        .await
        .unwrap();
    assert_eq!(
        types(&listing),
        [
            json!("delay"),
            json!("at"),
            json!("run_finished"),
            json!("job_finished"),
            json!("github_workflow"),
            json!("github_pr_checks")
        ]
    );
    connections::remove(&f.s, "github", &instance)
        .await
        .unwrap();
    let listing = project_workspaces::rpc(&f.s, &bearer, "tools/list", &json!({}))
        .await
        .unwrap();
    assert_eq!(
        types(&listing),
        [
            json!("delay"),
            json!("at"),
            json!("run_finished"),
            json!("job_finished")
        ]
    );
}

fn git(directory: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .args(args)
        .current_dir(directory)
        .env("GIT_AUTHOR_NAME", "Fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.test")
        .env("GIT_COMMITTER_NAME", "Fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.test")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().into()
}

#[tokio::test]
async fn repositories_are_listed_and_imported_with_the_instance() {
    let f = fixture().await;
    // github.com remotes resolve to a local bare repository for this test.
    let remotes = f.root.path().join("remotes");
    let bare = remotes.join("fixture/repo.git");
    std::fs::create_dir_all(&bare).unwrap();
    git(&bare, &["init", "--bare", "-b", "trunk"]);
    let work = f.root.path().join("work");
    git(
        f.root.path(),
        &["clone", bare.to_str().unwrap(), work.to_str().unwrap()],
    );
    std::fs::write(work.join("README.md"), "hello").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-m", "initial"]);
    git(&work, &["push", "origin", "HEAD:trunk"]);
    std::fs::write(
        f.s.config.home.join(".gitconfig"),
        format!(
            "[url \"file://{}/\"]\n\tinsteadOf = https://github.com/\n",
            remotes.display()
        ),
    )
    .unwrap();
    f.github.state(&json!({
        "repos": [
            { "full_name": "fixture/repo", "name": "repo", "description": "The fixture", "default_branch": "trunk", "private": true, "language": "Rust", "pushed_at": "2026-10-01T10:00:00Z" },
            { "full_name": "fixture/fork", "name": "fork", "fork": true, "archived": true },
            { "full_name": "../escape", "name": "escape" },
        ],
        "repositories": {
            "fixture/repo": { "full_name": "fixture/repo", "name": "repo", "description": "The fixture", "default_branch": "trunk" },
        },
    }));
    let instance = github::instance(&f.s, "GitHub", "fixture-token", &[]).await;
    let input = |query: &str| cairn_installation::http::Input {
        method: "GET".into(),
        path: "/api/plugins/github/projects".into(),
        query: serde_urlencoded::from_str(query).unwrap(),
        headers: axum::http::HeaderMap::default(),
        body: Value::Null,
        identity: Some(cairn_installation::auth::InstallationIdentity::trusted(
            cairn_installation::auth::InstallationRole::Owner,
            "fixture-owner",
        )),
    };
    let page = cairn_installation::api::dispatch(
        &f.s,
        &input(&format!("source=repositories&instance={instance}")),
    )
    .await
    .unwrap();
    let page = common::resource_result(&f.s, page).await.unwrap();
    let items = page["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["id"], "fixture/repo");
    assert_eq!(items[0]["projectName"], "repo");
    assert_eq!(items[0]["badges"], json!(["Private", "Rust"]));
    assert_eq!(items[1]["badges"], json!(["Public", "Fork", "Archived"]));
    assert_eq!(items[0]["imported"], false);
    assert!(page["nextPage"].is_null());

    let request = json!({ "pluginId": "github", "source": "repositories", "instance": instance, "id": "fixture/repo" });
    let project = common::owner_api_route(&f.s, "POST", "/api/projects/import", request.clone())
        .await
        .unwrap();
    assert_eq!(project["name"], "repo");
    assert_eq!(project["baseBranch"], "trunk");
    assert_eq!(project["source"]["pluginId"], "github");
    assert_eq!(project["source"]["instance"], instance);
    assert_eq!(project["source"]["id"], "fixture/repo");
    assert_eq!(
        std::fs::read_to_string(Path::new(text(&project, "path")).join("README.md")).unwrap(),
        "hello"
    );
    // Imports are idempotent and the listing marks the repository.
    assert_eq!(
        common::owner_api_route(&f.s, "POST", "/api/projects/import", request.clone())
            .await
            .unwrap()["id"],
        project["id"]
    );
    let page = cairn_installation::api::dispatch(
        &f.s,
        &input(&format!("source=repositories&instance={instance}")),
    )
    .await
    .unwrap();
    let page = common::resource_result(&f.s, page).await.unwrap();
    assert_eq!(page["items"][0]["imported"], true);
    let mut unknown = request.clone();
    unknown["source"] = "elsewhere".into();
    unknown["id"] = "fixture/other".into();
    assert_eq!(
        common::owner_api_route(&f.s, "POST", "/api/projects/import", unknown)
            .await
            .unwrap_err()
            .status,
        404
    );
}

/// The bundled package against the real GitHub: run with `CAIRN_LIVE_GITHUB=<file>`;
/// the user code is written to that file for someone to approve on github.com.
#[tokio::test]
#[ignore = "needs github.com and a person approving the sign-in"]
async fn live_device_sign_in_against_github() {
    let file = std::env::var("CAIRN_LIVE_GITHUB").unwrap();
    let root = TempDir::new().unwrap();
    common::managed_codex_home(&root.path().join("home"));
    let s = Service::new(common::config(root.path())).await.unwrap();
    s.plugins
        .use_worker(std::path::PathBuf::from(env!("CARGO_BIN_EXE_cairn")));
    let started = device_flow::start(&s, "github").await.unwrap();
    std::fs::write(&file, text(&started, "userCode")).unwrap();
    let flow = text(&started, "id").to_owned();
    let status = common::eventually(Duration::from_secs(300), Duration::from_secs(2), || async {
        let status = device_flow::status(&s, "github", &flow).unwrap();
        (status["state"] != "pending").then_some(status)
    })
    .await;
    assert_eq!(status["state"], "completed", "{status}");
    let saved = common::save_plugin(
        &s,
        "github",
        &json!({ "name": "GitHub", "enabled": true, "credentialFlow": flow }),
        None,
    )
    .await
    .unwrap();
    println!(
        "LIVE_GITHUB {}",
        json!({ "login": saved["settings"]["login"], "gitEmail": saved["settings"]["gitEmail"] })
    );
    let test = common::plugin_test(&s, "github", text(&saved, "id"))
        .await
        .unwrap();
    println!("LIVE_GITHUB_TEST {test}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pending_project_import_excludes_only_its_own_installation() {
    let first = fixture().await;
    let other = fixture().await;
    let started = first.root.path().join("import-started");
    let released = first.root.path().join("import-released");
    let mut requests = Vec::new();
    for fixture in [&first, &other] {
        std::fs::write(
            fixture.s.config.home.join(".gitconfig"),
            format!(
                "[url \"file://{}/missing/\"]\n\tinsteadOf = https://github.com/\n",
                fixture.root.path().display()
            ),
        )
        .unwrap();
        fixture.github.state(&json!({"repositories":{"fixture/repo":{"full_name":"fixture/repo","name":"repo","default_branch":"main"}}}));
        let instance = github::instance(&fixture.s, "Source", "synthetic-project-token", &[]).await;
        requests.push(json!({"pluginId":"github","source":"repositories","instance":instance,"id":"fixture/repo"}));
    }
    first.github.state(&json!({"repositories":{"fixture/repo":{"full_name":"fixture/repo","name":"repo","default_branch":"main"}}, "gate":{"path":"repos/fixture/repo","started":started,"released":released}}));
    let service = first.s.clone();
    let body = requests[0].clone();
    let pending = tokio::spawn(async move {
        common::owner_api_route(&service, "POST", "/api/projects/import", body).await
    });
    tokio::time::timeout(Duration::from_secs(15), async {
        while !started.exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(
        common::owner_api_route(
            &first.s,
            "POST",
            "/api/projects/import",
            requests[0].clone()
        )
        .await
        .unwrap_err()
        .status,
        409
    );
    // The other installation reaches its own local Git fixture, rather than
    // inheriting the first installation's import conflict. No real remote is used.
    let independent = tokio::time::timeout(
        Duration::from_secs(15),
        common::owner_api_route(
            &other.s,
            "POST",
            "/api/projects/import",
            requests[1].clone(),
        ),
    )
    .await
    .unwrap();
    assert_eq!(independent.unwrap_err().status, 400);
    assert!(
        other
            .github
            .api_calls()
            .iter()
            .any(|call| call["path"] == "repos/fixture/repo")
    );
    std::fs::write(released, "release").unwrap();
    assert_eq!(pending.await.unwrap().unwrap_err().status, 400);
    assert!(first.s.store.projects().await.unwrap().is_empty());
    assert!(other.s.store.projects().await.unwrap().is_empty());
}

const EVENTS: &str = "repos/octo/app/events?per_page=30";
const RUNS: &str = "repos/octo/app/actions/runs?per_page=20";
const NOTIFICATIONS: &str = "notifications?all=true&per_page=50";

fn event(id: &str, kind: &str, mut payload: Value) -> Value {
    json!({
        "id": id, "type": kind, "actor": { "login": "ada" },
        "repo": { "name": "octo/app" }, "payload": payload.take(),
        "created_at": "2026-11-28T10:00:00Z",
    })
}

fn run_of(id: u64, conclusion: &str, mut pulls: Value) -> Value {
    json!({
        "id": id, "run_attempt": 1, "name": "CI", "conclusion": conclusion, "status": "completed",
        "head_branch": "feature", "head_sha": "a".repeat(40), "event": "pull_request",
        "actor": { "login": "ada" }, "pull_requests": pulls.take(),
        "html_url": format!("https://github.com/octo/app/actions/runs/{id}"),
        "updated_at": "2026-11-28T10:05:00Z",
    })
}

fn notification_of(id: &str, updated: &str) -> Value {
    json!({
        "id": id, "reason": "review_requested", "updated_at": updated,
        "repository": { "full_name": "octo/app" },
        "subject": { "title": "Add rules", "type": "PullRequest", "url": "https://api.github.com/repos/octo/app/pulls/12" },
    })
}

/// Forty repositories and a backlog of ninety events fit the host's limit of 99 calls per
/// handler: the worker starts, and the backlog is delivered over several ticks.
#[tokio::test]
async fn forty_repositories_and_a_large_backlog_keep_the_worker_running() {
    let f = fixture().await;
    let repositories = (1..=40).map(|n| format!("octo/r{n}")).collect::<Vec<_>>();
    let saved = common::save_plugin(
        &f.s,
        "github",
        &json!({
            "name": "Busy", "enabled": true, "token": "gho_watch",
            "settings": { "watchRepositories": repositories, "watchNotifications": true },
        }),
        None,
    )
    .await
    .unwrap();
    let connection: connections::Connection = serde_json::from_value(saved).unwrap();
    common::listen(&f.s.store, &connection.id, "pushed").await;
    let package = registry::active(&f.s, "github").await.unwrap();
    let worker = std::path::PathBuf::from(env!("CARGO_BIN_EXE_cairn"));
    let mut session =
        f.s.plugins
            .host
            .start(&worker, &package.manifest, &package.source)
            .await
            .unwrap();
    for _ in 0..2 {
        // A restart cancels and replaces the one timer, whatever the number watched.
        cairn_installation::plugins::runtime::begin(&f.s, &connection, &mut session)
            .await
            .unwrap();
        assert_eq!(common::plugin_timers(&f.s.store).await.unwrap().len(), 1);
    }
    let busy = "repos/octo/r1/events?per_page=30";
    let star = |id: u64| {
        event(
            &id.to_string(),
            "WatchEvent",
            json!({ "action": "started" }),
        )
    };
    f.github.respond(busy, &json!([star(100)]));
    tick(&f, &connection, &mut session).await;
    // Nobody listens to stars, yet each one is an emit the host counts.
    for page in 0..3u64 {
        let ids = (0..30)
            .map(|n| star(400 - page * 30 - n))
            .collect::<Vec<_>>();
        let path = if page == 0 {
            busy.to_owned()
        } else {
            format!("{busy}&page={}", page + 1)
        };
        f.github.respond(&path, &json!(ids));
    }
    // Repositories' first polls spread over a minute: tick until the first is polled
    // again and has delivered its backlog.
    let mut state = Value::Null;
    for _ in 0..60 {
        tick(&f, &connection, &mut session).await;
        let instance = connection.id.clone();
        state =
            f.s.store
                .read(move |db| db.plugin_storage(&instance, "repository:octo/r1"))
                .await
                .unwrap()
                .unwrap();
        if state["lastEvent"] == "400" {
            break;
        }
    }
    assert_eq!(state["lastEvent"], "400", "{state}");
    session.stop().await;
}

/// Releases the instance's due timers into its worker once.
async fn tick(
    f: &Fixture,
    connection: &connections::Connection,
    session: &mut cairn_plugin_host::Session,
) {
    common::expire_plugin_timers(&f.s.store, &connection.id).await;
    cairn_installation::plugins::runtime::pump(&f.s, connection, session)
        .await
        .unwrap();
}

#[tokio::test]
async fn watched_repositories_and_notifications_become_hooks_with_conditional_polling() {
    let f = fixture().await;
    // A name longer than a form option allows is not offered rather than breaking the form.
    f.github.state(&json!({ "repos": [
        { "full_name": "octo/app", "private": true },
        { "full_name": "octo/site", "private": false },
        { "full_name": format!("octo/{}", "x".repeat(100)), "private": false },
    ] }));
    let form = common::plugin_form(
        &f.s,
        "github",
        &json!({ "token": "gho_watch", "settings": { "watchRepositories": ["octo/old"] } }),
    )
    .await
    .unwrap();
    let offered = form["options"]["watchRepositories"]
        .as_array()
        .unwrap()
        .iter()
        .map(|option| text(option, "value").to_owned())
        .collect::<Vec<_>>();
    assert_eq!(offered, ["octo/app", "octo/site", "octo/old"]);

    f.github.respond(
        EVENTS,
        &json!([event(
            "100",
            "PushEvent",
            json!({ "ref": "refs/heads/main" })
        )]),
    );
    f.github.respond(
        RUNS,
        &json!({ "workflow_runs": [run_of(7, "success", json!([]))] }),
    );
    f.github.respond(
        NOTIFICATIONS,
        &json!([notification_of("n1", "2026-11-28T09:00:00Z")]),
    );
    let saved = common::save_plugin(
        &f.s,
        "github",
        &json!({
            "name": "Watch", "enabled": true, "token": "gho_watch",
            "settings": { "watchRepositories": ["octo/app"], "watchNotifications": true },
        }),
        None,
    )
    .await
    .unwrap();
    let connection: connections::Connection = serde_json::from_value(saved).unwrap();
    for hook in [
        "pushed",
        "pull-request-opened",
        "pull-request-closed",
        "issue-commented",
        "workflow-run-completed",
        "notification",
    ] {
        common::listen(&f.s.store, &connection.id, hook).await;
    }
    let package = registry::active(&f.s, "github").await.unwrap();
    let worker = std::path::PathBuf::from(env!("CARGO_BIN_EXE_cairn"));
    let mut session =
        f.s.plugins
            .host
            .start(&worker, &package.manifest, &package.source)
            .await
            .unwrap();
    cairn_installation::plugins::runtime::begin(&f.s, &connection, &mut session)
        .await
        .unwrap();
    assert_eq!(common::plugin_timers(&f.s.store).await.unwrap().len(), 1);

    // The first answers only mark where to start.
    tick(&f, &connection, &mut session).await;
    assert!(
        common::queued_hooks(&f.s.store, &connection.id)
            .await
            .is_empty()
    );
    // Unchanged answers are asked with their validators and cost nothing.
    tick(&f, &connection, &mut session).await;
    let polls = f
        .github
        .calls()
        .into_iter()
        .filter(|call| [EVENTS, RUNS, NOTIFICATIONS].contains(&text(call, "path")))
        .collect::<Vec<_>>();
    assert_eq!(polls.len(), 6, "{polls:?}");
    assert!(
        polls[3..]
            .iter()
            .all(|call| call["ifNoneMatch"].is_string() || call["ifModifiedSince"].is_string())
    );
    assert!(polls.iter().all(|call| call["token"] == "gho_watch"));
    assert!(
        common::queued_hooks(&f.s.store, &connection.id)
            .await
            .is_empty()
    );

    f.github.respond(EVENTS, &json!([
        event("104", "WatchEvent", json!({ "action": "started" })),
        event("103", "IssueCommentEvent", json!({
            "action": "created",
            "issue": { "number": 12, "title": "Add rules", "pull_request": {} },
            "comment": { "body": "Looks good", "html_url": "https://github.com/octo/app/pull/12#issuecomment-1" },
        })),
        event("102", "PullRequestEvent", json!({
            "action": "opened", "number": 12,
            "pull_request": { "number": 12, "title": "Add rules", "user": { "login": "ada" },
                "base": { "ref": "main" }, "head": { "ref": "feature" }, "draft": false, "body": "x".repeat(5000) },
        })),
        event("101", "PushEvent", json!({
            "ref": "refs/heads/main", "before": "b".repeat(40), "head": "c".repeat(40), "size": 1,
            "commits": [{ "sha": "c".repeat(40), "message": "Fix", "author": { "name": "Ada" } }],
        })),
        event("100", "PushEvent", json!({ "ref": "refs/heads/main" })),
    ]));
    f.github.respond(
        RUNS,
        &json!({ "workflow_runs": [
        run_of(8, "failure", json!([{ "number": 12 }])),
        run_of(7, "success", json!([])),
    ] }),
    );
    f.github.respond(
        NOTIFICATIONS,
        &json!([
            notification_of("n2", "2026-11-28T10:10:00Z"),
            notification_of("n1", "2026-11-28T09:00:00Z"),
        ]),
    );
    // While Cairn's queue is full nothing is delivered and no poller moves on: the same
    // events, runs and notifications are read again once there is room.
    let (instance, revision, digest) = (
        connection.id.clone(),
        connection.revision.clone(),
        package.digest.clone(),
    );
    f.s.store
        .transaction(move |db| {
            for index in 0..50 {
                db.0.execute(
                    "INSERT INTO plugin_hook_events VALUES(?1,?2,?3,?4,?5,'pushed','{}',?6)",
                    rusqlite::params![
                        format!("filler-{index}"),
                        instance,
                        revision,
                        digest,
                        format!("filler-{index}"),
                        cairn_installation::config::now()
                    ],
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    tick(&f, &connection, &mut session).await;
    assert_eq!(
        common::queued_hooks(&f.s.store, &connection.id).await.len(),
        50
    );
    let instance = connection.id.clone();
    f.s.store
        .transaction(move |db| {
            db.0.execute(
                "DELETE FROM plugin_hook_events WHERE instance_id=?1",
                [&instance],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    tick(&f, &connection, &mut session).await;
    let queued = common::queued_hooks(&f.s.store, &connection.id).await;
    let hook = |id: &str| {
        queued
            .iter()
            .find(|event| event["id"] == id)
            .unwrap_or_else(|| panic!("{id} in {queued:?}"))
            .clone()
    };
    assert_eq!(queued.len(), 5, "{queued:?}");
    let pushed = hook("event:101");
    assert_eq!(pushed["name"], "pushed");
    assert_eq!(pushed["payload"]["branch"], "main");
    assert_eq!(pushed["payload"]["repository"], "octo/app");
    assert_eq!(pushed["payload"]["commits"][0]["message"], "Fix");
    let opened = hook("event:102");
    assert_eq!(opened["name"], "pull-request-opened");
    assert_eq!(opened["payload"]["number"], 12);
    assert_eq!(opened["payload"]["authorLogin"], "ada");
    assert_eq!(opened["payload"]["body"].as_str().unwrap().len(), 4000);
    let commented = hook("event:103");
    assert_eq!(commented["payload"]["isPullRequest"], true);
    assert_eq!(commented["payload"]["body"], "Looks good");
    let run = hook("run:8:1");
    assert_eq!(run["payload"]["conclusion"], "failure");
    assert_eq!(run["payload"]["pullRequests"], json!([12]));
    let notified = hook("notification:n2:2026-11-28T10:10:00Z");
    assert_eq!(notified["payload"]["reason"], "review_requested");
    assert_eq!(
        notified["payload"]["url"],
        "https://github.com/octo/app/pull/12"
    );
    assert_eq!(notified["payload"]["number"], 12);
    // Nobody listens to stars: nothing was recorded for them.
    assert!(queued.iter().all(|event| event["name"] != "starred"));

    // A restarted worker replaces its timers instead of adding to them.
    cairn_installation::plugins::runtime::begin(&f.s, &connection, &mut session)
        .await
        .unwrap();
    assert_eq!(common::plugin_timers(&f.s.store).await.unwrap().len(), 1);
    tick(&f, &connection, &mut session).await;
    assert_eq!(
        common::queued_hooks(&f.s.store, &connection.id).await.len(),
        5
    );

    // A burst bigger than a page since the last poll is read on the next pages.
    let push = |id: u64| {
        event(
            &id.to_string(),
            "PushEvent",
            json!({ "ref": "refs/heads/main", "head": format!("{id:040}") }),
        )
    };
    f.github.respond(
        EVENTS,
        &json!((106..136).rev().map(push).collect::<Vec<_>>()),
    );
    f.github.respond(
        &format!("{EVENTS}&page=2"),
        &json!([push(105), event("104", "WatchEvent", json!({}))]),
    );
    tick(&f, &connection, &mut session).await;
    let queued = common::queued_hooks(&f.s.store, &connection.id).await;
    for id in 105..136 {
        assert!(
            queued
                .iter()
                .any(|event| event["id"] == format!("event:{id}")),
            "event:{id} in {queued:?}"
        );
    }
    assert!(
        !f.github
            .calls()
            .iter()
            .any(|call| text(call, "path") == format!("{EVENTS}&page=3")),
        "an older event ends the reading"
    );

    // A repository no longer watched forgets where it was: watched again, it starts from
    // then instead of replaying what happened meanwhile.
    let mut unwatched = connection.clone();
    unwatched.settings["watchRepositories"] = json!([]);
    unwatched.settings["watchNotifications"] = json!(false);
    cairn_installation::plugins::runtime::begin(&f.s, &unwatched, &mut session)
        .await
        .unwrap();
    assert!(common::plugin_timers(&f.s.store).await.unwrap().is_empty());
    f.github
        .respond(EVENTS, &json!([push(140), push(139), push(138)]));
    f.github.respond(
        RUNS,
        &json!({ "workflow_runs": [run_of(9, "success", json!([])), run_of(8, "failure", json!([{ "number": 12 }]))] }),
    );
    f.github.respond(
        NOTIFICATIONS,
        &json!([notification_of("n3", "2026-11-28T11:00:00Z")]),
    );
    let before = common::queued_hooks(&f.s.store, &connection.id).await.len();
    cairn_installation::plugins::runtime::begin(&f.s, &connection, &mut session)
        .await
        .unwrap();
    tick(&f, &connection, &mut session).await;
    assert_eq!(
        common::queued_hooks(&f.s.store, &connection.id).await.len(),
        before,
        "nothing from while it was not watched"
    );

    // A notification updated in the same second as the last one delivered is still new.
    f.github.respond(
        NOTIFICATIONS,
        &json!([notification_of("n4", "2026-11-28T12:00:00Z")]),
    );
    tick(&f, &connection, &mut session).await;
    f.github.respond(
        NOTIFICATIONS,
        &json!([
            notification_of("n5", "2026-11-28T12:00:00Z"),
            notification_of("n4", "2026-11-28T12:00:00Z"),
        ]),
    );
    tick(&f, &connection, &mut session).await;
    let queued = common::queued_hooks(&f.s.store, &connection.id).await;
    for id in ["n4", "n5"] {
        assert!(
            queued
                .iter()
                .any(|event| event["id"] == format!("notification:{id}:2026-11-28T12:00:00Z")),
            "{id} in {queued:?}"
        );
    }

    // The Events API trims a closed pull request: whether it merged is asked of GitHub.
    f.github.respond(
        "repos/octo/app/pulls/12",
        &json!({ "number": 12, "merged": true }),
    );
    f.github.respond(EVENTS, &json!([
        event("141", "PullRequestEvent", json!({
            "action": "closed", "number": 12,
            "pull_request": { "number": 12, "title": "Add rules", "user": { "login": "ada" },
                "base": { "ref": "main" }, "head": { "ref": "feature" } },
        })),
        push(140), push(139), push(138),
    ]));
    tick(&f, &connection, &mut session).await;
    let queued = common::queued_hooks(&f.s.store, &connection.id).await;
    let closed = queued
        .iter()
        .find(|event| event["id"] == "event:141")
        .unwrap_or_else(|| panic!("event:141 in {queued:?}"));
    assert_eq!(closed["name"], "pull-request-closed");
    assert_eq!(closed["payload"]["merged"], true);

    // A run still going when newer ones push it off the page is asked for until it ends.
    let mut going = run_of(60, "success", json!([]));
    going["status"] = "in_progress".into();
    going["conclusion"] = Value::Null;
    f.github.respond(
        RUNS,
        &json!({ "workflow_runs": [going, run_of(9, "success", json!([]))] }),
    );
    tick(&f, &connection, &mut session).await;
    f.github.respond(
        RUNS,
        &json!({ "workflow_runs": [run_of(61, "success", json!([])), run_of(9, "success", json!([]))] }),
    );
    f.github.respond(
        "repos/octo/app/actions/runs/60",
        &run_of(60, "failure", json!([])),
    );
    tick(&f, &connection, &mut session).await;
    let queued = common::queued_hooks(&f.s.store, &connection.id).await;
    let late = queued
        .iter()
        .find(|event| event["id"] == "run:60:1")
        .unwrap_or_else(|| panic!("run:60:1 in {queued:?}"));
    assert_eq!(late["payload"]["conclusion"], "failure");
    assert!(queued.iter().any(|event| event["id"] == "run:61:1"));

    // Runs waiting days for an approval take turns with the others: one ending behind
    // them is still asked for.
    let going = |id: u64| {
        let mut run = run_of(id, "success", json!([]));
        run["status"] = "waiting".into();
        run["conclusion"] = Value::Null;
        run
    };
    f.github.respond(
        RUNS,
        &json!({ "workflow_runs": (70..77).rev().map(going).collect::<Vec<_>>() }),
    );
    tick(&f, &connection, &mut session).await;
    f.github.respond(
        RUNS,
        &json!({ "workflow_runs": [run_of(77, "success", json!([]))] }),
    );
    for id in 70..76 {
        f.github
            .respond(&format!("repos/octo/app/actions/runs/{id}"), &going(id));
    }
    f.github.respond(
        "repos/octo/app/actions/runs/76",
        &run_of(76, "failure", json!([])),
    );
    tick(&f, &connection, &mut session).await;
    tick(&f, &connection, &mut session).await;
    let queued = common::queued_hooks(&f.s.store, &connection.id).await;
    assert!(
        queued.iter().any(|event| event["id"] == "run:76:1"),
        "run:76:1 in {queued:?}"
    );

    // Close to the token's rate limit, watching waits for its reset: agents share it.
    f.github.state(&json!({ "rateLimitRemaining": 10 }));
    f.github.respond(EVENTS, &json!([push(142), push(141)]));
    tick(&f, &connection, &mut session).await;
    let instance = connection.id.clone();
    let schedule =
        f.s.store
            .read(move |db| db.plugin_storage(&instance, "schedule"))
            .await
            .unwrap()
            .unwrap();
    let later = cairn_installation::config::now() / 1000 + 1500;
    assert!(
        schedule["due"]["events:octo/app"].as_f64().unwrap() > later as f64,
        "{schedule}"
    );
    session.stop().await;

    // Repositories and people resolve only under GitHub's own spelling, the one hooks
    // carry: another would be stored in a grant and never match.
    let resolve = |resource_type: &str, id: &str| {
        let input = serde_json::from_value(json!({
            "pluginId": "github", "instanceId": connection.id, "resourceType": resource_type, "id": id,
        }))
        .unwrap();
        let s = f.s.clone();
        async move {
            cairn_installation::plugins::resources::resolve(&s, input, None)
                .await
                .map(|resolved| serde_json::to_value(resolved).unwrap())
        }
    };
    for path in ["repos/octo/app", "repos/Octo/App"] {
        f.github.respond(path, &json!({ "full_name": "Octo/App" }));
    }
    for path in ["users/ada", "users/Ada"] {
        f.github.respond(path, &json!({ "login": "Ada" }));
    }
    assert_eq!(
        resolve("repository", "Octo/App").await.unwrap()["resource"]["name"],
        "Octo/App"
    );
    assert!(resolve("repository", "octo/app").await.is_err());
    assert_eq!(
        resolve("person", "Ada").await.unwrap()["resource"]["id"],
        "Ada"
    );
    assert!(resolve("person", "ada").await.is_err());
}
