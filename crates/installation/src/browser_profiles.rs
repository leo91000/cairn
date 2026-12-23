//! Encrypted per-agent persistent browser profiles for Cairn's managed Patchright
//! MCP server (`cairn_browser`, ADR-0101).
//!
//! Only the encrypted archive lives on the installation host (`<data>/browser-profiles/`),
//! bound to the agent ID via AES-256-GCM AAD. Only non-sensitive metadata lives in SQLite.
//! Active run access is serialized by an exclusive lease per agent and rechecked against
//! live grants, plan-turn boundaries, and delegation coverage.

use crate::{
    auth::safe_equal,
    config::{id, now},
    error::{Error, Result, required},
    http::{App, Input},
    mcps::grant_key,
    run_status::RunStatus,
    service::{Service, covers, policy},
    skills::private_dir,
    store::Db,
    validation::{text, uuid},
};
use axum::{
    Json,
    extract::{Request, State},
    response::{IntoResponse, Response},
};
use base64::{Engine, engine::general_purpose::STANDARD};
use cairn_contracts::{AgentBrowserProfile, AgentId, DeleteAgentBrowserProfileOutput};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

pub(crate) const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS agent_browser_profiles(
 agent_id TEXT PRIMARY KEY NOT NULL REFERENCES agents(id) ON DELETE CASCADE,
 revision TEXT NOT NULL CHECK(length(revision)>0),
 size_bytes INTEGER NOT NULL CHECK(size_bytes BETWEEN 0 AND 9007199254740991),
 updated_at INTEGER NOT NULL CHECK(updated_at BETWEEN 0 AND 9007199254740991),
 last_used_at INTEGER CHECK(last_used_at BETWEEN 0 AND 9007199254740991)
) WITHOUT ROWID;
";

pub const MAX_PROFILE_BYTES: usize = 64 * 1024 * 1024;
const TRANSFER_CHUNK_BYTES: usize = 256 * 1024;
const LEASE_TTL_MS: i64 = 2 * 60 * 60 * 1000;
pub(crate) const BROWSER_DIR_ENV: &str = "CAIRN_BROWSER_DIR";
pub(crate) const DEFAULT_BROWSER_DIR: &str = "/opt/cairn-browser";

/// Tool names exposed by `deploy/browser/mcp-server.mjs`.
pub const BROWSER_TOOLS: &[&str] = &[
    "browser_navigate",
    "browser_snapshot",
    "browser_click",
    "browser_fill",
    "browser_select",
    "browser_press",
    "browser_wait",
    "browser_history",
    "browser_tabs",
    "browser_network",
    "browser_page_errors",
    "browser_screenshot",
    "browser_evaluate",
    "browser_upload",
    "browser_downloads",
    "browser_save_session",
    "browser_close",
];

/// System instructions injected when `access.browser` is granted outside a plan turn.
pub const INSTRUCTIONS: &str = "Browser (Patchright Chromium): cairn_browser is your default browser tool. \
    Always use cairn_browser in priority when you need to inspect a website, web app, or portal; do not install \
    Chrome, Playwright, or Puppeteer manually. Your agent's persistent browser profile is automatically loaded \
    and encrypted by Cairn between conversations—call browser_close or browser_save_session after signing in or \
    updating a session so it is persisted cleanly. Never expose, copy, dump, or publish cookies, browser storage, \
    tokens, or profile files in messages, logs, or public artifacts. browser_fill types any text into any field, \
    passwords and one-time codes included. When a credential is in 1Password or a local file, fill it with \
    browser_fill secret (a 1Password op:// reference, such as op://vault/item/one-time password?attribute=otp for \
    the current TOTP code, or a file path with an optional .env key) instead of reading the value yourself to pass \
    as value; Cairn types it without showing it to you. Never repeat credentials in prompts or output. A two-factor \
    code prompt is not a CAPTCHA. If a site presents a CAPTCHA or human-verification challenge, including inside an \
    iframe, attempt to solve it autonomously with the normal browser tools: browser_snapshot includes light-DOM \
    interactive elements from visible child frames (open shadow roots are not traversed), browser_screenshot saves \
    a PNG you can inspect for visual challenges. browser_click and browser_fill reach child-frame elements through \
    their snapshot refs, while browser_press and browser_wait work on the page and its visible frames. Wait or retry \
    when the challenge is still loading. Only ask the user via cairn_workspace.ask_questions and report blocked with \
    cairn_workspace.report_outcome if the challenge remains genuinely blocked after you try, or if a passkey prompt \
    appears. Patchright intentionally disables console log capture; verify page \
    behavior via browser_snapshot (DOM), browser_evaluate (JavaScript in the page), browser_network (redacted \
    requests), and browser_page_errors. browser_evaluate can read page cookies and Web Storage: use it only for the \
    task and never return cookie, storage, or token values in your output. Files your actions download (invoices, \
    exports, PDFs) are saved to a private local directory and reported with their path; read them from there, and \
    attach local files to forms with browser_upload. Downloaded files are not published automatically.";

#[derive(Default)]
pub struct BrowserProfiles {
    state: Mutex<LeaseState>,
}

#[derive(Default)]
struct LeaseState {
    /// Active exclusive lease keyed by `agent_id`.
    leases: HashMap<String, ProfileLease>,
    /// Agent IDs currently executing a profile deletion.
    deleting: HashSet<String>,
    /// Agent IDs currently executing an encrypted profile commit.
    committing: HashSet<String>,
}

struct DeleteGuard {
    profiles: Arc<BrowserProfiles>,
    agent_id: String,
}

impl Drop for DeleteGuard {
    fn drop(&mut self) {
        if let Ok(mut state) = self.profiles.state.lock() {
            state.deleting.remove(&self.agent_id);
        }
    }
}

struct CommitGuard {
    profiles: Arc<BrowserProfiles>,
    agent_id: String,
}

impl Drop for CommitGuard {
    fn drop(&mut self) {
        if let Ok(mut state) = self.profiles.state.lock() {
            state.committing.remove(&self.agent_id);
        }
    }
}

/// Releases a lease reserved by `pull_start` unless the pull completed. Dropping the
/// request future (client timeout, disconnect) must not strand the exclusive lease.
struct LeaseReservation {
    profiles: Arc<BrowserProfiles>,
    agent_id: String,
    lease_id: String,
    armed: bool,
}

impl Drop for LeaseReservation {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Ok(mut state) = self.profiles.state.lock()
            && !state.committing.contains(&self.agent_id)
            && state
                .leases
                .get(&self.agent_id)
                .is_some_and(|lease| safe_equal(&lease.lease_id, &self.lease_id))
        {
            state.leases.remove(&self.agent_id);
        }
    }
}

struct TempFileGuard {
    path: Option<PathBuf>,
}

impl TempFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

struct ProfileLease {
    lease_id: String,
    chat_id: String,
    /// Per-process key sent by the browser MCP so a retried `pull_start` whose first
    /// response was lost replaces its own lease instead of conflicting with it.
    acquisition_key: Option<String>,
    expires_at: i64,
    download: Option<Vec<u8>>,
    upload: Option<StagedUpload>,
}

struct StagedUpload {
    upload_id: String,
    expected_bytes: usize,
    expected_sha256: String,
    bytes: Vec<u8>,
}

struct ProfileRow {
    revision: String,
    size_bytes: i64,
    updated_at: i64,
    last_used_at: Option<i64>,
}

fn aad(agent_id: &str) -> String {
    format!("browser-profile:{agent_id}")
}

fn profile_directory(data_dir: &Path) -> PathBuf {
    data_dir.join("browser-profiles")
}

fn profile_path(data_dir: &Path, agent_id: &str) -> Result<PathBuf> {
    uuid(agent_id)?;
    Ok(profile_directory(data_dir).join(format!("{agent_id}.enc")))
}

fn revision_profile_path(data_dir: &Path, agent_id: &str, revision: &str) -> Result<PathBuf> {
    uuid(agent_id)?;
    uuid(revision)?;
    Ok(profile_directory(data_dir).join(format!("{agent_id}.{revision}.enc")))
}

fn is_agent_profile_filename(name: &str, agent_id: &str) -> bool {
    let legacy = format!("{agent_id}.enc");
    let prefix = format!("{agent_id}.");
    name == legacy
        || (name.starts_with(&prefix) && (name.ends_with(".enc") || name.ends_with(".deleting")))
}

fn remove_agent_profile_files_sync(
    data_dir: &Path,
    agent_id: &str,
    keep_revision: Option<&str>,
) -> std::io::Result<bool> {
    if uuid(agent_id).is_err() {
        return Ok(false);
    }
    let dir = profile_directory(data_dir);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let keep = keep_revision.map(|rev| format!("{agent_id}.{rev}.enc"));
    let mut removed = false;
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if keep.as_deref() == Some(name_str) {
            continue;
        }
        if is_agent_profile_filename(name_str, agent_id) {
            match std::fs::remove_file(entry.path()) {
                Ok(()) => removed = true,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(removed)
}

fn stage_delete_profile_files_sync(
    data_dir: &Path,
    agent_id: &str,
) -> std::io::Result<Vec<(PathBuf, PathBuf)>> {
    if uuid(agent_id).is_err() {
        return Ok(Vec::new());
    }
    let dir = profile_directory(data_dir);
    let entries = match std::fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut staged = Vec::new();
    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                restore_staged_profile_files_sync(&staged);
                return Err(error);
            }
        };
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !is_agent_profile_filename(name_str, agent_id) {
            continue;
        }
        let original = entry.path();
        if name_str.ends_with(".deleting") {
            staged.push((original.clone(), original));
            continue;
        }
        let deleting = dir.join(format!("{name_str}.deleting"));
        if let Err(error) = std::fs::rename(&original, &deleting) {
            if error.kind() != std::io::ErrorKind::NotFound {
                restore_staged_profile_files_sync(&staged);
                return Err(error);
            }
            continue;
        }
        staged.push((original, deleting));
    }
    Ok(staged)
}

fn restore_staged_profile_files_sync(staged: &[(PathBuf, PathBuf)]) {
    for (original, deleting) in staged {
        if original != deleting {
            let _ = std::fs::rename(deleting, original);
        }
    }
}

fn finalize_delete_profile_files_sync(staged: &[(PathBuf, PathBuf)]) -> std::io::Result<bool> {
    let mut removed = false;
    for (_, deleting) in staged {
        match std::fs::remove_file(deleting) {
            Ok(()) => removed = true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(removed)
}

/// Removes encrypted profile files left behind by agents that no longer exist (an
/// unlink that failed after the deletion committed, or a crash in between).
pub async fn sweep_orphaned_profiles(s: Arc<Service>) {
    let dir = profile_directory(&s.config.data_dir);
    let names = match std::fs::read_dir(&dir) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
            .collect::<Vec<_>>(),
        Err(_) => return,
    };
    let mut agents = names
        .iter()
        .filter_map(|name| name.get(..36).filter(|id| uuid(id).is_ok()))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    agents.sort();
    agents.dedup();
    for agent_id in agents {
        let id = agent_id.clone();
        let current = s
            .store
            .read(move |db| {
                db.agent(&id)?
                    .map(|_| db.browser_profile_row(&id))
                    .transpose()
            })
            .await;
        // An existing agent keeps the staged files of its recorded revision, which
        // `pull_start` recovers; any other staged file belongs to a committed deletion.
        let keep = match current {
            Ok(None) => None,
            Ok(Some(row)) => Some(row.map(|row| row.revision)),
            Err(_) => continue,
        };
        let data_dir = s.config.data_dir.clone();
        let removed = tokio::task::spawn_blocking(move || match keep {
            None => remove_agent_profile_files_sync(&data_dir, &agent_id, None),
            Some(revision) => {
                remove_stale_staged_files_sync(&data_dir, &agent_id, revision.as_deref())
            }
        })
        .await;
        if let Ok(Err(error)) = removed {
            tracing::warn!(%error, "could not remove an orphaned encrypted browser profile");
        }
    }
}

fn remove_stale_staged_files_sync(
    data_dir: &Path,
    agent_id: &str,
    revision: Option<&str>,
) -> std::io::Result<bool> {
    let dir = profile_directory(data_dir);
    let recoverable = revision.map(|revision| {
        [
            format!("{agent_id}.{revision}.enc.deleting"),
            format!("{agent_id}.enc.deleting"),
        ]
    });
    let mut removed = false;
    for entry in std::fs::read_dir(&dir)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if !name.ends_with(".deleting")
            || !is_agent_profile_filename(&name, agent_id)
            || recoverable
                .as_ref()
                .is_some_and(|names| names.contains(&name))
        {
            continue;
        }
        match std::fs::remove_file(entry.path()) {
            Ok(()) => removed = true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(removed)
}

fn prune_expired(leases: &mut HashMap<String, ProfileLease>, timestamp: i64) {
    leases.retain(|_, lease| lease.expires_at > timestamp);
}

fn lease_run_if_live(
    db: &Db<'_>,
    agent_id: &str,
    chat_id: &str,
    timestamp: i64,
) -> Result<Option<Value>> {
    let Some(run) = db.run(chat_id)? else {
        return Ok(None);
    };
    if RunStatus::parse(text(&run, "status")) != Some(RunStatus::Running)
        || !run["cancelRequestedAt"].is_null()
        || crate::chats::planning(&run)
    {
        return Ok(None);
    }
    let has_grant: bool = db.0.query_row(
        "SELECT EXISTS(SELECT 1 FROM mcp_chat_grants WHERE chat_id=?1 AND (expires_at IS NULL OR expires_at>?2))",
        params![chat_id, timestamp],
        |row| row.get(0),
    )?;
    if !has_grant {
        return Ok(None);
    }
    let agent = &run["snapshot"]["agent"];
    if text(agent, "id") != agent_id || policy(agent)["browser"] != true {
        return Ok(None);
    }
    let Some(current) = db.agent_snapshot(agent_id)? else {
        return Ok(None);
    };
    if policy(&current)["browser"] != true || !covers(&current, agent) {
        return Ok(None);
    }
    if crate::delegation::authorize_run(db, &run).is_err() {
        return Ok(None);
    }
    Ok(Some(run))
}

impl BrowserProfiles {
    pub fn release_for_run(&self, chat_id: &str) {
        let mut state = self.state.lock().unwrap();
        state.leases.retain(|_, lease| lease.chat_id != chat_id);
    }

    pub fn is_in_use(&self, agent_id: &str) -> bool {
        let mut state = self.state.lock().unwrap();
        prune_expired(&mut state.leases, now());
        state.leases.contains_key(agent_id) || state.committing.contains(agent_id)
    }

    /// Drops an agent's active lease immediately if its owning run has stopped, been
    /// deleted, had its MCP run grants revoked, or lost live browser/delegation authority.
    async fn prune_stale_lease(&self, s: &Service, agent_id: &str) -> Result<()> {
        let holder = {
            let mut state = self.state.lock().unwrap();
            prune_expired(&mut state.leases, now());
            if state.committing.contains(agent_id) {
                return Ok(());
            }
            state
                .leases
                .get(agent_id)
                .map(|lease| (lease.lease_id.clone(), lease.chat_id.clone()))
        };
        let Some((lease_id, chat_id)) = holder else {
            return Ok(());
        };
        let timestamp = now();
        let agent_for_db = agent_id.to_owned();
        let live_run = s
            .store
            .read(move |db| lease_run_if_live(db, &agent_for_db, &chat_id, timestamp))
            .await?;
        let live = match live_run {
            Some(run) => {
                let authority =
                    crate::capabilities::plugin_packages::Authority::for_execution(&run);
                crate::delegation::authorize_async_with(s, &run, authority)
                    .await
                    .is_ok()
            }
            None => false,
        };
        if !live {
            let mut state = self.state.lock().unwrap();
            if !state.committing.contains(agent_id)
                && state
                    .leases
                    .get(agent_id)
                    .is_some_and(|lease| safe_equal(&lease.lease_id, &lease_id))
            {
                state.leases.remove(agent_id);
            }
        }
        Ok(())
    }

    pub(crate) async fn status(
        &self,
        s: &Service,
        agent_id: AgentId,
        authorize: crate::authorization::Authorization,
    ) -> Result<AgentBrowserProfile> {
        authorize.recheck().await?;
        let id_str = agent_id.to_string();
        self.prune_stale_lease(s, &id_str).await?;
        let in_use = self.is_in_use(&id_str);
        s.store
            .read(move |db| {
                authorize.authorize(db)?;
                let agent = required(db.agent(&id_str)?, "Agent not found")?;
                let row = db.browser_profile_row(&id_str)?;
                Ok(AgentBrowserProfile {
                    agent_id,
                    enabled: agent.settings.access.browser,
                    has_profile: row.is_some(),
                    in_use,
                    size_bytes: row.as_ref().map_or(0, |r| r.size_bytes),
                    revision: row.as_ref().map(|r| r.revision.clone()),
                    updated_at: row.as_ref().map(|r| r.updated_at),
                    last_used_at: row.and_then(|r| r.last_used_at),
                })
            })
            .await
    }

    pub(crate) async fn delete(
        &self,
        s: &Service,
        agent_id: AgentId,
        authorize: crate::authorization::Authorization,
    ) -> Result<DeleteAgentBrowserProfileOutput> {
        authorize.recheck().await?;
        let id_str = agent_id.to_string();

        // Authorize the caller and confirm agent existence before checking active lease state,
        // so unauthorized requests never observe 409 conflict telemetry.
        let id_for_check = id_str.clone();
        let auth_check = authorize.clone();
        s.store
            .read(move |db| {
                auth_check.authorize(db)?;
                required(db.agent(&id_for_check)?, "Agent not found")?;
                Ok(())
            })
            .await?;

        self.prune_stale_lease(s, &id_str).await?;

        let delete_guard = {
            let mut state = self.state.lock().unwrap();
            prune_expired(&mut state.leases, now());
            if state.leases.contains_key(&id_str)
                || state.committing.contains(&id_str)
                || state.deleting.contains(&id_str)
            {
                return Err(Error::conflict(
                    "This agent's browser profile is currently in use by an active conversation. Stop or finish it before deleting the profile.",
                ));
            }
            state.deleting.insert(id_str.clone());
            DeleteGuard {
                profiles: Arc::clone(&s.browser_profiles),
                agent_id: id_str.clone(),
            }
        };

        // Run staging, SQLite deletion, restoration on failure, and final unlink in a
        // detached task so HTTP request cancellation cannot leave `.deleting` orphaned
        // while SQLite still points at the committed revision.
        let service = s.clone();
        let id_owned = id_str.clone();
        tokio::spawn(async move {
            let _delete_guard = delete_guard;
            let data_dir = service.config.data_dir.clone();
            let id_for_stage = id_owned.clone();
            let staged = tokio::task::spawn_blocking(move || {
                stage_delete_profile_files_sync(&data_dir, &id_for_stage)
            })
            .await
            .map_err(Error::internal)?
            .map_err(|error| {
                Error::internal(format!(
                    "Failed to remove encrypted browser profile files from disk: {error}"
                ))
            })?;

            let id_for_tx = id_owned.clone();
            let had_files = !staged.is_empty();
            let tx_result = service
                .store
                .transaction(move |db| {
                    authorize.authorize(db)?;
                    required(db.agent(&id_for_tx)?, "Agent not found")?;
                    let removed = db.delete_browser_profile_row(&id_for_tx)?;
                    db.audit(
                        "agent.browser_profile_deleted",
                        &json!({ "id": id_for_tx, "hadProfile": removed || had_files }),
                    )?;
                    Ok(removed)
                })
                .await;

            let had_row = match tx_result {
                Ok(had_row) => had_row,
                Err(error) => {
                    let staged_restore = staged;
                    let _ = tokio::task::spawn_blocking(move || {
                        restore_staged_profile_files_sync(&staged_restore);
                    })
                    .await;
                    return Err(error);
                }
            };

            let removed_files =
                tokio::task::spawn_blocking(move || finalize_delete_profile_files_sync(&staged))
                    .await
                    .map_err(Error::internal)?
                    .map_err(|error| {
                        Error::internal(format!(
                            "Failed to finalize encrypted browser profile deletion on disk; retry after fixing storage permissions: {error}"
                        ))
                    })?;

            Ok(DeleteAgentBrowserProfileOutput {
                agent_id,
                deleted: had_row || removed_files,
            })
        })
        .await
        .map_err(Error::internal)?
    }

    /// Runs `remove`, which may delete the agent, with the agent's encrypted profile
    /// files staged aside (`.deleting`). They are unlinked once `remove` reports the
    /// agent deleted, and restored when it fails or keeps the agent. Staging failure
    /// aborts the removal, so an agent is never deleted while its profile silently
    /// remains. Runs detached: a cancelled request cannot strand staged files.
    pub(crate) async fn remove_with_agent<T, Fut>(
        s: &Service,
        agent_id: String,
        remove: impl FnOnce(Service) -> Fut + Send + 'static,
    ) -> Result<T>
    where
        Fut: std::future::Future<Output = Result<(T, bool)>> + Send + 'static,
        T: Send + 'static,
    {
        // An open browser would lose its unsaved session if its profile were set aside.
        s.browser_profiles.prune_stale_lease(s, &agent_id).await?;
        let guard = {
            let mut state = s.browser_profiles.state.lock().unwrap();
            prune_expired(&mut state.leases, now());
            if state.leases.contains_key(&agent_id) {
                return Err(Error::conflict(
                    "This agent's browser profile is in use by an active conversation. Stop or finish it first.",
                ));
            }
            if state.committing.contains(&agent_id) || state.deleting.contains(&agent_id) {
                return Err(Error::conflict(
                    "This agent's browser profile is being saved or deleted. Retry in a moment.",
                ));
            }
            state.deleting.insert(agent_id.clone());
            DeleteGuard {
                profiles: Arc::clone(&s.browser_profiles),
                agent_id: agent_id.clone(),
            }
        };
        let service = s.clone();
        tokio::spawn(async move {
            let _guard = guard;
            let data_dir = service.config.data_dir.clone();
            let id = agent_id.clone();
            let staged = tokio::task::spawn_blocking(move || {
                stage_delete_profile_files_sync(&data_dir, &id)
            })
            .await
            .map_err(Error::internal)?
            .map_err(|error| {
                Error::internal(format!(
                    "Failed to stage the agent's encrypted browser profile for deletion; fix storage permissions and retry: {error}"
                ))
            })?;
            let outcome = remove(service).await;
            let deleted = matches!(outcome, Ok((_, true)));
            let settled = tokio::task::spawn_blocking(move || {
                if deleted {
                    finalize_delete_profile_files_sync(&staged).map(|_| ())
                } else {
                    restore_staged_profile_files_sync(&staged);
                    Ok(())
                }
            })
            .await;
            match settled {
                Ok(Ok(())) => {}
                Ok(Err(error)) => tracing::warn!(
                    %error,
                    "could not unlink a deleted agent's encrypted browser profile; it is removed at the next start"
                ),
                Err(error) => tracing::warn!(
                    %error,
                    "could not settle a deleted agent's encrypted browser profile files"
                ),
            }
            outcome.map(|(value, _)| value)
        })
        .await
        .map_err(Error::internal)?
    }

    async fn authorize_run(&self, s: &Service, bearer: &str) -> Result<(Value, String)> {
        let token = bearer.to_owned();
        let run = s.store.read(move |db| authorize_run_in(db, &token)).await?;
        let authority = crate::capabilities::plugin_packages::Authority::for_execution(&run);
        let _ = crate::delegation::authorize_async_with(s, &run, authority).await?;
        let agent_id = text(&run["snapshot"]["agent"], "id").to_owned();
        Ok((run, agent_id))
    }

    async fn identify_run_for_release(
        &self,
        s: &Service,
        bearer: &str,
    ) -> Result<(String, String)> {
        let token = bearer.to_owned();
        s.store
            .read(move |db| {
                let denied =
                    || Error::unauthorized("Browser profile access expired or was revoked.");
                let grant = db.mcp_run_grant(&grant_key(&token))?.ok_or_else(denied)?;
                let run = db.run(&grant.run_id)?.ok_or_else(denied)?;
                if grant.message_id.as_deref() != crate::waits::execution_id(&run).as_str() {
                    return Err(denied());
                }
                let agent_id = text(&run["snapshot"]["agent"], "id").to_owned();
                let chat_id = text(&run, "chatId").to_owned();
                Ok((agent_id, chat_id))
            })
            .await
    }

    pub async fn handle_channel(&self, s: &Service, bearer: &str, body: &Value) -> Result<Value> {
        let action = text(body, "action");
        if action == "release" {
            // Permit a run whose browser access was just revoked to surrender its own
            // existing lease cleanly without granting any profile read or write access.
            let (agent_id, chat_id) = self.identify_run_for_release(s, bearer).await?;
            return self.release(&agent_id, &chat_id, body);
        }

        let (run, agent_id) = match self.authorize_run(s, bearer).await {
            Ok(authorized) => authorized,
            Err(error) => {
                if let Ok((revoked_agent, revoked_chat)) =
                    self.identify_run_for_release(s, bearer).await
                {
                    let mut state = self.state.lock().unwrap();
                    if !state.committing.contains(&revoked_agent)
                        && state
                            .leases
                            .get(&revoked_agent)
                            .is_some_and(|lease| lease.chat_id == revoked_chat)
                    {
                        state.leases.remove(&revoked_agent);
                    }
                }
                return Err(error);
            }
        };
        let chat_id = text(&run, "chatId").to_owned();
        match action {
            "pull_start" => self.pull_start(s, &agent_id, &chat_id, body).await,
            "pull_chunk" => self.pull_chunk(&agent_id, &chat_id, body),
            "push_start" => self.push_start(&agent_id, &chat_id, body),
            "push_chunk" => self.push_chunk(&agent_id, &chat_id, body),
            "push_commit" => self.push_commit(s, bearer, &agent_id, &chat_id, body).await,
            "heartbeat" => self.heartbeat(&agent_id, &chat_id, body),
            _ => Err(Error::bad("Unknown browser profile action.")),
        }
    }

    async fn pull_start(
        &self,
        s: &Service,
        agent_id: &str,
        chat_id: &str,
        body: &Value,
    ) -> Result<Value> {
        self.prune_stale_lease(s, agent_id).await?;
        let path = profile_path(&s.config.data_dir, agent_id)?;
        let timestamp = now();
        let lease_id = id();
        let acquisition_key = body["acquisitionKey"]
            .as_str()
            .filter(|key| (16..=128).contains(&key.len()))
            .map(str::to_owned);

        // Reserve the exclusive lease before touching disk so concurrent pulls (even
        // overlapping MCP processes in the same conversation) and deletes cannot race
        // with decryption or silently invalidate an active session's unsaved state.
        {
            let mut state = self.state.lock().unwrap();
            prune_expired(&mut state.leases, timestamp);
            if state.deleting.contains(agent_id) || state.committing.contains(agent_id) {
                return Err(Error::conflict(
                    "This agent's browser profile is currently busy.",
                ));
            }
            if let Some(existing) = state.leases.get(agent_id) {
                // The same MCP process retrying an acquisition whose response it never
                // received takes its own lease back; anyone else still conflicts.
                let same_acquirer = existing.chat_id == chat_id
                    && existing.upload.is_none()
                    && matches!(
                        (&existing.acquisition_key, &acquisition_key),
                        (Some(held), Some(sent)) if safe_equal(held, sent)
                    );
                if !same_acquirer {
                    return Err(Error::conflict(
                        "This agent's browser profile is already in use by an active browser session.",
                    ));
                }
            }
            state.leases.insert(
                agent_id.to_owned(),
                ProfileLease {
                    lease_id: lease_id.clone(),
                    chat_id: chat_id.to_owned(),
                    acquisition_key: acquisition_key.clone(),
                    expires_at: timestamp + LEASE_TTL_MS,
                    download: None,
                    upload: None,
                },
            );
        }
        let mut reservation = LeaseReservation {
            profiles: Arc::clone(&s.browser_profiles),
            agent_id: agent_id.to_owned(),
            lease_id: lease_id.clone(),
            armed: true,
        };

        let load_result: Result<(Option<ProfileRow>, Option<Vec<u8>>)> = async {
            let agent_for_db = agent_id.to_owned();
            let row = s
                .store
                .read(move |db| db.browser_profile_row(&agent_for_db))
                .await?;
            let plain = if let Some(ref existing) = row {
                let rev_path = revision_profile_path(&s.config.data_dir, agent_id, &existing.revision)?;
                let rev_deleting = PathBuf::from(format!("{}.deleting", rev_path.display()));
                let legacy_deleting = PathBuf::from(format!("{}.deleting", path.display()));
                let chosen = if tokio::fs::try_exists(&rev_path).await? {
                    rev_path
                } else if tokio::fs::try_exists(&rev_deleting).await? {
                    // Recover from a crash/restart that occurred between staging `.deleting`
                    // and committing the SQLite row deletion.
                    tokio::fs::rename(&rev_deleting, &rev_path)
                        .await
                        .map_err(Error::io_at(
                            "recover staged browser profile ciphertext",
                            &rev_path,
                        ))?;
                    rev_path
                } else if tokio::fs::try_exists(&path).await? {
                    path.clone()
                } else if tokio::fs::try_exists(&legacy_deleting).await? {
                    tokio::fs::rename(&legacy_deleting, &path)
                        .await
                        .map_err(Error::io_at(
                            "recover legacy staged browser profile ciphertext",
                            &path,
                        ))?;
                    path.clone()
                } else {
                    return Err(Error::internal(
                        "Encrypted browser profile ciphertext is missing for the recorded revision.",
                    ));
                };
                let ciphertext = tokio::fs::read(&chosen)
                    .await
                    .map_err(Error::io_at("read encrypted browser profile", &chosen))?;
                Some(s.vault.decrypt_bytes(&aad(agent_id), &ciphertext)?)
            } else {
                None
            };
            Ok((row, plain))
        }
        .await;

        // On error the reservation guard releases the lease.
        let (row, plain) = load_result?;
        // Access may have been revoked while the profile was read and decrypted: drop
        // the lease of a run that is no longer live before publishing anything.
        self.prune_stale_lease(s, agent_id).await?;

        let total_bytes = plain.as_ref().map_or(0, Vec::len);
        let sha256 = plain
            .as_ref()
            .map(|bytes| hex::encode(Sha256::digest(bytes)));

        let (inline_data, next_offset, cached_download) = match plain {
            None => (None, None, None),
            Some(bytes) if bytes.len() <= TRANSFER_CHUNK_BYTES => {
                (Some(STANDARD.encode(&bytes)), None, None)
            }
            Some(bytes) => {
                let first = STANDARD.encode(&bytes[..TRANSFER_CHUNK_BYTES]);
                (Some(first), Some(TRANSFER_CHUNK_BYTES), Some(bytes))
            }
        };

        {
            let mut state = self.state.lock().unwrap();
            let lease = state
                .leases
                .get_mut(agent_id)
                .filter(|lease| lease.chat_id == chat_id && safe_equal(&lease.lease_id, &lease_id))
                .ok_or_else(|| Error::conflict("Browser profile lease expired or invalid."))?;
            lease.expires_at = now() + LEASE_TTL_MS;
            lease.download = cached_download;
        }

        if row.is_some() {
            let agent_for_touch = agent_id.to_owned();
            let _ = s
                .store
                .transaction(move |db| db.touch_browser_profile_used(&agent_for_touch, timestamp))
                .await;
        }

        reservation.armed = false;
        Ok(json!({
            "leaseId": lease_id,
            "revision": row.as_ref().map(|r| r.revision.as_str()),
            "totalBytes": total_bytes,
            "sha256": sha256,
            "data": inline_data,
            "nextOffset": next_offset,
        }))
    }

    fn pull_chunk(&self, agent_id: &str, chat_id: &str, body: &Value) -> Result<Value> {
        let lease_id = text(body, "leaseId");
        let offset = body["offset"]
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| Error::bad("Invalid browser profile offset."))?;
        let mut state = self.state.lock().unwrap();
        let timestamp = now();
        prune_expired(&mut state.leases, timestamp);
        let lease = state
            .leases
            .get_mut(agent_id)
            .filter(|lease| lease.chat_id == chat_id && safe_equal(&lease.lease_id, lease_id))
            .ok_or_else(|| Error::conflict("Browser profile lease expired or invalid."))?;
        lease.expires_at = timestamp + LEASE_TTL_MS;
        let bytes = lease
            .download
            .as_ref()
            .ok_or_else(|| Error::bad("No browser profile download is in progress."))?;
        if offset >= bytes.len() {
            return Err(Error::bad("Browser profile offset out of bounds."));
        }
        let end = (offset + TRANSFER_CHUNK_BYTES).min(bytes.len());
        let data = STANDARD.encode(&bytes[offset..end]);
        let next_offset = (end < bytes.len()).then_some(end);
        if next_offset.is_none() {
            lease.download = None;
        }
        Ok(json!({
            "data": data,
            "nextOffset": next_offset,
        }))
    }

    fn push_start(&self, agent_id: &str, chat_id: &str, body: &Value) -> Result<Value> {
        let lease_id = text(body, "leaseId");
        let total_bytes = body["totalBytes"]
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .filter(|&size| size > 0)
            .ok_or_else(|| Error::bad("Invalid browser profile upload size."))?;
        if total_bytes > MAX_PROFILE_BYTES {
            return Err(Error::too_large(
                "Browser profile exceeds the 64 MiB compressed size limit.",
            ));
        }
        let sha256 = text(body, "sha256");
        if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(Error::bad("Invalid browser profile SHA-256 checksum."));
        }

        let upload_id = id();
        let mut state = self.state.lock().unwrap();
        let timestamp = now();
        prune_expired(&mut state.leases, timestamp);
        let lease = state
            .leases
            .get_mut(agent_id)
            .filter(|lease| lease.chat_id == chat_id && safe_equal(&lease.lease_id, lease_id))
            .ok_or_else(|| Error::conflict("Browser profile lease expired or invalid."))?;
        lease.expires_at = timestamp + LEASE_TTL_MS;
        lease.upload = Some(StagedUpload {
            upload_id: upload_id.clone(),
            expected_bytes: total_bytes,
            expected_sha256: sha256.to_ascii_lowercase(),
            bytes: Vec::with_capacity(total_bytes.min(1024 * 1024)),
        });
        Ok(json!({ "uploadId": upload_id }))
    }

    fn push_chunk(&self, agent_id: &str, chat_id: &str, body: &Value) -> Result<Value> {
        let lease_id = text(body, "leaseId");
        let upload_id = text(body, "uploadId");
        let offset = body["offset"]
            .as_u64()
            .and_then(|v| usize::try_from(v).ok())
            .ok_or_else(|| Error::bad("Invalid browser profile chunk offset."))?;
        let encoded = text(body, "data");
        if encoded.len() > TRANSFER_CHUNK_BYTES.div_ceil(3) * 4 + 16 {
            return Err(Error::too_large(
                "Browser profile chunk exceeds transfer limit.",
            ));
        }
        let chunk = STANDARD
            .decode(encoded)
            .map_err(|_| Error::bad("Invalid base64 browser profile chunk."))?;

        let mut state = self.state.lock().unwrap();
        let timestamp = now();
        prune_expired(&mut state.leases, timestamp);
        let lease = state
            .leases
            .get_mut(agent_id)
            .filter(|lease| lease.chat_id == chat_id && safe_equal(&lease.lease_id, lease_id))
            .ok_or_else(|| Error::conflict("Browser profile lease expired or invalid."))?;
        lease.expires_at = timestamp + LEASE_TTL_MS;
        let upload = lease
            .upload
            .as_mut()
            .filter(|upload| safe_equal(&upload.upload_id, upload_id))
            .ok_or_else(|| Error::bad("Unknown browser profile upload."))?;
        if offset != upload.bytes.len() {
            return Err(Error::bad("Out-of-order browser profile chunk."));
        }
        if upload.bytes.len().saturating_add(chunk.len()) > upload.expected_bytes {
            return Err(Error::too_large(
                "Browser profile upload exceeded declared size.",
            ));
        }
        upload.bytes.extend_from_slice(&chunk);
        Ok(json!({ "size": upload.bytes.len() }))
    }

    async fn push_commit(
        &self,
        s: &Service,
        bearer: &str,
        agent_id: &str,
        chat_id: &str,
        body: &Value,
    ) -> Result<Value> {
        let lease_id = text(body, "leaseId");
        let release = body["release"] == true;
        let inline = body.get("data").and_then(Value::as_str);

        let (payload, _commit_guard) = if let Some(encoded) = inline {
            let expected_bytes = body["totalBytes"]
                .as_u64()
                .and_then(|v| usize::try_from(v).ok())
                .filter(|&size| size > 0 && size <= TRANSFER_CHUNK_BYTES)
                .ok_or_else(|| Error::bad("Invalid inline browser profile size."))?;
            let expected_sha256 = text(body, "sha256").to_ascii_lowercase();
            let bytes = STANDARD
                .decode(encoded)
                .map_err(|_| Error::bad("Invalid base64 browser profile payload."))?;
            if bytes.len() != expected_bytes {
                return Err(Error::bad("Browser profile size mismatch."));
            }
            let actual_sha256 = hex::encode(Sha256::digest(&bytes));
            if !safe_equal(&actual_sha256, &expected_sha256) {
                return Err(Error::bad("Browser profile checksum mismatch."));
            }
            let mut state = self.state.lock().unwrap();
            let timestamp = now();
            prune_expired(&mut state.leases, timestamp);
            if state.deleting.contains(agent_id) || state.committing.contains(agent_id) {
                return Err(Error::conflict(
                    "Browser profile update is already in progress.",
                ));
            }
            let lease = state
                .leases
                .get_mut(agent_id)
                .filter(|lease| lease.chat_id == chat_id && safe_equal(&lease.lease_id, lease_id))
                .ok_or_else(|| Error::conflict("Browser profile lease expired or invalid."))?;
            lease.expires_at = timestamp + LEASE_TTL_MS;
            state.committing.insert(agent_id.to_owned());
            (
                bytes,
                CommitGuard {
                    profiles: Arc::clone(&s.browser_profiles),
                    agent_id: agent_id.to_owned(),
                },
            )
        } else {
            let upload_id = text(body, "uploadId");
            let mut state = self.state.lock().unwrap();
            let timestamp = now();
            prune_expired(&mut state.leases, timestamp);
            if state.deleting.contains(agent_id) || state.committing.contains(agent_id) {
                return Err(Error::conflict(
                    "Browser profile update is already in progress.",
                ));
            }
            let lease = state
                .leases
                .get_mut(agent_id)
                .filter(|lease| lease.chat_id == chat_id && safe_equal(&lease.lease_id, lease_id))
                .ok_or_else(|| Error::conflict("Browser profile lease expired or invalid."))?;
            let upload = lease
                .upload
                .take()
                .filter(|upload| safe_equal(&upload.upload_id, upload_id))
                .ok_or_else(|| Error::bad("Unknown browser profile upload."))?;
            if upload.bytes.len() != upload.expected_bytes {
                return Err(Error::bad("Incomplete browser profile upload."));
            }
            let actual_sha256 = hex::encode(Sha256::digest(&upload.bytes));
            if !safe_equal(&actual_sha256, &upload.expected_sha256) {
                return Err(Error::bad("Browser profile checksum mismatch."));
            }
            lease.expires_at = timestamp + LEASE_TTL_MS;
            state.committing.insert(agent_id.to_owned());
            (
                upload.bytes,
                CommitGuard {
                    profiles: Arc::clone(&s.browser_profiles),
                    agent_id: agent_id.to_owned(),
                },
            )
        };

        // Execute encryption, staging, SQLite commit, guard disarm, and old-revision GC
        // inside a detached task so cancelling or dropping the HTTP request future cannot
        // drop `published_guard` while SQLite commits the new revision.
        let service = s.clone();
        let agent_owned = agent_id.to_owned();
        let chat_owned = chat_id.to_owned();
        let lease_owned = lease_id.to_owned();
        let bearer_owned = bearer.to_owned();
        tokio::spawn(async move {
            let _commit_guard = _commit_guard;
            service
                .browser_profiles
                .authorize_run(&service, &bearer_owned)
                .await?;
            let revision = id();
            let encrypted = service.vault.encrypt_bytes(&aad(&agent_owned), &payload)?;
            let dir = profile_directory(&service.config.data_dir);
            private_dir(&dir).await?;
            let target = revision_profile_path(&service.config.data_dir, &agent_owned, &revision)?;
            let temp = dir.join(format!(".{agent_owned}.{revision}.tmp"));
            let mut temp_guard = TempFileGuard::new(temp.clone());
            {
                use tokio::io::AsyncWriteExt;
                let mut file = tokio::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .open(&temp)
                    .await
                    .map_err(Error::io_at(
                        "create temporary encrypted browser profile",
                        &temp,
                    ))?;
                file.write_all(&encrypted).await.map_err(Error::io_at(
                    "write temporary encrypted browser profile",
                    &temp,
                ))?;
                file.sync_all()
                    .await
                    .map_err(Error::io_at("fsync encrypted browser profile", &temp))?;
            }
            tokio::fs::set_permissions(&temp, std::fs::Permissions::from_mode(0o600))
                .await
                .map_err(Error::io_at("chmod encrypted browser profile", &temp))?;
            tokio::fs::rename(&temp, &target)
                .await
                .map_err(Error::io_at(
                    "stage encrypted browser profile revision",
                    &target,
                ))?;
            temp_guard.disarm();
            let mut published_guard = TempFileGuard::new(target.clone());

            let timestamp = now();
            let size_bytes = encrypted.len() as i64;
            let agent_for_tx = agent_owned.clone();
            let rev_for_tx = revision.clone();
            let token_for_tx = bearer_owned.clone();
            service
                .store
                .transaction(move |db| {
                    authorize_run_in(db, &token_for_tx)?;
                    db.save_browser_profile_row(&agent_for_tx, &rev_for_tx, size_bytes, timestamp)
                })
                .await?;
            published_guard.disarm();

            // Best-effort cleanup of superseded ciphertext revisions now that SQLite points to `revision`.
            let data_dir = service.config.data_dir.clone();
            let agent_for_gc = agent_owned.clone();
            let keep_rev = revision.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = remove_agent_profile_files_sync(&data_dir, &agent_for_gc, Some(&keep_rev));
            })
            .await;

            if release {
                let mut state = service.browser_profiles.state.lock().unwrap();
                if state.leases.get(&agent_owned).is_some_and(|lease| {
                    lease.chat_id == chat_owned && safe_equal(&lease.lease_id, &lease_owned)
                }) {
                    state.leases.remove(&agent_owned);
                }
            }

            Ok(json!({
                "revision": revision,
                "sizeBytes": size_bytes,
                "updatedAt": timestamp,
            }))
        })
        .await
        .map_err(Error::internal)?
    }

    fn heartbeat(&self, agent_id: &str, chat_id: &str, body: &Value) -> Result<Value> {
        let lease_id = text(body, "leaseId");
        let mut state = self.state.lock().unwrap();
        let timestamp = now();
        prune_expired(&mut state.leases, timestamp);
        let lease = state
            .leases
            .get_mut(agent_id)
            .filter(|lease| lease.chat_id == chat_id && safe_equal(&lease.lease_id, lease_id))
            .ok_or_else(|| Error::conflict("Browser profile lease expired or invalid."))?;
        lease.expires_at = timestamp + LEASE_TTL_MS;
        Ok(json!({
            "ok": true,
            "expiresAt": lease.expires_at,
        }))
    }

    fn release(&self, agent_id: &str, chat_id: &str, body: &Value) -> Result<Value> {
        let lease_id = text(body, "leaseId");
        let mut state = self.state.lock().unwrap();
        if state.committing.contains(agent_id) {
            return Err(Error::conflict(
                "Browser profile commit is currently in progress.",
            ));
        }
        if state
            .leases
            .get(agent_id)
            .is_some_and(|lease| lease.chat_id == chat_id && safe_equal(&lease.lease_id, lease_id))
        {
            state.leases.remove(agent_id);
        }
        Ok(json!({ "released": true }))
    }
}

fn authorize_run_in(db: &Db<'_>, bearer: &str) -> Result<Value> {
    let denied = || Error::unauthorized("Browser profile access expired or was revoked.");
    let grant = db.mcp_run_grant(&grant_key(bearer))?.ok_or_else(denied)?;
    let run = db.run(&grant.run_id)?.ok_or_else(denied)?;
    if grant.message_id.as_deref() != crate::waits::execution_id(&run).as_str()
        || run["status"] != RunStatus::Running
        || !run["cancelRequestedAt"].is_null()
    {
        return Err(denied());
    }
    if crate::chats::planning(&run) {
        return Err(Error::forbidden(
            "The browser is unavailable during a plan turn.",
        ));
    }
    let agent = &run["snapshot"]["agent"];
    if policy(agent)["browser"] != true {
        return Err(Error::forbidden(
            "Browser access is not granted to this agent.",
        ));
    }
    let current = db.agent_snapshot(text(agent, "id"))?.ok_or_else(denied)?;
    if policy(&current)["browser"] != true || !covers(&current, agent) {
        return Err(Error::forbidden("Agent browser permissions were reduced."));
    }
    crate::delegation::authorize_run(db, &run)?;
    Ok(run)
}

impl Db<'_> {
    fn browser_profile_row(&self, agent_id: &str) -> Result<Option<ProfileRow>> {
        self.0
            .prepare_cached(
                "SELECT revision,size_bytes,updated_at,last_used_at FROM agent_browser_profiles WHERE agent_id=?",
            )?
            .query_row([agent_id], |row| {
                Ok(ProfileRow {
                    revision: row.get(0)?,
                    size_bytes: row.get(1)?,
                    updated_at: row.get(2)?,
                    last_used_at: row.get(3)?,
                })
            })
            .optional()
            .map_err(Into::into)
    }

    fn save_browser_profile_row(
        &self,
        agent_id: &str,
        revision: &str,
        size_bytes: i64,
        timestamp: i64,
    ) -> Result<()> {
        self.0
            .prepare_cached(
                "INSERT INTO agent_browser_profiles(agent_id,revision,size_bytes,updated_at,last_used_at)
                 VALUES(?1,?2,?3,?4,?4)
                 ON CONFLICT(agent_id) DO UPDATE SET
                   revision=excluded.revision,
                   size_bytes=excluded.size_bytes,
                   updated_at=excluded.updated_at,
                   last_used_at=excluded.last_used_at",
            )?
            .execute(params![agent_id, revision, size_bytes, timestamp])?;
        Ok(())
    }

    fn touch_browser_profile_used(&self, agent_id: &str, timestamp: i64) -> Result<()> {
        self.0
            .prepare_cached("UPDATE agent_browser_profiles SET last_used_at=?1 WHERE agent_id=?2")?
            .execute(params![timestamp, agent_id])?;
        Ok(())
    }

    fn delete_browser_profile_row(&self, agent_id: &str) -> Result<bool> {
        let count = self
            .0
            .prepare_cached("DELETE FROM agent_browser_profiles WHERE agent_id=?")?
            .execute([agent_id])?;
        Ok(count > 0)
    }
}

pub async fn handle(State(app): State<App>, request: Request) -> Response {
    channel_response(&app.service, request)
        .await
        .into_response()
}

pub(crate) async fn channel_response(s: &Service, request: Request) -> Result<Response> {
    if request.method() != "POST" {
        return Err(Error::method_not_allowed("Method not allowed."));
    }
    let bearer = request
        .headers()
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or("")
        .to_owned();
    let input = Input::read(request).await?;
    let value = s
        .browser_profiles
        .handle_channel(s, &bearer, &input.body)
        .await?;
    let mut response = Json(value).into_response();
    response
        .headers_mut()
        .insert("cache-control", "no-store".parse().unwrap());
    Ok(response)
}

fn build_mcp_command(dir: &Path, check: bool) -> Result<std::process::Command> {
    let script = dir.join("mcp-server.mjs");
    if !script.is_file() {
        return Err(Error::unavailable(format!(
            "Managed Patchright browser runtime is not installed at {}.",
            dir.display()
        )));
    }
    let browsers = dir.join("browsers");
    let node = ["/opt/cairn-native-tools/bin/node", "/usr/local/bin/node"]
        .into_iter()
        .find(|candidate| Path::new(candidate).is_file())
        .unwrap_or("node");
    let mut command = std::process::Command::new(node);
    command.arg(&script);
    if check {
        command.arg("--check");
    }
    // Always point Patchright at its bundled browsers directory so project-level
    // PLAYWRIGHT_BROWSERS_PATH overrides never redirect cairn_browser.
    if browsers.is_dir() {
        command.env("PLAYWRIGHT_BROWSERS_PATH", &browsers);
    }
    let node_modules = dir.join("node_modules");
    if node_modules.is_dir() {
        let existing = std::env::var("NODE_PATH").unwrap_or_default();
        let combined = if existing.is_empty() {
            node_modules.to_string_lossy().into_owned()
        } else {
            format!("{}:{existing}", node_modules.display())
        };
        command.env("NODE_PATH", combined);
    }
    command
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit());
    Ok(command)
}

/// Execs Cairn's managed Patchright MCP server (`node <dir>/mcp-server.mjs`)
/// inside the conversation environment.
pub fn run_mcp_command(check: bool) -> Result<i32> {
    let dir = std::env::var(BROWSER_DIR_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map_or_else(|| PathBuf::from(DEFAULT_BROWSER_DIR), PathBuf::from);
    let mut command = build_mcp_command(&dir, check)?;
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Replace the wrapper process so SIGTERM/SIGINT reach mcp-server.mjs directly
        // and MCP clients wait for graceful encrypted profile persistence on shutdown.
        let error = command.exec();
        Err(Error::unavailable(format!(
            "Failed to start cairn_browser: {error}"
        )))
    }
    #[cfg(not(unix))]
    {
        let status = command.status().map_err(|error| {
            Error::unavailable(format!("Failed to start cairn_browser: {error}"))
        })?;
        Ok(status.code().unwrap_or(1))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rust_browser_tools_match_mcp_server_definitions() {
        let source = include_str!("../../../deploy/browser/tools.mjs");
        for name in BROWSER_TOOLS {
            assert!(
                source.contains(&format!("name: '{name}'")),
                "missing tool {name} in deploy/browser/tools.mjs"
            );
        }
        let declared = source.matches("name: 'browser_").count();
        assert_eq!(
            declared,
            BROWSER_TOOLS.len(),
            "deploy/browser/tools.mjs and BROWSER_TOOLS must stay in sync"
        );
    }

    #[test]
    fn browser_profile_aad_and_paths_require_uuid() {
        let valid = "00000000-0000-4000-8000-000000000001";
        assert_eq!(aad(valid), format!("browser-profile:{valid}"));
        assert!(profile_path(Path::new("/tmp/data"), valid).is_ok());
        assert!(profile_path(Path::new("/tmp/data"), "../escape").is_err());
    }

    #[test]
    fn build_mcp_command_forces_bundled_playwright_browsers_path() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("mcp-server.mjs"), "").unwrap();
        let browsers = dir.path().join("browsers");
        std::fs::create_dir(&browsers).unwrap();
        let cmd = build_mcp_command(dir.path(), false).unwrap();
        let envs: HashMap<_, _> = cmd
            .get_envs()
            .filter_map(|(k, v)| Some((k.to_str()?, v?.to_str()?)))
            .collect();
        assert_eq!(
            envs.get("PLAYWRIGHT_BROWSERS_PATH").copied(),
            Some(browsers.to_str().unwrap())
        );
        let check_cmd = build_mcp_command(dir.path(), true).unwrap();
        let args: Vec<_> = check_cmd
            .get_args()
            .filter_map(|arg| arg.to_str())
            .collect();
        assert!(args.contains(&"--check"));
    }
}
