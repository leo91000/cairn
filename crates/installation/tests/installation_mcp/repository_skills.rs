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
    write("skills/test/SKILL.md", &SKILL.replace("review", "test"));
    write("references/guide.md", "old");
    write("lib/helper", "lib");
    write("scripts/check", "#!/bin/sh");
    write("scripts/.secret", "private");
    std::fs::set_permissions(
        root.join("scripts/check"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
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
    }
}
