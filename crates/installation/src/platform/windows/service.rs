//! Runs a future under the Windows service manager.
use std::{
    io,
    sync::{Mutex, OnceLock, atomic::AtomicU32, atomic::Ordering},
};
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::{
    Foundation::{ERROR_CALL_NOT_IMPLEMENTED, NO_ERROR},
    System::Services::{
        RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
        SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP,
        SERVICE_RUNNING, SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_HANDLE,
        SERVICE_STOP_PENDING, SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS,
        SetServiceStatus, StartServiceCtrlDispatcherW,
    },
};

pub(crate) const NAME: &str = "CairnNode";
/// Longer than the controller's own shutdown bound.
const STOP_HINT_MS: u32 = 90_000;

type Work = Box<dyn FnOnce(CancellationToken) -> u32 + Send>;

static WORK: Mutex<Option<Work>> = Mutex::new(None);
static STOP: OnceLock<CancellationToken> = OnceLock::new();
static HANDLE: OnceLock<usize> = OnceLock::new();
static STATE: AtomicU32 = AtomicU32::new(SERVICE_START_PENDING);

fn report(state: u32, exit: u32) {
    STATE.store(state, Ordering::Release);
    let Some(handle) = HANDLE.get() else { return };
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: if state == SERVICE_RUNNING {
            SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN
        } else {
            0
        },
        dwWin32ExitCode: exit,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: if state == SERVICE_STOP_PENDING {
            STOP_HINT_MS
        } else {
            0
        },
    };
    // SAFETY: the handle comes from the registration and is valid until exit.
    unsafe { SetServiceStatus(*handle as SERVICE_STATUS_HANDLE, &raw const status) };
}

unsafe extern "system" fn control(
    code: u32,
    _event: u32,
    _data: *mut std::ffi::c_void,
    _context: *mut std::ffi::c_void,
) -> u32 {
    match code {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            report(SERVICE_STOP_PENDING, NO_ERROR);
            if let Some(stop) = STOP.get() {
                stop.cancel();
            }
            NO_ERROR
        }
        SERVICE_CONTROL_INTERROGATE => {
            report(STATE.load(Ordering::Acquire), NO_ERROR);
            NO_ERROR
        }
        _ => ERROR_CALL_NOT_IMPLEMENTED,
    }
}

unsafe extern "system" fn main(_count: u32, _arguments: *mut *mut u16) {
    let name = super::wide(NAME.as_ref());
    // SAFETY: the name is NUL-terminated and the handler lives forever.
    let handle =
        unsafe { RegisterServiceCtrlHandlerExW(name.as_ptr(), Some(control), std::ptr::null()) };
    if handle.is_null() {
        return;
    }
    let _ = HANDLE.set(handle as usize);
    let stop = STOP.get_or_init(CancellationToken::new).clone();
    report(SERVICE_RUNNING, NO_ERROR);
    let work = WORK.lock().unwrap().take();
    let code = work.map_or(1, |work| work(stop));
    // A nonzero code makes the service manager apply its recovery actions.
    report(SERVICE_STOPPED, code);
}

/// Blocks until the service stops. Fails when the service manager did not start
/// this process.
pub(crate) fn run(work: impl FnOnce(CancellationToken) -> u32 + Send + 'static) -> io::Result<()> {
    *WORK.lock().unwrap() = Some(Box::new(work));
    let mut name = super::wide(NAME.as_ref());
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: name.as_mut_ptr(),
            lpServiceProc: Some(main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: std::ptr::null_mut(),
            lpServiceProc: None,
        },
    ];
    // SAFETY: the table ends with a null entry and outlives the blocking call.
    super::check(unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) })
}
