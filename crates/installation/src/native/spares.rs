//! Bounded, account-free native environments. Only a verified base enters a
//! spare, and the conversation's ordinary ownership lease fences adoption.
//!
//! Selection, withdrawal and claims happen under the storage gate. Cloning and
//! deleting trees do not: a builder owns its spare through a lock beside the
//! control records, and a disk reservation keeps the copy visible to admission.
use super::{
    atomic_write,
    bases::{Bases, Ready},
    directory, disk, quota, workspace,
};
#[cfg(not(target_os = "linux"))]
use crate::linux_abi as libc;
use crate::{
    error::{Error, Result},
    skills::private_dir,
    storage::policy::Policy,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    os::unix::fs::MetadataExt,
    path::{Path, PathBuf},
};
use tokio_util::sync::CancellationToken;

/// Spares are a convenience: together they may take this share of the room
/// left beyond every active grant, and they are the first thing to go.
pub(crate) const ROOM_SHARE: u64 = 4;
const OWNER: &str = "spare-owner.lock";
const READY: &str = "spare-ready";
const BASE_PIN: &str = "spare-base.pin";
const SHARED: &str = "spare-shared-bytes";
pub(super) const CLAIM: &str = "base-spare-claim.json";
pub(super) const ADOPTED_BY: &str = "spare-adopted-by";

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Spare {
    run: String,
    key: String,
    /// Project and archive hashes, as in the base.
    #[serde(default)]
    pub(super) projects: Vec<(String, String)>,
    #[serde(default)]
    disk_mib: u64,
    /// The quota charge: every byte the clone could own after diverging.
    #[serde(default)]
    bytes: u64,
}

impl Spare {
    fn new(ready: &Ready) -> Self {
        Self {
            run: crate::config::id(),
            key: ready.key.clone(),
            projects: ready.projects().to_vec(),
            disk_mib: ready.disk_mib(),
            bytes: ready.metadata_bytes,
        }
    }

    fn same_projects(&self, projects: &[(String, String)]) -> bool {
        self.projects.len() == projects.len()
            && self
                .projects
                .iter()
                .zip(projects)
                .all(|((left, _), (right, _))| left == right)
    }
}

/// Why a first start did or did not receive a prepared environment.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum SpareUse {
    Hit,
    NoSpare,
    RevisionMismatch,
    DiskSizeMismatch,
    /// An earlier start took it and its replacement is not ready.
    Claimed,
}

/// An unclaimed spare nobody can select any more. Its files can be deleted
/// without the storage gate; a crash leaves them to startup.
pub(super) struct Withdrawn {
    spare: Spare,
    _owner: Option<crate::file_lock::Guard>,
}

pub(super) struct Building {
    spare: Spare,
    required: u64,
    reservation: disk::Preparation,
    /// Runs the step that shares a lock with foreground starts.
    foreground: tokio::runtime::Handle,
    _owner: crate::file_lock::Guard,
    _writing: crate::file_lock::Guard,
}

pub(super) enum Admission {
    Admitted(Box<Building>),
    /// Lower-ranked spares to delete before asking again.
    Evicted(Vec<Withdrawn>),
    Present,
    Refused,
}

#[derive(Serialize, Deserialize)]
struct Claim {
    spare: Spare,
    project: u32,
    filesystem: Vec<u8>,
    inode: u64,
}

impl Claim {
    fn prepare(state: &Path, spare: Spare) -> Result<Self> {
        let workload = workspace::workload(state, &spare.run)?;
        let file = std::fs::File::open(&workload)?;
        Ok(Self {
            project: quota::owned_project(&workload, &file)?,
            filesystem: quota::pool_identity(&file)?,
            inode: file.metadata()?.ino(),
            spare,
        })
    }

    fn check(&self, path: &Path) -> Result<()> {
        let file = std::fs::File::open(path)?;
        if self.inode != file.metadata()?.ino()
            || self.project != quota::project_io(&file)?
            || self.filesystem != quota::pool_identity(&file)?
        {
            return Err(Error::conflict("Claimed native spare has been replaced."));
        }
        Ok(())
    }
}

fn index(state: &Path) -> PathBuf {
    state.join("native-base-spares")
}

fn files(state: &Path) -> Result<Vec<Spare>> {
    let entries = match std::fs::read_dir(index(state)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut spares = Vec::new();
    for file in entries {
        let file = file?;
        let name = file.file_name();
        let Some(run) = name
            .to_str()
            .filter(|run| crate::validation::uuid(run).is_ok())
        else {
            continue;
        };
        let record = match std::fs::read(file.path()) {
            Ok(record) => record,
            // A builder can delete its own spare without the storage gate.
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        let spare: Spare = serde_json::from_slice(&record)?;
        if spare.run != run {
            return Err(Error::conflict(
                "Native spare index contains the wrong identity.",
            ));
        }
        spares.push(spare);
    }
    Ok(spares)
}

async fn remove_file(path: &Path) -> Result<()> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

async fn forget(state: &Path, spare: &Spare) -> Result<()> {
    // Stop advertising the old owner before deleting its control files. If a
    // claim already moved the project, startup must never try to retire it
    // through the old owner after finding a partially removed source receipt.
    let index = index(state);
    remove_file(&index.join(&spare.run)).await?;
    tokio::fs::File::open(index).await?.sync_all().await?;
    let control = workspace::directory(state, &spare.run)?;
    let mut removed = tokio::fs::remove_dir_all(&control).await;
    if removed
        .as_ref()
        .is_err_and(|error| error.kind() == std::io::ErrorKind::DirectoryNotEmpty)
    {
        // A usage sample can create a lock file here while it is removed.
        removed = tokio::fs::remove_dir_all(&control).await;
    }
    match removed {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    tokio::fs::File::open(state.join("native"))
        .await?
        .sync_all()
        .await?;
    Ok(())
}

async fn retire(state: &Path, spare: &Spare) -> Result<()> {
    let control = workspace::directory(state, &spare.run)?;
    if control.exists() {
        quota::retire(&control).await?;
    } else if workspace::workload(state, &spare.run)?.try_exists()? {
        return Err(Error::conflict(
            "Native spare still holds a workload after its quota control record was lost.",
        ));
    }
    forget(state, spare).await
}

/// Caller holds the storage gate. Returns nothing for a spare that a claim or
/// a builder owns.
fn withdraw(state: &Path, spare: &Spare) -> Result<Option<Withdrawn>> {
    let control = workspace::directory(state, &spare.run)?;
    if control.join(ADOPTED_BY).exists() {
        return Ok(None);
    }

    // An interrupted preparation can leave an index entry without its directory.
    if !control.exists() {
        return Ok(Some(Withdrawn {
            spare: spare.clone(),
            _owner: None,
        }));
    }
    let owner = match crate::file_lock::exclusive(
        &control.join(OWNER),
        "Native spare is being prepared.",
    ) {
        Ok(owner) => owner,
        Err(error) if error.is_conflict() => return Ok(None),
        Err(error) => return Err(error),
    };
    match std::fs::remove_file(control.join(READY)) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    Ok(Some(Withdrawn {
        spare: spare.clone(),
        _owner: Some(owner),
    }))
}

/// One failure does not keep the others. What remains is no longer ready, so
/// the next room check withdraws and deletes it again.
pub(super) async fn delete(state: &Path, withdrawn: Vec<Withdrawn>) -> Result<()> {
    let mut result = Ok(());
    for entry in withdrawn {
        let retired = retire(state, &entry.spare).await;
        result = result.and(retired);
    }
    result
}

/// Caller holds the storage gate.
pub(super) fn withdraw_where(
    state: &Path,
    mut selected: impl FnMut(&Spare) -> bool,
) -> Result<Vec<Withdrawn>> {
    let mut withdrawn = Vec::new();
    for spare in files(state)? {
        if selected(&spare) {
            withdrawn.extend(withdraw(state, &spare)?);
        }
    }
    Ok(withdrawn)
}

pub(super) fn any_where(state: &Path, selected: impl FnMut(&Spare) -> bool) -> Result<bool> {
    Ok(files(state)?.iter().any(selected))
}

pub(super) fn any(state: &Path) -> Result<bool> {
    any_where(state, |_| true)
}

/// What a failed or interrupted removal left behind. A running builder's spare
/// looks the same until `withdraw` finds its owner.
fn is_unfinished(state: &Path, spare: &Spare) -> Result<bool> {
    let control = workspace::directory(state, &spare.run)?;
    Ok(!control.join(ADOPTED_BY).exists() && !control.join(READY).exists())
}

pub(super) fn any_unfinished(state: &Path) -> Result<bool> {
    for spare in files(state)? {
        if is_unfinished(state, &spare)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Caller holds the storage gate. Withdraw unfinished spares, then ready ones
/// in `order` until the rest hold no more than `room`.
pub(super) fn withdraw_excess(
    state: &Path,
    room: u64,
    order: impl Fn(&Spare) -> u64,
) -> Result<Vec<Withdrawn>> {
    let mut withdrawn = Vec::new();
    let mut existing = Vec::new();
    for spare in files(state)? {
        if is_unfinished(state, &spare)? {
            withdrawn.extend(withdraw(state, &spare)?);
        } else {
            existing.push(spare);
        }
    }
    existing.sort_by_key(|spare| order(spare));
    let mut held = existing
        .iter()
        .fold(0u64, |total, spare| total.saturating_add(spare.bytes));
    for spare in existing {
        if held <= room {
            break;
        }
        if let Some(entry) = withdraw(state, &spare)? {
            held = held.saturating_sub(spare.bytes);
            withdrawn.push(entry);
        }
    }
    Ok(withdrawn)
}

/// Caller holds the storage gate. Withdraw spares in `order` until they free
/// `needed` bytes. None leaves when the `other` reclaimable bytes are enough
/// where spares are not, nor when both together would leave the operation
/// refused.
pub(super) fn withdraw_covering(
    state: &Path,
    needed: u64,
    other: u64,
    keep: Option<&str>,
    order: impl Fn(&Spare) -> u64,
) -> Result<Vec<Withdrawn>> {
    let mut candidates = Vec::new();
    for spare in files(state)? {
        let claimed = workspace::directory(state, &spare.run)?.join(ADOPTED_BY);
        if keep != Some(spare.key.as_str()) && !claimed.exists() {
            candidates.push((own_bytes(state, &spare)?, spare));
        }
    }
    let own = candidates
        .iter()
        .fold(0u64, |total, (bytes, _)| total.saturating_add(*bytes));
    if own < needed && (other >= needed || own.saturating_add(other) < needed) {
        return Ok(Vec::new());
    }

    candidates.sort_by_key(|(_, spare)| order(spare));
    let mut freed = 0u64;
    let mut withdrawn = Vec::new();
    for (bytes, spare) in candidates {
        if freed >= needed {
            break;
        }
        if let Some(entry) = withdraw(state, &spare)? {
            freed = freed.saturating_add(bytes);
            withdrawn.push(entry);
        }
    }
    Ok(withdrawn)
}

/// The caller measures space again, so a spare whose files could not be deleted
/// yet does not fail its operation. Returns whether any spare left.
pub(super) async fn discard(state: &Path, withdrawn: Vec<Withdrawn>) -> bool {
    let mut removed = false;
    for entry in withdrawn {
        match retire(state, &entry.spare).await {
            Ok(()) => removed = true,
            Err(error) => {
                tracing::warn!(status = error.status, message = %error.message, "Prepared native environment deletion will be retried");
            }
        }
    }
    removed
}

/// Caller holds the storage gate. A running builder keeps its own spare.
pub(super) async fn discard_unclaimed(state: &Path) -> Result<bool> {
    let withdrawn = withdraw_where(state, |_| true)?;
    Ok(discard(state, withdrawn).await)
}

/// Caller holds the storage gate.
pub(super) fn withdraw_for_base(state: &Path, key: &str) -> Result<Vec<Withdrawn>> {
    withdraw_where(state, |spare| spare.key == key)
}

fn is_ready(state: &Path, spare: &Spare) -> Result<bool> {
    let source = workspace::directory(state, &spare.run)?;
    Ok(!source.join(ADOPTED_BY).exists()
        && std::fs::read_to_string(source.join(READY)).is_ok_and(|ready| ready == spare.key))
}

fn ready(state: &Path, key: &str) -> Result<Option<Spare>> {
    for spare in files(state)?.into_iter().filter(|spare| spare.key == key) {
        if is_ready(state, &spare)? {
            return Ok(Some(spare));
        }
    }
    Ok(None)
}

pub(super) fn is_prepared(state: &Path, key: &str) -> Result<bool> {
    Ok(ready(state, key)?.is_some())
}

#[cfg(test)]
pub(super) fn ready_inode(state: &Path, key: &str) -> Result<Option<u64>> {
    ready(state, key)?
        .map(|spare| {
            let workload = workspace::workload(state, &spare.run)?;
            Ok(std::fs::metadata(workload)?.ino())
        })
        .transpose()
}

/// Spares for the same projects that the prepared `current` base replaces.
pub(super) fn superseded(spare: &Spare, current: &Ready) -> bool {
    spare.key != current.key && spare.same_projects(current.projects())
}

/// Explain a first start that found no spare for its own base.
pub(super) fn miss(state: &Path, projects: &[(String, String)]) -> Result<SpareUse> {
    let mut outcome = SpareUse::NoSpare;
    for spare in files(state)? {
        if !spare.same_projects(projects) || !is_ready(state, &spare)? {
            continue;
        }
        if spare.projects == projects {
            return Ok(SpareUse::DiskSizeMismatch);
        }
        outcome = SpareUse::RevisionMismatch;
    }
    Ok(outcome)
}

/// Only block-sharing clones are cheap enough to prepare speculatively.
pub(super) fn supported(state: &Path) -> Result<bool> {
    let pool = std::fs::File::open(workspace::data_root(state))?;
    quota::reflink(&pool)
}

/// How many of `evictable`, in order, must go before a spare of `bytes` fits
/// beside the `held` bytes of the others. Spares share their blocks with a base,
/// so removing one frees its part of the share but promises no more `room`.
fn evictions(room: u64, held: u64, bytes: u64, evictable: &[u64]) -> Option<usize> {
    let share = room / ROOM_SHARE;
    let mut freed = 0u64;
    let mut count = 0;
    loop {
        let kept = held.saturating_sub(freed);
        if kept.saturating_add(bytes) <= share {
            return Some(count);
        }
        freed = freed.saturating_add(*evictable.get(count)?);
        count += 1;
    }
}

/// Caller owns the storage gate and sampled `room`, the bytes left beyond every
/// active grant, under it. `rank` is none for a spare that must stay, otherwise
/// its eviction order.
pub(super) async fn admit(
    bases: &Bases,
    ready: &Ready,
    room: u64,
    rank: impl Fn(&Spare) -> Option<u64>,
) -> Result<Admission> {
    let state = &bases.state;
    if is_prepared(state, &ready.key)? {
        return Ok(Admission::Present);
    }
    let pool = workspace::data_root(state);
    let required = ready.allocated_for_clone(true);
    // One inode per allocation unit is an upper bound for a clone's metadata.
    let inodes = required.div_ceil(4096);
    if inodes > workspace::filesystem(&pool)?.f_favail / ROOM_SHARE {
        return Ok(Admission::Refused);
    }

    let existing = files(state)?;
    let held = existing
        .iter()
        .fold(0u64, |total, spare| total.saturating_add(spare.bytes));
    let mut evictable: Vec<_> = existing
        .iter()
        .filter_map(|spare| rank(spare).map(|order| (order, spare)))
        .collect();
    evictable.sort_by_key(|(order, _)| *order);
    let sizes: Vec<_> = evictable.iter().map(|(_, spare)| spare.bytes).collect();
    let bytes = ready
        .metadata_bytes
        .max(required.saturating_add(disk::METADATA_RESERVE));
    let Some(count) = evictions(room, held, bytes, &sizes) else {
        return Ok(Admission::Refused);
    };
    if count > 0 {
        let mut withdrawn = Vec::new();
        for (_, spare) in &evictable[..count] {
            withdrawn.extend(withdraw(state, spare)?);
        }
        return Ok(if withdrawn.is_empty() {
            Admission::Refused
        } else {
            Admission::Evicted(withdrawn)
        });
    }

    reserve(bases, ready, required, &pool)
        .await
        .map(|building| Admission::Admitted(Box::new(building)))
}

/// Admission and copy for a base alone on an empty pool.
#[cfg(test)]
pub(super) async fn warm(
    bases: &Bases,
    ready: &Ready,
    policy: &Policy,
    stop: &CancellationToken,
) -> Result<()> {
    match admit(bases, ready, u64::MAX / 2, |_| None).await? {
        Admission::Admitted(building) => fill(bases, *building, policy, stop).await,
        _ => Err(Error::conflict("Native spare was not admitted.")),
    }
}

async fn reserve(bases: &Bases, ready: &Ready, required: u64, pool: &Path) -> Result<Building> {
    let state = &bases.state;
    let spare = Spare::new(ready);
    let control = workspace::directory(state, &spare.run)?;
    if control.try_exists()? || workspace::workload(state, &spare.run)?.try_exists()? {
        return Err(Error::conflict("Native spare identity is occupied."));
    }
    private_dir(&index(state)).await?;
    private_dir(&state.join("native")).await?;
    tokio::fs::File::open(state).await?.sync_all().await?;
    atomic_write(&index(state).join(&spare.run), &serde_json::to_vec(&spare)?).await?;

    let reserved = async {
        private_dir(&control).await?;
        tokio::fs::File::open(state.join("native"))
            .await?
            .sync_all()
            .await?;
        let owner =
            crate::file_lock::exclusive(&control.join(OWNER), "Native spare is being prepared.")?;
        // The base cannot be evicted while its clone runs without the gate.
        tokio::fs::hard_link(bases.pin(&ready.key), control.join(BASE_PIN)).await?;
        let writing = bases.begin_build_write().await?;
        let reservation = disk::Preparation::reserve_on(state, &spare.run, required, pool).await?;
        Ok((owner, writing, reservation))
    }
    .await;
    match reserved {
        Ok((owner, writing, reservation)) => Ok(Building {
            spare,
            required,
            reservation,
            foreground: tokio::runtime::Handle::current(),
            _owner: owner,
            _writing: writing,
        }),
        Err(error) => {
            forget(state, &spare).await?;
            Err(error)
        }
    }
}

/// Clone, verify and advertise a reserved spare without the storage gate. A
/// failed or stopped clone is removed before its reservation is released.
pub(super) async fn fill(
    bases: &Bases,
    building: Building,
    policy: &Policy,
    stop: &CancellationToken,
) -> Result<()> {
    let state = &bases.state;
    let Building {
        spare,
        required,
        reservation,
        foreground,
        _owner,
        _writing,
    } = building;
    let control = workspace::directory(state, &spare.run)?;
    let cloned = async {
        let workload = workspace::workload(state, &spare.run)?;
        private_dir(&workload).await?;
        // Identity allocation holds a lock that starts wait for, so it must
        // not run at the low priority of this copy.
        let (owner_state, root) = (state.clone(), workload.clone());
        let limit = spare.disk_mib * disk::MIB;
        foreground
            .spawn(async move { quota::prepare(&owner_state, &root, limit).await })
            .await
            .map_err(Error::internal)??;
        let data = workload.join("data");
        private_dir(&data).await?;
        let capacity = directory::CopyCapacity::new(state, &workload, required, policy.clone())
            .with_reservation(Some(&reservation))?
            .with_shared_blocks(true);
        directory::copy_verified(&bases.contents(&spare.key), &data, stop, &capacity, true).await?;
        let shared = tokio::task::spawn_blocking(move || shared_bytes(&data))
            .await
            .map_err(Error::internal)??;
        atomic_write(&control.join(SHARED), shared.to_string().as_bytes()).await
    }
    .await;
    if let Err(error) = cloned {
        retire(state, &spare).await?;
        return Err(error);
    }

    drop(reservation);
    atomic_write(&control.join(READY), spare.key.as_bytes()).await?;
    // Ready spares leave together with their base. Until then the pin keeps it.
    let _ = remove_file(&control.join(BASE_PIN)).await;
    Ok(())
}

/// Bytes of file data that a finished clone shares with its base.
fn shared_bytes(root: &Path) -> Result<u64> {
    use std::os::unix::fs::OpenOptionsExt;

    let mut pending = vec![root.to_owned()];
    let mut linked = HashSet::new();
    let mut shared = 0u64;
    while let Some(path) = pending.pop() {
        let metadata = std::fs::symlink_metadata(&path)?;
        if metadata.is_dir() {
            for entry in std::fs::read_dir(&path)? {
                pending.push(entry?.path());
            }
        } else if metadata.is_file()
            && metadata.len() > 0
            && (metadata.nlink() == 1 || linked.insert(metadata.ino()))
        {
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW)
                .open(&path)?;
            let allocated = metadata.len().next_multiple_of(4096);
            let extents = workspace::extent_usage(&file, 0..allocated, &|| Ok(()))?;
            shared = shared.saturating_add(extents.shared);
        }
    }
    Ok(shared)
}

fn recorded_sharing(state: &Path, spare: &Spare) -> Result<Option<u64>> {
    let control = workspace::directory(state, &spare.run)?;
    Ok(std::fs::read_to_string(control.join(SHARED))
        .ok()
        .and_then(|bytes| bytes.parse().ok()))
}

/// The bytes that only this spare owns; its base keeps the shared ones.
fn own_bytes(state: &Path, spare: &Spare) -> Result<u64> {
    let workload = workspace::workload(state, &spare.run)?;
    let charged = quota::usage(&workload).unwrap_or(spare.bytes);
    Ok(charged.saturating_sub(recorded_sharing(state, spare)?.unwrap_or(0)))
}

/// The quota projects of ready spares and the bytes each shares with its base.
/// The caller holds the storage gate, so neither can leave meanwhile.
pub(super) fn shared_projects(state: &Path) -> Result<HashMap<u32, u64>> {
    let mut projects = HashMap::new();
    for spare in files(state)? {
        let base = state.join("native-bases").join(&spare.key);
        if !is_ready(state, &spare)? || !base.join("ready.json").exists() {
            continue;
        }
        let shared = recorded_sharing(state, &spare)?;
        let workload = workspace::workload(state, &spare.run)?;
        let project = std::fs::File::open(&workload)
            .map_err(Error::from)
            .and_then(|file| quota::owned_project(&workload, &file));
        // Without proof the whole quota stays charged.
        if let (Some(shared), Ok(project)) = (shared, project) {
            projects.insert(project, shared);
        }
    }
    Ok(projects)
}

fn read_claim(control: &Path) -> Result<Option<Claim>> {
    match std::fs::read(control.join(CLAIM)) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// A verified claim creates no second workspace, on either side of its rename.
/// The caller holds the storage gate through the corresponding reservation.
pub(super) fn claimable(state: &Path, run: &str, key: &str) -> Result<bool> {
    let control = workspace::directory(state, run)?;
    let workload = workspace::workload(state, run)?;
    let Some(claim) = read_claim(&control)? else {
        return Ok(!workload.try_exists()? && ready(state, key)?.is_some());
    };
    if claim.spare.key != key {
        return Err(Error::conflict("Prepared native claim changed its base."));
    }
    let available = workspace::workload(state, &claim.spare.run)?;
    let adopted_by = workspace::directory(state, &claim.spare.run)?.join(ADOPTED_BY);
    if workload.try_exists()? {
        check_moved_claim(state, run, &claim, &workload, &available, &adopted_by)?;
        return Ok(true);
    }
    if !available.try_exists()? {
        return Ok(false);
    }
    claim.check(&available)?;
    match read_adopter(&adopted_by)? {
        Some(owner) => Ok(owner == run),
        None => is_ready(state, &claim.spare),
    }
}

fn read_adopter(path: &Path) -> Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(adopter) => Ok(Some(adopter)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn check_moved_claim(
    state: &Path,
    run: &str,
    claim: &Claim,
    workload: &Path,
    available: &Path,
    adopted_by: &Path,
) -> Result<()> {
    if available.try_exists()? {
        return Err(Error::conflict(
            "Both workload roots exist for one native spare claim.",
        ));
    }
    claim.check(workload)?;
    if index(state).join(&claim.spare.run).try_exists()?
        && read_adopter(adopted_by)?.as_deref() != Some(run)
    {
        return Err(Error::conflict(
            "Native spare belongs to a different claimant.",
        ));
    }
    Ok(())
}

/// Caller serializes the selection with publication and eviction. The two
/// control receipts survive a crash on either side of the physical rename.
pub(super) async fn claim(state: &Path, run: &str, key: &str) -> Result<bool> {
    let control = workspace::directory(state, run)?;
    let workload = workspace::workload(state, run)?;
    let claim = match read_claim(&control)? {
        Some(claim) if claim.spare.key == key => claim,
        Some(_) => return Err(Error::conflict("Prepared native claim changed its base.")),
        None if workload.try_exists()? => return Ok(false),
        None => {
            let Some(spare) = ready(state, key)? else {
                return Ok(false);
            };
            let claim = Claim::prepare(state, spare)?;
            tokio::fs::File::open(control.parent().unwrap())
                .await?
                .sync_all()
                .await?;
            atomic_write(&control.join(CLAIM), &serde_json::to_vec(&claim)?).await?;
            claim
        }
    };
    complete_claim(state, run, &claim).await
}

async fn complete_claim(state: &Path, run: &str, claim: &Claim) -> Result<bool> {
    let spare = &claim.spare;
    let control = workspace::directory(state, run)?;
    let workload = workspace::workload(state, run)?;
    let source = workspace::directory(state, &spare.run)?;
    let available = workspace::workload(state, &spare.run)?;
    let adopted_by = source.join(ADOPTED_BY);

    if !workload.try_exists()? {
        if !available.try_exists()? {
            // A crash before writing the source receipt allowed startup to
            // retire the unclaimed spare. Continue with a regular clone.
            finish(&control).await?;
            return Ok(false);
        }
        claim.check(&available)?;
        match read_adopter(&adopted_by)? {
            Some(owner) if owner != run => {
                finish(&control).await?;
                return Ok(false);
            }
            Some(_) => {}
            // Withdrawn since the claim was recorded: its files may be going.
            None if !is_ready(state, spare)? => {
                finish(&control).await?;
                return Ok(false);
            }
            None => {
                atomic_write(&adopted_by, run.as_bytes()).await?;
            }
        }
        workspace::require_no_mounts(&available)?;
        tokio::fs::rename(&available, &workload).await?;
        tokio::fs::File::open(workspace::data_root(state))
            .await?
            .sync_all()
            .await?;
    }
    check_moved_claim(state, run, claim, &workload, &available, &adopted_by)?;
    quota::adopt_prepared(&source, &control, &workload).await?;
    if source.try_exists()? || index(state).join(&spare.run).try_exists()? {
        forget(state, spare).await?;
    }
    Ok(true)
}

pub(super) async fn finish(control: &Path) -> Result<()> {
    let marker = control.join(CLAIM);
    if marker.try_exists()? {
        remove_file(&marker).await?;
        tokio::fs::File::open(control).await?.sync_all().await?;
    }
    Ok(())
}

/// Settle a partially adopted spare before its ordinary quota retirement.
pub(super) async fn settle_for_retirement(state: &Path, run: &str) -> Result<()> {
    let control = workspace::directory(state, run)?;
    if let Some(claim) = read_claim(&control)? {
        complete_claim(state, run, &claim).await?;
        finish(&control).await?;
    }
    Ok(())
}

/// A ready spare as far as its records tell, without a workload.
#[cfg(test)]
pub(super) async fn record_ready(state: &Path, base: &Ready) {
    let spare = Spare::new(base);
    let control = workspace::directory(state, &spare.run).unwrap();
    private_dir(&index(state)).await.unwrap();
    private_dir(&control).await.unwrap();
    std::fs::write(control.join(READY), &spare.key).unwrap();
    let contents = serde_json::to_vec(&spare).unwrap();
    std::fs::write(index(state).join(&spare.run), contents).unwrap();
}

/// What an interrupted deletion leaves of a spare's records.
#[cfg(test)]
pub(super) fn unfinish(state: &Path, key: &str) {
    let spare = ready(state, key).unwrap().unwrap();
    let control = workspace::directory(state, &spare.run).unwrap();
    std::fs::remove_file(control.join(READY)).unwrap();
}

/// Charge every spare in full again, as without a sharing record.
#[cfg(test)]
pub(super) fn forget_sharing(state: &Path) -> u64 {
    let shared = shared_projects(state).unwrap().values().sum();
    for spare in files(state).unwrap() {
        let control = workspace::directory(state, &spare.run).unwrap();
        std::fs::remove_file(control.join(SHARED)).unwrap();
    }
    shared
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spare(key: &str) -> Spare {
        Spare {
            run: crate::config::id(),
            key: key.repeat(64),
            projects: Vec::new(),
            disk_mib: 128,
            bytes: disk::MIB,
        }
    }

    async fn record(state: &Path, spare: &Spare, ready: bool) {
        private_dir(&index(state)).await.unwrap();
        let control = workspace::directory(state, &spare.run).unwrap();
        private_dir(&control).await.unwrap();
        if ready {
            std::fs::write(control.join(READY), &spare.key).unwrap();
        }
        let contents = serde_json::to_vec(spare).unwrap();
        std::fs::write(index(state).join(&spare.run), contents).unwrap();
    }

    #[test]
    fn an_older_claim_without_project_details_still_replays() {
        let saved = serde_json::json!({ "run": crate::config::id(), "key": "a".repeat(64) });
        let spare: Spare = serde_json::from_value(saved).unwrap();
        assert!(spare.projects.is_empty() && spare.bytes == 0);
    }

    #[test]
    fn spares_share_a_bounded_part_of_the_room_and_only_needed_ones_leave() {
        // A room of 100 bytes allows 25 for spares.
        assert_eq!(evictions(100, 0, 25, &[]), Some(0));
        assert_eq!(evictions(100, 0, 26, &[]), None);
        assert_eq!(evictions(100, 20, 5, &[10, 10]), Some(0));
        assert_eq!(evictions(100, 20, 10, &[10, 10]), Some(1));
        assert_eq!(evictions(100, 20, 20, &[10, 10]), Some(2));
        // Eviction that cannot make enough room must not start.
        assert_eq!(evictions(100, 20, 26, &[10, 10]), None);
        assert_eq!(evictions(100, 20, 10, &[]), None);
        assert_eq!(evictions(0, 0, 1, &[]), None);
        // Three evicted clones would return shared blocks, not 6 bytes.
        assert_eq!(evictions(7, 6, 2, &[2, 2, 2]), None);
    }

    #[tokio::test]
    async fn a_smaller_room_removes_the_first_spares_in_order_and_unfinished_ones() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path();
        let spares = ["a", "b", "c"].map(spare);
        for entry in &spares {
            record(state, entry, true).await;
        }
        let order = |spare: &Spare| u64::from(spare.key.as_bytes()[0]);
        let kept = || {
            let mut keys: Vec<_> = files(state).unwrap().iter().map(order).collect();
            keys.sort_unstable();
            keys
        };

        let withdrawn = withdraw_excess(state, 3 * disk::MIB, order).unwrap();
        assert!(withdrawn.is_empty() && !any_unfinished(state).unwrap());
        let withdrawn = withdraw_excess(state, 2 * disk::MIB, order).unwrap();
        delete(state, withdrawn).await.unwrap();
        assert_eq!(kept(), [u64::from(b'b'), u64::from(b'c')]);

        record(state, &spare("d"), false).await;
        assert!(any_unfinished(state).unwrap());
        let withdrawn = withdraw_excess(state, u64::MAX, order).unwrap();
        delete(state, withdrawn).await.unwrap();
        assert_eq!(kept(), [u64::from(b'b'), u64::from(b'c')]);
    }

    #[tokio::test]
    async fn a_claim_never_replays_onto_a_withdrawn_spare() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path();
        let source = spare("a");
        record(state, &source, true).await;
        let workload = workspace::workload(state, &source.run).unwrap();
        std::fs::create_dir_all(&workload).unwrap();
        let file = std::fs::File::open(&workload).unwrap();
        let claim = Claim {
            project: quota::project_io(&file).unwrap(),
            filesystem: quota::pool_identity(&file).unwrap(),
            inode: file.metadata().unwrap().ino(),
            spare: source.clone(),
        };
        let run = crate::config::id();
        let control = workspace::directory(state, &run).unwrap();
        private_dir(&control).await.unwrap();
        std::fs::write(control.join(CLAIM), serde_json::to_vec(&claim).unwrap()).unwrap();

        assert!(claimable(state, &run, &source.key).unwrap());
        // The claimant stopped before naming itself, then the spare was evicted.
        let _withdrawn = withdraw(state, &source).unwrap().unwrap();
        assert!(!claimable(state, &run, &source.key).unwrap());
        assert!(!self::claim(state, &run, &source.key).await.unwrap());
        assert!(workload.exists() && !control.join(CLAIM).exists());
    }

    #[tokio::test]
    async fn a_failed_deletion_does_not_keep_the_others_and_is_retried() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path();
        let spares = ["a", "b", "c"].map(spare);
        for entry in &spares {
            record(state, entry, true).await;
        }
        // Quota retirement refuses a workload it cannot identify.
        let stuck = files(state).unwrap().remove(0);
        let workload = workspace::workload(state, &stuck.run).unwrap();
        std::fs::create_dir_all(workload.parent().unwrap()).unwrap();
        std::fs::write(&workload, b"not a directory").unwrap();

        let withdrawn = withdraw_where(state, |_| true).unwrap();
        assert!(delete(state, withdrawn).await.is_err());
        let left = files(state).unwrap();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].run, stuck.run);
        assert!(any_unfinished(state).unwrap());

        std::fs::remove_file(&workload).unwrap();
        let withdrawn = withdraw_excess(state, u64::MAX, |_| 0).unwrap();
        delete(state, withdrawn).await.unwrap();
        assert!(files(state).unwrap().is_empty());
    }

    #[tokio::test]
    async fn only_the_least_used_spares_that_help_leave_for_a_start() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path();
        let [used, unused, kept] = ["a", "b", "c"].map(spare);
        for entry in [&used, &unused, &kept] {
            record(state, entry, true).await;
        }
        let order = |spare: &Spare| u64::from(spare.key == used.key);
        let leaving = |needed, other| {
            withdraw_covering(state, needed, other, Some(&kept.key), order)
                .unwrap()
                .into_iter()
                .map(|entry| entry.spare.run)
                .collect::<Vec<_>>()
        };

        // Together they own 2 MiB, so 3 MiB needs help from elsewhere.
        assert!(leaving(3 * disk::MIB, 0).is_empty());
        assert_eq!(leaving(disk::MIB, 0), std::slice::from_ref(&unused.run));
        assert_eq!(
            leaving(3 * disk::MIB, disk::MIB),
            [unused.run.clone(), used.run.clone()]
        );

        // A few bases with their own spares then cost less than every spare.
        assert!(leaving(3 * disk::MIB, 3 * disk::MIB).is_empty());

        // Blocks that the base still holds are not freed.
        let control = workspace::directory(state, &used.run).unwrap();
        std::fs::write(control.join(SHARED), disk::MIB.to_string()).unwrap();
        assert!(leaving(2 * disk::MIB, 0).is_empty());
    }

    #[tokio::test]
    async fn a_miss_names_what_the_ready_spare_lacks() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path();
        let projects = |hash: &str| vec![("project".to_owned(), hash.to_owned())];
        let mut old = spare("a");
        old.projects = projects("old");

        assert_eq!(miss(state, &projects("new")).unwrap(), SpareUse::NoSpare);
        record(state, &old, false).await;
        assert_eq!(miss(state, &projects("new")).unwrap(), SpareUse::NoSpare);
        record(state, &old, true).await;
        assert_eq!(
            miss(state, &projects("new")).unwrap(),
            SpareUse::RevisionMismatch
        );
        assert_eq!(
            miss(state, &projects("old")).unwrap(),
            SpareUse::DiskSizeMismatch
        );
        let other = [("other".to_owned(), "old".to_owned())];
        assert_eq!(miss(state, &other).unwrap(), SpareUse::NoSpare);
    }

    #[tokio::test]
    async fn a_spare_owned_by_its_builder_or_claimant_is_not_discarded() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path();
        let (building, claimed) = (spare("a"), spare("b"));
        record(state, &building, false).await;
        record(state, &claimed, true).await;
        let control = |spare: &Spare| workspace::directory(state, &spare.run).unwrap();
        let owner = crate::file_lock::exclusive(&control(&building).join(OWNER), "busy").unwrap();
        std::fs::write(control(&claimed).join(ADOPTED_BY), b"claimant").unwrap();

        assert!(!discard_unclaimed(state).await.unwrap());
        assert_eq!(files(state).unwrap().len(), 2);

        // The lock ends with its builder, including after a crash.
        drop(owner);
        assert!(discard_unclaimed(state).await.unwrap());
        assert!(!control(&building).exists());
        assert!(control(&claimed).exists());
    }

    #[tokio::test]
    async fn startup_discards_spare_controls_without_workloads_or_quota_receipts() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path();
        private_dir(&index(state)).await.unwrap();
        let mut controls = Vec::new();

        for was_ready in [false, true] {
            let spare = spare("a");
            let control = workspace::directory(state, &spare.run).unwrap();
            private_dir(&control).await.unwrap();
            if was_ready {
                std::fs::write(control.join("spare-ready"), &spare.key).unwrap();
            }
            atomic_write(
                &index(state).join(&spare.run),
                &serde_json::to_vec(&spare).unwrap(),
            )
            .await
            .unwrap();
            controls.push(control);
        }

        assert!(discard_unclaimed(state).await.unwrap());
        assert!(files(state).unwrap().is_empty());
        assert!(controls.iter().all(|control| !control.exists()));
        assert!(!discard_unclaimed(state).await.unwrap());
    }

    #[tokio::test]
    #[ignore = "requires an explicitly disposable host and the native quota fixture"]
    async fn kernel_spare_claim_recovers_after_rename_before_quota_adoption() {
        assert_eq!(
            std::env::var("CAIRN_NATIVE_DISPOSABLE_HOST").as_deref(),
            Ok("1")
        );
        let state = PathBuf::from(std::env::var("CAIRN_NATIVE_QUOTA_TEST_STATE").unwrap());
        let ready = spare("a");
        let run = crate::config::id();
        let source = workspace::directory(&state, &ready.run).unwrap();
        let workload = workspace::workload(&state, &ready.run).unwrap();
        let target = workspace::directory(&state, &run).unwrap();
        let claimed = workspace::workload(&state, &run).unwrap();
        for path in [&source, &target, &workload, &index(&state)] {
            private_dir(path).await.unwrap();
        }
        quota::prepare(&state, &workload, 128 * disk::MIB)
            .await
            .unwrap();
        std::fs::write(workload.join("payload"), b"verified base").unwrap();
        let inode = std::fs::metadata(workload.join("payload")).unwrap().ino();
        atomic_write(
            &index(&state).join(&ready.run),
            &serde_json::to_vec(&ready).unwrap(),
        )
        .await
        .unwrap();
        let claim = Claim::prepare(&state, ready.clone()).unwrap();
        atomic_write(&target.join(CLAIM), &serde_json::to_vec(&claim).unwrap())
            .await
            .unwrap();
        atomic_write(&source.join(ADOPTED_BY), run.as_bytes())
            .await
            .unwrap();
        assert!(claimable(&state, &run, &ready.key).unwrap());
        std::fs::rename(&workload, &claimed).unwrap();

        discard_unclaimed(&state).await.unwrap();
        assert!(!target.join("quota-owner.json").exists());
        assert!(claimable(&state, &run, &ready.key).unwrap());
        assert!(super::claim(&state, &run, &ready.key).await.unwrap());
        assert!(super::claim(&state, &run, &ready.key).await.unwrap());
        assert!(claimable(&state, &run, &ready.key).unwrap());
        assert!(quota::usage(&claimed).unwrap() > 0);
        assert_eq!(
            std::fs::metadata(claimed.join("payload")).unwrap().ino(),
            inode
        );
        assert_eq!(
            std::fs::read(claimed.join("payload")).unwrap(),
            b"verified base"
        );
        assert!(!source.exists());
        assert!(!index(&state).join(&ready.run).exists());

        finish(&target).await.unwrap();
        quota::retire(&target).await.unwrap();
        std::fs::remove_dir(target).unwrap();
    }
}
