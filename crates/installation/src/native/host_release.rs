//! Releases that the Windows host service downloads, verifies and keeps
//! (ADR-0108). The Linux counterpart is `deploy/nodes/native-host.py`.
//!
//! Only the Windows service uses this module. Its tests also run on Linux.
use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    io::{Read, Write},
    path::{Path, PathBuf},
};

/// The release contract between the manager and the Windows host service, which
/// outlives the runtimes it installs.
pub(crate) const PROTOCOL: u64 = super::releases::WINDOWS_HOST_PROTOCOL;
pub(crate) const BINARY: &str = "cairn.exe";
const BINARY_SIZE: u64 = 256 << 20;
/// Download limit that `deploy/nodes/bundle-windows-tools.mjs` also enforces.
pub(crate) const TOOLS_SIZE: u64 = 768 << 20;
const TOOLS_EXTRACTED: u64 = 2048 << 20;
const MANIFEST_SIZE: u64 = 4 << 20;
const MANIFEST: &str = "manifest.json";
const RELEASE: &str = "release.json";
pub(crate) const CANDIDATE: &str = ".candidate-";

/// Programs that every bundle must contain.
pub(crate) const REQUIRED: &[&str] = &[
    "bin/claude.exe",
    "bin/codex.exe",
    "bin/gh.exe",
    "bin/node.exe",
    "bin/opencode.exe",
    "git/bin/bash.exe",
    "git/cmd/git.exe",
];

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Release {
    pub sha256: String,
    pub size: u64,
    pub version: String,
    pub os: String,
    pub arch: String,
    pub native_host_protocol: u64,
    pub runtime_id: String,
    pub tools_sha256: String,
    pub tools_size: u64,
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

impl Release {
    pub(crate) fn validate(self) -> Result<Self> {
        if self.native_host_protocol != PROTOCOL {
            return Err(Error::conflict(
                "This Cairn service is too old for its manager. Rerun the installation command.",
            ));
        }
        let runtime = !self.runtime_id.is_empty()
            && self.runtime_id.len() <= 100
            && self
                .runtime_id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"._-".contains(&byte));
        if self.os != "windows"
            || self.arch != "x86_64"
            || !runtime
            || !digest(&self.sha256)
            || !digest(&self.tools_sha256)
            || !(1..=BINARY_SIZE).contains(&self.size)
            || !(1..=TOOLS_SIZE).contains(&self.tools_size)
        {
            return Err(Error::bad("Invalid Windows release metadata."));
        }
        Ok(self)
    }

    /// Short, because workloads run programs from this directory and Windows
    /// limits the length of their paths.
    pub(crate) fn directory(&self) -> String {
        let identity = format!(
            "{}\0{}\0{}",
            self.sha256, self.tools_sha256, self.runtime_id
        );
        hex::encode(&Sha256::digest(identity)[..12])
    }

    pub(crate) fn read(directory: &Path) -> Result<Self> {
        let release: Self = serde_json::from_slice(&std::fs::read(directory.join(RELEASE))?)?;
        release.validate()
    }
}

/// Copies exactly the approved bytes to a new file. [`Store::publish`] flushes it
/// with the rest of its release.
pub(crate) struct Download {
    file: std::fs::File,
    hasher: Sha256,
    received: u64,
    size: u64,
    sha256: String,
}

impl Download {
    pub(crate) fn create(target: &Path, size: u64, sha256: &str) -> Result<Self> {
        Ok(Self {
            file: std::fs::File::create_new(target)?,
            hasher: Sha256::new(),
            received: 0,
            size,
            sha256: sha256.to_owned(),
        })
    }

    pub(crate) fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.received += bytes.len() as u64;
        if self.received > self.size {
            return Err(Error::bad("The download exceeds its approved size."));
        }
        self.hasher.update(bytes);
        self.file.write_all(bytes)?;
        Ok(())
    }

    pub(crate) fn finish(self) -> Result<()> {
        if self.received != self.size {
            return Err(Error::unavailable("The download ended early."));
        }
        if hex::encode(self.hasher.finalize()) != self.sha256 {
            return Err(Error::bad("The download has another checksum."));
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct Manifest {
    version: u64,
    os: String,
    arch: String,
    files: Vec<Entry>,
}

#[derive(Deserialize)]
struct Entry {
    path: String,
    size: u64,
    sha256: String,
}

/// A name that stays inside the bundle and that Windows spells one way only.
fn portable(path: &str) -> bool {
    path.len() <= 200
        && path.split('/').all(|part| {
            !part.is_empty()
                && !part.ends_with(['.', ' '])
                && !part
                    .chars()
                    .any(|c| c.is_control() || "\\:*?\"<>|".contains(c))
        })
}

fn inventory(manifest: &Manifest) -> Result<()> {
    if manifest.version != 1 || manifest.os != "windows" || manifest.arch != "x86_64" {
        return Err(Error::bad("Unknown tool manifest."));
    }
    let mut names = HashSet::new();
    for entry in &manifest.files {
        if !portable(&entry.path)
            || !digest(&entry.sha256)
            || entry.path.eq_ignore_ascii_case(MANIFEST)
            || !names.insert(entry.path.to_lowercase())
        {
            return Err(Error::bad("Invalid tool manifest."));
        }
    }
    if REQUIRED.iter().any(|path| !names.contains(*path)) {
        return Err(Error::bad("The tool bundle is incomplete."));
    }
    Ok(())
}

/// Extracts exactly the files that the manifest approves.
pub(crate) fn unpack(archive: &Path, destination: &Path) -> Result<()> {
    let invalid = |_| Error::bad("Invalid tool bundle.");
    let mut bundle = zip::ZipArchive::new(std::io::BufReader::new(std::fs::File::open(archive)?))
        .map_err(invalid)?;
    let mut manifest = Vec::new();
    bundle
        .by_name(MANIFEST)
        .map_err(invalid)?
        .take(MANIFEST_SIZE + 1)
        .read_to_end(&mut manifest)?;
    if manifest.len() as u64 > MANIFEST_SIZE {
        return Err(Error::bad("The tool manifest exceeds its limit."));
    }
    let approved: Manifest = serde_json::from_slice(&manifest)?;
    inventory(&approved)?;
    let declared = approved
        .files
        .iter()
        .try_fold(0_u64, |total, entry| total.checked_add(entry.size));
    if declared.is_none_or(|total| total > TOOLS_EXTRACTED) {
        return Err(Error::bad("The tool bundle exceeds its extracted size."));
    }
    let files = bundle.file_names().filter(|name| !name.ends_with('/'));
    if files.count() != approved.files.len() + 1 {
        return Err(Error::bad("The tool bundle has unexpected files."));
    }

    std::fs::create_dir(destination)?;
    for entry in &approved.files {
        let target = destination.join(&entry.path);
        std::fs::create_dir_all(target.parent().expect("a bundle file has a parent"))?;
        let mut source = bundle.by_name(&entry.path).map_err(invalid)?;
        let mut output = Download::create(&target, entry.size, &entry.sha256)?;
        let mut buffer = vec![0; 65_536];
        loop {
            let count = source.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            output.write(&buffer[..count])?;
        }
        output.finish()?;
    }
    std::fs::write(destination.join(MANIFEST), manifest)?;
    Ok(())
}

/// Checks the files of an installed release again before it is reused.
pub(crate) fn verify(directory: &Path, release: &Release) -> Result<()> {
    let changed = || Error::conflict("An installed Cairn file has changed.");
    let matches = |path: &Path, size: u64, sha256: &str| -> Result<bool> {
        let metadata = std::fs::symlink_metadata(path)?;
        if !metadata.is_file() || metadata.len() != size {
            return Ok(false);
        }
        let mut hasher = Sha256::new();
        std::io::copy(&mut std::fs::File::open(path)?, &mut hasher)?;
        Ok(hex::encode(hasher.finalize()) == sha256)
    };
    if Release::read(directory)? != *release
        || !matches(&directory.join(BINARY), release.size, &release.sha256)?
    {
        return Err(changed());
    }
    let tools = directory.join("tools");
    let manifest: Manifest = serde_json::from_slice(&std::fs::read(tools.join(MANIFEST))?)?;
    inventory(&manifest)?;
    for entry in &manifest.files {
        if !matches(&tools.join(&entry.path), entry.size, &entry.sha256)? {
            return Err(changed());
        }
    }
    Ok(())
}

fn is_candidate(path: &Path) -> bool {
    path.file_name()
        .is_some_and(|name| name.to_string_lossy().starts_with(CANDIDATE))
}

/// Installed releases below one directory, and the one the service runs.
pub(crate) struct Store {
    root: PathBuf,
}

impl Store {
    pub(crate) fn new(root: &Path) -> Self {
        Self {
            root: root.to_owned(),
        }
    }

    pub(crate) fn versions(&self) -> PathBuf {
        self.root.join("versions")
    }

    pub(crate) fn destination(&self, release: &Release) -> PathBuf {
        self.versions().join(release.directory())
    }

    /// Completes a candidate directory that holds verified files, and gives it
    /// its final name.
    pub(crate) fn publish(&self, candidate: &Path, release: &Release) -> Result<PathBuf> {
        std::fs::write(candidate.join(RELEASE), serde_json::to_vec_pretty(release)?)?;
        crate::platform::fs::sync_tree(candidate)?;
        let destination = self.destination(release);
        #[cfg(windows)]
        crate::platform::fs::rename_directory(candidate, &destination)?;

        #[cfg(not(windows))]
        std::fs::rename(candidate, &destination)?;

        crate::platform::fs::sync_directory(self.versions())?;
        Ok(destination)
    }

    pub(crate) fn current(&self) -> Result<PathBuf> {
        let name = std::fs::read_to_string(self.root.join("current"))?;
        if name.len() != 24 || !name.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return Err(Error::bad("Invalid current Cairn release."));
        }
        Ok(self.versions().join(name))
    }

    pub(crate) async fn select(&self, directory: &Path) -> Result<()> {
        let name = directory
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| Error::bad("Invalid Cairn release directory."))?;
        crate::skills::atomic_write(&self.root.join("current"), name.as_bytes()).await
    }

    /// Removes what interrupted or failed installations left.
    pub(crate) fn remove_candidates(&self) -> Result<()> {
        for entry in std::fs::read_dir(self.versions())? {
            let path = entry?.path();
            if is_candidate(&path) {
                crate::platform::fs::remove_tree(&path)?;
            }
        }
        Ok(())
    }

    /// Removes every release except the given ones. No environment outlives the
    /// service on Windows, so older conversations never need their old release.
    pub(crate) fn collect(&self, keep: &[&Path]) -> Result<()> {
        for entry in std::fs::read_dir(self.versions())? {
            let path = entry?.path();
            if keep.contains(&path.as_path()) {
                continue;
            }
            // Leave anything that this service did not install.
            if is_candidate(&path) || Release::read(&path).is_ok() {
                crate::platform::fs::remove_tree(&path)?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sha(bytes: &[u8]) -> String {
        hex::encode(Sha256::digest(bytes))
    }

    fn release(binary: &[u8], archive: &[u8], runtime: &str) -> Release {
        Release {
            sha256: sha(binary),
            size: binary.len() as u64,
            version: "1.0.0".into(),
            os: "windows".into(),
            arch: "x86_64".into(),
            native_host_protocol: PROTOCOL,
            runtime_id: runtime.into(),
            tools_sha256: sha(archive),
            tools_size: archive.len() as u64,
        }
    }

    fn archive(files: &[(&str, &[u8])], listed: &[(&str, &[u8])]) -> Vec<u8> {
        let options = zip::write::SimpleFileOptions::default();
        let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let manifest = json!({
            "version": 1,
            "os": "windows",
            "arch": "x86_64",
            "files": listed.iter().map(|(path, bytes)| json!({
                "path": path,
                "size": bytes.len(),
                "sha256": sha(bytes),
            })).collect::<Vec<_>>(),
        });
        writer.start_file(MANIFEST, options).unwrap();
        writer.write_all(manifest.to_string().as_bytes()).unwrap();
        for (path, bytes) in files {
            writer.start_file(*path, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn tools() -> Vec<(&'static str, &'static [u8])> {
        REQUIRED
            .iter()
            .map(|path| (*path, path.as_bytes()))
            .collect()
    }

    fn extract(bytes: &[u8]) -> Result<tempfile::TempDir> {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("tools.zip");
        std::fs::write(&file, bytes).unwrap();
        unpack(&file, &root.path().join("tools"))?;
        Ok(root)
    }

    #[test]
    fn a_bundle_contains_exactly_its_approved_files() {
        let expected = tools();
        let root = extract(&archive(&expected, &expected)).unwrap();
        let shell = root.path().join("tools/git/bin/bash.exe");
        assert_eq!(std::fs::read(shell).unwrap(), b"git/bin/bash.exe");

        let mut extra = tools();
        extra.push(("bin/extra.exe", b"extra"));
        assert!(extract(&archive(&extra, &expected)).is_err());
        assert!(extract(&archive(&expected, &extra)).is_err());
        assert!(extract(&archive(&expected[1..], &expected[1..])).is_err());

        let mut changed = tools();
        changed[0].1 = b"another file";
        assert!(extract(&archive(&changed, &expected)).is_err());
    }

    #[test]
    fn bundle_names_cannot_leave_the_bundle() {
        for path in [
            "../cairn.exe",
            "/cairn.exe",
            "bin//cairn.exe",
            "bin\\cairn.exe",
            "C:cairn.exe",
            "bin/cairn.exe:stream",
            "bin/cairn.exe.",
            "bin/cairn.exe ",
            "",
        ] {
            assert!(!portable(path), "{path}");
        }
        assert!(portable("git/usr/share/terminfo/78/xterm+256color"));

        let mut twice = tools();
        twice.push(("BIN/NODE.EXE", b"other"));
        assert!(extract(&archive(&twice, &twice)).is_err());
    }

    #[test]
    fn a_download_must_match_its_size_and_checksum() {
        let root = tempfile::tempdir().unwrap();
        let target = |name: &str| root.path().join(name);
        let mut good = Download::create(&target("good"), 4, &sha(b"data")).unwrap();
        good.write(b"da").unwrap();
        good.write(b"ta").unwrap();
        good.finish().unwrap();
        assert!(Download::create(&target("good"), 4, &sha(b"data")).is_err());

        let mut long = Download::create(&target("long"), 4, &sha(b"data")).unwrap();
        assert!(long.write(b"data!").is_err());
        let mut short = Download::create(&target("short"), 4, &sha(b"data")).unwrap();
        short.write(b"dat").unwrap();
        // A broken transfer is worth another attempt; a wrong file is not.
        assert_eq!(short.finish().unwrap_err().status, 503);
        let mut other = Download::create(&target("other"), 4, &sha(b"data")).unwrap();
        other.write(b"date").unwrap();
        assert_eq!(other.finish().unwrap_err().status, 400);
    }

    #[test]
    fn releases_for_other_hosts_are_refused() {
        let valid = release(b"binary", b"tools", "runtime-1");
        assert!(valid.clone().validate().is_ok());
        let refuse = |change: fn(&mut Release)| {
            let mut release = valid.clone();
            change(&mut release);
            assert!(release.validate().is_err());
        };
        refuse(|r| r.os = "linux".into());
        refuse(|r| r.arch = "aarch64".into());
        refuse(|r| r.native_host_protocol += 1);
        refuse(|r| r.runtime_id = "../other".into());
        refuse(|r| r.sha256 = r.sha256.to_uppercase());
        refuse(|r| r.size = 0);
        refuse(|r| r.tools_size = TOOLS_SIZE + 1);
    }

    #[tokio::test]
    async fn collection_keeps_only_the_current_and_previous_release() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::new(&root.path().join("host"));
        let bundle = archive(&tools(), &tools());
        let mut directories = Vec::new();
        for runtime in ["old", "previous", "current"] {
            let release = release(runtime.as_bytes(), &bundle, runtime);
            let candidate = store.versions().join(format!("{CANDIDATE}{runtime}"));
            std::fs::create_dir_all(&candidate).unwrap();
            std::fs::write(candidate.join(BINARY), runtime).unwrap();
            let zip = root.path().join("tools.zip");
            std::fs::write(&zip, &bundle).unwrap();
            unpack(&zip, &candidate.join("tools")).unwrap();
            let directory = store.publish(&candidate, &release).unwrap();
            verify(&directory, &release).unwrap();
            directories.push(directory);
        }
        let interrupted = store.versions().join(".candidate-interrupted");
        std::fs::create_dir(store.versions().join("unrelated")).unwrap();
        std::fs::create_dir(&interrupted).unwrap();
        store.remove_candidates().unwrap();
        assert!(!interrupted.exists());
        assert!(directories.iter().all(|directory| directory.is_dir()));

        std::fs::create_dir(&interrupted).unwrap();
        store.select(&directories[2]).await.unwrap();
        assert_eq!(store.current().unwrap(), directories[2]);
        store.collect(&[&directories[2], &directories[1]]).unwrap();
        let kept = directories.iter().map(|d| d.is_dir()).collect::<Vec<_>>();
        assert_eq!(kept, [false, true, true]);
        assert!(!interrupted.exists());
        assert!(store.versions().join("unrelated").exists());

        std::fs::write(directories[2].join("tools/bin/node.exe"), "changed").unwrap();
        let current = Release::read(&directories[2]).unwrap();
        assert!(verify(&directories[2], &current).is_err());
    }
}
