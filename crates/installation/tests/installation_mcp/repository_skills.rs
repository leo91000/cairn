use super::*;
use cairn_installation::plugins::run_credentials::RunCredentials;
use std::{os::unix::fs::PermissionsExt, path::Path};

const SKILL: &str =
    "---\nname: review\ndescription: Review the current changes\n---\nRun scripts/check.sh.\n";

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn repository_git(root: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(root)
        .env("HOME", root)
        .args([
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.test",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

#[tokio::test]
async fn repository_skills_follow_only_the_base_ref_and_freeze_one_granted_tree() {
    let temp = TempDir::new().unwrap();
    let (s, client) = Box::pin(main_client(&temp)).await;
    common::managed_codex_home(&s.config.home);

    let checkout = temp.path().join("checkout");
    let origin = "https://example.invalid/team/project.git";
    std::fs::create_dir(&checkout).unwrap();
    let git = |args: &[&str]| repository_git(&checkout, args);
    git(&["init", "-b", "stable"]);
    git(&["remote", "add", "origin", origin]);
    git(&["config", "uploadpack.allowFilter", "true"]);
    git(&["config", "uploadpack.allowAnySHA1InWant", "true"]);
    std::fs::write(
        s.config.home.join(".gitconfig"),
        format!(
            "[url \"file://{}\"]\n insteadOf = {origin}\n",
            checkout.display()
        ),
    )
    .unwrap();
    let root = checkout.join(".agents");
    let write = |path: &str, body: &str| {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, body).unwrap();
    };
    write("skills/review/SKILL.md", SKILL);
    let manual = SKILL.replace("name: review", "name: test\ndisable-model-invocation: true");
    write("skills/test/SKILL.md", &manual);
    write("references/guide.md", "old");
    write("lib/helper", "lib");
    write("scripts/check", "#!/bin/sh");
    write("scripts/.secret", "private");
    std::fs::set_permissions(
        root.join("scripts/check"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    // Unrelated files alone exceed the generic Git command output limit.
    for index in 0..420 {
        write(&format!("other/{index}-{}", "x".repeat(200)), "ignored");
    }
    git(&["add", ".agents"]);
    git(&["commit", "-m", "stable"]);
    let first = git(&["rev-parse", "HEAD"]);
    git(&["switch", "-c", "pr"]);
    write("skills/review/SKILL.md", &SKILL.replace("Run", "Untrusted"));
    git(&["commit", "-am", "pr"]);
    write(
        "skills/wrapper/SKILL.md",
        &SKILL.replace("review", "wrapper"),
    );
    write("skills/review/repository/old", "legacy");
    let project = s
        .project_fixture(
            json!({ "name": "Project", "path": checkout, "baseBranch": "stable" }),
            None,
        )
        .await
        .unwrap();
    let id = text(&project, "id");
    let wrapper = s
        .skills
        .bundle(id, "wrapper", Some(&checkout))
        .await
        .unwrap();
    let policy = s
        .config
        .data_dir
        .join("project-skills")
        .join(format!("{id}.json"));
    std::fs::create_dir_all(policy.parent().unwrap()).unwrap();
    let approve = |branch: &str, revision: &Value| {
        std::fs::write(
            &policy,
            json!({
                "origin": origin,
                "baseBranch": branch,
                "local": {"wrapper": revision},
            })
            .to_string(),
        )
        .unwrap();
    };
    let task = json!({
        "id": cairn_installation::config::id(),
        "name": "Review",
        "agentId": MAIN_AGENT_ID,
        "projectId": id,
        "prompt": "Review",
        "worktree": false,
    });
    approve("pr", &wrapper["revision"]);
    assert!(s.snapshot(task.clone()).await.is_err());
    approve("stable", &json!("wrong"));
    assert!(s.snapshot(task.clone()).await.is_err());
    approve("stable", &wrapper["revision"]);
    let run = s.snapshot(task.clone()).await.unwrap();
    let skills = run["snapshot"]["skills"].as_array().unwrap();
    assert_eq!(skills.len(), 3);
    assert_eq!(skills[0]["content"], SKILL);
    assert!(text(&skills[0], "path").contains(&first));
    assert!(
        skills
            .iter()
            .all(|skill| skill["bundle"] == skills[0]["bundle"])
    );
    assert_eq!(
        std::fs::read_dir(s.config.data_dir.join("skill-bundles"))
            .unwrap()
            .count(),
        1
    );
    let list = common::owner_api_route(&s, "GET", "/api/skills", Value::Null)
        .await
        .unwrap();
    assert_eq!(list[0]["content"], SKILL);
    let uri = format!("/api/skills/{id}/review");
    let bundle = common::owner_api_route(&s, "GET", &format!("{uri}/bundle"), Value::Null)
        .await
        .unwrap();
    assert_eq!(bundle["files"].as_array().unwrap().len(), 1);
    assert_eq!(
        common::owner_api_route(&s, "DELETE", &uri, Value::Null)
            .await
            .unwrap_err()
            .status,
        409
    );

    for internal in [false, true] {
        let invoke = client.caller(internal, &["read", "manage"]);
        let listed = invoke("list_skills", json!({ "scope": id })).await;
        assert_eq!(result(&listed), &list);
        let input = json!({ "scope": id, "name": "review" });
        assert_eq!(result(&invoke("read_skill", input.clone()).await), &bundle);
        let file = invoke(
            "read_skill",
            json!({ "scope": id, "name": "review", "path": "SKILL.md" }),
        )
        .await;
        assert_eq!(result(&file)["content"], SKILL);
        let deleted = invoke("delete_skill", input).await;
        assert_eq!(deleted["result"]["isError"], true);
    }
    assert!(root.join("skills/review/repository/old").exists());

    let agent = s
        .agent_fixture(
            json!({
                "name": "Limited",
                "access": { "projects": [id], "skills": [format!("{id}/review")] },
            }),
            None,
        )
        .await
        .unwrap();
    let mut limited = task.clone();
    limited["agentId"] = agent["id"].clone();
    let restricted = s.snapshot(limited).await.unwrap();
    let selected = restricted["snapshot"]["skills"].as_array().unwrap();
    assert_eq!(selected.len(), 1);
    let frozen =
        cairn_installation::skills::frozen(&s.config, text(&selected[0], "bundle")).unwrap();
    assert!(!frozen.join("skills/test").exists());
    assert!(!frozen.join("skills/wrapper").exists());
    assert!(!frozen.join("scripts/.secret").exists());
    assert_eq!(mode(&frozen.join("scripts/check")), 0o700);

    let chat = Box::pin(queue_project_chat(&s, id, MAIN_AGENT_ID)).await;
    let original = s.store.run(&chat).await.unwrap();
    assert_eq!(original["snapshot"]["skills"], run["snapshot"]["skills"]);

    // A grant can name a skill that exists only in the old checkout.
    write("skills/legacy/SKILL.md", &SKILL.replace("review", "legacy"));
    let legacy = s
        .agent_fixture(
            json!({
                "name": "Legacy",
                "access": { "projects": [id], "skills": [format!("{id}/legacy")] },
            }),
            None,
        )
        .await
        .unwrap();
    let empty_chat = Box::pin(queue_project_chat(&s, id, text(&legacy, "id"))).await;
    let empty = s.store.run(&empty_chat).await.unwrap();
    assert_eq!(empty["snapshot"]["skills"], json!([]));
    std::fs::remove_file(&policy).unwrap();
    Box::pin(resume_without_origin(&s, &empty_chat, &empty)).await;
    approve("stable", &wrapper["revision"]);

    git(&["switch", "stable"]);
    write("references/guide.md", "new");
    write("skills/added/SKILL.md", &SKILL.replace("review", "added"));
    git(&["add", ".agents/references", ".agents/skills/added"]);
    git(&["commit", "-m", "new"]);
    let next = s.snapshot(task.clone()).await.unwrap();
    assert_eq!(next["snapshot"]["skills"][0]["name"], "added");
    assert_ne!(next["snapshot"]["skills"][0]["bundle"], skills[0]["bundle"]);

    std::os::unix::fs::symlink("../references/guide.md", root.join("scripts/link")).unwrap();
    git(&["add", ".agents/scripts/link"]);
    git(&["commit", "-m", "link"]);
    assert!(
        s.snapshot(task.clone())
            .await
            .unwrap_err()
            .message
            .contains("regular files")
    );
    git(&["branch", "-m", "removed"]);
    assert!(
        s.snapshot(task)
            .await
            .unwrap_err()
            .message
            .contains("missing")
    );

    Box::pin(resume_without_origin(&s, &chat, &original)).await;
    s.skills
        .save("healthy", &SKILL.replace("review", "healthy"), None)
        .await
        .unwrap();
    let mixed = common::owner_api_route(&s, "GET", "/api/skills", Value::Null)
        .await
        .unwrap();
    assert_eq!(mixed[0]["name"], "healthy");
    assert_eq!(mixed[1]["scope"], id);
    assert_eq!(mixed[1]["valid"], false);
    assert_eq!(mixed[1]["content"], "");
    assert_eq!(mixed.as_array().unwrap().len(), 2);

    // Prepare without opening a project. No Git operation can supply these files now.
    for isolated in [false, true] {
        let mut queued = run.clone();
        queued["snapshot"]["projects"] = json!([]);
        queued["chatId"] = cairn_installation::config::id().into();
        let mut config = s.config.clone();
        if isolated {
            config.runner_url = "http://localhost".into();
        }
        let prepared = Box::pin(cairn_installation::execution::prepare(
            &queued,
            &config,
            &RunCredentials::default(),
            None,
            None,
        ))
        .await
        .unwrap();
        let wrapper = Path::new(text(&prepared["skills"][2], "path"));
        let plan = cairn_installation::run_output::chat_plan(
            &queued,
            &prepared,
            temp.path(),
            &json!({}),
            Some("resume"),
        )
        .unwrap();
        assert!(text(&plan, "instructions").contains(wrapper.to_str().unwrap()));
        assert!(!text(&plan, "instructions").contains("repository:"));
        let manual_path = Path::new(text(&prepared["skills"][1], "path"));
        assert!(!text(&plan, "instructions").contains("/test/SKILL.md"));
        assert_eq!(
            plan["codexConfig"]["skills"]["config"],
            json!([
                { "name": "test", "enabled": false },
            ])
        );
        assert_eq!(
            manual_path.parent().unwrap().parent(),
            wrapper.parent().unwrap().parent()
        );
        if isolated {
            assert!(manual_path.starts_with("/home/node/.agents/skills/.manual"));
        }

        let installed = if isolated {
            config
                .data_dir
                .join("runs")
                .join(text(&queued, "chatId"))
                .join("home")
                .join(wrapper.strip_prefix("/home/node").unwrap())
        } else {
            wrapper.to_owned()
        };
        let dir = installed.parent().unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("../test/SKILL.md")).unwrap(),
            manual
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("../review/SKILL.md")).unwrap(),
            SKILL
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("../../references/guide.md")).unwrap(),
            "old"
        );
        assert_eq!(mode(&dir.join("../../scripts/check")), 0o700);
        assert!(dir.join("../../lib/helper").exists());
        assert!(!dir.join("../review/repository").exists());

        Box::pin(restore_with_local_changes(&s, &queued, &config, prepared)).await;

        let sibling = dir.parent().unwrap().join("test");
        assert!(sibling.is_dir());
        queued["snapshot"]["skills"] = restricted["snapshot"]["skills"].clone();
        Box::pin(cairn_installation::execution::prepare(
            &queued,
            &config,
            &RunCredentials::default(),
            None,
            None,
        ))
        .await
        .unwrap();
        assert!(!installed.exists());
        assert!(!sibling.exists());
    }
}

async fn queue_project_chat(s: &Arc<Service>, project: &str, agent: &str) -> String {
    use std::{collections::HashSet, time::Duration};
    let chat = s
        .chat_create(json!({ "agentId": agent, "projectId": project }))
        .await
        .unwrap();
    let chat = text(&chat, "id").to_owned();
    s.chat_send(
        &chat,
        json!({ "id": cairn_installation::config::id(), "text": "First" }),
    )
    .await
    .unwrap();
    let unrelated = s
        .agent_fixture(
            json!({
                "name": format!("Unrelated {agent}"),
                "access": { "projects": [], "skills": [] },
            }),
            None,
        )
        .await
        .unwrap();
    let other = s
        .chat_create(json!({ "agentId": unrelated["id"] }))
        .await
        .unwrap();
    let other = text(&other, "id");
    s.chat_send(
        other,
        json!({ "id": cairn_installation::config::id(), "text": "Independent" }),
    )
    .await
    .unwrap();

    // Dispatch unrelated work in the same tick even while Git is outstanding.
    s.chat_tick(&HashSet::new()).await.unwrap();
    assert_eq!(s.store.run(other).await.unwrap()["status"], "queued");
    assert!(s.store.run(&chat).await.is_err());
    tokio::time::timeout(Duration::from_secs(15), async {
        while s.store.run(&chat).await.is_err() {
            tokio::time::sleep(Duration::from_millis(30)).await;
            s.chat_tick(&HashSet::new()).await.unwrap();
        }
    })
    .await
    .unwrap();
    chat
}

async fn resume_without_origin(s: &Arc<Service>, chat: &str, original: &Value) {
    use cairn_installation::runs::RunChanges;
    for wake in [false, true] {
        s.store
            .change_run(chat, RunChanges::status(RunStatus::Running))
            .await
            .unwrap();
        let run = s.store.run(chat).await.unwrap();
        s.chat_acknowledge(chat, text(&run["chatExecution"], "messageId"))
            .await
            .unwrap();
        common::set_checkpoint(
            &s.store,
            chat,
            json!({ "completed": true, "launched": true }),
        )
        .await;
        if wake {
            let client = RunClient::new(s, &run).await;
            cairn_installation::waits::schedule(
                s,
                client.token(),
                &json!({
                    "conditions": [{ "type": "delay", "seconds": 420 }],
                    "reason": "Wait",
                }),
            )
            .await
            .unwrap();
        }
        s.store
            .change_run(
                chat,
                RunChanges {
                    status: Some(RunStatus::Succeeded),
                    recovery_pending: Some(false),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        if wake {
            let mut due = s.conversation_boundary(chat).await.unwrap();
            due["wakeup"]["wakeAt"] = (cairn_installation::config::now() - 1000).into();
            s.store.save_conversation_boundary(due).await.unwrap();
        } else {
            s.chat_send(
                chat,
                json!({ "id": cairn_installation::config::id(), "text": "$review again" }),
            )
            .await
            .unwrap();
        }
        s.chat_tick(&std::collections::HashSet::new())
            .await
            .unwrap();
        let resumed = s.store.run(chat).await.unwrap();
        assert_eq!(
            resumed["status"],
            "queued",
            "{:?}",
            s.chat_detail(chat).await.unwrap()["error"]
        );
        assert_eq!(
            resumed["snapshot"]["skills"],
            original["snapshot"]["skills"]
        );
    }
}

#[tokio::test]
async fn cold_listing_can_finish_after_the_library_timeout_without_accessing_the_checkout() {
    let temp = TempDir::new().unwrap();
    let (s, client) = Box::pin(main_client(&temp)).await;
    let origin = "https://github.com/fixture/slow.git";
    let upstream = temp.path().join("upstream");
    let checkout = temp.path().join("checkout");
    std::fs::create_dir_all(upstream.join(".agents/skills/review")).unwrap();
    std::fs::write(upstream.join(".agents/skills/review/SKILL.md"), SKILL).unwrap();
    repository_git(&upstream, &["init", "-b", "main"]);
    repository_git(&upstream, &["add", ".agents"]);
    repository_git(&upstream, &["commit", "-m", "skill"]);
    repository_git(&upstream, &["config", "uploadpack.allowFilter", "true"]);
    repository_git(
        &upstream,
        &["config", "uploadpack.allowAnySHA1InWant", "true"],
    );
    std::fs::create_dir(&checkout).unwrap();
    repository_git(&checkout, &["init"]);
    repository_git(&checkout, &["remote", "add", "origin", origin]);
    std::os::unix::fs::symlink(temp.path().join("missing"), checkout.join(".agents")).unwrap();
    let project = s
        .project_fixture(json!({ "name": "Slow", "path": checkout }), None)
        .await
        .unwrap();
    let id = text(&project, "id");
    let policies = s.config.data_dir.join("project-skills");
    std::fs::create_dir_all(&policies).unwrap();
    std::fs::write(
        policies.join(format!("{id}.json")),
        json!({
            "origin": origin,
            "baseBranch": "main",
        })
        .to_string(),
    )
    .unwrap();

    // Hold the first fetch until the library has stopped waiting.
    // The local upload-pack server handles one lookup and two fetches.
    let server = s.config.home.join("server");
    std::fs::write(
        &server,
        r#"#!/bin/sh
echo call >> "$HOME/calls"
if [ "$(wc -l < "$HOME/calls")" = 2 ] || [ -e "$HOME/revoke" ]; then
  for i in $(seq 1 200); do
    [ -e "$HOME/release" ] && break
    sleep 0.1
  done
fi
exec git-upload-pack "$HOME/../upstream"
"#,
    )
    .unwrap();
    std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o700)).unwrap();
    std::fs::write(s.config.home.join(".gitconfig"), format!(
        "[url \"ssh://git@example.invalid/project\"]\n insteadOf = {origin}\n[core]\n sshCommand = '{}'\n[ssh]\n variant = ssh\n", server.display()
    )).unwrap();
    Box::pin(revoke_during_lookup(&s, id, temp.path())).await;

    let first = common::owner_api_route(&s, "GET", "/api/skills", Value::Null).await;
    std::fs::write(s.config.home.join("release"), "").unwrap();
    assert_eq!(first.unwrap()[0]["valid"], false);

    let input = json!({ "scope": id, "name": "review" });
    let second = common::owner_api_route(&s, "GET", "/api/skills", Value::Null)
        .await
        .unwrap();
    assert_eq!(second[0]["content"], SKILL);
    assert_eq!(
        std::fs::read_to_string(s.config.home.join("calls"))
            .unwrap()
            .lines()
            .count(),
        4
    );
    for internal in [false, true] {
        let invoke = client.caller(internal, &["read"]);
        let list = invoke("list_skills", json!({ "scope": id })).await;
        assert_eq!(result(&list), &second);
        let bundle = invoke("read_skill", input.clone()).await;
        assert_eq!(result(&bundle)["name"], "review");
        let archive = invoke("export_skill_archive", input.clone()).await;
        assert_eq!(result(&archive)["filename"], "review.zip");
    }
    assert!(
        std::fs::symlink_metadata(checkout.join(".agents"))
            .unwrap()
            .is_symlink()
    );
}

async fn revoke_during_lookup(s: &Arc<Service>, id: &str, root: &Path) {
    use common::{PluginStoreFixture, github};
    let github = github::Github::start(root).await;
    github.attach(s);
    let instance = github::instance(s, "Skills", "synthetic-project-secret", &[]).await;
    let home = &s.config.home;
    std::fs::write(home.join("revoke"), "").unwrap();
    let task = json!({
        "id": cairn_installation::config::id(),
        "name": "Revoked",
        "agentId": MAIN_AGENT_ID,
        "projectId": id,
        "prompt": "Review",
    });
    let service = s.clone();
    let snapshot = tokio::spawn(async move { service.snapshot(task).await });
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while !home.join("calls").exists() {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    let mut supplier = s.store.instance_fixture(&instance).await.unwrap().unwrap();
    supplier["enabled"] = false.into();
    s.store.put_instance_fixture(supplier).await.unwrap();
    std::fs::write(home.join("release"), "").unwrap();
    let error = snapshot.await.unwrap().unwrap_err();
    assert_eq!(error.status, 409, "{error}");
    assert_eq!(
        std::fs::read_to_string(home.join("calls")).unwrap(),
        "call\n"
    );
    for name in ["revoke", "calls", "release"] {
        std::fs::remove_file(home.join(name)).unwrap();
    }
}

async fn restore_with_local_changes(
    s: &Service,
    run: &Value,
    config: &cairn_installation::config::Config,
    mut prepared: Value,
) {
    let path = s.config.home.join(".agents/skills/healthy/SKILL.md");
    let (bundle, content) = s.skills.freeze(&path).await.unwrap();
    let mut added = run.clone();
    added["snapshot"]["skills"].as_array_mut().unwrap().insert(
        0,
        json!({
            "name": "healthy",
            "content": content,
            "bundle": bundle,
            "path": path,
        }),
    );

    let seeded = prepared["skills"].clone();
    for turn in [&added, run] {
        prepared = cairn_installation::execution::restore(
            turn,
            prepared,
            config,
            &RunCredentials::default(),
        )
        .await
        .unwrap();
        let plan = cairn_installation::run_output::chat_plan(
            turn,
            &prepared,
            &s.config.data_dir,
            &json!({}),
            Some("resume"),
        )
        .unwrap();
        let instructions = text(&plan, "instructions");
        if prepared["isolated"] == true {
            // An initialized guest only reimports the inbox and credentials.
            // Adding a global before the project must not shift its guest path.
            assert_eq!(prepared["backend"], "firecracker");
            assert_eq!(prepared["skills"], seeded);
            assert!(instructions.contains("/0/skills/wrapper/SKILL.md"));
            assert!(!instructions.contains("/healthy/SKILL.md"));
        } else {
            assert_eq!(instructions.contains("/healthy/SKILL.md"), turn == &added);
        }
        assert!(instructions.contains("/skills/wrapper/SKILL.md"));
        for skill in prepared["skills"].as_array().unwrap() {
            let path = Path::new(text(skill, "path"));
            let installed = if prepared["isolated"] == true {
                config
                    .data_dir
                    .join("runs")
                    .join(text(turn, "chatId"))
                    .join("home")
                    .join(path.strip_prefix("/home/node").unwrap())
            } else {
                path.to_owned()
            };
            assert_eq!(
                std::fs::read_to_string(installed).unwrap(),
                text(skill, "content")
            );
        }
    }
}
