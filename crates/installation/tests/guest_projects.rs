//! Run as root in a disposable mount namespace; never mount over the host's state.
use cairn_installation::microvm::projects;
use std::{
    os::unix::fs::{DirBuilderExt, PermissionsExt},
    path::Path,
    process::Stdio,
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
};

/// Watches `<root>/project` as an unprivileged user until `<root>/done` exists:
/// the project must never be writable and must only ever show complete data.
const OBSERVER: &str = r"
import errno, os, pathlib, sys, time
root = pathlib.Path(sys.argv[1]); target = root / 'project'
print('ready', flush=True)
seen = False
while not (root / 'done').exists():
    try:
        fd = os.open(target / 'changed', os.O_CREAT | os.O_WRONLY, 0o600)
    except OSError as e:
        assert e.errno in (errno.ENOENT, errno.EACCES, errno.EROFS), e
    else:
        os.close(fd)
        raise AssertionError('read-only project was writable during publication')
    if (target / 'sentinel').exists():
        assert (target / 'sentinel').read_text() == 'complete data'
        seen = True
    time.sleep(0.001)
assert seen, 'published data never became readable'
";

async fn unmount(target: &Path) {
    assert!(
        Command::new("umount")
            .arg(target)
            .status()
            .await
            .unwrap()
            .success()
    );
}

async fn mount_overlay(root: &Path, lower: &Path) {
    let upper = root.join("upper");
    let work = root.join("work");
    let options = format!(
        "lowerdir={},upperdir={},workdir={},xino=off",
        lower.display(),
        upper.display(),
        work.display()
    );
    assert!(
        Command::new("mount")
            .args(["-t", "overlay", "overlay", "-o", &options])
            .arg(root.join("overlay"))
            .status()
            .await
            .unwrap()
            .success()
    );
}

fn assert_read_only(directory: &Path) {
    assert_eq!(
        std::fs::write(directory.join("changed"), "no")
            .unwrap_err()
            .raw_os_error(),
        Some(libc::EROFS)
    );
}

fn assert_complete(target: &Path) {
    assert_eq!(
        std::fs::read_to_string(target.join("sentinel")).unwrap(),
        "complete data"
    );
}

const RECORDS: &str = "/var/lib/cairn/projects";

fn record_path(target: &Path) -> std::path::PathBuf {
    Path::new(RECORDS).join(cairn_installation::auth::hex_digest(
        &target.to_string_lossy(),
    ))
}

fn assert_private_namespace() {
    assert_eq!(unsafe { libc::geteuid() }, 0);
    assert_eq!(
        std::env::var("CAIRN_PROJECT_MOUNT_TEST").as_deref(),
        Ok("1")
    );
}

#[tokio::test]
#[ignore = "requires root and a private mount namespace with isolated /var/lib"]
async fn read_only_publication_never_exposes_writable_data_and_recovers_after_restart() {
    assert_private_namespace();
    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    let target = path.join("project");
    let private = path.join(format!(
        ".cairn-import-{}",
        cairn_installation::auth::hex_digest(&target.to_string_lossy())
    ));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&private)
        .unwrap();
    let source = private.join("content");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("sentinel"), "complete data").unwrap();
    std::os::unix::fs::chown(&source, Some(1000), Some(1000)).unwrap();
    let mut child = Command::new("setpriv")
        .args([
            "--reuid=1000",
            "--regid=1000",
            "--clear-groups",
            "python3",
            "-c",
            OBSERVER,
        ])
        .arg(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    output.read_line(&mut line).await.unwrap();
    assert_eq!(line.trim(), "ready");
    projects::publish(&source, &target, true).await.unwrap();
    tokio::time::sleep(Duration::from_millis(30)).await;
    std::fs::write(path.join("done"), "1").unwrap();
    let result = child.wait_with_output().await.unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(!source.join("changed").exists());

    // A still-mounted legacy publication establishes the source identity.
    let policy = record_path(&target);
    let mut legacy: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&policy).unwrap()).unwrap();
    legacy.as_object_mut().unwrap().remove("sourceId");
    let legacy = serde_json::to_vec(&legacy).unwrap();
    std::fs::write(&policy, &legacy).unwrap();
    projects::restore().await.unwrap();
    let verified = std::fs::read(&policy).unwrap();
    assert_ne!(verified, legacy);

    // Loss of the mount also loses that proof for an unverified legacy record.
    unmount(&target).await;
    std::fs::write(&policy, &legacy).unwrap();
    projects::restore().await.unwrap();
    assert!(!target.join("sentinel").exists());
    assert!(projects::reopen(&target, false).await.is_err());

    // A verified publication can restore the view even with no placeholder.
    std::fs::write(&policy, &verified).unwrap();
    std::fs::remove_dir(&target).unwrap();
    assert!(projects::reopen(&target, true).await.unwrap());
    assert_complete(&target);
    assert_read_only(&target);
    unmount(&target).await;
    projects::restore().await.unwrap();
    assert_complete(&target);
    assert_read_only(&target);
    unmount(&target).await;
    // An explicit writable policy still reconstructs the retained backing data.
    assert!(projects::reopen(&target, false).await.unwrap());
    std::fs::write(target.join("changed"), "authorized").unwrap();
    assert_eq!(
        std::fs::read_to_string(source.join("changed")).unwrap(),
        "authorized"
    );
    unmount(&target).await;
    std::fs::remove_file(record_path(&target)).unwrap();
}

#[tokio::test]
#[ignore = "requires root and a private mount namespace with isolated /var/lib"]
async fn writable_publication_preserves_data_and_replays_committed_restrictions() {
    assert_private_namespace();
    let root = tempfile::tempdir().unwrap();
    let lower = tempfile::tempdir_in("/var/lib").unwrap();
    // The guest uses different devices for the base and retained overlay.
    for subdir in ["upper", "work", "overlay"] {
        std::fs::create_dir(root.path().join(subdir)).unwrap();
    }
    mount_overlay(root.path(), lower.path()).await;
    let overlay = root.path().join("overlay");
    let path = overlay.as_path();
    let private = path.join("private");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&private)
        .unwrap();
    let source = private.join("content");
    std::fs::create_dir(&source).unwrap();
    std::fs::write(source.join("sentinel"), "complete data").unwrap();
    let workspace = path.join("workspace");
    std::fs::create_dir(&workspace).unwrap();
    let target = workspace.join("project");

    projects::publish(&source, &target, false).await.unwrap();
    assert_complete(&target);
    std::fs::write(target.join("before-narrow"), "retained").unwrap();

    let moved = path.join("moved");
    unmount(&target).await;
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o500)).unwrap();
    assert!(projects::reopen(&target, false).await.unwrap());
    assert_complete(&target);
    unmount(&target).await;
    std::fs::rename(&target, &moved).unwrap();
    // Healthy source-backed data can recreate a lost mountpoint.
    assert!(projects::reopen(&target, false).await.unwrap());
    assert_complete(&target);
    unmount(&target).await;
    std::fs::remove_dir(&target).unwrap();
    std::fs::create_dir(&target).unwrap();
    assert!(projects::reopen(&target, true).await.is_err());
    assert!(projects::reopen(&target, false).await.is_err());
    std::fs::remove_dir(&target).unwrap();
    std::os::unix::fs::symlink(&moved, &target).unwrap();
    assert!(projects::reopen(&target, true).await.is_err());
    std::fs::remove_file(&target).unwrap();
    std::fs::rename(&moved, &target).unwrap();

    // A real directory with the same pathname cannot replace the saved backing.
    let saved_source = private.join("saved-content");
    std::fs::rename(&source, &saved_source).unwrap();
    std::fs::create_dir(&source).unwrap();
    assert!(projects::reopen(&target, false).await.is_err());
    assert!(projects::reopen(&target, true).await.is_err());
    std::fs::remove_dir(&source).unwrap();
    std::fs::rename(&saved_source, &source).unwrap();

    let records = Path::new(RECORDS);
    let policy = record_path(&target);
    // A resumed read-only plan also carries the existing project as an
    // import. The project must mount its source before any generic bind.
    let static_import = path.join("static-import");
    std::fs::create_dir(&static_import).unwrap();
    let nested_static = target.join("nested-static");
    std::fs::create_dir(source.join("nested-static")).unwrap();
    let unlisted_source = private.join("unlisted-content");
    let unlisted_project = workspace.join("unlisted-project");
    std::fs::create_dir(&unlisted_source).unwrap();
    std::fs::write(unlisted_source.join("sentinel"), "complete data").unwrap();
    projects::publish(&unlisted_source, &unlisted_project, false)
        .await
        .unwrap();
    unmount(&unlisted_project).await;
    std::fs::remove_dir(&unlisted_project).unwrap();
    let nested_source = private.join("nested-content");
    let nested_project = target.join("nested-project");
    std::fs::create_dir(&nested_source).unwrap();
    std::fs::write(nested_source.join("sentinel"), "complete data").unwrap();
    assert!(projects::reopen(&target, false).await.unwrap());
    projects::publish(&nested_source, &nested_project, false)
        .await
        .unwrap();
    projects::restore_for_plan(
        &[(target.as_path(), true), (nested_project.as_path(), false)],
        false,
    )
    .await
    .unwrap();
    assert_read_only(&target);
    assert_read_only(&nested_project);
    // The live parent's persisted policy also applies to an explicit reopen.
    assert!(projects::reopen(&nested_project, false).await.unwrap());
    assert_read_only(&nested_project);

    let new_source = private.join("new-child");
    let new_project = target.join("new-project");
    std::fs::create_dir(&new_source).unwrap();
    std::fs::write(new_source.join("sentinel"), "complete data").unwrap();
    projects::publish(&new_source, &new_project, false)
        .await
        .unwrap();
    assert_complete(&new_project);
    assert_read_only(&new_project);
    unmount(&new_project).await;
    std::fs::remove_file(record_path(&new_project)).unwrap();

    unmount(&nested_project).await;
    // The record may have reached disk before its placeholder did.
    std::fs::remove_dir(source.join("nested-project")).unwrap();
    unmount(&target).await;
    unmount(&unlisted_project).await;

    let equivalent_target = target.join(".");
    projects::restore_for_plan(
        &[
            (equivalent_target.as_path(), true),
            (static_import.as_path(), true),
            (nested_static.as_path(), true),
            (nested_project.as_path(), false),
            (workspace.as_path(), true),
        ],
        false,
    )
    .await
    .unwrap();
    assert_complete(&target);
    assert_read_only(&target);
    assert_read_only(&static_import);
    assert_read_only(&nested_static);
    assert_complete(&nested_project);
    assert_read_only(&nested_project);
    assert_complete(&unlisted_project);
    assert_read_only(&unlisted_project);
    unmount(&static_import).await;
    unmount(&nested_static).await;
    unmount(&nested_project).await;
    unmount(&unlisted_project).await;
    unmount(&target).await;
    unmount(&workspace).await;
    std::fs::remove_file(record_path(&unlisted_project)).unwrap();
    std::fs::remove_file(record_path(&nested_project)).unwrap();
    projects::restore().await.unwrap();
    let restrictive_record = std::fs::read(&policy).unwrap();
    assert_read_only(&target);

    // Recreate the guest's data overlay and replay the restrictive record.
    unmount(&target).await;
    unmount(&overlay).await;
    mount_overlay(root.path(), lower.path()).await;
    std::fs::write(records.join(".incomplete.tmp"), "{").unwrap();
    projects::restore().await.unwrap();
    assert_read_only(&target);
    assert_complete(&target);
    assert_eq!(
        std::fs::read_to_string(target.join("before-narrow")).unwrap(),
        "retained"
    );

    assert!(projects::reopen(&target, false).await.unwrap());
    let mut writer = std::fs::File::create(target.join("changed")).unwrap();
    assert!(projects::reopen(&target, false).await.unwrap());
    std::io::Write::write_all(&mut writer, b"authorized").unwrap();
    drop(writer);
    let writable_record = std::fs::read(&policy).unwrap();

    // A boot can see the durable restrictive fallback if the grant's final
    // rename was lost. When the grant survives, replay leaves the data writable.
    unmount(&target).await;
    std::fs::write(&policy, &restrictive_record).unwrap();
    projects::restore().await.unwrap();
    assert_read_only(&target);
    assert_eq!(
        std::fs::read_to_string(target.join("changed")).unwrap(),
        "authorized"
    );
    std::fs::write(&policy, &writable_record).unwrap();
    projects::restore().await.unwrap();
    assert_read_only(&target);
    unmount(&target).await;
    projects::restore().await.unwrap();
    std::fs::write(target.join("changed"), "still writable").unwrap();

    let foreign = path.join("foreign");
    std::fs::create_dir(&foreign).unwrap();
    let nested = target.join("nested");
    std::fs::create_dir(&nested).unwrap();
    assert!(
        Command::new("mount")
            .arg("--bind")
            .arg(&foreign)
            .arg(&nested)
            .status()
            .await
            .unwrap()
            .success()
    );
    let error = projects::reopen(&target, true).await.unwrap_err();
    assert!(error.message.contains("nested project mount"));
    std::fs::write(nested.join("kept-writable"), "foreign data").unwrap();
    unmount(&nested).await;

    // A foreign mount must never be remounted writable, even if the record
    // names a project that was previously published at this same pathname.
    unmount(&target).await;
    assert!(
        Command::new("mount")
            .arg("--bind")
            .arg(&foreign)
            .arg(&target)
            .status()
            .await
            .unwrap()
            .success()
    );
    assert!(
        projects::restore_for_plan(&[(target.as_path(), true)], true)
            .await
            .is_err()
    );
    assert!(
        projects::restore_for_plan(&[(target.as_path(), false)], false)
            .await
            .is_err()
    );
    assert!(
        projects::restore_for_plan(&[(workspace.as_path(), true)], false)
            .await
            .is_err()
    );
    std::fs::write(target.join("untouched"), "foreign mount").unwrap();
    assert_eq!(
        std::fs::read_to_string(foreign.join("untouched")).unwrap(),
        "foreign mount"
    );
    assert!(
        Command::new("mount")
            .args(["-o", "remount,bind,ro"])
            .arg(&target)
            .status()
            .await
            .unwrap()
            .success()
    );
    assert!(projects::reopen(&target, false).await.is_err());
    assert_read_only(&target);
    unmount(&target).await;

    // A missing restrictive backing directory must not block unrelated work.
    std::fs::write(&policy, &restrictive_record).unwrap();
    std::fs::rename(&source, &saved_source).unwrap();
    projects::restore().await.unwrap();
    assert!(!target.join("sentinel").exists());
    std::fs::rename(&saved_source, &source).unwrap();
    std::fs::remove_file(&policy).unwrap();

    // Older direct publications keep working writable without a mount change.
    let legacy_workspace = path.join("legacy-workspace");
    std::fs::create_dir(&legacy_workspace).unwrap();
    let legacy_target = legacy_workspace.join("legacy-project");
    let legacy_record = record_path(&legacy_target);
    let legacy = serde_json::json!({"path": legacy_target, "readOnly": false});
    std::fs::write(&legacy_record, serde_json::to_vec(&legacy).unwrap()).unwrap();
    std::fs::create_dir(&legacy_target).unwrap();
    assert!(projects::reopen(&legacy_target, false).await.unwrap());
    projects::restore_for_plan(&[(&legacy_target, false)], false)
        .await
        .unwrap();
    assert!(projects::reopen(&legacy_target, true).await.is_err());
    std::fs::write(legacy_target.join("sentinel"), "complete data").unwrap();
    projects::restore_for_plan(
        &[(legacy_workspace.as_path(), true), (&legacy_target, false)],
        false,
    )
    .await
    .unwrap();
    assert_complete(&legacy_target);
    assert_read_only(&legacy_target);
    assert!(projects::reopen(&legacy_target, true).await.unwrap());
    unmount(&legacy_workspace).await;
    projects::restore_for_plan(&[(legacy_workspace.as_path(), true)], false)
        .await
        .unwrap();
    assert_read_only(&legacy_target);
    unmount(&legacy_workspace).await;

    assert!(
        Command::new("mount")
            .arg("--bind")
            .arg(&foreign)
            .arg(&legacy_target)
            .status()
            .await
            .unwrap()
            .success()
    );
    assert!(projects::reopen(&legacy_target, false).await.is_err());
    unmount(&legacy_target).await;
    std::fs::rename(&legacy_target, &moved).unwrap();
    assert!(projects::reopen(&legacy_target, false).await.is_err());
    std::fs::write(&legacy_target, "not a directory").unwrap();
    assert!(projects::reopen(&legacy_target, false).await.is_err());
    std::fs::remove_file(&legacy_target).unwrap();
    std::fs::remove_file(&legacy_record).unwrap();
    unmount(&overlay).await;
}

#[tokio::test]
#[ignore = "requires root and a private mount namespace with isolated /var/lib"]
async fn policy_persistence_restrictive_retry_requires_durability() {
    assert_private_namespace();
    let root = tempfile::tempdir().unwrap();
    let private = root.path().join("private");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&private)
        .unwrap();
    let source = private.join("content");
    std::fs::create_dir(&source).unwrap();
    let target = root.path().join("project");
    projects::publish(&source, &target, false).await.unwrap();

    // Allow create and rename but refuse the read open used to fsync the
    // policy directory. The launcher drops root's DAC bypass capabilities.
    let records = Path::new(RECORDS);
    let policy = record_path(&target);
    std::fs::set_permissions(records, std::fs::Permissions::from_mode(0o311)).unwrap();
    assert_eq!(
        std::fs::File::open(records).unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert!(projects::reopen(&target, true).await.is_err());
    let restrictive_record = std::fs::read(&policy).unwrap();
    let decoded: serde_json::Value = serde_json::from_slice(&restrictive_record).unwrap();
    assert_eq!(decoded["readOnly"], true);
    assert_read_only(&target);
    assert!(projects::reopen(&target, true).await.is_err());
    assert!(projects::reopen(&target, false).await.is_err());
    assert_read_only(&target);
    assert_eq!(std::fs::read(&policy).unwrap(), restrictive_record);

    std::fs::set_permissions(records, std::fs::Permissions::from_mode(0o511)).unwrap();
    assert!(projects::reopen(&target, false).await.is_err());
    assert_read_only(&target);

    std::fs::set_permissions(records, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(projects::reopen(&target, true).await.unwrap());
    assert_read_only(&target);
    assert!(projects::reopen(&target, false).await.unwrap());
    std::fs::write(target.join("changed"), "authorized").unwrap();
    unmount(&target).await;
    std::fs::remove_file(policy).unwrap();
}

#[tokio::test]
#[ignore = "requires root and a private mount namespace with isolated /var/lib"]
async fn policy_persistence_failed_initial_commit_keeps_staged_data_recoverable() {
    assert_private_namespace();
    let root = tempfile::tempdir().unwrap();
    let private = root.path().join("private");
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&private)
        .unwrap();
    let records = Path::new(RECORDS);
    std::fs::create_dir_all(records).unwrap();

    for restricted in [false, true] {
        let source = private.join(format!("source-{restricted}"));
        let target = root.path().join(format!("target-{restricted}"));
        std::fs::create_dir(&source).unwrap();
        std::fs::write(source.join("sentinel"), "complete data").unwrap();

        std::fs::set_permissions(records, std::fs::Permissions::from_mode(0o311)).unwrap();
        assert!(
            projects::publish(&source, &target, restricted)
                .await
                .is_err()
        );
        assert!(!target.exists());
        assert_complete(&source);
        assert!(record_path(&target).exists());
        assert!(projects::reopen(&target, restricted).await.is_err());
        assert!(!target.exists());
        assert_complete(&source);

        // A retained guest can read the policy again before reboot. A
        // readable record alone must not publish the view if sync still fails.
        std::fs::set_permissions(records, std::fs::Permissions::from_mode(0o755)).unwrap();
        let parent = records.parent().unwrap();
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o311)).unwrap();
        assert!(std::fs::read_dir(records).is_ok());
        let reply = projects::restore().await;
        std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(reply.is_err());
        assert!(!target.exists());

        assert!(projects::reopen(&target, restricted).await.unwrap());
        assert_complete(&target);
        if restricted {
            assert_read_only(&target);
        } else {
            std::fs::write(target.join("changed"), "authorized").unwrap();
            assert_eq!(
                std::fs::read_to_string(source.join("changed")).unwrap(),
                "authorized"
            );
        }
        unmount(&target).await;
        std::fs::remove_file(record_path(&target)).unwrap();
    }
}
