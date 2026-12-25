//! Atomic admission, durable attempt ownership and native capacity checks.
pub(crate) mod headroom;

use super::{LOCAL_NODE_ID, Resources, disk_capacity::Model as DiskModel, is_active_attempt};
use crate::{
    admission_priority::{Before, Claims},
    config::now,
    error::{Error, Result},
    run_status::RunStatus,
    service::{Service, allowed, policy},
    storage::{policy::Policy, status::StorageMode},
    store::Db,
    validation::text,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

/// How long a new reservation stays valid before its execution must renew it.
const RESERVATION_LEASE_MS: i64 = 60_000;
/// Remote nodes must have sent a heartbeat this recently to receive work.
pub(super) const FRESH_HEARTBEAT_MS: i64 = 30_000;
/// Disk headroom kept for VM image preparation.
const IMAGE_HEADROOM_MIB: u64 = 128;
/// The controller checks a 1 MiB margin again after writing reservation
/// metadata. Allow another MiB for those records and rounded block counts.
const VM_METADATA_MIB: u64 = 2;
/// The seed must be remeasured on a new worker attempt before using a pressure eviction.
const PRESSURE_PREPARATION: &str = "nativePressurePreparation";

pub(crate) use super::attempts::Attempt;

fn retained_victim_activity(
    db: &Db<'_>,
    run: &str,
    node: &str,
    sampled_at: i64,
    attempts: &[&Attempt],
) -> Result<Option<i64>> {
    if attempts.is_empty()
        || attempts.iter().any(|attempt| {
            is_active_attempt(attempt)
                || attempt.created_at >= sampled_at
                || attempt.released_at.is_some_and(|at| at >= sampled_at)
        })
    {
        return Ok(None);
    }

    crate::conversation_lifecycle::pressure_victim(db, run, node, sampled_at)
}

pub fn defaults() -> Resources {
    Resources {
        cpu: 2,
        memory_mi_b: 4096,
        disk_mi_b: 32768,
    }
}

fn native_default_disk_mib(limit: u64) -> u64 {
    defaults()
        .disk_mi_b
        .min(limit.saturating_sub(IMAGE_HEADROOM_MIB) / 4 * 4)
}

pub(super) const STANDARD_NATIVE_MIB: u64 = 8192;

/// Leave room for extraction and writes before the first growth heartbeat.
/// Large trees can exhaust project inodes before reaching the byte limit.
fn elastic_start_mib(
    seed: super::workspace::WorkSeed,
    quota: super::disk_capacity::WorkQuotaGeometry,
) -> u64 {
    let allocation = super::files::entry_allocation(quota.allocation_unit);
    let bytes = seed
        .payload_bytes
        .saturating_add(seed.inodes.saturating_mul(allocation))
        .saturating_add(super::disk_capacity::MIB);
    [4096, STANDARD_NATIVE_MIB, 16384]
        .into_iter()
        .find(|mib| {
            let granted = mib * super::disk_capacity::MIB;
            bytes <= granted / 2 && seed.inodes <= quota.inode_limit(granted) / 2
        })
        .unwrap_or(defaults().disk_mi_b)
}

fn disk_total(volume: &Value, requested: u64) -> u64 {
    if volume.is_null() || volume["storageMode"] == StorageMode::VmImage.as_str() {
        return volume["diskMiB"]
            .as_u64()
            .unwrap_or(IMAGE_HEADROOM_MIB)
            .max(IMAGE_HEADROOM_MIB);
    }
    volume["diskMiB"].as_u64().unwrap_or(0).max(requested)
}

/// The node and capacity chosen for an attempt.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Placement<'a> {
    node_id: &'a Value,
    resources: &'a Value,
    runtime_id: &'a Value,
    native_mode: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    lease_expires_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    fixed_destination: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    automatic_backend: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    full_native_seed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    archive_only: Option<bool>,
}

/// A run's placement constraints, resolved against its agent and checkpoint.
struct Request<'a> {
    run: &'a Value,
    access: &'a Value,
    checkpoint: &'a Value,
    preparation: PreparationProof,
}

#[derive(Clone, Copy)]
enum PreparationProof {
    ProtocolBound,
    PrepareLocally,
    InspectSource,
    Measured(super::workspace::InitialPreparationBound),
    Unavailable,
}

impl PreparationProof {
    /// What a preparation on this host proves for `run`.
    fn for_run(self, run: &Value) -> Self {
        match self {
            Self::PrepareLocally
                if crate::native::policy::supports(&run["snapshot"]["agent"], "native") =>
            {
                Self::InspectSource
            }
            Self::PrepareLocally => Self::ProtocolBound,
            proof => proof,
        }
    }
}

impl<'a> Request<'a> {
    fn new(run: &'a Value, access: &'a Value, checkpoint: &'a Value) -> Self {
        Self {
            run,
            access,
            checkpoint,
            preparation: PreparationProof::ProtocolBound,
        }
    }

    fn run_id(&self) -> &'a str {
        text(self.run, "chatId")
    }

    fn needs_remeasured_preparation(&self) -> bool {
        self.run[PRESSURE_PREPARATION].is_object()
            && self.run[PRESSURE_PREPARATION]["revision"]
                == self.run["environmentAdmissionRevision"]
    }

    fn fixed_destination(&self, node: &str) -> bool {
        self.run["targetNodeId"].is_string()
            || self.checkpoint["nodeId"] == node
                && self.checkpoint["fixedDestinationAdmission"] == true
    }

    fn refused_at(&self, node: &Value) -> Option<i64> {
        (self.checkpoint["nativePreparationRefusedNode"] == node["id"])
            .then(|| self.checkpoint["nativePreparationRefusedAt"].as_i64())
            .flatten()
    }

    /// These constraints hold even while the node is temporarily unavailable.
    fn allowed_destination(&self, node: &Value, configured: bool) -> bool {
        let id = text(node, "id");
        let run = self.run;
        let has_tags = run["requiredTags"]
            .as_array()
            .into_iter()
            .flatten()
            .all(|tag| super::node_tags(node).any(|present| present == tag));
        let only = |field: &str| run[field].as_str().is_none_or(|only| only == id);
        // An existing environment stays where it is.
        let existing = self.checkpoint["nodeId"].as_str().is_none_or(|p| p == id);
        let local_unconfigured = node["local"] == true && !configured;
        // Development's shared process is not an available VM controller.
        let automatic_needs_controller = policy(&run["snapshot"]["agent"])["backend"] == "auto"
            && (crate::service::isolated(&run["snapshot"]["agent"])
                || self.access["nodes"].is_null()
                || self.access["nodes"]
                    .as_array()
                    .is_some_and(|nodes| nodes.iter().any(|node| node != LOCAL_NODE_ID)));
        let native = crate::native::policy::node_native(node);
        let backend = if native { "native" } else { "firecracker" };
        if !crate::native::policy::supports(&self.run["snapshot"]["agent"], backend)
            || !matches!(self.access["backend"].as_str(), Some("auto") | None)
                && self.access["backend"] != backend
        {
            return false;
        }
        !(local_unconfigured && (run["isolated"] == true || automatic_needs_controller))
            && has_tags
            && only("targetNodeId")
            && allowed(&self.access["nodes"], id)
            && only("pinnedNodeId")
            && existing
            && node["revoked"] != true
    }

    /// Checks that do not depend on the node's current reservations.
    fn eligible(&self, node: &Value, configured: bool) -> bool {
        self.available(node, configured) && !self.waits_for_fresh_sample(node)
    }

    fn waits_for_fresh_sample(&self, node: &Value) -> bool {
        self.refused_at(node).is_some_and(|at| {
            if crate::native::policy::node_native(node) {
                super::disk_capacity::observation(node)
                    .is_none_or(|sample| sample.captured_at <= at)
            } else {
                node["lastSeen"]
                    .as_i64()
                    .is_none_or(|observed| observed <= at)
            }
        })
    }

    fn available(&self, node: &Value, configured: bool) -> bool {
        if !self.allowed_destination(node, configured) {
            return false;
        }
        let local_unconfigured = node["local"] == true && !configured;
        let native = crate::native::policy::node_native(node);
        let same_version = local_unconfigured || node["runtimeId"] == super::component_runtime();
        let ready = same_version
            && ((native
                && node["executionReady"] == true
                && super::seen_within(node, FRESH_HEARTBEAT_MS))
                || local_unconfigured
                || (node["capabilities"]["kvm"] == true
                    && node["executionReady"] == true
                    && super::seen_within(node, FRESH_HEARTBEAT_MS)));
        !node["maintenance"].is_string()
            && !node["exclusiveReservation"].is_object()
            && node["accepting"] == true
            && ready
    }

    fn sized_resources(
        &self,
        node: &Value,
        pressure: Option<&super::disk_capacity::PressureSample>,
    ) -> Option<Resources> {
        let mut resources = self.resources_for(node)?;
        if !crate::native::policy::node_native(node) || self.prior_disk_mib().is_some() {
            return Some(resources);
        }
        let Some(staging) = pressure.and_then(|sample| sample.staging) else {
            return Some(resources);
        };
        let start = match self.preparation {
            PreparationProof::Measured(bound) => {
                elastic_start_mib(bound.workload(false), staging.work_quota)
            }
            PreparationProof::InspectSource => 4096,
            // A reservation without a later measured pass still needs the old upper bound.
            _ => return Some(resources),
        };
        resources.disk_mi_b = resources.disk_mi_b.min(start);
        Some(resources)
    }

    fn prior_disk_mib(&self) -> Option<u64> {
        // Neither a retired environment nor a fenced first attempt has a
        // live grant to preserve, even if the previous placement is recorded.
        if self.run["environmentExpired"] == true
            || self.checkpoint["nativePreparationRefusedNode"].is_string()
        {
            return None;
        }
        self.run["resources"]["diskMiB"]
            .as_u64()
            .or(self.checkpoint["resources"]["diskMiB"].as_u64())
    }

    /// Native negotiated allowances reserve capacity; VM ceilings retain their policy.
    fn resources_for(&self, node: &Value) -> Option<Resources> {
        let limits: Resources = serde_json::from_value(node["limits"].clone()).ok()?;
        let disk = self.prior_disk_mib().unwrap_or_else(|| {
            if crate::native::policy::node_native(node) {
                native_default_disk_mib(limits.disk_mi_b)
            } else {
                defaults().disk_mi_b.min(limits.disk_mi_b)
            }
        });
        let resources = Resources {
            cpu: limits.cpu.min(32),
            memory_mi_b: limits.memory_mi_b,
            disk_mi_b: disk,
        };
        // An allocation the native controller would reject cannot justify
        // reserving the preferred node or retiring an existing environment.
        if crate::native::policy::node_native(node)
            && (resources.disk_mi_b > limits.disk_mi_b
                || crate::native::validate_launch_resources(&resources).is_err())
        {
            return None;
        }
        Some(resources)
    }
}

/// Only anonymous spares can be reclaimed. Mandatory runtime files affect
/// the ceiling for a new image and remain included in reported usage.
#[derive(Default, serde::Deserialize, Serialize)]
struct VmDisk {
    ready_mib: u64,
    runtime_mib: u64,
}

pub(super) fn report_vm_disk(db: &Db<'_>, node: &str, pool: &Value) -> Result<()> {
    let key = format!("vm-pool-disk:{node}");
    let disk = VmDisk {
        ready_mib: if pool["ready"].as_u64().unwrap_or_default() > 0 {
            pool["ready_disk_mi_b"].as_u64().unwrap_or_default()
        } else {
            0
        },
        runtime_mib: pool["runtime_disk_mi_b"].as_u64().unwrap_or_default(),
    };
    if disk.ready_mib == 0 && disk.runtime_mib == 0 {
        return db.delete(&key);
    }
    db.set_as(&key, &disk, Some(now() + FRESH_HEARTBEAT_MS))
}

/// The slots a node offers: its owner's limit within what its controller can run.
fn slot_capacity(node: &Value) -> u64 {
    super::slots(node).min(node["runtimeSlots"].as_u64().unwrap_or(u64::MAX))
}

/// Each node that takes work and has a free slot, with its capacity.
pub(crate) fn nodes_with_room(
    db: &Db<'_>,
    attempts: &[Attempt],
    configured: bool,
) -> Result<Vec<(Value, u64)>> {
    let mut nodes = db.nodes_boundary()?;
    if !configured && nodes.iter().all(|node| node["id"] != LOCAL_NODE_ID) {
        nodes.push(development_node(configured));
    }
    let fleet = Fleet {
        attempts,
        volumes: &[],
    };
    nodes.retain(|node| node["accepting"] == true && fleet.free_slots(node) > 0);
    Ok(nodes
        .into_iter()
        .map(|node| {
            let capacity = slot_capacity(&node);
            (node, capacity)
        })
        .collect())
}

/// Those of `nodes` where the queued `run` may start, whatever they have free.
pub(crate) fn nodes_for(
    db: &Db<'_>,
    run: &str,
    nodes: &[Value],
    attempts: &[Attempt],
    configured: bool,
) -> Result<Vec<String>> {
    let Some(run) = db.run(run)? else {
        return Ok(Vec::new());
    };
    let Some(agent) = db.agent_snapshot(super::run_agent(&run))? else {
        return Ok(Vec::new());
    };
    let access = policy(&agent);
    let checkpoint = placement_checkpoint(db, &run, attempts)?;
    let request = Request::new(&run, &access, &checkpoint);
    Ok(nodes
        .iter()
        .filter(|node| {
            request.eligible(node, configured)
                && (!crate::native::policy::node_native(node)
                    || crate::native::policy::allows(db, &run, node).unwrap_or(false))
        })
        .map(|node| text(node, "id").to_owned())
        .collect())
}

/// The node that the queued `run` would take now, if any.
pub(crate) fn destination(db: &Db<'_>, run: &str, configured: bool) -> Result<Option<String>> {
    let Some(run) = db.run(run)? else {
        return Ok(None);
    };
    // Its launch reports why it has no destination.
    let Ok(snapshot) = Snapshot::load(db, &run, configured) else {
        return Ok(None);
    };
    let mut request = Request::new(&run, &snapshot.access, &snapshot.checkpoint);
    request.preparation = PreparationProof::PrepareLocally.for_run(&run);
    Ok(snapshot
        .select(db, &request, configured)
        .ok()
        .map(|chosen| text(&chosen.node, "id").to_owned()))
}

/// The queued `runs` that could start now, each with the node it would take.
pub(crate) async fn destinations(s: &Service, runs: Vec<String>) -> Result<Vec<(String, String)>> {
    let configured = !s.config.runner_url.is_empty();
    s.store
        .read(move |db| {
            let mut found = Vec::new();
            for run in runs {
                if let Some(node) = destination(db, &run, configured)? {
                    found.push((run, node));
                }
            }
            Ok(found)
        })
        .await
}

/// The environment that `run` continues, without what no longer binds it.
fn placement_checkpoint(db: &Db<'_>, run: &Value, attempts: &[Attempt]) -> Result<Value> {
    let mut checkpoint = if run["environmentExpired"] == true {
        json!({})
    } else {
        super::db_checkpoint(db, text(run, "chatId"))?
    };
    allow_retry_placement(&mut checkpoint, run, attempts);
    Ok(checkpoint)
}

/// Current reservations across all nodes.
struct Fleet<'a> {
    attempts: &'a [Attempt],
    volumes: &'a [Value],
}

impl Fleet<'_> {
    fn active_on<'b>(&'b self, node: &'b str) -> impl Iterator<Item = &'b Attempt> {
        self.attempts
            .iter()
            .filter(move |a| a.node_id == node && is_active_attempt(a))
    }

    /// Each live execution owns one slot, atomically.
    fn free_slots(&self, node: &Value) -> u64 {
        let used = self.active_on(text(node, "id")).count() as u64;
        slot_capacity(node).saturating_sub(used)
    }

    fn vm_deficit(
        &self,
        request: &Request,
        node: &Value,
        resources: &Resources,
        storage_policy: &Policy,
        ready_mib: u64,
    ) -> super::disk_capacity::DiskDeficit {
        use super::disk_capacity::{DiskDeficit, MIB};
        let id = text(node, "id");
        // A sparse VM image needs a promise for every still-writable byte.
        // The heartbeat already accounts for allocated blocks. Credit only
        // this node's materialized image, never a new placement's placeholder.
        let growth = |run: &str, size: u64| {
            let allocated = self
                .volumes
                .iter()
                .find(|volume| {
                    volume["nodeId"] == id
                        && volume["runId"] == run
                        && volume["materialized"] == true
                        && volume["storageMode"] == StorageMode::VmImage.as_str()
                })
                .and_then(|volume| {
                    volume["measuredDiskMiB"].as_u64().or_else(|| {
                        // Older records lack an explicit measurement. A published
                        // volume can still carry the provisional admission floor.
                        volume["diskMiB"]
                            .as_u64()
                            .filter(|mib| *mib != IMAGE_HEADROOM_MIB)
                            // Legacy usage rounded up to MiB.
                            .map(|mib| mib.saturating_sub(1))
                    })
                })
                .unwrap_or_default();
            size.saturating_sub(allocated)
                .saturating_add(VM_METADATA_MIB)
        };
        let minimum = self.active_on(id).fold(
            growth(request.run_id(), resources.disk_mi_b),
            |sum, attempt| sum.saturating_add(growth(&attempt.run_id, attempt.resources.disk_mi_b)),
        );
        if let Some(free) = node["capabilities"]["diskMiB"].as_u64() {
            let total = node["capabilities"]["diskTotalMiB"]
                .as_u64()
                .unwrap_or(free);
            let reserve = storage_policy
                .reserve(total.saturating_mul(MIB))
                .div_ceil(MIB);
            let limit = node["limits"]["diskMiB"].as_u64().unwrap_or(free);
            let used = node["usage"]["diskMiB"].as_u64().unwrap_or(0);
            // Ready images contribute to both usage and physical occupancy.
            // Credit them once across the fleet of active and pending images.
            let reclaimable = ready_mib.min(used);
            return DiskDeficit {
                budget: used
                    .saturating_sub(reclaimable)
                    .saturating_add(minimum)
                    .saturating_sub(limit)
                    .saturating_mul(MIB),
                physical: minimum
                    .saturating_add(reserve)
                    .saturating_sub(free)
                    .saturating_sub(reclaimable)
                    .saturating_mul(MIB),
            };
        }
        let run_id = &request.run["chatId"];
        let used = self
            .volumes
            .iter()
            .filter(|v| v["nodeId"] == id && v["runId"] != *run_id)
            .map(|v| v["diskMiB"].as_u64().unwrap_or(0))
            .sum::<u64>();
        let volume = self
            .volumes
            .iter()
            .find(|v| v["nodeId"] == id && v["runId"] == *run_id)
            .unwrap_or(&Value::Null);
        let needed = disk_total(volume, resources.disk_mi_b);
        let limit = node["limits"]["diskMiB"].as_u64().unwrap_or(0);
        DiskDeficit {
            budget: used.checked_add(needed).map_or(u64::MAX, |total| {
                total.saturating_sub(limit).saturating_mul(MIB)
            }),
            physical: 0,
        }
    }
}

fn disk_wait(name: &str, bytes: u64, reason: &str) -> String {
    if matches!(bytes, 0 | u64::MAX) {
        return format!("{name} is measuring disk capacity ({reason})");
    }
    let deficit = super::disk_capacity::disk_gb(bytes);
    format!("{name} needs {deficit} more disk space ({reason})")
}

fn disk_reason(deficit: &super::disk_capacity::DiskDeficit, active: bool) -> &'static str {
    match (deficit.budget >= deficit.physical, active) {
        (true, true) => "pool quota including active allocations",
        (true, false) => "pool quota",
        (false, true) => "active allocations and free-space reserve",
        (false, false) => "free-space reserve",
    }
}

/// Reasons for bypassing individual nodes while selecting a ready fallback.
type CandidateReports = Vec<(String, String)>;

/// The conversation's own choice, then a slot outside the reserve for people, which
/// existing environments of this node may need, then the agent's priorities.
type Preference = (bool, bool, Reverse<usize>);

struct Candidate {
    rejected: CandidateReports,
    preferred: bool,
    /// Starting here leaves the slots kept for people untouched.
    spare: bool,
    priority: usize,
    headroom: f64,
    node: Value,
    resources: Resources,
    staging_required: bool,
    staging_charge: Option<super::disk_capacity::StagingCharge>,
    full_native_seed: bool,
    archive_only: bool,
}

impl Candidate {
    fn preference(&self) -> Preference {
        (self.preferred, self.spare, Reverse(self.priority))
    }

    /// Automatic placement spreads work by free-slot fraction after preferences.
    fn beats(&self, other: &Self) -> bool {
        self.preference() > other.preference()
            || self.preference() == other.preference() && self.headroom > other.headroom
    }
}

/// Select within current grants and preserve the location of an existing environment.
pub async fn reserve(s: &Service, run: &Value, attempt: &str) -> Result<Value> {
    reserve_with_preparation(s, run, attempt, PreparationSource::ProtocolBound)
        .await?
        .ok_or_else(|| Error::internal("Expected an eligible execution controller."))
}

/// Use the usual reservation path unless a preferred native destination
/// needs the authorized manager workspace before it can be chosen safely.
pub(crate) async fn reserve_before_preparation(
    s: &Service,
    run: &Value,
    attempt: &str,
) -> Result<Option<Value>> {
    reserve_with_preparation(s, run, attempt, PreparationSource::Deferred).await
}

enum PreparationSource<'a> {
    ProtocolBound,
    Deferred,
    Ready {
        directory: &'a std::path::Path,
        workspace: &'a Value,
        authorization: &'a crate::plugins::run_credentials::Authorization,
    },
}

pub(crate) async fn reserve_prepared(
    s: &Service,
    run: &Value,
    attempt: &str,
    source: &std::path::Path,
    workspace: &Value,
    authorization: &crate::plugins::run_credentials::Authorization,
) -> Result<Value> {
    reserve_with_preparation(
        s,
        run,
        attempt,
        PreparationSource::Ready {
            directory: source,
            workspace,
            authorization,
        },
    )
    .await?
    .ok_or_else(|| Error::internal("Expected an eligible execution controller."))
}

async fn inspect_preparation(
    source: &std::path::Path,
    workspace: &Value,
    run: &Value,
) -> Result<super::workspace::InitialPreparationBound> {
    let source = source.to_owned();
    let project = std::path::PathBuf::from(text(workspace, "projectRoot"));
    let archives = crate::project_archives::archiveable_workspaces(run, &workspace["workspaces"]);
    tokio::task::spawn_blocking(move || {
        super::workspace::prepared_seed_bound(&source, &project, archives)
    })
    .await
    .map_err(Error::internal)?
}

async fn reserve_with_preparation(
    s: &Service,
    run: &Value,
    attempt: &str,
    source: PreparationSource<'_>,
) -> Result<Option<Value>> {
    // Placement falls back to the last recorded local runner state.
    let _ = super::refresh_local(s).await;
    let (prepared_paths, prepared_auth, mut proof) = match source {
        PreparationSource::ProtocolBound => (None, None, PreparationProof::ProtocolBound),
        PreparationSource::Deferred => (None, None, PreparationProof::PrepareLocally),
        PreparationSource::Ready {
            directory,
            workspace,
            authorization,
        } => {
            authorization.recheck().await?;
            (
                Some((directory, workspace)),
                Some(authorization),
                PreparationProof::InspectSource,
            )
        }
    };
    let authorize = prepared_auth
        .cloned()
        .map_or_else(super::moves::Authorization::default, |local| {
            super::moves::Authorization::new(move |db| local.authorize_in(db), None)
        });
    let run = run.clone();
    let attempt = attempt.to_owned();
    let configured = !s.config.runner_url.is_empty();
    let mut excluded = HashSet::new();
    let mut invalid_seed = None;
    let mut closed_idle = false;
    loop {
        // Once is enough: an environment that becomes idle meanwhile cannot
        // keep this start waiting.
        let idle = if closed_idle {
            HashSet::new()
        } else {
            s.worker.idle_runs().await
        };
        let request = run.clone();
        let attempt_id = attempt.clone();
        let mut skipped = excluded.clone();
        skipped.extend(s.worker.active.lock().await.keys().cloned());
        let authorization = authorize.clone();
        let outcome = s
            .store
            .transaction(move |db| {
                authorization.check(db)?;
                let (selection, pressure) = check_in(db, &request, configured, &skipped, proof)?;
                if let Some(pressure) = pressure {
                    return Ok(Reservation::Pressure(pressure, selection));
                }
                if let Some(node) = idle_ahead(db, &request, configured, proof, &idle)? {
                    return Ok(Reservation::Idle(node));
                }
                match reserve_in(db, &request, &attempt_id, configured, proof) {
                    Ok(placement) => Ok(Reservation::Ready(Ok(placement))),
                    Err(error) if is_no_capacity(&error) => Ok(Reservation::Ready(Err(error))),
                    Err(error) => Err(error),
                }
            })
            .await?;
        let (pressure, selection) = match outcome {
            Reservation::Ready(result) => {
                return result
                    .map(|mut placement| {
                        if placement["archiveOnly"] == true
                            || matches!(proof, PreparationProof::Measured(bound) if bound.requires_archives)
                        {
                            placement["requiresProjectArchives"] = true.into();
                        }
                        Some(placement)
                    })
                    .map_err(|error| invalid_seed.unwrap_or(error));
            }
            Reservation::Idle(node) => {
                s.worker.close_idle_on(&node).await;
                closed_idle = true;
                continue;
            }
            Reservation::Pressure(Pressure::InspectPreparation, _) => {
                let Some((directory, workspace)) = prepared_paths else {
                    return Ok(None);
                };
                match inspect_preparation(directory, workspace, &run).await {
                    Ok(bound) => proof = PreparationProof::Measured(bound),
                    Err(error) => {
                        invalid_seed = Some(error);
                        proof = PreparationProof::Unavailable;
                    }
                }
                continue;
            }
            Reservation::Pressure(pressure, selection) => (pressure, selection),
        };
        let Pressure::Reclaim { node, victim, .. } = &pressure else {
            return Err(pressure.wait(selection));
        };
        // An idle environment gives way before anyone loses files. The claim
        // below runs only if its allowance did not cover the shortfall.
        s.worker.close_idle_on(node).await;
        let victim_lock = s.worker.run_preparation_lock(victim).await;
        let Ok(_preparation) = victim_lock.try_lock_owned() else {
            excluded.insert(victim.clone());
            continue;
        };
        // The worker still owns this prepared manager seed. Re-read its
        // bounds just before the transaction that can expire another run.
        if let (PreparationProof::Measured(_), Some((directory, workspace))) =
            (proof, prepared_paths)
        {
            match inspect_preparation(directory, workspace, &run).await {
                Ok(bound) => proof = PreparationProof::Measured(bound),
                Err(error) => {
                    invalid_seed = Some(error);
                    proof = PreparationProof::Unavailable;
                }
            }
        }
        if let Some(authorization) = prepared_auth {
            authorization.recheck().await?;
        }
        let active = s.worker.active.lock().await;
        // The full prefix must stay reclaimable through the claim. A worker
        // can still own cleanup after releasing its controller attempt.
        excluded.extend(active.keys().cloned());
        if excluded.contains(victim) {
            continue;
        }
        let request = run.clone();
        let skipped = excluded.clone();
        let selected = (node.clone(), victim.clone());
        let expected = pressure.clone();
        let authorization = authorize.clone();
        let claimed = s
            .store
            .transaction(move |db| {
                authorization.check(db)?;
                let (selection, pressure) = check_in(db, &request, configured, &skipped, proof)?;
                if pressure.as_ref() != Some(&expected) {
                    return Ok(None);
                }
                let current =
                    crate::error::required(db.run(text(&request, "chatId"))?, "Run not found")?;
                let granted = &current["snapshot"]["agent"];
                let agent = crate::error::required(
                    db.agent_snapshot(text(granted, "id"))?,
                    "Agent not found",
                )?;
                if !crate::service::covers(&agent, granted) {
                    return Err(Error::forbidden(
                        "Agent access was reduced after this run was queued.",
                    ));
                }
                crate::delegation::authorize_run(db, &current)?;
                crate::environment_expiration::reclaim_under_pressure(
                    db,
                    &selected.0,
                    &selected.1,
                    Some(&current),
                )?;
                if matches!(proof, PreparationProof::Measured(_)) {
                    db.update_run_boundary(
                        text(&current, "chatId"),
                        &json!({ (PRESSURE_PREPARATION): {
                            "revision": current["environmentAdmissionRevision"],
                        } }),
                    )?;
                }
                Ok(Some(expected.wait(selection)))
            })
            .await?;
        drop(active);
        if let Some(wait) = claimed {
            s.worker.notify_retirement();
            return Err(wait);
        }
    }
}

/// Without a configured controller, development execution uses the process itself.
fn development_node(configured: bool) -> Value {
    json!({
        "id": LOCAL_NODE_ID,
        "local": true,
        "accepting": true,
        "limits": {
            "cpu": 4096,
            "memoryMiB": 1_073_741_824u64,
            "diskMiB": 1_099_511_627_776u64,
        },
        "slots": 4096,
        "capabilities": { "kvm": configured },
        "runtimeId": "local",
    })
}

/// What a placement decision reads, from one consistent database view.
struct Snapshot {
    access: Value,
    priorities: Vec<Value>,
    checkpoint: Value,
    nodes: Vec<Value>,
    attempts: Vec<Attempt>,
    volumes: Vec<Value>,
    /// Nodes that must first delete the disk of this run's expired environment.
    retiring: Vec<String>,
    claims: Claims,
}

fn retryable_native_preparation<'a>(
    checkpoint: &Value,
    run: &Value,
    attempts: &'a [Attempt],
) -> Option<&'a Attempt> {
    if !checkpoint["nativePreparationRefusedAt"].is_number()
        || checkpoint["startRejected"] != true
        || checkpoint["launched"] == true
        || checkpoint["workspaceInitialized"] == true
        || checkpoint["fixedDestinationAdmission"] == true
        || !run["sessionId"].is_null()
    {
        return None;
    }
    let node = checkpoint["nodeId"].as_str()?;
    let runner = checkpoint["runnerId"].as_str()?;
    // A refused replacement cannot orphan an earlier potentially materialized
    // attempt from the same environment, even without a provider session.
    let environment_since = run["environmentExpiredAt"].as_i64().unwrap_or(0);
    if attempts.iter().any(|attempt| {
        attempt.run_id == run["chatId"]
            && attempt.id != runner
            && (is_active_attempt(attempt)
                || attempt.disk_materialized && attempt.created_at >= environment_since)
    }) {
        return None;
    }
    attempts.iter().find(|attempt| {
        attempt.id == runner
            && attempt.run_id == run["chatId"]
            && attempt.node_id == node
            && (!attempt.released || !attempt.disk_materialized)
    })
}

fn allow_retry_placement(checkpoint: &mut Value, run: &Value, attempts: &[Attempt]) {
    // Keep the real checkpoint binding available to fencing. A different node
    // can be selected only after the rejected attempt was durably released.
    if let Some(attempt) = retryable_native_preparation(checkpoint, run, attempts)
        && attempt.released
    {
        checkpoint["nativePreparationRefusedNode"] = attempt.node_id.clone().into();
        checkpoint["nodeId"] = Value::Null;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum RejectedNativePreparation {
    NeedsFence,
    Released,
}

/// The former node need not become ready before fencing a rejected startup.
pub(crate) async fn rejected_native_preparation_state(
    s: &Service,
    run: &str,
    expected: Option<&crate::worker::checkpoint::RunCheckpoint>,
) -> Result<Option<RejectedNativePreparation>> {
    use crate::worker::checkpoint::RunCheckpoint;

    let Some(expected) = expected.filter(|saved| saved.native_preparation_refused_at.is_some())
    else {
        return Ok(None);
    };
    let expected = expected.clone();
    let run = run.to_owned();
    s.store
        .read(move |db| {
            let current = RunCheckpoint::load_in(db, &run)?;
            if !crate::recovery::same_execution(current.as_ref(), Some(&expected)) {
                return Err(Error::conflict(
                    "Execution attempt changed during recovery.",
                ));
            }
            let Some(run) = db.run(&run)? else {
                return Ok(None);
            };
            let id = text(&run, "chatId");
            let checkpoint = super::db_checkpoint(db, id)?;
            let attempts = db.run_attempts(id)?;
            Ok(
                retryable_native_preparation(&checkpoint, &run, &attempts).map(|attempt| {
                    if attempt.released && expected.process().is_none() {
                        RejectedNativePreparation::Released
                    } else {
                        RejectedNativePreparation::NeedsFence
                    }
                }),
            )
        })
        .await
}

impl Snapshot {
    fn load(db: &Db<'_>, run: &Value, configured: bool) -> Result<Self> {
        // Both backend decisions must see fresh ancestor edges in the same
        // transaction that reserves or claims capacity for this environment.
        crate::backend_migration::require_lineage(db, run)?;
        let agent = db
            .agent_snapshot(super::run_agent(run))?
            .ok_or_else(|| Error::forbidden("Agent removed."))?;
        let mut nodes = db.nodes_boundary()?;
        // Existing development execution stays available without a controller.
        if !configured && nodes.iter().all(|n| n["id"] != LOCAL_NODE_ID) {
            nodes.push(development_node(configured));
        }
        nodes.retain(|node| {
            !crate::native::policy::node_native(node)
                || crate::native::policy::allows(db, run, node).unwrap_or(false)
        });
        // Ties keep the preferred node, then the current runner.
        nodes.sort_by_key(|node| {
            (
                node["id"] != run["preferredNodeId"],
                node["id"] != LOCAL_NODE_ID,
            )
        });
        let attempts = db.attempts()?;
        let checkpoint = placement_checkpoint(db, run, &attempts)?;
        let claims = Claims::load(db, text(run, "chatId"), &attempts)?;
        Ok(Self {
            claims,
            access: policy(&agent),
            priorities: agent["nodePriorities"]
                .as_array()
                .cloned()
                .unwrap_or_default(),
            checkpoint,
            nodes,
            attempts,
            volumes: db.list("node-volumes")?,
            retiring: crate::environment_expiration::retiring_nodes(db, text(run, "chatId"))?,
        })
    }

    fn fleet(&self) -> Fleet<'_> {
        Fleet {
            attempts: &self.attempts,
            volumes: &self.volumes,
        }
    }

    fn candidate(
        &self,
        request: &Request,
        node: &Value,
        resources: Resources,
        headroom: f64,
    ) -> Candidate {
        Candidate {
            rejected: Vec::new(),
            preferred: node["id"] == request.run["preferredNodeId"],
            spare: self.spare(node),
            priority: self.priority(node),
            headroom,
            node: node.clone(),
            resources,
            staging_required: false,
            staging_charge: None,
            full_native_seed: false,
            archive_only: false,
        }
    }

    /// Free slots of `node` that this run may take, without those kept for people.
    fn available_slots(&self, node: &Value) -> u64 {
        self.claims.available(
            text(node, "id"),
            slot_capacity(node),
            self.fleet().free_slots(node),
        )
    }

    /// Whether `node` has room outside its reserve. A turn that may use the reserve still
    /// prefers such a node.
    fn spare(&self, node: &Value) -> bool {
        self.fleet().free_slots(node) > crate::admission_priority::reserve(slot_capacity(node))
    }

    fn priority(&self, node: &Value) -> usize {
        self.priorities
            .iter()
            .position(|id| id == &node["id"])
            .unwrap_or(usize::MAX)
    }

    fn preferred_destination(&self, request: &Request, configured: bool) -> Option<&Value> {
        self.nodes
            .iter()
            .filter(|node| request.allowed_destination(node, configured))
            .filter_map(|node| {
                let preferred = node["id"] == request.run["preferredNodeId"];
                let priority = self.priority(node);
                (preferred || priority != usize::MAX)
                    .then_some(((preferred, Reverse(priority)), node))
            })
            .max_by_key(|(rank, _)| *rank)
            .map(|(_, node)| node)
    }

    /// The best node for `request`, or why none can take it now.
    fn select(&self, db: &Db<'_>, request: &Request, configured: bool) -> Result<Candidate> {
        use super::disk_capacity::{AdmissionCapacity, admission_capacity, observation};
        use crate::environment_expiration::{
            BackgroundDeletion, ReclaimState, background_disk_deletion, pressure_reclaim_state,
        };

        let fleet = self.fleet();
        let mut best: Option<Candidate> = None;
        let mut refused = None;
        let mut provisional: Option<Candidate> = None;
        let mut full = Vec::new();
        let mut candidate_ids = Vec::new();
        for node in &self.nodes {
            if !request.available(node, configured) {
                continue;
            }
            let name = node["name"].as_str().unwrap_or_else(|| text(node, "id"));
            candidate_ids.push(text(node, "id"));
            if request.waits_for_fresh_sample(node) {
                full.push(format!(
                    "{name} is awaiting a fresh capacity measurement after refusing preparation"
                ));
                continue;
            }
            if self.retiring.iter().any(|id| node["id"] == id.as_str()) {
                full.push(format!(
                    "{name} is retiring the previous disk in the background"
                ));
                continue;
            }
            let slots = self.available_slots(node);
            let free = fleet.free_slots(node);
            if slots == 0 {
                full.push(if free == 0 {
                    format!("{name} has 0 free slots")
                } else {
                    let plural = if free == 1 { "" } else { "s" };
                    format!("{name} keeps {free} free slot{plural} for messages from people")
                });
                continue;
            }
            let native = crate::native::policy::node_native(node);
            let staging_pressure =
                native && node["pressure"] == super::disk_capacity::STAGING_PRESSURE;
            let disk_pressure = node["pressure"] == "disk";
            if let Some(pressure) = node["pressure"]
                .as_str()
                .filter(|_| !staging_pressure && !disk_pressure)
            {
                full.push(format!("{name} has {free} free slots; check {pressure}"));
                continue;
            }

            let background = if native {
                background_disk_deletion(db, text(node, "id"))?
            } else {
                None
            };
            if background == Some(BackgroundDeletion::InFlight) {
                // The controller refuses new starts during physical retirement.
                full.push(format!("{name} is retiring a disk in the background"));
                continue;
            }
            let Some(AdmissionCapacity {
                node: admission_node,
                pressure,
            }) = admission_capacity(db, node)?
            else {
                full.push(format!("{name} is measuring disk capacity"));
                continue;
            };
            let sample = observation(&admission_node);
            let current = pressure.as_ref().zip(sample.as_ref());
            if staging_pressure {
                let Some((details, capacity)) =
                    current.and_then(|(p, _)| p.staging.map(|c| (p, c)))
                else {
                    full.push(format!("{name} is measuring its staging reserve"));
                    continue;
                };
                let (pending, inodes, _) = details.pending_staging();
                if capacity.free_inodes <= inodes {
                    full.push(format!("{name} lacks free inodes for staging"));
                    continue;
                }
                if !matches!(request.preparation, PreparationProof::Measured(_)) {
                    // Without a measured seed, report the controller's own threshold.
                    let required = crate::native::disk::METADATA_RESERVE + 1;
                    full.push(disk_wait(
                        name,
                        capacity.shortfall(required, pending),
                        "staging reserve",
                    ));
                    continue;
                }
            }
            let Some(mut resources) = request.sized_resources(node, pressure.as_ref()) else {
                let requested = request.run["resources"]["diskMiB"]
                    .as_u64()
                    .or(request.checkpoint["resources"]["diskMiB"].as_u64())
                    .unwrap_or_default();
                let missing = requested
                    .saturating_sub(node["limits"]["diskMiB"].as_u64().unwrap_or_default());
                full.push(if missing > 0 {
                    disk_wait(
                        name,
                        missing.saturating_mul(super::disk_capacity::MIB),
                        "pool quota",
                    )
                } else {
                    format!("{name} cannot provide the requested resources")
                });
                continue;
            };
            let release = sample
                .as_ref()
                .map(|sample| {
                    pressure_reclaim_state(
                        db,
                        text(node, "id"),
                        pressure.as_ref().map(|pressure| &pressure.stamp),
                        sample.captured_at,
                    )
                })
                .transpose()?;
            let reuse = match release {
                Some(ReclaimState::Waiting(before) | ReclaimState::Failed(before)) => {
                    request.run_id() != before.victim
                }
                _ => true,
            };
            let storage_policy = crate::storage::policy::for_node(&node["storage"])?;
            let allowance = resources
                .disk_mi_b
                .saturating_mul(super::disk_capacity::MIB);
            let model = current.map_or(
                DiskModel::Exclusive(super::disk_capacity::PreparationCharges::default()),
                |(pressure, sample)| {
                    pressure.admission_model(
                        &admission_node,
                        &self.attempts,
                        sample,
                        request.run_id(),
                        allowance,
                    )
                },
            );
            let deficit = if native {
                let Some(sample) = sample.as_ref() else {
                    full.push(format!("{name} is measuring disk capacity"));
                    continue;
                };
                super::disk_capacity::admission_deficit(
                    &admission_node,
                    &self.attempts,
                    sample,
                    request.run_id(),
                    allowance,
                    reuse,
                    model,
                )
            } else {
                let disk = db
                    .kv_as::<VmDisk>(&format!("vm-pool-disk:{}", text(node, "id")))?
                    .unwrap_or_default();
                if request.prior_disk_mib().is_none() {
                    // Temporary occupancy can delay admission but must never
                    // permanently reduce a conversation's writable capacity.
                    let limit = node["limits"]["diskMiB"].as_u64().unwrap_or_default();
                    let ceiling = limit
                        .saturating_sub(disk.runtime_mib)
                        .saturating_sub(IMAGE_HEADROOM_MIB);
                    resources.disk_mi_b = resources.disk_mi_b.min(ceiling.max(128));
                }
                fleet.vm_deficit(request, node, &resources, &storage_policy, disk.ready_mib)
            };
            let active = fleet.active_on(text(node, "id")).next().is_some();
            let measured_staging = native
                && matches!(request.preparation, PreparationProof::Measured(_))
                && current.is_some_and(|(details, _)| details.staging.is_some());
            if deficit.bytes() > 0 && !measured_staging {
                full.push(disk_wait(
                    name,
                    deficit.bytes(),
                    disk_reason(&deficit, active),
                ));
                continue;
            }
            if disk_pressure {
                // A controller's positive pressure signal outranks a stale or
                // rounded free-space observation even if no deficit is visible.
                full.push(format!(
                    "{name} reports disk pressure and is updating its capacity measurement"
                ));
                continue;
            }
            let headroom = slots as f64 / super::slots(node) as f64;
            let mut candidate = self.candidate(request, node, resources, headroom);
            if let Some((pressure, sample)) =
                current.filter(|(pressure, _)| pressure.staging.is_some())
                && crate::native::policy::node_native(node)
            {
                candidate.staging_required = true;
                match request.preparation {
                    PreparationProof::Measured(preparation) => {
                        let direct = preparation.direct();
                        let mut shortage = None;
                        let mut minimum = None;
                        let mut fit = |preparation| {
                            let staging = self.preparation_capacity(
                                request,
                                node,
                                pressure,
                                allowance,
                                preparation,
                            )?;
                            if !staging.fits {
                                shortage = Some(if staging.quota_deficit > 0 {
                                    disk_wait(
                                        name,
                                        staging.quota_deficit,
                                        "workspace quota during preparation",
                                    )
                                } else {
                                    format!("{name} lacks free inodes for preparation")
                                });
                                return None;
                            }
                            let deficit = super::disk_capacity::admission_deficit(
                                node,
                                &self.attempts,
                                sample,
                                request.run_id(),
                                allowance,
                                reuse && staging.verified_quota,
                                staging.charge(model),
                            );
                            let reserve = if staging_pressure {
                                let required =
                                    staging.bytes.max(crate::native::disk::METADATA_RESERVE + 1);
                                staging.storage.shortfall(required, staging.pending)
                            } else {
                                staging.shortfall()
                            };
                            let bytes = reserve.max(deficit.bytes());
                            if bytes > 0 {
                                let reason = if reserve >= deficit.bytes() {
                                    "staging reserve"
                                } else {
                                    disk_reason(&deficit, active)
                                };
                                if minimum.is_none_or(|(best, _)| bytes < best) {
                                    minimum = Some((bytes, reason));
                                }
                                return None;
                            }
                            if staging_pressure {
                                shortage = Some(format!("{name} is measuring its staging reserve"));
                                return None;
                            }
                            Some(staging)
                        };
                        let mut staging = fit(preparation).map(|staging| (staging, preparation));
                        if staging.is_none() {
                            staging = direct
                                .and_then(|direct| fit(direct).map(|staging| (staging, direct)));
                            candidate.full_native_seed = staging.is_some();
                        }
                        if staging.is_none() {
                            staging = preparation
                                .archive_only()
                                .and_then(|partial| fit(partial).map(|staging| (staging, partial)));
                            candidate.archive_only = staging.is_some();
                        }
                        let Some((staging, preparation)) = staging else {
                            full.push(
                                minimum
                                    .map(|(bytes, reason)| disk_wait(name, bytes, reason))
                                    .or(shortage)
                                    .unwrap_or_else(|| {
                                        format!("{name} is measuring disk preparation")
                                    }),
                            );
                            continue;
                        };
                        candidate.staging_charge = Some(super::disk_capacity::StagingCharge {
                            bytes: staging.bytes,
                            inodes: preparation.staging_inodes,
                            work_inodes: staging.work_inodes,
                            shares_pool: staging.storage.shares_pool,
                        });
                    }
                    PreparationProof::Unavailable => {
                        full.push(format!("{name} could not measure disk preparation"));
                        continue;
                    }
                    _ => {}
                }
            }
            // This node passed every check and has no rejection in full.
            candidate_ids.pop();
            if background == Some(BackgroundDeletion::Unacknowledged) {
                // A disconnected controller can still be deleting. Prefer a ready node;
                // keep conservative capacity usable when this is the only destination.
                if provisional
                    .as_ref()
                    .is_none_or(|best| candidate.beats(best))
                {
                    provisional = Some(candidate);
                }
                continue;
            }
            if request.refused_at(node).is_some() {
                // An authenticated refusal outranks a new estimate of fit.
                // Keep this node retryable if no alternative can admit.
                refused = Some(candidate);
                continue;
            }
            if best.as_ref().is_none_or(|best| candidate.beats(best)) {
                best = Some(candidate);
            }
        }
        debug_assert_eq!(candidate_ids.len(), full.len());
        let ids = candidate_ids.into_iter().map(str::to_owned);
        if let Some(mut ready) = best.or(refused).or(provisional) {
            ready.rejected = ids.zip(full).collect();
            Ok(ready)
        } else {
            let mut error = Error::unavailable(shortage(&full));
            error.capacity_nodes = Some(ids.collect());
            Err(error)
        }
    }
}

/// Starts every message for a conversation no authorized node can take now.
pub const NO_CAPACITY: &str = "No authorized node";
pub(crate) const RECLAMATION_MEASUREMENT_PENDING: &str = "native_reclamation_measurement_pending";

/// Whether `error` means the conversation only has to wait for a node to have room.
pub fn is_no_capacity(error: &Error) -> bool {
    error.is_unavailable() && error.message.starts_with(NO_CAPACITY)
}

pub(crate) const CAPACITY_DETAILS: &str = " has a free execution slot and enough shared headroom.";

fn shortage(full: &[String]) -> String {
    if full.is_empty() {
        return format!(
            "{NO_CAPACITY} is online and accepting this conversation. The existing environment is preserved."
        );
    }
    // Node names may contain semicolons. Line breaks are reserved for
    // separating candidates, so the display name survives a round trip.
    format!(
        "{NO_CAPACITY}{CAPACITY_DETAILS}\n{}. The existing environment is preserved.",
        full.join(";\n")
    )
}

/// The destination of a node change binds only the first admission of the new
/// environment, while it stays authorized and not revoked. Otherwise placement
/// is automatic again.
fn without_stale_target(db: &Db<'_>, run: &Value) -> Result<Option<Value>> {
    let Some(target) = run["targetNodeId"].as_str() else {
        return Ok(None);
    };
    let agent = db
        .agent_snapshot(super::run_agent(run))?
        .unwrap_or_default();
    let node = db.node_boundary(target)?;
    let authorized = node.as_ref().is_some_and(|node| {
        node["revoked"] != true
            && super::agent_allows(&agent, target)
            && (!crate::native::policy::node_native(node)
                || crate::native::policy::allows(db, run, node).unwrap_or(false))
    });
    if authorized {
        return Ok(None);
    }
    db.update_run_placement(
        text(run, "chatId"),
        crate::nodes::run_placement::PlacementChanges {
            target_node_id: Some(None),
            ..Default::default()
        },
    )?;
    let mut automatic = run.clone();
    automatic["targetNodeId"] = Value::Null;
    Ok(Some(automatic))
}

/// Live node choices can change without replacing an existing workspace.
fn persisted_placement_request<'a>(
    request: &Value,
    current: Option<&'a Value>,
) -> Option<&'a Value> {
    current.filter(|current| {
        !super::run_agent(current).is_empty()
            && super::run_agent(current) == super::run_agent(request)
    })
}

fn reserve_in(
    db: &Db<'_>,
    run: &Value,
    attempt: &str,
    configured: bool,
    proof: PreparationProof,
) -> Result<Value> {
    if crate::environment_expiration::admission_blocked(db, text(run, "chatId"))? {
        return Err(Error::unavailable(
            "Waiting for the previous environment to stop and release its local files.",
        ));
    }
    // A fresh environment may have received another explicit destination/backend
    // while preparation was waiting. Admission uses that latest writer decision.
    let persisted = db.run(text(run, "chatId"))?;
    if let Some(current) = &persisted {
        crate::environment_expiration::require_admission_revision(
            current,
            &run["environmentAdmissionRevision"],
        )?;
    }
    let awaiting_environment = persisted
        .as_ref()
        .is_some_and(|run| run["environmentExpired"] == true);
    let run = if let Some(current) = persisted_placement_request(run, persisted.as_ref()) {
        current
    } else if !awaiting_environment && policy(&run["snapshot"]["agent"])["backend"] != "auto" {
        run
    } else {
        persisted
            .as_ref()
            .ok_or_else(|| Error::not_found("Conversation removed."))?
    };
    let automatic = without_stale_target(db, run)?;
    let run = automatic.as_ref().unwrap_or(run);
    let snapshot = Snapshot::load(db, run, configured)?;
    let mut request = Request::new(run, &snapshot.access, &snapshot.checkpoint);
    request.preparation = proof;
    let best = snapshot.select(db, &request, configured)?;
    admit(db, &request, &best, &snapshot.attempts, attempt)
}

enum Reservation {
    Ready(Result<Value>),
    Pressure(Pressure, Result<CandidateReports>),
    /// This node would be chosen without its idle environments.
    Idle(String),
}

struct PreparationCapacity {
    storage: super::disk_capacity::StagingCapacity,
    bytes: u64,
    required_bytes: u64,
    pending: u64,
    work_inodes: u64,
    verified_quota: bool,
    fits_quota: bool,
    quota_deficit: u64,
    fits: bool,
}

impl PreparationCapacity {
    fn shortfall(&self) -> u64 {
        self.storage.shortfall(self.bytes, self.pending)
    }

    fn charge(&self, model: DiskModel) -> DiskModel {
        model.with_initial_staging(self.bytes, self.storage.shares_pool)
    }

    fn charge_mandatory(&self, model: DiskModel) -> DiskModel {
        model.with_initial_staging(self.required_bytes, self.storage.shares_pool)
    }

    fn proven_staging_shortfall(&self, raw_work_pool_free: u64) -> u64 {
        self.storage
            .proven_staging_shortfall(self.required_bytes, raw_work_pool_free)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct WaitNode {
    id: String,
    name: String,
}

impl From<&Value> for WaitNode {
    fn from(node: &Value) -> Self {
        Self {
            id: text(node, "id").into(),
            name: text(node, "name").into(),
        }
    }
}

#[cfg(test)]
impl From<String> for WaitNode {
    fn from(id: String) -> Self {
        Self {
            name: id.clone(),
            id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Pressure {
    InspectPreparation,
    Waiting(WaitNode),
    Inventory(WaitNode),
    Measuring(WaitNode),
    Reclaim {
        node: String,
        name: String,
        victim: String,
    },
}

impl Pressure {
    fn wait(&self, selection: Result<CandidateReports>) -> Error {
        let retiring =
            "awaits confirmation of background disk retirement or a fresh capacity report";
        let (id, name, activity) = match self {
            Self::Inventory(node) | Self::Measuring(node) => (
                &node.id,
                &node.name,
                "measures disk space in inactive environments",
            ),
            Self::Waiting(node) => (&node.id, &node.name, retiring),
            Self::Reclaim { node, name, .. } => (node, name, retiring),
            Self::InspectPreparation => {
                return Error::unavailable(format!(
                    "{NO_CAPACITY} can take this work before its preparation is measured."
                ));
            }
        };
        // Retirement or inventory on one candidate must not hide a measured
        // shortfall on another. Only use the current authorized selection.
        // The pressure state still controls retry timing.
        let report = match selection {
            Err(error) => Some(error),
            // A ready fallback can still wait for reclamation on a preferred
            // node. Keep only the reason for the node blocking that start.
            Ok(rejected) => rejected
                .into_iter()
                .find(|(candidate, _)| candidate == id)
                .map(|(_, reason)| Error::unavailable(shortage(&[reason]))),
        };
        let mut error = report
            .filter(|error| crate::worker::disk_wait_detail(&error.message).is_some())
            .unwrap_or_else(|| {
                Error::unavailable(format!(
                    "{NO_CAPACITY} can take this work while {name} {activity}."
                ))
            });
        error
            .capacity_nodes
            .get_or_insert_with(|| Box::new([id.clone()]));
        if matches!(self, Self::Measuring(_)) {
            error.code = Some(RECLAMATION_MEASUREMENT_PENDING.into());
        }
        error
    }
}

impl Snapshot {
    fn preparation_capacity(
        &self,
        request: &Request,
        node: &Value,
        pressure: &super::disk_capacity::PressureSample,
        allowance: u64,
        preparation: super::workspace::InitialPreparationBound,
    ) -> Option<PreparationCapacity> {
        let capacity = pressure.staging?;
        let id = text(node, "id");
        let environment_since = request.run["environmentExpiredAt"].as_i64().unwrap_or(0);
        let own = || {
            self.attempts.iter().filter(|attempt| {
                attempt.run_id == request.run_id() && attempt.created_at >= environment_since
            })
        };
        let has_retained = own().any(|attempt| attempt.node_id == id && attempt.disk_materialized);
        let retained = pressure
            .retained_quota
            .get(request.run_id())
            .filter(|usage| {
                has_retained
                    && super::disk_capacity::matches_retained_generation(
                        own(),
                        id,
                        &usage.attempt_id,
                    )
            });
        let verified_quota = !has_retained || retained.is_some();
        let retained_bytes = retained.map_or(0, |usage| usage.bytes);
        let retained_inodes = retained.map_or(0, |usage| usage.inodes);
        let inode_limit = capacity.work_quota.inode_limit(allowance);
        let inode_limit = retained
            .and_then(|usage| usage.migrated_inode_limit)
            .map_or(inode_limit, |limit| {
                limit.for_grant(allowance, retained_inodes, inode_limit)
            });
        // Until quota usage is verified, keep the full allowance and
        // withhold reclamation based on this preparation estimate.
        let resume = !verified_quota || retained.is_some_and(|usage| usage.initialized);
        let work = preparation.workload(resume);
        let work_inodes = if verified_quota {
            work.inodes
        } else {
            inode_limit
        };
        let bytes = preparation.staging_bytes_for_allocation(capacity.allocation_unit);
        let (pending, pending_inodes, pending_work_inodes) = pressure.pending_staging();
        let free_inodes = capacity.free_inodes.saturating_sub(pending_inodes);
        let inodes_fit = if capacity.shares_pool {
            free_inodes.saturating_sub(pending_work_inodes)
                >= preparation.staging_inodes.saturating_add(work_inodes)
        } else {
            free_inodes >= preparation.staging_inodes
                && capacity
                    .work_pool_free_inodes
                    .saturating_sub(pending_work_inodes)
                    >= work_inodes
        };
        let per_entry = super::files::entry_allocation(capacity.work_quota.allocation_unit);
        let new_bytes = work
            .payload_bytes
            .saturating_add(work.inodes.saturating_mul(per_entry))
            .saturating_add(crate::native::disk::MIB);
        let quota_fits = retained_bytes.saturating_add(new_bytes) <= allowance
            && retained_inodes.saturating_add(work.inodes) <= inode_limit;
        Some(PreparationCapacity {
            storage: capacity,
            bytes,
            required_bytes: preparation
                .mandatory_staging_bytes(capacity.shares_pool, capacity.allocation_unit),
            pending,
            work_inodes,
            verified_quota,
            fits_quota: quota_fits,
            quota_deficit: if resume {
                0
            } else {
                retained_bytes
                    .saturating_add(new_bytes)
                    .saturating_sub(allowance)
            },
            // Existing home targets may already be present. Let the
            // controller measure their actual cost on a normal resume.
            fits: inodes_fit && (resume || quota_fits),
        })
    }

    fn pressure(
        &self,
        db: &Db<'_>,
        request: &Request,
        configured: bool,
        ready: Option<&Candidate>,
        excluded: &HashSet<String>,
    ) -> Result<Option<Pressure>> {
        use crate::environment_expiration::{
            ReclaimState, ScheduledRetirement, pressure_reclaim_state, scheduled_retirement,
        };

        // An unconfirmed retirement still belongs to this request when its
        // node drops out of the eligible fleet. A ready destination can be
        // used if that first node is no longer able to run the request.
        for id in crate::environment_expiration::requesting_reclaims(db, request.run)? {
            let node = self.nodes.iter().find(|node| node["id"] == id);
            let sample = node.and_then(super::disk_capacity::observation);
            let pressure = node
                .zip(sample.as_ref())
                .map(|(node, sample)| super::disk_capacity::pressure_sample(db, node, sample))
                .transpose()?
                .flatten();
            let state = pressure_reclaim_state(
                db,
                &id,
                pressure.as_ref().map(|p| &p.stamp),
                sample.as_ref().map_or(0, |sample| sample.captured_at),
            )?;
            if matches!(state, ReclaimState::Available) {
                continue;
            }
            let still_preferred = node.is_some_and(|node| {
                matches!(&state, ReclaimState::Waiting(before) if before.holds_fallback())
                    && request.eligible(node, configured)
                    && request.refused_at(node).is_none()
                    && !node["pressure"].is_string()
                    && !self.retiring.contains(&id)
                    && self.available_slots(node) > 0
                    && ready.is_some_and(|ready| {
                        let preferred = node["id"] == request.run["preferredNodeId"];
                        // The reserve of a ready node is no reason to wait for this one,
                        // but this one loses to it if only its own reserve is left.
                        (preferred || self.spare(node) || !ready.spare)
                            && (ready.preferred, Reverse(ready.priority))
                                < (preferred, Reverse(self.priority(node)))
                    })
            });
            if ready.is_none() || still_preferred {
                let name = node.map_or(id.as_str(), |node| text(node, "name"));
                return Ok(Some(Pressure::Waiting(WaitNode {
                    name: name.into(),
                    id,
                })));
            }
            return Ok(None);
        }
        let can_expire = db.conversation_retention()?.inactivity_days != 0
            && match request.preparation {
                PreparationProof::Unavailable => false,
                PreparationProof::Measured(bound) => bound.can_justify_expiration(),
                _ => true,
            };
        let inspect_source = matches!(request.preparation, PreparationProof::InspectSource);
        let preferred = if ready.is_some() {
            let Some(node) = self.preferred_destination(request, configured).or_else(|| {
                ready
                    .filter(|chosen| {
                        inspect_source
                            && (request.run["pinnedNodeId"] == chosen.node["id"]
                                || request.fixed_destination(text(&chosen.node, "id")))
                    })
                    .map(|chosen| &chosen.node)
            }) else {
                return Ok(None);
            };
            Some(text(node, "id"))
        } else {
            None
        };
        let mut candidates = Vec::new();
        for node in &self.nodes {
            let id = text(node, "id");
            if preferred.is_some_and(|preferred| preferred != id)
                || ready.is_some_and(|candidate| candidate.node["id"] != node["id"])
                    && request.refused_at(node).is_some()
                || !crate::native::policy::node_native(node)
                || !request.eligible(node, configured)
                || self.retiring.iter().any(|retiring| retiring == id)
                || node["pressure"].is_string()
            {
                continue;
            }
            let slots = self.available_slots(node);
            let Some(resources) = request.resources_for(node).filter(|_| slots > 0) else {
                continue;
            };
            let candidate = self.candidate(
                request,
                node,
                resources,
                slots as f64 / super::slots(node) as f64,
            );
            if ready.is_some_and(|best| {
                candidate.preference() < best.preference()
                    || candidate.preference() == best.preference()
                        && !(can_expire
                            && inspect_source
                            && candidate.node["id"] == best.node["id"])
            }) {
                continue;
            }
            candidates.push(candidate);
        }
        candidates.sort_by(|a, b| {
            b.preference()
                .cmp(&a.preference())
                .then_with(|| b.headroom.total_cmp(&a.headroom))
        });

        if candidates.is_empty() {
            return Ok(None);
        }
        let mut attempts_by_run: HashMap<&str, Vec<&Attempt>> = HashMap::new();
        if can_expire {
            for attempt in &self.attempts {
                attempts_by_run
                    .entry(&attempt.run_id)
                    .or_default()
                    .push(attempt);
            }
        }
        let preparation = match request.preparation {
            PreparationProof::Measured(bound) => bound,
            _ => super::workspace::initial_preparation_bound(request.run),
        };
        let mut pending = None;
        for candidate in candidates {
            let node = &candidate.node;
            let id = text(node, "id");
            let sample = super::disk_capacity::observation(node);
            let mut pressure = sample
                .as_ref()
                .map(|sample| super::disk_capacity::pressure_sample(db, node, sample))
                .transpose()?
                .flatten();
            if let Some(details) = &pressure
                && !details.staging_policy_is_current(db, id)?
            {
                pressure = None;
            }
            let scheduled = scheduled_retirement(db, id)?;
            let preserve_cleanup_wait = ready
                .is_none_or(|candidate| candidate.node["id"] != node["id"])
                && !matches!(request.preparation, PreparationProof::Unavailable);
            match pressure_reclaim_state(
                db,
                id,
                pressure.as_ref().map(|pressure| &pressure.stamp),
                sample.as_ref().map_or(0, |sample| sample.captured_at),
            )? {
                ReclaimState::Waiting(before) => {
                    let wait = || Pressure::Waiting(node.into());
                    if before.belongs_to(request.run)
                        || preserve_cleanup_wait
                            && (before.holds_fallback()
                                || before.is_background()
                                    && scheduled == ScheduledRetirement::Pending)
                    {
                        return Ok(Some(wait()));
                    }
                    if ready.is_none() {
                        pending.get_or_insert_with(wait);
                    }
                    continue;
                }
                ReclaimState::Failed(_) => continue,
                ReclaimState::Available => {}
            }
            if scheduled == ScheduledRetirement::Background {
                if ready.is_none() {
                    pending.get_or_insert_with(|| Pressure::Waiting(node.into()));
                }
                continue;
            }
            let Some((sample, pressure)) = sample.as_ref().zip(pressure.as_ref()) else {
                if preserve_cleanup_wait && (scheduled == ScheduledRetirement::Pending) {
                    return Ok(Some(Pressure::Waiting(node.into())));
                }
                continue;
            };
            if !crate::environment_expiration::usable_capacity_sample(
                db,
                id,
                Some(&pressure.stamp),
                sample.captured_at,
            )? {
                // A raw report collected during deletion cannot justify a new
                // reclamation. The already-started cleanup still gets its
                // bounded window if ordinary admission did not fit.
                if preserve_cleanup_wait && scheduled == ScheduledRetirement::Pending {
                    return Ok(Some(Pressure::Waiting(node.into())));
                }
                continue;
            }
            let Some(sized) = request.sized_resources(node, Some(pressure)) else {
                continue;
            };
            let allowance = sized.disk_mi_b.saturating_mul(super::disk_capacity::MIB);
            let peak = preparation.direct().unwrap_or(preparation);
            let staging = self.preparation_capacity(request, node, pressure, allowance, peak);
            let model =
                pressure.admission_model(node, &self.attempts, sample, request.run_id(), allowance);
            let shortfall = |model| {
                super::disk_capacity::admission_shortfall(
                    node,
                    &self.attempts,
                    sample,
                    request.run_id(),
                    allowance,
                    true,
                    model,
                )
            };
            let needed = shortfall(model);
            let staging_fits = staging.as_ref().is_some_and(|staging| staging.fits);
            if pressure.waiting_for_retained_inventory()
                && (needed > 0 && can_expire && (staging_fits || inspect_source)
                    || request.checkpoint["nodeId"] == id
                    || request.run["nodeId"] == id)
            {
                return Ok(Some(Pressure::Inventory(node.into())));
            }
            // The grant may fit on its own while preparation does not. Reuse
            // can reduce the peak even without a verified XFS backing basis.
            // A ready fallback retains the ordinary grant-only wait policy.
            let resume_needed = match &staging {
                Some(stage) if ready.is_none() => shortfall(stage.charge(model)),
                _ => needed,
            };
            let run = request.run_id();
            let retained = sample.retained_bytes.get(run).copied().unwrap_or_default();
            let proof = pressure.reclaimable.get(run);
            // The shared staging reserve can require a victim scan even when
            // the grant fits. Keep existing credit during that scan, without
            // delaying independent staging cleanup to obtain a missing proof.
            let shared_staging_shortfall = staging
                .as_ref()
                .is_some_and(|stage| stage.storage.shares_pool && stage.shortfall() > 0);
            let refresh = ready.is_none()
                && proof.is_some_and(|proof| proof.bytes > 0)
                && (resume_needed > 0 || shared_staging_shortfall);
            let missing = resume_needed > 0
                && proof.is_none()
                && (pressure.measuring_reclaimable || pressure.can_measure_reclaimable)
                && retained > 0
                && (ready.is_none() || retained >= resume_needed);
            if matches!(model, DiskModel::Reflink { .. }) && (refresh || missing) {
                let waiting =
                    super::disk_capacity::wait_for_measurement(db, id, run, true, &[run], 1)?;
                if missing && waiting {
                    return Ok(Some(Pressure::Measuring(node.into())));
                }
                // Reuse may cover the grant, but it cannot free space for the
                // mandatory seed. A proven shared reserve deficit therefore
                // still warrants checking the eligible prefix after timeout.
                if missing && retained >= resume_needed {
                    let independent = staging
                        .as_ref()
                        .zip(pressure.observed_free_bytes)
                        .is_some_and(|(stage, free)| stage.proven_staging_shortfall(free) > 0);
                    if !independent {
                        continue;
                    }
                }
            }
            // An independent write can consume staging space, and a released
            // allowance can still occupy the work volume. Require a current sample.
            let Some(staging) = staging.filter(|_| can_expire && pressure.supports_retirement())
            else {
                continue;
            };
            if !staging.verified_quota
                || staging.storage.allocation_unit == 0
                || staging.storage.work_quota.allocation_unit == 0
                || !inspect_source && !staging.fits_quota
            {
                continue;
            }
            if !staging_fits
                && !(inspect_source
                    && staging.storage.free_inodes > 0
                    && staging.storage.work_pool_free_inodes > 0)
            {
                continue;
            }
            if !staging.storage.shares_pool && !inspect_source && staging.shortfall() > 0 {
                continue;
            }
            let peak_needed = shortfall(staging.charge(model)).max(staging.shortfall());
            let Some(free_bytes) = pressure.observed_free_bytes else {
                continue;
            };
            let with_mandatory_staging = |model| shortfall(staging.charge_mandatory(model));
            // A ready fallback avoids deleting a workspace just to satisfy
            // conservative CoW reservations on its preferred node.
            let reservation_shortfall = if ready.is_none() && pressure.reflink_pool_verified {
                model
                    .reflink_pressure_floor(free_bytes)
                    .map_or(0, with_mandatory_staging)
            } else {
                0
            };
            let reclaim_shortfall = with_mandatory_staging(DiskModel::pressure_floor(free_bytes))
                .max(staging.proven_staging_shortfall(free_bytes))
                .max(reservation_shortfall);
            if reclaim_shortfall == 0 && !inspect_source {
                continue;
            }
            let waiting = || Pressure::Waiting(node.into());
            match (scheduled, inspect_source) {
                // Measure the real seed before waiting, since it may still fit
                // on the original verified budget independently of cleanup.
                (ScheduledRetirement::Pending, true) => {
                    return Ok(Some(Pressure::InspectPreparation));
                }
                (ScheduledRetirement::Pending, false) => return Ok(Some(waiting())),
                (ScheduledRetirement::Deferred, false) => {
                    if ready.is_none() {
                        pending.get_or_insert_with(waiting);
                    }
                    continue;
                }
                _ => {}
            }
            let required_prefix = peak_needed.max(reclaim_shortfall);

            let mut victims = Vec::new();
            let mut measurement_candidates = Vec::new();
            let mut measured = 0u64;
            let mut possible = 0u64;
            let mut oldest_unmeasured = None;
            for (run, retained) in &sample.retained_bytes {
                if *retained == 0 || run == request.run_id() || excluded.contains(run) {
                    continue;
                }
                let Some(related) = attempts_by_run.get(run.as_str()) else {
                    continue;
                };
                let Some(activity) =
                    retained_victim_activity(db, run, id, sample.captured_at, related)?
                else {
                    continue;
                };
                let attempts = || related.iter().copied();
                let item = (activity, run.clone());
                let released = |attempt: &super::attempts::Attempt| {
                    attempt.released && attempt.node_id == id && attempt.disk_materialized
                };
                let proof = pressure.reclaimable.get(run).filter(|proof| {
                    super::disk_capacity::matches_retained_generation(
                        attempts(),
                        id,
                        &proof.attempt_id,
                    )
                });
                if let Some(proof) = proof {
                    let bytes = proof.bytes.min(*retained);
                    measurement_candidates.push((item.clone(), bytes));
                    if bytes > 0 {
                        measured = measured.saturating_add(bytes);
                        victims.push((item, bytes));
                    }
                } else if (pressure.measuring_reclaimable || pressure.can_measure_reclaimable)
                    && attempts().any(released)
                {
                    let estimate = pressure.measurement_estimates.get(run).filter(|proof| {
                        super::disk_capacity::matches_retained_generation(
                            attempts(),
                            id,
                            &proof.attempt_id,
                        )
                    });
                    measurement_candidates.push((
                        item.clone(),
                        estimate.map_or(*retained, |proof| proof.bytes.min(*retained)),
                    ));
                    possible = possible.saturating_add(*retained);
                    oldest_unmeasured =
                        Some(oldest_unmeasured.map_or_else(
                            || item.clone(),
                            |old: (i64, String)| old.min(item.clone()),
                        ));
                }
            }
            if inspect_source {
                // Inspect when there is a plausible oldest prefix. An upper bound
                // larger than the ordinary need may overstate the real peak.
                if measured.saturating_add(possible) >= needed && (measured > 0 || possible > 0) {
                    return Ok(Some(Pressure::InspectPreparation));
                }
                continue;
            }
            victims.sort_unstable();
            // Verify that a measured oldest-first prefix can cover the peak.
            // Proven pressure permits one retirement. A fresh observation
            // must independently justify each later retirement.
            let mut recovered = 0u64;
            let mut prefix_end = None;
            for (item, bytes) in &victims {
                recovered = recovered.saturating_add(*bytes);
                if recovered >= required_prefix {
                    prefix_end = Some(item);
                    break;
                }
            }
            if oldest_unmeasured
                .as_ref()
                .is_some_and(|unknown| prefix_end.is_none_or(|end| unknown < end))
            {
                if measured.saturating_add(possible) >= required_prefix {
                    measurement_candidates.sort_unstable_by(|a, b| a.0.cmp(&b.0));
                    let mut remaining = required_prefix;
                    let mut needed = 0;
                    let runs: Vec<_> = measurement_candidates
                        .iter()
                        .map(|((_, run), bytes)| {
                            if remaining > 0 {
                                needed += 1;
                                remaining = remaining.saturating_sub(*bytes);
                            }
                            run.as_str()
                        })
                        .collect();
                    if super::disk_capacity::wait_for_measurement(
                        db,
                        id,
                        request.run_id(),
                        false,
                        &runs,
                        needed,
                    )? {
                        return Ok(Some(Pressure::Measuring(node.into())));
                    }
                }
                continue;
            }
            if prefix_end.is_some() {
                if ready.is_none() {
                    for other in &self.nodes {
                        let destination = text(other, "id");
                        if destination != id
                            && request.available(other, configured)
                            && !self.retiring.iter().any(|retiring| retiring == destination)
                            && self.available_slots(other) > 0
                            && crate::environment_expiration::awaiting_detached_capacity(
                                db,
                                destination,
                            )?
                        {
                            return Ok(Some(Pressure::Waiting(other.into())));
                        }
                    }
                }
                return Ok(Some(Pressure::Reclaim {
                    node: id.to_owned(),
                    name: text(node, "name").to_owned(),
                    victim: victims[0].0.1.clone(),
                }));
            }
        }
        Ok(pending)
    }
}

fn check_in(
    db: &Db<'_>,
    run: &Value,
    configured: bool,
    excluded: &HashSet<String>,
    proof: PreparationProof,
) -> Result<(Result<CandidateReports>, Option<Pressure>)> {
    check_during(db, run, configured, excluded, proof, &Before::default())
}

fn check_during(
    db: &Db<'_>,
    run: &Value,
    configured: bool,
    excluded: &HashSet<String>,
    proof: PreparationProof,
    before: &Before,
) -> Result<(Result<CandidateReports>, Option<Pressure>)> {
    let current = db.run(text(run, "chatId"))?;
    if let Some(current) = &current {
        crate::environment_expiration::require_admission_revision(
            current,
            &run["environmentAdmissionRevision"],
        )?;
    }
    // A live placement edit can change the preferred or pinned node without
    // replacing the workspace. Re-read it before choosing an expiry victim.
    let persisted = persisted_placement_request(run, current.as_ref());
    let run = persisted.unwrap_or(run);
    let automatic = without_stale_target(db, run)?;
    let run = automatic.as_ref().unwrap_or(run);
    let mut snapshot = Snapshot::load(db, run, configured)?;
    snapshot
        .claims
        .give_way(db, before, &snapshot.nodes, &snapshot.attempts, configured)?;
    let mut request = Request::new(run, &snapshot.access, &snapshot.checkpoint);
    request.preparation = proof.for_run(run);
    let selection = match snapshot.select(db, &request, configured) {
        Err(error) if !is_no_capacity(&error) => return Err(error),
        result => result,
    };
    let pressure =
        if persisted.is_some_and(|current| {
            matches!(
                RunStatus::of(current),
                Some(RunStatus::Queued | RunStatus::Running)
            ) && current["cancelRequestedAt"].is_null()
                && !snapshot.attempts.iter().any(|attempt| {
                    attempt.run_id == text(current, "chatId") && is_active_attempt(attempt)
                })
                && crate::conversation_lifecycle::require_active_run(db, text(current, "chatId"))
                    .is_ok()
        }) && !crate::environment_expiration::admission_blocked(db, text(run, "chatId"))?
        {
            // Register old disks before considering early expiration. When a
            // fallback fits, only the preferred destination can justify it.
            let preferred = snapshot.preferred_destination(&request, configured);
            let destinations = snapshot.nodes.iter().filter(|node| {
                let needs_space = match &selection {
                    Err(_) => true,
                    Ok(ready) => {
                        ready.node["id"] != node["id"]
                            && preferred.is_some_and(|target| target["id"] == node["id"])
                    }
                };
                needs_space
                    && (configured || node["id"] != LOCAL_NODE_ID)
                    && request.available(node, configured)
            });
            super::queue_stale_disks(db, destinations, &snapshot.volumes, &snapshot.attempts)?;
            snapshot
                .pressure(db, &request, configured, selection.as_ref().ok(), excluded)?
                .or_else(|| {
                    (matches!(request.preparation, PreparationProof::InspectSource)
                        && (request.needs_remeasured_preparation()
                            || selection.as_ref().is_ok_and(|node| node.staging_required)))
                    .then_some(Pressure::InspectPreparation)
                })
        } else {
            None
        };
    Ok((selection.map(|candidate| candidate.rejected), pressure))
}

/// The node that would be chosen instead of a lower-ranked one, or of none, if
/// the environments of the `idle` runs were already closed (ADR-0105).
fn idle_ahead(
    db: &Db<'_>,
    run: &Value,
    configured: bool,
    proof: PreparationProof,
    idle: &HashSet<String>,
) -> Result<Option<String>> {
    if idle.is_empty() {
        return Ok(None);
    }
    let current = db.run(text(run, "chatId"))?;
    let run = persisted_placement_request(run, current.as_ref()).unwrap_or(run);
    let automatic = without_stale_target(db, run)?;
    let run = automatic.as_ref().unwrap_or(run);
    let mut snapshot = Snapshot::load(db, run, configured)?;
    let (access, checkpoint) = (snapshot.access.clone(), snapshot.checkpoint.clone());
    let mut request = Request::new(run, &access, &checkpoint);
    request.preparation = proof;
    let chosen = match snapshot.select(db, &request, configured) {
        Ok(chosen) => Some((chosen.preference(), text(&chosen.node, "id").to_owned())),
        Err(error) if is_no_capacity(&error) => None,
        Err(error) => return Err(error),
    };
    snapshot
        .attempts
        .retain(|attempt| !idle.contains(&attempt.run_id));
    Ok(snapshot
        .select(db, &request, configured)
        .ok()
        .filter(|better| {
            chosen.is_none_or(|(preference, node)| {
                better.preference() > preference && better.node["id"] != node
            })
        })
        .map(|better| text(&better.node, "id").to_owned()))
}

/// Whether `node` takes work from any conversation, with nothing asking for
/// its resources. An environment without a turn may only stay on such a node.
pub(crate) fn unrestricted(db: &Db<'_>, node: &Value) -> Result<bool> {
    Ok(node["revoked"] != true
        && node["accepting"] == true
        && !node["maintenance"].is_string()
        && !node["pressure"].is_string()
        && db
            .pending_exclusive_reservations_on(text(node, "id"))?
            .is_empty())
}

/// Whether the environments on `node`, idle ones included, leave a slot free,
/// and all those kept for people (ADR-0104).
pub(crate) fn has_spare_slot(db: &Db<'_>, node: &Value) -> Result<bool> {
    let attempts = db.attempts()?;
    let fleet = Fleet {
        attempts: &attempts,
        volumes: &[],
    };
    let kept = crate::admission_priority::reserve(slot_capacity(node));
    Ok(fleet.free_slots(node) >= kept.max(1))
}

/// Checks placement before acquiring a coding account. Prefer reclaiming a
/// better-ranked node when its idle environments can cover the shortfall.
pub async fn check(s: &Service, run: &Value) -> Result<()> {
    check_after(s, run, Before::default()).await
}

/// As [`check`], leaving a slot to each run of `before` that does not hold one yet.
pub(crate) async fn check_after(s: &Service, run: &Value, before: Before) -> Result<()> {
    let _ = super::refresh_local(s).await;
    let configured = !s.config.runner_url.is_empty();
    let run = run.clone();
    let active = s.worker.active.lock().await.keys().cloned().collect();
    let (ready, pressure) = s
        .store
        .transaction(move |db| {
            check_during(
                db,
                &run,
                configured,
                &active,
                PreparationProof::PrepareLocally,
                &before,
            )
        })
        .await?;
    admitted(ready, pressure)
}

/// The first of the queued `runs` that could start now.
pub(crate) async fn first_ready(s: &Service, runs: Vec<String>) -> Result<Option<String>> {
    let configured = !s.config.runner_url.is_empty();
    let active = s.worker.active.lock().await.keys().cloned().collect();
    s.store
        .transaction(move |db| {
            for id in runs {
                let Some(run) = db.run(&id)? else {
                    continue;
                };
                let proof = PreparationProof::PrepareLocally;
                let checked = db.savepoint(|| check_in(db, &run, configured, &active, proof));
                if checked
                    .and_then(|(ready, pressure)| admitted(ready, pressure))
                    .is_ok()
                {
                    return Ok(Some(id));
                }
            }
            Ok(None)
        })
        .await
}

/// Whether a run can start, once `pressure` on its node is relieved.
fn admitted(ready: Result<CandidateReports>, pressure: Option<Pressure>) -> Result<()> {
    match pressure {
        Some(wait @ (Pressure::Waiting(_) | Pressure::Inventory(_) | Pressure::Measuring(_))) => {
            Err(wait.wait(ready))
        }
        Some(Pressure::Reclaim { .. } | Pressure::InspectPreparation) => Ok(()),
        None => ready.map(|_| ()),
    }
}

/// Records the attempt and grows the run's volume on the chosen node.
fn admit(
    db: &Db<'_>,
    request: &Request,
    best: &Candidate,
    attempts: &[Attempt],
    attempt: &str,
) -> Result<Value> {
    let run = request.run;
    let id = text(&best.node, "id");
    let still_owned = attempts
        .iter()
        .any(|a| a.run_id == run["chatId"] && is_active_attempt(a));
    if still_owned {
        return Err(Error::conflict(
            "Previous execution still owns this conversation.",
        ));
    }
    let runtime_id = text(&best.node, "runtimeId");
    let volume_id = format!("{}:{id}", request.run_id());
    let mut volume = match db.get("node-volumes", &volume_id)? {
        Some(volume) => volume,
        None => json!({
            "id": volume_id,
            "nodeId": id,
            "runId": run["chatId"],
            "materialized": false,
        }),
    };
    if volume["materialized"] != true {
        let native = crate::native::policy::node_native(&best.node);
        volume["storageMode"] = StorageMode::of_backend(native).as_str().into();
    }
    let previous = volume["diskMiB"].as_u64().unwrap_or(0);
    let disk = disk_total(&volume, best.resources.disk_mi_b);
    volume["diskMiB"] = disk.into();
    let lease_expires_at = now() + RESERVATION_LEASE_MS;
    let automatic = policy(&run["snapshot"]["agent"])["backend"] == "auto";
    if automatic {
        volume["automaticAdmissionAttempt"] = attempt.into();
        volume["automaticAdmissionRevision"] = run["environmentAdmissionRevision"].clone();
    }
    let record = Attempt {
        id: attempt.into(),
        run_id: request.run_id().into(),
        node_id: id.into(),
        resources: best.resources.clone(),
        runtime_id: runtime_id.into(),
        created_at: now(),
        lease_expires_at: Some(lease_expires_at),
        released: false,
        native_mode: serde_json::from_value(super::native_mode::requested(&best.node))?,
        additional_disk_mi_b: disk.saturating_sub(previous),
        disk_materialized: false,
        released_at: None,
        lease_required: false,
        lease_duration_ms: None,
    };
    db.save_attempt(&record)?;
    crate::admission_priority::record_start(db, &record)?;
    db.put("node-volumes", &volume)?;
    if let Some(charge) = best.staging_charge {
        super::disk_capacity::reserve_stage(db, attempt, id, charge)?;
    }
    if request.needs_remeasured_preparation() {
        db.update_run_boundary(request.run_id(), &json!({ (PRESSURE_PREPARATION): null }))?;
    }
    if automatic {
        let mut snapshot = run["snapshot"].clone();
        let backend = if crate::native::policy::node_native(&best.node) {
            "native"
        } else {
            "firecracker"
        };
        snapshot["agent"]["access"]["backend"] = backend.into();
        snapshot["agent"]["access"]["nodes"] = request.access["nodes"].clone();
        db.change_run(
            request.run_id(),
            crate::runs::RunChanges::snapshot(serde_json::from_value(snapshot)?),
        )?;
        db.update_run_placement(
            request.run_id(),
            crate::nodes::run_placement::PlacementChanges {
                execution_backend: Some(serde_json::from_value(serde_json::json!(backend))?),
                ..Default::default()
            },
        )?;
    }
    let placement = Placement {
        native_mode: super::native_mode::requested(&best.node),
        node_id: &id.into(),
        resources: &serde_json::to_value(&best.resources)?,
        runtime_id: &runtime_id.into(),
        lease_expires_at: Some(lease_expires_at),
        fixed_destination: request.fixed_destination(id).then_some(true),
        automatic_backend: automatic.then_some(true),
        full_native_seed: best.full_native_seed.then_some(true),
        archive_only: best.archive_only.then_some(true),
    };
    Ok(serde_json::to_value(placement)?)
}

/// Transfer a preparation reservation to the published execution checkpoint.
/// Capacity ownership is visible to revocation earlier; it is not an environment
/// admission and cannot consume the replaceable first destination by itself.
pub fn publish_admission(db: &Db<'_>, run: &str, attempt: &str, revision: &Value) -> Result<()> {
    let current = db
        .run(run)?
        .ok_or_else(|| Error::not_found("Run not found"))?;
    crate::environment_expiration::require_admission_revision(&current, revision)?;
    crate::conversation_lifecycle::require_active_run(db, run)?;
    if !current["cancelRequestedAt"].is_null() {
        return Err(Error::conflict("Execution stopped before admission."));
    }
    let held = db
        .attempt(attempt)?
        .ok_or_else(|| Error::conflict("Admission reservation disappeared."))?;
    let checkpoint = super::db_checkpoint(db, run)?;
    if held.run_id != run
        || held.released
        || checkpoint["runnerId"] != attempt
        || checkpoint["nodeId"] != held.node_id
    {
        return Err(Error::conflict(
            "Admission ownership changed before publication.",
        ));
    }
    if ["pinnedNodeId", "targetNodeId"].into_iter().any(|field| {
        current[field]
            .as_str()
            .is_some_and(|node| node != held.node_id)
    }) {
        return Err(Error::unavailable(format!(
            "{NO_CAPACITY}: the selected node no longer matches this conversation's placement."
        )));
    }
    let node = db
        .node_boundary(&held.node_id)?
        .ok_or_else(|| Error::unavailable("Execution node removed."))?;
    let agent = db
        .agent_snapshot(super::run_agent(&current))?
        .unwrap_or_default();
    let tags_match = current["requiredTags"]
        .as_array()
        .into_iter()
        .flatten()
        .all(|tag| super::node_tags(&node).any(|present| present == tag));
    if node["revoked"] == true
        || !super::agent_allows(&agent, &held.node_id)
        || !tags_match
        || crate::native::policy::node_native(&node)
            && !crate::native::policy::allows(db, &current, &node)?
    {
        return Err(Error::unavailable(format!(
            "{NO_CAPACITY}: the selected node is no longer authorized."
        )));
    }
    materialize_in(db, held.clone())?;
    db.update_run_placement(
        run,
        super::run_placement::PlacementChanges {
            node_id: Some(Some(held.node_id)),
            target_node_id: Some(None),
            resources: Some(Some(held.resources)),
            ..Default::default()
        },
    )?;
    if current["environmentExpired"] == true {
        db.update_run_boundary(run, &json!({ "environmentExpired": false }))?;
    }
    Ok(())
}

pub async fn release(s: &Service, attempt: &str) -> Result<()> {
    let attempt = attempt.to_owned();
    s.store
        .transaction(move |db| release_in(db, &attempt))
        .await
}

/// Unpublish a candidate which failed before there was any controller contact.
pub(crate) fn release_before_publication(
    db: &Db<'_>,
    attempt: &str,
    revision: &Value,
    checkpoint: &mut crate::worker::checkpoint::RunCheckpoint,
) -> Result<()> {
    let Some(held) = db.attempt(attempt)?.filter(|held| !held.released) else {
        return Ok(());
    };
    if held.disk_materialized {
        return release_in(db, attempt);
    }
    let current = db.run(&held.run_id)?.unwrap_or_default();
    let volume = db.get("node-volumes", &format!("{}:{}", held.run_id, held.node_id))?;
    if current.is_object() && current["nodeId"].is_null() {
        let automatic = current["environmentAdmissionRevision"] == *revision
            && volume.is_some_and(|volume| volume["automaticAdmissionAttempt"] == attempt);
        if automatic {
            let mut snapshot = current["snapshot"].clone();
            snapshot["agent"]["access"]["backend"] = "auto".into();
            db.change_run(
                &held.run_id,
                crate::runs::RunChanges {
                    snapshot: Some(serde_json::from_value(snapshot)?),
                    placement: Some(Box::new(super::run_placement::PlacementChanges {
                        execution_backend: Some(None),
                        ..Default::default()
                    })),
                    ..Default::default()
                },
            )?;
            if let Some(Some(prepared)) = &mut checkpoint.prepared {
                prepared[crate::worker::checkpoint::PREPARED_BEFORE_PLACEMENT] = true.into();
            }
        }
        if checkpoint.runner_id() == Some(attempt) && checkpoint.process().is_none() {
            checkpoint.runner_id = None;
            checkpoint.node_id = None;
            checkpoint.runtime_id = None;
            checkpoint.fixed_destination_admission = None;
            checkpoint.automatic_backend_admission = None;
            if let Some(paid) = checkpoint.pending_paid_admission.take() {
                if paid.controller {
                    checkpoint.controller_recovery_reservation = Some(paid.attempt.clone());
                }
                if paid.provider_cause.is_some() {
                    checkpoint.provider_retry_reservation = Some(paid.attempt);
                }
            }
        }
    }
    release_in(db, attempt)
}

/// Initial automatic admission precedes workspace preparation. Keep its capacity
/// until materialization hands the attempt over to the ordinary controller lease.
pub(crate) async fn renew_preparation(s: &Service, run: &str, attempt: &str) -> Result<()> {
    let (run, attempt) = (run.to_owned(), attempt.to_owned());
    s.store
        .transaction(move |db| {
            let Some(mut held) = db.attempt(&attempt)? else {
                return Ok(());
            };
            if held.run_id != run || held.released || held.disk_materialized {
                return Ok(());
            }
            let current = db.run(&run)?.unwrap_or_default();
            let agent = db
                .agent_snapshot(super::run_agent(&current))?
                .unwrap_or_default();
            let node = db.node_boundary(&held.node_id)?.unwrap_or_default();
            if current["status"] != RunStatus::Running
                || !current["cancelRequestedAt"].is_null()
                || !super::agent_allows(&agent, &held.node_id)
                || node["revoked"] == true
                || crate::native::policy::node_native(&node)
                    && !crate::native::policy::allows(db, &current, &node)?
            {
                return Ok(());
            }
            crate::backend_migration::require_lineage(db, &current)?;
            held.lease_expires_at = Some(now() + RESERVATION_LEASE_MS);
            db.save_attempt(&held)?;
            Ok(())
        })
        .await
}

/// Release reservations that could not have reached a controller. At
/// restart, the staging and automatic-admission records also identify newly
/// prepared first environments whose checkpoint was provisionally bound.
pub(crate) fn release_unclaimed(db: &Db<'_>, run: Option<&str>) -> Result<()> {
    for attempt in db.attempts()? {
        if attempt.released
            || attempt.disk_materialized
            || attempt.lease_required
            || run.is_some_and(|run| run != attempt.run_id)
            || crate::environment_expiration::retirement_blocks(
                db,
                &attempt.run_id,
                run.is_none().then_some(attempt.id.as_str()),
            )?
        {
            continue;
        }
        let checkpoint = crate::worker::checkpoint::RunCheckpoint::load_in(db, &attempt.run_id)?;
        let claimed = checkpoint
            .as_ref()
            .is_some_and(|saved| saved.runner_id() == Some(attempt.id.as_str()));
        if run.is_some() {
            if !claimed {
                release_in(db, &attempt.id)?;
            }
            continue;
        }

        let owner = db.run(&attempt.run_id)?.unwrap_or_default();
        let first_environment = owner.is_object() && owner["nodeId"].is_null();
        let volume = db.get(
            "node-volumes",
            &format!("{}:{}", attempt.run_id, attempt.node_id),
        )?;
        let automatic = volume.filter(|record| record["automaticAdmissionAttempt"] == attempt.id);
        let provisional = automatic.is_some() || super::disk_capacity::has_stage(db, &attempt.id)?;
        if claimed
            && !(provisional
                && first_environment
                && checkpoint
                    .as_ref()
                    .is_some_and(|saved| saved.process().is_none() && !saved.launched()))
        {
            continue;
        }
        if !provisional {
            if owner["environmentExpiredAt"].is_number() {
                release_in(db, &attempt.id)?;
            }
            continue;
        }

        let had_checkpoint = checkpoint.is_some();
        let mut checkpoint = checkpoint.unwrap_or_default();
        let revision = automatic
            .as_ref()
            .map_or(&Value::Null, |record| &record["automaticAdmissionRevision"]);
        release_before_publication(db, &attempt.id, revision, &mut checkpoint)?;
        if had_checkpoint {
            if first_environment
                && checkpoint.runner_id().is_none()
                && let Some(Some(prepared)) = &mut checkpoint.prepared
            {
                prepared[crate::worker::checkpoint::PREPARED_BEFORE_PLACEMENT] = true.into();
            }
            checkpoint.store_in(db, &attempt.run_id)?;
        }
    }
    Ok(())
}

pub(crate) fn release_in(db: &Db<'_>, attempt: &str) -> Result<()> {
    release_reservation(db, attempt, None)
}

pub(crate) fn release_legacy_reservation(db: &Db<'_>, attempt: &str, old: &str) -> Result<()> {
    release_reservation(db, attempt, Some(old))
}

fn release_reservation(db: &Db<'_>, attempt: &str, old: Option<&str>) -> Result<()> {
    let Some(mut record) = db.attempt(attempt)? else {
        return Ok(());
    };
    if !is_active_attempt(&record) {
        return Ok(());
    }
    let rejected = rejected_native_preparation(db, &record)?;
    let released_at = now();
    record.released = true;
    record.released_at = Some(released_at);
    super::disk_capacity::note_reservation_release(db, &record.node_id)?;
    // Materialization was pessimistically recorded before contacting the
    // controller. A positive preflight rejection never replaces an old disk.
    if rejected.is_some() {
        record.disk_materialized = false;
    }
    db.save_attempt(&record)?;
    super::disk_capacity::release_stage(db, attempt)?;
    let returned_provisional = rejected.is_some();
    if let Some(checkpoint) = rejected {
        restore_rejected_automatic_backend(db, &record, checkpoint)?;
    }
    let volume_id = format!("{}:{}", record.run_id, record.node_id);
    let Some(mut volume) = db.get("node-volumes", &volume_id)? else {
        return Ok(());
    };
    // A replacement may already own the conversation-keyed volume.
    if old.is_some_and(|id| volume["legacyRunId"] != id) {
        return Ok(());
    }
    if returned_provisional && volume["materializedBy"] == record.id {
        // Keep staged-file cleanup scope without counting a working volume
        // that this controller positively refused to create.
        volume["materialized"] = false.into();
        volume["materializedBy"] = Value::Null;
        volume["stagingCleanup"] = true.into();
    }
    if !record.disk_materialized {
        volume["diskMiB"] = volume["diskMiB"]
            .as_u64()
            .unwrap_or(0)
            .saturating_sub(record.additional_disk_mi_b)
            .into();
    }
    let unused = volume["materialized"] != true
        && volume["stagingCleanup"] != true
        && !db.attempts()?.iter().any(|a| {
            a.run_id == record.run_id && a.node_id == record.node_id && is_active_attempt(a)
        });
    if unused {
        db.remove("node-volumes", &volume_id)?;
    } else {
        db.put("node-volumes", &volume)?;
    }
    Ok(())
}

fn rejected_native_preparation(db: &Db<'_>, attempt: &Attempt) -> Result<Option<Value>> {
    if !attempt.disk_materialized {
        return Ok(None);
    }
    let checkpoint = super::db_checkpoint(db, &attempt.run_id)?;
    Ok((checkpoint["runnerId"] == attempt.id
        && checkpoint["nodeId"] == attempt.node_id
        && checkpoint["startRejected"] == true
        && checkpoint["launched"] != true
        && checkpoint["nativePreparationRefusedAt"].is_number())
    .then_some(checkpoint))
}

fn restore_rejected_automatic_backend(
    db: &Db<'_>,
    attempt: &Attempt,
    mut checkpoint: Value,
) -> Result<()> {
    if checkpoint["automaticBackendAdmission"] != true {
        return Ok(());
    }
    let Some(run) = db.run(&attempt.run_id)? else {
        return Ok(());
    };
    if run["nodeId"] != attempt.node_id || policy(&run["snapshot"]["agent"])["backend"] != "native"
    {
        return Ok(());
    }
    allow_retry_placement(&mut checkpoint, &run, &db.run_attempts(&attempt.run_id)?);
    if checkpoint["nativePreparationRefusedNode"] != attempt.node_id {
        return Ok(());
    }
    let mut snapshot = run["snapshot"].clone();
    snapshot["agent"]["access"]["backend"] = "auto".into();
    db.change_run(
        &attempt.run_id,
        crate::runs::RunChanges {
            snapshot: Some(serde_json::from_value(snapshot)?),
            placement: Some(Box::new(super::run_placement::PlacementChanges {
                node_id: Some(None),
                resources: Some(None),
                execution_backend: Some(None),
                ..Default::default()
            })),
            ..Default::default()
        },
    )
    .map(|_| ())
}

/// Once a controller may have created a disk, keep its allocation until explicit disk deletion.
pub async fn materialize(s: &Service, attempt: &str) -> Result<()> {
    materialize_authorized(s, attempt, crate::authorization::Authorization::default()).await
}

pub(crate) async fn materialize_authorized(
    s: &Service,
    attempt: &str,
    authorize: crate::authorization::Authorization,
) -> Result<()> {
    authorize.recheck().await?;
    let attempt = attempt.to_owned();
    s.store
        .transaction(move |db| {
            authorize.check_local(db)?;
            let record = db
                .attempt(&attempt)?
                .ok_or_else(|| Error::conflict("Missing disk allocation."))?;
            materialize_in(db, record)
        })
        .await
}

fn materialize_in(db: &Db<'_>, mut record: Attempt) -> Result<()> {
    if record.released {
        return Err(Error::conflict("Disk reservation was released."));
    }
    if let Some(run) = db.run(&record.run_id)? {
        crate::backend_migration::require_lineage(db, &run)?;
    }
    record.disk_materialized = true;
    db.save_attempt(&record)?;
    let id = format!("{}:{}", record.run_id, record.node_id);
    let mut volume = db
        .get("node-volumes", &id)?
        .ok_or_else(|| Error::conflict("Missing disk allocation."))?;
    if volume["materialized"] != true {
        volume["materializedBy"] = record.id.clone().into();
    }
    volume["materialized"] = true.into();
    volume["stagingCleanup"] = Value::Null;
    db.put("node-volumes", &volume)?;
    Ok(())
}

/// Owner controls still obey the selected agent's current node grants.
pub async fn configure(s: &Service, run: &str, input: Option<Value>) -> Result<Value> {
    configure_authorized(s, run, input, |_| Ok(())).await
}

pub(crate) async fn configure_authorized<F>(
    s: &Service,
    run: &str,
    input: Option<Value>,
    authorize: F,
) -> Result<Value>
where
    F: FnOnce(&Db<'_>) -> Result<()> + Send + 'static,
{
    crate::validation::uuid(run)?;
    let run = run.to_owned();
    s.store
        .transaction(move |db| {
            authorize(db)?;
            configure_in(db, &run, input)
        })
        .await
}

fn configure_in(db: &Db<'_>, run: &str, input: Option<Value>) -> Result<Value> {
    let mut record = db
        .run(run)?
        .ok_or_else(|| Error::not_found("Conversation not found."))?;
    let agent = db
        .agent_snapshot(super::run_agent(&record))?
        .ok_or_else(|| Error::forbidden("Agent removed."))?;
    let access = policy(&agent);
    if let Some(input) = input {
        let selection: cairn_contracts::PlacementSelection = serde_json::from_value(input)
            .map_err(|_| Error::bad("Invalid placement selection."))?;
        for node in [&selection.pinned_node_id, &selection.preferred_node_id]
            .into_iter()
            .flatten()
        {
            let node = node.to_string();
            let unauthorized = !allowed(&access["nodes"], &node)
                || (node != LOCAL_NODE_ID
                    && db
                        .node_boundary(&node)?
                        .is_none_or(|n| n["revoked"] == true));
            if unauthorized {
                return Err(Error::forbidden(
                    "This node is not authorized for the conversation's agent.",
                ));
            }
        }
        record = db.update_run_placement(
            run,
            super::run_placement::PlacementChanges {
                target_node_id: Some(None),
                pinned_node_id: Some(selection.pinned_node_id.map(|id| id.to_string())),
                preferred_node_id: Some(selection.preferred_node_id.map(|id| id.to_string())),
                ..Default::default()
            },
        )?;
        if record["environmentExpired"] == true {
            db.update_run_boundary(
                run,
                &json!({ "environmentAdmissionRevision": crate::config::id() }),
            )?;
        }
        db.audit(
            "node.placement.configured",
            &json!({
                "runId": run,
                "pinnedNodeId": record["pinnedNodeId"],
                "preferredNodeId": record["preferredNodeId"],
            }),
        )?;
    }
    let nodes = db
        .nodes_boundary()?
        .into_iter()
        .filter(|n| n["revoked"] != true && allowed(&access["nodes"], text(n, "id")))
        .map(super::public_boundary)
        .collect::<Result<Vec<_>>>()?;
    Ok(json!({
        "nodes": nodes,
        "pinnedNodeId": record["pinnedNodeId"],
        "preferredNodeId": record["preferredNodeId"],
    }))
}

/// The local controller follows the same expiring ownership rule as remote nodes.
pub async fn renew_local(s: &Service, run_id: &str) -> Result<()> {
    let checkpoint = super::checkpoint(s, run_id).await?;
    if checkpoint["nodeId"] != LOCAL_NODE_ID {
        return Ok(());
    }
    let Some(attempt) = checkpoint["runnerId"].as_str() else {
        return Ok(());
    };
    let lease_ms = super::settings::lease_ms(s).await?;
    let owned = attempt.to_owned();
    let run_id = run_id.to_owned();
    let grant = s
        .store
        .transaction(move |db| {
            let run = db
                .run(&run_id)?
                .ok_or_else(|| Error::not_found("Conversation removed."))?;
            let agent = db
                .agent_snapshot(super::run_agent(&run))?
                .unwrap_or_default();
            let mut record = db
                .attempt(&owned)?
                .ok_or_else(|| Error::conflict("Attempt removed."))?;
            if record.released
                || record.node_id != LOCAL_NODE_ID
                || super::db_checkpoint(db, &run_id)?["runnerId"] != owned
                || !super::agent_allows(&agent, LOCAL_NODE_ID)
            {
                return Err(Error::conflict("Execution no longer authorized."));
            }
            let grant = crate::worker::held::execution_lease(db, &run, &owned, lease_ms, now())?;
            if grant.remaining_ms == 0 {
                return Err(Error::conflict("Execution no longer authorized."));
            }
            record.lease_required = true;
            record.lease_duration_ms = Some(
                record
                    .lease_duration_ms
                    .unwrap_or(0)
                    .max(grant.remaining_ms),
            );
            db.save_attempt(&record)?;
            Ok(grant)
        })
        .await?;
    // Record an upper bound even if the acknowledgement is lost.
    super::record_lease(s, attempt, grant.remaining_ms + 3000).await?;
    let response = s
        .http
        .post(format!("{}/runs/{attempt}/lease", s.config.runner_url))
        .bearer_auth(super::runner_secret(s).await?)
        .json(&grant)
        .timeout(std::time::Duration::from_secs(3))
        .send()
        .await
        .map_err(|_| Error::unavailable("Local execution lease unavailable."))?;
    if !response.status().is_success() {
        return Err(Error::unavailable(
            "Local controller rejected execution lease.",
        ));
    }
    Ok(())
}

#[cfg(test)]
use crate::attempt_fixture::*;

#[cfg(test)]
use crate::run_fixture::DbRunFixture;

#[cfg(test)]
mod preparation_measurements;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::node_fixture::DbNodeFixture;

    #[test]
    fn elastic_starts_leave_half_the_quota_for_growth_and_respect_inode_pressure() {
        use super::super::{
            disk_capacity::{MIB, WorkQuotaGeometry},
            workspace::WorkSeed,
        };
        let geometry = WorkQuotaGeometry {
            total_bytes: 128 * 1024 * MIB,
            workload_inodes: 1_280_000,
            allocation_unit: 4096,
        };
        let size = |gib, inodes| {
            elastic_start_mib(
                WorkSeed {
                    payload_bytes: gib * 1024 * MIB,
                    inodes,
                },
                geometry,
            )
        };
        assert_eq!(size(1u64, 10), 4096);
        assert_eq!(size(3, 10), 8192);
        assert_eq!(size(0, 20_001), 8192);
        assert_eq!(size(6, 10), 16384);
        assert_eq!(size(20, 10), 32768);
    }

    #[test]
    fn disk_wait_shows_a_current_shortfall_while_another_node_retires_disks() {
        let selection = || {
            Error::unavailable(shortage(&[
                disk_wait("Titan", 2_150_000_000, "staging reserve"),
                "Vega is retiring a disk in the background".into(),
            ]))
        };
        let waiting = Pressure::Waiting("Vega".to_owned().into());
        let measuring = Pressure::Measuring("Vega".to_owned().into());

        let shortage = selection().message;
        assert_eq!(waiting.wait(Err(selection())).message, shortage);
        let retry = measuring.wait(Err(selection()));
        assert_eq!(retry.message, shortage);
        assert_eq!(retry.code.as_deref(), Some(RECLAMATION_MEASUREMENT_PENDING));

        let checking = super::shortage(&[
            "Titan is measuring disk capacity".into(),
            "Vega is retiring a disk in the background".into(),
        ]);
        assert_eq!(
            waiting.wait(Err(Error::unavailable(&checking))).message,
            checking
        );

        // A newly selected destination must not inherit Titan's shortage.
        let moved = waiting.wait(Ok(Vec::new()));
        assert!(moved.message.contains("while Vega"));
        assert!(!moved.message.contains("Titan"));
    }

    #[test]
    fn disk_wait_preserves_punctuation_in_the_measured_candidate() {
        let name = "Paris; Titan";
        let other = "Vega is measuring disk capacity";
        let full = shortage(&[
            other.into(),
            disk_wait(name, 2_150_000_000, "staging reserve"),
        ]);
        let prefix = "Waiting for capacity.";
        let previous = format!("{prefix} {full}");
        let wait = crate::worker::disk_wait(&previous).unwrap();
        assert_eq!(wait.node_name.as_deref(), Some(name));
        assert_eq!(wait.shortfall_gb.as_deref(), Some("2.15"));
    }

    #[tokio::test]
    async fn capacity_wait_explains_the_limiting_resource_on_the_named_node() {
        use super::super::disk_capacity::{MIB, report};
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let id = crate::config::id();
                let mut node = json!({
                    "id": id, "name": "Titan", "accepting": true, "lastSeen": now(),
                    "executionReady": true, "runtimeId": super::super::component_runtime(),
                    "capabilities": {"backend": "native"},
                    "limits": {"cpu": 2, "memoryMiB": 4096, "diskMiB": 100 * 1024},
                    "slots": 4,
                });
                db.put_node_fixture(&node)?;
                let run = json!({
                    "id": "waiting",
                    "resources": { "diskMiB": 32768 },
                    "snapshot": { "agent": { "access": { "backend": "native" } } },
                });
                let mut snapshot = Snapshot {
                    access: json!({"backend": "native", "nodes": [id]}),
                    priorities: vec![],
                    checkpoint: Value::Null,
                    retiring: vec![], claims: Claims::default(),
                    nodes: vec![node.clone()],
                    attempts: vec![attempt(&json!({
                        "id": "live", "nodeId": id, "resources": {"diskMiB": 32768}
                    }))?],
                    volumes: vec![],
                };
                let reason = |snapshot: &Snapshot| {
                    let request = Request::new(&run, &snapshot.access, &snapshot.checkpoint);
                    let error = snapshot.select(db, &request, true).err().unwrap();
                    assert!(is_no_capacity(&error));
                    error.message
                };
                snapshot.retiring.push(id.clone());
                assert!(reason(&snapshot).contains("Titan is retiring the previous disk in the background"));
                snapshot.retiring.clear();
                assert!(reason(&snapshot).contains("Titan is measuring disk capacity"));
                snapshot.checkpoint = json!({
                    "nativePreparationRefusedNode": id,
                    "nativePreparationRefusedAt": now(),
                });
                assert!(reason(&snapshot).contains("Titan is awaiting a fresh capacity measurement"));
                snapshot.nodes[0]["accepting"] = false.into();
                assert!(!reason(&snapshot).contains("Titan"));
                snapshot.nodes[0]["accepting"] = true.into();
                snapshot.checkpoint = Value::Null;
                report(
                    db,
                    &mut node,
                    &json!({
                        "capturedAt": now(), "usedBytes": 10 * 1024 * MIB,
                        "freeBytes": 64 * 1024 * MIB - 2_500_000_000u64, "ownedBytes": {},
                        "requests": [], "stamp": {"bootId": "test", "bootMs": 1},
                        "independentStorageGeneration": "",
                    }),
                )?;
                snapshot.nodes[0] = node;
                let message = reason(&snapshot);
                assert!(message.contains("Titan needs 2.50 GB more"), "{message}");
                assert!(message.contains("active allocations"));
                snapshot.nodes[0]["limits"]["diskMiB"] = (64 * 1024).into();
                assert!(reason(&snapshot).contains("pool quota"));
                snapshot.nodes[0]["slots"] = 1.into();
                let message = reason(&snapshot);
                assert!(message.contains("Titan has 0 free slots"));
                assert!(!message.contains("disk"));
                snapshot.nodes[0]["slots"] = 4.into();
                snapshot.nodes[0]["pressure"] = "memory".into();
                assert!(reason(&snapshot).contains("Titan has 3 free slots; check memory"));

                snapshot.nodes[0]["pressure"] = super::super::disk_capacity::STAGING_PRESSURE.into();
                let mut sample = json!({
                    "capturedAt": now(), "usedBytes": 10 * 1024 * MIB,
                    "freeBytes": 30 * 1024 * MIB, "ownedBytes": {},
                    "requests": [], "stamp": {"bootId": "test", "bootMs": 2},
                    "independentStorageGeneration": "",
                    "staging": {
                        "storagePolicyGeneration": 0, "sharesPool": false,
                        "headroomBytes": 0, "headroomDeficitBytes": 2_000_000_000u64,
                        "allocationUnit": 4096, "freeInodes": 1000000, "workPoolFreeInodes": 1000000,
                        "workQuota": {
                            "totalBytes": 100 * 1024 * MIB, "workloadInodes": 1000000, "allocationUnit": 4096
                        }
                    }
                });
                report(db, &mut snapshot.nodes[0], &sample)?;
                let message = reason(&snapshot);
                assert!(message.contains("Titan needs 2.01 GB more disk space (staging reserve)"), "{message}");
                sample["staging"]["freeInodes"] = 0.into();
                report(db, &mut snapshot.nodes[0], &sample)?;
                assert!(reason(&snapshot).contains("lacks free inodes for staging"));

                snapshot.nodes[0]["limits"]["diskMiB"] = (100 * 1024).into();
                snapshot.attempts.clear();
                sample["staging"]["freeInodes"] = 1000000.into();
                sample["freeBytes"] = (70 * 1024 * MIB).into();
                report(db, &mut snapshot.nodes[0], &sample)?;
                let mut preparation = super::super::workspace::empty_preparation_bound();
                preparation.staging_bytes = 4 * 1024 * MIB;
                let mut request = Request::new(&run, &snapshot.access, &snapshot.checkpoint);
                request.preparation = PreparationProof::Measured(preparation);
                let message = snapshot.select(db, &request, true).err().unwrap().message;
                assert!(message.contains("Titan needs 6.30 GB more disk space (staging reserve)"), "{message}");

                snapshot.nodes[0]["pressure"] = Value::Null;
                sample["freeBytes"] = (30 * 1024 * MIB).into();
                sample["staging"]["sharesPool"] = true.into();
                sample["staging"]["headroomBytes"] = (30 * 1024 * MIB).into();
                sample["staging"]["headroomDeficitBytes"] = 0.into();
                report(db, &mut snapshot.nodes[0], &sample)?;
                let message = snapshot.select(db, &request, true).err().unwrap().message;
                assert!(message.contains("Titan needs 6.45 GB more"), "{message}");

                snapshot.attempts.push(attempt(&json!({
                    "id": "previous", "runId": "waiting", "nodeId": id,
                    "released": true, "diskMaterialized": true, "createdAt": now() - 5000,
                }))?);
                sample["freeBytes"] = (70 * 1024 * MIB).into();
                sample["retainedQuota"] = json!({
                    "waiting": {"attemptId": "previous", "bytes": 32 * 1024 * MIB, "inodes": 10, "initialized": true}
                });
                sample["staging"]["sharesPool"] = false.into();
                sample["staging"]["workPoolFreeInodes"] = 0.into();
                report(db, &mut snapshot.nodes[0], &sample)?;
                let message = snapshot.select(db, &request, true).err().unwrap().message;
                assert!(message.contains("lacks free inodes"), "{message}");
                sample["staging"]["workPoolFreeInodes"] = 1000000.into();
                report(db, &mut snapshot.nodes[0], &sample)?;
                assert!(snapshot.select(db, &request, true).is_ok());
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn small_vm_pool_can_prepare_the_granted_image_with_metadata() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path();
        let disk = state.join("disks").join(crate::config::id());
        let image = state.join("images/current");
        std::fs::create_dir_all(&image).unwrap();
        std::fs::write(image.join("root.ext4"), vec![1; 1024 * 1024]).unwrap();
        std::fs::write(image.join("vmlinux"), b"kernel").unwrap();
        let pool = crate::microvm::pool::Pool::new(
            state.into(),
            image,
            tokio_util::sync::CancellationToken::new(),
            1,
        )
        .await
        .unwrap();
        let health = serde_json::to_value(pool.health().await).unwrap();
        let runtime = health["runtime_disk_mi_b"].as_u64().unwrap();
        assert!(runtime >= 2);
        let budget = json!({
            "slots": 1,
            "limits": {"cpu": 1, "memoryMiB": 1024, "diskMiB": 256 + runtime},
        });
        let config = budget.clone();
        let store = crate::store::Store::open(&state.join("manager")).unwrap();
        let granted = store
            .transaction(move |db| {
                let id = crate::config::id();
                report_vm_disk(db, &id, &health)?;
                let node = json!({
                    "id": id, "accepting": true, "lastSeen": now(), "executionReady": true,
                    "runtimeId": super::super::component_runtime(), "limits": config["limits"],
                    "capabilities": {"kvm": true, "diskMiB": 131072, "diskTotalMiB": 262144},
                    "usage": {"diskMiB": runtime},
                });
                let snapshot = Snapshot {
                    access: json!({"backend": "firecracker", "nodes": [id]}),
                    priorities: vec![],
                    checkpoint: Value::Null,
                    retiring: vec![],
                    claims: Claims::default(),
                    nodes: vec![node],
                    attempts: vec![],
                    volumes: vec![],
                };
                let run = json!({"chatId": "new"});
                let request = Request::new(&run, &snapshot.access, &snapshot.checkpoint);
                let fresh = snapshot.select(db, &request, true)?.resources;
                let retained = json!({"chatId": "existing", "resources": {"diskMiB": 200}});
                let request = Request::new(&retained, &snapshot.access, &snapshot.checkpoint);
                assert_eq!(
                    snapshot.select(db, &request, true)?.resources.disk_mi_b,
                    200
                );
                Ok(fresh)
            })
            .await
            .unwrap();
        assert_eq!(granted.disk_mi_b, 128);
        let size = granted.disk_mi_b * super::super::disk_capacity::MIB;
        let context =
            json!({"owner": "small-pool", "policy": {"reserveMiB": 64, "reservePercent": 1}});
        let policy = crate::storage::policy::for_node(&context["policy"]).unwrap();
        std::fs::write(
            state.join(crate::microvm::budget::FILE),
            serde_json::to_vec(&budget).unwrap(),
        )
        .unwrap();
        let reservation = crate::storage::reservation::reserve(state, &disk, size, &policy)
            .await
            .unwrap();
        crate::storage::image::prepare(
            &disk,
            size,
            &context,
            &tokio_util::sync::CancellationToken::new(),
        )
        .await
        .unwrap();
        reservation.release().await.unwrap();
    }

    #[test]
    fn vm_growth_needs_physical_space_and_quota_after_crediting_the_current_image() {
        use super::super::disk_capacity::MIB;
        let run = json!({"chatId": "waiting"});
        let request = Request::new(&run, &Value::Null, &Value::Null);
        let mut node = json!({
            "id": "vm",
            "capabilities": {"diskMiB": 65509, "diskTotalMiB": 898097},
            "limits": {"diskMiB": 428083},
            "usage": {"diskMiB": 341874},
        });
        let policy = Policy {
            reserve_percent: 5,
            reserve_mi_b: 10240,
        };
        let deficit = |node: &Value, volumes: &[Value], attempts: &[Attempt]| {
            Fleet { volumes, attempts }.vm_deficit(&request, node, &defaults(), &policy, 0)
        };
        let missing = (44905 + 32768 + VM_METADATA_MIB - 65509) * MIB;
        assert_eq!(deficit(&node, &[], &[]).physical, missing);
        let mut image = json!({
            "nodeId": "vm", "runId": "waiting", "storageMode": "vm-image",
            "materialized": true, "diskMiB": 16384,
        });
        let pending = attempt(&json!({
            "id": "other", "nodeId": "vm", "runId": "other", "resources": {"diskMiB": 8192},
        }))
        .unwrap();
        assert_eq!(deficit(&node, std::slice::from_ref(&image), &[]).bytes(), 0);
        assert!(deficit(&node, std::slice::from_ref(&image), &[pending]).physical > 0);
        image["measuredDiskMiB"] = 16384.into();
        node["limits"]["diskMiB"] = (341874 + 16384 + VM_METADATA_MIB - 1).into();
        assert_eq!(
            deficit(&node, std::slice::from_ref(&image), &[]).budget,
            MIB
        );
        image["nodeId"] = "elsewhere".into();
        assert_eq!(
            deficit(&node, std::slice::from_ref(&image), &[]).physical,
            missing
        );
        image["nodeId"] = "vm".into();
        image["measuredDiskMiB"] = Value::Null;
        image["diskMiB"] = IMAGE_HEADROOM_MIB.into();
        assert_eq!(
            deficit(&node, std::slice::from_ref(&image), &[]).physical,
            missing
        );
        image["measuredDiskMiB"] = IMAGE_HEADROOM_MIB.into();
        assert_eq!(
            deficit(&node, std::slice::from_ref(&image), &[]).physical,
            missing - IMAGE_HEADROOM_MIB * MIB
        );
        image["materialized"] = false.into();
        assert_eq!(
            deficit(&node, std::slice::from_ref(&image), &[]).physical,
            missing
        );

        // Only the four MiB from an interrupted initialization make the
        // retry fit. A placeholder alone cannot confer that credit.
        node["limits"]["diskMiB"] = 428083.into();
        node["capabilities"]["diskMiB"] = (44905 + 32768 + VM_METADATA_MIB - 4).into();
        assert_eq!(deficit(&node, &[], &[]).physical, 4 * MIB);
        image["materialized"] = true.into();
        image["measuredDiskMiB"] = 4.into();
        assert_eq!(deficit(&node, std::slice::from_ref(&image), &[]).bytes(), 0);

        // A 50.125 MiB image was billed as 51 MiB in a legacy volume.
        // Even a rounded-down usage sample must reject this tight quota.
        node["limits"]["diskMiB"] = 33793.into();
        node["usage"]["diskMiB"] = 1074.into();
        image["diskMiB"] = 51.into();
        for measured in [Value::Null, json!(50)] {
            image["measuredDiskMiB"] = measured;
            assert_eq!(
                deficit(&node, std::slice::from_ref(&image), &[]).budget,
                MIB
            );
        }
    }

    #[tokio::test]
    async fn vm_disk_pressure_reports_the_full_quota_deficit_and_still_blocks_stale_capacity() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let id = crate::config::id();
                let node = json!({
                    "id": id, "name": "VM", "accepting": true, "lastSeen": now(),
                    "executionReady": true, "runtimeId": super::super::component_runtime(),
                    "capabilities": {"kvm": true, "diskMiB": 131072, "diskTotalMiB": 262144},
                    "limits": {"cpu": 2, "memoryMiB": 4096, "diskMiB": 65536},
                    "usage": {"diskMiB": 66560}, "pressure": "disk",
                });
                let run = json!({
                    "id": "waiting", "snapshot": {"agent": {"access": {"backend": "firecracker"}}}
                });
                let mut snapshot = Snapshot {
                    access: json!({"backend": "firecracker", "nodes": [id]}),
                    priorities: vec![],
                    checkpoint: Value::Null,
                    retiring: vec![],
                    claims: Claims::default(),
                    nodes: vec![node],
                    attempts: vec![],
                    volumes: vec![],
                };
                let request = Request::new(&run, &snapshot.access, &snapshot.checkpoint);
                let message = snapshot.select(db, &request, true).err().unwrap().message;
                assert!(
                    message.contains("VM needs 35.44 GB more disk space (pool quota)"),
                    "{message}"
                );
                snapshot.nodes[0]["usage"]["diskMiB"] = 0.into();
                let message = snapshot.select(db, &request, true).err().unwrap().message;
                assert!(message.contains("VM reports disk pressure"), "{message}");
                snapshot.nodes[0]["pressure"] = Value::Null;
                assert!(snapshot.select(db, &request, true).is_ok());

                // A healthy spare can stay resident indefinitely. Its blocks
                // fit once, but charging them twice would prevent its own claim.
                snapshot.nodes[0]["usage"]["diskMiB"] = 4352.into();
                snapshot.nodes[0]["limits"]["diskMiB"] = 37064.into();
                snapshot.nodes[0]["capabilities"]["diskMiB"] = 45_824.into();
                assert!(snapshot.select(db, &request, true).is_err());
                report_vm_disk(db, &id, &json!({"ready": 1, "ready_disk_mi_b": 256}))?;
                assert!(snapshot.select(db, &request, true).is_ok());
                report_vm_disk(db, &id, &json!({"ready": 0}))?;
                assert!(snapshot.select(db, &request, true).is_err());
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn restart_releases_unowned_staging_for_first_environments() {
        use crate::{config::id, worker::checkpoint::RunCheckpoint};

        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store.transaction(|db| {
            let node = id();
            db.put_node_fixture(&json!({"id": node, "capabilities": {"backend": "native"}}))?;
            let mut cases = Vec::new();
            for (automatic, claimed, materialized, changed) in [
                (false, false, false, false),
                (true, false, false, false),
                (true, true, false, false),
                (true, true, true, false),
                (true, false, false, true),
            ] {
                let run = id();
                let attempt = id();
                let revision = id();
                db.add_run_fixture(
                    &json!({
                        "id": run, "taskId": id(), "status": "running", "createdAt": 0,
                        "executionBackend": "native",
                        "environmentAdmissionRevision": if changed { id() } else { revision.clone() },
                        "snapshot": {"agent": {"access": {"backend": "native"}}},
                    }),
                )?;
                db.put_attempt_fixture(&json!({
                    "id": attempt, "runId": run, "nodeId": node, "released": false,
                    "diskMaterialized": materialized, "leaseRequired": false,
                }))?;
                let mut volume = json!({
                    "id": format!("{run}:{node}"), "runId": run, "nodeId": node,
                    "materialized": false, "diskMiB": 32 * 1024,
                });
                if automatic {
                    volume["automaticAdmissionAttempt"] = attempt.clone().into();
                    volume["automaticAdmissionRevision"] = revision.into();
                }
                db.put("node-volumes", &volume)?;
                super::super::disk_capacity::reserve_stage(
                    db, &attempt, &node, super::super::disk_capacity::StagingCharge {
                        bytes: 1024, inodes: 1, work_inodes: 2, shares_pool: true,
                    },
                )?;
                if claimed {
                    RunCheckpoint::from_value(json!({
                        "runnerId": attempt, "nodeId": node,
                        "prepared": {"backend": "native", "isolated": true},
                    }))?
                        .store_in(db, &run)?;
                }
                cases.push((run, attempt, automatic && !materialized && !changed, claimed, materialized));
            }

            release_unclaimed(db, None)?;
            for (run, attempt, rolls_back, claimed, materialized) in cases {
                assert_eq!(db.attempt(&attempt)?.unwrap().released, !materialized);
                assert_eq!(super::super::disk_capacity::has_stage(db, &attempt)?, materialized);
                if claimed {
                    let saved = RunCheckpoint::load_in(db, &run)?.unwrap();
                    assert_eq!(saved.runner_id().is_some(), materialized);
                    assert_eq!(saved.prepared_before_placement(), !materialized);
                }
                let current = db.run(&run)?.unwrap();
                assert_eq!(current["snapshot"]["agent"]["access"]["backend"],
                    if rolls_back { "auto" } else { "native" });
            }
            Ok(())
        }).await.unwrap();
    }

    #[tokio::test]
    async fn released_auto_startup_refusal_prefers_an_authorized_vm_on_the_next_queued_attempt() {
        use crate::config::id;
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store.transaction(|db| {
            let native = id();
            let vm = id();
            let run_id = id();
            let attempt_id = id();
            let refused_at = now() - 31_000;
            let node = |id: &str, backend: &str| json!({
                "id": id, "name": id, "accepting": true, "lastSeen": now(),
                "executionReady": true, "runtimeId": super::super::component_runtime(),
                "capabilities": {"backend": backend, "kvm": true, "diskMiB": 65536},
                "limits": {"cpu": 2, "memoryMiB": 4096, "diskMiB": 65536},
                "slots": 2,
            });
            let primary = node(&native, "native");
            let fallback = node(&vm, "firecracker");
            let primary = db.put_node_fixture(&primary)?;
            db.put_node_fixture(&fallback)?;
            db.add_run_fixture(&json!({
                "id": run_id, "taskId": id(), "createdAt": now(), "status": "queued",
                "snapshot": {"agent": {"access": {"backend": "auto", "nodes": [&native, &vm]}}},
            }))?;
            let run = db.run(&run_id)?.unwrap();
            let access = json!({"backend":"auto","nodes":[&native,&vm]});
            let request = Request::new(&run, &access, &Value::Null);
            let bound = admit(db, &request, &Candidate {
                rejected: Vec::new(),
                preferred: false, priority: 0, headroom: 1.0, node: primary.clone(),
                spare: true,
                resources: request.resources_for(&primary).unwrap(),
                staging_required: false,
                staging_charge: None,
                full_native_seed: false,
                archive_only: false,
            }, &[], &attempt_id)?;
            assert_eq!(bound["automaticBackend"], true);
            assert_eq!(db.run(&run_id)?.unwrap()["snapshot"]["agent"]["access"]["backend"], "native");
            let mut attempt = db.attempt(&attempt_id)?.unwrap();
            attempt.disk_materialized = true;
            db.save_attempt(&attempt)?;
            let volume_id = format!("{run_id}:{native}");
            let mut volume = db.get("node-volumes", &volume_id)?.unwrap();
            volume["materialized"] = true.into();
            volume["materializedBy"] = attempt_id.clone().into();
            db.put("node-volumes", &volume)?;
            db.update_run_placement(&run_id, super::super::run_placement::PlacementChanges {
                node_id: Some(Some(native.clone())), ..Default::default()
            })?;
            db.save_checkpoint_boundary(&run_id, &json!({
                "nodeId": native, "runnerId": attempt_id, "startRejected": true,
                "nativePreparationRefusedAt": refused_at, "automaticBackendAdmission": bound["automaticBackend"],
            }))?;
            release_in(db, &attempt_id)?;
            assert!(!db.attempt(&attempt_id)?.unwrap().disk_materialized);
            let volume = db.get("node-volumes", &volume_id)?.unwrap();
            assert_eq!(volume["diskMiB"], 0);
            assert_eq!(volume["materialized"], false);
            assert_eq!(volume["stagingCleanup"], true);
            let run = db.run(&run_id)?.unwrap();
            assert_eq!(run["snapshot"]["agent"]["access"]["backend"], "auto");
            let attempts = db.attempts()?;
            let mut checkpoint = super::super::db_checkpoint(db, &run_id)?;
            allow_retry_placement(&mut checkpoint, &run, &attempts);
            let mut snapshot = Snapshot {
                access, priorities: vec![json!(native), json!(vm)], checkpoint,
                nodes: vec![primary, fallback], attempts, volumes: Vec::new(), retiring: Vec::new(), claims: Claims::default(),
            };
            let request = Request::new(&run, &snapshot.access, &snapshot.checkpoint);
            let selected = snapshot.select(db, &request, true)?;
            assert_eq!(selected.node["id"], vm);
            snapshot.nodes[1]["accepting"] = false.into();
            assert_eq!(snapshot.select(db, &request, true)?.node["id"], native);
            admit(db, &request, &selected, &snapshot.attempts, &id())?;
            assert_eq!(db.run(&run_id)?.unwrap()["snapshot"]["agent"]["access"]["backend"], "firecracker");
            Ok(())
        }).await.unwrap();
    }

    #[test]
    fn a_released_initial_native_preparation_refusal_does_not_pin_automatic_admission() {
        let captured = now() - 1;
        let mut checkpoint = json!({
            "nodeId": "preferred", "runnerId": "attempt", "startRejected": true,
            "nativePreparationRefusedAt": captured,
        });
        let run = json!({"chatId":"run","resources":{"diskMiB":32768},
            "environmentExpiredAt": captured - 1000,
            "snapshot":{"agent":{"access":{"backend":"native"}}}});
        let access = json!({"backend":"native","nodes":["preferred","fallback"]});
        let mut attempt = crate::attempt_fixture::attempt(
            &json!({"id":"attempt", "runId":"run", "nodeId":"preferred"}),
        )
        .unwrap();
        allow_retry_placement(&mut checkpoint, &run, std::slice::from_ref(&attempt));
        assert_eq!(checkpoint["nodeId"], "preferred");
        attempt.released = true;
        let mut fixed = checkpoint.clone();
        fixed["fixedDestinationAdmission"] = true.into();
        allow_retry_placement(&mut fixed, &run, std::slice::from_ref(&attempt));
        assert_eq!(fixed["nodeId"], "preferred");
        // Publication already consumed the explicit target, but the next
        // reservation reads the durable placement choice from its checkpoint.
        let fixed_again = Request::new(&run, &access, &fixed).fixed_destination("preferred");
        assert!(fixed_again);
        fixed["fixedDestinationAdmission"] = fixed_again.into();
        let mut second = attempt.clone();
        second.id = "second".into();
        fixed["runnerId"] = second.id.clone().into();
        allow_retry_placement(&mut fixed, &run, &[second]);
        assert_eq!(fixed["nodeId"], "preferred");
        allow_retry_placement(&mut checkpoint, &run, &[attempt]);
        assert!(checkpoint["nodeId"].is_null());

        let node = |id| {
            json!({
                "id": id, "accepting": true, "lastSeen": now(),
                "executionReady": true, "runtimeId": super::super::component_runtime(),
                "capabilities": {"backend": "native"},
            "limits": {"cpu": 2, "memoryMiB": 4096, "diskMiB": 16384},
                "diskCapacity": {"capturedAt": captured, "freeBytes": 1,
                    "usedBytes": 0, "ownedBytes": {}, "requests": []},
            })
        };
        let request = Request::new(&run, &access, &checkpoint);
        let mut preferred = node("preferred");
        assert!(!request.eligible(&preferred, true));
        assert!(request.eligible(&node("fallback"), true));
        assert_eq!(
            request.resources_for(&node("fallback")).unwrap().disk_mi_b,
            16256
        );
        preferred["diskCapacity"]["capturedAt"] = (captured + 1).into();
        assert!(request.eligible(&preferred, true));
    }

    #[tokio::test]
    async fn placement_check_uses_a_pin_set_after_the_worker_read_its_request() {
        use crate::config::id;
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store
            .transaction(|db| {
                let primary = id();
                let pinned = id();
                let agent = crate::agent_fixture::profile(json!({
                    "id": id(), "access": {"backend": "auto", "nodes": [&primary, &pinned]},
                }))?;
                db.save_agent(&agent)?;
                for (node, accepting) in [(&primary, true), (&pinned, false)] {
                    db.put_node_fixture(&json!({
                        "id": node, "name": node, "accepting": accepting, "lastSeen": now(),
                        "executionReady": true, "runtimeId": super::super::component_runtime(),
                        "capabilities": {"kvm": true, "diskMiB": 65536},
                        "limits": {"cpu": 1, "memoryMiB": 512, "diskMiB": 32768},
                        "slots": 1,
                    }))?;
                }
                let run = id();
                db.add_run_fixture(&json!({
                    "id": run, "taskId": id(), "createdAt": now(), "status": "queued",
                    "snapshot": {"agent": agent}, "preferredNodeId": primary,
                }))?;
                let cached = db.run(&run)?.unwrap();
                assert!(
                    check_in(
                        db,
                        &cached,
                        true,
                        &HashSet::new(),
                        PreparationProof::ProtocolBound
                    )?
                    .0
                    .is_ok()
                );
                let first = id();
                let placement =
                    reserve_in(db, &cached, &first, true, PreparationProof::ProtocolBound)?;
                assert_eq!(placement["nodeId"], primary);
                let mut checkpoint = crate::worker::checkpoint::RunCheckpoint::from_value(json!({
                    "runnerId": first, "nodeId": primary,
                    "prepared": {"backend": "firecracker", "isolated": true},
                }))?;
                checkpoint.store_in(db, &run)?;
                configure_in(db, &run, Some(json!({"pinnedNodeId": pinned})))?;
                let current = db.run(&run)?.unwrap();
                assert_eq!(
                    cached["environmentAdmissionRevision"],
                    current["environmentAdmissionRevision"]
                );
                assert_eq!(current["pinnedNodeId"], pinned);
                let (result, pressure) = check_in(
                    db,
                    &cached,
                    true,
                    &HashSet::new(),
                    PreparationProof::ProtocolBound,
                )?;
                assert!(is_no_capacity(&result.unwrap_err()));
                assert!(pressure.is_none());
                assert!(is_no_capacity(
                    &reserve_in(db, &cached, &id(), true, PreparationProof::ProtocolBound)
                        .unwrap_err()
                ));
                let revision = cached["environmentAdmissionRevision"].clone();
                let refused = publish_admission(db, &run, &first, &revision).unwrap_err();
                assert!(is_no_capacity(&refused));
                assert!(!db.attempt(&first)?.unwrap().disk_materialized);
                release_before_publication(db, &first, &revision, &mut checkpoint)?;
                checkpoint.store_in(db, &run)?;
                assert!(checkpoint.runner_id().is_none());
                assert!(checkpoint.node_id.is_none());
                let current = db.run(&run)?.unwrap();
                assert_eq!(current["snapshot"]["agent"]["access"]["backend"], "auto");
                let mut changed = db.node_boundary(&pinned)?.unwrap();
                changed["accepting"] = true.into();
                db.put_node_fixture(&changed)?;
                let next = reserve_in(db, &current, &id(), true, PreparationProof::ProtocolBound)?;
                assert_eq!(next["nodeId"], pinned);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn reservation_reclaims_idle_space_for_a_queued_conversation_at_the_pool_limit() {
        check_pool_limit_reclamation(0, false, Neighbor::Running).await;
    }

    #[tokio::test]
    async fn titan_reclaims_when_quota_usage_exceeds_verified_reflink_backing() {
        check_pool_limit_reclamation(20, false, Neighbor::Running).await;
    }

    #[tokio::test]
    async fn titan_expired_resume_scan_does_not_block_independent_pressure() {
        check_pool_limit_reclamation(20, true, Neighbor::Running).await;
    }

    #[tokio::test]
    async fn an_idle_environment_gives_way_before_an_inactive_conversation_loses_its_files() {
        check_pool_limit_reclamation(0, false, Neighbor::Idle).await;
    }

    #[tokio::test]
    async fn a_shortfall_left_by_closed_idle_environments_still_reclaims_inactive_files() {
        check_pool_limit_reclamation(0, false, Neighbor::IdleKeepingDisk).await;
    }

    /// What keeps the first node of the agent from taking the queued work.
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum FirstNode {
        LacksSlot,
        LacksDisk,
        /// As above, and the agent may use no other node.
        Alone,
        /// Closing the idle environment does not return its allowance.
        KeepsDisk,
        /// The idle environment is not what the node lacks.
        TooSmall,
        /// The agent ranks no node, so either serves equally.
        Unranked,
        /// Its free slot is kept for people, and this is background work.
        LacksUnreservedSlot,
        /// A person can take that slot, and the agent may use no other node.
        KeepsSlotForPerson,
    }

    #[tokio::test]
    async fn an_idle_environment_does_not_take_a_node_from_other_work() {
        for (first, closes, chosen) in [
            (FirstNode::LacksSlot, true, 0),
            (FirstNode::LacksDisk, true, 0),
            (FirstNode::Alone, true, 0),
            (FirstNode::KeepsDisk, true, 1),
            (FirstNode::TooSmall, false, 1),
            (FirstNode::Unranked, false, 1),
            (FirstNode::LacksUnreservedSlot, true, 0),
            (FirstNode::KeepsSlotForPerson, false, 0),
        ] {
            let (closed, node) = place_beside_idle(first).await;
            assert_eq!((closed, node), (closes, chosen), "{first:?}");
        }
    }

    /// Place work on two nodes while an idle environment uses the first one.
    /// Returns whether that environment closed, and the index of the chosen node.
    async fn place_beside_idle(first: FirstNode) -> (bool, usize) {
        use super::super::disk_capacity::{MIB, report};
        use crate::config::id;

        let directory = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(directory.path()))
            .await
            .unwrap();
        let nodes = [id(), id()];
        let (idle, resting) = (id(), id());
        let (owner, attempt, ids) = (idle.clone(), resting.clone(), nodes.clone());
        let incoming = service
            .store
            .transaction(move |db| {
                let at = now();
                let gib = 1024 * MIB;
                let principal = id();
                let alone = matches!(first, FirstNode::Alone | FirstNode::KeepsSlotForPerson);
                let reserved = matches!(
                    first,
                    FirstNode::LacksUnreservedSlot | FirstNode::KeepsSlotForPerson
                );
                let allowed = if alone { &ids[..1] } else { &ids[..] };
                let agent = crate::agent_fixture::profile(json!({
                    "id": id(),
                    "access": { "backend": "native", "nodes": allowed },
                    "nodePriorities": if first == FirstNode::Unranked { json!([]) } else { json!(ids) },
                }))?;
                db.save_agent(&agent)?;
                db.set("native-authority", &json!({
                    "observedAt": at,
                    "accounts": { (&principal): { "accessId": "one" } },
                }), None)?;
                // Two 32 GiB allowances fit beside 64 GiB of use, but not in 116 GiB.
                let limits = match first {
                    FirstNode::LacksSlot => (180, 2),
                    FirstNode::TooSmall => (80, 4),
                    _ if reserved => (180, 4),
                    _ => (116, 4),
                };
                for (node, (disk, slots)) in ids.iter().zip([limits, (180, 4)]) {
                    let mut record = json!({
                        "id": node, "name": node, "accepting": true, "lastSeen": at,
                        "executionReady": true, "runtimeId": super::super::component_runtime(),
                        "nativeEnabled": true, "nativeAccounts": [principal],
                        "nativeModeObserved": { "mode": "protected", "status": "applied" },
                        "capabilities": { "backend": "native" },
                        "limits": { "cpu": 2, "memoryMiB": 4096, "diskMiB": disk * 1024 },
                        "slots": slots,
                    });
                    report(db, &mut record, &json!({
                        "capturedAt": at, "stamp": { "bootId": "test", "bootMs": 10 },
                        "usedBytes": 64 * gib, "freeBytes": 100 * gib,
                        "observedFreeBytes": 100 * gib,
                        "independentStorageGeneration": "", "requests": [],
                        "ownedBytes": {}, "retainedBytes": {}, "reclaimable": {},
                        "staging": {
                            "storagePolicyGeneration": 0, "headroomBytes": 64 * gib,
                            "allocationUnit": 4096, "freeInodes": 2_000_000,
                            "workPoolFreeInodes": 2_000_000, "sharesPool": false,
                            "workQuota": {
                                "totalBytes": 164 * gib, "workloadInodes": 2_000_000,
                                "allocationUnit": 4096,
                            },
                        },
                    }))?;
                    db.put_node_fixture(&record)?;
                }
                let mut live = vec![(attempt, owner, 32)];
                if first == FirstNode::LacksSlot {
                    live.push((id(), id(), 32));
                }
                if reserved {
                    live.extend([(id(), id(), 1), (id(), id(), 1)]);
                }
                for (attempt, run, disk) in live {
                    db.put_attempt_fixture(&json!({
                        "id": attempt, "runId": run, "nodeId": ids[0], "createdAt": at - 1,
                        "resources": { "diskMiB": disk * 1024 },
                    }))?;
                }
                let (chat, message) = (id(), id());
                if first == FirstNode::KeepsSlotForPerson {
                    use crate::conversation_writers::{EntryWriter, record_message};
                    db.save_conversation_boundary(&json!({ "id": chat, "agentId": agent.id }))?;
                    db.put_message(&json!({
                        "id": message, "chatId": chat, "text": "Hello", "status": "sending",
                        "createdAt": at,
                    }))?;
                    record_message(db, &chat, &message, &EntryWriter::Person("person".into()))?;
                }
                db.add_run_fixture(&json!({
                    "chatId": chat, "status": "queued", "createdAt": at,
                    "chatExecution": { "messageId": message, "text": "Hello" },
                    "resources": { "diskMiB": 32 * 1024 },
                    "snapshot": { "agent": agent },
                    "nativeProvenanceUnknown": false,
                    "nativePrincipals": [principal], "nativeAuthorityNodes": ids,
                }))
            })
            .await
            .unwrap();
        let store = service.store.clone();
        service
            .worker
            .hold_idle_fixture(&idle, &nodes[0], async move {
                if first != FirstNode::KeepsDisk {
                    store
                        .transaction(move |db| release_in(db, &resting))
                        .await
                        .unwrap();
                }
            })
            .await;
        // Without another node, the first check already refuses this size.
        let checked = check(&service, &incoming).await;
        assert_eq!(checked.is_err(), first == FirstNode::Alone);
        assert!(service.worker.active.lock().await.contains_key(&idle));

        let seed = tempfile::tempdir().unwrap();
        let project = seed.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let authorization = crate::plugins::run_credentials::Authorization::new(
            &service,
            crate::capabilities::plugin_packages::Authority::default(),
            &crate::plugins::run_credentials::RunCredentials::default(),
        );
        let placed = reserve_prepared(
            &service,
            &incoming,
            &id(),
            seed.path(),
            &json!({ "projectRoot": project }),
            &authorization,
        )
        .await
        .unwrap();
        let closed = !service.worker.active.lock().await.contains_key(&idle);
        service.shutdown.cancel();
        let index = nodes.iter().position(|node| placed["nodeId"] == *node);
        (closed, index.unwrap())
    }

    /// Who uses the other allowance on the full node.
    #[derive(Clone, Copy, PartialEq)]
    enum Neighbor {
        Running,
        Idle,
        /// Closing it does not return its allowance.
        IdleKeepingDisk,
    }

    async fn check_pool_limit_reclamation(owned_gib: u64, expired_scan: bool, neighbor: Neighbor) {
        use super::super::disk_capacity::{MIB, report};
        use crate::config::id;

        let directory = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(directory.path()))
            .await
            .unwrap();
        let (active, live) = (id(), id());
        let (owner, attempt) = (active.clone(), live.clone());
        let (node, victim, incoming) = service.store.transaction(move |db| {
            let at = now();
            let gib = 1024 * MIB;
            let (node, principal, victim, previous) = (id(), id(), id(), id());
            let agent = crate::agent_fixture::profile(json!({
                "id": id(),
                "access": { "backend": "native", "nodes": [node] },
            }))?;
            db.save_agent(&agent)?;
            db.set("native-authority", &json!({
                "observedAt": at,
                "accounts": { (&principal): { "accessId": "one" } },
            }), None)?;

            let mut record = json!({
                "id": node, "name": node, "accepting": true, "lastSeen": at,
                "executionReady": true, "runtimeId": super::super::component_runtime(),
                "nativeEnabled": true, "nativeAccounts": [principal],
                "nativeModeObserved": { "mode": "protected", "status": "applied" },
                "capabilities": { "backend": "native" },
                "limits": { "cpu": 2, "memoryMiB": 4096, "diskMiB": 116 * 1024 },
                "slots": 4,
            });
            // Both grants are 32 GiB. At the 116 GiB limit, the deficit is
            // 12 GiB before credit. Only about 4 of the 20 GiB charged to
            // the active XFS project are independently backed.
            let start = (owned_gib > 0).then(|| json!({
                "fixedBytes": 56 * gib, "poolBytes": 164 * gib, "inodeBytes": 10 * gib,
            }));
            let mut sample = json!({
                "capturedAt": at, "stamp": { "bootId": "test", "bootMs": 10 },
                "usedBytes": 64 * gib, "freeBytes": 100 * gib, "observedFreeBytes": 100 * gib,
                "independentStorageGeneration": "", "requests": [],
                "reflinkPool": true, "reflinkPoolVerified": true,
                "ownedBytes": { (&live): owned_gib * gib },
                "preparedWorkAttempts": [live],
                "exclusivePoolUsage": {
                    "unownedPoolBytes": 64 * gib, "outsidePoolBytes": 0,
                    "usablePoolBytes": 164 * gib, "matchedAttempts": [live],
                    "xfsStart": start,
                },
                "retainedBytes": { (&victim): 20 * gib },
                "reclaimable": { (&victim): { "bytes": 20 * gib, "attemptId": previous } },
                "staging": {
                    "storagePolicyGeneration": 0, "headroomBytes": 64 * gib,
                    "allocationUnit": 4096, "freeInodes": 2_000_000,
                    "workPoolFreeInodes": 2_000_000, "sharesPool": false,
                    "workQuota": {
                        "totalBytes": 164 * gib, "workloadInodes": 2_000_000, "allocationUnit": 4096,
                    },
                },
            });
            let waiting = id();
            let retained = id();
            if expired_scan {
                // About 17 GiB of backing lets both grants fit in 111 GiB
                // until the mandatory seed is measured.
                record["limits"]["diskMiB"] = (111 * 1024).into();
                sample["exclusivePoolUsage"]["xfsStart"]["fixedBytes"] = (43 * gib).into();
                sample["canMeasureReclaimable"] = true.into();
                sample["retainedBytes"][&waiting] = (2 * gib).into();
                sample["retainedQuota"] = json!({(&waiting): {
                    "attemptId": retained, "bytes": 2 * gib, "inodes": 10, "initialized": true,
                }});
            }
            report(db, &mut record, &sample)?;
            db.put_node_fixture(&record)?;
            db.put_attempt_fixture(&json!({
                "id": live, "runId": active, "nodeId": node, "createdAt": at - 1,
                "resources": { "diskMiB": 32 * 1024 },
            }))?;

            let activity = at - crate::conversation_lifecycle::DAY;
            db.save_conversation_boundary(&json!({ "id": victim, "lastActivityAt": activity }))?;
            db.add_run_fixture(&json!({
                "chatId": victim, "status": "succeeded", "isolated": true,
                "createdAt": activity, "finishedAt": activity, "nodeId": node,
            }))?;
            db.update_run_placement(&victim, super::super::run_placement::PlacementChanges {
                node_id: Some(Some(node.clone())),
                ..Default::default()
            })?;
            db.put_attempt_fixture(&json!({
                "id": previous, "runId": victim, "nodeId": node, "createdAt": activity,
                "released": true, "diskMaterialized": true, "releasedAt": activity,
            }))?;

            let incoming = db.add_run_fixture(&json!({
                "chatId": waiting, "status": "queued", "createdAt": at,
                "resources": { "diskMiB": 32 * 1024 },
                "snapshot": { "agent": agent },
                "nativeProvenanceUnknown": false,
                "nativePrincipals": [principal], "nativeAuthorityNodes": [node],
            }))?;
            if expired_scan {
                use super::super::disk_capacity::MEASUREMENT_ADMISSION;
                db.put_attempt_fixture(&json!({
                    "id": retained, "runId": waiting, "nodeId": node, "createdAt": activity,
                    "released": true, "diskMaterialized": true, "releasedAt": activity,
                }))?;
                let mut seed = super::super::workspace::empty_preparation_bound();
                seed.staging_bytes = 3 * gib;
                seed.required_staging_bytes = 3 * gib;

                // Without active grants XFS supplies no backing basis. The
                // resume fits at 64 + 30 GiB until the 3 GiB seed is added.
                db.0.execute_batch("SAVEPOINT preparation_only")?;
                let mut finished = db.attempt(&live)?.unwrap();
                finished.released = true;
                db.save_attempt(&finished)?;
                let mut idle = sample.clone();
                let mut small = record.clone();
                small["limits"]["diskMiB"] = (96 * 1024).into();
                idle["stamp"]["bootMs"] = 11.into();
                idle["ownedBytes"] = json!({});
                idle["preparedWorkAttempts"] = json!([]);
                idle["exclusivePoolUsage"] = Value::Null;
                idle["reclaimable"] = json!({
                    (&waiting): { "bytes": 2 * gib, "attemptId": retained },
                });
                report(db, &mut small, &idle)?;
                db.put_node_fixture(&small)?;
                let (ready, pressure) = check_in(
                    db, &incoming, false, &HashSet::new(), PreparationProof::Measured(seed),
                )?;
                assert!(ready.is_err());
                assert_eq!(pressure, Some(Pressure::Measuring(node.clone().into())));
                let reply = super::super::disk_capacity::growth_reply_without_grants(db, &node)?;
                let runs = reply["reclaimableMeasurementRuns"].as_array().unwrap();
                assert!(runs.contains(&json!(waiting)) && runs.contains(&json!(victim)), "{runs:?}");
                db.0.execute_batch("ROLLBACK TO preparation_only")?;
                db.save_attempt(&finished)?;
                // The shared pool can fit the 33 GiB charge, but staging the
                // seed leaves less than the 32 GiB operating reserve.
                let mut shared = idle.clone();
                let mut spacious = record.clone();
                spacious["limits"]["diskMiB"] = (128 * 1024).into();
                shared["freeBytes"] = (34 * gib).into();
                shared["observedFreeBytes"] = (34 * gib).into();
                shared["staging"]["sharesPool"] = true.into();
                shared["staging"]["operatingReserveBytes"] = (32 * gib).into();
                shared["staging"]["headroomBytes"] = (2 * gib).into();
                report(db, &mut spacious, &shared)?;
                db.put_node_fixture(&spacious)?;
                let (ready, pressure) = check_in(
                    db, &incoming, false, &HashSet::new(), PreparationProof::Measured(seed),
                )?;
                assert!(ready.is_err());
                assert_eq!(pressure, Some(Pressure::Measuring(node.clone().into())));
                let reply = super::super::disk_capacity::growth_reply_without_grants(db, &node)?;
                let runs = reply["reclaimableMeasurementRuns"].as_array().unwrap();
                assert!(runs.contains(&json!(waiting)) && runs.contains(&json!(victim)), "{runs:?}");
                db.0.execute_batch("ROLLBACK TO preparation_only")?;
                db.save_attempt(&finished)?;

                // Even complete reuse cannot satisfy the independent staging
                // reserve. A missing self proof may only delay that cleanup.
                shared["reclaimable"] = json!({});
                shared["stamp"]["bootMs"] = 12.into();
                report(db, &mut spacious, &shared)?;
                db.put_node_fixture(&spacious)?;
                let (_, pressure) = check_in(
                    db, &incoming, false, &HashSet::new(), PreparationProof::Measured(seed),
                )?;
                assert_eq!(pressure, Some(Pressure::Measuring(node.clone().into())));
                let mut expired = db.run(&waiting)?.unwrap()[MEASUREMENT_ADMISSION].clone();
                expired["waitUntil"] = 0.into();
                db.update_run_boundary(&waiting, &json!({(MEASUREMENT_ADMISSION): expired}))?;
                let _ = check_in(
                    db, &incoming, false, &HashSet::new(), PreparationProof::Measured(seed),
                )?;
                let reply = super::super::disk_capacity::growth_reply_without_grants(db, &node)?;
                let runs = reply["reclaimableMeasurementRuns"].as_array().unwrap();
                assert!(runs.contains(&json!(waiting)) && runs.contains(&json!(victim)), "{runs:?}");
                shared["stamp"]["bootMs"] = 13.into();
                shared["reclaimable"] = json!({
                    (&victim): { "bytes": 20 * gib, "attemptId": previous },
                });
                report(db, &mut spacious, &shared)?;
                db.put_node_fixture(&spacious)?;
                let (_, pressure) = check_in(
                    db, &incoming, false, &HashSet::new(), PreparationProof::Measured(seed),
                )?;
                assert!(matches!(pressure, Some(Pressure::Reclaim { victim: ref run, .. }) if run == &victim));
                db.0.execute_batch("ROLLBACK TO preparation_only")?;
                db.save_attempt(&finished)?;

                // At a 97 GiB limit, a fresh proof would close the entire gap.
                // With 33 GiB free a 32 GiB task limit need not trigger a scan.
                small["limits"]["diskMiB"] = (97 * 1024).into();
                idle["stamp"]["bootMs"] = 12.into();
                idle["reclaimable"] = json!({});
                report(db, &mut small, &idle)?;
                db.put_node_fixture(&small)?;
                let (ready, pressure) = check_in(
                    db, &incoming, false, &HashSet::new(), PreparationProof::Measured(seed),
                )?;
                assert!(ready.is_err());
                assert_eq!(pressure, Some(Pressure::Measuring(node.clone().into())));
                let reply = super::super::disk_capacity::growth_reply_without_grants(db, &node)?;
                assert_eq!(reply["reclaimableMeasurementRuns"], json!([waiting]));
                idle["stamp"]["bootMs"] = 13.into();
                idle["reclaimable"] = json!({
                    (&waiting): { "bytes": 2 * gib, "attemptId": retained },
                });
                report(db, &mut small, &idle)?;
                db.put_node_fixture(&small)?;
                let (ready, pressure) = check_in(
                    db, &incoming, false, &HashSet::new(), PreparationProof::Measured(seed),
                )?;
                assert!(ready.is_ok(), "{:?}", ready.err());
                assert_eq!(pressure, None);
                db.0.execute_batch("ROLLBACK TO preparation_only; RELEASE preparation_only")?;

                // Start with ordinary scan credit and a missing victim proof.
                // Neither the focused victim scan nor an account pause should
                // lose this workspace or reset its bounded wait.
                db.0.execute_batch("SAVEPOINT fresh_resume")?;
                let mut fresh = sample.clone();
                let mut blocked = record.clone();
                blocked["limits"]["diskMiB"] = (106 * 1024).into();
                fresh["stamp"]["bootMs"] = 11.into();
                fresh["reclaimable"] = json!({
                    (&waiting): { "bytes": gib, "attemptId": retained },
                });
                report(db, &mut blocked, &fresh)?;
                db.put_node_fixture(&blocked)?;
                let mut deadline = None;
                for pass in 0..2 {
                    let (ready, pressure) = check_in(
                        db, &incoming, false, &HashSet::new(), PreparationProof::Measured(seed),
                    )?;
                    assert!(ready.is_err());
                    assert_eq!(pressure, Some(Pressure::Measuring(node.clone().into())));
                    let reply = super::super::disk_capacity::growth_reply_without_grants(db, &node)?;
                    let runs = reply["reclaimableMeasurementRuns"].as_array().unwrap();
                    assert!(runs.contains(&json!(waiting)) && runs.contains(&json!(victim)));
                    let current = db.run(&waiting)?.unwrap()[MEASUREMENT_ADMISSION]["waitUntil"].as_i64().unwrap();
                    assert_eq!(current, *deadline.get_or_insert(current));
                    if pass == 0 {
                        super::super::disk_capacity::pause_reclamation_measurement_for_account(db, &waiting)?;
                    }
                }

                // Losing the last slot stops disk checks. Both the victim
                // request and the self hint must yield after their leases.
                blocked["runtimeSlots"] = 1.into();
                db.put_node_fixture(&blocked)?;
                let key = format!("native-capacity-measurements:{node}");
                let mut hints = db.get("native-capacity-measurements", &key)?.unwrap();
                for hint in hints["requests"].as_object_mut().unwrap().values_mut() {
                    hint["refreshedAt"] = 0.into();
                }
                db.put("native-capacity-measurements", &hints)?;
                super::super::disk_capacity::request_headroom_measurement(db, &node, &["background".into()])?;
                let (ready, _) = check_in(
                    db, &incoming, false, &HashSet::new(), PreparationProof::Measured(seed),
                )?;
                assert!(ready.is_err());
                assert_eq!(
                    super::super::disk_capacity::growth_reply_without_grants(db, &node)?["reclaimableMeasurementRuns"],
                    json!(["background"]),
                );
                db.0.execute_batch("ROLLBACK TO fresh_resume; RELEASE fresh_resume")?;

                let (ready, pressure) = check_in(db, &incoming, false, &HashSet::new(), PreparationProof::Measured(seed))?;
                assert!(ready.is_err());
                assert_eq!(pressure, Some(Pressure::Measuring(node.clone().into())));
                let mut admission = db.run(&waiting)?.unwrap()[MEASUREMENT_ADMISSION].clone();
                admission["waitUntil"] = 0.into();
                db.update_run_boundary(&waiting, &json!({(MEASUREMENT_ADMISSION): admission}))?;

                // A concurrent preparation raises the peak above 110 GiB.
                // With full reuse, only 64 + 12.4 + 30 + 3 GiB is durable.
                record["limits"]["diskMiB"] = (110 * 1024).into();
                sample["stamp"]["bootMs"] = 11.into();
                sample["otherPreparationBytes"] = (2 * gib).into();
                sample["exclusivePoolUsage"]["xfsStart"]["fixedBytes"] = (44 * gib).into();
                sample["exclusivePoolUsage"]["xfsStart"]["inodeBytes"] = gib.into();
                report(db, &mut record, &sample)?;
                db.put_node_fixture(&record)?;
                let (ready, pressure) = check_in(db, &incoming, false, &HashSet::new(), PreparationProof::Measured(seed))?;
                assert!(ready.is_err());
                assert_eq!(pressure, None);

                // Even with all 2 GiB reused and the live grant fully backed,
                // 64 + 30 GiB exceeds 92 GiB. The 20 GiB victim covers the peak.
                record["limits"]["diskMiB"] = (92 * 1024).into();
                db.put_node_fixture(&record)?;
            }
            let (ready, pressure) =
                check_in(db, &incoming, false, &HashSet::new(), PreparationProof::PrepareLocally)?;
            let error = ready.unwrap_err();
            assert!(error.message.contains("pool quota including active allocations"), "{error}");
            assert_eq!(pressure, Some(Pressure::InspectPreparation));

            // The same native pool shortfall must drain detached disks before
            // it can claim a still-recoverable idle conversation.
            db.0.execute_batch("SAVEPOINT old_disk")?;
            let old = id();
            db.put("node-volumes", &json!({
                "id": format!("{old}:{node}"), "runId": old, "nodeId": node,
                "materialized": true, "diskMiB": 32 * 1024,
            }))?;
            let (_, pressure) = check_in(db, &incoming, false, &HashSet::new(), PreparationProof::PrepareLocally)?;
            assert_eq!(pressure, Some(Pressure::Waiting(node.clone().into())));
            assert_eq!(
                crate::environment_expiration::retiring_nodes(db, &old)?,
                std::slice::from_ref(&node),
            );
            assert!(crate::environment_expiration::retiring_nodes(db, &victim)?.is_empty());
            db.0.execute_batch("ROLLBACK TO old_disk; RELEASE old_disk")?;
            Ok((node, victim, incoming))
        }).await.unwrap();

        if neighbor != Neighbor::Running {
            let store = service.store.clone();
            service
                .worker
                .hold_idle_fixture(&owner, &node, async move {
                    if neighbor == Neighbor::Idle {
                        store
                            .transaction(move |db| release_in(db, &attempt))
                            .await
                            .unwrap();
                    }
                })
                .await;
        }
        let seed = tempfile::tempdir().unwrap();
        let project = seed.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let authorization = crate::plugins::run_credentials::Authorization::new(
            &service,
            crate::capabilities::plugin_packages::Authority::default(),
            &crate::plugins::run_credentials::RunCredentials::default(),
        );
        let reserved = reserve_prepared(
            &service,
            &incoming,
            &id(),
            seed.path(),
            &json!({ "projectRoot": project }),
            &authorization,
        )
        .await;
        assert!(!service.worker.active.lock().await.contains_key(&owner));
        if neighbor == Neighbor::Idle {
            assert_eq!(reserved.unwrap()["nodeId"], node);
            assert!(service.store.run(&victim).await.unwrap()["environmentExpired"] != true);
            service.shutdown.cancel();
            return;
        }
        let error = reserved.unwrap_err();
        assert!(is_no_capacity(&error), "{error}");
        assert_eq!(
            service.store.run(&victim).await.unwrap()["environmentExpired"],
            true
        );
        service
            .store
            .read(move |db| {
                assert_eq!(
                    crate::environment_expiration::requesting_reclaims(db, &incoming)?,
                    vec![node],
                );
                Ok(())
            })
            .await
            .unwrap();
        service.shutdown.cancel();
    }

    #[tokio::test]
    async fn reservation_does_not_reclaim_a_prefix_that_needs_an_active_worker() {
        use super::super::disk_capacity::{MIB, report};
        use crate::config::id;

        let directory = tempfile::tempdir().unwrap();
        let service = Service::new(crate::common::config(directory.path()))
            .await
            .unwrap();
        let principal = id();
        service.store.set("native-authority", json!({
            "observedAt":now(), "accounts":{(&principal):{"email":"fixture@example.test","accessId":"one"}},
        }), None).await.unwrap();
        let (primary, fallback, oldest, active, incoming) = service.store.transaction(move |db| {
            let at = now();
            let gib = 1024 * MIB;
            let (primary, fallback, oldest, active, incoming) = (id(), id(), id(), id(), id());
            let (old_attempt, active_attempt) = (id(), id());
            let agent = crate::agent_fixture::profile(json!({"id":id(),
                "access":{"backend":"native","nodes":[primary,fallback]},
            }))?;
            db.save_agent(&agent)?;
            for (node, free) in [(&primary, 12*gib), (&fallback, 80*gib)] {
                let mut record = json!({
                    "id":node, "name":node, "accepting":true, "lastSeen":at, "executionReady":true,
                    "nativeEnabled":true, "nativeAccounts":[principal], "runtimeId":super::super::component_runtime(),
                    "nativeModeObserved":{"mode":"protected","generation":null,"status":"applied"},
                    "capabilities":{"backend":"native"},
                    "limits":{"cpu":2,"memoryMiB":4096,"diskMiB":180*1024}, "slots":4,
                });
                let mut sample = json!({
                    "capturedAt":at,"usedBytes":64*gib,"freeBytes":free,
                    "observedFreeBytes":free,"ownedBytes":{},"requests":[],"stamp":{"bootId":"test","bootMs":10},
                    "independentStorageGeneration":"",
                    "staging":{"storagePolicyGeneration":0,"headroomBytes":64*gib,
                        "allocationUnit":4096,"freeInodes":2_000_000,
                        "workPoolFreeInodes":2_000_000,"sharesPool":false,
                        "workQuota":{"totalBytes":180*gib,"workloadInodes":180*1024*1024,"allocationUnit":4096}},
                });
                if node == &primary {
                    sample["retainedBytes"] = json!({(&oldest):12*gib,(&active):20*gib});
                    sample["reclaimable"] = json!({
                        (&oldest):{"bytes":12*gib,"attemptId":old_attempt},
                        (&active):{"bytes":20*gib,"attemptId":active_attempt},
                    });
                }
                report(db, &mut record, &sample)?;
                db.put_node_fixture(&record)?;
            }
            for (run, attempt, days) in [(&oldest, &old_attempt, 3), (&active, &active_attempt, 2)] {
                let activity = at - days * crate::conversation_lifecycle::DAY;
                db.save_conversation_boundary(&json!({"id":run,"lastActivityAt":activity}))?;
                db.add_run_fixture(&json!({"chatId":run,"status":"succeeded",
                    "createdAt":activity,"finishedAt":activity,"nodeId":primary,"isolated":true,
                }))?;
                db.update_run_placement(run, super::super::run_placement::PlacementChanges {
                    node_id: Some(Some(primary.clone())),
                    ..Default::default()
                })?;
                db.put_attempt_fixture(&json!({"id":attempt,"runId":run,"nodeId":primary,
                    "released":true,"diskMaterialized":true,"createdAt":activity}))?;
            }
            let run = json!({"id":incoming,"taskId":id(),"status":"queued","createdAt":at,
                "snapshot":{"agent":agent},"resources":{"diskMiB":40*1024},"preferredNodeId":primary,
                "nativeProvenanceUnknown":false,"nativePrincipals":[principal],"nativeAuthorityNodes":[primary,fallback],
            });
            db.add_run_fixture(&run)?;
            db.update_run_placement(&incoming, super::super::run_placement::PlacementChanges {
                preferred_node_id: Some(Some(primary.clone())),
                ..Default::default()
            })?;
            let run = db.run(&incoming)?.unwrap();
            let (_, possible) = check_in(db, &run, false, &HashSet::new(), PreparationProof::ProtocolBound)?;
            assert_eq!(possible, Some(Pressure::Reclaim {node:primary.clone(),name:primary.clone(),victim:oldest.clone()}));
            Ok((primary, fallback, oldest, active, run))
        }).await.unwrap();
        service
            .worker
            .active
            .lock()
            .await
            .insert(active, tokio_util::sync::CancellationToken::new());
        let placement = reserve(&service, &incoming, &id()).await.unwrap();
        assert_eq!(placement["nodeId"], fallback);
        assert_ne!(placement["nodeId"], primary);
        assert!(service.store.run(&oldest).await.unwrap()["environmentExpired"] != true);
        service.shutdown.cancel();
    }

    #[tokio::test]
    async fn stale_automatic_target_withdraws_its_hint_without_restarting_measurement() {
        use super::super::disk_capacity::{
            MEASUREMENT_ADMISSION, growth_reply_without_grants, wait_for_measurement,
        };
        use crate::config::id;
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let queued = id();
                let unavailable = id();
                let another = id();
                let oldest = id();
                db.add_run_fixture(&json!({"id": queued, "taskId": id(), "status": "queued"}))?;
                db.update_run_placement(
                    &queued,
                    super::super::run_placement::PlacementChanges {
                        target_node_id: Some(Some(unavailable.clone())),
                        ..Default::default()
                    },
                )?;
                let candidates = [oldest.as_str()];
                assert!(wait_for_measurement(
                    db,
                    &unavailable,
                    &queued,
                    false,
                    &candidates,
                    1
                )?);
                assert_eq!(
                    growth_reply_without_grants(db, &unavailable)?["reclaimableMeasurementRuns"],
                    json!([oldest])
                );
                let mut admission = db.run(&queued)?.unwrap()[MEASUREMENT_ADMISSION].clone();
                admission["waitUntil"] = 0.into();
                db.update_run_boundary(&queued, &json!({(MEASUREMENT_ADMISSION): admission}))?;
                let run = db.run(&queued)?.unwrap();
                let automatic = without_stale_target(db, &run)?.unwrap();
                assert!(automatic["targetNodeId"].is_null());
                assert_eq!(
                    growth_reply_without_grants(db, &unavailable)?["reclaimableMeasurementRuns"],
                    json!([])
                );
                assert!(!wait_for_measurement(
                    db,
                    &another,
                    &queued,
                    false,
                    &candidates,
                    1
                )?);
                assert_eq!(db.run(&queued)?.unwrap()[MEASUREMENT_ADMISSION], admission);
                assert_eq!(
                    growth_reply_without_grants(db, &another)?["reclaimableMeasurementRuns"],
                    json!([oldest])
                );
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn newer_telemetry_during_cleanup_honors_the_original_fallback_deadline() {
        cleanup_fallback_until_measured(true).await;
    }

    #[tokio::test]
    async fn interrupted_cleanup_without_a_baseline_restores_the_preferred_node_after_measurement()
    {
        cleanup_fallback_until_measured(false).await;
    }

    async fn cleanup_fallback_until_measured(with_baseline: bool) {
        use super::super::disk_capacity::{MIB, PoolStamp, report};
        use crate::environment_expiration::{begin_disk_deletion, finish_disk_deletion};

        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store.transaction(move |db| {
            let at = now();
            let primary = crate::config::id();
            let fallback = crate::config::id();
            let node = |id: &str| json!({
                "id":id, "name":id, "accepting":true, "lastSeen":at, "executionReady":true,
                "runtimeId":super::super::component_runtime(), "capabilities":{"backend":"native"},
                "limits":{"cpu":2,"memoryMiB":4096,"diskMiB":128*1024}, "slots":4,
            });
            let stamp = |ms| json!({"bootId":"controller","bootMs":ms});
            let publish = |node: &mut Value, ms, free_mib: u64| {
                report(db, node, &json!({
                    "capturedAt":at,"usedBytes":(128*1024-free_mib)*MIB,
                    "freeBytes":free_mib*MIB,"ownedBytes":{},"requests":[],"stamp":stamp(ms),
                    "independentStorageGeneration":"",
                }))?;
                db.put_node_fixture(node)
            };
            let mut preferred = node(&primary);
            if with_baseline {
                publish(&mut preferred, 1, 4*1024)?;
            } else {
                db.put_node_fixture(&preferred)?;
            }
            let mut alternate = node(&fallback);
            publish(&mut alternate, 1, 64*1024)?;
            let mut retirement = json!({
                "id":"routine","runId":"old-run","nodes":[primary],"expiredAt":at,
            });
            db.put("environment-retirements", &retirement)?;
            begin_disk_deletion(db, "old-run", &primary, Some("routine"))?;
            publish(&mut preferred, 2, 64*1024)?;

            let mut snapshot = Snapshot {
                access:json!({"backend":"native","nodes":[primary,fallback]}),
                priorities:vec![primary.clone().into(),fallback.clone().into()],
                checkpoint:Value::Null, retiring:Vec::new(), claims: Claims::default(),
                nodes:vec![preferred,alternate], attempts:Vec::new(), volumes:Vec::new(),
            };
            let run = json!({"id":"incoming","resources":{"diskMiB":32768},
                "snapshot":{"agent":{"access":{"backend":"native"}}}});
            let request = Request::new(&run, &snapshot.access, &snapshot.checkpoint);
            let ready = snapshot.select(db, &request, true)?;
            assert_eq!(ready.node["id"], fallback);
            assert_eq!(snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?,
                Some(Pressure::Waiting(primary.clone().into())));

            // At the same priority, a person starts on the reserve of the ready node.
            db.0.execute_batch("SAVEPOINT reserve")?;
            for _ in 0..3 {
                db.put_attempt_fixture(&json!({
                    "nodeId": fallback, "resources": {"cpu": 1, "memoryMiB": 128, "diskMiB": 128},
                }))?;
            }
            snapshot.attempts = db.attempts()?;
            for attempt in &mut snapshot.attempts {
                (attempt.resources.cpu, attempt.resources.memory_mi_b) = (0, 0);
            }
            let priorities = std::mem::take(&mut snapshot.priorities);
            let last = snapshot.select(db, &request, true)?;
            assert_eq!(last.node["id"], fallback);
            assert!(!last.spare);
            assert_eq!(snapshot.pressure(db, &request, true, Some(&last), &HashSet::new())?, None);
            (snapshot.priorities, snapshot.attempts) = (priorities, Vec::new());
            db.0.execute_batch("ROLLBACK TO reserve; RELEASE reserve")?;

            let disk_report = snapshot.nodes[0]["diskCapacity"].take();
            assert_eq!(snapshot.select(db, &request, true)?.node["id"], fallback);
            assert_eq!(snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?,
                Some(Pressure::Waiting(primary.clone().into())));
            snapshot.nodes[0]["diskCapacity"] = disk_report;

            retirement["expiredAt"] = (at - 60_001).into();
            db.put("environment-retirements", &retirement)?;
            assert!(snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?.is_none());
            let receipt: PoolStamp = serde_json::from_value(stamp(3))?;
            finish_disk_deletion(db, "old-run", &primary, Some("routine"), Some(&receipt))?;
            db.remove("environment-retirements", "routine")?;
            assert_eq!(snapshot.select(db, &request, true)?.node["id"], fallback);
            assert!(snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?.is_none());
            publish(&mut snapshot.nodes[0], 3, 64*1024)?;
            assert_eq!(snapshot.select(db, &request, true)?.node["id"], fallback);
            publish(&mut snapshot.nodes[0], 4, 64*1024)?;
            assert_eq!(snapshot.select(db, &request, true)?.node["id"], primary);
            Ok(())
        }).await.unwrap();
    }

    #[tokio::test]
    async fn native_pressure_reclaims_oldest_idle_before_using_the_fallback() {
        use super::super::disk_capacity::MIB;
        use crate::config::id;

        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store
            .transaction(|db| {
                let primary = id();
                let fallback = id();
                let higher_priority = id();
                let oldest = id();
                let newer = id();
                let busy = id();
                let queued = id();
                let old_attempt = id();
                let new_attempt = id();
                let busy_attempt = id();
                let publish = |node: &mut Value,
                               sample: &mut super::super::disk_capacity::Observation| {
                    sample.observed_free_bytes.get_or_insert(sample.free_bytes);
                    sample.independent_storage_generation.get_or_insert_with(String::new);
                    let stamp = sample.stamp.take().expect("fixture samples are stamped");
                    super::super::disk_capacity::save_observation(db, node, sample, &stamp)
                };
                let stamp = now();
                let node = |id: &str, free: u64, retained: Value| {
                    json!({
                        "id": id, "name": id, "accepting": true, "lastSeen": stamp,
                        "executionReady": true, "runtimeId": super::super::component_runtime(),
                        "capabilities": {"backend": "native"},
                        "limits": {"cpu": 2, "memoryMiB": 4096, "diskMiB": 180 * 1024},
                        "slots": 4,
                        "diskCapacity": {
                            "capturedAt": stamp, "usedBytes": (102400 - free) * MIB,
                            "freeBytes": free * MIB, "ownedBytes": {}, "retainedBytes": retained,
                            "requests": [],
                        },
                    })
                };
                let retained = json!({
                    (&oldest): 12 * 1024 * MIB,
                    (&newer): 20 * 1024 * MIB,
                    (&busy): 56 * 1024 * MIB,
                });
                let mut preferred = node(&primary, 12 * 1024, retained);
                let preparation = super::super::workspace::initial_preparation_bound(&Value::Null);
                let staging = super::super::disk_capacity::StagingCapacity {
                    storage_policy_generation: Some(0),
                    headroom_bytes: preparation.staging_bytes,
                    headroom_deficit_bytes: Some(0),
                    operating_reserve_bytes: Some(0),
                    allocation_unit: 4096,
                    free_inodes: preparation.staging_inodes,
                    work_pool_free_inodes: preparation.workload(false).inodes,
                    work_quota: super::super::disk_capacity::WorkQuotaGeometry {
                        total_bytes: 180 * 1024 * MIB,
                        workload_inodes: 180 * 1024 * 1024,
                        allocation_unit: 4096,
                    },
                    shares_pool: false,
                };
                let mut sample = preferred["diskCapacity"].clone();
                sample["staging"] = serde_json::to_value(staging)?;
                sample["stamp"] = json!({ "bootId": "fixture", "bootMs": 10 });
                sample["reclaimable"] = json!({
                    (&oldest): { "bytes": 12 * 1024 * MIB, "attemptId": old_attempt },
                    (&newer): { "bytes": 20 * 1024 * MIB, "attemptId": new_attempt },
                    (&busy): { "bytes": 56 * 1024 * MIB, "attemptId": busy_attempt },
                });
                publish(&mut preferred,
                    &mut serde_json::from_value(sample)?,
                )?;
                let backup = node(&fallback, 64 * 1024, json!({}));
                db.put_node_fixture(&preferred)?;
                db.put_node_fixture(&backup)?;
                for (victim, attempt, age, queued) in [
                    (&oldest, &old_attempt, 3, false),
                    (&newer, &new_attempt, 2, false),
                    (&busy, &busy_attempt, 5, true),
                ] {
                    let activity = stamp - age * crate::conversation_lifecycle::DAY;
                    db.save_conversation_boundary(&json!({
                        "id": victim, "lastActivityAt": activity,
                    }))?;
                    db.add_run_fixture(
                        &json!({
                            "chatId": victim, "status": if queued { "queued" } else { "succeeded" },
                            "createdAt": activity, "nodeId": primary,
                            "executionBackend": "native", "isolated": true,
                        }),
                    )?;
                    db.update_run_placement(
                        victim,
                        super::super::run_placement::PlacementChanges {
                            node_id: Some(Some(primary.clone())),
                            ..Default::default()
                        },
                    )?;
                    db.put_attempt_fixture(&json!({
                        "id": attempt, "runId": victim, "nodeId": primary,
                        "released": true, "diskMaterialized": true, "createdAt": activity,
                        "resources": {"cpu": 1, "memoryMiB": 128, "diskMiB": 32768},
                    }))?;
                    db.put(
                        "node-volumes",
                        &json!({
                            "id": format!("{victim}:{primary}"), "runId": victim,
                            "nodeId": primary, "materialized": true, "diskMiB": 32768,
                        }),
                    )?;
                }
                // A positive preparation refusal leaves the old generation in place.
                let replacement = id();
                db.put_attempt_fixture(&json!({
                    "id": replacement, "runId": oldest, "nodeId": primary,
                    "released": true, "diskMaterialized": false,
                    "createdAt": stamp - 10, "releasedAt": stamp - 5,
                }))?;
                let run = json!({
                    "id": queued, "taskId": id(), "status": "queued",
                    "resources": {"diskMiB":40 * 1024}, "snapshot": {"agent": {"access": {"backend": "native"}}},
                });
                db.add_run_fixture(&run)?;
                let run = db.run(&queued)?.unwrap();
                let mut snapshot = Snapshot {
                    access: json!({"backend": "native", "nodes": [&primary, &fallback, &higher_priority]}),
                    priorities: vec![json!(primary), json!(fallback)],
                    checkpoint: Value::Null,
                    retiring: Vec::new(), claims: Claims::default(),
                    nodes: vec![preferred, backup],
                    attempts: db.attempts()?,
                    volumes: Vec::new(),
                };
                assert_eq!(db.run(&oldest)?.unwrap()["nodeId"], primary);
                assert!(
                    crate::conversation_lifecycle::pressure_victim(db, &oldest, &primary, stamp)?
                        .is_some()
                );
                assert!(
                    snapshot
                        .attempts
                        .iter()
                        .any(|attempt| attempt.id == old_attempt && attempt.released)
                );
                let measured =
                    super::super::disk_capacity::observation(&snapshot.nodes[0]).unwrap();
                let pressure_sample = super::super::disk_capacity::pressure_sample(
                    db,
                    &snapshot.nodes[0],
                    &measured,
                )?
                .unwrap();
                assert_eq!(pressure_sample.reclaimable[&oldest].attempt_id, old_attempt);
                let request = Request::new(&run, &snapshot.access, &snapshot.checkpoint);
                let ready = snapshot.select(db, &request, true)?;
                assert_eq!(ready.node["id"], fallback);
                // Neither node fits. Give the preferred node's detached disk
                // time to drain before expiring an idle workspace elsewhere.
                db.0.execute_batch("SAVEPOINT detached_fallback")?;
                let backup = snapshot.nodes[1].clone();
                snapshot.nodes[1] = node(&fallback, 1024, json!({}));
                snapshot.priorities.reverse();
                assert!(snapshot.select(db, &request, true).is_err());
                let old = id();
                db.put("node-volumes", &json!({
                    "id": format!("{old}:{fallback}"), "runId": old, "nodeId": fallback,
                    "materialized": true, "diskMiB": 64 * 1024,
                }))?;
                let retirement = crate::environment_expiration::queue_stale_disk(db, &old, &fallback)?.unwrap();
                assert_eq!(
                    snapshot.pressure(db, &request, true, None, &HashSet::new())?,
                    Some(Pressure::Waiting(fallback.clone().into())),
                );
                let refused = json!({
                    "nativePreparationRefusedNode": fallback,
                    "nativePreparationRefusedAt": stamp + 1,
                });
                // A refused start loses its prior 40 GiB grant. Measure the
                // replacement seed and make even its 4 GiB start too large.
                let mut retry = Request::new(&run, &snapshot.access, &refused);
                retry.preparation = PreparationProof::Measured(
                    super::super::workspace::empty_preparation_bound(),
                );
                let original_limit = snapshot.nodes[0]["limits"]["diskMiB"].clone();
                // 88 GiB is already used, leaving a 2 GiB shortfall.
                snapshot.nodes[0]["limits"]["diskMiB"] = (90 * 1024).into();
                assert!(snapshot.select(db, &retry, true).is_err());
                assert!(retry.waits_for_fresh_sample(&snapshot.nodes[1]));
                assert_eq!(
                    snapshot.pressure(db, &retry, true, None, &HashSet::new())?,
                    Some(Pressure::Waiting(fallback.clone().into())),
                );
                let mut deferred = db.get("environment-retirements", &retirement)?.unwrap();
                deferred["error"] = "offline".into();
                deferred["retryAfter"] = (now() + 60_000).into();
                db.put("environment-retirements", &deferred)?;
                assert!(matches!(
                    snapshot.pressure(db, &retry, true, None, &HashSet::new())?,
                    Some(Pressure::Reclaim { .. }),
                ));
                snapshot.nodes[0]["limits"]["diskMiB"] = original_limit;
                assert!(matches!(
                    snapshot.pressure(db, &request, true, None, &HashSet::new())?,
                    Some(Pressure::Reclaim { .. }),
                ));
                // Background work cannot use the last of four slots, so it expires no
                // environment to make room there. A person can.
                let only_reserve_left = |attempts: &[Attempt]| {
                    let mut attempts = attempts.to_vec();
                    for _ in 0..3 {
                        let mut active = attempts[0].clone();
                        (active.id, active.run_id) = (id(), id());
                        (active.node_id, active.released) = (primary.clone(), false);
                        active.resources.cpu = 0;
                        active.resources.memory_mi_b = 0;
                        active.resources.disk_mi_b = 0;
                        attempts.push(active);
                    }
                    attempts
                };
                let idle = snapshot.attempts.clone();
                snapshot.attempts = only_reserve_left(&idle);
                assert!(matches!(
                    snapshot.pressure(db, &request, true, None, &HashSet::new())?,
                    Some(Pressure::Reclaim { .. }),
                ));
                snapshot.claims = Claims::background();
                assert!(!matches!(
                    snapshot.pressure(db, &request, true, None, &HashSet::new())?,
                    Some(Pressure::Reclaim { .. }),
                ));
                (snapshot.claims, snapshot.attempts) = (Claims::default(), idle);
                // A VM deletion has no pool stamp. Its stale heartbeat
                // cannot justify a destructive native fallback.
                deferred["error"] = Value::Null;
                deferred["retryAfter"] = Value::Null;
                db.put("environment-retirements", &deferred)?;
                assert!(crate::environment_expiration::awaiting_detached_capacity(db, &fallback)?);
                let mut vm = backup.clone();
                vm["capabilities"]["backend"] = "firecracker".into();
                db.put_node_fixture(&vm)?;
                crate::environment_expiration::finish_disk_deletion(db, &old, &fallback, Some(&retirement), None)?;
                db.remove("environment-retirements", &retirement)?;
                assert!(crate::environment_expiration::awaiting_detached_capacity(db, &fallback)?);
                vm["lastSeen"] = (now() + 1).into();
                db.put_node_fixture(&vm)?;
                assert!(crate::environment_expiration::awaiting_detached_capacity(db, &fallback)?);
                db.set(&format!("vm-disk-release:{fallback}"), &json!(stamp), Some(now() - 1))?;
                assert!(!crate::environment_expiration::awaiting_detached_capacity(db, &fallback)?);
                snapshot.priorities.reverse();
                snapshot.nodes[1] = backup;
                db.0.execute_batch("ROLLBACK TO detached_fallback; RELEASE detached_fallback")?;

                db.0.execute_batch("SAVEPOINT prioritized_measurement")?;
                let original_capacity = snapshot.nodes[0]["diskCapacity"].clone();
                let mut partial = measured.clone();
                partial.stamp = Some(pressure_sample.stamp.clone());
                partial.staging = Some(staging);
                partial.measuring_reclaimable = true;
                partial.reclaimable.insert(busy.clone(), pressure_sample.reclaimable[&busy].clone());
                publish(&mut snapshot.nodes[0], &mut partial)?;
                assert_eq!(
                    snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::Measuring(primary.clone().into())),
                );
                let reply = super::super::disk_capacity::growth_reply_without_grants(db, &primary)?;
                assert_eq!(reply["reclaimableMeasurementRuns"], json!([oldest, newer]));
                let measurement_key = format!("native-capacity-measurements:{primary}");
                db.remove("native-capacity-measurements", &measurement_key)?;

                // A proof for the newer workspace cannot replace the unknown oldest one.
                let mut partial = measured.clone();
                partial.free_bytes = 30 * 1024 * MIB;
                partial.stamp = Some(pressure_sample.stamp.clone());
                partial.staging = Some(staging);
                partial.can_measure_reclaimable = true;
                partial.reclaimable.insert(newer.clone(), pressure_sample.reclaimable[&newer].clone());
                publish(&mut snapshot.nodes[0], &mut partial)?;
                assert_eq!(
                    snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::Measuring(primary.clone().into())),
                );
                let reply = super::super::disk_capacity::growth_reply_without_grants(db, &primary)?;
                assert_eq!(reply["reclaimableMeasurementRuns"], json!([oldest]));
                let deadline = db.run(&queued)?.unwrap()[super::super::disk_capacity::MEASUREMENT_ADMISSION]["waitUntil"].clone();

                // When the first measurement falls short, expand the prefix within the same wait.
                let mut partial = measured.clone();
                partial.free_bytes = 30 * 1024 * MIB;
                partial.stamp = Some(pressure_sample.stamp.clone());
                partial.staging = Some(staging);
                partial.can_measure_reclaimable = true;
                let mut footprint = pressure_sample.reclaimable[&oldest].clone();
                footprint.bytes = 1024 * MIB;
                partial.reclaimable.insert(oldest.clone(), footprint);
                publish(&mut snapshot.nodes[0], &mut partial)?;
                assert_eq!(
                    snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::Measuring(primary.clone().into())),
                );
                assert_eq!(db.run(&queued)?.unwrap()[super::super::disk_capacity::MEASUREMENT_ADMISSION]["waitUntil"], deadline);
                let reply = super::super::disk_capacity::growth_reply_without_grants(db, &primary)?;
                assert_eq!(reply["reclaimableMeasurementRuns"], json!([oldest, newer]));
                // Alternating fresh proofs still extend the scan past both small footprints.
                let extra = id();
                let activity = stamp - crate::conversation_lifecycle::DAY;
                db.save_conversation_boundary(&json!({
                    "id": extra, "lastActivityAt": activity,
                }))?;
                db.add_run_fixture(&json!({
                    "chatId": extra, "status": "succeeded",
                    "createdAt": activity, "finishedAt": activity, "nodeId": primary,
                }))?;
                db.update_run_placement(
                    &extra,
                    super::super::run_placement::PlacementChanges {
                        node_id: Some(Some(primary.clone())),
                        ..Default::default()
                    },
                )?;
                db.put_attempt_fixture(&json!({
                    "id": id(), "runId": extra, "nodeId": primary,
                    "released": true, "diskMaterialized": true, "createdAt": activity,
                }))?;
                snapshot.attempts = db.attempts()?;
                let mut partial = measured.clone();
                partial.free_bytes = 30 * 1024 * MIB;
                partial.stamp = Some(pressure_sample.stamp.clone());
                partial.staging = Some(staging);
                partial.can_measure_reclaimable = true;
                partial.retained_bytes.insert(extra.clone(), 20 * 1024 * MIB);
                let mut footprint = pressure_sample.reclaimable[&newer].clone();
                footprint.bytes = 1024 * MIB;
                partial.reclaimable.insert(newer.clone(), footprint);
                publish(&mut snapshot.nodes[0], &mut partial)?;
                assert_eq!(
                    snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::Measuring(primary.clone().into())),
                    "aged estimates guide scanning but cannot claim a victim",
                );
                let reply = super::super::disk_capacity::growth_reply_without_grants(db, &primary)?;
                assert_eq!(reply["reclaimableMeasurementRuns"], json!([oldest, newer, extra]));
                db.0.execute_batch("ROLLBACK TO prioritized_measurement; RELEASE prioritized_measurement")?;
                snapshot.nodes[0]["diskCapacity"] = original_capacity;
                snapshot.attempts = db.attempts()?;
                snapshot.nodes[0]["pressure"] = "free space on the controller staging filesystem".into();
                assert!(
                    snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?.is_none()
                );
                snapshot.nodes[0]["pressure"] = Value::Null;
                let mut reporting = snapshot.nodes[0].clone();
                for blocked in [
                    super::super::disk_capacity::StagingCapacity { headroom_bytes: 64 * MIB, ..staging },
                    super::super::disk_capacity::StagingCapacity { allocation_unit: 0, ..staging },
                    super::super::disk_capacity::StagingCapacity { free_inodes: 0, ..staging },
                    super::super::disk_capacity::StagingCapacity { work_pool_free_inodes: 0, ..staging },
                    super::super::disk_capacity::StagingCapacity {
                        work_quota: super::super::disk_capacity::WorkQuotaGeometry {
                            total_bytes: 180 * 1024 * MIB,
                            workload_inodes: 180 * 1024,
                            allocation_unit: 4096,
                        },
                        ..staging
                    },
                    super::super::disk_capacity::StagingCapacity {
                        headroom_bytes: 64 * MIB,
                        free_inodes: preparation.staging_inodes + preparation.workload(false).inodes,
                        work_pool_free_inodes: preparation.staging_inodes + preparation.workload(false).inodes,
                        shares_pool: true,
                        ..staging
                    },
                ] {
                    let mut observation = measured.clone();
                    observation.stamp = Some(pressure_sample.stamp.clone());
                    observation.reclaimable = pressure_sample.reclaimable.clone();
                    observation.staging = Some(blocked);
                    publish(&mut reporting, &mut observation)?;
                    assert!(snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?.is_none());
                }
                let mut observation = measured.clone();
                observation.stamp = Some(pressure_sample.stamp.clone());
                observation.reclaimable = pressure_sample.reclaimable.clone();
                observation.staging = Some(staging);
                publish(&mut reporting, &mut observation)?;
                let generous_budget = snapshot.nodes[0]["limits"]["diskMiB"].clone();
                snapshot.nodes[0]["limits"]["diskMiB"] = 102400.into();
                assert!(snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?.is_none());

                let mut measured_request = Request::new(&run, &snapshot.access, &snapshot.checkpoint);
                measured_request.preparation = PreparationProof::InspectSource;
                assert_eq!(
                    snapshot.pressure(db, &measured_request, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::InspectPreparation)
                );
                let source = tempfile::tempdir()?;
                let project = source.path().join("workspace");
                std::fs::create_dir(&project)?;
                std::fs::write(project.join("seed"), b"prepared source")?;
                measured_request.preparation = PreparationProof::Measured(
                    super::super::workspace::prepared_seed_bound(source.path(), &project, 0)?,
                );
                let mut split_sample = measured.clone();
                split_sample.stamp = Some(pressure_sample.stamp.clone());
                split_sample.observed_free_bytes = Some(split_sample.free_bytes);
                split_sample.independent_storage_generation = None;
                split_sample.reclaimable = pressure_sample.reclaimable.clone();
                split_sample.staging = Some(staging);
                let mut coherent = split_sample.clone();
                // An independent writer overlapped the observation. Its writes
                // are missing from the reported headroom on the separate staging volume.
                let split_stamp = split_sample.stamp.take().unwrap();
                super::super::disk_capacity::save_observation(db, &mut reporting, &mut split_sample, &split_stamp)?;
                assert_eq!(snapshot.select(db, &measured_request, true)?.node["id"], fallback);
                assert!(snapshot.pressure(db, &measured_request, true, Some(&ready), &HashSet::new())?.is_none());
                assert!(snapshot.pressure(db, &measured_request, true, None, &HashSet::new())?.is_none());
                publish(&mut reporting, &mut coherent)?;
                assert_eq!(
                    snapshot.pressure(db, &measured_request, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::Reclaim {
                        node: primary.clone(),
                        name: primary.clone(),
                        victim: oldest.clone(),
                    })
                );
                db.0.execute_batch("SAVEPOINT released_capacity_sample")?;
                // A different task can spend the rest of its allowance before
                // returning it, leaving those bytes on disk after closing.
                let finishing_attempt = id();
                db.put_attempt_fixture(&json!({
                    "id":finishing_attempt,"runId":busy,"nodeId":primary,"diskMaterialized":true,
                    "resources":{"cpu":1,"memoryMiB":128,"diskMiB":16*1024},
                }))?;
                release_in(db, &finishing_attempt)?;
                assert_eq!(snapshot.select(db, &measured_request, true)?.node["id"], fallback);
                assert!(snapshot.pressure(db, &measured_request, true, Some(&ready), &HashSet::new())?.is_none());
                assert!(snapshot.pressure(db, &measured_request, true, None, &HashSet::new())?.is_none());
                db.0.execute_batch("ROLLBACK TO released_capacity_sample; RELEASE released_capacity_sample")?;
                // A derived 64 MiB allowance is valid. A node budget
                // entirely consumed by its launch margin cannot run it.
                let preferred = snapshot.nodes[0].clone();
                let mut small_sample = measured.clone();
                small_sample.stamp = Some(pressure_sample.stamp.clone());
                small_sample.staging = Some(staging);
                small_sample.used_bytes = 110 * MIB;
                small_sample.free_bytes = 18 * MIB;
                small_sample.retained_bytes.insert(oldest.clone(), 40 * MIB);
                small_sample.reclaimable = pressure_sample.reclaimable.clone();
                small_sample.reclaimable.get_mut(&oldest).unwrap().bytes = 40 * MIB;
                snapshot.nodes[0]["limits"]["diskMiB"] = 192.into();
                publish(&mut snapshot.nodes[0], &mut small_sample)?;
                let mut auto_budget = run.clone();
                auto_budget["resources"] = Value::Null;
                let mut too_small = Request::new(&auto_budget, &snapshot.access, &snapshot.checkpoint);
                too_small.preparation = measured_request.preparation;
                assert_eq!(too_small.resources_for(&snapshot.nodes[0]).unwrap().disk_mi_b, 64);
                snapshot.nodes[0]["limits"]["diskMiB"] = 128.into();
                assert!(too_small.resources_for(&snapshot.nodes[0]).is_none());
                let ready_elsewhere = snapshot.select(db, &too_small, true)?;
                assert_eq!(ready_elsewhere.node["id"], fallback);
                assert!(snapshot.pressure(db, &too_small, true, Some(&ready_elsewhere), &HashSet::new())?.is_none());
                snapshot.nodes[0] = preferred;
                let mut restored = measured.clone();
                restored.stamp = Some(pressure_sample.stamp.clone());
                restored.staging = Some(staging);
                restored.reclaimable = pressure_sample.reclaimable.clone();
                publish(&mut reporting, &mut restored)?;

                let refused_checkpoint = json!({
                    "nativePreparationRefusedAt": stamp - 1,
                    "nativePreparationRefusedNode": primary,
                });
                let mut refused = Request::new(&run, &snapshot.access, &refused_checkpoint);
                refused.preparation = measured_request.preparation;
                assert_eq!(snapshot.select(db, &refused, true)?.node["id"], fallback);
                assert!(snapshot.pressure(db, &refused, true, Some(&ready), &HashSet::new())?.is_none());
                assert_eq!(
                    snapshot.pressure(db, &refused, true, None, &HashSet::new())?,
                    None,
                    "the replacement fits without expiring another workspace",
                );
                let mut constrained = measured.clone();
                constrained.free_bytes = 1024 * MIB;
                constrained.observed_free_bytes = Some(constrained.free_bytes);
                constrained.stamp = Some(pressure_sample.stamp.clone());
                constrained.staging = Some(staging);
                constrained.reclaimable = pressure_sample.reclaimable.clone();
                let original = snapshot.nodes[0].clone();
                db.0.execute_batch("SAVEPOINT refused_pressure")?;
                publish(&mut snapshot.nodes[0], &mut constrained)?;
                assert_eq!(
                    snapshot.pressure(db, &refused, true, None, &HashSet::new())?,
                    Some(Pressure::Reclaim {
                        node: primary.clone(),
                        name: primary.clone(),
                        victim: oldest.clone(),
                    }),
                    "only a lone refusable node can retry through a newer capacity report"
                );
                db.0.execute_batch("ROLLBACK TO refused_pressure; RELEASE refused_pressure")?;
                snapshot.nodes[0] = original;

                // A change to the separately mounted staging reserve takes
                // effect before its fresh controller telemetry arrives.
                db.0.execute_batch("SAVEPOINT staging_policy_change")?;
                let mut updated_policy = db.node(&primary)?.unwrap();
                updated_policy.storage.reserve_mi_b += 4096;
                db.save_node(&updated_policy)?;
                let generation = db.node_storage_configuration(&primary)?.unwrap().generation;
                assert_eq!(generation, 1);
                assert!(super::super::disk_capacity::retirement_baseline(db, &primary)?.is_none());
                assert_eq!(snapshot.select(db, &measured_request, true)?.node["id"], fallback);
                assert_eq!(
                    snapshot.pressure(db, &measured_request, true, Some(&ready), &HashSet::new())?,
                    None,
                    "the previous staging policy cannot justify expiring this workspace"
                );
                let mut stale_sample = measured.clone();
                stale_sample.stamp = Some(pressure_sample.stamp.clone());
                stale_sample.reclaimable = pressure_sample.reclaimable.clone();
                stale_sample.staging = Some(staging);
                publish(&mut reporting, &mut stale_sample)?;
                assert!(snapshot.pressure(db, &measured_request, true, Some(&ready), &HashSet::new())?.is_none());

                let mut updated_sample = measured.clone();
                updated_sample.stamp = Some(pressure_sample.stamp.clone());
                updated_sample.reclaimable = pressure_sample.reclaimable.clone();
                updated_sample.staging = Some(super::super::disk_capacity::StagingCapacity {
                    storage_policy_generation: Some(generation),
                    headroom_bytes: 0,
                    ..staging
                });
                publish(&mut reporting, &mut updated_sample)?;
                assert!(snapshot.pressure(db, &measured_request, true, Some(&ready), &HashSet::new())?.is_none());
                db.0.execute_batch("ROLLBACK TO staging_policy_change; RELEASE staging_policy_change")?;

                // The controller keeps the usage of a mounted workspace
                // but reports that this generation cannot release any blocks.
                let mut mount_sample = measured.clone();
                mount_sample.stamp = Some(pressure_sample.stamp.clone());
                mount_sample.staging = Some(staging);
                mount_sample.reclaimable = pressure_sample.reclaimable.clone();
                mount_sample.reclaimable.get_mut(&oldest).unwrap().bytes = 0;
                mount_sample.can_measure_reclaimable = true;
                publish(&mut reporting, &mut mount_sample)?;
                let mut smaller_run = run.clone();
                smaller_run["resources"]["diskMiB"] = (28 * 1024).into();
                let mut smaller = Request::new(&smaller_run, &snapshot.access, &snapshot.checkpoint);
                smaller.preparation = measured_request.preparation;
                assert_eq!(
                    snapshot.pressure(db, &smaller, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::Reclaim {
                        node: primary.clone(),
                        name: primary.clone(),
                        victim: newer.clone(),
                    }),
                    "known unavailable space does not block a sufficient measured prefix",
                );
                let mut restored = measured.clone();
                restored.stamp = Some(pressure_sample.stamp.clone());
                restored.staging = Some(staging);
                restored.reclaimable = pressure_sample.reclaimable.clone();
                publish(&mut reporting, &mut restored)?;
                db.put("environment-retirements", &json!({
                    "id": "routine-on-primary", "runId": id(), "nodes": [primary],
                    "retryAfter": now() + 60_000,
                }))?;
                assert!(
                    snapshot.pressure(db, &measured_request, true, Some(&ready), &HashSet::new())?.is_none(),
                    "a ready fallback is available while the routine erasure is unconfirmed",
                );
                assert_eq!(snapshot.select(db, &measured_request, true)?.node["id"], fallback);
                db.put("environment-retirements", &json!({
                    "id": "routine-on-primary", "runId": id(), "nodes": [primary],
                    "expiredAt": stamp - 60_001,
                }))?;
                assert!(
                    snapshot.pressure(db, &measured_request, true, Some(&ready), &HashSet::new())?.is_none(),
                    "an aged, still-due routine erasure should permit the ready fallback",
                );
                assert_eq!(snapshot.select(db, &measured_request, true)?.node["id"], fallback);
                assert_eq!(
                    snapshot.pressure(db, &measured_request, true, None, &HashSet::new())?,
                    Some(Pressure::Waiting(primary.clone().into())),
                    "an aged, unconfirmed erasure should still block another reclamation",
                );
                db.put("environment-retirements", &json!({
                    "id": "routine-on-primary", "runId": id(), "nodes": [primary],
                }))?;
                let mut inspect_request = Request::new(&run, &snapshot.access, &snapshot.checkpoint);
                inspect_request.preparation = PreparationProof::InspectSource;
                let no_other_victims = HashSet::from([oldest.clone(), newer.clone()]);
                assert_eq!(
                    snapshot.pressure(db, &inspect_request, true, Some(&ready), &no_other_victims)?,
                    Some(Pressure::InspectPreparation),
                    "inspect the seed when scheduled cleanup may suffice and no other victim is eligible",
                );
                assert_eq!(
                    snapshot.pressure(db, &measured_request, true, Some(&ready), &no_other_victims)?,
                    Some(Pressure::Waiting(primary.clone().into())),
                    "the preferred node gets its bounded cleanup window after the seed is measured",
                );
                db.remove("environment-retirements", "routine-on-primary")?;

                // Small local projects need one transfer, even with catalog
                // and revision metadata. Archiveable projects can take the
                // partial-then-full transfer path on the same controller.
                let mut local_run = run.clone();
                local_run["resources"]["diskMiB"] = (8 * 1024).into();
                let project_id = id();
                local_run["snapshot"]["projects"] = json!([{"id": project_id, "sourceMode": "local"}]);
                let workspaces = json!([{"projectId": project_id, "revision": "fixture"}]);
                let archives = crate::project_archives::archiveable_workspaces(&local_run, &workspaces);
                assert_eq!(archives, 0);
                let mut local = Request::new(&local_run, &snapshot.access, &snapshot.checkpoint);
                local.preparation = PreparationProof::Measured(
                    super::super::workspace::prepared_seed_bound(source.path(), &project, archives)?,
                );
                observation.stamp = Some(pressure_sample.stamp.clone());
                observation.staging = Some(super::super::disk_capacity::StagingCapacity {
                    // This frozen seed has no cacheable skills. Its staging
                    // is permitted with less than the optional cache margin.
                    headroom_bytes: 12 * MIB, free_inodes: 16, ..staging
                });
                observation.reclaimable = pressure_sample.reclaimable.clone();
                publish(&mut reporting, &mut observation)?;
                assert_eq!(snapshot.select(db, &local, true)?.node["id"], primary);
                let mut git_run = local_run.clone();
                git_run["snapshot"]["projects"][0]["sourceMode"] = "git".into();
                let archives = crate::project_archives::archiveable_workspaces(&git_run, &workspaces);
                assert_eq!(archives, 1);
                local.preparation = PreparationProof::Measured(
                    super::super::workspace::prepared_seed_bound(source.path(), &project, archives)?,
                );
                let full_transfer = snapshot.select(db, &local, true)?;
                assert_eq!(full_transfer.node["id"], primary);
                assert!(full_transfer.full_native_seed);
                assert!(!full_transfer.archive_only);

                // A large checkout cannot be sent to this staging filesystem.
                // An archive-only start can use a cached checkout on the same node.
                let archived_seed = std::fs::OpenOptions::new().write(true).open(project.join("seed"))?;
                archived_seed.set_len(4 * 1024 * MIB)?;
                let bound = super::super::workspace::prepared_seed_bound(source.path(), &project, archives)?;
                let mut archive_only = Request::new(&git_run, &snapshot.access, &snapshot.checkpoint);
                archive_only.preparation = PreparationProof::Measured(bound);
                let selected = snapshot.select(db, &archive_only, true)?;
                assert_eq!(selected.node["id"], primary);
                assert!(selected.archive_only);
                assert!(!selected.full_native_seed);
                assert!(selected.staging_charge.is_some_and(|charge| charge.bytes <= 12 * MIB));
                assert!(!bound.archive_only().unwrap().can_justify_expiration());
                assert!(snapshot.pressure(db, &archive_only, true, Some(&selected), &HashSet::new())?.is_none());
                archived_seed.set_len(b"prepared source".len() as u64)?;

                git_run["resources"]["diskMiB"] = (11 * 1024).into();
                let mut archive_overlap = Request::new(&git_run, &snapshot.access, &snapshot.checkpoint);
                archive_overlap.preparation = local.preparation;
                observation.stamp = Some(pressure_sample.stamp.clone());
                observation.staging = Some(super::super::disk_capacity::StagingCapacity {
                    headroom_bytes: 12 * 1024 * MIB,
                    free_inodes: staging.free_inodes + staging.work_pool_free_inodes,
                    shares_pool: true, ..staging
                });
                observation.reclaimable = pressure_sample.reclaimable.clone();
                observation.pool_staging_bytes = 2 * 1024 * MIB;
                publish(&mut reporting, &mut observation)?;
                let ready_during_copy = snapshot.select(db, &archive_overlap, true)?;
                assert_eq!(ready_during_copy.node["id"], fallback);
                assert!(snapshot.pressure(db, &archive_overlap, true, Some(&ready_during_copy), &HashSet::new())?.is_none(),
                    "an unmaterialized controller receipt was the entire shortfall");
                git_run["resources"]["diskMiB"] = (23 * 1024 + 512).into();
                let mut with_proven_pressure =
                    Request::new(&git_run, &snapshot.access, &snapshot.checkpoint);
                with_proven_pressure.preparation = local.preparation;
                assert_eq!(
                    snapshot.pressure(
                        db,
                        &with_proven_pressure,
                        true,
                        Some(&ready_during_copy),
                        &HashSet::new(),
                    )?,
                    Some(Pressure::Reclaim {
                        node: primary.clone(),
                        name: primary.clone(),
                        victim: oldest.clone(),
                    }),
                    "the first victim is justified and the complete measured prefix covers the peak",
                );

                // Retained journals get their first direct quota during
                // controller startup. They can resume with a full allowance,
                // but unverified work geometry cannot authorize an expiry.
                let mut legacy_run = run.clone();
                legacy_run["chatId"] = oldest.clone().into();
                legacy_run["resources"]["diskMiB"] = (8 * 1024).into();
                let legacy_checkpoint = json!({ "nodeId": primary });
                let mut legacy = Request::new(&legacy_run, &snapshot.access, &legacy_checkpoint);
                legacy.preparation = measured_request.preparation;
                let mut legacy_sample = measured.clone();
                legacy_sample.stamp = Some(pressure_sample.stamp.clone());
                legacy_sample.staging = Some(super::super::disk_capacity::StagingCapacity {
                    work_pool_free_inodes: staging.work_quota.workload_inodes, ..staging
                });
                legacy_sample.reclaimable = pressure_sample.reclaimable.clone();
                publish(&mut reporting, &mut legacy_sample)?;
                let legacy_capacity = super::super::disk_capacity::pressure_sample(
                    db, &snapshot.nodes[0], &measured,
                )?.unwrap();
                let PreparationProof::Measured(seed_bound) = legacy.preparation else {
                    unreachable!();
                };
                let legacy_plan = snapshot.preparation_capacity(
                    &legacy, &snapshot.nodes[0], &legacy_capacity, 8 * 1024 * MIB, seed_bound,
                ).unwrap();
                assert!(legacy_plan.fits);
                assert!(!legacy_plan.verified_quota);
                assert_eq!(
                    legacy_plan.work_inodes,
                    staging.work_quota.inode_limit(8 * 1024 * MIB)
                );
                assert_eq!(snapshot.select(db, &legacy, true)?.node["id"], primary);
                legacy_sample.stamp = Some(pressure_sample.stamp.clone());
                legacy_sample.staging = Some(staging);
                legacy_sample.retained_quota.insert(
                    oldest.clone(),
                    super::super::disk_capacity::RetainedQuota {
                        attempt_id: old_attempt.clone(),
                        bytes: 8 * 1024 * MIB - 5120,
                        inodes: staging.work_quota.inode_limit(8 * 1024 * MIB),
                        initialized: true,
                        migrated_inode_limit: None,
                    },
                );
                publish(&mut reporting, &mut legacy_sample)?;
                let close_to_quota = super::super::disk_capacity::pressure_sample(
                    db, &snapshot.nodes[0], &measured,
                )?.unwrap();
                let refresh = snapshot.preparation_capacity(
                    &legacy, &snapshot.nodes[0], &close_to_quota, 8 * 1024 * MIB, seed_bound,
                ).unwrap();
                assert!(refresh.verified_quota);
                assert!(refresh.fits);
                assert!(!refresh.fits_quota, "an assumed refresh cost is not proof");
                assert_eq!(snapshot.select(db, &legacy, true)?.node["id"], primary);
                observation.stamp = Some(pressure_sample.stamp.clone());
                observation.staging = Some(staging);
                observation.reclaimable = pressure_sample.reclaimable.clone();
                publish(&mut reporting, &mut observation)?;

                snapshot.nodes[0]["limits"]["diskMiB"] = generous_budget.clone();
                measured_request.preparation = PreparationProof::InspectSource;
                assert_eq!(
                    snapshot.pressure(db, &measured_request, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::InspectPreparation),
                    "an available source must be checked even when the protocol bound would fit",
                );

                let seed = std::fs::File::options().write(true).open(project.join("seed"))?;
                seed.set_len(18 * 1024 * MIB)?;
                let mut small_allowance = run.clone();
                small_allowance["resources"] = json!({"diskMiB":16 * 1024});
                let mut small = Request::new(&small_allowance, &snapshot.access, &snapshot.checkpoint);
                small.preparation = PreparationProof::Measured(
                    super::super::workspace::prepared_seed_bound(source.path(), &project, 0)?,
                );
                assert!(
                    snapshot.pressure(db, &small, true, Some(&ready), &HashSet::new())?.is_none(),
                    "a shared fit must not override the task allowance",
                );
                seed.set_len(16 * 1024 * MIB - 1)?;
                small.preparation = PreparationProof::Measured(
                    super::super::workspace::prepared_seed_bound(source.path(), &project, 0)?,
                );
                assert!(
                    snapshot.pressure(db, &small, true, Some(&ready), &HashSet::new())?.is_none(),
                    "allocation rounding and metadata must also fit the task's byte quota",
                );
                seed.set_len(33 * 1024 * MIB)?;
                assert!(super::super::workspace::prepared_seed_bound(source.path(), &project, 0).is_err());
                snapshot.nodes[0]["limits"]["diskMiB"] = 102400.into();

                // A measured seed can require a larger oldest prefix than
                // the ordinary allowance when staging shares the work pool.
                seed.set_len(12 * 1024 * MIB)?;
                let mut peak_run = run.clone();
                peak_run["resources"]["diskMiB"] = (16 * 1024).into();
                let mut peak_request = Request::new(&peak_run, &snapshot.access, &snapshot.checkpoint);
                peak_request.preparation = PreparationProof::Measured(
                    super::super::workspace::prepared_seed_bound(source.path(), &project, 0)?,
                );
                let separate = staging;
                let shared = super::super::disk_capacity::StagingCapacity {
                    headroom_bytes: 12 * 1024 * MIB,
                    free_inodes: staging.free_inodes + staging.work_pool_free_inodes,
                    shares_pool: true,
                    ..staging
                };
                let original_node = snapshot.nodes[0].clone();
                let mut shared_sample = measured.clone();
                shared_sample.stamp = Some(pressure_sample.stamp.clone());
                shared_sample.staging = Some(shared);
                shared_sample.reclaimable = pressure_sample.reclaimable.clone();
                publish(&mut snapshot.nodes[0], &mut shared_sample)?;
                let ready_for_peak = snapshot.select(db, &peak_request, true)?;
                assert_eq!(ready_for_peak.node["id"], fallback);
                assert_eq!(
                    snapshot.pressure(db, &peak_request, true, Some(&ready_for_peak), &HashSet::new())?,
                    Some(Pressure::Reclaim { node: primary.clone(), name: primary.clone(), victim: oldest.clone() })
                );
                // The work allowance already fits raw free bytes, while the
                // shared controller's real operating reserve blocks the seed.
                seed.set_len(MIB)?;
                let mut operating_run = run.clone();
                operating_run["resources"]["diskMiB"] = (32 * 1024).into();
                let mut operating = Request::new(&operating_run, &snapshot.access, &snapshot.checkpoint);
                operating.preparation = PreparationProof::Measured(
                    super::super::workspace::prepared_seed_bound(source.path(), &project, 0)?,
                );
                let mut operating_sample = measured.clone();
                operating_sample.free_bytes = 33 * 1024 * MIB;
                operating_sample.used_bytes = 67 * 1024 * MIB;
                for shares_pool in [true, false] {
                    operating_sample.stamp = Some(pressure_sample.stamp.clone());
                    operating_sample.reclaimable = pressure_sample.reclaimable.clone();
                    operating_sample.staging = Some(super::super::disk_capacity::StagingCapacity {
                        headroom_bytes: 0, headroom_deficit_bytes: Some(7 * 1024 * MIB),
                        operating_reserve_bytes: Some(40 * 1024 * MIB), shares_pool, ..shared
                    });
                    publish(&mut snapshot.nodes[0], &mut operating_sample)?;
                    let ready = snapshot.select(db, &operating, true)?;
                    assert_eq!(ready.node["id"], fallback);
                    let pressure = snapshot.pressure(db, &operating, true, Some(&ready), &HashSet::new())?;
                    assert_eq!(
                        pressure,
                        shares_pool.then(|| Pressure::Reclaim {
                            node: primary.clone(), name: primary.clone(), victim: oldest.clone(),
                        }),
                    );
                    if let Some(pressure) = pressure {
                        let refusal = pressure.wait(Ok(ready.rejected));
                        let wait = crate::worker::disk_wait_detail(&refusal.message).unwrap();
                        assert_eq!(wait.node_name.as_deref(), Some(primary.as_str()));
                        assert!(!wait.checking);
                        assert!(wait.shortfall_gb.is_some());
                        assert_eq!(refusal.capacity_nodes.as_deref(), Some(std::slice::from_ref(&primary)));
                    }
                }
                for deficit in [Some(25 * 1024 * MIB), None] {
                    shared_sample.stamp = Some(pressure_sample.stamp.clone());
                    shared_sample.staging = Some(super::super::disk_capacity::StagingCapacity {
                        headroom_bytes: 0, headroom_deficit_bytes: deficit, ..shared
                    });
                    shared_sample.reclaimable = pressure_sample.reclaimable.clone();
                    publish(&mut snapshot.nodes[0], &mut shared_sample)?;
                    assert_eq!(snapshot.select(db, &peak_request, true)?.node["id"], fallback);
                    assert!(
                        snapshot.pressure(db, &peak_request, true, Some(&ready_for_peak), &HashSet::new())?.is_none(),
                        "the known prefix cannot recover this control filesystem's deficit",
                    );
                }
                shared_sample.stamp = Some(pressure_sample.stamp.clone());
                shared_sample.staging = Some(shared);
                shared_sample.reclaimable = pressure_sample.reclaimable.clone();
                shared_sample.reclaimable.remove(&newer);
                shared_sample.can_measure_reclaimable = true;
                publish(&mut snapshot.nodes[0], &mut shared_sample)?;
                assert_eq!(
                    snapshot.pressure(db, &peak_request, true, Some(&ready_for_peak), &HashSet::new())?,
                    Some(Pressure::Measuring(primary.clone().into())),
                    "the unknown footprint is inside the measured peak prefix",
                );

                // The first victim can cover the ordinary allowance while the
                // remaining source preparation still needs the next victim.
                shared_sample.free_bytes += 12 * 1024 * MIB;
                shared_sample.used_bytes -= 12 * 1024 * MIB;
                shared_sample.retained_bytes.remove(&oldest);
                shared_sample.stamp = Some(pressure_sample.stamp.clone());
                shared_sample.staging = Some(super::super::disk_capacity::StagingCapacity {
                    headroom_bytes: shared_sample.free_bytes, ..shared
                });
                shared_sample.reclaimable = pressure_sample.reclaimable.clone();
                shared_sample.reclaimable.remove(&oldest);
                publish(&mut snapshot.nodes[0], &mut shared_sample)?;
                let mut ordinary = Request::new(&peak_run, &snapshot.access, &snapshot.checkpoint);
                let ordinary_ready = snapshot.select(db, &ordinary, true)?;
                assert_eq!(ordinary_ready.node["id"], primary);
                ordinary.preparation = PreparationProof::InspectSource;
                assert_eq!(
                    snapshot.pressure(db, &ordinary, true, Some(&ordinary_ready), &HashSet::new())?,
                    Some(Pressure::InspectPreparation),
                );
                assert_eq!(snapshot.select(db, &peak_request, true)?.node["id"], fallback);
                assert_eq!(
                    snapshot.pressure(db, &peak_request, true, Some(&ready_for_peak), &HashSet::new())?,
                    Some(Pressure::Reclaim { node: primary.clone(), name: primary.clone(), victim: newer.clone() })
                );
                snapshot.nodes[0] = original_node;
                observation = measured.clone();
                observation.stamp = Some(pressure_sample.stamp.clone());
                observation.staging = Some(separate);
                observation.reclaimable = pressure_sample.reclaimable.clone();
                publish(&mut reporting, &mut observation)?;

                // Rewriting shared blocks can exhaust a live allowance without
                // raising its quota charge. Prefer a ready fallback over early
                // expiration to satisfy these reservations.
                let live = id();
                db.put_attempt_fixture(&json!({
                    "id": live, "runId": id(), "nodeId": primary, "createdAt": stamp - 100,
                    "resources": {"cpu": 1, "memoryMiB": 128, "diskMiB": 32 * 1024},
                }))?;
                let attempts = std::mem::replace(&mut snapshot.attempts, db.attempts()?);
                let mut cow = measured.clone();
                cow.used_bytes = 88 * 1024 * MIB;
                cow.free_bytes = 40 * 1024 * MIB;
                cow.owned_bytes.insert(live, 30 * 1024 * MIB);
                cow.reflink_pool = true;
                cow.reflink_pool_verified = true;
                cow.reclaimable = pressure_sample.reclaimable.clone();
                cow.stamp = Some(pressure_sample.stamp.clone());
                cow.staging = Some(staging);
                let prior = snapshot.nodes[0].clone();
                snapshot.nodes[0]["limits"]["diskMiB"] = generous_budget.clone();
                publish(&mut snapshot.nodes[0], &mut cow.clone())?;
                let mut cow_run = peak_run.clone();
                cow_run["resources"]["diskMiB"] = (32 * 1024).into();
                let mut cow_request = Request::new(&cow_run, &snapshot.access, &snapshot.checkpoint);
                cow_request.preparation = peak_request.preparation;
                let cow_ready = snapshot.select(db, &cow_request, true)?;
                assert_eq!(cow_ready.node["id"], fallback);
                assert!(snapshot.pressure(db, &cow_request, true, Some(&cow_ready), &HashSet::new())?.is_none());

                snapshot.nodes[1]["accepting"] = false.into();
                let mut unverified = cow.clone();
                unverified.reflink_pool_verified = false;
                publish(&mut snapshot.nodes[0], &mut unverified)?;
                assert!(snapshot.select(db, &cow_request, true).is_err());
                assert!(
                    snapshot.pressure(db, &cow_request, true, None, &HashSet::new())?.is_none(),
                    "conservative admission geometry alone cannot authorize early expiration",
                );

                for (description, free_gib, limit, seed_staging) in [
                    ("filesystem pressure", 40, generous_budget.clone(), staging),
                    ("configured budget pressure", 80, json!(144 * 1024), staging),
                    ("mandatory shared staging", 68, generous_budget.clone(), super::super::disk_capacity::StagingCapacity {
                        headroom_bytes: 32 * 1024 * MIB, ..shared
                    }),
                ] {
                    let mut sample = cow.clone();
                    sample.free_bytes = free_gib * 1024 * MIB;
                    sample.staging = Some(seed_staging);
                    snapshot.nodes[0]["limits"]["diskMiB"] = limit;
                    publish(&mut snapshot.nodes[0], &mut sample)?;
                    assert!(snapshot.select(db, &cow_request, true).is_err(), "{description}");
                    assert_eq!(
                        snapshot.pressure(db, &cow_request, true, None, &HashSet::new())?,
                        Some(Pressure::Reclaim {
                            node: primary.clone(),
                            name: primary.clone(),
                            victim: oldest.clone(),
                        }),
                        "{description}: the measured prefix covers the reservation shortfall",
                    );
                }

                let mut pending = cow.clone();
                pending.free_bytes = 60 * 1024 * MIB;
                pending.observed_free_bytes = Some(80 * 1024 * MIB);
                pending.pool_staging_bytes = 20 * 1024 * MIB;
                publish(&mut snapshot.nodes[0], &mut pending)?;
                assert!(snapshot.select(db, &cow_request, true).is_err());
                assert!(
                    snapshot.pressure(db, &cow_request, true, None, &HashSet::new())?.is_none(),
                    "an in-flight staging promise alone must not justify deletion",
                );

                for (victim, gib) in [(&oldest, 12), (&newer, 20)] {
                    let bytes = gib * 1024 * MIB;
                    cow.free_bytes += bytes;
                    cow.used_bytes -= bytes;
                    cow.retained_bytes.remove(victim);
                    cow.reclaimable.remove(victim);
                    let mut fresh = cow.clone();
                    publish(&mut snapshot.nodes[0], &mut fresh)?;
                    if victim == &oldest {
                        assert!(snapshot.select(db, &cow_request, true).is_err());
                        assert_eq!(
                            snapshot.pressure(db, &cow_request, true, None, &HashSet::new())?,
                            Some(Pressure::Reclaim {
                                node: primary.clone(),
                                name: primary.clone(),
                                victim: newer.clone(),
                            }),
                        );
                    }
                }
                let ready_after_reclaim = snapshot.select(db, &cow_request, true)?;
                assert_eq!(ready_after_reclaim.node["id"], primary);
                snapshot.nodes[1]["accepting"] = true.into();
                snapshot.attempts = attempts;
                snapshot.nodes[0] = prior;
                observation = measured.clone();
                observation.stamp = Some(pressure_sample.stamp.clone());
                observation.staging = Some(staging);
                observation.reclaimable = pressure_sample.reclaimable.clone();
                publish(&mut reporting, &mut observation)?;

                // When the middle proof is pending, the much larger newest
                // candidate could otherwise hide the actual oldest prefix.
                db.change_run(&busy, crate::runs::RunChanges::finished(RunStatus::Succeeded, stamp - 1))?;
                observation.stamp = Some(pressure_sample.stamp.clone());
                observation.staging = Some(staging);
                observation.reclaimable = pressure_sample.reclaimable.clone();
                observation.reclaimable.remove(&newer);
                observation.can_measure_reclaimable = true;
                publish(&mut reporting, &mut observation)?;
                assert_eq!(
                    snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::Measuring(primary.clone().into()))
                );
                observation.stamp = Some(pressure_sample.stamp.clone());
                observation.staging = Some(staging);
                observation.reclaimable = pressure_sample.reclaimable.clone();
                publish(&mut reporting, &mut observation)?;
                assert_eq!(
                    snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::Reclaim {
                        node: primary.clone(),
                        name: primary.clone(),
                        victim: oldest.clone(),
                    })
                );
                db.change_run(&busy, crate::runs::RunChanges {
                    status: Some(RunStatus::Queued),
                    finished_at: Some(None),
                    ..Default::default()
                })?;
                snapshot.nodes[0]["limits"]["diskMiB"] = generous_budget;
                assert_eq!(
                    snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::Reclaim {
                        node: primary.clone(),
                        name: primary.clone(),
                        victim: oldest.clone(),
                    })
                );
                // A node clock ahead of the manager can give a stale sample a
                // later timestamp than the new generation's release.
                let replacement = snapshot.attempts.iter().position(|attempt| attempt.id == replacement).unwrap();
                snapshot.attempts[replacement].disk_materialized = true;
                assert!(
                    snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?.is_none()
                );
                snapshot.attempts[replacement].disk_materialized = false;

                // A ready fallback does not justify deleting on an intermediate
                // node when the highest configured preference is unavailable.
                let mut unavailable = node(&higher_priority, 0, json!({}));
                unavailable["accepting"] = false.into();
                snapshot.nodes.push(unavailable);
                snapshot.priorities.insert(0, json!(higher_priority));
                assert_eq!(snapshot.select(db, &request, true)?.node["id"], fallback);
                assert!(snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?.is_none());
                snapshot.nodes[1]["accepting"] = false.into();
                assert!(snapshot.select(db, &request, true).is_err());
                assert_eq!(
                    snapshot.pressure(db, &request, true, None, &HashSet::new())?,
                    Some(Pressure::Reclaim {
                        node: primary.clone(),
                        name: primary.clone(),
                        victim: oldest.clone(),
                    })
                );
                snapshot.nodes[1]["accepting"] = true.into();
                snapshot.nodes.pop();
                snapshot.priorities.remove(0);
                let mut node = snapshot.nodes[0].clone();
                let mut result = super::super::disk_capacity::observation(&node).unwrap();
                result.staging = Some(staging);
                result.stamp = Some(pressure_sample.stamp.clone());
                result.retained_inventory_busy = true;
                publish(&mut node, &mut result)?;
                assert_eq!(
                    snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::Inventory(primary.clone().into()))
                );
                result.staging = Some(staging);
                result.stamp = Some(pressure_sample.stamp.clone());
                result.reclaimable = pressure_sample.reclaimable.clone();
                let newer_proof = result.reclaimable.remove(&newer).unwrap();
                result.can_measure_reclaimable = true;
                publish(&mut node, &mut result)?;
                assert_eq!(
                    snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::Measuring(primary.clone().into()))
                );
                let policy = db.conversation_retention()?;
                db.save_conversation_retention(&cairn_contracts::ConversationRetention {
                    inactivity_days: 0,
                    ..policy.clone()
                })?;
                assert!(
                    snapshot
                        .pressure(db, &request, true, Some(&ready), &HashSet::new())?
                        .is_none()
                );
                let mut resume = run.clone();
                resume["chatId"] = oldest.clone().into();
                resume["resources"] = json!({"diskMiB": 16 * 1024});
                let checkpoint = json!({"nodeId": primary});
                let resume = Request::new(&resume, &snapshot.access, &checkpoint);
                result.staging = Some(staging);
                result.stamp = Some(pressure_sample.stamp.clone());
                result.reflink_pool = true;
                result.can_measure_reclaimable = true;
                publish(&mut node, &mut result)?;
                assert_eq!(
                    snapshot.pressure(db, &resume, true, None, &HashSet::new())?,
                    Some(Pressure::Measuring(primary.clone().into()))
                );
                db.save_conversation_retention(&policy)?;
                result.reflink_pool = false;
                result.staging = Some(staging);
                result.stamp = Some(pressure_sample.stamp);
                result.reclaimable = pressure_sample.reclaimable;
                result.reclaimable.insert(newer.clone(), newer_proof);
                publish(&mut node, &mut result)?;

                db.change_run(
                    &oldest,
                    crate::runs::RunChanges {
                        finished_at: Some(Some(stamp - 1)),
                        ..Default::default()
                    },
                )?;
                assert_eq!(
                    snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::Reclaim {
                        node: primary.clone(),
                        name: primary.clone(),
                        victim: newer.clone(),
                    })
                );
                db.change_run(
                    &oldest,
                    crate::runs::RunChanges {
                        finished_at: Some(None),
                        ..Default::default()
                    },
                )?;

                // The busy run has more than enough data, but remains protected.
                assert!(
                    snapshot
                        .pressure(
                            db,
                            &request,
                            true,
                            Some(&ready),
                            &HashSet::from([oldest.clone()]),
                        )?
                        .is_none()
                );

                db.update_run_placement(
                    &oldest,
                    super::super::run_placement::PlacementChanges {
                        pinned_node_id: Some(Some(primary.clone())),
                        ..Default::default()
                    },
                )?;
                db.0.execute_batch("SAVEPOINT background_retirement")?;
                let original = snapshot.nodes.clone();
                let mut ample = super::super::disk_capacity::observation(&original[0]).unwrap();
                let details = super::super::disk_capacity::pressure_sample(db, &original[0], &ample)?.unwrap();
                ample.free_bytes = 64 * 1024 * MIB;
                ample.observed_free_bytes = Some(ample.free_bytes);
                ample.staging = details.staging;
                ample.stamp = Some(details.stamp);
                let started = |node: &str| -> Result<_> {
                    Ok(db.attempts()?.into_iter()
                        .filter(|attempt| attempt.node_id == node && is_active_attempt(attempt))
                        .map(|attempt| attempt.id).collect())
                };
                ample.prepared_work_attempts = started(&primary)?;
                let mut refresher = ample.clone();
                let mut backup_report = ample.clone();
                backup_report.stamp = Some(serde_json::from_value(json!({"bootId": "backup", "bootMs": 10}))?);
                backup_report.retained_bytes.clear();
                backup_report.prepared_work_attempts = started(&fallback)?;
                publish(&mut snapshot.nodes[0], &mut ample)?;
                publish(&mut snapshot.nodes[1], &mut backup_report)?;
                db.put_node_fixture(&snapshot.nodes[0])?;
                db.put_node_fixture(&snapshot.nodes[1])?;
                db.put("node-volumes", &json!({
                    "id": format!("{oldest}:{fallback}"), "runId": oldest,
                    "nodeId": fallback, "materialized": true, "diskMiB": 32 * 1024,
                }))?;
                assert_eq!(snapshot.select(db, &request, true)?.node["id"], primary);
                crate::environment_expiration::reclaim_under_pressure(db, &primary, &oldest, None)?;
                let retirement = db.run(&oldest)?.unwrap()["environmentRetirementId"].as_str().unwrap().to_owned();

                refresher.stamp = Some(serde_json::from_value(json!({"bootId": "fixture", "bootMs": 90}))?);
                publish(&mut snapshot.nodes[0], &mut refresher)?;
                db.put_node_fixture(&snapshot.nodes[0])?;
                let alternatives = snapshot.nodes.split_off(1);
                assert_eq!(
                    snapshot.select(db, &request, true)?.node["id"], primary,
                    "the sole node can admit from a fresh report before deletion begins",
                );
                snapshot.nodes.extend(alternatives);

                db.0.execute_batch("SAVEPOINT starting_before_delete")?;
                db.put_attempt_fixture(&json!({
                    "id": id(), "runId": queued, "nodeId": primary, "createdAt": stamp + 1,
                    "resources": { "cpu": 2, "memoryMiB": 4096, "diskMiB": 32768 },
                }))?;
                let deferred = crate::environment_expiration::begin_disk_deletion(
                    db, &oldest, &primary, Some(&retirement),
                ).unwrap_err();
                assert_eq!(deferred.code.as_deref(), Some("native_start_pending"));
                db.put_attempt_fixture(&json!({
                    "id": id(), "runId": queued, "nodeId": fallback, "createdAt": stamp + 1,
                    "resources": { "cpu": 2, "memoryMiB": 4096, "diskMiB": 32768 },
                }))?;
                let deferred = crate::environment_expiration::begin_disk_deletion(
                    db, &oldest, &fallback, Some(&retirement),
                ).unwrap_err();
                assert_eq!(deferred.code.as_deref(), Some("native_start_pending"));
                db.0.execute_batch("ROLLBACK TO starting_before_delete; RELEASE starting_before_delete")?;
                crate::environment_expiration::begin_disk_deletion(
                    db, &oldest, &primary, Some(&retirement),
                )?;
                let ready_during_cleanup = snapshot.select(db, &request, true)?;
                assert_eq!(ready_during_cleanup.node["id"], fallback);
                assert!(
                    snapshot.pressure(db, &request, true, Some(&ready_during_cleanup), &HashSet::new())?.is_none(),
                    "background retirement does not delay a ready fallback"
                );
                crate::environment_expiration::set_background_deletion_in_flight(
                    db, &oldest, &primary, Some(&retirement), false,
                )?;
                assert_eq!(
                    snapshot.select(db, &request, true)?.node["id"], fallback,
                    "a ready fallback outranks an unacknowledged deletion",
                );
                let alternatives = snapshot.nodes.split_off(1);
                assert_eq!(
                    snapshot.select(db, &request, true)?.node["id"], primary,
                    "the only eligible node can admit from the baseline after a failed delete request",
                );
                snapshot.nodes.extend(alternatives);
                crate::environment_expiration::begin_disk_deletion(
                    db, &oldest, &primary, Some(&retirement),
                )?;
                crate::environment_expiration::restore_interrupted_deletion_fences(db)?;
                assert!(matches!(
                    crate::environment_expiration::background_disk_deletion(db, &primary)?,
                    Some(crate::environment_expiration::BackgroundDeletion::Unacknowledged)
                ));
                db.0.execute_batch("SAVEPOINT starting_before_retry")?;
                db.put_attempt_fixture(&json!({
                    "id": id(), "runId": queued, "nodeId": primary, "createdAt": stamp + 1,
                    "resources": { "cpu": 2, "memoryMiB": 4096, "diskMiB": 32768 },
                }))?;
                let deferred = crate::environment_expiration::begin_disk_deletion(
                    db, &oldest, &primary, Some(&retirement),
                ).unwrap_err();
                assert_eq!(deferred.code.as_deref(), Some("native_start_pending"));
                db.0.execute_batch("ROLLBACK TO starting_before_retry; RELEASE starting_before_retry")?;
                crate::environment_expiration::begin_disk_deletion(
                    db, &oldest, &primary, Some(&retirement),
                )?;
                let receipt = serde_json::from_value(json!({"bootId": "fixture", "bootMs": 100}))?;
                crate::environment_expiration::finish_disk_deletion(
                    db, &oldest, &primary, Some(&retirement), Some(&receipt),
                )?;
                let alternatives = snapshot.nodes.split_off(1);
                assert_eq!(
                    snapshot.select(db, &request, true)?.node["id"], primary,
                    "the sole node can use verified pre-delete headroom after the controller unlocks",
                );
                snapshot.nodes.extend(alternatives);

                crate::environment_expiration::begin_disk_deletion(
                    db, &oldest, &fallback, Some(&retirement),
                )?;
                let preferred = snapshot.nodes.remove(0);
                assert!(
                    super::super::disk_capacity::admission_capacity(db, &snapshot.nodes[0])?.is_some(),
                    "the receiver still exposes a conservative pre-delete budget",
                );
                assert!(
                    snapshot.select(db, &request, true).is_err(),
                    "new starts wait while a second native node physically erases the retired disk",
                );
                snapshot.nodes.insert(0, preferred);
                db.remove("native-capacity-samples", &format!("native-capacity-samples:{fallback}"))?;
                let mut prefers_backup = run.clone();
                prefers_backup["preferredNodeId"] = fallback.clone().into();
                let prefers_backup = Request::new(&prefers_backup, &snapshot.access, &snapshot.checkpoint);
                let available = snapshot.select(db, &prefers_backup, true)?;
                assert_eq!(available.node["id"], primary);
                assert!(snapshot.pressure(db, &prefers_backup, true, Some(&available), &HashSet::new())?.is_none());
                db.put("environment-retirements", &json!({
                    "id": id(), "runId": id(), "nodes": [fallback], "expiredAt": now(),
                }))?;
                assert_eq!(
                    snapshot.pressure(db, &prefers_backup, true, Some(&available), &HashSet::new())?,
                    Some(Pressure::Waiting(fallback.clone().into())),
                    "ordinary pending retirement retains its fallback window",
                );
                db.0.execute_batch("ROLLBACK TO background_retirement; RELEASE background_retirement")?;
                snapshot.nodes = original;

                crate::environment_expiration::reclaim_under_pressure(db, &primary, &oldest, Some(&run))?;
                assert_eq!(db.run(&oldest)?.unwrap()["pinnedNodeId"], primary);
                assert_eq!(
                    crate::environment_expiration::retiring_nodes(db, &oldest)?,
                    std::slice::from_ref(&primary)
                );
                assert!(
                    db.conversation(&oldest)?
                        .unwrap()
                        .environment_expired
                );
                assert!(
                    !db.conversation(&busy)?
                        .unwrap()
                        .environment_expired
                );
                assert_eq!(
                    snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::Waiting(primary.clone().into()))
                );
                // A person does not wait for a node whose reserve alone is left: the
                // ready one would be chosen anyway, unless the conversation names a node.
                let idle = snapshot.attempts.clone();
                snapshot.attempts = only_reserve_left(&idle);
                assert!(ready.spare);
                assert_eq!(
                    snapshot.pressure(db, &request, true, Some(&ready), &HashSet::new())?,
                    None
                );
                let mut named = run.clone();
                named["preferredNodeId"] = primary.clone().into();
                let named = Request::new(&named, &snapshot.access, &snapshot.checkpoint);
                assert_eq!(
                    snapshot.pressure(db, &named, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::Waiting(primary.clone().into()))
                );
                snapshot.attempts = idle;
                let mut unresolved = run.clone();
                unresolved["resources"] = json!({"diskMiB": 32 * 1024});
                let mut unresolved = Request::new(&unresolved, &snapshot.access, &snapshot.checkpoint);
                unresolved.preparation = PreparationProof::InspectSource;
                assert_eq!(
                    snapshot.pressure(db, &unresolved, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::Waiting(primary.clone().into())),
                    "the initiating request waits while its preferred node can reclaim",
                );
                let disk_report = snapshot.nodes[0]["diskCapacity"].take();
                assert_eq!(
                    snapshot.pressure(db, &unresolved, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::Waiting(primary.clone().into())),
                    "renegotiation preserves the ongoing retirement's fallback window",
                );
                assert_eq!(snapshot.select(db, &unresolved, true)?.node["id"], fallback);
                snapshot.nodes[0]["diskCapacity"] = disk_report;
                let reclaim_id = format!("native-capacity-reclaims:{primary}");
                let reclaim = db.get("native-capacity-reclaims", &reclaim_id)?.unwrap();
                let mut overdue = reclaim.clone();
                overdue["fallbackAfter"] = 0.into();
                db.put("native-capacity-reclaims", &overdue)?;
                assert!(snapshot.pressure(db, &unresolved, true, Some(&ready), &HashSet::new())?.is_none());
                assert_eq!(snapshot.select(db, &unresolved, true)?.node["id"], fallback);
                assert_eq!(
                    snapshot.pressure(db, &unresolved, true, None, &HashSet::new())?,
                    Some(Pressure::Waiting(primary.clone().into())),
                );
                db.put("native-capacity-reclaims", &reclaim)?;
                snapshot.nodes[0]["pressure"] = "separate controller staging is full".into();
                assert!(snapshot.pressure(db, &unresolved, true, Some(&ready), &HashSet::new())?.is_none());
                snapshot.nodes[0]["pressure"] = Value::Null;
                snapshot.nodes[0]["accepting"] = false.into();
                assert_eq!(
                    snapshot.pressure(db, &unresolved, true, None, &HashSet::new())?,
                    Some(Pressure::Waiting(primary.clone().into())),
                    "another node cannot expire a second victim while this one's receipt is pending",
                );
                assert!(
                    snapshot.pressure(db, &unresolved, true, Some(&ready), &HashSet::new())?.is_none(),
                    "a ready fallback can run if the owner node becomes unavailable",
                );
                snapshot.nodes[0]["accepting"] = true.into();
                let mut next_turn = run.clone();
                next_turn["chatExecution"] = json!({ "messageId": id() });
                let next_turn = Request::new(&next_turn, &snapshot.access, &snapshot.checkpoint);
                assert_eq!(
                    snapshot.pressure(db, &next_turn, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::Waiting(primary.clone().into()))
                );
                let mut unrelated = run.clone();
                unrelated["chatId"] = id().into();
                let unrelated = Request::new(&unrelated, &snapshot.access, &snapshot.checkpoint);
                assert_eq!(snapshot.select(db, &unrelated, true)?.node["id"], fallback);
                assert_eq!(
                    snapshot.pressure(db, &unrelated, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::Waiting(primary.clone().into())),
                    "another request with the same preferred node gives existing cleanup its window"
                );
                let disk_report = snapshot.nodes[0]["diskCapacity"].take();
                assert_eq!(
                    snapshot.pressure(db, &unrelated, true, Some(&ready), &HashSet::new())?,
                    Some(Pressure::Waiting(primary.clone().into()))
                );
                snapshot.nodes[0]["diskCapacity"] = disk_report;
                db.put("native-capacity-reclaims", &overdue)?;
                assert!(snapshot.pressure(db, &unrelated, true, Some(&ready), &HashSet::new())?.is_none());
                db.put("native-capacity-reclaims", &reclaim)?;
                let mut fallback_run = run.clone();
                fallback_run["preferredNodeId"] = fallback.clone().into();
                let fallback_request = Request::new(&fallback_run, &snapshot.access, &snapshot.checkpoint);
                let solely_ready = snapshot.select(db, &fallback_request, true)?;
                assert_eq!(solely_ready.node["id"], fallback);
                assert!(snapshot.pressure(db, &fallback_request, true, Some(&solely_ready), &HashSet::new())?.is_none());
                assert_eq!(
                    snapshot.pressure(db, &unrelated, true, None, &HashSet::new())?,
                    Some(Pressure::Waiting(primary.clone().into()))
                );
                let mut small = run.clone();
                small["chatId"] = id().into();
                small["resources"] = json!({ "diskMiB": 8192 });
                let small = Request::new(&small, &snapshot.access, &snapshot.checkpoint);
                assert_eq!(snapshot.select(db, &small, true)?.node["id"], primary);
                let mut resuming = run.clone();
                resuming["chatId"] = newer.clone().into();
                resuming["resources"] = json!({ "diskMiB": 24576 });
                let resuming = Request::new(&resuming, &snapshot.access, &snapshot.checkpoint);
                assert_eq!(snapshot.select(db, &resuming, true)?.node["id"], primary);

                // Unlink may restore space before the controller durably acknowledges
                // deletion. Work that already fits in the baseline can still proceed.
                let mut retirement = db.list("environment-retirements")?.remove(0);
                retirement["error"] = "The node did not acknowledge retirement.".into();
                db.put("environment-retirements", &retirement)?;
                let mut refreshed = snapshot.nodes[0].clone();
                let mut sample = super::super::disk_capacity::observation(&refreshed).unwrap();
                sample.free_bytes = 18 * 1024 * MIB;
                sample.used_bytes = 82 * 1024 * MIB;
                sample.staging = Some(staging);
                sample.stamp = Some(serde_json::from_value(json!({
                    "bootId": "fixture", "bootMs": 20,
                }))?);
                publish(&mut refreshed, &mut sample)?;
                snapshot.nodes[0] = refreshed;
                assert_eq!(snapshot.select(db, &request, true)?.node["id"], fallback);
                assert_eq!(snapshot.select(db, &small, true)?.node["id"], primary);

                // A newer controller copy consumes part of the original budget.
                let mut staging_copy = snapshot.nodes[0].clone();
                let mut sample = super::super::disk_capacity::observation(&staging_copy).unwrap();
                sample.staging = Some(staging);
                sample.stamp = Some(serde_json::from_value(json!({
                    "bootId": "fixture", "bootMs": 21,
                }))?);
                sample.pool_staging_bytes = 5 * 1024 * MIB;
                publish(&mut staging_copy, &mut sample)?;
                snapshot.nodes[0] = staging_copy;
                assert_eq!(snapshot.select(db, &small, true)?.node["id"], fallback);

                // Permanently revoking the node abandons its claim without
                // acknowledging erasure or blocking another node's reclamation.
                snapshot.nodes[0]["revoked"] = true.into();
                let fallback_attempt = id();
                db.update_run_placement(
                    &newer,
                    super::super::run_placement::PlacementChanges {
                        node_id: Some(Some(fallback.clone())),
                        ..Default::default()
                    },
                )?;
                db.put_attempt_fixture(&json!({
                    "id": fallback_attempt, "runId": newer, "nodeId": fallback,
                    "released": true, "diskMaterialized": true,
                    "createdAt": stamp - crate::conversation_lifecycle::DAY,
                }))?;
                let mut last_node = snapshot.nodes[1].clone();
                let mut last_sample = super::super::disk_capacity::observation(&last_node).unwrap();
                last_sample.free_bytes = 16 * 1024 * MIB;
                last_sample.used_bytes = 84 * 1024 * MIB;
                last_sample.retained_bytes = HashMap::from([(newer.clone(), 32 * 1024 * MIB)]);
                last_sample.staging = Some(staging);
                last_sample.stamp = Some(serde_json::from_value(json!({ "bootId": "fallback", "bootMs": 10 }))?);
                last_sample.reclaimable = serde_json::from_value(json!({
                    (&newer): { "bytes": 32 * 1024 * MIB, "attemptId": fallback_attempt },
                }))?;
                publish(&mut last_node,
                    &mut last_sample,
                )?;
                snapshot.nodes[1] = last_node;
                snapshot.attempts = db.attempts()?;
                assert_eq!(
                    snapshot.pressure(db, &request, true, None, &HashSet::new())?,
                    Some(Pressure::Waiting(primary.clone().into())),
                );
                crate::environment_expiration::abandon_revoked_reclaim(db, &primary)?;
                assert_eq!(
                    snapshot.pressure(db, &request, true, None, &HashSet::new())?,
                    Some(Pressure::Reclaim { node: fallback.clone(), name: fallback, victim: newer }),
                );
                Ok(())
            })
            .await
            .unwrap();
    }
}
