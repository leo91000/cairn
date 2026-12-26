//! Master-owned run scope for remote seed files, inboxes, results, access-token
//! relay and run-scoped MCP.
use crate::platform::libc;

pub(super) mod plan_observation;
pub(super) mod seed_observation;
mod skill_cache;

use super::executor::Session;
use crate::platform::os::unix::fs::PermissionsExt;
use crate::{
    error::{Error, Result},
    http::{App, Input},
    performance::Phases,
    run_status::RunStatus,
    service::Service,
    store::Db,
    validation::text,
};
use axum::{
    Json,
    body::Body,
    extract::{Request, State},
    http::HeaderMap,
    response::{IntoResponse, Response},
};
use serde_json::{Value, json};
use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tokio::io::{AsyncReadExt, AsyncWriteExt, BufReader};

const MAX_RESULT_BYTES: usize = 1_000_000;
const MAX_AUTH_REQUEST_BYTES: usize = 32768;
const MAX_CAPACITY_REPLY_BYTES: usize = 4096;
const SEED_BUDGET_BYTES: u64 = 32 * 1024 * 1024 * 1024;
const SEED_ALLOCATION: &str = "x-cairn-seed-allocation";
const SEED_OUTGREW_RESERVATION: &str = "Native seed outgrew its staging reservation.";

fn charge_seed_allocation(remaining: &mut u64, allocation: u64, reserved: bool) -> Result<()> {
    *remaining = remaining.checked_sub(allocation).ok_or_else(|| {
        if reserved {
            Error::new(507, SEED_OUTGREW_RESERVATION)
        } else {
            crate::native::ingress::capacity_refusal()
        }
    })?;
    Ok(())
}

const ARCHIVES_REQUIRED: &str =
    "Project archives are unavailable and the full native seed exceeds the transfer limit.";

fn unavailable_required_archives(plan: &Value) -> Error {
    if plan["archiveOnly"] == true {
        crate::native::ingress::capacity_refusal()
    } else {
        Error::too_large(ARCHIVES_REQUIRED)
    }
}

#[derive(Clone, Copy, Default)]
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(super) struct WorkSeed {
    pub payload_bytes: u64,
    pub inodes: u64,
}

impl WorkSeed {
    fn add_entry(&mut self, length: u64) {
        self.payload_bytes = self.payload_bytes.saturating_add(length);
        self.inodes += 1;
    }

    fn fits_transfer(self) -> bool {
        self.payload_bytes <= SEED_BUDGET_BYTES
            && self.inodes.saturating_sub(1) <= super::files::MAX_ENTRIES
    }
}

#[derive(Clone, Copy)]
#[cfg_attr(test, derive(Debug, PartialEq))]
struct SeedTransfer {
    staging_bytes: u64,
    staging_inodes: u64,
}

#[derive(Clone, Copy)]
#[cfg_attr(test, derive(Debug, PartialEq))]
pub(crate) struct InitialPreparationBound {
    pub staging_bytes: u64,
    pub staging_inodes: u64,
    /// Payload that must materialize in staging, including cached skills.
    pub required_staging_bytes: u64,
    required_staging_full_blocks: u64,
    /// The partial seed can fit but the full transfer exceeds its protocol limit.
    pub requires_archives: bool,
    cache_miss_fits: bool,
    full_seed: Option<SeedTransfer>,
    archive_seed: Option<SeedTransfer>,
    home: WorkSeed,
    project: WorkSeed,
}

impl InitialPreparationBound {
    pub(super) fn staging_bytes_for_allocation(self, allocation_unit: u64) -> u64 {
        let extra_per_entry = super::files::entry_allocation(allocation_unit)
            .saturating_sub(super::files::ENTRY_ALLOCATION);
        self.staging_bytes
            .saturating_add(self.staging_inodes.saturating_mul(extra_per_entry))
    }

    pub(super) fn can_justify_expiration(&self) -> bool {
        !self.requires_archives && self.cache_miss_fits
    }

    /// A single complete transfer avoids an optional archive and its fallback peak.
    pub(super) fn direct(self) -> Option<Self> {
        self.full_seed.map(|full| Self {
            staging_bytes: full.staging_bytes,
            staging_inodes: full.staging_inodes,
            full_seed: None,
            archive_seed: None,
            ..self
        })
    }

    pub(super) fn mandatory_staging_bytes(self, shared: bool, allocation_unit: u64) -> u64 {
        let block = super::files::DEFAULT_ENTRY_BLOCK;
        if shared && allocation_unit >= block && allocation_unit.is_multiple_of(block) {
            self.required_staging_bytes
                .max(self.required_staging_full_blocks)
        } else {
            self.required_staging_bytes
        }
    }

    /// The controller verifies and charges missing archive objects before
    /// downloading. This smaller seed is never evidence for early expiration.
    pub(super) fn archive_only(self) -> Option<Self> {
        self.archive_seed.map(|partial| Self {
            staging_bytes: partial.staging_bytes,
            staging_inodes: partial.staging_inodes,
            requires_archives: true,
            full_seed: None,
            archive_seed: None,
            ..self
        })
    }

    pub(super) fn workload(&self, initialized: bool) -> WorkSeed {
        if initialized {
            return self.home;
        }
        WorkSeed {
            payload_bytes: self
                .home
                .payload_bytes
                .saturating_add(self.project.payload_bytes),
            inodes: self.home.inodes.saturating_add(self.project.inodes),
        }
    }
}

/// Admission can precede the frozen seed offer. Use the transfer bounds when
/// deciding whether to discard a workspace to make room for this preparation.
pub(super) fn initial_preparation_bound(run: &Value) -> InitialPreparationBound {
    let archives = crate::service::run_projects(run)
        .into_iter()
        .filter(|project| project["sourceMode"] != "local" && run.get("delegatedProject").is_none())
        .count() as u64;
    let mut bound = preparation_bound(
        SEED_BUDGET_BYTES,
        super::files::MAX_ENTRIES,
        archives,
        false,
        true,
    );
    bound.home.inodes += archives * (crate::project_archives::MAX_ARCHIVE_ENTRIES as u64 + 1);
    bound
}

fn preparation_bound(
    payload: u64,
    seed_entries: u64,
    archives: u64,
    requires_archives: bool,
    cache_write_possible: bool,
) -> InitialPreparationBound {
    let (cache_bytes, cache_entries) = if cache_write_possible {
        (
            skill_cache::CACHE_WRITE_MARGIN,
            skill_cache::MAX_ENTRIES as u64,
        )
    } else {
        (0, 0)
    };
    let seed = payload
        + (seed_entries + 3) * super::files::ENTRY_ALLOCATION
        + cache_bytes
        + 2 * crate::native::disk::MIB;
    let entries = seed_entries + cache_entries + 8;
    // A full replacement can coexist with a partial seed and its archive cache.
    let transfers = if archives > 0 && !requires_archives {
        2
    } else {
        1
    };
    let archive_bytes = if archives > 0 {
        crate::project_archives::MAX_ARCHIVE_BYTES + crate::native::disk::MIB
    } else {
        0
    };
    InitialPreparationBound {
        staging_bytes: transfers * seed + archive_bytes,
        staging_inodes: transfers * entries + 2 * archives,
        required_staging_bytes: 0,
        required_staging_full_blocks: 0,
        requires_archives,
        cache_miss_fits: WorkSeed {
            payload_bytes: payload,
            inodes: seed_entries,
        }
        .fits_transfer(),
        full_seed: None,
        archive_seed: None,
        home: WorkSeed {
            payload_bytes: payload,
            inodes: entries,
        },
        project: WorkSeed::default(),
    }
}

/// Fixed startup metadata and work directories before adding project or home contents.
pub(super) fn empty_preparation_bound() -> InitialPreparationBound {
    preparation_bound(0, 0, 0, false, false)
}

pub(crate) fn prepared_seed_bound(
    root: &Path,
    project: &Path,
    archives: u64,
) -> Result<InitialPreparationBound> {
    let project_path = project
        .strip_prefix(root)
        .ok()
        .filter(|path| path.components().count() == 1)
        .ok_or_else(|| Error::bad("Prepared project is outside the run's seed."))?;
    let mut home = WorkSeed::default();
    let mut project = WorkSeed::default();
    let mut partial = WorkSeed::default();
    let mut full_without_cached_skills = WorkSeed::default();
    let mut partial_without_cached_skills = WorkSeed::default();
    let mut unavoidable_blocks = 0u64;
    let scan_limit = super::files::MAX_ENTRIES
        .saturating_add(
            archives.saturating_mul(crate::project_archives::MAX_ARCHIVE_ENTRIES as u64),
        )
        .saturating_add(skill_cache::MAX_ENTRIES as u64);
    let (bytes, entries) = super::files::staging_inventory_with(
        root,
        |path| initial_seed_path(path, Some(project_path), false),
        scan_limit,
        |path, length| {
            let part_of_project = path.starts_with(project_path);
            let block = super::files::DEFAULT_ENTRY_BLOCK;
            // Regular files at least as large as a block cannot be inline in
            // the supported quota filesystems. The seed writes their full
            // contents, including holes from a sparse source.
            if length >= block && (archives == 0 || !part_of_project) {
                unavoidable_blocks =
                    unavoidable_blocks.saturating_add(length.div_ceil(block).saturating_mul(block));
            }
            if !part_of_project {
                partial.add_entry(length);
            }
            if !path.starts_with("home/.agents/skills") {
                full_without_cached_skills.add_entry(length);
                if !part_of_project {
                    partial_without_cached_skills.add_entry(length);
                }
            }
            if let Ok(relative) = path.strip_prefix("home") {
                if crate::native::persists_target(relative) {
                    home.inodes += 1;
                }
            } else if part_of_project {
                project.add_entry(length);
            }
        },
    )?;
    let payload = bytes.saturating_sub(entries.saturating_mul(super::files::ENTRY_ALLOCATION));
    let mut full = WorkSeed {
        payload_bytes: payload,
        inodes: entries,
    };
    // A pinned archive has the same contents as the tree it stands for.
    for (payload_bytes, inodes) in
        crate::project_archives::pinned_payload(&root.join(project_path))?
    {
        for seed in [&mut full, &mut full_without_cached_skills, &mut project] {
            seed.payload_bytes = seed.payload_bytes.saturating_add(payload_bytes);
            seed.inodes = seed.inodes.saturating_add(inodes);
        }
    }
    let mut bound = measured_preparation_bound(
        full,
        full_without_cached_skills,
        partial,
        partial_without_cached_skills,
        archives,
        skill_cache::key(&root.join("home")).is_some(),
    )?;
    // Project contents and empty home mount targets consume work quota.
    // Generated mount directories can be absent from the transferred tree.
    home.inodes += 8;
    bound.home = home;
    bound.project = project;
    bound.required_staging_full_blocks = unavoidable_blocks;
    Ok(bound)
}

fn measured_preparation_bound(
    full: WorkSeed,
    full_without_cached_skills: WorkSeed,
    partial: WorkSeed,
    partial_without_cached_skills: WorkSeed,
    archives: u64,
    cache_write_possible: bool,
) -> Result<InitialPreparationBound> {
    let full_cold_fits = full.fits_transfer();
    // A cache-dependent full stream cannot be the automatic direct fallback.
    // Prefer a complete cold-cache path through archives when available.
    let requires_archives = !full_without_cached_skills.fits_transfer()
        || archives > 0 && !full_cold_fits && partial.fits_transfer();
    let mut bound = if requires_archives {
        if archives == 0 || !partial_without_cached_skills.fits_transfer() {
            return Err(Error::too_large(
                "The native seed exceeds the transfer limit.",
            ));
        }
        preparation_bound(
            partial.payload_bytes,
            partial.inodes,
            archives,
            true,
            cache_write_possible,
        )
    } else {
        preparation_bound(
            full.payload_bytes,
            full.inodes,
            archives,
            false,
            cache_write_possible,
        )
    };
    if archives > 0 && full_cold_fits {
        let direct = preparation_bound(
            full.payload_bytes,
            full.inodes,
            0,
            false,
            cache_write_possible,
        );
        bound.full_seed = Some(SeedTransfer {
            staging_bytes: direct.staging_bytes,
            staging_inodes: direct.staging_inodes,
        });
    }
    if archives > 0 && partial.fits_transfer() {
        let partial = preparation_bound(
            partial.payload_bytes,
            partial.inodes,
            0,
            false,
            cache_write_possible,
        );
        bound.archive_seed = Some(SeedTransfer {
            staging_bytes: partial.staging_bytes,
            staging_inodes: partial.staging_inodes.saturating_add(2 * archives),
        });
    }
    // Cached skills can be absent from the wire, but the receiver
    // materializes them into both full and archive-backed seeds.
    bound.required_staging_bytes = if archives == 0 { full } else { partial }.payload_bytes;
    Ok(bound)
}

/// The provider's configuration directory inside the conversation home, where its
/// credential broker listens. Each coding agent's adapter names it, as for microVMs.
pub(crate) fn provider_home(plan: &Value) -> &'static str {
    plan["chat"]["provider"]
        .as_str()
        .and_then(|provider| crate::provider::Provider::parse(provider).ok())
        .unwrap_or(crate::provider::Provider::Codex)
        .adapter()
        .state_directory()
}

struct AuthorizedWorkspace {
    run: Value,
    plan: Value,
}

pub(crate) fn runner_plan_path(s: &Service, attempt: &str) -> PathBuf {
    s.config
        .data_dir
        .join("runner-plans")
        .join(format!("{attempt}.json"))
}

pub(crate) async fn read_runner_plan(path: &Path) -> Result<Value> {
    let bytes = tokio::fs::read(path)
        .await
        .map_err(Error::io_at("read runner plan", path))?;
    Ok(serde_json::from_slice(&bytes)?)
}

async fn authorize(s: &Service, node: &str, attempt: &str) -> Result<AuthorizedWorkspace> {
    authorize_workspace(s, node, attempt, None, &mut Phases::new("authorization")).await
}

async fn authorize_workspace(
    s: &Service,
    node: &str,
    attempt: &str,
    token_key: Option<String>,
    phases: &mut Phases,
) -> Result<AuthorizedWorkspace> {
    crate::validation::uuid(attempt)?;
    phases.next("runner_plan");
    let plan = read_runner_plan(&runner_plan_path(s, attempt)).await?;
    phases.next("authorization");
    let (run_id, node, attempt) = (
        text(&plan, "runId").to_owned(),
        node.to_owned(),
        attempt.to_owned(),
    );
    let run = s
        .store
        .read(move |db| {
            let tx = rusqlite::Transaction::new_unchecked(
                db.0,
                rusqlite::TransactionBehavior::Deferred,
            )?;
            let snapshot = Db(&tx);
            if let Some(key) = token_key
                && super::transport::authenticate_in(&snapshot, &key)? != node
            {
                return Err(Error::unauthorized("Invalid node identity."));
            }
            let run = authorize_attempt(&snapshot, &run_id, &node, &attempt)?;
            tx.commit()?;
            Ok(run)
        })
        .await?;
    Ok(AuthorizedWorkspace { run, plan })
}

fn authorize_attempt(db: &Db<'_>, run_id: &str, node: &str, attempt: &str) -> Result<Value> {
    use crate::error::required;
    let run = required(db.run(run_id)?, "Run not found")?;
    let checkpoint = super::db_checkpoint(db, run_id)?;
    let agent = required(
        db.agent_snapshot(super::run_agent(&run))?,
        "Agent not found",
    )?;
    let ownership = db
        .attempt(attempt)?
        .ok_or_else(|| Error::forbidden("Remote execution scope expired."))?;
    let record = required(db.node_boundary(node)?, "Node not found.")?;
    if record["revoked"] == true
        || ownership.released
        || ownership.node_id != node
        || checkpoint["nodeId"] != node
        || checkpoint["runnerId"] != attempt
        || run["status"] != RunStatus::Running
        || !run["cancelRequestedAt"].is_null()
        || !super::agent_allows(&agent, node)
        || (crate::native::policy::node_native(&record)
            && !crate::native::policy::allows(db, &run, &record)?)
    {
        return Err(Error::forbidden("Remote execution scope expired."));
    }
    Ok(run)
}

#[derive(Clone, Copy, Default)]
struct PlanRequest {
    credentials_only: bool,
    /// The node can learn later whether it needs project archives at all.
    defer_archives: bool,
}

impl PlanRequest {
    fn read(body: &Value) -> Self {
        Self {
            credentials_only: body["credentialsOnly"] == true,
            defer_archives: body["deferArchives"] == true,
        }
    }
}

async fn describe_plan(
    s: &Service,
    node: &str,
    attempt: &str,
    headers: &HeaderMap,
    workspace: AuthorizedWorkspace,
    request: PlanRequest,
    observation: &mut plan_observation::Manager,
) -> Result<Value> {
    let AuthorizedWorkspace { run, mut plan } = workspace;
    let root = s.config.data_dir.join("runs").join(text(&run, "chatId"));
    observation.phases.next("credential_files");
    let credential_files = crate::execution::credential_files(&root).await;
    if request.credentials_only {
        return Ok(json!({ "credentialFiles": credential_files }));
    }
    let wait_input = plan
        .as_object_mut()
        .and_then(|fields| fields.remove("waitInputAuthorization"))
        .map(serde_json::from_value::<crate::chats::continuation::WaitInputAuthorization>)
        .transpose()?;
    let mut descriptor = json!({ "plan": plan, "dataRoot": s.config.data_dir,
        "credentialFiles": credential_files });
    if plan["backend"] == "native" && plan["fullNativeSeed"] != true {
        use crate::project_archives::Offer;

        observation.archives("pending");
        let phases = &mut observation.phases;
        let defer = request.defer_archives;
        match crate::project_archives::offer(s, &run, &root, &plan, defer, phases).await? {
            Offer::Archives(archives) => {
                observation.archives("offered");
                descriptor["projectArchives"] = serde_json::to_value(archives)?;
            }
            Offer::Deferred => {
                observation.archives("deferred");
                descriptor["archivesDeferred"] = true.into();
            }
            Offer::Files if plan["requiresProjectArchives"] == true => {
                observation.archives("unavailable");
                return Err(unavailable_required_archives(&plan));
            }
            Offer::Files => observation.archives("files"),
        }
    }
    if let Some(wait_input) = wait_input {
        observation.phases.next("wait_authorization");
        let (run_id, node, attempt) = (
            text(&run, "chatId").to_owned(),
            node.to_owned(),
            attempt.to_owned(),
        );
        let token_key = super::transport::node_token_key(headers)?;
        s.store
            .read(move |db| {
                let tx = rusqlite::Transaction::new_unchecked(
                    db.0,
                    rusqlite::TransactionBehavior::Deferred,
                )?;
                let snapshot = Db(&tx);
                if super::transport::authenticate_in(&snapshot, &token_key)? != node {
                    return Err(Error::unauthorized("Invalid node identity."));
                }
                let current = authorize_attempt(&snapshot, &run_id, &node, &attempt)?;
                wait_input.authorize(&snapshot, &current)?;
                tx.commit()?;
                Ok(())
            })
            .await?;
    }
    Ok(descriptor)
}

// The seed opens its own snapshot. Don't acknowledge A if the file changed
// to B during transfer and then back to A before the next observation.
async fn verify_inbox_seed(target: &Path, expected: &Value) -> Result<()> {
    use crate::chat_inbox::{TRANSPORT_LIMIT, message_revision};
    // Verify only the received file. A link or read failure cannot prove
    // absence and must not be followed outside the temporary tree.
    let file = tokio::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(target.join("messages.json"))
        .await;
    let actual = match file {
        Ok(file) => match crate::process::read_bounded(file, TRANSPORT_LIMIT).await {
            Ok(bytes) => message_revision(Some(&bytes)),
            Err(error) if error.status == 502 => "oversized".into(),
            Err(error) => return Err(error),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => message_revision(None),
        Err(error) => return Err(error.into()),
    };
    if *expected != actual {
        return Err(Error::conflict("Inbox changed during seed."));
    }
    Ok(())
}

async fn inbox_revision(directory: &Path) -> Result<Value> {
    use crate::chat_inbox::{TRANSPORT_LIMIT, message_revision, messages, with_notices};
    let original = match messages(directory, TRANSPORT_LIMIT).await {
        Ok(bytes) => bytes,
        Err(error) if error.status == 400 => return Ok(json!({ "file": "oversized" })),
        Err(error) => return Err(error),
    };
    let file = message_revision(original.as_deref());
    let attempt = std::env::var(crate::run_output::NATIVE_ATTEMPT_ENV).ok();
    let effective = with_notices(
        directory,
        TRANSPORT_LIMIT,
        attempt.as_deref(),
        original.as_deref(),
    )
    .await?;
    if let Some(bytes) = effective.as_ref().or(original.as_ref()) {
        // Preserve the legacy detector's rejection of malformed messages.
        serde_json::from_slice::<Value>(bytes)?;
    }
    Ok(json!({
        "file": file,
        "notices": effective.as_deref().map(|bytes| message_revision(Some(bytes))),
    }))
}

async fn observe_inbox(
    s: &Service,
    node: &str,
    attempt: &str,
    token_key: String,
    root: &Path,
    after: &Value,
    observer: crate::chat_inbox::Observer,
) -> Result<Response> {
    let directory = root.join("chat-input");
    let revision = inbox_revision(&directory).await?;
    if revision != *after {
        return Ok(Json(json!({ "inboxRevision": revision })).into_response());
    }

    let changed = tokio::time::timeout(
        Duration::from_secs(1),
        observer.changed(text(&revision, "file")),
    )
    .await
    .is_ok();

    // A token, plan or grant may have changed while the request was parked.
    let mut phases = Phases::new("authorization");
    let current = authorize_workspace(s, node, attempt, Some(token_key), &mut phases).await?;
    let current_root = s
        .config
        .data_dir
        .join("runs")
        .join(text(&current.run, "chatId"));
    if current_root != root {
        return Err(Error::forbidden("Remote execution scope expired."));
    }
    if !changed {
        // The next request performs the periodic scan. Don't scan twice per tick.
        return Ok(Json(json!({ "inboxTimeout": true })).into_response());
    }
    let revision = inbox_revision(&current_root.join("chat-input")).await?;
    Ok(Json(json!({ "inboxRevision": revision })).into_response())
}

pub async fn handle(State(app): State<App>, request: Request) -> Result<Response> {
    let started = Instant::now();
    let mut phases = Phases::new("request_body");
    let input = Input::read(request).await?;
    let s = &app.service;
    phases.next("authentication");
    let parts = input
        .path
        .trim_start_matches("/internal/node-workspace/")
        .split('/')
        .collect::<Vec<_>>();
    if let [attempt, "plan"] = parts.as_slice()
        && *attempt != "cache"
        && input.method == "POST"
    {
        return serve_plan(s, attempt, &input, phases).await;
    }
    let node = super::transport::authenticate(s, &input.headers).await?;
    let [attempt, operation] = parts.as_slice() else {
        return Err(Error::bad("Invalid workspace operation."));
    };
    if input.method != "POST" {
        return Err(Error::method_not_allowed("Method not allowed."));
    }
    if *attempt == "cache" {
        return crate::project_archives::serve_cached(
            s,
            &node,
            operation,
            text(&input.body, "hash"),
        )
        .await;
    }
    let AuthorizedWorkspace { run, plan } = authorize(s, &node, attempt).await?;
    let root = s.config.data_dir.join("runs").join(text(&run, "chatId"));
    match *operation {
        "lease" => {
            let lease_ms = renew_lease(s, attempt).await?;
            Ok(Json(json!({ "remainingMs": lease_ms })).into_response())
        }
        "inbox" => {
            drop((run, plan));
            if input.body["observeInbox"] == true {
                let directory = root.join("chat-input");
                if input.body["pollOnly"] != true
                    && let Some(observer) = crate::chat_inbox::Observer::register(&directory)
                {
                    return observe_inbox(
                        s,
                        &node,
                        attempt,
                        super::transport::node_token_key(&input.headers)?,
                        &root,
                        &input.body["after"],
                        observer,
                    )
                    .await;
                }

                // Keep seed verification even when the channel budget is full.
                let revision = inbox_revision(&directory).await?;
                return Ok(Json(json!({
                    "inboxRevision": revision,
                    "pollOnly": true,
                }))
                .into_response());
            }

            let bytes = crate::chat_inbox::read(
                &root.join("chat-input"),
                crate::chat_inbox::TRANSPORT_LIMIT,
            )
            .await;
            let bytes = match bytes {
                Ok(bytes) => bytes.unwrap_or_else(|| b"[]".to_vec()),
                // This response is a change detector, not the inbox transfer.
                // Keep refresh_inbox seeding the file so the controller's bounded
                // reader reports overflow to the run instead of retaining stale input.
                Err(error) if error.status == 400 => {
                    return Ok(Json(json!({ "oversized": true })).into_response());
                }
                Err(error) => return Err(error),
            };
            let messages: Value = serde_json::from_slice(&bytes)?;
            Ok(Json(json!({ "messages": messages })).into_response())
        }
        "seed" => {
            let mut timing = seed_observation::Seed::new(
                plan["backend"] == "native" && input.body["kind"] == "initial",
                "native_seed_manager",
                attempt,
                "authorization",
                started,
            );
            timing.next("archive_selection");
            // The node's disk already holds the projects. It gets no project
            // file, so nothing has to be packed or expanded for it.
            let retained = plan["backend"] == "native"
                && input.body["kind"] == "initial"
                && input.body["workspace"] == false
                && input.body["projectsRetained"] == true;
            let archives = !retained
                && plan["backend"] == "native"
                && plan["fullNativeSeed"] != true
                && input.body["projectArchives"] == true
                && crate::project_archives::run_archives(s, &run, &root, &plan)
                    .await?
                    .is_some();
            if !retained
                && input.body["kind"] == "initial"
                && plan["requiresProjectArchives"] == true
                && (!archives || input.body["workspace"] != false)
            {
                return Err(unavailable_required_archives(&plan));
            }
            // Without archives on the node, it needs the project files themselves.
            let full = !retained
                && input.body["kind"] == "initial"
                && plan["backend"] == "native"
                && !(archives && input.body["workspace"] == false);
            if full || input.body["kind"] == "project" {
                timing.next("materialize");
                let id = text(&run, "chatId");
                let project_root = Path::new(text(&plan, "projectRoot"));
                if full {
                    crate::project_archives::materialize_all(
                        s,
                        id,
                        project_root,
                        &run["workspaces"],
                    )
                    .await?;
                } else {
                    let project = text(&input.body, "projectId");
                    crate::execution::project_seed_path(&root, &plan, project)?;
                    crate::project_archives::materialize(s, id, project_root, project).await?;
                }
                // Expanding a large project takes long enough to lose the attempt.
                authorize(s, &node, attempt).await?;
            }
            timing.next("offer");
            let supplied = archives || retained;
            let response = seed_source(&run, &plan, &root, &input.body, supplied).await?;
            timing.finish();
            Ok(response)
        }
        "archive" => crate::project_archives::serve_run(s, &run, &root, &plan, &input.body).await,
        "auth" => {
            let socket = root
                .join("home")
                .join(provider_home(&plan))
                .join("cairn-auth.sock");
            let value = relay_auth(&socket, &input.body).await?;
            Ok(Json(value).into_response())
        }
        "mcp" => crate::mcps::channel::relayed(s, text(&run, "chatId"), &input.body).await,
        "result" => {
            let result = text(&input.body, "result");
            if result.len() > MAX_RESULT_BYTES {
                return Err(Error::bad("Result exceeds limit."));
            }
            crate::skills::atomic_write(&root.join("output/result.md"), result.as_bytes()).await?;
            Ok(Json(json!({ "ok": true })).into_response())
        }
        _ => Err(Error::not_found("Unknown workspace operation.")),
    }
}

async fn serve_plan(s: &Service, attempt: &str, input: &Input, phases: Phases) -> Result<Response> {
    let request = PlanRequest::read(&input.body);
    let mut observation = plan_observation::Manager::new(attempt, request, phases);
    let described = async {
        let node = super::transport::authenticate(s, &input.headers).await?;
        observation.authenticated();
        let phases = &mut observation.phases;
        let workspace = authorize_workspace(s, &node, attempt, None, phases).await?;
        describe_plan(
            s,
            &node,
            attempt,
            &input.headers,
            workspace,
            request,
            &mut observation,
        )
        .await
    }
    .await;
    let mut response = match described {
        Ok(descriptor) => {
            observation.phases.next("encode");
            Json(descriptor).into_response()
        }
        Err(error) => error.into_response(),
    };
    // Tell only an enrolled node how long its request took.
    let authenticated = observation.is_authenticated();
    let elapsed_ms = observation.finish(response.status().as_u16());
    if authenticated {
        response
            .headers_mut()
            .insert(plan_observation::MANAGER_MS, elapsed_ms.into());
    }
    Ok(response)
}

/// Extends the attempt's lease and returns its duration.
async fn renew_lease(s: &Service, attempt: &str) -> Result<u64> {
    let id = attempt.to_owned();
    let lease_ms = super::settings::lease_ms(s).await?;
    s.store
        .transaction(move |db| {
            let mut record = db
                .attempt(&id)?
                .ok_or_else(|| Error::conflict("Attempt removed."))?;
            if record.released {
                return Err(Error::conflict("Attempt released."));
            }
            record.lease_expires_at = Some(crate::config::now() + lease_ms as i64);
            record.lease_duration_ms = Some(record.lease_duration_ms.unwrap_or(0).max(lease_ms));
            db.save_attempt(&record)?;
            Ok(())
        })
        .await?;
    super::record_lease(s, attempt, lease_ms).await?;
    Ok(lease_ms)
}

fn initial_seed_path(path: &Path, current_project: Option<&Path>, skip_project: bool) -> bool {
    if path == Path::new(crate::conversation_deletion::retired::MANAGER_NAMESPACE)
        || crate::chat_inbox::is_staged_input(path)
        || crate::project_archives::is_pin(path)
    {
        return false;
    }
    let Some(current) = current_project else {
        return true;
    };
    if path == current {
        return !skip_project;
    }
    // The manager can retain earlier generations while switching a
    // provisional attempt's backend. Only the plan's workspace travels.
    path.components().count() != 1
        || !path
            .to_str()
            .is_some_and(crate::execution::is_workspace_generation)
}

#[derive(Default)]
struct NativeSeedOffer {
    key: Option<String>,
    allocation: Option<u64>,
    payload: Option<WorkSeed>,
    cached_skills: WorkSeed,
}

fn native_seed_details(
    source: &Path,
    current_project: Option<&Path>,
    skip_project: bool,
) -> NativeSeedOffer {
    let key = skill_cache::key(&source.join("home"));
    let mut cached_skills = WorkSeed::default();
    let inventory = super::files::staging_inventory_with(
        source,
        |path| initial_seed_path(path, current_project, skip_project),
        super::files::MAX_ENTRIES + skill_cache::MAX_ENTRIES as u64,
        |path, length| {
            if path.starts_with("home/.agents/skills") {
                cached_skills.add_entry(length);
            }
        },
    )
    .ok();
    let payload = inventory.map(|(bytes, entries)| WorkSeed {
        payload_bytes: bytes.saturating_sub(entries.saturating_mul(super::files::ENTRY_ALLOCATION)),
        inodes: entries,
    });
    let allocation = inventory.map(|(bytes, _)| {
        let margin = if key.is_some() {
            skill_cache::CACHE_WRITE_MARGIN
        } else {
            0
        };
        bytes
            .saturating_add(margin)
            .saturating_add(crate::native::disk::MIB)
    });
    NativeSeedOffer {
        key,
        allocation,
        payload,
        cached_skills,
    }
}

/// Compute the manager's pre-response skill digest and staging estimate.
/// The disposable native qualification measures this same work separately.
#[doc(hidden)]
pub fn native_seed_offer(
    source: &Path,
    skipped_project: Option<&Path>,
) -> (Option<String>, Option<u64>) {
    let current = skipped_project.unwrap_or_else(|| Path::new("workspace"));
    let offer = native_seed_details(source, Some(current), skipped_project.is_some());
    (offer.key, offer.allocation)
}

/// Streams the selected staging directory of the run to the node.
async fn seed_source(
    run: &Value,
    plan: &Value,
    root: &Path,
    selection: &Value,
    projects_supplied: bool,
) -> Result<Response> {
    let source = match text(selection, "kind") {
        "initial" => root.to_path_buf(),
        "inbox" => root.join("chat-input"),
        "runtime" => root.join("home"),
        "project" => {
            let project = text(selection, "projectId");
            crate::validation::uuid(project)?;
            if !crate::service::run_projects(run)
                .iter()
                .any(|p| p["id"] == project)
            {
                return Err(Error::forbidden("Project outside run scope."));
            }
            crate::execution::project_seed_source(root, plan, project).await?
        }
        _ => return Err(Error::bad("Invalid seed selection.")),
    };
    if tokio::fs::canonicalize(&source)
        .await
        .map_err(Error::io_at("resolve seed source", &source))?
        != source
    {
        return Err(Error::bad("Workspace seed changed location."));
    }
    // A node may omit projects only when its disk or verified archives supply them.
    let resumed_vm = plan["backend"] == "firecracker" && plan["resumeWorkspace"] == true;
    let initial = text(selection, "kind") == "initial";
    let skip_projects =
        initial && selection["workspace"] == false && (resumed_vm || projects_supplied);
    let project_root = plan["projectRoot"]
        .as_str()
        .and_then(|path| Path::new(path).strip_prefix(root).ok())
        .filter(|path| {
            path.components().count() == 1
                && path
                    .to_str()
                    .is_some_and(crate::execution::is_workspace_generation)
        })
        .map(Path::to_path_buf);
    let (mut writer, reader) = tokio::io::duplex(131072);
    let attempt = text(plan, "id").to_owned();
    let runtime = text(selection, "kind") == "runtime";
    let turn_files = if selection["kind"] == "inbox" {
        selection["turnAttachments"].as_array().cloned()
    } else {
        None
    };
    let offer =
        if initial && plan["backend"] == "native" && selection[skill_cache::NEGOTIATE].is_array() {
            let root = source.clone();
            let current = project_root.clone();
            tokio::task::spawn_blocking(move || {
                native_seed_details(&root, current.as_deref(), skip_projects)
            })
            .await
            .map_err(Error::internal)?
        } else {
            NativeSeedOffer::default()
        };
    let NativeSeedOffer {
        key: skill_key,
        allocation,
        payload,
        cached_skills,
    } = offer;
    let skill_hit = skill_key.as_ref().is_some_and(|key| {
        selection[skill_cache::NEGOTIATE]
            .as_array()
            .into_iter()
            .flatten()
            .any(|offered| offered.as_str() == Some(key))
    });
    if payload.is_some_and(|payload| {
        let saved = if skill_hit {
            cached_skills
        } else {
            WorkSeed::default()
        };
        let wire = WorkSeed {
            payload_bytes: payload.payload_bytes.saturating_sub(saved.payload_bytes),
            inodes: payload.inodes.saturating_sub(saved.inodes),
        };
        !wire.fits_transfer()
    }) {
        return Err(Error::too_large(
            "The native seed exceeds the transfer limit.",
        ));
    }
    tokio::spawn(async move {
        // A failed transfer ends the stream early, which the receiver rejects.
        if let Err(error) = super::files::send_filtered(&source, &mut writer, |path| {
            if let Some(files) = &turn_files {
                return path.strip_prefix("attachments").is_ok_and(|relative| {
                    relative.as_os_str().is_empty()
                        || files
                            .iter()
                            .any(|file| relative.starts_with(text(file, "id")))
                });
            }
            (!runtime || path != Path::new(".agents/skills"))
                && (!skill_hit || path != Path::new("home/.agents/skills"))
                && (!initial || initial_seed_path(path, project_root.as_deref(), skip_projects))
        })
        .await
        {
            tracing::warn!(
                attempt,
                status = error.status,
                "Workspace seed source transfer failed"
            );
        }
    });
    let mut response = Response::new(Body::from_stream(tokio_util::io::ReaderStream::new(reader)));
    if let Some(key) = skill_key {
        response
            .headers_mut()
            .insert(skill_cache::KEY, key.parse().map_err(Error::internal)?);
        if skill_hit {
            response
                .headers_mut()
                .insert(skill_cache::HIT, axum::http::HeaderValue::from_static("1"));
        }
    }
    if let Some(bytes) = allocation {
        response.headers_mut().insert(
            SEED_ALLOCATION,
            bytes.to_string().parse().map_err(Error::internal)?,
        );
    }
    Ok(response)
}

async fn relay_auth(path: &Path, value: &Value) -> Result<Value> {
    if serde_json::to_vec(value)?.len() > MAX_AUTH_REQUEST_BYTES {
        return Err(Error::bad("Invalid authentication request."));
    }
    tokio::time::timeout(Duration::from_secs(45), async {
        let mut stream = BufReader::new(crate::platform::net::UnixStream::connect(path).await?);
        crate::microvm::wire::write(stream.get_mut(), value).await?;
        crate::microvm::wire::read(&mut stream)
            .await?
            .ok_or_else(|| Error::unavailable("Authentication unavailable."))
    })
    .await
    .map_err(|_| Error::unavailable("Authentication unavailable."))?
}

pub async fn fetch(session: &Session, operation: &str, body: &Value) -> Result<reqwest::Response> {
    let response = send(session, operation, body).await?;
    accept(response, operation).await
}

/// The manager's response, whatever its status.
pub(super) async fn send(
    session: &Session,
    operation: &str,
    body: &Value,
) -> Result<reqwest::Response> {
    let path = format!("internal/node-workspace/{}/{operation}", session.attempt);
    session
        .client
        .post(session.master.join(&path).map_err(Error::internal)?)
        .bearer_auth(&session.token)
        .timeout(Duration::from_secs(300))
        .json(body)
        .send()
        .await
        .map_err(|_| Error::unavailable("Workspace connection interrupted."))
}

/// Turns a refusal by the manager into an error.
pub(super) async fn accept(
    response: reqwest::Response,
    operation: &str,
) -> Result<reqwest::Response> {
    let status = response.status();
    if !status.is_success() {
        if status == reqwest::StatusCode::INSUFFICIENT_STORAGE
            && matches!(operation, "plan" | "seed")
            && is_capacity_reply(response).await
        {
            return Err(crate::native::ingress::capacity_refusal());
        }
        return Err(Error::new(
            status.as_u16(),
            "Remote workspace access rejected.",
        ));
    }
    Ok(response)
}

async fn is_capacity_reply(mut response: reqwest::Response) -> bool {
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) if chunk.len() <= MAX_CAPACITY_REPLY_BYTES - body.len() => {
                body.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            _ => return false,
        }
    }
    serde_json::from_slice::<Value>(&body)
        .is_ok_and(|error| error["code"].as_str() == Some(crate::native::ingress::CAPACITY_REFUSAL))
}

pub async fn seed(session: &Session, selection: Value, target: &Path) -> Result<()> {
    // A dropped relay cancels the stream. Keep the staging owner alive until
    // all accepted writes and project syncs drain, on either backend.
    if crate::native::enabled() || selection["kind"] == "project" {
        return seed_owned(session, selection, target, None).await;
    }
    seed_with_stop(
        session,
        selection,
        target,
        &tokio_util::sync::CancellationToken::new(),
        None,
    )
    .await
}

pub(super) async fn seed_owned(
    session: &Session,
    selection: Value,
    target: &Path,
    owner: Option<tokio::sync::OwnedRwLockReadGuard<()>>,
) -> Result<()> {
    let (session, target) = (session.clone(), target.to_owned());
    let stop = tokio_util::sync::CancellationToken::new();
    let _cancel = stop.clone().drop_guard();
    tokio::spawn(async move {
        let _owner = owner;
        seed_with_stop(&session, selection, &target, &stop, None).await
    })
    .await
    .map_err(Error::internal)?
}

pub(super) async fn lock_live_staging(
    data: &Path,
    target: &Path,
    attempt: &str,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<crate::file_lock::Guard> {
    crate::validation::uuid(attempt)?;
    let relative = target
        .strip_prefix(data.join("runs"))
        .map_err(|_| Error::bad("Native seed is outside its conversation staging tree."))?;
    let run = relative
        .components()
        .next()
        .and_then(|part| part.as_os_str().to_str())
        .ok_or_else(|| Error::bad("Missing native staging conversation."))?;
    let state = crate::native::state_dir();
    let owner = crate::native::disk::lock_staging_after_release(&state, run, stop).await?;
    for terminal in ["stopped", "exit"] {
        if state.join(format!("{attempt}.{terminal}")).try_exists()? {
            return Err(Error::conflict(
                "Native attempt stopped before staging publication.",
            ));
        }
    }
    let plan = data.join("runner-plans").join(format!("{attempt}.json"));
    let bytes = match tokio::fs::read(plan).await {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Err(Error::conflict(
                "Native attempt no longer owns its staging tree.",
            ));
        }
        Err(error) => return Err(error.into()),
    };
    let current: Value = serde_json::from_slice(&bytes)?;
    if current["runId"] != run || current["id"] != attempt {
        return Err(Error::conflict("Native staging ownership changed."));
    }
    Ok(owner)
}

pub(crate) fn check_preparing(stop: &tokio_util::sync::CancellationToken) -> Result<()> {
    if stop.is_cancelled() {
        return Err(Error::unavailable("Node workspace preparation stopped."));
    }
    Ok(())
}

/// Cancel waits that have no owned writes. Writers observe the same token
/// between reads and drain accepted I/O before releasing their leases.
pub(crate) async fn await_preparation<T>(
    stop: &tokio_util::sync::CancellationToken,
    operation: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    check_preparing(stop)?;
    stop.run_until_cancelled(operation)
        .await
        .ok_or_else(|| Error::unavailable("Node workspace preparation stopped."))?
}

pub(super) async fn seed_with_stop(
    session: &Session,
    mut selection: Value,
    target: &Path,
    stop: &tokio_util::sync::CancellationToken,
    publication: Option<&tokio::sync::Mutex<()>>,
) -> Result<()> {
    use futures_util::StreamExt;
    let attempt = session.attempt.as_str();
    // The manager can authorize and open the source while unrelated local
    // storage operations run. No bytes enter staging before disk admission.
    let native_initial = crate::native::enabled() && selection["kind"] == "initial";
    let mut timing = seed_observation::Seed::new(
        native_initial,
        "native_seed_connector",
        attempt,
        "cache_offer",
        Instant::now(),
    );
    let cache = skill_cache::directory();
    if native_initial && selection.get(skill_cache::NEGOTIATE).is_none() {
        selection[skill_cache::NEGOTIATE] = json!(skill_cache::offered(&cache));
    }
    // Only the local observer supplies this precondition. Keep the seed
    // request and stream identical for every generation of manager.
    let expected_inbox_file = selection
        .as_object_mut()
        .and_then(|fields| fields.remove("expectedInboxFile"));
    timing.next("response_headers");
    let mut response = await_preparation(stop, fetch(session, "seed", &selection)).await?;
    let mut skill_hit = native_initial
        && response
            .headers()
            .get(skill_cache::HIT)
            .is_some_and(|v| v == "1");
    let mut skill_key = response
        .headers()
        .get(skill_cache::KEY)
        .and_then(|value| value.to_str().ok())
        .filter(|key| skill_cache::valid(key))
        .map(str::to_owned);
    if skill_hit
        && !skill_key.as_ref().is_some_and(|key| {
            selection[skill_cache::NEGOTIATE]
                .as_array()
                .is_some_and(|offered| offered.iter().any(|value| value == key))
        })
    {
        return Err(Error::bad(
            "Manager omitted native skills without a matching cache offer.",
        ));
    }
    if skill_hit
        && skill_key
            .as_ref()
            .is_none_or(|key| !cache.join(key).is_file())
    {
        // An offered entry can be evicted while the manager prepares the reply.
        timing.next("cache_eviction_retry_headers");
        selection[skill_cache::NEGOTIATE] = Value::Null;
        response = await_preparation(stop, fetch(session, "seed", &selection)).await?;
        if response.headers().contains_key(skill_cache::HIT) {
            return Err(Error::bad(
                "Manager omitted native skills after a cache miss.",
            ));
        }
        skill_hit = false;
        skill_key = None;
    }
    // Initial preparation already owns its conversation fence. Live publishers
    // must acquire it and validate the attempt after the manager response.
    let native_live_seed = crate::native::enabled() && !native_initial;
    let _live_staging = if native_live_seed {
        Some(
            await_preparation(
                stop,
                lock_live_staging(&super::node_data_dir(), target, attempt, stop),
            )
            .await?,
        )
    } else {
        None
    };
    let _independent_write = if native_live_seed {
        Some(
            await_preparation(
                stop,
                crate::native::disk::begin_independent_storage_write(&crate::native::state_dir()),
            )
            .await?,
        )
    } else {
        None
    };
    timing.next("storage_wait");
    let mut storage_guard = if crate::native::enabled() {
        let operation = if native_initial {
            "native_storage_initial_seed"
        } else {
            "native_storage_live_seed"
        };
        Some(
            await_preparation(
                stop,
                crate::native::disk::observed_lock(&crate::native::state_dir(), operation, attempt),
            )
            .await?,
        )
    } else {
        None
    };
    timing.next("storage_admission");
    let allocation = response
        .headers()
        .get(SEED_ALLOCATION)
        .and_then(|value| value.to_str().ok()?.parse::<u64>().ok());
    let (budget, committed_headroom, sample) = if crate::native::enabled() {
        let mut measured = std::time::Instant::now();
        let mut sample = await_preparation(stop, crate::native::disk::staging_sample(0)).await?;
        if native_initial && allocation.is_some_and(|bytes| bytes > sample.available_bytes) {
            crate::project_archives::stop_prefetch(&crate::native::state_dir()).await?;
            measured = std::time::Instant::now();
            let needed = allocation.unwrap_or(0);
            sample = await_preparation(stop, crate::native::disk::staging_sample(needed)).await?;
        }
        // Inbox refresh copies into an inode already mounted by the workload;
        // its received temporary tree and the replacement can coexist briefly.
        let available = if selection["kind"] == "inbox" {
            sample.available_bytes / 2
        } else {
            sample.available_bytes
        };
        (
            SEED_BUDGET_BYTES.min(available),
            crate::native::disk::active_allowances_only(&crate::native::state_dir())
                .then_some(available),
            sample.used_bytes.map(|bytes| (bytes, measured)),
        )
    } else {
        (SEED_BUDGET_BYTES, None, None)
    };
    let allocation = allocation.filter(|bytes| native_initial && *bytes > 0 && *bytes <= budget);
    let parent = target
        .parent()
        .ok_or_else(|| Error::bad("Invalid seed directory."))?;
    let mut admission = if crate::native::enabled() {
        let state = crate::native::state_dir();
        Some(crate::native::ingress::Admission::staging_with_sample(
            &super::node_data_dir(),
            &state,
            target,
            sample,
        )?)
    } else {
        None
    };
    let entry_overhead = 2 * super::files::ENTRY_ALLOCATION;
    if let Some(admission) = &mut admission {
        admission.admit(entry_overhead)?;
    }
    crate::skills::private_dir(parent).await?;
    let temp = if native_initial {
        tempfile::Builder::new()
            .prefix(crate::native::disk::SEED_TEMP_PREFIX)
            .tempdir_in(parent)?
    } else {
        tempfile::TempDir::new_in(parent)?
    };
    if let Some(admission) = &mut admission {
        admission.retarget_staging(temp.path())?;
    }
    let (mut admission, reservation, reserved) = match (admission, allocation) {
        (Some(admission), Some(bytes)) if admission.reserve_staging(bytes)? => {
            let reservation = crate::native::disk::Preparation::reserve_staging(
                &crate::native::state_dir(),
                &crate::config::id(),
                bytes,
                &super::node_data_dir(),
                temp.path(),
                Some(attempt),
            )
            .await?;
            (
                Some(admission.with_new_reservation(&reservation)?),
                Some(reservation),
                true,
            )
        }
        (admission, _) if native_initial => {
            // Serialized peers still need an ownership receipt for crash
            // recovery. The gate is held throughout, so no space is promised.
            let receipt = crate::native::disk::Preparation::reserve_staging(
                &crate::native::state_dir(),
                &crate::config::id(),
                0,
                &super::node_data_dir(),
                temp.path(),
                Some(attempt),
            )
            .await?;
            (admission, Some(receipt), false)
        }
        (admission, _) => (admission, None, false),
    };
    let mut remaining = reservation
        .as_ref()
        .filter(|_| reserved)
        .map(|reserved| reserved.bytes.saturating_sub(entry_overhead))
        .or_else(|| committed_headroom.map(|bytes| bytes.saturating_sub(entry_overhead)));
    if reserved {
        drop(storage_guard.take());
    }
    timing.cache_mode(skill_hit, reserved);
    timing.next("receive");
    let project = selection["kind"] == "project";
    let mut admit = |bytes| {
        if project {
            check_preparing(stop)?;
        }
        if let Some(remaining) = &mut remaining {
            charge_seed_allocation(remaining, bytes, reserved)?;
        }
        admission
            .as_mut()
            .expect("native staging admission")
            .admit(bytes)
    };
    // Initial native seeds are private until the complete HTTP body has arrived
    // and the destination filesystem has accepted one writeback barrier.
    let barrier = if native_initial {
        Some(tokio::fs::File::open(temp.path()).await?.into_std().await)
    } else {
        None
    };
    let mut transport_interrupted = false;
    let mut received_bytes = 0u64;
    let stream = Box::pin(response.bytes_stream().take_until(stop.cancelled()));
    let stream = stream.map(|result| match result {
        Ok(bytes) => {
            received_bytes = received_bytes.saturating_add(bytes.len() as u64);
            Ok(bytes)
        }
        Err(error) => {
            transport_interrupted = true;
            tracing::warn!(
                attempt,
                received_bytes,
                timeout = error.is_timeout(),
                connect = error.is_connect(),
                body = error.is_body(),
                decode = error.is_decode(),
                "Workspace seed HTTP stream interrupted"
            );
            Err(std::io::Error::other(
                "Workspace seed HTTP stream interrupted.",
            ))
        }
    });
    let mut reader = BufReader::new(tokio_util::io::StreamReader::new(stream));
    let received = async {
        use super::files::{Durability, FileSyncs, receive_admitted};

        let mut syncs = FileSyncs::default();
        let transfer = if crate::native::enabled() {
            let keep = selection["keepArchives"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let data = super::node_data_dir();
            let multiplier = if selection["kind"] == "inbox" { 2 } else { 1 };
            receive_admitted(
                &mut reader,
                temp.path(),
                budget,
                SEED_BUDGET_BYTES,
                |needed| {
                    let (data, keep) = (data.clone(), keep.clone());
                    async move {
                        if reserved || committed_headroom.is_some() {
                            return Ok(0);
                        }
                        Ok(crate::project_archives::reclaim_for_foreground(
                            &data,
                            needed.saturating_mul(multiplier),
                            &keep,
                        )
                        .await?
                            / multiplier)
                    }
                },
                if barrier.is_some() {
                    Durability::StagedTree
                } else if project {
                    Durability::Pipelined(&mut syncs)
                } else {
                    Durability::PerFile
                },
                &mut admit,
            )
            .await
        } else if project {
            receive_admitted(
                &mut reader,
                temp.path(),
                budget,
                budget,
                |_| std::future::ready(Ok(0)),
                Durability::Pipelined(&mut syncs),
                &mut |_| check_preparing(stop),
            )
            .await
        } else {
            super::files::receive(&mut reader, temp.path(), budget).await
        };

        // Drain even a failed transfer before releasing admission or the tree.
        syncs.finish(transfer).await?;

        // The protocol marker alone cannot prove the HTTP body arrived intact.
        let mut trailing = [0; 1];
        if reader.read(&mut trailing).await? != 0 {
            return Err(Error::bad("Unexpected data after workspace transfer."));
        }
        Ok(())
    }
    .await;
    drop(reader);
    timing.received(received_bytes);
    check_preparing(stop)?;
    if transport_interrupted {
        return Err(Error::bad_gateway(
            "Workspace transfer was interrupted; source files are preserved.",
        ));
    }
    if let Err(error) = received {
        let exhausted = error.code.as_deref() == Some(super::files::AVAILABLE_BUDGET_EXHAUSTED);
        if reserved && (exhausted || error.message == SEED_OUTGREW_RESERVATION) {
            timing.next("reservation_retry");
            drop(temp);
            drop(reservation);
            drop(timing);
            selection[skill_cache::NEGOTIATE] = Value::Null;
            return Box::pin(seed_with_stop(
                session,
                selection,
                target,
                stop,
                publication,
            ))
            .await;
        }
        if native_initial && exhausted {
            return Err(crate::native::ingress::capacity_refusal());
        }
        return Err(error);
    }
    timing.next("apply_skills");
    let staged = barrier.is_some();
    if let Some(barrier) = barrier {
        if let Some(key) = skill_key {
            let home = temp.path().join("home");
            if skill_hit {
                if let Err(error) = skill_cache::install(&cache, &key, &home, &mut admit).await {
                    if error.message == SEED_OUTGREW_RESERVATION {
                        return Err(crate::native::ingress::capacity_refusal());
                    }
                    if error.status == 507 {
                        return Err(error);
                    }
                    tracing::debug!(
                        status = error.status,
                        "Native skill cache entry could not be reused"
                    );
                    let _ = tokio::fs::remove_file(cache.join(&key)).await;
                    timing.next("cache_retry");
                    drop(temp);
                    drop(reservation);
                    drop(storage_guard);
                    drop(timing);
                    selection[skill_cache::NEGOTIATE] = Value::Null;
                    return Box::pin(seed_with_stop(
                        session,
                        selection,
                        target,
                        stop,
                        publication,
                    ))
                    .await;
                }
            } else {
                let _cache_write = if storage_guard.is_none() {
                    timing.next("skill_cache_storage_wait");
                    Some(
                        await_preparation(
                            stop,
                            crate::native::disk::observed_lock(
                                &crate::native::state_dir(),
                                "native_storage_skill_cache",
                                attempt,
                            ),
                        )
                        .await?,
                    )
                } else {
                    None
                };
                timing.next("remember_skills");
                if let Err(error) = skill_cache::remember(&cache, &key, &home, &mut admit).await {
                    tracing::debug!(
                        status = error.status,
                        "Native skill cache population deferred"
                    );
                }
            }
        }
        prepare_native_inbox(&temp.path().join("chat-input")).await?;
        timing.next("writeback");
        crate::native::directory::sync_opened(barrier).await?;
    }
    if let Some(expected) = expected_inbox_file {
        verify_inbox_seed(temp.path(), &expected).await?;
    }
    timing.next("publish");
    let _publish = match publication {
        Some(fence) => Some(fence.lock().await),
        None => None,
    };
    check_preparing(stop)?;
    // Preserve the directory inode mounted into a native workload. Replacing a
    // bind-mounted directory would leave it reading the previous inbox forever.
    if crate::native::enabled() && selection["kind"] == "inbox" {
        if let Some(files) = selection["turnAttachments"].as_array() {
            return install_turn_attachments(temp.path(), target, files).await;
        }
        return install_native_inbox(temp.path(), target).await;
    }
    if selection["kind"] == "runtime" {
        return install_runtime_files(temp.path(), target).await;
    }
    // Only host staging files are replaced. Guest disks remain authoritative.
    if project {
        return publish_project(temp, target.to_owned(), stop.clone()).await;
    }
    if target.exists() {
        tokio::fs::remove_dir_all(target).await?;
    }
    crate::platform::fs::rename_fresh_async(temp.path(), target).await?;
    if staged {
        crate::platform::fs::sync_directory_async(parent).await?;
    }
    timing.finish();
    Ok(())
}

async fn publish_project(
    temp: tempfile::TempDir,
    target: PathBuf,
    stop: tokio_util::sync::CancellationToken,
) -> Result<()> {
    tokio::task::spawn_blocking(move || {
        let exists = match target.symlink_metadata() {
            Ok(meta) if meta.is_dir() => true,
            Ok(_) => return Err(Error::bad("Invalid project staging directory.")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(error.into()),
        };

        // Cancellation can arrive while waiting for a blocking worker. Once
        // replacement starts, complete it without an intervening await.
        check_preparing(&stop)?;
        if exists {
            crate::skills::bundle::replace_directory(temp.path(), &target)
        } else {
            crate::platform::fs::rename_fresh(temp.path(), &target).map_err(Into::into)
        }
    })
    .await
    .map_err(Error::internal)?
}

/// Later messages replace these files. Windows refuses to replace a read-only one,
/// and its agents are administrators anyway.
const INBOX_FILE_MODE: u32 = if cfg!(windows) { 0o644 } else { 0o444 };

/// Inbox bytes stay in private host staging and are mounted read-only into the
/// unprivileged workload. Every entry must be readable before publication.
pub(crate) async fn prepare_native_inbox(root: &Path) -> Result<()> {
    let mut pending = vec![root.to_owned()];
    while let Some(path) = pending.pop() {
        let metadata = match tokio::fs::symlink_metadata(&path).await {
            Ok(metadata) => metadata,
            Err(error) if path == root && error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(());
            }
            Err(error) => return Err(error.into()),
        };
        if metadata.is_dir() && !metadata.file_type().is_symlink() {
            tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).await?;
            let mut entries = tokio::fs::read_dir(path).await?;
            while let Some(entry) = entries.next_entry().await? {
                pending.push(entry.path());
            }
        } else if metadata.is_file() && crate::platform::fs::links(&path, &metadata)? == 1 {
            let mode = std::fs::Permissions::from_mode(INBOX_FILE_MODE);
            tokio::fs::set_permissions(&path, mode).await?;
        } else {
            return Err(Error::bad(
                "Native inbox contains an alias or unsupported entry.",
            ));
        }
    }
    Ok(())
}

async fn inbox_directory(path: &Path) -> Result<()> {
    match tokio::fs::symlink_metadata(path).await {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
        Ok(_) => return Err(Error::bad("Native inbox directory was redirected.")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            tokio::fs::create_dir(path).await?;
        }
        Err(error) => return Err(error.into()),
    }
    // Never temporarily chmod a mounted inbox to 0700 during a refresh.
    tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).await?;
    Ok(())
}

/// Publish controller information into an already mounted read-only inbox.
/// Its directory stays traversable and final bytes are readable before rename.
pub(crate) async fn publish_native_notice(root: &Path, attempt: &str, bytes: &[u8]) -> Result<()> {
    publish_notice_file(
        root,
        crate::chat_inbox::capacity_notice_name(attempt)?,
        bytes,
    )
    .await
}

pub(crate) async fn publish_disk_recovery(root: &Path, attempt: &str, bytes: &[u8]) -> Result<()> {
    publish_notice_file(root, crate::chat_inbox::recovery_name(attempt)?, bytes).await
}

/// Remove legacy unscoped and prior-attempt notice files before launching `active_attempt`.
pub(crate) async fn clear_stale_native_notices(root: &Path, active_attempt: &str) -> Result<()> {
    let keep_capacity = crate::chat_inbox::capacity_notice_name(active_attempt)?;
    let keep_recovery = crate::chat_inbox::recovery_name(active_attempt)?;
    match tokio::fs::symlink_metadata(root).await {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
        Ok(_) => return Err(Error::bad("Native inbox directory was redirected.")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(Error::io_at("stat native inbox", root)(error)),
    }
    let mut entries = match tokio::fs::read_dir(root).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(Error::io_at("read native inbox", root)(error)),
    };
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let stale = name == "disk-notice.json"
            || (name.starts_with("disk-notice-")
                && name.ends_with(".json")
                && name != keep_capacity)
            || (name.starts_with("disk-recovery-")
                && name.ends_with(".json")
                && name != keep_recovery);
        if !stale {
            continue;
        }
        let path = entry.path();
        let metadata = match tokio::fs::symlink_metadata(&path).await {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(Error::io_at("stat stale native notice", &path)(error)),
        };
        if metadata.is_file() && !metadata.file_type().is_symlink() {
            match tokio::fs::remove_file(&path).await {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(Error::io_at("remove stale native notice", &path)(error));
                }
            }
        }
    }
    Ok(())
}

async fn publish_notice_file(root: &Path, name: String, bytes: &[u8]) -> Result<()> {
    inbox_directory(root).await?;
    let (root, bytes) = (root.to_owned(), bytes.to_owned());
    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        use std::io::Write;
        let mut file = tempfile::NamedTempFile::new_in(&root)?;
        file.write_all(&bytes)?;
        file.as_file()
            .set_permissions(std::fs::Permissions::from_mode(INBOX_FILE_MODE))?;
        file.as_file().sync_all()?;
        file.persist(root.join(name)).map_err(|error| error.error)?;
        crate::platform::fs::sync_directory(root)
    })
    .await
    .map_err(Error::internal)??;
    Ok(())
}

/// Publish just this turn's files into the existing mount. A concurrent steer
/// refresh owns messages.json, which can be absent or newer than this seed.
async fn install_turn_attachments(source: &Path, target: &Path, files: &[Value]) -> Result<()> {
    prepare_native_inbox(source).await?;
    inbox_directory(target).await?;
    inbox_directory(&target.join("attachments")).await?;
    for file in files {
        let id = text(file, "id");
        crate::validation::uuid(id)?;
        let directory = Path::new("attachments").join(id);
        let relative = directory.join(crate::attachments::filename(text(file, "name")));
        let from = source.join(&relative);
        let metadata = tokio::fs::metadata(&from).await.map_err(|error| {
            tracing::warn!(id, %error, "Missing retained turn attachment");
            Error::unavailable("Could not stage an attachment before starting the turn.")
        })?;
        if !metadata.is_file() || Some(metadata.len()) != file["size"].as_u64() {
            return Err(Error::bad("Incomplete retained turn attachment."));
        }
        inbox_directory(&target.join(directory)).await?;
        tokio::fs::rename(from, target.join(relative)).await?;
    }
    Ok(())
}

async fn install_native_inbox(source: &Path, target: &Path) -> Result<()> {
    prepare_native_inbox(source).await?;
    let messages = source.join("messages.json");
    match tokio::fs::symlink_metadata(&messages).await {
        Ok(metadata) if metadata.is_file() => {}
        // Non-chat runs can have no messages yet. Match the master's absent
        // inbox semantics without replacing a directory mounted by the workload.
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Ok(_) => return Err(Error::bad("Native inbox messages are missing.")),
        Err(error) => return Err(error.into()),
    }
    inbox_directory(target).await?;
    let mut pending = vec![(source.to_owned(), target.to_owned())];
    while let Some((directory, destination)) = pending.pop() {
        let mut entries = tokio::fs::read_dir(directory).await?;
        while let Some(entry) = entries.next_entry().await? {
            if entry.path() == messages {
                continue;
            }
            let path = destination.join(entry.file_name());
            if entry.file_type().await?.is_dir() {
                inbox_directory(&path).await?;
                pending.push((entry.path(), path));
                continue;
            }
            match tokio::fs::symlink_metadata(&path).await {
                Ok(metadata) if !metadata.is_file() || metadata.file_type().is_symlink() => {
                    return Err(Error::bad("Native inbox file was redirected."));
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            tokio::fs::rename(entry.path(), path).await?;
        }
    }
    // All attachments and their readable modes are installed before a message
    // can reference them. The source file is already synchronized and 0444;
    // publishing a 0600 replacement before chmod would race the agent's reader.
    tokio::fs::rename(messages, target.join("messages.json")).await?;
    Ok(())
}

pub async fn auth_listener(
    path: PathBuf,
    session: Session,
    stop: tokio_util::sync::CancellationToken,
) -> Result<()> {
    if path.exists() {
        tokio::fs::remove_file(&path).await?;
    }
    let listener = crate::platform::net::UnixListener::bind(&path)?;
    tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).await?;
    loop {
        let accepted = tokio::select! {
            () = stop.cancelled() => break,
            result = listener.accept() => result,
        };
        let Ok((socket, _)) = accepted else { break };
        let operation = async {
            let mut stream = BufReader::new(socket);
            let request = crate::microvm::wire::read(&mut stream)
                .await?
                .ok_or_else(|| Error::bad("Empty authentication request."))?;
            let value: Value = fetch(&session, "auth", &request)
                .await?
                .json()
                .await
                .map_err(Error::internal)?;
            crate::microvm::wire::write(stream.get_mut(), &value).await?;
            stream.get_mut().shutdown().await?;
            Ok::<_, Error>(())
        };
        tokio::select! {
            () = stop.cancelled() => break,
            _ = tokio::time::timeout(Duration::from_secs(45), operation) => {}
        }
    }
    let _ = tokio::fs::remove_file(path).await;
    Ok(())
}

#[cfg(test)]
mod native_inbox_tests {
    use super::*;
    use crate::platform::os::unix::fs::MetadataExt;

    #[tokio::test]
    async fn controller_notice_keeps_live_inbox_and_user_steering_readable() {
        let root = tempfile::tempdir().unwrap();
        let inbox = root.path().join("inbox");
        tokio::fs::create_dir(&inbox).await.unwrap();
        tokio::fs::write(inbox.join("messages.json"), b"[]")
            .await
            .unwrap();
        prepare_native_inbox(&inbox).await.unwrap();
        let inode = tokio::fs::metadata(&inbox).await.unwrap().ino();
        let attempt = crate::config::id();
        let notice_name = crate::chat_inbox::capacity_notice_name(&attempt).unwrap();
        for text in [b"first notice".as_slice(), b"updated notice".as_slice()] {
            publish_native_notice(&inbox, &attempt, text).await.unwrap();
            assert_eq!(tokio::fs::metadata(&inbox).await.unwrap().ino(), inode);
            assert_eq!(
                tokio::fs::metadata(&inbox)
                    .await
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o755
            );
            for name in [notice_name.as_str(), "messages.json"] {
                assert_eq!(
                    tokio::fs::metadata(inbox.join(name))
                        .await
                        .unwrap()
                        .permissions()
                        .mode()
                        & 0o777,
                    0o444
                );
            }
            assert_eq!(
                tokio::fs::read(inbox.join("messages.json")).await.unwrap(),
                b"[]"
            );
            assert_eq!(
                tokio::fs::read(inbox.join(&notice_name)).await.unwrap(),
                text
            );
        }

        tokio::fs::write(inbox.join("disk-notice.json"), b"legacy")
            .await
            .unwrap();
        let old_recovery = crate::chat_inbox::recovery_name(&attempt).unwrap();
        publish_disk_recovery(&inbox, &attempt, b"old recovery")
            .await
            .unwrap();
        let next_attempt = crate::config::id();
        let next_recovery = crate::chat_inbox::recovery_name(&next_attempt).unwrap();
        publish_native_notice(&inbox, &next_attempt, b"next notice")
            .await
            .unwrap();
        publish_disk_recovery(&inbox, &next_attempt, b"next recovery")
            .await
            .unwrap();
        clear_stale_native_notices(&inbox, &next_attempt)
            .await
            .unwrap();
        assert!(!inbox.join("disk-notice.json").exists());
        assert!(!inbox.join(&notice_name).exists());
        assert!(!inbox.join(&old_recovery).exists());
        assert!(inbox.join("messages.json").exists());
        assert_eq!(
            tokio::fs::read(
                inbox.join(crate::chat_inbox::capacity_notice_name(&next_attempt).unwrap())
            )
            .await
            .unwrap(),
            b"next notice"
        );
        assert_eq!(
            tokio::fs::read(inbox.join(&next_recovery)).await.unwrap(),
            b"next recovery"
        );
    }

    #[tokio::test]
    async fn empty_native_inbox_refresh_waits_for_messages_without_replacing_the_mount() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let target = root.path().join("target");
        crate::skills::private_dir(&source).await.unwrap();
        crate::skills::private_dir(&target).await.unwrap();
        let inode = tokio::fs::metadata(&target).await.unwrap().ino();
        tokio::fs::write(target.join("messages.json"), b"[]")
            .await
            .unwrap();

        install_native_inbox(&source, &target).await.unwrap();
        assert_eq!(
            tokio::fs::read(target.join("messages.json")).await.unwrap(),
            b"[]"
        );
        assert_eq!(tokio::fs::metadata(&target).await.unwrap().ino(), inode);

        tokio::fs::write(source.join("messages.json"), b"[1]")
            .await
            .unwrap();
        install_native_inbox(&source, &target).await.unwrap();
        assert_eq!(
            tokio::fs::read(target.join("messages.json")).await.unwrap(),
            b"[1]"
        );
        assert_eq!(tokio::fs::metadata(&target).await.unwrap().ino(), inode);
    }

    #[tokio::test]
    async fn retained_turn_stages_an_image_without_publishing_a_steer() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("inbox");
        let source = root.path().join("chat-input");
        let id = crate::config::id();
        let image = PathBuf::from("attachments").join(&id).join("shot.png");
        let files = json!([{"id":id, "name":"shot.png", "size":5}]);
        let files = files.as_array().unwrap();
        crate::skills::private_dir(&target).await.unwrap();
        crate::skills::private_dir(source.join(&image).parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(target.join("messages.json"), b"new steer")
            .await
            .unwrap();
        let inode = tokio::fs::metadata(&target).await.unwrap().ino();
        assert!(
            install_turn_attachments(&source, &target, files)
                .await
                .is_err()
        );
        tokio::fs::write(source.join(&image), b"image")
            .await
            .unwrap();
        let unrelated = source.join("attachments").join(crate::config::id());
        crate::skills::private_dir(&unrelated).await.unwrap();
        tokio::fs::write(unrelated.join("other.txt"), b"other")
            .await
            .unwrap();
        tokio::fs::write(source.join("messages.json"), b"old steer")
            .await
            .unwrap();
        let selection = json!({ "kind": "inbox", "turnAttachments": files });
        let response = seed_source(&Value::Null, &Value::Null, root.path(), &selection, false)
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap();
        let staging = tempfile::tempdir().unwrap();
        let mut reader = bytes.as_ref();
        super::super::files::receive(&mut reader, staging.path(), 64 * 1024)
            .await
            .unwrap();
        assert!(!staging.path().join("messages.json").exists());
        assert!(
            !staging
                .path()
                .join(unrelated.strip_prefix(&source).unwrap())
                .exists()
        );
        install_turn_attachments(staging.path(), &target, files)
            .await
            .unwrap();
        assert_eq!(
            tokio::fs::read(target.join(&image)).await.unwrap(),
            b"image"
        );
        assert_eq!(
            tokio::fs::metadata(target.join(&image))
                .await
                .unwrap()
                .mode()
                & 0o777,
            0o444
        );
        assert_eq!(tokio::fs::metadata(&target).await.unwrap().ino(), inode);
        assert_eq!(
            tokio::fs::read(target.join("messages.json")).await.unwrap(),
            b"new steer"
        );
    }

    #[tokio::test]
    async fn native_refresh_publishes_readable_attachments_before_messages() {
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("inbox");
        crate::skills::private_dir(&target).await.unwrap();
        let inode = tokio::fs::metadata(&target).await.unwrap().ino();
        for name in ["initial", "follow-up"] {
            let source = root.path().join(name);
            let image = source.join("attachments").join(name).join("image.png");
            crate::skills::private_dir(image.parent().unwrap())
                .await
                .unwrap();
            tokio::fs::write(&image, b"synthetic image").await.unwrap();
            tokio::fs::set_permissions(&image, std::fs::Permissions::from_mode(0o600))
                .await
                .unwrap();
            tokio::fs::write(source.join("messages.json"), name)
                .await
                .unwrap();
            install_native_inbox(&source, &target).await.unwrap();
            let received = target.join("attachments").join(name).join("image.png");
            assert_eq!(
                tokio::fs::read(&received).await.unwrap(),
                b"synthetic image"
            );
            assert_eq!(
                tokio::fs::metadata(&received)
                    .await
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o444
            );
            assert_eq!(
                tokio::fs::metadata(received.parent().unwrap())
                    .await
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o755
            );
            assert_eq!(
                tokio::fs::read(target.join("messages.json")).await.unwrap(),
                name.as_bytes()
            );
            assert_eq!(tokio::fs::metadata(&target).await.unwrap().ino(), inode);
        }
        assert!(target.join("attachments/initial/image.png").exists());
    }

    #[tokio::test]
    async fn native_initial_inbox_is_readable_without_relaxing_neighboring_secrets() {
        let root = tempfile::tempdir().unwrap();
        let inbox = root.path().join("chat-input");
        let image = inbox.join("attachments/image/screenshot.png");
        crate::skills::private_dir(image.parent().unwrap())
            .await
            .unwrap();
        tokio::fs::write(&image, b"image").await.unwrap();
        tokio::fs::set_permissions(&image, std::fs::Permissions::from_mode(0o600))
            .await
            .unwrap();
        let secret = root.path().join("credential");
        tokio::fs::write(&secret, b"synthetic secret")
            .await
            .unwrap();
        tokio::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600))
            .await
            .unwrap();
        prepare_native_inbox(&inbox).await.unwrap();
        for path in [&inbox, &inbox.join("attachments"), image.parent().unwrap()] {
            assert_eq!(
                tokio::fs::metadata(path)
                    .await
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o755
            );
        }
        assert_eq!(
            tokio::fs::metadata(&image)
                .await
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o444
        );
        assert_eq!(
            tokio::fs::metadata(secret)
                .await
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }

    #[tokio::test]
    async fn native_inbox_rejects_redirected_attachments_before_publishing_messages() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let target = root.path().join("target");
        let outside = root.path().join("private");
        for path in [&source, &target, &outside] {
            crate::skills::private_dir(path).await.unwrap();
        }
        tokio::fs::write(source.join("messages.json"), b"new")
            .await
            .unwrap();
        tokio::fs::write(target.join("messages.json"), b"old")
            .await
            .unwrap();
        tokio::fs::symlink(&outside, source.join("attachments"))
            .await
            .unwrap();
        assert!(install_native_inbox(&source, &target).await.is_err());
        assert_eq!(
            tokio::fs::read(target.join("messages.json")).await.unwrap(),
            b"old"
        );
        assert_eq!(
            tokio::fs::metadata(&outside)
                .await
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
        tokio::fs::remove_file(source.join("attachments"))
            .await
            .unwrap();
        crate::skills::private_dir(&source.join("attachments"))
            .await
            .unwrap();
        tokio::fs::symlink(&outside, target.join("attachments"))
            .await
            .unwrap();
        assert!(install_native_inbox(&source, &target).await.is_err());
        assert_eq!(
            tokio::fs::read(target.join("messages.json")).await.unwrap(),
            b"old"
        );
    }

    #[tokio::test]
    async fn native_refresh_preserves_the_bound_directory_and_unprivileged_read_access() {
        let root = tempfile::tempdir().unwrap();
        let (source, target) = (root.path().join("source"), root.path().join("inbox"));
        crate::skills::private_dir(&source).await.unwrap();
        crate::skills::private_dir(&target).await.unwrap();
        let inode = tokio::fs::metadata(&target).await.unwrap().ino();
        for message in [b"first".as_slice(), b"follow-up".as_slice()] {
            tokio::fs::write(source.join("messages.json"), message)
                .await
                .unwrap();
            install_native_inbox(&source, &target).await.unwrap();
            let metadata = tokio::fs::metadata(&target).await.unwrap();
            assert_eq!(metadata.ino(), inode);
            assert_eq!(metadata.permissions().mode() & 0o777, 0o755);
            assert_eq!(
                tokio::fs::metadata(target.join("messages.json"))
                    .await
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777,
                0o444
            );
            assert_eq!(
                tokio::fs::read(target.join("messages.json")).await.unwrap(),
                message
            );
        }
    }
}

#[cfg(test)]
mod seed_tests {
    use super::*;

    #[test]
    fn cancelled_project_waiting_for_a_publication_worker_keeps_the_old_tree() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        let root = tempfile::tempdir().unwrap();
        let target = root.path().join("project");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("old"), "private").unwrap();
        let staged = tempfile::tempdir_in(root.path()).unwrap();
        let stop = tokio_util::sync::CancellationToken::new();

        runtime.block_on(async {
            let (release, wait) = tokio::sync::oneshot::channel();
            let held = tokio::task::spawn_blocking(move || wait.blocking_recv());
            let publish = publish_project(staged, target.clone(), stop.clone());
            tokio::pin!(publish);
            assert!(futures_util::poll!(&mut publish).is_pending());
            stop.cancel();
            release.send(()).unwrap();
            held.await.unwrap().unwrap();
            assert!(publish.await.is_err());
        });

        assert_eq!(std::fs::read(target.join("old")).unwrap(), b"private");
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn staged_wait_plan_refuses_a_node_removed_before_publication() {
        use crate::{
            attempt_fixture::DbAttemptFixture, config::id, node_fixture::DbNodeFixture,
            run_fixture::DbRunFixture,
        };

        let root = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(root.path()))
            .await
            .unwrap();
        let (run, node, attempt, agent) = (id(), id(), id(), id());
        let token = crate::auth::token();
        let token_key = format!("node-token:{}", crate::auth::digest(&token));
        let (run_id, node_id, attempt_id, agent_id) =
            (run.clone(), node.clone(), attempt.clone(), agent.clone());
        let plan = service
            .store
            .transaction(move |db| {
                db.put_node_fixture(&json!({ "id": node_id, "revoked": false }))?;
                db.set(&token_key, &json!(node_id), None)?;
                let profile = crate::agent_fixture::profile(json!({
                    "id": agent_id, "access": { "nodes": [node_id] },
                }))?;
                db.save_agent(&profile)?;
                let snapshot = db.agent_snapshot(&agent_id)?.unwrap();
                let mut run = db.add_run_fixture(&json!({
                    "id": run_id, "taskId": run_id, "status": "running",
                    "snapshot": { "agent": snapshot },
                    "chatExecution": { "messageId": "wake", "text": "Resume the wait" },
                    "waitInputId": "wake",
                }))?;
                db.put_attempt_fixture(
                    &json!({ "id": attempt_id, "nodeId": node_id, "runId": run_id }),
                )?;
                db.save_checkpoint_boundary(
                    &run_id,
                    &json!({ "nodeId": node_id, "runnerId": attempt_id }),
                )?;
                db.event(&run_id, &cairn_contracts::EventKind::ChatWakeup, "", Some(&json!({
                "id": "wake", "reason": "Wait", "seconds": 1, "createdAt": 1, "wakeAt": 1001,
                "observation": { "state": "completed", "type": "time", "wakeAt": 1001 },
            })))?;
                let proof = crate::chats::continuation::append_wait_input(db, &mut run)?.unwrap();
                Ok(json!({
                    "runId": run_id, "backend": "firecracker",
                    "chat": { "execution": run["chatExecution"] },
                    "waitInputAuthorization": proof,
                }))
            })
            .await
            .unwrap();
        let plans = service.config.data_dir.join("runner-plans");
        tokio::fs::create_dir_all(&plans).await.unwrap();
        tokio::fs::write(plans.join(format!("{attempt}.json")), plan.to_string())
            .await
            .unwrap();

        let requests = [false, true].map(|defer_archives| PlanRequest {
            defer_archives,
            ..PlanRequest::default()
        });
        let mut staged = Vec::new();
        for request in requests {
            let workspace = authorize(&service, &node, &attempt).await.unwrap();
            staged.push((request, workspace));
        }
        service
            .store
            .transaction(move |db| {
                let profile = crate::agent_fixture::profile(json!({
                    "id": agent, "access": { "nodes": [] },
                }))?;
                db.save_agent(&profile)?;
                Ok(())
            })
            .await
            .unwrap();

        assert_eq!(
            service.store.run(&run).await.unwrap()["status"],
            RunStatus::Running
        );
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            format!("Bearer {token}").parse().unwrap(),
        );
        for (request, workspace) in staged {
            let mut observation =
                plan_observation::Manager::new(&attempt, request, Phases::new("authorization"));
            let error = describe_plan(
                &service,
                &node,
                &attempt,
                &headers,
                workspace,
                request,
                &mut observation,
            )
            .await
            .unwrap_err();
            assert_eq!(error.status, 403);
        }
    }

    #[tokio::test]
    async fn serialized_seed_allocation_exhaustion_retains_the_capacity_proof() {
        let source = tempfile::tempdir().unwrap();
        std::fs::File::create(source.path().join("first")).unwrap();
        std::fs::File::create(source.path().join("second")).unwrap();
        let mut encoded = Vec::new();
        super::super::files::send(source.path(), &mut encoded)
            .await
            .unwrap();

        for reserved in [false, true] {
            let target = tempfile::tempdir().unwrap();
            let budget = 2 * super::super::files::ENTRY_ALLOCATION;
            let mut remaining = budget;
            let mut reader = BufReader::new(encoded.as_slice());
            let error = super::super::files::receive_admitted(
                &mut reader,
                target.path(),
                budget,
                budget,
                |_| std::future::ready(Ok(0)),
                super::super::files::Durability::StagedTree,
                &mut |bytes| charge_seed_allocation(&mut remaining, bytes, reserved),
            )
            .await
            .unwrap_err();
            assert_eq!(error.status, 507);
            if reserved {
                assert_eq!(error.message, SEED_OUTGREW_RESERVATION);
            } else {
                assert_eq!(
                    error.code.as_deref(),
                    Some(crate::native::ingress::CAPACITY_REFUSAL)
                );
            }
        }
    }

    #[test]
    fn measured_staging_proves_rounded_file_blocks_on_a_shared_pool() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("workspace");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join("payload"), [1; 4097]).unwrap();
        let measured = prepared_seed_bound(root.path(), &project, 0).unwrap();
        assert_eq!(measured.mandatory_staging_bytes(true, 4096), 8192);
        assert_eq!(measured.mandatory_staging_bytes(true, 1024), 4097);
        assert_eq!(measured.mandatory_staging_bytes(false, 4096), 4097);

        let archived = prepared_seed_bound(root.path(), &project, 1).unwrap();
        assert_eq!(archived.mandatory_staging_bytes(true, 4096), 0);
    }

    #[test]
    fn archive_only_seed_checks_the_partial_stream_entry_limit() {
        let full = WorkSeed {
            payload_bytes: 32,
            inodes: super::super::files::MAX_ENTRIES + 2,
        };
        let partial = WorkSeed {
            payload_bytes: 16,
            inodes: 12,
        };
        let archives = measured_preparation_bound(full, full, partial, partial, 3, false).unwrap();
        assert!(archives.requires_archives);
        assert!(!archives.can_justify_expiration());
        assert!(measured_preparation_bound(full, full, partial, partial, 0, false).is_err());
        assert!(measured_preparation_bound(full, full, full, full, 3, false).is_err());
        assert_eq!(unavailable_required_archives(&Value::Null).status, 413);
        let refused = unavailable_required_archives(&json!({"archiveOnly": true}));
        assert_eq!(refused.status, 507);
        assert_eq!(
            refused.code.as_deref(),
            Some(crate::native::ingress::CAPACITY_REFUSAL)
        );
    }

    #[tokio::test]
    async fn both_initial_transfers_skip_abandoned_workspace_generations() {
        let root = tempfile::tempdir().unwrap();
        let stale = root.path().join("workspace");
        std::fs::create_dir(&stale).unwrap();
        std::fs::File::create(stale.join("abandoned"))
            .unwrap()
            .set_len(SEED_BUDGET_BYTES + 1)
            .unwrap();
        let active = root
            .path()
            .join(format!("workspace-{}", crate::config::id()));
        std::fs::create_dir(&active).unwrap();
        std::fs::write(active.join("project"), b"current source").unwrap();
        let bound = prepared_seed_bound(root.path(), &active, 0).unwrap();
        assert!(bound.can_justify_expiration());

        for backend in ["native", "firecracker"] {
            let plan = json!({
                "id": crate::config::id(),
                "backend": backend,
                "projectRoot": active,
            });
            let selection = json!({
                "kind": "initial",
                "workspace": true,
                (skill_cache::NEGOTIATE): [],
            });
            let reply = seed_source(&Value::Null, &plan, root.path(), &selection, false)
                .await
                .unwrap();
            let contents = axum::body::to_bytes(reply.into_body(), 64 * 1024)
                .await
                .unwrap();
            let target = tempfile::tempdir().unwrap();
            let mut reader = contents.as_ref();
            super::super::files::receive(&mut reader, target.path(), 64 * 1024)
                .await
                .unwrap();
            assert_eq!(
                std::fs::read(
                    target
                        .path()
                        .join(active.file_name().unwrap())
                        .join("project")
                )
                .unwrap(),
                b"current source"
            );
            assert!(!target.path().join("workspace").exists());
        }
        assert!(stale.join("abandoned").exists());
    }

    #[tokio::test]
    async fn a_seed_that_needs_a_skill_cache_hit_cannot_justify_expiration() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("workspace");
        let skills = root.path().join("home/.agents/skills");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir_all(&skills).unwrap();
        let mib = crate::native::disk::MIB;
        std::fs::File::create(project.join("source"))
            .unwrap()
            .set_len(SEED_BUDGET_BYTES - mib)
            .unwrap();
        std::fs::File::create(skills.join("asset"))
            .unwrap()
            .set_len(2 * mib)
            .unwrap();
        let bound = prepared_seed_bound(root.path(), &project, 0).unwrap();
        assert!(!bound.can_justify_expiration());

        let plan =
            json!({ "id": crate::config::id(), "backend": "native", "projectRoot": project });
        let selection = |offer: Value, workspace| json!({ "kind": "initial", (skill_cache::NEGOTIATE): offer, "workspace": workspace });
        let cold = seed_source(
            &Value::Null,
            &plan,
            root.path(),
            &selection(json!([]), true),
            false,
        )
        .await
        .unwrap_err();
        assert_eq!(cold.status, 413);

        let key = skill_cache::key(&root.path().join("home")).unwrap();
        let warm = seed_source(
            &Value::Null,
            &plan,
            root.path(),
            &selection(json!([key]), true),
            false,
        )
        .await
        .unwrap();
        assert!(warm.headers().contains_key(skill_cache::HIT));

        let archive_bound = prepared_seed_bound(root.path(), &project, 1).unwrap();
        assert!(archive_bound.requires_archives);
        assert!(archive_bound.direct().is_none());
        assert_eq!(archive_bound.required_staging_bytes, 2 * mib);
        for (offer, hit) in [(json!([]), false), (json!([key]), true)] {
            let archived = seed_source(
                &Value::Null,
                &plan,
                root.path(),
                &selection(offer, false),
                true,
            )
            .await
            .unwrap();
            assert_eq!(archived.headers().contains_key(skill_cache::HIT), hit);
        }
    }

    #[test]
    fn archived_projects_and_partial_seed_have_separate_transfer_limits() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("workspace");
        let inbox = root.path().join("chat-input");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&inbox).unwrap();
        let gib = 1024 * crate::native::disk::MIB;
        for index in 0..31 {
            std::fs::File::create(project.join(format!("source-{index}")))
                .unwrap()
                .set_len(gib)
                .unwrap();
        }
        let attachment = std::fs::File::create(inbox.join("attachment")).unwrap();
        attachment.set_len(2 * gib).unwrap();

        assert!(prepared_seed_bound(root.path(), &project, 0).is_err());
        let bound = prepared_seed_bound(root.path(), &project, 1).unwrap();
        assert!(bound.requires_archives);
        assert_eq!(bound.required_staging_bytes, 2 * gib);
        assert_eq!(bound.workload(false).payload_bytes, 31 * gib);
        assert!(bound.staging_bytes < 5 * gib);
        attachment.set_len(33 * gib).unwrap();
        assert!(prepared_seed_bound(root.path(), &project, 1).is_err());
    }

    #[test]
    fn measured_staging_includes_attachments_but_uses_only_work_quota_for_project_and_home() {
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("workspace");
        let home = root.path().join("home");
        let inbox = root.path().join("chat-input");
        for directory in [&project, &home, &inbox] {
            std::fs::create_dir(directory).unwrap();
        }
        std::fs::write(project.join("source"), [0; 128]).unwrap();
        std::fs::write(home.join("config"), [0; 64]).unwrap();
        std::fs::create_dir_all(home.join(".agents/skills/example")).unwrap();
        std::fs::write(
            home.join(".agents/skills/example/SKILL.md"),
            b"frozen skill",
        )
        .unwrap();
        std::fs::create_dir(home.join(".claude")).unwrap();
        std::fs::write(home.join(".claude/.credentials.json"), b"transient").unwrap();
        std::fs::File::create(inbox.join("attachment"))
            .unwrap()
            .set_len(32 * 1024 * 1024)
            .unwrap();
        let bound = prepared_seed_bound(root.path(), &project, 0).unwrap();
        assert!(bound.staging_bytes > 32 * 1024 * 1024);
        let payload_without_project =
            32 * 1024 * 1024 + 64 + b"frozen skill".len() as u64 + b"transient".len() as u64;
        assert_eq!(bound.required_staging_bytes, payload_without_project + 128);
        let archive_bound = prepared_seed_bound(root.path(), &project, 1).unwrap();
        assert_eq!(
            archive_bound.required_staging_bytes,
            payload_without_project
        );
        assert_eq!(bound.workload(false).payload_bytes, 128);
        assert_eq!(bound.workload(true).payload_bytes, 0);
        // Five mount targets, plus the generated scaffold budget.
        assert_eq!(bound.workload(true).inodes, 5 + 8);
        assert_eq!(
            bound.workload(false).inodes,
            bound.workload(true).inodes + 2
        );
    }

    #[test]
    fn missing_seed_entries_log_the_operation_and_path_only_on_the_server() {
        let run = tempfile::tempdir().unwrap();
        let root = run.path();
        let entry = root.join("required-input");
        std::fs::write(&entry, b"private content").unwrap();
        let log = tempfile::NamedTempFile::new().unwrap();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(std::sync::Arc::new(log.reopen().unwrap()))
            .finish();

        let error = tracing::subscriber::with_default(subscriber, || {
            super::super::files::staging_inventory(root, |_| {
                std::fs::remove_file(&entry).unwrap();
                true
            })
            .unwrap_err()
        });
        assert!(error.is_internal());
        assert_eq!(
            error.message,
            "An internal error occurred. Check the server logs."
        );
        let diagnostic = std::fs::read_to_string(log.path()).unwrap();
        assert!(diagnostic.contains("inspect seed entry"));
        assert!(diagnostic.contains(entry.to_str().unwrap()));
        assert!(!diagnostic.contains("private content"));
    }

    #[tokio::test]
    async fn publishing_steering_during_placement_does_not_break_seed_inventory() {
        let run = tempfile::tempdir().unwrap();
        let root = run.path();
        let inbox = root.join("chat-input");
        std::fs::create_dir(&inbox).unwrap();
        let target = inbox.join("messages.json");
        let staged = crate::chat_inbox::stage(root, b"[]".to_vec())
            .await
            .unwrap();
        let name = staged.path().file_name().unwrap().to_owned();
        let pending = std::cell::RefCell::new(Some(staged));

        // Publish after read_dir enqueued the name but before the walk can stat it.
        let result = super::super::files::staging_inventory(root, |path| {
            if path == Path::new(&name) {
                pending
                    .borrow_mut()
                    .take()
                    .unwrap()
                    .persist(&target)
                    .unwrap();
            }
            initial_seed_path(path, Some(Path::new("workspace")), false)
        });

        assert_eq!(std::fs::read(target).unwrap(), b"[]");
        result.unwrap();
    }

    #[tokio::test]
    async fn initial_seed_counts_and_sends_only_published_chat_inputs() {
        let run = tempfile::tempdir().unwrap();
        let root = run.path();
        let project = root.join("workspace");
        let inbox = root.join("chat-input");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&inbox).unwrap();
        let messages = inbox.join("messages.json");
        crate::chat_inbox::publish(root, &messages, b"[]".to_vec())
            .await
            .unwrap();

        let staged = crate::chat_inbox::stage(root, b"uncommitted".to_vec())
            .await
            .unwrap();
        let name = staged.path().file_name().unwrap();
        // The reserved name applies only at the run root.
        std::fs::write(project.join(name), b"project data").unwrap();
        let bound = prepared_seed_bound(root, &project, 0).unwrap();
        let offer = native_seed_offer(root, None);
        let response = seed_source(
            &json!({}),
            &json!({ "id": crate::config::id(), "projectRoot": project }),
            root,
            &json!({ "kind": "initial" }),
            false,
        )
        .await
        .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), 1_000_000)
            .await
            .unwrap();
        let target = tempfile::tempdir().unwrap();
        let mut reader = tokio::io::BufReader::new(bytes.as_ref());
        super::super::files::receive(&mut reader, target.path(), 1_000_000)
            .await
            .unwrap();
        assert!(!target.path().join(name).exists());
        assert_eq!(
            std::fs::read(target.path().join("workspace").join(name)).unwrap(),
            b"project data"
        );
        assert_eq!(
            std::fs::read(target.path().join("chat-input/messages.json")).unwrap(),
            b"[]"
        );

        drop(staged);
        let published = prepared_seed_bound(root, &project, 0).unwrap();
        assert_eq!(bound.staging_bytes, published.staging_bytes);
        assert_eq!(bound.staging_inodes, published.staging_inodes);
        assert_eq!(offer, native_seed_offer(root, None));
    }

    #[tokio::test]
    async fn initial_seed_never_marks_a_remote_stage_as_manager_owned() {
        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        tokio::fs::write(
            source
                .path()
                .join(crate::conversation_deletion::retired::MANAGER_NAMESPACE),
            b"manager-only",
        )
        .await
        .unwrap();
        tokio::fs::write(source.path().join("input.txt"), b"required input")
            .await
            .unwrap();
        let response = seed_source(
            &json!({}),
            &json!({ "id":crate::config::id() }),
            source.path(),
            &json!({ "kind":"initial" }),
            false,
        )
        .await
        .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), 1_000_000)
            .await
            .unwrap();
        let mut reader = tokio::io::BufReader::new(bytes.as_ref());
        super::super::files::receive(&mut reader, target.path(), 1_000_000)
            .await
            .unwrap();
        assert_eq!(
            tokio::fs::read(target.path().join("input.txt"))
                .await
                .unwrap(),
            b"required input"
        );
        assert!(
            !target
                .path()
                .join(crate::conversation_deletion::retired::MANAGER_NAMESPACE)
                .exists()
        );
    }
}

/// Runtime refresh never removes the parent inode or the live broker sockets.
/// Only regular generated files from the manager replace their matching paths.
async fn install_runtime_files(source: &Path, target: &Path) -> Result<()> {
    #[cfg(unix)]
    use crate::platform::os::unix::fs::MetadataExt;
    let mut pending = vec![(source.to_owned(), target.to_owned())];
    while let Some((source, target)) = pending.pop() {
        let metadata = tokio::fs::symlink_metadata(&source).await?;
        if metadata.is_dir() {
            if let Ok(metadata) = tokio::fs::symlink_metadata(&target).await {
                if !metadata.is_dir() || metadata.file_type().is_symlink() {
                    return Err(Error::forbidden("Runtime directory was redirected."));
                }
            } else {
                crate::skills::private_dir(&target).await?;
            }
            let mut entries = tokio::fs::read_dir(&source).await?;
            while let Some(entry) = entries.next_entry().await? {
                pending.push((entry.path(), target.join(entry.file_name())));
            }
        } else if metadata.is_file() {
            if let Ok(metadata) = tokio::fs::symlink_metadata(&target).await
                && (!metadata.is_file() || metadata.file_type().is_symlink())
            {
                return Err(Error::forbidden("Runtime file was redirected."));
            }
            // A Windows file inherits the access of its directory.
            #[cfg(unix)]
            let owner = tokio::fs::metadata(&target)
                .await
                .ok()
                .or(tokio::fs::metadata(
                    target
                        .parent()
                        .ok_or_else(|| Error::bad("Missing runtime parent."))?,
                )
                .await
                .ok());
            crate::skills::atomic_write(&target, &tokio::fs::read(&source).await?).await?;
            #[cfg(unix)]
            if let Some(owner) = owner {
                crate::platform::os::unix::fs::lchown(
                    &target,
                    Some(owner.uid()),
                    Some(owner.gid()),
                )?;
            }
        } else {
            return Err(Error::forbidden(
                "Runtime refresh contains an unsupported entry.",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod provider_home_tests {
    use super::provider_home;
    use serde_json::json;

    #[test]
    fn each_coding_agent_relays_credentials_from_its_own_state_directory() {
        for (provider, home) in [
            ("codex", ".codex"),
            ("claude", ".claude"),
            ("opencode", ".opencode"),
            ("antigravity", ".antigravity"),
        ] {
            assert_eq!(
                provider_home(&json!({ "chat": { "provider": provider } })),
                home
            );
        }
        assert_eq!(provider_home(&json!({})), ".codex");
    }
}
