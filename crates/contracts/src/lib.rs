pub mod beacon;

use schemars::JsonSchema;
pub use schemars::generate::Contract;
use serde::{Deserialize, Serialize};
use ts_rs::TS;
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResumeExecutionSelection {
    #[schemars(length(max = 120))]
    pub model: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[schemars(default, extend("default" = false))]
    pub preserve_model: bool,
    #[schemars(length(max = 40), pattern(r"^(?:[a-z][a-z0-9_-]*)?$"))]
    pub reasoning: String,
    #[schemars(length(max = 40), pattern(r"^(?:[a-z][a-z0-9_-]*)?$"))]
    pub speed: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum QualificationResult {
    Resumed { chat_id: ConversationId },
    Rejected { response: QualificationError },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QualificationError {
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct QualificationFixture {
    pub id: ConversationId,
    pub result: QualificationResult,
    #[serde(default)]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub omitted: Option<String>,
    pub nullable: Option<String>,
    #[schemars(range(min = -9007199254740991_i64, max = 9007199254740991_i64))]
    #[ts(type = "number")]
    #[serde(deserialize_with = "wire_integer")]
    pub count: i64,
    pub labels: Vec<String>,
    pub names: std::collections::BTreeMap<String, String>,
}

/// One schema profile for exported files and live MCP discovery.
pub fn schema_for<T: JsonSchema>(contract: Contract) -> serde_json::Value {
    let mut settings = schemars::generate::SchemaSettings::draft07();
    settings.contract = contract;
    let generator = settings.into_generator();
    serde_json::to_value(generator.into_root_schema_for::<T>()).expect("serializable JSON Schema")
}

fn wire_integer<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<i64, D::Error> {
    let count = i64::deserialize(deserializer)?;
    if !(-9_007_199_254_740_991..=9_007_199_254_740_991).contains(&count) {
        return Err(serde::de::Error::custom("Integer exceeds the wire range"));
    }
    Ok(count)
}

pub(crate) fn optional_wire_integer<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<i64>, D::Error> {
    let value = Option::<i64>::deserialize(deserializer)?;
    if let Some(count) = value
        && !(0..=9_007_199_254_740_991).contains(&count)
    {
        return Err(serde::de::Error::custom("Integer exceeds the wire range"));
    }
    Ok(value)
}

#[cfg(test)]
mod fixtures {
    use serde::{Serialize, de::DeserializeOwned};
    use serde_json::Value;

    pub(super) fn round_trip<T: DeserializeOwned + Serialize>(values: &Value) {
        for value in values.as_array().unwrap() {
            let decoded: T = serde_json::from_value(value.clone()).unwrap();
            assert_eq!(&serde_json::to_value(decoded).unwrap(), value);
        }
    }

    pub(super) fn normalized_round_trip<T>(values: &Value)
    where
        T: DeserializeOwned + Serialize + PartialEq + std::fmt::Debug,
    {
        for value in values.as_array().unwrap() {
            let decoded: T = serde_json::from_value(value.clone()).unwrap();
            let encoded = serde_json::to_value(&decoded).unwrap();
            assert_eq!(serde_json::from_value::<T>(encoded).unwrap(), decoded);
        }
    }

    pub(super) fn rejected<T: DeserializeOwned>(values: &Value) {
        for value in values.as_array().unwrap() {
            assert!(
                serde_json::from_value::<T>(value.clone()).is_err(),
                "{value}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_punctuation_is_limited_to_opencode_model_names() {
        let route = "openrouter/model@revision+vision";
        assert!(valid_model_id(route, true));
        assert!(!valid_model_id(route, false));
        assert!(!valid_model_id("open@router/model", true));
        assert!(!valid_model_id("model+vision", true));
    }

    #[test]
    fn resume_selection_schema_leaves_model_ids_to_provider_catalogs() {
        let schema = schema_for::<ResumeExecutionSelection>(Contract::Deserialize);
        let model = &schema["properties"]["model"];
        assert_eq!(model["maxLength"], 120);
        assert!(model.get("pattern").is_none());
        assert_eq!(
            schema["properties"]["reasoning"]["pattern"],
            "^(?:[a-z][a-z0-9_-]*)?$"
        );
    }

    #[test]
    fn preserve_model_schema_is_optional_nonnullable_and_defaults_false() {
        for contract in [Contract::Deserialize, Contract::Serialize] {
            let schema = schema_for::<ResumeExecutionSelection>(contract);
            let property = &schema["properties"]["preserveModel"];
            assert_eq!(property["type"], "boolean");
            assert_eq!(property["default"], false);
            assert!(
                !schema["required"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|field| field == "preserveModel")
            );
        }
    }

    #[test]
    fn resume_selection_preserve_model_is_optional_and_omitted_when_false() {
        let selection: ResumeExecutionSelection = serde_json::from_value(serde_json::json!({
            "model": "",
            "reasoning": "",
            "speed": "",
        }))
        .unwrap();
        assert!(!selection.preserve_model);
        assert_eq!(
            serde_json::to_value(selection).unwrap(),
            serde_json::json!({ "model": "", "reasoning": "", "speed": "" })
        );

        let selection: ResumeExecutionSelection = serde_json::from_value(serde_json::json!({
            "model": "",
            "preserveModel": true,
            "reasoning": "",
            "speed": "standard",
        }))
        .unwrap();
        assert!(selection.preserve_model);
        assert!(
            serde_json::from_value::<ResumeExecutionSelection>(serde_json::json!({
                "model": "",
                "preserveModel": "true",
                "reasoning": "",
                "speed": "",
            }))
            .is_err()
        );
    }

    #[test]
    fn qualification_corpus_decodes_and_round_trips() {
        let corpus: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/fixtures/resume-contracts.json"
        ))
        .unwrap();
        for value in corpus["valid"].as_array().unwrap() {
            let decoded: QualificationFixture = serde_json::from_value(value.clone()).unwrap();
            let encoded = serde_json::to_value(&decoded).unwrap();
            assert_eq!(
                serde_json::from_value::<QualificationFixture>(encoded).unwrap(),
                decoded
            );
        }
        let defaulted: QualificationFixture =
            serde_json::from_value(corpus["valid"][0].clone()).unwrap();
        assert!(!defaulted.enabled);
        assert!(defaulted.omitted.is_none());
        assert!(defaulted.nullable.is_none());
        assert!(
            !serde_json::to_value(defaulted)
                .unwrap()
                .as_object()
                .unwrap()
                .contains_key("omitted")
        );
        for value in corpus["invalid"]
            .as_array()
            .unwrap()
            .iter()
            .chain(corpus["serverInvalid"].as_array().unwrap())
        {
            assert!(
                serde_json::from_value::<QualificationFixture>(value.clone()).is_err(),
                "{value}"
            );
        }
    }
}

fn valid_effort_or_speed(value: &str) -> bool {
    value.len() <= 40
        && value.bytes().enumerate().all(|(i, c)| {
            c.is_ascii_lowercase() || (i > 0 && (c.is_ascii_digit() || c == b'_' || c == b'-'))
        })
}

fn valid_model_id(model: &str, allow_opencode: bool) -> bool {
    // An omitted engine can inherit OpenCode. Only the model part of a provider/model
    // route may contain its revision and capability suffixes.
    let extra_route_chars = allow_opencode
        && model.split_once('/').is_some_and(|(provider, _)| {
            !provider.is_empty()
                && provider
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c))
        });
    model.bytes().all(|c| {
        c.is_ascii_alphanumeric()
            || b"_./:[]-".contains(&c)
            || (extra_route_chars && b"@+".contains(&c))
    })
}

mod projects;

pub use projects::*;

mod agents;
mod plugin_grants;

pub use agents::*;
pub use hook_rules::*;
pub use plugin_grants::*;

mod mcps;

pub use mcps::*;

mod plugins;

pub use plugins::*;

mod runs;

pub use runs::*;

macro_rules! wire_enum {
    (
        $(#[$attr:meta])*
        pub enum $name:ident {
            $($(#[$variant_attr:meta])* $variant:ident => $wire:literal,)+
        }
    ) => {
        $(#[$attr])*
        pub enum $name {
            $(
                $(#[$variant_attr])*
                #[serde(rename = $wire)]
                $variant,
            )+
        }

        impl $name {
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => $wire,)+
                }
            }
        }
    };
}

// These persisted states are also read from untyped run and conversation
// documents. Use the same wire spelling for serde, SQL and JSON comparisons.
macro_rules! wire_status {
    (
        $(#[$attr:meta])*
        pub enum $name:ident {
            $($(#[$variant_attr:meta])* $variant:ident => $wire:literal,)+
        }
    ) => {
        wire_enum! {
            $(#[$attr])*
            pub enum $name {
                $($(#[$variant_attr])* $variant => $wire,)+
            }
        }

        impl $name {
            pub fn parse(value: &str) -> Option<Self> {
                match value {
                    $($wire => Some(Self::$variant),)+
                    _ => None,
                }
            }
        }

        impl From<$name> for serde_json::Value {
            fn from(status: $name) -> Self {
                status.as_str().into()
            }
        }

        impl PartialEq<$name> for serde_json::Value {
            fn eq(&self, status: &$name) -> bool {
                self.as_str() == Some(status.as_str())
            }
        }
    };
}

mod run_status;

pub use run_status::*;

mod run_retry;

pub use run_retry::*;

pub mod plugin_packages;

pub use plugin_packages::*;

pub mod events;

pub use events::*;

mod timeline;

pub use timeline::*;

mod nodes;

pub use nodes::*;

mod account_usage;

pub use account_usage::*;

mod accounts;

pub use accounts::*;

mod models;

pub use models::*;

mod chat_resources;
mod conversations;
mod hook_rules;
mod questions;
mod review;
mod side_questions;
mod skills;

pub use questions::*;
pub use review::*;
pub use side_questions::*;

pub use chat_resources::*;
pub use conversations::*;
pub use skills::*;

mod waits;

pub use waits::*;

mod comparisons;
mod delegated_tasks;

pub use comparisons::*;
pub use delegated_tasks::*;

#[cfg(test)]
mod a8_contract_tests;

mod organization;

pub use organization::*;

mod personal;

pub use personal::*;

mod coding_agent_configuration;
mod installation_settings;

pub use coding_agent_configuration::*;

pub use installation_settings::*;

mod placement;

pub use placement::*;

mod artifacts;

pub use artifacts::*;

mod secret_handoff;

pub use secret_handoff::*;
