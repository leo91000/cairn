//! Runtime deadlines shared by HTTP and both management tools.
use crate::{
    error::{Error, Result},
    store::Db,
};
use cairn_contracts::NodeRuntimeSettings;
use serde_json::Value;

const KEY: &str = "node-backup-settings";

pub(crate) fn view(db: &Db<'_>) -> Result<NodeRuntimeSettings> {
    match db.kv(KEY)? {
        Some(saved) => Ok(serde_json::from_value(saved)?),
        None => Ok(NodeRuntimeSettings::default()),
    }
}

pub(crate) fn save(db: &Db<'_>, settings: NodeRuntimeSettings) -> Result<NodeRuntimeSettings> {
    settings.validate().map_err(Error::bad)?;

    let value: Value = serde_json::to_value(&settings)?;
    db.set(KEY, &value, None)?;
    db.audit("node.runtime.configured", &value)?;

    Ok(settings)
}

pub(crate) async fn current(s: &crate::service::Service) -> Result<NodeRuntimeSettings> {
    s.store.read(|db| view(db)).await
}

pub(crate) async fn lease_ms(s: &crate::service::Service) -> Result<u64> {
    Ok(current(s).await?.disconnect_timeout_seconds * 1000)
}
