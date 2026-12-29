//! Saved choices belong to one agent. They confer no access or consent.
//! An edit requires the exact dependency set the caller reviewed.
use super::*;
use crate::plugins::{
    connections::Connection,
    grant_authorization::{self, Snapshot},
    registry, scope,
};
use cairn_contracts::{PluginContributionKind::Command, SecretReferenceManagement as Input};

#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Source {
    pub account_id: String,
    pub reference: String,
}

impl Source {
    // Optimistic concurrency only. This fingerprint grants no authority.
    pub(super) fn version(&self, db: &Db<'_>, agent: &str) -> Result<String> {
        let connection = account(db, agent, &self.account_id)?;
        let revision = db.agent(agent)?.ok_or_else(denied)?.revision;
        Ok(crate::auth::hex_digest(&serde_json::to_string(&(
            self,
            agent,
            revision,
            connection.revision,
        ))?))
    }

    pub(super) fn require_verified(
        &self,
        db: &Db<'_>,
        agent: &str,
        verification: &str,
    ) -> Result<()> {
        if self.version(db, agent)? != verification {
            return Err(Error::conflict(
                "Verify this field again before continuing.",
            ));
        }
        Ok(())
    }

    fn new(account_id: String, reference: String) -> Result<Self> {
        uuid(&account_id)?;
        let path = reference.strip_prefix("op://").unwrap_or("");
        let path = path.strip_suffix("?attribute=otp").unwrap_or(path);
        if reference.len() > 2000
            || !(3..=4).contains(&path.split('/').count())
            || path.split('/').any(|p| p.trim().is_empty())
            || path.contains(['?', '#'])
            || path.chars().any(char::is_control)
        {
            return Err(Error::bad(
                "Provide a 1Password field reference. Use ?attribute=otp for a current code.",
            ));
        }
        crate::chats::sensitive_text::check(&reference)?;
        Ok(Self {
            account_id,
            reference,
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Profile {
    id: String,
    name: String,
    revision: String,
    source: Source,
}

fn profile_key(agent: &str, profile: &str) -> String {
    format!("secret-profile:{agent}:{profile}")
}

type Dependencies = Vec<(String, uuid::Uuid)>;

fn dependencies(db: &Db<'_>, agent: &str, profile: &str) -> Result<Dependencies> {
    let mut result = Vec::new();
    for (key, approval) in db.keys_as::<Approval>("secret-use:")? {
        if approval.agent == agent && approval.profile.as_deref() == Some(profile) {
            let (_, chat, request) = split_key(&key)?;
            if Request::load(db, chat, &request).is_ok_and(|r| r.status == Status::Approved) {
                result.push((chat.to_owned(), request));
            }
        }
    }
    Ok(result)
}

fn split_key(key: &str) -> Result<(&str, &str, uuid::Uuid)> {
    let (prefix, rest) = key.split_once(':').ok_or_else(denied)?;
    let (owner, uuid) = rest.split_once(':').ok_or_else(denied)?;
    Ok((prefix, owner, uuid.parse().map_err(|_| denied())?))
}

impl Profile {
    fn revision(&self, dependencies: &Dependencies) -> Result<String> {
        Ok(crate::auth::hex_digest(&serde_json::to_string(&(
            &self.revision,
            dependencies,
        ))?))
    }

    fn view(&self, db: &Db<'_>, agent: &str) -> Result<Value> {
        let uses = dependencies(db, agent, &self.id)?;
        Ok(json!({
            "profileId": self.id,
            "revision": self.revision(&uses)?,
            "name": self.name,
            "accountId": self.source.account_id,
            "reference": self.source.reference,
            "dependencies": uses.iter().map(|(chat, id)| json!({
                "chatId": chat,
                "requestId": id,
            })).collect::<Vec<_>>(),
        }))
    }

    fn load(
        db: &Db<'_>,
        agent: &str,
        profile: &str,
        revision: &str,
    ) -> Result<(Self, Dependencies)> {
        uuid(profile)?;
        let current = db
            .kv_as::<Self>(&profile_key(agent, profile))?
            .ok_or_else(conflict)?;
        let uses = dependencies(db, agent, profile)?;
        if current.revision(&uses)? != revision {
            return Err(conflict());
        }
        Ok((current, uses))
    }
}

pub(super) fn select(db: &Db<'_>, agent: &str, input: &Value) -> Result<(Source, Option<String>)> {
    if let Some(profile) = input["profileId"].as_str() {
        if !input["accountId"].is_null() || !input["reference"].is_null() {
            return Err(denied());
        }
        let (saved, _) = Profile::load(db, agent, profile, text(input, "revision"))?;
        return Ok((saved.source, Some(profile.to_owned())));
    }
    let source = Source::new(
        text(input, "accountId").into(),
        text(input, "reference").into(),
    )?;
    Ok((source, None))
}

fn allowed(db: &Db<'_>, agent: &str, connection: &Connection) -> Result<bool> {
    Ok(connection.enabled
        && connection.plugin_id == "onepassword"
        && db
            .plugin_contribution(agent, &connection.id, Command, "read")?
            .is_some())
}

pub(super) fn account(db: &Db<'_>, agent: &str, id: &str) -> Result<Connection> {
    let instance = db.plugin_instance(id)?.ok_or_else(denied)?;
    if !allowed(db, agent, &instance)? {
        return Err(denied());
    }
    Ok(instance)
}

pub(super) fn eligible(db: &Db<'_>, agent: &str) -> Result<Vec<Value>> {
    let mut accounts = Vec::new();
    for connection in db.plugin_instances()? {
        if allowed(db, agent, &connection)? {
            accounts.push(json!({ "id": connection.id, "name": connection.name }));
        }
    }
    Ok(accounts)
}

fn revoke(db: &Db<'_>, uses: Dependencies) -> Result<()> {
    for (chat, request) in uses {
        if let Some(mut current) = db.kv_as::<Request>(&key(&chat, &request))? {
            current.finish(db, &chat, Status::Revoked)?;
        }
    }
    Ok(())
}

pub(crate) fn remove_account(db: &Db<'_>, account: &str) -> Result<()> {
    for (key, profile) in db.keys_as::<Profile>("secret-profile:")? {
        if profile.source.account_id == account {
            db.delete(&key)?;
        }
    }
    for (key, approval) in db.keys_as::<Approval>("secret-use:")? {
        if approval.source.account_id == account {
            let (_, chat, request) = split_key(&key)?;
            revoke(db, vec![(chat.into(), request)])?;
        }
    }
    Ok(())
}

pub(crate) fn remove_agent(db: &Db<'_>, agent: &str) -> Result<()> {
    for (key, _) in db.keys(&profile_key(agent, ""))? {
        db.delete(&key)?;
    }
    for (key, approval) in db.keys_as::<Approval>("secret-use:")? {
        if approval.agent == agent {
            let (_, chat, request) = split_key(&key)?;
            revoke(db, vec![(chat.into(), request)])?;
        }
    }
    Ok(())
}

/// Only the bundled package is trusted to project metadata. Select an
/// explicit account, enforce the named contribution and retain its snapshot
/// through the CLI invocation, just as a run-scoped command would.
async fn check(
    s: &Service,
    input: &Input,
    bearer: Option<&str>,
    connection: Connection,
) -> Result<Value> {
    let agent = input.agent_id.to_string();
    let package = registry::active(s, "onepassword").await?;
    if !package.builtin {
        return Err(denied());
    }
    let snapshot = match bearer {
        Some(token) => Snapshot::capture_installation(s, &agent, token, &package).await?,
        None => Snapshot::capture(s, &agent, None, &package).await?,
    };
    let mut args = vec!["--account".into(), connection.id.clone()];
    let name = if input.action == "browse" {
        match (&input.vault, &input.item) {
            (None, None) => "vaults",
            (Some(vault), None) => {
                args.extend(["--vault".into(), vault.clone()]);
                "items"
            }
            (Some(vault), Some(item)) => {
                args.extend([
                    "--vault".into(),
                    vault.clone(),
                    "--item".into(),
                    item.clone(),
                ]);
                "fields"
            }
            _ => return Err(Error::bad("Select a vault first.")),
        }
    } else {
        let source = source(input)?;
        args.push(source.reference);
        "read"
    };
    let command = package.manifest.command(name).ok_or_else(denied)?;
    let arguments = Value::Object(
        cairn_plugin_api::parse_arguments(command, &args)
            .map_err(|_| Error::bad("Invalid 1Password selection."))?,
    );
    let scope = grant_authorization::contribution_scope(
        s,
        snapshot.clone(),
        vec![connection],
        Command,
        name,
        &arguments,
    )
    .await?;
    let payload = json!({
        "command": name,
        "arguments": arguments,
        "agent": { "id": agent },
        "instances": scope.instances(),
    });
    let result = scope::invoke(s, &package, "command", payload, &scope)
        .await
        .map_err(|_| {
            Error::bad_gateway("1Password could not verify this selection. Check access and retry.")
        })?;
    snapshot.recheck(s).await?;
    if name == "read" {
        if result
            .as_str()
            .is_none_or(|value| value.chars().count() < 3)
        {
            return Err(Error::bad(
                "The field is empty or too short for private fills.",
            ));
        }
        return Ok(json!({ "valid": true }));
    }

    let fields = name == "fields";
    let items = result[if fields { "fields" } else { "items" }]
        .as_array()
        .ok_or_else(denied)?;
    let mut choices = Vec::new();
    for entry in items {
        let id = text(entry, "id");
        if id.is_empty() {
            continue;
        }
        let name = ["name", "title", "label"]
            .iter()
            .map(|field| text(entry, field))
            .find(|v| !v.is_empty())
            .unwrap_or(id);
        let mut choice = json!({ "id": id, "name": name });
        if fields {
            let reference = text(entry, "reference");
            if !reference.starts_with("op://") {
                continue;
            }
            choice["reference"] = if entry["type"] == "OTP" && !reference.contains('?') {
                format!("{reference}?attribute=otp").into()
            } else {
                reference.into()
            };
        }
        choices.push(choice);
    }
    Ok(json!({ "items": choices }))
}

fn source(input: &Input) -> Result<Source> {
    Source::new(
        input.account_id.ok_or_else(denied)?.to_string(),
        input.reference.clone().ok_or_else(denied)?,
    )
}

fn edit(db: &Db<'_>, input: &Input) -> Result<Value> {
    let agent = input.agent_id.to_string();
    let profile = if let Some(profile) = input.profile_id {
        let (current, uses) = Profile::load(
            db,
            &agent,
            &profile.to_string(),
            input.revision.as_deref().unwrap_or(""),
        )?;
        revoke(db, uses)?;
        current.id
    } else if input.action == "save" && input.revision.is_none() {
        if db.keys(&profile_key(&agent, ""))?.len() >= 100 {
            return Err(Error::bad(
                "Remove a browser reference before saving another.",
            ));
        }
        id()
    } else {
        return Err(conflict());
    };
    let key = profile_key(&agent, &profile);
    if input.action == "delete" {
        db.delete(&key)?;
    } else {
        let name = input.name.as_deref().unwrap_or("").trim();
        if name.is_empty() || name.len() > 120 || name.chars().any(char::is_control) {
            return Err(Error::bad("Choose a short profile name."));
        }
        crate::chats::sensitive_text::check(name)?;
        let saved = Profile {
            id: profile,
            name: name.into(),
            revision: id(),
            source: source(input)?,
        };
        db.set_as(&key, &saved, None)?;
    }
    Ok(json!({}))
}

pub(crate) async fn manage(
    s: &Service,
    input: Value,
    bearer: Option<String>,
    auth: Authorization,
) -> Result<Value> {
    let input: Input = parse(input)?;
    let agent = input.agent_id.to_string();
    auth.recheck().await?;
    if let Some(token) = bearer.as_deref() {
        let caller = crate::installation_mcp::authorize(s, token).await?;
        if caller["snapshot"]["agent"]["id"] != agent || crate::chats::planning(&caller) {
            return Err(denied());
        }
    }
    if input.action == "list" {
        return s
            .store
            .read_snapshot(move |db| {
                auth.authorize(db)?;
                required(db.agent(&agent)?, "Agent not found.")?;
                let profiles = db
                    .keys_as::<Profile>(&profile_key(&agent, ""))?
                    .into_iter()
                    .filter(|(_, p)| {
                        bearer.is_none() || account(db, &agent, &p.source.account_id).is_ok()
                    })
                    .map(|(_, p)| p.view(db, &agent))
                    .collect::<Result<Vec<_>>>()?;
                Ok(json!({ "profiles": profiles, "accounts": eligible(db, &agent)? }))
            })
            .await;
    }
    if input.action == "delete" {
        return s
            .store
            .transaction(move |db| {
                auth.authorize(db)?;
                edit(db, &input)
            })
            .await;
    }
    if !matches!(input.action.as_str(), "browse" | "validate" | "save") {
        return Err(denied());
    }

    let account_id = input.account_id.ok_or_else(denied)?.to_string();
    let expected = s
        .store
        .read_snapshot({
            let auth = auth.clone();
            let agent = agent.clone();
            move |db| {
                auth.authorize(db)?;
                account(db, &agent, &account_id)
            }
        })
        .await?;
    let result = check(s, &input, bearer.as_deref(), expected.clone()).await?;
    auth.recheck().await?;
    s.store
        .transaction(move |db| {
            auth.authorize(db)?;
            if account(db, &agent, &expected.id)?.revision != expected.revision {
                return Err(conflict());
            }
            if input.action == "validate" {
                let verification = source(&input)?.version(db, &agent)?;
                return Ok(json!({ "valid": true, "verification": verification }));
            }
            if input.action == "save" {
                source(&input)?.require_verified(
                    db,
                    &agent,
                    input.verification.as_deref().unwrap_or(""),
                )?;
                return edit(db, &input);
            }
            Ok(result)
        })
        .await
}
