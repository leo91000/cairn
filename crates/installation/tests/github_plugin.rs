//! GitHub is the bundled GitHub package: Luau over generic plugin APIs. The owner signs
//! in through the host's device flow, granted agents' runs receive the account's
//! credentials, projects are imported through its project source, and data saved
//! before the package exists moves into instances. GitHub is simulated locally.
#[allow(unused_imports)]
use common::{PluginServiceFixture as _, PluginStoreFixture as _};

use common::AgentFixture;
use common::ChatRunFixture;

use crate::common;

use cairn_installation::{
    config::MAIN_AGENT_ID,
    execution,
    plugins::{agents, connections, device_flow, registry, run_credentials},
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
    s.config.data_dir.join("runs").join(text(run, "chatId"))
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
async fn scheduled_pull_tools_use_one_connection_for_reads_and_cooldown() {
    let f = fixture().await;
    let agent =
        f.s.agent_fixture(restricted("Watcher"), None)
            .await
            .unwrap();
    let agent_id = text(&agent, "id");
    github::instance(&f.s, "First", "fixture-first", &[agent_id]).await;
    github::instance(&f.s, "Second", "fixture-second", &[agent_id]).await;
    let run = run(&f.s, agent_id).await;
    let run_id = text(&run, "chatId");
    f.s.store
        .change_run(
            run_id,
            cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Running),
        )
        .await
        .unwrap();
    let run = f.s.store.run(run_id).await.unwrap();
    let config = f.s.mcps.run_configuration(&f.s, &run).await.unwrap();
    let bearer = text(&config["env"], "CAIRN_MCP_RUN_TOKEN");

    f.github.state(&json!({ "graphqlPrimaryLimited": true }));
    f.github.clear_calls();
    let input = json!({ "owners": ["mona-cat_octo"] });
    for _ in 0..2 {
        let output = agents::call_tool(&f.s, bearer, "github_my_pull_request_conflicts", &input)
            .await
            .unwrap()
            .unwrap();
        assert!(output["retryAfter"].as_u64().unwrap() >= 890);
    }
    let calls = f.github.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0]["path"], "graphql");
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
                text(&run, "chatId"),
                cairn_installation::runs::RunChanges::status(cairn_contracts::RunStatus::Running),
            )
            .await
            .unwrap();
    let run = f.s.store.run(&run.chat_id).await.unwrap();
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
        [json!("delay"), json!("at"), json!("job_finished")]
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
            .calls()
            .iter()
            .any(|call| call["path"] == "repos/fixture/repo")
    );
    std::fs::write(released, "release").unwrap();
    assert_eq!(pending.await.unwrap().unwrap_err().status, 400);
    assert!(first.s.store.projects().await.unwrap().is_empty());
    assert!(other.s.store.projects().await.unwrap().is_empty());
}

const NOTIFICATIONS: &str = "notifications?all=true&per_page=50";

fn notification_of(id: &str, updated: &str) -> Value {
    json!({
        "id": id, "reason": "review_requested", "updated_at": updated,
        "repository": { "full_name": "octo/app" },
        "subject": { "title": "Add rules", "type": "PullRequest", "url": "https://api.github.com/repos/octo/app/pulls/12" },
    })
}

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
async fn repository_webhooks_and_the_personal_notifications_feed_keep_their_hook_contracts() {
    use cairn_protocol::provider_webhooks::{Provider, Source};
    use sha2::{Digest, Sha256};

    let f = fixture().await;
    f.github
        .respond("repos/octo/app", &json!({"full_name":"octo/app"}));
    f.github.respond(
        NOTIFICATIONS,
        &json!([notification_of("n1", "2026-11-28T09:00:00Z")]),
    );
    f.github.respond("user/repos?per_page=100&sort=pushed&direction=desc&affiliation=owner,collaborator,organization_member", &json!([{"full_name":"octo/app"}]));
    let saved = common::save_plugin(
        &f.s,
        "github",
        &json!({
            "name":"Rules", "enabled":true, "token":"gho_watch",
            "settings":{"watchRepositories":["octo/app"],"watchNotifications":true},
        }),
        None,
    )
    .await
    .unwrap();
    let connection: connections::Connection = serde_json::from_value(saved).unwrap();
    for hook in [
        "pushed",
        "pull-request-closed",
        "pull-request-reviewed",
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
    for _ in 0..2 {
        cairn_installation::plugins::runtime::begin(&f.s, &connection, &mut session)
            .await
            .unwrap();
        assert_eq!(common::plugin_timers(&f.s.store).await.unwrap().len(), 1);
    }
    tick(&f, &connection, &mut session).await;
    assert!(
        common::queued_hooks(&f.s.store, &connection.id)
            .await
            .is_empty()
    );

    f.github
        .respond("repos/octo/app/actions/runs/8", &json!({"id":8}));
    let events = [
        (
            "push",
            json!({"ref":"refs/heads/main","after":"a".repeat(40),"commits":[{"id":"a".repeat(40),"message":"Added rules"}]}),
        ),
        (
            "pull_request",
            json!({"action":"closed","number":12,"pull_request":{"number":12,"title":"Add rules","merged":true}}),
        ),
        (
            "issue_comment",
            json!({"action":"created","issue":{"number":12,"pull_request":{}},"comment":{"body":"Looks good","created_at":"2026-11-28T10:01:00Z"}}),
        ),
        (
            "workflow_run",
            json!({"action":"completed","workflow_run":{"id":8,"run_attempt":1,"status":"completed","conclusion":"failure","head_sha":"a".repeat(40),"pull_requests":[{"number":12}]}}),
        ),
        (
            "workflow_run",
            json!({"action":"completed","workflow_run":{"id":9,"run_attempt":1,"status":"completed","conclusion":"success","head_sha":"a".repeat(40)}}),
        ),
    ];
    for (index, (name, mut payload)) in events.into_iter().enumerate() {
        payload["sender"] = json!({"login":"ada"});
        let event = json!({"id":format!("github:delivery-{index}"),"name":name,"repository":"octo/app","payload":payload});
        common::provider_event(&f.s.store, &connection, "provider-webhook", event.clone()).await;
        common::provider_event(&f.s.store, &connection, "provider-webhook", event).await;
    }
    for action in ["submitted", "edited", "dismissed"] {
        let event = json!({
            "id": format!("review-{action}"),
            "name": "pull_request_review",
            "repository": "octo/app",
            "payload": {
                "action": action,
                "sender": { "login": "ada" },
                "pull_request": { "number": 12 },
                "review": { "state": "APPROVED" },
            },
        });
        common::provider_event(&f.s.store, &connection, "provider-webhook", event).await;
    }
    common::provider_event(&f.s.store, &connection, "provider-webhook", json!({
        "id":"unwatched", "name":"push", "repository":"octo/other", "payload":{"ref":"refs/heads/main"}
    })).await;
    f.github.respond(
        NOTIFICATIONS,
        &json!([
            notification_of("n3", "2026-11-28T10:10:00Z"),
            notification_of("n2", "2026-11-28T10:10:00Z"),
            notification_of("n1", "2026-11-28T09:00:00Z"),
        ]),
    );
    tick(&f, &connection, &mut session).await;
    tick(&f, &connection, &mut session).await;
    let queued = common::queued_hooks(&f.s.store, &connection.id).await;
    let hook = |id: &str| {
        queued
            .iter()
            .find(|event| event["id"] == id)
            .unwrap_or_else(|| panic!("{id} in {queued:?}"))
    };
    assert_eq!(queued.len(), 7, "queued hooks: {queued:?}");
    assert_eq!(hook("review-submitted")["payload"]["state"], "approved");
    assert_eq!(
        hook("github:delivery-0")["payload"]["commits"][0]["sha"],
        "a".repeat(40)
    );
    assert_eq!(hook("github:delivery-1")["payload"]["merged"], true);
    assert_eq!(hook("github:delivery-2")["payload"]["isPullRequest"], true);
    assert_eq!(
        hook("github:delivery-2")["payload"]["createdAt"],
        "2026-11-28T10:01:00Z"
    );
    assert_eq!(hook("run:8:1")["payload"]["pullRequests"], json!([12]));
    assert!(
        queued.iter().all(|hook| hook["id"] != "run:9:1"),
        "repository metadata access must not authorize delivery of an unreadable workflow run"
    );
    for id in ["n2", "n3"] {
        let notification = hook(&format!("notification:{id}:2026-11-28T10:10:00Z"));
        assert_eq!(notification["payload"]["reason"], "review_requested");
        assert_eq!(
            notification["payload"]["url"],
            "https://github.com/octo/app/pull/12"
        );
    }
    let calls = f.github.calls();
    for run in [8, 9] {
        assert!(calls.iter().any(|call| {
            call["path"] == format!("repos/octo/app/actions/runs/{run}")
                && call["token"] == "gho_watch"
        }));
    }
    assert!(calls.iter().all(|call| {
        let path = text(call, "path");
        !path.ends_with("/events") && !path.ends_with("/actions/runs")
    }));
    // A queued delivery survives a rename, while removing the repository revokes it.
    let secret = "fixture-signing-secret";
    f.s.vault
        .set(
            &format!("github-webhook-secret:{}", connection.id),
            &json!({"ownerAccessId":connection.owner_access_id,"secrets":{"octo/app":secret}}),
        )
        .await
        .unwrap();
    let digest = Sha256::digest(format!("github-webhook:{}:octo/app", connection.id));
    let mut bytes = [0; 16];
    bytes.copy_from_slice(&digest[..16]);
    let source = Source {
        source_id: uuid::Builder::from_custom_bytes(bytes)
            .into_uuid()
            .to_string(),
        connection_id: connection.id.clone(),
        owner_access_id: connection.owner_access_id.clone().unwrap(),
        provider: Provider::Github {
            secret: secret.into(),
            repository: "octo/app".into(),
        },
    };
    let fingerprint = hex::encode(Sha256::digest(serde_json::to_string(&source).unwrap()));
    let incoming = |id| {
        json!({"id":id,"name":"push","repository":"octo/app","payload":{"ref":"refs/heads/main","sender":{"login":"ada"}},
        "sourceId":source.source_id,"configurationDigest":fingerprint})
    };
    common::provider_event(
        &f.s.store,
        &connection,
        "provider-webhook",
        incoming("rename"),
    )
    .await;
    let instance = connection.id.clone();
    let revision = connection.revision.clone();
    let package_digest = package.digest.clone();
    f.s.store.transaction(move |db| {
        let event = db.plugin_hooks(&instance, &revision, &package_digest, cairn_installation::config::now())?
            .into_iter().find(|hook| hook.external_id == "github:delivery-1").unwrap();
        db.0.execute(
            "INSERT INTO hook_rule_admissions(rule_id,event_id,version,instance_id,event,fields,created_at)
             SELECT u.rule_id,?2,r.version,?1,?3,'[]',?4 FROM hook_rule_uses u
             JOIN hook_rules r ON r.id=u.rule_id WHERE u.instance_id=?1 AND u.name=?5 LIMIT 1",
            rusqlite::params![instance,event.id,serde_json::to_string(&event)?,cairn_installation::config::now(),event.name],
        )?;
        Ok(())
    }).await.unwrap();
    f.github.respond("user/repos?per_page=100&sort=pushed&direction=desc&affiliation=owner,collaborator,organization_member", &json!([
        {"full_name":"octo/app"},{"full_name":"octo/other"}
    ]));
    let mut settings = connection.settings.clone();
    settings["watchRepositories"] = json!(["octo/app", "octo/other"]);
    let renamed = common::save_plugin(
        &f.s,
        "github",
        &json!({"name":"New name","enabled":true,"settings":settings}),
        Some(&connection.id),
    )
    .await
    .unwrap();
    let renamed: connections::Connection = serde_json::from_value(renamed).unwrap();
    assert_ne!(renamed.revision, connection.revision);
    let (instance, revision, digest) = (
        renamed.id.clone(),
        renamed.revision.clone(),
        package.digest.clone(),
    );
    let ready =
        f.s.store
            .read(move |db| {
                db.plugin_hooks(
                    &instance,
                    &revision,
                    &digest,
                    cairn_installation::config::now(),
                )
            })
            .await
            .unwrap();
    assert!(
        ready
            .iter()
            .any(|hook| hook.external_id == "github:delivery-0")
    );
    assert!(ready.iter().any(|hook| hook.external_id == "run:8:1"));
    let instance = renamed.id.clone();
    let revision = renamed.revision.clone();
    let admission_revision = f.s.store.read(move |db| {
        Ok(db.0.query_row("SELECT json_extract(event,'$.revision') FROM hook_rule_admissions WHERE instance_id=?1", [&instance], |row| row.get::<_, String>(0))?)
    }).await.unwrap();
    assert_eq!(admission_revision, revision);
    cairn_installation::plugins::runtime::begin(&f.s, &renamed, &mut session)
        .await
        .unwrap();
    tick(&f, &renamed, &mut session).await;
    assert!(
        common::queued_hooks(&f.s.store, &connection.id)
            .await
            .iter()
            .any(|hook| hook["id"] == "rename")
    );
    let payload = incoming("failed");
    let receipt = format!("provider-webhook-receipt:{}:failed", source.source_id);
    let fixture_receipt = receipt.clone();
    let instance = renamed.id.clone();
    let revision = renamed.revision.clone();
    f.s.store
        .transaction(move |db| {
            db.set(&fixture_receipt, &json!(true), None)?;
            let event = cairn_installation::plugins::queues::Event {
                id: "expired-provider-event".into(),
                instance_id: instance,
                revision,
                name: "provider-webhook".into(),
                payload,
                author_id: None,
                attempts: 4,
                created_at: cairn_installation::config::now() - 86_400_001,
                next_attempt_at: 0,
            };
            db.save_plugin_event(&event)
        })
        .await
        .unwrap();
    f.github.state(&json!({"error":true}));
    tick(&f, &renamed, &mut session).await;
    assert!(
        f.s.store.kv(&receipt).await.unwrap().is_none(),
        "a terminal failure must allow replay"
    );
    f.github.state(&json!({}));
    std::fs::remove_file(f.root.path().join("github/repos_octo_app")).unwrap();
    common::provider_event(
        &f.s.store,
        &renamed,
        "provider-webhook",
        incoming("access-restored"),
    )
    .await;
    tick(&f, &renamed, &mut session).await;
    let instance = renamed.id.clone();
    f.s.store
        .transaction(move |db| {
            let mut pending = db
                .plugin_events(&instance, i64::MAX)?
                .into_iter()
                .find(|event| event.payload["id"] == "access-restored")
                .expect("a GitHub 404 must leave the delivery retryable");
            pending.next_attempt_at = 0;
            db.save_plugin_event(&pending)
        })
        .await
        .unwrap();
    f.github
        .respond("repos/octo/app", &json!({"full_name":"octo/app"}));
    tick(&f, &renamed, &mut session).await;
    assert!(
        common::queued_hooks(&f.s.store, &connection.id)
            .await
            .iter()
            .any(|hook| hook["id"] == "access-restored")
    );
    common::provider_event(
        &f.s.store,
        &renamed,
        "provider-webhook",
        incoming("removed"),
    )
    .await;
    let mut removed = renamed.clone();
    removed.settings["watchRepositories"] = json!([]);
    removed.revision = uuid::Uuid::new_v4().to_string();
    let saved = removed.clone();
    f.s.store
        .transaction(move |db| db.save_plugin_instance(&saved))
        .await
        .unwrap();
    cairn_installation::plugins::runtime::begin(&f.s, &removed, &mut session)
        .await
        .unwrap();
    tick(&f, &removed, &mut session).await;
    assert!(
        !common::queued_hooks(&f.s.store, &connection.id)
            .await
            .iter()
            .any(|hook| hook["id"] == "removed")
    );
    assert!(
        f.github
            .calls()
            .iter()
            .any(|call| call["path"] == "repos/octo/app" && call["ifNoneMatch"].is_string())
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

/// The events kept to try rules, as they are once their maintenance pass wrote them.
async fn kept(f: &Fixture) -> Vec<String> {
    cairn_installation::plugins::runtime::tidy_hooks(&f.s)
        .await
        .unwrap();
    f.s.store
        .read(|db| {
            let mut statement =
                db.0.prepare("SELECT external_id FROM plugin_hook_samples ORDER BY external_id")?;
            let rows = statement.query_map([], |row| row.get::<_, String>(0))?;
            Ok(rows.collect::<Result<Vec<_>, _>>()?)
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn events_no_rule_listens_to_are_sampled_without_slowing_the_others() {
    let f = fixture().await;
    for repository in ["octo/app", "octo/other"] {
        f.github.respond(
            &format!("repos/{repository}"),
            &json!({ "full_name": repository }),
        );
    }
    f.github
        .respond("repos/octo/app/actions/runs/8", &json!({ "id": 8 }));
    f.github.respond("user/repos?per_page=100&sort=pushed&direction=desc&affiliation=owner,collaborator,organization_member", &json!([{"full_name":"octo/app"},{"full_name":"octo/other"}]));
    let mut settings = json!({ "watchRepositories": ["octo/app", "octo/other"] });
    let saved = common::save_plugin(
        &f.s,
        "github",
        &json!({ "name": "Rules", "enabled": true, "token": "gho_watch", "settings": settings }),
        None,
    )
    .await
    .unwrap();
    let connection: connections::Connection = serde_json::from_value(saved).unwrap();
    common::listen(&f.s.store, &connection.id, "issue-commented").await;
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
    let event = |id: &str, name: &str, repository: &str, mut payload: Value| {
        payload["sender"] = json!({ "login": "ada" });
        json!({ "id": format!("github:{id}"), "name": name, "repository": repository, "payload": payload })
    };
    let push = |id: &str, repository: &str| {
        let payload = json!({ "ref": "refs/heads/main", "after": "a".repeat(40), "commits": [] });
        event(id, "push", repository, payload)
    };
    let comment = |id: &str| {
        let payload = json!({
            "action": "created", "issue": { "number": 12 },
            "comment": { "body": "Looks good", "created_at": "2026-11-28T10:01:00Z" },
        });
        event(id, "issue_comment", "octo/app", payload)
    };
    let mut receive = async |event: Value| {
        common::provider_event(&f.s.store, &connection, "provider-webhook", event).await;
        tick(&f, &connection, &mut session).await;
    };

    // One event a minute of each hook, whose access costs one request.
    receive(push("first", "octo/other")).await;
    f.github.clear_calls();
    receive(push("again", "octo/app")).await;
    assert_eq!(kept(&f).await, ["github:first"]);
    assert!(f.github.calls().is_empty(), "{:?}", f.github.calls());

    // The request of a sample learns that few are left: only the samples wait.
    f.github.state(&json!({ "rateLimitRemaining": 1 }));
    let closed = json!({
        "action": "closed", "number": 12,
        "pull_request": { "number": 12, "title": "Add rules", "merged": true },
    });
    receive(event("closed", "pull_request", "octo/app", closed)).await;
    f.github.state(&json!({}));
    let run = json!({
        "action": "completed",
        "workflow_run": {
            "id": 8, "run_attempt": 1, "status": "completed", "conclusion": "failure",
            "head_sha": "a".repeat(40),
        },
    });
    receive(event("run", "workflow_run", "octo/app", run)).await;
    receive(comment("heard")).await;
    assert_eq!(
        kept(&f).await,
        ["github:closed", "github:first", "github:heard"]
    );
    let queued = common::queued_hooks(&f.s.store, &connection.id).await;
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert_eq!(queued[0]["id"], "github:heard");

    // Settings that no longer watch a repository forget its events only.
    settings["watchRepositories"] = json!(["octo/app"]);
    common::save_plugin(
        &f.s,
        "github",
        &json!({ "name": "Rules", "enabled": true, "settings": settings }),
        Some(&connection.id),
    )
    .await
    .unwrap();
    assert_eq!(kept(&f).await, ["github:closed", "github:heard"]);
}

#[tokio::test]
async fn a_sample_that_fails_is_lost_without_another_try() {
    let f = fixture().await;
    f.github.respond("user/repos?per_page=100&sort=pushed&direction=desc&affiliation=owner,collaborator,organization_member", &json!([{"full_name":"octo/app"}]));
    let saved = common::save_plugin(
        &f.s,
        "github",
        &json!({
            "name": "Rules", "enabled": true, "token": "gho_watch",
            "settings": { "watchRepositories": ["octo/app"] },
        }),
        None,
    )
    .await
    .unwrap();
    let connection: connections::Connection = serde_json::from_value(saved).unwrap();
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

    // GitHub does not know the repository.
    let push = json!({
        "id": "github:lost", "name": "push", "repository": "octo/app",
        "payload": { "ref": "refs/heads/main", "sender": { "login": "ada" } },
    });
    f.github.clear_calls();
    common::provider_event(&f.s.store, &connection, "provider-webhook", push).await;
    tick(&f, &connection, &mut session).await;
    assert_eq!(f.github.calls().len(), 1);
    assert!(kept(&f).await.is_empty());
    let instance = connection.id.clone();
    let waiting =
        f.s.store
            .read(move |db| db.plugin_events(&instance, i64::MAX))
            .await
            .unwrap();
    assert!(waiting.is_empty());
}
