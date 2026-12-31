//! `conditions`: what granted agents can wait for with `wait_for`, observed by the
//! package's `condition` handler. Cairn keeps the wait durable, checks authorization
//! and the project, schedules observations and resumes the conversation; the package
//! only answers whether its condition is complete.
use super::{
    connections::Connection,
    registry::{self, Package},
    scope::{self},
};
use crate::{
    config::now,
    error::{Error, Result},
    service::{Service, policy},
    store::Db,
    validation::text,
};
use cairn_contracts::{PluginContributionKind as Kind, PluginWaitData, WaitCondition};
use futures_util::{StreamExt, stream};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};

/// How often a waiting condition is observed, unless its package asks for later.
const POLL_MS: i64 = 30_000;
const BATCH_SIZE: usize = 16;
const MAX_OBSERVATION_BYTES: usize = 65_536;

/// Packages with conditions and the enabled instances granting `agent_id`.
async fn granted(s: &Service, agent_id: &str) -> Result<Vec<(Package, Vec<Connection>)>> {
    let mut by_plugin = BTreeMap::<String, Vec<Connection>>::new();
    for connection in s.store.plugin_instances().await? {
        let (agent, id) = (agent_id.to_owned(), connection.id.clone());
        if connection.enabled
            && s.store
                .read(move |db| db.has_plugin_grant(&agent, &id))
                .await?
        {
            by_plugin
                .entry(connection.plugin_id.clone())
                .or_default()
                .push(connection);
        }
    }
    let mut output = Vec::new();
    for (plugin, mut instances) in by_plugin {
        let Ok(package) = registry::active(s, &plugin).await else {
            continue;
        };
        if package.manifest.conditions.is_empty() || package.manifest.agent_access.is_none() {
            continue;
        }
        instances.sort_by(|a, b| a.name.cmp(&b.name));
        output.push((package, instances));
    }
    Ok(output)
}

async fn has_allowed_instance(
    s: &Service,
    agent: &str,
    instances: &[Connection],
    name: &str,
) -> Result<bool> {
    let (agent, name) = (agent.to_owned(), name.to_owned());
    let ids = instances
        .iter()
        .map(|instance| instance.id.clone())
        .collect::<Vec<_>>();
    s.store
        .read(move |db| {
            let mut allowed = false;
            for id in ids {
                // Check every instance so a later lookup error still propagates.
                allowed |= db
                    .plugin_contribution(&agent, &id, Kind::Condition, &name)?
                    .is_some();
            }
            Ok(allowed)
        })
        .await
}

/// The `wait_for` schema of one condition: its type, the project when pinned to one,
/// then the package's own properties.
fn schema(package: &Package, condition: &cairn_plugin_api::Condition) -> Value {
    let kind = package.manifest.condition_type(condition);
    let mut properties = Map::new();
    properties.insert("type".into(), json!({ "const": kind }));
    let mut required = vec![json!("type")];
    if condition.project {
        properties.insert(
            "projectId".into(),
            json!({ "type": "string", "format": "uuid" }),
        );
        required.push(json!("projectId"));
    }
    if let Some(own) = condition.input_schema["properties"].as_object() {
        properties.extend(own.clone());
    }
    required.extend(
        condition.input_schema["required"]
            .as_array()
            .cloned()
            .unwrap_or_default(),
    );
    json!({
        "type": "object",
        "description": format!("{} ({})", condition.description, package.manifest.name),
        "properties": properties,
        "required": required,
        "additionalProperties": false,
    })
}

/// Condition schemas for the agent, for the `wait_for` tool.
pub async fn schemas(s: &Service, agent_id: &str) -> Result<Vec<Value>> {
    let mut output = Vec::new();
    for (package, instances) in granted(s, agent_id).await? {
        for condition in &package.manifest.conditions {
            if has_allowed_instance(s, agent_id, &instances, &condition.name).await? {
                output.push(schema(&package, condition));
            }
        }
    }
    Ok(output)
}

/// Integral floats JSON Schema accepted as integers become integers, so identical
/// requests compare equal.
fn canonical(condition: &mut Value, schema: &Value) {
    let Some(object) = condition.as_object_mut() else {
        return;
    };
    for (key, value) in object.iter_mut() {
        let integer = schema["properties"][key]["type"] == "integer";
        if integer
            && value.is_f64()
            && let Some(number) = value.as_f64()
        {
            if (i64::MIN as f64..0.0).contains(&number) {
                *value = json!(number as i64);
            } else if (0.0..u64::MAX as f64).contains(&number) {
                *value = json!(number as u64);
            }
        }
    }
}

fn plugin_condition(plugin: &str, condition: &Value, schema: &Value) -> Result<WaitCondition> {
    let kind = text(condition, "type");
    let mut condition = condition.clone();
    // A caller may include host metadata when the package has no input of this name.
    if schema["properties"].get("pluginId").is_none()
        && let Some(object) = condition.as_object_mut()
    {
        object.remove("pluginId");
    }
    if !jsonschema::is_valid(schema, &condition) {
        return Err(Error::bad(format!("Provide the fields {kind} requires.")));
    }
    canonical(&mut condition, schema);
    let Value::Object(mut input) = condition else {
        return Err(Error::bad("Invalid plugin condition."));
    };
    input.remove("type");
    let project_id = input
        .remove("projectId")
        .map(serde_json::from_value)
        .transpose()?;

    Ok(WaitCondition::Plugin {
        plugin_id: plugin.to_owned(),
        condition_type: kind.to_owned(),
        project_id,
        input: PluginWaitData(input.into_iter().collect()),
    })
}

/// Recognizes a plugin condition the agent may use and records its plugin. Returns
/// `None` for Cairn's own conditions.
pub async fn normalize(
    s: &Service,
    agent_id: &str,
    condition: &Value,
) -> Result<Option<WaitCondition>> {
    let kind = text(condition, "type");
    if matches!(kind, "run_finished" | "task_finished") {
        return Ok(None);
    }
    for (package, instances) in granted(s, agent_id).await? {
        if let Some(declared) = package.manifest.condition_of_type(kind) {
            if !has_allowed_instance(s, agent_id, &instances, &declared.name).await? {
                continue;
            }
            let schema = schema(&package, declared);
            return plugin_condition(&package.manifest.id, condition, &schema).map(Some);
        }
    }
    Err(Error::bad("Unsupported wait condition."))
}

/// Rechecked with every observation: the agent still holds an enabled instance of the
/// package, and a pinned project is still the one the run was granted.
pub(crate) fn access(db: &Db<'_>, run: &Value, condition: &Value) -> Result<()> {
    let agent_id = text(&run["snapshot"]["agent"], "id");
    let plugin = text(condition, "pluginId");
    if plugin == "github" && run["snapshot"]["delegation"] == "comparison" {
        return Err(Error::forbidden(
            "GitHub observations are unavailable during a comparison trial.",
        ));
    }
    let name = text(condition, "type")
        .strip_prefix(&format!("{plugin}_"))
        .unwrap_or("");
    let mut granted = false;
    for instance in db.plugin_instances()? {
        if instance.enabled
            && instance.plugin_id == plugin
            && db
                .plugin_contribution(agent_id, &instance.id, Kind::Condition, name)?
                .is_some()
        {
            granted = true;
            break;
        }
    }
    if !granted {
        return Err(Error::forbidden(
            "This agent is no longer granted the plugin of this wait.",
        ));
    }
    if condition.get("projectId").is_some() {
        project(db, run, condition)?;
    }
    Ok(())
}

fn project(db: &Db<'_>, run: &Value, condition: &Value) -> Result<Value> {
    let id = text(condition, "projectId");
    let granted = crate::project_workspaces::catalog(run)
        .into_iter()
        .find(|p| p["id"] == id)
        .ok_or_else(|| Error::forbidden("This project is not authorized for the wait."))?;
    let current = db
        .project(id)?
        .ok_or_else(|| Error::not_found("Project no longer exists."))?;
    if current.origin != granted["origin"].as_str().unwrap_or("") {
        return Err(Error::conflict(
            "Project origin changed; register a new wait.",
        ));
    }
    Ok(json!({
        "id": current.id,
        "name": current.settings.name,
        "origin": current.origin,
        "baseBranch": current.settings.base_branch,
        "source": current.source,
    }))
}

fn short(value: &Value, max: usize) -> Option<String> {
    value
        .as_str()
        .map(str::trim)
        .filter(|value| !value.is_empty() && value.chars().count() <= max)
        .map(|value| value.chars().filter(|c| !c.is_control()).collect())
}

/// What clients show while waiting: `{ title, short, details }`.
fn waiting_display(raw: &Value, plugin: &str) -> Option<Value> {
    let title = short(&raw["title"], 200)?;
    let details = raw["details"]
        .as_array()
        .into_iter()
        .flatten()
        // The GitHub plugin accepts up to 100 characters on each side of the slash.
        .filter_map(|detail| short(detail, if plugin == "github" { 201 } else { 80 }))
        .take(4)
        .collect::<Vec<_>>();
    Some(json!({
        "title": title,
        "short": short(&raw["short"], 60).unwrap_or_else(|| title.clone()),
        "details": details,
    }))
}

/// What clients show for a result: `{ tone, title, detail }`.
fn result_display(raw: &Value) -> Option<Value> {
    let tone = raw["tone"]
        .as_str()
        .filter(|tone| matches!(*tone, "ok" | "error" | "warning" | "neutral"))
        .unwrap_or("neutral");
    Some(json!({
        "tone": tone,
        "title": short(&raw["title"], 200)?,
        "detail": short(&raw["detail"], 300).unwrap_or_default(),
    }))
}

/// One observation: the condition's result when complete, its waiting display
/// otherwise. Errors are transient; a package reports a permanent failure as
/// `{ state = "unavailable", message }`.
pub struct Observed {
    pub(crate) started_at: i64,
    pub(crate) github_snapshot: Option<Value>,
    pub result: Option<Value>,
    pub display: Option<Value>,
    pub check_after: Option<i64>,
    pub(crate) source: Option<ObservationSource>,
}

impl Observed {
    // A transient failure after the identity read must still reject a new
    // registration and back off a poll. Only the rejected registration can
    // use that partial evidence to invalidate an older wait.
    pub(crate) fn transient_error(&self) -> Option<Error> {
        self.github_snapshot
            .as_ref()
            .filter(|value| value["retry"] == true)
            .map(|_| Error::bad_gateway("GitHub could not confirm the full pull request state."))
    }
}

/// All instances that the handler could read, with the exact grants and project
/// origin used for the observation. This is Cairn-owned, installation-private data.
#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct ObservationSource {
    agent: String,
    project_origin: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    related_project: Option<(String, String)>,
    instances: Vec<InstanceSource>,
    package: Option<ObservedPackage>,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct InstanceSource {
    id: String,
    revision: String,
    grant: String,
}

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct ObservedPackage {
    version: String,
    digest: String,
}

fn source_changed() -> Error {
    Error::forbidden("The source permissions of this wait result changed.")
}

fn condition_grant(db: &Db<'_>, agent: &str, instance: &str, name: &str) -> Result<String> {
    let grant = db
        .plugin_contribution(agent, instance, Kind::Condition, name)?
        .ok_or_else(source_changed)?;
    Ok(crate::auth::hex_digest(&serde_json::to_string(&grant)?))
}

/// Fingerprint all eligible accounts before scheduling the first request.
/// The selected account must not silently change between registration and use.
pub(crate) fn github_grant(db: &Db<'_>, run: &Value) -> Result<String> {
    let agent = text(&run["snapshot"]["agent"], "id");
    github_grant_for(db, agent, None)
}

pub(super) fn github_grant_for(
    db: &Db<'_>,
    agent: &str,
    required_account: Option<&str>,
) -> Result<String> {
    let mut grants = BTreeMap::new();
    for instance in db.plugin_instances()? {
        if instance.enabled
            && instance.plugin_id == "github"
            && let Some(grant) =
                db.plugin_contribution(agent, &instance.id, Kind::Condition, "follow")?
        {
            grants.insert(instance.id, (instance.revision, grant));
        }
    }
    if let Some(id) = required_account
        && (grants.len() != 1 || !grants.contains_key(id))
    {
        return Err(source_changed());
    }
    Ok(crate::auth::hex_digest(&serde_json::to_string(&(
        agent, grants,
    ))?))
}

impl ObservationSource {
    /// If two authorized projects refer to the same GitHub item, retain
    /// both source bindings when withdrawing an obsolete result.
    pub(crate) fn related_github_read(
        &self,
        db: &Db<'_>,
        run: &Value,
        request: &Value,
        project_id: &str,
    ) -> Result<Self> {
        let target = project(db, run, request)?;
        let mut related = self.clone();
        let origin = self.project_origin.clone().ok_or_else(source_changed)?;
        related.related_project = Some((project_id.to_owned(), origin));
        related.project_origin = Some(crate::auth::hex_digest(text(&target, "origin")));
        Ok(related)
    }

    pub(crate) fn authorize(&self, db: &Db<'_>, run: &Value, condition: &Value) -> Result<()> {
        if self.agent != text(&run["snapshot"]["agent"], "id") || self.instances.is_empty() {
            return Err(source_changed());
        }
        let project_origin = if condition.get("projectId").is_some() {
            let project = project(db, run, condition)?;
            Some(crate::auth::hex_digest(text(&project, "origin")))
        } else {
            None
        };
        if project_origin != self.project_origin {
            return Err(source_changed());
        }
        if let Some((id, origin)) = &self.related_project {
            let other = project(db, run, &json!({"projectId": id}))?;
            if crate::auth::hex_digest(text(&other, "origin")) != *origin {
                return Err(source_changed());
            }
        }
        let plugin = text(condition, "pluginId");
        if let Some(expected) = &self.package {
            let package = db.plugin_package(plugin)?;
            if package.active.as_deref() != Some(&expected.version)
                || package.approvals.get(&expected.version) != Some(&expected.digest)
            {
                return Err(source_changed());
            }
        }
        let name = text(condition, "type")
            .strip_prefix(&format!("{plugin}_"))
            .ok_or_else(source_changed)?;
        for expected in &self.instances {
            let instance = db
                .plugin_instance(&expected.id)?
                .ok_or_else(source_changed)?;
            if !instance.enabled
                || instance.plugin_id != plugin
                || instance.revision != expected.revision
                || condition_grant(db, &self.agent, &expected.id, name)? != expected.grant
            {
                return Err(source_changed());
            }
        }
        Ok(())
    }
}

pub async fn observe(s: &Service, run: &Value, condition: &WaitCondition) -> Result<Observed> {
    observe_with(s, run, condition, None, None)
        .await
        .map(|(observed, _)| observed)
}

pub(crate) async fn observe_with(
    s: &Service,
    run: &Value,
    condition: &WaitCondition,
    owner: Option<Arc<crate::waits::Owner>>,
    link: Option<crate::chats::github::Probe>,
) -> Result<(Observed, crate::capabilities::plugin_packages::Authority)> {
    let started_at = now();
    if let Some(wakeup) = owner.as_ref().and_then(|owner| owner.wakeup.as_ref()) {
        crate::chats::github::verify_wait_member(s, text(run, "chatId"), &wakeup.id).await?;
    }
    let caller = run.clone();
    let source = crate::waits::condition_wire(condition);
    let project = s
        .store
        .read(move |db| {
            crate::waits::access(db, &caller, &source)?;
            if source.get("projectId").is_some() {
                project(db, &caller, &source).map(Some)
            } else {
                Ok(None)
            }
        })
        .await?;
    let agent = &run["snapshot"]["agent"];
    let agent_id = text(agent, "id").to_owned();
    let WaitCondition::Plugin {
        plugin_id,
        condition_type,
        input,
        ..
    } = condition
    else {
        return Err(Error::bad("Invalid plugin condition."));
    };
    let plugin = plugin_id.as_str();
    let (package, instances) = granted(s, &agent_id)
        .await?
        .into_iter()
        .find(|(package, _)| package.manifest.id == plugin)
        .ok_or_else(|| {
            Error::forbidden("This agent is no longer granted the plugin of this wait.")
        })?;
    let kind = condition_type.as_str();
    let declared = package
        .manifest
        .condition_of_type(kind)
        .ok_or_else(|| Error::conflict("The plugin no longer provides this wait condition."))?;
    let input = serde_json::to_value(input)?;
    let mut snapshot = if let Some(probe) = link {
        super::grant_authorization::Snapshot::for_github_link(s, run, &package, probe).await?
    } else if let Some(owner) = owner {
        super::grant_authorization::Snapshot::for_wait(s, run, &package, owner).await?
    } else {
        super::grant_authorization::Snapshot::for_run(s, run, &package).await?
    };
    // The first observation has no durable owner yet. Bind the exact
    // repository before the plugin can make any of its HTTP requests.
    if plugin == "github"
        && let Some(target) = &project
    {
        snapshot.github_origin = Some((
            text(target, "id").to_owned(),
            crate::auth::hex_digest(text(target, "origin")),
        ));
    }
    let scope = super::grant_authorization::contribution_scope(
        s,
        snapshot,
        instances,
        Kind::Condition,
        &declared.name,
        &input,
    )
    .await?;
    let scope = Arc::new(scope);
    let versions = scope.instance_versions();
    let source_agent = agent_id.clone();
    let name = declared.name.clone();
    let project_origin = project
        .as_ref()
        .map(|project| crate::auth::hex_digest(text(project, "origin")));
    let source_scope = scope.clone();
    let active_package = (!package.builtin).then(|| ObservedPackage {
        version: package.manifest.version.clone(),
        digest: package.digest.clone(),
    });
    let observation_source = s
        .store
        .read(move |db| {
            scope::authorize_in(db, &source_scope)?;
            let instances = versions
                .into_iter()
                .map(|(id, revision)| {
                    let grant = condition_grant(db, &source_agent, &id, &name)?;
                    Ok(InstanceSource {
                        id,
                        revision,
                        grant,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            Ok(ObservationSource {
                related_project: None,
                agent: source_agent,
                project_origin,
                instances,
                package: active_package,
            })
        })
        .await?;
    let local = scope.clone();
    let asynchronous = scope.clone();
    let publication = crate::capabilities::plugin_packages::Authority::default()
        .with_guard(move |db| scope::authorize_in(db, &local))
        .with_recheck_guard(move |s| {
            let scope = asynchronous.clone();
            Box::pin(async move { scope::authorize(s, &scope).await })
        });
    let publication = crate::delegation::authorize_async_with(s, run, publication).await?;
    let payload = json!({
        "condition": declared.name,
        "input": input,
        "project": project,
        "agent": { "id": agent_id, "name": text(agent, "name") },
        "instances": scope.instances(),
    });
    let value = tokio::time::timeout(
        Duration::from_secs(40),
        scope::invoke(s, &package, "condition", payload, &scope),
    )
    .await
    .map_err(|_| Error::bad_gateway("The condition could not be checked in time."))??;
    publication.recheck(s).await?;
    if serde_json::to_string(&value)?.len() > MAX_OBSERVATION_BYTES {
        return Err(Error::bad_gateway(
            "The plugin returned too large a result.",
        ));
    }
    let check_after = value["checkAfter"]
        .as_i64()
        .map(|seconds| seconds.clamp(10, 3600) * 1000);
    let state = value["state"].as_str().filter(|state| {
        state.len() <= 40
            && *state != "waiting"
            && state
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
    });
    let Some(state) = state.filter(|state| !state.is_empty()) else {
        return Ok((
            Observed {
                started_at,
                github_snapshot: (plugin == "github"
                    && matches!(kind, "github_follow" | "github_pr_checks"))
                .then(|| value.get("snapshot").cloned())
                .flatten(),
                result: None,
                display: waiting_display(&value["display"], plugin),
                check_after,
                source: Some(observation_source),
            },
            publication,
        ));
    };
    let mut result = value.as_object().cloned().unwrap_or_default();
    result.remove("checkAfter");
    result.insert("type".into(), kind.into());
    result.insert("pluginId".into(), plugin.into());
    match result_display(&value["display"]) {
        Some(display) => result.insert("display".into(), display),
        None => result.remove("display"),
    };
    if state == "unavailable" {
        let message = short(&value["message"], 300)
            .unwrap_or_else(|| "The condition cannot be observed.".into());
        result.insert("message".into(), message.into());
    }
    Ok((
        Observed {
            started_at,
            github_snapshot: if plugin == "github" && kind == "github_pr_checks" {
                result.remove("snapshot")
            } else {
                None
            },
            result: Some(Value::Object(result)),
            display: None,
            check_after,
            source: Some(observation_source),
        },
        publication,
    ))
}

/// One plugin condition of a wait: the whole wait (`None`), or one condition of a group.
type Slot = Option<usize>;

// Share each wait snapshot: cloning its full member list per watcher is quadratic.
type Watch = (Arc<crate::waits::Owner>, Arc<Value>, Slot);

fn condition_of(
    wakeup: &cairn_contracts::ChatWakeup,
    slot: Slot,
) -> Option<&cairn_contracts::WaitCondition> {
    match (slot, wakeup.condition.as_ref()?) {
        (Some(index), cairn_contracts::WaitCondition::Group { conditions, .. }) => {
            conditions.get(index)
        }
        (None, condition) => Some(condition),
        _ => None,
    }
}

fn progress_of(
    wakeup: &mut cairn_contracts::ChatWakeup,
    slot: Slot,
) -> Option<&mut cairn_contracts::WaitMemberProgress> {
    match slot {
        Some(index) => wakeup.members.as_mut()?.get_mut(index),
        None => Some(&mut wakeup.progress),
    }
}

fn pending_slots(owner: &crate::waits::Owner, time: i64) -> Vec<Slot> {
    let Some(wakeup) = owner
        .wakeup
        .as_ref()
        .filter(|w| w.progress.observation.is_none() && w.wake_at > time)
    else {
        return Vec::new();
    };
    let slots = match &wakeup.condition {
        Some(cairn_contracts::WaitCondition::Group { conditions, .. }) => {
            (0..conditions.len()).map(Some).collect::<Vec<_>>()
        }
        _ => vec![None],
    };
    slots
        .into_iter()
        .filter(|slot| {
            matches!(
                condition_of(wakeup, *slot),
                Some(cairn_contracts::WaitCondition::Plugin { .. })
            ) && progress(wakeup, *slot).is_some_and(|p| p.observation.is_none())
        })
        .collect()
}

fn progress(
    wakeup: &cairn_contracts::ChatWakeup,
    slot: Slot,
) -> Option<&cairn_contracts::WaitMemberProgress> {
    match slot {
        Some(index) => wakeup.members.as_ref()?.get(index),
        None => Some(&wakeup.progress),
    }
}

fn watched(owner: &crate::waits::Owner, run: &Value, time: i64) -> Vec<Slot> {
    if !owner.resumable(run) {
        return Vec::new();
    }

    pending_slots(owner, time)
        .into_iter()
        .filter(|slot| {
            progress(owner.wakeup.as_ref().unwrap(), *slot)
                .is_some_and(|p| p.next_check_at.is_none_or(|at| at <= time))
        })
        .collect()
}

pub(crate) fn github_repository(origin: &str) -> Option<String> {
    let path = if origin.contains("://") {
        let url = url::Url::parse(origin).ok()?;
        if url.host_str() != Some("github.com")
            || url.port().is_some()
            || !matches!(url.scheme(), "http" | "https" | "ssh" | "git")
        {
            return None;
        }
        url.path().strip_prefix('/')?.to_owned()
    } else {
        let (host, path) = origin.split_once(':')?;
        if host.rsplit('@').next()? != "github.com" {
            return None;
        }
        path.to_owned()
    };
    let path = path.trim_end_matches('/');
    Some(
        path.strip_suffix(".git")
            .unwrap_or(path)
            .to_ascii_lowercase(),
    )
}

fn github_hint(condition: &Value, name: &str, payload: &Value) -> bool {
    let sha = match name {
        "workflow_run" => &payload["workflow_run"]["head_sha"],
        "check_run" => &payload["check_run"]["head_sha"],
        "check_suite" => &payload["check_suite"]["head_sha"],
        "status" => &payload["sha"],
        _ => &Value::Null,
    };
    let same_sha = sha
        .as_str()
        .zip(condition["headSha"].as_str())
        .is_some_and(|(received, wanted)| received.eq_ignore_ascii_case(wanted));
    match condition["type"].as_str() {
        Some("github_workflow") => {
            name == "workflow_run"
                && same_sha
                && payload["workflow_run"]["id"].as_u64().is_some()
                && payload["workflow_run"]["id"] == condition["runId"]
        }
        Some("github_follow") => {
            same_sha
                || payload["number"] == condition["number"]
                || payload["issue"]["number"] == condition["number"]
                || payload["pull_request"]["number"] == condition["number"]
        }
        Some("github_pr_checks") if name == "pull_request" => {
            payload["number"].as_u64().is_some() && payload["number"] == condition["prNumber"]
        }
        Some("github_pr_checks") => same_sha,
        _ => false,
    }
}

/// Move only matching waits forward. The same scheduler still resolves the wait
/// under its existing live project, connection and authorization checks.
pub(super) fn github_webhook(
    db: &Db<'_>,
    repository: &str,
    name: &str,
    payload: &Value,
) -> Result<bool> {
    if !matches!(
        name,
        "workflow_run"
            | "pull_request"
            | "check_run"
            | "check_suite"
            | "status"
            | "pull_request_review"
            | "issues"
            | "issue_comment"
    ) {
        return Ok(false);
    }
    let now = now();
    let repository = repository.to_ascii_lowercase();
    let mut changed = false;
    for mut owner in db.plugin_wait_owners(Some("github"), now)? {
        let mut matches = Vec::new();
        for slot in pending_slots(&owner, now) {
            let wakeup = owner.wakeup.as_ref().unwrap();
            let wire = crate::waits::condition_wire(condition_of(wakeup, slot).unwrap());
            if wire["pluginId"] == "github" && github_hint(&wire, name, payload) {
                matches.push((slot, wire["projectId"].clone()));
            }
        }
        if matches.is_empty() {
            continue;
        }

        let Some(run) = db.run(owner.run_id())? else {
            continue;
        };
        if !owner.resumable(&run) {
            continue;
        }

        let projects = crate::project_workspaces::catalog(&run);
        let mut dirty = false;
        for (slot, project_id) in matches {
            let wakeup = owner.wakeup.as_mut().unwrap();
            let project_matches = projects.iter().any(|project| {
                project["id"] == project_id
                    && project["origin"]
                        .as_str()
                        .and_then(github_repository)
                        .as_deref()
                        == Some(&repository)
            });
            if project_matches
                && let Some(progress) = progress_of(wakeup, slot)
                && progress.next_check_at.is_none_or(|at| at <= now + POLL_MS)
            {
                // Move even an already-due marker. A probe that started under the
                // previous marker cannot postpone this hint with a pending result.
                progress.next_check_at = match progress.next_check_at {
                    Some(0) => None,
                    Some(at) if at <= now => Some(at - 1),
                    _ => Some(now),
                };
                dirty = true;
            }
        }
        if dirty {
            owner.touch(now);
            owner.save(db)?;
            changed = true;
        }
    }
    Ok(changed)
}

pub async fn poll_once(s: &Service) -> Result<()> {
    let groups = s
        .store
        .read(|db| {
            let mut groups = BTreeMap::<String, (WaitCondition, Vec<Watch>)>::new();
            for owner in db.plugin_wait_owners(None, now())? {
                let Some(run) = db.run(owner.run_id())? else {
                    continue;
                };
                if !owner.github_authorized(db, &run)? {
                    continue;
                }
                let owner = Arc::new(owner);
                let run = Arc::new(run);
                for slot in watched(&owner, &run, now()) {
                    let condition = condition_of(owner.wakeup.as_ref().unwrap(), slot).unwrap();
                    let wire = crate::waits::condition_wire(condition);
                    let project_id = &wire["projectId"];
                    let granted_origin = crate::project_workspaces::catalog(&run)
                        .into_iter()
                        .find(|p| &p["id"] == project_id)
                        .map(|p| p["origin"].clone());
                    let requester = db
                        .conversation(text(&run, "chatId"))?
                        .and_then(|chat| chat.requested_by);
                    let effective = crate::chats::github::effective_condition(
                        db,
                        text(&run, "chatId"),
                        &owner.wakeup.as_ref().unwrap().id,
                        condition,
                    )?;
                    let key = json!({
                        "agentId": run["snapshot"]["agent"]["id"],
                        "access": policy(&run["snapshot"]["agent"]),
                        "condition": effective,
                        "projectOrigin": granted_origin,
                        "requester": requester,
                    })
                    .to_string();
                    groups
                        .entry(key)
                        .or_insert_with(|| (effective, Vec::new()))
                        .1
                        .push((owner.clone(), run.clone(), slot));
                }
            }
            let mut groups = groups.into_values().collect::<Vec<_>>();
            groups.sort_by_key(|(_, group)| {
                group
                    .iter()
                    .filter_map(|(owner, _, slot)| {
                        progress(owner.wakeup.as_ref()?, *slot)?.next_check_at
                    })
                    .min()
                    .unwrap_or(0)
            });
            groups.truncate(BATCH_SIZE);
            Ok(groups)
        })
        .await?;
    let results = stream::iter(groups)
        .map(|(condition, group)| async move {
            let (first, run, _) = &group[0];
            let observer = text(run, "chatId").to_owned();
            let observed = observe_with(s, run, &condition, Some(first.clone()), None)
                .await
                .and_then(
                    |(observation, authority)| match observation.transient_error() {
                        Some(error) => Err(error),
                        None => Ok((observation, authority)),
                    },
                );
            // A grouped plugin result and its winning snapshot are one write.
            // Coalesced observations may cover multiple runs, so acquire their
            // receipt locks in the same order across concurrent observers.
            let receipt_owners = group
                .iter()
                .filter(|(owner, _, _)| {
                    owner
                        .wakeup
                        .as_ref()
                        .is_some_and(crate::waits::waits_for_job)
                })
                .map(|(owner, _, _)| owner.run_id())
                .collect::<BTreeSet<_>>();
            let mut receipt_guards = Vec::with_capacity(receipt_owners.len());
            for run in receipt_owners {
                receipt_guards.push(s.worker.lock_job_receipts(run).await.0);
            }
            s.store
                .transaction(move |db| {
                    record_authorized(db, group, observed, &observer, &condition)
                })
                .await
        })
        .buffer_unordered(4)
        .collect::<Vec<_>>()
        .await;
    for result in results {
        result?;
    }
    s.worker.notify();
    Ok(())
}

fn unchanged(
    current: Option<&cairn_contracts::ChatWakeup>,
    expected: Option<&cairn_contracts::ChatWakeup>,
    slot: Slot,
    terminal: bool,
) -> bool {
    let (Some(current), Some(expected)) = (current, expected) else {
        return false;
    };
    if current == expected {
        return true;
    }
    let (Some(current_progress), Some(expected_progress)) =
        (progress(current, slot), progress(expected, slot))
    else {
        return false;
    };
    let is_github = matches!(condition_of(expected, slot),
        Some(cairn_contracts::WaitCondition::Plugin { plugin_id, .. }) if plugin_id == "github");
    let only_hint_moved_check = terminal
        && is_github
        && match (
            current_progress.next_check_at,
            expected_progress.next_check_at,
        ) {
            (None, Some(0)) => true,
            (Some(current), None) => current <= now(),
            (Some(current), Some(expected)) => current < expected && current <= now(),
            _ => false,
        };
    match slot {
        Some(_) => {
            current.id == expected.id
                && current.condition == expected.condition
                && (current_progress == expected_progress
                    || (only_hint_moved_check
                        && current_progress.observation == expected_progress.observation
                        && current_progress.display == expected_progress.display
                        && current_progress.last_error == expected_progress.last_error))
        }
        None if only_hint_moved_check => {
            let mut original = expected.clone();
            original.progress.next_check_at = current_progress.next_check_at;
            current == &original
        }
        None => false,
    }
}

fn record_authorized(
    db: &Db<'_>,
    group: Vec<Watch>,
    observed: Result<(Observed, crate::capabilities::plugin_packages::Authority)>,
    observer: &str,
    captured: &WaitCondition,
) -> Result<()> {
    // A group can queue behind other probes. A shared refresh may advance
    // just one owner's private cursor before this request even starts.
    let mut current = Vec::with_capacity(group.len());
    for (owner, run, slot) in group {
        let Some(wakeup) = owner.wakeup.as_ref() else {
            continue;
        };
        let Some(condition) = condition_of(wakeup, slot) else {
            continue;
        };
        if &crate::chats::github::effective_condition(
            db,
            text(&run, "chatId"),
            &wakeup.id,
            condition,
        )? == captured
        {
            current.push((owner, run, slot));
        }
    }
    let observed = observed.and_then(|(observed, publication)| {
        publication.authorize(db)?;
        Ok(observed)
    });
    record(db, current, &observed, observer)
}

fn record(
    db: &Db<'_>,
    group: Vec<Watch>,
    observed: &Result<Observed>,
    observer: &str,
) -> Result<()> {
    let terminal = observed.as_ref().is_ok_and(|value| value.result.is_some());
    for (expected, observed_run, slot) in group {
        let Some(mut owner) = expected.reload(db)? else {
            continue;
        };
        let Some(run) = db.run(owner.run_id())? else {
            continue;
        };
        if !owner.github_authorized(db, &run)?
            || run["chatId"] != observed_run["chatId"]
            || run["snapshot"]["agent"] != observed_run["snapshot"]["agent"]
            || !unchanged(
                owner.wakeup.as_ref(),
                expected.wakeup.as_ref(),
                slot,
                terminal,
            )
            || !watched(&owner, &run, now()).contains(&slot)
        {
            continue;
        }
        let condition = condition_of(owner.wakeup.as_ref().unwrap(), slot)
            .unwrap()
            .clone();
        if let Ok(value) = observed
            && crate::chats::github::newer_read(db, &run, &condition, value.started_at)?
        {
            // Another request published while this one was in flight. Leave
            // the member due so that the next read reconciles both results.
            continue;
        }
        let authorized = crate::waits::access(db, &run, &crate::waits::condition_wire(&condition));
        let wakeup_id = owner.wakeup.as_ref().unwrap().id.clone();
        let authorized = authorized.and_then(|()| {
            if let Ok(observed) = &observed {
                crate::waits::record_observation_source(
                    db, &run, &wakeup_id, &condition, observed,
                )?;
            }
            Ok(())
        });
        if authorized.is_ok() {
            crate::chats::github::observe_wait(
                db,
                &run,
                &wakeup_id,
                owner.wakeup.as_ref().unwrap().wake_at,
                &condition,
                observed.as_ref().ok(),
            )?;
        }
        let result = match (&authorized, observed) {
            (Err(error), _) => Some(json!({"state":"unavailable","message":error.message})),
            (Ok(()), Ok(value)) => value.result.clone(),
            (Ok(()), Err(error))
                if matches!(error.status, 403 | 404 | 409) && owner.run_id() == observer =>
            {
                Some(json!({"state":"unavailable","message":error.message}))
            }
            _ => None,
        };
        let result = result
            .as_ref()
            .map(crate::waits::observed_from_wire)
            .transpose()?;
        let progress = progress_of(owner.wakeup.as_mut().unwrap(), slot).unwrap();
        let mut delay = POLL_MS;
        if let Some(result) = &result {
            progress.observation = Some(result.clone());
        } else if observed.is_err() {
            progress.last_error = Some(
                "The service is temporarily unavailable; retrying until the wait deadline.".into(),
            );
        } else {
            progress.last_error = None;
        }
        if let (Ok(()), Ok(observed)) = (&authorized, observed) {
            progress.display = observed
                .display
                .clone()
                .map(serde_json::from_value)
                .transpose()?;
            delay = observed.check_after.unwrap_or(POLL_MS);
        }
        progress.next_check_at = Some(now() + delay);
        if slot.is_some() {
            crate::waits::record_members(db, &mut owner, &run)?;
        } else if let Some(result) = result {
            crate::waits::record_ready_event(
                db,
                text(&run, "chatId"),
                &wakeup_id,
                "Wait condition resolved",
                serde_json::to_value(result)?,
                Some(&condition),
            )?;
        }
        owner.touch(now());
        owner.save(db)?;
    }
    Ok(())
}

pub(crate) async fn maintain(s: Arc<Service>) {
    let mut timer = tokio::time::interval(Duration::from_millis(POLL_MS as u64));
    timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            () = s.shutdown.cancelled() => break,
            _ = timer.tick() => {},
            () = s.plugins.conditions_changed.notified() => {},
        }
        tokio::select! {
            () = s.shutdown.cancelled() => break,
            result = poll_once(&s) => {
                if let Err(error) = result {
                    tracing::warn!(message = error.message, "Wait observer failed");
                }
            },
        }
    }
}

#[cfg(test)]
use crate::run_fixture::DbRunFixture;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_hints_match_only_the_requested_workflow_run_or_pull_request_check() {
        let sha = "a".repeat(40);
        let workflow = json!({"type":"github_workflow","runId":7,"headSha":sha});
        let pr = json!({"type":"github_pr_checks","prNumber":4,"headSha":sha});
        let event = json!({"workflow_run":{"id":7,"head_sha":sha.to_uppercase()}});
        assert!(github_hint(&workflow, "workflow_run", &event));
        assert!(github_hint(&pr, "workflow_run", &event));
        assert!(!github_hint(
            &workflow,
            "workflow_run",
            &json!({"workflow_run":{"id":8,"head_sha":sha}})
        ));
        assert!(!github_hint(
            &pr,
            "check_run",
            &json!({"check_run":{"head_sha":"b".repeat(40)}})
        ));
        assert!(github_hint(&pr, "pull_request", &json!({"number":4})));
        assert_eq!(
            github_repository("git@github.com:Owner/Repo.git").as_deref(),
            Some("owner/repo")
        );
        assert!(github_repository("https://github.com.evil.example/Owner/Repo").is_none());
    }

    #[tokio::test]
    async fn github_hints_read_run_snapshots_only_for_matching_conditions() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                db.save_conversation_boundary(&json!({
                    "id": "chat",
                    "wakeup": {
                        "id": "workflow", "wakeAt": now() + 60_000,
                        "reason": "Fixture", "seconds": 60, "createdAt": now(),
                        "condition": {
                            "type": "plugin", "pluginId": "github", "conditionType": "github_workflow",
                            "input": { "runId": 7, "headSha": "abc" }
                        }
                    }
                }))?;
                db.add_run_fixture(&json!({
                    "chatId": "chat", "status": "succeeded", "createdAt": now(), "snapshot": {}
                }))?;

                // Fail on snapshot access, including for a matching event where
                // the normal run read must still propagate its error.
                db.0.execute_batch(
                    "CREATE TEMP VIEW conversation_snapshots AS
                     SELECT chat_id, json('invalid') AS snapshot FROM main.conversation_snapshots",
                )?;
                let hint = |id: u64| {
                    github_webhook(
                        db,
                        "fixture/repo",
                        "workflow_run",
                        &json!({ "workflow_run": { "id": id, "head_sha": "abc" } }),
                    )
                };
                assert!(!hint(8)?);
                assert!(hint(7).is_err());
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn observations_captured_before_a_merge_are_retried_under_the_destination() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let source = json!({ "id": "00000000-0000-4000-8000-000000000010" });
                let target = json!({ "id": "00000000-0000-4000-8000-000000000011" });
                let mut profile = crate::agent_fixture::profile(target.clone())?;
                profile.settings.plugins = vec!["00000000-0000-4000-8000-000000000012".into()];
                let mut instance = Connection::draft("00000000-0000-4000-8000-000000000012", "fixture", json!({}), Vec::new());
                instance.name = "Fixture".into();
                instance.revision = "r1".into();
                instance.enabled = true;
                db.save_plugin_version("fixture", "1", &"0".repeat(64))?;
                db.save_plugin_instance(&instance)?;
                db.save_agent(&profile)?;
                let chat = db.save_conversation_boundary(&json!({
                        "id": "chat", "agentId": "00000000-0000-4000-8000-000000000011",
                        "wakeup": {
                            "id":"fixture-wait", "messageId": "message", "wakeAt": now() + 60_000,
                            "reason":"Fixture", "seconds":60,"createdAt":now(),
                            "condition": { "type": "plugin", "conditionType":"fixture_ready", "pluginId": "fixture", "input":{} },
                        },
                    }),
                )?;
                let captured_run = json!({
                    "chatId": "chat", "status": "succeeded", "createdAt": now(),
                    "snapshot": { "agent": source }, "chatExecution": { "messageId": "message" },
                });
                db.add_run_fixture(&captured_run)?;
                let current_run = { db.0.execute("UPDATE conversation_snapshots SET snapshot=json_set(snapshot, '$.agent', json(?)) WHERE chat_id='chat'", [target.to_string()])?; db.run("chat")?.unwrap() };
                let stale_denial =
                    crate::waits::access(db, &captured_run, &crate::waits::condition_wire(db.wakeup("chat")?.unwrap().condition.as_ref().unwrap()))
                        .unwrap_err();
                record(
                    db,
                    vec![(
                        crate::waits::Owner::conversation(db.conversation("chat")?.unwrap())
                        .into(),
                        captured_run.into(),
                        None,
                    )],
                    &Err(stale_denial),
                    "chat",
                )?;
                assert_eq!(db.conversation_boundary("chat")?.unwrap(), chat);
                assert!(db.events_fixture("chat", 0, 10)?.is_empty());

                let fresh = Ok(Observed {
                    started_at: now(),
                    github_snapshot: None,
                    result: Some(json!({ "state": "completed" })),
                    display: None,
                    check_after: None,
                    source: None,
                });
                record(
                    db,
                    vec![(
                        crate::waits::Owner::conversation(db.conversation("chat")?.unwrap())
                        .into(),
                        current_run.into(),
                        None,
                    )],
                    &fresh,
                    "chat",
                )?;
                assert_eq!(
                    db.conversation_boundary("chat")?.unwrap()["wakeup"]["observation"]["state"],
                    "completed"
                );
                assert_eq!(db.events_fixture("chat", 0, 10)?.len(), 1);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_second_granted_instance_cannot_publish_the_revoked_observers_result() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let agent = "00000000-0000-4000-8000-000000000011";
                let first = "00000000-0000-4000-8000-000000000012";
                let second = "00000000-0000-4000-8000-000000000013";
                let mut profile = crate::agent_fixture::profile(json!({ "id": agent }))?;
                profile.settings.plugins = vec![first.into(), second.into()];
                db.save_plugin_version("fixture", "1", &"0".repeat(64))?;
                let mut observed_instance = None;
                for id in [first, second] {
                    let mut instance = Connection::draft(id, "fixture", json!({}), vec![]);
                    instance.name = id.into();
                    instance.revision = "r1".into();
                    instance.enabled = true;
                    db.save_plugin_instance(&instance)?;
                    if id == first {
                        observed_instance = Some(instance);
                    }
                }
                db.save_agent(&profile)?;
                db.save_conversation_boundary(&json!({
                    "id": "chat",
                    "agentId": agent,
                    "wakeup": {
                        "id": "fixture-wait",
                        "messageId": "message",
                        "wakeAt": now() + 60_000,
                        "reason": "Fixture",
                        "seconds": 60,
                        "createdAt": now(),
                        "condition": {
                            "type": "plugin",
                            "conditionType": "fixture_ready",
                            "pluginId": "fixture",
                            "input": {},
                        },
                    },
                }))?;
                let run = json!({
                    "chatId": "chat",
                    "status": "succeeded",
                    "createdAt": now(),
                    "snapshot": { "agent": { "id": agent } },
                    "chatExecution": { "messageId": "message" },
                });
                db.add_run_fixture(&run)?;
                let run = db.run("chat")?.unwrap();
                let instance = observed_instance.unwrap();
                let scope = scope::Scope::Agent {
                    agent_id: agent.into(),
                    instances: vec![instance.clone()],
                };
                let publication = crate::capabilities::plugin_packages::Authority::default()
                    .with_guard(move |db| scope::authorize_in(db, &scope));
                let mut revoked = instance;
                revoked.enabled = false;
                revoked.revision = "r2".into();
                db.save_plugin_instance(&revoked)?;
                let owner = crate::waits::Owner::conversation(db.conversation("chat")?.unwrap());
                let condition = crate::waits::condition_wire(
                    owner.wakeup.as_ref().unwrap().condition.as_ref().unwrap(),
                );
                assert!(
                    crate::waits::access(db, &run, &condition).is_ok(),
                    "the other instance still grants the condition"
                );
                let captured = owner
                    .wakeup
                    .as_ref()
                    .unwrap()
                    .condition
                    .as_ref()
                    .unwrap()
                    .clone();
                record_authorized(
                    db,
                    vec![(owner.into(), run.into(), None)],
                    Ok((
                        Observed {
                            started_at: now(),
                            github_snapshot: None,
                            result: Some(json!({ "state": "completed" })),
                            display: None,
                            check_after: None,
                            source: None,
                        },
                        publication,
                    )),
                    "chat",
                    &captured,
                )?;
                assert_eq!(
                    db.conversation_boundary("chat")?.unwrap()["wakeup"]["observation"]["state"],
                    "unavailable"
                );
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn saved_custom_observation_requires_its_active_approved_package() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let agent = crate::config::id();
                let id = crate::config::id();
                let digest = "1".repeat(64);
                db.activate_plugin_version("fixture", "1", &digest, true)?;
                let mut instance = Connection::draft(&id, "fixture", json!({}), vec![]);
                instance.name = "Fixture".into();
                instance.revision = "original".into();
                instance.enabled = true;
                db.save_plugin_instance(&instance)?;
                let mut profile = crate::agent_fixture::profile(json!({ "id": agent }))?;
                profile.settings.plugins = vec![id.clone()];
                db.save_agent(&profile)?;
                let run = db.add_run_fixture(&json!({
                    "id": "run",
                    "taskId": "chat",
                    "status": "running",
                    "snapshot": { "agent": { "id": agent } },
                    "chatExecution": { "messageId": "wake", "text": "Resume the wait" },
                    "waitInputId": "wake",
                }))?;
                let condition = json!({ "type": "fixture_ready", "pluginId": "fixture" });
                let source = ObservationSource {
                    related_project: None,
                    agent: agent.clone(),
                    project_origin: None,
                    instances: vec![InstanceSource {
                        grant: condition_grant(db, &agent, &id, "ready")?,
                        id,
                        revision: instance.revision,
                    }],
                    package: Some(ObservedPackage {
                        version: "1".into(),
                        digest,
                    }),
                };
                source.authorize(db, &run, &condition)?;
                let source_condition = crate::waits::condition_from_wire(&condition)?;
                let observed = Observed {
                    started_at: now(),
                    github_snapshot: None,
                    result: Some(json!({
                        "type": "fixture_ready", "pluginId": "fixture", "state": "completed",
                        "data": "private fixture result",
                    })),
                    display: None,
                    check_after: None,
                    source: Some(source),
                };
                crate::waits::record_observation_source(
                    db,
                    &run,
                    "wake",
                    &source_condition,
                    &observed,
                )?;
                let observation =
                    crate::waits::observed_from_wire(observed.result.as_ref().unwrap())?;
                db.event(
                    "run",
                    &cairn_contracts::EventKind::ChatWakeup,
                    "",
                    Some(&json!({
                        "id": "wake", "messageId": "previous", "reason": "Wait", "seconds": 1,
                        "createdAt": 1, "wakeAt": 1001, "condition": source_condition,
                        "observation": observation,
                    })),
                )?;
                let mut prepared = run.clone();
                let authorization =
                    crate::chats::continuation::append_wait_input(db, &mut prepared)?.unwrap();
                assert!(
                    text(&prepared["chatExecution"], "text").contains("private fixture result")
                );
                authorization.authorize(db, &run)?;
                db.activate_plugin_version("fixture", "2", &"2".repeat(64), true)?;
                assert!(
                    access(db, &run, &condition).is_ok(),
                    "full instance grant remains"
                );
                assert_eq!(
                    observed
                        .source
                        .as_ref()
                        .unwrap()
                        .authorize(db, &run, &condition)
                        .unwrap_err()
                        .status,
                    403
                );
                assert_eq!(authorization.authorize(db, &run).unwrap_err().status, 409);
                let mut refreshed = run.clone();
                let current =
                    crate::chats::continuation::append_wait_input(db, &mut refreshed)?.unwrap();
                assert!(
                    !text(&refreshed["chatExecution"], "text").contains("private fixture result")
                );
                current.authorize(db, &run)?;
                Ok(())
            })
            .await
            .unwrap();
    }

    #[test]
    fn displays_are_bounded_and_toned() {
        let waiting = waiting_display(
            &json!({
                "title": "Waiting for required checks on PR #4",
                "short": "PR #4 checks",
                "details": ["abc1234", 3, "x".repeat(81), "b", "c", "d", "e"],
            }),
            "fixture",
        )
        .unwrap();
        assert_eq!(waiting["details"], json!(["abc1234", "b", "c", "d"]));
        assert!(waiting_display(&json!({ "short": "only" }), "fixture").is_none());
        let repository = format!("{}/{}", "a".repeat(100), "b".repeat(100));
        let github = waiting_display(
            &json!({
                "title": "GitHub workflow",
                "details": [repository, "x".repeat(202)],
            }),
            "github",
        )
        .unwrap();
        assert_eq!(github["details"], json!([repository]));
        let result = result_display(&json!({ "tone": "loud", "title": "Done" })).unwrap();
        assert_eq!(result["tone"], "neutral");
        assert_eq!(result["detail"], "");
    }

    #[test]
    fn declared_plugin_id_is_independent_of_the_package_identity() {
        let mut schema = json!({
            "type": "object",
            "properties": {
                "type": { "const": "fixture_ready" },
                "pluginId": { "type": "string" },
            },
            "required": ["type", "pluginId"],
            "additionalProperties": false,
        });
        let value = json!({ "type": "fixture_ready", "pluginId": "requested" });
        let missing = json!({ "type": "fixture_ready" });
        assert!(plugin_condition("fixture", &missing, &schema).is_err());
        let condition = plugin_condition("fixture", &value, &schema).unwrap();
        assert_eq!(
            crate::waits::condition_wire(&condition)["pluginId"],
            "fixture"
        );
        let typed = serde_json::to_value(&condition).unwrap();
        assert_eq!(typed["input"], json!({ "pluginId": "requested" }));

        schema["required"] = json!(["type"]);
        assert_eq!(
            plugin_condition("fixture", &value, &schema).unwrap(),
            condition
        );
        let empty = plugin_condition("fixture", &missing, &schema).unwrap();
        schema["properties"]
            .as_object_mut()
            .unwrap()
            .remove("pluginId");
        assert_eq!(plugin_condition("fixture", &value, &schema).unwrap(), empty);
    }

    #[test]
    fn integer_conditions_preserve_distinct_values_beyond_float_precision() {
        let schema = json!({ "properties": { "id": { "type": "integer" } } });
        for id in [9_007_199_254_740_992_u64, 9_007_199_254_740_993, u64::MAX] {
            let mut condition = json!({ "id": id });
            canonical(&mut condition, &schema);
            assert_eq!(condition["id"], id);
        }
    }

    #[test]
    fn integral_floats_become_integers() {
        let mut condition = json!({ "type": "x", "prNumber": 4.0, "label": 2.5 });
        let schema = json!({ "properties": { "prNumber": { "type": "integer" }, "label": { "type": "number" } } });
        canonical(&mut condition, &schema);
        assert_eq!(condition["prNumber"], json!(4));
        assert_eq!(condition["label"], json!(2.5));
    }
}
