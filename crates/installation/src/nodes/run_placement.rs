//! Placement decisions retained with a run, independently of the A11 disk boundary.
use crate::{
    error::{Error, Result},
    store::Db,
};
use cairn_contracts::{ExclusiveReservation, NativeModeRequest, NodeResources};
use rusqlite::params;
use serde::{Deserialize, Serialize};

// Keep the wire names, full replacement and partial update in the same order.
macro_rules! placement_fields {
    ($($field:ident: $ty:ty => $wire:literal),+ $(,)?) => {
        #[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
        #[serde(deny_unknown_fields)]
        pub struct RunPlacement {
            $(
                #[serde(rename = $wire)]
                pub $field: Option<$ty>,
            )+
        }

        pub const FIELDS: &[&str] = &[$($wire),+];

        #[derive(Clone, Debug, Default)]
        pub struct PlacementChanges {
            $(pub $field: Option<Option<$ty>>,)+
        }

        impl RunPlacement {
            pub fn replacement(self) -> PlacementChanges {
                PlacementChanges {
                    $($field: Some(self.$field),)+
                }
            }
        }

        impl PlacementChanges {
            pub fn apply(self, value: &mut RunPlacement) {
                $(
                    if let Some(next) = self.$field {
                        value.$field = next;
                    }
                )+
            }
        }
    };
}

placement_fields! {
    node_id: String => "nodeId",
    node_state: String => "nodeState",
    pinned_node_id: String => "pinnedNodeId",
    preferred_node_id: String => "preferredNodeId",
    target_node_id: String => "targetNodeId",
    required_tags: Vec<String> => "requiredTags",
    resources: NodeResources => "resources",
    native_mode: NativeModeRequest => "nativeMode",
    native_mode_interruption: String => "nativeModeInterruption",
    execution_backend: String => "executionBackend",
    suspended_by_exclusive: ExclusiveReservation => "suspendedByExclusive",
}

impl RunPlacement {
    fn suspends_turn(&self) -> bool {
        self.node_state.is_some() || self.suspended_by_exclusive.is_some()
    }
}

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
        self.write_atomic(|db| {
            db.change_run_placement(id, changes)?;
            crate::error::required(db.run(id)?, "Run not found")
        })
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
            .prepare_cached(&format!("SELECT {COLUMNS} FROM runs WHERE id=?"))?
            .query_row([id], |r| row(r, 0))?)
    }

    pub fn save_run_placement(&self, id: &str, value: &RunPlacement) -> Result<()> {
        if let Some(resources) = &value.resources {
            resources.validate_allocation().map_err(Error::bad)?;
        }
        self.0.prepare_cached("UPDATE runs SET placement_node_id=?,placement_node_state=?,placement_pinned_node_id=?,placement_preferred_node_id=?,placement_target_node_id=?,placement_required_tags=?,placement_resources=?,placement_native_mode=?,placement_native_mode_interruption=?,placement_execution_backend=?,placement_suspended_by_exclusive=? WHERE id=?")?.execute(params![value.node_id,value.node_state,value.pinned_node_id,value.preferred_node_id,value.target_node_id,value.required_tags.as_ref().map(serde_json::to_string).transpose()?,value.resources.as_ref().map(serde_json::to_string).transpose()?,value.native_mode.as_ref().map(serde_json::to_string).transpose()?,value.native_mode_interruption,value.execution_backend,value.suspended_by_exclusive.as_ref().map(serde_json::to_string).transpose()?,id])?;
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
