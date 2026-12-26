//! One manager transaction owns admission promises and idempotent native growth.
use crate::{config::now, error::Result, store::Db, validation::text};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub(crate) const MIB: u64 = 1_048_576;
pub(crate) const STEP_MIB: u64 = 8192;
const SHARED_CAPACITY: &str = "shared-capacity";
/// Bound both the controller measurement and the published sample to this
/// age so a destructive claim uses retained evidence at most 30 seconds old.
pub(crate) const RECLAIMABLE_FRESH_MS: u32 = 15_000;
pub(crate) const STAGING_PRESSURE: &str = "controller staging filesystem capacity";
pub(crate) const NATIVE_SLOT_OCCUPIED: &str = "The native execution slot is occupied.";
pub(crate) const NATIVE_DISK_RETIRING: &str = "native_disk_retiring";

pub(crate) const NATIVE_DISK_RETIRING_MESSAGE: &str =
    "Disk retirement is in progress in the background.";

pub(crate) const NATIVE_WORKSPACE_BUSY: &str = "native_workspace_busy";
pub(crate) const NATIVE_WORKSPACE_BUSY_MESSAGE: &str = "Native workspace is still active.";
pub(crate) const NATIVE_PREPARATION_HEADROOM: &str = "Native data pool lacks preparation headroom.";

pub(crate) const NATIVE_PREPARATION_SHARED_BUDGET: &str =
    "Native preparation exceeds the remaining shared disk budget.";

pub(crate) fn disk_gb(bytes: u64) -> String {
    // Decimal GB. Round up to avoid saying a positive shortfall is zero.
    let hundredths = bytes.div_ceil(10_000_000);
    format!("{}.{:02} GB", hundredths / 100, hundredths % 100)
}

pub(crate) fn preparation_refusal(budget: u64, physical: u64) -> crate::error::Error {
    let reason = if budget >= physical {
        NATIVE_PREPARATION_SHARED_BUDGET
    } else {
        NATIVE_PREPARATION_HEADROOM
    };
    let mut error = crate::error::Error::new(507, reason);
    error.disk_shortfall_bytes = Some(budget.max(physical));
    error
}

pub(crate) fn preparation_detail(reason: &str, bytes: Option<u64>) -> String {
    match (reason, bytes) {
        (NATIVE_PREPARATION_SHARED_BUDGET | NATIVE_PREPARATION_HEADROOM, Some(bytes))
            if bytes > 0 =>
        {
            format!("{reason} {} more disk space required.", disk_gb(bytes))
        }
        _ => reason.to_owned(),
    }
}

pub(crate) fn native_preparation_refused(
    status: u16,
    reason: Option<&str>,
    code: Option<&str>,
) -> bool {
    status == 503
        && (reason == Some(NATIVE_SLOT_OCCUPIED)
            || matches!(code, Some(NATIVE_DISK_RETIRING | NATIVE_WORKSPACE_BUSY)))
        || status == 507
            && matches!(
                reason,
                Some(NATIVE_PREPARATION_HEADROOM | NATIVE_PREPARATION_SHARED_BUDGET)
            )
}

/// Both a sample start and a disk retirement acknowledgement are stamped by
/// the same controller clock, before any sampling and after physical deletion.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PoolStamp {
    pub(crate) boot_id: String,
    pub(crate) boot_ms: u64,
}

impl PoolStamp {
    pub(crate) fn capture() -> Option<Self> {
        #[cfg(unix)]
        let boot_id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
        // The connector shares the controller's process on Windows, and no
        // workload outlives it: a restart invalidates a stamp like a reboot.
        #[cfg(windows)]
        let boot_id = {
            static PROCESS: std::sync::LazyLock<uuid::Uuid> =
                std::sync::LazyLock::new(uuid::Uuid::new_v4);
            PROCESS.to_string()
        };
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
    pub(super) fn shortfall(self, bytes: u64, pending: u64) -> u64 {
        let deficit = match self.headroom_deficit_bytes {
            Some(bytes) => bytes,
            // A zero headroom report without a deficit cannot bound reclamation.
            None if self.headroom_bytes == 0 => return u64::MAX,
            None => 0,
        };
        bytes
            .saturating_add(pending)
            .saturating_add(deficit)
            .saturating_sub(self.headroom_bytes)
    }

    pub(super) fn proven_staging_shortfall(self, bytes: u64, raw_work_pool_free: u64) -> u64 {
        self.operating_reserve_bytes
            .filter(|_| self.shares_pool)
            .map_or(0, |reserve| {
                reserve
                    .saturating_add(bytes)
                    .saturating_sub(raw_work_pool_free)
            })
    }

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

/// Cost of non-active projects and metadata before new inode chunks.
/// The manager knows which additional grants still overlap a proposed start.
#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct XfsStartBudget {
    pub fixed_bytes: u64,
    pub pool_bytes: u64,
    pub inode_bytes: u64,
}

impl XfsStartBudget {
    fn unowned_bytes(self, grants: u64) -> Option<u64> {
        if self.pool_bytes == 0 || self.inode_bytes == 0 || grants > self.pool_bytes {
            return None;
        }
        let growth = (u128::from(grants) * u128::from(self.inode_bytes))
            .div_ceil(u128::from(self.pool_bytes));
        self.fixed_bytes.checked_add(u64::try_from(growth).ok()?)
    }
}

/// Space outside the matched active projects. XFS charges all other
/// projects in full, even where they share physical blocks.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ExclusivePoolUsage {
    pub unowned_pool_bytes: u64,
    pub outside_pool_bytes: u64,
    pub usable_pool_bytes: u64,
    pub matched_attempts: HashSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xfs_start: Option<XfsStartBudget>,
}

impl ExclusivePoolUsage {
    /// A temporary allocation can be present at only one statvfs read
    /// even if all quota readings agree. Its apparent pressure cannot
    /// justify expiry. Both usable and free exclude the metadata reserve.
    pub(crate) fn consistent_reads(&self, used: u64, free: u64) -> bool {
        used.checked_sub(self.outside_pool_bytes)
            .is_some_and(|pool_used| pool_used.checked_add(free) == Some(self.usable_pool_bytes))
    }

    /// A quota sample alone does not establish physical ownership. Independently
    /// bound the credit on both sides of the non-atomic statvfs reads.
    pub(crate) fn backed_bytes(&self, used: u64, free: u64) -> u64 {
        self.backing_after(used, free, self.unowned_pool_bytes)
    }

    pub(crate) fn start_backing(&self, used: u64, free: u64, grants: u64) -> u64 {
        self.xfs_start_backing(used, free, grants)
            .unwrap_or_else(|| self.backed_bytes(used, free))
    }

    fn xfs_start_backing(&self, used: u64, free: u64, grants: u64) -> Option<u64> {
        let unowned = self.xfs_start?.unowned_bytes(grants)?;
        Some(self.backing_after(used, free, unowned.min(self.unowned_pool_bytes)))
    }

    fn backing_after(&self, used: u64, free: u64, unowned: u64) -> u64 {
        let pool_used = used.saturating_sub(self.outside_pool_bytes);
        let unavailable = self.usable_pool_bytes.saturating_sub(free);
        pool_used.min(unavailable).saturating_sub(unowned)
    }
}

#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct Observation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deduplicated_bytes: Option<u64>,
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
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub reclaimable: HashMap<String, ReclaimableFootprint>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub measuring_reclaimable: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_measure_reclaimable: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reflink_pool: bool,
    /// Admission uses reflink accounting if the probe fails. Reservation-based
    /// expiration requires a positive probe and stable active quota readings.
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
    #[serde(default, skip_serializing_if = "HashSet::is_empty")]
    pub reactive_growth_attempts: HashSet<String>,
    pub requests: Vec<GrowthRequest>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct GrowthRequest {
    pub attempt_id: String,
    pub current_mi_b: u64,
}

const PRESSURE_SAMPLES: &str = "native-capacity-samples";
const ALLOWANCE_RELEASES: &str = "native-capacity-allowance-releases";
const RETIREMENT_BASELINES: &str = "native-capacity-retirement-baselines";
const PRESSURE_MEASUREMENTS: &str = "native-capacity-measurements";
const HEADROOM_MEASUREMENTS: &str = "native-headroom-measurements";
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
    #[serde(default)]
    pub deduplicated_bytes: Option<u64>,
    pub stamp: PoolStamp,
    #[serde(default)]
    independent_storage_generation: Option<String>,
    #[serde(default)]
    pub observed_free_bytes: Option<u64>,
    #[serde(default)]
    pub retained_quota: HashMap<String, RetainedQuota>,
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

pub(crate) fn has_stage(db: &Db<'_>, attempt: &str) -> Result<bool> {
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

/// Only a reconciled start can use its admission credit to justify early
/// retirement. Older or inconsistent reports keep the quota floor.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ReflinkBacking {
    bytes: u64,
    verified_start: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Model {
    preparations: PreparationCharges,
    basis: Basis,
}

/// What the free and used space of a sample can be compared with.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Basis {
    Exclusive,
    Partitioned(Partition),
    VerifiedPressure {
        free_bytes: u64,
    },
    Reflink {
        reusable_bytes: u64,
        backing: Option<ReflinkBacking>,
        observed_free_bytes: Option<u64>,
    },
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Partition {
    unowned: u64,
    outside: u64,
    usable: u64,
    observed_free_bytes: Option<u64>,
}

impl Model {
    pub(super) fn exclusive(preparations: PreparationCharges) -> Self {
        Self {
            preparations,
            basis: Basis::Exclusive,
        }
    }

    pub(super) fn is_reflink(self) -> bool {
        matches!(self.basis, Basis::Reflink { .. })
    }

    /// Account for staging overlap while checking whether an initial
    /// preparation can fit. This only changes the capacity estimate.
    pub(super) fn with_initial_staging(mut self, bytes: u64, shares_pool: bool) -> Self {
        let target = if shares_pool {
            &mut self.preparations.pool
        } else {
            &mut self.preparations.other
        };
        *target = target.saturating_add(bytes);
        self
    }

    /// Use actual available blocks and assume active grants are already backed.
    /// Controller receipts and pending preparations can overstate future writes.
    pub(super) fn pressure_floor(free_bytes: u64) -> Self {
        Self {
            preparations: PreparationCharges::default(),
            basis: Basis::VerifiedPressure { free_bytes },
        }
    }

    /// Honor durable reservations on a reflink pool, where a rewrite within
    /// quota may allocate new blocks. Use observed free space and let the
    /// caller add just the incoming run's mandatory staging.
    pub(super) fn reflink_pressure_floor(self, free_bytes: u64) -> Option<Self> {
        let Basis::Reflink {
            reusable_bytes,
            backing,
            ..
        } = self.basis
        else {
            return None;
        };
        Some(Self {
            preparations: PreparationCharges::default(),
            basis: Basis::Reflink {
                reusable_bytes,
                backing,
                observed_free_bytes: Some(free_bytes),
            },
        })
    }

    /// Honor active allowances when the controller measured distinct ownership.
    /// A physical-only floor is safer when that attribution is missing.
    pub(super) fn reserve_pressure_floor(self, free_bytes: u64, reflink_verified: bool) -> Self {
        match self.basis {
            Basis::Partitioned(partition) => Self {
                preparations: PreparationCharges::default(),
                basis: Basis::Partitioned(Partition {
                    observed_free_bytes: Some(free_bytes),
                    ..partition
                }),
            },
            _ if reflink_verified => self
                .reflink_pressure_floor(free_bytes)
                .unwrap_or_else(|| Self::pressure_floor(free_bytes)),
            _ => Self::pressure_floor(free_bytes),
        }
    }

    fn with_distinct_usage(
        mut self,
        usage: Option<&ExclusivePoolUsage>,
        node: &Value,
        attempts: &[super::attempts::Attempt],
    ) -> Self {
        let Some(usage) = usage else {
            return self;
        };
        let active = attempts
            .iter()
            .filter(|attempt| attempt.node_id == node["id"] && super::is_active_attempt(attempt))
            .filter(|attempt| usage.matched_attempts.contains(&attempt.id))
            .count();
        if active == 0 || active != usage.matched_attempts.len() {
            // An excluded project without a matching live allowance must
            // stay charged. Wait for the controller's next reconciled sample.
            return self;
        }
        match &mut self.basis {
            Basis::Reflink { backing, .. } => {
                if let Some(sample) = observation(node) {
                    *backing = Some(ReflinkBacking {
                        bytes: usage.backed_bytes(sample.used_bytes, sample.free_bytes),
                        verified_start: false,
                    });
                }
            }
            basis @ Basis::Exclusive => {
                *basis = Basis::Partitioned(Partition {
                    unowned: usage.unowned_pool_bytes,
                    outside: usage.outside_pool_bytes,
                    usable: usage.usable_pool_bytes,
                    observed_free_bytes: None,
                });
            }
            Basis::Partitioned(_) | Basis::VerifiedPressure { .. } => {}
        }
        self
    }

    fn with_reusable_bytes(mut self, bytes: u64) -> Self {
        if let Basis::Reflink { reusable_bytes, .. } = &mut self.basis {
            *reusable_bytes = bytes;
        }
        self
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
        // A successful inventory independently verifies quota enforcement
        // and pool type. Counter drift only invalidates destructive pressure.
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
        incoming: u64,
    ) -> Model {
        let mut model = self.model(node, attempts);
        let reuse = reusable_bytes(&self.reclaimable, node, attempts, sample, run);

        if let Some((backing, basis)) =
            self.bound_by_grants(&mut model, node, attempts, sample, incoming)
        {
            // Never authorize an early retirement from the pool-wide fallback,
            // an unseen reservation or a stale measurement of the resuming run.
            // A zero footprint can also mean the controller found a mount
            // and cannot start this retained generation.
            backing.verified_start = basis.consistent_reads(sample.used_bytes, sample.free_bytes)
                && (reuse > 0 || sample.retained_bytes.get(run).copied().unwrap_or(0) == 0)
                && self.retained_busy_since.is_none()
                && attempts
                    .iter()
                    .filter(|attempt| {
                        attempt.node_id == node["id"] && super::is_active_attempt(attempt)
                    })
                    .all(|attempt| {
                        attempt.created_at < sample.captured_at
                            && basis.matched_attempts.contains(&attempt.id)
                            && self.prepared_work_attempts.contains(&attempt.id)
                            && sample.owned_bytes.contains_key(&attempt.id)
                    });
        }
        model.with_reusable_bytes(reuse)
    }

    /// Growth adds quota to a live grant. It reserves the same new blocks and
    /// inode chunks as a start of that size, and reuses no retained workspace.
    fn growth_model(
        &self,
        node: &Value,
        attempts: &[super::attempts::Attempt],
        sample: &Observation,
        increment: u64,
    ) -> Model {
        let mut model = self.model(node, attempts);
        self.bound_by_grants(&mut model, node, attempts, sample, increment);
        model
    }

    /// Bound new XFS inode chunks by every live grant plus the incoming bytes.
    /// Only a reconciled inventory has this bound. Include every live promise,
    /// even a new reservation absent from the controller sample.
    fn bound_by_grants<'a>(
        &'a self,
        model: &'a mut Model,
        node: &Value,
        attempts: &[super::attempts::Attempt],
        sample: &Observation,
        incoming: u64,
    ) -> Option<(&'a mut ReflinkBacking, &'a ExclusivePoolUsage)> {
        let Basis::Reflink {
            backing: Some(backing),
            ..
        } = &mut model.basis
        else {
            return None;
        };
        let basis = self
            .exclusive_pool_usage
            .as_ref()
            .filter(|_| self.reflink_pool_verified)?;
        backing.bytes = basis.xfs_start_backing(
            sample.used_bytes,
            sample.free_bytes,
            active_bytes(node, attempts).saturating_add(incoming),
        )?;
        Some((backing, basis))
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
    Model {
        preparations: charges,
        basis: if reflink_pool {
            Basis::Reflink {
                reusable_bytes: 0,
                backing: None,
                observed_free_bytes: None,
            }
        } else {
            Basis::Exclusive
        },
    }
}

fn measurement_key(node: &str) -> String {
    format!("{PRESSURE_MEASUREMENTS}:{node}")
}

pub(super) fn request_headroom_measurement(db: &Db<'_>, node: &str, runs: &[String]) -> Result<()> {
    let id = format!("{HEADROOM_MEASUREMENTS}:{node}");
    if let Some(record) = db.get(HEADROOM_MEASUREMENTS, &id)?
        && now().saturating_sub(record["requestedAt"].as_i64().unwrap_or(0))
            < MEASUREMENT_WAIT_MS / 2
        && record["runs"] == json!(runs)
    {
        return Ok(());
    }
    db.put(
        HEADROOM_MEASUREMENTS,
        &json!({
            "id": id,
            "requestedAt": now(),
            "runs": runs,
        }),
    )?;
    Ok(())
}

pub(super) fn growth_reply_without_grants(db: &Db<'_>, node: &str) -> Result<Value> {
    disk_growth_reply(db, node, crate::task_storage::limit_mib(db)?, &[])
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
    // Renew a self scan before the next ~30 s placement retry could cross
    // its lease. A run waiting only for a slot must still yield on expiry.
    let refresh_interval = if resume {
        i64::from(RECLAIMABLE_FRESH_MS)
    } else {
        MEASUREMENT_WAIT_MS / 2
    };
    if previous.is_none_or(|previous| {
        previous
            .runs
            .iter()
            .map(String::as_str)
            .ne(runs.iter().copied())
            || previous.paused_for_account
            || at.saturating_sub(previous.refreshed_at) >= refresh_interval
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

pub(crate) fn native_starts_pending(db: &Db<'_>, node: &str) -> Result<bool> {
    let active = db
        .attempts()?
        .into_iter()
        .filter(|attempt| attempt.node_id == node && super::is_active_attempt(attempt))
        .collect::<Vec<_>>();
    if active.is_empty() {
        return Ok(false);
    }

    let record = db.node_boundary(node)?.unwrap_or_default();
    let pressure = observation(&record)
        .map(|sample| pressure_sample(db, &record, &sample))
        .transpose()?
        .flatten();
    Ok(active.iter().any(|attempt| {
        pressure
            .as_ref()
            .is_none_or(|pressure| !pressure.prepared_work_attempts.contains(&attempt.id))
    }))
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
    stamp: &PoolStamp,
) -> Result<()> {
    let node_id = text(node, "id");
    let id = format!("{PRESSURE_SAMPLES}:{node_id}");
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
        crate::nodes::capacity_release::observe_pressure_release(
            db,
            node_id,
            Some(stamp),
            sample.captured_at,
        )?;
    }
    let retained_busy_since = sample
        .retained_inventory_busy
        .then(|| previous["retainedBusySince"].as_i64().unwrap_or_else(now));
    db.put(
        PRESSURE_SAMPLES,
        &json!({
            "id": id,
            "capturedAt": sample.captured_at,
            "stamp": stamp,
            "independentStorageGeneration": sample.independent_storage_generation.take(),
            "deduplicatedBytes": sample.deduplicated_bytes.take(),
            "observedFreeBytes": sample.observed_free_bytes.take(),
            "retainedQuota": std::mem::take(&mut sample.retained_quota),
            "reclaimable": std::mem::take(&mut sample.reclaimable),
            "measurementEstimates": measurement_estimates,
            "measuringReclaimable": std::mem::take(&mut sample.measuring_reclaimable),
            "canMeasureReclaimable": std::mem::take(&mut sample.can_measure_reclaimable),
            "reflinkPool": std::mem::take(&mut sample.reflink_pool),
            "reflinkPoolVerified": std::mem::take(&mut sample.reflink_pool_verified),
            "exclusivePoolUsage": sample.exclusive_pool_usage.take(),
            "retainedBusySince": retained_busy_since,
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
    sample.deduplicated_bytes = None;
    sample.reclaimable.clear();
    sample.observed_free_bytes = None;
    sample.retained_quota.clear();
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

fn retirement_baseline_key(node: &str) -> String {
    format!("{RETIREMENT_BASELINES}:{node}")
}

pub(crate) fn forget_retirement_baseline(db: &Db<'_>, node: &str) -> Result<()> {
    db.remove(RETIREMENT_BASELINES, &retirement_baseline_key(node))?;
    db.remove(ALLOWANCE_RELEASES, &allowance_release_key(node))
}

fn usable_for_admission(
    db: &Db<'_>,
    node: &str,
    sample: Option<&Observation>,
    pressure: Option<&PressureSample>,
) -> Result<bool> {
    use crate::nodes::capacity_release::{
        ReclaimState, pressure_reclaim_state, usable_capacity_sample,
    };

    let stamp = pressure.map(|pressure| &pressure.stamp);
    let captured_at = sample.map_or(0, |sample| sample.captured_at);
    Ok(usable_capacity_sample(db, node, stamp, captured_at)?
        && match pressure_reclaim_state(db, node, stamp, captured_at)? {
            ReclaimState::Available => true,
            ReclaimState::Waiting(before) | ReclaimState::Failed(before) => {
                before.is_background() || before.same_observation
            }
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

impl AdmissionCapacity<'_> {
    fn growth_step(&self, attempts: &[super::attempts::Attempt], current: u64, step: u64) -> u64 {
        if self.growth_fits(attempts, step * MIB) {
            return step;
        }
        // Small starts should still reach the previous default on a tight pool.
        // Keep the all-or-nothing growth contract above that threshold.
        let remaining = super::placement::defaults()
            .disk_mi_b
            .saturating_sub(current);
        let mut low = 0;
        let mut high = step.min(remaining) / 4;
        while low < high {
            let blocks = low + (high - low).div_ceil(2);
            if self.growth_fits(attempts, blocks * 4 * MIB) {
                low = blocks;
            } else {
                high = blocks - 1;
            }
        }
        low * 4
    }

    /// The pre-retirement budget must use its own usage and inventory.
    /// A later heartbeat can already reflect partially deleted blocks.
    fn growth_fits(&self, attempts: &[super::attempts::Attempt], increment: u64) -> bool {
        let Some((sample, pressure)) = observation(&self.node).zip(self.pressure.as_ref()) else {
            return false;
        };
        let model = pressure.growth_model(&self.node, attempts, &sample, increment);
        shortfall(&self.node, attempts, &sample, increment, increment, model).bytes() == 0
    }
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
    if !native
        || details.is_some() && usable_for_admission(db, id, current.as_ref(), details.as_ref())?
    {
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
            // The tighter bound belongs to one inventory, never a mix of epochs.
            baseline.xfs_start = None;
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
        now()
            .checked_sub(self.captured_at)
            .is_some_and(|age| (0..=30_000).contains(&age))
    }
}

/// Disk-only estimate for an empty start using the same pre-retirement
/// accounting fence as placement. The authorized project seed is still unknown.
fn estimated_starts(
    db: &Db<'_>,
    node: &Value,
    attempts: &[super::attempts::Attempt],
) -> Result<u64> {
    if node["executionReady"] != true
        || node["accepting"] != true
        || node["nativeEnabled"] != true
        || node["revoked"] == true
        || node["pressure"].is_string()
        || node["maintenance"].is_string()
        || node["exclusiveReservation"].is_object()
        || node["runtimeId"] != super::component_runtime()
        || !super::seen_within(node, super::placement::FRESH_HEARTBEAT_MS)
        || crate::nodes::capacity_release::background_disk_deletion(db, text(node, "id"))?
            == Some(crate::nodes::capacity_release::BackgroundDeletion::InFlight)
    {
        return Ok(0);
    }
    let Some(capacity) = admission_capacity(db, node)? else {
        return Ok(0);
    };
    let node = capacity.node.as_ref();
    let Some((sample, pressure)) = observation(node).zip(capacity.pressure) else {
        return Ok(0);
    };
    let slots = node["availableSlots"].as_u64().unwrap_or(0).min(
        node["runtimeSlots"]
            .as_u64()
            .unwrap_or(u64::MAX)
            .saturating_sub(node["occupiedSlots"].as_u64().unwrap_or_default()),
    );
    let mut low = 0;
    let mut high = slots;
    while low < high {
        let count = low + (high - low).div_ceil(2);
        let bytes = count.saturating_mul(super::placement::STANDARD_NATIVE_MIB * MIB);
        let start_model = pressure.admission_model(node, attempts, &sample, "", bytes);
        if admission_shortfall(node, attempts, &sample, "", bytes, false, start_model) == 0 {
            low = count;
        } else {
            high = count - 1;
        }
    }

    Ok(low)
}

/// Current physical capacity and outstanding disk allowances.
pub(super) fn accounting(
    db: &Db<'_>,
    node: &Value,
    attempts: &[super::attempts::Attempt],
) -> Result<Value> {
    let Some(sample) = observation(node) else {
        return Ok(Value::Null);
    };
    let Some(pressure) = pressure_sample(db, node, &sample)? else {
        return Ok(Value::Null);
    };
    let estimated_starts = pressure
        .staging
        .map(|_| estimated_starts(db, node, attempts))
        .transpose()?;
    Ok(json!({
        "estimatedStarts": estimated_starts,
        "deduplicatedBytes": pressure.deduplicated_bytes,
        "capturedAt": sample.captured_at,
        "localBytes": sample.used_bytes,
        "unusedGrantedBytes": unused(attempts, node, &sample).0,
        "hostFreeBytes": pressure.observed_free_bytes.unwrap_or(sample.free_bytes)
    }))
}

/// Logical quota usage, capped per active grant and in aggregate. For
/// admission the caller must also supply an independent physical bound.
fn unused(attempts: &[super::attempts::Attempt], node: &Value, sample: &Observation) -> (u64, u64) {
    unused_with_credit(attempts, node, sample, sample.used_bytes)
}

fn unused_with_credit(
    attempts: &[super::attempts::Attempt],
    node: &Value,
    sample: &Observation,
    credit: u64,
) -> (u64, u64) {
    let mut credit_left = credit.min(sample.used_bytes);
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

#[cfg(test)]
fn fits(
    node: &Value,
    attempts: &[super::attempts::Attempt],
    additional: u64,
    model: Model,
) -> bool {
    observation(node).is_some_and(|sample| {
        shortfall(node, attempts, &sample, additional, additional, model).bytes() == 0
    })
}

fn limit_bytes(node: &Value) -> u64 {
    node["limits"]["diskMiB"]
        .as_u64()
        .unwrap_or(0)
        .saturating_mul(MIB)
}

pub(super) struct DiskDeficit {
    pub budget: u64,
    pub physical: u64,
}

impl DiskDeficit {
    pub(super) fn bytes(&self) -> u64 {
        self.budget.max(self.physical)
    }
}

fn active_bytes(node: &Value, attempts: &[super::attempts::Attempt]) -> u64 {
    attempts
        .iter()
        .filter(|attempt| attempt.node_id == node["id"] && super::is_active_attempt(attempt))
        .map(|attempt| attempt.resources.disk_mi_b.saturating_mul(MIB))
        .fold(0, u64::saturating_add)
}

fn shortfall(
    node: &Value,
    attempts: &[super::attempts::Attempt],
    sample: &Observation,
    additional: u64,
    allowance: u64,
    model: Model,
) -> DiskDeficit {
    let limit = limit_bytes(node);
    let active = || active_bytes(node, attempts);
    let preparations = model.preparations;
    let staging = preparations.pool.saturating_add(preparations.pending_pool);
    let mut free_bytes = sample.free_bytes;
    let (used, physical) = match model.basis {
        Basis::Partitioned(partition) => {
            let incoming = additional.saturating_add(staging);
            let work = partition
                .unowned
                .saturating_add(active())
                .saturating_add(incoming);
            let free_bytes = partition.observed_free_bytes.unwrap_or(free_bytes);
            return DiskDeficit {
                budget: work
                    .saturating_add(partition.outside)
                    .saturating_add(preparations.other)
                    .saturating_add(preparations.pending_other)
                    .saturating_sub(limit),
                physical: work
                    .saturating_sub(partition.usable)
                    .max(incoming.saturating_sub(free_bytes)),
            };
        }
        // A quota counter and the aggregate pool usage are independent reads.
        // If a workload frees and reallocates between reads, subtracting its
        // sampled ownership can also subtract unrelated retained data.
        Basis::Exclusive => (sample.used_bytes, active().saturating_add(additional)),
        Basis::VerifiedPressure { free_bytes: free } => {
            free_bytes = free;
            (sample.used_bytes.max(active()), additional)
        }
        Basis::Reflink {
            backing: Some(backing),
            observed_free_bytes: Some(free),
            ..
        } => {
            free_bytes = free;
            // If even the lower bound (after metadata and CoW costs) exceeds
            // the earlier quota reading, a writer raced the inventory. No
            // reservation-based deletion is justified until a fresh sample.
            let remaining = unused(attempts, node, sample).0;
            let grants = active();
            let charged = grants.saturating_sub(remaining);
            if backing.bytes > charged {
                (sample.used_bytes.max(grants), additional)
            } else if backing.verified_start {
                // A logical charge for shared extents is not physical backing.
                // Use exactly the credit that blocked this start.
                (
                    sample.used_bytes,
                    (grants - backing.bytes).saturating_add(allowance),
                )
            } else {
                // Without a verified start, only pressure that survives full
                // reuse can justify expiry. Admission still charges the peak.
                (
                    sample.used_bytes,
                    remaining.saturating_add(additional.min(allowance)),
                )
            }
        }
        Basis::Reflink {
            backing,
            observed_free_bytes,
            ..
        } => {
            free_bytes = observed_free_bytes.unwrap_or(free_bytes);
            let (remaining, _) =
                unused_with_credit(attempts, node, sample, backing.map_or(0, |b| b.bytes));
            (sample.used_bytes, remaining.saturating_add(allowance))
        }
    };
    let physical = physical.saturating_add(staging);
    DiskDeficit {
        budget: used
            .saturating_add(physical)
            .saturating_add(preparations.other)
            .saturating_add(preparations.pending_other)
            .saturating_sub(limit),
        physical: physical.saturating_sub(free_bytes),
    }
}

/// A stopped conversation can reuse its exclusively owned, currently measured
/// backing. Credit shares the same total-usage cap as active promises.
#[cfg(test)]
fn admission_fits(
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
    admission_deficit(node, attempts, sample, run, allowance, reuse, model).bytes()
}

pub(super) fn admission_deficit(
    node: &Value,
    attempts: &[super::attempts::Attempt],
    sample: &Observation,
    run: &str,
    allowance: u64,
    reuse: bool,
    model: Model,
) -> DiskDeficit {
    let additional = admission_bytes(node, attempts, sample, run, allowance, reuse);
    let physical = match model.basis {
        Basis::Reflink { reusable_bytes, .. } if reuse => allowance.saturating_sub(reusable_bytes),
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
    if !crate::native::policy::node_native(node) {
        return Ok(Value::Null);
    }
    let Ok(mut sample) = serde_json::from_value::<Observation>(body.clone()) else {
        node["diskCapacity"] = Value::Null;
        return growth_reply_without_grants(db, text(node, "id"));
    };
    let Some(stamp) = sample.stamp.take() else {
        node["diskCapacity"] = Value::Null;
        return growth_reply_without_grants(db, text(node, "id"));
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
    if !(0..=30_000).contains(&age)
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
        || sample.reactive_growth_attempts.len() > 4096
        || sample.requests.len() > 4096
        || sample.used_bytes > (1 << 60)
        || sample.free_bytes > (1 << 60)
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
    let reactive = std::mem::take(&mut sample.reactive_growth_attempts);
    let measurement = measurement_key(text(node, "id"));
    if !(sample.measuring_reclaimable
        || sample.can_measure_reclaimable
        || sample.retained_inventory_busy)
        && !has_live_measurement_waiter(db, &measurement)?
    {
        db.remove(PRESSURE_MEASUREMENTS, &measurement)?;
    }
    let mut attempts = db.attempts()?;
    let task_limit_mib = crate::task_storage::limit_mib(db)?;
    save_observation(db, node, &mut sample, &stamp)?;
    let admission = if requests.is_empty() {
        None
    } else {
        admission_capacity(db, node)?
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
        let reactive_recovery = reactive.contains(&attempt.id);
        // A turn that ended while its background job keeps writing still needs
        // ordinary growth before the disk fills, not only recovery afterwards.
        // Such an attempt must still own its held work, checked below.
        let after_turn = run["status"] != "running";
        if attempt.node_id != node["id"]
            || !super::is_active_attempt(attempt)
            || attempt.lease_expires_at.is_none_or(|until| until <= now())
            || checkpoint["runnerId"] != attempt.id
            || checkpoint["nodeId"] != node["id"]
            || node["executionReady"] != true
            || !run["cancelRequestedAt"].is_null()
            || !super::agent_allows(&agent, text(node, "id"))
            || !crate::native::policy::allows(db, &run, node)?
            || (after_turn
                && !crate::worker::held::owns_held_work_for_growth(db, &run, &attempt.id, now())?)
        {
            continue;
        }
        if reactive_recovery || after_turn {
            if !crate::service::covers(&agent, &run["snapshot"]["agent"]) {
                continue;
            }
            if let Err(error) = crate::delegation::authorize_run(db, &run) {
                if matches!(error.status, 403 | 404) {
                    continue;
                }
                return Err(error);
            }
        }
        let current = attempt.resources.disk_mi_b;
        let mut allowance = current;
        if request.current_mi_b == current
            && current < task_limit_mib
            && let Some(capacity) = admission.as_ref()
        {
            let increment = STEP_MIB.min(task_limit_mib - current);
            let extra = capacity.growth_step(&attempts, current, increment);
            if extra > 0 {
                allowance += extra;
                persist_grant(db, &mut attempts[index], allowance)?;
            }
        }
        grants.push(json!({
            "attemptId": request.attempt_id, "allowanceMiB": allowance,
            // This authenticated pre-request value lets a controller reconcile
            // an already committed grant even if the policy was since lowered.
            "previousAllowanceMiB": current,
            "reason": if allowance > request.current_mi_b {
                "granted"
            } else if current >= task_limit_mib {
                "task-limit"
            } else {
                SHARED_CAPACITY
            },
        }));
    }
    disk_growth_reply(db, text(node, "id"), task_limit_mib, &grants)
}

/// Whether running work needs disk that other allowances on its node use.
pub(super) fn refused_shared_growth(reply: &Value) -> bool {
    reply["grants"].as_array().is_some_and(|grants| {
        grants
            .iter()
            .any(|grant| grant["reason"] == SHARED_CAPACITY)
    })
}

fn disk_growth_reply(
    db: &Db<'_>,
    node: &str,
    task_limit_mib: u64,
    grants: &[Value],
) -> Result<Value> {
    let requested = db.get(PRESSURE_MEASUREMENTS, &measurement_key(node))?;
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
    let mut runs: Vec<_> = requests
        .iter()
        .flat_map(|(_, request)| request.runs.iter().map(String::as_str))
        .filter(|run| seen.insert(*run))
        .take(4096)
        .collect();
    // First measurements run before refreshes on the node. Optional scans
    // must not push a queued resume past its proof lifetime.
    let headroom = if runs.is_empty() {
        db.get(
            HEADROOM_MEASUREMENTS,
            &format!("{HEADROOM_MEASUREMENTS}:{node}"),
        )?
        .filter(|record| {
            at.saturating_sub(record["requestedAt"].as_i64().unwrap_or(0)) < MEASUREMENT_WAIT_MS
        })
    } else {
        None
    };
    if let Some(hint) = headroom
        .as_ref()
        .and_then(|record| record["runs"].as_array())
    {
        runs.extend(hint.iter().filter_map(Value::as_str).take(4096));
    }
    Ok(json!({
        "measureReclaimable": !runs.is_empty(),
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

    #[test]
    fn titan_resume_bounds_xfs_inode_growth_by_the_live_and_incoming_grants() {
        let gib = 1024 * MIB;
        let mut node = node();
        node["limits"]["diskMiB"] = (700 * 1024).into();
        let sample = Observation {
            captured_at: now(),
            used_bytes: 637_628_596_711,
            free_bytes: 116_637_937_664,
            owned_bytes: HashMap::from([("one".into(), 81_200_324_608)]),
            retained_bytes: HashMap::from([("resume".into(), 20_368_101_376)]),
            ..Observation::default()
        };
        node["diskCapacity"] = serde_json::to_value(&sample).unwrap();
        let mut pressure: PressureSample = serde_json::from_value(json!({
            "stamp": {"bootId": "test", "bootMs": 1},
            "reflinkPool": true, "reflinkPoolVerified": true,
            "measuringReclaimable": false, "canMeasureReclaimable": true,
            "reclaimable": {"resume": {"bytes": 19_040_858_112_u64, "attemptId": "old"}},
            "preparationBytes": {},
            "exclusivePoolUsage": {
                "matchedAttempts": ["one"], "outsidePoolBytes": 2_916_741_607_u64,
                "usablePoolBytes": 751_349_792_768_u64, "unownedPoolBytes": 745_300_083_000_u64,
            },
        }))
        .unwrap();
        let attempts = [
            crate::attempt_fixture::attempt(&json!({
                "id": "one", "runId": "other", "nodeId": "node", "createdAt": 1,
                "resources": { "diskMiB": 98304 }
            }))
            .unwrap(),
            crate::attempt_fixture::attempt(&json!({
                "id": "old", "runId": "resume", "nodeId": "node",
                "createdAt": 1, "released": true, "releasedAt": 2, "diskMaterialized": true
            }))
            .unwrap(),
        ];
        let deficit = |pressure: &PressureSample, incoming| {
            let model = pressure.admission_model(&node, &attempts, &sample, "resume", incoming);
            admission_deficit(&node, &attempts, &sample, "resume", incoming, true, model)
        };
        let reclamation = |pressure: &PressureSample, incoming| {
            let model = pressure.admission_model(&node, &attempts, &sample, "resume", incoming);
            let floor = model.reflink_pressure_floor(sample.free_bytes).unwrap();
            admission_deficit(&node, &attempts, &sample, "resume", incoming, true, floor)
        };
        pressure.prepared_work_attempts.insert("one".into());
        let legacy = deficit(&pressure, 32 * gib);
        assert_eq!(legacy.budget, 4_407_415_271);
        assert_eq!(legacy.physical, 1_760_157_696);
        assert_eq!(reclamation(&pressure, 32 * gib).bytes(), 0);
        // Keep all non-active projects, allocated and exceptional inodes, and indexes.
        // Model the new report separately from the original Titan sample.
        pressure.exclusive_pool_usage.as_mut().unwrap().xfs_start = Some(XfsStartBudget {
            fixed_bytes: 591_000_000_000,
            pool_bytes: 751_350_841_344,
            inode_bytes: 363_331_584 * 512,
        });
        assert_eq!(deficit(&pressure, 32 * gib).bytes(), 0);
        assert_eq!(reclamation(&pressure, 32 * gib).bytes(), 0);
        let blocked = deficit(&pressure, 40 * gib);
        assert!(blocked.bytes() > 0);
        assert_eq!(reclamation(&pressure, 40 * gib).budget, blocked.budget);
        assert_eq!(reclamation(&pressure, 40 * gib).physical, blocked.physical);

        pressure.prepared_work_attempts.clear();
        assert_eq!(reclamation(&pressure, 40 * gib).bytes(), 0);
        pressure.prepared_work_attempts.insert("one".into());
        pressure.reclaimable.get_mut("resume").unwrap().attempt_id = "superseded".into();
        assert_eq!(reclamation(&pressure, 40 * gib).bytes(), 0);
        // A mounted resume reports the current generation but zero usable bytes.
        pressure.reclaimable.insert(
            "resume".into(),
            ReclaimableFootprint {
                attempt_id: "old".into(),
                bytes: 0,
            },
        );
        assert_eq!(reclamation(&pressure, 40 * gib).bytes(), 0);
        pressure.reclaimable.clear();
        assert!(deficit(&pressure, 32 * gib).bytes() > 0);
        assert_eq!(reclamation(&pressure, 40 * gib).bytes(), 0);
    }

    #[tokio::test]
    async fn background_measurement_hints_yield_to_admission_and_survive_it() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store
            .transaction(|db| {
                let node = "node";
                db.add_run_fixture(
                    &json!({ "id": "queued", "taskId": crate::config::id(), "status": "queued" }),
                )?;
                request_headroom_measurement(db, node, &["background".into()])?;
                assert_eq!(
                    growth_reply_without_grants(db, node)?["reclaimableMeasurementRuns"],
                    json!(["background"])
                );
                assert!(wait_for_measurement(
                    db,
                    node,
                    "queued",
                    false,
                    &["admission"],
                    1
                )?);
                assert_eq!(
                    growth_reply_without_grants(db, node)?["reclaimableMeasurementRuns"],
                    json!(["admission"])
                );
                db.remove(PRESSURE_MEASUREMENTS, &measurement_key(node))?;
                assert_eq!(
                    growth_reply_without_grants(db, node)?["reclaimableMeasurementRuns"],
                    json!(["background"])
                );
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn active_resume_renews_its_scan_without_starving_background_work_after_expiry() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store
            .transaction(|db| {
                let node = "node";
                db.add_run_fixture(&json!({
                    "id": "queued", "taskId": crate::config::id(), "status": "queued",
                }))?;
                wait_for_measurement(db, node, "queued", true, &["queued"], 1)?;
                let key = measurement_key(node);
                let mut record = db.get(PRESSURE_MEASUREMENTS, &key)?.unwrap();
                record["requests"]["resume:queued"]["refreshedAt"] =
                    (now() - MEASUREMENT_WAIT_MS / 2 + 1000).into();
                db.put(PRESSURE_MEASUREMENTS, &record)?;
                request_headroom_measurement(db, node, &["oldest".into()])?;
                assert_eq!(
                    growth_reply_without_grants(db, node)?["reclaimableMeasurementRuns"],
                    json!(["queued"])
                );
                let refreshed_at = now();
                wait_for_measurement(db, node, "queued", true, &["queued"], 1)?;
                let mut record = db.get(PRESSURE_MEASUREMENTS, &key)?.unwrap();
                let timestamp = &mut record["requests"]["resume:queued"]["refreshedAt"];
                assert!(timestamp.as_i64().unwrap() >= refreshed_at);
                *timestamp = (now() - MEASUREMENT_WAIT_MS).into();
                db.put(PRESSURE_MEASUREMENTS, &record)?;
                assert_eq!(
                    growth_reply_without_grants(db, node)?["reclaimableMeasurementRuns"],
                    json!(["oldest"])
                );
                Ok(())
            })
            .await
            .unwrap();
    }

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
                    db.add_run_fixture(&fixture(run))?;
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
                    growth_reply_without_grants(db, node)?["measureReclaimable"],
                    false
                );
                let mut controller = json!({"id": node, "capabilities": {"backend": "native"}});
                let mut sample = json!({
                    "capturedAt": now(), "usedBytes": 64, "freeBytes": 16,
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
                let reply = growth_reply_without_grants(db, node)?;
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
                let reply = growth_reply_without_grants(db, node)?;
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
                    growth_reply_without_grants(db, other)?["reclaimableMeasurementRuns"],
                    json!(["other"])
                );
                assert_eq!(
                    growth_reply_without_grants(db, node)?["reclaimableMeasurementRuns"],
                    reply["reclaimableMeasurementRuns"]
                );

                // An account wait withdraws fresh hints immediately and leaves the admission deadline intact.
                pause_reclamation_measurement_for_account(db, "first")?;
                let reply = growth_reply_without_grants(db, node)?;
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
                    growth_reply_without_grants(db, node)?["reclaimableMeasurementRuns"]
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
                let reply = growth_reply_without_grants(db, node)?;
                assert_eq!(
                    reply["reclaimableMeasurementRuns"],
                    json!(["oldest", "shared"])
                );

                for owner in ["first", "second"] {
                    db.change_run(owner, RunChanges::status(RunStatus::Succeeded))?;
                    let reply = growth_reply_without_grants(db, node)?;
                    let targets = reply["reclaimableMeasurementRuns"].as_array().unwrap();
                    assert!(!targets.contains(&json!("oldest")));
                    assert!(!targets.contains(&json!("own")));
                }
                assert!(wait_for_measurement(db, node, "same", false, &["own"], 1)?);
                db.change_run("same", RunChanges::status(RunStatus::Succeeded))?;
                assert!(wait_for_measurement(
                    db,
                    node,
                    "later",
                    false,
                    &["different"],
                    1
                )?);
                assert_eq!(
                    growth_reply_without_grants(db, node)?["reclaimableMeasurementRuns"],
                    json!(["different"])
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
                db.add_run_fixture(&json!({
                    "id": "run", "taskId": "chat", "status": "queued",
                    "resumeAvailable": true, "chatExecution": { "messageId": "saved-turn" },
                }))?;
                assert!(wait_for_measurement(
                    db,
                    "first",
                    "run",
                    false,
                    &["old"],
                    1
                )?);
                assert_eq!(
                    growth_reply_without_grants(db, "first")?["reclaimableMeasurementRuns"],
                    json!(["old"])
                );
                let mut previous = db.run("run")?.unwrap()[MEASUREMENT_ADMISSION].clone();
                previous["waitUntil"] = 0.into();
                db.update_run_boundary("run", &json!({ (MEASUREMENT_ADMISSION): previous }))?;
                db.change_run(
                    "run",
                    crate::runs::RunChanges::status(crate::run_status::RunStatus::Cancelled),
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
                    growth_reply_without_grants(db, "first")?["reclaimableMeasurementRuns"],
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
                    growth_reply_without_grants(db, "second")?["reclaimableMeasurementRuns"],
                    json!(["new"])
                );
                assert_eq!(
                    growth_reply_without_grants(db, "first")?["reclaimableMeasurementRuns"],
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
                    "capturedAt":now(),"usedBytes":10,"freeBytes":20,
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
                    "capturedAt":now(), "usedBytes":120*gib, "freeBytes":80*gib,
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
        use crate::{node_fixture::DbNodeFixture, nodes::capacity_release as release};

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
                    "capturedAt":now(), "usedBytes":(128 - free_gib) * gib,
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
                Ok(capacity.growth_fits(&[], additional_gib * gib))
            };
            report_free(&mut node, 1, 24, 0)?;
            release::begin_disk_deletion(db, "first", &id, None)?;
            report_free(&mut node, 2, 80, 0)?;
            release::begin_disk_deletion(db, "second", &id, Some("retirement"))?;
            assert!(admits(&node, 16)?);
            assert!(!admits(&node, 32)?);

            release::finish_purge_release(db, "first", &id, Some(&stamp(3)))?;
            report_free(&mut node, 4, 80, 12)?;
            assert!(admits(&node, 8)?);
            assert!(!admits(&node, 16)?);
            release::finish_disk_deletion(db, "second", &id, Some("retirement"), Some(&stamp(5)))?;
            report_free(&mut node, 5, 80, 0)?;
            assert!(!admits(&node, 32)?);
            report_free(&mut node, 6, 80, 0)?;
            assert!(admits(&node, 64)?);

            // Ten GiB of unacknowledged deletion can hide a new four GiB
            // cache allocation in both the raw used and free counters.
            report_free(&mut node, 7, 34, 0)?;
            release::begin_disk_deletion(db, "masked", &id, None)?;
            report(db, &mut node, &json!({
                "capturedAt":now(),"usedBytes":88*gib,"freeBytes":40*gib,
                "ownedBytes":{},"requests":[],"stamp":stamp(8),
                "independentStorageGeneration":crate::config::id(),
            }))?;
            assert!(!admits(&node, 32)?);
            Ok(())
        }).await.unwrap();
    }

    #[tokio::test]
    async fn elastic_growth_preserves_small_pool_capacity() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store.transaction(|db| {
            let gib = 1024 * MIB;
            let id = crate::config::id();
            let mut node = json!({
                "id": id, "capabilities": {"backend": "native"}, "limits": {"diskMiB": 10 * 1024},
            });
            let attempts = [crate::attempt_fixture::attempt(&json!({
                "id": "live", "nodeId": id, "resources": { "diskMiB": 4096 }
            }))?];
            report(db, &mut node, &json!({
                "capturedAt": now(), "usedBytes": gib, "freeBytes": 20 * gib,
                "ownedBytes": {}, "requests": [],
                "stamp": {"bootId": "node", "bootMs": 1},
                "independentStorageGeneration": "",
            }))?;
            let capacity = admission_capacity(db, &node)?.unwrap();
            assert_eq!(capacity.growth_step(&attempts, 4096, STEP_MIB), 5 * 1024);
            Ok(())
        }).await.unwrap();
    }

    #[tokio::test]
    async fn a_live_grant_grows_wherever_a_start_of_the_same_size_fits() {
        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store
            .transaction(|db| {
                let gb = 1_000_000_000_u64;
                let id = crate::config::id();
                let attempts = [("busy", 143_360), ("live", 337_920)]
                    .map(|(name, mib)| {
                        crate::attempt_fixture::attempt(&json!({
                            "id": name, "nodeId": id, "createdAt": 1,
                            "resources": { "diskMiB": mib },
                        }))
                    })
                    .into_iter()
                    .collect::<Result<Vec<_>>>()?;
                // A 700 GiB pool with the default 25 % inode ceiling. Other projects and
                // fixed overhead use 90 GB. Inode chunks for the whole pool could need
                // 149 GB more, but only 125 GB for the 505 GB granted here.
                let (pool, inodes) = (751_350_841_344_u64, 186_025_771_008_u64);
                let capacity = |owned: [u64; 2], verified: bool, start: bool| {
                    let free = 400 * gb;
                    let mut node = json!({
                        "id": id, "capabilities": {"backend": "native"},
                        "limits": {"diskMiB": 700 * 1024},
                    });
                    let mut usage = json!({
                        "matchedAttempts": ["busy", "live"], "outsidePoolBytes": 0,
                        "usablePoolBytes": pool, "unownedPoolBytes": 239 * gb,
                    });
                    if start {
                        usage["xfsStart"] = json!({
                            "fixedBytes": 90 * gb, "poolBytes": pool, "inodeBytes": inodes,
                        });
                    }
                    report(
                        db,
                        &mut node,
                        &json!({
                            "capturedAt": now(), "usedBytes": pool - free, "freeBytes": free,
                            "ownedBytes": {"busy": owned[0] * gb, "live": owned[1] * gb}, "requests": [],
                            "stamp": {"bootId": "node", "bootMs": 1},
                            "independentStorageGeneration": "", "reflinkPool": true,
                            "reflinkPoolVerified": verified, "exclusivePoolUsage": usage,
                        }),
                    )?;
                    Ok::<_, crate::error::Error>(node)
                };
                let step = |node: &Value, attempts: &[_]| {
                    let capacity = admission_capacity(db, node)?.unwrap();
                    Ok::<_, crate::error::Error>(capacity.growth_step(
                        attempts,
                        attempts[1].resources.disk_mi_b,
                        STEP_MIB,
                    ))
                };
                let start_fits = |node: &Value, attempts: &[_], mib: u64| {
                    let capacity = admission_capacity(db, node)?.unwrap();
                    let sample = observation(node).unwrap();
                    let bytes = mib * MIB;
                    let model = capacity
                        .pressure
                        .unwrap()
                        .admission_model(node, attempts, &sample, "", bytes);
                    let short =
                        admission_shortfall(node, attempts, &sample, "", bytes, false, model);
                    Ok::<_, crate::error::Error>(short == 0)
                };

                let owned = [90, 140];
                let node = capacity(owned, true, true)?;
                assert!(start_fits(&node, &attempts, STEP_MIB)?);
                assert_eq!(step(&node, &attempts)?, STEP_MIB);

                // Every granted step is a promise that the next one must respect.
                let mut grown = attempts.clone();
                let mut steps = 0;
                while step(&node, &grown)? == STEP_MIB {
                    assert!(start_fits(&node, &grown, STEP_MIB)?);
                    grown[1].resources.disk_mi_b += STEP_MIB;
                    steps += 1;
                }
                assert_eq!(steps, 2);
                assert!(!start_fits(&node, &grown, STEP_MIB)?);

                // A small grant takes the largest part of its step that a start could.
                let mut small = attempts.clone();
                small[0].resources.disk_mi_b = 500_000;
                small[1].resources.disk_mi_b = 4096;
                let node = capacity([226, 4], true, true)?;
                let partial = step(&node, &small)?;
                assert!((1..STEP_MIB).contains(&partial), "{partial}");
                assert!(start_fits(&node, &small, partial)?);
                assert!(!start_fits(&node, &small, partial + 4)?);

                // Reports without a verified split keep the pool-wide bound.
                assert_eq!(step(&capacity(owned, true, false)?, &attempts)?, 0);
                assert_eq!(step(&capacity(owned, false, true)?, &attempts)?, 0);
                Ok(())
            })
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn partial_deletion_keeps_reflink_credit_on_the_pre_delete_budget() {
        use crate::{node_fixture::DbNodeFixture, nodes::capacity_release as release};

        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store.transaction(|db| {
            let gib = 1024 * MIB;
            let id = crate::config::id();
            let mut node = json!({
                "id": id, "capabilities": {"backend": "native"}, "limits": {"diskMiB": 100 * 1024},
            });
            let attempts = [crate::attempt_fixture::attempt(&json!({
                "id": "live", "nodeId": id, "resources": { "diskMiB": 40 * 1024 }
            }))?];
            for (boot_ms, used) in [(1, 70), (2, 40)] {
                report(db, &mut node, &json!({
                    "capturedAt": now(), "usedBytes": used * gib, "freeBytes": (100 - used) * gib,
                    "ownedBytes": {"live": 30 * gib}, "requests": [],
                    "stamp": {"bootId": "node", "bootMs": boot_ms},
                    "independentStorageGeneration": "", "reflinkPool": true, "reflinkPoolVerified": true,
                    "exclusivePoolUsage": {
                        "matchedAttempts": ["live"], "usablePoolBytes": 100 * gib,
                        "unownedPoolBytes": (used - 30) * gib, "outsidePoolBytes": 0
                    }
                }))?;
                db.put_node_fixture(&node)?;
                if boot_ms == 1 {
                    release::begin_disk_deletion(db, "victim", &id, None)?;
                }
                let capacity = admission_capacity(db, &node)?.unwrap();
                assert!(capacity.growth_fits(&attempts, 8 * gib));
                assert!(!capacity.growth_fits(&attempts, 21 * gib));
                let mut visible = node.clone();
                visible["nativeEnabled"] = true.into();
                visible["runtimeId"] = super::super::component_runtime().into();
                visible["executionReady"] = true.into();
                visible["accepting"] = true.into();
                visible["availableSlots"] = 8.into();
                visible["lastSeen"] = now().into();
                assert!(estimated_starts(db, &visible, &attempts)? <= 2);
            }
            Ok(())
        }).await.unwrap();
    }

    #[tokio::test]
    async fn releasing_an_active_grant_fences_the_pre_delete_budget() {
        use crate::{
            attempt_fixture::DbAttemptFixture, node_fixture::DbNodeFixture,
            nodes::capacity_release as release,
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
                    "capturedAt":now(),"usedBytes":(128 - free) * gib,"freeBytes":free * gib,
                    "ownedBytes":{},"requests":[],"stamp":stamp(boot_ms),"independentStorageGeneration":"",
                    "allowanceReleaseAck":release_ack,
                }))?;
                db.put_node_fixture(node)?;
                Ok::<_, crate::error::Error>(())
            };
            report_free(&mut node, 1, 34, None)?;
            release::begin_disk_deletion(db, "old", &id, None)?;
            assert!(admission_capacity(db, &node)?.is_some());
            super::super::placement::release_in(db, &peer)?;
            assert!(admission_capacity(db, &node)?.is_none());
            // Six GiB were written by the now-retained peer, and a partial
            // ten GiB unlink disguises them in both aggregate counters.
            report_free(&mut node, 2, 38, None)?;
            assert!(admission_capacity(db, &node)?.is_none());
            release::finish_purge_release(db, "old", &id, Some(&stamp(3)))?;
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
        use crate::{node_fixture::DbNodeFixture, nodes::capacity_release as release};

        let directory = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(directory.path()).unwrap();
        store
            .transaction(|db| {
                let at = now() - 5000;
                let stamp = |boot_ms| PoolStamp {
                    boot_id: "node".into(),
                    boot_ms,
                };
                for previously_reported in [false, true] {
                    let id = crate::config::id();
                    let mut node = json!({"id":id, "capabilities":{"backend":"native"}});
                    db.put_node_fixture(&node)?;
                    let report_sample =
                        |node: &mut Value, boot_ms, ack: Option<AllowanceReleaseAck>| {
                            report(
                                db,
                                node,
                                &json!({
                                    "capturedAt":at + 2000, "usedBytes":1, "freeBytes":2,
                                    "ownedBytes":{}, "requests":[], "stamp":stamp(boot_ms),
                                    "independentStorageGeneration":"", "allowanceReleaseAck":ack,
                                }),
                            )
                        };
                    if previously_reported {
                        report_sample(&mut node, 1, None)?;
                    }
                    release::finish_purge_release(db, "old", &id, Some(&stamp(2)))?;
                    note_reservation_release(db, &id)?;
                    let epoch = allowance_release_epoch(db, &id)?.unwrap();
                    let current = AllowanceReleaseAck {
                        epoch: epoch.clone(),
                        seen_at: stamp(4),
                    };
                    let old = AllowanceReleaseAck {
                        epoch: crate::config::id(),
                        seen_at: stamp(4),
                    };
                    let other_boot = AllowanceReleaseAck {
                        epoch,
                        seen_at: PoolStamp {
                            boot_id: "old-boot".into(),
                            boot_ms: 4,
                        },
                    };
                    for (boot_ms, ack) in [
                        (3, None),
                        (4, Some(current.clone())),
                        (5, Some(old)),
                        (6, Some(other_boot)),
                    ] {
                        report_sample(&mut node, boot_ms, ack)?;
                        assert!(!release::usable_capacity_sample(
                            db,
                            &id,
                            Some(&stamp(boot_ms)),
                            at + 2000
                        )?);
                    }
                    report_sample(&mut node, 7, Some(current))?;
                    assert!(release::usable_capacity_sample(
                        db,
                        &id,
                        Some(&stamp(7)),
                        at + 2000
                    )?);
                }
                Ok(())
            })
            .await
            .unwrap();
    }

    fn node() -> Value {
        json!({
            "id": "node", "limits": { "diskMiB": 102400 },
            "capabilities": { "diskTotalMiB": 102400 },
            "diskCapacity": { "capturedAt": now(), "usedBytes": 20 * 1024 * MIB,
                "freeBytes": 80 * 1024 * MIB, "ownedBytes": { "one": 10 * 1024 * MIB }, "requests": [] },
        })
    }

    #[test]
    fn titan_reflink_admits_32_gib_with_75_gb_still_promised() {
        let mut node = node();
        node["limits"]["diskMiB"] = (512 * 1024).into();
        node["capabilities"]["diskTotalMiB"] = (512 * 1024).into();
        let mut sample = Observation {
            captured_at: now(),
            used_bytes: 293_000_000_000,
            free_bytes: 258_000_000_000,
            observed_free_bytes: Some(258_000_000_000),
            reflink_pool: true,
            reflink_pool_verified: true,
            ..Observation::default()
        };
        let attempts = [
            ("493ea39b", 32768, 25),
            ("49ad17e7", 81920, 66),
            ("553b5ce2", 40960, 30),
            ("6cc1f58e", 40960, 30),
            ("acb4601c", 57344, 40),
        ]
        .map(|(id, grant, gb)| {
            sample.owned_bytes.insert(id.into(), gb * 1_000_000_000u64);
            crate::attempt_fixture::attempt(&json!({
                "id": id, "nodeId": "node", "resources": { "diskMiB": grant }
            }))
            .unwrap()
        });
        node["diskCapacity"] = serde_json::to_value(&sample).unwrap();
        let fallback = model(
            true,
            &HashMap::new(),
            PreparationCharges::default(),
            &node,
            &attempts,
        );
        let deficit = |model| {
            admission_shortfall(
                &node,
                &attempts,
                &sample,
                "waiting",
                32768 * MIB,
                false,
                model,
            )
        };
        assert_eq!(unused(&attempts, &node, &sample).0, 75_287_972_352);
        // The original report alone cannot distinguish a fully shared clone.
        assert_eq!(deficit(fallback), 43_891_896_832);
        let mut basis = ExclusivePoolUsage {
            xfs_start: None,
            matched_attempts: sample.owned_bytes.keys().cloned().collect(),
            // Includes an allowance for indexes and future inode chunks.
            unowned_pool_bytes: 238_000_000_000,
            outside_pool_bytes: 2_000_000_000,
            usable_pool_bytes: 512 * 1024 * MIB,
        };
        let measured = |basis: &ExclusivePoolUsage| {
            fallback.with_distinct_usage(Some(basis), &node, &attempts)
        };
        assert_eq!(deficit(measured(&basis)), 0);
        // Non-active projects and metadata can consume nearly all the
        // physical blocks while quotas still report 191 GB.
        basis.unowned_pool_bytes = 270_000_000_000;
        assert!(deficit(measured(&basis)) > 0);
        basis.unowned_pool_bytes = 238_000_000_000;
        basis.matched_attempts.insert("released".into());
        assert!(measured(&basis) == fallback);
    }

    #[test]
    fn reflink_credit_survives_neither_a_free_between_reads_nor_independent_staging() {
        let gib = 1024 * MIB;
        let mut node = node();
        node["limits"]["diskMiB"] = (100 * 1024).into();
        let attempts = [crate::attempt_fixture::attempt(&json!({
            "id": "one", "nodeId": "node", "resources": { "diskMiB": 40 * 1024 }
        }))
        .unwrap()];
        let basis = ExclusivePoolUsage {
            xfs_start: None,
            matched_attempts: HashSet::from(["one".into()]),
            unowned_pool_bytes: 30 * gib,
            outside_pool_bytes: 0,
            usable_pool_bytes: 100 * gib,
        };
        let conservative = model(
            true,
            &HashMap::new(),
            PreparationCharges::default(),
            &node,
            &attempts,
        );
        node["diskCapacity"]["ownedBytes"] = json!({"one": 40 * gib});
        for (used, free) in [(70, 70), (30, 30)] {
            node["diskCapacity"]["usedBytes"] = (used * gib).into();
            node["diskCapacity"]["freeBytes"] = (free * gib).into();
            let measured = conservative.with_distinct_usage(Some(&basis), &node, &attempts);
            assert!(!fits(&node, &attempts, 30 * gib, measured));
        }
        node["diskCapacity"]["usedBytes"] = (60 * gib).into();
        node["diskCapacity"]["freeBytes"] = (40 * gib).into();
        let measured = conservative.with_distinct_usage(Some(&basis), &node, &attempts);
        assert!(fits(&node, &attempts, 30 * gib, measured));
        assert!(!fits(&node, &attempts, 30 * gib + 1, measured));
        for shared in [true, false] {
            assert!(!fits(
                &node,
                &attempts,
                30 * gib,
                measured.with_initial_staging(1, shared)
            ));
        }
        assert!(fits(
            &node,
            &attempts,
            31 * gib,
            measured.reserve_pressure_floor(40 * gib, true)
        ));
    }

    #[test]
    fn reconciled_reflink_pressure_preserves_an_empty_active_grant() {
        let gib = 1024 * MIB;
        let mut node = node();
        node["limits"]["diskMiB"] = (128 * 1024).into();
        node["diskCapacity"]["usedBytes"] = (80 * gib).into();
        node["diskCapacity"]["freeBytes"] = (48 * gib).into();
        node["diskCapacity"]["ownedBytes"] = json!({"one": 0});
        let attempts = [crate::attempt_fixture::attempt(&json!({
            "id": "one", "nodeId": "node", "resources": { "diskMiB": 32 * 1024 }
        }))
        .unwrap()];
        let basis = ExclusivePoolUsage {
            xfs_start: None,
            matched_attempts: HashSet::from(["one".into()]),
            unowned_pool_bytes: 80 * gib,
            outside_pool_bytes: 0,
            usable_pool_bytes: 128 * gib,
        };
        let model = model(
            true,
            &HashMap::new(),
            PreparationCharges::default(),
            &node,
            &attempts,
        )
        .with_distinct_usage(Some(&basis), &node, &attempts);
        let sample = observation(&node).unwrap();
        let proof = model.reserve_pressure_floor(sample.free_bytes, true);
        assert_eq!(
            admission_shortfall(&node, &attempts, &sample, "waiting", 32 * gib, false, proof),
            16 * gib
        );
    }

    #[test]
    fn late_writes_cannot_trigger_expiry_against_an_earlier_empty_quota() {
        let gib = 1024 * MIB;
        let mut node = node();
        node["limits"]["diskMiB"] = (128 * 1024).into();
        node["diskCapacity"]["usedBytes"] = (85 * gib).into();
        node["diskCapacity"]["freeBytes"] = (43 * gib).into();
        node["diskCapacity"]["ownedBytes"] = json!({"one": 0});
        let attempts = [crate::attempt_fixture::attempt(&json!({
            "id": "one", "nodeId": "node", "resources": { "diskMiB": 32 * 1024 }
        }))
        .unwrap()];
        let basis = ExclusivePoolUsage {
            xfs_start: None,
            matched_attempts: HashSet::from(["one".into()]),
            unowned_pool_bytes: 67 * gib, // Includes 7 GiB of conservative overhead.
            outside_pool_bytes: 0,
            usable_pool_bytes: 128 * gib,
        };
        let model = model(
            true,
            &HashMap::new(),
            PreparationCharges::default(),
            &node,
            &attempts,
        )
        .with_distinct_usage(Some(&basis), &node, &attempts);
        assert!(!fits(&node, &attempts, 32 * gib, model));
        assert!(fits(
            &node,
            &attempts,
            32 * gib,
            model.reserve_pressure_floor(43 * gib, true)
        ));
    }

    #[test]
    fn transient_allocations_during_either_pool_read_withhold_reservation_pressure() {
        let gib = 1024 * MIB;
        let basis = ExclusivePoolUsage {
            xfs_start: None,
            matched_attempts: HashSet::from(["one".into()]),
            unowned_pool_bytes: 80 * gib,
            outside_pool_bytes: 2 * gib,
            usable_pool_bytes: 128 * gib,
        };
        assert!(basis.consistent_reads(63 * gib, 67 * gib));
        for (used, free) in [(83, 67), (63, 47)] {
            assert!(!basis.consistent_reads(used * gib, free * gib));
        }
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
        let model = Model::exclusive(PreparationCharges::default());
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
            xfs_start: None,
            matched_attempts: HashSet::from(["one".into()]),
        };
        let conservative = Model::exclusive(PreparationCharges::default());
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
        let budget = Model::exclusive(PreparationCharges {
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
            Model::exclusive(PreparationCharges::default())
        ));
        assert!(admission_fits(
            &node,
            &[],
            "resuming",
            32_768 * MIB,
            true,
            Model::exclusive(PreparationCharges::default())
        ));
        assert!(!admission_fits(
            &node,
            &[],
            "resuming",
            32_768 * MIB,
            true,
            Model {
                preparations: PreparationCharges::default(),
                basis: Basis::Reflink {
                    reusable_bytes: 0,
                    backing: None,
                    observed_free_bytes: None,
                },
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
        let reflink = Model {
            preparations: PreparationCharges::default(),
            basis: Basis::Reflink {
                reusable_bytes: credit,
                backing: None,
                observed_free_bytes: None,
            },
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
            Model::exclusive(PreparationCharges::default())
        ));
        assert!(!admission_fits(
            &node,
            &[],
            "resuming",
            32_768 * MIB,
            false,
            Model::exclusive(PreparationCharges::default())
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
            Model::exclusive(PreparationCharges::default())
        ));
    }

    #[tokio::test]
    async fn missing_report_withholds_native_admission() {
        let root = tempfile::tempdir().unwrap();
        let store = crate::store::Store::open(root.path()).unwrap();
        store
            .transaction(|db| {
                let mut node = node();
                node["capabilities"]["backend"] = "native".into();
                let reply = report(db, &mut node, &Value::Null)?;
                assert_eq!(reply["grants"], json!([]));
                assert!(admission_capacity(db, &node)?.is_none());
                assert!(!fits(
                    &node,
                    &[],
                    MIB,
                    Model::exclusive(PreparationCharges::default())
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
            Model::exclusive(PreparationCharges::default())
        ));
        attempts[0].released = true;
        assert!(fits(
            &node,
            &attempts,
            32 * 1024 * MIB,
            Model::exclusive(PreparationCharges::default())
        ));
    }
}
