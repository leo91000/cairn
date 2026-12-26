//! Bounded project archives. Extraction never follows repository symlinks and
//! durability is committed once by the caller, rather than once per file.
use crate::platform::libc;
use crate::platform::os::unix::fs::{FileExt, OpenOptionsExt, PermissionsExt, symlink};
use crate::{
    error::{Error, Result},
    execution::PRIVATE_STATE,
};
use std::{
    collections::HashSet,
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
};
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

pub(crate) const MAX_ENTRIES: usize = 500_000;

struct BoundedFile {
    file: File,
    position: u64,
    limit: u64,
    entry_limit: u64,
    exceeded: bool,
}

impl BoundedFile {
    fn new(file: File, limit: u64) -> Self {
        Self {
            file,
            position: 0,
            limit,
            entry_limit: u64::MAX,
            exceeded: false,
        }
    }
}

impl Write for BoundedFile {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if self.position.saturating_add(bytes.len() as u64) > self.limit {
            self.exceeded = true;
            return Err(std::io::Error::other(
                "Project archive exceeds cache limit.",
            ));
        }
        let written = self.file.write(bytes)?;
        self.position += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

impl Seek for BoundedFile {
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        self.position = self.file.seek(position)?;
        Ok(self.position)
    }
}

fn archive_error(error: impl std::fmt::Display) -> Error {
    Error::bad(format!("Invalid project archive: {error}"))
}

pub(super) fn pack(source: &Path, file: File) -> Result<u64> {
    pack_bounded(source, file, super::MAX_ARCHIVE_BYTES)
}

fn pack_bounded(source: &Path, file: File, limit: u64) -> Result<u64> {
    encode(source, &mut BoundedFile::new(file, limit))
}

/// Only a confirmed format limit can suppress future speculative builds.
/// In particular, keep filesystem errors retryable and preserve the original
/// error for the normal foreground packer.
pub(super) fn pack_for_refresh(source: &Path, file: File, limit: u64) -> Result<Option<u64>> {
    // The writer uses the default non-ZIP64 file options. Detect this
    // permanent limit before copying, instead of treating it as an I/O error.
    let mut output = BoundedFile {
        entry_limit: u64::from(u32::MAX),
        ..BoundedFile::new(file, limit)
    };
    match encode(source, &mut output) {
        Ok(logical) => Ok(Some(logical)),
        Err(error) if output.exceeded || error.status == 413 => Ok(None),
        Err(error) => Err(error),
    }
}

fn encode(source: &Path, output: &mut BoundedFile) -> Result<u64> {
    let mut stored_pack = false;
    let result = write_archive(source, output, Some(&mut stored_pack));

    // Samples can miss a compressible region. If the ZIP hit the hard
    // limit, give the original encoding one chance in the same temp file.
    if stored_pack && output.exceeded {
        output.exceeded = false;
        output.file.set_len(0)?;
        output.rewind()?;
        return write_archive(source, output, None);
    }
    result
}

const MIN_PACK_BYTES: u64 = 16 * 1024 * 1024;

fn store_git_pack(path: &Path, input: &File, len: u64) -> std::io::Result<bool> {
    if len < MIN_PACK_BYTES
        || path.parent() != Some(Path::new(".git/objects/pack"))
        || path.extension().is_none_or(|ext| ext != "pack")
    {
        return Ok(false);
    }

    // Probe one 64 KiB window per MiB, up to 64 windows. Git can disable compression,
    // and even compressed packs with many small objects can shrink again.
    // Allow a little metadata at the edges within the measured level-1
    // overhead on incompressible data. Never extrapolate it to larger packs.
    let samples = (len / (1024 * 1024)).min(64);
    let mut sample = vec![0; 64 * 1024];
    let mut savings = 0;
    for index in 0..samples {
        let offset = index * (len - sample.len() as u64) / (samples - 1);
        input.read_exact_at(&mut sample, offset)?;
        if index == 0 && !sample.starts_with(b"PACK") {
            return Ok(false);
        }

        let mut probe =
            flate2::write::DeflateEncoder::new(std::io::sink(), flate2::Compression::fast());
        probe.write_all(&sample)?;
        probe.try_finish()?;
        let saved = (sample.len() as u64).saturating_sub(probe.total_out());
        if saved > 0 && index != 0 && index != samples - 1 {
            return Ok(false);
        }
        savings += saved;
        if savings > (len / 2048).min(16 * 1024) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn write_archive(
    source: &Path,
    output: &mut BoundedFile,
    mut stored_pack: Option<&mut bool>,
) -> Result<u64> {
    let limit = output.limit;
    let entry_limit = output.entry_limit;
    let mut archive = ZipWriter::new(output);
    let mut pending = vec![source.to_owned()];
    let mut logical = 0u64;
    let mut count = 0;
    while let Some(directory) = pending.pop() {
        let mut entries = std::fs::read_dir(directory)?.collect::<std::io::Result<Vec<_>>>()?;
        entries.sort_by_key(std::fs::DirEntry::file_name);
        for entry in entries {
            count += 1;
            if count > MAX_ENTRIES {
                return Err(Error::too_large("Too many project archive entries."));
            }
            let path = entry.path();
            let relative = path.strip_prefix(source).map_err(Error::internal)?;
            if PRIVATE_STATE
                .iter()
                .any(|state| relative.starts_with(state))
            {
                continue;
            }
            let name = relative
                .to_str()
                .ok_or_else(|| Error::bad("Invalid project path."))?;
            let metadata = std::fs::symlink_metadata(&path)?;
            let options = SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .compression_level(Some(1))
                .unix_permissions(metadata.permissions().mode() & 0o777);
            if metadata.is_symlink() {
                if relative == Path::new(".agents") {
                    continue;
                }
                let target = crate::platform::fs::portable_target(std::fs::read_link(&path)?);
                let target = target
                    .to_str()
                    .ok_or_else(|| Error::bad("Invalid project symlink."))?;
                logical = logical
                    .checked_add(target.len() as u64)
                    .filter(|size| *size <= super::LOGICAL_BYTES)
                    .ok_or_else(|| {
                        Error::too_large("Project archive exceeds logical size limit.")
                    })?;
                archive
                    .add_symlink(name, target, options)
                    .map_err(archive_error)?;
            } else if metadata.is_dir() {
                archive
                    .add_directory(format!("{name}/"), options)
                    .map_err(archive_error)?;
                pending.push(path);
            } else if metadata.is_file() {
                if metadata.len() > entry_limit {
                    return Err(Error::too_large("Project file exceeds ZIP entry limit."));
                }
                let mut input = OpenOptions::new()
                    .read(true)
                    .custom_flags(libc::O_NOFOLLOW)
                    .open(&path)?;
                if logical.saturating_add(metadata.len()) > super::LOGICAL_BYTES {
                    return Err(Error::too_large(
                        "Project archive exceeds logical size limit.",
                    ));
                }
                // Prefer the original encoding when already close to capacity.
                let options = if let Some(stored) = stored_pack.as_deref_mut()
                    && logical + metadata.len() <= limit - limit / 8
                    && store_git_pack(relative, &input, metadata.len())?
                {
                    *stored = true;
                    options
                        .compression_method(zip::CompressionMethod::Stored)
                        .compression_level(None)
                } else {
                    options
                };
                archive.start_file(name, options).map_err(archive_error)?;
                logical = logical
                    .checked_add(std::io::copy(&mut input, &mut archive)?)
                    .ok_or_else(|| Error::too_large("Project archive is too large."))?;
            } else {
                return Err(Error::bad("Unsupported project file."));
            }
        }
    }
    archive.finish().map_err(archive_error)?.file.sync_all()?;
    Ok(logical)
}

#[derive(Clone)]
struct Stoppable<'a, R> {
    input: R,
    stop: &'a tokio_util::sync::CancellationToken,
}

#[derive(Debug)]
struct ExtractionStopped;

impl std::fmt::Display for ExtractionStopped {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("Project extraction stopped.")
    }
}

impl std::error::Error for ExtractionStopped {}

fn extraction_stopped(error: &std::io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(<dyn std::error::Error + Send + Sync>::is::<ExtractionStopped>)
}

fn extraction_io_error(error: std::io::Error) -> Error {
    if extraction_stopped(&error) {
        return Error::conflict("Project extraction stopped.");
    }
    error.into()
}

fn extraction_archive_error(error: zip::result::ZipError) -> Error {
    if let zip::result::ZipError::Io(error) = &error
        && extraction_stopped(error)
    {
        return Error::conflict("Project extraction stopped.");
    }
    archive_error(error)
}

impl<R: Read> Read for Stoppable<'_, R> {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        if self.stop.is_cancelled() {
            return Err(std::io::Error::other(ExtractionStopped));
        }
        self.input.read(bytes)
    }
}

impl<R: Seek> Seek for Stoppable<'_, R> {
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        if self.stop.is_cancelled() {
            return Err(std::io::Error::other(ExtractionStopped));
        }
        self.input.seek(position)
    }
}

/// Facts of a finished archive, from its central directory alone. The packer
/// leaves provider state out; an archive that holds some anyway, or a parent
/// that could redirect to it, must be reported rather than assumed clean.
pub(super) fn contents(file: File) -> Result<super::seed::Contents> {
    let archive = ZipArchive::new(file).map_err(archive_error)?;
    let private_state = PRIVATE_STATE
        .iter()
        .filter(|state| {
            archive.file_names().any(|name| {
                let path = Path::new(name);
                path.starts_with(state) || name == ".agents" && state.starts_with(".agents/")
            })
        })
        .map(|state| (*state).to_owned())
        .collect();
    Ok(super::seed::Contents {
        entries: archive.len() as u64,
        private_state,
    })
}

/// Accepted archives include every parent directory explicitly. One allocation
/// unit per entry covers rounded file tails and directory blocks; the extra
/// KiB covers inode/directory-entry and journal frame metadata conservatively.
/// No payload is decompressed or written by this preflight.
pub(super) fn allocation_budget(
    file: File,
    logical: u64,
    unit: u64,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<u64> {
    let archive =
        ZipArchive::new(Stoppable { input: file, stop }).map_err(extraction_archive_error)?;
    if archive.len() > MAX_ENTRIES {
        return Err(Error::too_large("Too many project archive entries."));
    }
    let entry_bytes = unit.max(4096).saturating_add(1024);
    Ok(logical.saturating_add((archive.len() as u64 + 1).saturating_mul(entry_bytes)))
}

/// Payload accepted by one admission, and written before the next one.
const BATCH_BYTES: u64 = 1024 * 1024;
const BATCH_ENTRIES: usize = 64;

/// How one archive may be expanded.
pub(super) struct Extraction<'a> {
    pub budget: u64,
    pub allocation_unit: u64,
    pub stop: &'a tokio_util::sync::CancellationToken,
    /// Called with every allocation before it is written, possibly by several
    /// threads at once.
    pub admit: &'a (dyn Fn(u64) -> Result<()> + Sync),
    pub pace: &'a dyn crate::parallel::Pace,
}

/// A private read position on a shared descriptor, so that threads can read
/// different entries of one archive.
#[derive(Clone)]
struct PositionedFile<'a> {
    file: &'a File,
    position: u64,
    length: u64,
}

impl Read for PositionedFile<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        let count = self.file.read_at(bytes, self.position)?;
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for PositionedFile<'_> {
    fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
        let position = match position {
            SeekFrom::Start(position) => Some(position),
            SeekFrom::End(offset) => self.length.checked_add_signed(offset),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
        };
        self.position =
            position.ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidInput))?;
        Ok(self.position)
    }
}

type Reader<'a> = ZipArchive<Stoppable<'a, PositionedFile<'a>>>;

/// A file or link below directories that this extraction created.
struct Leaf {
    index: usize,
    destination: PathBuf,
    mode: u32,
    size: u64,
}

struct Layout {
    directories: Vec<(PathBuf, u32)>,
    leaves: Vec<Leaf>,
    bytes: u64,
}

pub(crate) fn extract(file: &File, target: &Path, budget: u64) -> Result<u64> {
    extract_checked(
        file,
        target,
        &Extraction {
            budget,
            allocation_unit: 4096,
            stop: &tokio_util::sync::CancellationToken::new(),
            admit: &|_| Ok(()),
            pace: &crate::parallel::Foreground,
        },
    )
}

/// Validate every entry before writing any. A parent must be a directory entry
/// that precedes its children, so no write can pass through an archived link.
fn layout(archive: &mut Reader<'_>, target: &Path, limits: &Extraction<'_>) -> Result<Layout> {
    let mut bytes = 0u64;
    let mut seen = HashSet::new();
    let mut parents = HashSet::from([PathBuf::new()]);
    let mut directories = Vec::new();
    let mut leaves = Vec::new();
    for index in 0..archive.len() {
        let entry = archive
            .by_index_raw(index)
            .map_err(extraction_archive_error)?;
        let path = entry
            .enclosed_name()
            .ok_or_else(|| Error::bad("Project archive escapes its root."))?;
        if path.as_os_str().is_empty()
            || path
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
            || !seen.insert(path.clone())
        {
            return Err(Error::bad("Invalid or duplicate project archive path."));
        }
        if !path.parent().is_some_and(|parent| parents.contains(parent)) {
            return Err(Error::bad("Project archive parent is not a directory."));
        }
        bytes = bytes
            .checked_add(entry.size())
            .filter(|size| *size <= limits.budget)
            .ok_or_else(|| Error::too_large("Project archive exceeds disk budget."))?;

        let destination = target.join(&path);
        let mode = entry.unix_mode().unwrap_or(0o600);
        if entry.is_dir() {
            parents.insert(path);
            directories.push((destination, mode & 0o777));
            continue;
        }
        if mode & libc::S_IFMT == libc::S_IFLNK {
            if entry.size() > 4096 {
                return Err(Error::bad("Project archive symlink is too long."));
            }
        } else if mode & libc::S_IFMT != 0 && mode & libc::S_IFMT != libc::S_IFREG {
            return Err(Error::bad("Unsupported project archive entry."));
        }
        leaves.push(Leaf {
            index,
            destination,
            mode,
            size: entry.size(),
        });
    }
    Ok(Layout {
        directories,
        leaves,
        bytes,
    })
}

/// Large files first, so that none starts last and runs alone. Small ones keep
/// the archive order, which leaves each directory to few threads.
fn batches(mut leaves: Vec<Leaf>) -> Vec<Vec<Leaf>> {
    leaves.sort_by_key(|leaf| {
        let large = leaf.size >= BATCH_BYTES;
        std::cmp::Reverse(if large { leaf.size } else { 0 })
    });
    let mut batches: Vec<Vec<Leaf>> = Vec::new();
    let mut filled = u64::MAX;
    for leaf in leaves {
        match batches.last_mut() {
            Some(batch)
                if batch.len() < BATCH_ENTRIES
                    && filled.saturating_add(leaf.size) <= BATCH_BYTES =>
            {
                filled += leaf.size;
                batch.push(leaf);
            }
            _ => {
                filled = leaf.size;
                batches.push(vec![leaf]);
            }
        }
    }
    batches
}

fn write_batch(
    archive: &mut Reader<'_>,
    batch: &[Leaf],
    entry_allocation: u64,
    buffer: &mut [u8],
    limits: &Extraction<'_>,
) -> Result<()> {
    let metadata = entry_allocation.saturating_mul(batch.len() as u64);
    let payload = batch.iter().map(|leaf| leaf.size).sum::<u64>();
    // A larger payload is a single file, admitted in parts as it is written.
    let admitted_together = payload <= BATCH_BYTES;
    (limits.admit)(metadata.saturating_add(if admitted_together { payload } else { 0 }))?;

    for leaf in batch {
        if limits.stop.is_cancelled() {
            return Err(Error::conflict("Project extraction stopped."));
        }
        let entry = archive
            .by_index(leaf.index)
            .map_err(extraction_archive_error)?;
        // A lying size must not write beyond what was admitted.
        let mut input = entry.take(leaf.size + 1);
        if leaf.mode & libc::S_IFMT == libc::S_IFLNK {
            let mut link = String::new();
            input
                .read_to_string(&mut link)
                .map_err(extraction_io_error)?;
            if link.len() as u64 != leaf.size {
                return Err(Error::bad("Project archive size changed."));
            }
            symlink(link, &leaf.destination)?;
            continue;
        }

        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(leaf.mode & 0o777)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&leaf.destination)?;
        let mut copied = 0u64;
        let mut admitted = if admitted_together { leaf.size } else { 0 };
        loop {
            let count = input.read(buffer).map_err(extraction_io_error)?;
            if count == 0 {
                break;
            }
            copied += count as u64;
            if copied > leaf.size {
                break;
            }
            if copied > admitted {
                limits.pace.advance();
                let part = (leaf.size - admitted).min(BATCH_BYTES);
                (limits.admit)(part)?;
                admitted += part;
            }
            file.write_all(&buffer[..count])?;
        }
        if copied != leaf.size {
            return Err(Error::bad("Project archive size changed."));
        }
        file.set_permissions(std::fs::Permissions::from_mode(leaf.mode & 0o777))?;
    }
    Ok(())
}

pub(super) fn extract_checked(file: &File, target: &Path, limits: &Extraction<'_>) -> Result<u64> {
    let input = PositionedFile {
        file,
        position: 0,
        length: file.metadata()?.len(),
    };
    let mut archive = ZipArchive::new(Stoppable {
        input,
        stop: limits.stop,
    })
    .map_err(extraction_archive_error)?;
    if archive.len() > MAX_ENTRIES {
        return Err(Error::too_large("Too many project archive entries."));
    }
    let layout = layout(&mut archive, target, limits)?;

    let entry_allocation = limits.allocation_unit.max(4096).saturating_add(1024);
    (limits.admit)(entry_allocation)?;
    std::fs::create_dir(target)?;
    for directories in layout.directories.chunks(BATCH_ENTRIES) {
        if limits.stop.is_cancelled() {
            return Err(Error::conflict("Project extraction stopped."));
        }
        (limits.admit)(entry_allocation.saturating_mul(directories.len() as u64))?;
        for (directory, _) in directories {
            std::fs::create_dir(directory)?;
        }
    }

    // Threads start only here: they inherit the quota boundary and the priority
    // that the caller chose for its own thread.
    let links = layout
        .leaves
        .iter()
        .filter(|leaf| leaf.mode & libc::S_IFMT == libc::S_IFLNK)
        .map(|leaf| leaf.destination.clone())
        .collect();
    let batches = batches(layout.leaves);
    crate::parallel::for_each(
        batches.len(),
        limits.pace,
        || (archive.clone(), vec![0; 64 * 1024]),
        |(archive, buffer), index| {
            write_batch(archive, &batches[index], entry_allocation, buffer, limits)
        },
    )?;
    crate::platform::fs::settle_links(links)?;
    for (directory, mode) in layout.directories.into_iter().rev() {
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(mode))?;
    }
    Ok(layout.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

    fn pack_payload() -> Vec<u8> {
        use rand::{RngCore, SeedableRng};

        let mut bytes = vec![0; MIN_PACK_BYTES as usize];
        rand::rngs::StdRng::seed_from_u64(42).fill_bytes(&mut bytes);
        bytes[..4].copy_from_slice(b"PACK");
        bytes
    }

    #[test]
    fn archive_facts_report_provider_state_and_parents_that_could_redirect_to_it() {
        let facts = |names: &[&str]| {
            let output = tempfile::tempfile().unwrap();
            let mut zip = ZipWriter::new(output.try_clone().unwrap());
            for name in names {
                zip.start_file(*name, SimpleFileOptions::default()).unwrap();
            }
            zip.finish().unwrap();
            contents(output).unwrap()
        };
        for (names, state) in [
            (
                &[".codexrc", "src/.codex/config.toml", ".agents/notes"][..],
                &[][..],
            ),
            (&[".codex/config.toml"], &[".codex"]),
            (&[".codex"], &[".codex"]),
            (&[".agents/skills/one/SKILL.md"], &[".agents/skills"]),
            // A file or link where the parent directory is expected.
            (&[".agents"], &[".agents/skills"]),
            (
                &[".codex/a", ".agents/skills/b"],
                &[".codex", ".agents/skills"],
            ),
        ] {
            let found = facts(names);
            assert_eq!(found.entries, names.len() as u64);
            assert_eq!(found.private_state, state, "{names:?}");
        }
    }

    #[test]
    fn only_large_incompressible_git_packs_use_stored_entries() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let name = ".git/objects/pack/pack-a.pack";
        let path = source.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut bytes = pack_payload();
        std::fs::write(&path, &bytes).unwrap();
        let input = File::open(&path).unwrap();
        assert!(!store_git_pack(Path::new("asset.pack"), &input, MIN_PACK_BYTES).unwrap());
        assert!(!store_git_pack(Path::new(name), &input, MIN_PACK_BYTES - 1).unwrap());

        let output = tempfile::tempfile().unwrap();
        let logical = pack(&source, output.try_clone().unwrap()).unwrap();
        assert_eq!(logical, MIN_PACK_BYTES);
        let mut zip = ZipArchive::new(output.try_clone().unwrap()).unwrap();
        assert_eq!(
            zip.by_name(name).unwrap().compression(),
            zip::CompressionMethod::Stored
        );
        let target = root.path().join("target");
        assert_eq!(extract(&output, &target, logical).unwrap(), logical);
        assert_eq!(std::fs::read(target.join(name)).unwrap(), bytes);

        bytes[..4].fill(0);
        std::fs::write(&path, &bytes).unwrap();
        assert!(!store_git_pack(Path::new(name), &input, MIN_PACK_BYTES).unwrap());

        // Random ends alone must not qualify a mixed pack.
        bytes[..4].copy_from_slice(b"PACK");
        bytes[4 << 20..12 << 20].fill(0);
        std::fs::write(path, bytes).unwrap();
        let output = tempfile::tempfile().unwrap();
        pack(&source, output.try_clone().unwrap()).unwrap();
        let mut zip = ZipArchive::new(output).unwrap();
        assert_eq!(
            zip.by_name(name).unwrap().compression(),
            zip::CompressionMethod::Deflated
        );
    }

    #[test]
    fn refresh_rejects_an_oversized_zip_entry_before_copying_it() {
        let root = tempfile::tempdir().unwrap();
        File::create(root.path().join("sparse"))
            .unwrap()
            .set_len(u64::from(u32::MAX) + 1)
            .unwrap();
        let output = tempfile::tempfile().unwrap();
        let result = pack_for_refresh(
            root.path(),
            output.try_clone().unwrap(),
            super::super::MAX_ARCHIVE_BYTES,
        )
        .unwrap();
        assert!(result.is_none());
        assert!(output.metadata().unwrap().len() < 1024);
    }

    #[test]
    fn refresh_does_not_cache_io_errors_as_size_limits() {
        let root = tempfile::tempdir().unwrap();
        let missing = root.path().join("missing");
        assert!(pack_for_refresh(&missing, tempfile::tempfile().unwrap(), 4096).is_err());
    }

    #[test]
    fn missed_compression_retries_with_deflate_inside_the_same_cache_limit() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        let name = ".git/objects/pack/pack-a.pack";
        let path = source.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut bytes = pack_payload();
        // This compressible island falls between the first two samples.
        bytes[256 * 1024..768 * 1024].fill(0);
        std::fs::write(&path, &bytes).unwrap();
        assert!(
            store_git_pack(Path::new(name), &File::open(&path).unwrap(), MIN_PACK_BYTES).unwrap()
        );
        let tail = &bytes[1 << 20..4 << 20];
        std::fs::write(path.with_file_name("z"), tail).unwrap();

        let logical = MIN_PACK_BYTES + tail.len() as u64;
        let limit = logical - 128 * 1024;
        let output = tempfile::tempfile().unwrap();
        assert_eq!(
            pack_bounded(&source, output.try_clone().unwrap(), limit).unwrap(),
            logical
        );
        assert!(output.metadata().unwrap().len() < limit);
        let mut zip = ZipArchive::new(output.try_clone().unwrap()).unwrap();
        assert_eq!(
            zip.by_name(name).unwrap().compression(),
            zip::CompressionMethod::Deflated
        );
        let target = root.path().join("target");
        assert_eq!(extract(&output, &target, logical).unwrap(), logical);
        assert_eq!(std::fs::read(target.join(name)).unwrap(), bytes);
        assert_eq!(
            std::fs::read(target.join(".git/objects/pack/z")).unwrap(),
            tail
        );

        let output = tempfile::tempfile().unwrap();
        assert!(pack_bounded(&source, output.try_clone().unwrap(), MIN_PACK_BYTES).is_err());
        assert!(output.metadata().unwrap().len() <= MIN_PACK_BYTES);
    }

    fn archive_of(entries: &[(&str, Vec<u8>)]) -> File {
        let file = tempfile::tempfile().unwrap();
        let mut writer = ZipWriter::new(file.try_clone().unwrap());
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        for (name, contents) in entries {
            if name.ends_with('/') {
                writer.add_directory(*name, options).unwrap();
            } else {
                writer.start_file(*name, options).unwrap();
                writer.write_all(contents).unwrap();
            }
        }
        writer.finish().unwrap();
        file
    }

    fn extract_with(
        file: &File,
        target: &Path,
        budget: u64,
        stop: &tokio_util::sync::CancellationToken,
        admit: &(dyn Fn(u64) -> Result<()> + Sync),
    ) -> Result<u64> {
        extract_checked(
            file,
            target,
            &Extraction {
                budget,
                allocation_unit: 4096,
                stop,
                admit,
                pace: &crate::parallel::Foreground,
            },
        )
    }

    #[test]
    fn extraction_admission_stops_before_the_next_payload_write() {
        let root = tempfile::tempdir().unwrap();
        let size = 3 * BATCH_BYTES;
        let file = archive_of(&[("payload", vec![42; size as usize])]);
        let target = root.path().join("target");
        let parts = AtomicUsize::new(0);
        let error = extract_with(
            &file,
            &target,
            size,
            &tokio_util::sync::CancellationToken::new(),
            &|bytes| {
                if bytes == BATCH_BYTES && parts.fetch_add(1, Ordering::Relaxed) == 1 {
                    return Err(Error::new(507, "Current reserve exhausted"));
                }
                Ok(())
            },
        )
        .unwrap_err();
        assert_eq!(error.status, 507);
        assert_eq!(
            std::fs::metadata(target.join("payload")).unwrap().len(),
            BATCH_BYTES
        );
    }

    fn file_bytes(directory: &Path) -> u64 {
        std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let metadata = entry.metadata().unwrap();
                if metadata.is_dir() {
                    file_bytes(&entry.path())
                } else {
                    metadata.len()
                }
            })
            .sum()
    }

    #[test]
    fn every_written_byte_and_entry_is_admitted_first() {
        let root = tempfile::tempdir().unwrap();
        let mut entries = vec![("directory/".to_owned(), Vec::new())];
        for index in 0..300 {
            entries.push((format!("directory/{index}"), vec![7; index * 40]));
        }
        entries.push(("large".into(), vec![8; 5 * BATCH_BYTES as usize / 2]));
        let entries: Vec<_> = entries
            .iter()
            .map(|(name, contents)| (name.as_str(), contents.clone()))
            .collect();
        let logical = entries
            .iter()
            .map(|(_, contents)| contents.len() as u64)
            .sum::<u64>();
        let file = archive_of(&entries);
        let target = root.path().join("target");
        let admitted = AtomicU64::new(0);
        extract_with(
            &file,
            &target,
            logical,
            &tokio_util::sync::CancellationToken::new(),
            &|bytes| {
                // Measured first: other threads write as soon as they may.
                let written = if target.exists() {
                    file_bytes(&target)
                } else {
                    0
                };
                assert!(written <= admitted.fetch_add(bytes, Ordering::SeqCst));
                Ok(())
            },
        )
        .unwrap();
        // The same bound as `allocation_budget`, which callers reserve.
        assert_eq!(
            admitted.load(Ordering::SeqCst),
            logical + (entries.len() as u64 + 1) * (4096 + 1024)
        );
        for (name, contents) in &entries {
            if !name.ends_with('/') {
                assert_eq!(&std::fs::read(target.join(name)).unwrap(), contents);
            }
        }
    }

    #[test]
    fn an_invalid_entry_is_refused_before_any_write() {
        let root = tempfile::tempdir().unwrap();
        let stop = tokio_util::sync::CancellationToken::new();
        let link = |name: &str, child: &str| {
            let file = tempfile::tempfile().unwrap();
            let mut writer = ZipWriter::new(file.try_clone().unwrap());
            let options = SimpleFileOptions::default();
            writer.start_file("first", options).unwrap();
            writer
                .add_symlink(name, root.path().to_str().unwrap(), options)
                .unwrap();
            writer.start_file(child, options).unwrap();
            writer.finish().unwrap();
            file
        };
        let fifo = archive_with_field(
            |writer| {
                let options = SimpleFileOptions::default();
                writer.start_file("pipe", options).unwrap();
            },
            EXTERNAL_ATTRIBUTES,
            (libc::S_IFIFO | 0o600) << 16,
        );
        let long_link = {
            let file = tempfile::tempfile().unwrap();
            let mut writer = ZipWriter::new(file.try_clone().unwrap());
            let options = SimpleFileOptions::default();
            writer
                .add_symlink("link", "a".repeat(4097), options)
                .unwrap();
            writer.finish().unwrap();
            file
        };
        for (file, budget, message) in [
            (fifo, 4096, "Unsupported project archive entry."),
            (long_link, 8192, "Project archive symlink is too long."),
            (
                link("link", "link/escaped"),
                4096,
                "Project archive parent is not a directory.",
            ),
            (
                archive_of(&[("first", vec![1]), ("missing/child", vec![1])]),
                4096,
                "Project archive parent is not a directory.",
            ),
            (
                archive_of(&[("first", vec![1]), ("first/child", vec![1])]),
                4096,
                "Project archive parent is not a directory.",
            ),
            (
                archive_of(&[("first", vec![1]), ("../escaped", vec![1])]),
                4096,
                "Project archive escapes its root.",
            ),
            (
                archive_of(&[("first", vec![1; 64]), ("second", vec![1; 64])]),
                100,
                "Project archive exceeds disk budget.",
            ),
        ] {
            let target = root.path().join("target");
            let error = extract_with(&file, &target, budget, &stop, &|_| {
                panic!("nothing may be allocated")
            })
            .unwrap_err();
            assert_eq!(error.message, message);
            assert!(!target.exists());
        }
        assert!(!root.path().join("escaped").exists());
    }

    /// One archived entry whose central directory was changed at `offset`.
    fn archive_with_field(
        add: impl FnOnce(&mut ZipWriter<&mut std::io::Cursor<Vec<u8>>>),
        offset: usize,
        value: u32,
    ) -> std::fs::File {
        let mut bytes = std::io::Cursor::new(Vec::new());
        let mut writer = ZipWriter::new(&mut bytes);
        add(&mut writer);
        writer.finish().unwrap();
        let mut bytes = bytes.into_inner();
        let entry = bytes
            .windows(4)
            .rposition(|signature| signature == b"PK\x01\x02")
            .unwrap();
        bytes[entry + offset..entry + offset + 4].copy_from_slice(&value.to_le_bytes());
        let mut file = tempfile::tempfile().unwrap();
        file.write_all(&bytes).unwrap();
        file
    }

    const UNCOMPRESSED_SIZE: usize = 24;
    const EXTERNAL_ATTRIBUTES: usize = 38;

    #[test]
    fn a_wrong_declared_size_never_writes_beyond_its_admission() {
        let root = tempfile::tempdir().unwrap();
        let size = 3 * BATCH_BYTES;
        for declared in [100, BATCH_BYTES + 100, size + 100] {
            let file = archive_with_field(
                |writer| {
                    let options = SimpleFileOptions::default()
                        .compression_method(zip::CompressionMethod::Deflated);
                    writer.start_file("payload", options).unwrap();
                    writer.write_all(&vec![42; size as usize]).unwrap();
                },
                UNCOMPRESSED_SIZE,
                declared as u32,
            );
            let target = root.path().join(declared.to_string());
            let error = extract_with(
                &file,
                &target,
                u64::MAX,
                &tokio_util::sync::CancellationToken::new(),
                &|_| Ok(()),
            )
            .unwrap_err();
            assert_eq!(error.message, "Project archive size changed.");
            assert!(file_bytes(&target) <= declared.min(size));
        }
    }

    #[test]
    fn a_damaged_payload_of_the_declared_size_is_refused() {
        let root = tempfile::tempdir().unwrap();
        for size in [100, 3 * BATCH_BYTES as usize] {
            let file = archive_of(&[("payload", vec![42; size])]);
            let mut bytes = Vec::new();
            (&file).seek(std::io::SeekFrom::Start(0)).unwrap();
            (&file).read_to_end(&mut bytes).unwrap();
            let payload = bytes.windows(64).position(|part| part == [42; 64]).unwrap();
            file.write_all_at(&[43], payload as u64 + size as u64 / 2)
                .unwrap();

            let target = root.path().join(size.to_string());
            let stop = tokio_util::sync::CancellationToken::new();
            assert!(extract_with(&file, &target, u64::MAX, &stop, &|_| Ok(())).is_err());
        }
    }

    #[test]
    fn a_link_with_a_wrong_declared_size_is_not_created() {
        let root = tempfile::tempdir().unwrap();
        for declared in [3, 7] {
            let file = archive_with_field(
                |writer| {
                    let options = SimpleFileOptions::default();
                    writer.add_symlink("link", "file", options).unwrap();
                },
                UNCOMPRESSED_SIZE,
                declared,
            );
            let target = root.path().join(declared.to_string());
            let stop = tokio_util::sync::CancellationToken::new();
            assert!(extract_with(&file, &target, 4096, &stop, &|_| Ok(())).is_err());
            assert!(std::fs::symlink_metadata(target.join("link")).is_err());
        }
    }

    #[test]
    fn a_failing_batch_stops_the_extraction_with_its_own_error() {
        let root = tempfile::tempdir().unwrap();
        let names: Vec<_> = (0..40 * BATCH_ENTRIES).map(|n| n.to_string()).collect();
        let entries: Vec<_> = names
            .iter()
            .map(|name| (name.as_str(), vec![1; 16]))
            .collect();
        let calls = AtomicUsize::new(0);
        let error = extract_with(
            &archive_of(&entries),
            &root.path().join("target"),
            u64::MAX,
            &tokio_util::sync::CancellationToken::new(),
            &|_| match calls.fetch_add(1, Ordering::Relaxed) {
                0..4 => Ok(()),
                _ => Err(Error::new(507, "Current reserve exhausted")),
            },
        )
        .unwrap_err();
        assert_eq!(error.status, 507);
        assert!(calls.load(Ordering::Relaxed) < 40);
    }

    #[test]
    fn cancelled_archive_preflight_is_retryable_and_corruption_remains_invalid() {
        let stop = tokio_util::sync::CancellationToken::new();
        stop.cancel();
        let file = tempfile::tempfile().unwrap();
        assert_eq!(
            allocation_budget(file.try_clone().unwrap(), 4096, 4096, &stop)
                .unwrap_err()
                .status,
            409
        );
        let target = tempfile::tempdir().unwrap();
        assert_eq!(
            extract_with(&file, target.path(), 4096, &stop, &|_| Ok(()))
                .unwrap_err()
                .status,
            409
        );
        assert_eq!(extract(&file, target.path(), 4096).unwrap_err().status, 400);
    }

    #[test]
    fn interrupted_archive_payload_is_retryable_without_an_internal_error() {
        let root = tempfile::tempdir().unwrap();
        let size = 3 * BATCH_BYTES;
        let file = archive_of(&[("payload", vec![42; size as usize])]);
        let stop = tokio_util::sync::CancellationToken::new();
        let target = root.path().join("target");
        let error = extract_with(&file, &target, size, &stop, &|_| {
            let written = std::fs::metadata(target.join("payload"));
            if written.is_ok_and(|payload| payload.len() > 0) {
                stop.cancel();
            }
            Ok(())
        })
        .unwrap_err();
        assert!(stop.is_cancelled());
        let partial = std::fs::metadata(target.join("payload")).unwrap().len();
        assert!(partial > 0 && partial < size);
        assert_eq!(error.status, 409, "{error}");
    }

    #[test]
    fn project_roundtrip_preserves_links_modes_and_excludes_provider_state() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source");
        std::fs::create_dir_all(source.join(".codex")).unwrap();
        std::fs::create_dir_all(source.join(".agents/skills/private")).unwrap();
        std::fs::write(source.join(".codex/auth.json"), "secret").unwrap();
        std::fs::write(source.join(".agents/skills/private/SKILL.md"), "private").unwrap();
        std::fs::write(source.join("script"), "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(
            source.join("script"),
            std::fs::Permissions::from_mode(0o751),
        )
        .unwrap();
        symlink("script", source.join("link")).unwrap();
        // A directory without write permission still receives its file.
        let sealed = |root: &Path| root.join("outer/sealed");
        std::fs::create_dir_all(sealed(&source)).unwrap();
        std::fs::write(sealed(&source).join("file"), "data").unwrap();
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let set_mode = |path: &Path, mode| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        set_mode(&sealed(&source), 0o555);
        set_mode(&source.join("outer"), 0o710);

        let output = tempfile::tempfile().unwrap();
        let logical = pack(&source, output.try_clone().unwrap()).unwrap();
        let target = root.path().join("target");
        assert_eq!(logical, 20); // Both files plus the symlink target.
        assert_eq!(extract(&output, &target, logical).unwrap(), logical);
        assert_eq!(
            std::fs::read_link(target.join("link")).unwrap(),
            Path::new("script")
        );
        assert_eq!(
            std::fs::metadata(target.join("script"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o751
        );
        assert!(!target.join(".codex").exists());
        assert!(!target.join(".agents/skills").exists());
        assert_eq!(mode(&target.join("outer")), 0o710);
        assert_eq!(mode(&sealed(&target)), 0o555);
        assert_eq!(
            std::fs::read(sealed(&target).join("file")).unwrap(),
            b"data"
        );
        for root in [&source, &target] {
            set_mode(&sealed(root), 0o755); // Let the fixture be removed.
        }
    }

    #[test]
    fn traversal_symlink_parents_duplicates_and_budget_are_rejected() {
        for scenario in ["../escape", "link/escape", "duplicate", "budget"] {
            let root = tempfile::tempdir().unwrap();
            let file = tempfile::tempfile().unwrap();
            let mut writer = ZipWriter::new(file.try_clone().unwrap());
            let options = SimpleFileOptions::default().unix_permissions(0o644);
            if scenario == "link/escape" {
                writer
                    .add_symlink("link", root.path().to_str().unwrap(), options)
                    .unwrap();
            }
            let name = if scenario == "duplicate" || scenario == "budget" {
                "file"
            } else {
                scenario
            };
            writer.start_file(name, options).unwrap();
            writer.write_all(b"payload").unwrap();
            if scenario == "duplicate" {
                // A file and a directory with the same normalized path.
                writer.add_directory("file/", options).unwrap();
            }
            writer.finish().unwrap();
            let budget = if scenario == "budget" { 1 } else { 100 };
            assert!(
                extract(&file, &root.path().join("target"), budget).is_err(),
                "{scenario}"
            );
            assert!(!root.path().join("escape").exists());
        }
    }
}
