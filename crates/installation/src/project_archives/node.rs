use super::{catalog::Catalog, *};

pub(super) mod partial;

use crate::platform::libc;
#[cfg(windows)]
use crate::platform::os::unix::fs::OpenOptionsExt as _;
use crate::{
    native::disk::{Preparation, StagingSample},
    nodes::workspace::{await_preparation, check_preparing},
};
use delta::{Basis, Transfer};
#[cfg(test)]
use futures_util::StreamExt;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

const DEFAULT_BLOCK: u64 = 4096;
const ENTRY_OVERHEAD: u64 = DEFAULT_BLOCK + 1024;
const ARCHIVE_STAGING_OVERHEAD: u64 = 2 * ENTRY_OVERHEAD;

// Each distinct ZIP can allocate its own full cluster, even for one byte.
// Preserve the separate directory allowance on large-allocation filesystems.
fn archive_overhead(unit: u64) -> Result<u64> {
    add_bytes(ARCHIVE_STAGING_OVERHEAD, unit.saturating_sub(DEFAULT_BLOCK))
}

// The first entry allowance includes the private directory. statvfs
// already excludes its allocated blocks, unlike the file-only tree walk.
// Never credit the payload or the allowance for the ZIP's own entry.
fn archive_directory_credit(blocks: u64) -> u64 {
    blocks.saturating_mul(512).min(ENTRY_OVERHEAD)
}

/// Who downloads an archive, and so what it may push out of the cache.
#[derive(Clone, Copy)]
enum Purpose {
    /// A start needs it now. Other projects' archives may go.
    Start,
    /// Speculative. Only superseded archives may go, otherwise
    /// two current ones that do not fit together would replace each other forever.
    Preload,
}

impl Purpose {
    /// Caller owns the cache lock.
    async fn admit(self, root: &Path, archive: &Archive, usable: Usable) -> Result<()> {
        match self {
            Self::Start => {
                let inventory = Inventory::for_start(root, &[archive]).await?;
                let budget = inventory.budget_for(usable, archive.bytes);
                let target = archive.path(root);
                inventory
                    .admit_foreground(&target, archive.bytes, budget)
                    .await
            }
            Self::Preload => {
                let inventory = Inventory::for_preload(root, archive).await?;
                let budget = inventory.budget_for(usable, archive.bytes);
                let budget = retention::after_pressure(&crate::native::state_dir(), budget);
                inventory.admit_background(archive.bytes, budget).await
            }
        }
    }
}

/// Before transferring anything, whether a preload could be published.
fn preload_fits(inventory: &Inventory, archive: &Archive, usable: Usable) -> bool {
    let budget = retention::after_pressure(
        &crate::native::state_dir(),
        inventory.budget_for(usable, archive.bytes),
    );
    inventory.background_fits(archive.bytes, budget)
}

async fn check_preload(root: &Path, archive: &Archive, usable: Usable) -> Result<()> {
    let inventory = Inventory::for_preload(root, archive).await?;
    if !preload_fits(&inventory, archive, usable) {
        return Err(crate::native::ingress::capacity_refusal());
    }
    Ok(())
}

async fn download(
    root: &Path,
    descriptor: &Archive,
    response: reqwest::Response,
    sample: StagingSample,
    purpose: Purpose,
    stop: &CancellationToken,
) -> Result<()> {
    let mut admission = None;
    download_admitted(
        root,
        descriptor,
        response,
        sample,
        purpose,
        stop,
        &mut |target, bytes| {
            if !crate::native::enabled() {
                return Ok(());
            }
            // Capture accounting only after cleanup/pruning, against this download's
            // inode. Old cache removals cannot hide newly allocated payload bytes.
            if admission.is_none() {
                let mut budget = crate::native::ingress::Admission::staging(
                    root,
                    &crate::native::state_dir(),
                    target,
                )?;
                let unit =
                    crate::native::disk::archive_allocation_unit(&root.join("project-archives"))?;
                let padding = unit.saturating_sub(DEFAULT_BLOCK);
                if padding > 0 {
                    budget.admit(padding)?;
                }
                admission = Some(budget);
            }
            admission.as_mut().unwrap().admit(bytes)
        },
    )
    .await
}

async fn download_admitted(
    root: &Path,
    descriptor: &Archive,
    response: reqwest::Response,
    sample: StagingSample,
    purpose: Purpose,
    stop: &CancellationToken,
    admit: &mut (impl FnMut(&Path, u64) -> Result<()> + Send),
) -> Result<()> {
    check_preparing(stop)?;
    descriptor.validate()?;
    if !response.status().is_success() {
        return Err(Error::unavailable("Project archive download rejected."));
    }
    let freed = clean_interrupted_downloads(root).await?;
    let available = sample.available_bytes.saturating_add(freed);
    let missing = descriptor.bytes.saturating_sub(available);
    let reclaimed = if missing == 0 {
        0
    } else {
        match purpose {
            Purpose::Start => {
                let inventory = Inventory::for_start(root, &[descriptor]).await?;
                inventory.reclaim(missing, &[]).await?
            }
            Purpose::Preload => {
                let inventory = Inventory::read(root).await?;
                inventory.reclaim_superseded(missing).await?
            }
        }
    };
    if reclaimed < missing {
        return Err(crate::native::ingress::capacity_refusal());
    }
    let usable = sample.usable().with(freed.saturating_add(reclaimed));
    purpose.admit(root, descriptor, usable).await?;
    let directory = root.join("project-archives");
    let temporary = tempfile::NamedTempFile::new_in(&directory)?;
    admit(temporary.path(), ARCHIVE_STAGING_OVERHEAD)?;
    receive(
        tokio::fs::File::from_std(temporary.reopen()?),
        descriptor,
        Received::default(),
        Transfer::new(response, None)?,
        None,
        stop,
        &mut |bytes| admit(temporary.path(), bytes),
    )
    .await?;
    crate::platform::fs::rename_fresh_async(temporary.path(), &descriptor.path(root)).await?;
    crate::platform::fs::sync_directory_async(&directory).await?;
    partial::discard(root, &[descriptor])?;
    // Confirm the published archive is readable.
    drop(tokio::fs::File::open(descriptor.path(root)).await?);
    Ok(())
}

/// The beginning of an archive that `output` already holds.
#[derive(Default)]
struct Received {
    bytes: u64,
    hash: blake3::Hasher,
}

async fn receive(
    mut output: tokio::fs::File,
    descriptor: &Archive,
    before: Received,
    mut stream: Transfer,
    session: Option<&crate::nodes::executor::Session>,
    stop: &CancellationToken,
    admit: &mut (impl FnMut(u64) -> Result<()> + Send),
) -> Result<()> {
    let received = async {
        let Received {
            mut bytes,
            mut hash,
        } = before;
        loop {
            let next = await_preparation(stop, async {
                tokio::time::timeout(std::time::Duration::from_secs(30), stream.next())
                    .await
                    .map_err(|_| Error::timeout("Project archive download stalled."))?
            })
            .await;
            if stream.lost_basis
                && let Some(session) = session
            {
                // Eviction can race a COPY. Continue once from the same
                // authorized ZIP, keeping the prefix and its running hash.
                drop(stream);
                check_preparing(stop)?;
                let response = fetch_archive(session, descriptor, bytes, None, stop).await?;
                if bytes != 0
                    && response
                        .headers()
                        .get(ARCHIVE_OFFSET)
                        .and_then(|value| value.to_str().ok()?.parse::<u64>().ok())
                        != Some(bytes)
                {
                    return Err(Error::bad("Project archive offset changed."));
                }
                stream = Transfer::new(response, None)?;
                continue;
            }
            let Some(chunk) = next? else { break };
            bytes = bytes.saturating_add(chunk.len() as u64);
            if bytes > descriptor.bytes {
                return Err(Error::too_large("Project archive length changed."));
            }
            for bytes in chunk.chunks(65536) {
                check_preparing(stop)?;
                admit(bytes.len() as u64)?;
                hash.update(bytes);
                output.write_all(bytes).await?;
            }
        }
        if bytes < descriptor.bytes {
            return Err(Error::unavailable("Project archive download interrupted."));
        }
        if hash.finalize().to_hex().as_str() != descriptor.hash {
            return Err(Error::bad("Project archive checksum mismatch."));
        }
        Ok::<_, Error>(())
    }
    .await;
    // Drain accepted filesystem writes before releasing the partial and its owner.
    let drained = output.flush().await;
    received?;
    drained?;
    check_preparing(stop)?;
    output.sync_all().await?;
    check_preparing(stop)?;
    drop(output);
    Ok(())
}

/// Background preparation makes way when `needed` bytes do not fit.
async fn sample_for(needed: u64) -> Result<StagingSample> {
    if crate::native::enabled() {
        crate::native::disk::staging_sample(needed).await
    } else {
        Ok(StagingSample::of(MAX_ARCHIVE_BYTES))
    }
}

fn archive_staging_bytes(
    descriptors: &[Archive],
    downloads: &[&Archive],
    active_allowances: bool,
) -> Result<u64> {
    let mut required = 0;
    for descriptor in downloads {
        required = add_bytes(required, descriptor.bytes)?;
    }

    // Legacy controllers charge the expanded tree for every project, even
    // when several projects share a single encoded object.
    if !active_allowances {
        for descriptor in descriptors {
            required = add_bytes(required, descriptor.logical_bytes)?;
        }
    }
    Ok(required)
}

/// Pins each immutable archive into this attempt's private staging directory.
/// The controller extracts directly to the durable filesystem, without a
/// second node-side expanded project tree.
pub(crate) async fn stage(
    session: &crate::nodes::executor::Session,
    root: &Path,
    descriptors: &[Archive],
    base_disk_mib: Option<u64>,
    archive_only: bool,
    stop: &CancellationToken,
) -> Result<Option<String>> {
    check_preparing(stop)?;
    let run = root
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| Error::bad("Missing run identity."))?;
    crate::native::bases::release_pin(root, &session.attempt).await?;
    let seed = crate::native::directory::archive_seed(&crate::native::state_dir(), run).await?;
    if seed == crate::native::directory::ArchiveSeed::Retained {
        for descriptor in descriptors {
            check_preparing(stop)?;
            descriptor.validate()?;
            crate::skills::private_dir(&root.join("workspace").join(&descriptor.project_id))
                .await?;
        }
        return Ok(None);
    }
    let storage_guard = stage_lock(session, stop).await?;
    // A cold seed can stop after publishing directory.json. A later
    // warm must not replace the ZIPs needed to finish that same directory.
    let base_disk_mib =
        base_disk_mib.filter(|_| seed == crate::native::directory::ArchiveSeed::New);
    if let Some(disk_mib) = base_disk_mib {
        let lookup = crate::native::bases::request(
            "lookup",
            &serde_json::json!({ "archives": descriptors, "diskMiB": disk_mib }),
        )
        .await;
        if let Ok(value) = lookup
            && let Some(key) = value["base"]["key"].as_str()
            && key.len() == 64
            && key.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            tokio::fs::hard_link(
                crate::native::state_dir()
                    .join("native-bases")
                    .join(key)
                    .join("pin"),
                crate::native::bases::pin_path(root, &session.attempt)?,
            )
            .await?;
            crate::native::bases::touch_pin(&crate::native::bases::pin_path(
                root,
                &session.attempt,
            )?);
            for descriptor in descriptors {
                check_preparing(stop)?;
                descriptor.validate()?;
                retention::date(
                    &descriptor.path(&crate::nodes::node_data_dir()),
                    Some(std::time::SystemTime::now()),
                );
                crate::skills::private_dir(&root.join("workspace").join(&descriptor.project_id))
                    .await?;
            }
            return Ok(Some(key.to_owned()));
        }
    }
    // Large enough to leave little stack to a caller that holds several starts.
    let mut pins = Box::pin(stage_files(
        session,
        root,
        descriptors,
        archive_only,
        stop,
        storage_guard,
    ))
    .await?;
    for descriptor in descriptors {
        check_preparing(stop)?;
        crate::skills::private_dir(&root.join("workspace").join(&descriptor.project_id)).await?;
    }
    check_preparing(stop)?;
    if let Some(disk_mib) = base_disk_mib {
        let _ = crate::native::bases::request(
            "warm",
            &serde_json::json!({ "archives": descriptors, "diskMiB": disk_mib }),
        )
        .await;
    }
    check_preparing(stop)?;
    pins.created.clear();
    Ok(None)
}

fn add_bytes(total: u64, bytes: u64) -> Result<u64> {
    total
        .checked_add(bytes)
        .ok_or_else(|| Error::too_large("Project archives exceed disk budget."))
}

fn pin(pins: &Path, descriptor: &Archive) -> PathBuf {
    pins.join(format!("{}.zip", descriptor.project_id))
}

// The executor owns this run's staging fence. A canceled preparation
// never reaches fallback cleanup, so release exactly the links we made.
struct StagePins {
    directory: PathBuf,
    created: Vec<PathBuf>,
}

impl StagePins {
    fn link(&mut self, data: &Path, archive: &Archive) -> Result<()> {
        self.link_from(&archive.path(data), archive)?;
        delta::remember(data, archive);
        Ok(())
    }

    fn link_from(&mut self, source: &Path, archive: &Archive) -> Result<()> {
        let target = pin(&self.directory, archive);
        std::fs::hard_link(source, &target)?;
        self.created.push(target);
        Ok(())
    }
}

/// Under the publication gates, after physical capacity and the complete
/// staged ZIP have been verified. A run pin alone needs no cache allowance.
async fn publish_staged(
    data: &Path,
    source: &Path,
    group: &[&Archive],
    usable: Usable,
    pins: &mut StagePins,
    stop: &CancellationToken,
) -> Result<()> {
    let descriptor = group[0];
    let inventory = Inventory::for_start(data, group).await?;
    let budget = inventory.budget_for(usable, descriptor.bytes);
    if budget.fits_start(descriptor.bytes) {
        let target = descriptor.path(data);
        inventory
            .admit_foreground(&target, descriptor.bytes, budget)
            .await?;
        check_preparing(stop)?;
        std::fs::hard_link(source, target)?;
        for archive in group {
            pins.link(data, archive)?;
        }
        return Ok(());
    }
    for archive in group {
        pins.link_from(source, archive)?;
    }
    Ok(())
}

impl Drop for StagePins {
    fn drop(&mut self) {
        for target in &self.created {
            if let Err(error) = std::fs::remove_file(target)
                && error.kind() != std::io::ErrorKind::NotFound
            {
                tracing::warn!(%error, "Could not release a canceled project archive pin");
            }
        }
    }
}

async fn pin_cached<'a>(
    data: &Path,
    pins: &mut StagePins,
    pending: Vec<&'a Archive>,
    stop: &CancellationToken,
) -> Result<Vec<&'a Archive>> {
    let mut missing = Vec::new();
    for descriptor in pending {
        check_preparing(stop)?;
        let verified = if let Some(file) = cached(data, descriptor).await? {
            let (hash, bytes) = fingerprint(file).await?;
            hash == descriptor.hash && bytes == descriptor.bytes
        } else {
            false
        };
        if verified {
            retention::date(&descriptor.path(data), Some(std::time::SystemTime::now()));
            pins.link(data, descriptor)?;
        } else {
            match tokio::fs::remove_file(descriptor.path(data)).await {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
            missing.push(descriptor);
        }
    }
    Ok(missing)
}

async fn stage_lock(
    session: &crate::nodes::executor::Session,
    stop: &CancellationToken,
) -> Result<crate::native::disk::StorageGuard> {
    await_preparation(
        stop,
        crate::native::disk::observed_lock(
            &crate::native::state_dir(),
            "native_storage_archive_stage",
            &session.attempt,
        ),
    )
    .await
}

async fn fetch_archive(
    session: &crate::nodes::executor::Session,
    descriptor: &Archive,
    offset: u64,
    basis: Option<&Basis>,
    stop: &CancellationToken,
) -> Result<reqwest::Response> {
    let mut selection = serde_json::json!({
        "projectId": descriptor.project_id,
        "hash": descriptor.hash,
    });
    if offset > 0 {
        selection["offset"] = offset.into();
    } else if let Some(basis) = basis {
        basis.offer(&mut selection);
    }
    await_preparation(
        stop,
        crate::nodes::workspace::fetch(session, "archive", &selection),
    )
    .await
}

/// Complete the staged file of `descriptor`, which already holds `kept` bytes.
async fn receive_staged(
    session: &crate::nodes::executor::Session,
    descriptor: &Archive,
    file: &Path,
    kept: u64,
    stop: &CancellationToken,
    admission: &mut crate::native::ingress::Admission,
) -> Result<()> {
    let hash = partial::hash(file, kept, stop).await?;
    let basis = if kept == 0 {
        Basis::find(&crate::nodes::node_data_dir(), descriptor, stop).await
    } else {
        None
    };
    let response = fetch_archive(session, descriptor, kept, basis.as_ref(), stop).await?;
    let resumed = response
        .headers()
        .get(ARCHIVE_OFFSET)
        .and_then(|value| value.to_str().ok()?.parse::<u64>().ok());
    // An earlier manager sends the whole archive again, over what is there.
    let before = match resumed {
        Some(offset) if offset == kept => Received { bytes: kept, hash },
        Some(_) => return Err(Error::bad("Project archive offset changed.")),
        None => Received::default(),
    };
    if kept > 0 {
        tracing::info!(
            target: "cairn_performance",
            operation = "project_archive_part",
            outcome = if before.bytes > 0 { "resumed" } else { "repeated" },
            attempt_id = session.attempt,
            bytes = kept,
            total_bytes = descriptor.bytes,
            "Interrupted project archive transfer found"
        );
    }
    // Bytes that are written again already have their blocks.
    let mut repeated = kept - before.bytes;
    let output = partial::open(file, before.bytes)?;
    let transfer = Transfer::new(response, basis)?;
    let received = receive(
        output,
        descriptor,
        before,
        transfer,
        Some(session),
        stop,
        &mut |bytes| {
            let new = bytes.saturating_sub(repeated);
            repeated = repeated.saturating_sub(bytes);
            admission.admit_archive(new)
        },
    )
    .await;
    if received.as_ref().is_err_and(partial::is_damage) {
        partial::empty(file)?;
    }
    received
}

async fn stage_files(
    session: &crate::nodes::executor::Session,
    root: &Path,
    descriptors: &[Archive],
    archive_only: bool,
    stop: &CancellationToken,
    mut storage_guard: crate::native::disk::StorageGuard,
) -> Result<StagePins> {
    let data = crate::nodes::node_data_dir();
    let state = crate::native::state_dir();
    let mut pins = StagePins {
        directory: root.join("project-archives"),
        created: Vec::new(),
    };
    let transfer_lock = state.join("archive-download.lock");
    let mut transfer = None;

    let mut pending = descriptors.iter().collect::<Vec<_>>();
    let (archive_guard, missing) = loop {
        let guard = await_preparation(stop, async { Ok(lock().lock().await) }).await?;
        clean_interrupted_downloads(&data).await?;
        crate::skills::private_dir(&pins.directory).await?;
        let missing = pin_cached(&data, &mut pins, pending, stop).await?;
        if missing.is_empty() || transfer.is_some() {
            break (guard, missing);
        }

        // Bound cold transfers across connectors. Never queue while owning either
        // mutation gate. Hits (including a retry after the first publisher) bypass
        // the transfer lock entirely.
        match crate::file_lock::exclusive(&transfer_lock, "Archive download in progress.") {
            Ok(owner) => {
                transfer = Some(owner);
                break (guard, missing);
            }
            Err(error) if error.is_conflict() => {}
            Err(error) => return Err(error),
        }
        drop(guard);
        drop(storage_guard);
        transfer = Some(
            crate::file_lock::exclusive_after_release(
                &transfer_lock,
                "Archive download did not finish before its deadline.",
                stop,
                std::time::Duration::from_secs(300),
            )
            .await?,
        );
        storage_guard = stage_lock(session, stop).await?;
        pending = missing;
    };

    let _transfer = transfer;
    let active = crate::native::disk::active_allowances_only(&state);
    let mut downloads = Vec::new();
    let mut by_hash = std::collections::HashMap::<_, Vec<&Archive>>::new();
    for &archive in &missing {
        let group = by_hash.entry(&archive.hash).or_default();
        if group.is_empty() {
            downloads.push(archive);
        } else if group[0].bytes != archive.bytes {
            return Err(Error::bad("Conflicting project archive lengths."));
        }
        group.push(archive);
    }

    let required = archive_staging_bytes(descriptors, &downloads, active)?;
    // The generation file itself consumes headroom on the first write.
    // Include it before deciding whether the full receipt fits.
    let _writer = if downloads.is_empty() {
        None
    } else {
        Some(crate::native::disk::begin_independent_storage_write(&state).await?)
    };
    // These bytes are used already, and the reservation will cover them.
    let kept = partial::total(&data, &downloads)?;
    let sample_with_parts = async |needed| {
        let sample = await_preparation(stop, sample_for(needed)).await?;
        Ok::<_, Error>(sample.beside(kept))
    };
    let mut retried = false;
    let (staging, per_zip, peak, sample) = loop {
        let sample = sample_with_parts(0).await?;
        let staging = if downloads.is_empty() {
            None
        } else {
            Some(
                tempfile::Builder::new()
                    .prefix(crate::native::disk::SEED_TEMP_PREFIX)
                    .tempdir_in(data.join("runs"))?,
            )
        };
        let per_zip = if let Some(directory) = &staging {
            archive_overhead(crate::native::disk::archive_allocation_unit(
                directory.path(),
            )?)?
        } else {
            0
        };
        let peak = add_bytes(required, (downloads.len() as u64).saturating_mul(per_zip))?;
        // Parts are lost on the serialized path. Make room for the reservation first.
        let continues = kept > 0 && !retried;
        let minimum = if archive_only && active || continues {
            peak
        } else {
            required
        };
        if minimum <= sample.available_bytes {
            break (staging, per_zip, peak, sample);
        }
        if retried {
            return Err(crate::native::ingress::capacity_refusal());
        }
        // A logical eviction need not release the same physical capacity.
        // Measure both times before the private directory takes any blocks.
        drop(staging);
        if crate::native::enabled() {
            stop_prefetch(&state).await?;
        }
        let sample = sample_with_parts(minimum).await?;
        for needed in [minimum, required] {
            let missing = sample.lacks(needed);
            if missing == 0 {
                break;
            }
            let inventory = Inventory::for_start(&data, &downloads).await?;
            if inventory.reclaim_covering(missing, 0).await? > 0 {
                break;
            }
        }
        retried = true;
    };

    let Some(staging) = staging else {
        return Ok(pins);
    };
    let directory_credit =
        archive_directory_credit(crate::platform::fs::blocks(&staging.path().metadata()?));
    let written = add_bytes(directory_credit, kept)?;
    let admission =
        crate::native::ingress::Admission::archive_staging(&data, &state, staging.path(), active)?;
    let unwritten = peak - written;
    let reserved = if peak <= sample.available_bytes && admission.reserve_staging(unwritten)? {
        // Only ordinary placements have an existing manager-side promise
        // for encoded objects. A private tree keeps partials out of cache
        // cleanup and binds crash recovery to this receipt's inode.
        let reservation = Preparation::reserve_staging_with_credit(
            &state,
            &crate::config::id(),
            peak,
            &data,
            staging.path(),
            (!archive_only && active).then_some(session.attempt.as_str()),
            written,
        )
        .await?;
        let admission = admission.with_new_reservation(&reservation)?;
        // The receipt can itself allocate blocks on the control device.
        // Recheck the remainder against peers only. If it no longer fits,
        // retire the receipt before the ordinary serialized fallback.
        admission
            .reserve_staging(unwritten)?
            .then_some((reservation, admission))
    } else {
        None
    };

    if let Some((mut reservation, mut admission)) = reserved {
        let staging = staging.keep();
        let published = async {
            // The receipt is durable: a crash from here on removes these files.
            let parts = reservation.moving_into_staging(|| {
                let claim = |archive: &&Archive| partial::claim(&data, archive, &staging);
                downloads.iter().map(claim).collect::<Result<Vec<_>>>()
            })?;
            if kept > 0 {
                admission.adopt_staged(&staging)?;
            }

            // Peer admission scans the receipt before the whole data tree,
            // deduplicating by inode. Keep every filename stable between scans,
            // even while another ZIP in this batch is still downloading.
            let mut first_credit = directory_credit;
            for (descriptor, part) in downloads.iter().zip(&parts) {
                check_preparing(stop)?;
                admission.admit_archive(per_zip - std::mem::take(&mut first_credit))?;
                if *part > 0 {
                    continue;
                }
                tokio::fs::OpenOptions::new()
                    .create_new(true)
                    .write(true)
                    .mode(0o600)
                    .open(staging.join(&descriptor.hash))
                    .await?;
            }

            drop(archive_guard);
            drop(storage_guard);

            let mut completed = written;
            for (descriptor, part) in downloads.iter().zip(parts) {
                let file = staging.join(&descriptor.hash);
                receive_staged(session, descriptor, &file, part, stop, &mut admission).await?;
                completed += descriptor.bytes - part;
                reservation.credit_completed(completed)?;
            }

            let storage = stage_lock(session, stop).await?;
            let cache = await_preparation(stop, async { Ok(lock().lock().await) }).await?;
            check_preparing(stop)?;
            // The controller can lower its budget while storage is unlocked.
            // Recheck actual usage, physical space and any legacy expansion.
            let expansion = archive_staging_bytes(descriptors, &[], active)?;
            admission.check_archive_commit(&staging, expansion)?;
            reservation.publishing_links()?;
            for descriptor in &downloads {
                check_preparing(stop)?;
                publish_staged(
                    &data,
                    &staging.join(&descriptor.hash),
                    &by_hash[&descriptor.hash],
                    sample.usable(),
                    &mut pins,
                    stop,
                )
                .await?;
            }
            Ok::<_, Error>((storage, cache))
        }
        .await;
        let (_storage, _cache) = match published {
            Ok(guards) => guards,
            Err(error) => {
                partial::keep(session, &data, &downloads, &staging, &mut reservation).await;
                return Err(error);
            }
        };
        crate::platform::fs::sync_directory_async(data.join("project-archives")).await?;
        crate::platform::fs::sync_directory_async(&pins.directory).await?;
        drop(reservation);
    } else {
        drop(staging);
        // Preserve the serialized path at the legacy/ordinary placement
        // boundary when we cannot promise the whole transfer up front.
        if archive_only && active {
            return Err(crate::native::ingress::capacity_refusal());
        }
        partial::discard(&data, &downloads)?;
        for descriptor in downloads {
            let response = fetch_archive(session, descriptor, 0, None, stop).await?;
            download(
                &data,
                descriptor,
                response,
                await_preparation(stop, sample_for(0)).await?,
                Purpose::Start,
                stop,
            )
            .await?;
            check_preparing(stop)?;
            for archive in &by_hash[&descriptor.hash] {
                pins.link(&data, archive)?;
            }
        }
    }
    Ok(pins)
}

/// The complete seed that replaces a stage.
pub(crate) struct Seed<'a> {
    pub bytes: u64,
    /// What the stage was for. It can have left parts of them.
    pub archives: &'a [Archive],
    /// The stage lacked space, so other archives make room for the seed too.
    pub evicts: bool,
}

/// Drop a stage that cannot complete. Archives make room for `seed` if they can.
pub(crate) async fn abandon_stage(
    root: &Path,
    seed: Option<Seed<'_>>,
    attempt: &str,
) -> Result<()> {
    crate::native::bases::release_pin(root, attempt).await?;
    let _disk = if crate::native::enabled() {
        Some(
            crate::native::disk::observed_lock(
                &crate::native::state_dir(),
                "native_storage_archive_cleanup",
                attempt,
            )
            .await?,
        )
    } else {
        None
    };
    let _guard = lock().lock().await;
    match tokio::fs::remove_dir_all(root.join("project-archives")).await {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let Some(seed) = seed else {
        return Ok(());
    };
    let data = crate::nodes::node_data_dir();
    let archives = seed.archives.iter().collect::<Vec<_>>();
    let parts = partial::total(&data, &archives)?;
    if parts == 0 && !seed.evicts {
        return Ok(());
    }

    let mut sample = sample_for(seed.bytes).await?;
    // Files take whole blocks, which can double a tree of small ones.
    let ample = seed.bytes.saturating_mul(2);
    if sample.lacks(ample) > 0 {
        // This start does not continue its own parts any more.
        partial::discard(&data, &archives)?;
        sample = sample.beside(parts);
    }
    if seed.evicts {
        let inventory = Inventory::read(&data).await?;
        if inventory.evictable_bytes() >= sample.lacks(seed.bytes) {
            inventory.reclaim(sample.lacks(ample), &[]).await?;
        }
    }
    Ok(())
}

/// How long a node keeps an archive after a newer one of its project was offered,
/// and after its last use. Runs prepared just before a push still ask for it.
pub(super) const SUPERSEDED_GRACE: Duration = Duration::from_secs(60 * 60);

/// Follow the manager's catalogue: learn which projects are in use, drop
/// obsolete archives, then preload missing ones.
pub(crate) async fn prefetch(
    client: reqwest::Client,
    master: url::Url,
    token: String,
    mut offers: Vec<CatalogueEntry>,
    stop: CancellationToken,
) -> Result<()> {
    // Their hashes name files from here on.
    offers.retain(|offer| offer.archive.validate().is_ok());
    let root = crate::nodes::node_data_dir();
    if let Err(error) = follow_catalog(&root, &offers, SUPERSEDED_GRACE).await {
        tracing::debug!(status = error.status, "Project archive cleanup deferred");
    }
    prefetch_into(root, client, master, token, offers, stop).await
}

async fn follow_catalog(root: &Path, offers: &[CatalogueEntry], grace: Duration) -> Result<()> {
    for offer in offers {
        let path = offer.archive.path(root);
        let known = tokio::fs::metadata(&path)
            .await
            .and_then(|file| file.modified());
        if let (Ok(known), Some(used)) = (known, offer.last_use())
            && used > known
        {
            retention::date(&path, Some(used));
        }
    }

    let idle = Inventory::read(root).await?.idle();
    Catalog::follow(&root.join("project-archives"), offers, &idle).await?;
    if !Inventory::read(root).await?.holds_replaced(grace) {
        return Ok(());
    }

    let Some(_guards) = background_cache_guards(&crate::native::state_dir(), "")? else {
        return Ok(());
    };
    Inventory::read(root).await?.remove_replaced(grace).await?;
    Ok(())
}

async fn prefetch_into(
    root: PathBuf,
    client: reqwest::Client,
    master: url::Url,
    token: String,
    offers: Vec<CatalogueEntry>,
    stop: CancellationToken,
) -> Result<()> {
    // Each refusal measured the pool under the storage gate. A replacement has a
    // larger budget, so it may fit where another archive does not.
    let mut refused = [u64::MAX; 2];
    for offer in offers {
        let descriptor = &offer.archive;
        if stop.is_cancelled() {
            return Ok(());
        }
        if cached(&root, descriptor)
            .await
            .is_ok_and(|file| file.is_some())
        {
            continue;
        }
        let inventory = Inventory::for_preload(&root, descriptor).await?;
        let refused = &mut refused[usize::from(inventory.is_replacement())];
        if descriptor.bytes >= *refused {
            continue;
        }
        // The physical space bounds what the pool can give. When even that is
        // too small, measuring the pool again every time would be wasted work.
        let physical =
            crate::storage::policy::physical_space(&root).map_or(u64::MAX, |(_, free)| free);
        let most = Usable {
            disk: physical,
            budget: None,
        };
        if !preload_fits(&inventory, descriptor, most) {
            continue;
        }
        drop(inventory);

        let state = crate::native::state_dir();
        if crate::native::enabled() && crate::native::disk::active_allowances_only(&state) {
            let source = Prefetch {
                root: &root,
                state: &state,
                client: &client,
                master: &master,
                token: &token,
            };
            match source.reserved(&offer, &stop).await {
                Ok(true) => {}
                Ok(false) => return Ok(()),
                Err(_) if stop.is_cancelled() => return Ok(()),
                Err(error) => {
                    if error.code.as_deref() == Some(crate::native::ingress::CAPACITY_REFUSAL) {
                        *refused = descriptor.bytes;
                    }
                    tracing::debug!(project_id = %descriptor.project_id, status = error.status, "Project archive preload deferred");
                }
            }
            continue;
        }

        // Bind separately so the cache lock is released before storage.
        let Some((_disk, _guard)) = background_cache_guards(&state, &descriptor.project_id)? else {
            return Ok(());
        };
        let _transfer = if crate::native::enabled() {
            match crate::file_lock::exclusive(
                &state.join("archive-download.lock"),
                "Archive download in progress.",
            ) {
                Ok(owner) => Some(owner),
                Err(error) if error.is_conflict() => return Ok(()),
                Err(error) => return Err(error),
            }
        } else {
            None
        };
        clean_interrupted_downloads(&root).await?;
        match cached(&root, descriptor).await {
            Ok(Some(_)) => continue,
            Ok(None) => {}
            Err(error) => {
                tracing::debug!(project_id = %descriptor.project_id, status = error.status, "Project archive preload deferred");
                continue;
            }
        }
        let transfer = stop.child_token();
        let fetch = async {
            let sample = sample_for(0).await?;
            check_preload(&root, descriptor, sample.usable()).await?;
            let response = await_preparation(
                &transfer,
                fetch_cached(&client, &master, &token, descriptor, None),
            )
            .await?;
            let _background_write = if crate::native::enabled() {
                Some(
                    crate::native::disk::begin_independent_storage_write(
                        &crate::native::state_dir(),
                    )
                    .await?,
                )
            } else {
                None
            };
            let purpose = Purpose::Preload;
            download(&root, descriptor, response, sample, purpose, &transfer).await?;
            retention::date(&descriptor.path(&root), offer.last_use());
            Ok::<_, Error>(())
        };
        tokio::pin!(fetch);
        tokio::select! {
            () = foreground_waiter(&state), if crate::native::enabled() => {
                transfer.cancel();
                // Keep both mutation guards until accepted writes and any
                // publication already in flight have settled.
                let _ = fetch.await;
                return Ok(());
            }
            result = &mut fetch => {
                if let Err(error) = result
                    && !stop.is_cancelled()
                {
                    tracing::debug!(project_id = %descriptor.project_id, status = error.status, "Project archive preload deferred");
                }
            },
        }
    }
    Ok(())
}

async fn fetch_cached(
    client: &reqwest::Client,
    master: &url::Url,
    token: &str,
    descriptor: &Archive,
    basis: Option<&Basis>,
) -> Result<reqwest::Response> {
    let mut selection = serde_json::json!({ "hash": descriptor.hash });
    if let Some(basis) = basis {
        basis.offer(&mut selection);
    }
    let path = format!("internal/node-workspace/cache/{}", descriptor.project_id);
    client
        .post(master.join(&path).map_err(Error::internal)?)
        .timeout(std::time::Duration::from_secs(300))
        .bearer_auth(token)
        .json(&selection)
        .send()
        .await
        .map_err(|_| Error::unavailable("Project archive preload interrupted."))
}

type MutationGuards = (
    crate::native::disk::StorageOwnership,
    tokio::sync::MutexGuard<'static, ()>,
);

/// Best-effort work never queues behind active filesystem mutation.
pub(super) fn background_guards(state: &Path, project: &str) -> Result<Option<MutationGuards>> {
    let storage = match crate::native::disk::try_storage_lock(
        state,
        "native_storage_archive_prefetch",
        project,
        "Native storage busy.",
    ) {
        Ok(storage) => storage,
        Err(error) if error.is_conflict() => return Ok(None),
        Err(error) => return Err(error),
    };
    Ok(lock().try_lock().ok().map(|cache| (storage, cache)))
}

type BackgroundCacheGuards = (
    Option<crate::native::disk::StorageOwnership>,
    tokio::sync::MutexGuard<'static, ()>,
);

fn background_cache_guards(state: &Path, project: &str) -> Result<Option<BackgroundCacheGuards>> {
    if crate::native::enabled() {
        Ok(background_guards(state, project)?.map(|(storage, cache)| (Some(storage), cache)))
    } else {
        Ok(lock().try_lock().ok().map(|cache| (None, cache)))
    }
}

/// Held while a preload owns a reservation.
const PREFETCH_LOCK: &str = "archive-prefetch.lock";
/// Held by an operation that needs the space of a running preload.
const PREFETCH_STOP_LOCK: &str = "archive-prefetch-stop.lock";

/// Stop a running preload and wait until its space is free. Returns whether
/// there was one. The caller may hold the storage gate.
pub(crate) async fn stop_prefetch(state: &Path) -> Result<bool> {
    let running = || match crate::file_lock::exclusive(&state.join(PREFETCH_LOCK), "") {
        Ok(_) => Ok(false),
        Err(error) if error.is_conflict() => Ok(true),
        Err(error) => Err(error),
    };
    if !running()? {
        return Ok(false);
    }

    let mut request = None;
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
    while running()? {
        if tokio::time::Instant::now() > deadline {
            tracing::warn!("Project archive preload is still stopping");
            break;
        }
        if request.is_none() {
            // The preload probes this lock, so one attempt can find it taken.
            request = crate::file_lock::shared(&state.join(PREFETCH_STOP_LOCK), "").ok();
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    Ok(true)
}

struct Prefetch<'a> {
    root: &'a Path,
    state: &'a Path,
    client: &'a reqwest::Client,
    master: &'a url::Url,
    token: &'a str,
}

impl Prefetch<'_> {
    /// Download beside running conversations. The controller's staging budget
    /// already excludes their allowances; a receipt then reserves the whole
    /// archive from a share of the rest, so the transfer itself holds no storage
    /// lock. Returns false when foreground work comes first.
    async fn reserved(&self, offer: &CatalogueEntry, stop: &CancellationToken) -> Result<bool> {
        let descriptor = &offer.archive;
        if cached(self.root, descriptor).await?.is_some() {
            return Ok(true);
        }
        let Some((storage, cache)) = background_guards(self.state, &descriptor.project_id)? else {
            return Ok(false);
        };
        clean_interrupted_downloads(self.root).await?;
        // Released only after the receipt and its files are gone.
        let _running = match crate::file_lock::exclusive(
            &self.state.join(PREFETCH_LOCK),
            "Archive preload in progress.",
        ) {
            Ok(owner) => owner,
            Err(error) if error.is_conflict() => return Ok(false),
            Err(error) => return Err(error),
        };
        let sample = await_preparation(stop, sample_for(0)).await?;
        check_preload(self.root, descriptor, sample.usable()).await?;
        let room = sample.available_bytes / crate::native::ROOM_SHARE;
        // A new node has had no conversation that would have created this.
        let runs = self.root.join("runs");
        tokio::fs::create_dir_all(&runs).await?;
        let staging = tempfile::Builder::new()
            .prefix(crate::native::disk::SEED_TEMP_PREFIX)
            .tempdir_in(&runs)?;
        let per_zip = archive_overhead(crate::native::disk::archive_allocation_unit(
            staging.path(),
        )?)?;
        let peak = add_bytes(descriptor.bytes, per_zip)?;
        let admission = crate::native::ingress::Admission::archive_staging(
            self.root,
            self.state,
            staging.path(),
            true,
        )?;
        let credit =
            archive_directory_credit(crate::platform::fs::blocks(&staging.path().metadata()?));
        if peak > room || !admission.reserve_staging(peak - credit)? {
            return Err(crate::native::ingress::capacity_refusal());
        }

        // Only a transfer that fits invalidates the manager's observation.
        let _writing = crate::native::disk::begin_independent_storage_write(self.state).await?;
        let mut reservation = Preparation::reserve_staging_with_credit(
            self.state,
            &crate::config::id(),
            peak,
            self.root,
            staging.path(),
            None,
            credit,
        )
        .await?;
        let mut admission = admission.with_new_reservation(&reservation)?;
        if !admission.reserve_staging(peak - credit)? {
            return Err(crate::native::ingress::capacity_refusal());
        }

        // From here the receipt owns the private directory.
        let target = staging.keep().join(&descriptor.hash);
        admission.admit_archive(per_zip - credit)?;
        let file = tokio::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&target)
            .await?;
        drop((cache, storage));

        // A conversation that needs an archive now gets the bandwidth, and one
        // that needs space gets the reservation.
        let transfer_lock = self.state.join("archive-download.lock");
        let stop_request = self.state.join(PREFETCH_STOP_LOCK);
        let foreground = async {
            tokio::select! {
                () = until_owned(&transfer_lock) => {}
                () = until_owned(&stop_request) => {}
            }
        };
        {
            let transfer = stop.child_token();
            let fetch = async {
                let basis = Basis::find(self.root, descriptor, &transfer).await;
                let response = await_preparation(
                    &transfer,
                    fetch_cached(
                        self.client,
                        self.master,
                        self.token,
                        descriptor,
                        basis.as_ref(),
                    ),
                )
                .await?;
                if !response.status().is_success() {
                    return Err(Error::unavailable("Project archive download rejected."));
                }
                let before = Received::default();
                receive(
                    file,
                    descriptor,
                    before,
                    Transfer::new(response, basis)?,
                    None,
                    &transfer,
                    &mut |bytes| admission.admit_archive(bytes),
                )
                .await
            };
            tokio::pin!(fetch);
            tokio::select! {
                () = foreground => {
                    transfer.cancel();
                    let _ = fetch.await;
                    return Ok(false);
                }
                received = &mut fetch => received?,
            }
        }

        let mut delay = std::time::Duration::from_millis(50);
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(300);
        let _guards = loop {
            check_preparing(stop)?;
            if let Some(guards) = background_guards(self.state, &descriptor.project_id)? {
                break guards;
            }
            if tokio::time::Instant::now() > deadline {
                return Ok(false);
            }
            let stopped = tokio::time::timeout(delay, until_owned(&stop_request)).await;
            if stopped.is_ok() {
                return Ok(false);
            }
            delay = (delay * 2).min(std::time::Duration::from_secs(1));
        };
        // A foreground transfer that found this archive missing publishes it.
        let _transfer =
            match crate::file_lock::exclusive(&transfer_lock, "Archive download in progress.") {
                Ok(owner) => owner,
                Err(error) if error.is_conflict() => return Ok(false),
                Err(error) => return Err(error),
            };
        if cached(self.root, descriptor).await?.is_some() {
            return Ok(true);
        }
        let private = target.parent().expect("private staging directory");
        admission.check_archive_commit(private, 0)?;
        reservation.publishing_links()?;
        Purpose::Preload
            .admit(self.root, descriptor, sample.usable())
            .await?;
        retention::date(&target, offer.last_use());
        let published = descriptor.path(self.root);
        match tokio::fs::remove_file(&published).await {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        std::fs::hard_link(&target, &published)?;
        crate::platform::fs::sync_directory_async(self.root.join("project-archives")).await?;
        partial::discard(self.root, &[descriptor])?;
        Ok(true)
    }
}

/// OS locks make the foreground priority visible to the controller process as
/// well as the connector. Cancellation releases both the partial file and the
/// exclusive mutation lock; no partially downloaded archive becomes visible.
pub(crate) async fn foreground_waiter(state: &Path) {
    until_owned(&state.join("storage-foreground.lock")).await;
}

async fn until_owned(lock: &Path) {
    loop {
        match crate::file_lock::exclusive(lock, "Foreground storage operation waiting.") {
            Ok(probe) => drop(probe),
            Err(_) => return,
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

#[cfg(test)]
mod stage_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_peak_credits_the_directory_once_and_preserves_zip_overhead() {
        let payload = 2048;
        let peak = payload + ARCHIVE_STAGING_OVERHEAD;
        // An ext4 directory and a receipt each consumed one 4 KiB block.
        let free = 16 * 1024 - 2 * 4096;
        let remaining = peak - archive_directory_credit(8);
        assert_eq!(remaining, free);
        // The ordinary path can fit into 12 KiB without the receipt.
        // Its first check fits, but the post-receipt check must fall back.
        let ordinary = 12 * 1024;
        assert_eq!(ordinary, peak);
        assert_eq!(archive_directory_credit(0), 0);
        assert_eq!(
            peak - archive_directory_credit(128),
            payload + ENTRY_OVERHEAD
        );
    }

    #[test]
    fn large_clusters_are_reserved_per_zip_before_a_peer_can_claim_space() {
        let cluster = 64 * 1024;
        let per_zip = 1024 + archive_overhead(cluster).unwrap();
        let unwritten = 2 * per_zip - archive_directory_credit(cluster / 512);
        assert!(unwritten >= 2 * cluster);
        assert_eq!(archive_overhead(4096).unwrap(), ARCHIVE_STAGING_OVERHEAD);
    }

    #[test]
    fn negotiated_archive_staging_only_charges_missing_encoded_bytes() {
        let archive = Archive {
            project_id: crate::config::id(),
            revision: "a".repeat(40),
            origin_hash: None,
            key: "b".repeat(64),
            hash: "c".repeat(64),
            bytes: 512,
            logical_bytes: 40 * 1024 * 1024,
        };
        assert_eq!(
            archive_staging_bytes(std::slice::from_ref(&archive), &[&archive], true).unwrap(),
            512
        );
        assert_eq!(
            archive_staging_bytes(std::slice::from_ref(&archive), &[], true).unwrap(),
            0
        );
        assert_eq!(
            archive_staging_bytes(std::slice::from_ref(&archive), &[&archive], false).unwrap(),
            40 * 1024 * 1024 + 512,
        );
    }

    #[tokio::test]
    async fn failed_project_does_not_starve_later_background_downloads() {
        // Prefetch deliberately yields to this process-global mutation lock,
        // including mutations of unrelated temporary roots in other tests.
        let _unrelated_cache_mutation = lock().lock().await;
        crate::test_process::run_ignored(
            "project_archives::node::tests::failed_project_background_downloads_child",
        );
    }

    #[tokio::test]
    #[ignore = "isolated process-global archive mutation lock child"]
    async fn failed_project_background_downloads_child() {
        use axum::{
            Router, body::Body, extract::Path as RoutePath, http::StatusCode, routing::post,
        };
        let root = tempfile::tempdir().unwrap();
        let payload = b"second project archive";
        let first = Archive {
            project_id: crate::config::id(),
            key: "a".repeat(64),
            revision: "b".repeat(40),
            origin_hash: None,
            hash: blake3::hash(payload).to_hex().to_string(),
            bytes: payload.len() as u64,
            logical_bytes: 100,
        };
        let second = Archive {
            project_id: crate::config::id(),
            ..first.clone()
        };
        let first_id = first.project_id.clone();
        let expected_requests = [first.project_id.clone(), second.project_id.clone()];
        let (requests, mut received_requests) = tokio::sync::mpsc::unbounded_channel();
        let app = Router::new().route(
            "/internal/node-workspace/cache/{project}",
            post(move |RoutePath(project): RoutePath<String>| {
                requests.send(project.clone()).unwrap();
                let failed = project == first_id;
                async move {
                    if failed {
                        (StatusCode::INSUFFICIENT_STORAGE, Body::empty())
                    } else {
                        (StatusCode::OK, Body::from("second project archive"))
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let master = format!("http://{}", listener.local_addr().unwrap())
            .parse()
            .unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        prefetch_into(
            root.path().to_owned(),
            reqwest::Client::new(),
            master,
            "fixture".into(),
            [first, second.clone()]
                .into_iter()
                .map(|archive| CatalogueEntry {
                    archive,
                    last_used_at: None,
                })
                .collect(),
            CancellationToken::new(),
        )
        .await
        .unwrap();
        for project in expected_requests {
            assert_eq!(received_requests.try_recv().unwrap(), project);
        }
        assert_eq!(
            tokio::fs::read(second.path(root.path())).await.unwrap(),
            payload
        );
        server.abort();
    }

    #[tokio::test]
    async fn foreground_storage_preempts_a_stalled_background_transfer() {
        let root = tempfile::tempdir().unwrap();
        let state = root.path().to_owned();
        let storage = crate::file_lock::exclusive(&state.join("storage.lock"), "busy").unwrap();
        let background = tokio::spawn({
            let state = state.clone();
            async move {
                let _storage = storage;
                foreground_waiter(&state).await;
            }
        });
        // This is the real foreground lock, not a process-local notification.
        let foreground = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            crate::native::disk::lock(&state),
        )
        .await
        .unwrap()
        .unwrap();
        background.await.unwrap();
        drop(foreground);
    }

    async fn archive_response(
        bytes: Vec<u8>,
    ) -> (Archive, reqwest::Response, tokio::task::JoinHandle<()>) {
        use axum::{Router, body::Body, routing::post};

        let archive = Archive {
            project_id: crate::config::id(),
            key: "b".repeat(64),
            revision: "a".repeat(40),
            origin_hash: None,
            hash: blake3::hash(&bytes).to_hex().to_string(),
            bytes: bytes.len() as u64,
            logical_bytes: bytes.len() as u64,
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().route("/", post(move || async move { Body::from(bytes) }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let response = reqwest::Client::new().post(&url).send().await.unwrap();
        (archive, response, server)
    }

    #[tokio::test]
    async fn archive_admission_starts_after_reclaim_on_its_private_file() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let state = root.path().join("state");
        std::fs::create_dir_all(data.join("project-archives")).unwrap();
        std::fs::create_dir(&state).unwrap();
        let old = data.join("project-archives/old.zip");
        std::fs::write(&old, vec![0; 4 * 1024 * 1024]).unwrap();
        let (archive, response, server) = archive_response(vec![42; 1536 * 1024]).await;
        let policy = crate::storage::policy::for_node(
            &serde_json::json!({"reserveMiB":64,"reservePercent":1}),
        )
        .unwrap();
        let mut admission = None;
        let mut target_path = None;
        let result = download_admitted(
            &data,
            &archive,
            response,
            StagingSample::of(0),
            Purpose::Start,
            &CancellationToken::new(),
            &mut |target, bytes| {
                if admission.is_none() {
                    assert!(!old.exists(), "accounting sampled before reclaim");
                    assert!(
                        target.is_file(),
                        "accounting must target the private download inode"
                    );
                    target_path = Some(target.to_owned());
                    admission = Some(crate::native::ingress::Admission::new(
                        &data,
                        &state,
                        target,
                        &data,
                        3 * 1024 * 1024,
                        &policy,
                    )?);
                }
                assert_eq!(target_path.as_deref(), Some(target));
                admission.as_mut().unwrap().admit(bytes)
            },
        )
        .await;
        assert!(result.is_ok(), "{result:?}");
        assert!(archive.path(&data).is_file());
        server.abort();
    }

    #[tokio::test]
    async fn cancelled_stalled_archive_drains_its_partial_and_releases_storage() {
        use axum::{
            Router,
            body::{Body, Bytes},
            routing::post,
        };

        let root = tempfile::tempdir().unwrap();
        let archive = Archive {
            project_id: crate::config::id(),
            key: "b".repeat(64),
            revision: "a".repeat(40),
            origin_hash: None,
            hash: blake3::hash(b"partrest").to_hex().to_string(),
            bytes: 8,
            logical_bytes: 8,
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new().route(
            "/",
            post(|| async {
                let first = futures_util::stream::once(async {
                    Ok::<_, std::io::Error>(Bytes::from_static(b"part"))
                });
                Body::from_stream(first.chain(futures_util::stream::pending()))
            }),
        );
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let response = reqwest::Client::new().post(&url).send().await.unwrap();
        let stop = CancellationToken::new();
        let state = root.path().to_owned();
        let worker_stop = stop.clone();
        let (writing, wrote) = tokio::sync::oneshot::channel();
        let worker = tokio::spawn(async move {
            let _lease = crate::native::disk::lock(&state).await.unwrap();
            let mut writing = Some(writing);
            download_admitted(
                &state,
                &archive,
                response,
                StagingSample::of(MAX_ARCHIVE_BYTES),
                Purpose::Start,
                &worker_stop,
                &mut |_, bytes| {
                    if bytes == 4
                        && let Some(writing) = writing.take()
                    {
                        let _ = writing.send(());
                    }
                    Ok(())
                },
            )
            .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), wrote)
            .await
            .unwrap()
            .unwrap();
        stop.cancel();
        let error = tokio::time::timeout(std::time::Duration::from_secs(5), worker)
            .await
            .unwrap()
            .unwrap()
            .unwrap_err();
        assert_eq!(error.message, "Node workspace preparation stopped.");
        assert_eq!(
            std::fs::read_dir(root.path().join("project-archives"))
                .unwrap()
                .count(),
            0
        );
        let _new_owner = tokio::time::timeout(
            std::time::Duration::from_secs(1),
            crate::native::disk::lock(root.path()),
        )
        .await
        .unwrap()
        .unwrap();
        server.abort();
    }

    #[tokio::test]
    async fn archive_admission_refusal_never_publishes_the_partial_download() {
        let root = tempfile::tempdir().unwrap();
        let (archive, response, server) = archive_response(vec![42; 128 * 1024]).await;
        let mut payload = 0;
        let result = download_admitted(
            root.path(),
            &archive,
            response,
            StagingSample::of(MAX_ARCHIVE_BYTES),
            Purpose::Start,
            &CancellationToken::new(),
            &mut |_, bytes| {
                if bytes != 2 * 5120 {
                    payload += bytes;
                    if payload > 65536 {
                        return Err(Error::new(507, "fixture reserve increased"));
                    }
                }
                Ok(())
            },
        )
        .await;
        assert_eq!(result.unwrap_err().status, 507);
        assert_eq!(
            std::fs::read_dir(root.path().join("project-archives"))
                .unwrap()
                .count(),
            0
        );
        server.abort();
    }

    #[tokio::test]
    async fn interrupted_and_corrupt_downloads_never_publish_cache_objects() {
        use axum::{Router, body::Body, routing::post};
        let root = tempfile::tempdir().unwrap();
        let bytes = b"expected contents";
        let archive = Archive {
            project_id: crate::config::id(),
            key: "b".repeat(64),
            revision: "a".repeat(40),
            origin_hash: None,
            hash: blake3::hash(bytes).to_hex().to_string(),
            bytes: bytes.len() as u64,
            logical_bytes: 100,
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = Router::new()
            .route("/truncated", post(|| async { Body::from("expected") }))
            .route(
                "/corrupt",
                post(|| async { Body::from("modified contents") }),
            )
            .route("/valid", post(|| async { Body::from("expected contents") }));
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        for path in ["truncated", "corrupt", "valid"] {
            let response = reqwest::Client::new()
                .post(format!("{url}/{path}"))
                .send()
                .await
                .unwrap();
            let result = download(
                root.path(),
                &archive,
                response,
                StagingSample::of(MAX_ARCHIVE_BYTES),
                Purpose::Start,
                &CancellationToken::new(),
            )
            .await;
            assert_eq!(result.is_ok(), path == "valid");
            assert_eq!(archive.path(root.path()).exists(), path == "valid");
        }
        server.abort();
    }
}
