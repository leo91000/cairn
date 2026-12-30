use super::snapshot::{MAX_BYTES, restore, validate_selection};
use std::{
    fs::{self, File},
    io::Write,
    os::unix::{
        ffi::OsStrExt,
        fs::{PermissionsExt, symlink},
    },
    path::Path,
    process::Command,
};

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(dir)
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args([
            "-c",
            "user.name=Snapshot Test",
            "-c",
            "user.email=snapshot@example.invalid",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn capture(source: &Path, output: &Path, includes: &[&str]) -> i32 {
    let paths = includes
        .iter()
        .map(|path| (*path).to_owned())
        .collect::<Vec<_>>();
    let command =
        super::source::capture_command(source.to_str().unwrap(), output.to_str().unwrap(), &paths);
    Command::new("/bin/sh")
        .args(["-c", &command])
        .output()
        .unwrap()
        .status
        .code()
        .unwrap()
}

fn capture_with_hook(project: &Path, archive: &Path, includes: &[&str], hook: &str) -> i32 {
    use base64::{Engine, engine::general_purpose::STANDARD};

    let harness = format!(
        r#"
import runpy
import sys

script, project, archive, selection = sys.argv[1:]
module = runpy.run_path(script)
{hook}
sys.argv[:] = [script, project, archive, selection]
try:
    module["main"]()
except module["Refused"] as error:
    raise SystemExit(error.args[0])
"#
    );
    Command::new("python3")
        .args(["-I", "-c", &harness])
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/delegation/capture_project.py"))
        .arg(project)
        .arg(archive)
        .arg(STANDARD.encode(includes.join("\0")))
        .status()
        .unwrap()
        .code()
        .unwrap()
}

fn seed(path: &Path, format: &str) -> String {
    fs::create_dir(path).unwrap();
    git(
        path,
        &["init", "--template=", &format!("--object-format={format}")],
    );
    for file in ["edit", "remove", "remove-staged", "mode"] {
        fs::write(path.join(file), "original").unwrap();
    }
    fs::write(path.join(".gitignore"), "ignored\n").unwrap();
    fs::write(path.join(".env.example"), "committed template").unwrap();
    fs::write(path.join(".npmrc"), "engine-strict=true").unwrap();
    let raw_reserved = std::ffi::OsStr::from_bytes(b".env.\xff");
    fs::write(path.join(raw_reserved), "committed fixture").unwrap();
    git(path, &["add", "."]);
    git(path, &["commit", "-m", "Published ancestor"]);
    let ancestor = git(path, &["rev-parse", "HEAD"]);
    fs::write(path.join("local"), "local commit").unwrap();
    git(path, &["add", "local"]);
    git(path, &["commit", "-m", "Unpushed commit"]);
    ancestor
}

#[tokio::test]
async fn copies_exact_unpushed_history_index_and_working_tree_in_both_object_formats() {
    for format in ["sha1", "sha256"] {
        let directory = tempfile::tempdir().unwrap();
        let parent = directory.path().join("parent");
        let ancestor = seed(&parent, format);
        let head = git(&parent, &["rev-parse", "HEAD"]);
        git(
            &parent,
            &["config", "test.private", "synthetic-parent-only-value"],
        );
        git(
            &parent,
            &["remote", "add", "origin", "https://example.invalid/repo"],
        );
        git(&parent, &["branch", "parent-only"]);
        fs::write(parent.join("edit"), [1, 0, 2]).unwrap();
        fs::write(parent.join("added"), "staged contents").unwrap();
        fs::write(parent.join(".env.example"), "staged template").unwrap();
        git(&parent, &["add", "added", ".env.example"]);
        fs::write(parent.join(".env.example"), "working template").unwrap();
        fs::write(parent.join("added"), "working contents").unwrap();
        fs::remove_file(parent.join("remove")).unwrap();
        git(&parent, &["rm", "remove-staged"]);
        fs::write(parent.join("remove-staged"), "untracked after deletion").unwrap();
        fs::set_permissions(parent.join("mode"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::write(parent.join("extra ' \t"), "selected").unwrap();
        fs::write(parent.join("other"), "excluded").unwrap();
        fs::write(parent.join("ignored"), "excluded").unwrap();
        fs::create_dir(parent.join(".codex")).unwrap();
        fs::write(parent.join(".codex/config.toml"), "synthetic config").unwrap();
        fs::write(parent.join(".env.local"), "synthetic private state").unwrap();
        fs::write(parent.join(".gitconfig"), "synthetic private config").unwrap();
        fs::write(parent.join(".npmrc"), "staged private settings").unwrap();
        git(&parent, &["add", ".env.local", ".gitconfig", ".npmrc"]);
        fs::write(parent.join(".npmrc"), "working private settings").unwrap();

        symlink("local", parent.join("link")).unwrap();

        // A local history rewrite must leave the child's actual ancestry alone.
        let info = parent.join(".git/info");
        fs::create_dir_all(&info).unwrap();
        fs::write(info.join("grafts"), format!("{head}\n")).unwrap();

        let archive = directory.path().join("capture");
        assert_eq!(capture(&parent, &archive, &["extra ' \t", "link"]), 0);
        // Writers in separate workspaces cannot modify the captured bytes or each other.
        fs::write(parent.join("edit"), "parent after capture").unwrap();
        let child = directory.path().join("child");
        let second = directory.path().join("second");
        let extras = vec!["extra ' \t".into(), "link".into()];
        let (first_revision, second_revision) = tokio::join!(
            restore(File::open(&archive).unwrap(), &child, extras.clone()),
            restore(File::open(&archive).unwrap(), &second, extras),
        );
        assert_eq!(first_revision.unwrap(), head);
        assert_eq!(second_revision.unwrap(), head);
        assert_eq!(git(&child, &["rev-parse", "HEAD~1"]), ancestor);
        assert_eq!(git(&child, &["show", ":added"]), "staged contents");
        assert_eq!(git(&child, &["show", ":.env.example"]), "staged template");
        assert_eq!(
            fs::read_to_string(child.join(".env.example")).unwrap(),
            "working template"
        );
        assert_eq!(git(&child, &["show", ":edit"]), "original");
        assert_eq!(fs::read(child.join("edit")).unwrap(), [1, 0, 2]);
        assert_eq!(
            fs::read_to_string(child.join("added")).unwrap(),
            "working contents"
        );
        assert_eq!(
            fs::read_to_string(child.join("extra ' \t")).unwrap(),
            "selected"
        );
        assert_eq!(
            fs::read_link(child.join("link")).unwrap(),
            Path::new("local")
        );
        assert_ne!(
            fs::metadata(child.join("mode"))
                .unwrap()
                .permissions()
                .mode()
                & 0o100,
            0
        );
        for omitted in ["remove", "remove-staged", "other", "ignored", ".codex"] {
            assert!(!child.join(omitted).exists(), "{omitted}");
        }
        assert!(!child.join(".npmrc").exists());
        assert_eq!(git(&child, &["show", ":.npmrc"]), "engine-strict=true");
        assert_eq!(git(&child, &["status", "--porcelain", "--", ".npmrc"]), "");
        let raw_reserved = std::ffi::OsStr::from_bytes(b".env.\xff");
        assert!(!child.join(raw_reserved).exists());
        let index = Command::new("git")
            .current_dir(&child)
            .args(["ls-files", "-t", "-z"])
            .output()
            .unwrap();
        assert!(index.status.success());
        assert!(
            index
                .stdout
                .split(|byte| *byte == 0)
                .any(|line| line == b"S .env.\xff")
        );
        assert_eq!(
            git(
                &child,
                &["diff", "--cached", "--name-status", "--", "remove-staged"]
            ),
            "D\tremove-staged",
        );
        for omitted in [".env.local", ".gitconfig"] {
            assert!(!child.join(omitted).exists());
            assert_eq!(git(&child, &["ls-files", "--", omitted]), "");
        }
        let private_blob = git(&parent, &["rev-parse", ":.env.local"]);
        assert!(
            !Command::new("git")
                .current_dir(&child)
                .args(["cat-file", "-e", &private_blob])
                .status()
                .unwrap()
                .success()
        );
        assert_eq!(git(&child, &["remote"]), "");
        assert_eq!(git(&child, &["for-each-ref"]), "");
        assert!(
            !fs::read_to_string(child.join(".git/config"))
                .unwrap()
                .contains("synthetic-parent-only-value")
        );
        fs::write(child.join("edit"), "child change").unwrap();
        assert_eq!(
            fs::read_to_string(parent.join("edit")).unwrap(),
            "parent after capture"
        );
        assert_eq!(fs::read(second.join("edit")).unwrap(), [1, 0, 2]);
    }
}

#[test]
fn rejects_ineligible_extra_paths_and_large_files() {
    let directory = tempfile::tempdir().unwrap();
    let parent = directory.path().join("parent");
    seed(&parent, "sha1");
    assert!(validate_selection(&["../outside".into()]).is_err());
    assert!(validate_selection(&[".git/config".into()]).is_err());
    assert!(validate_selection(&["path".into(), "path".into()]).is_err());
    fs::write(parent.join("ignored"), "ignored").unwrap();
    symlink(directory.path(), parent.join("outside")).unwrap();
    let raw_target = std::ffi::OsStr::from_bytes(b"relative-\xff");
    symlink(raw_target, parent.join("raw-link")).unwrap();
    fs::write(directory.path().join("secret"), "outside the project").unwrap();
    for file in [
        "ignored",
        "outside/secret",
        "outside",
        "raw-link",
        "missing",
        "edit",
    ] {
        let archive = directory
            .path()
            .join(format!("invalid-{}", crate::config::id()));
        assert_eq!(capture(&parent, &archive, &[file]), 23, "{file}");
    }
    File::create(parent.join("large"))
        .unwrap()
        .set_len(MAX_BYTES + 1)
        .unwrap();
    assert_eq!(
        capture(&parent, &directory.path().join("large"), &["large"]),
        21
    );
}

#[tokio::test]
async fn rejects_invalid_archive_path_before_publishing_checkout() {
    let directory = tempfile::tempdir().unwrap();
    let parent = directory.path().join("parent");
    seed(&parent, "sha1");
    let archive = directory.path().join("capture");
    assert_eq!(capture(&parent, &archive, &[]), 0);

    // Keep the Git history and selected extras valid so only the path can fail.
    let with_extra = |path: &str| {
        let mut file = tempfile::tempfile_in(directory.path()).unwrap();
        std::io::copy(&mut File::open(&archive).unwrap(), &mut file).unwrap();
        let mut writer = zip::ZipWriter::new_append(file).unwrap();
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored)
            .unix_permissions(0o644);
        writer.start_file(format!("files/{path}"), options).unwrap();
        writer.write_all(b"selected").unwrap();
        writer.finish().unwrap()
    };

    let control = directory.path().join("control");
    let valid = "ok/escape";
    restore(with_extra(valid), &control, vec![valid.into()])
        .await
        .unwrap();
    assert_eq!(fs::read(control.join(valid)).unwrap(), b"selected");

    let target = directory.path().join("child");
    let invalid = "../escape";
    assert!(
        restore(with_extra(invalid), &target, vec![invalid.into()])
            .await
            .is_err()
    );
    assert!(!target.exists());
}

#[test]
fn rejects_intent_to_add_and_accepts_the_full_path_selection_envelope() {
    let directory = tempfile::tempdir().unwrap();
    let parent = directory.path().join("parent");
    seed(&parent, "sha1");
    fs::write(parent.join("intent"), "left unstaged").unwrap();
    git(&parent, &["add", "-N", "intent"]);
    assert_eq!(capture(&parent, &directory.path().join("intent"), &[]), 26);

    let quoted = "'".repeat(250);
    let paths = (0..64)
        .map(|i| format!("{quoted}/{quoted}/{quoted}/{quoted}/{i}.txt"))
        .collect::<Vec<_>>();
    validate_selection(&paths).unwrap();
    assert!(
        super::source::capture_command("/fixture/repo", "/tmp/file", &paths).len() < 128 * 1024
    );
    for path in [
        ".ENV.local",
        ".gemini/credentials",
        ".acp/archives/program",
        ".kiro/settings/cli.json",
        ".vibe/logs/session",
    ] {
        assert!(validate_selection(&[path.into()]).is_err(), "{path}");
    }
}

#[tokio::test]
async fn reconciles_a_rolled_back_publication_without_removing_inflight_files() {
    use super::snapshot::Pending;
    use crate::{error::Error, store::Store};
    let root = tempfile::tempdir().unwrap();
    let store = Store::open(root.path()).unwrap();
    let directory = root.path().join("delegated-projects");
    fs::create_dir(&directory).unwrap();
    let seed = tempfile::NamedTempFile::new_in(&directory).unwrap();
    let other_download = tempfile::NamedTempFile::new_in(&directory).unwrap();
    let abandoned = crate::config::id();
    let abandoned_id = abandoned.clone();
    store
        .transaction(move |db| {
            Pending::new(seed, "project", "revision", &[])?.commit(db, &abandoned_id)?;
            Err::<(), _>(Error::conflict("Test: rollback after file publication."))
        })
        .await
        .unwrap_err();
    assert!(directory.join(&abandoned).exists());

    let seed = tempfile::NamedTempFile::new_in(&directory).unwrap();
    let retained = crate::config::id();
    let retained_id = retained.clone();
    store
        .transaction(move |db| {
            Pending::new(seed, "project", "revision", &["selected.txt".into()])?
                .commit(db, &retained_id)
        })
        .await
        .unwrap();
    assert!(!directory.join(abandoned).exists());
    assert!(directory.join(&retained).exists());
    assert!(other_download.path().exists());

    let visible = serde_json::json!({
        "chatId": retained,
        "delegatedProject": { "project": "project" },
    });
    let preparation = super::snapshot::preparation_run(&store, &visible)
        .await
        .unwrap();
    assert_eq!(
        preparation["delegatedProject"]["extra"],
        serde_json::json!(["selected.txt"])
    );
    assert!(visible["delegatedProject"].get("extra").is_none());
    let mut wrong_project = visible.clone();
    wrong_project["delegatedProject"]["project"] = "other".into();
    assert!(
        super::snapshot::preparation_run(&store, &wrong_project)
            .await
            .is_err()
    );
}

#[test]
fn closing_the_capture_fences_a_late_job() {
    let directory = tempfile::tempdir().unwrap();
    let parent = directory.path().join("parent");
    seed(&parent, "sha1");
    let archive = directory.path().join("late-snapshot");
    let cleanup = super::source::cleanup_command(archive.to_str().unwrap());
    assert!(
        Command::new("/bin/sh")
            .args(["-c", &cleanup])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(capture(&parent, &archive, &[]), 27);
    assert!(!archive.exists());
}

#[test]
fn repository_ignore_rules_check_exact_paths_even_for_a_large_selection() {
    let directory = tempfile::tempdir().unwrap();
    let parent = directory.path().join("parent");
    seed(&parent, "sha1");
    fs::write(parent.join(".gitignore"), ":foo\nignored/\n").unwrap();
    fs::write(parent.join(":foo"), "ignored").unwrap();
    fs::write(parent.join(":(literal)foo"), "selected").unwrap();
    assert_eq!(
        capture(
            &parent,
            &directory.path().join("literal"),
            &[":(literal)foo"]
        ),
        0,
    );
    assert_eq!(
        capture(&parent, &directory.path().join("ignored-colon"), &[":foo"]),
        23,
    );
    let part = "a".repeat(249);
    let nested = format!("ignored/{part}/{part}/{part}/{part}");
    fs::create_dir_all(parent.join(&nested)).unwrap();
    let paths = (0..64)
        .map(|i| format!("{nested}/{i:02}"))
        .collect::<Vec<_>>();
    for file in &paths {
        fs::write(parent.join(file), "ignored").unwrap();
    }
    let inputs = paths.iter().map(String::as_str).collect::<Vec<_>>();
    assert_eq!(
        capture(&parent, &directory.path().join("all-ignored"), &inputs),
        23,
    );
}

#[test]
fn rejects_an_extra_that_becomes_ignored_during_capture() {
    let directory = tempfile::tempdir().unwrap();
    let parent = directory.path().join("parent");
    seed(&parent, "sha1");
    fs::write(parent.join("extra"), "initially eligible").unwrap();
    let hook = r#"
copy = module["Snapshot"].file
def change_ignore_rule(snapshot, root, path):
    if path == b".gitignore":
        with open(".gitignore", "a", encoding="utf-8") as file:
            file.write("extra\n")
    return copy(snapshot, root, path)
module["Snapshot"].file = change_ignore_rule
"#;
    let archive = directory.path().join("changed-ignore");
    assert_eq!(capture_with_hook(&parent, &archive, &["extra"], hook), 24);
}

#[test]
fn distinguishes_git_listing_size_from_encoded_capture_size() {
    use std::process::Stdio;

    let directory = tempfile::tempdir().unwrap();
    let parent = directory.path().join("parent");
    seed(&parent, "sha1");
    let blob = git(&parent, &["rev-parse", "HEAD:edit"]);
    let mut indexing = Command::new("git")
        .current_dir(&parent)
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["update-index", "-z", "--index-info"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = indexing.stdin.take().unwrap();
    let part = "a".repeat(249);
    for index in 0..4200 {
        write!(
            input,
            "100644 {blob}\t{part}/{part}/{part}/{part}/{index}\0"
        )
        .unwrap();
    }
    drop(input);
    assert!(indexing.wait().unwrap().success());

    let archive = directory.path().join("metadata-limit");
    assert_eq!(capture(&parent, &archive, &[]), 28);
    assert!(!archive.exists());
}

#[test]
fn rejects_excessive_directory_count_before_publication() {
    let directory = tempfile::tempdir().unwrap();
    let parent = directory.path().join("parent");
    seed(&parent, "sha1");
    for relative in ["first/a/b", "second/a/b"] {
        let nested = parent.join(relative);
        fs::create_dir_all(&nested).unwrap();
        fs::write(nested.join("file"), "tracked").unwrap();
    }
    git(&parent, &["add", "first", "second"]);
    let hook = r#"module["Snapshot"].file.__globals__["MAX_DIRECTORIES"] = 6"#;
    let archive = directory.path().join("too-many-directories");
    assert_eq!(capture_with_hook(&parent, &archive, &[], hook), 29);
}

#[test]
fn rejects_an_invalid_archive_directory_before_parsing_entries() {
    use super::snapshot::archive_entries;
    use std::io::{Seek, SeekFrom};

    let mut file = tempfile::tempfile().unwrap();
    // The terminal record announces more entries than the capture format allows.
    let mut end = [0; 22];
    end[..4].copy_from_slice(b"PK\x05\x06");
    let count = 20_005u16.to_le_bytes();
    end[8..10].copy_from_slice(&count);
    end[10..12].copy_from_slice(&count);
    end[16..20].copy_from_slice(&4u32.to_le_bytes());
    file.write_all(b"stub").unwrap();
    file.write_all(&end).unwrap();
    assert!(archive_entries(&mut file).is_err());

    // Even an admissible count must match complete central-directory records.
    let count = 3u16.to_le_bytes();
    file.seek(SeekFrom::Start(4)).unwrap();
    end[8..10].copy_from_slice(&count);
    end[10..12].copy_from_slice(&count);
    file.write_all(&end).unwrap();
    assert!(archive_entries(&mut file).is_err());
}

#[test]
fn head_named_files_keep_their_literal_untracked_identity() {
    let directory = tempfile::tempdir().unwrap();
    let parent = directory.path().join("parent");
    seed(&parent, "sha1");
    let head = git(&parent, &["rev-parse", "HEAD"]);
    fs::write(parent.join(&head), "untracked contents").unwrap();
    let omitted = directory.path().join("omitted");
    let selected = directory.path().join("selected");

    assert_eq!(capture(&parent, &omitted, &[]), 0);
    assert_eq!(capture(&parent, &selected, &[&head]), 0);
    let name = format!("files/{head}");
    assert!(
        zip::ZipArchive::new(File::open(omitted).unwrap())
            .unwrap()
            .by_name(&name)
            .is_err()
    );
    assert!(
        zip::ZipArchive::new(File::open(selected).unwrap())
            .unwrap()
            .by_name(&name)
            .is_ok()
    );
}

#[test]
fn rejects_staged_replacement_of_a_directory_with_a_reserved_head_entry() {
    let directory = tempfile::tempdir().unwrap();
    let parent = directory.path().join("parent");
    seed(&parent, "sha1");
    let group = parent.join("group");
    fs::create_dir(&group).unwrap();
    fs::write(group.join(".npmrc"), "committed settings").unwrap();
    git(&parent, &["add", "group"]);
    git(&parent, &["commit", "-m", "Record nested settings"]);
    fs::remove_dir_all(&group).unwrap();
    fs::write(&group, "replacement file").unwrap();
    git(&parent, &["add", "-A", "--", "group"]);
    assert_eq!(
        capture(&parent, &directory.path().join("conflict"), &[]),
        30
    );
}

#[tokio::test]
async fn publishing_a_capture_rechecks_the_prospective_targets_remote_ancestry() {
    use crate::{
        capabilities::plugin_packages::Authority, config::MAIN_AGENT_ID,
        plugin_grant_fixture::Fixture, validation::text,
    };
    use std::sync::atomic::Ordering;

    let (f, bearer) = Fixture::delegated_manager().await;
    let child =
        f.s.store
            .read(move |db| crate::project_workspaces::authorize_in(db, &bearer))
            .await
            .unwrap();
    let target = text(&child["snapshot"]["agent"], "id");
    let before = super::authorize_target(&f.s, Authority::default(), MAIN_AGENT_ID, target)
        .await
        .unwrap();

    f.moved_parent.store(true, Ordering::SeqCst);
    // The local guard still passes. Only resolving the proposed edge observes the move.
    before.recheck(&f.s).await.unwrap();
    assert!(
        super::authorize_target(&f.s, before, MAIN_AGENT_ID, target)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn shallow_capture_keeps_local_history_and_only_reachable_boundaries_offline() {
    for format in ["sha1", "sha256"] {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let remote = root.join("remote");
        let ancestor = seed(&remote, format);
        let boundary = git(&remote, &["rev-parse", "HEAD"]);
        git(
            root,
            &["clone", "--no-local", "--depth=1", "remote", "parent"],
        );
        let parent = root.join("parent");
        git(&parent, &["fetch", "--depth=1", "origin", &ancestor]);
        fs::remove_dir_all(remote).unwrap();
        fs::write(parent.join("edit"), "unpushed").unwrap();
        git(&parent, &["commit", "-am", "local"]);
        let head = git(&parent, &["rev-parse", "HEAD"]);
        fs::write(parent.join("edit"), "staged").unwrap();
        git(&parent, &["add", "edit"]);
        fs::write(parent.join("edit"), "working").unwrap();
        fs::write(parent.join("extra"), "selected").unwrap();

        let archive = root.join("capture");
        assert_eq!(capture(&parent, &archive, &["extra"]), 0);
        let child = root.join("child");
        let restored = restore(File::open(archive).unwrap(), &child, vec!["extra".into()])
            .await
            .unwrap();
        assert_eq!(restored, head);
        assert_eq!(git(&child, &["rev-parse", "HEAD^"]), boundary);
        assert_eq!(git(&child, &["rev-list", "--count", "HEAD"]), "2");
        assert_eq!(
            fs::read_to_string(child.join(".git/shallow")).unwrap(),
            format!("{boundary}\n")
        );
        assert_eq!(git(&child, &["show", ":edit"]), "staged");
        assert_eq!(fs::read_to_string(child.join("edit")).unwrap(), "working");
        assert_eq!(fs::read_to_string(child.join("extra")).unwrap(), "selected");
        assert_eq!(git(&child, &["remote"]), "");
        git(&child, &["fsck", "--strict"]);
    }
}

#[tokio::test]
async fn comparison_trial_withholds_live_plugin_tools_commands_and_run_credentials() {
    use crate::{
        config::MAIN_AGENT_ID,
        plugin_grant_fixture::Fixture,
        plugins::{agents, run_credentials},
        runs::RunChanges,
    };
    use serde_json::json;
    use std::sync::atomic::Ordering;

    let fixture = Fixture::new().await;
    let s = &fixture.s;
    let current = fixture.api("GET", json!({})).await.unwrap();
    fixture
        .api(
            "PUT",
            json!({
                "agentId": MAIN_AGENT_ID,
                "revision": current["revision"],
                "grants": [{
                    "instanceId": fixture.instance,
                    "access": { "type": "full" },
                }],
                "runCredentialInstances": [fixture.instance],
            }),
        )
        .await
        .unwrap();
    let mut run = s.store.run(&fixture.run).await.unwrap();
    let credentials = run_credentials::for_execution(s, &run, &[]).await.unwrap();
    assert!(!credentials.files.is_empty());
    assert!(!agents::tools(s, &fixture.bearer).await.unwrap().is_empty());

    super::comparison::restrict(&mut run);
    s.store
        .change_run(
            &fixture.run,
            RunChanges::snapshot(serde_json::from_value(run["snapshot"].clone()).unwrap()),
        )
        .await
        .unwrap();
    let trial = s.store.run(&fixture.run).await.unwrap();
    let credentials = run_credentials::for_execution(s, &trial, &[])
        .await
        .unwrap();
    assert_eq!(credentials, run_credentials::RunCredentials::default());
    assert!(agents::tools(s, &fixture.bearer).await.unwrap().is_empty());
    assert_eq!(
        agents::command(s, &fixture.bearer, &json!({ "help": true }))
            .await
            .unwrap_err()
            .status,
        403
    );
    let attempts = fixture.posts.load(Ordering::SeqCst);
    let blocked = agents::call_tool(
        s,
        &fixture.bearer,
        "grant_probe_post",
        &json!({
            "channel": "support",
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(blocked.status, 403);
    assert_eq!(fixture.posts.load(Ordering::SeqCst), attempts);
    s.shutdown.cancel();
}
