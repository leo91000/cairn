//! Projects the archive worker looks at before its next full pass. A request says
//! only that a remote may have moved: the worker resolves the remote itself. Losing
//! one costs at most the wait for that pass, so requests stay in memory.
use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{sync::Notify, time::Instant};

const MIN_REST: Duration = Duration::from_secs(5);
pub(super) const MAX_REST: Duration = Duration::from_secs(60);

/// Leaves the worker free for three times what a project just took.
pub(super) fn rest_after(worked: Duration) -> Duration {
    (worked * 3).clamp(MIN_REST, MAX_REST)
}

#[derive(Default)]
struct Project {
    /// When the oldest unserved request arrived. Later ones join it.
    waiting: Option<Instant>,
    /// A burst waits here, so the project takes a bounded share of the worker.
    rests_until: Option<Instant>,
}

impl Project {
    fn due(&self) -> Option<Instant> {
        let waiting = self.waiting?;
        Some(self.rests_until.map_or(waiting, |rest| rest.max(waiting)))
    }
}

pub(crate) struct Requests {
    projects: Mutex<HashMap<String, Project>>,
    changed: Notify,
    generation: AtomicU64,
}

impl Default for Requests {
    fn default() -> Self {
        Self {
            projects: Mutex::default(),
            changed: Notify::new(),
            // Differs after a restart, when a node may have missed a change.
            generation: AtomicU64::new(crate::config::now().unsigned_abs()),
        }
    }
}

impl Requests {
    pub(crate) fn add(&self, ids: impl IntoIterator<Item = String>) {
        let mut projects = self.projects.lock().unwrap();
        for id in ids {
            projects
                .entry(id)
                .or_default()
                .waiting
                .get_or_insert_with(Instant::now);
        }
        drop(projects);
        self.changed.notify_one();
    }

    /// The due request that has waited longest, with when it arrived.
    pub(super) fn take_due(&self) -> Option<(String, Instant)> {
        let mut projects = self.projects.lock().unwrap();
        let now = Instant::now();
        let (id, project) = projects
            .iter_mut()
            .filter(|(_, project)| project.due().is_some_and(|due| due <= now))
            .min_by_key(|(_, project)| project.waiting)?;
        Some((id.clone(), project.waiting.take()?))
    }

    /// A lookup that starts now answers every earlier request for the project.
    /// Returns when the oldest one arrived.
    pub(super) fn answer(&self, id: &str) -> Option<Instant> {
        self.projects.lock().unwrap().get_mut(id)?.waiting.take()
    }

    /// Requests for the project now wait at least this long.
    pub(super) fn rest(&self, id: &str, rest: Duration) {
        self.projects
            .lock()
            .unwrap()
            .entry(id.to_owned())
            .or_default()
            .rests_until = Some(Instant::now() + rest);
    }

    #[cfg(test)]
    pub(super) fn rests(&self, id: &str) -> Duration {
        self.projects.lock().unwrap()[id]
            .rests_until
            .map_or(Duration::ZERO, |rest| rest - Instant::now())
    }

    /// Projects whose request was not served yet.
    pub(crate) fn waiting(&self) -> Vec<String> {
        self.projects
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, project)| project.waiting.is_some())
            .map(|(id, _)| id.clone())
            .collect()
    }

    /// Forgets projects that no longer exist.
    pub(super) fn retain(&self, known: &std::collections::HashSet<String>) {
        self.projects
            .lock()
            .unwrap()
            .retain(|id, _| known.contains(id));
    }

    /// Resolves when a request is due. Only the worker waits here.
    pub(super) async fn due(&self) {
        loop {
            let next = self
                .projects
                .lock()
                .unwrap()
                .values()
                .filter_map(Project::due)
                .min();
            let rested = async {
                match next {
                    Some(due) => tokio::time::sleep_until(due).await,
                    None => std::future::pending().await,
                }
            };
            tokio::select! {
                () = rested => return,
                () = self.changed.notified() => {},
            }
        }
    }

    pub(super) fn offers_changed(&self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
    }

    /// Changes when the worker sees that a project offers another archive, or none.
    /// It names no project: a node still asks for the catalogue it may read.
    pub(crate) fn generation(&self) -> u64 {
        self.generation.load(Ordering::Relaxed)
    }
}

impl crate::service::Service {
    /// Projects the archive worker will look at before its next full pass.
    pub fn waiting_archive_requests(&self) -> Vec<String> {
        self.archive_requests.waiting()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_burst_joins_one_request_and_rests_after_each_answer() {
        let requests = Requests::default();
        let begun = Instant::now();
        for _ in 0..20 {
            requests.add(["busy".into()]);
            tokio::time::advance(Duration::from_millis(10)).await;
        }
        assert_eq!(requests.take_due(), Some(("busy".into(), begun)));
        assert_eq!(requests.take_due(), None);

        requests.rest("busy", rest_after(Duration::from_secs(4)));
        requests.add(["busy".into(), "other".into()]);
        assert_eq!(requests.take_due().unwrap().0, "other");
        assert_eq!(requests.take_due(), None);
        let rested = Instant::now();
        requests.due().await;
        assert_eq!(rested.elapsed(), Duration::from_secs(12));
        assert_eq!(requests.take_due().unwrap().0, "busy");

        // Short and long work both keep a bounded rest.
        for (worked, rest) in [(0, 5), (600, 60)] {
            requests.rest("busy", rest_after(Duration::from_secs(worked)));
            requests.add(["busy".into()]);
            let rested = Instant::now();
            requests.due().await;
            assert_eq!(rested.elapsed(), Duration::from_secs(rest));
            requests.answer("busy");
            assert_eq!(requests.take_due(), None);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn a_request_wakes_the_waiting_worker_and_a_deleted_project_is_forgotten() {
        let requests = Requests::default();
        let waiting = requests.due();
        tokio::pin!(waiting);
        assert!(futures_util::poll!(&mut waiting).is_pending());
        requests.add(["project".into()]);
        tokio::time::timeout(Duration::from_secs(1), waiting)
            .await
            .unwrap();
        requests.retain(&std::collections::HashSet::new());
        assert_eq!(requests.take_due(), None);
    }
}
