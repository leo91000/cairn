//! Operating system services that Cairn uses outside its Linux-only backends.
//!
//! On Unix every name re-exports the standard library, Tokio or libc item, so
//! Linux keeps its exact behavior. macOS replaces what only Linux has (ADR-0110). Windows supplies the subset a native node
//! needs (ADR-0108). Anything that Windows cannot honor returns an error there;
//! it never reports a guarantee that was not applied.
#[cfg(target_os = "linux")]
pub(crate) use ::libc;
// The Linux backends still compile on macOS, where nothing runs them.
#[cfg(all(unix, not(target_os = "linux")))]
pub(crate) use crate::linux_abi as libc;
#[cfg(unix)]
pub(crate) use std::os;
#[cfg(unix)]
#[allow(unused_imports)]
pub(crate) use tokio::signal::unix as signal;

#[cfg(unix)]
pub(crate) mod net {
    pub use tokio::net::{UnixListener, UnixStream, unix};

    /// Whether the peer runs under the account of this process.
    pub(crate) fn same_owner(stream: &UnixStream) -> std::io::Result<bool> {
        // SAFETY: geteuid has no preconditions.
        Ok(stream.peer_cred()?.uid() == unsafe { libc::geteuid() })
    }

    /// Sends the requests of an HTTP client to a local endpoint.
    pub(crate) trait LocalSocket {
        fn local_socket(self, path: &std::path::Path) -> Self;
    }

    impl LocalSocket for reqwest::ClientBuilder {
        fn local_socket(self, path: &std::path::Path) -> Self {
            self.unix_socket(path.to_owned())
        }
    }
}

/// Directories and sizes.
#[cfg(unix)]
pub(crate) mod fs {
    use std::{io, path::Path};

    /// Makes new and removed names in a directory survive a power loss.
    pub(crate) fn sync_directory(path: impl AsRef<Path>) -> io::Result<()> {
        std::fs::File::open(path)?.sync_all()
    }

    pub(crate) async fn sync_directory_async(path: impl AsRef<Path>) -> io::Result<()> {
        tokio::fs::File::open(path).await?.sync_all().await
    }

    pub(crate) async fn symlink_async(
        target: impl AsRef<Path>,
        link: impl AsRef<Path>,
    ) -> io::Result<()> {
        tokio::fs::symlink(target, link).await
    }

    /// Copies a link itself, not what it points to.
    pub(crate) async fn copy_link(link: &Path, copy: &Path) -> io::Result<()> {
        tokio::fs::symlink(tokio::fs::read_link(link).await?, copy).await
    }

    /// Spelling of a link target in archives and on the wire.
    pub(crate) fn portable_target(target: std::path::PathBuf) -> std::path::PathBuf {
        target
    }

    /// Unix links do not depend on what they point to.
    #[expect(
        clippy::unnecessary_wraps,
        reason = "Windows may have to create links again"
    )]
    pub(crate) fn settle_links(_links: Vec<std::path::PathBuf>) -> io::Result<()> {
        Ok(())
    }

    /// Gives a freshly written tree its final name.
    pub(crate) fn rename_fresh(from: &Path, to: &Path) -> io::Result<()> {
        std::fs::rename(from, to)
    }

    pub(crate) async fn rename_fresh_async(from: &Path, to: &Path) -> io::Result<()> {
        tokio::fs::rename(from, to).await
    }

    pub(crate) fn same_volume(a: &Path, b: &Path) -> io::Result<bool> {
        use std::os::unix::fs::MetadataExt;

        Ok(std::fs::metadata(a)?.dev() == std::fs::metadata(b)?.dev())
    }

    #[cfg(test)]
    pub(crate) fn sync_tree(root: &Path) -> io::Result<()> {
        sync_directory(root)
    }

    #[cfg(test)]
    pub(crate) fn remove_tree(root: &Path) -> io::Result<()> {
        std::fs::remove_dir_all(root)
    }

    /// Number of names of a file.
    #[expect(clippy::unnecessary_wraps, reason = "Windows has to open the file")]
    pub(crate) fn links(_path: &Path, metadata: &std::fs::Metadata) -> io::Result<u64> {
        Ok(std::os::unix::fs::MetadataExt::nlink(metadata))
    }

    /// Allocated 512-byte blocks.
    pub(crate) fn blocks(metadata: &std::fs::Metadata) -> u64 {
        std::os::unix::fs::MetadataExt::blocks(metadata)
    }
}

/// Process groups of the coding-engine adapters.
#[cfg(unix)]
pub(crate) mod process {
    pub(crate) fn group(command: &mut tokio::process::Command) {
        command.process_group(0);
    }

    /// A Unix group already contains the child's descendants.
    pub(crate) fn own(_child: &tokio::process::Child) -> std::io::Result<()> {
        Ok(())
    }

    fn signal(pid: u32, signal: i32) {
        // SAFETY: signals only the group led by this child process.
        unsafe { libc::kill(-(pid as i32), signal) };
    }

    /// Asks a single process to stop.
    pub(crate) fn interrupt(pid: u32) {
        // SAFETY: the caller owns this child and has not reaped it.
        unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    }

    pub(crate) fn interrupt_group(pid: u32) {
        signal(pid, libc::SIGTERM);
    }

    pub(crate) fn kill_group(pid: u32) {
        signal(pid, libc::SIGKILL);
    }
}

#[cfg(windows)]
mod windows;

#[cfg(windows)]
pub(crate) use windows::{fs, job, libc, net, os, process, service, signal};
