//! Antigravity accounts: a Gemini API key, Google Cloud application-default credentials
//! with their project and region, or a Google account signed in through `agy`. Secrets
//! are encrypted on the manager and reach a run only through its broker. A Google
//! account's refresh token stays on the manager: runs receive access tokens only.
use super::{Account, AccountState, Driver, Lease, Login, broker, remove_file};
use crate::{
    antigravity::{ADC_FILE, GEMINI, GOOGLE, GOOGLE_CLOUD, TOKEN_FILE, kind_name},
    auth::hex_digest,
    config::now,
    error::{Error, Result},
    provider::Provider,
    service::Service,
    skills::private_dir,
    validation::text,
};
use cairn_contracts::{AntigravityQuota, AntigravityQuotaWindow};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub(super) struct Antigravity;

pub(crate) const RECONNECT_REQUIRED: &str = "antigravity_google_reconnect_required";

fn reconnect_required() -> Error {
    Error::coded(
        409,
        RECONNECT_REQUIRED,
        "Reconnect this Antigravity Google account in Connections.",
    )
}

fn secret_id(id: &str) -> String {
    format!("antigravity-account:{id}")
}

async fn stored_credentials(s: &Service, id: &str) -> Result<Value> {
    s.vault
        .get(&secret_id(id))
        .await?
        .ok_or_else(|| Error::bad("Replace this Antigravity account's credentials in Connections."))
}

/// A Google account token saved with less than this left is renewed before use.
const RENEW_BEFORE_MS: i64 = 15 * 60_000;

fn expiry(token: &Value) -> i64 {
    chrono::DateTime::parse_from_rfc3339(text(token, "expiry"))
        .map_or(0, |at| at.timestamp_millis())
}

fn token_home(s: &Service, id: &str) -> PathBuf {
    s.config.data_dir.join("antigravity-accounts").join(id)
}

fn google_token_lock(id: &str) -> std::sync::Arc<tokio::sync::Mutex<()>> {
    static TOKENS: std::sync::LazyLock<
        std::sync::Mutex<std::collections::HashMap<String, std::sync::Arc<tokio::sync::Mutex<()>>>>,
    > = std::sync::LazyLock::new(Default::default);
    TOKENS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .entry(id.to_owned())
        .or_default()
        .clone()
}

/// Lets `agy` renew a Google account's access token on the manager: it refreshes a
/// saved token it considers expired and rewrites its token file. Cairn never needs
/// the CLI's OAuth client secret.
async fn renew(s: &Service, id: &str) -> Result<Value> {
    let lock = google_token_lock(id);
    let _renewing = lock.lock().await;
    // Another request may have renewed the token while this one waited.
    let saved = stored_credentials(s, id).await?;
    if expiry(&saved["token"]["token"]) - now() >= RENEW_BEFORE_MS {
        return Ok(saved);
    }
    if text(&saved["token"]["token"], "refresh_token").is_empty() {
        return Err(reconnect_required());
    }
    let saved = &saved;
    let home = token_home(s, id);
    let mut file = saved["token"].clone();
    file["token"]["expiry"] = "2000-01-01T00:00:00Z".into();
    let renewed = async {
        let staging_error =
            || Error::unavailable("Antigravity could not prepare temporary credentials.");
        crate::antigravity::prepare_native_home(&s.config, &home, None)
            .await
            .map_err(|_| staging_error())?;
        crate::antigravity::write_token(&home, &file)
            .await
            .map_err(|_| staging_error())?;
        let env = crate::antigravity::environment(&s.config, &home, None);
        let output = crate::process::bounded_output(
            crate::process::command(
                &s.config.antigravity_bin,
                &["models".into()],
                &env,
                Some(&home),
            ),
            Duration::from_secs(60),
            1_000_000,
        )
        .await
        .map_err(|error| {
            if error.is_internal() {
                Error::bad_gateway("Antigravity could not read the token helper output.")
            } else {
                error
            }
        })?;
        if !output.success
            && (output.stdout.contains("invalid_grant") || output.stderr.contains("invalid_grant"))
        {
            return Err(reconnect_required());
        }
        let unavailable =
            || Error::bad_gateway("Antigravity could not refresh Google credentials.");
        let bytes = tokio::fs::read(home.join(TOKEN_FILE))
            .await
            .map_err(|_| unavailable())?;
        serde_json::from_slice::<Value>(&bytes).map_err(|_| unavailable())
    }
    .await;
    let _ = crate::accounts::remove_directory(&home).await;
    let renewed = renewed?;
    if text(&renewed["token"], "access_token").is_empty() || expiry(&renewed["token"]) <= now() {
        return Err(Error::bad_gateway(
            "Antigravity could not refresh Google credentials.",
        ));
    }
    let mut credential = saved.clone();
    let mut token = renewed;
    // Google keeps the refresh token; keep ours if the CLI omitted it.
    if text(&token["token"], "refresh_token").is_empty() {
        token["token"]["refresh_token"] = saved["token"]["token"]["refresh_token"].clone();
    }
    credential["token"] = token;
    // The account may have been removed while `agy` renewed: never bring its
    // refresh token back into the vault.
    let (vault, id, saved) = (s.vault.clone(), id.to_owned(), credential.clone());
    s.store
        .transaction(move |db| {
            if !super::stored(db)?.iter().any(|account| account.id == id) {
                return Err(Error::not_found("This Antigravity account was removed."));
            }
            vault.set_in(db, &secret_id(&id), &saved)
        })
        .await?;
    Ok(credential)
}

/// What a run or the manager's catalog uses: a Google account's current access token
/// without its refresh token, or the saved API key or Google Cloud credentials.
async fn credentials(s: &Service, id: &str) -> Result<Value> {
    let mut credential = stored_credentials(s, id).await?;
    if credential["kind"] != GOOGLE {
        return Ok(credential);
    }
    if expiry(&credential["token"]["token"]) - now() < RENEW_BEFORE_MS {
        credential = renew(s, id).await?;
    }
    strip_refresh_token(&mut credential);
    Ok(credential)
}

fn strip_refresh_token(credential: &mut Value) {
    if let Some(token) = credential["token"]["token"].as_object_mut() {
        token.remove("refresh_token");
    }
}

/// The catalog and broker hold the account lock while checking credentials and
/// recording a definitive rejection.
async fn credentials_with_status(s: &Service, id: &str) -> Result<Value> {
    let result = credentials(s, id).await;
    if let Err(error) = &result
        && error.code.as_deref() == Some(RECONNECT_REQUIRED)
        && let Some(mut account) = s.accounts.find(s, id).await?
        && (account.state != AccountState::Error || account.error != error.message)
    {
        account.state = AccountState::Error;
        account.error.clone_from(&error.message);
        super::save(s, &account).await?;
    }
    result
}

const QUOTA_ERROR: &str = "Antigravity quota is unavailable. Try refreshing again in Connections.";

/// The CLI reports subscription buckets by model group, without the model IDs or
/// overage settings needed to make admission decisions.
fn parse_quota(stdout: &str, checked: i64) -> Option<AntigravityQuota> {
    let result: Value = serde_json::from_str(stdout).ok()?;
    if result["status"] != "SUCCESS"
        || result["num_turns"] != 0
        || result["command"]["name"] != "usage"
    {
        return None;
    }
    let groups = result.pointer("/command/data/groups")?.as_array()?;
    let mut windows = Vec::new();
    let mut ids = HashSet::new();
    for group in groups {
        let group_name = text(group, "name");
        if !quota_label(group_name) {
            continue;
        }
        for bucket in group["buckets"].as_array().into_iter().flatten() {
            let id = text(bucket, "id");
            let Some(remaining) = bucket["remaining_fraction"].as_f64() else {
                continue;
            };
            if !crate::antigravity::valid_slug(id)
                || !(0.0..=1.0).contains(&remaining)
                || !ids.insert(id)
            {
                continue;
            }
            let (label, duration_mins) = match text(bucket, "window") {
                "weekly" => ("Weekly", Some(10_080)),
                "5h" => ("5-hour window", Some(300)),
                _ => {
                    let label = text(bucket, "name");
                    if !quota_label(label) {
                        continue;
                    }
                    (label, None)
                }
            };
            let resets_at = chrono::DateTime::parse_from_rfc3339(text(bucket, "reset_time"))
                .ok()
                .map(|time| time.timestamp())
                .filter(|reset| *reset > 0)
                .filter(|reset| {
                    // An untouched bucket reports a moving reset one full window away.
                    remaining != 1.0
                        || duration_mins.is_none_or(|minutes| {
                            reset.abs_diff(checked / 1000 + minutes * 60) > 120
                        })
                });
            windows.push(AntigravityQuotaWindow {
                id: id.into(),
                label: format!("{label} · {group_name}"),
                remaining_percent: remaining * 100.0,
                resets_at,
            });
        }
    }
    if windows.is_empty() {
        return None;
    }
    Some(AntigravityQuota {
        windows,
        checked_at: Some(checked),
        ..AntigravityQuota::default()
    })
}

fn quota_label(label: &str) -> bool {
    !label.trim().is_empty() && label.len() <= 100 && !label.chars().any(char::is_control)
}

async fn read_quota(s: &Service, credential: &Value) -> Result<AntigravityQuota> {
    let root = s.config.data_dir.join("antigravity-accounts");
    private_dir(&root).await?;
    let home = tempfile::Builder::new().prefix("quota-").tempdir_in(root)?;
    crate::antigravity::write_token(home.path(), &credential["token"]).await?;
    let mut env = crate::antigravity::environment(&s.config, home.path(), Some(credential));
    // This command never launches a turn or restores another shell's HOME.
    env.remove("BASH_ENV");
    env.remove("CAIRN_PREVIOUS_BASH_ENV");

    let version = crate::antigravity::check_version(&s.config, &env).await?;
    let args = if version >= [1, 5, 22] {
        vec!["usage".into(), "--json".into()]
    } else {
        vec![
            "-p".into(),
            "/usage".into(),
            "--output-format".into(),
            "json".into(),
            "--log-file".into(),
            "/dev/null".into(),
        ]
    };
    let output = crate::process::bounded_output(
        crate::process::command(&s.config.antigravity_bin, &args, &env, Some(home.path())),
        Duration::from_secs(10),
        65_536,
    )
    .await?;
    if !output.success {
        return Err(Error::bad_gateway(QUOTA_ERROR));
    }
    parse_quota(&output.stdout, now()).ok_or_else(|| Error::bad_gateway(QUOTA_ERROR))
}

#[derive(Default)]
enum QuotaRefresh {
    #[default]
    Idle,
    Running,
    Pending,
}

/// Manual readings are presentation data, kept separate from persisted account
/// usage so they never act as admission limits.
#[derive(Default)]
pub(super) struct QuotaReads {
    state: QuotaRefresh,
    readings: HashMap<String, Option<AntigravityQuota>>,
}

impl QuotaReads {
    pub(super) fn snapshot(&self, id: &str, evaluated_at: i64) -> Option<AntigravityQuota> {
        let mut reading = self.readings.get(id)?.clone()?;
        let elapsed = reading
            .checked_at
            .is_none_or(|checked| evaluated_at - checked > 300_000);
        let reset_passed = reading.windows.iter().any(|window| {
            window
                .resets_at
                .is_some_and(|reset| reset <= evaluated_at / 1000)
        });
        reading.stale = elapsed || reset_passed;
        Some(reading)
    }
}

/// Accepts a request from the authenticated owner's refresh action. Clients
/// receive completed readings on their next ordinary Connections poll.
pub(crate) fn schedule_quota_refresh(s: &std::sync::Arc<Service>) {
    if s.shutdown.is_cancelled() {
        return;
    }
    {
        let mut quota = s
            .accounts
            .antigravity_quota
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match quota.state {
            QuotaRefresh::Idle => quota.state = QuotaRefresh::Running,
            QuotaRefresh::Running | QuotaRefresh::Pending => {
                quota.state = QuotaRefresh::Pending;
                return;
            }
        }
    }
    let s = s.clone();
    tokio::spawn(async move {
        loop {
            let result = tokio::select! {
                biased;
                () = s.shutdown.cancelled() => Ok(()),
                result = refresh_google_quotas(&s) => result,
            };
            if let Err(error) = result {
                tracing::warn!(status = error.status, "Antigravity quota refresh failed");
            }
            let mut quota = s
                .accounts
                .antigravity_quota
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if !s.shutdown.is_cancelled() && matches!(quota.state, QuotaRefresh::Pending) {
                quota.state = QuotaRefresh::Running;
            } else {
                quota.state = QuotaRefresh::Idle;
                break;
            }
        }
    });
}

async fn refresh_google_quotas(s: &Service) -> Result<()> {
    let google = s.accounts.of(s, Provider::Antigravity).await?;
    let ids: Vec<_> = google
        .into_iter()
        .filter(|account| account.is_active() && account.model_provider.as_deref() == Some(GOOGLE))
        .map(|account| account.id)
        .collect();
    for batch in ids.chunks(2) {
        for result in
            futures_util::future::join_all(batch.iter().map(|id| refresh_quota(s, id))).await
        {
            if let Err(error) = result {
                tracing::warn!(
                    status = error.status,
                    "Antigravity quota reading could not be completed"
                );
            }
        }
    }
    Ok(())
}

async fn refresh_quota(s: &Service, id: &str) -> Result<()> {
    let guard = s.accounts.lock(id).await;
    if !can_read_quota(s, id).await? {
        return Ok(());
    }
    let attempted = now();
    // The worker serializes readings for an account. Removing its slot on
    // reconnect or deletion invalidates this reading without fencing renewals.
    s.accounts
        .antigravity_quota
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .readings
        .entry(id.into())
        .or_default();
    // The preceding account refresh handles renewal. The quota job only has
    // access-token work to cancel on shutdown.
    let mut credential = stored_credentials(s, id).await.unwrap_or(Value::Null);
    let token_path = "/token/token/access_token";
    if credential["kind"] != GOOGLE
        || credential
            .pointer(token_path)
            .and_then(Value::as_str)
            .is_none_or(str::is_empty)
        || expiry(&credential["token"]["token"]) <= attempted
    {
        record_quota(s, id, attempted, None);
        return Ok(());
    }
    strip_refresh_token(&mut credential);
    drop(guard);

    let outcome = tokio::time::timeout(Duration::from_secs(10), read_quota(s, &credential))
        .await
        .ok()
        .and_then(Result::ok);

    // A slow quota read can overlap run admission, reconnecting or removing the account.
    let _guard = s.accounts.lock(id).await;
    if !can_read_quota(s, id).await? {
        return Ok(());
    }
    record_quota(s, id, attempted, outcome);
    Ok(())
}

async fn can_read_quota(s: &Service, id: &str) -> Result<bool> {
    let Some(account) = s.accounts.find(s, id).await? else {
        return Ok(false);
    };
    Ok(account.is_active()
        && account.model_provider.as_deref() == Some(GOOGLE)
        && !s.accounts.busy(s, id).await?)
}

fn record_quota(s: &Service, id: &str, attempted: i64, outcome: Option<AntigravityQuota>) {
    let mut quota = s
        .accounts
        .antigravity_quota
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(slot) = quota.readings.get_mut(id) else {
        return;
    };
    let mut reading = outcome.unwrap_or_else(|| {
        let mut previous = slot.take().unwrap_or_default();
        previous.error = Some(QUOTA_ERROR.into());
        previous
    });
    reading.attempted_at = attempted;
    *slot = Some(reading);
}

fn clear_quota(s: &Service, id: &str) {
    s.accounts
        .antigravity_quota
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .readings
        .remove(id);
}

pub(crate) async fn catalog_credentials(s: &Service, id: &str) -> Result<Option<Value>> {
    let _guard = s.accounts.lock(id).await;
    if !s
        .accounts
        .find(s, id)
        .await?
        .is_some_and(|account| account.is_active())
    {
        return Ok(None);
    }
    credentials_with_status(s, id).await.map(Some)
}

/// Reads the token `agy` saved after signing in within `home`.
async fn signed_in_token(home: &Path) -> Result<Value> {
    let bytes = tokio::fs::read(home.join(TOKEN_FILE))
        .await
        .map_err(|_| Error::bad(SIGN_IN_FAILED))?;
    let token: Value = serde_json::from_slice(&bytes).map_err(|_| Error::bad(SIGN_IN_FAILED))?;
    if text(&token["token"], "access_token").is_empty()
        || text(&token["token"], "refresh_token").is_empty()
        || text(&token, "id_token_email").is_empty()
    {
        return Err(Error::bad(SIGN_IN_FAILED));
    }
    Ok(token)
}

const SIGN_IN_FAILED: &str = "Google sign-in for Antigravity did not complete. Start again.";

fn login_url(output: &str) -> Option<String> {
    output
        .split_whitespace()
        .filter_map(|s| url::Url::parse(s).ok())
        .find(|u| {
            u.scheme() == "https"
                && u.host_str() == Some("accounts.google.com")
                && u.path().starts_with("/o/oauth2/")
                && u.username().is_empty()
        })
        .map(String::from)
}

fn region(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 63
        && value
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn project(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 100
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-.:_".contains(c))
}

/// Validates what the user pasted for an account kind and returns the vault credential
/// with the identity that detects the same credential connected twice.
pub(crate) fn credential(kind: &str, secret: &str) -> Result<(Value, String)> {
    let secret = secret.trim();
    match kind {
        GEMINI => {
            if secret.is_empty()
                || secret.len() > 400
                || secret.chars().any(|c| c.is_whitespace() || c.is_control())
            {
                return Err(Error::bad("Enter a valid Gemini API key."));
            }
            Ok((
                json!({ "kind": GEMINI, "key": secret }),
                hex_digest(&format!("{GEMINI}:{secret}")),
            ))
        }
        GOOGLE_CLOUD => {
            let invalid = || {
                Error::bad(
                    "Enter Google Cloud credentials as a JSON object with `credentials` (a service account or authorized_user file), `project` and `location`.",
                )
            };
            if secret.len() > 64_000 {
                return Err(invalid());
            }
            let value: Value = serde_json::from_str(secret).map_err(|_| invalid())?;
            let file = &value["credentials"];
            let identity = match text(file, "type") {
                "service_account"
                    if !text(file, "private_key").is_empty()
                        && !text(file, "client_email").is_empty() =>
                {
                    text(file, "client_email")
                }
                "authorized_user"
                    if !text(file, "refresh_token").is_empty()
                        && !text(file, "client_id").is_empty() =>
                {
                    text(file, "refresh_token")
                }
                _ => return Err(invalid()),
            };
            let project_id = match text(&value, "project") {
                "" if text(file, "project_id").is_empty() => text(file, "quota_project_id"),
                "" => text(file, "project_id"),
                project => project,
            };
            let location = match text(&value, "location") {
                "" => "global",
                location => location,
            };
            if !project(project_id) || !region(location) {
                return Err(invalid());
            }
            Ok((
                json!({
                    "kind": GOOGLE_CLOUD,
                    "credentials": file,
                    "project": project_id,
                    "location": location,
                }),
                hex_digest(&format!("{GOOGLE_CLOUD}:{identity}:{project_id}")),
            ))
        }
        _ => Err(Error::bad("Choose a supported Antigravity account type.")),
    }
}

/// Values that must never appear in run output.
fn secrets(credential: &Value) -> Vec<String> {
    let file = &credential["credentials"];
    let token = &credential["token"]["token"];
    let mut values = Vec::new();
    for value in [
        text(credential, "key"),
        text(token, "access_token"),
        text(token, "refresh_token"),
        text(file, "private_key"),
        text(file, "refresh_token"),
        text(file, "client_secret"),
    ] {
        if value.is_empty() {
            continue;
        }
        values.push(value.to_owned());
        // A multi-line key also appears JSON-escaped, as in the credential file.
        let escaped = serde_json::to_string(value).unwrap_or_default();
        let escaped = escaped.trim_matches('"');
        if escaped != value {
            values.push(escaped.to_owned());
        }
        // Each line of a private key is secret on its own when output is wrapped.
        if value.contains('\n') {
            values.extend(
                value
                    .lines()
                    .map(str::trim)
                    .filter(|line| line.len() >= 16 && !line.starts_with("-----"))
                    .map(str::to_owned),
            );
        }
    }
    values
}

/// The credentials a broker response hands to a run, as the run can print them.
pub(crate) fn delivered_redactions(response: &Value) -> Vec<String> {
    if !matches!(text(response, "kind"), GEMINI | GOOGLE_CLOUD | GOOGLE) {
        return Vec::new();
    }
    secrets(response)
}

#[async_trait::async_trait]
impl Driver for Antigravity {
    fn accepts_api_keys(&self) -> bool {
        true
    }

    async fn api_key_providers(&self, _s: &Service) -> Result<Value> {
        Ok(json!([
            { "id": GEMINI, "name": kind_name(GEMINI) },
            { "id": GOOGLE_CLOUD, "name": kind_name(GOOGLE_CLOUD) },
        ]))
    }

    async fn connect_api_key(
        &self,
        s: &Service,
        account: &Account,
        model_provider: &str,
        api_key: &str,
    ) -> Result<()> {
        let (credential, identity) = credential(model_provider, api_key)?;
        if let Some(previous) = account.model_provider.as_deref()
            && previous != model_provider
        {
            return Err(Error::bad(
                "Add a separate account for a different Antigravity account type.",
            ));
        }
        let mut account = account.clone();
        account.identity = Some(identity);
        account.model_provider = Some(model_provider.into());
        account.model_provider_name = Some(kind_name(model_provider).into());
        account.plan = Some(
            match model_provider {
                GOOGLE_CLOUD => "Google Cloud credentials",
                _ => "API key",
            }
            .into(),
        );
        account.usage = None;
        account.exhausted = None;
        account.mark_ready();
        let vault = s.vault.clone();
        s.store
            .transaction(move |db| {
                if super::stored(db)?.iter().any(|a| {
                    a.id != account.id
                        && a.provider == Provider::Antigravity
                        && a.identity == account.identity
                }) {
                    return Err(Error::conflict(
                        "These credentials are already connected. Edit the existing account instead.",
                    ));
                }
                vault.set_in(db, &secret_id(&account.id), &credential)?;
                db.save_coding_account(&account)?;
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

    /// Removes credential copies an interrupted catalog listing or renewal left behind.
    async fn initialize(&self, s: &Service) -> Result<()> {
        super::remove_directory(&s.config.data_dir.join("antigravity-catalog")).await?;
        super::remove_directory(&s.config.data_dir.join("antigravity-accounts")).await
    }

    async fn managed(&self, _s: &Service) -> Result<bool> {
        Ok(true)
    }

    fn signs_in(&self, account: Option<&Account>) -> bool {
        account.is_none_or(|a| {
            a.model_provider
                .as_deref()
                .is_none_or(|kind| kind == GOOGLE)
        })
    }

    /// `agy acp --login` prints Google's link, then reads the pasted code from stdin.
    async fn authorize(&self, s: &Service, home: &Path, login: &Login) -> Result<()> {
        crate::antigravity::prepare_native_home(&s.config, home, None).await?;
        let env = crate::antigravity::environment(&s.config, home, None);
        let mut command = crate::process::command(
            &s.config.antigravity_bin,
            &["acp".into(), "--login".into()],
            &env,
            Some(home),
        );
        command.stdin(std::process::Stdio::piped());
        let mut child = command.spawn().map_err(|_| {
            Error::unavailable("The Antigravity CLI is not installed. Install it on the server.")
        })?;
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let mut stderr = child.stderr.take().unwrap();
        let mut output = String::new();
        let (mut a, mut b) = ([0u8; 4096], [0u8; 4096]);
        let (mut stdout_open, mut stderr_open) = (true, true);
        let deadline = tokio::time::sleep(Duration::from_secs(900));
        tokio::pin!(deadline);
        let result = loop {
            tokio::select! {
                () = login.stop.cancelled() => break Err(Error::conflict("Sign-in cancelled.")),
                () = s.shutdown.cancelled() => break Err(Error::conflict("Sign-in cancelled.")),
                () = &mut deadline => {
                    break Err(Error::timeout("Sign-in expired. Start again to get a new link."));
                }
                code = login.code() => {
                    if let Some(code) = code {
                        stdin.write_all(code.trim().as_bytes()).await?;
                        stdin.write_all(b"\n").await?;
                    }
                }
                status = child.wait() => break Ok(status?.success()),
                n = stdout.read(&mut a), if stdout_open => {
                    let n = n?;
                    stdout_open = n > 0;
                    output.push_str(&String::from_utf8_lossy(&a[..n]));
                }
                n = stderr.read(&mut b), if stderr_open => {
                    let n = n?;
                    stderr_open = n > 0;
                    output.push_str(&String::from_utf8_lossy(&b[..n]));
                }
            }
            if output.len() > 64_000 {
                break Err(Error::bad_gateway(
                    "Antigravity sign-in returned too much output.",
                ));
            }
            if let Some(url) = login_url(&output) {
                login.update(|v| {
                    v.phase = super::Phase::Authorizing;
                    v.url = Some(url);
                    v.accepts_code = true;
                });
            }
        };
        let _ = child.kill().await;
        let _ = child.wait().await;
        match result {
            // CLI errors can contain private state. Never forward them.
            Ok(true) => signed_in_token(home).await.map(|_| ()),
            Ok(false) => Err(Error::bad(SIGN_IN_FAILED)),
            Err(error) => Err(error),
        }
    }

    async fn adopt(&self, s: &Service, id: &str, home: &Path) -> Result<()> {
        let token = signed_in_token(home).await?;
        let lock = google_token_lock(id);
        let token_guard = lock.lock().await;
        let email = text(&token, "id_token_email").to_owned();
        let mut account = s.accounts.account(s, id).await?;
        let fingerprint = hex_digest(&format!("{GOOGLE}:{}", email.to_lowercase()));
        if account.identity.as_ref().is_some_and(|i| *i != fingerprint) {
            return Err(super::different_account());
        }
        account.identity = Some(fingerprint);
        account.email = Some(email);
        account.model_provider = Some(GOOGLE.into());
        account.model_provider_name = Some(kind_name(GOOGLE).into());
        account.plan = Some("Google account".into());
        account.usage = None;
        account.exhausted = None;
        account.mark_ready();
        super::claim(s, account).await?;
        s.vault
            .set(&secret_id(id), &json!({ "kind": GOOGLE, "token": token }))
            .await?;
        clear_quota(s, id);
        s.antigravity.invalidate();
        drop(token_guard);
        let _ = remove_file(&home.join(TOKEN_FILE)).await;
        Ok(())
    }

    async fn refresh(&self, s: &Service, id: &str, _models: &[String]) -> Result<()> {
        credentials(s, id).await?;
        let mut account = s.accounts.account(s, id).await?;
        account.mark_ready();
        super::save(s, &account).await
    }

    /// A Google account is also checked periodically: renewing its token is how a revoked
    /// sign-in is found before a run needs it.
    async fn due(&self, _s: &Service, account: &Account, attempted: i64) -> Result<bool> {
        let google = account.model_provider.as_deref() == Some(GOOGLE);
        Ok((google || account.exhausted.is_some()) && now() - attempted >= self.fresh_for())
    }

    fn fresh_for(&self) -> i64 {
        300_000
    }

    fn requires_usage(&self) -> bool {
        false
    }

    async fn supports(&self, s: &Service, id: &str, model: &str, _speed: &str) -> Result<bool> {
        if model.is_empty() {
            return Ok(true);
        }
        let account = s.accounts.account(s, id).await?;
        let Some(kind) = account.model_provider.as_deref() else {
            return Ok(false);
        };
        Ok(s.antigravity.offers(kind, model))
    }

    async fn warm(&self, s: &Service, _model: &str) -> Result<()> {
        // Without an inventory no account supports a model yet, so the run waits and retries.
        static FAILED_AT: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(0);
        let failed_at = FAILED_AT.load(std::sync::atomic::Ordering::Relaxed);
        if now() - failed_at >= 30_000
            && let Err(error) = s.antigravity.models(s).await
        {
            FAILED_AT.store(now(), std::sync::atomic::Ordering::Relaxed);
            tracing::warn!(error = %error.message, "Antigravity model catalog unavailable");
        }
        Ok(())
    }

    fn ordered(&self) -> bool {
        true
    }

    fn home(&self, s: &Service, run_id: &str) -> PathBuf {
        s.config
            .data_dir
            .join("runs")
            .join(run_id)
            .join("home/.antigravity")
    }

    async fn prepare(&self, _s: &Service, _id: &str, home: &Path) -> Result<()> {
        private_dir(home).await
    }

    async fn clear(&self, home: &Path) -> Result<()> {
        remove_file(&home.join(ADC_FILE)).await?;
        remove_file(&home.join(TOKEN_FILE)).await?;
        let native = home.to_owned();
        tokio::task::spawn_blocking(move || crate::antigravity::remove_credentials(&native))
            .await
            .map_err(Error::internal)?;
        // Side-question copies and a plan turn's home may hold the run's credentials.
        // A plan turn's home only links the conversations, which stay in place.
        super::remove_directory(&home.join(crate::antigravity::SIDE_QUESTIONS)).await?;
        super::remove_directory(&home.join(crate::antigravity::PLAN_HOME)).await
    }

    async fn recover(&self, s: &Service, run_id: &str) -> Result<()> {
        self.clear(&self.home(s, run_id)).await
    }

    async fn access(
        &self,
        s: &Service,
        lease: &Lease,
        _request: &broker::Request,
    ) -> Result<Value> {
        credentials_with_status(s, &lease.account_id).await
    }

    async fn redactions(&self, s: &Service, id: &str) -> Result<Vec<String>> {
        Ok(secrets(&stored_credentials(s, id).await?))
    }

    async fn forget(&self, s: &Service, id: &str) -> Result<()> {
        s.vault.delete(&secret_id(id)).await?;
        clear_quota(s, id);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_snapshot_goes_stale_when_a_sampled_reset_passes() {
        let checked = 1_800_000_000_000;
        let reset = checked / 1000 + 60;
        let mut quota = QuotaReads::default();
        quota.readings.insert(
            "account".into(),
            Some(AntigravityQuota {
                checked_at: Some(checked),
                windows: vec![AntigravityQuotaWindow {
                    id: "group-weekly".into(),
                    label: "Weekly · Group".into(),
                    remaining_percent: 0.0,
                    resets_at: Some(reset),
                }],
                ..AntigravityQuota::default()
            }),
        );
        assert!(!quota.snapshot("account", reset * 1000 - 1).unwrap().stale);
        assert!(quota.snapshot("account", reset * 1000).unwrap().stale);
    }

    fn service_account() -> Value {
        json!({
            "type": "service_account",
            "project_id": "synthetic-project",
            "private_key": "-----BEGIN PRIVATE KEY-----\nsynthetic\n-----END PRIVATE KEY-----\n",
            "client_email": "agent@synthetic-project.iam.gserviceaccount.com",
        })
    }

    #[test]
    fn sign_in_links_must_be_google_oauth_pages() {
        let output = "Open this link in a browser to log in with Google:\n\n  https://accounts.google.com/o/oauth2/auth?client_id=x&state=y\n";
        assert_eq!(
            login_url(output).unwrap(),
            "https://accounts.google.com/o/oauth2/auth?client_id=x&state=y"
        );
        assert!(login_url("https://accounts.example.com/o/oauth2/auth").is_none());
        assert!(login_url("https://accounts.google.com/signin").is_none());
    }

    #[test]
    fn google_accounts_sign_in_and_key_accounts_do_not() {
        let driver = Antigravity;
        let mut account = Account::new(
            Provider::Antigravity,
            "a",
            super::super::AccountState::Pending,
        );
        assert!(driver.signs_in(None));
        assert!(driver.signs_in(Some(&account)));
        account.model_provider = Some(GOOGLE.into());
        assert!(driver.signs_in(Some(&account)));
        account.model_provider = Some(GEMINI.into());
        assert!(!driver.signs_in(Some(&account)));
    }

    #[test]
    fn access_tokens_and_refresh_tokens_are_redacted() {
        let google = json!({ "kind": GOOGLE, "token": { "token": { "access_token": "ya29.a", "refresh_token": "1//r" } } });
        assert_eq!(secrets(&google), ["ya29.a", "1//r"]);
        // A delivered Google Cloud key is redacted raw, JSON-escaped and line by line.
        let key = "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASC\n-----END PRIVATE KEY-----\n";
        let cloud = json!({ "kind": GOOGLE_CLOUD, "credentials": { "private_key": key } });
        let values = delivered_redactions(&cloud);
        assert!(values.contains(&key.to_owned()));
        assert!(values.iter().any(|v| v.contains("\\n")));
        assert!(values.contains(&"MIIEvQIBADANBgkqhkiG9w0BAQEFAASC".to_owned()));
        assert!(delivered_redactions(&json!({ "accessToken": "codex" })).is_empty());
    }

    #[test]
    fn gemini_keys_are_single_tokens() {
        let (stored, identity) = credential(GEMINI, " synthetic-key ").unwrap();
        assert_eq!(stored, json!({ "kind": "gemini", "key": "synthetic-key" }));
        assert_eq!(identity, credential_identity(GEMINI, "synthetic-key"));
        assert!(credential(GEMINI, "").is_err());
        assert!(credential(GEMINI, "two words").is_err());
        assert!(credential("openai", "key").is_err());
    }

    fn credential_identity(kind: &str, secret: &str) -> String {
        hex_digest(&format!("{kind}:{secret}"))
    }

    #[test]
    fn google_cloud_credentials_need_a_credential_file_project_and_region() {
        let pasted = json!({ "credentials": service_account(), "location": "us-central1" });
        let (stored, _) = credential(GOOGLE_CLOUD, &pasted.to_string()).unwrap();
        assert_eq!(stored["project"], "synthetic-project");
        assert_eq!(stored["location"], "us-central1");
        assert_eq!(stored["credentials"]["type"], "service_account");

        let user = json!({
            "credentials": {
                "type": "authorized_user",
                "client_id": "id",
                "client_secret": "secret",
                "refresh_token": "refresh",
                "quota_project_id": "quota-project",
            },
        });
        let (stored, _) = credential(GOOGLE_CLOUD, &user.to_string()).unwrap();
        assert_eq!(stored["project"], "quota-project");
        assert_eq!(stored["location"], "global");
        assert_eq!(secrets(&stored), ["refresh", "secret"]);

        for invalid in [
            "not json".to_owned(),
            json!({ "credentials": { "type": "external_account" } }).to_string(),
            json!({ "credentials": service_account(), "location": "Bad Region" }).to_string(),
            json!({ "credentials": { "type": "authorized_user", "client_id": "id", "refresh_token": "r" } }).to_string(),
        ] {
            assert!(credential(GOOGLE_CLOUD, &invalid).is_err(), "{invalid}");
        }
    }
}
