//! Each connected account is one instance of one immutable ACP revision.
//! The pool can wait for a free slot but cannot select another account.
use super::{Account, Driver, Lease, Login, broker};
use crate::{
    auth::hex_digest,
    coding_agent::catalog,
    error::{Error, Result},
    provider::Provider,
    service::Service,
    skills::private_dir,
};
use serde_json::{Value, json};
use std::path::Path;

pub(super) struct Acp;

pub(super) fn secret_id(id: &str) -> String {
    format!("acp-account:{id}")
}

async fn credentials(s: &Service, id: &str) -> Result<Value> {
    s.vault
        .get(&secret_id(id))
        .await?
        .ok_or_else(|| Error::bad("Reconnect this ACP instance in Connections."))
}

#[async_trait::async_trait]
impl Driver for Acp {
    fn accepts_api_keys(&self) -> bool {
        true
    }

    fn signs_in(&self, account: Option<&Account>) -> bool {
        account.is_some_and(|a| {
            a.model_provider
                .as_deref()
                .is_none_or(|id| id == catalog::GROK)
        })
    }

    async fn api_key_providers(&self, s: &Service) -> Result<Value> {
        Ok(Value::Array(
            catalog::profiles(s)
                .await?
                .into_iter()
                .map(|p| {
                    json!({
                        "id":p.id,
                        "name":p.name,
                    })
                })
                .collect(),
        ))
    }

    async fn connect_api_key(
        &self,
        s: &Service,
        account: &Account,
        model_provider: &str,
        api_key: &str,
    ) -> Result<()> {
        if model_provider == catalog::GROK
            || account.model_provider.as_deref() == Some(catalog::GROK)
        {
            return Err(Error::bad("Grok Build requires account sign-in."));
        }
        if api_key.is_empty()
            || api_key.len() > 8192
            || !api_key.bytes().all(|c| c.is_ascii_graphic())
        {
            return Err(Error::bad("Enter a valid ACP API key."));
        }
        if account
            .model_provider
            .as_deref()
            .is_some_and(|p| p != model_provider)
        {
            return Err(Error::bad(
                "Connect a separate ACP instance for a different profile or version.",
            ));
        }
        let profile = catalog::authorized(s, model_provider).await?;
        let mut account = account.clone();
        account.identity = Some(hex_digest(&format!("{model_provider}:{api_key}")));
        account.model_provider = Some(profile.id);
        account.model_provider_name = Some(profile.name);
        account.plan = Some("API key".into());
        let credential = json!({
            "modelProvider":model_provider,
            "instance":account.id,
            "key":api_key,
        });
        super::save_api_key(
            s,
            account,
            Provider::Acp,
            secret_id,
            credential,
            "This key already has an instance of this ACP profile.",
        )
        .await
    }

    async fn initialize(&self, s: &Service) -> Result<()> {
        super::remove_directory(&s.config.data_dir.join("grok-refresh")).await
    }

    async fn managed(&self, _s: &Service) -> Result<bool> {
        Ok(true)
    }

    async fn authorize(&self, s: &Service, home: &Path, login: &Login) -> Result<()> {
        super::grok::authorize(s, home, login).await
    }

    async fn adopt(&self, s: &Service, id: &str, home: &Path) -> Result<()> {
        super::grok::adopt(s, id, home).await
    }

    async fn refresh(&self, s: &Service, id: &str, _models: &[String]) -> Result<()> {
        let mut account = s.accounts.account(s, id).await?;
        catalog::authorized(s, account.model_provider.as_deref().unwrap_or_default()).await?;
        let auth = credentials(s, id).await?;
        if self.signs_in(Some(&account)) {
            super::grok::access(s, &account, auth).await?;
        }
        account.mark_ready();
        s.store.save_coding_account(&account).await
    }

    async fn due(&self, _s: &Service, _account: &Account, _attempted: i64) -> Result<bool> {
        Ok(false)
    }

    fn fresh_for(&self) -> i64 {
        300_000
    }

    fn requires_usage(&self) -> bool {
        false
    }

    async fn supports(&self, s: &Service, id: &str, model: &str, speed: &str) -> Result<bool> {
        if !speed.is_empty() {
            return Ok(false);
        }
        let Ok((instance, native)) = catalog::selection(model) else {
            return Ok(false);
        };
        if instance != id {
            return Ok(false);
        }
        let account = s.accounts.account(s, id).await?;
        let profile =
            catalog::authorized(s, account.model_provider.as_deref().unwrap_or_default()).await?;
        Ok(profile.models.iter().any(|m| m == native))
    }

    async fn prepare(&self, _s: &Service, _id: &str, home: &Path) -> Result<()> {
        private_dir(home).await
    }

    async fn clear(&self, _home: &Path) -> Result<()> {
        Ok(())
    }

    async fn access(
        &self,
        s: &Service,
        lease: &Lease,
        _request: &broker::Request,
    ) -> Result<Value> {
        let id = &lease.account_id;
        let account = s.accounts.account(s, id).await?;
        let (instance, native) = catalog::selection(&lease.model)?;
        if instance != id || !account.is_active() || account.provider != Provider::Acp {
            return Err(catalog::invalid_selection());
        }
        let profile =
            catalog::authorized(s, account.model_provider.as_deref().unwrap_or_default()).await?;
        if !profile.models.iter().any(|m| m == native) {
            return Err(catalog::invalid_selection());
        }
        let auth = credentials(s, id).await?;
        if profile.id == catalog::GROK {
            return super::grok::access(s, &account, auth).await;
        }
        profile.credentials(auth).await
    }

    async fn redactions(&self, s: &Service, id: &str) -> Result<Vec<String>> {
        let auth = credentials(s, id).await?;
        if let Some(key) = auth["key"].as_str() {
            return Ok(vec![key.into()]);
        }
        super::grok::redactions(&auth)
    }

    async fn forget(&self, s: &Service, id: &str) -> Result<()> {
        s.vault.delete(&secret_id(id)).await
    }
}
