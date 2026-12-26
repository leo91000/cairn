//! Rebuild JavaScript locals from the pinned event and journal. The worker exits
//! at the first new call. Only the ordinary action executor may apply its effects.
use super::*;
use crate::mcp_server::code_mode::{RuleReplay, rule_value_equals};
use cairn_contracts::{HookRuleDefinition, HookRuleTrigger, PluginInstanceId, RuleHandler};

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
        #[serde(default)]
        unless_rule_working: Option<bool>,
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
            unless_rule_working,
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
                unless_rule_working: unless_rule_working.unwrap_or(false),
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

/// Reads use the same request hashes as actions, prefixed with the boolean
/// answer. They do not consume step positions or record an effect. Old journals
/// contain only unprefixed action hashes and remain replayable.
struct Replay<'a> {
    service: &'a Service,
    triggering: &'a Triggering,
    values: &'a Map<String, Json>,
    calls: &'a mut Vec<String>,
    index: usize,
    completed: usize,
    next: Option<(String, Json, String)>,
    working: Option<String>,
    /// An earlier action of a trial would have changed the conversations.
    unsure: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ValueEquals {
    name: String,
    expected: Json,
}

#[async_trait::async_trait]
impl RuleReplay for Replay<'_> {
    async fn call(&mut self, name: String, args: Json) -> Result<Option<Json>> {
        if self.index >= validation::MAX_STEPS as usize {
            return Err(Error::bad("Handler call limit exceeded."));
        }
        let request = serde_json::to_vec(&(&name, &args))?;
        let digest = blake3::hash(&request).to_hex().to_string();
        let recorded = self.calls.get(self.index);
        self.index += 1;
        if let Some(entry) = recorded {
            for (prefix, answer) in [('T', true), ('F', false)] {
                if entry.strip_prefix(prefix) == Some(&digest) {
                    return Ok(Some(Json::Bool(answer)));
                }
            }
            if entry != &digest {
                return Err(Error::bad("A handler call changed during replay."));
            }
            let id = format!("call{}", self.completed);
            if self
                .triggering
                .pending
                .as_ref()
                .is_some_and(|p| p.node_id == id)
            {
                self.next = Some((name, args, digest));
                return Ok(None);
            }
            let result = required(
                self.triggering.cursor.steps.get(&id),
                "Missing handler result.",
            )?;
            self.completed += 1;
            return Ok(Some(result.clone()));
        }

        // A retry must consume its own journal entry even when two adjacent
        // requests are identical. Never infer it from the previous digest.
        if self.triggering.pending.is_some() {
            return Err(Error::bad("Incomplete handler journal."));
        }

        let answer = match name.as_str() {
            "ruleConversationWorking" if args == json!({}) => {
                if self.unsure {
                    return Err(Error::bad(steps::UNKNOWN_RESULT));
                }

                let rule = self.triggering.rule_id.clone();
                self.working = self
                    .service
                    .store
                    .read(move |db| conversations::working_conversation(db, &rule))
                    .await?;
                self.working.is_some()
            }
            "valueEquals" => {
                let check: ValueEquals = serde_json::from_value(args)
                    .map_err(|error| Error::bad(format!("Invalid value comparison: {error}")))?;
                if !validation::name(&check.name, true) {
                    return Err(Error::bad("Invalid remembered value name."));
                }
                self.values
                    .get(&check.name)
                    .is_some_and(|v| rule_value_equals(v, &check.expected))
            }
            _ => {
                self.next = Some((name, args, digest));
                return Ok(None);
            }
        };
        let prefix = if answer { 'T' } else { 'F' };
        self.calls.push(format!("{prefix}{digest}"));
        Ok(Some(Json::Bool(answer)))
    }
}

pub(super) async fn plan(
    service: &Service,
    definition: &HookRuleDefinition,
    handler: &RuleHandler,
    triggering: &Triggering,
    values: Map<String, Json>,
    mode: steps::Mode,
) -> Result<Plan> {
    let body = required(definition.code.as_deref(), "Missing rule handler.")?;
    let program = format!(
        "{}\n{}\n{}",
        include_str!("../serialize.js"),
        super::super::code::handler_function(body),
        include_str!("handler.js")
    );
    let mut cursor = triggering.cursor.clone();
    let initial = cursor.initial_values.get_or_insert_with(|| values.clone());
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
        "trial": mode != steps::Mode::Live,
    });

    let mut replay = Replay {
        service,
        triggering,
        values: &values,
        calls: &mut cursor.calls,
        index: 0,
        completed: 0,
        next: None,
        working: None,
        unsure: mode == steps::Mode::Trial { unsure: true },
    };
    service
        .code_mode
        .plan_rule(&program, data, &mut replay, mode == steps::Mode::Live)
        .await?;
    let completed = replay.completed;
    if replay.index < replay.calls.len()
        || completed + usize::from(triggering.pending.is_some()) != triggering.actions as usize
    {
        return Err(Error::bad("Incomplete handler journal."));
    }
    let Some((name, args, digest)) = replay.next else {
        if triggering.pending.is_some() {
            return Err(Error::bad("Missing pending tool call."));
        }
        if completed == 0
            && let Some(chat) = replay.working
        {
            return Ok(Plan::Overlap(chat));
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
            || pending.position as usize != completed
            || !matches!(action, RuleAction::CallTool { .. })
        {
            return Err(Error::bad("The pending tool call changed during replay."));
        }
    } else {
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
