//! Rebuild JavaScript locals from the pinned event and journal. The worker exits
//! at the first new call. Only the ordinary action executor may apply its effects.
use super::*;
use crate::mcp_server::code_mode::RuleReplay;
use cairn_contracts::{HookRuleDefinition, HookRuleTrigger, PluginInstanceId, RuleHandler};
use std::collections::VecDeque;

/// Missing options are distinct from explicit null, especially for keys
/// that select the value scope or the delivery deduplication policy.
fn supplied<'de, D, T>(deserializer: D) -> std::result::Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum HandlerRequest {
    CallTool {
        instance_id: PluginInstanceId,
        tool: String,
        input: Map<String, Json>,
    },
    StartAgent {
        prompt: String,
        #[serde(default, deserialize_with = "supplied")]
        key: Option<String>,
        author: Option<Json>,
        #[serde(default, deserialize_with = "supplied")]
        if_bound: Option<StartAgentIfBound>,
        #[serde(default, deserialize_with = "supplied")]
        deduplication_key: Option<Json>,
    },
    SteerConversation {
        key: String,
        message: String,
    },
    CancelConversation {
        key: String,
    },
    AnswerQuestion {
        key: String,
        answer: Json,
    },
    StoreValue {
        name: String,
        value: Json,
        #[serde(default, deserialize_with = "supplied")]
        key: Option<String>,
    },
    Wait {
        seconds: f64,
    },
}

fn literal(value: Json) -> RuleValue {
    RuleValue::Literal { value }
}

fn key(text: String) -> Result<RuleValue> {
    let value = Json::String(text);
    conversations::key(&value).map_err(Error::bad)?;
    Ok(literal(value))
}

fn action(
    definition: &HookRuleDefinition,
    handler: &RuleHandler,
    call: HandlerRequest,
) -> Result<RuleAction> {
    Ok(match call {
        HandlerRequest::CallTool {
            instance_id,
            tool,
            input,
        } => {
            if !handler
                .tools
                .iter()
                .any(|entry| entry.instance_id == instance_id && entry.tool == tool)
            {
                return Err(Error::bad(
                    "Declare the plugin instance and tool in handler.tools first.",
                ));
            }
            if input.len() > 50 {
                return Err(Error::bad("A tool call sets at most 50 inputs."));
            }
            RuleAction::CallTool {
                instance_id,
                tool,
                input: input
                    .into_iter()
                    .map(|(name, value)| (name, literal(value)))
                    .collect(),
            }
        }
        HandlerRequest::StartAgent {
            prompt,
            key: bound,
            author,
            if_bound,
            deduplication_key,
        } => {
            if bound.is_none()
                && (if_bound == Some(StartAgentIfBound::Steer) || deduplication_key.is_some())
            {
                return Err(Error::bad("Steering and deduplication require a key."));
            }
            if prompt.chars().count() > validation::MAX_PROMPT_CHARS {
                return Err(Error::bad("The brief has at most 50,000 characters."));
            }
            RuleAction::StartAgent {
                agent_id: handler
                    .start_agent_id
                    .unwrap_or(definition.execution_agent_id),
                project_id: handler.project_id,
                prompt: literal(prompt.into()),
                key: bound.map(key).transpose()?,
                if_bound,
                author: author.map(literal),
                deduplication_key: deduplication_key.map(literal), // explicit null fails deduplication_key() in the planner
            }
        }
        HandlerRequest::SteerConversation {
            key: bound,
            message,
        } => {
            if matches!(definition.trigger, HookRuleTrigger::Clock { .. }) {
                return Err(Error::bad(
                    "Clock rules cannot steer an existing conversation.",
                ));
            }
            RuleAction::SteerConversation {
                key: key(bound)?,
                message: literal(message.into()),
            }
        }
        HandlerRequest::CancelConversation { key: bound } => {
            RuleAction::CancelConversation { key: key(bound)? }
        }
        HandlerRequest::AnswerQuestion { key: bound, answer } => RuleAction::AnswerQuestion {
            key: key(bound)?,
            answer: literal(answer),
        },
        HandlerRequest::StoreValue {
            name,
            value,
            key: bound,
        } => {
            if !validation::name(&name, true) {
                return Err(Error::bad("Invalid remembered value name."));
            }
            RuleAction::StoreValue {
                scope: if bound.is_some() {
                    RuleValueScope::Conversation
                } else {
                    RuleValueScope::Rule
                },
                key: bound.map(key).transpose()?,
                name,
                value: literal(value),
            }
        }
        HandlerRequest::Wait { seconds } => RuleAction::Wait {
            seconds: literal(seconds.into()),
        },
    })
}

pub(super) async fn plan(
    service: &Service,
    definition: &HookRuleDefinition,
    handler: &RuleHandler,
    triggering: &Triggering,
    values: Map<String, Json>,
) -> Result<Plan> {
    let body = required(definition.code.as_deref(), "Missing rule handler.")?;
    let program = format!(
        "{}\n{}\n{}",
        include_str!("../serialize.js"),
        super::super::code::handler_function(body),
        include_str!("handler.js")
    );
    let mut cursor = triggering.cursor.clone();
    let initial = cursor.initial_values.get_or_insert(values);
    let event = &triggering.event;
    let data = json!({
        "payload": event["payload"],
        "event": {
            "id": event["id"],
            "hook": event["hook"],
            "instanceId": event["instanceId"],
            "receivedAt": event["receivedAt"],
        },
        "values": initial,
        "now": triggering.created_at,
    });

    let mut history = VecDeque::new();
    let completed = triggering
        .pending
        .as_ref()
        .map_or(triggering.actions, |p| p.position) as usize;
    if cursor.calls.len() != triggering.actions as usize || completed > cursor.calls.len() {
        return Err(Error::bad("Incomplete handler journal."));
    }
    for (index, digest) in cursor.calls.iter().take(completed).enumerate() {
        let result = required(
            cursor.steps.get(&format!("call{index}")),
            "Missing handler result.",
        )?;
        history.push_back((digest.as_str(), result));
    }
    let mut replay = RuleReplay {
        history,
        next: None,
    };
    service
        .code_mode
        .plan_rule(&program, data, &mut replay)
        .await?;
    let Some((name, args, digest)) = replay.next else {
        if triggering.pending.is_some() {
            return Err(Error::bad("Missing pending tool call."));
        }
        return Ok(Plan::Done);
    };

    if !super::super::code::fits_rule_depth(&args) {
        return Err(Error::bad(
            "Handler arguments exceed 96 levels of JSON nesting.",
        ));
    }
    let call: HandlerRequest = serde_json::from_value(json!({ (name): args }))
        .map_err(|error| Error::bad(format!("Invalid handler call: {error}")))?;
    let action = action(definition, handler, call)?;
    let id = format!("call{completed}");
    if let Some(pending) = &triggering.pending {
        if pending.node_id != id
            || cursor.calls.get(completed) != Some(&digest)
            || !matches!(action, RuleAction::CallTool { .. })
        {
            return Err(Error::bad("The pending tool call changed during replay."));
        }
    } else {
        if completed >= validation::MAX_STEPS as usize {
            return Err(Error::bad("Handler action limit exceeded."));
        }
        cursor.calls.push(digest);
    }
    if serde_json::to_vec(&cursor)?.len() > MAX_CURSOR_BYTES {
        return Err(Error::bad(
            "The handler snapshot and call journal exceed 512 KiB.",
        ));
    }
    let node = RuleNode::Action {
        id,
        label: action_kind(&action).into(),
        action,
    };
    // Only literal inputs enter the existing planner. No worker-provided
    // expression, action target or authorization can reach the executor.
    let evaluator = evaluate::Evaluator::new(&Variables::default()).map_err(Error::bad)?;
    Ok(steps::evaluate_action(
        &node,
        &evaluator,
        cursor,
        triggering.pending.as_ref(),
    ))
}
