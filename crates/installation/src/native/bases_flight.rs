//! One build of a base at a time, shared by every start that waits for it.
#[cfg(not(target_os = "linux"))]
use crate::linux_abi as libc;
use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

/// Threads that expand a base nobody waits for.
const BACKGROUND_WORKERS: usize = 2;

/// How often a waiting start reports what the build has done since.
const REPORT_INTERVAL: Duration = Duration::from_secs(1);

/// Whether a start waits for a build now, which may have begun in the
/// background, and how far that build is.
#[derive(Default)]
pub(super) struct Urgency {
    raised: AtomicBool,
    steps: AtomicU64,
}

impl crate::parallel::Pace for Urgency {
    fn workers(&self) -> usize {
        if self.raised() {
            usize::MAX
        } else {
            BACKGROUND_WORKERS
        }
    }

    /// Threads can only change their own priority, so each does it as it goes.
    fn advance(&self) {
        const IOPRIO_WHO_PROCESS: libc::c_int = 1;

        self.steps.fetch_add(1, Ordering::Relaxed);
        if self.raised() {
            // Priority is an optimization. Failure to raise it is harmless.
            unsafe {
                libc::setpriority(libc::PRIO_PROCESS, 0, 0);
                libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, 0, 0);
            }
        }
    }
}

impl Urgency {
    pub(super) fn raised(&self) -> bool {
        self.raised.load(Ordering::Relaxed)
    }

    fn raise(&self) {
        self.raised.store(true, Ordering::Relaxed);
    }

    fn lower(&self) {
        self.raised.store(false, Ordering::Relaxed);
    }
}

struct Flight {
    urgency: Arc<Urgency>,
    stop: CancellationToken,
    finished: CancellationToken,
    /// Background work continues without a waiting start.
    background: bool,
    waiting: usize,
}

type Flights = Arc<Mutex<HashMap<String, Flight>>>;

#[derive(Clone, Default)]
pub(super) struct Builds(Flights);

/// Owned by the task that builds. Dropping it wakes every waiter, which then
/// looks for the published base.
pub(super) struct Lead {
    builds: Builds,
    key: String,
    pub(super) urgency: Arc<Urgency>,
    pub(super) stop: CancellationToken,
}

pub(super) struct Waiting {
    builds: Builds,
    key: String,
    stop: CancellationToken,
    finished: CancellationToken,
    background: bool,
    urgency: Arc<Urgency>,
    /// Steps of the build before this start began to wait.
    reported: u64,
}

impl Builds {
    #[cfg(test)]
    pub(super) fn waiting(&self, key: &str) -> Option<usize> {
        self.flights().get(key).map(|flight| flight.waiting)
    }

    fn flights(&self) -> MutexGuard<'_, HashMap<String, Flight>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wait for the build of `key`, and lead it when nobody does.
    pub(super) fn board(&self, key: &str, stop: &CancellationToken) -> (Waiting, Option<Lead>) {
        let mut flights = self.flights();
        let mut lead = None;
        let flight = flights.entry(key.to_owned()).or_insert_with(|| {
            let (started, flight) = self.start(key, stop, false);
            lead = Some(started);
            flight
        });
        flight.waiting += 1;
        flight.urgency.raise();
        let waiting = Waiting {
            builds: self.clone(),
            key: key.to_owned(),
            stop: flight.stop.clone(),
            finished: flight.finished.clone(),
            background: flight.background,
            urgency: flight.urgency.clone(),
            reported: flight.urgency.steps.load(Ordering::Relaxed),
        };
        (waiting, lead)
    }

    /// Lead a build nobody waits for, or learn when the current one finishes.
    pub(super) fn lead(
        &self,
        key: &str,
        stop: &CancellationToken,
    ) -> std::result::Result<Lead, CancellationToken> {
        let mut flights = self.flights();
        if let Some(flight) = flights.get(key) {
            return Err(flight.finished.clone());
        }
        let (lead, flight) = self.start(key, stop, true);
        flights.insert(key.to_owned(), flight);
        Ok(lead)
    }

    fn start(&self, key: &str, stop: &CancellationToken, background: bool) -> (Lead, Flight) {
        let flight = Flight {
            urgency: Arc::default(),
            stop: stop.child_token(),
            finished: CancellationToken::new(),
            background,
            waiting: 0,
        };
        let lead = Lead {
            builds: self.clone(),
            key: key.to_owned(),
            urgency: flight.urgency.clone(),
            stop: flight.stop.clone(),
        };
        (lead, flight)
    }
}

impl Drop for Lead {
    fn drop(&mut self) {
        let mut flights = self.builds.flights();
        if let Some(flight) = flights.remove(&self.key) {
            flight.finished.cancel();
        }
    }
}

impl Waiting {
    /// Reports new steps of the build until it has finished. Returns whether it
    /// was made for a start. Background work gives up for reasons that do not
    /// hold for one, and so does an abandoned build.
    pub(super) async fn finished(&mut self, progress: &(dyn Fn(u64) + Sync)) -> bool {
        let mut finished = false;
        while !finished {
            finished = tokio::time::timeout(REPORT_INTERVAL, self.finished.cancelled())
                .await
                .is_ok();
            let steps = self.urgency.steps.load(Ordering::Relaxed);
            if steps > self.reported {
                progress(steps - self.reported);
                self.reported = steps;
            }
        }
        !self.background && !self.stop.is_cancelled()
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        let mut flights = self.builds.flights();
        // Once this build has finished, the key may name a later one.
        let finished = self.finished.is_cancelled();
        let Some(flight) = flights.get_mut(&self.key).filter(|_| !finished) else {
            return;
        };
        flight.waiting -= 1;
        if flight.waiting > 0 {
            return;
        }
        if flight.background {
            flight.urgency.lower();
        } else {
            flight.stop.cancel();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parallel::Pace;

    #[tokio::test]
    async fn starts_share_one_build_until_none_of_them_waits() {
        let builds = Builds::default();
        let stop = CancellationToken::new();
        let (first, lead) = builds.board("key", &stop);
        let lead = lead.unwrap();
        let (second, none) = builds.board("key", &stop);
        assert!(none.is_none());
        let (_other, other) = builds.board("other", &stop);
        assert!(other.is_some());

        drop(first);
        assert!(!lead.stop.is_cancelled());
        drop(second);
        assert!(lead.stop.is_cancelled());

        let (mut late, none) = builds.board("key", &stop);
        assert!(none.is_none());
        drop(lead);
        assert!(!late.finished(&|_| {}).await);
    }

    #[tokio::test]
    async fn a_finished_build_wakes_its_waiters_and_leaves_the_next_one_alone() {
        let builds = Builds::default();
        let stop = CancellationToken::new();
        let (mut first, lead) = builds.board("key", &stop);
        drop(lead);
        assert!(first.finished(&|_| {}).await);

        let (_waiting, next) = builds.board("key", &stop);
        drop(first);
        assert!(!next.unwrap().stop.is_cancelled());
    }

    #[tokio::test]
    async fn a_start_hurries_background_work_without_owning_it() {
        let builds = Builds::default();
        let stop = CancellationToken::new();
        let lead = builds.lead("key", &stop).ok().unwrap();
        assert_eq!(lead.urgency.workers(), BACKGROUND_WORKERS);
        assert!(builds.lead("key", &stop).is_err());

        let (waiting, none) = builds.board("key", &stop);
        assert!(none.is_none());
        let (also_waiting, _) = builds.board("key", &stop);
        drop(waiting);
        assert_eq!(lead.urgency.workers(), usize::MAX);
        drop(also_waiting);
        assert!(!lead.stop.is_cancelled());
        assert_eq!(lead.urgency.workers(), BACKGROUND_WORKERS);

        let (mut waiting, _) = builds.board("key", &stop);
        drop(lead);
        assert!(!waiting.finished(&|_| {}).await);
    }

    #[tokio::test(start_paused = true)]
    async fn a_waiting_start_reports_each_later_step_once_and_no_waiting() {
        let builds = Builds::default();
        let stop = CancellationToken::new();
        let lead = builds.lead("key", &stop).ok().unwrap();
        lead.urgency.advance();
        let (mut waiting, _) = builds.board("key", &stop);
        let reports = Arc::new(Mutex::new(Vec::new()));
        let waited = {
            let reports = reports.clone();
            tokio::spawn(async move {
                let report = |steps| reports.lock().unwrap().push(steps);
                waiting.finished(&report).await
            })
        };

        tokio::time::sleep(REPORT_INTERVAL * 5).await;
        assert!(reports.lock().unwrap().is_empty());
        lead.urgency.advance();
        lead.urgency.advance();
        tokio::time::sleep(REPORT_INTERVAL * 5).await;
        assert_eq!(*reports.lock().unwrap(), [2]);
        lead.urgency.advance();
        drop(lead);
        waited.await.unwrap();
        assert_eq!(*reports.lock().unwrap(), [2, 1]);
    }

    #[test]
    fn a_working_thread_takes_the_priority_of_the_start_that_joins() {
        const IOPRIO_WHO_PROCESS: libc::c_int = 1;
        const CLASS_SHIFT: libc::c_int = 13;
        const IDLE: libc::c_long = 3;

        let nice = || unsafe { libc::getpriority(libc::PRIO_PROCESS, 0) };
        let disk_class =
            || unsafe { libc::syscall(libc::SYS_ioprio_get, IOPRIO_WHO_PROCESS, 0) } >> CLASS_SHIFT;
        std::thread::spawn(move || {
            let urgency = Urgency::default();
            unsafe {
                libc::setpriority(libc::PRIO_PROCESS, 0, 19);
                let idle = IDLE << CLASS_SHIFT;
                libc::syscall(libc::SYS_ioprio_set, IOPRIO_WHO_PROCESS, 0, idle);
            }
            urgency.advance();
            assert_eq!((nice(), disk_class()), (19, IDLE));
            urgency.raise();
            // Any thread may leave the idle disk class, but only a privileged one
            // may raise its CPU priority again.
            let allowed = unsafe { libc::setpriority(libc::PRIO_PROCESS, 0, 18) } == 0;
            urgency.advance();
            assert_ne!(disk_class(), IDLE);
            assert_eq!(nice(), if allowed { 0 } else { 19 });
        })
        .join()
        .unwrap();
    }
}
