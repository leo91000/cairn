use super::*;
use crate::{config::Config, execution, plugins::run_credentials::RunCredentials};
use serde_json::json;
use std::{os::unix::fs::MetadataExt, process::Command, sync::Arc};

struct Fixture {
    root: tempfile::TempDir,
    s: Arc<Service>,
    project: Value,
}

struct Prepared {
    run: Value,
    value: Value,
    project_root: PathBuf,
}

fn git(directory: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(["-c", "user.name=Fixture"])
        .args(["-c", "user.email=fixture@example.invalid"])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

impl Fixture {
    /// A remote project whose current revision is already in the shared cache.
    async fn new() -> Self {
        let fixture = Self::cold().await;
        let warm = fixture.prepare("firecracker").await;
        assert!(warm.tree(&fixture).join("file").exists());
        fixture
    }

    async fn cold() -> Self {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home/.codex");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(home.join("cairn-managed-auth"), "1").unwrap();
        let config: Config = serde_json::from_value(json!({
            "dataDir": root.path().join("data"), "home": root.path().join("home"),
            "workspaceRoots": [root.path()], "publicUrl": "http://localhost:4310",
            "host": "127.0.0.1", "port": 0, "codexBin": "unused", "concurrency": 1,
            "logger": false, "workerEnabled": false, "runnerUrl": "",
        }))
        .unwrap();
        let origin = root.path().join("origin");
        std::fs::create_dir_all(origin.join(".codex")).unwrap();
        git(&origin, &["init", "-q", "-b", "main"]);
        std::fs::write(origin.join("file"), "seed").unwrap();
        std::fs::write(origin.join(".codex/config.toml"), "repository state").unwrap();
        git(&origin, &["add", "."]);
        git(&origin, &["commit", "-qm", "seed"]);
        git(
            root.path(),
            &["clone", "-q", origin.to_str().unwrap(), "source"],
        );
        let project = json!({
            "id": crate::config::id(),
            "path": root.path().join("source"),
            "sourceMode": "remote",
            "baseBranch": "main",
        });
        let s = Service::new(config).await.unwrap();
        Self { root, s, project }
    }

    async fn try_prepare(&self, backend: &str) -> Result<Prepared> {
        let mut run = json!({
            "chatId": crate::config::id(),
            "snapshot": {
                "agent": {
                    "provider": "codex",
                    "access": { "backend": backend, "sandbox": "workspace-write", "nodes": null },
                },
                "projects": [self.project],
                "task": { "projectId": self.project["id"] },
                "skills": [],
            },
        });
        let generation = crate::config::id();
        let prepared = execution::prepare_execution(
            &run,
            &self.s.config,
            &RunCredentials::default(),
            None,
            Some(&generation),
        )
        .await?;
        let value = serde_json::to_value(prepared)?;
        run["workspaces"] = value["workspaces"].clone();
        let project_root = PathBuf::from(text(&value, "projectRoot"));
        Ok(Prepared {
            run,
            value,
            project_root,
        })
    }

    async fn prepare(&self, backend: &str) -> Prepared {
        self.try_prepare(backend).await.unwrap()
    }

    fn id(&self) -> &str {
        text(&self.project, "id")
    }

    fn cache(&self) -> PathBuf {
        self.s.config.data_dir.join("project-archives")
    }

    fn zip(&self) -> PathBuf {
        std::fs::read_dir(self.cache())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.extension().is_some_and(|extension| extension == "zip"))
            .unwrap()
    }

    async fn offered(&self, prepared: &Prepared) -> Option<Vec<Archive>> {
        super::super::run_archives(
            &self.s,
            &prepared.run,
            prepared.project_root.parent().unwrap(),
            &prepared.value,
        )
        .await
        .unwrap()
    }

    async fn served(&self, prepared: &Prepared, hash: &str) -> Vec<u8> {
        let response = super::super::serve_run(
            &self.s,
            &prepared.run,
            prepared.project_root.parent().unwrap(),
            &prepared.value,
            &json!({ "projectId": self.id(), "hash": hash }),
        )
        .await
        .unwrap();
        axum::body::to_bytes(response.into_body(), 1 << 30)
            .await
            .unwrap()
            .to_vec()
    }

    async fn materialize(&self, prepared: &Prepared) -> Result<()> {
        materialize(
            &self.s,
            text(&prepared.run, "chatId"),
            &prepared.project_root,
            self.id(),
        )
        .await
    }

    async fn restore(&self, prepared: &Prepared) -> Result<Value> {
        execution::restore(
            &prepared.run,
            prepared.value.clone(),
            &self.s.config,
            &RunCredentials::default(),
        )
        .await
    }
}

impl Prepared {
    fn tree(&self, fixture: &Fixture) -> PathBuf {
        self.project_root.join(fixture.id())
    }

    fn pin(&self, fixture: &Fixture) -> Pin {
        Pin::new(&self.project_root, fixture.id()).unwrap()
    }

    fn assert_pinned(&self, fixture: &Fixture) {
        assert!(!self.tree(fixture).exists());
        assert!(pinned(&self.project_root, fixture.id()).unwrap().is_some());
    }

    fn assert_expanded(&self, fixture: &Fixture) {
        assert_eq!(
            std::fs::read_to_string(self.tree(fixture).join("file")).unwrap(),
            "seed"
        );
        assert!(!self.project_root.join(PINS).exists());
    }
}

#[tokio::test]
async fn warm_native_starts_link_the_archive_and_other_backends_expand_it() {
    let fixture = Fixture::new().await;
    let head = git(&fixture.root.path().join("origin"), &["rev-parse", "HEAD"]);
    for backend in ["native", "auto"] {
        let prepared = fixture.prepare(backend).await;
        prepared.assert_pinned(&fixture);
        assert_eq!(prepared.value["workspaces"][0]["revision"], head);
        assert_eq!(prepared.value["workspaces"][0]["kind"], "clone");
        assert_eq!(
            prepared.value["cwd"],
            json!(prepared.tree(&fixture)),
            "the node resolves the working directory from the plan"
        );
        assert!(
            prepared.value["mounts"]
                .as_array()
                .unwrap()
                .iter()
                .all(|mount| !text(mount, "target").ends_with(".codex"))
        );

        let pin = std::fs::metadata(prepared.pin(&fixture).archive()).unwrap();
        let cached = std::fs::metadata(fixture.zip()).unwrap();
        assert_eq!((pin.dev(), pin.ino()), (cached.dev(), cached.ino()));
    }
    fixture
        .prepare("firecracker")
        .await
        .assert_expanded(&fixture);
    fixture.s.shutdown.cancel();
}

#[tokio::test]
async fn a_cold_or_evicted_archive_starts_from_the_fresh_clone_with_its_mounts() {
    let fixture = Fixture::cold().await;
    for _ in 0..2 {
        let prepared = fixture.prepare("native").await;
        prepared.assert_expanded(&fixture);
        // The clone still holds repository provider state and must hide it.
        assert!(
            prepared.value["mounts"]
                .as_array()
                .unwrap()
                .iter()
                .any(|mount| mount["target"] == json!(prepared.tree(&fixture).join(".codex")))
        );
        assert_eq!(fixture.offered(&prepared).await.unwrap().len(), 1);
        std::fs::remove_file(fixture.zip()).unwrap();
    }
    fixture.s.shutdown.cancel();
}

#[tokio::test]
async fn a_new_remote_revision_is_never_replaced_by_the_cached_one() {
    let fixture = Fixture::new().await;
    let origin = fixture.root.path().join("origin");
    std::fs::write(origin.join("file"), "next").unwrap();
    git(&origin, &["commit", "-qam", "next"]);
    let prepared = fixture.prepare("native").await;
    assert_eq!(
        std::fs::read_to_string(prepared.tree(&fixture).join("file")).unwrap(),
        "next"
    );
    fixture.prepare("native").await.assert_pinned(&fixture);

    // The archive is present, but the remote cannot authorize this start.
    std::fs::rename(&origin, fixture.root.path().join("offline")).unwrap();
    assert!(fixture.try_prepare("native").await.is_err());
    fixture.s.shutdown.cancel();
}

#[tokio::test]
async fn damaged_or_unsafe_archives_are_expanded_from_the_remote_instead_of_pinned() {
    let fixture = Fixture::new().await;
    let zip = fixture.zip();
    let mut bytes = std::fs::read(&zip).unwrap();
    bytes[40] ^= 0xff;
    std::fs::write(&zip, bytes).unwrap();
    let rebuilt = fixture.prepare("native").await;
    rebuilt.assert_expanded(&fixture);
    fixture.prepare("native").await.assert_pinned(&fixture);

    // Provider state recorded in an archive keeps the tree and its mount.
    let index = std::fs::read_dir(fixture.cache())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.extension()
                .is_some_and(|extension| extension == "json")
        })
        .unwrap();
    let mut recorded: Value = serde_json::from_slice(&std::fs::read(&index).unwrap()).unwrap();
    assert_eq!(recorded["contents"]["privateState"], json!([]));
    recorded["contents"]["privateState"] = json!([".codex"]);
    std::fs::write(&index, recorded.to_string()).unwrap();
    fixture.prepare("native").await.assert_expanded(&fixture);

    // Records of earlier versions have no facts; they are read from the ZIP.
    recorded.as_object_mut().unwrap().remove("contents");
    std::fs::write(&index, recorded.to_string()).unwrap();
    fixture.prepare("native").await.assert_pinned(&fixture);
    fixture.s.shutdown.cancel();
}

#[tokio::test]
async fn sources_without_a_remote_keep_their_own_tree() {
    let mut fixture = Fixture::new().await;
    let source = fixture.root.path().join("source");
    fixture.project["sourceMode"] = "local".into();
    let local = fixture.prepare("native").await;
    assert!(local.tree(&fixture).join("file").exists());

    fixture.project["sourceMode"] = "remote".into();
    git(&source, &["remote", "remove", "origin"]);
    let originless = fixture.prepare("native").await;
    assert!(originless.tree(&fixture).join("file").exists());

    std::fs::remove_dir_all(source.join(".git")).unwrap();
    let plain = fixture.prepare("native").await;
    assert!(plain.tree(&fixture).join("file").exists());
    fixture.s.shutdown.cancel();
}

#[tokio::test]
async fn a_pin_is_offered_served_and_expanded_after_eviction_without_the_remote() {
    let fixture = Fixture::new().await;
    let expected = fixture.prepare("firecracker").await;
    let prepared = fixture.prepare("native").await;
    std::fs::remove_dir_all(fixture.cache()).unwrap();
    std::fs::remove_dir_all(fixture.root.path().join("origin")).unwrap();

    let offer = fixture.offered(&prepared).await.unwrap();
    let served = fixture.served(&prepared, &offer[0].hash).await;
    assert_eq!(blake3::hash(&served).to_hex().as_str(), offer[0].hash);
    prepared.assert_pinned(&fixture);

    let (first, second) = tokio::join!(
        fixture.materialize(&prepared),
        fixture.materialize(&prepared)
    );
    first.unwrap();
    second.unwrap();
    prepared.assert_expanded(&fixture);
    let (tree, reference) = (prepared.tree(&fixture), expected.tree(&fixture));
    assert_eq!(
        git(&tree, &["rev-parse", "HEAD"]),
        git(&reference, &["rev-parse", "HEAD"])
    );
    assert_eq!(
        git(&tree, &["status", "--porcelain"]),
        git(&reference, &["status", "--porcelain"])
    );
    fixture.materialize(&prepared).await.unwrap();
    prepared.assert_expanded(&fixture);
    fixture.s.shutdown.cancel();
}

#[tokio::test]
async fn placement_measures_a_pin_like_the_tree_it_replaces() {
    let fixture = Fixture::new().await;
    let prepared = fixture.prepare("native").await;
    let bound = || {
        crate::nodes::workspace::prepared_seed_bound(
            prepared.project_root.parent().unwrap(),
            &prepared.project_root,
            1,
        )
        .unwrap()
    };
    let pinned = pinned_payload(&prepared.project_root).unwrap();
    let reserved = bound();
    fixture.materialize(&prepared).await.unwrap();
    assert!(pinned_payload(&prepared.project_root).unwrap().is_empty());

    let mut expanded = (0, 0);
    let mut pending = vec![prepared.tree(&fixture)];
    while let Some(path) = pending.pop() {
        let metadata = std::fs::symlink_metadata(&path).unwrap();
        expanded.1 += 1;
        if metadata.is_dir() {
            pending.extend(
                std::fs::read_dir(path)
                    .unwrap()
                    .map(|entry| entry.unwrap().path()),
            );
        } else {
            expanded.0 += metadata.len();
        }
    }
    assert_eq!(pinned, vec![expanded]);
    assert_eq!(reserved, bound());
    fixture.s.shutdown.cancel();
}

#[tokio::test]
async fn a_restarted_manager_resumes_from_every_step_of_a_pin() {
    let fixture = Fixture::new().await;

    // Pinned and checkpointed, nothing expanded.
    let prepared = fixture.prepare("native").await;
    assert_eq!(fixture.restore(&prepared).await.unwrap(), prepared.value);
    prepared.assert_pinned(&fixture);

    // Killed while expanding.
    let staged = prepared.pin(&fixture).directory.join("tree");
    std::fs::create_dir(&staged).unwrap();
    std::fs::write(staged.join("partial"), "partial").unwrap();
    assert_eq!(fixture.restore(&prepared).await.unwrap(), prepared.value);
    fixture.materialize(&prepared).await.unwrap();
    prepared.assert_expanded(&fixture);
    assert!(!prepared.tree(&fixture).join("partial").exists());
    assert_eq!(fixture.restore(&prepared).await.unwrap(), prepared.value);

    // Killed after publishing the tree, before removing the pin.
    let prepared = fixture.prepare("native").await;
    std::fs::create_dir(prepared.tree(&fixture)).unwrap();
    std::fs::write(prepared.tree(&fixture).join("file"), "seed").unwrap();
    assert_eq!(pinned(&prepared.project_root, fixture.id()).unwrap(), None);
    assert!(pinned_payload(&prepared.project_root).unwrap().is_empty());
    fixture.materialize(&prepared).await.unwrap();
    prepared.assert_expanded(&fixture);

    // Killed before the record committed the pin: never mistaken for a seed.
    let prepared = fixture.prepare("native").await;
    std::fs::remove_file(prepared.pin(&fixture).record()).unwrap();
    assert!(fixture.restore(&prepared).await.is_err());
    assert!(fixture.offered(&prepared).await.is_none());
    fixture.s.shutdown.cancel();
}

#[tokio::test]
async fn restore_refuses_a_pinned_workspace_that_was_redirected() {
    let fixture = Fixture::new().await;
    let prepared = fixture.prepare("native").await;
    let moved = fixture.root.path().join("moved");
    std::fs::rename(&prepared.project_root, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &prepared.project_root).unwrap();
    assert!(fixture.restore(&prepared).await.is_err());
    fixture.s.shutdown.cancel();
}

#[test]
fn pins_stay_out_of_node_transfers_in_every_generation() {
    for (path, expected) in [
        ("workspace/.cairn-seeds", true),
        ("workspace-a/.cairn-seeds/project/project.zip", true),
        ("workspace-a", false),
        ("workspace-a/project/.cairn-seeds", false),
        ("home/.cairn-seeds", false),
        ("", false),
    ] {
        assert_eq!(is_pin(Path::new(path)), expected, "{path}");
    }
}
