//! Live control messages from a claimed installation to Beacon. The public
//! session URLs, tickets and tunnel scope belong exclusively to Beacon.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub chat_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_id: Option<String>,
    #[serde(flatten)]
    pub operation: Operation,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
pub enum Operation {
    List {},
    Create {
        kind: Kind,
        #[serde(skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    Open {
        id: SessionId,
    },
    Share {
        id: SessionId,
    },
    Revoke {
        id: SessionId,
    },
    Stop {
        id: SessionId,
    },
    Frame {
        id: SessionId,
        #[serde(skip_serializing_if = "Option::is_none")]
        event: Option<Map<String, Value>>,
    },
    Input {
        id: SessionId,
        #[serde(deserialize_with = "input_event")]
        event: Map<String, Value>,
    },
}

// Input can return a fresh screen. Never forward a request for historical
// annotations as input, even to a relay that predates annotation support.
fn input_event<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Map<String, Value>, D::Error> {
    let event = Map::<String, Value>::deserialize(deserializer)?;
    if event.contains_key("reference") || event.contains_key("marks") {
        return Err(serde::de::Error::custom(
            "Annotations require a frame request",
        ));
    }
    Ok(event)
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Web,
    Browser,
    NodeBrowser,
    Android,
}

#[derive(Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct SessionId(String);

impl SessionId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for SessionId {
    type Error = &'static str;

    fn try_from(value: String) -> Result<Self, Self::Error> {
        if value.len() == 32 && value.bytes().all(|c| c.is_ascii_hexdigit()) {
            Ok(Self(value.to_ascii_lowercase()))
        } else {
            Err("Invalid Live session identifier")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_beacon_can_supply_routing_fields() {
        let id = "a".repeat(32);
        for mut invalid in [
            json!({ "action": "renew", "id": id }),
            json!({ "action": "open", "id": id, "human": true }),
            json!({ "action": "create", "kind": "web", "ticket": "client" }),
            json!({ "action": "list", "scope": "another" }),
            json!({ "action": "stop" }),
            json!({ "action": "share", "id": "bad-id" }),
            json!({ "action": "input", "id": id }),
        ] {
            invalid["chatId"] = json!("chat");
            assert!(
                serde_json::from_value::<Request>(invalid.clone()).is_err(),
                "{invalid}"
            );
        }
    }

    #[test]
    fn input_cannot_consume_a_historical_annotation() {
        for field in ["reference", "marks"] {
            let mut input = json!({
                "action": "input",
                "id": "a".repeat(32),
                "event": { "action": "viewport", "size": "phone" }
            });
            input["event"][field] = Value::Null;
            assert!(serde_json::from_value::<Operation>(input.clone()).is_err());
            input["chatId"] = json!("chat");
            assert!(serde_json::from_value::<Request>(input).is_err());
        }
    }

    #[test]
    fn live_requests_preserve_the_http_wire_shape() {
        let id = "a".repeat(32);
        for mut body in [
            json!({ "action": "list" }),
            json!({ "action": "create", "kind": "nodeBrowser", "title": "Project" }),
            json!({ "action": "open", "id": id, "ownerId": "owner" }),
            json!({ "action": "frame", "id": id }),
            json!({
                "action": "frame", "id": id,
                "event": { "reference": "opaque", "marks": [] }
            }),
            json!({ "action": "input", "id": id, "event": { "action": "key", "key": "Tab" } }),
        ] {
            body["chatId"] = json!("chat");
            let request: Request = serde_json::from_value(body.clone()).unwrap();
            assert_eq!(serde_json::to_value(request).unwrap(), body);
        }
    }
}
