//! One pool of coding-agent accounts.
//!
//! The pool owns what every coding agent shares: account records, pause and parallel-run
//! limits, selection by remaining capacity, run leases, usage polling and sign-in
//! orchestration. Each coding agent's [`Driver`] owns what differs: its official CLI's sign-in
//! protocol, credential storage, usage reading and the credentials handed to a run.
mod acp;
pub mod antigravity;
pub mod broker;
pub mod claude;
pub mod codex;
pub(crate) mod lenient;
pub mod opencode;
pub(crate) mod output_redactions;
mod record;
mod sign_in;
pub mod sql;
pub mod usage;

pub(crate) use crate::storage::remove_file_if_present as remove_file;
pub use record::{Account, AccountState, Exhaustion};
pub use sign_in::{Login, Phase, Progress, SignInState};

use crate::{
    config::now,
    error::{Error, Result, required},
    provider::Provider,
    service::Service,
    skills::private_dir,
    store::Db,
    validation::text,
};
use serde::Deserialize;
use serde_json::{Value, json};
use sign_in::{PastedCodeCli, SignIn};
use std::{
    borrow::Cow,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::{Mutex, OnceCell};
use usage::Usage;

const MAX_ACCOUNTS: usize = 10;
const PARALLEL_RUNS: u64 = 4;
const LOW: f64 = 10.;
const SIGN_IN_MS: i64 = 15 * 60_000;

/// A run's hold on one account slot. The run reaches credentials through its broker in `home`.
#[derive(Clone, Debug)]
pub struct Lease {
    pub account_id: String,
    pub provider: Provider,
    pub run_id: String,
    pub home: PathBuf,
    pub model: String,
}

#[async_trait::async_trait]
pub trait Driver: Send + Sync {
    fn accepts_api_keys(&self) -> bool {
        false
    }

    /// Whether `account`, or a new account when `None`, connects through the CLI's sign-in.
    fn signs_in(&self, _account: Option<&Account>) -> bool {
        !self.accepts_api_keys()
    }

    async fn api_key_providers(&self, _s: &Service) -> Result<Value> {
        Err(Error::bad("This coding agent does not accept API keys."))
    }

    async fn connect_api_key(
        &self,
        _s: &Service,
        _account: &Account,
        _model_provider: &str,
        _api_key: &str,
    ) -> Result<()> {
        Err(Error::bad("This coding agent does not accept API keys."))
    }

    /// Cleans up interrupted work once per start.
    async fn initialize(&self, s: &Service) -> Result<()>;

    /// Codex runs on the host's own login until a managed account is added.
    async fn managed(&self, s: &Service) -> Result<bool>;

    /// Records that an account was added, in the transaction that adds it.
    fn added(&self, _db: &mut Db<'_>) -> Result<()> {
        Ok(())
    }

    /// Signs in with the official CLI inside `home`, publishing its link and code to `login`.
    async fn authorize(&self, s: &Service, home: &Path, login: &Login) -> Result<()>;

    /// Verifies the identity signed in within `home`, then keeps its credentials for `id`.
    /// Caller holds the selection and account locks.
    async fn adopt(&self, s: &Service, id: &str, home: &Path) -> Result<()>;

    /// Reads identity and usage into the record. `models` currently run on the account.
    /// Caller holds the account lock.
    async fn refresh(&self, s: &Service, id: &str, models: &[String]) -> Result<()>;

    async fn due(&self, s: &Service, account: &Account, attempted: i64) -> Result<bool>;

    /// How long usage stays current for scheduling and display.
    fn fresh_for(&self) -> i64;

    /// Codex never schedules on unknown usage; Claude Code's usage may be unavailable.
    fn requires_usage(&self) -> bool;

    /// The name `usage` windows know a saved `model` by.
    fn usage_model<'a>(&self, _usage: &Usage, model: &'a str) -> Cow<'a, str> {
        Cow::Borrowed(model)
    }

    /// Whether the account can run `model` at `speed`, a Codex service tier or empty. A model
    /// is required; a speed is only preferred, since a run without it falls back to Standard.
    async fn supports(&self, s: &Service, id: &str, model: &str, speed: &str) -> Result<bool>;

    /// Loads what [`Driver::supports`] needs for `model` before selection takes its locks.
    async fn warm(&self, _s: &Service, _model: &str) -> Result<()> {
        Ok(())
    }

    /// Whether the user orders these accounts. Ordered accounts are tried first to last,
    /// before remaining capacity and recent use.
    fn ordered(&self) -> bool {
        false
    }

    /// Whether the last inventory can tell if `account` offers `model`. A discovery that
    /// failed says nothing about the account.
    fn lists_models(&self, _s: &Service, _account: &Account, _model: &str) -> bool {
        true
    }

    /// Whether usage the account banked is about to end its limit.
    async fn restoring(&self, _s: &Service, _account: &Account) -> Result<bool> {
        Ok(false)
    }

    /// Prepares `home` for a lease. Refresh credentials never enter it.
    async fn prepare(&self, s: &Service, id: &str, home: &Path) -> Result<()>;

    /// Removes credentials a run may have left in `home`.
    async fn clear(&self, home: &Path) -> Result<()>;

    /// Answers a run's broker request with access-only credentials.
    async fn access(&self, s: &Service, lease: &Lease, request: &broker::Request) -> Result<Value>;

    async fn redactions(&self, s: &Service, id: &str) -> Result<Vec<String>>;

    /// Deletes the credentials of a removed account.
    async fn forget(&self, s: &Service, id: &str) -> Result<()>;
}

/// Every private home a run's CLI may have read credentials from. Codex uses a
/// different one inside an isolated workspace.
fn run_homes(provider: Provider, directory: &Path) -> Vec<PathBuf> {
    let adapter = provider.adapter();
    let mut homes = vec![
        adapter.state_home(directory, false),
        adapter.state_home(directory, true),
    ];
    homes.dedup();
    homes
}

/// Removes credentials `provider` may have left in any home of an interrupted run.
pub(crate) async fn clear_run_homes(provider: Provider, directory: &Path) -> Result<()> {
    for home in run_homes(provider, directory) {
        provider.driver().clear(&home).await?;
    }
    Ok(())
}

impl Provider {
    /// Claude Code runs its default alias when the CLI receives no --model.
    /// Empty model names in account summaries still mean global windows only.
    fn run_model(self, model: &str) -> &str {
        if self == Provider::Claude && model.is_empty() {
            "default"
        } else {
            model
        }
    }

    pub fn driver(self) -> &'static dyn Driver {
        match self {
            Provider::Codex => &codex::Codex,
            Provider::Claude => &claude::Claude,
            Provider::Opencode => &opencode::Opencode,
            Provider::Antigravity => &antigravity::Antigravity,
            Provider::Acp => &acp::Acp,
        }
    }
}

#[derive(Default)]
pub struct Accounts {
    output_credentials: output_redactions::Registry,
    #[cfg(test)]
    pub(crate) claude_rotation_probes:
        std::sync::Mutex<HashMap<String, Arc<claude::RotationProbe>>>,
    #[cfg(test)]
    pub(crate) codex_materialize_probes:
        std::sync::Mutex<HashMap<String, Arc<codex::MaterializeProbe>>>,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    initialized: OnceCell<()>,
    attempted: Mutex<HashMap<String, i64>>,
    /// When each account began to fail its readings for a reason other than its sign-in.
    unread: std::sync::Mutex<HashMap<String, i64>>,
    polling: Mutex<()>,
    antigravity_quota: std::sync::Mutex<antigravity::QuotaReads>,
    selection: Mutex<()>,
    connecting: Mutex<Option<String>>,
    signing_in: Mutex<Option<SignIn>>,
}

use cairn_contracts::{
    AccountSettings, AccountStatus as Status, AgentProvider, CodingAgentAccount,
    CodingAgentAccounts,
};

/// Saves a signed-in account unless another account of its coding agent has the same identity.
/// Both are checked and saved together, even when two sign-ins finish together.
pub(crate) async fn claim(s: &Service, account: Account) -> Result<()> {
    s.store
        .transaction(move |db| {
            let duplicate = db.coding_accounts()?.iter().any(|a| {
                a.id != account.id
                    && a.provider == account.provider
                    && a.identity == account.identity
            });
            if duplicate {
                return Err(Error::conflict(
                    "This account is already connected. Reconnect the existing account instead.",
                ));
            }
            db.save_coding_account(&account)?;
            Ok(())
        })
        .await
}

/// Save a validated API key and its account together under the caller's account locks.
async fn save_api_key(
    s: &Service,
    mut account: Account,
    provider: Provider,
    secret_id: fn(&str) -> String,
    credential: Value,
    acp_models: Vec<String>,
    duplicate_message: &'static str,
) -> Result<()> {
    account.usage = None;
    account.exhausted = None;
    account.mark_ready();

    let vault = s.vault.clone();
    s.store
        .transaction(move |db| {
            if db.coding_accounts()?.iter().any(|a| {
                a.id != account.id && a.provider == provider && a.identity == account.identity
            }) {
                return Err(Error::conflict(duplicate_message));
            }

            vault.set_in(db, &secret_id(&account.id), &credential)?;
            db.save_coding_account(&account)?;
            if provider == Provider::Acp {
                db.0.execute("DELETE FROM acp_models WHERE account_id=?", [&account.id])?;
                for model in acp_models {
                    db.0.execute(
                        "INSERT INTO acp_models(account_id,model) VALUES(?,?)",
                        [&account.id, &model],
                    )?;
                }
            }

            db.audit(
                "account.api-key-saved",
                &json!({
                    "id": account.id,
                    "provider": account.provider,
                }),
            )
        })
        .await
}

/// A reconnection signed in with another identity than the account's own.
pub(crate) fn different_account() -> Error {
    Error::conflict("Sign-in belongs to a different account. Add it as a new account instead.")
}

/// Why a coding agent's accounts cannot run a model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Unavailable {
    /// Every account that offers it reached its usage limit.
    Usage,
    /// No account is signed in and active.
    Account,
    /// No active account offers it.
    Model,
}

impl Unavailable {
    pub(crate) fn explanation(self) -> &'static str {
        match self {
            Self::Usage => "usage limit reached",
            Self::Account => "no account signed in and active",
            Self::Model => "no account offers this model",
        }
    }
}

/// Clears exhaustion once usage read after it shows the account recovered; otherwise that
/// usage becomes what the next reading is compared with. Without any usage to compare, a
/// coding agent that can run on unknown usage tries the account again after `fresh_for`.
/// The same bounded retry applies to paid balances not measured by the usage endpoint.
pub(crate) fn replenish(account: &mut Account, driver: &dyn Driver) {
    let Some(exhausted) = &account.exhausted else {
        return;
    };
    let at = exhausted.at;
    let read_since = account
        .usage
        .as_ref()
        .and_then(|u| u.checked_at)
        .is_some_and(|checked| checked > at);
    let current = account.usage();
    let run_model = account.provider.run_model(&exhausted.model);
    let model = &*driver.usage_model(&current, run_model);
    let retry_unknown_capacity = !driver.requires_usage()
        && (!read_since || current.uses_balance())
        && now() - at >= driver.fresh_for();
    let usage_recovered = read_since && {
        let before = exhausted.usage.clone().unwrap_or_default();
        Usage::recovered(&before, &current, model)
            || (before.remaining(model).is_none() && current.available(model))
    };
    if retry_unknown_capacity || usage_recovered {
        account.exhausted = None;
    } else if read_since {
        let current = account.usage.clone();
        if let Some(exhausted) = &mut account.exhausted {
            exhausted.usage = current;
        }
    }
}

fn fresh(account: &Account, driver: &dyn Driver) -> bool {
    account
        .usage
        .as_ref()
        .and_then(|u| u.checked_at)
        .is_some_and(|at| now() - at <= driver.fresh_for())
}

/// Remaining capacity for `model`, or `None` when usage is unknown or out of date.
fn capacity(account: &Account, driver: &dyn Driver, model: &str) -> Option<f64> {
    if !fresh(account, driver) {
        return None;
    }
    let usage = account.usage.as_ref()?;
    // Subscription windows still display their true remaining percentage. A Go
    // account opted into Zen credits can run beyond those windows.
    if usage.uses_balance() {
        return None;
    }
    usage.remaining(&driver.usage_model(usage, model))
}

/// Whether the limit a run reached still keeps the account from running `model`. It covers
/// every model until usage read since shows it to be the refused model's own: that one has
/// nothing left, and `model` has.
pub(crate) fn fenced(account: &Account, driver: &dyn Driver, model: &str) -> bool {
    let Some(exhausted) = &account.exhausted else {
        return false;
    };
    let usage = account.usage();
    let read_since = usage.checked_at.is_some_and(|at| at > exhausted.at);
    let refused = driver.usage_model(&usage, account.provider.run_model(&exhausted.model));
    let wanted = driver.usage_model(&usage, model);
    !(read_since
        && fresh(account, driver)
        && refused != wanted
        && !usage.available(&refused)
        && usage.available(&wanted))
}

/// Whether usage and state let the account take a new `model` run, ignoring its slots.
fn schedulable(account: &Account, driver: &dyn Driver, model: &str) -> bool {
    let current = fresh(account, driver);
    let usage = account.usage();
    let blocked = current && usage.blocked(&driver.usage_model(&usage, model));
    let has_capacity =
        capacity(account, driver, model).map_or(!driver.requires_usage(), |n| n > 0.);
    account.is_active()
        && !fenced(account, driver, model)
        && (current || !driver.requires_usage())
        && !blocked
        && has_capacity
}

/// Whether the account is known to have no usage left for `model`.
fn limited(account: &Account, driver: &dyn Driver, model: &str) -> bool {
    let usage = account.usage();
    fenced(account, driver, model)
        || fresh(account, driver) && usage.blocked(&driver.usage_model(&usage, model))
        || capacity(account, driver, model).is_some_and(|remaining| remaining <= 0.)
}

/// The error of an account whose reading failed for a reason other than its sign-in, as far
/// as its coding agent tells.
fn unread(provider: Provider) -> String {
    format!(
        "Unable to read this {} account. Reconnect it and try again.",
        provider.label()
    )
}

/// How long an account can stay unreadable before it counts as signed out.
const UNREAD_FOR: i64 = 10 * 60_000;

/// Whether the last reading of the account failed for a reason other than its sign-in.
fn is_unread(account: &Account) -> bool {
    account.state == AccountState::Error && account.error == unread(account.provider)
}

fn running(leases: &[Lease], id: &str) -> usize {
    leases.iter().filter(|l| l.account_id == id).count()
}

fn valid_name(name: &str) -> Result<&str> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 100 {
        return Err(Error::bad("Choose a name of 1–100 characters."));
    }
    Ok(name)
}

pub(crate) async fn remove_directory(path: &Path) -> Result<()> {
    match tokio::fs::remove_dir_all(path).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

impl Accounts {
    /// Records when the readings of an account began to fail.
    pub fn unread_since(&self, id: &str, at: i64) {
        self.unread
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(id.into(), at);
    }

    /// Whether the account only failed its last readings, and may answer the next one. After a
    /// restart, its first failed reading starts the time again.
    fn may_recover(&self, account: &Account) -> bool {
        let unread = self
            .unread
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        account.enabled
            && is_unread(account)
            && unread
                .get(&account.id)
                .is_none_or(|at| now() - at < UNREAD_FOR)
    }

    pub async fn initialize(&self, s: &Service) -> Result<()> {
        self.initialized
            .get_or_try_init(|| async {
                // Runtime credentials and their leases never survive a manager restart.
                s.store
                    .transaction(|db| {
                        db.0.execute("DELETE FROM account_leases", [])?;
                        Ok(())
                    })
                    .await?;
                // Sign-ins never survive a restart.
                remove_directory(&s.config.data_dir.join("account-login")).await?;
                for provider in Provider::ALL {
                    provider.driver().initialize(s).await?;
                }
                self.recover_runs(s).await
            })
            .await?;
        Ok(())
    }

    /// Runtime leases are invalidated on restart; only recovering runs may still own
    /// credentials; removes anything the others left behind.
    async fn recover_runs(&self, s: &Service) -> Result<()> {
        let Ok(mut entries) = tokio::fs::read_dir(s.config.data_dir.join("runs")).await else {
            return Ok(());
        };
        while let Some(entry) = entries.next_entry().await? {
            let id = entry.file_name().to_string_lossy().into_owned();
            if uuid::Uuid::parse_str(&id).is_err() {
                continue;
            }
            if let Ok(run) = s.store.run(&id).await
                && run["recoveryPending"] != true
            {
                self.recover_run(s, &run).await?;
            }
        }
        Ok(())
    }

    pub async fn lock(&self, id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let account_lock = self
            .locks
            .lock()
            .await
            .entry(id.into())
            .or_default()
            .clone();

        account_lock.lock_owned().await
    }

    pub async fn account(&self, s: &Service, id: &str) -> Result<Account> {
        required(s.store.coding_account(id).await?, "Account not found.")
    }

    /// The accounts of `provider`, most recently saved first.
    pub async fn of(&self, s: &Service, provider: Provider) -> Result<Vec<Account>> {
        let mut accounts = s.store.coding_accounts().await?;
        accounts.retain(|a| a.provider == provider);
        Ok(accounts)
    }

    pub async fn lease(&self, s: &Service, run_id: &str) -> Result<Option<Lease>> {
        Ok(s.store
            .read(|db| db.account_leases())
            .await?
            .into_iter()
            .find(|lease| lease.run_id == run_id))
    }

    /// The account's leases, ordered by run.
    pub async fn active(&self, s: &Service, id: &str) -> Result<Vec<Lease>> {
        Ok(s.store
            .read(|db| db.account_leases())
            .await?
            .into_iter()
            .filter(|lease| lease.account_id == id)
            .collect())
    }

    async fn recovering(&self, s: &Service, id: &str) -> Result<bool> {
        let id = id.to_owned();
        s.store
            .read(move |db| {
                Ok(db
                    .active()?
                    .iter()
                    .any(|r| r["recoveryPending"] == true && r["accountId"] == id))
            })
            .await
    }

    /// Signing in, or recovering a run: nothing else may use the account's credentials.
    pub async fn busy(&self, s: &Service, id: &str) -> Result<bool> {
        Ok(self.connecting.lock().await.as_deref() == Some(id) || self.recovering(s, id).await?)
    }

    /// Accounts able to take a new `model` run now, best first: those offering `speed`, then the
    /// most remaining capacity, then the least recently used.
    async fn eligible(
        &self,
        s: &Service,
        provider: Provider,
        model: &str,
        speed: &str,
        leases: &[Lease],
    ) -> Result<Vec<Account>> {
        let driver = provider.driver();
        let connecting = self.connecting.lock().await.clone();
        let mut candidates = Vec::new();
        for account in self.of(s, provider).await? {
            let id = account.id.as_str();
            if schedulable(&account, driver, model)
                && running(leases, id) < account.parallel_runs()
                && connecting.as_deref() != Some(id)
                && !self.recovering(s, id).await?
                && driver.supports(s, id, model, "").await?
            {
                candidates.push(account);
            }
        }

        // A speed only some accounts offer puts them first, but never holds a run back: when
        // none of them can take it, the run goes to another one, whose turn says how it runs.
        let mut lacking = HashSet::new();
        if !speed.is_empty() {
            for account in &candidates {
                if !driver.supports(s, &account.id, model, speed).await? {
                    lacking.insert(account.id.clone());
                }
            }
        }

        let rank = |a: &Account| capacity(a, driver, model).unwrap_or(-1.);
        let ordered = driver.ordered();
        candidates.sort_by(|a, b| {
            let position = |a: &Account| ordered.then(|| a.priority());
            lacking
                .contains(&a.id)
                .cmp(&lacking.contains(&b.id))
                .then(position(a).cmp(&position(b)))
                .then(rank(b).total_cmp(&rank(a)))
                .then(
                    a.last_used_at
                        .unwrap_or(0)
                        .cmp(&b.last_used_at.unwrap_or(0)),
                )
                .then(a.id.cmp(&b.id))
        });
        Ok(candidates)
    }

    pub async fn acquire(
        &self,
        s: &Service,
        run_id: &str,
        provider: Provider,
        model: &str,
    ) -> Result<Option<Lease>> {
        self.acquire_for(s, run_id, provider, model, "").await
    }

    /// Leases an account able to run `model`, preferring one offering `speed`, the run's chosen
    /// Codex speed.
    pub async fn acquire_for(
        &self,
        s: &Service,
        run_id: &str,
        provider: Provider,
        model: &str,
        speed: &str,
    ) -> Result<Option<Lease>> {
        self.acquire_for_resume(s, run_id, provider, model, speed, None)
            .await
    }

    pub(crate) async fn acquire_for_resume(
        &self,
        s: &Service,
        run_id: &str,
        provider: Provider,
        model: &str,
        speed: &str,
        previous: Option<&str>,
    ) -> Result<Option<Lease>> {
        let mut timing =
            crate::performance::Operation::new("account_admission", run_id, "initialize");
        self.initialize(s).await?;
        let driver = provider.driver();
        if !driver.managed(s).await? {
            timing.finish();
            return Ok(None);
        }
        let model = provider.run_model(model);
        timing.next("availability");
        driver.warm(s, model).await?;
        let available = {
            let leases = s.store.read(|db| db.account_leases()).await?;
            if leases.iter().any(|lease| lease.run_id == run_id) {
                return Err(Error::conflict("This run already holds an account."));
            }
            !self
                .eligible(s, provider, model, speed, &leases)
                .await?
                .is_empty()
        };
        // Background polling continues normally. Refresh synchronously only
        // when no account satisfies the existing usage validity and slot rules.
        // Selection below rechecks these rules under its serialization lock.
        if !available {
            timing.next("refresh_usage");
            self.poll(s, true).await?;
        }
        timing.next("selection");
        let _selection = self.selection.lock().await;
        let leases = s.store.read(|db| db.account_leases()).await?;
        if leases.iter().any(|lease| lease.run_id == run_id) {
            return Err(Error::conflict("This run already holds an account."));
        }
        let mut candidates = self.eligible(s, provider, model, speed, &leases).await?;
        drop(leases);
        if let Some(previous) = previous {
            candidates.sort_by_key(|account| account.id == previous);
        }
        for candidate in candidates {
            let _guard = self.lock(&candidate.id).await;
            // Refresh or edits can finish while admission waits for the lock.
            // Use the current record for both eligibility and last-used updates.
            let Some(mut account) = s.store.coding_account(&candidate.id).await? else {
                continue;
            };
            let leases = s.store.read(|db| db.account_leases()).await?;
            let available = schedulable(&account, driver, model)
                && running(&leases, &account.id) < account.parallel_runs();
            drop(leases);
            if !available
                || self.busy(s, &account.id).await?
                || !driver.supports(s, &account.id, model, "").await?
            {
                continue;
            }
            let lease = Lease {
                account_id: account.id.clone(),
                provider,
                run_id: run_id.into(),
                model: model.into(),
                home: provider
                    .adapter()
                    .state_home(&s.config.data_dir.join("runs").join(run_id), false),
            };
            timing.next("prepare_home");
            driver.prepare(s, &lease.account_id, &lease.home).await?;
            account.last_used_at = Some(now());
            let reserved = lease.clone();
            if let Err(error) = s
                .store
                .transaction(move |db| {
                    db.save_coding_account(&account)?;
                    db.reserve_account_lease(&reserved)
                })
                .await
            {
                driver.clear(&lease.home).await?;
                return Err(error);
            }
            timing.finish();
            return Ok(Some(lease));
        }
        Err(self.waiting(s, provider, model).await?)
    }

    /// Why no account can take a run now.
    async fn waiting(&self, s: &Service, provider: Provider, model: &str) -> Result<Error> {
        let accounts = self.of(s, provider).await?;
        let label = provider.label();
        let ready = accounts.iter().filter(|a| a.is_ready()).collect::<Vec<_>>();
        let mut compatible = Vec::new();
        for account in ready.iter().copied().filter(|a| a.enabled) {
            if !matches!(
                provider,
                Provider::Opencode | Provider::Antigravity | Provider::Acp
            ) || provider
                .driver()
                .supports(s, &account.id, model, "")
                .await?
            {
                compatible.push(account);
            }
        }
        let leases = s.store.read(|db| db.account_leases()).await?;
        let full = |a: &&Account| running(&leases, &a.id) >= a.parallel_runs();
        let message = if ready.is_empty() && accounts.iter().any(|a| a.state == AccountState::Error)
        {
            format!("Reconnect your {label} account in Connections to continue.")
        } else if ready.is_empty() {
            format!("Connect a {label} account in Connections before running this agent.")
        } else if ready.iter().all(|a| !a.enabled) {
            format!("Every {label} account is paused. Resume one in Connections to continue.")
        } else if matches!(provider, Provider::Opencode | Provider::Acp) && compatible.is_empty() {
            format!(
                "No enabled {label} account supports model {model}. Choose a model available through your connections or connect its model provider."
            )
        } else if provider == Provider::Antigravity && compatible.is_empty() {
            // Model inventories come from each account kind and can be briefly unavailable.
            format!(
                "No enabled {label} account supports model {model} right now. Choose another model, connect an account that offers it, or check its accounts in Connections."
            )
        } else if compatible.iter().any(full) {
            format!(
                "Waiting for a free {label} account slot. The run starts when another finishes."
            )
        } else {
            format!("Waiting for a {label} account with available usage.")
        };
        Ok(Error::conflict(message))
    }

    /// Why no account can run `model`, unless one can, or might once a slot frees, or its
    /// usage, its models or its sign-in can be read again. Only a confirmed limit counts as
    /// reached.
    pub(crate) async fn unavailable(
        &self,
        s: &Service,
        provider: Provider,
        model: &str,
    ) -> Result<Option<Unavailable>> {
        self.initialize(s).await?;
        let driver = provider.driver();
        if !driver.managed(s).await? {
            // Only Codex runs without accounts, on the login of the host.
            return Ok((!codex::host_runs(s).await).then_some(Unavailable::Account));
        }
        let model = provider.run_model(model);
        driver.warm(s, model).await?;
        let accounts = self.of(s, provider).await?;
        if accounts.iter().any(|account| self.may_recover(account)) {
            return Ok(None);
        }
        let mut active = false;
        let mut compatible = false;
        for account in accounts.iter().filter(|account| account.is_active()) {
            active = true;
            if !driver.supports(s, &account.id, model, "").await? {
                if !driver.lists_models(s, account, model) {
                    return Ok(None);
                }
                continue;
            }
            compatible = true;
            if !limited(account, driver, model) || driver.restoring(s, account).await? {
                return Ok(None);
            }
        }
        Ok(if compatible {
            Some(Unavailable::Usage)
        } else if !active {
            Some(Unavailable::Account)
        } else {
            Some(Unavailable::Model)
        })
    }

    /// Why no account can run `model` now, unless one only lacks a free slot. Unlike
    /// [`Accounts::unavailable`], an account nobody can tell about is not enough.
    pub(crate) async fn not_ready(
        &self,
        s: &Service,
        provider: Provider,
        model: &str,
    ) -> Result<Option<&'static str>> {
        if let Some(unavailable) = self.unavailable(s, provider, model).await? {
            return Ok(Some(unavailable.explanation()));
        }
        let driver = provider.driver();
        if !driver.managed(s).await? {
            return Ok(None);
        }
        let model = provider.run_model(model);
        for account in self.of(s, provider).await? {
            if schedulable(&account, driver, model)
                && driver.supports(s, &account.id, model, "").await?
            {
                return Ok(None);
            }
        }
        Ok(Some("no account ready yet"))
    }

    /// Whether runs of `provider` wait for the user to connect, reconnect or resume an account.
    pub async fn needs_attention(&self, s: &Service, provider: Provider) -> Result<bool> {
        Ok(provider.driver().managed(s).await?
            && !self.of(s, provider).await?.iter().any(Account::is_active))
    }

    pub async fn release(&self, s: &Service, lease: &Lease) -> Result<()> {
        let _guard = self.lock(&lease.account_id).await;
        let cleared = lease.provider.driver().clear(&lease.home).await;
        loop {
            let run = lease.run_id.clone();
            match s
                .store
                .transaction(move |db| db.remove_account_lease(&run))
                .await
            {
                Ok(()) => return cleared,
                Err(error) => {
                    tracing::warn!(run_id = %lease.run_id, error = %error, "Could not release account lease; retaining its slot until cleanup is durable");
                    tokio::select! {
                        () = s.shutdown.cancelled() => return Err(error),
                        () = tokio::time::sleep(std::time::Duration::from_secs(1)) => {}
                    }
                }
            }
        }
    }

    /// Moves a lease to the home its run actually uses, such as inside an isolated workspace.
    pub async fn relocate(&self, s: &Service, lease: &mut Lease, home: &Path) -> Result<()> {
        let _guard = self.lock(&lease.account_id).await;
        if lease.home == home {
            return Ok(());
        }
        let driver = lease.provider.driver();
        driver.prepare(s, &lease.account_id, home).await?;
        driver.clear(&lease.home).await?;
        lease.home = home.to_owned();
        let saved = lease.clone();
        s.store
            .transaction(move |db| db.relocate_account_lease(&saved))
            .await?;
        Ok(())
    }

    pub async fn recover_run(&self, s: &Service, run: &Value) -> Result<()> {
        let account = text(run, "accountId");
        let run_id = text(run, "chatId");
        let _guard = if account.is_empty() {
            None
        } else {
            Some(self.lock(account).await)
        };
        let directory = s.config.data_dir.join("runs").join(run_id);
        // A conversation can switch coding agents, so clear every provider's run home.
        for provider in Provider::ALL {
            clear_run_homes(provider, &directory).await?;
        }
        let run_id = run_id.to_owned();
        s.store
            .transaction(move |db| db.remove_account_lease(&run_id))
            .await?;
        Ok(())
    }

    /// Answers a run's broker request.
    pub async fn access(&self, s: &Service, lease: &Lease, request: &Value) -> Result<Value> {
        // Antigravity can update account status when Google rejects the refresh grant.
        // Check the lease and record that result under the normal account lock.
        let _guard = if lease.provider == Provider::Antigravity {
            Some(self.lock(&lease.account_id).await)
        } else {
            None
        };
        let request = broker::Request::deserialize(request).unwrap_or_default();
        let ended = self
            .lease(s, &lease.run_id)
            .await?
            .is_none_or(|l| l.account_id != lease.account_id || l.home != lease.home);
        if ended {
            return Err(Error::conflict("This account lease has ended."));
        }
        lease.provider.driver().access(s, lease, &request).await
    }

    pub async fn redactions(&self, s: &Service, lease: &Lease) -> Result<Vec<String>> {
        lease
            .provider
            .driver()
            .redactions(s, &lease.account_id)
            .await
    }

    pub async fn exhausted(&self, s: &Service, id: &str, model: &str) -> Result<()> {
        let _guard = self.lock(id).await;
        let (id, model) = (id.to_owned(), model.to_owned());
        s.store
            .transaction(move |db| db.exhaust_coding_account(&id, &model))
            .await
    }

    pub async fn poll(&self, s: &Service, only_due: bool) -> Result<()> {
        let _guard = if only_due {
            let Ok(guard) = self.polling.try_lock() else {
                return Ok(());
            };
            guard
        } else {
            self.polling.lock().await
        };
        self.initialize(s).await?;
        let mut due = Vec::new();
        for account in s.store.coding_accounts().await? {
            if account.state == AccountState::Pending {
                continue;
            }
            let attempted = self
                .attempted
                .lock()
                .await
                .get(&account.id)
                .copied()
                .unwrap_or(0);
            if !only_due
                || account
                    .provider
                    .driver()
                    .due(s, &account, attempted)
                    .await?
            {
                due.push(account.id);
            }
        }
        for batch in due.chunks(2) {
            futures_util::future::try_join_all(batch.iter().map(|id| self.refresh(s, id))).await?;
        }
        Ok(())
    }

    pub async fn refresh(&self, s: &Service, id: &str) -> Result<()> {
        let _guard = self.lock(id).await;
        let Some(account) = s.store.coding_account(id).await? else {
            return Ok(());
        };
        if self.busy(s, id).await? {
            return Ok(());
        }
        self.attempted.lock().await.insert(id.into(), now());
        let models = self
            .active(s, id)
            .await?
            .into_iter()
            .map(|l| l.model)
            .collect::<Vec<_>>();
        let provider = account.provider;
        let driver = provider.driver();
        if let Err(error) = driver.refresh(s, id, &models).await {
            if provider == Provider::Antigravity && matches!(error.status, 502..=504) {
                tracing::warn!(
                    account_id = %id,
                    status = error.status,
                    "Antigravity account refresh temporarily unavailable"
                );
                return Ok(());
            }
            let mut account = self.account(s, id).await?;
            if error.status >= 500 {
                let since = is_unread(&account).then(|| {
                    self.unread
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .get(id)
                        .copied()
                });
                self.unread_since(id, since.flatten().unwrap_or_else(now));
            }
            account.state = AccountState::Error;
            account.error = if error.status < 500 {
                error.message
            } else {
                unread(provider)
            };
            return s.store.save_coding_account(&account).await;
        }
        let mut account = self.account(s, id).await?;
        if account.exhausted.is_some() {
            replenish(&mut account, driver);
            s.store.save_coding_account(&account).await?;
        }
        Ok(())
    }

    /// Accounts as shown on Connections. `status` summarizes what the account needs or does.
    pub async fn list(&self, s: &Service) -> Result<Vec<CodingAgentAccount>> {
        let mut accounts = s.store.coding_accounts().await?;
        accounts.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.name.cmp(&b.name)));
        let leases = s.store.read(|db| db.account_leases()).await?;
        let mut next = Vec::new();
        for provider in Provider::ALL {
            // An account can still run some models while one of them reached its limit: it shows
            // as waiting, and the next one is another.
            let driver = provider.driver();
            let ready = self.eligible(s, provider, "", "", &leases).await?;
            if let Some(first) = ready
                .iter()
                .find(|account| status(account, driver, 0, true) == Status::Next)
            {
                next.push(first.id.clone());
            }
        }
        let quota = self
            .antigravity_quota
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let evaluated_at = now();
        Ok(accounts
            .into_iter()
            .map(|account| {
                let is_next = next.contains(&account.id);
                let mut item = view(&account, &leases, is_next);
                item.antigravity_quota = quota.snapshot(&account.id, evaluated_at);
                item
            })
            .collect())
    }

    /// Every account, the sign-in in progress, and the coding agents whose runs wait for the
    /// user to connect, reconnect or resume an account.
    pub async fn overview(&self, s: &Service) -> Result<CodingAgentAccounts> {
        let mut required = Vec::new();
        for provider in Provider::ALL {
            if self.needs_attention(s, provider).await? {
                required.push(AgentProvider::from(provider));
            }
        }
        let overview = CodingAgentAccounts {
            accounts: self.list(s).await?,
            sign_in: self.sign_in().await,
            required,
        };
        Ok(overview)
    }

    pub async fn sign_in(&self) -> Option<cairn_contracts::AccountSignIn> {
        self.signing_in.lock().await.as_ref().map(SignIn::view)
    }

    /// Adds an account that is not signed in yet.
    pub async fn create(&self, s: &Service, provider: Provider, name: &str) -> Result<Account> {
        let name = valid_name(name)?.to_owned();
        s.store
            .transaction(move |db| {
                let count = db
                    .coding_accounts()?
                    .iter()
                    .filter(|a| a.provider == provider)
                    .count();
                if count >= MAX_ACCOUNTS {
                    return Err(Error::bad(format!(
                        "A maximum of {MAX_ACCOUNTS} {} accounts can be connected.",
                        provider.label()
                    )));
                }
                let account = Account::new(provider, &name, AccountState::Pending);
                db.save_coding_account(&account)?;
                provider.driver().added(db)?;
                Ok(account)
            })
            .await
    }

    /// Adds an account and starts its sign-in.
    pub async fn add(
        &self,
        s: &Arc<Service>,
        provider: Provider,
        name: &str,
    ) -> Result<cairn_contracts::AccountSignIn> {
        self.initialize(s).await?;
        let _selection = self.selection.lock().await;
        let mut current = self.signing_in.lock().await;
        if current.as_ref().is_some_and(SignIn::busy) {
            return Err(Error::conflict("Another sign-in is in progress."));
        }
        let account = self.create(s, provider, name).await?;
        self.begin(s, &mut current, &account).await
    }

    /// Saves an API-key account, fencing edits against admission and active leases.
    pub async fn connect_api_key(
        &self,
        s: &Service,
        provider: Provider,
        name: &str,
        model_provider: &str,
        api_key: &str,
        id: Option<&str>,
    ) -> Result<CodingAgentAccount> {
        let name = valid_name(name)?;
        // Each driver validates the format of its own credentials.
        let api_key = api_key.trim();
        if api_key.is_empty() || api_key.len() > 65_536 {
            return Err(Error::bad("Enter a valid provider API key."));
        }
        self.initialize(s).await?;
        // Distribution I/O must never hold up admissions for other engines.
        if provider == Provider::Acp {
            crate::coding_agent::catalog::authorized(s, model_provider)
                .await?
                .prepare(s)
                .await?;
        }
        let _selection = self.selection.lock().await;
        let replacing = id.is_some();
        let account = if let Some(id) = id {
            let account = self.account(s, id).await?;
            if account.provider != provider {
                return Err(Error::bad(
                    "The coding agent of this account cannot change.",
                ));
            }
            if self.busy(s, id).await? || !self.active(s, id).await?.is_empty() {
                return Err(Error::conflict(
                    "Wait for this account’s runs to finish before replacing its key.",
                ));
            }
            account
        } else {
            if self.of(s, provider).await?.len() >= MAX_ACCOUNTS {
                return Err(Error::bad(format!(
                    "A maximum of {MAX_ACCOUNTS} {} accounts can be connected.",
                    provider.label()
                )));
            }
            Account::new(provider, name, AccountState::Pending)
        };
        let id = account.id.clone();
        let _guard = self.lock(&id).await;
        // An edit or refresh can finish while replacement waits for the lock.
        let account = if replacing {
            self.account(s, &id).await?
        } else {
            account
        };
        provider
            .driver()
            .connect_api_key(s, &account, model_provider, api_key)
            .await?;
        self.list(s)
            .await?
            .into_iter()
            .find(|a| a.id == id)
            .ok_or_else(|| Error::not_found("Account not found."))
    }

    pub async fn reconnect(
        &self,
        s: &Arc<Service>,
        id: &str,
    ) -> Result<cairn_contracts::AccountSignIn> {
        self.initialize(s).await?;
        let _selection = self.selection.lock().await;
        let mut current = self.signing_in.lock().await;
        if current.as_ref().is_some_and(SignIn::busy) {
            return Err(Error::conflict("Another sign-in is in progress."));
        }
        if self.recovering(s, id).await? || !self.active(s, id).await?.is_empty() {
            return Err(Error::conflict(
                "Wait for this account’s runs to finish before reconnecting it.",
            ));
        }
        let account = self.account(s, id).await?;
        self.begin(s, &mut current, &account).await
    }

    async fn begin(
        &self,
        s: &Arc<Service>,
        current: &mut Option<SignIn>,
        account: &Account,
    ) -> Result<cairn_contracts::AccountSignIn> {
        let id = account.id.clone();
        let _guard = self.lock(&id).await;
        let home = s.config.data_dir.join("account-login").join(&id);
        private_dir(&home).await?;
        // Fence the account before the sign-in can finish and release it.
        *self.connecting.lock().await = Some(id.clone());
        let created = account.state == AccountState::Pending;
        let sign_in = sign_in::start(s, id, account.provider, home, created);
        let view = sign_in.view();
        *current = Some(sign_in);
        Ok(view)
    }

    /// Cancels the current sign-in. An account that never finished signing in is removed.
    pub async fn cancel(&self, s: &Service) -> Result<()> {
        let Some(sign_in) = self.signing_in.lock().await.take() else {
            return Ok(());
        };
        sign_in.login.stop.cancel();
        let mut complete = sign_in.complete.clone();
        while !*complete.borrow() {
            if complete.changed().await.is_err() {
                break;
            }
        }
        if sign_in.created
            && s.store
                .coding_account(&sign_in.account_id)
                .await?
                .is_some_and(|a| a.state == AccountState::Pending)
        {
            self.remove(s, &sign_in.account_id).await?;
        }
        Ok(())
    }

    pub async fn submit_code(&self, code: &str) -> Result<()> {
        let current = self.signing_in.lock().await;
        current
            .as_ref()
            .filter(|c| c.waits_for_code())
            .ok_or_else(|| Error::conflict("This sign-in is no longer waiting for a code."))?
            .submit(code)
    }

    pub async fn update(
        &self,
        s: &Service,
        id: &str,
        input: &AccountSettings,
    ) -> Result<CodingAgentAccount> {
        let account = self.account(s, id).await?;
        self.update_authorized(s, id, &account.revision, input, None, |_| Ok(()))
            .await
    }

    pub(crate) async fn update_authorized(
        &self,
        s: &Service,
        id: &str,
        revision: &str,
        input: &AccountSettings,
        public_credential: Option<&str>,
        authorize: impl Fn(&Db<'_>) -> Result<()> + Send + 'static,
    ) -> Result<CodingAgentAccount> {
        self.update_live(
            s,
            id,
            revision,
            input,
            public_credential,
            crate::authorization::Authorization::local(authorize),
        )
        .await
    }

    pub(crate) async fn update_live(
        &self,
        s: &Service,
        id: &str,
        revision: &str,
        input: &AccountSettings,
        public_credential: Option<&str>,
        authorize: crate::authorization::Authorization,
    ) -> Result<CodingAgentAccount> {
        authorize.recheck().await?;
        let _guard = self.lock(id).await;
        if self.connecting.lock().await.as_deref() == Some(id) {
            return Err(Error::conflict(
                "Finish or cancel sign-in before editing this account.",
            ));
        }
        if let Some(credential) = public_credential {
            crate::relay::authorize_plugin_mcp(s, credential).await?;
        }
        let mut account = self.account(s, id).await?;
        if account.revision != revision {
            return Err(Error::conflict(
                "Account settings changed. Reload them and try again.",
            ));
        }
        account.revision = crate::config::id();
        account.name = valid_name(&input.name)?.into();
        if !(1..=9_007_199_254_740_991).contains(&input.max_concurrent_runs) {
            return Err(Error::bad("Parallel runs must be a positive wire integer."));
        }
        account.enabled = input.enabled;
        account.max_concurrent_runs = Some(input.max_concurrent_runs);
        authorize.recheck().await?;
        s.store
            .transaction(move |db| {
                authorize.authorize(db)?;
                db.save_coding_account(&account)
            })
            .await?;
        self.list(s)
            .await?
            .into_iter()
            .find(|a| a.id == id)
            .ok_or_else(|| Error::not_found("Account not found."))
    }

    /// Saves the user's order for `provider`'s accounts; `ids` lists every account once.
    pub async fn reorder(
        &self,
        s: &Service,
        provider: Provider,
        ids: &[String],
    ) -> Result<CodingAgentAccounts> {
        self.reorder_live(
            s,
            provider,
            ids,
            None,
            crate::authorization::Authorization::default(),
        )
        .await
    }

    pub(crate) async fn reorder_live(
        &self,
        s: &Service,
        provider: Provider,
        ids: &[String],
        public_credential: Option<&str>,
        authorize: crate::authorization::Authorization,
    ) -> Result<CodingAgentAccounts> {
        authorize.recheck().await?;
        if !provider.driver().ordered() {
            return Err(Error::bad("This coding agent does not order its accounts."));
        }
        let _selection = self.selection.lock().await;
        // Refresh and edits save complete account records under these locks. Wait
        // for their snapshots before changing priorities, so a stale save cannot
        // undo the user's order. Creation and removal are fenced by selection.
        let mut account_ids = self
            .of(s, provider)
            .await?
            .into_iter()
            .map(|account| account.id)
            .collect::<Vec<_>>();
        account_ids.sort_unstable();
        let mut account_guards = Vec::new();
        for id in account_ids {
            account_guards.push(self.lock(&id).await);
        }

        if let Some(credential) = public_credential {
            crate::relay::authorize_plugin_mcp(s, credential).await?;
        }
        let ids = ids.to_vec();
        authorize.recheck().await?;
        s.store
            .transaction(move |db| {
                authorize.authorize(db)?;
                let mut accounts = db.coding_accounts()?;
                accounts.retain(|a| a.provider == provider);
                let mut expected = accounts.iter().map(|a| a.id.as_str()).collect::<Vec<_>>();
                let mut given = ids.iter().map(String::as_str).collect::<Vec<_>>();
                expected.sort_unstable();
                given.sort_unstable();
                if expected != given {
                    return Err(Error::conflict(
                        "Connections changed. Reload them and order them again.",
                    ));
                }
                for mut account in accounts {
                    let position = ids.iter().position(|id| *id == account.id).unwrap_or(0);
                    account.priority = Some(position as u64);
                    db.save_coding_account(&account)?;
                }
                db.audit("account.reordered", &json!({ "provider": provider }))
            })
            .await?;
        drop(account_guards);
        self.overview(s).await
    }

    pub async fn remove(&self, s: &Service, id: &str) -> Result<()> {
        let _selection = self.selection.lock().await;
        let _guard = self.lock(id).await;
        let account = self.account(s, id).await?;
        let signing_in = self
            .signing_in
            .lock()
            .await
            .as_ref()
            .is_some_and(|c| c.busy() && c.account_id == id);
        if signing_in || self.recovering(s, id).await? || !self.active(s, id).await?.is_empty() {
            return Err(Error::conflict(
                "Wait for this account’s runs or sign-in to finish before removing it.",
            ));
        }
        let provider = account.provider;
        provider.driver().forget(s, id).await?;
        let id = id.to_owned();
        s.store
            .transaction(move |db| {
                db.remove_coding_account(&id)?;
                db.audit(
                    "account.removed",
                    &json!({ "id": id, "provider": provider }),
                )
            })
            .await
    }
}

fn status(account: &Account, driver: &dyn Driver, runs: usize, next: bool) -> Status {
    let current = fresh(account, driver);
    let left = capacity(account, driver, "");
    let waiting =
        account.exhausted.is_some() || (current && account.usage().blocked("")) || left == Some(0.);
    match account.state {
        AccountState::Pending => return Status::SignIn,
        AccountState::Error => return Status::Reconnect,
        AccountState::Ready => {}
    }
    if !account.enabled {
        Status::Paused
    } else if driver.requires_usage() && !current {
        Status::Unavailable
    } else if waiting {
        Status::Waiting
    } else if runs >= account.parallel_runs() {
        Status::Full
    } else if next {
        Status::Next
    } else if left.is_some_and(|n| n < LOW) {
        Status::Low
    } else {
        Status::Ready
    }
}

fn view(account: &Account, leases: &[Lease], next: bool) -> CodingAgentAccount {
    let driver = account.provider.driver();
    let mut runs = leases
        .iter()
        .filter(|l| l.account_id == account.id)
        .map(|l| l.run_id.clone())
        .collect::<Vec<_>>();
    runs.sort();
    let usage = account.usage();
    CodingAgentAccount {
        id: account.id.clone(),
        revision: account.revision.clone(),
        provider: account.provider.into(),
        name: account.name.clone(),
        enabled: account.enabled,
        email: account.email.clone(),
        plan: account.plan.clone(),
        model_provider: account.model_provider.clone(),
        model_provider_name: account.model_provider_name.clone(),
        priority: account.priority,
        state: account.state,
        error: account.error.clone(),
        reset_error: account.reset_error.clone().unwrap_or_default(),
        created_at: account.created_at,
        checked_at: account.checked_at,
        last_used_at: account.last_used_at,
        usage: account.usage.clone(),
        antigravity_quota: None,
        resets_at: usage.limiting("").and_then(|w| w.resets_at),
        remaining_percent: usage.remaining(""),
        stale: !fresh(account, driver),
        status: status(account, driver, runs.len(), next),
        active_chat_ids: runs,
        max_concurrent_runs: account.parallel_runs() as u64,
        exhausted: account.exhausted.is_some(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_limit_covers_every_model_until_usage_shows_it_is_one_models_own() {
        let driver = Provider::Claude.driver();
        let at = now() - 1000;
        let account = |read_at: i64, general: u8, opus: u8| {
            let mut account = Account::new(Provider::Claude, "Claude", AccountState::Ready);
            account.exhausted = Some(Exhaustion {
                at,
                model: "claude-opus-5".into(),
                usage: None,
            });
            account.usage = Usage::parse(&json!({
                "allowed": true,
                "checkedAt": read_at,
                "windows": [
                    { "id": "all", "usedPercent": general, "models": [] },
                    { "id": "opus", "usedPercent": opus, "models": ["opus"] },
                ],
            }));
            account
        };
        for (account, sonnet) in [
            (account(at + 1, 20, 100), false),
            // Read before the limit, it cannot tell which model is concerned.
            (account(at - 1, 20, 100), true),
            // The account itself is spent.
            (account(at + 1, 100, 100), true),
            // Nothing explains the limit.
            (account(at + 1, 20, 90), true),
        ] {
            assert!(fenced(&account, driver, "opus"));
            assert_eq!(fenced(&account, driver, "sonnet"), sonnet);
            assert_eq!(limited(&account, driver, "sonnet"), sonnet);
            assert_eq!(schedulable(&account, driver, "sonnet"), !sonnet);
        }
    }

    /// A path missing here would leave an interrupted run's credentials behind.
    #[test]
    fn recovery_clears_every_home_a_run_can_use() {
        for (provider, homes) in [
            (Provider::Codex, &["codex", "home/.codex"][..]),
            (Provider::Claude, &["home/.claude"]),
            (Provider::Opencode, &["home/.opencode"]),
            (Provider::Antigravity, &["home/.antigravity"]),
            (Provider::Acp, &["home/.acp"]),
        ] {
            let run = Path::new("/data/runs/run");
            let expected = homes.iter().map(|home| run.join(home)).collect::<Vec<_>>();
            assert_eq!(run_homes(provider, run), expected);
        }
    }
}
