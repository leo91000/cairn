//! Placement decisions retained with a run, independently of the A11 disk boundary.
use crate::{
    error::{Error, Result},
    store::Db,
};
use cairn_contracts::{ExclusiveReservation, NativeModeRequest, NodeResources};
use rusqlite::params;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RunPlacement {
    pub node_id: Option<String>,
    pub node_state: Option<String>,
    pub pinned_node_id: Option<String>,
    pub preferred_node_id: Option<String>,
    pub target_node_id: Option<String>,
    pub required_tags: Option<Vec<String>>,
    pub resources: Option<NodeResources>,
    pub native_mode: Option<NativeModeRequest>,
    pub native_mode_interruption: Option<String>,
    pub execution_backend: Option<String>,
    pub suspended_by_exclusive: Option<ExclusiveReservation>,
}

#[derive(Clone, Debug, Default)]
pub struct PlacementChanges {
    pub node_id: Option<Option<String>>,
    pub node_state: Option<Option<String>>,
    pub pinned_node_id: Option<Option<String>>,
    pub preferred_node_id: Option<Option<String>>,
    pub target_node_id: Option<Option<String>>,
    pub required_tags: Option<Option<Vec<String>>>,
    pub resources: Option<Option<NodeResources>>,
    pub native_mode: Option<Option<NativeModeRequest>>,
    pub native_mode_interruption: Option<Option<String>>,
    pub execution_backend: Option<Option<String>>,
    pub suspended_by_exclusive: Option<Option<ExclusiveReservation>>,
}

impl RunPlacement {
    fn suspends_turn(&self) -> bool {
        self.node_state.is_some() || self.suspended_by_exclusive.is_some()
    }

    pub fn replacement(self) -> PlacementChanges {
        PlacementChanges {
            node_id: Some(self.node_id),
            node_state: Some(self.node_state),
            pinned_node_id: Some(self.pinned_node_id),
            preferred_node_id: Some(self.preferred_node_id),
            target_node_id: Some(self.target_node_id),
            required_tags: Some(self.required_tags),
            resources: Some(self.resources),
            native_mode: Some(self.native_mode),
            native_mode_interruption: Some(self.native_mode_interruption),
            execution_backend: Some(self.execution_backend),
            suspended_by_exclusive: Some(self.suspended_by_exclusive),
        }
    }
}

impl PlacementChanges {
    pub fn apply(self, value: &mut RunPlacement) {
        if let Some(next) = self.node_id {
            value.node_id = next;
        }
        if let Some(next) = self.node_state {
            value.node_state = next;
        }
        if let Some(next) = self.pinned_node_id {
            value.pinned_node_id = next;
        }
        if let Some(next) = self.preferred_node_id {
            value.preferred_node_id = next;
        }
        if let Some(next) = self.target_node_id {
            value.target_node_id = next;
        }
        if let Some(next) = self.required_tags {
            value.required_tags = next;
        }
        if let Some(next) = self.resources {
            value.resources = next;
        }
        if let Some(next) = self.native_mode {
            value.native_mode = next;
        }
        if let Some(next) = self.native_mode_interruption {
            value.native_mode_interruption = next;
        }
        if let Some(next) = self.execution_backend {
            value.execution_backend = next;
        }
        if let Some(next) = self.suspended_by_exclusive {
            value.suspended_by_exclusive = next;
        }
    }
}

pub const FIELDS: &[&str] = &[
    "nodeId",
    "nodeState",
    "pinnedNodeId",
    "preferredNodeId",
    "targetNodeId",
    "requiredTags",
    "resources",
    "nativeMode",
    "nativeModeInterruption",
    "executionBackend",
    "suspendedByExclusive",
];

pub(crate) const COLUMNS: &str = "placement_node_id,placement_node_state,placement_pinned_node_id,placement_preferred_node_id,placement_target_node_id,placement_required_tags,placement_resources,placement_native_mode,placement_native_mode_interruption,placement_execution_backend,placement_suspended_by_exclusive";

fn json<T: serde::de::DeserializeOwned>(
    row: &rusqlite::Row<'_>,
    index: usize,
) -> rusqlite::Result<Option<T>> {
    let value: Option<String> = row.get(index)?;
    value
        .map(|s| {
            serde_json::from_str(&s).map_err(|e| {
                rusqlite::Error::FromSqlConversionFailure(
                    index,
                    rusqlite::types::Type::Text,
                    Box::new(e),
                )
            })
        })
        .transpose()
}

pub(crate) fn row(row: &rusqlite::Row<'_>, start: usize) -> rusqlite::Result<RunPlacement> {
    Ok(RunPlacement {
        node_id: row.get(start)?,
        node_state: row.get(start + 1)?,
        pinned_node_id: row.get(start + 2)?,
        preferred_node_id: row.get(start + 3)?,
        target_node_id: row.get(start + 4)?,
        required_tags: json(row, start + 5)?,
        resources: json(row, start + 6)?,
        native_mode: json(row, start + 7)?,
        native_mode_interruption: row.get(start + 8)?,
        execution_backend: row.get(start + 9)?,
        suspended_by_exclusive: json(row, start + 10)?,
    })
}

impl Db<'_> {
    pub fn update_run_placement(
        &self,
        id: &str,
        changes: PlacementChanges,
    ) -> Result<serde_json::Value> {
        if self.0.is_autocommit() {
            let tx = rusqlite::Transaction::new_unchecked(
                self.0,
                rusqlite::TransactionBehavior::Immediate,
            )?;
            let result = Db(&tx).update_run_placement(id, changes)?;
            tx.commit()?;
            return Ok(result);
        }
        self.change_run_placement(id, changes)?;
        crate::error::required(self.run(id)?, "Run not found")
    }

    pub(crate) fn change_run_placement(&self, id: &str, changes: PlacementChanges) -> Result<()> {
        let previous = self.run_placement(id)?;
        let mut placement = previous.clone();
        changes.apply(&mut placement);
        if placement != previous {
            self.save_run_placement(id, &placement)?;
            if previous.suspends_turn() && !placement.suspends_turn() {
                crate::chats::wait_activity::release_suspension(self, id)?;
            }
        }
        Ok(())
    }

    pub fn run_placement(&self, id: &str) -> Result<RunPlacement> {
        Ok(self
            .0
            .prepare_cached(&format!(
                "SELECT {COLUMNS} FROM conversation_executions WHERE chat_id=?"
            ))?
            .query_row([id], |r| row(r, 0))?)
    }

    pub fn save_run_placement(&self, id: &str, value: &RunPlacement) -> Result<()> {
        if let Some(resources) = &value.resources {
            resources.validate_allocation().map_err(Error::bad)?;
        }
        self.0.prepare_cached("UPDATE conversation_executions SET placement_node_id=?,placement_node_state=?,placement_pinned_node_id=?,placement_preferred_node_id=?,placement_target_node_id=?,placement_required_tags=?,placement_resources=?,placement_native_mode=?,placement_native_mode_interruption=?,placement_execution_backend=?,placement_suspended_by_exclusive=? WHERE chat_id=?")?.execute(params![value.node_id,value.node_state,value.pinned_node_id,value.preferred_node_id,value.target_node_id,value.required_tags.as_ref().map(serde_json::to_string).transpose()?,value.resources.as_ref().map(serde_json::to_string).transpose()?,value.native_mode.as_ref().map(serde_json::to_string).transpose()?,value.native_mode_interruption,value.execution_backend,value.suspended_by_exclusive.as_ref().map(serde_json::to_string).transpose()?,id])?;
        Ok(())
    }
}

impl crate::store::Store {
    pub async fn update_run_placement(
        &self,
        id: &str,
        changes: PlacementChanges,
    ) -> Result<serde_json::Value> {
        let id = id.to_owned();
        self.transaction(move |db| db.update_run_placement(&id, changes))
            .await
    }
}
