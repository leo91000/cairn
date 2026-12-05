use super::snapshot::{MAX_BYTES, restore, validate_selection};
use std::{
    fs::{self, File},
    io::Write,
    os::unix::fs::{PermissionsExt, symlink},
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
    Command::new("python3")
        .args(["-I", "-c", include_str!("capture_project.py")])
        .arg(source)
        .arg(output)
        .arg(serde_json::to_string(includes).unwrap())
        .output()
        .unwrap()
        .status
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
        git(&parent, &["add", "added"]);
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
        symlink("local", parent.join("link")).unwrap();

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
    fs::write(directory.path().join("secret"), "outside the project").unwrap();
    for file in ["ignored", "outside/secret", "outside", "missing", "edit"] {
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
async fn rejects_invalid_archive_before_creating_checkout() {
    let directory = tempfile::tempdir().unwrap();
    let file = tempfile::tempfile_in(directory.path()).unwrap();
    let mut writer = zip::ZipWriter::new(file);
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in [
        ("head", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        ("index", ""),
        ("history.pack", ""),
        ("files/../escape", "bad"),
    ] {
        writer.start_file(name, options).unwrap();
        writer.write_all(bytes.as_bytes()).unwrap();
    }
    let file = writer.finish().unwrap();
    let target = directory.path().join("child");
    assert!(restore(file, &target, vec![]).await.is_err());
    assert!(!target.exists());
    assert!(!directory.path().join("escape").exists());
}
