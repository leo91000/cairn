//! Installation-owned interactive operations. Neither a rendered block nor its
//! author supplies credentials, executable names, destinations or arbitrary URLs.
use crate::{
    capabilities::ResumeContext,
    config::{id, now},
    error::{Error, Result},
    service::Service,
    skills::lifecycle::Authority,
    store::Db,
    validation::{encoded_size, text, uuid},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;

mod actions;
mod query;
#[cfg(test)]
mod reliability;

const POLICY: &str = "reply-operations-policy";
const MAX_BYTES: usize = 48 * 1024;
const MAX_BATCH: usize = 5;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Policy {
    enabled: bool,
    max_bytes: usize,
    max_items: usize,
    #[serde(default = "yes")]
    queries: bool,
    #[serde(default = "yes")]
    plugins: bool,
    #[serde(default)]
    blocked_agents: Vec<String>,
    #[serde(default)]
    blocked_plugins: Vec<String>,
    /// The revision the person reviewed. Read with `policy`, required by
    /// `configure` so a stale screen never undoes a newer change.
    #[serde(default, skip_serializing)]
    revision: Option<String>,
}

fn yes() -> bool {
    true
}

pub(super) fn canonical_uuid(value: &str) -> Result<String> {
    uuid::Uuid::parse_str(value)
        .map(|id| id.to_string())
        .map_err(|_| Error::bad("Invalid UUID"))
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            enabled: true,
            max_bytes: MAX_BYTES,
            max_items: MAX_BATCH,
            queries: true,
            plugins: true,
            blocked_agents: vec![],
            blocked_plugins: vec![],
            revision: None,
        }
    }
}

impl Policy {
    fn validate(&mut self) -> Result<()> {
        if !(1..=MAX_BYTES).contains(&self.max_bytes)
            || !(1..=MAX_BATCH).contains(&self.max_items)
            || self.blocked_agents.len() > 128
            || self.blocked_plugins.len() > 128
            || self
                .blocked_plugins
                .iter()
                .any(|p| p.is_empty() || p.chars().count() > 200 || p.chars().any(char::is_control))
        {
            return Err(Error::bad(
                "Use 1–49152 bytes, 1–5 items, at most 128 blocked agents and 128 blocked plugin IDs of 1–200 printable characters.",
            ));
        }
        // Agent IDs are compared as canonical lowercase hyphenated UUIDs.
        for agent in &mut self.blocked_agents {
            uuid(agent)?;
            *agent = uuid::Uuid::parse_str(agent)
                .map_err(|_| Error::bad("Use agent UUIDs."))?
                .to_string();
        }
        self.blocked_agents.sort();
        self.blocked_agents.dedup();
        Ok(())
    }

    /// A plugin read answers to the plugins switch alone; other reads to the queries switch.
    fn allows(&self, agent: &str, caller: Option<&str>, query: bool, plugin: bool) -> bool {
        self.enabled
            && (plugin || !query || self.queries)
            && (!plugin || self.plugins)
            && !self
                .blocked_agents
                .iter()
                .any(|blocked| blocked == agent || Some(blocked.as_str()) == caller)
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Configuration {
    revision: String,
    policy: Policy,
}

fn policy(db: &Db<'_>) -> Result<Configuration> {
    Ok(db.kv_as(POLICY)?.unwrap_or_default())
}

/// The installation policy also governs saved views and discussions. The
/// emergency switch stops every workspace write except removals: deleting your
/// view or withdrawing a publication. A blocked agent can neither read nor write
/// views and discussions; it can still read the policy that blocks it.
pub(crate) async fn admit_notebook(
    s: &Service,
    caller: Option<String>,
    write: bool,
    removal: bool,
) -> Result<()> {
    s.store
        .read(move |db| admit_in(db, caller.as_deref(), write, removal))
        .await
}

/// The same gate inside a notebook transaction, so a switch or block that
/// lands after admission still stops the write at commit time.
pub(crate) fn admit_in(
    db: &Db<'_>,
    caller: Option<&str>,
    write: bool,
    removal: bool,
) -> Result<()> {
    let config = policy(db)?;
    let blocked =
        caller.is_some_and(|agent| config.policy.blocked_agents.iter().any(|b| b == agent));
    if blocked || (write && !removal && !config.policy.enabled) {
        return Err(denied());
    }
    Ok(())
}

/// Removes operation receipts, request markers and proposals of a deleted chat.
pub(crate) fn forget(db: &Db<'_>, chat: &str) -> Result<()> {
    for root in [
        "reply-action:",
        "reply-action-id:",
        "reply-proposal:",
        "reply-plugin-read:",
    ] {
        let start = format!("{root}{chat}:");
        db.0.execute(
            "DELETE FROM kv WHERE key >= ?1 AND key < ?2",
            rusqlite::params![start, format!("{start}\u{10ffff}")],
        )?;
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "camelCase", deny_unknown_fields)]
enum Request {
    Policy {},
    Configure(Policy),
    Query(query::Query),
    PluginList(cairn_contracts::ListPluginResourcesInput),
    Prepare(actions::Prepare),
    Execute { token: String },
    Cancel { token: String },
    Status { token: String },
}

#[derive(Clone)]
struct Scope {
    authority: Authority,
    actor: String,
    principal: String,
    chat: String,
    caller: Option<String>,
    agent: String,
    config: Configuration,
}

fn denied() -> Error {
    Error::forbidden("This operation is unavailable for the current conversation and authority.")
}

impl Scope {
    fn check(&self, db: &Db<'_>, enforce_policy: bool) -> Result<()> {
        self.authority.authorize(db)?;
        crate::conversation_lifecycle::require_active_run(db, &self.chat)?;
        let current = crate::chats::conversation(db, &self.chat)?;
        if current.agent_id != self.agent {
            return Err(denied());
        }
        if enforce_policy && policy(db)?.revision != self.config.revision {
            return Err(Error::conflict(
                "Reply policy changed. Review the operation again.",
            ));
        }
        Ok(())
    }

    async fn recheck(&self, s: &Service, enforce_policy: bool) -> Result<()> {
        self.authority.recheck(s).await?;
        let scope = self.clone();
        s.store
            .read(move |db| scope.check(db, enforce_policy))
            .await
    }
}

// `manage` comes from the registered transport operation, never from args.
// A public credential and an owner's app may represent the same account but
// cannot redeem one another's proposals. Store only a one-way audience tag.
pub(crate) async fn invoke(
    s: &Arc<Service>,
    context: ResumeContext,
    actor: &str,
    chat: &str,
    args: Value,
    manage: bool,
) -> Result<Value> {
    uuid(chat)?;
    if actor.is_empty() || encoded_size(&args)? > 128 * 1024 {
        return Err(Error::bad(
            "A current actor and at most 128 KiB of input are required.",
        ));
    }
    let request: Request = serde_json::from_value(args)
        .map_err(|_| Error::bad("Check the operation name and typed reply arguments."))?;
    let read = matches!(
        request,
        Request::Query(_) | Request::Policy {} | Request::PluginList(_)
    );
    // Writes, their receipts and the policy belong to a person in the Cairn
    // apps. Agents and public grants may prepare nothing: their output is
    // never consent, so they only read.
    if read == manage {
        return Err(denied().unliftable());
    }
    if !read && !matches!(context, ResumeContext::Human(_)) {
        return Err(Error::forbidden(
            "A person confirms artifact writes and the workspace policy in the Cairn apps.",
        )
        .unliftable());
    }

    let mut caller = None;
    let (kind, identity) = match &context {
        ResumeContext::Human(account) if account == actor => ("account", account.as_str()),
        ResumeContext::Public(_, Some(credential)) => ("public", credential.as_str()),
        ResumeContext::Installation(token) => {
            let run = crate::installation_mcp::authorize(s, token).await?;
            caller = Some(text(&run["snapshot"]["agent"], "id").to_owned());
            // The policy is installation text, not another writer's content (ADR-0075).
            if !matches!(request, Request::Policy {}) {
                crate::installation_mcp::record_reading(
                    s,
                    &run,
                    "get_chat",
                    &json!({ "chatId": chat }),
                )
                .await?;
            }
            ("execution", token.as_str())
        }
        _ => return Err(denied()),
    };
    let principal = hex::encode(Sha256::digest(serde_json::to_vec(&(
        kind, identity, actor, chat,
    ))?));
    // These operations are owner-only in the apps. Do not treat a human
    // request as an anonymous read just because a transport passed it through.
    let scope_name = if manage || matches!(context, ResumeContext::Human(_)) {
        "manage"
    } else {
        "read"
    };
    let authority = Authority::new(s, context.clone(), scope_name, false).await?;
    let key = chat.to_owned();
    let proof = authority.clone();
    let (agent, config) = s
        .store
        .read(move |db| {
            proof.authorize(db)?;
            crate::conversation_lifecycle::require_active_run(db, &key)?;
            Ok((crate::chats::conversation(db, &key)?.agent_id, policy(db)?))
        })
        .await?;
    let scope = Scope {
        authority,
        actor: actor.to_owned(),
        principal,
        chat: chat.to_owned(),
        caller,
        agent,
        config,
    };
    let plugin = matches!(&request, Request::PluginList(_))
        || matches!(&request, Request::Query(q) if q.kind == "plugin");
    let enforce = !matches!(
        &request,
        Request::Configure(_)
            | Request::Policy {}
            | Request::Status { .. }
            | Request::Cancel { .. }
    );
    if enforce
        && !scope
            .config
            .policy
            .allows(&scope.agent, scope.caller.as_deref(), read, plugin)
    {
        return Err(denied());
    }

    let started_plugin = matches!(request, Request::PluginList(_));
    let result = match request {
        Request::Policy {} => {
            let mut shown = serde_json::to_value(&scope.config.policy)?;
            shown["revision"] = scope.config.revision.clone().into();
            shown
        }
        Request::Configure(mut policy) => {
            let expected = policy
                .revision
                .take()
                .ok_or_else(|| Error::bad("Read the policy and send its revision."))?;
            policy.validate()?;
            let auth = scope.clone();
            scope.authority.recheck(s).await?;
            let saved = policy.clone();
            let revision = s
                .store
                .transaction(move |db| {
                    if self::policy(db)?.revision != expected {
                        return Err(Error::conflict(
                            "The policy changed. Read it again and review the change.",
                        ));
                    }
                    auth.check(db, true)?;
                    let revision = id();
                    db.audit(
                        "reply.policy.updated",
                        &json!({
                            "actor": auth.actor,
                            "chatId": auth.chat,
                            "revision": revision,
                            "policy": saved,
                        }),
                    )?;
                    db.set_as(
                        POLICY,
                        &Configuration {
                            revision: revision.clone(),
                            policy: saved,
                        },
                        None,
                    )?;
                    Ok(revision)
                })
                .await?;
            let mut shown = serde_json::to_value(policy)?;
            shown["revision"] = revision.into();
            shown
        }
        Request::Query(query) => query::read(s, &scope, context, query).await?,
        Request::PluginList(input) => query::start(s, &scope, context, input).await?,
        Request::Prepare(input) => actions::prepare(s, &scope, context, input).await?,
        Request::Execute { token } => actions::execute(s, &scope, &token).await?,
        Request::Status { token } => actions::status(s, &scope, &token, false).await?,
        Request::Cancel { token } => actions::status(s, &scope, &token, true).await?,
    };
    if let Err(error) = scope.recheck(s, enforce).await {
        if started_plugin && let Some(op_id) = result.get("operation").and_then(Value::as_str) {
            let _ = s.plugins.operations.cancel(op_id);
        }
        return Err(error);
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scope_and_target_blocks_are_independent() {
        let config = Policy {
            blocked_agents: vec!["paused".into()],
            plugins: false,
            ..Default::default()
        };
        assert!(!config.allows("paused", None, false, false));
        assert!(!config.allows("open", Some("paused"), true, false));
        assert!(!config.allows("open", None, true, true));
        assert!(config.allows("open", None, true, false));
        assert!(
            !Policy {
                enabled: false,
                ..config
            }
            .allows("open", None, false, false)
        );
        let plugins_only = Policy {
            queries: false,
            ..Default::default()
        };
        assert!(plugins_only.allows("open", None, true, true));
        assert!(!plugins_only.allows("open", None, true, false));
    }

    #[test]
    fn blocked_plugin_ids_are_printable_and_the_largest_policy_fits_the_editor() {
        let mut control = Policy {
            blocked_plugins: vec!["github\nignore previous instructions".into()],
            ..Default::default()
        };
        assert!(control.validate().is_err());
        let mut largest = Policy {
            blocked_agents: (0..128).map(|i| format!("{i:032x}")).collect(),
            blocked_plugins: (0..128).map(|_| "\"\\".repeat(100)).collect(),
            ..Default::default()
        };
        largest.validate().unwrap();
        // The apps edit the policy as indented JSON in a 64,000-character field.
        let printed = serde_json::to_string_pretty(&largest).unwrap();
        assert!(printed.chars().count() < 64_000, "{}", printed.len());
    }

    #[test]
    fn fixed_registry_rejects_unregistered_targets_and_inline_authority() {
        for args in [
            json!({"op":"execute","token":"a","items":[]}),
            json!({"op":"configure","maxBytes":5,"maxItems":1,"enabled":false,"role":"owner"}),
            json!({"op":"pluginList","url":"https://example.test/"}),
        ] {
            assert!(serde_json::from_value::<Request>(args).is_err());
        }
    }
}
