//! Management operations intentionally have no affirmative consent action.
use super::*;

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SecretRequestManagement {
    pub chat_id: Uuid,
    #[schemars(pattern("^(list|withdraw|revoke)$"))]
    pub action: String,
    pub request_id: Option<Uuid>,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SecretReferenceManagement {
    pub agent_id: Uuid,
    #[schemars(pattern("^(list|browse|validate|save|delete)$"))]
    pub action: String,
    pub profile_id: Option<Uuid>,
    pub revision: Option<String>,
    pub name: Option<String>,
    pub verification: Option<String>,
    pub account_id: Option<Uuid>,
    pub reference: Option<String>,
    pub vault: Option<String>,
    pub item: Option<String>,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecretRequestView {
    pub request_id: Uuid,
    pub origin: String,
    pub selector: String,
    pub status: String,
    pub expires_at: i64,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecretRequestsResult {
    pub agent_id: Uuid,
    pub requests: Vec<SecretRequestView>,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecretReferenceDependency {
    pub chat_id: Uuid,
    pub request_id: Uuid,
}

#[derive(Serialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct SecretReferenceView {
    pub profile_id: Uuid,
    pub revision: String,
    pub name: String,
    pub account_id: Uuid,
    pub reference: String,
    pub dependencies: Vec<SecretReferenceDependency>,
}

#[derive(Serialize, JsonSchema)]
pub struct SecretChoice {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
}

#[derive(Serialize, JsonSchema)]
pub struct SecretReferencesResult {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profiles: Option<Vec<SecretReferenceView>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accounts: Option<Vec<SecretChoice>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<SecretChoice>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub valid: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verification: Option<String>,
}
