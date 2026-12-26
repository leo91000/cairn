//! Windows implementation of the services described in the parent module.
pub(crate) mod directory_lock;
pub(crate) mod fs;
pub(crate) mod job;
pub(crate) mod net;
pub(crate) mod os;
pub(crate) mod process;
pub(crate) mod service;
pub(crate) mod signal;

/// Unix names whose Windows value has the same purpose. The open flags are
/// `CreateFile` flags, or zero when Windows always behaves that way.
pub(crate) mod libc {
    use windows_sys::Win32::Storage::FileSystem::{
        FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    };

    pub const O_NONBLOCK: u32 = 0;
    pub const O_NOCTTY: u32 = 0;
    pub const O_CLOEXEC: u32 = 0;
    pub const O_DIRECTORY: u32 = FILE_FLAG_BACKUP_SEMANTICS;
    /// Opens a link itself. Callers must keep checking the metadata of the
    /// opened handle, which then reports a link.
    pub const O_NOFOLLOW: u32 = FILE_FLAG_OPEN_REPARSE_POINT;

    /// Tokio accepts a whole frame of this size in one poll.
    pub const PIPE_BUF: usize = 4096;

    // File types in Unix mode bits, as project archives store them.
    pub const S_IFMT: u32 = 0o170_000;
    pub const S_IFREG: u32 = 0o100_000;
    pub const S_IFLNK: u32 = 0o120_000;
}

pub(super) fn wide(value: &std::ffi::OsStr) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;

    value.encode_wide().chain(Some(0)).collect()
}

/// Turns the result of a call that reports failure through `GetLastError`.
pub(super) fn check(result: windows_sys::core::BOOL) -> std::io::Result<()> {
    if result == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}
