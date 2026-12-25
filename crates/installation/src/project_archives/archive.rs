//! Bounded project archives. Extraction never follows repository symlinks and
//! durability is committed once by the caller, rather than once per file.
use crate::{
    error::{Error, Result},
    execution::PRIVATE_STATE,
};
use std::{
    collections::HashSet,
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    os::unix::fs::{FileExt, OpenOptionsExt, PermissionsExt, symlink},
    path::{Component, Path},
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
                let target = std::fs::read_link(&path)?;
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

pub(crate) fn extract(file: File, target: &Path, budget: u64) -> Result<u64> {
    extract_with_stop(
        file,
        target,
        budget,
        &tokio_util::sync::CancellationToken::new(),
    )
}

pub(super) fn extract_with_stop(
    file: impl Read + Seek,
    target: &Path,
    budget: u64,
    stop: &tokio_util::sync::CancellationToken,
) -> Result<u64> {
    extract_checked(file, target, budget, stop, 4096, &mut |_| Ok(()))
}

pub(super) fn extract_checked(
    file: impl Read + Seek,
    target: &Path,
    budget: u64,
    stop: &tokio_util::sync::CancellationToken,
    allocation_unit: u64,
    admit: &mut impl FnMut(u64) -> Result<()>,
) -> Result<u64> {
    let mut archive =
        ZipArchive::new(Stoppable { input: file, stop }).map_err(extraction_archive_error)?;
    if archive.len() > MAX_ENTRIES {
        return Err(Error::too_large("Too many project archive entries."));
    }
    let entry_allocation = allocation_unit.max(4096).saturating_add(1024);
    admit(entry_allocation)?;
    std::fs::create_dir(target)?;
    let mut used = 0u64;
    let mut seen = HashSet::new();
    let mut directories = Vec::new();
    for index in 0..archive.len() {
        if stop.is_cancelled() {
            return Err(Error::conflict("Project extraction stopped."));
        }
        let mut entry = archive.by_index(index).map_err(extraction_archive_error)?;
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
        let mut parent = target.to_owned();
        for part in path.parent().into_iter().flat_map(Path::components) {
            parent.push(part);
            let metadata = std::fs::symlink_metadata(&parent)?;
            if !metadata.is_dir() || metadata.is_symlink() {
                return Err(Error::bad("Project archive parent is not a directory."));
            }
        }
        used = used
            .checked_add(entry.size())
            .filter(|size| *size <= budget)
            .ok_or_else(|| Error::too_large("Project archive exceeds disk budget."))?;
        let destination = target.join(path);
        let mode = entry.unix_mode().unwrap_or(0o600);
        admit(entry_allocation)?;
        if entry.is_dir() {
            std::fs::create_dir(&destination)?;
            directories.push((destination, mode & 0o777));
        } else if mode & libc::S_IFMT == libc::S_IFLNK {
            if entry.size() > 4096 {
                return Err(Error::bad("Project archive symlink is too long."));
            }
            let mut link = String::new();
            entry
                .read_to_string(&mut link)
                .map_err(extraction_io_error)?;
            symlink(link, destination)?;
        } else {
            if mode & libc::S_IFMT != 0 && mode & libc::S_IFMT != libc::S_IFREG {
                return Err(Error::bad("Unsupported project archive entry."));
            }
            let expected = entry.size();
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(mode & 0o777)
                .custom_flags(libc::O_NOFOLLOW)
                .open(destination)?;
            let input = entry.take(expected + 1);
            let mut input = Stoppable { input, stop };
            let mut copied = 0u64;
            let mut buffer = [0; 64 * 1024];
            loop {
                let count = input.read(&mut buffer).map_err(extraction_io_error)?;
                if count == 0 {
                    break;
                }
                admit(count as u64)?;
                file.write_all(&buffer[..count])?;
                copied += count as u64;
            }
            if copied != expected {
                return Err(Error::bad("Project archive size changed."));
            }
            file.flush()?;
            file.set_permissions(std::fs::Permissions::from_mode(mode & 0o777))?;
        }
    }
    for (directory, mode) in directories.into_iter().rev() {
        std::fs::set_permissions(directory, std::fs::Permissions::from_mode(mode))?;
    }
    Ok(used)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(extract(output, &target, logical).unwrap(), logical);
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
        assert_eq!(extract(output, &target, logical).unwrap(), logical);
        assert_eq!(std::fs::read(target.join(name)).unwrap(), bytes);
        assert_eq!(
            std::fs::read(target.join(".git/objects/pack/z")).unwrap(),
            tail
        );

        let output = tempfile::tempfile().unwrap();
        assert!(pack_bounded(&source, output.try_clone().unwrap(), MIN_PACK_BYTES).is_err());
        assert!(output.metadata().unwrap().len() <= MIN_PACK_BYTES);
    }

    #[test]
    fn extraction_admission_stops_before_the_next_payload_write() {
        let root = tempfile::tempdir().unwrap();
        let file = tempfile::tempfile().unwrap();
        let mut writer = ZipWriter::new(file.try_clone().unwrap());
        writer
            .start_file(
                "payload",
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
        writer.write_all(&vec![42; 192 * 1024]).unwrap();
        writer.finish().unwrap();
        let target = root.path().join("target");
        let mut chunks = 0;
        let error = extract_checked(
            file,
            &target,
            192 * 1024,
            &tokio_util::sync::CancellationToken::new(),
            4096,
            &mut |bytes| {
                if bytes == 64 * 1024 {
                    chunks += 1;
                    if chunks == 2 {
                        return Err(Error::new(507, "Current reserve exhausted"));
                    }
                }
                Ok(())
            },
        )
        .unwrap_err();
        assert_eq!(error.status, 507);
        assert_eq!(
            std::fs::metadata(target.join("payload")).unwrap().len(),
            64 * 1024
        );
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
            extract_with_stop(file.try_clone().unwrap(), target.path(), 4096, &stop)
                .unwrap_err()
                .status,
            409
        );
        assert_eq!(extract(file, target.path(), 4096).unwrap_err().status, 400);
    }

    #[test]
    fn interrupted_archive_payload_is_retryable_without_an_internal_error() {
        struct CancelPayload {
            file: File,
            destination: std::path::PathBuf,
            stop: tokio_util::sync::CancellationToken,
        }

        impl Read for CancelPayload {
            fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
                let length = bytes.len().min(512);
                let count = self.file.read(&mut bytes[..length])?;
                if count > 0 && self.destination.exists() {
                    self.stop.cancel();
                }
                Ok(count)
            }
        }

        impl Seek for CancelPayload {
            fn seek(&mut self, position: SeekFrom) -> std::io::Result<u64> {
                self.file.seek(position)
            }
        }

        let root = tempfile::tempdir().unwrap();
        let file = tempfile::tempfile().unwrap();
        let mut writer = ZipWriter::new(file.try_clone().unwrap());
        writer
            .start_file(
                "payload",
                SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored),
            )
            .unwrap();
        let payload = vec![42; 64 * 1024];
        writer.write_all(&payload).unwrap();
        writer.finish().unwrap();
        let stop = tokio_util::sync::CancellationToken::new();
        let target = root.path().join("target");
        let reader = CancelPayload {
            file,
            destination: target.join("payload"),
            stop: stop.clone(),
        };
        let error = extract_with_stop(reader, &target, payload.len() as u64, &stop).unwrap_err();
        assert!(stop.is_cancelled());
        let partial = std::fs::metadata(target.join("payload")).unwrap().len();
        assert!(partial > 0 && partial < payload.len() as u64);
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
        let output = tempfile::tempfile().unwrap();
        let logical = pack(&source, output.try_clone().unwrap()).unwrap();
        let target = root.path().join("target");
        assert_eq!(logical, 16); // Script bytes plus the symlink target.
        assert_eq!(extract(output, &target, logical).unwrap(), logical);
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
                extract(file, &root.path().join("target"), budget).is_err(),
                "{scenario}"
            );
            assert!(!root.path().join("escape").exists());
        }
    }
}
