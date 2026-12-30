//! Private captures owned by the child conversation and imported through normal workspace preparation.
use crate::platform::libc;
use crate::platform::os::unix::fs::{PermissionsExt, symlink};
use crate::{
    config::Config,
    error::{Error, Result},
    store::{Db, Store},
    validation::uuid,
};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    collections::HashSet,
    fs::{self, File},
    io::{self, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::{io::AsyncWriteExt, process::Command};
use zip::{
    CompressionMethod, ZipArchive,
    read::{ArchiveOffset, Config as ZipConfig},
};

const PREFIX: &str = "delegated-project:";
pub(super) const MAX_BYTES: u64 = 128 * 1024 * 1024;
const MAX_INDEX: u64 = 4 * 1024 * 1024;
const MAX_FILES: usize = 20_000;
const MAX_DIRECTORIES: usize = 20_000;
const MAX_PATH_BYTES: usize = 1024;
const MAX_ENTRY_NAME: usize = MAX_PATH_BYTES + "files/".len();

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Seed {
    project: String,
    revision: String,
    bytes: u64,
    extra: Vec<String>,
    /// A comparison contains only the shallow commit pack, with no working edits.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    commit: Option<String>,
}

pub(super) struct Pending {
    file: tempfile::NamedTempFile,
    seed: Seed,
}

impl Pending {
    pub(super) fn new(
        file: tempfile::NamedTempFile,
        project: &str,
        revision: &str,
        extra: &[String],
    ) -> Result<Self> {
        let bytes = file.as_file().metadata()?.len();
        Ok(Self {
            file,
            seed: Seed {
                project: project.into(),
                revision: revision.into(),
                bytes,
                extra: extra.to_vec(),
                commit: None,
            },
        })
    }

    fn reserve(&self, db: &Db<'_>, count: usize) -> Result<PathBuf> {
        let parent = self.file.path().parent().ok_or_else(invalid)?.to_owned();
        let existing = db.keys(PREFIX)?;
        // A filesystem publication can precede a failed SQLite commit. Every
        // subsequent writer can safely reconcile it after that transaction has
        // settled. UUID names are installed snapshots, never in-flight downloads.
        let retained = existing
            .iter()
            .map(|(key, _)| key.as_str())
            .collect::<HashSet<_>>();
        for entry in fs::read_dir(&parent)? {
            let entry = entry?;
            let name = entry.file_name();
            if let Some(name) = name.to_str()
                && uuid(name).is_ok()
                && !retained.contains(key(name).as_str())
            {
                fs::remove_file(entry.path())?;
            }
        }
        let bytes = existing
            .iter()
            .map(|(_, seed)| seed["bytes"].as_u64().unwrap_or(MAX_BYTES))
            .sum::<u64>();
        if existing.len() + count > 128
            || bytes + count as u64 * self.seed.bytes > 2 * 1024 * 1024 * 1024
        {
            return Err(Error::too_large(
                "This installation has reached its retained project snapshot limit (128 snapshots or 2 GiB).",
            ));
        }
        Ok(parent)
    }

    /// The manager owns both immutable links. Workspace preparation imports
    /// each pack into a new repository, never linking files into either guest.
    pub(super) fn commit_comparison(
        mut self,
        db: &Db<'_>,
        children: [&str; 2],
        commit: String,
    ) -> Result<()> {
        let parent = self.reserve(db, children.len())?;
        self.seed.commit = Some(commit);
        for child in children {
            uuid(child)?;
            db.set_as(&key(child), &self.seed, None)?;
        }
        let [first, second] = children.map(|id| parent.join(id));
        fs::hard_link(self.file.path(), &first)?;
        if let Err(error) = fs::hard_link(self.file.path(), &second) {
            fs::remove_file(first)?;
            return Err(error.into());
        }
        if let Err(error) = crate::platform::fs::sync_directory(parent) {
            fs::remove_file(first)?;
            fs::remove_file(second)?;
            return Err(error.into());
        }
        Ok(())
    }

    pub(super) fn commit(self, db: &Db<'_>, chat: &str) -> Result<()> {
        let parent = self.reserve(db, 1)?;
        self.file
            .persist_noclobber(parent.join(chat))
            .map_err(|error| Error::from(error.error))?;
        crate::platform::fs::sync_directory(parent)?;
        db.set_as(&key(chat), &self.seed, None)
    }
}

pub(crate) fn key(chat: &str) -> String {
    format!("{PREFIX}{chat}")
}

/// Rehydrate the private descriptor only at the workspace preparation boundary.
pub(crate) async fn preparation_run<'a>(
    store: &Store,
    run: &'a serde_json::Value,
) -> Result<Cow<'a, serde_json::Value>> {
    let comparing = run["snapshot"]["delegation"] == "comparison";
    let Some(marker) = run.get("delegatedProject") else {
        if comparing {
            return Err(invalid());
        }
        return Ok(Cow::Borrowed(run));
    };
    let chat = crate::validation::text(run, "chatId");
    uuid(chat)?;
    let seed: Seed = store.kv_as(&key(chat)).await?.ok_or_else(invalid)?;
    if marker["project"] != seed.project || (comparing && seed.commit.is_none()) {
        return Err(invalid());
    }
    let mut prepared = run.clone();
    prepared["delegatedProject"] = serde_json::to_value(seed)?;
    Ok(Cow::Owned(prepared))
}

pub(crate) fn directory(config: &Config) -> PathBuf {
    config.data_dir.join("delegated-projects")
}

/// The manager's startup owns this directory before requests can begin.
pub(crate) async fn recover(s: &crate::service::Service) -> Result<()> {
    let directory = directory(&s.config);
    let Ok(mut entries) = tokio::fs::read_dir(&directory).await else {
        if tokio::fs::try_exists(directory).await? {
            return Err(Error::unavailable(
                "Could not reconcile private project snapshots.",
            ));
        }
        return Ok(());
    };
    let retained = s
        .store
        .read(|db| {
            db.keys(PREFIX).map(|values| {
                values
                    .into_iter()
                    .map(|(key, _)| key)
                    .collect::<HashSet<_>>()
            })
        })
        .await?;
    while let Some(entry) = entries.next_entry().await? {
        let name = entry.file_name();
        if !retained.contains(&key(&name.to_string_lossy())) {
            tokio::fs::remove_file(entry.path()).await?;
        }
    }
    Ok(())
}

pub(super) fn validate_selection(paths: &[String]) -> Result<()> {
    if paths.len() > 64 {
        return Err(Error::bad("Select at most 64 additional untracked files."));
    }
    let mut unique = HashSet::new();
    for path in paths {
        if !valid_path(path) || !unique.insert(path) {
            return Err(Error::bad(
                "Select unique repository-relative file paths without private directories, traversal or Git metadata.",
            ));
        }
    }
    Ok(())
}

pub(crate) fn private_component(part: &[u8]) -> bool {
    // Match Git path bytes the same way as the source filter, even for
    // committed paths that cannot be represented as UTF-8 working paths.
    let lowercase = part.to_ascii_lowercase();
    let part = lowercase.as_slice();
    (part.starts_with(b".env.")
        && !matches!(part, b".env.example" | b".env.sample" | b".env.template"))
        || matches!(
            part,
            b".git"
                | b".codex"
                | b".claude"
                | b".agents"
                | b".config"
                | b".ssh"
                | b".gnupg"
                | b".aws"
                | b".cache"
                | b".local"
                | b"node_modules"
                | b".git-credentials"
                | b".netrc"
                | b".npmrc"
                | b".pypirc"
                | b".env"
                | b".gitconfig"
                | b".opencode"
                | b".gemini"
                | b".antigravity"
                | b".acp"
                | b".kiro"
                | b".vibe"
                | b".kube"
                | b".docker"
                | b".gcloud"
                | b".secrets"
                | b".password-store"
        )
}

fn valid_path(path: &str) -> bool {
    path.len() <= MAX_PATH_BYTES
        && !path.contains(['\\', '\0'])
        && path
            .split('/')
            .all(|part| !matches!(part, "" | "." | "..") && !private_component(part.as_bytes()))
}

fn invalid() -> Error {
    Error::bad(
        "The delegated project snapshot is incomplete or invalid. Capture the parent project again.",
    )
}

pub(super) fn digest(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn zip_error(_: zip::result::ZipError) -> Error {
    invalid()
}

fn entry(archive: &mut ZipArchive<File>, name: &str, limit: u64) -> Result<Vec<u8>> {
    let file = archive.by_name(name).map_err(zip_error)?;
    let size = file.size();
    if size > limit || file.compression() != CompressionMethod::Stored {
        return Err(invalid());
    }
    let mut data = Vec::new();
    file.take(size + 1).read_to_end(&mut data)?;
    if data.len() as u64 != size {
        return Err(invalid());
    }
    Ok(data)
}

fn check_index(index: &[u8], hash_length: usize) -> Result<HashSet<&str>> {
    let index = std::str::from_utf8(index).map_err(|_| invalid())?;
    if !index.is_empty() && !index.ends_with('\0') {
        return Err(invalid());
    }
    let mut paths = HashSet::new();
    for record in index.split_terminator('\0') {
        let (info, path) = record.split_once('\t').ok_or_else(invalid)?;
        let (mode, rest) = info.split_once(' ').ok_or_else(invalid)?;
        let (sha, stage) = rest.split_once(' ').ok_or_else(invalid)?;
        if !matches!(mode, "100644" | "100755" | "120000")
            || stage != "0"
            || !digest(sha, hash_length)
            || !valid_path(path)
            || !paths.insert(path)
        {
            return Err(invalid());
        }
    }
    if paths.len() > MAX_FILES {
        return Err(invalid());
    }
    Ok(paths)
}

/// The capture emits a single-disk, non-ZIP64 archive with plain central
/// records and no comment. Check that envelope before the ZIP library's eager
/// directory allocation. A valid terminal directory also prevents the parser
/// from searching file contents for another directory after a malformed one.
pub(super) fn archive_entries(file: &mut File) -> Result<usize> {
    let file_length = file.metadata()?.len();
    let mut end = [0; 22];
    let footer = file_length
        .checked_sub(end.len() as u64)
        .ok_or_else(invalid)?;
    if file_length > MAX_BYTES {
        return Err(invalid());
    }
    file.seek(SeekFrom::Start(footer))?;
    file.read_exact(&mut end).map_err(|_| invalid())?;

    let count = u16::from_le_bytes(end[10..12].try_into().unwrap()) as usize;
    let length = u32::from_le_bytes(end[12..16].try_into().unwrap()) as u64;
    let start = u32::from_le_bytes(end[16..20].try_into().unwrap()) as u64;
    if end[..4] != *b"PK\x05\x06"
        || end[4..8] != [0; 4]
        || end[8..10] != end[10..12]
        || end[20..] != [0; 2]
        || !(3..=MAX_FILES + 4).contains(&count)
        || start == 0
        || start + length != footer
    {
        return Err(invalid());
    }

    file.seek(SeekFrom::Start(start))?;
    let mut directory = BufReader::new(file).take(length);
    let mut name = [0; MAX_ENTRY_NAME];
    for _ in 0..count {
        let mut record = [0; 46];
        directory.read_exact(&mut record).map_err(|_| invalid())?;
        let name_length = u16::from_le_bytes(record[28..30].try_into().unwrap()) as usize;
        let local_offset = u32::from_le_bytes(record[42..46].try_into().unwrap()) as u64;
        if record[..4] != *b"PK\x01\x02"
            || record[10..12] != [0; 2]
            || record[30..36] != [0; 6]
            || !(1..=MAX_ENTRY_NAME).contains(&name_length)
            || local_offset >= start
        {
            return Err(invalid());
        }
        directory
            .read_exact(&mut name[..name_length])
            .map_err(|_| invalid())?;
    }
    if directory.limit() != 0 {
        return Err(invalid());
    }
    Ok(count)
}

fn unpack(mut file: File, staging: &Path, extra: &[String]) -> Result<(String, Vec<u8>)> {
    let count = archive_entries(&mut file)?;
    let config = ZipConfig {
        archive_offset: ArchiveOffset::Known(0),
    };
    let mut archive = ZipArchive::with_config(config, file).map_err(zip_error)?;
    if archive.len() != count {
        return Err(invalid());
    }

    let head = String::from_utf8(entry(&mut archive, "head", 64)?).map_err(|_| invalid())?;
    if !matches!(head.len(), 40 | 64) || !digest(&head, head.len()) {
        return Err(invalid());
    }
    if archive.index_for_name("shallow").is_some() {
        let data = entry(&mut archive, "shallow", MAX_INDEX)?;
        let shallow = std::str::from_utf8(&data).map_err(|_| invalid())?;
        if !shallow.ends_with('\n')
            || !shallow
                .split_terminator('\n')
                .all(|line| digest(line, head.len()))
        {
            return Err(invalid());
        }
        fs::write(staging.join("shallow"), data)?;
    }
    let index = entry(&mut archive, "index", MAX_INDEX)?;
    let tracked = check_index(&index, head.len())?;

    // Check modes, lengths and ancestor collisions before extracting anything.
    let mut total = 0u64;
    let mut paths = HashSet::new();
    for i in 0..archive.len() {
        let file = archive.by_index(i).map_err(zip_error)?;
        total = total.saturating_add(file.size());
        if total > MAX_BYTES || file.compression() != CompressionMethod::Stored {
            return Err(invalid());
        }
        let name = std::str::from_utf8(file.name_raw()).map_err(|_| invalid())?;
        if matches!(name, "head" | "index" | "history.pack" | "shallow") {
            continue;
        }
        let relative = name.strip_prefix("files/").ok_or_else(invalid)?;
        if !valid_path(relative) || !paths.insert(relative.to_owned()) || paths.len() > MAX_FILES {
            return Err(invalid());
        }
        match file.unix_mode() {
            Some(0o100644 | 0o100755) => {}
            Some(0o120777) if (1..=1024).contains(&file.size()) => {}
            _ => return Err(invalid()),
        }
    }
    let actual_extra = paths
        .iter()
        .filter(|path| !tracked.contains(path.as_str()))
        .collect::<HashSet<_>>();
    if actual_extra != extra.iter().collect::<HashSet<_>>() {
        return Err(invalid());
    }
    let mut directories = HashSet::new();
    for path in &paths {
        for parent in Path::new(path).ancestors().skip(1) {
            if paths.contains(parent.to_str().ok_or_else(invalid)?) {
                return Err(invalid());
            }
            directories.insert(parent);
            if directories.len() > MAX_DIRECTORIES {
                return Err(invalid());
            }
        }
    }

    let checkout = staging.join("checkout");
    fs::create_dir(&checkout)?;
    for path in paths {
        let mut file = archive
            .by_name(&format!("files/{path}"))
            .map_err(zip_error)?;
        let target = checkout.join(path);
        fs::create_dir_all(target.parent().ok_or_else(invalid)?)?;
        let mode = file.unix_mode().ok_or_else(invalid)?;
        if mode == 0o120777 {
            let mut reference = String::new();
            file.read_to_string(&mut reference)?;
            if reference.len() as u64 != file.size() || !valid_link(&reference) {
                return Err(invalid());
            }
            symlink(reference, target)?;
        } else {
            let mut output = File::options().create_new(true).write(true).open(target)?;
            let size = file.size();
            if io::copy(&mut file.take(size + 1), &mut output)? != size {
                return Err(invalid());
            }
            output.set_permissions(fs::Permissions::from_mode(mode & 0o777))?;
        }
    }
    let pack = archive.by_name("history.pack").map_err(zip_error)?;
    let size = pack.size();
    let mut output = File::create(staging.join("history.pack"))?;
    if io::copy(&mut pack.take(size + 1), &mut output)? != size {
        return Err(invalid());
    }
    Ok((head, index))
}

fn valid_link(target: &str) -> bool {
    !target.is_empty()
        && !target.starts_with('/')
        && !target.contains(['\\', '\0'])
        && target
            .split('/')
            .all(|part| part != ".." && !private_component(part.as_bytes()))
}

pub(super) fn git_command(checkout: &Path, args: &[&str], stdin: Stdio) -> Command {
    let mut command = tokio::process::Command::new("git");
    command
        .args(args)
        .current_dir(checkout)
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("GIT_NO_LAZY_FETCH", "1")
        .stdin(stdin)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    // Git reads pack data from the workload. Bound object expansion independently
    // of the encoded archive limit, and use only a freshly initialized repository.
    // Only a manager verifies snapshots, and no manager runs on Windows.
    #[cfg(unix)]
    unsafe {
        command.pre_exec(|| {
            let limits = libc::rlimit {
                rlim_cur: 1536 * 1024 * 1024,
                rlim_max: 1536 * 1024 * 1024,
            };
            if libc::setrlimit(libc::RLIMIT_AS, &limits) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    command
}

async fn git(checkout: &Path, args: &[&str], stdin: Stdio, input: &[u8]) -> Result<()> {
    let mut command = git_command(checkout, args, stdin);
    let mut child = command.spawn()?;
    let result = tokio::time::timeout(Duration::from_secs(60), async {
        if let Some(mut pipe) = child.stdin.take() {
            pipe.write_all(input).await?;
        }
        child.wait().await
    })
    .await
    .map_err(|_| Error::bad("Timed out verifying the delegated project's Git objects."))??;
    if !result.success() {
        return Err(invalid());
    }
    Ok(())
}

async fn head_index_paths(checkout: &Path) -> Result<Vec<u8>> {
    let mut child = git_command(checkout, &["ls-files", "-z"], Stdio::null())
        .stdout(Stdio::piped())
        .spawn()?;
    let stdout = child.stdout.take().ok_or_else(invalid)?;
    let (paths, status) = tokio::time::timeout(Duration::from_secs(60), async {
        tokio::try_join!(
            crate::process::read_bounded(stdout, MAX_INDEX as usize),
            async { child.wait().await.map_err(Error::from) },
        )
    })
    .await
    .map_err(|_| Error::bad("Timed out reading the delegated project's committed index."))??;
    if !status.success() {
        return Err(invalid());
    }
    Ok(paths)
}

async fn restore_index(checkout: &Path, head: &str, index: &[u8]) -> Result<()> {
    git(checkout, &["read-tree", head], Stdio::null(), &[]).await?;
    let captured = check_index(index, head.len())?;
    let head_paths = head_index_paths(checkout).await?;
    let removal = format!("0 {}\t", "0".repeat(head.len()));
    let mut updates = Vec::new();
    let mut hidden = Vec::new();
    for path in head_paths
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
    {
        let private = path.split(|byte| *byte == b'/').any(private_component);
        if private {
            hidden.extend_from_slice(path);
            hidden.push(0);
        } else if !std::str::from_utf8(path).is_ok_and(|path| captured.contains(path)) {
            updates.extend_from_slice(removal.as_bytes());
            updates.extend_from_slice(path);
            updates.push(0);
        }
    }

    updates.extend_from_slice(index);
    if !updates.is_empty() {
        git(
            checkout,
            &["update-index", "-z", "--index-info"],
            Stdio::piped(),
            &updates,
        )
        .await?;
    }
    if !hidden.is_empty() {
        // Reserved files keep their committed index entries. Skipping their
        // working copies prevents Git from reporting an unintended deletion.
        git(
            checkout,
            &["update-index", "--skip-worktree", "-z", "--stdin"],
            Stdio::piped(),
            &hidden,
        )
        .await?;
    }
    git(checkout, &["write-tree"], Stdio::null(), &[]).await
}

pub(super) async fn restore(file: File, target: &Path, extra: Vec<String>) -> Result<String> {
    let parent = target.parent().ok_or_else(invalid)?;
    let staging = tempfile::tempdir_in(parent)?;
    let staging = tokio::task::spawn_blocking(move || {
        let captured = unpack(file, staging.path(), &extra)?;
        Ok::<_, Error>((staging, captured))
    })
    .await
    .map_err(Error::internal)??;
    let (staging, (head, index)) = staging;
    let pack = File::open(staging.path().join("history.pack"))?;
    let checkout = import_history(staging.path(), &head, pack).await?;
    restore_index(&checkout, &head, &index).await?;
    tokio::fs::rename(checkout, target).await?;
    Ok(head)
}

async fn import_history(staging: &Path, head: &str, pack: File) -> Result<PathBuf> {
    let checkout = staging.join("checkout");
    let format = if head.len() == 64 {
        "--object-format=sha256"
    } else {
        "--object-format=sha1"
    };
    git(
        &checkout,
        &["init", "--template=", format],
        Stdio::null(),
        &[],
    )
    .await?;
    // Strict indexing must know which commit parents are deliberately absent.
    // Old captures omit this file and still require complete connectivity.
    let shallow = staging.join("shallow");
    if shallow.try_exists()? {
        tokio::fs::rename(shallow, checkout.join(".git/shallow")).await?;
    }
    git(
        &checkout,
        &[
            "index-pack",
            "--stdin",
            "--strict",
            "--threads=2",
            "--max-input-size=134217728",
        ],
        pack.into(),
        &[],
    )
    .await?;
    git(
        &checkout,
        &["cat-file", "-e", &format!("{head}^{{commit}}")],
        Stdio::null(),
        &[],
    )
    .await?;
    git(
        &checkout,
        &["update-ref", "--no-deref", "HEAD", head],
        Stdio::null(),
        &[],
    )
    .await?;
    Ok(checkout)
}

async fn restore_comparison(file: File, target: &Path, head: &str) -> Result<()> {
    if !matches!(head.len(), 40 | 64) || !digest(head, head.len()) {
        return Err(invalid());
    }
    let staging = tempfile::tempdir_in(target.parent().ok_or_else(invalid)?)?;
    tokio::fs::create_dir(staging.path().join("checkout")).await?;
    tokio::fs::write(staging.path().join("shallow"), format!("{head}\n")).await?;
    let checkout = import_history(staging.path(), head, file).await?;
    git(
        &checkout,
        &["read-tree", "--reset", "-u", head],
        Stdio::null(),
        &[],
    )
    .await?;
    tokio::fs::rename(checkout, target).await?;
    Ok(())
}

pub(crate) async fn materialize(
    config: &Config,
    run: &serde_json::Value,
    target: &Path,
    project: &serde_json::Value,
) -> Result<Option<String>> {
    let Some(value) = run.get("delegatedProject") else {
        return Ok(None);
    };
    let seed: Seed = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
    if project["id"] != seed.project || project["revision"] != seed.revision {
        return Err(Error::conflict(
            "The selected project changed since this task was delegated.",
        ));
    }
    let chat = crate::validation::text(run, "chatId");
    uuid(chat)?;
    let file = File::open(directory(config).join(chat)).map_err(|_| invalid())?;
    if file.metadata()?.len() != seed.bytes || seed.bytes > MAX_BYTES {
        return Err(invalid());
    }
    if let Some(head) = seed.commit {
        restore_comparison(file, target, &head).await?;
        return Ok(Some(head));
    }

    Ok(Some(restore(file, target, seed.extra).await?))
}
