//! Caller-bound authorization retained through scripts, OAuth refresh and effects.
use super::{connections::Connection, registry::Package};
use crate::{
    delegation::requester_profiles,
    error::{Error, Result, required},
    service::Service,
    store::Db,
    validation::text,
};
use cairn_contracts::{
    PluginContributionGrant, PluginContributionKind as Kind, PluginResourceRef,
    ResolvePluginResourceInput,
};
use cairn_plugin_api::{Manifest, ResourceField};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};

fn denied() -> Error {
    Error::forbidden("This plugin contribution or its resources are not granted to the caller.")
}

fn package_changed() -> Error {
    Error::conflict("The plugin package changed. Retry the operation.")
}

#[derive(Clone)]
pub(crate) struct Snapshot {
    pub agent: String,
    revision: String,
    job: Option<Arc<crate::authorization::Accepted>>,
    requester: Vec<(String, String)>,
    bearer: Option<(String, bool)>,
    run_id: Option<(String, Value)>,
    pub(super) github_origin: Option<(String, String)>,
    github_link: Option<crate::chats::github::Probe>,
    wait_owner: Option<Arc<crate::waits::Owner>>,
    environment_observation: Option<crate::worker::held::Observation>,
    package: Arc<Package>,
}

impl Snapshot {
    pub(crate) async fn capture(
        s: &Service,
        agent: &str,
        bearer: Option<&str>,
        package: &Package,
    ) -> Result<Self> {
        Self::capture_with(s, agent, bearer, false, package).await
    }

    pub(crate) async fn capture_installation(
        s: &Service,
        agent: &str,
        bearer: &str,
        package: &Package,
    ) -> Result<Self> {
        Self::capture_with(s, agent, Some(bearer), true, package).await
    }

    pub(crate) async fn for_accepted_job(
        s: &Service,
        job: Arc<crate::authorization::Accepted>,
        package: &Package,
    ) -> Result<Self> {
        Box::pin(job.recheck(s)).await?;
        let mut snapshot = Self::capture(s, job.agent_id(), None, package).await?;
        snapshot.requester = job.requester_profiles();
        snapshot.job = Some(job);
        snapshot.recheck(s).await?;
        Ok(snapshot)
    }

    async fn capture_with(
        s: &Service,
        agent: &str,
        bearer: Option<&str>,
        installation: bool,
        package: &Package,
    ) -> Result<Self> {
        let agent = agent.to_owned();
        let bearer = bearer.map(|bearer| (bearer.to_owned(), installation));
        let package = Arc::new(package.clone());
        s.store
            .read(move |db| {
                let profile = required(db.agent(&agent)?, "Agent not found")?;
                let requester = if let Some((bearer, installation)) = &bearer {
                    let run = if *installation {
                        crate::installation_mcp::authorize_in(db, bearer)?
                    } else {
                        crate::project_workspaces::authorize_in(db, bearer)?
                    };
                    if run["snapshot"]["agent"]["id"] != agent {
                        return Err(denied());
                    }
                    requester_profiles(db, &run)?
                } else {
                    Vec::new()
                };
                Ok(Self {
                    agent,
                    revision: profile.revision,
                    job: None,
                    requester,
                    bearer,
                    run_id: None,
                    wait_owner: None,
                    github_origin: None,
                    github_link: None,
                    environment_observation: None,
                    package,
                })
            })
            .await
    }

    pub(crate) async fn for_run(s: &Service, run: &Value, package: &Package) -> Result<Self> {
        if run["snapshot"]["delegation"] == "comparison" {
            return Err(denied());
        }

        let mut snapshot =
            Self::capture(s, text(&run["snapshot"]["agent"], "id"), None, package).await?;
        let caller = run.clone();
        let expected = snapshot.clone();
        snapshot.requester = s
            .store
            .read(move |db| {
                expected.authorize(db)?;
                crate::delegation::authorize_run(db, &caller)?;
                requester_profiles(db, &caller)
            })
            .await?;
        snapshot.run_id = Some((
            text(run, "chatId").into(),
            crate::waits::execution_id(run).clone(),
        ));
        Ok(snapshot)
    }

    pub(crate) async fn for_github_link(
        s: &Service,
        run: &Value,
        package: &Package,
        probe: crate::chats::github::Probe,
    ) -> Result<Self> {
        let mut snapshot = Self::for_run(s, run, package).await?;
        snapshot.github_link = Some(probe);
        Ok(snapshot)
    }

    pub(crate) async fn for_wait(
        s: &Service,
        run: &Value,
        package: &Package,
        owner: Arc<crate::waits::Owner>,
    ) -> Result<Self> {
        let mut snapshot = Self::for_run(s, run, package).await?;
        snapshot.wait_owner = Some(owner);
        Ok(snapshot)
    }

    pub(crate) async fn for_environment_observation(
        s: &Service,
        run: &Value,
        package: &Package,
        observation: &crate::worker::held::Observation,
    ) -> Result<Self> {
        let mut snapshot = Self::for_run(s, run, package).await?;
        snapshot.environment_observation = Some(observation.clone());
        Ok(snapshot)
    }

    fn authority(&self) -> crate::capabilities::plugin_packages::Authority {
        let expected = self.clone();
        crate::capabilities::plugin_packages::Authority::default()
            .with_guard(move |db| expected.authorize(db))
    }

    async fn coverage(&self, s: &Service) -> Result<Vec<super::grants::Coverage>> {
        let mut proofs = Vec::new();
        let mut child = &self.agent;
        for (requester, _) in &self.requester {
            proofs.push(
                super::grants::check_coverage_authorized(
                    s,
                    requester,
                    child,
                    Some(self.authority()),
                )
                .await?,
            );
            child = requester;
        }
        Ok(proofs)
    }

    pub(crate) async fn recheck(&self, s: &Service) -> Result<()> {
        if let Some(job) = &self.job {
            Box::pin(job.recheck(s)).await?;
        }
        let expected = self.clone();
        s.store.read(move |db| expected.authorize(db)).await?;
        let coverage = self.coverage(s).await?;
        self.recheck_coverage(s, coverage).await
    }

    async fn recheck_coverage(
        &self,
        s: &Service,
        coverage: Vec<super::grants::Coverage>,
    ) -> Result<()> {
        let expected = self.clone();
        s.store
            .read(move |db| {
                for coverage in &coverage {
                    coverage.authorize(db)?;
                }
                expected.authorize(db)
            })
            .await
    }

    pub(crate) fn authorize(&self, db: &Db<'_>) -> Result<()> {
        if let Some(job) = &self.job {
            job.authorize(db)?;
        }
        if required(db.agent(&self.agent)?, "Agent not found")?.revision != self.revision {
            return Err(denied().with_stale_agent_revision());
        }
        for (id, revision) in &self.requester {
            if required(db.agent(id)?, "Requesting agent not found")?.revision != *revision {
                return Err(denied().with_stale_agent_revision());
            }
        }
        if let Some((bearer, installation)) = &self.bearer {
            let run = if *installation {
                crate::installation_mcp::authorize_in(db, bearer)?
            } else {
                crate::project_workspaces::authorize_in(db, bearer)?
            };
            self.authorize_lineage(db, &run)?;
        }
        if let Some((run_id, execution)) = &self.run_id {
            let run = required(db.run(run_id)?, "Run not found")?;
            // Stop fences the agent. Once cancellation is terminal, an
            // independently authorized shared read can still serve people.
            let stopped_link = self.github_link.is_some()
                && run["status"] == cairn_contracts::RunStatus::Cancelled;
            if crate::waits::execution_id(&run) != execution
                || (!run["cancelRequestedAt"].is_null() && !stopped_link)
            {
                return Err(denied());
            }
            if let Some((id, origin)) = &self.github_origin {
                let current = required(db.project(id)?, "Project no longer exists.")?;
                if crate::auth::hex_digest(&current.origin) != *origin {
                    return Err(Error::conflict(
                        "Project origin changed. Register a new wait.",
                    ));
                }
            }
            if let Some(probe) = &self.github_link {
                probe.authorize(db, &run)?;
            } else if let Some(expected) = &self.wait_owner {
                let current = required(expected.reload(db)?, "Wait no longer exists")?;
                if current.run_id() != run_id
                    || current.wakeup.as_ref().map(|wait| &wait.id)
                        != expected.wakeup.as_ref().map(|wait| &wait.id)
                    || !current.resumable(&run)
                    || !current.github_authorized(db, &run)?
                {
                    return Err(denied());
                }
            } else if let Some(observation) = &self.environment_observation {
                observation.authorize(db)?;
            } else if !crate::run_status::RunStatus::of(&run)
                .is_some_and(crate::run_status::RunStatus::is_active)
                || crate::waits::Owner::for_run(db, &run)?.run_id() != run_id
            {
                return Err(denied());
            }
            crate::delegation::authorize_run(db, &run)?;
            self.authorize_lineage(db, &run)?;
        }
        if !self.package.builtin {
            let current = db.plugin_package(&self.package.manifest.id)?;
            if current.active.as_deref() != Some(&self.package.manifest.version)
                || current.approvals.get(&self.package.manifest.version)
                    != Some(&self.package.digest)
            {
                return Err(package_changed());
            }
        }
        Ok(())
    }

    fn authorize_lineage(&self, db: &Db<'_>, run: &Value) -> Result<()> {
        if run["snapshot"]["agent"]["id"] != self.agent {
            return Err(denied());
        }
        authorize_requesters(&self.requester, &requester_profiles(db, run)?)
    }
}

// A profile save may commit between the first revision check and this
// lineage read. Only a new revision of the same requester is retryable.
fn authorize_requesters(expected: &[(String, String)], current: &[(String, String)]) -> Result<()> {
    if expected.len() != current.len() {
        return Err(denied());
    }

    for ((id, revision), (live_id, live_revision)) in expected.iter().zip(current) {
        if id != live_id {
            return Err(denied());
        }
        if revision != live_revision {
            return Err(denied().with_stale_agent_revision());
        }
    }
    Ok(())
}

#[derive(Clone)]
pub(crate) struct Invocation {
    pub snapshot: Snapshot,
    instance: Connection,
    kind: Kind,
    name: String,
    input: Value,
    transfers: Arc<Mutex<Vec<Arc<TransferOrigin>>>>,
}

/// The permission that produced a transfer, without the producing run's token.
/// A consumer must authorize the same contribution and resources under its own
/// current run, so handles remain usable across turns without surviving revocation.
#[derive(Clone)]
pub(crate) struct TransferOrigin {
    instance: Connection,
    package: Arc<Package>,
    kind: Kind,
    name: String,
    input: Value,
    dependencies: Vec<Arc<TransferOrigin>>,
}

impl TransferOrigin {
    pub(crate) async fn authorize(
        &self,
        s: &Service,
        connection: &Connection,
        snapshot: Option<Snapshot>,
    ) -> Result<()> {
        let mut visited = BTreeSet::new();
        Box::pin(self.authorize_inner(s, connection, snapshot, &mut visited)).await
    }

    async fn authorize_inner(
        &self,
        s: &Service,
        connection: &Connection,
        snapshot: Option<Snapshot>,
        visited: &mut BTreeSet<usize>,
    ) -> Result<()> {
        if !visited.insert(std::ptr::from_ref(self) as usize) {
            return Ok(());
        }
        if visited.len() > 256 {
            return Err(denied());
        }
        if self.instance.id != connection.id || self.instance.revision != connection.revision {
            return Err(denied());
        }
        if super::registry::active(s, &connection.plugin_id)
            .await?
            .digest
            != self.package.digest
        {
            return Err(package_changed());
        }
        for dependency in &self.dependencies {
            Box::pin(dependency.authorize_inner(s, connection, snapshot.clone(), visited)).await?;
        }
        if let Some(snapshot) = snapshot {
            if snapshot.package.digest != self.package.digest {
                return Err(denied());
            }
            Box::pin(Invocation::prepare(
                s,
                snapshot,
                connection.clone(),
                self.kind,
                &self.name,
                &self.input,
            ))
            .await?;
        }
        Ok(())
    }
}

impl Invocation {
    pub(crate) fn transfer_origin(&self) -> Arc<TransferOrigin> {
        Arc::new(TransferOrigin {
            instance: self.instance.clone(),
            package: self.snapshot.package.clone(),
            kind: self.kind,
            name: self.name.clone(),
            input: self.input.clone(),
            dependencies: self.transfers.lock().unwrap().clone(),
        })
    }

    pub(crate) fn remember_transfer(&self, origin: Arc<TransferOrigin>) -> Result<()> {
        let same_permission = origin.instance.id == self.instance.id
            && origin.instance.revision == self.instance.revision
            && origin.package.digest == self.snapshot.package.digest
            && origin.kind == self.kind
            && origin.name == self.name
            && origin.input == self.input;
        if same_permission {
            // Reading our earlier output adds only its source permissions. Do
            // not grow a chain of identical roots for each appended chunk.
            for dependency in &origin.dependencies {
                self.remember_transfer(dependency.clone())?;
            }
            return Ok(());
        }
        let mut transfers = self.transfers.lock().unwrap();
        if !transfers.iter().any(|known| Arc::ptr_eq(known, &origin)) {
            if transfers.len() >= 256 {
                return Err(denied());
            }
            transfers.push(origin);
        }
        Ok(())
    }

    pub(crate) async fn prepare(
        s: &Service,
        snapshot: Snapshot,
        instance: Connection,
        kind: Kind,
        name: &str,
        input: &Value,
    ) -> Result<Arc<Self>> {
        let invocation = Arc::new(Self {
            snapshot,
            instance,
            kind,
            name: name.into(),
            input: input.clone(),
            transfers: Arc::default(),
        });
        invocation.recheck(s).await?;
        Ok(invocation)
    }

    pub(crate) async fn recheck(&self, s: &Service) -> Result<()> {
        let this = self.clone();
        let grants = s
            .store
            .read(move |db| {
                this.snapshot.authorize(db)?;
                super::connections::check_revision(db, &this.instance)?;
                if !this.instance.enabled {
                    return Err(denied());
                }
                let mut agents = vec![this.snapshot.agent.clone()];
                for (requester, _) in &this.snapshot.requester {
                    agents.push(requester.clone());
                }
                agents
                    .into_iter()
                    .map(|agent| {
                        db.plugin_contribution(&agent, &this.instance.id, this.kind, &this.name)?
                            .map(|grant| (agent, grant))
                            .ok_or_else(denied)
                    })
                    .collect::<Result<Vec<_>>>()
            })
            .await?;
        let package = &self.snapshot.package;
        if super::registry::active(s, &package.manifest.id)
            .await?
            .digest
            != package.digest
        {
            return Err(package_changed());
        }
        let coverage = self.snapshot.coverage(s).await?;
        let fields = fields(&package.manifest, self.kind, &self.name)?;
        for (agent, grant) in grants {
            ResourceAuthorization {
                package,
                instance: &self.instance,
                agent: &agent,
                snapshot: self.snapshot.clone(),
                preparation: None,
            }
            .authorize(s, &grant, &fields, &self.input)
            .await?;
        }
        let transfers = self.transfers.lock().unwrap().clone();
        for origin in transfers {
            origin
                .authorize(s, &self.instance, Some(self.snapshot.clone()))
                .await?;
        }
        self.snapshot.recheck_coverage(s, coverage).await
    }
}

pub(crate) fn fields(manifest: &Manifest, kind: Kind, name: &str) -> Result<Vec<ResourceField>> {
    Ok(match kind {
        Kind::Tool => manifest
            .tool(name)
            .ok_or_else(denied)?
            .resource_fields
            .clone(),
        Kind::Hook => manifest
            .hook(name)
            .ok_or_else(denied)?
            .resource_fields
            .clone(),
        Kind::Command => manifest
            .command(name)
            .ok_or_else(denied)?
            .arguments
            .iter()
            .filter_map(|arg| {
                arg.resource_type.as_ref().map(|kind| ResourceField {
                    path: format!("/{}", arg.name),
                    resource_type: kind.clone(),
                })
            })
            .collect(),
        _ => Vec::new(),
    })
}

fn descendant(manifest: &Manifest, kind: &str, ancestor: &str) -> bool {
    let mut next = Some(kind);
    for _ in 0..manifest.resources.len() {
        let Some(kind) = next else {
            return false;
        };
        if kind == ancestor {
            return true;
        }
        next = manifest
            .resource_type(kind)
            .and_then(|kind| kind.parent_type.as_deref());
    }
    false
}

fn designated<'a>(input: &'a Value, path: &str) -> Result<Vec<&'a str>> {
    let mut nodes = vec![(input, false)];
    for part in path.trim_start_matches('/').split('/') {
        let key = part.replace("~1", "/").replace("~0", "~");
        let mut next = Vec::new();
        for (node, must_resolve) in nodes {
            if part == "*"
                && let Some(items) = node.as_array()
            {
                next.extend(items.iter().map(|item| (item, true)));
            } else if let Some(value) = node.get(&key) {
                next.push((value, must_resolve));
            } else if must_resolve {
                return Err(denied());
            }
        }
        nodes = next;
        if nodes.len() > 200 {
            return Err(denied());
        }
    }
    nodes
        .into_iter()
        .map(|(value, _)| {
            value
                .as_str()
                .filter(|id| !id.is_empty() && id.len() <= 200 && !id.chars().any(char::is_control))
                .ok_or_else(denied)
        })
        .collect()
}

pub(crate) struct ResourceAuthorization<'a> {
    pub package: &'a Package,
    pub instance: &'a Connection,
    pub agent: &'a str,
    pub snapshot: Snapshot,
    pub preparation: Option<crate::capabilities::plugin_packages::Authority>,
}

impl ResourceAuthorization<'_> {
    async fn authorize(
        &self,
        s: &Service,
        grant: &PluginContributionGrant,
        fields: &[ResourceField],
        input: &Value,
    ) -> Result<()> {
        let Self {
            package,
            instance,
            agent,
            snapshot,
            preparation,
        } = self;
        if grant.resources.is_empty() {
            return Ok(());
        }
        let mut resolved = BTreeMap::<(String, String), Vec<PluginResourceRef>>::new();
        let types = grant
            .resources
            .iter()
            .map(|r| &r.resource_type)
            .collect::<BTreeSet<_>>();
        let mut matched = BTreeSet::new();
        let mut references = Vec::new();
        // Resolve all designations in the restricted hierarchy, including siblings
        // supplied together. Unrelated types (for example authors) remain unrestricted.
        for field in fields {
            let relevant = types
                .iter()
                .filter(|kind| descendant(&package.manifest, &field.resource_type, kind))
                .collect::<Vec<_>>();
            let ancestor = types
                .iter()
                .any(|kind| descendant(&package.manifest, kind, &field.resource_type));
            if relevant.is_empty() && !ancestor {
                continue;
            }
            for id in designated(input, &field.path)? {
                matched.extend(relevant.iter().map(|kind| (**kind).clone()));
                references.push(PluginResourceRef {
                    resource_type: field.resource_type.clone(),
                    id: id.into(),
                });
            }
        }
        if matched.len() != types.len() || references.len() > 200 {
            return Err(denied());
        }
        for reference in &references {
            let key = (reference.resource_type.clone(), reference.id.clone());
            if resolved.contains_key(&key) {
                continue;
            }
            let input = ResolvePluginResourceInput {
                plugin_id: package.manifest.id.clone(),
                instance_id: uuid::Uuid::parse_str(&instance.id)
                    .map(cairn_contracts::PluginInstanceId)
                    .map_err(|_| denied())?,
                resource_type: reference.resource_type.clone(),
                id: reference.id.clone(),
                agent_id: None,
            };
            let read = super::resources::prepare_resolve(s, &input, Some(agent), None).await?;
            let read =
                read.with_snapshot(snapshot.clone(), (*instance).clone(), preparation.clone());
            let resource = Box::pin(read.resolve(s, input)).await?;
            let chain = std::iter::once(resource.resource)
                .chain(resource.ancestors)
                .map(|r| PluginResourceRef {
                    resource_type: r.resource_type,
                    id: r.id,
                })
                .collect::<Vec<_>>();
            for kind in &types {
                if descendant(&package.manifest, &reference.resource_type, kind)
                    && !chain.iter().any(|r| {
                        &r.resource_type == *kind
                            && grant.resources.iter().any(|allowed| {
                                allowed.resource_type == r.resource_type && allowed.id == r.id
                            })
                    })
                {
                    return Err(denied());
                }
            }
            resolved.insert(key, chain);
        }
        // A supplied channel and thread must name one consistent hierarchy. Multiple
        // resources of the same type may legitimately be selected (batch operations).
        for ((kind, _), chain) in &resolved {
            let ancestor_types = references
                .iter()
                .filter(|r| {
                    r.resource_type != *kind
                        && descendant(&package.manifest, kind, &r.resource_type)
                })
                .map(|r| &r.resource_type)
                .collect::<BTreeSet<_>>();
            for ancestor_type in ancestor_types {
                if !chain.iter().any(|parent| {
                    &parent.resource_type == ancestor_type
                        && references
                            .iter()
                            .any(|r| r.resource_type == parent.resource_type && r.id == parent.id)
                }) {
                    return Err(denied());
                }
            }
        }
        for reference in &references {
            let descendant_chains = resolved
                .iter()
                .filter(|((kind, _), _)| {
                    reference.resource_type != *kind
                        && descendant(&package.manifest, kind, &reference.resource_type)
                })
                .map(|(_, chain)| chain)
                .collect::<Vec<_>>();
            if descendant_chains.is_empty() {
                continue;
            }
            let appears_in_descendant = descendant_chains.iter().any(|chain| {
                chain.iter().any(|ancestor| {
                    ancestor.resource_type == reference.resource_type && ancestor.id == reference.id
                })
            });
            if !appears_in_descendant {
                return Err(denied());
            }
        }
        Ok(())
    }
}

/// The rule engine calls this before delivering an event. Unknown hooks, schema-invalid,
/// uncovered, undesignated and unresolved payload resources are refused.
pub async fn authorize_hook_delivery(
    s: &Service,
    agent: &str,
    instance_id: &str,
    hook: &str,
    payload: &Value,
) -> Result<()> {
    let instance = required(
        s.store.plugin_instance(instance_id).await?,
        "Plugin instance not found",
    )?;
    let package = super::registry::active(s, &instance.plugin_id).await?;
    let declaration = package.manifest.hook(hook).ok_or_else(denied)?;
    if !jsonschema::is_valid(&declaration.payload_schema, payload) {
        return Err(denied());
    }
    let snapshot = Snapshot::capture(s, agent, None, &package).await?;
    Invocation::prepare(s, snapshot, instance, Kind::Hook, hook, payload).await?;
    Ok(())
}

pub(crate) async fn contribution_scope(
    s: &Service,
    snapshot: Snapshot,
    instances: Vec<Connection>,
    kind: Kind,
    name: &str,
    input: &Value,
) -> Result<super::scope::Scope> {
    let mut allowed = Vec::new();
    let mut authorities = Vec::new();
    for instance in instances {
        match Invocation::prepare(s, snapshot.clone(), instance.clone(), kind, name, input).await {
            Ok(invocation) => {
                authorities.push((
                    instance.id.clone(),
                    super::management::Authority::agent_action(
                        instance.clone(),
                        snapshot.clone(),
                        Some(invocation),
                    ),
                ));
                allowed.push(instance);
            }
            Err(error) if matches!(error.status, 400 | 403 | 404 | 502) => {}
            Err(error) => return Err(error),
        }
    }
    if allowed.is_empty() {
        return Err(denied());
    }
    Ok(super::scope::Scope::Contributions(
        Box::new(super::scope::Scope::Agent {
            agent_id: snapshot.agent,
            instances: allowed,
        }),
        authorities,
    ))
}

pub(crate) async fn resource_set_covered(
    s: &Service,
    authority: &ResourceAuthorization<'_>,
    held: &PluginContributionGrant,
    proposed: &[PluginResourceRef],
) -> Result<()> {
    let mut input = serde_json::Map::new();
    let fields = proposed
        .iter()
        .enumerate()
        .map(|(index, resource)| {
            let key = format!("r{index}");
            input.insert(key.clone(), Value::String(resource.id.clone()));
            ResourceField {
                path: format!("/{key}"),
                resource_type: resource.resource_type.clone(),
            }
        })
        .collect::<Vec<_>>();
    authority
        .authorize(s, held, &fields, &Value::Object(input))
        .await
}

#[test]
fn requester_recheck_only_retries_a_save_of_the_same_agent() {
    let original = [("parent".into(), "v1".into())];
    let saved = [("parent".into(), "v2".into())];
    let replacement = [("other".into(), "v2".into())];
    authorize_requesters(&original, &original).unwrap();
    authorize_requesters(&[], &[]).unwrap();

    let error = authorize_requesters(&original, &saved).unwrap_err();
    assert!(error.stale_agent_revision);
    for (expected, current) in [
        (&original[..], &replacement[..]),
        (&original[..], &[]),
        (&[], &replacement[..]),
    ] {
        let error = authorize_requesters(expected, current).unwrap_err();
        assert_eq!(error.status, 403);
        assert!(!error.stale_agent_revision);
    }
}
