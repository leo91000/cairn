//! The Beacon-to-installation webhook contract. Routing and authentication data stay at
//! ingress. The installation still checks the current connection before admitting a hook.
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const DELIVERY_PATH: &str = "/api/provider-webhooks/deliver";

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub source_id: String,
    pub connection_id: String,
    pub owner_access_id: String,
    #[serde(flatten)]
    pub provider: Provider,
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "provider",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Provider {
    Gmail {
        mailbox: String,
        topic: String,
        subscription: String,
        service_account: String,
    },
    Github {
        secret: String,
        repository: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Delivery {
    pub source_id: String,
    pub connection_id: String,
    pub id: String,
    pub configuration_digest: String,
    pub expires_at: i64,
    #[serde(flatten)]
    pub event: Event,
}

#[derive(Serialize, Deserialize)]
#[serde(
    tag = "provider",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum Event {
    Gmail,
    Github {
        name: String,
        repository: String,
        payload: Value,
    },
    GithubHint {
        name: String,
        repository: String,
        payload: Value,
    },
}
