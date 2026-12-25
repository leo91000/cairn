//! Validation for an explicit model choice while resuming a saved execution.
use crate::{
    error::{Error, Result},
    provider::Provider,
    service::Service,
    validation::text,
};
use cairn_contracts::{ResumeExecutionSelection, RunStatus};
use serde_json::Value;

fn resumable(run: &Value) -> bool {
    RunStatus::parse(text(run, "status")).is_some_and(RunStatus::is_resumable)
}

/// Only a saved OpenCode Auto parent can become unroutable when every provider route
/// is deprecated. A missing row is not enough evidence to reject the ordinary retry.
pub(crate) fn has_saved_opencode_auto(run: &Value) -> bool {
    resumable(run)
        && run["resumeAvailable"] == true
        && text(&run["snapshot"]["agent"], "provider") == "opencode"
        && text(&run["snapshot"]["agent"], "model").starts_with(crate::opencode::AUTO)
}

/// Load catalog evidence before requeueing a saved OpenCode Auto parent. Discovery can
/// fail independently of the saved execution; in that case keep the established retry
/// behavior and let normal account admission report its own wait or failure.
pub(crate) async fn saved_opencode_auto_catalog(s: &Service, run: &Value) -> Option<Value> {
    if !has_saved_opencode_auto(run) {
        return None;
    }
    Provider::Opencode.adapter().model_catalog(s).await.ok()
}

/// Reject only when the current catalog explicitly marks the saved Auto parent hidden.
/// This is checked again inside the requeue transaction against its current snapshot.
pub(crate) fn validate_saved_opencode_auto_catalog(
    run: &Value,
    catalog: Option<&Value>,
) -> Result<()> {
    let model = text(&run["snapshot"]["agent"], "model");
    if has_saved_opencode_auto(run)
        && catalog.is_some_and(|catalog| opencode_auto_is_hidden(catalog, model))
    {
        return Err(hidden_auto_error());
    }
    Ok(())
}

fn opencode_auto_is_hidden(catalog: &Value, model: &str) -> bool {
    model.starts_with(crate::opencode::AUTO)
        && model_row(catalog, Provider::Opencode, model)
            .is_some_and(|(entry, _)| entry["hidden"] == true)
}

fn hidden_auto_error() -> Error {
    Error::bad("Choose a model from this coding agent's current model catalog.")
}

pub(crate) async fn validate(
    s: &Service,
    run: &Value,
    selection: &mut ResumeExecutionSelection,
    expected_turn_id: &str,
) -> Result<Provider> {
    if !resumable(run)
        || run["resumeAvailable"] != true
        || run["chatExecution"]["messageId"].as_str() != Some(expected_turn_id)
    {
        return Err(Error::conflict(
            "This stopped chat turn is not available for a model-aware resume.",
        ));
    }
    let provider = Provider::of_run(run)?;
    validate_preserved_model(run, selection)?;
    if provider == Provider::Codex && selection.speed.is_empty() {
        selection.speed = text(&run["snapshot"]["agent"], "speed").to_owned();
    }
    validate_shape(selection)?;
    validate_provider_speed(provider, &selection.speed)?;

    let catalog = provider.adapter().model_catalog(s).await?;
    validate_catalog(provider, &run["snapshot"]["agent"], selection, &catalog)?;
    validate_shape(selection)?;

    let mut agent = run["snapshot"]["agent"].clone();
    if !selection.preserve_model {
        agent["model"] = selection.model.clone().into();
    }
    agent["reasoning"] = selection.reasoning.clone().into();
    agent["speed"] = selection.speed.clone().into();
    provider.adapter().validate_agent(&agent)?;
    Ok(provider)
}

fn validate_shape(selection: &ResumeExecutionSelection) -> Result<()> {
    // Match schema maxLength in Unicode scalar values with one character of look-ahead.
    let valid_model = selection.model.chars().take(121).count() <= 120;
    if !valid_model || !valid_effort(&selection.reasoning) || !valid_effort(&selection.speed) {
        return Err(Error::bad(
            "Choose a valid model, reasoning level and speed.",
        ));
    }
    Ok(())
}

pub(crate) fn validate_preserved_model(
    run: &Value,
    selection: &ResumeExecutionSelection,
) -> Result<()> {
    if selection.preserve_model
        && (!selection.model.is_empty() || !text(&run["snapshot"]["agent"], "model").is_empty())
    {
        return Err(Error::bad(
            "Preserving the saved model requires an empty model selection and a blank saved model.",
        ));
    }
    Ok(())
}

fn valid_effort(value: &str) -> bool {
    value.is_empty()
        || (value.len() <= 40
            && value.bytes().enumerate().all(|(index, byte)| {
                byte.is_ascii_lowercase()
                    || (index > 0 && (byte.is_ascii_digit() || matches!(byte, b'_' | b'-')))
            }))
}

fn validate_provider_speed(provider: Provider, speed: &str) -> Result<()> {
    crate::models::validate_speed(speed)?;
    if !speed.is_empty() && provider != Provider::Codex {
        return Err(Error::bad(
            "Speed applies only to Codex. Remove it or choose Codex for this resume.",
        ));
    }
    Ok(())
}

fn strip_context_variant(value: &str) -> &str {
    match value
        .strip_suffix(']')
        .and_then(|rest| rest.rsplit_once('['))
    {
        Some((base, variant)) if !base.is_empty() && !variant.is_empty() => base,
        _ => value,
    }
}

fn claude_model_family(model: &str) -> Option<&str> {
    let rest = strip_context_variant(model).strip_prefix("claude-")?;
    rest.split('-')
        .find(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_lowercase()))
}

fn is_claude_direct_default_alias(row: &Value, resolved_model: &str) -> bool {
    let model = text(row, "model");
    if resolved_model.is_empty()
        || model == "default"
        || text(row, "resolvedModel") != resolved_model
    {
        return false;
    }
    if model.eq_ignore_ascii_case(resolved_model) {
        return true;
    }
    let lower_resolved = resolved_model.to_ascii_lowercase();
    let lower_model = model.to_ascii_lowercase();
    claude_model_family(&lower_resolved)
        .is_some_and(|family| strip_context_variant(&lower_model) == family)
}

fn model_row<'a>(
    catalog: &'a Value,
    provider: Provider,
    model: &str,
) -> Option<(&'a Value, Option<&'a Value>)> {
    let rows = catalog["models"].as_array()?;
    for row in rows {
        if row["model"] == model {
            return Some((row, None));
        }
        for route in row["routes"].as_array().into_iter().flatten() {
            if route["model"] == model {
                return Some((row, Some(route)));
            }
        }
    }
    if provider != Provider::Claude {
        return None;
    }
    let claude_default = rows.iter().find(|row| row["model"] == "default")?;
    if text(claude_default, "resolvedModel") != model {
        return None;
    }
    let direct_alias = rows.iter().find(|row| {
        row["model"] != "default"
            && row["hidden"] != true
            && is_claude_direct_default_alias(row, model)
    });
    Some((direct_alias.unwrap_or(claude_default), None))
}

fn validate_catalog(
    provider: Provider,
    saved_agent: &Value,
    selection: &mut ResumeExecutionSelection,
    catalog: &Value,
) -> Result<()> {
    let selected_name = if selection.model.is_empty() {
        catalog["models"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|model| model["isDefault"] == true)
            .map_or("", |model| text(model, "model"))
            .to_owned()
    } else {
        selection.model.clone()
    };
    if selected_name.is_empty() {
        return Err(Error::bad(
            "Choose a model from this coding agent's current model catalog.",
        ));
    }
    let Some((model, route)) = model_row(catalog, provider, &selected_name) else {
        if provider == Provider::Codex
            && !selection.model.is_empty()
            && selection.model == text(saved_agent, "model")
            && !text(saved_agent, "model").is_empty()
            && selection.reasoning == text(saved_agent, "reasoning")
            && (selection.speed == crate::models::STANDARD_SPEED
                || selection.speed == text(saved_agent, "speed"))
        {
            // A speed-only change can retain the exact saved Codex alias. Its current
            // capabilities are unknown, so keep its saved reasoning and only allow its
            // already-saved tier or Standard; never infer capabilities for a new choice.
            return Ok(());
        }
        return Err(Error::bad(
            "Choose a model from this coding agent's current model catalog.",
        ));
    };
    // `hidden` is picker presentation metadata, not a general authorization rule:
    // explicit provider/model routes remain pinned even when deprecated. OpenCode's
    // `auto/` parent is different: with no visible routes it cannot be routed at all.
    if provider == Provider::Opencode && opencode_auto_is_hidden(catalog, &selected_name) {
        return Err(hidden_auto_error());
    }
    if selection.model.is_empty() && !selection.preserve_model {
        selection.model.clone_from(&selected_name);
    }

    let efforts = route
        .map(|route| &route["supportedReasoningEfforts"])
        .filter(|efforts| efforts.is_array())
        .unwrap_or(&model["supportedReasoningEfforts"]);
    if !selection.reasoning.is_empty()
        && !efforts.as_array().is_some_and(|efforts| {
            efforts
                .iter()
                .any(|effort| effort["reasoningEffort"] == selection.reasoning)
        })
    {
        return Err(Error::bad(
            "Choose a reasoning level offered for this model.",
        ));
    }

    if !selection.speed.is_empty()
        && selection.speed != crate::models::STANDARD_SPEED
        && let Some(tiers) = model["serviceTiers"].as_array()
        && !tiers.iter().any(|tier| tier["id"] == selection.speed)
    {
        return Err(Error::bad("Choose a speed offered for this model."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn omitted_resume_rejects_only_a_catalog_hidden_saved_opencode_auto_model() {
        let run = serde_json::json!({
            "status": "cancelled",
            "resumeAvailable": true,
            "workspaceCleanedAt": null,
            "snapshot": { "agent": { "provider": "opencode", "model": "auto/retired-model" } },
        });
        let hidden = serde_json::json!({
            "models": [{ "model": "auto/retired-model", "hidden": true }],
        });
        let visible = serde_json::json!({
            "models": [{ "model": "auto/retired-model", "hidden": false }],
        });
        let missing = serde_json::json!({ "models": [] });

        assert!(has_saved_opencode_auto(&run));
        assert!(validate_saved_opencode_auto_catalog(&run, Some(&hidden)).is_err());
        assert!(validate_saved_opencode_auto_catalog(&run, Some(&visible)).is_ok());
        assert!(validate_saved_opencode_auto_catalog(&run, Some(&missing)).is_ok());
        assert!(validate_saved_opencode_auto_catalog(&run, None).is_ok());

        let mut prelaunch = run;
        prelaunch["resumeAvailable"] = false.into();
        assert!(!has_saved_opencode_auto(&prelaunch));
        assert!(validate_saved_opencode_auto_catalog(&prelaunch, Some(&hidden)).is_ok());
    }

    #[test]
    fn opencode_catalog_route_ids_keep_provider_validation_and_bounds() {
        let mut selection = ResumeExecutionSelection {
            model: "openrouter/model@revision+vision".into(),
            preserve_model: false,
            reasoning: "xhigh".into(),
            speed: String::new(),
        };
        validate_shape(&selection).unwrap();

        let agent = serde_json::json!({
            "provider": "opencode",
            "model": selection.model,
            "reasoning": selection.reasoning,
            "access": { "sandbox": "yolo" },
        });
        Provider::Opencode.adapter().validate_agent(&agent).unwrap();
        let catalog = serde_json::json!({
            "models": [{
                "model": "opencode/canonical-key",
                "routes": [{
                    "model": "openrouter/model@revision+vision",
                    "supportedReasoningEfforts": [{ "reasoningEffort": "xhigh" }],
                }],
            }],
        });
        validate_catalog(Provider::Opencode, &Value::Null, &mut selection, &catalog).unwrap();

        let mut oversized = selection.clone();
        oversized.model = "m".repeat(121);
        assert!(validate_shape(&oversized).is_err());

        let mut unlisted = selection.clone();
        unlisted.model = "openrouter/unlisted@revision+vision".into();
        assert!(validate_shape(&unlisted).is_ok());
        assert!(
            validate_catalog(Provider::Opencode, &Value::Null, &mut unlisted, &catalog).is_err()
        );

        let mut invalid_effort = selection;
        invalid_effort.reasoning = "2xhigh".into();
        assert!(validate_shape(&invalid_effort).is_err());
    }

    #[test]
    fn model_shape_limit_counts_unicode_scalar_values() {
        let mut selection = ResumeExecutionSelection {
            model: "m".repeat(120),
            preserve_model: false,
            reasoning: String::new(),
            speed: String::new(),
        };
        validate_shape(&selection).unwrap();

        selection.model = "m".repeat(121);
        assert!(validate_shape(&selection).is_err());

        selection.model = "🦀".repeat(120);
        validate_shape(&selection).unwrap();

        selection.model = "🦀".repeat(121);
        assert!(validate_shape(&selection).is_err());
    }

    #[test]
    fn claude_resume_accepts_pinned_unaliased_1m_default_and_validates_efforts() {
        let catalog = serde_json::json!({
            "models": [
                {
                    "model": "default",
                    "isDefault": true,
                    "resolvedModel": "claude-opus-5-5[1m]",
                    "supportedReasoningEfforts": [
                        { "reasoningEffort": "low" },
                        { "reasoningEffort": "medium" },
                        { "reasoningEffort": "high" },
                    ],
                },
                {
                    "model": "opusplan[1m]",
                    "resolvedModel": "claude-opus-5-5[1m]",
                    "supportedReasoningEfforts": [
                        { "reasoningEffort": "low" },
                        { "reasoningEffort": "max" },
                    ],
                },
                {
                    "model": "opus",
                    "resolvedModel": "claude-opus-5-5",
                    "supportedReasoningEfforts": [
                        { "reasoningEffort": "low" },
                        { "reasoningEffort": "max" },
                    ],
                },
            ],
        });

        // Pinned unaliased [1m] default validates against `default`, not hybrid `opusplan[1m]`.
        let mut selection = ResumeExecutionSelection {
            model: "claude-opus-5-5[1m]".into(),
            preserve_model: false,
            reasoning: "high".into(),
            speed: String::new(),
        };
        validate_catalog(Provider::Claude, &Value::Null, &mut selection, &catalog).unwrap();
        assert_eq!(selection.model, "claude-opus-5-5[1m]");

        // An effort only listed on `opusplan[1m]` or `opus` is rejected for `default`.
        let mut unsupported_effort = ResumeExecutionSelection {
            model: "claude-opus-5-5[1m]".into(),
            preserve_model: false,
            reasoning: "max".into(),
            speed: String::new(),
        };
        assert!(
            validate_catalog(
                Provider::Claude,
                &Value::Null,
                &mut unsupported_effort,
                &catalog
            )
            .is_err()
        );

        // Unrelated concrete model IDs are still rejected.
        let mut unknown = ResumeExecutionSelection {
            model: "claude-opus-4-0[1m]".into(),
            preserve_model: false,
            reasoning: "high".into(),
            speed: String::new(),
        };
        assert!(validate_catalog(Provider::Claude, &Value::Null, &mut unknown, &catalog).is_err());

        // When a visible direct family alias exists for the resolvedModel, its efforts apply.
        let aliased_catalog = serde_json::json!({
            "models": [
                {
                    "model": "default",
                    "isDefault": true,
                    "resolvedModel": "claude-opus-5-5[1m]",
                    "supportedReasoningEfforts": [{ "reasoningEffort": "low" }],
                },
                {
                    "model": "opus[1m]",
                    "resolvedModel": "claude-opus-5-5[1m]",
                    "supportedReasoningEfforts": [
                        { "reasoningEffort": "low" },
                        { "reasoningEffort": "max" },
                    ],
                },
            ],
        });
        let mut aliased = ResumeExecutionSelection {
            model: "claude-opus-5-5[1m]".into(),
            preserve_model: false,
            reasoning: "max".into(),
            speed: String::new(),
        };
        validate_catalog(
            Provider::Claude,
            &Value::Null,
            &mut aliased,
            &aliased_catalog,
        )
        .unwrap();
    }

    #[test]
    fn empty_model_selection_resolves_the_catalog_default() {
        let mut selection = ResumeExecutionSelection {
            model: String::new(),
            preserve_model: false,
            reasoning: "high".into(),
            speed: String::new(),
        };
        let catalog = serde_json::json!({
            "models": [{
                "model": "gpt-6-sol",
                "isDefault": true,
                "supportedReasoningEfforts": [{ "reasoningEffort": "high" }],
            }],
        });

        validate_catalog(Provider::Codex, &Value::Null, &mut selection, &catalog).unwrap();

        assert_eq!(selection.model, "gpt-6-sol");
    }

    #[test]
    fn missing_saved_codex_alias_keeps_only_its_saved_reasoning_and_speed_or_standard() {
        let saved_agent = serde_json::json!({
            "model": "my-alias",
            "reasoning": "high",
            "speed": "priority",
        });
        let catalog = serde_json::json!({
            "models": [{
                "model": "gpt-6-sol",
                "isDefault": true,
                "supportedReasoningEfforts": [{ "reasoningEffort": "high" }],
                "serviceTiers": [{ "id": "priority" }],
            }],
        });
        let mut standard = ResumeExecutionSelection {
            model: "my-alias".into(),
            preserve_model: false,
            reasoning: "high".into(),
            speed: crate::models::STANDARD_SPEED.into(),
        };

        validate_catalog(Provider::Codex, &saved_agent, &mut standard, &catalog).unwrap();
        assert_eq!(standard.model, "my-alias");
        assert_eq!(standard.reasoning, "high");
        assert_eq!(standard.speed, crate::models::STANDARD_SPEED);

        let mut saved_speed = standard.clone();
        saved_speed.speed = "priority".into();
        validate_catalog(Provider::Codex, &saved_agent, &mut saved_speed, &catalog).unwrap();

        let mut changed_model = standard.clone();
        changed_model.model = "new-alias".into();
        assert!(
            validate_catalog(Provider::Codex, &saved_agent, &mut changed_model, &catalog).is_err()
        );

        let mut changed_reasoning = standard.clone();
        changed_reasoning.reasoning = "xhigh".into();
        assert!(
            validate_catalog(
                Provider::Codex,
                &saved_agent,
                &mut changed_reasoning,
                &catalog
            )
            .is_err()
        );

        let mut new_speed = standard;
        new_speed.speed = "ultrafast".into();
        assert!(validate_catalog(Provider::Codex, &saved_agent, &mut new_speed, &catalog).is_err());
    }

    #[test]
    fn preserve_model_keeps_blank_codex_model_and_checks_selection_capabilities() {
        let mut selection = ResumeExecutionSelection {
            model: String::new(),
            preserve_model: true,
            reasoning: "high".into(),
            speed: "standard".into(),
        };
        let catalog = serde_json::json!({
            "models": [{
                "model": "gpt-6-sol",
                "isDefault": true,
                "supportedReasoningEfforts": [{ "reasoningEffort": "high" }],
                "serviceTiers": [],
            }],
        });

        validate_catalog(Provider::Codex, &Value::Null, &mut selection, &catalog).unwrap();

        assert!(selection.model.is_empty());
        assert!(selection.preserve_model);
    }

    #[test]
    fn preserve_model_rejects_nonempty_selected_or_saved_models() {
        let blank_run = serde_json::json!({ "snapshot": { "agent": { "model": "" } } });
        let mut selection = ResumeExecutionSelection {
            model: String::new(),
            preserve_model: true,
            reasoning: String::new(),
            speed: String::new(),
        };
        validate_preserved_model(&blank_run, &selection).unwrap();

        selection.model = "gpt-6-sol".into();
        assert!(validate_preserved_model(&blank_run, &selection).is_err());

        selection.model.clear();
        let saved_model_run = serde_json::json!({
            "snapshot": { "agent": { "model": "gpt-6-sol" } },
        });
        assert!(validate_preserved_model(&saved_model_run, &selection).is_err());
    }

    #[test]
    fn empty_model_selection_requires_a_catalog_default() {
        let mut selection = ResumeExecutionSelection {
            model: String::new(),
            preserve_model: false,
            reasoning: String::new(),
            speed: String::new(),
        };
        let catalog = serde_json::json!({
            "models": [{
                "model": "opencode/sonnet",
                "isDefault": false,
                "supportedReasoningEfforts": [{ "reasoningEffort": "high" }],
            }],
        });

        assert!(
            validate_catalog(Provider::Opencode, &Value::Null, &mut selection, &catalog).is_err()
        );
        assert!(selection.model.is_empty());
    }

    #[test]
    fn hidden_opencode_auto_requires_a_visible_route_but_pinned_routes_remain_valid() {
        let catalog = serde_json::json!({
            "models": [{
                "model": "auto/retired-model",
                "isDefault": true,
                "hidden": true,
                "supportedReasoningEfforts": [],
                "routes": [{
                    "model": "opencode/retired-model",
                    "hidden": true,
                    "supportedReasoningEfforts": [],
                }],
            }],
        });
        let mut inherited = ResumeExecutionSelection {
            model: String::new(),
            preserve_model: false,
            reasoning: String::new(),
            speed: String::new(),
        };
        assert!(
            validate_catalog(Provider::Opencode, &Value::Null, &mut inherited, &catalog).is_err()
        );
        assert!(inherited.model.is_empty());

        let mut automatic = ResumeExecutionSelection {
            model: "auto/retired-model".into(),
            preserve_model: false,
            reasoning: String::new(),
            speed: String::new(),
        };
        assert!(
            validate_catalog(Provider::Opencode, &Value::Null, &mut automatic, &catalog).is_err()
        );

        let mut pinned = ResumeExecutionSelection {
            model: "opencode/retired-model".into(),
            preserve_model: false,
            reasoning: String::new(),
            speed: String::new(),
        };
        validate_catalog(Provider::Opencode, &Value::Null, &mut pinned, &catalog).unwrap();
        assert_eq!(pinned.model, "opencode/retired-model");

        // Hidden Codex catalog rows keep their existing saved-selection semantics.
        let codex_catalog = serde_json::json!({
            "models": [{
                "model": "gpt-6-sol",
                "hidden": true,
                "supportedReasoningEfforts": [],
            }],
        });
        let mut codex = ResumeExecutionSelection {
            model: "gpt-6-sol".into(),
            preserve_model: false,
            reasoning: String::new(),
            speed: String::new(),
        };
        validate_catalog(Provider::Codex, &Value::Null, &mut codex, &codex_catalog).unwrap();
    }
}
