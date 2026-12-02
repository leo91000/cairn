//! One manager transaction owns admission promises and idempotent native growth.
use crate::{config::now, error::Result, store::Db, validation::text};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub(crate) const MIB: u64 = 1_048_576;
pub(crate) const STEP_MIB: u64 = 8192;
/// Bound both the controller measurement and the published sample to this
/// age so a destructive claim uses retained evidence at most 30 seconds old.
pub(crate) const RECLAIMABLE_FRESH_MS: u32 = 15_000;
pub(crate) const NATIVE_SLOT_OCCUPIED: &str = "The native execution slot is occupied.";
pub(crate) const NATIVE_DISK_RETIRING: &str = "native_disk_retiring";
pub(crate) const NATIVE_PREPARATION_HEADROOM: &str = "Native data pool lacks preparation headroom.";

pub(crate) const NATIVE_PREPARATION_SHARED_BUDGET: &str =
    "Native preparation exceeds the remaining shared disk budget.";

/// Both a sample start and a disk retirement acknowledgement are stamped by
/// the same controller clock, before any sampling and after physical deletion.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PoolStamp {
    boot_id: String,
    boot_ms: u64,
}

impl PoolStamp {
    pub(crate) fn capture() -> Option<Self> {
        let boot_id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
        let boot_id = boot_id.trim();
        crate::validation::uuid(boot_id).ok()?;
        let boot_ms = crate::nodes::boot_ms();
        (boot_ms != u64::MAX).then(|| Self {
            boot_id: boot_id.to_owned(),
            boot_ms,
        })
    }

    pub(crate) fn after(&self, previous: &Self) -> Option<bool> {
        (self.boot_id == previous.boot_id).then_some(self.boot_ms > previous.boot_ms)
    }
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct AllowanceReleaseAck {
    pub(super) epoch: String,
    seen_at: PoolStamp,
}

impl AllowanceReleaseAck {
    pub(super) fn observe(epoch: &str) -> Option<Self> {
        Some(Self {
            epoch: epoch.to_owned(),
            seen_at: PoolStamp::capture()?,
        })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReclaimableFootprint {
    pub bytes: u64,
    pub attempt_id: String,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct WorkQuotaGeometry {
    pub total_bytes: u64,
    pub workload_inodes: u64,
    pub allocation_unit: u64,
}

impl WorkQuotaGeometry {
    pub(crate) fn inode_limit(self, bytes: u64) -> u64 {
        let Some(limit) = (u128::from(bytes) * u128::from(self.workload_inodes))
            .checked_div(u128::from(self.total_bytes))
        else {
            return 0;
        };
        u64::try_from(limit.max(1)).unwrap_or(u64::MAX)
    }
}

/// A migrated directory can keep a quota whose inode geometry differs from its
/// current pool. Apply the same limits during admission and controller setup.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct MigratedInodeLimit {
    pub block_hard: u64,
    pub inode_hard: u64,
}

impl MigratedInodeLimit {
    pub(crate) fn for_grant(self, bytes: u64, current_inodes: u64, calculated: u64) -> u64 {
        let saved = self.inode_hard.max(current_inodes);
        if bytes / 1024 == self.block_hard {
            saved
        } else {
            saved.max(calculated)
        }
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct RetainedQuota {
    pub attempt_id: String,
    pub bytes: u64,
    pub inodes: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub initialized: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub migrated_inode_limit: Option<MigratedInodeLimit>,
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct StagingCapacity {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub storage_policy_generation: Option<u64>,
    pub headroom_bytes: u64,
    /// Already-committed space below zero headroom on the control filesystem.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub headroom_deficit_bytes: Option<u64>,
    /// Fixed operating reserve, independent of live grants and copy promises.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub operating_reserve_bytes: Option<u64>,
    pub allocation_unit: u64,
    pub free_inodes: u64,
    pub work_pool_free_inodes: u64,
    pub work_quota: WorkQuotaGeometry,
    pub shares_pool: bool,
}

impl StagingCapacity {
    fn uses_current_policy(&self, db: &Db<'_>, node: &str) -> Result<bool> {
        Ok(db
            .node_storage_configuration(node)?
            .is_some_and(|configuration| {
                self.storage_policy_generation == Some(configuration.generation)
            }))
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct StagingCommitment {
    // Both already allocated blocks and the remaining reservation count
    // toward the overlap for a manager attempt.
    pub pool_bytes: u64,
    pub other_bytes: u64,
}

impl StagingCommitment {
    pub(crate) fn add(&mut self, shares_pool: bool, bytes: u64) {
        let target = if shares_pool {
            &mut self.pool_bytes
        } else {
            &mut self.other_bytes
        };
        *target = target.saturating_add(bytes);
    }
}

/// Distinct ext4 project usage, reconciled against the same pool observation.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ExclusivePoolUsage {
    pub unowned_pool_bytes: u64,
    pub outside_pool_bytes: u64,
    pub usable_pool_bytes: u64,
    pub matched_attempts: HashSet<String>,
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Observation {
    pub protocol: u8,
    pub captured_at: i64,
    pub used_bytes: u64,
    pub free_bytes: u64,
    /// Available filesystem blocks before temporary controller commitments.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_free_bytes: Option<u64>,
    pub owned_bytes: HashMap<String, u64>,
    #[serde(default)]
    pub retained_bytes: HashMap<String, u64>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub retained_quota: HashMap<String, RetainedQuota>,
    /// A reported inventory can be empty. Older reports omit it entirely.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retained_workspace_attempts: Option<HashMap<String, String>>,
    /// Entries the controller could not inspect while it held the inventory lock.
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pub unverified_retained_workspaces: HashSet<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retained_workspace_inventory_truncated: bool,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub reclaimable: HashMap<String, ReclaimableFootprint>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub measuring_reclaimable: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_measure_reclaimable: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reflink_pool: bool,
    /// Admission uses reflink accounting if the probe fails. Only a positive
    /// probe can support expiration based on the reflink reservation model.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reflink_pool_verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exclusive_pool_usage: Option<ExclusivePoolUsage>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub retained_inventory_busy: bool,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub preparation_bytes: HashMap<String, u64>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub staging_attempts: HashMap<String, StagingCommitment>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub control_staging_attempts: HashMap<String, u64>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pool_staging_bytes: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub other_preparation_bytes: u64,
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pub prepared_work_attempts: HashSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub staging: Option<StagingCapacity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stamp: Option<PoolStamp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub independent_storage_generation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowance_release_ack: Option<AllowanceReleaseAck>,
    pub requests: Vec<GrowthRequest>,
}

// Protocol 1 originally rejected unknown fields inside diskGrowth. Keep
// native accounting in an outer extension so an older manager can keep
// making admission decisions after this controller has negotiated once.
const NATIVE_REPORT_FIELDS: &[&str] = &[
    "stamp",
    "independentStorageGeneration",
    "allowanceReleaseAck",
    "observedFreeBytes",
    "retainedQuota",
    "retainedWorkspaceAttempts",
    "unverifiedRetainedWorkspaces",
    "retainedWorkspaceInventoryTruncated",
    "reclaimable",
    "measuringReclaimable",
    "canMeasureReclaimable",
    "reflinkPool",
    "reflinkPoolVerified",
    "exclusivePoolUsage",
    "retainedInventoryBusy",
    "preparationBytes",
    "stagingAttempts",
    "controlStagingAttempts",
    "poolStagingBytes",
    "otherPreparationBytes",
    "preparedWorkAttempts",
    "staging",
];

pub(crate) fn split_report(report: Observation) -> Result<(Value, Value)> {
    let mut growth = serde_json::to_value(report)?;
    let fields = growth.as_object_mut().unwrap();
    let details: serde_json::Map<_, _> = NATIVE_REPORT_FIELDS
        .iter()
        .filter_map(|key| fields.remove(*key).map(|value| ((*key).to_owned(), value)))
        .collect();
    let details = if details.is_empty() {
        Value::Null
    } else {
        Value::Object(details)
    };
    Ok((growth, details))
}

pub(super) fn heartbeat_report(body: &Value) -> Value {
    let mut growth = body["diskGrowth"].clone();
    if let (Some(fields), Some(details)) = (
        growth.as_object_mut(),
        body["nativeDiskCapacity"].as_object(),
    ) {
        for key in NATIVE_REPORT_FIELDS {
            if let Some(value) = details.get(*key) {
                fields.insert((*key).to_owned(), value.clone());
            }
        }
        if let Some(ack) = body.get("allowanceReleaseAck") {
            fields.insert("allowanceReleaseAck".into(), ack.clone());
        }
    }
    growth
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct GrowthRequest {
    pub attempt_id: String,
    pub current_mi_b: u64,
}

const PRESSURE_SAMPLES: &str = "native-capacity-samples";
const ALLOWANCE_RELEASES: &str = "native-capacity-allowance-releases";
const INITIAL_CAPACITY_REPORTS: &str = "native-capacity-negotiations";
const RETIREMENT_BASELINES: &str = "native-capacity-retirement-baselines";
const PRESSURE_MEASUREMENTS: &str = "native-capacity-measurements";
const STAGE_RESERVATIONS: &str = "native-stage-reservations";
const MEASUREMENT_WAIT_MS: i64 = 60_000;
pub(crate) const MEASUREMENT_ADMISSION: &str = "nativeReclamationMeasurement";

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct MeasurementRequest {
    run_id: String,
    scope: Value,
    target_node: Value,
    paused_for_account: bool,
    started_at: i64,
    refreshed_at: i64,
    runs: Vec<String>,
}

fn measurement_scope(run: &Value) -> Value {
    json!({
        "execution": crate::waits::execution_id(run),
        "admissionRevision": run["environmentAdmissionRevision"],
        "manualResume": run[MEASUREMENT_ADMISSION]["generation"],
        "pin": run["pinnedNodeId"],
        "preference": run["preferredNodeId"],
    })
}

impl MeasurementRequest {
    fn matches(&self, scope: &Value, target_node: &Value) -> bool {
        self.scope == *scope && self.target_node == *target_node
    }

    fn still_waiting(&self, db: &Db<'_>) -> Result<bool> {
        use crate::run_status::RunStatus;
        let Some(run) = db.run(&self.run_id)? else {
            return Ok(false);
        };
        Ok(self.matches(&measurement_scope(&run), &run["targetNodeId"])
            && matches!(
                RunStatus::of(&run),
                Some(RunStatus::Queued | RunStatus::Running)
            )
            && run["cancelRequestedAt"].is_null()
            && crate::conversation_lifecycle::require_active_run(db, &self.run_id).is_ok()
            && !db
                .run_attempts(&self.run_id)?
                .iter()
                .any(super::is_active_attempt))
    }
}

fn measurement_requests(record: &Value) -> HashMap<String, MeasurementRequest> {
    serde_json::from_value(record["requests"].clone()).unwrap_or_default()
}

fn has_live_measurement_waiter(db: &Db<'_>, key: &str) -> Result<bool> {
    let Some(record) = db.get(PRESSURE_MEASUREMENTS, key)? else {
        return Ok(false);
    };
    for request in measurement_requests(&record).into_values() {
        if request.still_waiting(db)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Placement passed its capacity check and is waiting for a coding account.
/// Withdraw its controller hints while preserving the original admission deadline.
pub(crate) fn pause_reclamation_measurement_for_account(db: &Db<'_>, run_id: &str) -> Result<()> {
    for mut record in db.list(PRESSURE_MEASUREMENTS)? {
        let mut requests = measurement_requests(&record);
        let mut updated = false;
        for request in requests.values_mut() {
            if request.run_id == run_id && !request.paused_for_account {
                request.paused_for_account = true;
                updated = true;
            }
        }
        if updated {
            record["requests"] = serde_json::to_value(requests)?;
            db.put(PRESSURE_MEASUREMENTS, &record)?;
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PressureSample {
    pub stamp: PoolStamp,
    #[serde(default)]
    independent_storage_generation: Option<String>,
    #[serde(default)]
    pub observed_free_bytes: Option<u64>,
    #[serde(default)]
    pub retained_quota: HashMap<String, RetainedQuota>,
    #[serde(default)]
    retained_workspace_attempts: Option<HashMap<String, String>>,
    #[serde(default)]
    unverified_retained_workspaces: HashSet<String>,
    #[serde(default)]
    retained_workspace_inventory_truncated: bool,
    pub reclaimable: HashMap<String, ReclaimableFootprint>,
    #[serde(default)]
    pub measurement_estimates: HashMap<String, ReclaimableFootprint>,
    pub measuring_reclaimable: bool,
    pub can_measure_reclaimable: bool,
    pub reflink_pool: bool,
    #[serde(default)]
    pub reflink_pool_verified: bool,
    #[serde(default)]
    pub exclusive_pool_usage: Option<ExclusivePoolUsage>,
    pub retained_busy_since: Option<i64>,
    #[serde(default)]
    observed_allowance_release: Option<String>,
    #[serde(skip)]
    current_allowance_release: Option<String>,
    pub preparation_bytes: HashMap<String, u64>,
    #[serde(default)]
    staging_attempts: HashMap<String, StagingCommitment>,
    #[serde(default)]
    control_staging_attempts: HashMap<String, u64>,
    #[serde(default)]
    pub pool_staging_bytes: u64,
    #[serde(default)]
    pub other_preparation_bytes: u64,
    #[serde(default)]
    pub prepared_work_attempts: HashSet<String>,
    pub staging: Option<StagingCapacity>,
    #[serde(skip)]
    pending_staging: PreparationCharges,
}

fn is_zero(value: &u64) -> bool {
    *value == 0
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct PreparationCharges {
    pool: u64,
    other: u64,
    pending_pool: u64,
    pending_other: u64,
    pending_control: u64,
    pending_inodes: u64,
    pending_work_inodes: u64,
}

#[derive(Clone, Copy)]
pub(super) struct StagingCharge {
    pub bytes: u64,
    pub inodes: u64,
    pub work_inodes: u64,
    pub shares_pool: bool,
}

fn stage_key(attempt: &str) -> String {
    format!("{STAGE_RESERVATIONS}:{attempt}")
}

/// A stage is promised in the same transaction as the workload allowance.
pub(super) fn reserve_stage(
    db: &Db<'_>,
    attempt: &str,
    node: &str,
    charge: StagingCharge,
) -> Result<()> {
    db.put(
        STAGE_RESERVATIONS,
        &json!({
            "id": stage_key(attempt),
            "attemptId": attempt,
            "nodeId": node,
            "bytes": charge.bytes,
            "inodes": charge.inodes,
            "workInodes": charge.work_inodes,
            "sharesPool": charge.shares_pool,
        }),
    )?;
    Ok(())
}

/// The authenticated relay stamps completion after publishing the seed.
pub(crate) fn confirm_stage(db: &Db<'_>, attempt: &str, stamp: &PoolStamp) -> Result<()> {
    if let Some(mut record) = db.get(STAGE_RESERVATIONS, &stage_key(attempt))? {
        record["completedAt"] = serde_json::to_value(stamp)?;
        db.put(STAGE_RESERVATIONS, &record)?;
    }
    Ok(())
}

pub(super) fn has_stage(db: &Db<'_>, attempt: &str) -> Result<bool> {
    Ok(db.get(STAGE_RESERVATIONS, &stage_key(attempt))?.is_some())
}

pub(super) fn release_stage(db: &Db<'_>, attempt: &str) -> Result<()> {
    db.remove(STAGE_RESERVATIONS, &stage_key(attempt))
}

fn pending_stages(
    db: &Db<'_>,
    node: &str,
    stamp: &PoolStamp,
    prepared_work: &HashSet<String>,
    reported: &HashMap<String, StagingCommitment>,
    control: &HashMap<String, u64>,
) -> Result<PreparationCharges> {
    let reservations = db.json_rows(
        "SELECT records.data FROM records JOIN attempts ON attempts.id=json_extract(records.data,'$.attemptId')
         WHERE records.kind=? AND json_extract(records.data,'$.nodeId')=? AND attempts.released=0",
        [STAGE_RESERVATIONS, node],
    )?;
    let mut charge = PreparationCharges::default();
    for stage in reservations {
        if !prepared_work.contains(text(&stage, "attemptId")) {
            let inodes = stage["workInodes"].as_u64().unwrap_or(0);
            charge.pending_work_inodes = charge.pending_work_inodes.saturating_add(inodes);
        }
        let complete = serde_json::from_value::<PoolStamp>(stage["completedAt"].clone())
            .ok()
            .is_some_and(|at| stamp.after(&at) == Some(true));
        if complete {
            continue;
        }
        let commitment = reported
            .get(text(&stage, "attemptId"))
            .copied()
            .unwrap_or_default();
        let (target, covered) = if stage["sharesPool"] == true {
            (&mut charge.pending_pool, commitment.pool_bytes)
        } else {
            (&mut charge.pending_other, commitment.other_bytes)
        };
        // Reconcile each view with receipts from its own sampling phase.
        let bytes = stage["bytes"].as_u64().unwrap_or(0);
        *target = target.saturating_add(bytes.saturating_sub(covered));
        let covered_control = control.get(text(&stage, "attemptId")).copied().unwrap_or(0);
        charge.pending_control = charge
            .pending_control
            .saturating_add(bytes.saturating_sub(covered_control));
        charge.pending_inodes = charge
            .pending_inodes
            .saturating_add(stage["inodes"].as_u64().unwrap_or(0));
    }
    Ok(charge)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Model {
    Legacy,
    Exclusive(PreparationCharges),
    Partitioned {
        preparations: PreparationCharges,
        unowned: u64,
        outside: u64,
        usable: u64,
    },
    VerifiedPressure {
        preparations: PreparationCharges,
        free_bytes: u64,
    },
    Reflink {
        preparations: PreparationCharges,
        reusable_bytes: u64,
        observed_free_bytes: Option<u64>,
    },
}

impl Model {
    pub(super) fn negotiated(self) -> bool {
        self != Self::Legacy
    }

    fn preparations(self) -> PreparationCharges {
        match self {
            Self::Legacy => PreparationCharges::default(),
            Self::Exclusive(bytes)
            | Self::VerifiedPressure {
                preparations: bytes,
                ..
            }
            | Self::Partitioned {
                preparations: bytes,
                ..
            }
            | Self::Reflink {
                preparations: bytes,
                ..
            } => bytes,
        }
    }

    /// Account for staging overlap while checking whether an initial
    /// preparation can fit. This only changes the capacity estimate.
    pub(super) fn with_initial_staging(self, bytes: u64, shares_pool: bool) -> Self {
        let charge = |mut preparations: PreparationCharges| {
            let target = if shares_pool {
                &mut preparations.pool
            } else {
                &mut preparations.other
            };
            *target = target.saturating_add(bytes);
            preparations
        };
        match self {
            Self::Legacy => Self::Legacy,
            Self::Exclusive(preparations) => Self::Exclusive(charge(preparations)),
            Self::Partitioned {
                preparations,
                unowned,
                outside,
                usable,
            } => Self::Partitioned {
                preparations: charge(preparations),
                unowned,
                outside,
                usable,
            },
            Self::VerifiedPressure {
                preparations,
                free_bytes,
            } => Self::VerifiedPressure {
                preparations: charge(preparations),
                free_bytes,
            },
            Self::Reflink {
                preparations,
                reusable_bytes,
                observed_free_bytes,
            } => Self::Reflink {
                preparations: charge(preparations),
                reusable_bytes,
                observed_free_bytes,
            },
        }
    }

    /// Use actual available blocks and assume active grants are already backed.
    /// Controller receipts and pending preparations can overstate future writes.
    pub(super) fn pressure_floor(free_bytes: u64) -> Self {
        Self::VerifiedPressure {
            preparations: PreparationCharges::default(),
            free_bytes,
        }
    }

    /// Honor durable reservations on a reflink pool, where a rewrite within
    /// quota may allocate new blocks. Use observed free space and let the
    /// caller add just the incoming run's mandatory staging.
    pub(super) fn reflink_pressure_floor(self, free_bytes: u64) -> Option<Self> {
        let Self::Reflink { reusable_bytes, .. } = self else {
            return None;
        };
        Some(Self::Reflink {
            preparations: PreparationCharges::default(),
            reusable_bytes,
            observed_free_bytes: Some(free_bytes),
        })
    }

    fn with_distinct_usage(
        self,
        basis: Option<&ExclusivePoolUsage>,
        node: &Value,
        attempts: &[super::attempts::Attempt],
    ) -> Self {
        let (Self::Exclusive(preparations), Some(basis)) = (self, basis) else {
            return self;
        };
        let active = attempts
            .iter()
            .filter(|attempt| attempt.node_id == node["id"] && super::is_active_attempt(attempt))
            .filter(|attempt| basis.matched_attempts.contains(&attempt.id))
            .count();
        if active == 0 || active != basis.matched_attempts.len() {
            // An excluded project without a matching live allowance must
            // stay charged. Wait for the controller's next reconciled sample.
            return self;
        }
        Self::Partitioned {
            preparations,
            unowned: basis.unowned_pool_bytes,
            outside: basis.outside_pool_bytes,
            usable: basis.usable_pool_bytes,
        }
    }

    fn with_reusable_bytes(self, reusable_bytes: u64) -> Self {
        match self {
            Self::Reflink {
                preparations,
                observed_free_bytes,
                ..
            } => Self::Reflink {
                preparations,
                reusable_bytes,
                observed_free_bytes,
            },
            _ => self,
        }
    }
}

impl PressureSample {
    pub(super) fn supports_retirement(&self) -> bool {
        self.independent_storage_generation.is_some() && self.allowance_release_is_current()
    }

    fn allowance_release_is_current(&self) -> bool {
        self.observed_allowance_release == self.current_allowance_release
    }

    fn reconcile_pending_staging(&mut self, db: &Db<'_>, node: &str) -> Result<()> {
        self.pending_staging = pending_stages(
            db,
            node,
            &self.stamp,
            &self.prepared_work_attempts,
            &self.staging_attempts,
            &self.control_staging_attempts,
        )?;
        Ok(())
    }

    fn retain_larger_staging_commitments(&mut self, latest: &Self) {
        self.pool_staging_bytes = self.pool_staging_bytes.max(latest.pool_staging_bytes);
        self.other_preparation_bytes = self
            .other_preparation_bytes
            .max(latest.other_preparation_bytes);
        // A recent sample cannot establish that newly materialized blocks
        // were visible in the pre-delete capacity. Keep only the coverage
        // that both observations attest.
        self.staging_attempts.retain(|attempt, coverage| {
            latest.staging_attempts.get(attempt).is_some_and(|current| {
                coverage.pool_bytes = coverage.pool_bytes.min(current.pool_bytes);
                coverage.other_bytes = coverage.other_bytes.min(current.other_bytes);
                coverage.pool_bytes != 0 || coverage.other_bytes != 0
            })
        });
    }

    pub(super) fn staging_policy_is_current(&self, db: &Db<'_>, node: &str) -> Result<bool> {
        self.staging
            .map_or(Ok(true), |staging| staging.uses_current_policy(db, node))
    }

    fn limit_staging(&mut self, latest: &Self) -> bool {
        let (baseline, current) = match (&mut self.staging, latest.staging) {
            (None, None) => return true,
            (Some(baseline), Some(current)) => (baseline, current),
            _ => return false,
        };
        if baseline.storage_policy_generation != current.storage_policy_generation
            || baseline.allocation_unit != current.allocation_unit
            || baseline.work_quota != current.work_quota
            || baseline.shares_pool != current.shares_pool
        {
            return false;
        }
        baseline.headroom_bytes = baseline.headroom_bytes.min(current.headroom_bytes);
        baseline.headroom_deficit_bytes = baseline
            .headroom_deficit_bytes
            .max(current.headroom_deficit_bytes);
        baseline.free_inodes = baseline.free_inodes.min(current.free_inodes);
        baseline.work_pool_free_inodes = baseline
            .work_pool_free_inodes
            .min(current.work_pool_free_inodes);
        true
    }

    pub(super) fn pending_staging(&self) -> (u64, u64, u64) {
        (
            self.pending_staging.pending_control,
            self.pending_staging.pending_inodes,
            self.pending_staging.pending_work_inodes,
        )
    }

    pub(super) fn model(&self, node: &Value, attempts: &[super::attempts::Attempt]) -> Model {
        let preparations = PreparationCharges {
            pool: self.pool_staging_bytes,
            other: self.other_preparation_bytes,
            ..self.pending_staging
        };
        model(
            self.reflink_pool,
            &self.preparation_bytes,
            preparations,
            node,
            attempts,
        )
        .with_distinct_usage(self.exclusive_pool_usage.as_ref(), node, attempts)
    }

    pub(super) fn waiting_for_retained_inventory(&self) -> bool {
        self.retained_busy_since
            .is_some_and(|since| now().saturating_sub(since) < 2 * super::HEARTBEAT_INTERVAL_MS)
    }

    pub(super) fn admission_model(
        &self,
        node: &Value,
        attempts: &[super::attempts::Attempt],
        sample: &Observation,
        run: &str,
    ) -> Model {
        self.model(node, attempts)
            .with_reusable_bytes(reusable_bytes(
                &self.reclaimable,
                node,
                attempts,
                sample,
                run,
            ))
    }
}

/// The proof must identify the latest potentially materialized generation on
/// this node. The controller's wall clock cannot order manager attempt rows.
pub(super) fn matches_retained_generation<'a>(
    mut attempts: impl Iterator<Item = &'a super::attempts::Attempt> + Clone,
    node: &str,
    measured_attempt: &str,
) -> bool {
    let Some(owner) = attempts.clone().find(|attempt| {
        attempt.id == measured_attempt
            && attempt.node_id == node
            && attempt.released
            && attempt.disk_materialized
            && attempt.role == super::attempts::AttemptRole::Execution
    }) else {
        return false;
    };
    attempts.all(|attempt| {
        !super::is_active_attempt(attempt)
            && (!attempt.disk_materialized
                || attempt.node_id != node
                || attempt.id == owner.id
                || attempt.created_at < owner.created_at)
    })
}

fn reusable_bytes(
    footprints: &HashMap<String, ReclaimableFootprint>,
    node: &Value,
    attempts: &[super::attempts::Attempt],
    sample: &Observation,
    run: &str,
) -> u64 {
    let Some(proof) = footprints.get(run) else {
        return 0;
    };
    let mut related = attempts.iter().filter(|attempt| attempt.run_id == run);
    if !matches_retained_generation(related.clone(), text(node, "id"), &proof.attempt_id)
        || related.any(|attempt| {
            attempt.created_at >= sample.captured_at
                || attempt
                    .released_at
                    .is_some_and(|at| at >= sample.captured_at)
        })
    {
        return 0;
    }
    proof
        .bytes
        .min(sample.retained_bytes.get(run).copied().unwrap_or(0))
}

fn model(
    reflink_pool: bool,
    preparation_bytes: &HashMap<String, u64>,
    mut charges: PreparationCharges,
    node: &Value,
    attempts: &[super::attempts::Attempt],
) -> Model {
    let mut pending = preparation_bytes
        .values()
        .copied()
        .fold(0, u64::saturating_add);
    for attempt in attempts
        .iter()
        .filter(|attempt| attempt.node_id == node["id"] && super::is_active_attempt(attempt))
    {
        if let Some(&claim) = preparation_bytes.get(&attempt.id) {
            // Owned project ingress and startup copies consume the attempt's
            // full workload allowance. Independent staging is kept separate.
            let granted = attempt.resources.disk_mi_b.saturating_mul(MIB);
            pending = pending.saturating_sub(claim.min(granted));
        }
    }
    charges.pool = charges.pool.saturating_add(pending);
    if reflink_pool {
        Model::Reflink {
            preparations: charges,
            reusable_bytes: 0,
            observed_free_bytes: None,
        }
    } else {
        Model::Exclusive(charges)
    }
}

/// A reconnect first uses the legacy-sized heartbeat. While it negotiates
/// extension delivery, a previously measured node must not lose its live
/// preparation charges or grow an allowance using legacy accounting.
pub(super) fn requires_extended_report(
    db: &Db<'_>,
    node: &Value,
    heartbeat: &Value,
    report: &Value,
) -> Result<bool> {
    if report["stamp"].is_object() || !crate::native::policy::node_native(node) {
        return Ok(false);
    }
    let id = text(node, "id");
    if heartbeat["nativeCapacityReport"] == true
        && db
            .get(PRESSURE_SAMPLES, &format!("{PRESSURE_SAMPLES}:{id}"))?
            .is_some()
    {
        return Ok(true);
    }
    Ok(db.0.query_row(
        "SELECT EXISTS (SELECT 1 FROM records JOIN attempts ON attempts.id=json_extract(records.data,'$.attemptId')
         WHERE records.kind=? AND json_extract(records.data,'$.nodeId')=? AND attempts.released=0)",
        [STAGE_RESERVATIONS, id], |row| row.get(0),
    )?)
}

fn measurement_key(node: &str) -> String {
    format!("{PRESSURE_MEASUREMENTS}:{node}")
}

pub(super) fn request_extended_report(db: &Db<'_>, node: &str) -> Result<Value> {
    disk_growth_reply(
        db,
        &measurement_key(node),
        crate::task_storage::limit_mib(db)?,
        &[],
    )
}

/// Keep a requested scan running after the admission wait expires. Its result
/// can still help later requests without making them wait on the entire scan.
pub(super) fn wait_for_measurement(
    db: &Db<'_>,
    node: &str,
    run_id: &str,
    resume: bool,
    candidates: &[&str],
    needed: usize,
) -> Result<bool> {
    let Some(run) = db.run(run_id)? else {
        return Ok(false);
    };
    let scope = measurement_scope(&run);
    // Automatic removal of an unavailable first target changes the scan hint
    // without restarting the admission's bounded wait.
    let target_node = run["targetNodeId"].clone();
    let at = now();
    let admission = &run[MEASUREMENT_ADMISSION];
    let wait_until = match admission["waitUntil"]
        .as_i64()
        .filter(|_| admission["scope"] == scope)
    {
        Some(deadline) => deadline,
        None => {
            let deadline = at + MEASUREMENT_WAIT_MS;
            db.update_run_boundary(
                run_id,
                &json!({ (MEASUREMENT_ADMISSION): {
                    "generation": admission["generation"],
                    "scope": scope,
                    "waitUntil": deadline,
                } }),
            )?;
            deadline
        }
    };
    let key = measurement_key(node);
    let mut requests = db
        .get(PRESSURE_MEASUREMENTS, &key)?
        .as_ref()
        .map_or_else(HashMap::new, measurement_requests);
    let requester = if resume {
        format!("resume:{run_id}")
    } else {
        run_id.to_owned()
    };
    if requests
        .get(&requester)
        .is_none_or(|request| !request.matches(&scope, &target_node))
    {
        let all_requests = std::mem::take(&mut requests);
        for (requester, request) in all_requests {
            if request.still_waiting(db)? {
                requests.insert(requester, request);
            }
        }
    }
    let previous = requests
        .get(&requester)
        .filter(|request| request.matches(&scope, &target_node));
    // Keep an expanded prefix when an older proof ages out. Only current
    // candidates may carry that progress into the next request.
    let old_prefix = previous.map(|previous| {
        previous
            .runs
            .iter()
            .map(String::as_str)
            .collect::<HashSet<_>>()
    });
    let retained = old_prefix
        .as_ref()
        .and_then(|runs| candidates.iter().rposition(|target| runs.contains(target)))
        .map_or(0, |index| index + 1);
    let runs = &candidates[..needed.max(retained)];
    if previous.is_none_or(|previous| {
        previous
            .runs
            .iter()
            .map(String::as_str)
            .ne(runs.iter().copied())
            || previous.paused_for_account
            || at.saturating_sub(previous.refreshed_at) >= MEASUREMENT_WAIT_MS / 2
    }) {
        let started_at = previous.map_or(at, |previous| previous.started_at);
        requests.insert(
            requester,
            MeasurementRequest {
                run_id: run_id.to_owned(),
                scope,
                target_node,
                paused_for_account: false,
                started_at,
                refreshed_at: at,
                runs: runs.iter().map(|run| (*run).to_owned()).collect(),
            },
        );
        db.put(
            PRESSURE_MEASUREMENTS,
            &json!({ "id": key, "requests": requests }),
        )?;
    }
    Ok(wait_until > at)
}

/// A controller advertising the extended report still needs its first
/// protocol-1 reply to activate the newer accounting mode.
pub(super) fn observe_initial_report_support(
    db: &Db<'_>,
    node: &str,
    supported: bool,
) -> Result<()> {
    let id = format!("{INITIAL_CAPACITY_REPORTS}:{node}");
    if !supported {
        return db.remove(INITIAL_CAPACITY_REPORTS, &id);
    }
    if db
        .get(PRESSURE_SAMPLES, &format!("{PRESSURE_SAMPLES}:{node}"))?
        .is_none()
        && db.get(INITIAL_CAPACITY_REPORTS, &id)?.is_none()
    {
        db.put(INITIAL_CAPACITY_REPORTS, &json!({ "id": id }))?;
    }
    Ok(())
}

/// An extension-capable node can briefly omit the extended report.
pub(super) fn wait_for_fresh_report(db: &Db<'_>, node: &str) -> Result<bool> {
    let saved = db.get(PRESSURE_SAMPLES, &format!("{PRESSURE_SAMPLES}:{node}"))?;
    let (kind, mut last_sample) = if let Some(saved) = saved {
        (PRESSURE_SAMPLES, saved)
    } else if let Some(negotiation) = db.get(
        INITIAL_CAPACITY_REPORTS,
        &format!("{INITIAL_CAPACITY_REPORTS}:{node}"),
    )? {
        (INITIAL_CAPACITY_REPORTS, negotiation)
    } else {
        return Ok(false);
    };
    let at = now();
    if let Some(until) = last_sample["waitForReportUntil"].as_i64() {
        return Ok(until > at);
    }
    last_sample["waitForReportUntil"] = (at + 2 * super::HEARTBEAT_INTERVAL_MS).into();
    db.put(kind, &last_sample)?;
    Ok(true)
}

fn allowance_release_key(node: &str) -> String {
    format!("{ALLOWANCE_RELEASES}:{node}")
}

pub(super) fn allowance_release_epoch(db: &Db<'_>, node: &str) -> Result<Option<String>> {
    Ok(db
        .get(ALLOWANCE_RELEASES, &allowance_release_key(node))?
        .and_then(|record| record["epoch"].as_str().map(str::to_owned)))
}

/// A report can be in flight before the first extended heartbeat arrives.
/// Preserve allowance releases independently of any cached sample.
pub(super) fn note_reservation_release(db: &Db<'_>, node: &str) -> Result<()> {
    if !db
        .node_boundary(node)?
        .as_ref()
        .is_some_and(crate::native::policy::node_native)
    {
        return Ok(());
    }
    db.put(
        ALLOWANCE_RELEASES,
        &json!({
            "id": allowance_release_key(node), "epoch": crate::config::id(),
        }),
    )?;
    Ok(())
}

pub(super) fn pressure_sample(
    db: &Db<'_>,
    node: &Value,
    observation: &Observation,
) -> Result<Option<PressureSample>> {
    let key = format!("{PRESSURE_SAMPLES}:{}", text(node, "id"));
    let Some(value) = db.get(PRESSURE_SAMPLES, &key)? else {
        return Ok(None);
    };
    load_pressure_sample(db, text(node, "id"), observation, value)
}

fn load_pressure_sample(
    db: &Db<'_>,
    node: &str,
    observation: &Observation,
    value: Value,
) -> Result<Option<PressureSample>> {
    if value["capturedAt"] != observation.captured_at {
        return Ok(None);
    }
    let Ok(mut pressure) = serde_json::from_value::<PressureSample>(value) else {
        return Ok(None);
    };
    if now().saturating_sub(observation.captured_at) >= i64::from(RECLAIMABLE_FRESH_MS) {
        pressure
            .measurement_estimates
            .extend(std::mem::take(&mut pressure.reclaimable));
    }
    pressure.current_allowance_release = allowance_release_epoch(db, node)?;
    pressure.reconcile_pending_staging(db, node)?;
    Ok(Some(pressure))
}

pub(super) fn save_observation(
    db: &Db<'_>,
    node: &mut Value,
    sample: &mut Observation,
) -> Result<()> {
    let node_id = text(node, "id");
    let id = format!("{PRESSURE_SAMPLES}:{node_id}");
    if let Some(stamp) = sample.stamp.take() {
        let previous = db.get(PRESSURE_SAMPLES, &id)?.unwrap_or_default();
        // Old measurements can scope the next scan but cannot justify expiry.
        // Keep only estimates absent from the current set of fresh proofs.
        let mut measurement_estimates = previous["measurementEstimates"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        if let Some(previous_proofs) = previous["reclaimable"].as_object() {
            measurement_estimates.extend(previous_proofs.clone());
        }
        if !sample.retained_inventory_busy {
            measurement_estimates.retain(|run, _| {
                sample.retained_bytes.contains_key(run) && !sample.reclaimable.contains_key(run)
            });
        }
        let observed_allowance_release = sample
            .allowance_release_ack
            .take()
            .and_then(|ack| (stamp.after(&ack.seen_at) == Some(true)).then_some(ack.epoch));
        let current_allowance_release = allowance_release_epoch(db, node_id)?;
        let staging_policy_is_current = sample
            .staging
            .map_or(Ok(true), |staging| staging.uses_current_policy(db, node_id))?;
        if staging_policy_is_current
            && sample.independent_storage_generation.is_some()
            && observed_allowance_release == current_allowance_release
        {
            crate::environment_expiration::observe_pressure_release(
                db,
                node_id,
                Some(&stamp),
                sample.captured_at,
            )?;
        }
        let retained_busy_since = sample
            .retained_inventory_busy
            .then(|| previous["retainedBusySince"].as_i64().unwrap_or_else(now));
        let negotiation_key = format!("{INITIAL_CAPACITY_REPORTS}:{node_id}");
        let initial = db
            .get(INITIAL_CAPACITY_REPORTS, &negotiation_key)?
            .unwrap_or_default();
        db.remove(INITIAL_CAPACITY_REPORTS, &negotiation_key)?;
        let deadline = previous["waitForReportUntil"]
            .as_i64()
            .or_else(|| initial["waitForReportUntil"].as_i64());
        let wait_for_report_until = deadline.filter(|_| !staging_policy_is_current);
        db.put(
            PRESSURE_SAMPLES,
            &json!({
                "id": id,
                "capturedAt": sample.captured_at,
                "stamp": stamp,
                "independentStorageGeneration": sample.independent_storage_generation.take(),
                "observedFreeBytes": sample.observed_free_bytes.take(),
                "retainedQuota": std::mem::take(&mut sample.retained_quota),
                "retainedWorkspaceAttempts": sample.retained_workspace_attempts.take(),
                "unverifiedRetainedWorkspaces": std::mem::take(&mut sample.unverified_retained_workspaces),
                "retainedWorkspaceInventoryTruncated": std::mem::take(&mut sample.retained_workspace_inventory_truncated),
                "reclaimable": std::mem::take(&mut sample.reclaimable),
                "measurementEstimates": measurement_estimates,
                "measuringReclaimable": std::mem::take(&mut sample.measuring_reclaimable),
                "canMeasureReclaimable": std::mem::take(&mut sample.can_measure_reclaimable),
                "reflinkPool": std::mem::take(&mut sample.reflink_pool),
                "reflinkPoolVerified": std::mem::take(&mut sample.reflink_pool_verified),
                "exclusivePoolUsage": sample.exclusive_pool_usage.take(),
                "retainedBusySince": retained_busy_since,
                "waitForReportUntil": wait_for_report_until,
                "observedAllowanceRelease": observed_allowance_release,
                "preparationBytes": std::mem::take(&mut sample.preparation_bytes),
                "stagingAttempts": std::mem::take(&mut sample.staging_attempts),
                "controlStagingAttempts": std::mem::take(&mut sample.control_staging_attempts),
                "poolStagingBytes": std::mem::take(&mut sample.pool_staging_bytes),
                "otherPreparationBytes": std::mem::take(&mut sample.other_preparation_bytes),
                "preparedWorkAttempts": std::mem::take(&mut sample.prepared_work_attempts),
                "staging": sample.staging.take(),
            }),
        )?;
    } else {
        crate::environment_expiration::observe_pressure_release(
            db,
            node_id,
            None,
            sample.captured_at,
        )?;
        db.remove(PRESSURE_SAMPLES, &id)?;
    }
    sample.reclaimable.clear();
    sample.observed_free_bytes = None;
    sample.retained_quota.clear();
    sample.retained_workspace_attempts = None;
    sample.unverified_retained_workspaces.clear();
    sample.retained_workspace_inventory_truncated = false;
    sample.measuring_reclaimable = false;
    sample.can_measure_reclaimable = false;
    sample.reflink_pool = false;
    sample.reflink_pool_verified = false;
    sample.exclusive_pool_usage = None;
    sample.retained_inventory_busy = false;
    sample.preparation_bytes.clear();
    sample.staging_attempts.clear();
    sample.control_staging_attempts.clear();
    sample.pool_staging_bytes = 0;
    sample.other_preparation_bytes = 0;
    sample.prepared_work_attempts.clear();
    sample.staging = None;
    sample.independent_storage_generation = None;
    sample.allowance_release_ack = None;
    node["diskCapacity"] = serde_json::to_value(sample)?;
    Ok(())
}

pub(super) fn observation(node: &Value) -> Option<Observation> {
    let value: Observation = serde_json::from_value(node["diskCapacity"].clone()).ok()?;
    value.is_current().then_some(value)
}

/// A recent failure can precede its final capacity observation. An older
/// failure can also outlive a controller version or the first reconnect
/// heartbeat, which does not include stamped inventory.
pub(crate) fn retained_inventory_resolution(
    db: &Db<'_>,
    node: &Value,
    run: &Value,
) -> Result<Option<(i64, PoolStamp)>> {
    let finished_at = run["finishedAt"].as_i64();
    if node["revoked"] == true
        || finished_at.is_some_and(|at| now().saturating_sub(at) < 2 * super::HEARTBEAT_INTERVAL_MS)
        || node["runtimeId"] != super::component_runtime()
    {
        return Ok(None);
    }
    let Some(sample) = observation(node) else {
        return Ok(None);
    };
    if finished_at.is_some_and(|at| sample.captured_at < at) {
        return Ok(None);
    }
    let Some(pressure) = pressure_sample(db, node, &sample)? else {
        return Ok(None);
    };
    let id = text(run, "id");
    // A positive owner report needs separate corroboration. A conflicting
    // generation cannot establish that this run's workspace is absent.
    if pressure
        .retained_workspace_attempts
        .as_ref()
        .is_none_or(|inventory| inventory.contains_key(id))
        || pressure.retained_busy_since.is_some()
        || pressure.retained_workspace_inventory_truncated
        || pressure.unverified_retained_workspaces.contains(id)
        // A node's wall clock can put an older scan after the manager's
        // finish time. Require the scan to follow the node's release ack.
        || !pressure.allowance_release_is_current()
        || db.run_attempts(id)?.iter().any(super::is_active_attempt)
        || !super::storage::inventory_follows_storage_probe(db, run, Some(&pressure.stamp))?
    {
        return Ok(None);
    }
    Ok(Some((sample.captured_at, pressure.stamp)))
}

/// Match a retained workspace observation to the released execution that owns it.
pub(crate) fn retained_workspace_attempt(
    db: &Db<'_>,
    node: &Value,
    run: &Value,
) -> Result<Option<String>> {
    if node["revoked"] == true || node["runtimeId"] != super::component_runtime() {
        return Ok(None);
    }
    let environment_since = run["environmentExpiredAt"].as_i64().unwrap_or(0);
    let Some(sample) = observation(node).filter(|sample| sample.captured_at >= environment_since)
    else {
        return Ok(None);
    };
    let Some(pressure) = pressure_sample(db, node, &sample)? else {
        return Ok(None);
    };
    if !super::storage::inventory_follows_storage_probe(db, run, Some(&pressure.stamp))? {
        return Ok(None);
    }
    let run = text(run, "id");
    let Some(attempt) = pressure
        .retained_workspace_attempts
        .as_ref()
        .and_then(|inventory| inventory.get(run))
    else {
        return Ok(None);
    };
    let attempts = db.run_attempts(run)?;
    let current_attempts = attempts
        .iter()
        .filter(|attempt| attempt.created_at >= environment_since);
    let matches = !attempts.iter().any(super::is_active_attempt)
        && matches_retained_generation(current_attempts, text(node, "id"), attempt);
    Ok(matches.then(|| attempt.clone()))
}

fn retirement_baseline_key(node: &str) -> String {
    format!("{RETIREMENT_BASELINES}:{node}")
}

pub(crate) fn invalidate_retirement_baseline(db: &Db<'_>, node: &str) -> Result<()> {
    db.remove(RETIREMENT_BASELINES, &retirement_baseline_key(node))
}

pub(crate) fn forget_retirement_baseline(db: &Db<'_>, node: &str) -> Result<()> {
    invalidate_retirement_baseline(db, node)?;
    db.remove(ALLOWANCE_RELEASES, &allowance_release_key(node))?;
    db.remove(
        INITIAL_CAPACITY_REPORTS,
        &format!("{INITIAL_CAPACITY_REPORTS}:{node}"),
    )
}

fn usable_for_admission(
    db: &Db<'_>,
    node: &str,
    sample: Option<&Observation>,
    pressure: Option<&PressureSample>,
) -> Result<bool> {
    use crate::environment_expiration::{
        ReclaimState, pressure_reclaim_state, usable_capacity_sample,
    };

    let stamp = pressure.map(|pressure| &pressure.stamp);
    let captured_at = sample.map_or(0, |sample| sample.captured_at);
    Ok(usable_capacity_sample(db, node, stamp, captured_at)?
        && match pressure_reclaim_state(db, node, stamp, captured_at)? {
            ReclaimState::Available => true,
            ReclaimState::Waiting(before) | ReclaimState::Failed(before) => before.same_observation,
        })
}

/// Remember the exact pre-delete observation so it can still admit independent
/// work while it is current and before a partial unlink enters telemetry.
pub(crate) fn retirement_baseline(db: &Db<'_>, id: &str) -> Result<Option<Value>> {
    let Some(node) = db.node_boundary(id)? else {
        return Ok(None);
    };
    let Some(sample) = observation(&node) else {
        return Ok(None);
    };
    let Some(pressure) = pressure_sample(db, &node, &sample)? else {
        return Ok(None);
    };
    if !pressure.supports_retirement() || !pressure.staging_policy_is_current(db, id)? {
        return Ok(None);
    }
    let key = retirement_baseline_key(id);
    if !usable_for_admission(db, id, Some(&sample), Some(&pressure))? {
        // An overlapping delete inherits the observation that preceded both
        // operations. A report taken during the first delete is ineligible.
        return Ok(db.get(RETIREMENT_BASELINES, &key)?.and_then(|baseline| {
            observation(&baseline)?;
            let old =
                serde_json::from_value::<PoolStamp>(baseline["before"]["stamp"].clone()).ok()?;
            (pressure.stamp.boot_id == old.boot_id).then(|| baseline["before"].clone())
        }));
    }
    let before = json!({ "capturedAt": sample.captured_at, "stamp": pressure.stamp });
    let details = db.get(PRESSURE_SAMPLES, &format!("{PRESSURE_SAMPLES}:{id}"))?;
    db.put(
        RETIREMENT_BASELINES,
        &json!({
            "id": key, "before": before, "diskCapacity": node["diskCapacity"], "details": details,
        }),
    )?;
    Ok(Some(before))
}

/// Ordinary grants may use fresh capacity from before an in-flight deletion.
/// Keep the latest report for diagnostics and receipts. It can tighten this
/// budget, but an unacknowledged unlink can never enlarge it.
pub(super) struct AdmissionCapacity<'a> {
    pub node: std::borrow::Cow<'a, Value>,
    pub pressure: Option<PressureSample>,
}

pub(super) fn admission_capacity<'a>(
    db: &Db<'_>,
    node: &'a Value,
) -> Result<Option<AdmissionCapacity<'a>>> {
    use std::borrow::Cow;

    let id = text(node, "id");
    let current = observation(node);
    let details = current
        .as_ref()
        .map(|sample| pressure_sample(db, node, sample))
        .transpose()?
        .flatten();
    if let Some(details) = &details
        && !details.staging_policy_is_current(db, id)?
    {
        return Ok(None);
    }
    let native = crate::native::policy::node_native(node);
    let saved = if native {
        db.get(RETIREMENT_BASELINES, &retirement_baseline_key(id))?
    } else {
        None
    };
    if !native || usable_for_admission(db, id, current.as_ref(), details.as_ref())? {
        if let (Some(saved), Some(sample), Some(pressure)) = (&saved, &current, &details)
            && saved["before"]["capturedAt"] == sample.captured_at
            && serde_json::from_value::<PoolStamp>(saved["before"]["stamp"].clone())
                .is_ok_and(|stamp| stamp == pressure.stamp)
            && !pressure.allowance_release_is_current()
        {
            return Ok(None);
        }
        return Ok(Some(AdmissionCapacity {
            node: Cow::Borrowed(node),
            pressure: details,
        }));
    }
    let Some((current, details)) = current.zip(details) else {
        return Ok(None);
    };
    let Some(mut saved) = saved else {
        return Ok(None);
    };
    let old_details = saved["details"].take();
    let Some(mut baseline) = observation(&saved) else {
        return Ok(None);
    };
    let Some(mut old) = load_pressure_sample(db, id, &baseline, old_details)? else {
        return Ok(None);
    };
    if details.stamp.after(&old.stamp).is_none()
        || current.captured_at < baseline.captured_at
        || !details.allowance_release_is_current()
        || !old.allowance_release_is_current()
        || details.independent_storage_generation.is_none()
        || details.independent_storage_generation != old.independent_storage_generation
        || old.reflink_pool != details.reflink_pool
        || !old.limit_staging(&details)
    {
        return Ok(None);
    }

    baseline.free_bytes = baseline.free_bytes.min(current.free_bytes);
    baseline.used_bytes = baseline.used_bytes.max(current.used_bytes);
    baseline.owned_bytes.retain(|attempt, owned| {
        current.owned_bytes.get(attempt).is_some_and(|current| {
            *owned = (*owned).min(*current);
            true
        })
    });
    baseline.retained_bytes.retain(|run, retained| {
        current.retained_bytes.get(run).is_some_and(|current| {
            *retained = (*retained).min(*current);
            true
        })
    });
    old.retain_larger_staging_commitments(&details);
    old.control_staging_attempts.retain(|attempt, bytes| {
        details
            .control_staging_attempts
            .get(attempt)
            .is_some_and(|current| {
                *bytes = (*bytes).min(*current);
                true
            })
    });
    old.reconcile_pending_staging(db, id)?;
    for (attempt, committed) in details.preparation_bytes {
        let previous = old.preparation_bytes.entry(attempt).or_default();
        *previous = (*previous).max(committed);
    }
    old.exclusive_pool_usage = old
        .exclusive_pool_usage
        .zip(details.exclusive_pool_usage)
        .and_then(|(mut baseline, current)| {
            if baseline.matched_attempts != current.matched_attempts {
                return None;
            }
            baseline.unowned_pool_bytes =
                baseline.unowned_pool_bytes.max(current.unowned_pool_bytes);
            baseline.outside_pool_bytes =
                baseline.outside_pool_bytes.max(current.outside_pool_bytes);
            baseline.usable_pool_bytes = baseline.usable_pool_bytes.min(current.usable_pool_bytes);
            Some(baseline)
        });
    let mut node = node.clone();
    node["diskCapacity"] = serde_json::to_value(baseline)?;
    Ok(Some(AdmissionCapacity {
        node: Cow::Owned(node),
        pressure: Some(old),
    }))
}

impl Observation {
    pub(super) fn is_current(&self) -> bool {
        self.protocol == 1
            && now()
                .checked_sub(self.captured_at)
                .is_some_and(|age| (0..=30_000).contains(&age))
    }
}

pub(super) fn legacy_pool_reserve(limit: u64) -> u64 {
    (limit / 20).clamp(MIB, 10 * 1024 * MIB)
}

fn reserves(node: &Value, limit: u64, active_only: bool) -> (u64, u64) {
    if active_only {
        return (0, 0);
    }
    let host = crate::storage::policy::for_node(&node["storage"])
        .unwrap_or_default()
        .reserve(
            node["capabilities"]["diskTotalMiB"]
                .as_u64()
                .unwrap_or(0)
                .saturating_mul(MIB),
        );
    (legacy_pool_reserve(limit), host)
}

/// Current physical capacity and separately reported unconsolidated append history.
/// These are overlapping measurements, not pieces of an additive pie chart.
pub(super) fn accounting(
    db: &Db<'_>,
    node: &Value,
    attempts: &[super::attempts::Attempt],
) -> Result<Value> {
    let Some(sample) = observation(node) else {
        return Ok(Value::Null);
    };
    // Do not reconstruct the full run document (including its frozen snapshot)
    // to sum one storage field. Keep JSON text so u64 values retain their precision.
    let dirty_bytes = db.json_rows(
        "SELECT coalesce(boundary -> '$.storage.dirtyBytes','null') FROM runs
         WHERE placement_node_id=?
         AND json_extract(boundary,'$.storage.mode') IN ('on-demand','native')",
        [text(node, "id")],
    )?;
    let unconsolidated = dirty_bytes.iter().fold(0u64, |total, bytes| {
        total.saturating_add(bytes.as_u64().unwrap_or(0))
    });
    let model = pressure_sample(db, node, &sample)?
        .as_ref()
        .map_or(Model::Legacy, |pressure| pressure.model(node, attempts));
    let (pool_reserve, host_reserve) = reserves(node, limit_bytes(node), model.negotiated());
    Ok(json!({
        "capturedAt": sample.captured_at,
        "localBytes": sample.used_bytes,
        "unusedGrantedBytes": unused(attempts, node, &sample).0,
        "hostFreeBytes": sample.free_bytes.saturating_sub(model.preparations().pool.saturating_add(model.preparations().pending_pool)),
        "hostReserveBytes": host_reserve,
        "poolReserveBytes": pool_reserve,
        "unconsolidatedBytes": unconsolidated
    }))
}

/// Attribution includes only exclusively owned payloads, on the same accounting
/// basis as total usage, capped by live consumption and allocated backing.
/// Shared prepared-base inodes receive no double credit.
fn unused(attempts: &[super::attempts::Attempt], node: &Value, sample: &Observation) -> (u64, u64) {
    let mut credit_left = sample.used_bytes;
    let mut promised = 0u64;
    for attempt in attempts
        .iter()
        .filter(|a| a.node_id == node["id"] && super::is_active_attempt(a))
    {
        let allowance = attempt.resources.disk_mi_b.saturating_mul(MIB);
        let credit = sample
            .owned_bytes
            .get(&attempt.id)
            .copied()
            .unwrap_or(0)
            .min(allowance)
            .min(credit_left);
        credit_left -= credit;
        promised = promised.saturating_add(allowance - credit);
    }
    (promised, credit_left)
}

fn fits(
    node: &Value,
    attempts: &[super::attempts::Attempt],
    additional: u64,
    model: Model,
) -> bool {
    observation(node).is_some_and(|sample| {
        shortfall(node, attempts, &sample, additional, additional, model) == 0
    })
}

fn limit_bytes(node: &Value) -> u64 {
    node["limits"]["diskMiB"]
        .as_u64()
        .unwrap_or(0)
        .saturating_mul(MIB)
}

fn shortfall(
    node: &Value,
    attempts: &[super::attempts::Attempt],
    sample: &Observation,
    additional: u64,
    allowance: u64,
    model: Model,
) -> u64 {
    let limit = limit_bytes(node);
    let (pool_reserve, host_reserve) = reserves(node, limit, model.negotiated());
    let active = || {
        attempts
            .iter()
            .filter(|attempt| attempt.node_id == node["id"] && super::is_active_attempt(attempt))
            .map(|attempt| attempt.resources.disk_mi_b.saturating_mul(MIB))
            .fold(0, u64::saturating_add)
    };
    if let Model::Partitioned {
        preparations,
        unowned,
        outside,
        usable,
    } = model
    {
        let staging = preparations.pool.saturating_add(preparations.pending_pool);
        let incoming = additional.saturating_add(staging);
        let work = unowned.saturating_add(active()).saturating_add(incoming);
        return work
            .saturating_add(outside)
            .saturating_add(preparations.other)
            .saturating_add(preparations.pending_other)
            .saturating_sub(limit)
            .max(work.saturating_sub(usable))
            .max(incoming.saturating_sub(sample.free_bytes));
    }
    let (used, physical) = match model {
        Model::Legacy => (
            sample.used_bytes,
            unused(attempts, node, sample).0.saturating_add(additional),
        ),
        // A quota counter and the aggregate pool usage are independent reads.
        // If a workload frees and reallocates between reads, subtracting its
        // sampled ownership can also subtract unrelated retained data.
        Model::Exclusive(_) => (sample.used_bytes, active().saturating_add(additional)),
        Model::Reflink { .. } => (sample.used_bytes, active().saturating_add(allowance)),
        Model::VerifiedPressure { .. } => (sample.used_bytes.max(active()), additional),
        Model::Partitioned { .. } => unreachable!(),
    };
    let free_bytes = match model {
        Model::VerifiedPressure { free_bytes, .. }
        | Model::Reflink {
            observed_free_bytes: Some(free_bytes),
            ..
        } => free_bytes,
        _ => sample.free_bytes,
    };
    let preparations = model.preparations();
    let physical = physical
        .saturating_add(preparations.pool)
        .saturating_add(preparations.pending_pool);
    used.saturating_add(physical)
        .saturating_add(preparations.other)
        .saturating_add(preparations.pending_other)
        .saturating_add(pool_reserve)
        .saturating_sub(limit)
        .max(
            physical
                .saturating_add(host_reserve)
                .saturating_sub(free_bytes),
        )
}

/// A stopped conversation can reuse its exclusively owned, currently measured
/// backing. Credit shares the same total-usage cap as active promises.
pub(super) fn admission_fits(
    node: &Value,
    attempts: &[super::attempts::Attempt],
    run: &str,
    allowance: u64,
    reuse: bool,
    model: Model,
) -> bool {
    observation(node).is_some_and(|sample| {
        admission_shortfall(node, attempts, &sample, run, allowance, reuse, model) == 0
    })
}

pub(super) fn admission_shortfall(
    node: &Value,
    attempts: &[super::attempts::Attempt],
    sample: &Observation,
    run: &str,
    allowance: u64,
    reuse: bool,
    model: Model,
) -> u64 {
    let additional = admission_bytes(node, attempts, sample, run, allowance, reuse);
    let physical = match model {
        Model::Reflink { reusable_bytes, .. } if reuse => allowance.saturating_sub(reusable_bytes),
        _ => allowance,
    };
    shortfall(node, attempts, sample, additional, physical, model)
}

pub(super) fn admission_bytes(
    node: &Value,
    attempts: &[super::attempts::Attempt],
    sample: &Observation,
    run: &str,
    allowance: u64,
    reuse: bool,
) -> u64 {
    let credit = if reuse {
        sample
            .retained_bytes
            .get(run)
            .copied()
            .unwrap_or(0)
            .min(unused(attempts, node, sample).1)
            .min(allowance)
    } else {
        0
    };
    allowance.saturating_sub(credit)
}

/// Called only inside the authenticated heartbeat transaction. A durable grant
/// survives a lost reply and is released through the ordinary fenced attempt.
pub(crate) fn report(db: &Db<'_>, node: &mut Value, body: &Value) -> Result<Value> {
    let Ok(mut sample) = serde_json::from_value::<Observation>(body.clone()) else {
        // Negotiation is sticky: an incomplete heartbeat must never downgrade
        // durable reservations to the conservative physical-only admission policy.
        node["diskCapacity"] = Value::Null;
        return Ok(Value::Null);
    };
    let age = now().saturating_sub(sample.captured_at);
    let staging = sample.staging_attempts.values().fold(
        StagingCommitment::default(),
        |mut total, commitment| {
            total.add(true, commitment.pool_bytes);
            total.add(false, commitment.other_bytes);
            total
        },
    );
    if sample.protocol != 1
        || !(0..=30_000).contains(&age)
        || sample
            .observed_free_bytes
            .is_some_and(|bytes| bytes < sample.free_bytes)
        || sample.owned_bytes.len() > 4096
        || sample.prepared_work_attempts.len() > 4096
        || sample
            .allowance_release_ack
            .as_ref()
            .is_some_and(|ack| crate::validation::uuid(&ack.epoch).is_err())
        || sample
            .independent_storage_generation
            .as_ref()
            .is_some_and(|value| {
                let (disk, log) = value.split_once('/').unwrap_or((value, ""));
                [disk, log].iter().any(|generation| {
                    !generation.is_empty() && crate::validation::uuid(generation).is_err()
                })
            })
        || sample
            .exclusive_pool_usage
            .as_ref()
            .is_some_and(|basis| basis.matched_attempts.len() > 4096)
        || sample.retained_bytes.len() > 4096
        || sample.retained_quota.len() > 4096
        || sample
            .retained_workspace_attempts
            .as_ref()
            .is_some_and(|inventory| inventory.len() > 4096)
        || sample.unverified_retained_workspaces.len() > 4096
        || sample.reclaimable.len() > 4096
        || sample.preparation_bytes.len() > 4096
        || sample.staging_attempts.len() > 4096
        || sample.control_staging_attempts.len() > 4096
        || sample
            .control_staging_attempts
            .values()
            .copied()
            .fold(0, u64::saturating_add)
            > (1 << 60)
        || staging.pool_bytes > (1 << 60)
        || staging.other_bytes > (1 << 60)
        || sample.pool_staging_bytes > (1 << 60)
        || sample.other_preparation_bytes > (1 << 60)
        || sample
            .preparation_bytes
            .values()
            .copied()
            .fold(0, u64::saturating_add)
            > (1 << 60)
        || sample.requests.len() > 4096
        || sample.used_bytes > (1 << 60)
        || sample.free_bytes > (1 << 60)
        || !crate::native::policy::node_native(node)
    {
        return Ok(Value::Null);
    }
    // Serial heartbeat requests from a node cannot replace a newer observation.
    if node["diskCapacity"]["capturedAt"]
        .as_i64()
        .is_some_and(|at| at > sample.captured_at)
    {
        return Ok(Value::Null);
    }
    let requests = std::mem::take(&mut sample.requests);
    let measurement = measurement_key(text(node, "id"));
    if sample.stamp.is_none()
        || !(sample.measuring_reclaimable
            || sample.can_measure_reclaimable
            || sample.retained_inventory_busy)
            && !has_live_measurement_waiter(db, &measurement)?
    {
        db.remove(PRESSURE_MEASUREMENTS, &measurement)?;
    }
    let mut attempts = db.attempts()?;
    let task_limit_mib = crate::task_storage::limit_mib(db)?;
    node["diskGrowthProtocol"] = 1.into();
    save_observation(db, node, &mut sample)?;
    let admission = if requests.is_empty() {
        None
    } else {
        admission_capacity(db, node)?
    };
    let model = admission
        .as_ref()
        .and_then(|capacity| capacity.pressure.as_ref())
        .map_or(Model::Legacy, |pressure| pressure.model(node, &attempts));
    let waiting = if admission.is_some() && !model.negotiated() {
        super::placement::waiting_disk_bytes(db, node, &attempts)?
    } else {
        0
    };
    let mut grants = Vec::new();
    for request in requests {
        let Some(index) = attempts.iter().position(|a| a.id == request.attempt_id) else {
            continue;
        };
        let attempt = &attempts[index];
        let run_id = &attempt.run_id;
        let Some(run) = db.run(run_id)? else { continue };
        let checkpoint = super::db_checkpoint(db, run_id)?;
        let agent = db
            .agent_snapshot(super::run_agent(&run))?
            .unwrap_or_default();
        if attempt.node_id != node["id"]
            || !super::is_active_attempt(attempt)
            || attempt.lease_expires_at.is_none_or(|until| until <= now())
            || checkpoint["runnerId"] != attempt.id
            || checkpoint["nodeId"] != node["id"]
            || node["executionReady"] != true
            || run["status"] != "running"
            || !run["cancelRequestedAt"].is_null()
            || !super::agent_allows(&agent, text(node, "id"))
            || !crate::native::policy::allows(db, &run, node)?
        {
            continue;
        }
        let current = attempt.resources.disk_mi_b;
        let next = (current < task_limit_mib)
            .then(|| current.saturating_add(STEP_MIB).min(task_limit_mib));
        let increment_mib = next.map_or(0, |next| next - current);
        let allowance = if request.current_mi_b < current {
            current
        } else if request.current_mi_b == current
            && next.is_some()
            && admission.as_ref().is_some_and(|capacity| {
                fits(
                    &capacity.node,
                    &attempts,
                    (increment_mib * MIB).saturating_add(waiting),
                    model,
                )
            })
        {
            let next = next.unwrap();
            persist_grant(db, &mut attempts[index], next)?;
            next
        } else {
            current
        };
        grants.push(json!({
            "attemptId": request.attempt_id, "allowanceMiB": allowance,
            // This authenticated pre-request value lets a controller reconcile
            // an already committed grant even if the policy was since lowered.
            "previousAllowanceMiB": current,
            "reason": if allowance > request.current_mi_b {
                "granted"
            } else if current >= task_limit_mib {
                "task-limit"
            } else if waiting > 0 {
                "waiting-conversation"
            } else {
                "shared-capacity"
            },
        }));
    }
    disk_growth_reply(db, &measurement, task_limit_mib, &grants)
}

fn disk_growth_reply(
    db: &Db<'_>,
    measurement: &str,
    task_limit_mib: u64,
    grants: &[Value],
) -> Result<Value> {
    let requested = db.get(PRESSURE_MEASUREMENTS, measurement)?;
    let legacy_scan = requested
        .as_ref()
        .is_some_and(|record| !record["requests"].is_object());
    let at = now();
    let mut requests = Vec::new();
    if let Some(record) = requested.as_ref() {
        for (requester, request) in measurement_requests(record) {
            if !request.paused_for_account
                && at.saturating_sub(request.refreshed_at) < MEASUREMENT_WAIT_MS
                && request.still_waiting(db)?
            {
                requests.push((requester, request));
            }
        }
    }
    requests.sort_unstable_by(|a, b| {
        a.1.started_at
            .cmp(&b.1.started_at)
            .then_with(|| a.0.cmp(&b.0))
    });
    let mut seen = HashSet::new();
    let runs: Vec<_> = requests
        .iter()
        .flat_map(|(_, request)| request.runs.iter().map(String::as_str))
        .filter(|run| seen.insert(*run))
        .take(4096)
        .collect();
    Ok(json!({
        "protocol": 1,
        "nativePoolActiveAllowancesOnly": true,
        "measureReclaimable": legacy_scan || !runs.is_empty(),
        "reclaimableMeasurementRuns": runs,
        "maxTaskDiskMiB": task_limit_mib,
        "grants": grants,
    }))
}

fn persist_grant(
    db: &Db<'_>,
    attempt: &mut super::attempts::Attempt,
    allowance: u64,
) -> Result<()> {
    attempt.resources.disk_mi_b = allowance;
    db.save_attempt(attempt)?;
    let run_id = &attempt.run_id;
    db.update_run_placement(
        run_id,
        crate::nodes::run_placement::PlacementChanges {
            resources: Some(Some(attempt.resources.clone())),
            ..Default::default()
        },
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::common::run_fixture::DbRunFixture;

    #[tokio::test]
    async fn measurement_deadlines_follow_admissions_and_hints_follow_nodes() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store
            .transaction(|db| {
                use crate::{run_status::RunStatus, runs::RunChanges};
                let node = "node";
                let key = measurement_key(node);
                let fixture =
                    |id| json!({"id": id, "taskId": crate::config::id(), "status": "queued"});
                for run in ["first", "second", "later", "same", "upgrade"] {
                    db.add_run_fixture(&fixture(run), None)?;
                }
                let expire_deadline = |run: &str| -> Result<()> {
                    let mut admission = db.run(run)?.unwrap()[MEASUREMENT_ADMISSION].clone();
                    admission["waitUntil"] = 0.into();
                    db.update_run_boundary(run, &json!({ (MEASUREMENT_ADMISSION): admission }))
                };
                assert!(wait_for_measurement(
                    db,
                    node,
                    "first",
                    false,
                    &["oldest", "shared"],
                    2
                )?);
                let mut record = db.get(PRESSURE_MEASUREMENTS, &key)?.unwrap();
                expire_deadline("first")?;
                record["requests"]["first"]["refreshedAt"] = (now() - MEASUREMENT_WAIT_MS).into();
                db.put(PRESSURE_MEASUREMENTS, &record)?;
                assert_eq!(
                    request_extended_report(db, node)?["measureReclaimable"],
                    false
                );
                let mut controller = json!({"id": node, "capabilities": {"backend": "native"}});
                let mut sample = json!({
                    "protocol": 1, "capturedAt": now(), "usedBytes": 64, "freeBytes": 16,
                    "ownedBytes": {}, "requests": [], "stamp": {"bootId": "fixture", "bootMs": 1},
                    "retainedBytes": {"oldest": 32, "shared": 32},
                    "reclaimable": {
                        "oldest": {"bytes": 16, "attemptId": "old"},
                        "shared": {"bytes": 16, "attemptId": "new"}
                    }
                });
                report(db, &mut controller, &sample)?;
                sample["stamp"]["bootMs"] = 2.into();
                sample["reclaimable"] = json!({});
                sample["canMeasureReclaimable"] = true.into();
                report(db, &mut controller, &sample)?;
                // Expired hints do not let an existing requester start a fresh wait or shrink its plan.
                assert!(!wait_for_measurement(
                    db,
                    node,
                    "first",
                    false,
                    &["oldest", "shared"],
                    1
                )?);
                assert!(wait_for_measurement(
                    db,
                    node,
                    "second",
                    false,
                    &["shared", "own"],
                    2
                )?);
                let reply = request_extended_report(db, node)?;
                assert_eq!(
                    reply["reclaimableMeasurementRuns"],
                    json!(["oldest", "shared", "own"])
                );
                // A refreshed self measurement cannot overwrite the same run's victim plan.
                expire_deadline("second")?;
                assert!(!wait_for_measurement(
                    db,
                    node,
                    "second",
                    true,
                    &["resume"],
                    1
                )?);
                let reply = request_extended_report(db, node)?;
                let requested = reply["reclaimableMeasurementRuns"].as_array().unwrap();
                assert_eq!(requested.len(), 4);
                assert!(requested.contains(&json!("resume")));
                assert!(requested.contains(&json!("own")));
                assert_eq!(
                    db.run("second")?.unwrap()[MEASUREMENT_ADMISSION]["waitUntil"],
                    0
                );
                // A different automatic destination keeps the same deadline and gets its own plan.
                let other = "other-node";
                assert!(!wait_for_measurement(
                    db,
                    other,
                    "second",
                    false,
                    &["other"],
                    1
                )?);
                assert_eq!(
                    request_extended_report(db, other)?["reclaimableMeasurementRuns"],
                    json!(["other"])
                );
                assert_eq!(
                    request_extended_report(db, node)?["reclaimableMeasurementRuns"],
                    reply["reclaimableMeasurementRuns"]
                );

                // An account wait withdraws fresh hints immediately and leaves the admission deadline intact.
                pause_reclamation_measurement_for_account(db, "first")?;
                let reply = request_extended_report(db, node)?;
                assert!(
                    !reply["reclaimableMeasurementRuns"]
                        .as_array()
                        .unwrap()
                        .contains(&json!("oldest"))
                );
                assert!(!wait_for_measurement(
                    db,
                    node,
                    "first",
                    false,
                    &["oldest", "shared"],
                    2
                )?);
                assert!(
                    request_extended_report(db, node)?["reclaimableMeasurementRuns"]
                        .as_array()
                        .unwrap()
                        .contains(&json!("oldest"))
                );

                // A preference change invalidates both phases of the original request.
                db.update_run_placement(
                    "second",
                    super::super::run_placement::PlacementChanges {
                        preferred_node_id: Some(Some(crate::config::id())),
                        ..Default::default()
                    },
                )?;
                let reply = request_extended_report(db, node)?;
                assert_eq!(
                    reply["reclaimableMeasurementRuns"],
                    json!(["oldest", "shared"])
                );

                for owner in ["first", "second"] {
                    db.change_run(
                        owner,
                        RunChanges {
                            status: Some(RunStatus::Succeeded),
                            ..Default::default()
                        },
                    )?;
                    let reply = request_extended_report(db, node)?;
                    let targets = reply["reclaimableMeasurementRuns"].as_array().unwrap();
                    assert!(!targets.contains(&json!("oldest")));
                    assert!(!targets.contains(&json!("own")));
                }
                assert!(wait_for_measurement(db, node, "same", false, &["own"], 1)?);
                db.change_run(
                    "same",
                    RunChanges {
                        status: Some(RunStatus::Succeeded),
                        ..Default::default()
                    },
                )?;
                assert!(wait_for_measurement(
                    db,
                    node,
                    "later",
                    false,
                    &["different"],
                    1
                )?);
                assert_eq!(
                    request_extended_report(db, node)?["reclaimableMeasurementRuns"],
                    json!(["different"])
                );

                let legacy = measurement_key("legacy");
                db.put(
                    PRESSURE_MEASUREMENTS,
                    &json!({ "id": legacy, "waitUntil": 0 }),
                )?;
                assert_eq!(
                    request_extended_report(db, "legacy")?["measureReclaimable"],
                    true
                );
                assert!(wait_for_measurement(
                    db,
                    "legacy",
                    "upgrade",
                    false,
                    &["different"],
                    1
                )?);
                assert_eq!(
                    request_extended_report(db, "legacy")?["reclaimableMeasurementRuns"],
                    json!(["different"])
                );
                assert!(
                    db.run("upgrade")?.unwrap()[MEASUREMENT_ADMISSION]["waitUntil"]
                        .as_i64()
                        .unwrap()
                        > now()
                );
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn manual_resume_refreshes_the_deadline_and_fences_old_scan_hints() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                db.add_run_fixture(
                    &json!({
                        "id": "run", "taskId": "chat", "status": "queued", "trigger": "chat",
                        "resumeAvailable": true, "chatExecution": { "messageId": "saved-turn" },
                    }),
                    None,
                )?;
                assert!(wait_for_measurement(
                    db,
                    "first",
                    "run",
                    false,
                    &["old"],
                    1
                )?);
                assert_eq!(
                    request_extended_report(db, "first")?["reclaimableMeasurementRuns"],
                    json!(["old"])
                );
                let mut previous = db.run("run")?.unwrap()[MEASUREMENT_ADMISSION].clone();
                previous["waitUntil"] = 0.into();
                db.update_run_boundary("run", &json!({ (MEASUREMENT_ADMISSION): previous }))?;
                db.change_run(
                    "run",
                    crate::runs::RunChanges {
                        status: Some(crate::run_status::RunStatus::Cancelled),
                        ..Default::default()
                    },
                )?;
                db.save_checkpoint_boundary(
                    "run",
                    &json!({
                        "completed": false, "outputInterrupted": true, "launched": true,
                        "prepared": { "cwd": "/workspace" },
                    }),
                )?;
                let resumed = crate::worker::control::requeue(
                    db,
                    "run",
                    Some("saved-turn"),
                    None,
                    None,
                    None,
                )?;
                assert_eq!(resumed["chatExecution"]["messageId"], "saved-turn");
                assert_eq!(
                    request_extended_report(db, "first")?["reclaimableMeasurementRuns"],
                    json!([])
                );
                assert!(wait_for_measurement(
                    db,
                    "second",
                    "run",
                    false,
                    &["new"],
                    1
                )?);
                assert_eq!(
                    request_extended_report(db, "second")?["reclaimableMeasurementRuns"],
                    json!(["new"])
                );
                assert_eq!(
                    request_extended_report(db, "first")?["reclaimableMeasurementRuns"],
                    json!([])
                );
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn aged_capacity_remains_usable_without_crediting_old_footprints() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store
            .transaction(|db| {
                let mut node = json!({"id":"node","capabilities":{"backend":"native"}});
                let mut sample = json!({
                    "protocol":1,"capturedAt":now(),"usedBytes":10,"freeBytes":20,
                    "ownedBytes":{},"requests":[],"stamp":{"bootId":"fixture","bootMs":1},
                    "reclaimable":{"retained":{"bytes":8,"attemptId":"finished"}},
                });
                report(db, &mut node, &sample)?;
                assert_eq!(
                    pressure_sample(db, &node, &observation(&node).unwrap())?
                        .unwrap()
                        .reclaimable["retained"]
                        .bytes,
                    8
                );
                let aged = now() - i64::from(RECLAIMABLE_FRESH_MS) - 1;
                sample["capturedAt"] = aged.into();
                // Persist a second node's older heartbeat without rolling back the first.
                node["id"] = "older-node".into();
                node["diskCapacity"] = Value::Null;
                report(db, &mut node, &sample)?;
                let observation = observation(&node).unwrap();
                assert_eq!(observation.free_bytes, 20);
                assert!(
                    pressure_sample(db, &node, &observation)?
                        .unwrap()
                        .reclaimable
                        .is_empty()
                );
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn staging_receipts_count_once_without_hiding_unrelated_copies() {
        use crate::{attempt_fixture::DbAttemptFixture, node_fixture::DbNodeFixture};
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store.transaction(|db| {
            let gib = 1024 * MIB;
            for shares_pool in [true, false] {
                let node_id = crate::config::id();
                let attempt = crate::config::id();
                let mut node = json!({
                    "id": node_id, "capabilities": {"backend":"native"}, "limits": {"diskMiB": 200 * 1024},
                });
                db.put_node_fixture(&node)?;
                db.put_attempt_fixture(&json!({
                    "id":attempt, "runId":crate::config::id(), "nodeId":node_id,
                    "leaseExpiresAt":now()+60_000, "resources":{"cpu":1,"memoryMiB":128,"diskMiB":32768},
                }))?;
                reserve_stage(db, &attempt, &node_id, StagingCharge {
                    bytes:10*gib, inodes:1024, work_inodes:2048, shares_pool,
                })?;
                let mut body = json!({
                    "protocol":1, "capturedAt":now(), "usedBytes":120*gib, "freeBytes":80*gib,
                    "ownedBytes":{}, "requests":[], "stamp":{"bootId":"boot","bootMs":4},
                    "poolStagingBytes": if shares_pool { 15*gib } else { 0 },
                    "otherPreparationBytes": if shares_pool { 0 } else { 15*gib },
                    "stagingAttempts":{(&attempt): {
                        "poolBytes":if shares_pool { 10*gib } else { 0 },
                        "otherBytes":if shares_pool { 0 } else { 10*gib },
                    }},
                });
                report(db, &mut node, &body)?;
                let sample = observation(&node).unwrap();
                let details = pressure_sample(db, &node, &sample)?.unwrap();
                let attempts = db.attempts()?;
                let model = details.model(&node, &attempts);
                assert!(fits(&node, &attempts, 32*gib, model));
                assert!(!fits(&node, &attempts, 34*gib, model));
                assert_eq!(details.pending_staging(), (10*gib, 1024, 2048));

                // The earlier control measurement only counted 6 GiB of the same seed.
                body["controlStagingAttempts"] = json!({(&attempt): 6*gib});
                report(db, &mut node, &body)?;
                let details = pressure_sample(db, &node, &observation(&node).unwrap())?.unwrap();
                assert_eq!(details.pending_staging(), (4*gib, 1024, 2048));
                assert!(fits(&node, &attempts, 32*gib, details.model(&node, &attempts)));

                // Six GiB of the same seed have been physically written.
                // The aggregate outstanding commitment falls from 15 to 9
                // GiB, and actual usage now includes the completed blocks.
                body["freeBytes"] = (74*gib).into();
                body["usedBytes"] = (126*gib).into();
                body[if shares_pool { "poolStagingBytes" } else { "otherPreparationBytes" }] = (9*gib).into();
                body["controlStagingAttempts"] = json!({(&attempt): 10*gib});
                report(db, &mut node, &body)?;
                let details = pressure_sample(db, &node, &observation(&node).unwrap())?.unwrap();
                assert_eq!(details.pending_staging(), (0, 1024, 2048));
                assert!(fits(&node, &attempts, 32*gib, details.model(&node, &attempts)));
                assert!(!fits(&node, &attempts, 34*gib, details.model(&node, &attempts)));
            }
            Ok(())
        }).await.unwrap();
    }

    #[tokio::test]
    async fn deletion_keeps_the_verified_growth_budget_through_newer_heartbeats() {
        use crate::{environment_expiration as expiration, node_fixture::DbNodeFixture};

        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store.transaction(|db| {
            let gib = 1024 * MIB;
            let id = crate::config::id();
            let mut node = json!({
                "id": id, "capabilities": {"backend":"native"}, "limits": {"diskMiB": 128 * 1024},
            });
            let stamp = |boot_ms| PoolStamp { boot_id: "node".into(), boot_ms };
            let report_free = |node: &mut Value, boot_ms, free_gib, copying_gib| {
                report(db, node, &json!({
                    "protocol":1, "capturedAt":now(), "usedBytes":(128 - free_gib) * gib,
                    "freeBytes":free_gib * gib, "ownedBytes":{}, "requests":[],
                    "stamp":stamp(boot_ms), "poolStagingBytes":copying_gib * gib,
                    "independentStorageGeneration":"",
                }))?;
                db.put_node_fixture(node)?;
                Ok::<_, crate::error::Error>(())
            };
            let admits = |node: &Value, additional_gib| {
                let Some(capacity) = admission_capacity(db, node)? else {
                    return Ok::<_, crate::error::Error>(false);
                };
                let attempts = [];
                let model = capacity.pressure.as_ref().unwrap().model(node, &attempts);
                Ok(fits(&capacity.node, &attempts, additional_gib * gib, model))
            };
            report_free(&mut node, 1, 24, 0)?;
            expiration::begin_disk_deletion(db, "first", &id, None)?;
            report_free(&mut node, 2, 80, 0)?;
            expiration::begin_disk_deletion(db, "second", &id, Some("retirement"))?;
            assert!(admits(&node, 16)?);
            assert!(!admits(&node, 32)?);

            expiration::finish_purge_release(db, "first", &id, Some(&stamp(3)))?;
            report_free(&mut node, 4, 80, 12)?;
            assert!(admits(&node, 8)?);
            assert!(!admits(&node, 16)?);
            expiration::finish_disk_deletion(db, "second", &id, Some("retirement"), Some(&stamp(5)))?;
            report_free(&mut node, 5, 80, 0)?;
            assert!(!admits(&node, 32)?);
            report_free(&mut node, 6, 80, 0)?;
            assert!(admits(&node, 64)?);

            // Ten GiB of unacknowledged deletion can hide a new four GiB
            // cache allocation in both the raw used and free counters.
            report_free(&mut node, 7, 34, 0)?;
            expiration::begin_disk_deletion(db, "masked", &id, None)?;
            report(db, &mut node, &json!({
                "protocol":1,"capturedAt":now(),"usedBytes":88*gib,"freeBytes":40*gib,
                "ownedBytes":{},"requests":[],"stamp":stamp(8),
                "independentStorageGeneration":crate::config::id(),
            }))?;
            assert!(!admits(&node, 32)?);
            Ok(())
        }).await.unwrap();
    }

    #[tokio::test]
    async fn startup_quarantines_partial_legacy_batches_and_their_saved_baselines() {
        use crate::{environment_expiration as expiration, node_fixture::DbNodeFixture};

        let root = tempfile::tempdir().unwrap();
        let config = crate::common::config(root.path());
        let store = crate::store::Store::open(&config.data_dir).unwrap();
        let nodes = [crate::config::id(), crate::config::id()];
        store.transaction({
            let nodes = nodes.clone();
            move |db| {
                for (node_id, old_fence) in nodes.into_iter().zip([false, true]) {
                    let mut node = json!({
                        "id": node_id,
                        "capabilities": { "backend": "native" },
                        "limits": { "diskMiB": 128 * 1024 },
                    });
                    report(db, &mut node, &legacy_batch_report(2))?;
                    db.put_node_fixture(&node)?;
                    let before = retirement_baseline(db, &node_id)?.unwrap();
                    let attempts = (0..=crate::storage::retirement::MAX_ATTEMPTS)
                        .map(|_| json!({ "id": crate::config::id(), "nodeId": node_id }))
                        .collect::<Vec<_>>();
                    db.put("environment-retirements", &json!({
                        "id": format!("retirement-{node_id}"), "runId": "retired-run", "expiredAt": now(),
                        "nodes": [node_id], "diskAttempts": attempts, "fenced": true, "local": true,
                        "isolated": true, "workspaces": [], "projects": [],
                    }))?;
                    if old_fence {
                        db.put("native-capacity-disk-deletions", &json!({
                            "id": format!("native-capacity-disk-deletions:{node_id}:retired-run:retirement-{node_id}"),
                            "nodeId": node_id, "before": before,
                        }))?;
                    }
                    assert!(admission_capacity(db, &node)?.is_some());
                }
                Ok(())
            }
        }).await.unwrap();
        drop(store);

        let service = crate::service::Service::new(config).await.unwrap();
        service
            .store
            .transaction(move |db| {
                for node_id in nodes {
                    let mut node = db.node_boundary(&node_id)?.unwrap();
                    assert!(
                        admission_capacity(db, &node)?.is_none(),
                        "A partial legacy batch was credited at startup"
                    );
                    report(db, &mut node, &legacy_batch_report(3))?;
                    assert!(admission_capacity(db, &node)?.is_none());
                    let stamp = PoolStamp {
                        boot_id: "fixture".into(),
                        boot_ms: 4,
                    };
                    expiration::finish_disk_deletion(
                        db,
                        "retired-run",
                        &node_id,
                        Some(&format!("retirement-{node_id}")),
                        Some(&stamp),
                    )?;
                    report(db, &mut node, &legacy_batch_report(4))?;
                    assert!(
                        admission_capacity(db, &node)?.is_none(),
                        "The release reused telemetry from a partial batch"
                    );
                    report(db, &mut node, &legacy_batch_report(5))?;
                    assert!(admission_capacity(db, &node)?.is_some());
                }
                Ok(())
            })
            .await
            .unwrap();
        service.shutdown.cancel();
    }

    fn legacy_batch_report(boot_ms: u64) -> Value {
        json!({
            "protocol": 1, "capturedAt": now(), "usedBytes": 48 * 1024 * MIB,
            "freeBytes": 80 * 1024 * MIB, "ownedBytes": {}, "requests": [],
            "stamp": { "bootId": "fixture", "bootMs": boot_ms }, "independentStorageGeneration": "",
        })
    }

    #[tokio::test]
    async fn releasing_an_active_grant_fences_the_pre_delete_budget() {
        use crate::{
            attempt_fixture::DbAttemptFixture, environment_expiration as expiration,
            node_fixture::DbNodeFixture,
        };
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store.transaction(|db| {
            let gib = 1024 * MIB;
            let id = crate::config::id();
            let peer = crate::config::id();
            let mut node = json!({
                "id": id, "capabilities": {"backend":"native"}, "limits": {"diskMiB":128*1024},
            });
            db.put_node_fixture(&node)?;
            db.put_attempt_fixture(&json!({
                "id":peer, "runId":crate::config::id(), "nodeId":id, "diskMaterialized":true,
                "resources":{"cpu":1,"memoryMiB":128,"diskMiB":8192},
            }))?;
            let stamp = |boot_ms| PoolStamp { boot_id: "node".into(), boot_ms };
            let report_free = |node: &mut Value, boot_ms, free, release_ack: Option<&AllowanceReleaseAck>| {
                report(db, node, &json!({
                    "protocol":1,"capturedAt":now(),"usedBytes":(128 - free) * gib,"freeBytes":free * gib,
                    "ownedBytes":{},"requests":[],"stamp":stamp(boot_ms),"independentStorageGeneration":"",
                    "allowanceReleaseAck":release_ack,
                }))?;
                db.put_node_fixture(node)?;
                Ok::<_, crate::error::Error>(())
            };
            report_free(&mut node, 1, 34, None)?;
            expiration::begin_disk_deletion(db, "old", &id, None)?;
            assert!(admission_capacity(db, &node)?.is_some());
            super::super::placement::release_in(db, &peer)?;
            assert!(admission_capacity(db, &node)?.is_none());
            // Six GiB were written by the now-retained peer, and a partial
            // ten GiB unlink disguises them in both aggregate counters.
            report_free(&mut node, 2, 38, None)?;
            assert!(admission_capacity(db, &node)?.is_none());
            expiration::finish_purge_release(db, "old", &id, Some(&stamp(3)))?;
            let release_ack = AllowanceReleaseAck {
                epoch: allowance_release_epoch(db, &id)?.unwrap(),
                seen_at: stamp(4),
            };
            report_free(&mut node, 4, 38, Some(&release_ack))?;
            assert!(admission_capacity(db, &node)?.is_none());
            report_free(&mut node, 5, 38, Some(&release_ack))?;
            assert!(admission_capacity(db, &node)?.is_some());
            Ok(())
        }).await.unwrap();
    }

    #[tokio::test]
    async fn a_cached_capacity_report_requires_a_causal_allowance_release_ack() {
        use crate::{environment_expiration as expiration, node_fixture::DbNodeFixture};

        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store.transaction(|db| {
            let at = now() - 5000;
            let stamp = |boot_ms| PoolStamp { boot_id: "node".into(), boot_ms };
            for previously_reported in [false, true] {
                let id = crate::config::id();
                let mut node = json!({"id":id, "capabilities":{"backend":"native"}});
                db.put_node_fixture(&node)?;
                let report_sample = |node: &mut Value, boot_ms, ack: Option<AllowanceReleaseAck>| {
                    report(db, node, &json!({
                        "protocol":1, "capturedAt":at + 2000, "usedBytes":1, "freeBytes":2,
                        "ownedBytes":{}, "requests":[], "stamp":stamp(boot_ms),
                        "independentStorageGeneration":"", "allowanceReleaseAck":ack,
                    }))
                };
                if previously_reported {
                    report_sample(&mut node, 1, None)?;
                }
                expiration::finish_purge_release(db, "old", &id, Some(&stamp(2)))?;
                note_reservation_release(db, &id)?;
                if !previously_reported {
                    assert!(!requires_extended_report(db, &node, &json!({"nativeCapacityReport":true}), &Value::Null)?);
                }
                let epoch = allowance_release_epoch(db, &id)?.unwrap();
                let current = AllowanceReleaseAck { epoch: epoch.clone(), seen_at: stamp(4) };
                let old = AllowanceReleaseAck { epoch: crate::config::id(), seen_at: stamp(4) };
                let other_boot = AllowanceReleaseAck {
                    epoch,
                    seen_at: PoolStamp { boot_id: "old-boot".into(), boot_ms: 4 },
                };
                for (boot_ms, ack) in [(3, None), (4, Some(current.clone())), (5, Some(old)), (6, Some(other_boot))] {
                    report_sample(&mut node, boot_ms, ack)?;
                    assert!(!expiration::usable_capacity_sample(db, &id, Some(&stamp(boot_ms)), at + 2000)?);
                }
                report_sample(&mut node, 7, Some(current))?;
                assert!(expiration::usable_capacity_sample(db, &id, Some(&stamp(7)), at + 2000)?);
            }
            Ok(())
        }).await.unwrap();
    }

    #[tokio::test]
    async fn empty_retained_inventory_follows_the_attempt_release_acknowledgement() {
        use crate::{attempt_fixture::DbAttemptFixture, node_fixture::DbNodeFixture};

        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let (node_id, run_id, attempt) = (
                    crate::config::id(),
                    crate::config::id(),
                    crate::config::id(),
                );
                let finished_at = now() - 25_000;
                let run = json!({ "id": run_id, "finishedAt": finished_at, "nodeId": node_id });
                let mut node = json!({
                    "id": node_id,
                    "runtimeId": super::super::component_runtime(),
                    "capabilities": { "backend": "native" },
                });
                db.put_node_fixture(&node)?;
                let put_attempt = |id: &str| {
                    db.put_attempt_fixture(&json!({
                        "id": id, "runId": run_id, "nodeId": node_id,
                        "leaseExpiresAt": now() + 60_000,
                        "resources": { "cpu": 1, "memoryMiB": 128, "diskMiB": 1024 },
                    }))
                };
                put_attempt(&attempt)?;
                super::super::placement::release_in(db, &attempt)?;
                let stamp = |boot_ms| PoolStamp {
                    boot_id: "node".into(),
                    boot_ms,
                };
                let report_empty = |node: &mut Value, boot_ms, ack: Option<AllowanceReleaseAck>| {
                    report(
                        db,
                        node,
                        &json!({
                            "protocol": 1, "capturedAt": finished_at + 2_000,
                            "usedBytes": 1, "freeBytes": 4096, "ownedBytes": {}, "requests": [],
                            "stamp": stamp(boot_ms), "retainedWorkspaceAttempts": {},
                            "allowanceReleaseAck": ack,
                        }),
                    )
                };
                // A sample taken before completion can appear newer on an ahead node.
                report_empty(&mut node, 1, None)?;
                assert!(retained_inventory_resolution(db, &node, &run)?.is_none());

                let ack = AllowanceReleaseAck {
                    epoch: allowance_release_epoch(db, &node_id)?.unwrap(),
                    seen_at: stamp(2),
                };
                report_empty(&mut node, 1, Some(ack.clone()))?;
                assert!(retained_inventory_resolution(db, &node, &run)?.is_none());
                report_empty(&mut node, 3, Some(ack))?;
                assert!(retained_inventory_resolution(db, &node, &run)?.is_some());

                put_attempt(&crate::config::id())?;
                assert!(retained_inventory_resolution(db, &node, &run)?.is_none());
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_retained_workspace_can_be_unverified_in_an_otherwise_current_report() {
        use crate::node_fixture::DbNodeFixture;

        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let run = crate::config::id();
                let unrelated = crate::config::id();
                let finished_at = Some(now() - 60_000);
                let mut node = json!({
                    "id": crate::config::id(),
                    "runtimeId": super::super::component_runtime(),
                    "capabilities": { "backend": "native" },
                });
                db.put_node_fixture(&node)?;
                for (stamp, unverified, truncated, expected_for_run, expected_for_other) in [
                    (1, vec![&run], false, true, false),
                    (2, Vec::new(), true, true, true),
                    (3, Vec::new(), false, false, false),
                ] {
                    let (growth, details) = split_report(Observation {
                        protocol: 1,
                        captured_at: now(),
                        free_bytes: 4096,
                        stamp: Some(PoolStamp {
                            boot_id: "fixture".into(),
                            boot_ms: stamp,
                        }),
                        retained_workspace_attempts: Some(HashMap::new()),
                        unverified_retained_workspaces: unverified.into_iter().cloned().collect(),
                        retained_workspace_inventory_truncated: truncated,
                        ..Default::default()
                    })?;
                    let body = json!({
                        "diskGrowth": growth,
                        "nativeDiskCapacity": details,
                    });
                    report(db, &mut node, &heartbeat_report(&body))?;
                    assert_eq!(
                        retained_inventory_resolution(
                            db,
                            &node,
                            &json!({ "id": run, "finishedAt": finished_at }),
                        )?
                        .is_none(),
                        expected_for_run
                    );
                    assert_eq!(
                        retained_inventory_resolution(
                            db,
                            &node,
                            &json!({ "id": unrelated, "finishedAt": finished_at }),
                        )?
                        .is_none(),
                        expected_for_other
                    );
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    #[test]
    fn an_explicit_empty_retained_inventory_survives_the_wire() {
        let mut wire = serde_json::to_value(Observation::default()).unwrap();
        let legacy: Observation = serde_json::from_value(wire.clone()).unwrap();
        assert!(
            serde_json::to_value(legacy)
                .unwrap()
                .get("retainedWorkspaceAttempts")
                .is_none()
        );

        wire["retainedWorkspaceAttempts"] = json!({});
        let measured: Observation = serde_json::from_value(wire).unwrap();
        let (growth, details) = split_report(measured).unwrap();
        assert!(growth.get("retainedWorkspaceAttempts").is_none());
        assert_eq!(details["retainedWorkspaceAttempts"], json!({}));
        let heartbeat =
            heartbeat_report(&json!({"diskGrowth": growth, "nativeDiskCapacity": details}));
        assert_eq!(heartbeat["retainedWorkspaceAttempts"], json!({}));
    }

    #[test]
    fn a_negotiated_controller_keeps_protocol_one_disk_growth_compatible() {
        let stamp = PoolStamp {
            boot_id: "boot".into(),
            boot_ms: 42,
        };
        let report = Observation {
            protocol: 1,
            free_bytes: 1000,
            observed_free_bytes: Some(1500),
            stamp: Some(stamp.clone()),
            reflink_pool: true,
            reflink_pool_verified: true,
            retained_workspace_attempts: Some(HashMap::from([("run".into(), "attempt".into())])),
            ..Default::default()
        };
        let (growth, details) = split_report(report).unwrap();
        assert!(growth["retainedWorkspaceAttempts"].is_null());
        assert_eq!(details["retainedWorkspaceAttempts"]["run"], "attempt");
        let mut fields = growth
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>();
        fields.sort_unstable();
        assert_eq!(
            fields,
            [
                "capturedAt",
                "freeBytes",
                "ownedBytes",
                "protocol",
                "requests",
                "retainedBytes",
                "usedBytes"
            ]
        );
        let epoch = crate::config::id();
        let ack = AllowanceReleaseAck {
            epoch: epoch.clone(),
            seen_at: stamp.clone(),
        };
        let legacy = heartbeat_report(&json!({ "diskGrowth": growth, "allowanceReleaseAck": ack }));
        assert!(legacy.get("allowanceReleaseAck").is_none());
        assert!(legacy.get("reflinkPoolVerified").is_none());
        let merged = heartbeat_report(&json!({
            "diskGrowth": growth, "nativeDiskCapacity": details, "allowanceReleaseAck": ack,
        }));
        let current: Observation = serde_json::from_value(merged).unwrap();
        assert_eq!(current.stamp, Some(stamp));
        assert_eq!(current.allowance_release_ack.unwrap().epoch, epoch);
        assert!(current.reflink_pool_verified);
    }

    fn node() -> Value {
        json!({
            "id": "node", "limits": { "diskMiB": 102400 },
            "capabilities": { "diskTotalMiB": 102400 },
            "diskCapacity": { "protocol": 1, "capturedAt": now(), "usedBytes": 20 * 1024 * MIB,
                "freeBytes": 80 * 1024 * MIB, "ownedBytes": { "one": 10 * 1024 * MIB }, "requests": [] },
        })
    }

    #[test]
    fn active_quota_samples_cannot_subtract_unrelated_retained_bytes() {
        let mut node = node();
        let gib = 1024 * MIB;
        node["diskCapacity"]["usedBytes"] = (40 * gib).into();
        node["diskCapacity"]["freeBytes"] = (100 * gib).into();
        node["diskCapacity"]["ownedBytes"] = json!({ "one": 30 * gib });
        let attempts = [crate::attempt_fixture::attempt(
            &json!({ "id": "one", "nodeId": "node", "resources": { "diskMiB": 40 * 1024 } }),
        )
        .unwrap()];
        let model = Model::Exclusive(PreparationCharges::default());
        assert!(!fits(&node, &attempts, 45 * gib, model));
        assert!(
            fits(&node, &attempts, 45 * gib, Model::pressure_floor(100 * gib)),
            "uncertain active ownership is not proof of pressure"
        );
        assert!(fits(&node, &attempts, 20 * gib, model));
        node["diskCapacity"]["freeBytes"] = (50 * gib).into();
        assert!(!fits(&node, &attempts, 20 * gib, model));
        node["diskCapacity"]["capturedAt"] = (now() - 31_000).into();
        assert!(!fits(&node, &attempts, 0, model));
    }

    #[test]
    fn a_distinct_ext4_observation_credits_active_files_without_double_charging() {
        let mut node = node();
        let gib = 1024 * MIB;
        node["diskCapacity"]["usedBytes"] = (60 * gib).into();
        node["diskCapacity"]["freeBytes"] = (40 * gib).into();
        let mut holder = crate::attempt_fixture::attempt(
            &json!({ "id": "one", "nodeId": "node", "resources": { "diskMiB": 60 * 1024 } }),
        )
        .unwrap();
        let basis = ExclusivePoolUsage {
            unowned_pool_bytes: 0,
            outside_pool_bytes: 0,
            usable_pool_bytes: 100 * gib,
            matched_attempts: HashSet::from(["one".into()]),
        };
        let conservative = Model::Exclusive(PreparationCharges::default());
        assert!(!fits(
            &node,
            std::slice::from_ref(&holder),
            32 * gib,
            conservative
        ));
        let measured =
            conservative.with_distinct_usage(Some(&basis), &node, std::slice::from_ref(&holder));
        assert!(fits(
            &node,
            std::slice::from_ref(&holder),
            32 * gib,
            measured
        ));
        assert!(!fits(
            &node,
            std::slice::from_ref(&holder),
            41 * gib,
            measured
        ));
        holder.released = true;
        assert!(conservative.with_distinct_usage(Some(&basis), &node, &[holder]) == conservative);
    }

    #[test]
    fn preparation_already_in_an_active_allowance_only_counts_once() {
        let mut node = node();
        let gib = 1024 * MIB;
        node["limits"]["diskMiB"] = (200 * 1024).into();
        node["diskCapacity"]["freeBytes"] = (66 * gib).into();
        let attempts = [crate::attempt_fixture::attempt(
            &json!({ "id": "one", "nodeId": "node", "resources": { "diskMiB": 32768 } }),
        )
        .unwrap()];
        for reflink in [false, true] {
            let covered = HashMap::from([("one".to_owned(), 10 * gib)]);
            let independent = HashMap::from([("staging".to_owned(), 15 * gib)]);
            assert!(fits(
                &node,
                &attempts,
                32 * gib,
                model(
                    reflink,
                    &covered,
                    PreparationCharges::default(),
                    &node,
                    &attempts,
                )
            ));
            assert!(!fits(
                &node,
                &attempts,
                32 * gib,
                model(
                    reflink,
                    &independent,
                    PreparationCharges::default(),
                    &node,
                    &attempts,
                )
            ));
        }
    }

    #[tokio::test]
    async fn an_active_native_stage_is_charged_until_a_post_publication_sample() {
        use crate::{attempt_fixture::DbAttemptFixture, node_fixture::DbNodeFixture};

        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let attempt = crate::config::id();
                let node_id = crate::config::id();
                let gib = 1024 * MIB;
                let mut node = node();
                node["id"] = node_id.clone().into();
                node["limits"]["diskMiB"] = (200 * 1024).into();
                node["diskCapacity"]["freeBytes"] = (66 * gib).into();
                db.put_node_fixture(&json!({ "id": node_id }))?;
                db.put_attempt_fixture(&json!({
                    "id": attempt, "nodeId": node_id, "resources": {"diskMiB": 32768}
                }))?;
                let attempts = db.attempts()?;
                let stamp = |boot_ms| PoolStamp {
                    boot_id: "boot".into(),
                    boot_ms,
                };
                reserve_stage(
                    db,
                    &attempt,
                    &node_id,
                    StagingCharge {
                        bytes: 8 * gib,
                        inodes: 1024,
                        work_inodes: 4096,
                        shares_pool: true,
                    },
                )?;
                let estimate = |at| -> Result<_> {
                    Ok(model(
                        false,
                        &HashMap::new(),
                        pending_stages(
                            db,
                            &node_id,
                            &stamp(at),
                            &HashSet::new(),
                            &HashMap::new(),
                            &HashMap::new(),
                        )?,
                        &node,
                        &attempts,
                    ))
                };
                let pending = estimate(5)?;
                assert_eq!(
                    pending_stages(
                        db,
                        &node_id,
                        &stamp(5),
                        &HashSet::new(),
                        &HashMap::new(),
                        &HashMap::new()
                    )?
                    .pending_inodes,
                    1024
                );
                assert!(!fits(&node, &attempts, 32 * gib, pending));
                assert!(fits(
                    &node,
                    &attempts,
                    32 * gib,
                    Model::pressure_floor(35 * gib)
                ));
                confirm_stage(db, &attempt, &stamp(6))?;
                assert!(!fits(&node, &attempts, 32 * gib, estimate(6)?));
                assert!(fits(&node, &attempts, 32 * gib, estimate(7)?));
                assert_eq!(
                    pending_stages(
                        db,
                        &node_id,
                        &stamp(7),
                        &HashSet::new(),
                        &HashMap::new(),
                        &HashMap::new()
                    )?
                    .pending_inodes,
                    0
                );
                let complete_stage = pending_stages(
                    db,
                    &node_id,
                    &stamp(7),
                    &HashSet::new(),
                    &HashMap::new(),
                    &HashMap::new(),
                )?;
                assert_eq!(complete_stage.pending_work_inodes, 4096);
                let complete = pending_stages(
                    db,
                    &node_id,
                    &stamp(7),
                    &HashSet::from([attempt.clone()]),
                    &HashMap::new(),
                    &HashMap::new(),
                )?;
                assert_eq!(complete.pending_work_inodes, 0);
                release_stage(db, &attempt)?;
                assert!(fits(&node, &attempts, 32 * gib, estimate(5)?));
                Ok(())
            })
            .await
            .unwrap();
    }

    #[test]
    fn migrated_work_quota_uses_the_saved_hard_limit_for_an_unchanged_grant() {
        let existing = 30 * 1024;
        let limits = MigratedInodeLimit {
            block_hard: 32 * 1024 * 1024,
            inode_hard: 32 * 1024,
        };
        assert_eq!(
            limits.for_grant(32 * 1024 * MIB, existing, 140 * 1024),
            32 * 1024
        );
        assert_eq!(
            limits.for_grant(36 * 1024 * MIB, existing, 150 * 1024),
            150 * 1024
        );
    }

    #[test]
    fn staging_on_another_filesystem_only_consumes_the_shared_budget() {
        let mut node = node();
        let gib = 1024 * MIB;
        node["diskCapacity"]["freeBytes"] = (32 * gib).into();
        let budget = Model::Exclusive(PreparationCharges {
            other: 50 * gib,
            ..Default::default()
        });
        assert!(!fits(&node, &[], 32 * gib, budget));
        node["limits"]["diskMiB"] = (110 * 1024).into();
        assert!(fits(&node, &[], 32 * gib, budget));
    }

    #[test]
    fn same_node_resume_reuses_retained_backing_without_double_crediting_other_attempts() {
        let mut node = node();
        node["limits"]["diskMiB"] = 32768.into();
        node["diskCapacity"]["usedBytes"] = (256 * MIB).into();
        node["diskCapacity"]["freeBytes"] = (32_512 * MIB).into();
        node["diskCapacity"]["retainedBytes"] = json!({ "resuming": 256 * MIB });
        assert!(!fits(
            &node,
            &[],
            32_768 * MIB,
            Model::Exclusive(PreparationCharges::default())
        ));
        assert!(admission_fits(
            &node,
            &[],
            "resuming",
            32_768 * MIB,
            true,
            Model::Exclusive(PreparationCharges::default())
        ));
        assert!(!admission_fits(
            &node,
            &[],
            "resuming",
            32_768 * MIB,
            true,
            Model::Reflink {
                preparations: PreparationCharges::default(),
                reusable_bytes: 0,
                observed_free_bytes: None,
            }
        ));
        let sample = observation(&node).unwrap();
        let proofs = HashMap::from([(
            "resuming".into(),
            ReclaimableFootprint {
                bytes: 256 * MIB,
                attempt_id: "previous".into(),
            },
        )]);
        let mut previous = crate::attempt_fixture::attempt(&json!({
            "id": "previous", "runId": "resuming", "nodeId": "node", "diskMaterialized": true,
            "released": true, "createdAt": sample.captured_at - 10,
            "releasedAt": sample.captured_at - 1,
        }))
        .unwrap();
        let credit = reusable_bytes(
            &proofs,
            &node,
            std::slice::from_ref(&previous),
            &sample,
            "resuming",
        );
        assert_eq!(credit, 256 * MIB);
        let mut replacement = previous.clone();
        replacement.id = "replacement".into();
        replacement.created_at += 1;
        assert_eq!(
            reusable_bytes(
                &proofs,
                &node,
                &[previous.clone(), replacement.clone()],
                &sample,
                "resuming"
            ),
            0,
            "a sample timestamp later than both releases cannot prove that the old generation is current",
        );
        replacement.disk_materialized = false;
        assert_eq!(
            reusable_bytes(
                &proofs,
                &node,
                &[previous.clone(), replacement],
                &sample,
                "resuming"
            ),
            256 * MIB,
            "a confirmed preflight refusal did not replace the retained data",
        );
        let reflink = Model::Reflink {
            preparations: PreparationCharges::default(),
            reusable_bytes: credit,
            observed_free_bytes: None,
        };
        assert!(admission_fits(
            &node,
            &[],
            "resuming",
            32_768 * MIB,
            true,
            reflink
        ));
        assert!(!admission_fits(
            &node,
            &[],
            "resuming",
            32_768 * MIB,
            false,
            reflink
        ));
        previous.released_at = Some(sample.captured_at);
        assert_eq!(
            reusable_bytes(&proofs, &node, &[previous], &sample, "resuming"),
            0
        );
        assert!(!admission_fits(
            &node,
            &[],
            "different-run",
            32_768 * MIB,
            true,
            Model::Exclusive(PreparationCharges::default())
        ));
        assert!(!admission_fits(
            &node,
            &[],
            "resuming",
            32_768 * MIB,
            false,
            Model::Exclusive(PreparationCharges::default())
        ));
        let attempts = [crate::attempt_fixture::attempt(
            &json!({ "id": "one", "nodeId": "node", "resources": { "diskMiB": 256 } }),
        )
        .unwrap()];
        node["diskCapacity"]["ownedBytes"] = json!({ "one": 256 * MIB });
        assert!(!admission_fits(
            &node,
            &attempts,
            "resuming",
            32_768 * MIB,
            true,
            Model::Exclusive(PreparationCharges::default())
        ));
    }

    #[tokio::test]
    async fn missing_report_cannot_downgrade_previously_negotiated_admission() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let mut node = node();
                node["diskGrowthProtocol"] = 1.into();
                assert!(report(db, &mut node, &Value::Null)?.is_null());
                assert_eq!(node["diskGrowthProtocol"], 1);
                assert!(!fits(
                    &node,
                    &[],
                    MIB,
                    Model::Exclusive(PreparationCharges::default())
                ));
                Ok(())
            })
            .await
            .unwrap();
    }

    #[test]
    fn shared_inodes_and_unknown_footprints_cannot_create_capacity() {
        let node = node();
        let mut attempts = vec![
            crate::attempt_fixture::attempt(
                &json!({ "id": "one", "nodeId": "node", "resources": { "diskMiB": 32768 } }),
            )
            .unwrap(),
        ];
        attempts.push(
            crate::attempt_fixture::attempt(
                &json!({ "id": "two", "nodeId": "node", "resources": { "diskMiB": 32768 } }),
            )
            .unwrap(),
        );
        assert!(!fits(
            &node,
            &attempts,
            32 * 1024 * MIB,
            Model::Exclusive(PreparationCharges::default())
        ));
        attempts[0].released = true;
        assert!(fits(
            &node,
            &attempts,
            32 * 1024 * MIB,
            Model::Exclusive(PreparationCharges::default())
        ));
    }
}
