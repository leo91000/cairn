//! Admission for files that the connector writes on this node.
use super::disk;
use crate::{
    error::{Error, Result},
    storage::policy::Policy,
};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

pub(crate) use super::super::storage::{CAPACITY_REFUSAL, capacity_refusal};

/// One transfer against the node's disk budget and free-space target. Both are
/// read again for every debit, so a lower limit applies to a running transfer.
pub(crate) struct Admission {
    state: PathBuf,
    filesystem: PathBuf,
    /// Applies until the node has a saved policy or budget.
    policy: Policy,
    limit: Option<u64>,
    used: u64,
    submitted: u64,
    promise: Option<PathBuf>,
    promised: u64,
}

impl Admission {
    pub(crate) fn staging(data: &Path, state: &Path, target: &Path) -> Result<Self> {
        Self::staging_with_sample(data, state, target, None)
    }

    pub(crate) fn staging_with_sample(
        data: &Path,
        state: &Path,
        _target: &Path,
        sample: Option<(u64, Instant)>,
    ) -> Result<Self> {
        let used = match sample {
            // The controller's sample includes every promise.
            Some((used, _)) => used.saturating_sub(disk::reserved(state, None)?),
            None => disk::actual_usage(data, state)?,
        };
        Ok(Self {
            state: state.to_owned(),
            filesystem: data.to_owned(),
            policy: Policy::default(),
            limit: None,
            used,
            submitted: 0,
            promise: None,
            promised: 0,
        })
    }

    pub(crate) fn archive_staging(
        data: &Path,
        state: &Path,
        target: &Path,
        _negotiated: bool,
    ) -> Result<Self> {
        Self::staging(data, state, target)
    }

    pub(crate) fn new(
        data: &Path,
        state: &Path,
        target: &Path,
        filesystem: &Path,
        limit: u64,
        policy: &Policy,
    ) -> Result<Self> {
        let mut admission = Self::staging(data, state, target)?;
        admission.filesystem = filesystem.to_owned();
        admission.limit = Some(limit);
        admission.policy = policy.clone();
        Ok(admission)
    }

    pub(crate) fn sampled_usage(&self) -> u64 {
        self.used
    }

    pub(crate) fn reserve_staging(&self, bytes: u64) -> Result<bool> {
        self.fits(bytes)
    }

    pub(crate) fn with_new_reservation(mut self, reservation: &disk::Preparation) -> Result<Self> {
        self.promise = Some(reservation.path.clone());
        self.promised = reservation.bytes;
        Ok(self)
    }

    #[expect(clippy::unnecessary_wraps, reason = "Linux can fail here")]
    pub(crate) fn adopt_staged(&mut self, _target: &Path) -> Result<()> {
        Ok(())
    }

    #[expect(clippy::unnecessary_wraps, reason = "Linux can fail here")]
    pub(crate) fn retarget_staging(&mut self, _target: &Path) -> Result<()> {
        Ok(())
    }

    pub(crate) fn admit(&mut self, allocation: u64) -> Result<()> {
        if !self.fits(allocation)? {
            return Err(capacity_refusal());
        }
        self.submitted = self.submitted.saturating_add(allocation);
        Ok(())
    }

    pub(crate) fn admit_archive(&mut self, allocation: u64) -> Result<()> {
        if allocation > self.promised.saturating_sub(self.submitted) {
            return Err(capacity_refusal());
        }
        self.admit(allocation)
    }

    /// `expansion` is what the received archive still needs once extracted.
    pub(crate) fn check_archive_commit(self, _target: &Path, expansion: u64) -> Result<()> {
        if !self.fits(expansion)? {
            return Err(capacity_refusal());
        }
        Ok(())
    }

    fn fits(&self, allocation: u64) -> Result<bool> {
        let policy =
            crate::storage::policy::read_saved(&self.state)?.unwrap_or_else(|| self.policy.clone());
        policy.validate().map_err(Error::bad)?;
        let limit = match std::fs::read(self.state.join(crate::microvm::budget::FILE)) {
            Ok(bytes) => super::super::native_budget(&serde_json::from_slice(&bytes)?)?
                .limits
                .disk_mi_b
                .saturating_mul(disk::MIB),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => self
                .limit
                .ok_or_else(|| Error::unavailable("Native disk budget is unavailable."))?,
            Err(error) => return Err(error.into()),
        };
        let peers = disk::reserved(&self.state, self.promise.as_deref())?;
        let (total, free) = crate::storage::policy::physical_space(&self.filesystem)?;

        let required = allocation.saturating_add(disk::MIB);
        let physical = free
            .saturating_sub(policy.reserve(total))
            .saturating_sub(peers);
        let projected = self
            .used
            .saturating_add(peers)
            .saturating_add(self.submitted)
            .saturating_add(required);
        Ok(required <= physical && projected <= limit)
    }
}
