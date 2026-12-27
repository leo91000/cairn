//! Requests, receipts and limits of the supervised processes of an environment.
use serde::{Deserialize, Serialize};
use std::{collections::VecDeque, io, path::PathBuf, time::Duration};

pub(super) const MAX_REQUEST: usize = 256 * 1024;
pub(super) const GRACEFUL_PROVIDER_STOP: &[u8] = b"g";
pub(super) const PAUSE_PROVIDER: &[u8] = b"p";
pub(super) const SUDO_FALLBACK: &str = "CAIRN_HELPER_SUDO_FALLBACK";
pub(super) const LOG_LIMIT: usize = 16 * 1024;
pub(super) const TERMINATION_GRACE: Duration = Duration::from_secs(2);
pub(super) const PROVIDER_STOP_GRACE: Duration = Duration::from_millis(1300);
// Claude allows three seconds for child termination, then drains stderr.
// Only a planned pause gives the adapter time for that whole sequence.
pub(super) const PAUSE_WRAPPER_GRACE: Duration = Duration::from_secs(5);
// A killed process still releases its memory and dirty pages before it exits.
// Large compilers under I/O pressure take seconds.
pub(super) const KILLED_EXIT_BUDGET: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Request {
    pub command: String,
    #[serde(default)]
    pub environment: crate::process::Environment,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<Vec<String>>,
    /// Optional startup cutoff. Once started, the provider has the original lifetime.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start_before_boot_ms: Option<u64>,
    /// Project-inheriting directory whose quota is rechecked in the provider child.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub startup_project: Option<PathBuf>,
    /// Use the controller-owned startup flag and unrestricted capacity mount.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_startup_space: Option<super::protocol::NativeStartupSpace>,
    /// Absolute CLOCK_BOOTTIME deadline shared by this environment and helper.
    pub deadline_boot_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Receipt {
    pub exit_code: Option<i32>,
    pub signal: Option<i32>,
    pub elapsed_ms: u64,
    pub stopped: bool,
    pub timed_out: bool,
    pub log_tail: String,
    pub log_truncated: bool,
}

impl Receipt {
    pub(crate) fn failed(&self) -> bool {
        !self.stopped
            && !self.timed_out
            && (self.signal.is_some() || self.exit_code.is_some_and(|code| code != 0))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProcessReceipt {
    pub receipt: Receipt,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_error: Option<bool>,
}

impl From<Receipt> for ProcessReceipt {
    fn from(receipt: Receipt) -> Self {
        Self {
            receipt,
            disk_error: None,
        }
    }
}

/// Monotonic deadline clock shared with the environment entrypoint.
#[cfg(unix)]
pub fn boot_ms() -> io::Result<u64> {
    use crate::platform::libc;

    let mut time = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if unsafe { libc::clock_gettime(libc::CLOCK_BOOTTIME, &raw mut time) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((time.tv_sec as u64)
        .saturating_mul(1000)
        .saturating_add(time.tv_nsec as u64 / 1_000_000))
}

/// Milliseconds since startup, including the time asleep.
#[cfg(windows)]
#[expect(clippy::unnecessary_wraps, reason = "Linux reports a clock failure")]
pub fn boot_ms() -> io::Result<u64> {
    // SAFETY: the call has no preconditions.
    Ok(unsafe { windows_sys::Win32::System::SystemInformation::GetTickCount64() })
}

pub(super) fn stopped_startup(timed_out: bool) -> ProcessReceipt {
    Receipt {
        exit_code: None,
        signal: None,
        elapsed_ms: 0,
        stopped: true,
        timed_out,
        log_tail: String::new(),
        log_truncated: false,
    }
    .into()
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Unstopped {
    pub uid: u32,
}

impl std::fmt::Display for Unstopped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&crate::runner::TerminalReason::UnstoppedProcess(self.uid).message())
    }
}

impl std::error::Error for Unstopped {}

#[derive(Default)]
pub(super) struct Tail {
    pub bytes: VecDeque<u8>,
    pub truncated: bool,
}

impl Tail {
    pub fn push(&mut self, bytes: &[u8]) {
        for chunk in bytes.chunks(LOG_LIMIT) {
            let overflow = (self.bytes.len() + chunk.len()).saturating_sub(LOG_LIMIT);
            if overflow > 0 {
                self.bytes.drain(..overflow);
                self.truncated = true;
            }
            self.bytes.extend(chunk);
        }
    }
}
