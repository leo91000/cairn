//! What a node remembers of the manager's catalogue. The connector writes it and
//! the native controller, another process, reads it when it needs space.
//!
//! The manager offers nothing for a project while it rebuilds the archive, while
//! the node is paused or once its own copy is evicted. Only another archive of the
//! same project therefore proves that the previous one is obsolete.
use super::{Archive, Offer, retention::ACTIVE};
use crate::error::Result;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub(super) struct Catalog {
    /// Hash of each project's current archive.
    current: BTreeMap<String, String>,
    /// Archives that a newer one of their project replaced, and when.
    replaced: BTreeMap<String, SystemTime>,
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
        offers: &[Offer],
        idle: &HashMap<String, Duration>,
    ) -> Result<()> {
        // A paused node is offered nothing, which says nothing about its archives.
        if offers.is_empty() {
            return Ok(());
        }
        let known = Self::load(directory);
        let mut catalog = known.clone().unwrap_or_default();
        let offered = offers
            .iter()
            .map(|offer| offer.archive.project_id.as_str())
            .collect::<HashSet<_>>();
        // Until it is used again, a project that left for good only needs its
        // archive for as long as an active one would.
        catalog.current.retain(|project, hash| {
            offered.contains(project.as_str()) || idle.get(hash).is_some_and(|idle| *idle < ACTIVE)
        });
        for Offer { archive, .. } in offers {
            let previous = catalog
                .current
                .insert(archive.project_id.clone(), archive.hash.clone());
            if let Some(previous) = previous.filter(|previous| *previous != archive.hash) {
                catalog.replaced.insert(previous, SystemTime::now());
            }
        }
        let current = catalog.current.values().collect::<HashSet<_>>();
        catalog
            .replaced
            .retain(|hash, _| idle.contains_key(hash) && !current.contains(hash));
        if known.as_ref() != Some(&catalog) {
            crate::skills::atomic_write(&Self::path(directory), &serde_json::to_vec(&catalog)?)
                .await?;
        }
        Ok(())
    }

    /// Whether another archive replaced this one, or no project has needed it for
    /// a day. Runs may use archives that the catalogue never offered.
    pub(super) fn obsolete(&self, hash: &str, idle: Duration) -> bool {
        !self.current.values().any(|current| current == hash)
            && (self.replaced.contains_key(hash) || idle >= ACTIVE)
    }

    /// Time since a newer archive replaced this one.
    pub(super) fn replaced_for(&self, hash: &str) -> Option<Duration> {
        self.replaced.get(hash)?.elapsed().ok()
    }

    /// The current archives of the same projects as `wanted`, which are about to
    /// be replaced.
    pub(super) fn giving_way_to(&self, wanted: &[&Archive]) -> HashSet<String> {
        let own = |project: &str| wanted.iter().any(|archive| archive.project_id == project);
        let kept = self
            .current
            .iter()
            .filter(|(project, _)| !own(project))
            .map(|(_, hash)| hash)
            .chain(wanted.iter().map(|archive| &archive.hash))
            .collect::<HashSet<_>>();
        self.current
            .values()
            .filter(|hash| !kept.contains(hash))
            .cloned()
            .collect()
    }
}
