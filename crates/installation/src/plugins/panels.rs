//! What the owner sees and does for one instance beyond its form: the package's
//! declarative view, its actions and its test. Each runs in a one-shot worker with the
//! instance's own capabilities.
use super::{
    connections, registry,
    scope::{self, Scope},
};
use crate::{
    error::{Error, Result},
    service::Service,
};
use cairn_plugin_api::{validate_action_result, validate_view};
use serde_json::{Value, json};

fn action_name(name: &str) -> bool {
    name.len() <= 40
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'_' | b'-'))
}

fn fits(value: &Value, max: usize) -> bool {
    serde_json::to_string(value).is_ok_and(|json| json.len() <= max)
}

/// `{ view }`: the instance's panel, or `null` when the package declares none.
pub async fn view(s: &Service, plugin_id: &str, connection_id: &str) -> Result<Value> {
    view_managed(s, plugin_id, connection_id, None, true).await
}

pub(crate) async fn view_managed(
    s: &Service,
    plugin_id: &str,
    connection_id: &str,
    management: Option<super::management::Authority>,
    owner: bool,
) -> Result<Value> {
    let connection = connections::get(s, plugin_id, connection_id).await?;
    let package = registry::active(s, plugin_id).await?;
    if !package.manifest.instance_view {
        return Ok(json!({ "view": null }));
    }
    let webhook =
        super::provider_webhooks::dashboard(s, &connection, owner && management.is_none()).await?;
    let scope = Scope::Instance(Box::new(connection)).with_management(management);
    let payload = json!({ "instance": scope.instances()[0] });
    let mut view = scope::invoke(s, &package, "view", payload, &scope).await?;
    if let (Some(nodes), Some(webhook)) = (view.as_array_mut(), webhook) {
        nodes.push(webhook);
    }
    validate_view(&view).map_err(Error::bad_gateway)?;
    Ok(json!({ "view": view }))
}

/// Runs a button or form action from the instance's view. `values` holds a form's
/// fields; the package checks them like any other input.
pub async fn action(
    s: &Service,
    plugin_id: &str,
    connection_id: &str,
    input: &cairn_contracts::PluginActionInput,
) -> Result<Value> {
    action_managed(s, plugin_id, connection_id, input, None, true).await
}

pub(crate) async fn action_managed(
    s: &Service,
    plugin_id: &str,
    connection_id: &str,
    input: &cairn_contracts::PluginActionInput,
    management: Option<super::management::Authority>,
    owner: bool,
) -> Result<Value> {
    let connection = connections::get(s, plugin_id, connection_id).await?;
    let package = registry::active(s, plugin_id).await?;
    let name = input.action.as_str();
    if !package.manifest.instance_view || !action_name(name) {
        return Err(Error::bad("Unknown plugin action."));
    }
    let payload = input.payload.clone().unwrap_or(Value::Null);
    let values = serde_json::to_value(&input.values)?;
    if !fits(&payload, 4096) || !fits(&values, 16_384) {
        return Err(Error::bad("The action input is too large or invalid."));
    }
    if let Some(mut result) = super::provider_webhooks::action(
        s,
        &connection,
        name,
        &payload,
        owner && management.is_none(),
    )
    .await?
    {
        if name == "refresh-webhook-status" {
            let refreshed =
                view_managed(s, plugin_id, connection_id, management.clone(), owner).await?;
            result["view"] = refreshed["view"].clone();
        }
        validate_action_result(&result).map_err(Error::bad_gateway)?;
        return Ok(result);
    }
    let scope = Scope::Instance(Box::new(connection)).with_management(management);
    let event = json!({
        "action": name,
        "payload": payload,
        "values": values,
        "instance": scope.instances()[0],
    });
    let result = scope::invoke(s, &package, "action", event, &scope).await?;
    validate_action_result(&result).map_err(Error::bad_gateway)?;
    Ok(if result.is_null() { json!({}) } else { result })
}

/// `{ ok, message }` from the package's `test` handler.
pub async fn test(s: &Service, plugin_id: &str, connection_id: &str) -> Result<String> {
    test_managed(s, plugin_id, connection_id, None).await
}

pub(crate) async fn test_managed(
    s: &Service,
    plugin_id: &str,
    connection_id: &str,
    management: Option<super::management::Authority>,
) -> Result<String> {
    let connection = connections::get(s, plugin_id, connection_id).await?;
    let package = registry::active(s, plugin_id).await?;
    if !package.manifest.instance_test {
        return Err(Error::not_found("This plugin has no connection test."));
    }
    let scope = Scope::Instance(Box::new(connection)).with_management(management);
    let payload = json!({ "instance": scope.instances()[0] });
    let result = scope::invoke(s, &package, "test", payload, &scope).await?;
    test_message(&result)
}

fn test_message(result: &Value) -> Result<String> {
    // The worker returns null for a missing handler.
    if result.is_null() {
        return Err(Error::bad_gateway(
            "The plugin returned no connection test result.",
        ));
    }

    let message = result["message"]
        .as_str()
        .map(|message| message.chars().take(300).collect::<String>())
        .unwrap_or_default();
    if result["ok"] == false {
        return Err(Error::bad_gateway(if message.is_empty() {
            "The test failed.".to_owned()
        } else {
            message
        }));
    }
    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_test_result_is_not_success() {
        assert_eq!(test_message(&Value::Null).unwrap_err().status, 502);
        assert_eq!(test_message(&json!({ "message": "OK" })).unwrap(), "OK");
        let failure = test_message(&json!({ "ok": false, "message": "Failed" })).unwrap_err();
        assert_eq!(failure.message, "Failed");
    }
}
