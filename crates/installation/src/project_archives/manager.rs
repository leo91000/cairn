use super::{requests, *};
use crate::performance::Phases;
use crate::project_git::RefreshTarget;
use crate::validation::text;
use crate::{config::Config, plugins::run_credentials::GitAccess, service::Service};
use axum::{body::Body, response::Response};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
    time::Duration,
};
use tokio::time::Instant;

/// Finds what no request announced: installations without webhooks, lost or refused
/// deliveries and restarts.
const PASS_PERIOD: Duration = Duration::from_secs(60);

async fn recorded(config: &Config, project: &Value) -> Result<Option<seed::Recorded>> {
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
    let Ok(recorded) = serde_json::from_slice::<seed::Recorded>(&bytes) else {
        return Ok(None);
    };
    let descriptor = &recorded.archive;
    if descriptor.validate().is_err()
        || descriptor.key != key(project)
        || descriptor.project_id != text(project, "id")
    {
        return Ok(None);
    }
    Ok(Some(recorded))
}

async fn latest(config: &Config, project: &Value) -> Result<Option<Archive>> {
    Ok(recorded(config, project)
        .await?
        .map(|recorded| recorded.archive))
}

/// The index and content-addressed ZIP are published by atomic rename. If
/// eviction wins the race to open the ZIP, retry under the writer lock. Once
/// open, the file pins those immutable bytes even if its name disappears.
async fn open_published(
    config: &Config,
    project: &Value,
    revision: &str,
    origin_hash: Option<&str>,
) -> Result<Option<(seed::Recorded, std::fs::File)>> {
    if let Some(recorded) = recorded(config, project).await?
        && recorded.archive.revision == revision
        && recorded.archive.origin_hash.as_deref() == origin_hash
        && let Some(file) = cached(&config.data_dir, &recorded.archive).await?
    {
        return Ok(Some((recorded, file)));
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

async fn hashed_origin(config: &Config, source: &Path) -> Option<String> {
    crate::project_git::origin(source, config)
        .await
        .map(|origin| blake3::hash(origin.as_bytes()).to_hex().to_string())
}

async fn build_authorized(
    config: &Config,
    project: &Value,
    source: &Path,
    revision: &str,
    authorization: Option<&crate::plugins::run_credentials::Authorization>,
) -> Result<(Archive, std::fs::File)> {
    let mut phases = Phases::new("archive_lookup");
    build_observed(
        config,
        project,
        source,
        revision,
        authorization,
        &mut phases,
    )
    .await
}

/// Leaves `phases` in the step that was running if the caller goes away.
async fn build_observed(
    config: &Config,
    project: &Value,
    source: &Path,
    revision: &str,
    authorization: Option<&crate::plugins::run_credentials::Authorization>,
    phases: &mut Phases,
) -> Result<(Archive, std::fs::File)> {
    let recheck = || async {
        if let Some(authorization) = authorization {
            authorization.recheck().await?;
        }
        Ok::<_, Error>(())
    };
    recheck().await?;
    let origin_hash = hashed_origin(config, source).await;
    let lookup = || open_published(config, project, revision, origin_hash.as_deref());
    recheck().await?;
    if let Some((recorded, file)) = lookup().await? {
        recheck().await?;
        return Ok((recorded.archive, file));
    }

    phases.next("archive_queue");
    let _guard = lock().lock().await;
    phases.next("archive_lookup");
    recheck().await?;
    if let Some((recorded, file)) = lookup().await? {
        recheck().await?;
        return Ok((recorded.archive, file));
    }

    phases.next("archive_space");
    recheck().await?;
    clean_interrupted_downloads(&config.data_dir).await?;
    recheck().await?;
    phases.next("archive_pack");
    let root = config.data_dir.join("project-archives");
    let temp = tempfile::NamedTempFile::new_in(&root)?;
    let source = source.to_owned();
    let output = temp.reopen()?;
    let logical_bytes = tokio::task::spawn_blocking(move || archive::pack(&source, output))
        .await
        .map_err(Error::internal)??;
    phases.next("archive_verify");
    let (hash, bytes) = fingerprint(temp.reopen()?).await?;
    let contents = seed::contents(temp.reopen()?).await?;
    phases.next("archive_publish");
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
    let target = descriptor.path(&config.data_dir);
    let inventory = Inventory::of_manager(&config.data_dir)
        .await?
        .replacing(&descriptor.key, &target);
    let budget = inventory.budget(retention::usable_for_start(&config.data_dir, bytes)?);
    inventory.admit_foreground(&target, bytes, budget).await?;
    recheck().await?;
    tokio::fs::rename(temp.path(), target).await?;
    recheck().await?;
    let index = root.join(format!("{}.json", descriptor.key));
    crate::native::atomic_write(
        &index,
        &serde_json::to_vec(&seed::Recorded {
            archive: descriptor.clone(),
            contents: Some(contents),
        })?,
    )
    .await?;
    retention::settle(&index);
    recheck().await?;
    let file = cached(&config.data_dir, &descriptor)
        .await?
        .ok_or_else(|| Error::not_found("Project archive was not installed."))?;
    Ok((descriptor, file))
}

/// How the shared cache provided a new checkout.
#[derive(Debug, PartialEq)]
pub(crate) enum Checkout {
    /// The project has no remote to resolve; the caller copies its source.
    Unavailable,
    /// The project files are in the target directory.
    Tree,
    /// Only the archive of this revision is held for the run.
    Pinned { revision: String },
}

/// Authoritatively resolve the remote on every new checkout. A cache hit never
/// replaces current Git authorization or silently falls back to a stale branch.
///
/// With `pin_archive`, a hit links the archive into the run and leaves the
/// target absent. A miss always produces the tree it cloned.
pub(crate) async fn checkout(
    source: &Path,
    target: &Path,
    project: &Value,
    config: &Config,
    credentials: &[GitAccess],
    authorization: Option<&crate::plugins::run_credentials::Authorization>,
    pin_archive: bool,
) -> Result<Checkout> {
    let recheck = || async {
        if let Some(authorization) = authorization {
            authorization.recheck().await?;
        }
        Ok(())
    };
    recheck().await?;
    if project["sourceMode"] == "local" {
        return Ok(Checkout::Unavailable);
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
        return Ok(Checkout::Unavailable);
    };
    let origin_hash = blake3::hash(origin.as_bytes()).to_hex().to_string();
    // Recorded first, so a concurrent publication already sees this project as used.
    // As for the lookup below, a failure must not prevent a fresh clone.
    if crate::skills::private_dir(&config.data_dir.join("project-archives"))
        .await
        .is_ok()
    {
        retention::touch_project(&config.data_dir, &key(project));
    }
    let remote = incremental::Remote {
        config,
        credentials,
        project,
        origin: &origin,
        revision: &revision,
    };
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
    if let Ok(Some((recorded, file))) = hit {
        recheck().await?;
        let descriptor = recorded.archive.clone();
        let provided = async {
            if pin_archive && seed::pin(&config.data_dir, recorded, target).await? {
                return Ok(Checkout::Pinned {
                    revision: descriptor.revision.clone(),
                });
            }
            extract_verified(file, &descriptor, target, LOGICAL_BYTES).await?;
            Ok::<_, Error>(Checkout::Tree)
        };
        match provided.await {
            Ok(checkout) => {
                remote.check_origin().await?;
                recheck().await?;
                observe_checkout(true, descriptor.bytes);
                return Ok(checkout);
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
    let previous = latest(config, project).await.unwrap_or_default();
    let previous = previous.or_else(|| {
        let index = format!("{}.json", key(project));
        retention::retired(&config.data_dir.join("project-archives").join(index))
    });
    Box::pin(remote.checkout(target, previous.as_ref(), recheck)).await?;
    recheck().await?;
    let actual = crate::project_git::revision(target, config).await?;
    // A concurrent push between lookup and clone is fine only if the remote
    // confirms the new tip under the same authorization and origin.
    if actual != revision
        && crate::project_git::remote_revision_authorized(
            source,
            project,
            config,
            credentials,
            recheck,
        )
        .await?
            != Some((actual.clone(), origin))
    {
        return Err(Error::conflict(
            "Project branch moved during checkout. Retry the run.",
        ));
    }
    recheck().await?;
    match build_authorized(config, project, target, &actual, authorization).await {
        Ok((descriptor, _file)) => observe_checkout(false, descriptor.bytes),
        Err(error) => {
            tracing::warn!(
                status = error.status,
                "Project archive cache unavailable; using the fresh checkout"
            );
        }
    }
    recheck().await?;
    Ok(Checkout::Tree)
}

fn observe_checkout(cached: bool, bytes: u64) {
    tracing::info!(
        target: "cairn_performance",
        operation = "project_archive_checkout",
        cached,
        bytes,
        "Project checkout prepared"
    );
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

/// How the project files of a run can reach its node.
#[derive(Debug)]
pub(crate) enum Offer {
    Archives(Vec<Archive>),
    /// No complete archive set stands for the projects: send their files.
    Files,
    /// An archive is missing from the cache. Nothing was built or waited for.
    Deferred,
}

pub(crate) async fn run_archives(
    s: &Service,
    run: &Value,
    root: &Path,
    plan: &Value,
) -> Result<Option<Vec<Archive>>> {
    let mut phases = Phases::new("archive_lookup");
    match offer(s, run, root, plan, false, &mut phases).await? {
        Offer::Archives(archives) => Ok(Some(archives)),
        Offer::Files | Offer::Deferred => Ok(None),
    }
}

/// The published archive of exactly this revision. Never builds one, and never
/// waits for the cache mutation lock.
async fn published(
    config: &Config,
    project: &Value,
    source: &Path,
    revision: &str,
) -> Result<Option<Archive>> {
    // Skip the Git process when the index already names another revision.
    if latest(config, project)
        .await?
        .is_none_or(|archive| archive.revision != revision)
    {
        return Ok(None);
    }
    let origin_hash = hashed_origin(config, source).await;
    let found = open_published(config, project, revision, origin_hash.as_deref()).await?;
    Ok(found.map(|(recorded, _file)| recorded.archive))
}

/// With `defer`, an archive that is neither pinned nor published is left alone:
/// packing a large project takes seconds, and a node that kept the disk of a
/// resumed conversation never reads it.
pub(crate) async fn offer(
    s: &Service,
    run: &Value,
    root: &Path,
    plan: &Value,
    defer: bool,
    phases: &mut Phases,
) -> Result<Offer> {
    if run.get("delegatedProject").is_some() {
        return Ok(Offer::Files);
    }
    let projects = crate::service::run_projects(run);
    let mut archives = Vec::new();
    let mut deferred = false;
    for entry in run["workspaces"].as_array().into_iter().flatten() {
        // Building the previous project's archive ended in another phase.
        phases.next("archive_lookup");
        let Some(project) = archive_project(&projects, entry) else {
            return Ok(Offer::Files);
        };
        let revision = text(entry, "revision");
        let id = text(project, "id");
        let pinned = crate::execution::project_seed_path(root, plan, id)
            .and_then(|_| seed::pinned(Path::new(text(plan, "projectRoot")), id));
        if let Ok(Some(archive)) = pinned
            && archive.revision == revision
        {
            // Resuming nodes never fetch it, and the pin serves those that do.
            // Neither case needs the shared cache or an expanded tree.
            archives.push(archive);
            continue;
        }
        let source = crate::execution::project_seed_source(root, plan, id).await;
        if defer {
            let found = async { published(&s.config, project, &source?, revision).await }.await;
            match found {
                Ok(Some(archive)) => {
                    retention::touch_project(&s.config.data_dir, &archive.key);
                    archives.push(archive);
                }
                // A node that does need the archive asks again, and gets the
                // complete answer with its errors.
                Ok(None) => deferred = true,
                Err(error) => {
                    tracing::debug!(status = error.status, "Project archive lookup deferred");
                    deferred = true;
                }
            }
            continue;
        }
        let archive =
            async { build_observed(&s.config, project, &source?, revision, None, phases).await }
                .await;
        match archive {
            Ok((archive, _file)) => {
                // Without a remote, `checkout` has not recorded this use.
                retention::touch_project(&s.config.data_dir, &archive.key);
                archives.push(archive);
            }
            Err(error) => {
                tracing::warn!(
                    status = error.status,
                    "Project archive cache unavailable; using file transfer"
                );
                return Ok(Offer::Files);
            }
        }
    }
    if deferred {
        return Ok(Offer::Deferred);
    }
    // A complete advertised set must fit the disposable cache. Otherwise keep
    // the established file-transfer path rather than repeatedly evicting a
    // sibling archive before the node has received it.
    if archives.is_empty()
        || archives.iter().map(|archive| archive.bytes).sum::<u64>() > MAX_ARCHIVE_BYTES
    {
        return Ok(Offer::Files);
    }
    Ok(Offer::Archives(archives))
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

/// Archives this node may hold, most recently used projects first.
async fn catalog(s: &Service, node: &str) -> Result<Vec<CatalogueEntry>> {
    let mut result = Vec::new();
    for project in s.store.projects().await? {
        let project = serde_json::to_value(project)?;
        if project["sourceMode"] == "local" || !allowed(s, node, &project).await? {
            continue;
        }
        if let Some(descriptor) = latest(&s.config, &project).await?
            && cached(&s.config.data_dir, &descriptor).await?.is_some()
        {
            let used = retention::project_last_use(&s.config.data_dir, &descriptor.key);
            let elapsed =
                used.and_then(|used| used.duration_since(std::time::SystemTime::UNIX_EPOCH).ok());
            result.push(CatalogueEntry {
                archive: descriptor,
                last_used_at: elapsed.and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok()),
            });
        }
    }
    result.sort_by_key(|offer| std::cmp::Reverse(offer.last_used_at));
    Ok(result)
}

/// What the node that sent `request` should cache.
pub(crate) async fn catalogue(s: &Service, node: &str, request: &Value) -> Result<Catalogue> {
    let mut offers = catalog(s, node).await?;
    if request[ADAPTIVE_CACHE] != true {
        limit_to_fixed_cache(&mut offers);
        return Ok(Catalogue::Fixed(offers));
    }
    Ok(Catalogue::Adaptive {
        offers,
        free_space_target_bytes: free_space_target(s).await?,
    })
}

/// Below this, idle environments expire. Zero when nothing keeps it free.
async fn free_space_target(s: &Service) -> Result<u64> {
    let policy = s.store.read(|db| db.conversation_retention()).await?;
    let target = policy.native_reserve_gi_b.unwrap_or_default();
    Ok(u64::from(target) * 1024 * 1024 * 1024)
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
        .map(|offer| offer.archive)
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
    let id = text(project, "id");
    crate::execution::project_seed_path(root, plan, id)?;
    let pinned = seed::open(Path::new(text(plan, "projectRoot")), id).await?;
    let (descriptor, file) = match pinned {
        Some(pinned) => pinned,
        None => {
            let source = crate::execution::project_seed_source(root, plan, id).await?;
            build(&s.config, project, &source, revision).await?
        }
    };
    if descriptor.hash != body["hash"] {
        return Err(Error::conflict("Project archive identity changed."));
    }
    response(file).await
}

struct Maintenance {
    /// Replaces the budget that follows free space.
    #[cfg(test)]
    capacity: Option<u64>,
    /// Replaces the free space of the disk.
    #[cfg(test)]
    space: Option<Space>,
    // No complete descriptor exists for a ZIP that hit the encoder limit.
    // Keep at most one such identity per registered project in this worker.
    oversized: HashMap<String, (String, String)>,
    // The archive each registered project offered at its last look.
    offered: HashMap<String, Option<String>>,
    #[cfg(test)]
    packing: Option<Arc<tokio::sync::Barrier>>,
}

impl Maintenance {
    fn new() -> Self {
        Self {
            #[cfg(test)]
            capacity: None,
            #[cfg(test)]
            space: None,
            oversized: HashMap::new(),
            offered: HashMap::new(),
            #[cfg(test)]
            packing: None,
        }
    }

    #[cfg(test)]
    fn fixed(capacity: u64) -> Self {
        Self {
            capacity: Some(capacity),
            // Whatever the machine that runs the tests has.
            space: Some(Space {
                free: u64::MAX,
                usable: u64::MAX,
            }),
            ..Self::new()
        }
    }

    /// The format limit rather than the current budget: a temporarily small
    /// budget must not make a version look unpackable.
    fn archive_limit(&self) -> u64 {
        #[cfg(test)]
        if let Some(capacity) = self.capacity {
            return capacity;
        }
        MAX_ARCHIVE_BYTES
    }

    fn space(&self, root: &Path) -> Result<Space> {
        #[cfg(test)]
        if let Some(space) = self.space {
            // As on a disk that a checkout has filled.
            let mut staged = std::fs::read_dir(root.join("project-archive-staging"))
                .into_iter()
                .flatten();
            return Ok(if staged.next().is_some() {
                Space { free: 0, usable: 0 }
            } else {
                space
            });
        }
        retention::manager_space(root)
    }

    /// Like a start, a build that takes the place of the project's previous archive
    /// may use the floor however full the disk is.
    fn budget(&self, space: Space, inventory: &Inventory) -> Budget {
        #[cfg(test)]
        if let Some(capacity) = self.capacity {
            return Budget::fixed(capacity);
        }
        let budget = inventory.budget(space.usable);
        if inventory.is_replacement() {
            budget.at_least(Budget::floor())
        } else {
            budget
        }
    }
}

/// Whether a speculative build is worth starting. Its size is estimated from the
/// `evicted` version of the same revision, or from the `replaced` revision.
async fn worth_building(
    root: &Path,
    state: &Maintenance,
    space: Space,
    evicted: Option<&Archive>,
    replaced: Option<&Archive>,
) -> Result<bool> {
    let Some(archive) = evicted.or(replaced) else {
        // Its size is unknown. Leave a disk without spare space to running work.
        return Ok(space.usable > 0);
    };
    let inventory = Inventory::of_manager(root)
        .await?
        .replacing(&archive.key, Path::new(""));
    // The build holds a whole checkout beside its archive.
    let scratch = archive.bytes.saturating_add(archive.logical_bytes);
    // Without its successor, an active project would be cloned on its next start.
    let room = if inventory.is_replacement() {
        space.usable.max(space.free / 2)
    } else {
        space.usable
    };
    let budget = state.budget(space, &inventory);
    Ok(scratch <= room && inventory.background_fits(archive.bytes, budget))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Refreshed {
    /// Nothing to build: current, not archiveable or known not to fit.
    Settled,
    Published,
    /// The build produced nothing to offer: too large, or no spare room.
    Unfit,
    /// The remote or the offer changed meanwhile, so nothing was published. The
    /// project needs another look.
    Moved,
}

async fn refresh(s: &Service, project: &Value, state: &mut Maintenance) -> Result<Refreshed> {
    if project["sourceMode"] == "local" {
        return Ok(Refreshed::Settled);
    }
    let agents = s.store.agent_snapshots().await?;
    let Some(agent) = agents.iter().find(|agent| {
        crate::service::allowed(
            &crate::service::policy(agent)["projects"],
            text(project, "id"),
        )
    }) else {
        return Ok(Refreshed::Settled);
    };
    let (credentials, authorization) =
        crate::plugins::run_credentials::for_refresh(s, agent, project).await?;
    let recheck = || authorization.recheck();

    let source = Path::new(text(project, "path"));
    let mut previous = latest(&s.config, project).await?;
    let mut retired = None;
    let remote = crate::project_git::refresh_target(
        source,
        project,
        &s.config,
        &credentials,
        &authorization,
    )
    .await;
    recheck().await?;
    let hash_origin = |origin: &str| blake3::hash(origin.as_bytes()).to_hex().to_string();

    let data = &s.config.data_dir;
    let project_key = key(project);
    let index = data
        .join("project-archives")
        .join(format!("{project_key}.json"));

    if let Some(descriptor) = &previous {
        let obsolete = match &remote {
            Ok(RefreshTarget::Remote { revision, origin }) => {
                descriptor.revision != *revision
                    || descriptor.origin_hash.as_ref() != Some(&hash_origin(origin))
            }
            Ok(RefreshTarget::MissingBranch) => true,
            Ok(RefreshTarget::Local) => {
                // A local fallback clone records its registered source as
                // origin. Keep that run seed only while the branch matches.
                if let Some(hash) = &descriptor.origin_hash {
                    hash != &hash_origin(text(project, "path"))
                        || crate::project_git::local_branch_revision(source, project, &s.config)
                            .await
                            .as_ref()
                            .ok()
                            != Some(&descriptor.revision)
                } else {
                    false
                }
            }
            // A new remote may be unreachable. Keep a matching offer on
            // transient network failures, but retire a known origin change.
            Err(_) => {
                let current = crate::project_git::origin(source, &s.config)
                    .await
                    .and_then(|raw| crate::project_git::remote(&raw, &credentials).ok())
                    .map(|origin| hash_origin(&origin));
                current != descriptor.origin_hash
            }
        };
        if obsolete {
            // Stop offering an obsolete version even if cloning fails. Keep
            // originless run seeds when there is no remote, and never undo a
            // foreground publication made during lookup.
            let _guard = lock().lock().await;
            if latest(&s.config, project).await? != previous {
                return Ok(Refreshed::Moved);
            }
            retention::retire(&index)?;
            if matches!(
                remote,
                Ok(RefreshTarget::MissingBranch | RefreshTarget::Local)
            ) {
                // Nothing will replace it.
                retention::settle(&index);
            }
            retired = previous.take();
        }
    }

    let RefreshTarget::Remote { revision, origin } = remote? else {
        return Ok(Refreshed::Settled);
    };
    let origin_hash = hash_origin(&origin);
    if let Some(descriptor) = &previous
        && cached(data, descriptor).await?.is_some()
    {
        state.oversized.remove(&project_key);
        return Ok(Refreshed::Settled);
    }

    if state
        .oversized
        .get(&project_key)
        .is_some_and(|(head, remote)| head == &revision && remote == &origin_hash)
    {
        return Ok(Refreshed::Settled);
    }
    state.oversized.remove(&project_key);

    if previous.is_none() && retired.is_none() {
        // An earlier build of this revision did not finish.
        retired = retention::retired(&index);
    }
    // Eviction keeps the last measured size. Retry only when it could fit, even
    // across a manager restart.
    let space = state.space(data)?;
    if !worth_building(data, state, space, previous.as_ref(), retired.as_ref()).await? {
        return Ok(Refreshed::Settled);
    }
    let _build = retention::BackgroundBuild::begin(data, space);

    // Keep slow work outside the foreground lock and its .tmp cleanup.
    let root = data.join("project-archive-staging");
    crate::skills::private_dir(&root).await?;
    let temporary = tempfile::tempdir_in(root)?;
    let target = temporary.path().join("repository");
    let remote = incremental::Remote {
        config: &s.config,
        credentials: &credentials,
        project,
        origin: &origin,
        revision: &revision,
    };
    let checkout = Box::pin(remote.checkout(&target, retired.as_ref(), recheck)).await;
    recheck().await?;
    if checkout.as_ref().is_err_and(|error| error.status == 409) {
        // The registered repository names another remote now.
        return Ok(Refreshed::Moved);
    }
    checkout?;
    if crate::project_git::revision(&target, &s.config).await? != revision
        || crate::project_git::origin(&target, &s.config)
            .await
            .as_ref()
            != Some(&origin)
    {
        return Ok(Refreshed::Moved);
    }

    let temp = tempfile::NamedTempFile::new_in(temporary.path())?;
    let output = temp.reopen()?;

    #[cfg(test)]
    if let Some(barrier) = &state.packing {
        barrier.wait().await;
        barrier.wait().await;
    }

    let limit = state.archive_limit();
    let packed =
        tokio::task::spawn_blocking(move || archive::pack_for_refresh(&target, output, limit))
            .await
            .map_err(Error::internal)??;
    let Some(logical_bytes) = packed else {
        state.oversized.insert(project_key, (revision, origin_hash));
        retention::settle(&index);
        return Ok(Refreshed::Unfit);
    };
    let (hash, bytes) = fingerprint(temp.reopen()?).await?;
    let contents = seed::contents(temp.reopen()?).await?;
    // Background packing can outlast the branch or a change of remote.
    let confirmed = crate::project_git::refresh_target(
        source,
        project,
        &s.config,
        &credentials,
        &authorization,
    )
    .await?;
    if !matches!(confirmed, RefreshTarget::Remote { revision: tip, origin: url } if tip == revision && url == origin)
    {
        return Ok(Refreshed::Moved);
    }

    let descriptor = Archive {
        project_id: text(project, "id").into(),
        revision,
        origin_hash: Some(origin_hash),
        key: project_key,
        hash,
        bytes,
        logical_bytes,
    };
    descriptor.validate()?;

    let _guard = lock().lock().await;
    let offered = latest(&s.config, project).await?;
    if offered != previous {
        // A conversation published meanwhile, perhaps the revision it resolved
        // before the one built here.
        let same = offered.is_some_and(|offered| {
            offered.revision == descriptor.revision && offered.origin_hash == descriptor.origin_hash
        });
        return Ok(if same {
            Refreshed::Settled
        } else {
            Refreshed::Moved
        });
    }

    // Repacking an immutable run seed can restore the exact same hash
    // without changing its descriptor while a fresh clone is being packed.
    if let Some(descriptor) = &previous
        && cached(data, descriptor).await?.is_some()
    {
        return Ok(Refreshed::Settled);
    }

    recheck().await?;
    let inventory = Inventory::of_manager(data)
        .await?
        .replacing(&descriptor.key, &descriptor.path(data));
    // The checkout still takes space here. Measuring again would refuse what was
    // approved, and the next pass would build it again.
    let budget = state.budget(space, &inventory);
    let resident = inventory.background_fits(bytes, budget);
    if resident {
        inventory.admit_background(bytes, budget).await?;
        retention::date(
            temp.path(),
            retention::project_last_use(data, &descriptor.key),
        );
        tokio::fs::rename(temp.path(), descriptor.path(data)).await?;
    }

    // A deferred build leaves exactly the same state as eviction. Both the
    // catalog and checkout require a resident ZIP in addition to this hint.
    let recorded = seed::Recorded {
        archive: descriptor,
        contents: Some(contents),
    };
    recheck().await?;
    crate::native::atomic_write(&index, &serde_json::to_vec(&recorded)?).await?;
    retention::settle(&index);
    Ok(if resident {
        Refreshed::Published
    } else {
        Refreshed::Unfit
    })
}

/// Bring the cache back within what the disk allows. A build only replaces what
/// it needs, so obsolete archives and lost free space are handled here.
async fn tidy(s: &Service, registered: &HashSet<String>) -> Result<()> {
    let data = &s.config.data_dir;
    let _guard = lock().lock().await;
    let directory = data.join("project-archives");
    crate::skills::private_dir(&directory).await?;
    // A native node on the same disk expires environments below that target.
    retention::follow_free_space_target(&directory, free_space_target(s).await?).await?;
    retention::forget_projects(data, registered).await?;
    // Without an index, nothing on the manager can look these up.
    let inventory = Inventory::of_manager(data).await?;
    inventory.remove_superseded().await?;
    let inventory = Inventory::of_manager(data).await?;
    inventory
        .trim(retention::manager_space(data)?.usable)
        .await?;
    Ok(())
}

/// Starts a full pass: tidies the cache, then takes every registered project.
async fn begin_pass(s: &Service, state: &mut Maintenance) -> Result<VecDeque<String>> {
    let mut projects = s
        .store
        .projects()
        .await?
        .into_iter()
        .map(serde_json::to_value)
        .collect::<serde_json::Result<Vec<_>>>()?;
    let keys: HashSet<_> = projects.iter().map(key).collect();
    state.oversized.retain(|key, _| keys.contains(key));
    if let Err(error) = tidy(s, &keys).await {
        tracing::warn!(status = error.status, "Project archive cleanup deferred");
    }

    // Spare room goes to the projects in use first.
    projects.sort_by_cached_key(|project| {
        std::cmp::Reverse(retention::project_last_use(
            &s.config.data_dir,
            &key(project),
        ))
    });
    let ids: VecDeque<_> = projects
        .iter()
        .map(|project| text(project, "id").to_owned())
        .collect();
    let known: HashSet<_> = ids.iter().cloned().collect();
    s.archive_requests.retain(&known);
    state.offered.retain(|id, _| known.contains(id));
    Ok(ids)
}

/// Refreshes one project as it is registered now, for a request or a full pass.
async fn look_at(s: &Service, id: &str, requested: Option<Instant>, state: &mut Maintenance) {
    let started = Instant::now();
    // A pass can reach a project before its request is due, and answers it.
    let requested = requested.or(s.archive_requests.answer(id));
    let refreshed = async {
        let Some(project) = s.store.project(id).await? else {
            return Ok(Refreshed::Settled);
        };
        let project = serde_json::to_value(project)?;
        let refreshed = refresh(s, &project, state).await;

        // Conversations publish too, and a failed refresh can retire an offer.
        let offered = match latest(&s.config, &project).await? {
            Some(offer) if cached(&s.config.data_dir, &offer).await?.is_some() => Some(offer.hash),
            _ => None,
        };
        let known = state.offered.insert(id.to_owned(), offered.clone());
        if known.flatten() != offered {
            s.archive_requests.offers_changed();
        }
        refreshed
    }
    .await;

    // An unchanged project met by a pass took nothing worth resting for. A build that
    // cannot be offered gains nothing from pushes, so it stays at the pace of a pass.
    let rest = match refreshed {
        Ok(Refreshed::Settled) if requested.is_none() => None,
        Ok(Refreshed::Unfit) => Some(requests::MAX_REST),
        _ => Some(requests::rest_after(started.elapsed())),
    };
    if let Some(rest) = rest {
        s.archive_requests.rest(id, rest);
    }

    match refreshed {
        Ok(Refreshed::Settled | Refreshed::Unfit) => {}
        Ok(Refreshed::Published) => {
            tracing::info!(
                target: "cairn_performance",
                operation = "project_archive_refresh",
                trigger = if requested.is_some() { "request" } else { "pass" },
                waited_ms = requested.map_or(0, |at| (started - at).as_millis() as u64),
                elapsed_ms = started.elapsed().as_millis() as u64,
            );
            // A conversation that resolved the branch before the push may still
            // publish its older revision over this one. Look once more after the rest.
            if requested.is_some() {
                s.archive_requests.add([id.to_owned()]);
            }
        }
        Ok(Refreshed::Moved) => s.archive_requests.add([id.to_owned()]),
        Err(error) => tracing::warn!(
            status = error.status,
            "Project archive refresh deferred; foreground fetch remains authoritative"
        ),
    }
}

/// Requests go first, but a running pass keeps every other turn.
fn next_turn(
    requests: &Requests,
    pass: &mut VecDeque<String>,
    served_request: &mut bool,
) -> Option<(String, Option<Instant>)> {
    let request = if *served_request && !pass.is_empty() {
        None
    } else {
        requests.take_due()
    };
    *served_request = request.is_some();
    request
        .map(|(id, at)| (id, Some(at)))
        .or_else(|| pass.pop_front().map(|id| (id, None)))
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

    let mut state = Maintenance::new();
    let mut pass = VecDeque::new();
    let mut next_pass = Instant::now();
    let mut served_request = false;
    loop {
        if pass.is_empty() && next_pass <= Instant::now() {
            pass = begin_pass(&s, &mut state).await.unwrap_or_default();
            next_pass = Instant::now() + PASS_PERIOD;
        }

        let next = next_turn(&s.archive_requests, &mut pass, &mut served_request);
        let Some((id, requested)) = next else {
            tokio::select! {
                () = s.shutdown.cancelled() => return,
                () = s.archive_requests.due() => {},
                () = tokio::time::sleep_until(next_pass) => {},
            }
            continue;
        };
        tokio::select! {
            () = s.shutdown.cancelled() => return,
            () = look_at(&s, &id, requested, &mut state) => {},
        }
        if requested.is_none() && pass.is_empty() {
            next_pass = Instant::now() + PASS_PERIOD;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn git(path: &Path, args: &[&str]) {
        let output = std::process::Command::new("git")
            .arg("-C")
            .arg(path)
            .args(["-c", "user.name=Test", "-c", "user.email=test@example.org"])
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    }

    async fn checkout_tree(
        source: &Path,
        target: &Path,
        project: &Value,
        config: &Config,
    ) -> Result<bool> {
        checkout(source, target, project, config, &[], None, false)
            .await
            .map(|checkout| checkout == Checkout::Tree)
    }

    async fn repository(s: &Service, path: &Path, seed: u64) -> Value {
        use rand::{RngCore, SeedableRng};

        std::fs::create_dir(path).unwrap();
        git(path, &["init", "-b", "main"]);
        let mut bytes = vec![0; 128 * 1024];
        rand::rngs::StdRng::seed_from_u64(seed).fill_bytes(&mut bytes);
        std::fs::write(path.join("binary"), bytes).unwrap();
        git(path, &["add", "."]);
        git(path, &["commit", "-m", "init"]);
        git(path, &["remote", "add", "origin", path.to_str().unwrap()]);

        let input = serde_json::from_value(json!({
            "settings": { "name": format!("repo{seed}"), "path": path },
        }))
        .unwrap();
        serde_json::to_value(s.create_project(input, None, |_| Ok(())).await.unwrap()).unwrap()
    }

    async fn sweep(s: &Service, projects: &[Value], capacity: u64) -> Vec<Archive> {
        let mut state = Maintenance::fixed(capacity);
        let mut result = Vec::new();
        for project in projects {
            refresh(s, project, &mut state).await.unwrap();
            result.push(latest(&s.config, project).await.unwrap().unwrap());
        }
        result
    }

    async fn service(root: &tempfile::TempDir) -> Arc<Service> {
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
        let s = Service::new(config).await.unwrap();
        clean_interrupted_downloads(&s.config.data_dir)
            .await
            .unwrap();
        s
    }

    #[tokio::test]
    async fn the_only_project_replaces_its_archive_in_one_refresh_and_leaves_none_behind() {
        let root = tempfile::tempdir().unwrap();
        let s = service(&root).await;
        let path = root.path().join("only");
        let project = repository(&s, &path, 1).await;
        let data = &s.config.data_dir;
        // Room for one of its archives, not two.
        let capacity = 400 * 1024;
        let first = sweep(&s, std::slice::from_ref(&project), capacity).await;
        assert!(available(data, &first).await.unwrap());

        git(&path, &["commit", "--allow-empty", "-m", "move"]);
        let second = sweep(&s, std::slice::from_ref(&project), capacity).await;
        assert_ne!(first[0].hash, second[0].hash);
        assert!(available(data, &second).await.unwrap());
        assert!(!available(data, &first).await.unwrap());

        // A project removed from the installation gives its archive up later.
        let unregistered = HashSet::new();
        tidy(&s, &unregistered).await.unwrap();
        assert!(available(data, &second).await.unwrap());
        let index = data
            .join("project-archives")
            .join(format!("{}.json", second[0].key));
        let written = std::time::SystemTime::now() - Duration::from_secs(25 * 60 * 60);
        let index = std::fs::File::open(index).unwrap();
        index.set_modified(written).unwrap();
        tidy(&s, &unregistered).await.unwrap();
        assert!(!available(data, &second).await.unwrap());
        s.shutdown.cancel();
    }

    #[tokio::test]
    async fn a_conversation_holding_the_previous_archive_does_not_block_the_next_one() {
        let root = tempfile::tempdir().unwrap();
        let s = service(&root).await;
        let path = root.path().join("only");
        let project = repository(&s, &path, 1).await;
        let data = &s.config.data_dir;
        // Room for one of its archives, not two.
        let capacity = 400 * 1024;
        let first = sweep(&s, std::slice::from_ref(&project), capacity).await;
        std::fs::hard_link(first[0].path(data), root.path().join("pin.zip")).unwrap();

        git(&path, &["commit", "--allow-empty", "-m", "move"]);
        let second = sweep(&s, std::slice::from_ref(&project), capacity).await;
        assert_ne!(first[0].hash, second[0].hash);
        assert!(available(data, &second).await.unwrap());
        assert!(available(data, &first).await.unwrap());
        s.shutdown.cancel();
    }

    #[tokio::test]
    async fn a_push_is_prepared_in_the_place_of_the_previous_archive_on_a_full_disk() {
        let root = tempfile::tempdir().unwrap();
        let s = service(&root).await;
        let path = root.path().join("only");
        let project = repository(&s, &path, 1).await;
        let data = &s.config.data_dir;
        let first = sweep(&s, std::slice::from_ref(&project), 1024 * 1024).await;
        git(&path, &["commit", "--allow-empty", "-m", "move"]);

        // Nothing is free beyond the reserve, and the checkout does not even fit.
        let mut full = Maintenance::new();
        full.space = Some(Space { free: 1, usable: 0 });
        refresh(&s, &project, &mut full).await.unwrap();
        assert!(latest(&s.config, &project).await.unwrap().is_none());
        assert!(first[0].path(data).exists());

        // Also after an earlier pass that could not build it.
        full.space = Some(Space {
            free: 1024 * 1024 * 1024,
            usable: 0,
        });
        refresh(&s, &project, &mut full).await.unwrap();
        let second = latest(&s.config, &project).await.unwrap().unwrap();
        assert_ne!(first[0].hash, second.hash);
        assert!(available(data, &[second]).await.unwrap());

        // The checkout itself must not make the disk look too full for its archive.
        let mut roomy = Maintenance::new();
        roomy.space = Some(Space {
            free: 2 * 1024 * 1024,
            usable: 2 * 1024 * 1024,
        });
        let third = repository(&s, &root.path().join("third"), 3).await;
        refresh(&s, &third, &mut roomy).await.unwrap();
        let built = latest(&s.config, &third).await.unwrap().unwrap();
        assert!(available(data, &[built]).await.unwrap());

        // Without a previous archive, the reserve stays for running work.
        let other = repository(&s, &root.path().join("other"), 2).await;
        refresh(&s, &other, &mut full).await.unwrap();
        assert!(latest(&s.config, &other).await.unwrap().is_none());
        s.shutdown.cancel();
    }

    #[tokio::test]
    async fn only_nodes_that_size_their_cache_learn_the_free_space_target() {
        let root = tempfile::tempdir().unwrap();
        let s = service(&root).await;
        let policy = json!({ "inactivityDays": 7, "nativeReserveGiB": 100 });
        s.save_conversation_retention(policy).await.unwrap();
        let node = crate::config::id();
        let ask = async |request| {
            let answer = catalogue(&s, &node, &request).await.unwrap();
            serde_json::to_value(answer).unwrap()
        };
        assert_eq!(ask(json!({})).await, json!([]));
        assert_eq!(
            ask(json!({ ADAPTIVE_CACHE: true })).await,
            json!({ "offers": [], "freeSpaceTargetBytes": 100u64 << 30 })
        );

        // The manager's own cache keeps it too.
        tidy(&s, &HashSet::new()).await.unwrap();
        let recorded = s.config.data_dir.join("project-archives/free-space-target");
        let recorded = std::fs::read_to_string(recorded).unwrap();
        assert_eq!(recorded, (100u64 << 30).to_string());
        s.shutdown.cancel();
    }

    #[tokio::test]
    async fn unreadable_index_preserves_residents_without_blocking_spare_capacity() {
        let root = tempfile::tempdir().unwrap();
        let s = service(&root).await;
        let projects = [
            repository(&s, &root.path().join("first"), 1).await,
            repository(&s, &root.path().join("second"), 2).await,
            repository(&s, &root.path().join("third"), 3).await,
        ];
        let capacity = 640 * 1024;
        let data = &s.config.data_dir;
        let first = sweep(&s, &projects[..1], capacity).await;
        let index = data
            .join("project-archives")
            .join(format!("{}.json", first[0].key));
        std::fs::remove_file(&index).unwrap();
        std::fs::create_dir(&index).unwrap();

        let others = sweep(&s, &projects[1..], capacity).await;
        assert!(available(data, &first).await.unwrap());
        assert!(available(data, &others[..1]).await.unwrap());
        assert!(!available(data, &others[1..]).await.unwrap());
        assert_eq!(sweep(&s, &projects[1..], capacity).await, others);
        s.shutdown.cancel();
    }

    #[tokio::test]
    async fn removed_origin_retires_remote_offer_but_preserves_originless_seed() {
        let root = tempfile::tempdir().unwrap();
        let s = service(&root).await;
        let path = root.path().join("repo");
        let project = repository(&s, &path, 1).await;
        let mut state = Maintenance::fixed(MAX_ARCHIVE_BYTES);
        refresh(&s, &project, &mut state).await.unwrap();
        let old = latest(&s.config, &project).await.unwrap().unwrap();

        // A transport failure at the same origin must not churn its ZIP.
        let mirror = root.path().join("mirror");
        git(&path, &["clone", "--bare", ".", mirror.to_str().unwrap()]);
        git(
            &path,
            &["remote", "set-url", "origin", mirror.to_str().unwrap()],
        );
        refresh(&s, &project, &mut state).await.unwrap();
        let indexed = latest(&s.config, &project).await.unwrap().unwrap();
        let offline = root.path().join("offline");
        std::fs::rename(&mirror, &offline).unwrap();
        assert!(refresh(&s, &project, &mut state).await.is_err());
        assert_eq!(latest(&s.config, &project).await.unwrap(), Some(indexed));
        std::fs::rename(&offline, &mirror).unwrap();

        // An unreachable replacement must not keep the old remote's offer.
        let missing = root.path().join("missing");
        git(
            &path,
            &["remote", "set-url", "origin", missing.to_str().unwrap()],
        );
        assert!(refresh(&s, &project, &mut state).await.is_err());
        assert!(latest(&s.config, &project).await.unwrap().is_none());

        git(
            &path,
            &["remote", "set-url", "origin", path.to_str().unwrap()],
        );
        refresh(&s, &project, &mut state).await.unwrap();
        assert!(latest(&s.config, &project).await.unwrap().is_some());

        // An invalid HTTPS URL is rejected before contacting a provider.
        git(&path, &["remote", "set-url", "origin", "https://["]);
        assert!(refresh(&s, &project, &mut state).await.is_err());
        assert!(latest(&s.config, &project).await.unwrap().is_none());

        git(
            &path,
            &["remote", "set-url", "origin", mirror.to_str().unwrap()],
        );
        refresh(&s, &project, &mut state).await.unwrap();
        assert!(latest(&s.config, &project).await.unwrap().is_some());
        git(&path, &["remote", "remove", "origin"]);
        refresh(&s, &project, &mut state).await.unwrap();
        assert!(latest(&s.config, &project).await.unwrap().is_none());

        let target = root.path().join("fallback");
        crate::project_git::clone(&path, &target, &project, &s.config, &[])
            .await
            .unwrap();
        let (local, _) = build(&s.config, &project, &target, &old.revision)
            .await
            .unwrap();
        assert!(local.origin_hash.is_some());
        refresh(&s, &project, &mut state).await.unwrap();
        assert_eq!(latest(&s.config, &project).await.unwrap(), Some(local));
        git(&path, &["commit", "--allow-empty", "-m", "move"]);
        refresh(&s, &project, &mut state).await.unwrap();
        assert!(latest(&s.config, &project).await.unwrap().is_none());
        s.shutdown.cancel();
    }

    #[tokio::test]
    async fn moving_tips_reuse_verified_objects_without_retaining_deleted_files_or_private_edits() {
        use incremental::{Remote, Transfer};
        use rand::{RngCore, SeedableRng};
        let root = tempfile::tempdir().unwrap();
        let s = service(&root).await;
        let path = root.path().join("repo");
        let project = repository(&s, &path, 8).await;
        let mut bytes = vec![0; 9 * 1024 * 1024];
        rand::rngs::StdRng::seed_from_u64(42).fill_bytes(&mut bytes);
        std::fs::write(path.join("large"), &bytes).unwrap();
        git(&path, &["add", "large"]);
        git(&path, &["commit", "-m", "large tree"]);

        let first = root.path().join("first");
        checkout_tree(&path, &first, &project, &s.config)
            .await
            .unwrap();
        let base = latest(&s.config, &project).await.unwrap().unwrap();
        git(&path, &["tag", "previous"]);
        let deleted = crate::project_git::git(
            &s.config,
            &[],
            &["-C", first.to_str().unwrap(), "rev-parse", "HEAD:binary"],
        )
        .await
        .unwrap();
        std::fs::write(first.join("large"), b"private").unwrap();
        git(&path, &["rm", "binary"]);
        git(&path, &["commit", "-m", "small change"]);
        git(&path, &["commit", "--allow-empty", "-m", "another change"]);
        git(&path, &["tag", "current"]);
        let next = crate::project_git::revision(&path, &s.config)
            .await
            .unwrap();
        let remote = Remote {
            config: &s.config,
            project: &project,
            credentials: &[],
            origin: path.to_str().unwrap(),
            revision: &next,
        };
        let allow = || std::future::ready(Ok(()));
        std::fs::create_dir_all(&s.config.home).unwrap();
        std::fs::write(
            s.config.home.join(".gitconfig"),
            "[fetch]\nprune = true\npruneTags = true\n",
        )
        .unwrap();
        let target = root.path().join("target");
        let transfer = remote.checkout(&target, Some(&base), allow).await.unwrap();
        assert_eq!(transfer, Transfer::Reused);
        assert_eq!(std::fs::read(target.join("large")).unwrap(), bytes);
        assert!(!target.join("binary").exists());
        assert_eq!(
            crate::project_git::revision(&target, &s.config)
                .await
                .unwrap(),
            next
        );
        git(&target, &["fsck", "--full"]);
        git(&target, &["diff", "--exit-code", "@{u}"]);
        for object in [&base.revision, &deleted] {
            assert!(
                !std::process::Command::new("git")
                    .current_dir(&target)
                    .args(["cat-file", "-e", object])
                    .status()
                    .unwrap()
                    .success()
            );
        }
        let denied = root.path().join("denied");
        let calls = std::cell::Cell::new(0);
        let revoked = || {
            calls.set(calls.get() + 1);
            std::future::ready(if calls.get() > 1 {
                Err(Error::forbidden("Revoked during pack reuse"))
            } else {
                Ok(())
            })
        };
        assert_eq!(
            remote
                .checkout(&denied, Some(&base), revoked)
                .await
                .unwrap_err()
                .status,
            403
        );
        assert!(!denied.exists());

        // Unlike protocol v2, v0 advertises the default branch to a
        // single-branch clone even when the branch was named explicitly.
        std::fs::write(
            s.config.home.join(".gitconfig"),
            "[protocol]\nversion = 0\n[clone]\ndefaultRemoteName = upstream\n",
        )
        .unwrap();
        let mut replaced = base.clone();
        replaced.origin_hash = Some("0".repeat(64));
        let other = root.path().join("other");
        assert_eq!(
            remote
                .checkout(&other, Some(&replaced), allow)
                .await
                .unwrap(),
            Transfer::Cloned
        );

        // Fresh and reused seeds must expose the same refs and follow tags
        // normally on the agent's next fetch.
        let mut refs = Vec::new();
        for checkout in [&other, &target] {
            refs.push(
                crate::project_git::git(
                    &s.config,
                    &[],
                    &[
                        "-C",
                        checkout.to_str().unwrap(),
                        "for-each-ref",
                        "--format=%(refname)",
                    ],
                )
                .await
                .unwrap(),
            );
            git(checkout, &["fetch", "origin"]);
            git(checkout, &["show-ref", "--verify", "refs/tags/current"]);
        }
        assert_eq!(refs[0], refs[1]);
        assert!(refs[0].contains("refs/remotes/origin/main"));
        assert!(!refs[0].contains("refs/tags/"));

        let zip = base.path(&s.config.data_dir);
        let mut damaged = std::fs::read(&zip).unwrap();
        damaged[0] ^= 1;
        std::fs::write(&zip, damaged).unwrap();
        let fallback = root.path().join("fallback");
        assert_eq!(
            remote
                .checkout(&fallback, Some(&base), allow)
                .await
                .unwrap(),
            Transfer::Cloned
        );
        assert_eq!(
            crate::project_git::revision(&fallback, &s.config)
                .await
                .unwrap(),
            next
        );
        assert_eq!(std::fs::read(first.join("large")).unwrap(), b"private");
        git(&target, &["fetch", "--unshallow", "origin"]);
        git(&target, &["cat-file", "-e", &deleted]);
        s.shutdown.cancel();
    }

    #[tokio::test]
    async fn checkout_rejects_an_origin_replaced_after_resolution_at_the_same_commit() {
        let root = tempfile::tempdir().unwrap();
        let s = service(&root).await;
        let path = root.path().join("repo");
        let project = repository(&s, &path, 10).await;
        let (revision, origin) =
            crate::project_git::remote_revision_authorized(&path, &project, &s.config, &[], || {
                std::future::ready(Ok(()))
            })
            .await
            .unwrap()
            .unwrap();
        let remote = incremental::Remote {
            config: &s.config,
            project: &project,
            credentials: &[],
            origin: &origin,
            revision: &revision,
        };
        let mirror = root.path().join("mirror");
        git(&path, &["clone", "--bare", ".", mirror.to_str().unwrap()]);
        git(
            &path,
            &["remote", "set-url", "origin", mirror.to_str().unwrap()],
        );
        let target = root.path().join("target");
        let result = remote
            .checkout(&target, None, || std::future::ready(Ok(())))
            .await;
        assert_eq!(result.unwrap_err().status, 409);
        assert!(!target.exists());
        s.shutdown.cancel();
    }

    #[tokio::test]
    async fn refresh_rejects_a_replaced_project_before_publishing() {
        let root = tempfile::tempdir().unwrap();
        let s = service(&root).await;
        let path = root.path().join("repo");
        let mut project = repository(&s, &path, 9).await;
        project["revision"] = "stale".into();
        let mut state = Maintenance::fixed(MAX_ARCHIVE_BYTES);
        assert_eq!(
            refresh(&s, &project, &mut state).await.unwrap_err().status,
            403
        );
        assert!(latest(&s.config, &project).await.unwrap().is_none());
        s.shutdown.cancel();
    }

    #[tokio::test]
    async fn missing_branch_releases_space_without_allowing_stale_checkout() {
        let root = tempfile::tempdir().unwrap();
        let s = service(&root).await;
        let path = root.path().join("repo");
        let projects = [
            repository(&s, &path, 1).await,
            repository(&s, &root.path().join("other"), 2).await,
        ];
        let capacity = 384 * 1024;
        let cold = sweep(&s, &projects, capacity).await;
        assert!(available(&s.config.data_dir, &cold[..1]).await.unwrap());
        assert!(!available(&s.config.data_dir, &cold[1..]).await.unwrap());
        git(&path, &["branch", "-m", "other"]);
        let target = root.path().join("demand");
        assert!(
            checkout_tree(&path, &target, &projects[0], &s.config)
                .await
                .is_err()
        );

        let mut state = Maintenance::fixed(capacity);
        refresh(&s, &projects[0], &mut state).await.unwrap();
        assert!(latest(&s.config, &projects[0]).await.unwrap().is_none());
        let next = sweep(&s, &projects[1..], capacity).await;
        assert!(available(&s.config.data_dir, &next).await.unwrap());
        assert!(!cold[0].path(&s.config.data_dir).exists());
        s.shutdown.cancel();
    }

    #[tokio::test]
    async fn oversized_revisions_back_off_until_the_remote_changes() {
        let root = tempfile::tempdir().unwrap();
        let s = service(&root).await;
        let path = root.path().join("repo");
        let project = repository(&s, &path, 1).await;

        // An older clone of the same revision may have fit before eviction.
        let mut hint = sweep(&s, std::slice::from_ref(&project), MAX_ARCHIVE_BYTES)
            .await
            .remove(0);
        std::fs::remove_file(hint.path(&s.config.data_dir)).unwrap();
        hint.bytes = 32 * 1024;
        let index = s
            .config
            .data_dir
            .join("project-archives")
            .join(format!("{}.json", hint.key));
        std::fs::write(index, serde_json::to_vec(&hint).unwrap()).unwrap();

        let staging = s.config.data_dir.join("project-archive-staging");
        std::fs::remove_dir(&staging).unwrap();
        let mut state = Maintenance::fixed(64 * 1024);
        refresh(&s, &project, &mut state).await.unwrap();
        assert!(!available(&s.config.data_dir, &[hint]).await.unwrap());

        std::fs::remove_dir(&staging).unwrap();
        refresh(&s, &project, &mut state).await.unwrap();
        assert!(!staging.exists());

        git(&path, &["commit", "--allow-empty", "-m", "move"]);
        refresh(&s, &project, &mut state).await.unwrap();
        assert!(staging.exists());
        s.shutdown.cancel();
    }

    #[tokio::test]
    async fn maintenance_drops_a_tip_that_moved_while_packing() {
        let root = tempfile::tempdir().unwrap();
        let s = service(&root).await;
        let path = root.path().join("repo");
        let project = repository(&s, &path, 12).await;
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let mut state = Maintenance::fixed(MAX_ARCHIVE_BYTES);
        state.packing = Some(barrier.clone());
        let push = async {
            barrier.wait().await;
            git(&path, &["commit", "--allow-empty", "-m", "move"]);
            barrier.wait().await;
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(refresh(&s, &project, &mut state), push)
        })
        .await
        .unwrap();
        result.unwrap();
        assert!(latest(&s.config, &project).await.unwrap().is_none());
        s.shutdown.cancel();
    }

    #[tokio::test]
    async fn foreground_publication_wins_while_maintenance_is_packing() {
        let root = tempfile::tempdir().unwrap();
        let s = service(&root).await;
        let path = root.path().join("repo");
        let project = repository(&s, &path, 1).await;
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let mut state = Maintenance::fixed(MAX_ARCHIVE_BYTES);
        state.packing = Some(barrier.clone());

        let demand = async {
            barrier.wait().await;
            git(&path, &["commit", "--allow-empty", "-m", "move"]);
            let target = root.path().join("demand");
            assert!(
                checkout_tree(&path, &target, &project, &s.config)
                    .await
                    .unwrap()
            );
            let hot = latest(&s.config, &project).await.unwrap().unwrap();
            barrier.wait().await;
            hot
        };
        let (result, hot) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(refresh(&s, &project, &mut state), demand)
        })
        .await
        .expect("foreground must progress while a background build is paused");
        result.unwrap();
        assert_eq!(
            latest(&s.config, &project).await.unwrap(),
            Some(hot.clone())
        );
        assert!(available(&s.config.data_dir, &[hot]).await.unwrap());
        s.shutdown.cancel();
    }

    #[tokio::test]
    async fn a_change_during_the_build_discards_it() {
        for change in ["push", "older", "origin", "branch", "deletion", "rights"] {
            let root = tempfile::tempdir().unwrap();
            let s = service(&root).await;
            let path = root.path().join("repo");
            let project = repository(&s, &path, 1).await;
            let mirror = root.path().join("mirror");
            git(&path, &["clone", "--bare", ".", mirror.to_str().unwrap()]);
            let older = root.path().join("older");
            git(&path, &["clone", ".", older.to_str().unwrap()]);
            let old = crate::project_git::revision(&older, &s.config)
                .await
                .unwrap();
            git(&path, &["commit", "--allow-empty", "-m", "next"]);

            let barrier = Arc::new(tokio::sync::Barrier::new(2));
            let mut state = Maintenance::new();
            state.packing = Some(barrier.clone());

            let id = text(&project, "id").to_owned();
            let waiting = id.clone();
            let edit = async {
                barrier.wait().await;
                if change == "push" {
                    git(&path, &["commit", "--allow-empty", "-m", "move"]);
                } else if change == "older" {
                    // A conversation resolved the branch before the push.
                    build(&s.config, &project, &older, &old).await.unwrap();
                } else if change == "origin" {
                    let mirror = mirror.to_str().unwrap();
                    git(&path, &["remote", "set-url", "origin", mirror]);
                } else {
                    s.store
                        .transaction(move |db| {
                            if change == "deletion" {
                                return db.delete_project(&id);
                            }
                            if change == "rights" {
                                for agent in db.agents()? {
                                    db.remove_agent(&agent.id.to_string())?;
                                }
                                return Ok(());
                            }
                            let mut edited = db.project(&id)?.unwrap();
                            let revision = edited.revision.clone();
                            edited.settings.base_branch = "other".into();
                            edited.revision = crate::config::id();
                            db.save_project(&edited, Some(&revision)).map(|_| ())
                        })
                        .await
                        .unwrap();
                }
                barrier.wait().await;
            };
            tokio::time::timeout(Duration::from_secs(30), async {
                tokio::join!(look_at(&s, &waiting, None, &mut state), edit)
            })
            .await
            .unwrap();

            // A move asks for another look. An edit ends the authorization that the
            // build started with, and leaves the project to the next pass.
            let moved = ["push", "older", "origin"].contains(&change);
            let expected = if moved { vec![waiting] } else { Vec::new() };
            assert_eq!(s.archive_requests.waiting(), expected, "{change}");
            let offered = latest(&s.config, &project).await.unwrap();
            let expected = (change == "older").then_some(&old);
            assert_eq!(
                offered.as_ref().map(|offered| &offered.revision),
                expected,
                "{change}"
            );

            // The next look prepares what the remote has now.
            state.packing = None;
            if ["push", "older"].contains(&change) {
                let next = refresh(&s, &project, &mut state).await.unwrap();
                assert_eq!(next, Refreshed::Published);
                assert_eq!(
                    latest(&s.config, &project).await.unwrap().unwrap().revision,
                    crate::project_git::revision(&path, &s.config)
                        .await
                        .unwrap()
                );
            }
            s.shutdown.cancel();
        }
    }

    #[tokio::test]
    async fn an_origin_change_during_the_transfer_asks_for_another_look() {
        let root = tempfile::tempdir().unwrap();
        let s = service(&root).await;
        let path = root.path().join("repo");
        let project = repository(&s, &path, 1).await;
        let mirror = root.path().join("mirror");
        git(&path, &["clone", "--bare", ".", mirror.to_str().unwrap()]);

        // Git runs this between the lookup and the end of the clone.
        std::fs::create_dir_all(&s.config.home).unwrap();
        let hooks = root.path().join("hooks");
        std::fs::create_dir(&hooks).unwrap();
        let hook = hooks.join("post-checkout");
        std::fs::write(
            &hook,
            format!(
                "#!/bin/sh\nunset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE\ngit -C '{}' remote set-url origin '{}'\n",
                path.display(),
                mirror.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(
            &hook,
            <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
        )
        .unwrap();
        std::fs::write(
            s.config.home.join(".gitconfig"),
            format!("[core]\n\thooksPath = {}\n", hooks.display()),
        )
        .unwrap();

        let mut state = Maintenance::new();
        let refreshed = refresh(&s, &project, &mut state).await.unwrap();
        assert_eq!(refreshed, Refreshed::Moved);
        assert_eq!(latest(&s.config, &project).await.unwrap(), None);
        s.shutdown.cancel();
    }

    #[tokio::test]
    async fn a_discarded_build_keeps_its_predecessor_for_the_next_one() {
        let root = tempfile::tempdir().unwrap();
        let s = service(&root).await;
        let path = root.path().join("repo");
        let project = repository(&s, &path, 1).await;
        let mut state = Maintenance::new();
        refresh(&s, &project, &mut state).await.unwrap();
        let first = latest(&s.config, &project).await.unwrap().unwrap();

        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        state.packing = Some(barrier.clone());
        git(&path, &["commit", "--allow-empty", "-m", "next"]);
        let push = async {
            barrier.wait().await;
            git(&path, &["commit", "--allow-empty", "-m", "move"]);
            barrier.wait().await;
        };
        let (refreshed, ()) = tokio::join!(refresh(&s, &project, &mut state), push);
        assert_eq!(refreshed.unwrap(), Refreshed::Moved);
        let index = s.config.data_dir.join("project-archives");
        let index = index.join(format!("{}.json", first.key));
        assert_eq!(retention::retired(&index), Some(first));

        state.packing = None;
        let refreshed = refresh(&s, &project, &mut state).await.unwrap();
        assert_eq!(refreshed, Refreshed::Published);
        assert_eq!(retention::retired(&index), None);
        s.shutdown.cancel();
    }

    #[tokio::test]
    async fn a_pushed_revision_without_room_waits_for_the_pace_of_a_pass() {
        let root = tempfile::tempdir().unwrap();
        let s = service(&root).await;
        let path = root.path().join("repo");
        let project = repository(&s, &path, 1).await;
        let id = text(&project, "id");
        let generation = s.archive_requests.generation();

        let mut state = Maintenance::fixed(64 * 1024);
        look_at(&s, id, Some(Instant::now()), &mut state).await;
        assert_eq!(s.archive_requests.generation(), generation);
        assert!(s.archive_requests.rests(id) > Duration::from_secs(50));

        // With room, the request publishes and tells the nodes. A pass that comes
        // before the rest ends answers it in the same way.
        let mut state = Maintenance::new();
        s.archive_requests.add([id.to_owned()]);
        look_at(&s, id, None, &mut state).await;
        assert_ne!(s.archive_requests.generation(), generation);
        let offer = latest(&s.config, &project).await.unwrap().unwrap();
        assert!(
            available(&s.config.data_dir, std::slice::from_ref(&offer))
                .await
                .unwrap()
        );

        // A conversation that started before the push publishes after it. The
        // follow-up restores the pushed revision, then finds nothing to do.
        assert_eq!(s.archive_requests.waiting(), [id]);
        let older = "0".repeat(40);
        build(&s.config, &project, &path, &older).await.unwrap();
        for waiting in [vec![id.to_owned()], vec![]] {
            look_at(&s, id, Some(Instant::now()), &mut state).await;
            let offered = latest(&s.config, &project).await.unwrap().unwrap();
            assert_eq!(offered.revision, offer.revision);
            assert_eq!(s.archive_requests.waiting(), waiting);
        }
        // The nodes also learn of the revision a conversation prepared first, and
        // of an offer that ends.
        let generation = s.archive_requests.generation();
        git(&path, &["commit", "--allow-empty", "-m", "move"]);
        let target = root.path().join("conversation");
        assert!(
            checkout_tree(&path, &target, &project, &s.config)
                .await
                .unwrap()
        );
        look_at(&s, id, Some(Instant::now()), &mut state).await;
        let told = s.archive_requests.generation();
        assert_ne!(told, generation);
        git(&path, &["branch", "-m", "main", "renamed"]);
        look_at(&s, id, Some(Instant::now()), &mut state).await;
        assert_ne!(s.archive_requests.generation(), told);
        s.shutdown.cancel();
    }

    #[test]
    fn a_running_pass_keeps_every_other_turn() {
        let requests = Requests::default();
        let mut pass = VecDeque::from(["a".to_owned(), "b".to_owned()]);
        let mut served_request = false;
        requests.add(["x", "y", "z"].map(str::to_owned));
        let turns: Vec<_> = std::iter::from_fn(|| {
            next_turn(&requests, &mut pass, &mut served_request)
                .map(|(_, requested)| requested.is_some())
        })
        .collect();
        assert_eq!(turns, [true, false, true, false, true]);
    }

    #[tokio::test]
    async fn restored_run_zip_wins_even_if_the_descriptor_is_unchanged() {
        let root = tempfile::tempdir().unwrap();
        let s = service(&root).await;
        let path = root.path().join("repo");
        let project = repository(&s, &path, 1).await;
        let revision = crate::project_git::revision(&path, &s.config)
            .await
            .unwrap();
        let (original, _) = build(&s.config, &project, &path, &revision).await.unwrap();
        std::fs::remove_file(original.path(&s.config.data_dir)).unwrap();

        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let mut state = Maintenance::fixed(384 * 1024);
        state.packing = Some(barrier.clone());
        let restore = async {
            barrier.wait().await;
            let (restored, _) = build(&s.config, &project, &path, &revision).await.unwrap();
            assert_eq!(restored, original);
            barrier.wait().await;
        };
        let (result, ()) = tokio::time::timeout(Duration::from_secs(30), async {
            tokio::join!(refresh(&s, &project, &mut state), restore)
        })
        .await
        .expect("run archive restoration must not wait on a paused build");
        result.unwrap();
        assert_eq!(
            latest(&s.config, &project).await.unwrap(),
            Some(original.clone())
        );
        assert!(available(&s.config.data_dir, &[original]).await.unwrap());
        s.shutdown.cancel();
    }

    #[tokio::test]
    async fn maintenance_only_fills_spare_capacity_and_follows_foreground_demand() {
        let root = tempfile::tempdir().unwrap();
        let s = service(&root).await;
        let data = &s.config.data_dir;
        let third = root.path().join("third");
        let projects = [
            repository(&s, &root.path().join("first"), 1).await,
            repository(&s, &root.path().join("second"), 2).await,
            repository(&s, &third, 3).await,
        ];

        // The random blob is present both in the Git pack and in the worktree.
        let capacity = 640 * 1024;
        let cold = sweep(&s, &projects, capacity).await;
        assert!(available(data, &cold[..2]).await.unwrap());
        assert!(!available(data, &cold[2..]).await.unwrap());

        // A second pass must not even stage a clone of the deferred version.
        let staging = data.join("project-archive-staging");
        std::fs::remove_dir(&staging).unwrap();
        assert_eq!(sweep(&s, &projects, capacity).await, cold);
        assert!(!staging.exists());

        // Simulate foreground eviction at the scaled cap and demand the
        // deferred project. Maintenance cannot evict it to restore the first.
        std::fs::remove_file(cold[0].path(data)).unwrap();
        let mut state = Maintenance::fixed(capacity);
        let target = root.path().join("demand");
        assert!(
            checkout_tree(&third, &target, &projects[2], &s.config)
                .await
                .unwrap()
        );
        let hot = latest(&s.config, &projects[2]).await.unwrap().unwrap();
        refresh(&s, &projects[0], &mut state).await.unwrap();
        let steady = sweep(&s, &projects, capacity).await;
        assert!(!available(data, &steady[..1]).await.unwrap());
        assert!(available(data, &steady[1..]).await.unwrap());
        assert_eq!(steady[1], cold[1]);
        assert_eq!(steady[2], hot);

        git(&third, &["commit", "--allow-empty", "-m", "move"]);
        let moved = sweep(&s, &projects, capacity).await;
        assert_eq!(moved[1], cold[1]);
        assert_ne!(moved[2].revision, hot.revision);
        assert!(available(data, &moved[1..]).await.unwrap());
        assert!(!hot.path(data).exists());

        let expanded = sweep(&s, &projects, 2 * capacity).await;
        assert!(available(data, &expanded).await.unwrap());
        assert_eq!(sweep(&s, &projects, 2 * capacity).await, expanded);

        // Change just the actual Git origin, keeping both the project key
        // and commit fixed. Without room for a replacement of the same size, the
        // offer is still withdrawn, and nothing is cloned to find that out.
        let mirror = root.path().join("mirror");
        git(&third, &["clone", "--bare", ".", mirror.to_str().unwrap()]);
        git(
            &third,
            &["remote", "set-url", "origin", mirror.to_str().unwrap()],
        );
        std::fs::remove_dir(&staging).unwrap();
        let mut state = Maintenance::fixed(capacity);
        for _ in 0..2 {
            refresh(&s, &projects[2], &mut state).await.unwrap();
            assert!(latest(&s.config, &projects[2]).await.unwrap().is_none());
            assert!(!staging.exists());
        }

        // With enough room again, the new origin gets its archive.
        let replaced = sweep(&s, &projects, 2 * capacity).await;
        assert_eq!(replaced[2].revision, expanded[2].revision);
        assert_ne!(replaced[2].origin_hash, expanded[2].origin_hash);
        assert!(available(data, &replaced).await.unwrap());
        s.shutdown.cancel();
    }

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
            checkout_tree(&source, &root.path().join("first"), &project, config)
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
                checkout_tree(&source, &target, &project, config)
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

        let cached = Inventory::read(&config.data_dir).await.unwrap();
        cached.reclaim(u64::MAX, &[]).await.unwrap();
        drop(publication);
        assert!(!published.path(&config.data_dir).exists());
        let body = axum::body::to_bytes(response.into_body(), published.bytes as usize)
            .await
            .unwrap();
        assert_eq!(blake3::hash(&body).to_hex().as_str(), published.hash);
        service.shutdown.cancel();
    }

    #[tokio::test]
    async fn a_deferred_offer_neither_builds_an_archive_nor_waits_for_a_builder() {
        let root = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        let mut projects = Vec::new();
        let mut workspaces = Vec::new();
        let project_root = root.path().join("workspace");
        std::fs::create_dir(&project_root).unwrap();
        for seed in [1, 2] {
            let source = root.path().join(format!("source-{seed}"));
            let project = repository(&service, &source, seed).await;
            let target = project_root.join(text(&project, "id"));
            git(
                root.path(),
                &[
                    "clone",
                    "-q",
                    source.to_str().unwrap(),
                    target.to_str().unwrap(),
                ],
            );
            let revision = crate::project_git::revision(&target, &service.config)
                .await
                .unwrap();
            workspaces.push(json!({ "projectId": project["id"], "revision": revision }));
            projects.push(project);
        }
        let run = json!({ "snapshot": { "projects": projects }, "workspaces": workspaces });
        let plan = json!({ "projectRoot": project_root });
        let ask = async |run: &Value, defer: bool| {
            let mut phases = Phases::new("archive_lookup");
            // Building may have to wait for other tests; deferring never does.
            let limit = if defer { 60 } else { 300 };
            let offered = tokio::time::timeout(
                Duration::from_secs(limit),
                offer(&service, run, root.path(), &plan, defer, &mut phases),
            )
            .await;
            phases.next("done");
            let names: Vec<_> = phases
                .completed_ms()
                .iter()
                .map(|(name, _)| *name)
                .collect();
            (offered.map(Result::unwrap), names)
        };

        // Nothing is published while another project is being packed.
        let cache = service.config.data_dir.join("project-archives");
        let publication = lock().lock().await;
        let (offered, phases) = ask(&run, true).await;
        assert!(matches!(offered, Ok(Offer::Deferred)));
        assert_eq!(phases, ["archive_lookup"]);
        assert!(!cache.exists());
        drop(publication);

        // One published archive does not complete the set.
        let mut first = run.clone();
        first["workspaces"].as_array_mut().unwrap().truncate(1);
        let (offered, phases) = ask(&first, false).await;
        assert!(matches!(offered, Ok(Offer::Archives(archives)) if archives.len() == 1));
        assert_eq!(
            phases,
            [
                "archive_lookup",
                "archive_queue",
                "archive_space",
                "archive_pack",
                "archive_verify",
                "archive_publish"
            ]
        );
        let published = std::fs::read_dir(&cache).unwrap().count();
        let publication = lock().lock().await;
        assert!(matches!(
            ask(&first, true).await.0,
            Ok(Offer::Archives(archives)) if archives.len() == 1
        ));
        assert!(matches!(ask(&run, true).await.0, Ok(Offer::Deferred)));
        assert_eq!(std::fs::read_dir(&cache).unwrap().count(), published);
        drop(publication);

        // An evicted ZIP, a moved branch and a missing tree are misses too.
        let zip = latest(&service.config, &projects[0])
            .await
            .unwrap()
            .unwrap()
            .path(&service.config.data_dir);
        let mut moved = first.clone();
        moved["workspaces"][0]["revision"] = "a".repeat(40).into();
        assert!(matches!(ask(&moved, true).await.0, Ok(Offer::Deferred)));
        std::fs::remove_file(zip).unwrap();
        assert!(matches!(ask(&first, true).await.0, Ok(Offer::Deferred)));
        std::fs::remove_dir_all(project_root.join(text(&projects[0], "id"))).unwrap();
        assert!(matches!(ask(&first, true).await.0, Ok(Offer::Deferred)));
        assert!(matches!(ask(&first, false).await.0, Ok(Offer::Files)));

        // Looking up a project is not counted as publishing the one before it.
        let mut unknown = run.clone();
        unknown["workspaces"] = json!([
            workspaces[1],
            { "projectId": crate::config::id(), "revision": "a".repeat(40) },
        ]);
        let mut phases = Phases::new("archive_lookup");
        let offered = offer(&service, &unknown, root.path(), &plan, false, &mut phases).await;
        assert!(matches!(offered, Ok(Offer::Files)));
        let built = phases.completed_ms();
        assert!(built.iter().any(|(phase, _)| *phase == "archive_publish"));
        assert_eq!(phases.current().0, "archive_lookup");

        // Projects that never travel as archives are not deferred.
        let mut delegated = run.clone();
        delegated["delegatedProject"] = json!({ "project": projects[0]["id"] });
        assert!(matches!(ask(&delegated, true).await.0, Ok(Offer::Files)));
        let mut local = run.clone();
        local["snapshot"]["projects"][1]["sourceMode"] = "local".into();
        assert!(matches!(ask(&local, true).await.0, Ok(Offer::Files)));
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
                bytes: MAX_ARCHIVE_BYTES * 3 / 5,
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
