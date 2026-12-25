//! What a node remembers of the manager's catalogue. The connector writes it and
//! the native controller, another process, reads it when it needs space.
//!
//! The manager offers nothing for a project while it rebuilds the archive, while
//! the node is paused or once its own copy is evicted. Only another archive of the
//! same project therefore proves that the previous one is obsolete.
use super::{Archive, CatalogueEntry, retention::ACTIVE};
use crate::error::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Catalog {
    /// The last archive offered for each project.
    current: BTreeMap<String, Current>,
    /// Archives that a newer one of their project replaced. A run prepared before
    /// that can still bring one back after its eviction.
    replaced: BTreeMap<String, Replaced>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Replaced {
    project: String,
    at: SystemTime,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Current {
    hash: String,
    /// Whether the last catalogue still had it.
    offered: bool,
}

impl Catalog {
    fn path(directory: &Path) -> PathBuf {
        directory.join("node-catalog")
    }

    /// None before the first catalogue, or when the record is damaged. Nothing is
    /// then known to be obsolete.
    pub(super) fn load(directory: &Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(Self::path(directory)).ok()?).ok()
    }

    /// Learn from a new catalogue. `idle` holds the time since the last use of each
    /// cached archive.
    pub(super) async fn follow(
        directory: &Path,
        offers: &[CatalogueEntry],
        idle: &HashMap<String, Duration>,
    ) -> Result<()> {
        // A paused node is offered nothing, which says nothing about its archives.
        if offers.is_empty() {
            return Ok(());
        }
        let known = Self::load(directory);
        let mut catalog = known.clone().unwrap_or_default();
        // Remembered while offered or cached, so that its successor is recognised.
        catalog
            .current
            .retain(|_, last| last.offered || idle.contains_key(&last.hash));
        for last in catalog.current.values_mut() {
            last.offered = false;
        }
        for CatalogueEntry { archive, .. } in offers {
            let next = Current {
                hash: archive.hash.clone(),
                offered: true,
            };
            let previous = catalog.current.insert(archive.project_id.clone(), next);
            if let Some(previous) = previous.filter(|previous| previous.hash != archive.hash) {
                let replaced = Replaced {
                    project: archive.project_id.clone(),
                    at: SystemTime::now(),
                };
                catalog.replaced.insert(previous.hash, replaced);
            }
        }
        let current = &catalog.current;
        catalog.replaced.retain(|hash, replaced| {
            let recent = replaced.at.elapsed().is_ok_and(|age| age < ACTIVE);
            (recent || idle.contains_key(hash))
                && !current.values().any(|current| current.hash == *hash)
        });
        if known.as_ref() != Some(&catalog) {
            crate::skills::atomic_write(&Self::path(directory), &serde_json::to_vec(&catalog)?)
                .await?;
        }
        Ok(())
    }

    /// Whether another archive replaced this one, or it is no longer offered and
    /// nothing has used it for a day. Runs may use archives never offered here.
    pub(super) fn obsolete(&self, hash: &str, idle: Duration) -> bool {
        let offered = |current: &Current| current.offered && current.hash == hash;
        !self.current.values().any(offered) && (self.replaced.contains_key(hash) || idle >= ACTIVE)
    }

    /// Time since a newer archive replaced this one.
    pub(super) fn replaced_for(&self, hash: &str) -> Option<Duration> {
        self.replaced.get(hash)?.at.elapsed().ok()
    }

    /// Whether `hash` is another archive of the project of `next`.
    pub(super) fn precedes(&self, hash: &str, next: &Archive) -> bool {
        let current = self.current.get(&next.project_id);
        let replaced = self.replaced.get(hash);
        hash != next.hash
            && (current.is_some_and(|current| current.hash == hash)
                || replaced.is_some_and(|replaced| replaced.project == next.project_id))
    }

    /// The current archives of the same projects as `wanted`, which are about to
    /// be replaced. A run that wants an earlier revision does not replace them.
    pub(super) fn giving_way_to(&self, wanted: &[&Archive]) -> HashSet<String> {
        let own = |project: &str| {
            let mut wanted = wanted.iter();
            wanted.any(|next| next.project_id == project && !self.replaced.contains_key(&next.hash))
        };
        let kept = self
            .current
            .iter()
            .filter(|(project, _)| !own(project))
            .map(|(_, current)| &current.hash)
            .chain(wanted.iter().map(|archive| &archive.hash))
            .collect::<HashSet<_>>();
        self.current
            .values()
            .map(|current| &current.hash)
            .filter(|hash| !kept.contains(hash))
            .cloned()
            .collect()
    }
}
