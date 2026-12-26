//! The execution budget saved by a native controller.
use crate::{
    error::{Error, Result},
    microvm::budget::Budget,
};
use serde_json::{Value, json};
use std::path::Path;

pub(crate) fn native_budget(value: &Value) -> Result<Budget> {
    if value["nativeModeProtocol"] != 1 {
        return Err(Error::bad("Unknown native mode storage protocol."));
    }
    budget_request(value)
}

pub(super) fn budget_request(value: &Value) -> Result<Budget> {
    let mut value = value.clone();
    if let Some(protocol) = value
        .as_object_mut()
        .and_then(|value| value.remove("nativeModeProtocol"))
        && protocol != 1
    {
        return Err(Error::bad("Unknown native mode storage protocol."));
    }
    let budget: Budget = serde_json::from_value(value)?;
    budget.limits.validate().map_err(Error::bad)?;
    if !(1..=4096).contains(&budget.slots) {
        return Err(Error::bad("Use between 1 and 4096 execution slots."));
    }
    Ok(budget)
}

pub(super) fn budget_record(budget: &Budget) -> Value {
    let mut record = json!(budget);
    record["nativeModeProtocol"] = 1.into();
    record
}

pub(super) async fn load_budget(path: &Path) -> Result<Budget> {
    match tokio::fs::read(path).await {
        Ok(bytes) => {
            let value: Value = serde_json::from_slice(&bytes)?;
            native_budget(&value)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            budget_request(&json!({ "slots": 1, "limits": crate::nodes::placement::defaults() }))
        }
        Err(error) => Err(error.into()),
    }
}
