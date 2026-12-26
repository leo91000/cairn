//! Hook rules (ADR-0075, « Règles de hook » and « Autorité des règles »): their model,
//! storage, authority and catalog. Running them belongs to the rule engine.
//!
//! A rule acts with its creator's authority. Only its creator edits, enables or
//! disables it; every member sees it and may duplicate it with the rights it uses; its
//! creator or the owner deletes it; only the owner pauses it in an emergency. A rule
//! belongs to a membership and stops for good when that membership ends.
mod capability;
mod catalog;
mod code;
pub mod engine;
pub(crate) mod interpreter;
pub(crate) mod storage;
pub(crate) mod templates;
pub(crate) mod validation;

pub(crate) use cairn_rules_eval::{evaluate, formula};

pub(crate) use capability::{RULE_OPERATIONS, RuleOperation, rule_operation};
pub(crate) use storage::SCHEMA;

use crate::{
    auth::{InstallationIdentity, InstallationRole},
    config::{id, now},
    conversation_writers::{Eligibility, Eligible},
    error::{Error, Result, required},
    native::policy::Origin,
    service::Service,
    store::Db,
};
use cairn_contracts::*;
use cairn_protocol::TaskAuthorPolicy;
use serde_json::json;
use std::collections::BTreeSet;
use storage::{RuleRow, VersionRow};
use validation::{Creator, Instances};

/// Who asks. Constructed by authenticated transport adapters, never from command JSON.
#[derive(Clone)]
pub(crate) enum Actor {
    /// A person in the web or Android app.
    Person(InstallationIdentity),
    /// The public MCP, for the owner who authorized the client, with its scopes.
    Public(Vec<String>, Option<String>),
    /// An agent with installation access (`cairn_installation`).
    Installation(String, crate::authorization::Authorization),
}

impl Actor {
    pub(crate) fn from_identity(identity: &InstallationIdentity) -> Self {
        match &identity.mcp_scopes {
            Some(scopes) => Self::Public(
                scopes.clone(),
                (identity.role == InstallationRole::Owner).then(|| identity.account_id.clone()),
            ),
            None => Self::Person(identity.clone()),
        }
    }

    pub(crate) fn require_scope(&self, scope: &str) -> Result<()> {
        match self {
            Self::Public(scopes, _) => crate::capabilities::require_scope(scopes, scope),
            _ => Ok(()),
        }
    }

    pub(crate) async fn recheck(&self) -> Result<()> {
        if let Self::Installation(_, authorize) = self {
            authorize.recheck().await?;
        }
        Ok(())
    }

    pub(crate) fn authorize(&self, db: &Db<'_>) -> Result<()> {
        if let Self::Installation(bearer, authorize) = self {
            authorize.authorize(db)?;
            crate::installation_mcp::authorize_in(db, bearer)?;
        }
        Ok(())
    }

    /// The person reading: an agent with installation access reads with the owner's
    /// management authority but never acts as a person.
    pub(crate) fn viewer(&self) -> Viewer {
        match self {
            Self::Person(identity) => Viewer {
                account: Some(identity.account_id.clone()),
                owner: identity.role == InstallationRole::Owner,
            },
            Self::Public(_, account) => Viewer {
                account: account.clone().or_else(crate::native::policy::caller),
                owner: true,
            },
            Self::Installation(..) => Viewer {
                account: None,
                owner: false,
            },
        }
    }
}

/// What the person viewing a rule may see and do.
#[derive(Clone, Debug)]
pub(crate) struct Viewer {
    pub account: Option<String>,
    pub owner: bool,
}

/// The account a write acts for, with its membership and native provenance.
#[derive(Clone)]
pub(crate) struct Writer {
    pub(crate) creator: Creator,
    access_id: Option<String>,
    source: HookRuleSource,
    conversation: Option<String>,
    origin: Origin,
}

impl Writer {
    /// An agent writes for the person of its eligible conversation, never as the owner
    /// and never with native authority.
    fn agent(eligible: Eligible) -> Self {
        Self {
            creator: Creator {
                account: eligible.account,
                owner: eligible.owner,
            },
            access_id: eligible.access_id,
            source: HookRuleSource::InstallationAgent,
            conversation: Some(eligible.conversation),
            origin: Origin::Unknown,
        }
    }

    fn viewer(&self) -> Viewer {
        Viewer {
            account: Some(self.creator.account.clone()),
            owner: self.creator.owner,
        }
    }
}

/// Resolves an installation agent to the person of its eligible conversation.
fn installation_writer(db: &Db<'_>, bearer: &str, eligibility: &Eligibility) -> Result<Writer> {
    Ok(Writer::agent(eligibility.check(db, bearer)?))
}

/// Who a write acts for: resolved before the transaction for people, and inside it for
/// an agent, whose conversation must still meet every provenance condition of ADR-0075.
pub(crate) enum Author {
    Ready(Writer),
    Agent(String, Eligibility),
}

impl Author {
    async fn resolve(s: &Service, actor: &Actor) -> Result<Self> {
        match actor {
            Actor::Installation(bearer, _) => {
                Ok(Self::Agent(bearer.clone(), Eligibility::observe(s).await?))
            }
            _ => Ok(Self::Ready(writer(s, actor).await?.0)),
        }
    }

    fn agent(&self) -> bool {
        matches!(self, Self::Agent(..))
    }

    pub(crate) fn writer(&self, db: &Db<'_>) -> Result<Writer> {
        match self {
            Self::Ready(writer) => Ok(writer.clone()),
            Self::Agent(bearer, eligibility) => installation_writer(db, bearer, eligibility),
        }
    }

    /// While a rule of the person is paused in an emergency or out of budget, an agent
    /// only disables that person's rules.
    pub(crate) fn unblocked(&self, db: &Db<'_>, writer: &Writer) -> Result<()> {
        if self.agent() && blocked(db, &writer.creator.account)? {
            return Err(Error::forbidden(
                "A rule of this person is paused in an emergency or out of budget: an agent may only disable their rules.",
            ));
        }
        Ok(())
    }
}

fn blocked(db: &Db<'_>, account: &str) -> Result<bool> {
    Ok(db.hook_rules()?.iter().any(|row| {
        row.creator_account_id == account
            && (row.emergency_paused_at.is_some() || row.budget_exhausted_at.is_some())
    }))
}

/// Warns the person when an agent wrote, for them, a rule open to anyone that starts an
/// agent with broad rights.
fn warn_open(
    db: &Db<'_>,
    author: &Author,
    writer: &Writer,
    rule: &str,
    definition: &HookRuleDefinition,
) -> Result<()> {
    if !author.agent() {
        return Ok(());
    }
    let Some(warning) = validation::warnings(db, definition, &writer.creator.account)?
        .into_iter()
        .find(|warning| warning.kind == "openToAnyone")
    else {
        return Ok(());
    };
    crate::notifications::enqueue_alert_to(
        db,
        &json!({
            "id": id(),
            "chatId": writer.conversation,
            "title": format!("An agent saved the rule {}", definition.name),
            "body": format!("{} Rule {rule}.", warning.message),
        }),
        Some(vec![writer.creator.account.clone()]),
    )
}

/// Confirms memberships, then resolves who a write acts for. Callers hold `authors`.
async fn writer(s: &Service, actor: &Actor) -> Result<(Writer, Option<TaskAuthorPolicy>)> {
    let policy = s.memberships.observe(s).await?;
    let (account, owner, source, origin) = match actor {
        Actor::Person(identity) => (
            identity.account_id.clone(),
            identity.role == InstallationRole::Owner,
            HookRuleSource::App,
            Origin::Human(identity.account_id.clone()),
        ),
        Actor::Public(_, account) => {
            // A rule created through the public MCP belongs to the owner who
            // authorized the client. Scopes alone grant no native authority.
            let caller = account.clone().or_else(crate::native::policy::caller);
            let account = policy
                .as_ref()
                .map(|policy| policy.owner.account_id.clone())
                .or_else(|| caller.clone())
                .ok_or_else(|| Error::unauthorized("The installation is not claimed."))?;
            let origin = caller
                .filter(|caller| *caller == account)
                .map_or(Origin::Unknown, Origin::Human);
            (account, true, HookRuleSource::PublicMcp, origin)
        }
        Actor::Installation(..) => {
            return Err(Error::internal(
                "An agent's writer is resolved within the write transaction.",
            ));
        }
    };
    let access_id = match &policy {
        Some(policy) => Some(
            policy
                .grant(&account)
                .ok_or_else(|| {
                    Error::forbidden("This account no longer has access to the installation.")
                })?
                .access_id
                .clone(),
        ),
        None => None,
    };
    Ok((
        Writer {
            creator: Creator { account, owner },
            access_id,
            source,
            conversation: None,
            origin,
        },
        policy,
    ))
}

/// The instances a definition names, with their active manifests, read before the
/// write transaction. The transaction checks the references again.
async fn instances(s: &Service, definition: &HookRuleDefinition) -> Result<Instances> {
    let mut instances = Instances::default();
    for id in validation::instance_ids(definition) {
        let Some(connection) = s.store.plugin_instance(&id).await? else {
            continue;
        };
        let manifest = crate::plugins::registry::active(s, &connection.plugin_id)
            .await
            .ok()
            .map(|package| package.manifest);
        instances.0.insert(id, (connection, manifest));
    }
    Ok(instances)
}

/// Started agents restricted to native nodes need a fresh native authority observation.
async fn refresh_native(s: &Service, definition: &HookRuleDefinition) -> Result<()> {
    let mut agents = BTreeSet::new();
    validation::visit_actions(&validation::targets(definition), &mut |action| {
        if let RuleAction::StartAgent { agent_id, .. } = action {
            agents.insert(agent_id.to_string());
        }
    });
    for agent in agents {
        if let Some(snapshot) = s.store.agent_snapshot(&agent).await? {
            crate::native::policy::refresh_for(s, &snapshot).await?;
        }
    }
    Ok(())
}

fn refuse(problems: &[HookRuleProblem]) -> Error {
    let first = &problems[0];
    let more = match problems.len() {
        1 => String::new(),
        2 => " (and 1 other problem)".into(),
        count => format!(" (and {} other problems)", count - 1),
    };
    Error::bad(format!("{}{more} [{}]", first.message, first.path))
}

fn new_clock_date_problem(
    trigger: &HookRuleTrigger,
    previous: Option<&HookRuleTrigger>,
    at: i64,
) -> Option<HookRuleProblem> {
    if previous != Some(trigger)
        && let HookRuleTrigger::Clock {
            cron: None,
            at: Some(target),
            ..
        } = trigger
        && *target <= at
    {
        return Some(HookRuleProblem {
            path: "/trigger/at".to_owned(),
            message: "Choose a future date and time.".to_owned(),
        });
    }
    None
}

/// Validates and stores a new version, returning the rule row it belongs to.
fn save_version(
    db: &Db<'_>,
    row: &mut RuleRow,
    definition: &HookRuleDefinition,
    writer: &Writer,
    instances: &Instances,
) -> Result<()> {
    let mut native_grant = crate::native::policy::provenance(db, &writer.origin)?;
    // Save the restriction with this version, independently of whether
    // the authoring conversation or its agent still exists when it fires.
    if let Some(chat) = &writer.conversation
        && crate::agent_administration::from_administrator(db, chat)?
    {
        native_grant["administratorDirected"] = true.into();
    }
    let checked = validation::check(
        db,
        &validation::Request {
            definition,
            creator: &writer.creator,
            instances,
            origin: &writer.origin,
        },
    )?;
    if !checked.problems.is_empty() {
        return Err(refuse(&checked.problems));
    }
    let previous = (row.version > 0)
        .then(|| db.hook_rule_version(&row.id, row.version))
        .transpose()?
        .flatten()
        .map(|version| version.definition);
    if let Some(problem) = code::conversion_problem(previous.as_ref(), definition)? {
        return Err(refuse(&[problem]));
    }
    if definition.handler.is_some()
        && let Some(problem) = engine::handler_snapshot_problem(db, &row.id, None)?
    {
        return Err(refuse(&[problem]));
    }
    let previous_trigger = previous.as_ref().map(|old| &old.trigger);
    let trigger_changed = previous_trigger != Some(&definition.trigger);
    let at = now();
    if row.disabled_at.is_none()
        && let Some(problem) = new_clock_date_problem(&definition.trigger, previous_trigger, at)
    {
        return Err(refuse(&[problem]));
    }
    row.version += 1;
    row.revision = id();
    row.updated_at = at;
    db.save_hook_rule(row)?;
    db.insert_hook_rule_version(
        &VersionRow {
            rule_id: row.id.clone(),
            version: row.version,
            definition: definition.clone(),
            saved_by: writer.creator.account.clone(),
            source: writer.source,
            conversation_id: writer.conversation.clone(),
            native_grant,
            saved_at: at,
        },
        &checked.uses,
    )?;
    engine::clock::sync_schedule(db, row, definition, trigger_changed)?;
    Ok(())
}

fn current(db: &Db<'_>, id: &str) -> Result<(RuleRow, VersionRow)> {
    let row = required(db.hook_rule(id)?, "Rule not found")?;
    let version = required(
        db.hook_rule_version(id, row.version)?,
        "Rule version not found",
    )?;
    Ok((row, version))
}

/// The broad rights of an agent that strangers could reach through a rule.
pub(crate) fn exposure(db: &Db<'_>, agent: &Agent) -> Result<Vec<&'static str>> {
    let access = &agent.settings.access;
    let mut rights = Vec::new();
    if !db
        .agent_plugin_grants(&agent.id.to_string())?
        .grants
        .is_empty()
    {
        rights.push("plugin rights");
    }
    if access.mcps.as_ref().is_none_or(|mcps| !mcps.is_empty()) {
        rights.push("MCP connections");
    }
    if access
        .projects
        .as_ref()
        .is_none_or(|projects| projects.len() > 1)
    {
        rights.push("several projects");
    }
    if access.sandbox != "read-only" {
        rights.push("file writes and commands");
    }
    if access.delegation {
        rights.push("delegation");
    }
    if access.browser {
        rights.push("browser access");
    }
    if access.backend != "firecracker" {
        rights.push("native execution");
    }
    if access.installation {
        rights.push("installation access");
    }
    Ok(rights)
}

fn agents_used(definition: &HookRuleDefinition) -> Vec<String> {
    let mut agents = vec![definition.execution_agent_id.to_string()];
    validation::visit_actions(&validation::targets(definition), &mut |action| {
        if let RuleAction::StartAgent { agent_id, .. } = action
            && !agents.contains(&agent_id.to_string())
        {
            agents.push(agent_id.to_string());
        }
    });
    agents
}

fn creator(row: &RuleRow) -> Creator {
    Creator {
        account: row.creator_account_id.clone(),
        owner: row.creator_owner,
    }
}

/// Why the rule lost its rights, if it did. This lifts by itself when the right returns.
pub(crate) fn rights_lost(
    db: &Db<'_>,
    row: &RuleRow,
    definition: &HookRuleDefinition,
) -> Result<Option<String>> {
    let creator = creator(row);
    for agent in agents_used(definition) {
        let Some(profile) = db.agent(&agent)? else {
            return Ok(Some(
                "An agent this rule uses was deleted or merged. Its creator can choose another one."
                    .into(),
            ));
        };
        if !creator.uses_agent(db, &agent)? {
            return Ok(Some(format!(
                "Its creator no longer has access to {}.",
                profile.settings.name
            )));
        }
    }
    if let HookRuleTrigger::Plugin { instance_id, hook } = &definition.trigger
        && db
            .plugin_contribution(
                &definition.execution_agent_id.to_string(),
                &instance_id.to_string(),
                PluginContributionKind::Hook,
                hook,
            )?
            .is_none()
    {
        return Ok(Some(format!(
            "The execution agent no longer holds the hook {hook}."
        )));
    }
    Ok(None)
}

fn blocks(
    db: &Db<'_>,
    row: &RuleRow,
    definition: &HookRuleDefinition,
) -> Result<Vec<HookRuleBlock>> {
    let mut blocks = Vec::new();
    // Both apps use the first block as the rule's status. Ended membership
    // is permanent.
    if let Some(at) = row.membership_ended_at {
        blocks.push(HookRuleBlock {
            kind: HookRuleBlockKind::MembershipEnded,
            since: Some(at),
            reason: "Its creator left the installation. Duplicate it to use it again.".into(),
        });
    }
    if let Some(at) = row.disabled_at {
        blocks.push(HookRuleBlock {
            kind: HookRuleBlockKind::Disabled,
            since: Some(at),
            reason: if row.membership_ended_at.is_some() {
                "Disabled."
            } else {
                "Disabled. Its creator can enable it."
            }
            .into(),
        });
    }
    if let Some(at) = row.emergency_paused_at {
        blocks.push(HookRuleBlock {
            kind: HookRuleBlockKind::EmergencyPaused,
            since: Some(at),
            reason: "Paused by the installation owner, who alone can resume it.".into(),
        });
    }
    if let Some(at) = row.budget_exhausted_at {
        blocks.push(HookRuleBlock {
            kind: HookRuleBlockKind::BudgetExhausted,
            since: Some(at),
            reason: row.budget_reason.clone().unwrap_or_else(|| {
                "An hourly cap was exceeded. Its creator or the owner can resume it.".into()
            }),
        });
    }
    if let Some(reason) = rights_lost(db, row, definition)? {
        blocks.push(HookRuleBlock {
            kind: HookRuleBlockKind::RightsLost,
            since: None,
            reason,
        });
    }
    Ok(blocks)
}

fn allowed(
    db: &Db<'_>,
    row: &RuleRow,
    definition: &HookRuleDefinition,
    blocks: &[HookRuleBlock],
    viewer: &Viewer,
) -> Result<HookRuleAllowed> {
    let Some(account) = &viewer.account else {
        // Agents read with management authority and act through their own tools.
        return Ok(HookRuleAllowed {
            view_details: true,
            ..HookRuleAllowed::default()
        });
    };
    let mine = *account == row.creator_account_id;
    let ended = row.membership_ended_at.is_some();
    let person = Creator {
        account: account.clone(),
        owner: viewer.owner,
    };
    let mut duplicate = true;
    for agent in agents_used(definition) {
        duplicate &= person.uses_agent(db, &agent)?;
    }
    let execution = definition.execution_agent_id.to_string();
    let clock = matches!(definition.trigger, HookRuleTrigger::Clock { .. });
    Ok(HookRuleAllowed {
        edit: mine && !ended,
        enable: mine && !ended && row.disabled_at.is_some(),
        disable: mine && row.disabled_at.is_none(),
        duplicate,
        delete: mine || viewer.owner,
        emergency_pause: viewer.owner,
        lift_budget: (mine || viewer.owner) && row.budget_exhausted_at.is_some(),
        run_now: clock && mine && blocks.is_empty(),
        view_details: mine || viewer.owner || person.uses_agent(db, &execution)?,
    })
}

fn uuid(value: &str) -> Result<uuid::Uuid> {
    uuid::Uuid::parse_str(value).map_err(|_| Error::bad("Invalid saved rule identifier."))
}

fn next_run(db: &Db<'_>, row: &RuleRow, blocks: &[HookRuleBlock]) -> Result<Option<i64>> {
    if !blocks.is_empty() {
        return Ok(None);
    }
    Ok(db
        .hook_rule_schedule(&row.id)?
        .and_then(|schedule| schedule.next_run))
}

fn view(db: &Db<'_>, id: &str, viewer: &Viewer, actor: &Actor) -> Result<HookRule> {
    let (row, version) = current(db, id)?;
    let definition = version.definition.clone();
    let blocks = blocks(db, &row, &definition)?;
    let allowed = allowed(db, &row, &definition, &blocks, viewer)?;
    let next_run = next_run(db, &row, &blocks)?;
    // A public write can return an existing rule, including on an idempotent
    // retry. Acting for its creator does not confer the grant's read scope.
    let repeated_overlap = if actor.require_scope("read").is_ok() {
        engine::repeated_overlap(db, &row, allowed.view_details)?
    } else {
        None
    };
    Ok(HookRule {
        id: HookRuleId(uuid(&row.id)?),
        creator_account_id: row.creator_account_id.clone(),
        revision: row.revision.clone(),
        version: row.version,
        blocks,
        repeated_overlap,
        allowed,
        warnings: validation::warnings(db, &definition, &row.creator_account_id)?,
        native_authority: version.native_authority(),
        source: version.source,
        conversation_id: version
            .conversation_id
            .as_deref()
            .and_then(|id| uuid::Uuid::parse_str(id).ok()),
        next_run,
        created_at: row.created_at,
        updated_at: row.updated_at,
        definition,
    })
}

fn summary(db: &Db<'_>, row: &RuleRow, viewer: &Viewer) -> Result<HookRuleSummary> {
    let version = required(
        db.hook_rule_version(&row.id, row.version)?,
        "Rule version not found",
    )?;
    let definition = &version.definition;
    let mut started_agent_ids = Vec::new();
    let mut started_project_ids = Vec::new();
    let mut tool_instance_ids = Vec::new();
    validation::visit_actions(
        &validation::targets(definition),
        &mut |action| match action {
            RuleAction::StartAgent {
                agent_id,
                project_id,
                ..
            } => {
                if !started_agent_ids.contains(agent_id) {
                    started_agent_ids.push(*agent_id);
                }

                if let Some(project) = project_id
                    && !started_project_ids.contains(project)
                {
                    started_project_ids.push(*project);
                }
            }
            RuleAction::CallTool { instance_id, .. }
                if !tool_instance_ids.contains(instance_id) =>
            {
                tool_instance_ids.push(*instance_id);
            }
            _ => {}
        },
    );
    let blocks = blocks(db, row, definition)?;
    let allowed = allowed(db, row, definition, &blocks, viewer)?;
    let next_run = next_run(db, row, &blocks)?;
    Ok(HookRuleSummary {
        id: HookRuleId(uuid(&row.id)?),
        name: definition.name.clone(),
        description: definition.description.clone(),
        creator_account_id: row.creator_account_id.clone(),
        revision: row.revision.clone(),
        version: row.version,
        trigger: definition.trigger.clone(),
        execution_agent_id: definition.execution_agent_id,
        started_agent_ids,
        started_project_ids: Some(started_project_ids),
        tool_instance_ids,
        blocks,
        repeated_overlap: engine::repeated_overlap(db, row, allowed.view_details)?,
        allowed,
        next_run,
        updated_at: row.updated_at,
    })
}

fn new_row(id: String, writer: &Writer, disabled: bool) -> RuleRow {
    let at = now();
    RuleRow {
        id,
        creator_account_id: writer.creator.account.clone(),
        creator_access_id: writer.access_id.clone(),
        creator_owner: writer.creator.owner,
        revision: String::new(),
        version: 0,
        disabled_at: disabled.then_some(at),
        emergency_paused_at: None,
        budget_exhausted_at: None,
        budget_reason: None,
        membership_ended_at: None,
        created_at: at,
        updated_at: at,
    }
}

fn creation_id(requested: Option<HookRuleId>) -> Result<String> {
    match requested {
        Some(id) if id.0.get_version() != Some(uuid::Version::Random) => {
            Err(Error::bad("creationId must be a random UUID"))
        }
        Some(id) => Ok(id.to_string()),
        None => Ok(uuid::Uuid::new_v4().to_string()),
    }
}

/// A new rule's identity must be available across resources and retained origins.
fn fresh_identity(db: &Db<'_>, id: &str) -> Result<()> {
    if db.agent(id)?.is_some() || db.project(id)?.is_some() {
        return Err(Error::conflict(
            "This creation identity belongs to a different resource.",
        ));
    }
    if db.hook_rule_identity_claimed(id)? {
        return Err(Error::conflict(
            "This creation identity belongs to another rule or its conversation history.",
        ));
    }
    Ok(())
}

// Run asynchronous checks outside the transaction, but apply their result
// only to a fresh write. An earlier save may have committed even if the
// client lost its response and the worker is now unavailable.
async fn prepare_write(s: &Service, definition: &HookRuleDefinition) -> Result<Instances> {
    code::verify(s, definition).await?;
    let instances = instances(s, definition).await?;
    refresh_native(s, definition).await?;
    Ok(instances)
}

pub(crate) async fn create(
    s: &Service,
    input: CreateHookRuleInput,
    actor: Actor,
) -> Result<HookRule> {
    actor.require_scope("manage")?;
    actor.recheck().await?;
    let rule = creation_id(input.creation_id)?;
    let prepared = prepare_write(s, &input.definition).await;
    let _authors = s.memberships.authors.lock().await;
    actor.recheck().await?;
    let author = Author::resolve(s, &actor).await?;
    s.store
        .transaction(move |db| {
            actor.authorize(db)?;
            let writer = author.writer(db)?;
            let viewer = writer.viewer();
            if let Some(existing) = db.hook_rule(&rule)? {
                if existing.creator_account_id != writer.creator.account {
                    return Err(Error::conflict(
                        "This creation identity belongs to another rule.",
                    ));
                }
                return view(db, &rule, &viewer, &actor);
            }
            let instances = prepared?;
            author.unblocked(db, &writer)?;
            fresh_identity(db, &rule)?;
            let mut row = new_row(rule.clone(), &writer, !input.enabled);
            save_version(db, &mut row, &input.definition, &writer, &instances)?;
            db.audit(
                "hook_rule.created",
                &json!({ "ruleId": row.id, "creator": row.creator_account_id }),
            )?;
            warn_open(db, &author, &writer, &rule, &input.definition)?;
            view(db, &rule, &viewer, &actor)
        })
        .await
}

pub(crate) async fn replace(
    s: &Service,
    input: ReplaceHookRuleInput,
    actor: Actor,
) -> Result<HookRule> {
    actor.require_scope("manage")?;
    actor.recheck().await?;
    let prepared = prepare_write(s, &input.definition).await;
    let _authors = s.memberships.authors.lock().await;
    actor.recheck().await?;
    let author = Author::resolve(s, &actor).await?;
    let rule = input.rule_id.to_string();
    s.store
        .transaction(move |db| {
            actor.authorize(db)?;
            let writer = author.writer(db)?;
            let viewer = writer.viewer();
            let mut row = required(db.hook_rule(&rule)?, "Rule not found")?;
            if row.creator_account_id != writer.creator.account {
                return Err(Error::forbidden(
                    "Only its creator can change this rule. Duplicate it to make your own.",
                ));
            }
            if row.membership_ended_at.is_some() {
                return Err(Error::conflict(
                    "This rule's membership ended. Duplicate it to use it again.",
                ));
            }
            if row.revision != input.revision {
                return Err(Error::conflict(
                    "This rule changed. Reload it before saving.",
                ));
            }
            let instances = prepared?;
            author.unblocked(db, &writer)?;
            save_version(db, &mut row, &input.definition, &writer, &instances)?;
            db.audit(
                "hook_rule.replaced",
                &json!({ "ruleId": row.id, "version": row.version }),
            )?;
            warn_open(db, &author, &writer, &rule, &input.definition)?;
            view(db, &rule, &viewer, &actor)
        })
        .await
}

/// What an agent may do to a rule's state, for the person of its eligible conversation.
#[derive(Clone, Copy, PartialEq)]
enum AgentChange {
    /// Never: emergency pauses and budgets are lifted by people only.
    Refused,
    /// Only while no rule of the person is paused in an emergency or out of budget.
    Unblocked,
    /// Always: disabling only reduces what the person's rules do.
    Allowed,
}

/// State changes need no fresh membership: they only reduce what the rule does, or
/// lift a block its own holder may lift.
async fn change_state<F>(
    s: &Service,
    rule: HookRuleId,
    actor: Actor,
    agent: AgentChange,
    change: F,
) -> Result<HookRule>
where
    F: FnOnce(&Db<'_>, &mut RuleRow, &Viewer) -> Result<&'static str> + Send + 'static,
{
    actor.require_scope("manage")?;
    actor.recheck().await?;
    let _authors = match &actor {
        Actor::Installation(..) => Some(s.memberships.authors.lock().await),
        _ => None,
    };
    let eligibility = match &actor {
        Actor::Installation(..) if agent == AgentChange::Refused => {
            return Err(Error::forbidden(
                "An agent never pauses a rule in an emergency nor resumes its budget.",
            ));
        }
        Actor::Installation(bearer, _) => Some(Author::Agent(
            bearer.clone(),
            Eligibility::observe(s).await?,
        )),
        _ => None,
    };
    let viewer = actor.viewer();
    let rule = rule.to_string();
    s.store
        .transaction(move |db| {
            actor.authorize(db)?;
            // An agent acts for its person only: never with the owner's authority.
            let viewer = match &eligibility {
                Some(author) => {
                    let writer = author.writer(db)?;
                    if agent == AgentChange::Unblocked {
                        author.unblocked(db, &writer)?;
                    }
                    Viewer {
                        account: Some(writer.creator.account),
                        owner: false,
                    }
                }
                None => viewer,
            };
            let mut row = required(db.hook_rule(&rule)?, "Rule not found")?;
            let action = change(db, &mut row, &viewer)?;
            if row.disabled_at.is_some() {
                engine::stop_rule(db, &row.id, "The rule was disabled.")?;
            }
            if row.emergency_paused_at.is_some() {
                engine::stop_rule(db, &row.id, "The owner paused the rule in an emergency.")?;
            }
            row.revision = id();
            row.updated_at = now();
            db.save_hook_rule(&row)?;
            if let Some(version) = db.hook_rule_version(&row.id, row.version)? {
                engine::clock::sync_schedule(db, &row, &version.definition, false)?;
            }
            db.audit(action, &json!({ "ruleId": row.id }))?;
            view(db, &rule, &viewer, &actor)
        })
        .await
}

fn mine(row: &RuleRow, viewer: &Viewer) -> bool {
    viewer.account.as_deref() == Some(row.creator_account_id.as_str())
}

pub(crate) async fn set_enabled(
    s: &Service,
    input: SetHookRuleEnabledInput,
    actor: Actor,
) -> Result<HookRule> {
    let agent = if input.enabled {
        AgentChange::Unblocked
    } else {
        AgentChange::Allowed
    };
    change_state(s, input.rule_id, actor, agent, move |_, row, viewer| {
        if !mine(row, viewer) {
            return Err(Error::forbidden(
                "Only its creator can enable or disable this rule. The owner can pause it in an emergency.",
            ));
        }
        if input.enabled {
            if row.membership_ended_at.is_some() {
                return Err(Error::conflict(
                    "This rule's membership ended. Duplicate it to use it again.",
                ));
            }
            row.disabled_at = None;
            Ok("hook_rule.enabled")
        } else {
            row.disabled_at.get_or_insert_with(now);
            Ok("hook_rule.disabled")
        }
    })
    .await
}

pub(crate) async fn set_emergency_pause(
    s: &Service,
    input: SetHookRuleEmergencyPauseInput,
    actor: Actor,
) -> Result<HookRule> {
    change_state(
        s,
        input.rule_id,
        actor,
        AgentChange::Refused,
        move |_, row, viewer| {
            if !viewer.owner {
                return Err(Error::forbidden(
                    "Only the installation owner can pause a rule in an emergency.",
                ));
            }
            if input.paused {
                row.emergency_paused_at.get_or_insert_with(now);
                Ok("hook_rule.emergency_paused")
            } else {
                row.emergency_paused_at = None;
                Ok("hook_rule.emergency_resumed")
            }
        },
    )
    .await
}

pub(crate) async fn lift_budget(
    s: &Service,
    input: HookRuleInput,
    actor: Actor,
) -> Result<HookRule> {
    change_state(
        s,
        input.rule_id,
        actor,
        AgentChange::Refused,
        move |db, row, viewer| {
            if !mine(row, viewer) && !viewer.owner {
                return Err(Error::forbidden(
                    "Only its creator or the installation owner can resume this rule's budget.",
                ));
            }
            if row.budget_exhausted_at.is_some() {
                engine::reset_budget(db, &row.id)?;
                row.budget_exhausted_at = None;
            }
            row.budget_reason = None;
            Ok("hook_rule.budget_resumed")
        },
    )
    .await
}

pub(crate) async fn run_now(
    s: &Service,
    input: HookRuleInput,
    actor: Actor,
) -> Result<HookRuleTriggering> {
    engine::clock::run_now(s, input, actor).await
}

/// A project's explicit selection belongs to a schedule until its current version changes.
pub(crate) fn clock_rule_uses_project(db: &Db<'_>, project: &str) -> Result<bool> {
    let mut statement = db.0.prepare_cached(
        "SELECT v.definition FROM hook_rules r JOIN hook_rule_versions v
         ON v.rule_id=r.id AND v.version=r.version
         WHERE json_extract(v.definition,'$.trigger.type')='clock'",
    )?;
    let definitions = statement.query_map([], |row| row.get::<_, String>(0))?;
    for definition in definitions {
        let definition: HookRuleDefinition = serde_json::from_str(&definition?)?;
        let mut used = false;
        validation::visit_actions(&validation::targets(&definition), &mut |action| {
            if let RuleAction::StartAgent {
                project_id: Some(id),
                ..
            } = action
            {
                used |= id.to_string() == project;
            }
        });
        if used {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) async fn preview_schedule(
    s: &Service,
    input: SchedulePreviewInput,
    actor: Actor,
) -> Result<SchedulePreviewOutput> {
    actor.require_scope("read")?;
    actor.recheck().await?;
    s.store.read(move |db| actor.authorize(db)).await?;
    if !(1..=20).contains(&input.count) {
        return Err(Error::bad("Choose between 1 and 20 schedule occurrences."));
    }
    let occurrences =
        crate::service::next_occurrences(&input.cron, &input.timezone, now(), input.count.into())?;
    Ok(SchedulePreviewOutput {
        occurrences,
        timezone: input.timezone,
    })
}

pub(crate) async fn duplicate(
    s: &Service,
    input: DuplicateHookRuleInput,
    actor: Actor,
) -> Result<HookRule> {
    actor.require_scope("manage")?;
    actor.recheck().await?;
    let copy = creation_id(input.creation_id)?;
    let source = input.rule_id.to_string();
    let source_id = source.clone();
    let definition = s
        .store
        .read(move |db| Ok(current(db, &source_id)?.1.definition))
        .await?;
    let instances = instances(s, &definition).await?;
    refresh_native(s, &definition).await?;
    let _authors = s.memberships.authors.lock().await;
    actor.recheck().await?;
    let author = Author::resolve(s, &actor).await?;
    s.store
        .transaction(move |db| {
            actor.authorize(db)?;
            let mut writer = author.writer(db)?;
            if !author.agent() {
                writer.source = HookRuleSource::Duplicate;
            }
            let viewer = writer.viewer();
            if let Some(existing) = db.hook_rule(&copy)? {
                if existing.creator_account_id != writer.creator.account {
                    return Err(Error::conflict(
                        "This creation identity belongs to another rule.",
                    ));
                }
                return view(db, &copy, &viewer, &actor);
            }
            author.unblocked(db, &writer)?;
            fresh_identity(db, &copy)?;
            let (source_row, version) = current(db, &source)?;
            if author.agent() && source_row.creator_account_id != writer.creator.account {
                return Err(Error::forbidden(
                    "An agent duplicates only rules of the person of its conversation.",
                ));
            }
            if author.agent()
                && (source_row.emergency_paused_at.is_some()
                    || source_row.budget_exhausted_at.is_some())
            {
                return Err(Error::forbidden(
                    "An agent never duplicates a rule paused in an emergency or out of budget.",
                ));
            }
            for agent in agents_used(&version.definition) {
                if !writer.creator.uses_agent(db, &agent)? {
                    return Err(Error::forbidden(
                        "You can duplicate a rule only with access to every agent it uses.",
                    ));
                }
            }
            // A duplicate starts disabled and belongs to whoever duplicates it.
            let mut row = new_row(copy.clone(), &writer, true);
            save_version(db, &mut row, &version.definition, &writer, &instances)?;
            db.audit(
                "hook_rule.duplicated",
                &json!({ "ruleId": row.id, "sourceId": source }),
            )?;
            warn_open(db, &author, &writer, &copy, &version.definition)?;
            view(db, &copy, &viewer, &actor)
        })
        .await
}

pub(crate) async fn delete(s: &Service, input: HookRuleInput, actor: Actor) -> Result<()> {
    actor.require_scope("manage")?;
    actor.recheck().await?;
    let _authors = match &actor {
        Actor::Installation(..) => Some(s.memberships.authors.lock().await),
        _ => None,
    };
    let author = match &actor {
        Actor::Installation(bearer, _) => Some(Author::Agent(
            bearer.clone(),
            Eligibility::observe(s).await?,
        )),
        _ => None,
    };
    let viewer = actor.viewer();
    let rule = input.rule_id.to_string();
    s.store
        .transaction(move |db| {
            actor.authorize(db)?;
            // An agent deletes only its person's rules, and none while one is blocked.
            let viewer = match &author {
                Some(author) => {
                    let writer = author.writer(db)?;
                    author.unblocked(db, &writer)?;
                    Viewer {
                        account: Some(writer.creator.account),
                        owner: false,
                    }
                }
                None => viewer,
            };
            let row = required(db.hook_rule(&rule)?, "Rule not found")?;
            if !mine(&row, &viewer) && !viewer.owner {
                return Err(Error::forbidden(
                    "Only its creator or the installation owner can delete this rule.",
                ));
            }
            db.delete_hook_rule(&rule)?;
            db.audit("hook_rule.deleted", &json!({ "ruleId": rule }))
        })
        .await
}

pub(crate) async fn get(s: &Service, input: HookRuleInput, actor: Actor) -> Result<HookRule> {
    actor.require_scope("read")?;
    actor.recheck().await?;
    let viewer = actor.viewer();
    s.store
        .read(move |db| {
            actor.authorize(db)?;
            view(db, &input.rule_id.to_string(), &viewer, &actor)
        })
        .await
}

/// Every member sees every rule and its state.
pub(crate) async fn list(
    s: &Service,
    input: ListHookRulesInput,
    actor: Actor,
) -> Result<ListHookRulesOutput> {
    actor.require_scope("read")?;
    actor.recheck().await?;
    let viewer = actor.viewer();
    s.store
        .read(move |db| {
            // The immutable version can disappear through the rule's deletion
            // cascade. Keep the rows, versions and filters in one read snapshot.
            let snapshot = db.0.unchecked_transaction()?;
            actor.authorize(db)?;
            let filtered = (input.agent_id.is_some() || input.instance_id.is_some()).then(|| {
                db.hook_rules_using(
                    input.agent_id.map(|id| id.to_string()).as_deref(),
                    input.instance_id.map(|id| id.to_string()).as_deref(),
                )
            });
            let filtered = filtered.transpose()?;
            let mut rules = Vec::new();
            for row in db.hook_rules()? {
                if filtered.as_ref().is_some_and(|ids| !ids.contains(&row.id))
                    && !directs_by_key(db, &row, &input)?
                {
                    continue;
                }
                rules.push(summary(db, &row, &viewer)?);
            }
            snapshot.commit()?;
            Ok(ListHookRulesOutput { rules })
        })
        .await
}

/// A rule that steers or answers by key directs the agents of the conversations bound
/// to its creator's keys, which listing the rules of an agent includes.
fn directs_by_key(db: &Db<'_>, row: &RuleRow, input: &ListHookRulesInput) -> Result<bool> {
    let (Some(agent), None) = (input.agent_id, input.instance_id) else {
        return Ok(false);
    };
    directs_by_key_for_agent(db, row, &agent.to_string())
}

fn directs_by_key_for_agent(db: &Db<'_>, row: &RuleRow, agent_id: &str) -> Result<bool> {
    let Some(version) = db.hook_rule_version(&row.id, row.version)? else {
        return Ok(false);
    };
    version_directs_by_key(db, row, &version, agent_id)
}

fn version_directs_by_key(
    db: &Db<'_>,
    row: &RuleRow,
    version: &VersionRow,
    agent_id: &str,
) -> Result<bool> {
    let mut directs = false;
    validation::visit_actions(&validation::targets(&version.definition), &mut |action| {
        directs |= validation::directs_by_key(action);
    });
    Ok(directs
        && engine::conversations::keyed_agents(db, &row.creator_account_id)?
            .iter()
            .any(|id| id == agent_id))
}

fn pending_rule_reaches(db: &Db<'_>, row: &RuleRow, agent_id: &str) -> Result<bool> {
    for number in db.pending_rule_versions(&row.id)? {
        if number == row.version {
            continue;
        }
        let version = required(
            db.hook_rule_version(&row.id, number)?,
            "Pending rule version not found",
        )?;
        if agents_used(&version.definition)
            .iter()
            .any(|id| id == agent_id)
            || version_directs_by_key(db, row, &version, agent_id)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Returns every live hook rule that can invoke, start, or direct conversations of `agent_id`
/// (including rules directing conversations by key, per ADR-0075). Preserves distinct rule
/// entries even when two rules share a display name.
pub(crate) fn agent_audience_names(db: &Db<'_>, agent_id: &str) -> Result<Vec<String>> {
    other_agent_audience_names(db, agent_id, None)
}

/// Existing profiles may be maintained by the owner of their current rules.
/// Retained work on older versions and reused identities remain protected.
pub(crate) fn other_agent_audience_names(
    db: &Db<'_>,
    agent_id: &str,
    except_owner: Option<&str>,
) -> Result<Vec<String>> {
    let direct_ids = db.hook_rules_using(Some(agent_id), None)?;
    let mut entries: Vec<(String, String)> = Vec::new();
    for row in db.hook_rules()? {
        if row.membership_ended_at.is_some() {
            continue;
        }
        let exempt = except_owner == Some(row.creator_account_id.as_str());
        if (exempt
            || !direct_ids.contains(&row.id) && !directs_by_key_for_agent(db, &row, agent_id)?)
            && !pending_rule_reaches(db, &row, agent_id)?
        {
            continue;
        }
        let name = db
            .hook_rule_version(&row.id, row.version)?
            .map(|v| v.definition.name)
            .filter(|name| !name.trim().is_empty())
            .unwrap_or_else(|| row.id.clone());
        entries.push((name, row.id));
    }
    entries.sort();
    Ok(entries.into_iter().map(|(name, _)| name).collect())
}

pub(crate) async fn versions(
    s: &Service,
    input: ListHookRuleVersionsInput,
    actor: Actor,
) -> Result<ListHookRuleVersionsOutput> {
    actor.require_scope("read")?;
    actor.recheck().await?;
    s.store
        .read(move |db| {
            actor.authorize(db)?;
            let rule = input.rule_id.to_string();
            required(db.hook_rule(&rule)?, "Rule not found")?;
            let newest = match input.cursor {
                None => u32::MAX,
                Some(cursor) => cursor
                    .parse::<u32>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| Error::bad("Invalid version cursor."))?,
            };
            let (page, next_cursor) = db.hook_rule_versions(&rule, newest)?;
            let versions = page
                .into_iter()
                .map(|version| HookRuleVersion {
                    version: version.version,
                    saved_by_account_id: version.saved_by.clone(),
                    source: version.source,
                    conversation_id: version
                        .conversation_id
                        .as_deref()
                        .and_then(|id| uuid::Uuid::parse_str(id).ok()),
                    native_authority: version.native_authority(),
                    saved_at: version.saved_at,
                    definition: version.definition,
                })
                .collect();
            Ok(ListHookRuleVersionsOutput {
                versions,
                next_cursor,
            })
        })
        .await
}

/// Checks a definition as its saving would, without writing. The editor uses it while
/// the creator edits.
pub(crate) async fn validate(
    s: &Service,
    input: ValidateHookRuleInput,
    actor: Actor,
) -> Result<ValidateHookRuleOutput> {
    actor.require_scope("read")?;
    actor.recheck().await?;
    let from_code = input.code.is_some();
    let definition = match (input.code, input.definition) {
        (Some(source), None) => code::compile(s, source).await?,
        (None, Some(definition)) => {
            code::verify(s, &definition).await?;
            definition
        }
        _ => return Err(Error::bad("Provide either code or definition.")),
    };
    let instances = instances(s, &definition).await?;
    let viewer = actor.viewer();
    s.store
        .read(move |db| {
            actor.authorize(db)?;
            let stored = input
                .rule_id
                .as_ref()
                .map(|rule| db.hook_rule(&rule.to_string()))
                .transpose()?
                .flatten();
            let creator = match (&stored, &viewer.account) {
                (Some(rule), _) => creator(rule),
                (_, Some(account)) => Creator {
                    account: account.clone(),
                    owner: viewer.owner,
                },
                // An agent's eventual writes act for a person; check with the owner's reach.
                (_, None) => Creator {
                    account: String::new(),
                    owner: true,
                },
            };
            let origin = viewer
                .account
                .clone()
                .map_or(Origin::Unknown, Origin::Human);
            let mut checked = validation::check(
                db,
                &validation::Request {
                    definition: &definition,
                    creator: &creator,
                    instances: &instances,
                    origin: &origin,
                },
            )?;
            let previous = stored
                .as_ref()
                .map(|rule| db.hook_rule_version(&rule.id, rule.version))
                .transpose()?
                .flatten()
                .map(|version| version.definition);
            if let Some(problem) = code::conversion_problem(previous.as_ref(), &definition)? {
                checked.problems.push(problem);
            }
            if definition.handler.is_some()
                && let Some(rule) = &stored
                && let Some(problem) = engine::handler_snapshot_problem(db, &rule.id, None)?
            {
                checked.problems.push(problem);
            }
            if stored
                .as_ref()
                .is_none_or(|rule| rule.disabled_at.is_none())
            {
                let trigger = previous.as_ref().map(|old| &old.trigger);
                if let Some(problem) = new_clock_date_problem(&definition.trigger, trigger, now()) {
                    checked.problems.push(problem);
                }
            }
            Ok(ValidateHookRuleOutput {
                definition: ((from_code || definition.handler.is_some())
                    && checked.problems.is_empty())
                .then_some(definition),
                problems: checked.problems,
                warnings: checked.warnings,
            })
        })
        .await
}

/// Shows what a definition would do with recent events, without doing it.
pub(crate) async fn try_rule(
    s: &Service,
    input: TryHookRuleInput,
    actor: Actor,
) -> Result<TryHookRuleOutput> {
    let checked = validate(
        s,
        ValidateHookRuleInput {
            rule_id: input.rule_id,
            code: None,
            definition: Some(input.definition.clone()),
        },
        actor.clone(),
    )
    .await?;
    if let Some(problem) = checked.problems.first() {
        return Err(Error::bad(format!(
            "Fix this rule before trying it: {}",
            problem.message
        )));
    }

    let viewer = actor.viewer();
    let rule = input.rule_id.map(|rule| rule.to_string());
    let edited = rule.clone();
    let (creator, creator_owner) = s
        .store
        .read(move |db| {
            actor.authorize(db)?;
            let Some(rule) = edited else {
                return Ok((viewer.account, viewer.owner));
            };
            let row = required(db.hook_rule(&rule)?, "Rule not found")?;
            // Its history and remembered values are the creator's.
            if !viewer.owner
                && viewer
                    .account
                    .is_some_and(|account| account != row.creator_account_id)
            {
                return Err(Error::forbidden(
                    "Only the creator of a rule or the installation owner can try it.",
                ));
            }
            Ok((Some(row.creator_account_id), row.creator_owner))
        })
        .await?;
    engine::trial::run(
        s,
        engine::trial::Trying {
            definition: input.definition,
            rule,
            creator,
            creator_owner,
        },
    )
    .await
}

/// Every member sees the state of every triggering; its details only who may see them.
pub(crate) async fn triggerings(
    s: &Service,
    input: ListHookRuleTriggeringsInput,
    actor: Actor,
) -> Result<ListHookRuleTriggeringsOutput> {
    actor.require_scope("read")?;
    actor.recheck().await?;
    let viewer = actor.viewer();
    s.store
        .read(move |db| {
            let snapshot = db.0.unchecked_transaction()?;
            actor.authorize(db)?;
            let history = engine::list(db, &input, &viewer)?;
            snapshot.commit()?;
            Ok(history)
        })
        .await
}

/// What the rules ran and still have to run in a period. Like the state of a
/// triggering, every member sees it.
pub(crate) async fn runs(
    s: &Service,
    input: ListHookRuleRunsInput,
    actor: Actor,
) -> Result<ListHookRuleRunsOutput> {
    const LONGEST_PERIOD: i64 = 42 * 86_400_000;

    actor.require_scope("read")?;
    actor.recheck().await?;
    let length = input.to.checked_sub(input.from);
    if input.from < 0 || !length.is_some_and(|length| (1..=LONGEST_PERIOD).contains(&length)) {
        return Err(Error::bad("Choose a period of at most 42 days."));
    }
    s.store
        .read(move |db| {
            let snapshot = db.0.unchecked_transaction()?;
            actor.authorize(db)?;
            let rows = match input.rule_id {
                Some(id) => vec![required(db.hook_rule(&id.to_string())?, "Rule not found")?],
                None => db.hook_rules()?,
            };
            let mut runs = Vec::new();
            let mut upcoming = Vec::new();
            let mut latest = Vec::new();
            let mut runs_truncated = Vec::new();
            let mut upcoming_truncated = Vec::new();

            for row in rows {
                let rule_id = HookRuleId(uuid(&row.id)?);
                let history = engine::runs(db, &row, input.from, input.to)?;
                runs.extend(history.runs);
                latest.extend(history.latest);
                if history.truncated {
                    runs_truncated.push(rule_id);
                }

                let version = required(
                    db.hook_rule_version(&row.id, row.version)?,
                    "Rule version not found",
                )?;
                let definition = &version.definition;
                let blocks = blocks(db, &row, definition)?;
                let Some(next) = next_run(db, &row, &blocks)? else {
                    continue;
                };
                let (times, more) =
                    engine::clock::upcoming(&definition.trigger, next, input.from, input.to)?;
                if more {
                    upcoming_truncated.push(rule_id);
                }
                upcoming.extend(
                    times
                        .into_iter()
                        .map(|at| HookRuleOccurrence { rule_id, at }),
                );
            }
            snapshot.commit()?;

            runs.sort_by_key(|run: &HookRuleRun| (run.created_at, run.id));
            upcoming.sort_by_key(|run| (run.at, run.rule_id.0));
            Ok(ListHookRuleRunsOutput {
                runs,
                upcoming,
                latest,
                runs_truncated,
                upcoming_truncated,
            })
        })
        .await
}

pub(crate) async fn triggering(
    s: &Service,
    input: HookRuleTriggeringInput,
    actor: Actor,
) -> Result<HookRuleTriggering> {
    actor.require_scope("read")?;
    actor.recheck().await?;
    let viewer = actor.viewer();
    s.store
        .read(move |db| {
            let snapshot = db.0.unchecked_transaction()?;
            actor.authorize(db)?;
            let triggering = engine::get(db, &input.triggering_id.to_string(), &viewer)?;
            snapshot.commit()?;
            Ok(triggering)
        })
        .await
}

/// The agents a person may designate: the owner, public clients and agents reach all.
async fn usable_agents(s: &Service, actor: &Actor) -> Result<Vec<AgentId>> {
    match actor {
        Actor::Person(identity) => crate::agent_access::usable_now(s, identity.clone()).await,
        _ => Ok(s
            .store
            .agents()
            .await?
            .into_iter()
            .map(|agent| agent.id)
            .collect()),
    }
}

pub(crate) async fn catalog(
    s: &Service,
    input: GetHookRuleCatalogInput,
    actor: Actor,
) -> Result<HookRuleCatalog> {
    actor.require_scope("read")?;
    actor.recheck().await?;
    let usable = usable_agents(s, &actor).await?;
    let catalog = catalog::build(s, usable, input.agent_id).await?;
    actor.recheck().await?;
    s.store.read(move |db| actor.authorize(db)).await?;
    Ok(catalog)
}

/// The instances on which an agent the caller may use holds a grant: their templates
/// are offered, like the catalog's hooks and tools.
async fn offered_instances(s: &Service, actor: &Actor) -> Result<BTreeSet<String>> {
    let usable = usable_agents(s, actor)
        .await?
        .into_iter()
        .map(|agent| agent.to_string())
        .collect::<Vec<_>>();
    s.store
        .read(move |db| {
            let mut granted = BTreeSet::new();
            for agent in &usable {
                for grant in db.agent_plugin_grants(agent)?.grants {
                    granted.insert(grant.instance_id.to_string());
                }
            }
            Ok(granted)
        })
        .await
}

/// The rule templates of the offered instances.
pub(crate) async fn list_templates(
    s: &Service,
    input: ListHookRuleTemplatesInput,
    actor: Actor,
) -> Result<ListHookRuleTemplatesOutput> {
    actor.require_scope("read")?;
    actor.recheck().await?;
    let granted = offered_instances(s, &actor).await?;
    let instances = s.store.plugin_instances().await?;
    let mut templates = Vec::new();
    for instance in instances {
        if !granted.contains(&instance.id)
            || input
                .instance_id
                .is_some_and(|only| only.to_string() != instance.id)
        {
            continue;
        }
        let Ok(package) = crate::plugins::registry::active(s, &instance.plugin_id).await else {
            continue;
        };
        let Ok(instance_id) = uuid::Uuid::parse_str(&instance.id).map(PluginInstanceId) else {
            continue;
        };
        for template in package.manifest.rule_templates {
            templates.push(HookRuleTemplate {
                instance_id,
                instance_name: instance.name.clone(),
                plugin_id: instance.plugin_id.clone(),
                plugin_version: package.manifest.version.clone(),
                template,
            });
        }
    }
    actor.recheck().await?;
    s.store.read(move |db| actor.authorize(db)).await?;
    Ok(ListHookRuleTemplatesOutput { templates })
}

/// Retry identity only: no package or template reference is retained.
#[derive(serde::Serialize, serde::Deserialize)]
struct TemplateCreation {
    creator_account_id: String,
    rule_ids: Vec<String>,
}

fn template_creation(
    db: &Db<'_>,
    key: &str,
    viewer: &Viewer,
    actor: &Actor,
) -> Result<Option<InstallHookRuleTemplateOutput>> {
    let Some(creation) = db.kv_as::<TemplateCreation>(key)? else {
        return Ok(None);
    };
    if viewer.account.as_ref() != Some(&creation.creator_account_id) {
        return Err(Error::conflict(
            "This creation identity belongs to another account.",
        ));
    }
    let mut rules = Vec::new();
    for id in creation.rule_ids {
        let row = db.hook_rule(&id)?.ok_or_else(|| {
            Error::conflict("Some installed rules were deleted since. Install the template again with a new creation identity.")
        })?;
        if row.creator_account_id != creation.creator_account_id {
            return Err(Error::conflict(
                "This creation identity belongs to another account.",
            ));
        }
        rules.push(view(db, &id, viewer, actor)?);
    }
    Ok(Some(InstallHookRuleTemplateOutput { rules }))
}

/// Creates one ordinary rule per template rule, all or none, through the same checks as
/// [`create`]. The rules belong to the installer and keep no link to the template.
pub(crate) async fn install_template(
    s: &Service,
    input: InstallHookRuleTemplateInput,
    actor: Actor,
) -> Result<InstallHookRuleTemplateOutput> {
    actor.require_scope("manage")?;
    actor.recheck().await?;
    let retry_requested = input.creation_id.is_some();
    let creation = creation_id(input.creation_id)?;
    let creation_key = format!("hook-rule-template-creation:{creation}");
    // Completed retries do not depend on a template that may since have changed or
    // disappeared. Membership and the rule-write provenance gate still apply.
    if retry_requested {
        let _authors = s.memberships.authors.lock().await;
        actor.recheck().await?;
        let author = Author::resolve(s, &actor).await?;
        let retry_actor = actor.clone();
        let retry_key = creation_key.clone();
        let existing = s
            .store
            .read(move |db| {
                retry_actor.authorize(db)?;
                let writer = author.writer(db)?;
                let viewer = writer.viewer();
                template_creation(db, &retry_key, &viewer, &retry_actor)
            })
            .await?;
        if let Some(existing) = existing {
            return Ok(existing);
        }
    }
    let instance = input.instance_id.to_string();
    // Like the listing, only instances on which an agent the caller may use holds a grant.
    let offered = offered_instances(s, &actor).await?;
    let connection = s.store.plugin_instance(&instance).await?;
    let Some(connection) = connection.filter(|_| offered.contains(&instance)) else {
        return Err(Error::not_found(
            "No agent you may use holds a grant on this plugin instance.",
        ));
    };
    let package = crate::plugins::registry::active(s, &connection.plugin_id)
        .await
        .map_err(|_| {
            Error::conflict("This plugin is not active. The owner approves it in Plugins.")
        })?;
    let template = package
        .manifest
        .rule_template(&input.template)
        .cloned()
        .ok_or_else(|| Error::not_found("This plugin offers no such rule template."))?;
    let values = templates::values(&template, &input.parameters)?;
    let definitions = templates::instantiate(&package.manifest, &template, &instance, &values)
        .map_err(Error::bad)?;
    let mut known = Instances::default();
    for definition in &definitions {
        known.0.extend(instances(s, definition).await?.0);
        refresh_native(s, definition).await?;
    }
    let ids = (0..definitions.len()).map(|_| id()).collect::<Vec<_>>();

    let _authors = s.memberships.authors.lock().await;
    actor.recheck().await?;
    let author = Author::resolve(s, &actor).await?;
    s.store
        .transaction(move |db| {
            actor.authorize(db)?;
            let mut writer = author.writer(db)?;
            if !author.agent() {
                writer.source = HookRuleSource::Template;
            }
            let viewer = writer.viewer();
            if let Some(existing) = template_creation(db, &creation_key, &viewer, &actor)? {
                return Ok(existing);
            }
            author.unblocked(db, &writer)?;
            templates::authorize_agents(db, &writer.creator, &template, &values)?;
            for (index, (id, definition)) in ids.iter().zip(definitions).enumerate() {
                fresh_identity(db, id)?;
                let mut row = new_row(id.clone(), &writer, !input.enabled);
                save_version(db, &mut row, &definition, &writer, &known).map_err(|mut error| {
                    error.message = format!("Rule {}: {}", index + 1, error.message);
                    error
                })?;
                warn_open(db, &author, &writer, id, &definition)?;
            }
            if retry_requested {
                db.set_as(
                    &creation_key,
                    &TemplateCreation {
                        creator_account_id: writer.creator.account.clone(),
                        rule_ids: ids.clone(),
                    },
                    None,
                )?;
            }
            db.audit(
                "hook_rule.template_installed",
                &json!({
                    "instanceId": instance,
                    "template": template.name,
                    "ruleIds": ids,
                    "creator": writer.creator.account,
                }),
            )?;
            let rules = ids
                .iter()
                .map(|id| view(db, id, &viewer, &actor))
                .collect::<Result<_>>()?;
            Ok(InstallHookRuleTemplateOutput { rules })
        })
        .await
}

/// Marks the rules of ended memberships, in the transaction that observes them.
/// Re-inviting their creator never restores them.
pub(crate) fn reconcile(db: &Db<'_>, policy: &TaskAuthorPolicy) -> Result<()> {
    for mut row in db.hook_rules()? {
        let should_be_owner = row.creator_account_id == policy.owner.account_id;
        if row.creator_owner != should_be_owner {
            row.creator_owner = should_be_owner;
            db.save_hook_rule(&row)?;
        }
        if row.membership_ended_at.is_some() {
            continue;
        }
        let current = policy.grant(&row.creator_account_id).is_some_and(|grant| {
            row.creator_access_id
                .as_ref()
                .is_none_or(|access| *access == grant.access_id)
        });
        if !current {
            row.membership_ended_at = Some(now());
            row.revision = id();
            row.updated_at = now();
            db.save_hook_rule(&row)?;
            engine::clock::clear_next_run(db, &row.id)?;
            engine::stop_rule(db, &row.id, "The rule's creator left the installation.")?;
            db.audit("hook_rule.membership_ended", &json!({ "ruleId": row.id }))?;
        }
    }
    Ok(())
}

/// The hooks and tools that rules of current memberships use on an execution agent,
/// with the resources the agent holds now: a reduction keeps covering them. The rules of
/// `except_account`, the person of an agent's eligible conversation, are left out.
pub(crate) fn grant_uses(
    db: &Db<'_>,
    agent: &str,
    except_account: Option<&str>,
) -> Result<Vec<crate::plugins::grants::RuleGrantUse>> {
    let mut uses = Vec::new();
    for (account, usage) in db.hook_rule_grant_uses(agent)? {
        if except_account == Some(account.as_str()) {
            continue;
        }
        let kind = if usage.kind == "hook" {
            PluginContributionKind::Hook
        } else {
            PluginContributionKind::Tool
        };
        let Some(held) = db.plugin_contribution(agent, &usage.instance_id, kind, &usage.name)?
        else {
            continue;
        };
        let Ok(instance) = uuid::Uuid::parse_str(&usage.instance_id) else {
            continue;
        };
        uses.push(crate::plugins::grants::RuleGrantUse {
            instance_id: PluginInstanceId(instance),
            contribution: held,
        });
    }
    Ok(uses)
}

#[cfg(test)]
mod browser_exposure_tests {
    use super::exposure;
    use crate::store::Store;
    use cairn_contracts::{AccessPolicy, Agent, AgentId, AgentProvider, AgentSettings};
    use std::collections::BTreeMap;
    use uuid::Uuid;

    #[tokio::test]
    async fn exposure_reports_browser_access_for_otherwise_restricted_agent() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let agent = Agent {
            id: AgentId(Uuid::new_v4()),
            revision: "rev".into(),
            created_at: 0,
            avatar: None,
            settings: AgentSettings {
                name: "Restricted Browser".into(),
                provider: AgentProvider::Codex,
                description: String::new(),
                model: String::new(),
                reasoning: String::new(),
                speed: String::new(),
                instructions: String::new(),
                followup_mode: None,
                timeout_minutes: 0,
                access: AccessPolicy {
                    backend: "firecracker".into(),
                    nodes: Some(vec![]),
                    projects: Some(vec![]),
                    skills: Some(vec![]),
                    mcps: Some(vec![]),
                    mcp_tools: BTreeMap::new(),
                    installation: false,
                    delegation: false,
                    browser: true,
                    agent_administration: None,
                    sandbox: "read-only".into(),
                },
                exclusive_nodes: vec![],
                node_priorities: vec![],
                plugins: vec![],
            },
            coding_agent_defaults: None,
        };
        let rights = store
            .transaction(move |db| {
                db.save_agent(&agent)?;
                exposure(db, &agent)
            })
            .await
            .unwrap();
        assert_eq!(rights, vec!["browser access"]);
    }
}
