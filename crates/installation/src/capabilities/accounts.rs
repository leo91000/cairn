//! Coding-agent account policies and transport adapters.
use super::{ResumeContext, decode};
use crate::{
    error::{Error, Result},
    http::Input,
    service::Service,
    validation::uuid,
};
use cairn_contracts::*;
use serde_json::{Value, json};
use std::sync::Arc;

const ACCOUNT_DESCRIPTION: &str = "For ACP, list owner-authorized profile revisions and use the exact instance/model ID from list_models with YOLO on Linux x86-64. All profiles support Firecracker. Only Grok Build also supports native nodes. Only human owners can connect credentials or sign in to a Grok subscription. Read model catalogs (including reasoning levels, routes and Codex service tiers), connection progress, account metadata and usage, or manage account settings/order with account policies. Refreshing credentials/usage, connecting, replacing credentials, submitting codes, cancelling sign-in and deleting credentials require an authenticated human owner; an installation grant is not human proof. Agents never receive sign-in challenges or credentials.";

crate::capabilities::operations! {
    AccountOperation, AccountOperationId, ACCOUNT_OPERATIONS, account_operation;
    ListModels = "list_models", "read" [outside], ListModelsInput => ModelCatalog,
        "List the models a coding agent offers on its enabled accounts: reasoning levels and, for Codex, the speeds (service tiers) each model offers with Codex's own description of their usage. Use a serviceTiers id, or \"standard\", as an agent or message speed. A tier marked limited is not confirmed by every account able to run the model; runs that ask for it prefer an account that confirms it. Before each turn attempt the run checks the tier against its Codex process model list and records a status event when the outcome changes: speed.applied is standard when the turn runs at Standard, speed.confirmed when the Codex process and the account's recent catalog both list the tier and the turn asks for it, speed.unconfirmed when it cannot be confirmed for the account and model (a model list could not be read or does not name the model exactly, or the account's catalog is unknown or older than 30 minutes).";
    GetCodingAgentAccountSignIn = "get_coding_agent_account_sign_in", "read" [outside], ListAccountsInput => AccountSignInProgressOutput,
        "Read account identity, provider, state and phase of a sign-in already started by the human owner. Never returns its challenge URL, code, credentials or errors containing provider details.";
    ListCodingAgentAccountProviders = "list_coding_agent_account_providers", "read" [outside], AccountProviderInput => AccountProvidersOutput,
        ACCOUNT_DESCRIPTION;
    ListCodingAgentAccounts = "list_coding_agent_accounts", "read" [outside], ListAccountsInput => CodingAgentAccounts,
        ACCOUNT_DESCRIPTION;
    ReplaceCodingAgentAccount = "replace_coding_agent_account", "manage" [outside], ReplaceAccountInput => CodingAgentAccount,
        ACCOUNT_DESCRIPTION;
    OrderCodingAgentAccounts = "order_coding_agent_accounts", "manage" [outside], OrderAccountsInput => OrderAccountsOutput,
        ACCOUNT_DESCRIPTION;
    RefreshCodingAgentAccounts = "refresh_coding_agent_accounts", "manage" [outside], ListAccountsInput => RefreshAccountsOutput,
        ACCOUNT_DESCRIPTION;
    ConnectCodingAgentAccount = "connect_coding_agent_account", "manage" [outside], ConnectAccountInput => ConnectAccountOutput,
        ACCOUNT_DESCRIPTION;
    ReconnectCodingAgentAccount = "reconnect_coding_agent_account", "manage" [outside], AccountInput => ConnectAccountOutput,
        ACCOUNT_DESCRIPTION;
    ReplaceCodingAgentAccountKey = "replace_coding_agent_account_key", "manage" [outside], ReplaceAccountKeyInput => ConnectAccountOutput,
        ACCOUNT_DESCRIPTION;
    SubmitCodingAgentAccountCode = "submit_coding_agent_account_code", "manage" [outside], AccountCodeInput => AccountMutationOutput,
        ACCOUNT_DESCRIPTION;
    CancelCodingAgentAccountSignIn = "cancel_coding_agent_account_sign_in", "manage" [outside], ListAccountsInput => AccountMutationOutput,
        ACCOUNT_DESCRIPTION;
    DeleteCodingAgentAccount = "delete_coding_agent_account", "manage" [outside], AccountInput => AccountMutationOutput,
        ACCOUNT_DESCRIPTION;
}

impl AccountOperation {
    fn annotations(&self) -> Value {
        crate::capabilities::standard_annotations(self.scope == "read")
    }

    pub(crate) async fn invoke(
        &self,
        s: &Arc<Service>,
        input: Value,
        context: ResumeContext,
    ) -> Result<Value> {
        context.require_scope(self.scope)?;
        let (human, public_credential) = match &context {
            ResumeContext::Human(_) => (true, None),
            ResumeContext::Public(_, credential) => (false, credential.clone()),
            ResumeContext::Installation(_) => (false, None),
        };
        if matches!(context, ResumeContext::Public(..))
            && matches!(
                self.id,
                AccountOperationId::ReplaceCodingAgentAccount
                    | AccountOperationId::OrderCodingAgentAccounts
            )
            && public_credential.is_none()
        {
            return Err(Error::unauthorized(
                "A current public MCP authorization is required.",
            ));
        }
        let (_, authorize) = context.management(s, self.scope).await?;
        let before = authorize.clone();
        s.store.read(move |db| before.authorize(db)).await?;
        // A manual poll may refresh credentials and redeem a banked reset.
        // Preserve the human owner policy before entering any Driver or lock wait.
        if !human && self.id == AccountOperationId::RefreshCodingAgentAccounts {
            let _: ListAccountsInput = decode(input)?;
            return Ok(serde_json::to_value(RefreshAccountsOutput::HumanRequired {
                message: "An authenticated installation owner must refresh accounts in Connections. Agents can read the latest available usage.".into(),
                path: "/connections".into(),
            })?);
        }
        s.accounts.initialize(s).await?;
        authorize.recheck().await?;
        let result = match self.id {
            AccountOperationId::ListModels => {
                let input: ListModelsInput = decode(input)?;
                let provider: crate::provider::Provider = input.provider.into();
                let mut catalog: ModelCatalog = serde_json::from_value(
                    crate::coding_agent::read_model_catalog(
                        s,
                        provider,
                        input.availability_only.unwrap_or(false),
                    )
                    .await?,
                )
                .map_err(|_| {
                    Error::bad_gateway("The coding agent returned an invalid model catalog.")
                })?;
                catalog.native_defaults = Some(
                    s.store
                        .read(move |db| {
                            crate::coding_agent_configuration::installation_preferences(
                                db, provider,
                            )
                        })
                        .await?,
                );
                catalog.native_defaults = catalog.native_defaults.filter(|defaults| {
                    *defaults != cairn_contracts::CodingAgentPreferences::default()
                });
                serde_json::to_value(catalog)?
            }
            AccountOperationId::GetCodingAgentAccountSignIn => {
                let _: ListAccountsInput = decode(input)?;
                let sign_in = s
                    .accounts
                    .sign_in()
                    .await
                    .map(|sign_in| AccountSignInProgress {
                        account_id: sign_in.account_id,
                        provider: sign_in.provider,
                        state: sign_in.state,
                        phase: sign_in.phase,
                    });
                serde_json::to_value(AccountSignInProgressOutput { sign_in })?
            }
            AccountOperationId::ListCodingAgentAccountProviders => {
                let input: AccountProviderInput = decode(input)?;
                let provider: crate::provider::Provider = input.provider.into();
                let output = if provider.driver().accepts_api_keys() {
                    AccountProvidersOutput::Available {
                        providers: decode(provider.driver().api_key_providers(s).await?)?,
                    }
                } else {
                    AccountProvidersOutput::Unsupported {
                        provider: input.provider,
                        capability: "apiKey".into(),
                        message: "This coding agent does not accept API keys.".into(),
                    }
                };
                serde_json::to_value(output)?
            }
            AccountOperationId::ListCodingAgentAccounts
            | AccountOperationId::RefreshCodingAgentAccounts => {
                let _: ListAccountsInput = decode(input)?;
                if self.id == AccountOperationId::RefreshCodingAgentAccounts {
                    s.accounts.poll(s, false).await?;
                }
                let mut result = s.accounts.overview(s).await?;
                if !human {
                    result.sign_in = None;
                }
                if self.id == AccountOperationId::RefreshCodingAgentAccounts {
                    authorize.recheck().await?;
                    crate::accounts::antigravity::schedule_quota_refresh(s);
                    serde_json::to_value(RefreshAccountsOutput::Refreshed { overview: result })?
                } else {
                    serde_json::to_value(result)?
                }
            }
            AccountOperationId::ReplaceCodingAgentAccount => {
                let input: ReplaceAccountInput = decode(input)?;
                uuid(&input.account_id)?;
                serde_json::to_value(
                    s.accounts
                        .update_live(
                            s,
                            &input.account_id,
                            &input.revision,
                            &input.settings,
                            public_credential.as_deref(),
                            authorize.clone(),
                        )
                        .await?,
                )?
            }
            AccountOperationId::OrderCodingAgentAccounts => {
                let input: OrderAccountsInput = decode(input)?;
                for id in &input.ids {
                    uuid(id)?;
                }
                let provider: crate::provider::Provider = input.provider.into();
                if !provider.driver().ordered() {
                    return Ok(serde_json::to_value(OrderAccountsOutput::Unsupported {
                        provider: input.provider,
                        capability: "order".into(),
                        message: "This coding agent does not order its accounts.".into(),
                    })?);
                }
                let mut result = s
                    .accounts
                    .reorder_live(
                        s,
                        input.provider.into(),
                        &input.ids,
                        public_credential.as_deref(),
                        authorize.clone(),
                    )
                    .await?;
                if !human {
                    result.sign_in = None;
                }
                serde_json::to_value(OrderAccountsOutput::Ordered { overview: result })?
            }
            // No CLI, vault, account creation or challenge read before the human proof.
            AccountOperationId::ConnectCodingAgentAccount => {
                let input: ConnectAccountInput = decode(input)?;
                let provider: crate::provider::Provider = input.provider.into();
                let accepts_keys = provider.driver().accepts_api_keys();
                let with_key = input.api_key.is_some() || input.model_provider.is_some();
                serde_json::to_value(if !human {
                    owner_connects()
                } else if provider == crate::provider::Provider::Acp
                    && input.model_provider.as_deref() == Some(crate::coding_agent::catalog::GROK)
                    && input.api_key.is_none()
                {
                    crate::coding_agent::catalog::authorized(s, crate::coding_agent::catalog::GROK)
                        .await?;
                    ConnectAccountOutput::SignIn {
                        sign_in: s.accounts.add(s, provider, &input.name).await?,
                    }
                } else if !accepts_keys && with_key {
                    ConnectAccountOutput::Unsupported {
                        provider: input.provider,
                        capability: "apiKey".into(),
                        message: "This coding agent does not accept API keys.".into(),
                    }
                } else if accepts_keys && (with_key || !provider.driver().signs_in(None)) {
                    ConnectAccountOutput::Connected {
                        account: Box::new(
                            s.accounts
                                .connect_api_key(
                                    s,
                                    provider,
                                    &input.name,
                                    input.model_provider.as_deref().unwrap_or(""),
                                    input.api_key.as_deref().unwrap_or(""),
                                    None,
                                )
                                .await?,
                        ),
                    }
                } else {
                    ConnectAccountOutput::SignIn {
                        sign_in: s.accounts.add(s, provider, &input.name).await?,
                    }
                })?
            }
            AccountOperationId::ReconnectCodingAgentAccount => {
                let input: AccountInput = decode(input)?;
                uuid(&input.account_id)?;
                serde_json::to_value(if !human {
                    owner_connects()
                } else {
                    let account = s.accounts.account(s, &input.account_id).await?;
                    if account.provider.driver().signs_in(Some(&account)) {
                        ConnectAccountOutput::SignIn {
                            sign_in: s.accounts.reconnect(s, &input.account_id).await?,
                        }
                    } else {
                        ConnectAccountOutput::Unsupported {
                            provider: account.provider.into(),
                            capability: "signIn".into(),
                            message:
                                "Reconnect this coding agent by replacing its provider API key."
                                    .into(),
                        }
                    }
                })?
            }
            AccountOperationId::ReplaceCodingAgentAccountKey => {
                let input: ReplaceAccountKeyInput = decode(input)?;
                uuid(&input.account_id)?;
                serde_json::to_value(if !human {
                    owner_connects()
                } else {
                    let account = s.accounts.account(s, &input.account_id).await?;
                    let driver = account.provider.driver();
                    if !driver.accepts_api_keys() || driver.signs_in(Some(&account)) {
                        ConnectAccountOutput::Unsupported {
                            provider: account.provider.into(),
                            capability: "apiKey".into(),
                            message: "This coding agent does not accept API keys.".into(),
                        }
                    } else {
                        ConnectAccountOutput::Connected {
                            account: Box::new(
                                s.accounts
                                    .connect_api_key(
                                        s,
                                        account.provider,
                                        &account.name,
                                        &input.model_provider,
                                        &input.api_key,
                                        Some(&input.account_id),
                                    )
                                    .await?,
                            ),
                        }
                    }
                })?
            }
            AccountOperationId::SubmitCodingAgentAccountCode => {
                let input: AccountCodeInput = decode(input)?;
                if !human {
                    return owner_manages();
                }
                let code = input.code.trim();
                if code.is_empty() || code.len() > 4096 || code.chars().any(char::is_whitespace) {
                    return Err(Error::bad(
                        "Paste the authorization code shown by the sign-in page.",
                    ));
                }
                s.accounts.submit_code(code).await?;
                serde_json::to_value(AccountMutationOutput::Completed { done: true })?
            }
            AccountOperationId::CancelCodingAgentAccountSignIn => {
                let _: ListAccountsInput = decode(input)?;
                if !human {
                    return owner_manages();
                }
                s.accounts.cancel(s).await?;
                serde_json::to_value(AccountMutationOutput::Completed { done: true })?
            }
            AccountOperationId::DeleteCodingAgentAccount => {
                let input: AccountInput = decode(input)?;
                uuid(&input.account_id)?;
                if !human {
                    return owner_manages();
                }
                s.accounts.remove(s, &input.account_id).await?;
                serde_json::to_value(AccountMutationOutput::Completed { done: true })?
            }
        };
        authorize.recheck().await?;
        s.store
            .read(move |db| {
                authorize.authorize(db)?;
                Ok(result)
            })
            .await
    }
}

fn owner_connects() -> ConnectAccountOutput {
    ConnectAccountOutput::HumanRequired {
        message: "An authenticated installation owner must connect this account in Connections."
            .into(),
        path: "/connections".into(),
    }
}

fn owner_manages() -> Result<Value> {
    Ok(serde_json::to_value(AccountMutationOutput::HumanRequired {
        message: "An authenticated installation owner is required to manage account credentials or sign-in.".into(),
        path: "/connections".into(),
    })?)
}

pub(crate) async fn routes(s: &Arc<Service>, input: &Input) -> Result<Value> {
    let parts = input
        .path
        .trim_start_matches("/api/accounts")
        .trim_start_matches('/')
        .split('/')
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>();
    let mut body = if input.body.is_null() {
        json!({})
    } else {
        input.body.clone()
    };
    let name = match (input.method.as_str(), parts.as_slice()) {
        ("GET", ["providers", provider]) => {
            let provider = crate::provider::Provider::parse(provider)?;
            body = json!({ "provider": provider });
            "list_coding_agent_account_providers"
        }
        ("GET", []) => "list_coding_agent_accounts",
        ("GET", ["sign-in"]) => "get_coding_agent_account_sign_in",
        ("POST", []) => "connect_coding_agent_account",
        ("POST", ["order"]) => "order_coding_agent_accounts",
        ("POST", ["refresh"]) => "refresh_coding_agent_accounts",
        ("POST", ["sign-in", "code"]) => "submit_coding_agent_account_code",
        ("DELETE", ["sign-in"]) => "cancel_coding_agent_account_sign_in",
        (method, [id, ..]) => {
            uuid(id)?;
            if body.get("accountId").is_some_and(|value| value != id) {
                return Err(Error::bad("The path and account identifier disagree."));
            }
            body.as_object_mut()
                .ok_or_else(|| Error::bad("Expected an account command object."))?
                .insert("accountId".into(), (*id).into());
            match (method, parts.as_slice()) {
                ("PUT", [_]) => "replace_coding_agent_account",
                ("DELETE", [_]) => "delete_coding_agent_account",
                ("POST", [_, "sign-in"]) => "reconnect_coding_agent_account",
                ("POST", [_, "api-key"]) => "replace_coding_agent_account_key",
                _ => return Err(Error::not_found("Unknown account operation.")),
            }
        }
        _ => return Err(Error::not_found("Unknown account operation.")),
    };
    account_operation(name)
        .expect("known account operation")
        .invoke(s, body, ResumeContext::http(input)?)
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        accounts::{Account, AccountState},
        provider::Provider,
    };
    use std::sync::atomic::{AtomicBool, Ordering};

    #[tokio::test]
    async fn revoked_authorization_after_account_lock_wait_cannot_publish_settings() {
        let root = tempfile::tempdir().unwrap();
        let s = Service::new(crate::config::Config {
            codex_bin: "/nonexistent-codex".into(),
            claude_bin: "/nonexistent-claude".into(),
            opencode_bin: "/nonexistent-opencode".into(),
            ..crate::config::Config::for_test(root.path())
        })
        .await
        .unwrap();
        let account = Account::new(Provider::Claude, "Unchanged", AccountState::Pending);
        s.store.save_coding_account(&account).await.unwrap();
        let guard = s.accounts.lock(&account.id).await;
        let revoked = Arc::new(AtomicBool::new(false));
        let denied = revoked.clone();
        let settings = AccountSettings {
            name: "Revoked edit".into(),
            enabled: false,
            max_concurrent_runs: 1,
        };
        let mut waiting = Box::pin(s.accounts.update_authorized(
            &s,
            &account.id,
            &account.revision,
            &settings,
            None,
            move |_| {
                if denied.load(Ordering::SeqCst) {
                    Err(Error::forbidden("Revoked"))
                } else {
                    Ok(())
                }
            },
        ));
        assert!(futures_util::poll!(&mut waiting).is_pending());
        revoked.store(true, Ordering::SeqCst);
        drop(guard);
        assert_eq!(waiting.await.unwrap_err().status, 403);
        assert_eq!(s.accounts.account(&s, &account.id).await.unwrap(), account);
    }
}
