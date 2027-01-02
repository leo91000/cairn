//! Grok Build owns device login and token rotation. Only the manager runs these
//! commands. The execution broker hands out the current access credential alone.
use super::{Account, Login, Phase, SIGN_IN_MS, acp::secret_id};
use crate::{
    auth::hex_digest,
    coding_agent::catalog::{self, GROK},
    error::{Error, Result},
    service::Service,
    skills::{atomic_write, private_dir},
    validation::text,
};
use serde_json::{Value, json};
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::Command,
};

fn failed() -> Error {
    Error::bad("Grok Build could not verify this account. Sign in again in Connections.")
}

fn challenge(output: &str) -> Option<(String, String)> {
    let url = output.lines().map(str::trim).find_map(|line| {
        let url = reqwest::Url::parse(line).ok()?;
        (url.scheme() == "https"
            && matches!(url.host_str(), Some("accounts.x.ai" | "auth.x.ai"))
            && url.username().is_empty()
            && url.password().is_none()
            && url.port().is_none())
        .then(|| url.to_string())
    })?;
    let code = output.lines().map(str::trim).find(|line| {
        (6..=32).contains(&line.len())
            && line
                .bytes()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'-')
    })?;
    Some((url, code.to_owned()))
}

async fn command(s: &Service, home: &Path) -> Result<Command> {
    let program = catalog::grok_program(s, home).await?;
    let mut command = Command::new(program);
    command
        .current_dir(home)
        .env_clear()
        .env("HOME", home)
        .env("PATH", "/usr/bin:/bin")
        .env("GROK_AUTH_PATH", home.join("auth.json"))
        .env("GROK_DISABLE_AUTOUPDATER", "1")
        .env("GROK_TELEMETRY_ENABLED", "false")
        .env("GROK_TELEMETRY_TRACE_UPLOAD", "false")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    Ok(command)
}

pub(super) async fn authorize(s: &Service, home: &Path, login: &Login) -> Result<()> {
    // Retries use the same account directory but never a previous login file.
    let attempt = tempfile::tempdir_in(home)?;
    let run = async {
        let mut child = command(s, attempt.path())
            .await?
            .args(["login", "--device-auth"])
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| failed())?;
        let mut stderr = BufReader::new(child.stderr.take().ok_or_else(failed)?.take(65_537));
        let mut output = String::new();
        while stderr.read_line(&mut output).await.map_err(|_| failed())? > 0 {
            if output.len() > 65_536 {
                return Err(failed());
            }
            if let Some((url, code)) = challenge(&output) {
                login.update(|view| {
                    view.phase = Phase::Authorizing;
                    view.url = Some(url);
                    view.code = Some(code);
                });
            }
        }
        if !child.wait().await.map_err(|_| failed())?.success() {
            return Err(failed());
        }
        let auth = read(attempt.path()).await?;
        atomic_write(&home.join("auth.json"), &serde_json::to_vec(&auth)?).await
    };

    tokio::select! {
        () = login.stop.cancelled() => Err(Error::conflict("Sign-in cancelled.")),
        () = s.shutdown.cancelled() => Err(Error::conflict("Sign-in cancelled.")),
        () = tokio::time::sleep(Duration::from_millis(SIGN_IN_MS as u64)) => {
            Err(Error::timeout("Grok sign-in expired. Start again for a new code."))
        }
        result = run => result,
    }
}

async fn read(home: &Path) -> Result<Value> {
    let file = tokio::fs::File::open(home.join("auth.json"))
        .await
        .map_err(|_| failed())?;
    let mut bytes = Vec::new();
    file.take(65_537)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| failed())?;
    if bytes.len() > 65_536 {
        return Err(failed());
    }
    serde_json::from_slice(&bytes).map_err(|_| failed())
}

struct Session<'a> {
    scope: &'a str,
    token: &'a Value,
    identity: String,
    expires: i64,
}

fn session(auth: &Value) -> Result<Session<'_>> {
    let entries = auth
        .as_object()
        .filter(|v| v.len() == 1)
        .ok_or_else(failed)?;
    let (scope, token) = entries.iter().next().ok_or_else(failed)?;
    let user = text(token, "user_id");
    if !scope.starts_with("https://auth.x.ai::")
        || token["auth_mode"] != "oidc"
        || token["oidc_issuer"] != "https://auth.x.ai"
        || user.is_empty()
        || text(token, "key").is_empty()
        || text(token, "refresh_token").is_empty()
    {
        return Err(failed());
    }
    let expires = chrono::DateTime::parse_from_rfc3339(text(token, "expires_at"))
        .map_err(|_| failed())?
        .timestamp_millis();
    let identity = hex_digest(&format!("grok:{user}:{}", text(token, "team_id")));
    Ok(Session {
        scope,
        token,
        identity,
        expires,
    })
}

pub(super) async fn adopt(s: &Service, id: &str, home: &Path) -> Result<()> {
    let profile = catalog::authorized(s, GROK).await?;
    let auth = read(home).await?;
    let signed = session(&auth)?;
    let mut account = s.accounts.account(s, id).await?;
    if signed.expires <= crate::config::now() {
        return Err(failed());
    }
    if account.provider != crate::provider::Provider::Acp
        || account.model_provider.as_deref().is_some_and(|p| p != GROK)
        || account
            .identity
            .as_ref()
            .is_some_and(|i| *i != signed.identity)
    {
        return Err(super::different_account());
    }
    account.identity = Some(signed.identity);
    account.model_provider = Some(profile.id);
    account.model_provider_name = Some(profile.name);
    account.plan = Some("Grok account".into());
    account.exhausted = None;
    account.mark_ready();

    let vault = s.vault.clone();
    s.store
        .transaction(move |db| {
            if db.coding_accounts()?.iter().any(|a| {
                a.id != account.id
                    && a.provider == account.provider
                    && a.identity == account.identity
            }) {
                return Err(Error::conflict("This Grok account is already connected."));
            }
            vault.set_in(db, &secret_id(&account.id), &auth)?;
            db.save_coding_account(&account)
        })
        .await
}

pub(super) fn redactions(auth: &Value) -> Result<Vec<String>> {
    let signed = session(auth)?;
    Ok(["key", "refresh_token"]
        .map(|field| text(signed.token, field).to_owned())
        .into())
}

// The account lock serializes rotation with every other lease and reconnection.
// Capture a rotated file even if the subsequent model listing failed.
pub(super) async fn access(s: &Service, account: &Account, mut auth: Value) -> Result<Value> {
    let signed = session(&auth)?;
    if account.identity.as_ref() != Some(&signed.identity) {
        return Err(failed());
    }
    if signed.expires <= crate::config::now() + 300_000 {
        let root = s.config.data_dir.join("grok-refresh");
        private_dir(&root).await?;
        let dir = tempfile::tempdir_in(root)?;
        let mut cli = command(s, dir.path()).await?;
        atomic_write(&dir.path().join("auth.json"), &serde_json::to_vec(&auth)?).await?;
        let mut child = cli.arg("models").spawn().map_err(|_| failed())?;
        if tokio::time::timeout(Duration::from_secs(20), child.wait())
            .await
            .is_err()
        {
            let _ = child.kill().await;
        }
        let renewed = read(dir.path()).await?;
        if session(&renewed)?.identity != signed.identity {
            return Err(failed());
        }
        s.vault.set(&secret_id(&account.id), &renewed).await?;
        auth = renewed;
    }
    let signed = session(&auth)?;
    // Fail closed on unsuccessful renewal. A cold start can spend up to
    // two minutes fetching the archive before the worker opens the session.
    if signed.expires <= crate::config::now() + 300_000 {
        return Err(failed());
    }
    Ok(json!({
        "modelProvider": GROK,
        "instance": account.id,
        "scope": signed.scope,
        "user": signed.token["user_id"],
        "key": signed.token["key"],
        "expires": signed.token["expires_at"],
        "created": signed.token["create_time"],
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        accounts::{Lease, broker, output_redactions::History},
        config::Config,
        provider::Provider,
    };

    #[test]
    fn only_a_complete_grok_challenge_is_shown() {
        let prompt = "To sign in, open this URL in your browser:\n  https://accounts.x.ai/device\nConfirm this code in your browser:\n  ABCD-1234\n";
        assert_eq!(challenge(prompt).unwrap().1, "ABCD-1234");
        for host in [
            "accounts.x.ai.example.org",
            "accounts.x.ai@localhost",
            "localhost",
        ] {
            assert!(challenge(&prompt.replace("accounts.x.ai", host)).is_none());
        }
        assert!(challenge(&prompt.replace("ABCD-1234", "")).is_none());
    }

    #[tokio::test]
    async fn subscription_is_bound_to_its_identity_and_never_leases_refresh_credentials() {
        let root = tempfile::tempdir().unwrap();
        let s = Service::new(Config::for_test(root.path())).await.unwrap();
        s.accounts.initialize(&s).await.unwrap();
        let provider = Provider::Acp;
        let driver = provider.driver();
        let account = s.accounts.create(&s, provider, "Personal").await.unwrap();
        let id = &account.id;
        let file = root.path().join("auth.json");
        let auth = |user: &str| {
            json!({
                "https://auth.x.ai::fixture": {
                    "auth_mode": "oidc",
                    "oidc_issuer": "https://auth.x.ai",
                    "user_id": user,
                    "create_time": "2026-01-01T00:00:00Z",
                    "expires_at": "2099-01-01T00:00:00Z",
                    "key": "synthetic-access",
                    "refresh_token": "synthetic-refresh",
                }
            })
        };
        tokio::fs::write(&file, auth("one").to_string())
            .await
            .unwrap();
        adopt(&s, id, root.path()).await.unwrap();
        let saved = s.accounts.account(&s, id).await.unwrap();
        assert!(driver.signs_in(Some(&saved)));
        assert!(
            driver
                .connect_api_key(&s, &saved, GROK, "key")
                .await
                .is_err()
        );
        let duplicate = s.accounts.create(&s, provider, "Duplicate").await.unwrap();
        assert!(adopt(&s, &duplicate.id, root.path()).await.is_err());
        tokio::fs::write(&file, auth("two").to_string())
            .await
            .unwrap();
        assert!(adopt(&s, id, root.path()).await.is_err());
        let lease = Lease {
            account_id: id.clone(),
            provider,
            run_id: crate::config::id(),
            model: format!("{id}/grok-build[default]"),
            home: root.path().to_owned(),
        };
        let saved = lease.clone();
        s.store
            .transaction(move |db| db.reserve_account_lease(&saved))
            .await
            .unwrap();
        let history = History::default();
        let observation = s
            .accounts
            .observe_output_credentials(&s, &lease, "attempt", history.clone())
            .await
            .unwrap()
            .unwrap();
        let mut rotated = auth("one");
        rotated["https://auth.x.ai::fixture"]["key"] = "synthetic-rotated".into();
        s.vault.set(&secret_id(id), &rotated).await.unwrap();
        let socket = broker::serve_observed(&s, &lease, observation.handle())
            .await
            .unwrap();
        let request = broker::Request::default();
        let response = broker::request(
            &broker::socket(&lease.home),
            &request,
            Duration::from_secs(5),
        )
        .await
        .unwrap();
        assert_eq!(response["key"], "synthetic-rotated");
        assert!(history.snapshot().contains(&"synthetic-rotated".to_owned()));
        drop(socket);
        s.vault.set(&secret_id(id), &auth("one")).await.unwrap();
        let delivered = driver.access(&s, &lease, &request).await.unwrap();
        assert_eq!(delivered["key"], "synthetic-access");
        assert_eq!(delivered["user"], "one");
        assert!(!delivered.to_string().contains("synthetic-refresh"));
        assert!(
            !serde_json::to_string(&s.accounts.list(&s).await.unwrap())
                .unwrap()
                .contains("synthetic-")
        );

        let model = provider.adapter().model_catalog(&s).await.unwrap();
        assert_eq!(model["models"][0]["model"], lease.model);
        tokio::fs::write(s.config.data_dir.join("acp-policy.json"), r#"{"allow":[]}"#)
            .await
            .unwrap();
        assert!(driver.access(&s, &lease, &request).await.is_err());
    }
}
