//! Job objects own every process of an attempt, including its descendants.
use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    time::{Duration, Instant},
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_CPU_RATE_CONTROL_ENABLE,
    JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP, JOB_OBJECT_LIMIT_ACTIVE_PROCESS,
    JOB_OBJECT_LIMIT_JOB_MEMORY, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_BASIC_ACCOUNTING_INFORMATION, JOBOBJECT_CPU_RATE_CONTROL_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectBasicAccountingInformation,
    JobObjectCpuRateControlInformation, JobObjectExtendedLimitInformation,
    QueryInformationJobObject, SetInformationJobObject, TerminateJobObject,
};

const MAX_PROCESSES: u32 = 4096;

pub(crate) struct Job(OwnedHandle);

#[derive(Clone, Copy, Debug)]
pub(crate) struct Limits {
    pub cpu: u32,
    pub memory_bytes: usize,
}

impl Job {
    /// Closing the last handle kills every process, so a controller that crashes
    /// cannot leave work running. Processes cannot break away from the job.
    pub(crate) fn new(limits: Option<Limits>) -> io::Result<Self> {
        // SAFETY: an unnamed job with default attributes.
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: this call transferred ownership of a valid handle.
        let job = Self(unsafe { OwnedHandle::from_raw_handle(handle) });

        let mut extended: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        extended.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if let Some(limits) = limits {
            extended.BasicLimitInformation.LimitFlags |=
                JOB_OBJECT_LIMIT_ACTIVE_PROCESS | JOB_OBJECT_LIMIT_JOB_MEMORY;
            extended.BasicLimitInformation.ActiveProcessLimit = MAX_PROCESSES;
            extended.JobMemoryLimit = limits.memory_bytes;
        }
        job.set(JobObjectExtendedLimitInformation, &extended)?;

        if let Some(limits) = limits {
            let mut rate: JOBOBJECT_CPU_RATE_CONTROL_INFORMATION = unsafe { std::mem::zeroed() };
            rate.ControlFlags =
                JOB_OBJECT_CPU_RATE_CONTROL_ENABLE | JOB_OBJECT_CPU_RATE_CONTROL_HARD_CAP;
            rate.Anonymous.CpuRate =
                cpu_rate(limits.cpu, std::thread::available_parallelism()?.get());
            job.set(JobObjectCpuRateControlInformation, &rate)?;
        }
        Ok(job)
    }

    fn set<T>(&self, class: i32, information: &T) -> io::Result<()> {
        // SAFETY: the structure matches its information class and size.
        super::check(unsafe {
            SetInformationJobObject(
                self.0.as_raw_handle(),
                class,
                std::ptr::from_ref(information).cast(),
                size_of::<T>() as u32,
            )
        })
    }

    pub(crate) fn assign(&self, process: &impl AsRawHandle) -> io::Result<()> {
        // SAFETY: both handles stay open during the call.
        super::check(unsafe {
            AssignProcessToJobObject(self.0.as_raw_handle(), process.as_raw_handle())
        })
    }

    pub(crate) fn active(&self) -> io::Result<u32> {
        let mut accounting: JOBOBJECT_BASIC_ACCOUNTING_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: the output buffer matches the requested class and size.
        super::check(unsafe {
            QueryInformationJobObject(
                self.0.as_raw_handle(),
                JobObjectBasicAccountingInformation,
                (&raw mut accounting).cast(),
                size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        })?;
        Ok(accounting.ActiveProcesses)
    }

    /// Asks the kernel to end the whole tree. [`active`](Self::active) tells when
    /// it has.
    pub(crate) fn kill(&self, code: u32) -> io::Result<()> {
        // SAFETY: the job handle stays open during the call.
        super::check(unsafe { TerminateJobObject(self.0.as_raw_handle(), code) })
    }

    /// Kills the whole tree and confirms that no process is left.
    pub(crate) fn terminate(&self, code: u32, limit: Duration) -> io::Result<()> {
        self.kill(code)?;
        let started = Instant::now();
        while self.active()? > 0 {
            if started.elapsed() >= limit {
                return Err(io::ErrorKind::TimedOut.into());
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        Ok(())
    }
}

/// The share of the whole machine in hundredths of a percent.
fn cpu_rate(cpu: u32, available: usize) -> u32 {
    let share = u64::from(cpu) * 10_000 / available.max(1) as u64;
    share.clamp(1, 10_000) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cpu_budget_is_a_share_of_the_machine() {
        assert_eq!(cpu_rate(4, 16), 2500);
        assert_eq!(cpu_rate(32, 16), 10_000);
        assert_eq!(cpu_rate(1, 100_000), 1);
    }

    #[test]
    fn terminating_a_job_stops_descendants() {
        use std::os::windows::process::CommandExt;

        let job = Job::new(Some(Limits {
            cpu: 1,
            memory_bytes: 512 << 20,
        }))
        .unwrap();
        let mut child = std::process::Command::new("cmd.exe")
            .raw_arg("/d /c ping -n 60 127.0.0.1 >nul")
            .spawn()
            .unwrap();
        job.assign(&child).unwrap();
        assert!(job.active().unwrap() >= 1);
        job.terminate(143, Duration::from_secs(5)).unwrap();
        assert_eq!(job.active().unwrap(), 0);
        assert_eq!(child.wait().unwrap().code(), Some(143));
    }
}
