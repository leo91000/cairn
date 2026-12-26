//! Streaming private workspace transfer. Never follows symlinks on either host.
use crate::platform::libc;
#[cfg(windows)]
use crate::platform::os::unix::fs::OpenOptionsExt as _;
use crate::platform::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use crate::{
    error::{Error, Result},
    microvm::wire,
    validation::text,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    io::Read,
    path::{Component, Path, PathBuf},
};
use tokio::io::{AsyncBufRead, AsyncWriteExt};

const CHUNK: usize = 65536;
pub(super) const MAX_ENTRIES: u64 = 1_000_000;
pub(super) const DEFAULT_ENTRY_BLOCK: u64 = 4096;
const ENTRY_METADATA_BYTES: u64 = 1024;
pub(super) const ENTRY_ALLOCATION: u64 = DEFAULT_ENTRY_BLOCK + ENTRY_METADATA_BYTES;
pub(super) const AVAILABLE_BUDGET_EXHAUSTED: &str = "workspace_available_budget_exhausted";

pub(super) fn entry_allocation(block_size: u64) -> u64 {
    block_size
        .max(DEFAULT_ENTRY_BLOCK)
        .saturating_add(ENTRY_METADATA_BYTES)
}

fn seed_path(relative: &Path) -> Result<Option<&str>> {
    let path = relative
        .to_str()
        .ok_or_else(|| Error::bad("Workspace path is not UTF-8."))?;
    Ok((!relative.ends_with(".codex/auth.json")).then_some(path))
}

fn seed_link(target: PathBuf) -> Result<String> {
    crate::platform::fs::portable_target(target)
        .into_os_string()
        .into_string()
        .map_err(|_| Error::bad("Workspace link target is not UTF-8."))
}

fn count_seed_frame(entries: &mut u64, emitted: bool, limit: u64) -> Result<()> {
    *entries += u64::from(emitted);
    if *entries > limit {
        return Err(Error::bad("Too many workspace entries."));
    }
    Ok(())
}

/// An upper bound on the logical bytes and entry creation debits for a seed.
/// A mutable source can grow afterwards, so the receiver enforces its own cap.
#[cfg(test)]
pub(super) fn staging_inventory(
    root: &Path,
    include: impl Fn(&Path) -> bool,
) -> Result<(u64, u64)> {
    staging_inventory_with(root, include, MAX_ENTRIES, |_, _| {})
}

pub(super) fn staging_inventory_with(
    root: &Path,
    include: impl Fn(&Path) -> bool,
    scanned_limit: u64,
    mut visit: impl FnMut(&Path, u64),
) -> Result<(u64, u64)> {
    let mut pending = vec![root.to_owned()];
    let mut bytes = 0u64;
    let mut entries = 0u64;
    while let Some(path) = pending.pop() {
        let relative = path.strip_prefix(root).map_err(Error::internal)?;
        if !relative.as_os_str().is_empty()
            && (!include(relative) || seed_path(relative)?.is_none())
        {
            continue;
        }
        let metadata =
            std::fs::symlink_metadata(&path).map_err(Error::io_at("inspect seed entry", &path))?;
        if !metadata.is_file() && !metadata.is_dir() && !metadata.is_symlink() {
            continue;
        }
        // The synthetic root needs blocks and an inode, but has no wire frame.
        count_seed_frame(
            &mut entries,
            !relative.as_os_str().is_empty(),
            scanned_limit,
        )?;
        let length = if metadata.is_file() {
            metadata.len()
        } else {
            0
        };
        visit(relative, length);
        bytes = bytes
            .saturating_add(ENTRY_ALLOCATION)
            .saturating_add(length);
        if metadata.is_dir() {
            for entry in
                std::fs::read_dir(&path).map_err(Error::io_at("open seed directory", &path))?
            {
                pending.push(
                    entry
                        .map_err(Error::io_at("read seed directory", &path))?
                        .path(),
                );
            }
        } else if metadata.is_symlink() {
            seed_link(std::fs::read_link(&path).map_err(Error::io_at("read seed link", &path))?)?;
        }
    }
    Ok((bytes, entries + 1))
}

/// The frame announcing one workspace entry. File contents follow as `data` frames.
#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
enum Entry<'a> {
    Link { path: &'a str, target: String },
    Directory { path: &'a str, mode: u32 },
    File { path: &'a str, size: u64, mode: u32 },
}

const BATCH_ENTRIES: usize = 32;

pub async fn send(root: &Path, writer: &mut (impl tokio::io::AsyncWrite + Unpin)) -> Result<()> {
    send_filtered(root, writer, |_| true).await
}

pub async fn send_filtered(
    root: &Path,
    writer: &mut (impl tokio::io::AsyncWrite + Unpin),
    include: impl Fn(&Path) -> bool + Send,
) -> Result<()> {
    let root = tokio::fs::canonicalize(root)
        .await
        .map_err(Error::io_at("resolve seed root", root))?;
    let mut directories = vec![root.clone()];
    let mut reader = SeedReader::default();
    let _cancel_on_drop = reader.stop.clone().drop_guard();

    while let Some(directory) = directories.pop() {
        let mut entries = tokio::fs::read_dir(&directory)
            .await
            .map_err(Error::io_at("open seed directory", &directory))?;
        while let Some(entry) = entries
            .next_entry()
            .await
            .map_err(Error::io_at("read seed directory", &directory))?
        {
            let path = entry.path();
            let relative = path.strip_prefix(&root).map_err(Error::internal)?;
            if !include(relative) {
                continue;
            }
            let Some(relative) = seed_path(relative)? else {
                continue;
            };
            let name = relative.to_owned();
            reader.paths.push_back((path, name));
            if reader.paths.len() == BATCH_ENTRIES {
                reader = reader.send(writer, &mut directories).await?;
            }
        }
        reader = reader.send(writer, &mut directories).await?;
    }
    wire::write(writer, &json!({ "complete": true })).await
}

#[derive(Default)]
struct SeedReader {
    stop: tokio_util::sync::CancellationToken,
    paths: VecDeque<(PathBuf, String)>,
    file: Option<SeedFile>,
    directories: Vec<PathBuf>,
    buffer: Vec<u8>,
}

struct SeedFile {
    input: std::fs::File,
    path: PathBuf,
    left: u64,
}

impl SeedReader {
    // Keep at most one file open. Never wait for the network on a blocking
    // worker, or read another batch while the writer is backpressured.
    async fn send(
        mut self,
        writer: &mut (impl tokio::io::AsyncWrite + Unpin),
        directories: &mut Vec<PathBuf>,
    ) -> Result<Self> {
        while self.file.is_some() || !self.paths.is_empty() {
            let (mut reader, frames) = tokio::task::spawn_blocking(move || self.read_batch())
                .await
                .map_err(Error::internal)??;
            for mut frame in frames {
                wire::write_frame(writer, &mut frame).await?;
            }
            directories.append(&mut reader.directories);
            self = reader;
        }
        Ok(self)
    }

    fn read_batch(mut self) -> Result<(Self, Vec<bytes::Bytes>)> {
        let mut frames = Vec::new();
        let mut encoded = 0;
        // Stop at a frame boundary, including in the middle of a large file.
        while encoded < 2 * CHUNK && frames.len() < 2 * BATCH_ENTRIES {
            if self.stop.is_cancelled() {
                break;
            }

            let frame = if let Some(file) = &mut self.file {
                self.buffer.resize(CHUNK, 0);
                let limit = file.left.min(CHUNK as u64) as usize;
                let count = match file.input.read(&mut self.buffer[..limit]) {
                    Ok(0) => return Err(Error::conflict("Workspace changed during transfer.")),
                    Ok(count) => count,
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(error) => return Err(Error::io_at("read seed file", &file.path)(error)),
                };
                file.left -= count as u64;
                if file.left == 0 {
                    self.file = None;
                }
                data_frame(&self.buffer[..count])
            } else if let Some((path, name)) = self.paths.pop_front() {
                let Some(entry) = self.open_entry(path, &name)? else {
                    continue;
                };
                wire::encode(&serde_json::to_value(entry)?)?
            } else {
                break;
            };
            encoded += frame.len();
            frames.push(frame);
        }
        Ok((self, frames))
    }

    fn open_entry<'a>(&mut self, path: PathBuf, name: &'a str) -> Result<Option<Entry<'a>>> {
        let metadata =
            std::fs::symlink_metadata(&path).map_err(Error::io_at("inspect seed entry", &path))?;
        let mode = metadata.permissions().mode() & 0o777;

        if metadata.is_symlink() {
            let target =
                std::fs::read_link(&path).map_err(Error::io_at("read seed link", &path))?;
            return Ok(Some(Entry::Link {
                path: name,
                target: seed_link(target)?,
            }));
        }
        if metadata.is_dir() {
            self.directories.push(path);
            return Ok(Some(Entry::Directory { path: name, mode }));
        }
        if !metadata.is_file() {
            return Ok(None);
        }

        let input = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW)
            .open(&path)
            .map_err(Error::io_at("open seed file", &path))?;
        let size = input
            .metadata()
            .map_err(Error::io_at("inspect seed file", &path))?
            .len();
        if size > 0 {
            self.file = Some(SeedFile {
                input,
                path,
                left: size,
            });
        }
        Ok(Some(Entry::File {
            path: name,
            size,
            mode,
        }))
    }
}

fn data_frame(payload: &[u8]) -> bytes::Bytes {
    // Standard base64 has no JSON escapes. Encode directly into the same
    // newline-delimited frame as wire::write without scanning the data again.
    const OVERHEAD: usize = "{\"data\":\"\"}\n".len();
    const _: () = assert!(OVERHEAD + CHUNK.div_ceil(3) * 4 <= wire::MAX_MESSAGE);
    let mut frame = String::with_capacity(OVERHEAD + payload.len().div_ceil(3) * 4);
    frame.push_str("{\"data\":\"");
    STANDARD.encode_string(payload, &mut frame);
    frame.push_str("\"}\n");
    frame.into()
}

/// The entry's path, relative and free of `..`, root or prefix components.
fn relative_path(entry: &Value) -> Result<&Path> {
    let relative = Path::new(text(entry, "path"));
    let escapes = relative
        .components()
        .any(|p| !matches!(p, Component::Normal(_)));
    if relative.as_os_str().is_empty() || escapes {
        return Err(Error::bad("Invalid workspace path."));
    }
    Ok(relative)
}

/// Every ancestor of `relative` below `root` must be a real directory, never a symlink.
async fn check_parents(root: &Path, relative: &Path) -> Result<()> {
    let mut parent = root.to_path_buf();
    let parts = relative.components().collect::<Vec<_>>();
    for part in &parts[..parts.len() - 1] {
        parent.push(part.as_os_str());
        let meta = tokio::fs::symlink_metadata(&parent).await?;
        if !meta.is_dir() || meta.file_type().is_symlink() {
            return Err(Error::bad("Workspace parent is not a directory."));
        }
    }
    Ok(())
}

pub async fn receive(
    reader: &mut (impl AsyncBufRead + Unpin),
    root: &Path,
    budget: u64,
) -> Result<()> {
    receive_with_reclaim(reader, root, budget, budget, |_| std::future::ready(Ok(0))).await
}

pub(crate) async fn receive_with_reclaim<F, Fut>(
    reader: &mut (impl AsyncBufRead + Unpin),
    root: &Path,
    budget: u64,
    maximum: u64,
    reclaim: F,
) -> Result<()>
where
    F: FnMut(u64) -> Fut + Send,
    Fut: std::future::Future<Output = Result<u64>> + Send,
{
    receive_admitted(
        reader,
        root,
        budget,
        maximum,
        reclaim,
        Durability::PerFile,
        &mut |_| Ok(()),
    )
    .await
}

pub(crate) enum Durability<'a> {
    PerFile,
    /// The staging owner must drain the queue before releasing the tree.
    Pipelined(&'a mut FileSyncs),
    /// The caller holds a filesystem barrier opened before receiving the tree.
    StagedTree,
}

/// Bound both open files and blocking workers per transfer. The original
/// descriptor carries writeback errors that reopening by path could miss.
#[derive(Default)]
pub(crate) struct FileSyncs {
    pending: tokio::task::JoinSet<std::io::Result<()>>,
}

impl FileSyncs {
    const LIMIT: usize = 16;

    async fn submit(&mut self, file: tokio::fs::File) -> Result<()> {
        let file = file.into_std().await;
        self.pending.spawn_blocking(move || {
            file.sync_all()?;
            #[cfg(test)]
            project_tests::after_sync()?;
            Ok(())
        });
        if self.pending.len() == Self::LIMIT {
            self.complete_one().await?;
        }
        Ok(())
    }

    async fn complete_one(&mut self) -> Result<()> {
        if let Some(result) = self.pending.join_next().await {
            result.map_err(Error::internal)??;
        }
        Ok(())
    }

    pub(crate) async fn finish(mut self, mut result: Result<()>) -> Result<()> {
        // Keep the first error but always wait for every submitted sync, even
        // after cancellation, a capacity refusal or a failed sync.
        while !self.pending.is_empty() {
            result = result.and(self.complete_one().await);
        }
        result
    }
}

pub(crate) async fn receive_admitted<F, Fut>(
    reader: &mut (impl AsyncBufRead + Unpin),
    root: &Path,
    mut budget: u64,
    maximum: u64,
    mut reclaim: F,
    mut durability: Durability<'_>,
    admit: &mut (impl FnMut(u64) -> Result<()> + Send),
) -> Result<()>
where
    F: FnMut(u64) -> Fut + Send,
    Fut: std::future::Future<Output = Result<u64>> + Send,
{
    admit(ENTRY_ALLOCATION)?;
    crate::skills::private_dir(root).await?;
    let mut used = 0u64;
    let mut entries = 0u64;
    // Directory modes apply last so a read-only directory can still receive its entries.
    let mut modes = Vec::new();
    let mut links = Vec::new();
    while let Some(entry) = wire::read(reader).await? {
        if entry["complete"] == true {
            tokio::task::spawn_blocking(move || crate::platform::fs::settle_links(links))
                .await
                .map_err(Error::internal)??;
            for (path, mode) in modes.into_iter().rev() {
                tokio::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).await?;
            }
            return Ok(());
        }
        count_seed_frame(&mut entries, true, MAX_ENTRIES)?;
        let relative = relative_path(&entry)?;
        check_parents(root, relative).await?;
        let target = root.join(relative);
        let mode = entry["mode"].as_u64().unwrap_or(0o600) as u32 & 0o777;
        admit(ENTRY_ALLOCATION)?;
        match text(&entry, "kind") {
            "directory" => {
                tokio::fs::create_dir(&target).await?;
                modes.push((target, mode));
            }
            "link" => {
                crate::platform::fs::symlink_async(text(&entry, "target"), &target).await?;
                links.push(target);
            }
            "file" => {
                let size = entry["size"]
                    .as_u64()
                    .ok_or_else(|| Error::bad("Missing workspace size."))?;
                used = used
                    .checked_add(size)
                    .ok_or_else(|| Error::bad("Workspace exceeds node disk budget."))?;
                if used > maximum {
                    return Err(Error::bad("Workspace exceeds node disk budget."));
                }
                if used > budget {
                    let reclaimed = reclaim(used - budget)
                        .await?
                        .min(maximum.saturating_sub(budget));
                    budget = budget.saturating_add(reclaimed);
                    if used > budget {
                        return Err(Error::coded(
                            400,
                            AVAILABLE_BUDGET_EXHAUSTED,
                            "Workspace exceeds node disk budget.",
                        ));
                    }
                }
                receive_file(reader, &target, size, mode, &mut durability, admit).await?;
            }
            _ => return Err(Error::bad("Invalid workspace entry.")),
        }
    }
    Err(Error::bad("Incomplete workspace transfer."))
}

async fn receive_file(
    reader: &mut (impl AsyncBufRead + Unpin),
    target: &Path,
    size: u64,
    mode: u32,
    durability: &mut Durability<'_>,
    admit: &mut (impl FnMut(u64) -> Result<()> + Send),
) -> Result<()> {
    let mut file = tokio::fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(mode)
        .custom_flags(libc::O_NOFOLLOW)
        .open(target)
        .await?;
    receive_contents_admitted(reader, &mut file, size, admit).await?;

    // Creation applies the node's umask; restore the transmitted mode on the open file.
    file.set_permissions(std::fs::Permissions::from_mode(mode))
        .await?;
    match durability {
        Durability::PerFile => file.sync_all().await?,
        Durability::Pipelined(syncs) => syncs.submit(file).await?,
        Durability::StagedTree => {}
    }
    Ok(())
}

#[cfg(test)]
async fn receive_contents(
    reader: &mut (impl AsyncBufRead + Unpin),
    file: &mut (impl tokio::io::AsyncWrite + Unpin),
    left: u64,
) -> Result<()> {
    receive_contents_admitted(reader, file, left, &mut |_| Ok(())).await
}

async fn receive_contents_admitted(
    reader: &mut (impl AsyncBufRead + Unpin),
    file: &mut (impl tokio::io::AsyncWrite + Unpin),
    mut left: u64,
    admit: &mut (impl FnMut(u64) -> Result<()> + Send),
) -> Result<()> {
    let received = async {
        while left > 0 {
            let frame = wire::read(reader)
                .await?
                .ok_or_else(|| Error::bad("Incomplete workspace transfer."))?;
            let bytes = STANDARD
                .decode(text(&frame, "data"))
                .map_err(|_| Error::bad("Invalid workspace bytes."))?;
            if bytes.is_empty() || bytes.len() > CHUNK || bytes.len() as u64 > left {
                return Err(Error::bad("Invalid workspace chunk size."));
            }
            admit(bytes.len() as u64)?;
            file.write_all(&bytes).await?;
            left -= bytes.len() as u64;
        }
        Ok::<_, Error>(())
    }
    .await;
    // A Tokio file can accept bytes before its blocking write finishes. Drain
    // that work on errors too, before callers release their filesystem guards.
    let drained = file.flush().await;
    received?;
    drained?;
    Ok(())
}

#[cfg(test)]
mod project_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        future::Future,
        pin::Pin,
        task::{Context, Poll},
    };
    use tokio::{io::AsyncWrite, sync::oneshot};

    #[tokio::test]
    async fn native_syncs_report_writeback_errors_and_drain_after_refusal() {
        for refused in [false, true] {
            let mut syncs = FileSyncs::default();
            // A pipe cannot be fsynced. The failure must reach the caller
            // even when the last batch never fills.
            let (pipe, _) = std::io::pipe().unwrap();
            let file = std::fs::File::from(crate::platform::os::fd::OwnedFd::from(pipe));
            syncs.submit(tokio::fs::File::from_std(file)).await.unwrap();

            let (release, wait) = oneshot::channel();
            syncs.pending.spawn_blocking(move || {
                wait.blocking_recv().unwrap();
                Ok(())
            });

            let received = if refused {
                Err(Error::conflict("Stopped"))
            } else {
                Ok(())
            };
            let finish = syncs.finish(received);
            tokio::pin!(finish);
            assert!(futures_util::poll!(&mut finish).is_pending());
            release.send(()).unwrap();
            let error = finish.await.unwrap_err();
            if refused {
                assert!(error.is_conflict());
            } else {
                assert_eq!(error.status, 500);
            }
        }
    }

    #[test]
    fn seed_root_is_budgeted_but_does_not_use_up_a_wire_entry() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            staging_inventory(root.path(), |_| true).unwrap(),
            (ENTRY_ALLOCATION, 1)
        );
        let mut frames = MAX_ENTRIES - 1;
        count_seed_frame(&mut frames, true, MAX_ENTRIES).unwrap();
        count_seed_frame(&mut frames, false, MAX_ENTRIES).unwrap();
        assert_eq!(frames, MAX_ENTRIES);
        assert!(count_seed_frame(&mut frames, true, MAX_ENTRIES).is_err());
    }

    struct BufferedWriter {
        started: Option<oneshot::Sender<()>>,
        release: oneshot::Receiver<()>,
        bytes: Vec<u8>,
    }

    impl AsyncWrite for BufferedWriter {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            self.bytes.extend_from_slice(bytes);
            Poll::Ready(Ok(bytes.len()))
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            if let Some(started) = self.started.take() {
                let _ = started.send(());
            }
            match Pin::new(&mut self.release).poll(cx) {
                Poll::Pending => Poll::Pending,
                Poll::Ready(_) => Poll::Ready(Ok(())),
            }
        }

        fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            self.poll_flush(cx)
        }
    }

    #[tokio::test]
    async fn seed_batches_preserve_wire_bytes_across_files_and_chunks() {
        let root = tempfile::tempdir().unwrap();
        let data = (0..(5 * CHUNK + 2)).map(|i| i as u8).collect::<Vec<_>>();
        let name = "nested\n\"name";
        let path = root.path().join(name);
        std::fs::write(&path, &data).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o751)).unwrap();

        let mut expected = Vec::new();
        wire::write(
            &mut expected,
            &json!({
                "kind": "file",
                "path": name,
                "size": data.len(),
                "mode": 0o751,
            }),
        )
        .await
        .unwrap();
        for chunk in data.chunks(CHUNK) {
            wire::write(&mut expected, &json!({ "data": STANDARD.encode(chunk) }))
                .await
                .unwrap();
        }
        wire::write(&mut expected, &json!({ "complete": true }))
            .await
            .unwrap();
        let mut actual = Vec::new();
        send(root.path(), &mut actual).await.unwrap();
        assert_eq!(actual, expected);

        let count = BATCH_ENTRIES * 2 + 3;
        for i in 0..count {
            std::fs::write(root.path().join(i.to_string()), &data[..i]).unwrap();
        }
        std::fs::create_dir(root.path().join(".codex")).unwrap();
        std::fs::write(root.path().join(".codex/auth.json"), "private").unwrap();
        std::fs::write(root.path().join("skip"), "excluded").unwrap();
        let mut frames = Vec::new();
        send_filtered(root.path(), &mut frames, |p| p != Path::new("skip"))
            .await
            .unwrap();

        let output = tempfile::tempdir().unwrap();
        let budget = data.len() + count * (count - 1) / 2;
        receive(&mut frames.as_slice(), output.path(), budget as u64)
            .await
            .unwrap();
        assert_eq!(std::fs::read(output.path().join(name)).unwrap(), data);
        for i in 0..count {
            assert_eq!(
                std::fs::read(output.path().join(i.to_string())).unwrap(),
                &data[..i]
            );
        }
        assert!(!output.path().join(".codex/auth.json").exists());
        assert!(!output.path().join("skip").exists());
    }

    #[tokio::test]
    async fn stalled_writer_bounds_read_ahead_and_truncation_prevents_completion() {
        use tokio::io::AsyncReadExt;

        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("payload");
        std::fs::write(&path, vec![1; 8 * CHUNK]).unwrap();

        let (mut writer, mut reader) = tokio::io::duplex(4096);
        let transfer = async {
            let result = send(root.path(), &mut writer).await;
            drop(writer);
            result
        };
        let truncate = async {
            let mut bytes = vec![reader.read_u8().await.unwrap()];
            std::fs::write(&path, []).unwrap();
            reader.read_to_end(&mut bytes).await.unwrap();
            bytes
        };
        let (result, bytes) = tokio::join!(transfer, truncate);
        assert!(result.unwrap_err().is_conflict());
        let mut frames = bytes.as_slice();
        while let Some(frame) = wire::read(&mut frames).await.unwrap() {
            assert_ne!(frame["complete"], true);
        }
    }

    #[test]
    fn seed_credential_filter_matches_complete_path_components() {
        assert_eq!(seed_path(Path::new("home/.codex/auth.json")).unwrap(), None);
        let sample = "workspace/docs/sample.codex/auth.json";
        assert_eq!(seed_path(Path::new(sample)).unwrap(), Some(sample));
    }

    #[tokio::test]
    async fn staging_inventory_rejects_the_same_invalid_utf8_as_the_wire_sender() {
        use crate::platform::os::unix::{ffi::OsStringExt, fs::symlink};

        let root = tempfile::tempdir().unwrap();
        let invalid = std::ffi::OsString::from_vec(vec![0xff]);
        let file = root.path().join(&invalid);
        std::fs::write(&file, b"seed").unwrap();
        assert!(staging_inventory(root.path(), |_| true).is_err());
        assert!(send(root.path(), &mut Vec::new()).await.is_err());
        std::fs::remove_file(file).unwrap();
        symlink(invalid, root.path().join("link")).unwrap();
        assert!(staging_inventory(root.path(), |_| true).is_err());
        assert!(send(root.path(), &mut Vec::new()).await.is_err());
    }

    #[tokio::test]
    async fn staging_budget_distinguishes_a_valid_seed_from_the_hard_transfer_limit() {
        let root = tempfile::tempdir().unwrap();
        let mut stream = Vec::new();
        wire::write(
            &mut stream,
            &json!({"path":"payload","kind":"file","size":8}),
        )
        .await
        .unwrap();
        for (maximum, code) in [(16, Some(AVAILABLE_BUDGET_EXHAUSTED)), (7, None)] {
            let mut reader = stream.as_slice();
            let error = receive_admitted(
                &mut reader,
                root.path(),
                4,
                maximum,
                |_| std::future::ready(Ok(0)),
                Durability::StagedTree,
                &mut |_| Ok(()),
            )
            .await
            .unwrap_err();
            assert_eq!(error.status, 400);
            assert_eq!(error.code.as_deref(), code);
            assert!(!root.path().join("payload").exists());
        }
    }

    #[tokio::test]
    async fn staging_reserve_increase_refuses_the_next_payload_chunk() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let state = root.path().join("state");
        let target = data.join("seed");
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        let policy =
            crate::storage::policy::for_node(&json!({"reserveMiB": 64, "reservePercent": 1}))
                .unwrap();
        std::fs::write(
            state.join("storage-policy.json"),
            serde_json::to_vec(&policy).unwrap(),
        )
        .unwrap();
        std::fs::write(
            state.join(crate::microvm::budget::FILE),
            serde_json::to_vec(&json!({
                "nativeModeProtocol": 1, "slots": 1,
                "limits": {"cpu": 1, "memoryMiB": 1024, "diskMiB": 1024},
            }))
            .unwrap(),
        )
        .unwrap();
        let mut admission =
            crate::native::ingress::Admission::staging(&data, &state, &target).unwrap();
        let mut stream = Vec::new();
        wire::write(
            &mut stream,
            &json!({"path": "payload", "kind": "file", "size": 8}),
        )
        .await
        .unwrap();
        wire::write(&mut stream, &json!({"data": STANDARD.encode(b"kept")}))
            .await
            .unwrap();
        wire::write(&mut stream, &json!({"data": STANDARD.encode(b"lost")}))
            .await
            .unwrap();
        let mut payloads = 0;
        let result = receive_admitted(
            &mut stream.as_slice(),
            &target,
            8,
            8,
            |_| std::future::ready(Ok(0)),
            Durability::PerFile,
            &mut |bytes| {
                if bytes == 4 {
                    payloads += 1;
                    if payloads == 2 {
                        let (total, _) = crate::storage::policy::physical_space(&data)?;
                        let mut raised = policy.clone();
                        raised.reserve_mi_b = total / (1024 * 1024) + 1;
                        std::fs::write(
                            state.join("storage-policy.json"),
                            serde_json::to_vec(&raised)?,
                        )?;
                    }
                }
                admission.admit(bytes)
            },
        )
        .await;
        assert_eq!(result.unwrap_err().status, 507);
        assert_eq!(std::fs::read(target.join("payload")).unwrap(), b"kept");
    }

    #[tokio::test]
    async fn malformed_transfer_drains_accepted_writes_before_returning_its_error() {
        for (frame, error) in [
            (
                Some(json!({ "data": "invalid-base64!" })),
                "Invalid workspace bytes.",
            ),
            (
                Some(json!({ "data": STANDARD.encode(b"too-long") })),
                "Invalid workspace chunk size.",
            ),
            (None, "Incomplete workspace transfer."),
        ] {
            let mut stream = Vec::new();
            wire::write(&mut stream, &json!({ "data": STANDARD.encode(b"kept") }))
                .await
                .unwrap();
            if let Some(frame) = frame {
                wire::write(&mut stream, &frame).await.unwrap();
            }
            let (started, draining) = oneshot::channel();
            let (release, released) = oneshot::channel();
            let receiving = tokio::spawn(async move {
                let mut writer = BufferedWriter {
                    started: Some(started),
                    release: released,
                    bytes: Vec::new(),
                };
                let result = receive_contents(&mut stream.as_slice(), &mut writer, 8).await;
                (result, writer.bytes)
            });
            let drained = tokio::time::timeout(std::time::Duration::from_secs(2), draining).await;
            let returned_too_early = receiving.is_finished();
            let _ = release.send(());
            let (result, bytes) = receiving.await.unwrap();
            assert!(
                matches!(drained, Ok(Ok(()))),
                "error path did not drain buffered writes"
            );
            assert!(!returned_too_early);
            assert_eq!(result.unwrap_err().message, error);
            assert_eq!(bytes, b"kept");
        }
    }
}
