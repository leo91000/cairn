//! Exclusive ownership of a directory. Windows cannot lock a directory handle,
//! so a named kernel object stands for it and disappears with its owner.
use sha2::{Digest, Sha256};
use std::{
    io,
    os::windows::io::{FromRawHandle, OwnedHandle},
    path::Path,
};
use windows_sys::Win32::{
    Foundation::{ERROR_ALREADY_EXISTS, GetLastError},
    System::Threading::CreateEventW,
};

pub struct Owner(#[expect(dead_code, reason = "closing it releases the directory")] OwnedHandle);

/// Returns `None` while another owner exists, in this process or another one.
pub(super) fn try_own(path: &Path) -> io::Result<Option<Owner>> {
    let canonical = path.canonicalize()?;
    let normalized = canonical.to_string_lossy().to_lowercase();
    let digest = hex::encode(Sha256::digest(normalized.as_bytes()));
    let name: Vec<u16> = format!(r"Global\cairn-directory-{digest}")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    // SAFETY: the name is NUL-terminated and default attributes are allowed.
    let (handle, existed) = unsafe {
        let handle = CreateEventW(std::ptr::null(), 1, 0, name.as_ptr());
        (handle, GetLastError() == ERROR_ALREADY_EXISTS)
    };
    if handle.is_null() {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: this call transferred ownership of a valid handle.
    let handle = unsafe { OwnedHandle::from_raw_handle(handle) };
    Ok((!existed).then_some(Owner(handle)))
}
