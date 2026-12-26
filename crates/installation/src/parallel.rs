//! Bounded threads for one filesystem operation over many entries.
use std::{
    num::NonZero,
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

/// More threads mostly wait for each other inside the filesystem.
const MAX_WORKERS: usize = 4;
const POLL: Duration = Duration::from_millis(20);

/// Working threads beyond the calling ones, counted over all operations of this
/// process so that simultaneous starts do not multiply them.
static EXTRA: AtomicUsize = AtomicUsize::new(0);

/// How an operation proceeds that others may come to wait for.
pub(crate) trait Pace: Send + Sync {
    /// Threads that may work now. It can grow while the operation runs.
    fn workers(&self) -> usize {
        usize::MAX
    }

    /// Called by the working thread before each step of bounded size.
    fn advance(&self) {}
}

/// An operation whose caller waits for it from the beginning.
pub(crate) struct Foreground;

impl Pace for Foreground {}

struct Extra<'a>(&'a AtomicUsize);

impl<'a> Extra<'a> {
    fn acquire(working: &'a AtomicUsize, limit: usize) -> Option<Self> {
        working
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |count| {
                (count < limit).then_some(count + 1)
            })
            .ok()
            .map(|_| Self(working))
    }
}

impl Drop for Extra<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Call `task` once with every index below `items`, in order of start, on this
/// thread and others that inherit its capabilities and priority. `state` belongs
/// to one thread. The first error stops all threads after their current item.
pub(crate) fn for_each<S, E: Send>(
    items: usize,
    pace: &dyn Pace,
    state: impl Fn() -> S + Sync,
    task: impl Fn(&mut S, usize) -> Result<(), E> + Sync,
) -> Result<(), E> {
    let processors = std::thread::available_parallelism().map_or(1, NonZero::get);
    for_each_within(&EXTRA, processors, items, pace, state, task)
}

fn for_each_within<S, E: Send>(
    working: &AtomicUsize,
    processors: usize,
    items: usize,
    pace: &dyn Pace,
    state: impl Fn() -> S + Sync,
    task: impl Fn(&mut S, usize) -> Result<(), E> + Sync,
) -> Result<(), E> {
    let extra = processors.min(MAX_WORKERS).min(items).saturating_sub(1);
    let next = AtomicUsize::new(0);
    let failure = Mutex::new(None);
    let work = &|position: usize| {
        let mut counted = None;
        while position > 0 && counted.is_none() {
            if next.load(Ordering::Relaxed) >= items {
                return;
            }
            if position < pace.workers() {
                counted = Extra::acquire(working, processors);
            }
            if counted.is_none() {
                std::thread::sleep(POLL);
            }
        }
        let mut state = state();
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            if index >= items {
                return;
            }
            pace.advance();
            if let Err(error) = task(&mut state, index) {
                next.store(items, Ordering::Relaxed);
                failure
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get_or_insert(error);
            }
        }
    };
    std::thread::scope(|scope| {
        for position in 1..=extra {
            // Too few threads only make this slower.
            let started = std::thread::Builder::new().spawn_scoped(scope, move || work(position));
            if started.is_err() {
                break;
            }
        }
        work(0);
    });
    failure
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner)
        .map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{collections::HashSet, sync::Condvar, thread::ThreadId, time::Instant};

    struct Limited(AtomicUsize);

    impl Pace for Limited {
        fn workers(&self) -> usize {
            self.0.load(Ordering::Relaxed)
        }
    }

    #[test]
    fn every_item_runs_once_after_a_step() {
        struct Steps(AtomicUsize);
        impl Pace for Steps {
            fn advance(&self) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }

        let steps = Steps(AtomicUsize::new(0));
        let runs: Vec<_> = (0..500).map(|_| AtomicUsize::new(0)).collect();
        for_each(
            runs.len(),
            &steps,
            || (),
            |(), index| {
                assert!(steps.0.load(Ordering::Relaxed) > 0);
                runs[index].fetch_add(1, Ordering::Relaxed);
                Ok::<_, ()>(())
            },
        )
        .unwrap();
        assert!(runs.iter().all(|runs| runs.load(Ordering::Relaxed) == 1));
        assert_eq!(steps.0.load(Ordering::Relaxed), runs.len());
        for_each(0, &Foreground, || (), |(), _| Err(())).unwrap();
    }

    #[test]
    fn the_first_error_stops_the_other_threads() {
        // Every other item takes long enough that all of them cannot finish.
        let runs = AtomicUsize::new(0);
        let result = for_each(
            10_000,
            &Foreground,
            || (),
            |(), index| {
                runs.fetch_add(1, Ordering::Relaxed);
                if index == 3 {
                    return Err(index);
                }
                std::thread::sleep(Duration::from_millis(5));
                Ok(())
            },
        );
        assert_eq!(result, Err(3));
        assert!(runs.load(Ordering::Relaxed) < 10_000);
    }

    #[test]
    fn threads_join_work_that_becomes_urgent() {
        if std::thread::available_parallelism().unwrap().get() < 2 {
            return;
        }
        let pace = Limited(AtomicUsize::new(1));
        let threads = Mutex::new(HashSet::<ThreadId>::new());
        let joined = Condvar::new();
        for_each(
            200,
            &pace,
            || (),
            |(), index| {
                let mut threads = threads.lock().unwrap();
                threads.insert(std::thread::current().id());
                joined.notify_all();
                if index < 100 {
                    assert_eq!(threads.len(), 1);
                } else {
                    pace.0.store(MAX_WORKERS, Ordering::Relaxed);
                    // Other operations of this process can hold every extra
                    // thread for a while, but not for this long.
                    let deadline = Instant::now() + Duration::from_secs(20);
                    while threads.len() < 2 && Instant::now() < deadline {
                        threads = joined
                            .wait_timeout(threads, Duration::from_millis(100))
                            .unwrap()
                            .0;
                    }
                    if threads.len() < 2 {
                        return Err("no other thread joined");
                    }
                }
                Ok(())
            },
        )
        .unwrap();
    }

    #[test]
    fn simultaneous_operations_share_the_extra_threads_and_return_them() {
        let working = AtomicUsize::new(0);
        let held: Vec<_> = (0..2)
            .map(|_| Extra::acquire(&working, 2).unwrap())
            .collect();
        assert!(Extra::acquire(&working, 2).is_none());
        // Without a free one, the calling thread does the work.
        let caller = std::thread::current().id();
        let alone = |(): &mut (), _| {
            assert_eq!(std::thread::current().id(), caller);
            Ok::<_, ()>(())
        };
        for_each_within(&working, 2, 100, &Foreground, || (), alone).unwrap();

        drop(held);
        // The caller leaves the helper time to start, however busy the host is.
        let most = AtomicUsize::new(0);
        let deadline = Instant::now() + Duration::from_secs(20);
        for_each_within(
            &working,
            2,
            100,
            &Foreground,
            || (),
            |(), _| {
                while most
                    .fetch_max(working.load(Ordering::Relaxed), Ordering::Relaxed)
                    .max(working.load(Ordering::Relaxed))
                    == 0
                    && Instant::now() < deadline
                {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Ok::<_, ()>(())
            },
        )
        .unwrap();
        assert_eq!(most.load(Ordering::Relaxed), 1);
        assert_eq!(working.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_waiting_thread_is_not_counted_against_other_operations() {
        let working = AtomicUsize::new(0);
        let pace = Limited(AtomicUsize::new(1));
        for_each_within(
            &working,
            MAX_WORKERS,
            20,
            &pace,
            || (),
            |(), _| {
                assert_eq!(working.load(Ordering::Relaxed), 0);
                std::thread::sleep(Duration::from_millis(5));
                Ok::<_, ()>(())
            },
        )
        .unwrap();
    }
}
