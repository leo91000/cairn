//! What this node reports to its manager.
use super::*;
use crate::nodes::disk_capacity::Observation;
use std::time::Instant;

/// Walking every retained file is expensive, and nothing here depends on a
/// fresher value: admission counts what Cairn writes since the last walk.
const PERIOD: Duration = Duration::from_secs(20);
const MAX_AGE: Duration = Duration::from_secs(300);

/// Bytes on disk, and how much of them each conversation holds.
#[derive(Clone)]
pub(super) struct Usage {
    sampled: Instant,
    took: Duration,
    captured_at: i64,
    total: u64,
    runs: HashMap<String, u64>,
}

impl Usage {
    /// The next walk may take as long as this one, or longer when the disk is busy.
    fn max_age(&self) -> Duration {
        MAX_AGE.max(self.took * 4)
    }

    /// Applies a deletion before the next walk.
    pub fn forget(&mut self, run: &str) {
        if let Some(bytes) = self.runs.remove(run) {
            self.total = self.total.saturating_sub(bytes);
        }
    }
}

fn measure(data: &Path, state: &Path) -> Result<Usage> {
    let (sampled, captured_at) = (Instant::now(), crate::config::now());
    let retained = layout::data_root(state);
    let mut runs = HashMap::new();
    for entry in std::fs::read_dir(&retained)? {
        let entry = entry?;
        if let Some(run) = entry.file_name().to_str()
            && uuid(run).is_ok()
        {
            runs.insert(run.to_owned(), disk::tree_bytes(&entry.path())?);
        }
    }
    let mut total = runs
        .values()
        .fold(0_u64, |sum, run| sum.saturating_add(*run));
    for entry in std::fs::read_dir(state)? {
        let path = entry?.path();
        if path != retained {
            total = total.saturating_add(disk::tree_bytes(&path)?);
        }
    }
    total = total.saturating_add(disk::tree_bytes(data)?);
    disk::record_usage(state, total);
    Ok(Usage {
        sampled,
        took: sampled.elapsed(),
        captured_at,
        total,
        runs,
    })
}

impl Controller {
    pub(super) async fn sample_usage(self) {
        loop {
            let (data, state) = (self.data.clone(), self.state.clone());
            match tokio::task::spawn_blocking(move || measure(&data, &state)).await {
                Ok(Ok(usage)) => *self.usage.lock().await = Some(usage),
                Ok(Err(error)) => tracing::warn!(%error, "Native disk usage could not be measured"),
                Err(error) => tracing::warn!(%error, "Native disk usage measurement failed"),
            }
            tokio::time::sleep(PERIOD).await;
        }
    }

    /// The last measured usage of the node, and of one conversation.
    pub async fn measured(&self, run: &str) -> (Option<u64>, Option<u64>) {
        let usage = self.usage.lock().await;
        let run = usage
            .as_ref()
            .and_then(|usage| usage.runs.get(run).copied());
        (usage.as_ref().map(|usage| usage.total), run)
    }

    pub(super) async fn health(&self) -> Value {
        let usage = self.usage.lock().await.clone();
        let mut value = match &usage {
            Some(usage) => self.report(usage).await.unwrap_or_else(|error| {
                tracing::warn!(%error, "Native health report is incomplete");
                json!({})
            }),
            None => json!({}),
        };
        let fresh = usage
            .as_ref()
            .is_some_and(|usage| usage.sampled.elapsed() <= usage.max_age());
        let age = usage.map(|usage| usage.sampled.elapsed());
        let ready = value["capabilities"].is_object() && fresh;
        value["status"] = if ready { "ok" } else { "degraded" }.into();
        value["backend"] = "native".into();
        value["runtimeId"] = crate::nodes::component_runtime().into();
        value["dataRoot"] = json!(self.data);
        value["activeRuns"] = self.active.lock().await.len().into();
        value["telemetryAgeMs"] = json!(age.map(|age| age.as_millis() as u64));
        value
    }

    async fn report(&self, usage: &Usage) -> Result<Value> {
        let budget = self.budget.lock().await.clone();
        let policy = crate::storage::policy::read_saved(&self.state)?.unwrap_or_default();
        let (total, free) = crate::storage::policy::physical_space(&self.state)?;
        let promised = disk::reserved(&self.state, None)?;
        let active: HashMap<_, _> = self
            .active
            .lock()
            .await
            .iter()
            .map(|(id, attempt)| (id.clone(), attempt.run.clone()))
            .collect();
        let used = usage.total.saturating_add(promised);
        // Without a stamp or a quota, the manager grants no expansion and never
        // counts on space that a deletion might free.
        let growth = Observation {
            captured_at: usage.captured_at,
            used_bytes: used,
            free_bytes: free
                .saturating_sub(policy.reserve(total))
                .saturating_sub(promised),
            owned_bytes: active
                .iter()
                .map(|(id, run)| (id.clone(), usage.runs.get(run).copied().unwrap_or(0)))
                .collect(),
            retained_bytes: usage
                .runs
                .iter()
                .filter(|(run, _)| !active.values().any(|active| active == *run))
                .map(|(run, bytes)| (run.clone(), *bytes))
                .collect(),
            ..Observation::default()
        };
        Ok(json!({
            "capabilities": crate::nodes::connector::capabilities(&self.state)?,
            "nativeMode": self.mode.lock().await.clone(),
            "pool": { "capacity": budget.slots },
            "sharedResources": true,
            "budget": budget,
            "usage": {
                "memoryMiB": 0,
                "diskMiB": used.div_ceil(disk::MIB),
                "diskBytes": used,
            },
            "pressure": null,
            "diskGrowth": growth,
            "storagePolicy": self.storage_policy.current().await,
            "dataPool": null,
        }))
    }

    /// What staging may still write under the disk budget.
    pub(super) async fn staging(&self) -> Result<disk::StagingSample> {
        let limit = self.disk_limit().await;
        let (data, state) = (self.data.clone(), self.state.clone());
        let used = tokio::task::spawn_blocking(move || disk::usage_sync(&data, &state))
            .await
            .map_err(Error::internal)??;
        Ok(disk::StagingSample {
            available_bytes: disk::available(limit, used),
            used_bytes: Some(used),
            overrun_bytes: used
                .saturating_add(disk::METADATA_RESERVE)
                .saturating_sub(limit),
            budget_bytes: None,
        })
    }
}
