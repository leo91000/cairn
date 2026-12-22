use super::*;
use crate::validation::text;
use crate::{config::Config, plugins::run_credentials::GitAccess, service::Service};
use axum::{body::Body, response::Response};
use std::{sync::Arc, time::Duration};

async fn latest(config: &Config, project: &Value) -> Result<Option<Archive>> {
    let path = config
        .data_dir
        .join("project-archives")
        .join(format!("{}.json", key(project)));
    let bytes = match tokio::fs::read(path).await {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    // A damaged disposable index is a cache miss, not a lease/preparation failure.
    let Ok(descriptor) = serde_json::from_slice::<Archive>(&bytes) else {
        return Ok(None);
    };
    if descriptor.validate().is_err()
        || descriptor.key != key(project)
        || descriptor.project_id != text(project, "id")
    {
        return Ok(None);
    }
    Ok(Some(descriptor))
}

/// The index and content-addressed ZIP are published by atomic rename. If
/// eviction wins the race to open the ZIP, retry under the writer lock. Once
/// open, the file pins those immutable bytes even if its name disappears.
async fn open_published(
    config: &Config,
    project: &Value,
    revision: &str,
    origin_hash: Option<&str>,
) -> Result<Option<(Archive, std::fs::File)>> {
    if let Some(descriptor) = latest(config, project).await?
        && descriptor.revision == revision
        && descriptor.origin_hash.as_deref() == origin_hash
        && let Some(file) = cached(&config.data_dir, &descriptor).await?
    {
        return Ok(Some((descriptor, file)));
    }
    Ok(None)
}

async fn build(
    config: &Config,
    project: &Value,
    source: &Path,
    revision: &str,
) -> Result<(Archive, std::fs::File)> {
    build_authorized(config, project, source, revision, None).await
}

async fn build_authorized(
    config: &Config,
    project: &Value,
    source: &Path,
    revision: &str,
    authorization: Option<&crate::plugins::run_credentials::Authorization>,
) -> Result<(Archive, std::fs::File)> {
    let recheck = || async {
        if let Some(authorization) = authorization {
            authorization.recheck().await?;
        }
        Ok::<_, Error>(())
    };
    recheck().await?;
    let origin_hash = crate::project_git::origin(source, config)
        .await
        .map(|origin| blake3::hash(origin.as_bytes()).to_hex().to_string());
    let lookup = || open_published(config, project, revision, origin_hash.as_deref());
    recheck().await?;
    if let Some(hit) = lookup().await? {
        recheck().await?;
        return Ok(hit);
    }

    let _guard = lock().lock().await;
    recheck().await?;
    if let Some(hit) = lookup().await? {
        recheck().await?;
        return Ok(hit);
    }

    recheck().await?;
    clean_interrupted_downloads(&config.data_dir).await?;
    recheck().await?;
    prune(&config.data_dir, 0).await?;
    recheck().await?;
    let root = config.data_dir.join("project-archives");
    let temp = tempfile::NamedTempFile::new_in(&root)?;
    let source = source.to_owned();
    let output = temp.reopen()?;
    let logical_bytes = tokio::task::spawn_blocking(move || archive::pack(&source, output))
        .await
        .map_err(Error::internal)??;
    let (hash, bytes) = fingerprint(temp.reopen()?).await?;
    let descriptor = Archive {
        project_id: text(project, "id").into(),
        revision: revision.into(),
        origin_hash,
        key: key(project),
        hash,
        bytes,
        logical_bytes,
    };
    descriptor.validate()?;
    recheck().await?;
    prune(&config.data_dir, bytes).await?;
    recheck().await?;
    tokio::fs::rename(temp.path(), descriptor.path(&config.data_dir)).await?;
    recheck().await?;
    crate::native::atomic_write(
        &root.join(format!("{}.json", descriptor.key)),
        &serde_json::to_vec(&descriptor)?,
    )
    .await?;
    recheck().await?;
    let file = cached(&config.data_dir, &descriptor)
        .await?
        .ok_or_else(|| Error::not_found("Project archive was not installed."))?;
    Ok((descriptor, file))
}

/// Authoritatively resolve the remote on every new checkout. A cache hit never
/// replaces current Git authorization or silently falls back to a stale branch.
pub(crate) async fn checkout(
    source: &Path,
    target: &Path,
    project: &Value,
    config: &Config,
    credentials: &[GitAccess],
) -> Result<bool> {
    checkout_authorized(source, target, project, config, credentials, None).await
}

pub(crate) async fn checkout_authorized(
    source: &Path,
    target: &Path,
    project: &Value,
    config: &Config,
    credentials: &[GitAccess],
    authorization: Option<&crate::plugins::run_credentials::Authorization>,
) -> Result<bool> {
    let recheck = || async {
        if let Some(authorization) = authorization {
            authorization.recheck().await?;
        }
        Ok(())
    };
    recheck().await?;
    if project["sourceMode"] == "local" {
        return Ok(false);
    }
    let Some((revision, origin)) = crate::project_git::remote_revision_authorized(
        source,
        project,
        config,
        credentials,
        recheck,
    )
    .await?
    else {
        return Ok(false);
    };
    let origin_hash = blake3::hash(origin.as_bytes()).to_hex().to_string();
    let hit = async {
        let lookup = || open_published(config, project, &revision, Some(&origin_hash));
        if let Some(hit) = lookup().await? {
            return Ok(Some(hit));
        }

        // A publisher may already be packing this revision. Give it the
        // same chance to finish before starting a second remote clone.
        let _guard = lock().lock().await;
        lookup().await
    }
    .await;
    if let Ok(Some((descriptor, file))) = hit {
        recheck().await?;
        match extract_verified(file, &descriptor, target, LOGICAL_BYTES).await {
            Ok(_) => {
                recheck().await?;
                return Ok(true);
            }
            Err(error) => {
                tracing::warn!(
                    status = error.status,
                    "Invalid project archive discarded; cloning the authorized remote"
                );
                if target.exists() {
                    tokio::fs::remove_dir_all(target).await?;
                }
                let _guard = lock().lock().await;
                match tokio::fs::remove_file(descriptor.path(&config.data_dir)).await {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => {
                        tracing::warn!(kind = ?error.kind(), "Invalid archive could not be removed");
                    }
                }
            }
        }
    }
    crate::project_git::clone_authorized(source, target, project, config, credentials, recheck)
        .await?;
    recheck().await?;
    let actual = crate::project_git::revision(target, config).await?;
    recheck().await?;
    if let Err(error) = build_authorized(config, project, target, &actual, authorization).await {
        tracing::warn!(
            status = error.status,
            "Project archive cache unavailable; using the fresh checkout"
        );
    }
    recheck().await?;
    Ok(true)
}

fn archive_project<'a>(projects: &'a [Value], workspace: &Value) -> Option<&'a Value> {
    workspace["revision"].as_str()?;
    projects
        .iter()
        .find(|project| project["id"] == workspace["projectId"] && project["sourceMode"] != "local")
}

/// Only an entirely archiveable prepared set can use the archive/fallback
/// path. A private delegation seed includes an index and worktree that can
/// differ at the same commit, so it always uses the private file transfer.
pub(crate) fn archiveable_workspaces(run: &Value, workspaces: &Value) -> u64 {
    if run.get("delegatedProject").is_some() {
        return 0;
    }
    let Some(workspaces) = workspaces.as_array() else {
        return 0;
    };
    let projects = crate::service::run_projects(run);
    if workspaces
        .iter()
        .all(|workspace| archive_project(&projects, workspace).is_some())
    {
        workspaces.len() as u64
    } else {
        0
    }
}

pub(crate) async fn run_archives(
    s: &Service,
    run: &Value,
    root: &Path,
    plan: &Value,
) -> Result<Option<Vec<Archive>>> {
    if run.get("delegatedProject").is_some() {
        return Ok(None);
    }
    let projects = crate::service::run_projects(run);
    let mut archives = Vec::new();
    for entry in run["workspaces"].as_array().into_iter().flatten() {
        let Some(project) = archive_project(&projects, entry) else {
            return Ok(None);
        };
        let revision = text(entry, "revision");
        let archive = async {
            let source =
                crate::execution::project_seed_source(root, plan, text(project, "id")).await?;
            build(&s.config, project, &source, revision).await
        }
        .await;
        match archive {
            Ok((archive, _file)) => archives.push(archive),
            Err(error) => {
                tracing::warn!(
                    status = error.status,
                    "Project archive cache unavailable; using file transfer"
                );
                return Ok(None);
            }
        }
    }
    // A complete advertised set must fit the disposable cache. Otherwise keep
    // the established file-transfer path rather than repeatedly evicting a
    // sibling archive before the node has received it.
    if archives.is_empty()
        || archives.iter().map(|archive| archive.bytes).sum::<u64>() > CACHE_BYTES
    {
        return Ok(None);
    }
    Ok(Some(archives))
}

async fn allowed(s: &Service, node_id: &str, project: &Value) -> Result<bool> {
    let node = s.node_boundary(node_id).await?;
    if node["revoked"] == true || node["accepting"] != true {
        return Ok(false);
    }
    let native = crate::native::policy::node_native(&node);
    if !native {
        return Ok(false);
    }
    let trusted = node["nativeAccounts"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let current = s
        .store
        .read(move |db| {
            let authority = db.kv("native-authority")?.unwrap_or_default();
            Ok(authority["observedAt"]
                .as_i64()
                .is_some_and(|at| (0..=60_000).contains(&(crate::config::now() - at)))
                && trusted
                    .iter()
                    .filter_map(Value::as_str)
                    .any(|person| authority["accounts"].get(person).is_some()))
        })
        .await?;
    if !current {
        return Ok(false);
    }
    if native
        && (node["nativeEnabled"] != true
            || node["nativeAccounts"].as_array().is_none_or(Vec::is_empty))
    {
        return Ok(false);
    }
    Ok(s.store.agent_snapshots().await?.iter().any(|agent| {
        let policy = crate::service::policy(agent);
        crate::native::policy::supports(agent, if native { "native" } else { "firecracker" })
            && crate::nodes::agent_allows(agent, node_id)
            && crate::service::allowed(&policy["projects"], text(project, "id"))
    }))
}

pub(crate) async fn catalog(s: &Service, node: &str) -> Result<Vec<Archive>> {
    let mut result = Vec::new();
    for project in s.store.projects().await? {
        let project = serde_json::to_value(project)?;
        if project["sourceMode"] == "local" || !allowed(s, node, &project).await? {
            continue;
        }
        if let Some(descriptor) = latest(&s.config, &project).await?
            && cached(&s.config.data_dir, &descriptor).await?.is_some()
        {
            result.push(descriptor);
        }
    }
    Ok(result)
}

async fn response(file: std::fs::File) -> Result<Response> {
    let length = file.metadata()?.len();
    // Amortize Tokio's blocking file reads without allocating a full buffer for tiny archives.
    let capacity = length.clamp(1, 64 * 1024) as usize;

    Response::builder()
        .header("content-type", "application/zip")
        .header("content-length", length)
        .body(Body::from_stream(
            tokio_util::io::ReaderStream::with_capacity(tokio::fs::File::from_std(file), capacity),
        ))
        .map_err(Error::internal)
}

pub(crate) async fn serve_cached(
    s: &Service,
    node: &str,
    project_id: &str,
    hash: &str,
) -> Result<Response> {
    let descriptor = catalog(s, node)
        .await?
        .into_iter()
        .find(|a| a.project_id == project_id && a.hash == hash)
        .ok_or_else(|| Error::forbidden("Project archive is not authorized on this node."))?;
    let _guard = lock().lock().await;
    let file = cached(&s.config.data_dir, &descriptor)
        .await?
        .ok_or_else(|| Error::not_found("Project archive was evicted."))?;
    response(file).await
}

pub(crate) async fn serve_run(
    s: &Service,
    run: &Value,
    root: &Path,
    plan: &Value,
    body: &Value,
) -> Result<Response> {
    // Even rejected requests can build and publish a shared archive. A
    // delegated seed must only leave the manager through its private transfer.
    if run.get("delegatedProject").is_some() {
        return Err(Error::forbidden(
            "A delegated project snapshot cannot use shared project archives.",
        ));
    }
    let projects = crate::service::run_projects(run);
    let project = projects
        .iter()
        .find(|project| project["id"] == body["projectId"])
        .ok_or_else(|| Error::forbidden("Project archive outside run scope."))?;
    let revision = run["workspaces"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry["projectId"] == body["projectId"])
        .and_then(|entry| entry["revision"].as_str())
        .ok_or_else(|| Error::forbidden("Project archive outside run scope."))?;
    // Keep the opened file through the response, even if a concurrent
    // cache refresh unlinks it.
    let source = crate::execution::project_seed_source(root, plan, text(project, "id")).await?;
    let (descriptor, file) = build(&s.config, project, &source, revision).await?;
    if descriptor.hash != body["hash"] {
        return Err(Error::conflict("Project archive identity changed."));
    }
    response(file).await
}

async fn refresh(s: &Service, project: &Value) -> Result<()> {
    if project["sourceMode"] == "local" {
        return Ok(());
    }
    let agents = s.store.agent_snapshots().await?;
    let Some(agent) = agents.iter().find(|agent| {
        crate::service::allowed(
            &crate::service::policy(agent)["projects"],
            text(project, "id"),
        )
    }) else {
        return Ok(());
    };
    let credentials =
        crate::plugins::run_credentials::fetch(s, Some(text(agent, "id")), project).await?;
    let remote = crate::project_git::remote_revision(
        Path::new(text(project, "path")),
        project,
        &s.config,
        &credentials,
    )
    .await?;
    if let Some((revision, origin)) = remote
        && let Some(descriptor) = latest(&s.config, project).await?
        && descriptor.revision == revision
        && descriptor.origin_hash.as_deref()
            == Some(blake3::hash(origin.as_bytes()).to_hex().as_str())
        && cached(&s.config.data_dir, &descriptor).await?.is_some()
    {
        return Ok(());
    }
    let root = s.config.data_dir.join("project-archive-staging");
    crate::skills::private_dir(&root).await?;
    let temporary = tempfile::tempdir_in(root)?;
    checkout(
        Path::new(text(project, "path")),
        &temporary.path().join("repository"),
        project,
        &s.config,
        &credentials,
    )
    .await?;
    Ok(())
}

pub(crate) async fn maintain(s: Arc<Service>) {
    {
        let _guard = lock().lock().await;
        if let Err(error) = clean_interrupted_downloads(&s.config.data_dir).await {
            tracing::warn!(
                status = error.status,
                "Interrupted archive cache cleanup deferred"
            );
        }
    }
    // Only this worker creates remote-clone staging directories. A new worker
    // starts after the old installation process has stopped.
    let staging = s.config.data_dir.join("project-archive-staging");
    if let Ok(mut entries) = tokio::fs::read_dir(&staging).await {
        while let Ok(Some(entry)) = entries.next_entry().await {
            if entry.file_name().to_string_lossy().starts_with(".tmp") {
                let _ = tokio::fs::remove_dir_all(entry.path()).await;
            }
        }
    }
    loop {
        let refresh_all = async {
            for project in s.store.projects().await? {
                let project = serde_json::to_value(project)?;
                if let Err(error) = refresh(&s, &project).await {
                    tracing::warn!(
                        status = error.status,
                        "Project archive refresh deferred; foreground fetch remains authoritative"
                    );
                }
            }
            Ok::<_, Error>(())
        };
        tokio::select! {
            () = s.shutdown.cancelled() => return,
            _ = refresh_all => {},
        }
        tokio::select! {
            () = s.shutdown.cancelled() => return,
            () = tokio::time::sleep(Duration::from_secs(60)) => {},
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn archive_response_preserves_headers_and_bytes_across_read_boundaries() {
        for length in [0, 17, 64 * 1024, 2 * 64 * 1024 + 19] {
            let archive = tempfile::NamedTempFile::new().unwrap();
            let bytes: Vec<_> = (0..length).map(|i| (i % 251) as u8).collect();
            std::fs::write(archive.path(), &bytes).unwrap();

            let reply = response(archive.reopen().unwrap()).await.unwrap();
            assert_eq!(reply.headers()["content-type"], "application/zip");
            assert_eq!(reply.headers()["content-length"], length.to_string());

            let body = axum::body::to_bytes(reply.into_body(), length)
                .await
                .unwrap();
            assert_eq!(body, bytes);
        }
    }

    #[tokio::test]
    async fn archive_response_reads_one_bounded_batch_on_demand() {
        use http_body_util::BodyExt;
        use std::io::Seek;

        let mut archive = tempfile::tempfile().unwrap();
        archive.set_len(8 * 1024 * 1024).unwrap();
        // The clone shares the file offset, so we can observe reads after dropping the body.
        let mut body = response(archive.try_clone().unwrap())
            .await
            .unwrap()
            .into_body();
        assert_eq!(archive.stream_position().unwrap(), 0);

        let chunk = body.frame().await.unwrap().unwrap().into_data().unwrap();
        drop(body);
        assert_eq!(chunk.len(), 64 * 1024);
        assert_eq!(archive.stream_position().unwrap(), chunk.len() as u64);
    }

    #[tokio::test]
    async fn archive_response_propagates_file_read_errors() {
        let archive = tempfile::NamedTempFile::new().unwrap();
        let write_only = std::fs::File::create(archive.path()).unwrap();
        write_only.set_len(1).unwrap();

        let body = response(write_only).await.unwrap().into_body();
        assert!(axum::body::to_bytes(body, 1).await.is_err());
    }

    #[tokio::test]
    async fn warm_checkout_and_run_offer_do_not_queue_behind_archive_publication() {
        let root = tempfile::tempdir().unwrap();
        let config: Config = serde_json::from_value(json!({
            "dataDir": root.path().join("data"),
            "home": root.path().join("home"),
            "workspaceRoots": [root.path()],
            "publicUrl": "http://localhost:4310",
            "host": "127.0.0.1",
            "port": 0,
            "codexBin": "unused",
            "concurrency": 1,
            "logger": false,
            "workerEnabled": false,
            "runnerUrl": "",
        }))
        .unwrap();
        let service = Service::new(config).await.unwrap();
        let config = &service.config;
        let origin = root.path().join("origin");
        let git = |args: &[&str]| {
            assert!(
                std::process::Command::new("git")
                    .current_dir(root.path())
                    .args([
                        "-c",
                        "user.name=Fixture",
                        "-c",
                        "user.email=fixture@example.invalid"
                    ])
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            );
        };
        git(&["init", "-q", "-b", "main", "origin"]);
        std::fs::write(origin.join("file"), b"seed").unwrap();
        git(&["-C", "origin", "add", "file"]);
        git(&["-C", "origin", "commit", "-qm", "seed"]);
        git(&["init", "-q", "source"]);
        git(&[
            "-C",
            "source",
            "remote",
            "add",
            "origin",
            origin.to_str().unwrap(),
        ]);

        let source = root.path().join("source");
        let id = crate::config::id();
        let project = json!({
            "id": id,
            "path": source,
            "sourceMode": "remote",
            "baseBranch": "main",
        });
        assert!(
            checkout(&source, &root.path().join("first"), &project, config, &[])
                .await
                .unwrap()
        );
        let published = latest(config, &project).await.unwrap().unwrap();
        let workspace = root.path().join("workspace-next");
        std::fs::create_dir(&workspace).unwrap();
        let target = workspace.join(&id);
        let run = json!({
            "snapshot": { "projects": [project] },
            "workspaces": [{ "projectId": id, "revision": published.revision }],
        });
        let plan = json!({ "projectRoot": workspace });

        let publication = lock().lock().await;
        let response = tokio::time::timeout(Duration::from_secs(5), async {
            assert!(
                checkout(&source, &target, &project, config, &[])
                    .await
                    .unwrap()
            );
            assert_eq!(std::fs::read(target.join("file")).unwrap(), b"seed");
            let archives = run_archives(&service, &run, root.path(), &plan)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(archives[0].hash, published.hash);
            let request = json!({ "projectId": id, "hash": published.hash });
            serve_run(&service, &run, root.path(), &plan, &request)
                .await
                .unwrap()
        })
        .await
        .expect("a published archive should remain readable while another is built");

        prune(&config.data_dir, CACHE_BYTES).await.unwrap();
        drop(publication);
        assert!(!published.path(&config.data_dir).exists());
        let body = axum::body::to_bytes(response.into_body(), published.bytes as usize)
            .await
            .unwrap();
        assert_eq!(blake3::hash(&body).to_hex().as_str(), published.hash);
        service.shutdown.cancel();
    }

    #[tokio::test]
    async fn archive_waiting_for_publication_cannot_outlive_its_caller() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let root = tempfile::tempdir().unwrap();
        let config: Config = serde_json::from_value(json!({
            "dataDir": root.path().join("data"), "home": root.path().join("home"),
            "workspaceRoots": [root.path()], "publicUrl": "http://localhost:4310",
            "host": "127.0.0.1", "port": 0, "codexBin": "unused", "concurrency": 1,
            "logger": false, "workerEnabled": false, "runnerUrl": "",
        }))
        .unwrap();
        let service = Service::new(config).await.unwrap();
        let live = Arc::new(AtomicBool::new(true));
        let entered = Arc::new(tokio::sync::Notify::new());
        let (valid, checked) = (live.clone(), entered.clone());
        let authority =
            crate::capabilities::plugin_packages::Authority::default().with_guard(move |_| {
                checked.notify_one();
                if valid.load(Ordering::SeqCst) {
                    Ok(())
                } else {
                    Err(Error::forbidden("Caller revoked"))
                }
            });
        let authorization = crate::plugins::run_credentials::Authorization::new(
            &service,
            authority,
            &crate::plugins::run_credentials::RunCredentials::default(),
        );
        let source = root.path().join("source");
        std::fs::create_dir(&source).unwrap();
        std::fs::write(source.join("private.txt"), "private project").unwrap();
        let project = json!({
            "id": crate::config::id(),
            "path": source,
            "sourceMode": "remote",
        });
        let index = service
            .config
            .data_dir
            .join("project-archives")
            .join(format!("{}.json", key(&project)));
        let publication = lock().lock().await;
        let config = service.config.clone();
        let build = tokio::spawn(async move {
            build_authorized(
                &config,
                &project,
                &source,
                &"c".repeat(40),
                Some(&authorization),
            )
            .await
        });
        entered.notified().await;
        live.store(false, Ordering::SeqCst);
        drop(publication);
        assert_eq!(build.await.unwrap().unwrap_err().status, 403);
        assert!(
            !index.exists(),
            "a revoked caller published a shared archive index"
        );
        service.shutdown.cancel();
    }

    #[tokio::test]
    async fn delegated_workspaces_cannot_use_the_commit_keyed_cache() {
        let root = tempfile::tempdir().unwrap();
        let config: Config = serde_json::from_value(json!({
            "dataDir": root.path().join("data"),
            "home": root.path().join("home"),
            "workspaceRoots": [root.path()],
            "publicUrl": "http://localhost:4310",
            "host": "127.0.0.1",
            "port": 0,
            "codexBin": "unused",
            "concurrency": 1,
            "logger": false,
            "workerEnabled": false,
            "runnerUrl": "",
        }))
        .unwrap();
        let service = Service::new(config).await.unwrap();
        let project_id = crate::config::id();
        let workspace = root.path().join("workspace");
        let seed = workspace.join(&project_id);
        std::fs::create_dir_all(&seed).unwrap();
        std::fs::write(seed.join("private.txt"), "selected file").unwrap();
        let workspaces = json!([{ "projectId": project_id, "revision": "a".repeat(40) }]);
        let mut run = json!({
            "snapshot": { "projects": [{ "id": project_id, "sourceMode": "remote" }] },
            "workspaces": workspaces,
        });
        assert_eq!(archiveable_workspaces(&run, &workspaces), 1);

        run["delegatedProject"] = json!({ "project": project_id });
        assert_eq!(archiveable_workspaces(&run, &workspaces), 0);
        let error = serve_run(
            &service,
            &run,
            root.path(),
            &json!({ "projectRoot": workspace }),
            &json!({ "projectId": project_id, "hash": "stale" }),
        )
        .await
        .unwrap_err();
        assert_eq!(error.status, 403);
        let cache = service.config.data_dir.join("project-archives");
        assert!(!cache.exists() || std::fs::read_dir(cache).unwrap().next().is_none());
        service.shutdown.cancel();
    }

    #[tokio::test]
    async fn projects_exceeding_the_shared_archive_capacity_keep_the_legacy_transfer() {
        let root = tempfile::tempdir().unwrap();
        let config: Config = serde_json::from_value(json!({
            "dataDir": root.path().join("data"), "home": root.path().join("home"),
            "workspaceRoots": [root.path()], "publicUrl": "http://localhost:4310",
            "host": "127.0.0.1", "port": 0, "codexBin": "unused", "concurrency": 1,
            "logger": false, "workerEnabled": false, "runnerUrl": "",
        }))
        .unwrap();
        let service = Service::new(config).await.unwrap();
        let cache = service.config.data_dir.join("project-archives");
        std::fs::create_dir(&cache).unwrap();
        let mut projects = Vec::new();
        let mut workspaces = Vec::new();
        for hash in ["a", "b"] {
            let project =
                json!({ "id": crate::config::id(), "path": root.path(), "sourceMode": "remote" });
            let descriptor = Archive {
                project_id: text(&project, "id").into(),
                key: key(&project),
                revision: "c".repeat(40),
                origin_hash: None,
                hash: hash.repeat(64),
                bytes: CACHE_BYTES * 3 / 5,
                logical_bytes: 0,
            };
            // Sparse stand-ins exercise the real catalogue/cache admission seam
            // without allocating multi-gigabyte test payloads.
            std::fs::File::create(descriptor.path(&service.config.data_dir))
                .unwrap()
                .set_len(descriptor.bytes)
                .unwrap();
            std::fs::write(
                cache.join(format!("{}.json", descriptor.key)),
                serde_json::to_vec(&descriptor).unwrap(),
            )
            .unwrap();
            workspaces.push(json!({ "projectId": project["id"], "revision": descriptor.revision }));
            std::fs::create_dir_all(root.path().join("workspace").join(text(&project, "id")))
                .unwrap();
            projects.push(project);
        }
        let run = json!({ "snapshot": { "projects": projects }, "workspaces": workspaces });
        assert!(
            run_archives(
                &service,
                &run,
                root.path(),
                &json!({ "projectRoot": root.path().join("workspace") })
            )
            .await
            .unwrap()
            .is_none()
        );
    }
}
