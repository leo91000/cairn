//! Explicit host grants and bounded delegation from authenticated human requests.
use crate::{
    error::{Error, Result},
    runs::NativeParent,
    service::{Service, policy},
    store::Db,
    validation::text,
};
use serde_json::{Value, json};

const MAX_INSTALLATION_SCOPES: usize = 16;
const AUTHORITY_TTL_MS: i64 = 60_000;
const AUTHORITY_REFRESH_MS: i64 = 15_000;

tokio::task_local! { pub static CALLER: Option<String>; }

tokio::task_local! { pub(crate) static PARENT: String; }

tokio::task_local! { pub(crate) static DELEGATION: Origin; }

#[derive(Clone)]
pub(crate) struct PluginOrigin {
    pub connection: String,
    pub revision: String,
    pub author: String,
}

#[derive(Clone, Default)]
pub(crate) enum Origin {
    Human(String),
    /// Public member identity is authorship only, never a native grant.
    PublicAccount(String),
    Run(String),
    DelegatedTask(String),
    Plugin(PluginOrigin),
    Stored(Value),
    #[default]
    Unknown,
}

impl Origin {
    pub(crate) fn known(&self) -> bool {
        !matches!(self, Self::Unknown | Self::PublicAccount(_))
    }
}

pub(crate) fn origin() -> Origin {
    if let Ok(parent) = PARENT.try_with(Clone::clone) {
        return Origin::Run(parent);
    }
    if let Ok(origin) = DELEGATION.try_with(Clone::clone) {
        return origin;
    }
    public_origin()
}

pub(crate) fn public_origin() -> Origin {
    caller()
        .map(Origin::Human)
        .or_else(|| crate::auth::public_account().map(Origin::PublicAccount))
        .unwrap_or(Origin::Unknown)
}

pub fn caller() -> Option<String> {
    CALLER.try_with(Clone::clone).ok().flatten()
}

pub fn native(agent: &Value) -> bool {
    policy(agent)["backend"] == "native"
}

/// A profile or an unplaced snapshot may authorize either execution kind.
/// Once placed, the run snapshot always records its concrete backend.
pub fn supports(agent: &Value, backend: &str) -> bool {
    let access = policy(agent);
    access["backend"] == "auto"
        || access["backend"] == backend
        || backend == "firecracker" && access["backend"].is_null()
}

pub fn node_native(node: &Value) -> bool {
    node["capabilities"]["backend"] == "native"
}

pub fn principals(run: &Value) -> &Value {
    &run["nativePrincipals"]
}

fn explicit(list: &Value, id: &str) -> bool {
    list.as_array()
        .is_some_and(|values| values.iter().any(|value| value == id))
}

pub(crate) struct AuthorityProof(Value);

impl AuthorityProof {
    pub(crate) fn load(db: &Db<'_>) -> Result<Self> {
        Ok(Self(db.kv("native-authority")?.unwrap_or_default()))
    }

    fn age_at(&self, now: i64) -> Option<i64> {
        now.checked_sub(self.0["observedAt"].as_i64()?)
            .filter(|age| *age >= 0)
    }

    pub(crate) fn was_replaced(&self, db: &Db<'_>) -> Result<bool> {
        Ok(self.0 != Self::load(db)?.0)
    }

    fn current_account(&self, account: &str) -> bool {
        self.age_at(crate::config::now())
            .is_some_and(|age| age <= AUTHORITY_TTL_MS)
            && self.0["accounts"].get(account).is_some()
    }

    pub(crate) fn account_can_use_agent(
        &self,
        db: &Db<'_>,
        account: &str,
        agent: &str,
    ) -> Result<bool> {
        if !self.current_account(account) {
            return Ok(false);
        }
        let Some(access) = self.0["accounts"][account]["accessId"].as_str() else {
            return Ok(false);
        };
        // Beacon identifies owner access separately from a member's grant generation.
        if access
            .strip_prefix("owner:")
            .and_then(|owner| owner.split_once(':'))
            .is_some_and(|(_, owner)| owner == account)
        {
            return Ok(true);
        }
        db.membership_uses_agent(account, access, agent)
    }

    pub(crate) fn lease_remaining_ms(&self, now: i64) -> u64 {
        self.age_at(now)
            .map_or(0, |age| (AUTHORITY_TTL_MS - age).max(0) as u64)
    }
}

/// These fields are written only after authenticated input parsing. Unknown
/// historical or unapproved plugin provenance never becomes a native grant.
pub(crate) fn provenance(db: &Db<'_>, source: &Origin) -> Result<Value> {
    let unknown = || {
        json!({
            "nativePrincipals": [],
            "nativeAuthorityNodes": [],
            "nativeProvenanceUnknown": true,
        })
    };
    match source {
        Origin::Unknown | Origin::PublicAccount(_) => Ok(unknown()),
        Origin::Human(account) => {
            let nodes = db
                .nodes_boundary()?
                .into_iter()
                .filter(|node| {
                    node_native(node)
                        && node["nativeEnabled"] == true
                        && node["revoked"] != true
                        && explicit(&node["nativeAccounts"], account)
                })
                .map(|node| node["id"].clone())
                .collect::<Vec<_>>();
            Ok(json!({
                "nativePrincipals": [account],
                "nativeAuthorityNodes": nodes,
                "nativeProvenanceUnknown": false,
            }))
        }
        Origin::Plugin(origin) => {
            let connection = crate::error::required(
                db.plugin_instance(&origin.connection)?,
                "Plugin connection no longer exists.",
            )?;
            crate::plugins::connections::authorize(db, &connection)?;
            if connection.revision != origin.revision
                || !crate::plugins::connections::external_id(&origin.author)
                || !connection.allows(&origin.author)
                || connection
                    .native_authority
                    .as_ref()
                    .is_none_or(|grant| grant.native_provenance_unknown)
            {
                return Err(Error::forbidden(
                    "This plugin has no current native delegation.",
                ));
            }
            let mut grant = provenance(
                db,
                &Origin::Stored(serde_json::to_value(connection.native_authority)?),
            )?;
            let mut plugins = grant["nativePluginGrants"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            plugins.push(json!({
                "connectionId": origin.connection,
                "revision": origin.revision,
                "authorId": origin.author,
            }));
            grant["nativePluginGrants"] = plugins.into();
            Ok(grant)
        }
        Origin::Run(id) | Origin::DelegatedTask(id) => {
            let Some(run) = db.run(id)? else {
                return Ok(unknown());
            };
            // Unknown principals deny native execution. The caller is still
            // known, so a VM cannot restart its installation depth at zero.
            let mut grant = if run["nativeProvenanceUnknown"] == true
                || principals(&run).as_array().is_none_or(Vec::is_empty)
            {
                unknown()
            } else {
                json!({
                    "nativePrincipals": run["nativePrincipals"],
                    "nativeAuthorityNodes": run["nativeAuthorityNodes"],
                    "nativeProvenanceUnknown": false,
                })
            };
            grant["nativeParentChatId"] = id.clone().into();
            grant["nativeParentAccess"] = if matches!(source, Origin::DelegatedTask(_)) {
                "delegation"
            } else {
                "installation"
            }
            .into();
            Ok(grant)
        }
        Origin::Stored(value) => {
            if value["nativeProvenanceUnknown"] != false {
                return Ok(unknown());
            }
            Ok(json!({
                "nativePrincipals": value["nativePrincipals"],
                "nativeAuthorityNodes": value["nativeAuthorityNodes"],
                "nativeParentChatId": value["nativeParentChatId"],
                "nativeParentAccess": value["nativeParentAccess"],
                "nativePluginGrants": value["nativePluginGrants"],
                "nativeProvenanceUnknown": false,
            }))
        }
    }
}

pub(crate) fn apply(record: &mut Value, grant: &Value) {
    for key in [
        "nativePrincipals",
        "nativeAuthorityNodes",
        "nativeParentChatId",
        "nativeParentAccess",
        "nativeProvenanceUnknown",
        "nativePluginGrants",
    ] {
        record[key] = grant[key].clone();
    }
}

/// Admission and renewal follow current grants all the way to the human origin.
/// Parent node limits are a ceiling; descendants cannot add a node or caller.
pub fn allows(db: &Db<'_>, run: &Value, node: &Value) -> Result<bool> {
    let agent = db
        .agent_snapshot(crate::nodes::run_agent(run))?
        .unwrap_or_default();
    allows_with_proof(db, run, node, &agent, &AuthorityProof::load(db)?)
}

pub(crate) fn allows_with_proof(
    db: &Db<'_>,
    run: &Value,
    node: &Value,
    agent: &Value,
    proof: &AuthorityProof,
) -> Result<bool> {
    allows_agent(db, run, node, agent, Admission::Execution, proof)
}

pub(crate) fn merge_plugin_grants(grant: &mut Value, previous: &Value) {
    if !previous["nativePluginGrants"].is_null() && !previous["nativePluginGrants"].is_array() {
        grant["nativeProvenanceUnknown"] = true.into();
    }
    let mut plugins = previous["nativePluginGrants"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    for plugin in grant["nativePluginGrants"].as_array().into_iter().flatten() {
        if !plugins.contains(plugin) {
            plugins.push(plugin.clone());
        }
    }
    grant["nativePluginGrants"] = plugins.into();
}

/// A plugin delegates its saved native grant, never an external person's claimed
/// Cairn identity. Lease renewal follows that live connection and its owner.
fn plugin_grants_allow(
    db: &Db<'_>,
    scope: &Value,
    node: &Value,
    proof: &AuthorityProof,
) -> Result<bool> {
    let grants = &scope["nativePluginGrants"];
    if grants.is_null() {
        return Ok(true);
    }
    let Some(grants) = grants.as_array() else {
        return Ok(false);
    };
    for grant in grants {
        let Some(connection) = db.plugin_instance(text(grant, "connectionId"))? else {
            return Ok(false);
        };
        let Some(authority) = connection.native_authority.as_ref() else {
            return Ok(false);
        };
        let owner = authority.plugin_owner_account_id.as_str();
        if crate::plugins::connections::authorize(db, &connection).is_err()
            || !crate::plugins::connections::external_id(text(grant, "authorId"))
            || connection.revision != grant["revision"]
            || !connection.allows(text(grant, "authorId"))
            || connection.agent_id != scope["snapshot"]["agent"]["id"]
            || !proof.current_account(owner)
            || proof.0["accounts"][owner]["accessId"]
                != serde_json::to_value(&connection.owner_access_id)?
            || authority.native_provenance_unknown
            || !authority
                .native_authority_nodes
                .iter()
                .any(|id| id == text(node, "id"))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

fn authority_allows(db: &Db<'_>, run: &Value, node: &Value) -> Result<bool> {
    let agent = db
        .agent_snapshot(crate::nodes::run_agent(run))?
        .unwrap_or_default();
    allows_agent(
        db,
        run,
        node,
        &agent,
        Admission::Authority,
        &AuthorityProof::load(db)?,
    )
}

#[derive(Clone, Copy)]
enum Admission {
    Execution,
    Authority,
}

struct AuthorityPath {
    seen: std::collections::HashSet<String>,
    installation_scopes: usize,
}

impl AuthorityPath {
    fn new(destination: Option<&str>) -> Self {
        // Include the prospective edge's destination before reading stored parents.
        Self {
            seen: destination.into_iter().map(str::to_owned).collect(),
            installation_scopes: 1,
        }
    }

    fn follow(&mut self, parent: &NativeParent) -> Result<()> {
        if !self.seen.insert(parent.chat_id.clone()) {
            return Err(Error::forbidden(
                "This directing action would create a cyclic native authority lineage.",
            ));
        }
        // A task hop neither spends nor resets the installation authority budget.
        if !parent.delegated {
            self.installation_scopes += 1;
            if self.installation_scopes > MAX_INSTALLATION_SCOPES {
                return Err(Error::forbidden(
                    "Native authority lineage is too deep to extend safely.",
                ));
            }
        }
        Ok(())
    }
}

fn parent_edge(scope: &Value) -> Option<NativeParent> {
    Some(NativeParent {
        chat_id: scope["nativeParentChatId"].as_str()?.to_owned(),
        delegated: scope["nativeParentAccess"] == "delegation",
    })
}

fn allows_agent(
    db: &Db<'_>,
    run: &Value,
    node: &Value,
    agent: &Value,
    admission: Admission,
    proof: &AuthorityProof,
) -> Result<bool> {
    if !supports(agent, "native")
        || !supports(&run["snapshot"]["agent"], "native")
        || !node_native(node)
        || node["nativeEnabled"] != true
        || node["revoked"] == true
        || !matches!(admission, Admission::Authority) && !crate::nodes::native_mode::applied(node)
        || !crate::nodes::native_mode::reviewed(node, agent)
        || !crate::service::allowed(&policy(agent)["nodes"], text(node, "id"))
    {
        return Ok(false);
    }
    let mut scope = run.clone();
    let mut path = AuthorityPath::new(run["chatId"].as_str());
    loop {
        if scope["nativeProvenanceUnknown"] == true
            || !explicit(&scope["nativeAuthorityNodes"], text(node, "id"))
            || principals(&scope).as_array().is_none_or(Vec::is_empty)
            || !plugin_grants_allow(db, &scope, node, proof)?
        {
            return Ok(false);
        }
        for person in principals(&scope).as_array().into_iter().flatten() {
            let Some(person) = person.as_str() else {
                return Ok(false);
            };
            if !explicit(&node["nativeAccounts"], person) || !proof.current_account(person) {
                return Ok(false);
            }
        }
        let Some(edge) = parent_edge(&scope) else {
            return Ok(true);
        };
        if path.follow(&edge).is_err() {
            return Ok(false);
        }
        let Some(parent) = db.run(&edge.chat_id)? else {
            return Ok(false);
        };
        let current = db
            .agent_snapshot(crate::nodes::run_agent(&parent))?
            .unwrap_or_default();
        // Historical and management-created edges retain the installation requirement.
        // Only delegate_task records the narrower capability on its own parent edge.
        let permission = if edge.delegated {
            "delegation"
        } else {
            "installation"
        };
        if !parent["cancelRequestedAt"].is_null()
            || policy(&current)[permission] != true
            || policy(&parent["snapshot"]["agent"])[permission] != true
            || !crate::installation_mcp::agent_allowed(&current, &parent["snapshot"]["agent"])
            || permission == "delegation" && !crate::nodes::native_mode::reviewed(node, &current)
        {
            return Ok(false);
        }
        scope = parent;
    }
}

pub(crate) fn authorize_origin(db: &Db<'_>, agent: &Value, source: &Origin) -> Result<Value> {
    authorize_origin_on_node(db, agent, source, None)
}

/// Existing environments must be authorized on their actual node, rather than
/// any other node where a prospective new environment could run.
pub(crate) fn authorize_origin_on_node(
    db: &Db<'_>,
    agent: &Value,
    source: &Origin,
    node_id: Option<&str>,
) -> Result<Value> {
    let grant = provenance(db, source)?;
    if !native(agent) {
        return Ok(grant);
    }

    // Saved rules are stored origins. An edit never replaces unknown provenance,
    // so a fresh authenticated commitment is the only way back to native execution.
    if matches!(source, Origin::Stored(_)) && grant["nativeProvenanceUnknown"] != false {
        return Err(Error::forbidden(
            "This rule has no recorded native authority, so it cannot reach a native node. Its creator must save or duplicate it again.",
        ));
    }

    let mut run = json!({ "snapshot": { "agent": agent } });
    apply(&mut run, &grant);
    for node in db.nodes_boundary()? {
        if node_id.is_some_and(|id| node["id"] != id) {
            continue;
        }
        if authority_allows(db, &run, &node)? {
            return Ok(grant);
        }
    }
    Err(Error::forbidden(
        "No native node is explicitly authorized for this agent and its originating callers.",
    ))
}

/// A prospective grant must be checked against its destination identity before
/// committing it. Traversing only the old stored graph misses an edge back to
/// a currently parentless destination. The writer transaction serializes these
/// checks with the grant and directing effect, including opposing requests.
pub(crate) fn require_acyclic_parent(db: &Db<'_>, destination: &str, grant: &Value) -> Result<()> {
    let mut path = AuthorityPath::new(Some(destination).filter(|id| !id.is_empty()));
    let mut parent = parent_edge(grant);
    while let Some(edge) = parent {
        path.follow(&edge)?;
        // A missing parent cannot introduce a cycle. Native authority still
        // rejects it through the separate live admission checks.
        parent = db.native_parent_run(&edge.chat_id)?;
    }
    Ok(())
}

pub(crate) fn chat_grant(db: &Db<'_>, chat: &Value, source: &Origin) -> Result<Value> {
    let agent = db
        .agent_snapshot(text(chat, "agentId"))?
        .unwrap_or_default();
    let run = db.run(text(chat, "id"))?.unwrap_or_default();
    if !supports(&agent, text(&policy(&run["snapshot"]["agent"]), "backend"))
        && run["chatId"].is_string()
    {
        return Err(Error::conflict(
            "Execution backend changed. Migrate this conversation from its execution details before continuing.",
        ));
    }
    // An automatic profile follows the concrete environment of this conversation.
    // New conversations retain provenance even when only a VM can admit it.
    let mut effective = agent.clone();
    if policy(&agent)["backend"] == "auto" && run["chatId"].is_string() {
        effective["access"]["backend"] = policy(&run["snapshot"]["agent"])["backend"].clone();
    }
    // Directing one's own conversation retains its existing ancestry. Treating
    // this as delegation would make the conversation its own parent and invalidate leases.
    let directing_self = matches!(source, Origin::Run(id) if run["chatId"] == *id);
    let retained;
    let source = if directing_self {
        retained = Origin::Stored(run.clone());
        &retained
    } else {
        source
    };
    let incoming = authorize_origin(db, &effective, source)?;
    if chat["id"].is_string()
        && run["chatId"].is_string()
        && !chat["nativeProvenanceUnknown"].is_boolean()
    {
        return Err(Error::conflict(
            "Saved conversation authority is incomplete.",
        ));
    }
    let mut unknown =
        chat["nativeProvenanceUnknown"] == true || incoming["nativeProvenanceUnknown"] == true;
    let mut people = chat["nativePrincipals"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    for person in incoming["nativePrincipals"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if !people.contains(person) {
            people.push(person.clone());
        }
    }
    let parent = chat["nativeParentChatId"]
        .as_str()
        .or(incoming["nativeParentChatId"].as_str())
        .map(str::to_owned);
    if chat["nativeParentChatId"].is_string()
        && incoming["nativeParentChatId"].is_string()
        && chat["nativeParentChatId"] != incoming["nativeParentChatId"]
    {
        if native(&effective) {
            return Err(Error::forbidden(
                "A native conversation cannot combine unrelated delegation grants.",
            ));
        }
        // One parent pointer cannot retain both revocation paths. The VM may
        // continue ordinary work, but neither existing nor new native descendants
        // may inherit a partial lineage.
        unknown = true;
    }
    let mut nodes = Vec::new();
    for node in db.nodes_boundary()? {
        if !node_native(&node) || node["nativeEnabled"] != true || node["revoked"] == true {
            continue;
        }
        if !people.iter().all(|person| {
            person
                .as_str()
                .is_some_and(|person| explicit(&node["nativeAccounts"], person))
        }) {
            continue;
        }
        // A saved commitment carries a ceiling even without a delegated parent.
        // New host grants must not enlarge a rule version or a saved task.
        if (parent.is_some() || directing_self || matches!(source, Origin::Stored(_)))
            && !explicit(&incoming["nativeAuthorityNodes"], text(&node, "id"))
        {
            continue;
        }
        if chat["nativeParentChatId"].is_string()
            && !explicit(&chat["nativeAuthorityNodes"], text(&node, "id"))
        {
            continue;
        }
        nodes.push(node["id"].clone());
    }
    let mut grant = json!({
        "nativePrincipals": people,
        "nativeAuthorityNodes": nodes,
        "nativeParentChatId": parent,
        "nativeParentAccess": if chat["nativeParentChatId"].is_string() {
            chat["nativeParentAccess"].clone()
        } else {
            incoming["nativeParentAccess"].clone()
        },
        "nativeProvenanceUnknown": unknown,
    });
    grant["nativePluginGrants"] = incoming["nativePluginGrants"].clone();
    merge_plugin_grants(&mut grant, chat);
    // The conversation has its identity before its first execution. On a
    // mixed-origin VM the incoming action and the retained authority may
    // have different parents or require different permissions.
    let destination = text(chat, "id");
    if incoming["nativeParentChatId"].is_string()
        && (incoming["nativeParentChatId"] != grant["nativeParentChatId"]
            || incoming["nativeParentAccess"] != grant["nativeParentAccess"])
    {
        require_acyclic_parent(db, destination, &incoming)?;
    }
    require_acyclic_parent(db, destination, &grant)?;
    if native(&effective) {
        let mut combined = json!({ "snapshot": { "agent": effective } });
        apply(&mut combined, &grant);
        if !db.nodes_boundary()?.iter().any(|node| {
            run["nodeId"]
                .as_str()
                .is_none_or(|current| node["id"] == current)
                && authority_allows(db, &combined, node).unwrap_or(false)
        }) {
            return Err(Error::forbidden(
                "The conversation's callers have no common authorized native node.",
            ));
        }
    }
    Ok(grant)
}

pub(crate) fn authorize_chat(db: &Db<'_>, chat: &mut Value, source: &Origin) -> Result<()> {
    let grant = chat_grant(db, chat, source)?;
    crate::agent_administration::record_direction(db, text(chat, "id"), source)?;
    apply(chat, &grant);
    if db.run(text(chat, "id"))?.is_some() {
        db.update_run_boundary(text(chat, "id"), &grant)?;
    }
    Ok(())
}

/// Commit a directing control's provenance in the same transaction as its effect.
pub(crate) fn authorize_chat_in(db: &Db<'_>, id: &str, source: &Origin) -> Result<()> {
    let mut chat = crate::error::required(db.conversation_boundary(id)?, "Chat not found")?;
    authorize_chat(db, &mut chat, source)?;
    db.save_conversation_boundary(&chat)?;
    Ok(())
}

pub(crate) fn chat_authorization(
    id: &str,
) -> impl Fn(&Db<'_>) -> Result<()> + Clone + Send + 'static {
    let (id, source) = (id.to_owned(), origin());
    move |db| authorize_chat_in(db, &id, &source)
}

/// Task runs have the same retained caller and delegation bounds as chat runs.
/// This read-only grant can also constrain destination selection before a move.
pub(crate) fn run_grant(db: &Db<'_>, run: &Value, source: &Origin) -> Result<Value> {
    let chat_id = text(run, "chatId");
    let chat = db.conversation_boundary(chat_id)?.unwrap_or_else(|| {
        let mut record = run.clone();
        record["id"] = run["chatId"].clone();
        record["agentId"] = crate::nodes::run_agent(run).into();
        record
    });
    chat_grant(db, &chat, source)
}

pub(crate) fn authorize_run_in(db: &Db<'_>, id: &str, source: &Origin) -> Result<()> {
    let run = crate::error::required(db.run(id)?, "Run not found")?;
    let grant = run_grant(db, &run, source)?;
    if let Some(mut chat) = db.conversation_boundary(id)? {
        apply(&mut chat, &grant);
        db.save_conversation_boundary(&chat)?;
    }
    db.update_run_boundary(id, &grant)?;
    Ok(())
}

pub(crate) fn run_authorization(
    id: &str,
) -> impl Fn(&Db<'_>) -> Result<()> + Clone + Send + 'static {
    let (id, source) = (id.to_owned(), origin());
    move |db| authorize_run_in(db, &id, &source)
}

pub async fn refresh(s: &Service) -> Result<()> {
    let _refresh = s.native_authority_refresh.lock().await;
    refresh_locked(s).await
}

async fn refresh_locked(s: &Service) -> Result<()> {
    let proof = s.store.read(|db| AuthorityProof::load(db)).await?;
    let recent = proof
        .age_at(crate::config::now())
        .is_some_and(|age| age < AUTHORITY_REFRESH_MS);
    if recent {
        return Ok(());
    }
    let started = tokio::time::Instant::now();
    let accounts = crate::relay::native_authority(s).await?;
    s.store
        .set(
            "native-authority",
            json!({ "observedAt": crate::config::now(), "accounts": accounts }),
            None,
        )
        .await?;
    tracing::debug!(target: "cairn_performance", elapsed_ms = started.elapsed().as_millis() as u64, "Native authority refreshed");
    Ok(())
}

/// Capture the Beacon proof used by this heartbeat before starting a background
/// refresh. The lease writer checks live local grants and caps renewals at this
/// proof's deadline even if Beacon publishes a replacement in the meantime.
pub(crate) async fn proof_for_heartbeat(s: &Service) -> Result<AuthorityProof> {
    let proof = s.store.read(|db| AuthorityProof::load(db)).await?;
    let Some(age) = proof
        .age_at(crate::config::now())
        .filter(|age| *age < AUTHORITY_TTL_MS)
    else {
        refresh(s).await?;
        return s.store.read(|db| AuthorityProof::load(db)).await;
    };
    if age < AUTHORITY_REFRESH_MS {
        return Ok(proof);
    }
    if let Ok(guard) = s.native_authority_refresh.clone().try_lock_owned() {
        let s = s.clone();
        tokio::spawn(async move {
            let _guard = guard;
            if let Err(error) = refresh_locked(&s).await {
                tracing::warn!(
                    status = error.status,
                    "Native authority refresh failed; existing grants retain their original authority deadline"
                );
            }
        });
    }
    Ok(proof)
}

pub async fn refresh_agent(s: &Service, agent: &str) -> Result<()> {
    refresh_for(s, &s.agent_snapshot(agent).await?).await
}

/// Native authority must never become a dependency of VM admission. An automatic
/// profile may fall back to a VM when fresh host authority cannot be obtained.
/// Invalidate stale evidence so that fallback cannot accidentally admit native work.
pub(crate) async fn refresh_for(s: &Service, agent: &Value) -> Result<()> {
    if native(agent) {
        return refresh(s).await;
    }
    if policy(agent)["backend"] != "auto" {
        return Ok(());
    }
    let has_native = s.store.nodes_boundary().await?.iter().any(|node| {
        node_native(node)
            && node["revoked"] != true
            && node["nativeEnabled"] == true
            && crate::nodes::agent_allows(agent, text(node, "id"))
    });
    if !has_native {
        return Ok(());
    }
    if let Err(error) = refresh(s).await {
        s.store
            .set(
                "native-authority",
                json!({ "observedAt": 0, "accounts": {} }),
                None,
            )
            .await?;
        tracing::warn!(
            status = error.status,
            "Native authority unavailable; automatic placement is limited to VM nodes"
        );
    }
    Ok(())
}

fn for_environment(mut agent: Value, run: &Value) -> Value {
    if policy(&agent)["backend"] == "auto"
        && let Some(backend @ ("native" | "firecracker")) =
            run["snapshot"]["agent"]["access"]["backend"].as_str()
    {
        agent["access"]["backend"] = backend.into();
    }
    agent
}

async fn chat_agent(s: &Service, chat: &str) -> Result<Value> {
    let chat = chat.to_owned();
    s.store
        .read(move |db| {
            let chat = crate::error::required(db.conversation_boundary(&chat)?, "Chat not found")?;
            let agent = crate::error::required(
                db.agent_snapshot(text(&chat, "agentId"))?,
                "Agent not found",
            )?;
            let run = db.run(text(&chat, "id"))?.unwrap_or_default();
            Ok(for_environment(agent, &run))
        })
        .await
}

pub async fn refresh_chat(s: &Service, chat: &str) -> Result<()> {
    refresh_for(s, &chat_agent(s, chat).await?).await
}

/// Cover resume, retries, question responses and other mutation routes, including
/// routes which reuse a previously authorized conversation rather than queueing one.
/// This admission preflight is read-only. Accepted effects record provenance in
/// their own transaction so invalid or unsupported requests never acquire it.
pub async fn authorize_request(s: &Service, input: &crate::http::Input) -> Result<()> {
    if matches!(input.method.as_str(), "GET" | "HEAD" | "DELETE") {
        return Ok(());
    }
    let parts = input
        .path
        .trim_start_matches("/api/")
        .split('/')
        .collect::<Vec<_>>();
    if input.method == "POST"
        && matches!(
            parts.as_slice(),
            ["runs" | "chats", _, "timeline-content" | "event-content"]
                | ["chats", "search" | "organize"]
        )
    {
        return Ok(());
    }
    // Stored patches and personal review state remain available after a node
    // is disabled. Sending comments still directs the agent and needs admission.
    if input.method == "POST"
        && matches!(parts.as_slice(), ["chats", _, "review"])
        && matches!(
            input.body["action"].as_str(),
            Some("list" | "open" | "file" | "guide" | "mark" | "draft" | "remove")
        )
    {
        return Ok(());
    }
    // These operations validate their destination grant in their own writer
    // transaction, including explicit owner adoption of a revoked old lineage.
    // Requiring the old execution grant here would prevent that repair.
    if input.method == "POST"
        && matches!(
            parts.as_slice(),
            ["nodes", "placement", _, "move" | "backend-migration"]
        )
    {
        return Ok(());
    }
    let reduces_execution = input.method == "POST"
        && match parts.as_slice() {
            ["chats", _, "stop"] => true,
            ["chats", _, "comparison"] => input.body["action"] == "stop",
            ["chats", _, "pause"] => input.body["paused"] == true,
            ["chats", _, "goal"] => {
                input.body["action"] == "pause" || input.body["action"] == "clear"
            }
            _ => false,
        };
    if reduces_execution {
        return Ok(());
    }
    let (agent, target, chat_target) = match parts.as_slice() {
        // Like POST /chats these have no existing destination. The capability
        // checks the selected agent and the caller again during publication.
        ["chats", "comparison"] | ["chats", "comparison", "preview"] => return Ok(()),
        ["chats", id, ..] => (chat_agent(s, id).await?, *id, true),
        ["nodes", "placement", id, ..] => {
            let run = s.store.run(id).await?;
            if !native(&run["snapshot"]["agent"]) {
                return Ok(());
            }
            let agent =
                for_environment(s.agent_snapshot(crate::nodes::run_agent(&run)).await?, &run);
            (agent, *id, false)
        }
        _ => return Ok(()),
    };
    if !supports(&agent, "native") {
        return Ok(());
    }
    refresh_for(s, &agent).await?;
    let caller = input
        .identity
        .as_ref()
        .filter(|identity| identity.mcp_scopes.is_none())
        .map(|identity| identity.account_id.clone());
    let target = target.to_owned();
    s.store
        .read(move |db| {
            let origin = caller.map_or(Origin::Unknown, Origin::Human);
            authorize_origin(db, &agent, &origin)?;
            if chat_target {
                let chat =
                    crate::error::required(db.conversation_boundary(&target)?, "Chat not found")?;
                chat_grant(db, &chat, &origin)?;
            } else {
                let run = crate::error::required(db.run(&target)?, "Run not found")?;
                run_grant(db, &run, &origin)?;
            }
            Ok(())
        })
        .await
}
